<#
.SYNOPSIS
    用 crosvm 的 WHP 后端直接启动 Cuttlefish 的内核，并补齐镜像依赖的宿主通道。

.DESCRIPTION
    Cuttlefish Android 17 镜像默认由 run_cvd 在 Linux 上编排：
    它给 crosvm 传 20 个 virtio-console 端口，其中 /dev/hvc18 与 /dev/hvc19
    是 sensors HAL 的 control 与 data 通道，宿主侧由 sensors_simulator 提供。
    Windows 上没有 run_cvd，本脚本按同样的端口布局启动，并用
    tools/m0/sensors-host.py 提供这两条通道；缺了它们，sensors HAL 会在
    sensorsHalGetSubHal_2_1 里 SIGABRT，system_server 一直重试 ISensors，
    镜像到不了 sys.boot_completed=1。

    U-Boot 路径（run-cuttlefish.ps1）在 WHP 上仍未打通：U-Boot 找不到
    virtio 1 上的 uboot_env。这里改为直连内核 + composite disk，用的仍是同一
    构建的镜像。

    控制台默认放在 ttyS0（8250，type=namedpipe）上：Android 的 console shell 绑在
    androidboot.console 指定的设备上，镜像里是 ttyS0。8250 的宿主到客机输入由
    devices/src/serial/sys/windows.rs 里的阻塞重叠读线程提供
    （0009-windows-serial-input.patch）；arch 层原来那条 20 ms 轮询读者已删。
    virtio-console（hvc0）也试过，但 init 以 shell 用户打开 /dev/hvc0 会被客机的
    SELinux/DAC 拒绝，改权限要动镜像。

.PARAMETER Kernel
    prepared 目录里的 kernel（从 boot.img 解出）。

.PARAMETER Initrd
    prepared 目录里的 initrd.img，或经 initrd-bootconfig.py 改写过 console 的副本。

.PARAMETER CmdlineFile
    prepared 目录里的 cmdline.txt。

.PARAMETER Disk
    composite disk 描述文件（crosvm create_composite 生成）。

.PARAMETER Crosvm
    crosvm 可执行文件，默认 ./crosvm.exe；也可以给 PATH 里的命令名。

.PARAMETER LogDir
    每轮独立日志目录的父目录，默认当前目录下的 crosvm-logs。

.PARAMETER SensorsHost
    sensors 宿主进程脚本，默认 <仓库>/tools/m0/sensors-host.py。

.PARAMETER ExtraBlock
    额外挂载的块设备镜像，可重复。

.PARAMETER Cpus
    客机 vCPU 数，默认 2。

.PARAMETER MemoryMiB
    客机内存（MiB），默认 4096。

.PARAMETER ConsoleScript
    交给 tools/m0/console.py 的指令文件；给了就在控制台上驱动 console shell。

.PARAMETER ConsolePort
    控制台放 ttyS0（8250）还是 hvc0（virtio-console）。默认 ttyS0，
    因为 hvc0 上的 console 服务会被客机的 SELinux/DAC 拒绝。

.PARAMETER ConsoleWatch
    控制台脚本跑完之后继续监听的文件：往这个文件追加一行，`console.py` 就当作下一条
    指令执行。配合 `-ConsoleScript` 做"启动后交互式实验"，不必为每一步重启 VM；
    文件里写 `quit` 结束。

.PARAMETER ConsoleTimeoutSeconds
    等待控制台脚本结束的时限，默认 1800 秒。

.PARAMETER BootProbe
    用 console.py 的 boot probe 读启动标记：直接匹配控制台输出里的
    `[console] guest sys.boot_completed=1`，不再从 console-input.log 里探测。
    配合 -QuietSerial 做串口 A/B。

.PARAMETER QuietSerial
    精简 ttyS0 输出：从 cmdline 去掉 loglevel/ignore_loglevel/quiet/debug，
    再固定 console=ttyS0 loglevel=4；隐含 -BootProbe。只支持 ttyS0。

.PARAMETER StopAtBoot
    看到启动标记就停止，不跑控制台脚本；统计范围是从启动到这次干净退出。
    用于启动 I/O 对照。

.PARAMETER StopAfterIdleSeconds
    看到 sys.boot_completed=1 后再空闲这么多秒，然后用 -ControlSocket 调
    `crosvm stop` 让 VM 干净退出；配合 -ExitStats 打印 VM exit 统计。

.PARAMETER SampleSeconds
    看到启动标记后再采样这么多秒的稳定空闲（进程树 CPU 与工作集）。采样轮不能带
    控制台脚本或 -ConsoleWatch；结果写进 run.json 的 measurement，采样完自动停止。

.PARAMETER StopTimeoutSeconds
    `crosvm stop` 与 VMM 退出的时限，默认 120 秒。

.PARAMETER ControlSocket
    控制管道前缀，每轮附加唯一后缀（命名管道），例如 \\.\pipe\cf-ctl。

.PARAMETER LogcatPipe
    logcat 命名管道前缀（virtio-console num=3，客机里是 /dev/hvc2），每轮附加唯一
    后缀；给了就启动 tools/m0/logcat-host.py 把日志落盘。

.PARAMETER ShellPipe
    数据用的 virtio-console 命名管道（num=6，客机里是 /dev/hvc5）。ttyS0 的 8250
    在输出快的时候会丢字节，不适合当脚本通道；这条给客机里再开一个 shell 用，
    在 `console.py` 的脚本中用 `pipeshell` 连接本轮的管道。
    要取客机画面，用 `capture <文件> screencap -p`。

.PARAMETER InputDevice
    额外的 `--input` 参数，可重复。

.PARAMETER WindowTouch
    添加一条本轮独立的多点触控设备，将 Windows 窗口鼠标映射到客机显示。

.PARAMETER DisplayPreset
    Phone（默认，720×1600 / 320 DPI）、Compact（432×960 / 192 DPI）、
    HighRes（864×1920 / 384 DPI）或 Legacy（720×1080，沿用镜像密度）。

.PARAMETER DisplayDpi
    在预设分辨率下单独设置 Android DPI。启动脚本将密度写入本轮 Cuttlefish
    initrd 副本中的 androidboot.lcd_density。Legacy 未指定本参数时沿用原镜像。

.PARAMETER GpuMode
    2d（默认）或 gfxstream-guest-angle。后者需要带 gfxstream 的 crosvm，
    以及使用 ranchu Vulkan 和 ANGLE 的 initrd。

.PARAMETER SeparateGpuProcess
    用 Windows broker 启动独立的 vhost-user GPU 进程。

.PARAMETER EnableSandbox
    使用启用了 sandbox 特性的 crosvm，按 Windows broker 的策略启动子进程。

.PARAMETER BalloonPageReporting
    用带 0018 补丁的 crosvm 打开 virtio-balloon 空闲页回报供实验。

.PARAMETER LogLevel
    crosvm 日志级别，默认 INFO。

.PARAMETER Seconds
    观察 sys.boot_completed=1 的时限。0 跳过启动观察，可配合 -KeepRunning。

.PARAMETER CalibratedTsc
    把宿主校准过的 TSC 频率通过 CPUID leaf 0x15 提供给客机，用于计时对照。

.PARAMETER KeepRunning
    启动观察结束后保留 VM，不自动停止。不能与 -StopAtBoot、-StopAfterIdleSeconds
    或 -SampleSeconds 一起使用。

.PARAMETER ExitStats
    给 crosvm 传 --exit-stats，并在干净退出后从 main_stdout.log 解析 VM exit 表；
    给了这个开关但缺少统计表就判本轮失败。

.EXAMPLE
    python tools/m0/initrd-bootconfig.py --in .m0/prepared/initrd.img `
        --out .m0/prepared/initrd-hvc.img `
        --set androidboot.console=hvc0 --set androidboot.serialno=OPENWSA0001
    ./run-direct.ps1 -Kernel .m0/prepared/kernel -Initrd .m0/prepared/initrd-hvc.img `
        -CmdlineFile .m0/prepared/cmdline.txt -Disk .m0/gd.cdisk `
        -ConsoleScript tools/m0/scripts/boot-check.cmd
#>
#requires -Version 7.0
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
    [ValidateRange(0,86400)][int]$Seconds = 600,
    [ValidateSet('ttyS0', 'hvc0')][string]$ConsolePort = 'ttyS0',
    [string]$ConsoleScript,
    [string]$ConsoleWatch,
    [ValidateRange(0,86400)][int]$StopAfterIdleSeconds = 0,
    [ValidateRange(0,86400)][int]$SampleSeconds = 0,
    [ValidateRange(1,86400)][int]$ConsoleTimeoutSeconds = 1800,
    [ValidateRange(1,86400)][int]$StopTimeoutSeconds = 120,
    [switch]$BootProbe,
    [switch]$QuietSerial,
    [switch]$StopAtBoot,
    [switch]$CalibratedTsc,
    [string]$ControlSocket,
    [string]$LogcatPipe,
    [string]$ShellPipe,
    [string[]]$InputDevice = @(),
    [switch]$WindowTouch,
    [ValidateSet('Phone', 'Compact', 'HighRes', 'Legacy')][string]$DisplayPreset = 'Phone',
    [ValidateRange(72,1000)][int]$DisplayDpi,
    [ValidateSet('2d', 'gfxstream-guest-angle')][string]$GpuMode = '2d',
    [switch]$SeparateGpuProcess,
    [switch]$EnableSandbox,
    [switch]$BalloonPageReporting,
    [ValidateSet('TRACE', 'DEBUG', 'INFO', 'WARN', 'ERROR')][string]$LogLevel = 'INFO',
    [switch]$KeepRunning,
    [switch]$ExitStats
)
$ErrorActionPreference = 'Stop'

$repo = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
if (-not $SensorsHost) { $SensorsHost = Join-Path $repo 'tools/m0/sensors-host.py' }
$consoleTool = Join-Path $repo 'tools/m0/console.py'
. (Join-Path $repo 'tools/m0/measurement.ps1')
if ($KeepRunning -and ($StopAtBoot -or $StopAfterIdleSeconds -gt 0 -or $SampleSeconds -gt 0)) {
    throw '-KeepRunning 不能与自动停止或空闲采样一起使用'
}
if ($StopAtBoot -and ($ConsoleScript -or $ConsoleWatch -or $StopAfterIdleSeconds -gt 0 -or $SampleSeconds -gt 0)) {
    throw '-StopAtBoot 仅用于启动阶段采集'
}
if ($SampleSeconds -gt 0 -and ($ConsoleScript -or $ConsoleWatch)) {
    throw '稳定空闲采样需要没有控制台脚本或交互指令的一轮'
}
if ($QuietSerial) {
    if ($ConsolePort -ne 'ttyS0') { throw '-QuietSerial 需要 ttyS0' }
    $BootProbe = $true
}
if (($StopAtBoot -or $BootProbe -or $SampleSeconds -gt 0 -or $StopAfterIdleSeconds -gt 0) -and $Seconds -eq 0) {
    throw '启动探测、采样和自动停止需要有限的启动时限'
}
if ($SeparateGpuProcess -and $GpuMode -ne 'gfxstream-guest-angle') {
    throw '-SeparateGpuProcess 需要 -GpuMode gfxstream-guest-angle'
}
if ($ConsoleWatch) { $ConsoleWatch = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($ConsoleWatch) }
if ($ConsoleScript) { $ConsoleScript = (Resolve-Path -LiteralPath $ConsoleScript).Path }
$crosvmCommand = $Crosvm
$Crosvm = (Get-Command $Crosvm -CommandType Application | Select-Object -First 1).Source
if (-not $Crosvm) { throw "找不到 crosvm 可执行文件：$crosvmCommand" }
$logDirFull = New-M0RunDirectory $LogDir
$runId = [guid]::NewGuid().ToString('N')
function Get-RunPipe([string]$Prefix) { "$Prefix-$runId" }
$sensorsControl = Get-RunPipe '\\.\pipe\cf-sensors-control'
$sensorsData = Get-RunPipe '\\.\pipe\cf-sensors-data'
$consolePipe = Get-RunPipe '\\.\pipe\cf-console'
$ControlSocket = Get-RunPipe ($ControlSocket ? $ControlSocket : '\\.\pipe\cf-ctl')
if ($LogcatPipe) { $LogcatPipe = Get-RunPipe $LogcatPipe }
if ($ShellPipe) { $ShellPipe = Get-RunPipe $ShellPipe }

$displayWidth, $displayHeight, $presetDpi = switch ($DisplayPreset) {
    'Phone'   { 720, 1600, 320 }
    'Compact' { 432, 960, 192 }
    'HighRes' { 864, 1920, 384 }
    'Legacy'  { 720, 1080, 280 }
}
$densityOverride = $PSBoundParameters.ContainsKey('DisplayDpi')
if (-not $densityOverride) { $DisplayDpi = $presetDpi }
if ($DisplayPreset -ne 'Legacy' -or $densityOverride) {
    $displayInitrd = Join-Path $logDirFull 'initrd-display-dpi.img'
    $bootconfigTool = Join-Path $repo 'tools/m0/initrd-bootconfig.py'
    & python -X utf8 $bootconfigTool --in $Initrd --out $displayInitrd --set "androidboot.lcd_density=$DisplayDpi"
    if ($LASTEXITCODE -ne 0) { throw '无法设置客机显示 DPI：请使用带 lcd_density bootconfig 的 Cuttlefish initrd。保留原镜像密度可用 -DisplayPreset Legacy，省略 -DisplayDpi。' }
    $Initrd = $displayInitrd
}
$logcatTool = Join-Path $repo 'tools/m0/logcat-host.py'
Write-Host "日志目录 $logDirFull"
Write-Host "控制管道 $ControlSocket"

# bootconfig 里已经带齐了 androidboot.*，命令行只补 kernel 需要的部分；
# x86 的 boot_params 命令行上限是 2047 字节，别在这里重复 androidboot.*。
$cmdline = (Get-Content $CmdlineFile -Raw).Trim()
$params = (($cmdline -split '\s+') | Where-Object { $_ -and $_ -notmatch '^(console|earlycon)=' }) -join ' '
if ($ConsolePort -eq 'hvc0') {
    $params = "$params console=hvc0"
} elseif ($QuietSerial) {
    $params = (($params -split '\s+') | Where-Object { $_ -notmatch '^(loglevel=|ignore_loglevel$|quiet$|debug$)' }) -join ' '
    $params = "$params console=ttyS0 loglevel=4"
} else {
    $params = "$params console=ttyS0 earlycon=uart8250,io,0x3f8"
}

$gpu = 'backend=2d'
if ($GpuMode -eq 'gfxstream-guest-angle') {
    # Guest ANGLE 不使用宿主 GLES，Win32 窗口由 gfxstream 的 Vulkan swapchain 呈现。
    $gpu = 'backend=gfxstream,context-types=gfxstream-vulkan:gfxstream-composer,egl=false,gles=false,glx=false,vulkan=true,wsi=vulkan,surfaceless=true'
}
$arguments = @(
    '--log-level', $LogLevel, 'run-mp', '--logs-directory', $logDirFull,
    '--cpus', "$Cpus", '--mem', "$MemoryMiB",
    '--vsock', 'cid=3', '--host-guid', 'openwsa',
    '--gpu', "$gpu,displays=[[mode=windowed[$displayWidth,$displayHeight],dpi=[$DisplayDpi,$DisplayDpi],refresh-rate=60]]"
)
if (-not $EnableSandbox) { $arguments += '--disable-sandbox' }
if ($SeparateGpuProcess) {
    $gpuPipe = Get-RunPipe '\\.\pipe\cf-gpu'
    $arguments += @('--vhost-user', "type=gpu,socket=$gpuPipe")
}
if ($BalloonPageReporting) { $arguments += '--balloon-page-reporting' }
if ($ExitStats) { $arguments += '--exit-stats' }
if ($CalibratedTsc) { $arguments += '--force-calibrated-tsc-leaf' }
if ($ControlSocket) { $arguments += @('-s', $ControlSocket) }
if ($WindowTouch) {
    $touchPipe = Get-RunPipe '\\.\pipe\cf-touch'
    $arguments += @('--input', "multi-touch[path=$touchPipe,width=$displayWidth,height=$displayHeight]")
}
foreach ($device in $InputDevice) { $arguments += @('--input', $device) }
$arguments += @($Kernel, '-i', $Initrd, '-p', $params, '--block', "path=$Disk")
foreach ($disk in $ExtraBlock) {
    $blockSpec = $disk
    $diskPath = ($disk -split ',', 2)[0]
    $diskLeaf = Split-Path -Leaf $diskPath
    if (($diskLeaf -ieq 'persistent.cdisk' -or $diskLeaf -ieq 'persistent_composite.img') -and
        $disk -notmatch '(?:^|,)pci-address=') {
        # prepare-whp.py 固定 androidboot.boot_devices 包含 00:14.0，缺少它会找不到 /dev/block/by-name/frp。
        $blockSpec = "$disk,pci-address=00:14.0"
    }
    $arguments += @('--block', "path=$blockSpec")
}

# 控制台：ttyS0（8250）或 /dev/hvc0（virtio-console）。两者在 Windows 上都走命名管道。
# 8250 的宿主到客机输入由 `0009-windows-serial-input.patch` 在设备侧装的一条阻塞重叠读
# 线程提供（`devices/src/serial/sys/windows.rs`），`arch` 里原来那条 20 ms 轮询读者已删。
# 不要加 `stdin=true`：它会把这条唯一的读者关掉，输入就没人读了（见 README 串口一节）。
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
        6 {
            if ($ShellPipe) {
                $arguments += @('--serial', "hardware=virtio-console,num=$i,type=namedpipe,path=$ShellPipe")
            } else {
                $arguments += @('--serial', "hardware=virtio-console,num=$i,type=sink")
            }
        }
        19 { $arguments += @('--serial', "hardware=virtio-console,num=$i,type=namedpipe,path=$sensorsControl") }
        20 { $arguments += @('--serial', "hardware=virtio-console,num=$i,type=namedpipe,path=$sensorsData") }
        default { $arguments += @('--serial', "hardware=virtio-console,num=$i,type=sink") }
    }
}

Set-Content -LiteralPath (Join-Path $logDirFull 'crosvm-args.txt') -Value (ConvertTo-M0ArgumentLine $arguments) -Encoding utf8
$bootLog = Join-Path $logDirFull 'console-input.log'
$consolePrefix = Join-Path $logDirFull 'console'
$reader = New-M0LogReader $(if ($BootProbe) { "$consolePrefix.out.log" } else { $bootLog })
$bootPattern = if ($BootProbe) { '^\[console\] guest sys\.boot_completed=1$' } else { $M0BootPattern }
$scriptRequested = $ConsoleScript -or $ConsoleWatch
$result = [ordered]@{
    log_directory = $logDirFull
    vmm_pid = $null
    started_at = $null
    console_pipe = $consolePipe
    control_pipe = $ControlSocket
    shell_pipe = $ShellPipe
    logcat_pipe = $LogcatPipe
    cpus = $Cpus
    memory_mib = $MemoryMiB
    gpu_mode = $GpuMode
    display_preset = $DisplayPreset
    display_width = $displayWidth
    display_height = $displayHeight
    display_dpi = $DisplayDpi
    separate_gpu_process = [bool]$SeparateGpuProcess
    sandbox_requested = [bool]$EnableSandbox
    balloon_page_reporting = [bool]$BalloonPageReporting
    quiet_serial = [bool]$QuietSerial
    calibrated_tsc = [bool]$CalibratedTsc
    measurement = $null
    console_exit_code = $null
    console_timed_out = $false
    stop_exit_code = $null
    vmm_exited = $false
    vmm_exit_code = $null
    forced_cleanup = $false
    stats_scope = if ($StopAtBoot) { 'through_boot_marker_and_shutdown' } else { 'whole_run' }
    exit_stats = $null
    valid = $false
    error = $null
}
$process = $hostStub = $logcatHost = $consoleDriver = $stop = $null
$leaveRunning = $false
try {
    $hostStub = Start-M0Process 'python' @($SensorsHost, $sensorsControl, $sensorsData) (Join-Path $logDirFull 'sensors-host') -Hidden
    $result.started_at = [DateTimeOffset]::Now.ToString('o')
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $process = Start-M0Process $Crosvm $arguments (Join-Path $logDirFull 'crosvm')
    $result.vmm_pid = $process.Id

    if ($LogcatPipe) {
        $logcatArgs = @($logcatTool, $LogcatPipe, '--out', (Join-Path $logDirFull 'logcat.log'))
        $logcatHost = Start-M0Process 'python' $logcatArgs (Join-Path $logDirFull 'logcat-host') -Hidden
    }

    $consoleArgs = @('-X', 'utf8', '-u', $consoleTool, $consolePipe)
    if ($ConsoleScript) { $consoleArgs += $ConsoleScript }
    $consoleArgs += @('--log', $bootLog, '--artifacts', $logDirFull)
    if ($ConsoleWatch) { $consoleArgs += @('--watch', $ConsoleWatch) }
    if ($ShellPipe) { $consoleArgs += @('--shell-pipe', $ShellPipe) }
    if ($BootProbe) { $consoleArgs += @('--boot-probe', "$Seconds") }
    if (-not $scriptRequested) { $consoleArgs += '--monitor' }
    $consoleDriver = Start-M0Process 'python' $consoleArgs $consolePrefix -Hidden

    if ($Seconds -gt 0) {
        $result.measurement = Watch-M0Run $process $clock $reader $bootPattern $Seconds $StopAfterIdleSeconds $SampleSeconds $consoleDriver
        if ($result.measurement.status -ne 'ok') { throw "采集失败：$($result.measurement.status)" }
        Write-Host ('客机启动标记 {0:N2}s' -f $result.measurement.boot_seconds)
    }
    if ($scriptRequested) {
        $consoleDeadline = [Diagnostics.Stopwatch]::StartNew()
        while (-not $consoleDriver.HasExited -and -not $process.HasExited -and
               $consoleDeadline.Elapsed.TotalSeconds -lt $ConsoleTimeoutSeconds) {
            Start-Sleep -Milliseconds 100
        }
        if ($consoleDriver.HasExited) {
            $result.console_exit_code = $consoleDriver.ExitCode
            if ($result.console_exit_code -ne 0) { throw "控制台退出码 $($result.console_exit_code)" }
        } elseif ($process.HasExited) {
            throw '控制台脚本完成前 VMM 已退出'
        } else {
            $result.console_timed_out = $true
            throw '等待控制台脚本超时'
        }
    }
    if ($KeepRunning) {
        if ($process.HasExited) { throw 'VMM 已提前退出' }
        $leaveRunning = $true
    } else {
        if ($SampleSeconds -eq 0 -and $StopAfterIdleSeconds -gt 0) {
            $stopAt = $result.measurement.boot_seconds + $StopAfterIdleSeconds
            while (-not $process.HasExited -and $clock.Elapsed.TotalSeconds -lt $stopAt) {
                Start-Sleep -Milliseconds 100
            }
        }
        if ($process.HasExited) { throw 'VMM 在请求停止前已退出' }
        $stopClock = [Diagnostics.Stopwatch]::StartNew()
        $stop = Start-M0Process $Crosvm @('stop', $ControlSocket) (Join-Path $logDirFull 'stop')
        if (-not $stop.WaitForExit(1000 * $StopTimeoutSeconds)) { throw 'crosvm stop 超时' }
        $result.stop_exit_code = $stop.ExitCode
        if ($stop.ExitCode -ne 0) { throw "crosvm stop 退出码 $($stop.ExitCode)" }
        $remainingMs = [math]::Max(1000, 1000 * $StopTimeoutSeconds - $stopClock.ElapsedMilliseconds)
        if (-not $process.WaitForExit([int]$remainingMs)) { throw 'VMM 未在停止时限内退出' }
        if ($process.ExitCode -ne 0) { throw "VMM 退出码 $($process.ExitCode)" }
        $result.exit_stats = Read-M0ExitStats (Join-Path $logDirFull 'main_stdout.log')
        if ($ExitStats -and -not $result.exit_stats) { throw 'main_stdout.log 缺少 VM exit 统计表' }
        Write-Host ('VMM 已退出，运行 {0:N2}s' -f $clock.Elapsed.TotalSeconds)
        $result.valid = $Seconds -gt 0
    }
} catch {
    $result.error = $_.Exception.Message
} finally {
    if ($scriptRequested -and $consoleDriver -and $consoleDriver.HasExited) {
        $result.console_exit_code = $consoleDriver.ExitCode
    }
    if ($reader.Reader) { $reader.Reader.Dispose() }
    if (-not $leaveRunning) {
        foreach ($helper in @($stop, $consoleDriver, $logcatHost, $hostStub)) {
            try { Stop-M0ProcessTree $helper } catch { Write-Warning $_ }
        }
        if ($process -and -not $process.HasExited) {
            $result.forced_cleanup = $true
            try { Stop-M0ProcessTree $process } catch { Write-Warning $_ }
        }
    }
    if ($process) {
        $result.vmm_exited = $process.HasExited
        if ($process.HasExited) { $result.vmm_exit_code = $process.ExitCode }
    }
    $result | ConvertTo-Json -Depth 10 | Set-Content -LiteralPath (Join-Path $logDirFull 'run.json') -Encoding utf8
}
if ($result.error) { throw "$($result.error)。日志目录 $logDirFull" }
[pscustomobject]$result
