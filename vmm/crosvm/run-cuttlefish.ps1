#requires -Version 7.0
<#
.SYNOPSIS
    用 crosvm 的 WHP 后端启动一个由 assemble_cvd 准备好的 Cuttlefish 实例。

.DESCRIPTION
    复现 Cuttlefish 在 Linux 上给 crosvm 的参数：U-Boot BIOS、pflash、三块
    virtio-blk 和两路串口。Windows 下 crosvm 需要 run-mp；直连内核的路径不在
    这个脚本里。

    已知问题见 README：U-Boot 找不到 virtio 1 上的 uboot_env，这条路径在 M0
    中没有完成 Android 启动。脚本保留下来是为了继续排查和对照。

.PARAMETER Crosvm
    crosvm.exe 路径。

.PARAMETER InstanceDir
    assemble_cvd 生成的实例目录（含 pflash.img、overlay.img 等）。

.PARAMETER Bootloader
    bootloader.crosvm 路径。

.PARAMETER LogDir
    输出目录。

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
    [int]$Seconds = 60,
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

$args = @(
    '--log-level', 'INFO', 'run-mp',
    '--logs-directory', $LogDir,
    '--cpus', "$Cpus", '--mem', "$MemoryMiB",
    '--bios', $Bootloader,
    '--pflash', "path=$(Join-Path $InstanceDir 'pflash.img')",
    '--block', "path=$(Join-Path $InstanceDir 'overlay.img'),pci-address=00:13.0",
    '--block', "path=$(Join-Path $InstanceDir 'persistent_composite.img'),pci-address=00:14.0",
    '--block', "path=$(Join-Path $InstanceDir 'sdcard.img'),pci-address=00:15.0",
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

if ($Seconds -gt 0) {
    Start-Sleep -Seconds $Seconds
    & taskkill.exe /PID $process.Id /T /F 2>$null | Out-Null
    Write-Host "已结束（$Seconds 秒）"
} else {
    $process.WaitForExit()
    Write-Host "crosvm 退出码 $($process.ExitCode)"
}
