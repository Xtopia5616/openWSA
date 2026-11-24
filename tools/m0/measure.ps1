#requires -Version 7.0
<#
.SYNOPSIS
    采集一次 M0 基线运行：启动标记时间、进程 CPU 与内存、日志中的计数器。

.DESCRIPTION
    不启动虚拟机，只读取正在运行（或刚结束）的 VMM 进程与其串口/内核日志。
    启动 VMM 之后立刻运行本脚本；它按以下顺序工作：

    1. 记录开始时间；
    2. 每秒轮询日志，命中 -Markers 中的文本时记录该文本首次出现的墙钟时间；
    3. 在最后 -SampleSeconds 秒内采样进程的累计 CPU 时间，算出空闲窗口内的
       平均 CPU 占用（单核百分比与整机百分比）；
    4. 从日志中提取 -Counters 里的 key=value 计数（例如 crosvm 的 exit-stats）；
    5. 输出 Markdown 表和 JSON，供 docs/status 使用。

    参数中的进程名默认为 crosvm。多次运行时请用 -Label 区分。

.PARAMETER LogPath
    VMM 的串口或内核日志路径。crosvm 用 --serial type=file 输出到这里。

.PARAMETER Markers
    按顺序观察的启动标记。命中的标记会记录“从脚本开始到首次出现”的墙钟时间。

.PARAMETER Counters
    从日志提取的正则，默认抓 `key=value` 形式的整数计数。

.PARAMETER SampleSeconds
    空闲采样窗口，默认 20 秒。M0 的稳定空闲值应在启动后的收尾负载过去以后再采，
    配合 -IdleDelaySeconds 使用（建议 120–180 秒）。

.PARAMETER IdleDelaySeconds
    看到 -IdleMarker 之后先等这么久再开始采样，默认 0。启动后的首次整理会让 CPU
    偏高，M0 记录的是稳定空闲值，不是这个峰值。

.PARAMETER TimeoutSeconds
    最长观察时间，默认 300 秒。

.PARAMETER Label
    输出中的数据标签，例如 crosvm-direct 或 gamedroid-bvmm。

.EXAMPLE
    ./measure.ps1 -Label crosvm -LogPath ..\..\.m0\logs\direct\console.log -SampleSeconds 20
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$LogPath,
    [string[]]$Markers = @(
        'Linux version',
        'Run /init as init process',
        'init: init second stage started',
        'init: starting service ''zygote''',
        'sys.boot_completed=1'
    ),
    [string]$CounterPattern = '(?<key>[A-Za-z0-9_.-]+)=(?<value>\d+)',
    [int]$SampleSeconds = 20,
    [int]$IdleDelaySeconds = 0,
    [int]$TimeoutSeconds = 300,
    [string]$IdleMarker = 'sys.boot_completed=1',
    [string]$ProcessName = 'crosvm',
    [string]$Label = 'run',
    [string]$OutputPath
)

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.Encoding]::UTF8

$start = Get-Date
$markerHits = [ordered]@{}
foreach ($marker in $Markers) { $markerHits[$marker] = $null }
$counters = @{}
$lastSize = -1
$lastSample = $null
$idleStart = $null
$sampleStart = $null
$sampleCpu = 0.0
$idleCpu = $null
$peakWorkingSet = 0

function Get-VmmCpu ([string]$name) {
    $procs = @(Get-Process -Name $name -ErrorAction SilentlyContinue)
    if ($procs.Count -eq 0) { return $null }
    $cpu = ($procs | Measure-Object -Property CPU -Sum).Sum
    $ws = ($procs | Measure-Object -Property WorkingSet64 -Sum).Sum
    [pscustomobject]@{ Cpu = [double]$cpu; WorkingSet = [double]$ws; Count = $procs.Count }
}

$deadline = $start.AddSeconds($TimeoutSeconds)
while ((Get-Date) -lt $deadline) {
    if (Test-Path $LogPath) {
        $item = Get-Item $LogPath
        if ($item.Length -ne $lastSize) {
            $lastSize = $item.Length
            $text = Get-Content $LogPath -Raw -ErrorAction SilentlyContinue
            if ($text) {
                foreach ($marker in $Markers) {
                    if ($null -eq $markerHits[$marker] -and $text.Contains($marker)) {
                        $markerHits[$marker] = ((Get-Date) - $start).TotalSeconds
                    }
                }
            }
        }
    }

    $sample = Get-VmmCpu $ProcessName
    if ($sample) {
        if ($sample.WorkingSet -gt $peakWorkingSet) { $peakWorkingSet = $sample.WorkingSet }
        if ($null -ne $markerHits[$IdleMarker] -and $null -eq $idleStart) {
            $idleStart = Get-Date
        }
        if ($null -ne $idleStart) {
            $sinceBoot = ((Get-Date) - $idleStart).TotalSeconds
            if ($null -eq $sampleStart -and $sinceBoot -ge $IdleDelaySeconds) {
                # Wait out the post-boot settling, then open the sampling window.
                $sampleStart = Get-Date
                $sampleCpu = $sample.Cpu
            } elseif ($null -ne $sampleStart) {
                $window = ((Get-Date) - $sampleStart).TotalSeconds
                if ($window -ge $SampleSeconds) {
                    $idleCpu = (($sample.Cpu - $sampleCpu) / $window) * 100.0
                    break
                }
            }
        }
        $lastSample = $sample
    }

    if ($null -eq (Get-VmmCpu $ProcessName) -and $lastSample) { break }
    Start-Sleep -Seconds 1
}

if (Test-Path $LogPath) {
    $text = Get-Content $LogPath -Raw
    foreach ($m in [regex]::Matches($text, $CounterPattern)) {
        $counters[$m.Groups['key'].Value] = [int64]$m.Groups['value'].Value
    }
}

$cores = [Environment]::ProcessorCount
$idleWindow = if ($null -ne $sampleStart -and $null -ne $idleCpu) { $SampleSeconds } else { $null }
$result = [ordered]@{
    label = $Label
    started_at = $start.ToString('o')
    log = (Resolve-Path $LogPath).Path
    markers_seconds = $markerHits
    idle_delay_seconds = $IdleDelaySeconds
    idle_window_seconds = $idleWindow
    idle_cpu_percent_one_core = if ($null -ne $idleCpu) { [math]::Round($idleCpu, 2) } else { $null }
    idle_cpu_percent_machine = if ($null -ne $idleCpu) { [math]::Round($idleCpu / $cores, 2) } else { $null }
    logic_cores = $cores
    peak_working_set_mib = [math]::Round($peakWorkingSet / 1MB, 1)
    counters = $counters
}
$json = $result | ConvertTo-Json -Depth 5
if ($OutputPath) {
    $json | Set-Content -Encoding utf8 $OutputPath
}

Write-Host "M0 基线：$Label"
Write-Host ''
foreach ($marker in $markerHits.Keys) {
    $value = $markerHits[$marker]
    if ($null -eq $value) {
        Write-Host ("  [ ] {0}" -f $marker)
    } else {
        Write-Host ("  [{0,8:N2}s] {1}" -f $value, $marker)
    }
}
Write-Host ''
if ($null -ne $idleCpu) {
    Write-Host ("空闲 CPU：{0:N2}%（单核）/ {1:N2}%（整机，{2} 逻辑核）" -f $idleCpu, ($idleCpu / $cores), $cores)
} else {
    Write-Host '空闲 CPU：未采集到（进程已退出或未等到启动标记）'
}
Write-Host ("峰值工作集：{0:N1} MiB" -f ($peakWorkingSet / 1MB))
if ($counters.Count -gt 0) {
    Write-Host '日志计数：'
    foreach ($key in $counters.Keys) { Write-Host ("  {0}={1}" -f $key, $counters[$key]) }
}
Write-Host ''
Write-Host $json
