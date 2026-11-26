#requires -Version 7.0
<#
.SYNOPSIS
    用 crosvm 的 WHP 后端启动一个由 assemble_cvd 准备好的 Cuttlefish 实例。

.DESCRIPTION
    复现 Cuttlefish 在 Linux 上给 crosvm 的参数：U-Boot BIOS、pflash、三块
    virtio-blk 和两路串口。Windows 下 crosvm 需要 run-mp；直连内核的路径不在
    这个脚本里。

    使用 0011 补丁构建的 crosvm 可在 virtio 1 上读取 uboot_env。当前 AVB
    还需要 Cuttlefish 的 OEM lock 宿主服务。

.PARAMETER Crosvm
    crosvm.exe 路径。

.PARAMETER InstanceDir
    assemble_cvd 生成的实例目录（含 pflash.img、overlay.img 等）。

.PARAMETER Bootloader
    bootloader.crosvm 路径。

.PARAMETER LogDir
    输出目录。

.PARAMETER ReadOnlyDisks
    只读挂载三块 virtio-blk，并在日志目录使用 pflash 的副本。

.PARAMETER Seconds
    运行多少秒后强制结束；0 表示一直运行到进程退出。
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Crosvm,
    [Parameter(Mandatory)][string]$InstanceDir,
    [string]$Bootloader = '',
    [string]$LogDir = (Join-Path (Get-Location) 'crosvm-logs'),
    [int]$Cpus = 2,
    [int]$MemoryMiB = 4096,
    [ValidateRange(0,2147483)][int]$Seconds = 60,
    [switch]$ReadOnlyDisks,
    [switch]$DisableSandbox,
    [switch]$ExitStats
)

$ErrorActionPreference = 'Stop'
$InstanceDir = (Resolve-Path $InstanceDir).Path
if (-not $Bootloader) {
    $Bootloader = Join-Path (Split-Path (Split-Path $InstanceDir -Parent) -Parent) '..\etc\bootloader_x86_64\bootloader.crosvm'
}
$Bootloader = (Resolve-Path $Bootloader).Path
New-Item -ItemType Directory -Force $LogDir | Out-Null
$LogDir = (Resolve-Path -LiteralPath $LogDir).Path
$pflash = Join-Path $InstanceDir 'pflash.img'
$blockOptions = ''
if ($ReadOnlyDisks) {
    $copy = Join-Path $LogDir "pflash-$([guid]::NewGuid().ToString('N')).img"
    Copy-Item -LiteralPath $pflash -Destination $copy
    $pflash = $copy
    # The Windows backend cannot mark a file sparse through a read-only handle.
    $blockOptions = ',ro=true,sparse=false'
}

$args = @(
    '--log-level', 'INFO', 'run-mp',
    '--logs-directory', $LogDir,
    '--cpus', "$Cpus", '--mem', "$MemoryMiB",
    '--bios', $Bootloader,
    '--pflash', "path=$pflash",
    '--block', "path=$(Join-Path $InstanceDir 'overlay.img'),pci-address=00:13.0$blockOptions",
    '--block', "path=$(Join-Path $InstanceDir 'persistent_composite.img'),pci-address=00:14.0$blockOptions",
    '--block', "path=$(Join-Path $InstanceDir 'sdcard.img'),pci-address=00:15.0$blockOptions",
    '--serial', "hardware=virtio-console,num=1,type=file,path=$(Join-Path $LogDir 'console.log'),console=true",
    '--serial', "hardware=serial,num=1,type=file,path=$(Join-Path $LogDir 'early.log'),earlycon=true"
)
if ($DisableSandbox) { $args += '--disable-sandbox' }
if ($ExitStats) { $args += '--exit-stats' }

$psi = [System.Diagnostics.ProcessStartInfo]::new()
$psi.FileName = (Resolve-Path $Crosvm).Path
$psi.UseShellExecute = $false
foreach ($a in $args) { [void]$psi.ArgumentList.Add($a) }
$process = [System.Diagnostics.Process]::Start($psi)
Write-Host "crosvm pid $($process.Id)，日志 $LogDir"

if ($Seconds -gt 0 -and -not $process.WaitForExit($Seconds * 1000)) {
    & taskkill.exe /PID $process.Id /T /F 2>$null | Out-Null
    Write-Host "已结束（$Seconds 秒）"
} else {
    $process.WaitForExit()
    Write-Host "crosvm 退出码 $($process.ExitCode)"
}
