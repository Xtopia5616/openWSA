#requires -Version 7.0
<#
.SYNOPSIS
    启动 gameDroid 等前台 VMM，并从本轮 stdout 采集启动与空闲基线。
.DESCRIPTION
    每轮在 LogDir 下创建独立目录。Executable 的 stdout 须包含客机 init 日志。
    crosvm 使用 vmm/crosvm/run-direct.ps1，它会在同一轮采集并请求有序退出。
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Executable,
    [string[]]$Arguments = @(),
    [string]$LogDir = '.m0/logs/measure',
    [string]$WorkingDirectory,
    [ValidateRange(0,86400)][int]$SampleSeconds = 20,
    [ValidateRange(0,86400)][int]$IdleDelaySeconds = 0,
    [ValidateRange(1,86400)][int]$TimeoutSeconds = 300,
    [string]$Label = 'run'
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'measurement.ps1')

$run = New-M0RunDirectory $LogDir
Write-Host "日志目录 $run"
$prefix = Join-Path $run 'vmm'
$reader = New-M0LogReader "$prefix.out.log"
$result = [ordered]@{
    label = $Label
    started_at = $null
    pid = $null
    log_directory = $run
    measurement = $null
    vmm_exited = $false
    vmm_exit_code = $null
    forced_cleanup = $false
    valid = $false
    error = $null
}
$process = $null
try {
    $result.started_at = [DateTimeOffset]::Now.ToString('o')
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $process = Start-M0Process $Executable $Arguments $prefix -WorkingDirectory $WorkingDirectory
    $result.pid = $process.Id
    $result.measurement = Watch-M0Run $process $clock $reader $M0BootPattern $TimeoutSeconds $IdleDelaySeconds $SampleSeconds
    if ($result.measurement.status -ne 'ok') { throw "采集失败：$($result.measurement.status)" }
} catch {
    $result.error = $_.Exception.Message
} finally {
    if ($reader.Reader) { $reader.Reader.Dispose() }
    if ($process) {
        if (-not $process.HasExited) {
            $result.forced_cleanup = $true
            try { Stop-M0ProcessTree $process } catch { $result.error = $_.Exception.Message }
        }
        $result.vmm_exited = $process.HasExited
        if ($process.HasExited) { $result.vmm_exit_code = $process.ExitCode }
    }
    if (-not $result.vmm_exited -and -not $result.error) { $result.error = 'VMM 未退出' }
    $result.valid = -not $result.error -and $result.vmm_exited
    $result | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath (Join-Path $run 'measure.json') -Encoding utf8
}
if (-not $result.valid) { throw "$($result.error)。日志目录 $run" }
[pscustomobject]$result
