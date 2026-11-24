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

.PARAMETER Kernel
    prepared 目录里的 kernel（从 boot.img 解出）。

.PARAMETER Initrd
    prepared 目录里的 initrd.img。

.PARAMETER CmdlineFile
    prepared 目录里的 cmdline.txt。

.PARAMETER Disk
    composite disk 描述文件（crosvm create_composite 生成）。

.PARAMETER LogDir
    日志与串口输出目录。

.PARAMETER ExtraBlock
    额外挂载的块设备镜像，可重复。

.PARAMETER Seconds
    观察到 sys.boot_completed=1 之后最多再等多少秒；0 表示一直运行。

.EXAMPLE
    ./run-direct.ps1 -Kernel ..\..\.m0\prepared\kernel `
        -Initrd ..\..\.m0\prepared\initrd.img `
        -CmdlineFile ..\..\.m0\prepared\cmdline.txt `
        -Disk ..\..\.m0\gd.cdisk
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Kernel,
    [Parameter(Mandatory)][string]$Initrd,
    [Parameter(Mandatory)][string]$CmdlineFile,
    [Parameter(Mandatory)][string]$Disk,
    [string]$Crosvm = './crosvm.exe',
    [string]$LogDir = (Join-Path (Get-Location) 'crosvm-logs'),
    [string]$SensorsHost = (Join-Path $PSScriptRoot '../../tools/m0/sensors-host.py'),
    [string[]]$ExtraBlock = @(),
    [int]$Cpus = 2,
    [int]$MemoryMiB = 4096,
    [int]$Seconds = 600,
    [string]$SerialConsolePipe = '\\.\pipe\cf-console',
    [switch]$KeepRunning,
    [switch]$ExitStats
)
$ErrorActionPreference = 'Stop'

New-Item -ItemType Directory -Force $LogDir | Out-Null
$sensorsControl = '\\.\pipe\cf-sensors-control'
$sensorsData = '\\.\pipe\cf-sensors-data'

$host_stub = Start-Process -FilePath 'python' `
    -ArgumentList @($SensorsHost, $sensorsControl, $sensorsData) `
    -RedirectStandardOutput (Join-Path $LogDir 'sensors-host.out.log') `
    -RedirectStandardError (Join-Path $LogDir 'sensors-host.err.log') `
    -PassThru -WindowStyle Hidden
Write-Host "sensors-host pid $($host_stub.Id)"

$cmdline = (Get-Content $CmdlineFile -Raw).Trim() -replace '\s*\bbootconfig\b', ''
$androidboot = [ordered]@{
    'androidboot.hardware'                                        = 'cutf_cvm'
    'androidboot.slot_suffix'                                     = '_a'
    'androidboot.force_normal_boot'                               = '1'
    'androidboot.fstab_suffix'                                    = 'cf.f2fs.hctr2'
    'androidboot.serialno'                                        = 'OPENWSA0001'
    'androidboot.setupwizard_mode'                                = 'DISABLED'
    'androidboot.enable_bootanimation'                            = '0'
    'androidboot.hw_timeout_multiplier'                           = '3'
    'androidboot.hardware.hwcomposer'                             = 'ranchu'
    'androidboot.hardware.hwcomposer.display_finder_mode'         = 'drm'
    'androidboot.hardware.hwcomposer.display_framebuffer_format'  = 'rgba'
    'androidboot.hardware.gralloc'                                = 'minigbm'
    'androidboot.hardware.egl'                                    = 'angle'
    'androidboot.hardware.vulkan'                                 = 'pastel'
    'androidboot.vendor.apex.com.android.hardware.keymint'        = 'com.android.hardware.keymint.rust_nonsecure'
    'androidboot.vendor.apex.com.android.hardware.gatekeeper'     = 'com.android.hardware.gatekeeper.nonsecure'
    'androidboot.vendor.apex.com.android.hardware.graphics.composer' = 'com.android.hardware.graphics.composer.ranchu'
    'androidboot.vbmeta.device'                                   = 'PARTUUID=6305e1b6-def1-5f6f-b3cf-7def62f3504c'
    'androidboot.vbmeta.avb_version'                              = '1.2'
    'androidboot.vbmeta.device_state'                             = 'unlocked'
    'androidboot.vbmeta.hash_alg'                                 = 'sha256'
    'androidboot.veritymode'                                      = 'enforcing'
    'androidboot.verifiedbootstate'                               = 'orange'
    'androidboot.boot_devices'                                    = 'pci0000:00/0000:00:01.0'
    'androidboot.ddr_size'                                        = "$($MemoryMiB)MB"
    'androidboot.lcd_density'                                     = '280'
    'androidboot.console'                                         = 'ttyS0'
    'androidboot.serialconsole'                                   = '1'
    'androidboot.hypervisor.vm.supported'                         = '0'
    'androidboot.hypervisor.protected_vm.supported'               = '0'
}
$params = $cmdline + ' ' + (($androidboot.GetEnumerator() | ForEach-Object { "$($_.Key)=$($_.Value)" }) -join ' ')

$arguments = @(
    '--log-level', 'INFO', 'run-mp', '--logs-directory', $LogDir,
    '--cpus', "$Cpus", '--mem', "$MemoryMiB", '--disable-sandbox',
    '--vsock', 'cid=3', '--host-guid', 'openwsa',
    '--gpu', 'backend=2d,displays=[[mode=windowed[720,1280],dpi=[280,280],refresh-rate=60]]'
)
if ($ExitStats) { $arguments += '--exit-stats' }
$arguments += @(
    $Kernel, '-i', $Initrd, '-p', $params,
    '--block', "path=$Disk"
)
foreach ($disk in $ExtraBlock) { $arguments += @('--block', "path=$disk") }

# ttyS0 = Android 的 console shell（命名管道，便于注入命令）。
$arguments += @('--serial', "hardware=serial,num=1,type=namedpipe,path=$SerialConsolePipe,console=true")

# /dev/hvc0..hvc19：顺序必须与 Cuttlefish 的 vm_manager 一致。
for ($i = 1; $i -le 20; $i++) {
    switch ($i) {
        1  { $arguments += @('--serial', "hardware=virtio-console,num=$i,type=file,path=$LogDir\hvc0.log,console=true") }
        3  { $arguments += @('--serial', "hardware=virtio-console,num=$i,type=file,path=$LogDir\logcat.log") }
        19 { $arguments += @('--serial', "hardware=virtio-console,num=$i,type=namedpipe,path=$sensorsControl") }
        20 { $arguments += @('--serial', "hardware=virtio-console,num=$i,type=namedpipe,path=$sensorsData") }
        default { $arguments += @('--serial', "hardware=virtio-console,num=$i,type=sink") }
    }
}

$started = Get-Date
$process = Start-Process -FilePath $Crosvm -ArgumentList $arguments -PassThru -WindowStyle Hidden
Write-Host "crosvm pid $($process.Id)"

$deadline = (Get-Date).AddSeconds($Seconds)
while ((Get-Date) -lt $deadline) {
    Start-Sleep -Seconds 5
    if ((Test-Path (Join-Path $LogDir 'hvc0.log')) -and
        (Select-String -Path (Join-Path $LogDir 'hvc0.log') -Pattern 'sys.boot_completed=1' -Quiet -ErrorAction SilentlyContinue)) {
        Write-Host ("sys.boot_completed=1（进程启动后 {0:N1}s）" -f ((Get-Date) - $started).TotalSeconds)
        break
    }
    if (-not (Get-Process -Id $process.Id -ErrorAction SilentlyContinue)) {
        Write-Warning 'crosvm 已退出'
        break
    }
}

if (-not $KeepRunning) {
    Get-Process -Id $process.Id -ErrorAction SilentlyContinue | Stop-Process -Force
    Get-Process -Id $host_stub.Id -ErrorAction SilentlyContinue | Stop-Process -Force
}
