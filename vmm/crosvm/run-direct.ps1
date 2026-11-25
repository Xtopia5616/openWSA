#requires -Version 7.0
<#
.SYNOPSIS
    用 crosvm 的 WHP 后端直接启动 Cuttlefish 的内核，并补齐镜像依赖的宿主通道。

.DESCRIPTION
    Cuttlefish 镜像（16968706，Android 17）默认由 run_cvd 在 Linux 上编排：
    它给 crosvm 传 20 个 virtio-console 端口，其中 /dev/hvc18 与 /dev/hvc19
    是 sensors HAL 的 control 与 data 通道，宿主侧由 sensors_simulator 提供。
    Windows 上没有 run_cvd，本脚本按同样的端口布局启动，并用
    tools/m0/sensors-host.py 提供这两条通道；缺了它们，sensors HAL 会在
    sensorsHalGetSubHal_2_1 里 SIGABRT，system_server 一直重试 ISensors，
    镜像到不了 sys.boot_completed=1。

    U-Boot 路径（run-cuttlefish.ps1）在 WHP 上仍未打通：U-Boot 找不到
    virtio 1 上的 uboot_env。这里改为直连内核 + composite disk，用的仍是同一
    构建的镜像。

    控制台放在 virtio-console（/dev/hvc0）上，不用 ttyS0：
    crosvm 在 Windows 上的 8250 串口（hardware=serial,type=namedpipe）只实现
    输出，宿主写进去的字节到不了客机；virtio-console 有完整的命名管道输入
    线程，能用 tools/m0/console.py 驱动。Android 的 console shell 绑在
    androidboot.console 指定的设备上，所以要用 tools/m0/initrd-bootconfig.py
    把 initrd 里 bootconfig 段的 androidboot.console 从 ttyS0 改成 hvc0。

.PARAMETER Kernel
    prepared 目录里的 kernel（从 boot.img 解出）。

.PARAMETER Initrd
    prepared 目录里的 initrd.img，或经 initrd-bootconfig.py 改写过 console 的副本。

.PARAMETER CmdlineFile
    prepared 目录里的 cmdline.txt。

.PARAMETER Disk
    composite disk 描述文件（crosvm create_composite 生成）。

.PARAMETER LogDir
    日志与串口输出目录。

.PARAMETER ExtraBlock
    额外挂载的块设备镜像，可重复。

.PARAMETER ConsoleScript
    交给 tools/m0/console.py 的指令文件；给了就在控制台上驱动 console shell。

.PARAMETER ConsolePort
    控制台放 ttyS0（8250，需要 0004 补丁）还是 hvc0（virtio-console）。默认 ttyS0，
    因为 hvc0 上的 console 服务会被客机的 SELinux/DAC 拒绝。

.PARAMETER StopAfterIdleSeconds
    看到 sys.boot_completed=1 后再空闲这么多秒，然后用 -ControlSocket 调
    `crosvm stop` 让 VM 干净退出；配合 -ExitStats 打印 VM exit 统计。

.PARAMETER ControlSocket
    控制套接字（命名管道），例如 \\.\pipe\cf-ctl。

.PARAMETER Seconds
    观察 sys.boot_completed=1 的时限；0 表示一直运行。

.EXAMPLE
    python tools/m0/initrd-bootconfig.py --in .m0/prepared/initrd.img `
        --out .m0/prepared/initrd-hvc.img `
        --set androidboot.console=hvc0 --set androidboot.serialno=OPENWSA0001
    ./run-direct.ps1 -Kernel .m0/prepared/kernel -Initrd .m0/prepared/initrd-hvc.img `
        -CmdlineFile .m0/prepared/cmdline.txt -Disk .m0/gd.cdisk `
        -ConsoleScript tools/m0/scripts/boot-check.cmd
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Kernel,
    [Parameter(Mandatory)][string]$Initrd,
    [Parameter(Mandatory)][string]$CmdlineFile,
    [Parameter(Mandatory)][string]$Disk,
    [string]$Crosvm = './crosvm.exe',
    [string]$LogDir = (Join-Path (Get-Location) 'crosvm-logs'),
    [string]$SensorsHost,
    [string[]]$ExtraBlock = @(),
    [int]$Cpus = 2,
    [int]$MemoryMiB = 4096,
    [int]$Seconds = 600,
    [ValidateSet('ttyS0', 'hvc0')][string]$ConsolePort = 'ttyS0',
    [string]$ConsoleScript,
    [int]$StopAfterIdleSeconds = 0,
    [string]$ControlSocket,
    [string]$LogcatPipe,
    [ValidateSet('TRACE', 'DEBUG', 'INFO', 'WARN', 'ERROR')][string]$LogLevel = 'INFO',
    [switch]$KeepRunning,
    [switch]$ExitStats
)
$ErrorActionPreference = 'Stop'

$repo = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
if (-not $SensorsHost) { $SensorsHost = Join-Path $repo 'tools/m0/sensors-host.py' }
$consoleTool = Join-Path $repo 'tools/m0/console.py'
New-Item -ItemType Directory -Force $LogDir | Out-Null
$logDirFull = (Resolve-Path $LogDir).Path

$sensorsControl = '\\.\pipe\cf-sensors-control'
$sensorsData = '\\.\pipe\cf-sensors-data'
$consolePipe = '\\.\pipe\cf-console'
$logcatTool = Join-Path $repo 'tools/m0/logcat-host.py'

Get-Process crosvm -ErrorAction SilentlyContinue | Stop-Process -Force
Get-CimInstance Win32_Process -Filter "Name='python.exe' OR Name='python3.exe'" -ErrorAction SilentlyContinue |
    Where-Object { $_.CommandLine -match 'sensors-host\.py|console\.py|logcat-host\.py' } |
    ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
Start-Sleep -Seconds 1

$hostStub = Start-Process -FilePath 'python' `
    -ArgumentList @($SensorsHost, $sensorsControl, $sensorsData) `
    -RedirectStandardOutput (Join-Path $logDirFull 'sensors-host.out.log') `
    -RedirectStandardError (Join-Path $logDirFull 'sensors-host.err.log') `
    -PassThru -WindowStyle Hidden
Write-Host "sensors-host pid $($hostStub.Id)"

# bootconfig 里已经带齐了 androidboot.*，命令行只补 kernel 需要的部分；
# x86 的 boot_params 命令行上限是 2047 字节，别在这里重复 androidboot.*。
$cmdline = (Get-Content $CmdlineFile -Raw).Trim()
$params = (($cmdline -split '\s+') | Where-Object { $_ -and $_ -notmatch '^(console|earlycon)=' }) -join ' '
if ($ConsolePort -eq 'hvc0') {
    $params = "$params console=hvc0"
} else {
    $params = "$params console=ttyS0 earlycon=uart8250,io,0x3f8"
}

$arguments = @(
    '--log-level', $LogLevel, 'run-mp', '--logs-directory', $logDirFull,
    '--cpus', "$Cpus", '--mem', "$MemoryMiB", '--disable-sandbox',
    '--vsock', 'cid=3', '--host-guid', 'openwsa',
    '--gpu', 'backend=2d,displays=[[mode=windowed[720,1280],dpi=[280,280],refresh-rate=60]]'
)
if ($ExitStats) { $arguments += '--exit-stats' }
if ($ControlSocket) { $arguments += @('-s', $ControlSocket) }
$arguments += @($Kernel, '-i', $Initrd, '-p', $params, '--block', "path=$Disk")
foreach ($disk in $ExtraBlock) { $arguments += @('--block', "path=$disk") }

# 控制台：ttyS0（8250）或 /dev/hvc0（virtio-console）。两者在 Windows 上都走命名管道，
# 需要平台补丁 0004-windows-serial-input.patch 提供宿主到客机的输入路径。
if ($ConsolePort -eq 'ttyS0') {
    $arguments += @('--serial', "hardware=serial,num=1,type=namedpipe,path=$consolePipe")
} else {
    $arguments += @('--serial', 'hardware=serial,num=1,type=sink')
}

# /dev/hvc0..hvc19：顺序必须与 Cuttlefish 的 vm_manager 一致。
for ($i = 1; $i -le 20; $i++) {
    switch ($i) {
        1 {
            if ($ConsolePort -eq 'hvc0') {
                $arguments += @('--serial', "hardware=virtio-console,num=$i,type=namedpipe,path=$consolePipe,console=true")
            } else {
                $arguments += @('--serial', "hardware=virtio-console,num=$i,type=sink")
            }
        }
        3 {
            if ($LogcatPipe) {
                $arguments += @('--serial', "hardware=virtio-console,num=$i,type=namedpipe,path=$LogcatPipe")
            } else {
                $arguments += @('--serial', "hardware=virtio-console,num=$i,type=sink")
            }
        }
        19 { $arguments += @('--serial', "hardware=virtio-console,num=$i,type=namedpipe,path=$sensorsControl") }
        20 { $arguments += @('--serial', "hardware=virtio-console,num=$i,type=namedpipe,path=$sensorsData") }
        default { $arguments += @('--serial', "hardware=virtio-console,num=$i,type=sink") }
    }
}

$started = Get-Date
# -p 的参数里有空格，Start-Process 的数组参数会被直接拼成字符串，这里自己加引号。
$argLine = ($arguments | ForEach-Object { if ($_ -match '\s') { '"' + $_ + '"' } else { $_ } }) -join ' '
$process = Start-Process -FilePath $Crosvm -ArgumentList $argLine `
    -RedirectStandardOutput (Join-Path $logDirFull 'crosvm.out.log') `
    -RedirectStandardError (Join-Path $logDirFull 'crosvm.err.log') `
    -PassThru -NoNewWindow
Write-Host "crosvm pid $($process.Id)"

$logcatHost = $null
if ($LogcatPipe) {
    $logcatHost = Start-Process -FilePath 'python' `
        -ArgumentList @($logcatTool, $LogcatPipe, '--out', (Join-Path $logDirFull 'logcat.log')) `
        -RedirectStandardOutput (Join-Path $logDirFull 'logcat-host.out.log') `
        -RedirectStandardError (Join-Path $logDirFull 'logcat-host.err.log') `
        -PassThru -WindowStyle Hidden
    Write-Host "logcat-host pid $($logcatHost.Id)"
}

$consoleDriver = $null
if ($ConsoleScript) {
    $consoleDriver = Start-Process -FilePath 'python' `
        -ArgumentList @($consoleTool, $consolePipe, (Resolve-Path $ConsoleScript).Path,
            '--log', (Join-Path $logDirFull 'console-input.log')) `
        -RedirectStandardOutput (Join-Path $logDirFull 'console.out.log') `
        -RedirectStandardError (Join-Path $logDirFull 'console.err.log') `
        -PassThru -WindowStyle Hidden
    Write-Host "console driver pid $($consoleDriver.Id)"
}

$bootLog = Join-Path $logDirFull 'console-input.log'
$deadline = (Get-Date).AddSeconds($Seconds)
while ($Seconds -gt 0 -and (Get-Date) -lt $deadline) {
    Start-Sleep -Seconds 3
    if ((Test-Path $bootLog) -and
        (Select-String -Path $bootLog -Pattern 'sys.boot_completed=1' -Quiet -ErrorAction SilentlyContinue)) {
        Write-Host ("sys.boot_completed=1（进程启动后 {0:N1}s）" -f ((Get-Date) - $started).TotalSeconds)
        break
    }
    if (-not (Get-Process -Id $process.Id -ErrorAction SilentlyContinue)) {
        Write-Warning 'crosvm 已退出'
        break
    }
}

if ($StopAfterIdleSeconds -gt 0) {
    if (-not $ControlSocket) { throw '-StopAfterIdleSeconds 需要 -ControlSocket' }
    Write-Host "空闲 ${StopAfterIdleSeconds}s 后通过控制套接字停止 crosvm（$ControlSocket）"
    Start-Sleep -Seconds $StopAfterIdleSeconds
    $stopAt = Get-Date
    & $Crosvm stop $ControlSocket 2>&1 | ForEach-Object { Write-Host $_ }
    $exitDeadline = (Get-Date).AddSeconds(120)
    while ((Get-Process -Id $process.Id -ErrorAction SilentlyContinue) -and (Get-Date) -lt $exitDeadline) {
        Start-Sleep -Milliseconds 500
    }
    Write-Host ("crosvm 已退出；从进程启动到停止 {0:N1}s" -f ((Get-Date) - $started).TotalSeconds)
    if ($consoleDriver -and (Get-Process -Id $consoleDriver.Id -ErrorAction SilentlyContinue)) {
        Get-Process -Id $consoleDriver.Id | Stop-Process -Force
    }
    $consoleDriver = $null
}

if ($consoleDriver -and (Get-Process -Id $consoleDriver.Id -ErrorAction SilentlyContinue)) {
    Write-Host '--- 等待控制台脚本结束 ---'
    $consoleDriver.WaitForExit(1800000) | Out-Null
}

if (-not $KeepRunning) {
    Get-Process -Id $process.Id -ErrorAction SilentlyContinue | Stop-Process -Force
    Get-Process -Id $hostStub.Id -ErrorAction SilentlyContinue | Stop-Process -Force
}
if ($logcatHost -and (Get-Process -Id $logcatHost.Id -ErrorAction SilentlyContinue)) {
    Stop-Process -Id $logcatHost.Id -Force
}


