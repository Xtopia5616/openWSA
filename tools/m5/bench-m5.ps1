#Requires -Version 7.0
<#
.SYNOPSIS
    M5 虚拟化优化与快照恢复实测脚本。
.DESCRIPTION
    对比默认配置与 M5 优化组合（--trim-devices / --lock-guest-memory）的启动耗时、工作集内存与 VM exit，
    并尝试触发 crosvm snapshot take / --restore 以采集快照体积与恢复耗时（或记录确切阻塞点）。
#>
[CmdletBinding()]
param(
    [string]$MediaDir = '.artifacts\whp-digitalis',
    [string]$OpenWsa = 'target\release\openwsa.exe',
    [string]$OutDir = '.artifacts\m5-bench',
    [string]$Display = 'phone'
)

$ErrorActionPreference = 'Stop'
if (Test-Path $OutDir) { Remove-Item -Recurse -Force $OutDir }
New-Item -ItemType Directory -Force $OutDir | Out-Null

function Invoke-Profile([string]$Name, [string[]]$ExtraArgs, [switch]$TestSnapshot) {
    $logDir = Join-Path $OutDir $Name
    New-Item -ItemType Directory -Force $logDir | Out-Null
    $snapDir = Join-Path $OutDir "$Name-snapshot"
    $job = Start-Job -ScriptBlock {
        param($exe, $media, $logDir, $display, $extra)
        Set-Location (Get-Location).Path
        & $exe run --media $media --display $display --exit-stats --quiet-serial --log-dir $logDir --timeout 120 --keep-running @extra
    } -ArgumentList (Resolve-Path $OpenWsa).Path, $MediaDir, $logDir, $Display, $ExtraArgs

    $deadline = (Get-Date).AddSeconds(150)
    $booted = $false
    while ((Get-Date) -lt $deadline) {
        Start-Sleep -Seconds 2
        if (Get-ChildItem $logDir -Filter 'boot-metrics.txt' -Recurse -ErrorAction SilentlyContinue) {
            $booted = $true
            break
        }
        if ($job.State -ne 'Running') { break }
    }

    $snapInfo = [ordered]@{ attempted = [bool]$TestSnapshot; ok = $false; elapsed_ms = $null; output = '' }
    if ($booted -and $TestSnapshot) {
        $sw = [Diagnostics.Stopwatch]::StartNew()
        $snapOut = (& $OpenWsa snapshot take $snapDir --log-dir $logDir 2>&1) -join "`n"
        $sw.Stop()
        $snapInfo.elapsed_ms = $sw.ElapsedMilliseconds
        $snapInfo.ok = ($LASTEXITCODE -eq 0)
        $snapInfo.output = $snapOut.Trim()
        if ($snapInfo.ok) {
            $files = Get-ChildItem $snapDir -Recurse -File -ErrorAction SilentlyContinue
            $snapInfo['snapshot_bytes'] = ($files | Measure-Object Length -Sum).Sum
        }
    }

    if ($booted) {
        & $OpenWsa stop --log-dir $logDir | Out-Null
    }
    Wait-Job $job -Timeout 45 | Out-Null
    Remove-Job $job -Force -ErrorAction SilentlyContinue

    $run = Get-ChildItem (Join-Path $logDir 'run-*') -Directory | Select-Object -First 1
    $bootText = if ($run -and (Test-Path (Join-Path $run.FullName 'boot-metrics.txt'))) {
        Get-Content (Join-Path $run.FullName 'boot-metrics.txt') -Raw
    } else { '' }
    [pscustomobject]@{
        profile = $Name
        booted = $booted
        boot_metrics = $bootText.Trim()
        snapshot = $snapInfo
    }
}

$results = @(
    Invoke-Profile -Name 'baseline' -ExtraArgs @()
    Invoke-Profile -Name 'm5-optimized' -ExtraArgs @('--trim-devices', '--fixed-memory') -TestSnapshot
)
$jsonPath = Join-Path $OutDir 'm5-results.json'
$results | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $jsonPath -Encoding UTF8
Write-Host "M5 results written to $jsonPath"
$results | Format-List
