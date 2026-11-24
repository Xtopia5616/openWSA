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
    交给 tools/m0/console.py 的指令文件；给了就在 hvc0 上驱动 console shell。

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
    [string]$ConsoleScript,
    [string]$ControlSocket,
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

Get-Process crosvm -ErrorAction SilentlyContinue | Stop-Process -Force
Get-CimInstance Win32_Process -Filter "Name='python.exe' OR Name='python3.exe'" -ErrorAction SilentlyContinue |
    Where-Object { $_.CommandLine -match 'sensors-host\.py|console\.py' } |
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
$params = (($cmdline -split '\s+') | Where-Object { $_ -and $_ -ne 'console=ttyS0' }) -join ' '
$params = "$params console=hvc0"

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

# ttyS0 保留编号但不用：宿主输入到不了客机。
$arguments += @('--serial', 'hardware=serial,num=1,type=sink')

# /dev/hvc0..hvc19：顺序必须与 Cuttlefish 的 vm_manager 一致。
for ($i = 1; $i -le 20; $i++) {
    switch ($i) {
        1 { $arguments += @('--serial', "hardware=virtio-console,num=$i,type=namedpipe,path=$consolePipe,console=true") }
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

if ($consoleDriver -and (Get-Process -Id $consoleDriver.Id -ErrorAction SilentlyContinue)) {
    Write-Host '--- 等待控制台脚本结束 ---'
    $consoleDriver.WaitForExit(1800000) | Out-Null
}

if (-not $KeepRunning) {
    Get-Process -Id $process.Id -ErrorAction SilentlyContinue | Stop-Process -Force
    Get-Process -Id $hostStub.Id -ErrorAction SilentlyContinue | Stop-Process -Force
}
