#requires -Version 7.0
<#
.SYNOPSIS
    在 crosvm 的客机里跑跨 vCPU 时钟测试：每个 vCPU 采 (TSC, CLOCK_MONOTONIC)，拟合
    ns/TSC 斜率并在同一 TSC 时刻比较读数。

.DESCRIPTION
    探针是静态链接的 x86_64 程序（tools/m0/clock-probe.c）。本脚本按 48 KB 一段把
    它的 base64 推进客机的 /data/local/tmp，校验 SHA-256 后执行，再把输出解析成
    clock.json。

    测试不关闭客机自动授时：这项测的是 vCPU 之间的计时一致性，墙钟校时不影响
    单调时钟。运行前提是客机已能起 crosvm 并连上 TCP shell（与其它 M0 采集相同）。

.PARAMETER Build
    用 WSL 里的 gcc 现场编译探针，覆盖 -Probe 指定的文件。
#>
[CmdletBinding()]
param(
    [string]$Crosvm,
    [string]$Prepared = '.m0\prepared-hvc',
    [string]$Disk = '.m0\gd.cdisk',
    [string]$Probe = '.m0\clock-probe',
    [string]$LogDir = '.m0\logs\clock-test',
    [ValidateRange(0.05, 5)][double]$WindowSeconds = 1.5,
    [ValidateRange(0, 120)][int]$GapSeconds = 10,
    [ValidateRange(1, 5)][int]$Repeats = 3,
    [switch]$Build
)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$source = Join-Path $PSScriptRoot 'clock-probe.c'

function ConvertTo-WslPath([string]$Path) {
    $full = [IO.Path]::GetFullPath($Path)
    $drive = $full.Substring(0, 1).ToLowerInvariant()
    '/mnt/' + $drive + ($full.Substring(2) -replace '\\', '/')
}

function Resolve-M0Path([string]$Path) {
    if ([IO.Path]::IsPathRooted($Path)) { return [IO.Path]::GetFullPath($Path) }
    [IO.Path]::GetFullPath((Join-Path $repo $Path))
}

if ($Build) {
    $Probe = Resolve-M0Path $Probe
    $out = ConvertTo-WslPath $Probe
    $src = ConvertTo-WslPath $source
    Write-Host "编译探针：gcc -O2 -static -s -o $out $src"
    & wsl -e sh -c "gcc -O2 -static -s -o '$out' '$src'"
    if ($LASTEXITCODE -ne 0) { throw "WSL 里编译 clock-probe.c 失败（退出码 $LASTEXITCODE）" }
}
$Probe = Resolve-M0Path $Probe
if (-not (Test-Path -LiteralPath $Probe)) {
    throw "找不到探针 $Probe；先加 -Build，或在 WSL 里执行 gcc -O2 -static -s -o $Probe tools/m0/clock-probe.c"
}
if (-not $Crosvm) { $Crosvm = Join-Path $repo '.m0/src/crosvm/target/release/crosvm.exe' }
$Crosvm = (Resolve-Path -LiteralPath $Crosvm).Path
$Prepared = (Resolve-Path -LiteralPath $Prepared).Path
$Disk = (Resolve-Path -LiteralPath $Disk).Path
if (-not (Test-Path -LiteralPath $LogDir)) { New-Item -ItemType Directory -Path $LogDir | Out-Null }

$binary = [IO.File]::ReadAllBytes($Probe)
$sha = (Get-FileHash -LiteralPath $Probe -Algorithm SHA256).Hash.ToLowerInvariant()
$b64 = [Convert]::ToBase64String($binary)

$scriptPath = Join-Path ([IO.Path]::GetTempPath()) ("clock-test-{0}.script" -f [guid]::NewGuid().ToString('N'))
$lines = [System.Collections.Generic.List[string]]::new()
$lines.Add('# 跨 vCPU 时钟测试：推送静态探针并执行（由 tools/m0/clock-test.ps1 生成）')
$lines.Add('expect ^\[\s*\d+\.\d+\]\s+init:\s+processing\s+action\s+\(sys\.boot_completed=1\)\s+from --timeout 300')
$lines.Add('waitinput 120')
$lines.Add('netshell')
$lines.Add('wait 20')
$lines.Add('run settings get global auto_time || true')
$lines.Add('run cat /sys/devices/system/clocksource/clocksource0/current_clocksource || true')
$lines.Add('run rm -f /data/local/tmp/clock-probe.b64 /data/local/tmp/clock-probe || true')
$chunk = 48000
for ($i = 0; $i -lt $b64.Length; $i += $chunk) {
    $lines.Add('run echo ' + $b64.Substring($i, [Math]::Min($chunk, $b64.Length - $i)) + ' >> /data/local/tmp/clock-probe.b64')
}
$lines.Add('run base64 -d /data/local/tmp/clock-probe.b64 > /data/local/tmp/clock-probe || true')
$lines.Add('run chmod 755 /data/local/tmp/clock-probe || true')
$lines.Add('run sha256sum /data/local/tmp/clock-probe || true')
$lines.Add(('run /data/local/tmp/clock-probe {0} {1} || true' -f $WindowSeconds, $GapSeconds))
foreach ($i in 2..$Repeats) {
    $lines.Add(('run /data/local/tmp/clock-probe {0} {1} || true' -f $WindowSeconds, $GapSeconds))
}
$lines.Add('quit')
$lines | Set-Content -LiteralPath $scriptPath -Encoding utf8

$options = @{
    Crosvm = $Crosvm
    Kernel = Join-Path $Prepared 'kernel'
    Initrd = Join-Path $Prepared 'initrd-ttyS0.img'
    CmdlineFile = Join-Path $Prepared 'cmdline-net.txt'
    Disk = $Disk
    LogDir = $LogDir
    ConsolePort = 'ttyS0'
    DisplayPreset = 'Legacy'
    ConsoleScript = $scriptPath
    Seconds = 420
}
try {
    & (Join-Path $repo 'vmm/crosvm/run-direct.ps1') @options | Out-Null
} finally {
    Remove-Item -LiteralPath $scriptPath -ErrorAction SilentlyContinue
}

$batch = Get-ChildItem -LiteralPath $LogDir -Directory | Sort-Object LastWriteTime -Descending | Select-Object -First 1
$log = Join-Path $batch.FullName 'console.out.log'
if (-not (Test-Path -LiteralPath $log)) { throw "没有找到 $log" }
$text = Get-Content -LiteralPath $log -Raw

$guestSha = [regex]::Match($text, '(?m)^([0-9a-f]{64})\s+/data/local/tmp/clock-probe\s*$').Groups[1].Value
if ($guestSha -and $guestSha -ne $sha) { throw "推进客机的探针 SHA-256 不一致：$guestSha ≠ $sha" }

$autoTime = [regex]::Match($text, '(?m)^\[console\] \$ settings get global auto_time.*\r?\n(.*)\r?$').Groups[1].Value.Trim()
$clockSource = [regex]::Match($text, '(?m)^\[console\] \$ cat /sys/devices/system/clocksource.*\r?\n(.*)\r?$').Groups[1].Value.Trim()

$rows = foreach ($m in [regex]::Matches($text, '(?m)^cpu(\d+) round(\d+) samples=(\d+) kept=(\d+) span_ms=([\d.]+) slope_ns_per_cycle=([\d.]+) mhz=([\d.]+) slope_ppm=(-?[\d.]+) offset_ns=(-?[\d.]+) maxres_ns=([\d.]+)\s*$')) {
    [pscustomobject]@{
        cpu = [int]$m.Groups[1].Value
        round = [int]$m.Groups[2].Value
        samples = [int]$m.Groups[3].Value
        kept = [int]$m.Groups[4].Value
        span_ms = [double]$m.Groups[5].Value
        slope_ns_per_cycle = [double]$m.Groups[6].Value
        mhz = [double]$m.Groups[7].Value
        slope_ppm = [double]$m.Groups[8].Value
        offset_ns = [double]$m.Groups[9].Value
        maxres_ns = [double]$m.Groups[10].Value
    }
}
if (-not $rows) { throw "客机没有输出探针结果；控制台日志在 $log" }

$summary = [ordered]@{
    batch = $batch.Name
    probe_sha256 = $sha
    guest_sha256 = $guestSha
    guest_auto_time = $autoTime
    guest_clocksource = $clockSource
    samples = @($rows)
}
$json = $summary | ConvertTo-Json -Depth 5
$json | Set-Content -LiteralPath (Join-Path $batch.FullName 'clock.json')
$rows | Format-Table cpu, round, samples, kept, span_ms, mhz, slope_ppm, offset_ns, maxres_ns -AutoSize | Out-String | Write-Host

$worstPpm = ($rows | Where-Object cpu -ne 0 | ForEach-Object { [math]::Abs($_.slope_ppm) } | Measure-Object -Maximum).Maximum
$worstOffset = ($rows | Where-Object cpu -ne 0 | ForEach-Object { [math]::Abs($_.offset_ns) } | Measure-Object -Maximum).Maximum
Write-Host ("最大斜率差 {0:N2} ppm；最大 vCPU 间偏移 {1:N1} ns；结果见 {2}" -f $worstPpm, $worstOffset, (Join-Path $batch.FullName 'clock.json'))


