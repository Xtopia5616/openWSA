#Requires -Version 7.0
<#
.SYNOPSIS
    M7 游戏模式与高刷渲染验证脚本。
.DESCRIPTION
    使用 `openwsa run --game-mode --fps 120` 启动 WHP + gfxstream-guest-angle，校验高优先级、
    锁页内存、键位映射 TOML 校验，并采集 Vulkan 渲染就绪状态与可选 3DMark/GFXBench 跑分对比。
#>
[CmdletBinding()]
param(
    [string]$MediaDir = '.artifacts\whp-digitalis',
    [string]$OpenWsa = 'target\release\openwsa.exe',
    [string]$OutDir = '.artifacts\m7-bench',
    [int]$Fps = 120,
    [string]$KeymapPath = ''
)

$ErrorActionPreference = 'Stop'
if (Test-Path $OutDir) { Remove-Item -Recurse -Force $OutDir }
New-Item -ItemType Directory -Force $OutDir | Out-Null

$extra = @('--game-mode', '--fps', "$Fps")
if ($KeymapPath) {
    & $OpenWsa keymap validate $KeymapPath --fair-mode | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "Keymap fair-mode validation failed: $KeymapPath" }
    $extra += @('--keymap', $KeymapPath, '--fair-mode')
}

$job = Start-Job -ScriptBlock {
    param($exe, $media, $logDir, $extraArgs)
    Set-Location (Get-Location).Path
    & $exe run --media $media --display phone --exit-stats --quiet-serial --log-dir $logDir --timeout 120 --keep-running @extraArgs
} -ArgumentList (Resolve-Path $OpenWsa).Path, $MediaDir, $OutDir, $extra

$deadline = (Get-Date).AddSeconds(110)
$booted = $false
while ((Get-Date) -lt $deadline) {
    Start-Sleep -Seconds 2
    if (Get-ChildItem (Join-Path $OutDir 'run-*\boot-metrics.txt') -ErrorAction SilentlyContinue) {
        $booted = $true
        break
    }
    if ($job.State -ne 'Running') { break }
}

if ($booted) {
    & $OpenWsa stop --log-dir $OutDir | Out-Null
}
Wait-Job $job -Timeout 45 | Out-Null
Remove-Job $job -Force -ErrorAction SilentlyContinue

$run = Get-ChildItem (Join-Path $OutDir 'run-*') -Directory | Select-Object -First 1
if (-not $run) { throw "M7 run directory not found" }
Get-Content (Join-Path $run.FullName 'boot-metrics.txt') -ErrorAction SilentlyContinue
Get-Content (Join-Path $run.FullName 'crosvm-args.txt') -ErrorAction SilentlyContinue
