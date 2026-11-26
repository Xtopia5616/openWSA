#requires -Version 7.0
<#
.SYNOPSIS
    依次运行 crosvm / gameDroid 的 Geekbench 5 基线，默认各三轮。
.DESCRIPTION
    两边使用同一份已安装 Geekbench 5.4.1 并接受 EULA 的 userdata。
    每轮重置可写磁盘组件，记录 guest fingerprint、APK、归档和 VMM 的 SHA-256。
    CrosvmDiskSpec 是 CompositeDisk 文本 proto，组件路径须为绝对路径。
    HostAddress 是 gameDroid NAT 可访问的本机 IPv4 地址。
    跑分前关闭客机自动授时；每轮记录客机墙钟跳变，跳变超过 1 s 或授时没有关闭时该轮无效。
    批次开头用 host-clock.ps1 采样宿主时钟偏差与 W32Time 状态，写进 inputs.json 的
    host_clock；偏差超过容差时告警，不改变本轮是否计入。
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Crosvm,
    [Parameter(Mandatory)][string]$GameDroid,
    [Parameter(Mandatory)][string]$Archive,
    [Parameter(Mandatory)][string]$Fingerprint,
    [Parameter(Mandatory)][string]$Apk,
    [Parameter(Mandatory)][string]$GameDroidPrepared,
    [Parameter(Mandatory)][string]$CrosvmPrepared,
    [Parameter(Mandatory)][string]$CrosvmDiskSpec,
    [Parameter(Mandatory)][string]$CompositeDiskProto,
    [Parameter(Mandatory)][string]$Protoc,
    [Parameter(Mandatory)][ipaddress]$HostAddress,
    [ValidateRange(1024,65535)][int]$PortalPort = 8099,
    [ValidateRange(1,30)][int]$Repeats = 3,
    [ValidateSet('crosvm','gamedroid')][string[]]$VmmOrder = @('crosvm','gamedroid'),
    [switch]$CalibratedTsc,
    [switch]$SkipHostClock,
    [string]$LogDir = '.m0/logs/geekbench'
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'measurement.ps1')
$repo = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$Crosvm = (Resolve-Path -LiteralPath $Crosvm).Path
$GameDroid = (Resolve-Path -LiteralPath $GameDroid).Path
$GameDroidPrepared = (Resolve-Path -LiteralPath $GameDroidPrepared).Path
$CrosvmPrepared = (Resolve-Path -LiteralPath $CrosvmPrepared).Path
$CompositeDiskProto = (Resolve-Path -LiteralPath $CompositeDiskProto).Path
$Protoc = (Resolve-Path -LiteralPath $Protoc).Path
$protoDir = Split-Path -Parent $CompositeDiskProto
$batch = New-M0RunDirectory $LogDir
Write-Host "跑分目录 $batch"
$scratch = New-Item -ItemType Directory -Path (Join-Path $batch 'scratch')
$layout = @(Get-Content -LiteralPath (Join-Path $GameDroidPrepared 'os.layout'))
$diskSpec = Get-Content -LiteralPath $CrosvmDiskSpec -Raw

$components = @{}
foreach ($row in $layout) {
    if ($row -match '^\d+ rw (.+)$') {
        $source = $Matches[1] -replace '^\\\\\?\\', ''
        if (-not [IO.Path]::IsPathRooted($source)) { $source = Join-Path $GameDroidPrepared $source }
        $components[(Split-Path -Leaf $source)] = (Resolve-Path -LiteralPath $source).Path
    }
}
if (-not $components.ContainsKey('userdata.img')) { throw 'os.layout 缺少可写 userdata.img' }
foreach ($name in 'userdata.img','misc.img','metadata.img','frp.img') {
    if (-not $components.ContainsKey($name)) { throw "os.layout 缺少可写 $name" }
    $source = $components[$name].Replace('\','/')
    if (-not $diskSpec.Contains('"' + $source + '"')) {
        throw "两边必须共用同一份 $name 初始文件"
    }
}
$hashes = [ordered]@{}
foreach ($name in ($components.Keys | Sort-Object)) {
    $hashes[$name] = (Get-FileHash -LiteralPath $components[$name]).Hash
}
$hostClock = $null
if (-not $SkipHostClock) {
    try {
        $hostClock = & (Join-Path $PSScriptRoot 'host-clock.ps1') -Samples 2 | ConvertFrom-Json
    } catch {
        Write-Warning "宿主时钟采样失败：$($_.Exception.Message)"
    }
}
if ($hostClock -and $null -ne $hostClock.offset_seconds -and -not $hostClock.within_tolerance) {
    Write-Warning ("宿主时钟与网络时间相差 {0} s，超过 {1} s 容差；客机自动授时已关闭，这一轮照常计入，偏差随 inputs.json 保留。" -f
        $hostClock.offset_seconds, $hostClock.tolerance_seconds)
}
$manifest = [ordered]@{
    archive = (Get-Item -LiteralPath $Archive).Name
    archive_sha256 = (Get-FileHash -LiteralPath $Archive).Hash
    expected_guest_fingerprint = $Fingerprint
    apk_sha256 = (Get-FileHash -LiteralPath $Apk).Hash
    crosvm_sha256 = (Get-FileHash -LiteralPath $Crosvm).Hash
    gamedroid_sha256 = (Get-FileHash -LiteralPath $GameDroid).Hash
    initial_writable_sha256 = $hashes
    host_clock = $hostClock
    crosvm_calibrated_tsc = [bool]$CalibratedTsc
    cpus = 2
    memory_mib = 4096
}
if ($manifest.apk_sha256 -ne '415987E77E1D3B23A8F26D8583002B141AB28AFBDC776318B9A28CBF804606DE') {
    throw 'APK SHA-256 与 Geekbench 5.4.1 基线不一致'
}
$manifest | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $batch 'inputs.json')

function Reset-BenchmarkDisk([bool]$ForCrosvm) {
    if ($ForCrosvm) {
        $newSpec = $diskSpec
        $newSpec = [regex]::Replace($newSpec, '(?ms)component_disks \{\s*file_path: "([^"]+)"[^}]*read_write_capability: READ_WRITE[^}]*\}', {
            param($component)
            $name = [IO.Path]::GetFileName($component.Groups[1].Value)
            if (-not $components.ContainsKey($name)) { throw "缺少 $name 初始文件" }
            $to = Join-Path $scratch.FullName $name
            [IO.File]::Copy($components[$name], $to, $true)
            $component.Value.Replace($component.Groups[1].Value, $to.Replace('\','/'))
        })
        $specPath = Join-Path $scratch.FullName 'crosvm.textproto'
        $newSpec | Set-Content -LiteralPath $specPath
        $encoder = Start-Process -FilePath $Protoc -ArgumentList (ConvertTo-M0ArgumentLine @('--encode=CompositeDisk','-I',$protoDir,$CompositeDiskProto)) -RedirectStandardInput $specPath -RedirectStandardOutput (Join-Path $scratch.FullName 'crosvm.bin') -NoNewWindow -PassThru -Wait
        if ($encoder.ExitCode -ne 0) { throw "protoc 退出码 $($encoder.ExitCode)" }
        $disk = Join-Path $scratch.FullName 'crosvm.cdisk'
        [IO.File]::WriteAllBytes($disk, [Text.Encoding]::ASCII.GetBytes("composite_disk$([char]0x1d)") + [IO.File]::ReadAllBytes((Join-Path $scratch.FullName 'crosvm.bin')))
        return $disk
    }
    $copy = foreach ($row in $layout) {
        if ($row -match '^(\d+) rw (.+)$') {
            $size = $Matches[1]
            $name = [IO.Path]::GetFileName($Matches[2])
            [IO.File]::Copy($components[$name], (Join-Path $scratch.FullName $name), $true)
            "$size rw $name"
        } else {
            $row
        }
    }
    $copy | Set-Content -LiteralPath (Join-Path $scratch.FullName 'os.layout')
    foreach ($name in 'kernel','initrd.img','cmdline.txt') {
        [IO.File]::Copy((Join-Path $GameDroidPrepared $name), (Join-Path $scratch.FullName $name), $true)
    }
    $scratch.FullName
}

$server = $null
$failed = 0
try {
    if ('gamedroid' -in $VmmOrder) {
        $server = Start-M0Process 'python' @((Join-Path $PSScriptRoot 'net204.py'), '--bind', $HostAddress.IPAddressToString, '--port', "$PortalPort") (Join-Path $batch 'portal') -Hidden
    }
    for ($round = 1; $round -le $Repeats; $round++) {
        foreach ($vmm in $VmmOrder) {
            $isCrosvm = $vmm -eq 'crosvm'
            $directory = New-Item -ItemType Directory -Path (Join-Path $batch "$round-$vmm")
            $run = [ordered]@{
                round = $round; vmm = $vmm; boot_seconds = $null; vmm_exit_code = $null
                console_exit_code = $null; guest_fingerprint = $null; guest_apk_sha256 = $null
                result_focus = $null; screenshot = $null; scores = $null; timer_warning = $null
                clock_step_ms = 0; auto_detection_enabled = $null
                valid = $false; error = $null
            }
            $process = $null
            $reader = $null
            try {
                $disk = Reset-BenchmarkDisk $isCrosvm
                if ($isCrosvm) {
                    $opts = @{
                        Crosvm = $Crosvm; Kernel = Join-Path $CrosvmPrepared 'kernel'
                        Initrd = Join-Path $CrosvmPrepared 'initrd-ttyS0.img'
                        CmdlineFile = Join-Path $CrosvmPrepared 'cmdline-net.txt'
                        Disk = $disk; LogDir = $directory.FullName; Seconds = 120
                        ConsoleScript = Join-Path $PSScriptRoot 'scripts/crosvm-geekbench.script'
                        ConsoleTimeoutSeconds = 750; WindowTouch = $true; CalibratedTsc = [bool]$CalibratedTsc
                    }
                    try { & (Join-Path $repo 'vmm/crosvm/run-direct.ps1') @opts | Out-Null } finally {
                        $detail = Get-ChildItem -LiteralPath $directory.FullName -Directory | Select-Object -First 1
                        if ($detail -and (Test-Path -LiteralPath (Join-Path $detail.FullName 'run.json'))) {
                            $result = Get-Content -LiteralPath (Join-Path $detail.FullName 'run.json') -Raw | ConvertFrom-Json
                            $run.boot_seconds = $result.measurement.boot_seconds
                            $run.console_exit_code = $result.console_exit_code
                            $run.vmm_exit_code = $result.vmm_exit_code
                        }
                    }
                    $console = Join-Path $detail.FullName 'console.out.log'
                    $shot = Join-Path $detail.FullName 'geekbench-result.png'
                } else {
                    if ($server.HasExited) { throw 'HTTP 204 服务已退出' }
                    $scriptPath = Join-Path $directory.FullName 'geekbench.script'
                    $scriptText = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'scripts/gamedroid-geekbench.script') -Raw
                    $scriptText.Replace('http://HOST:PORT', "http://$($HostAddress.IPAddressToString):$PortalPort") | Set-Content -LiteralPath $scriptPath
                    $prefix = Join-Path $directory.FullName 'gamedroid'
                    $console = "$prefix.out.log"
                    $reader = New-M0LogReader $console
                    $clock = [Diagnostics.Stopwatch]::StartNew()
                    $process = Start-M0Process $GameDroid @($disk,'--cpus','2','--memory','4096','--script',$scriptPath) $prefix -WorkingDirectory $directory.FullName
                    $sample = Watch-M0Run $process $clock $reader $M0BootPattern 120 0 0
                    $run.boot_seconds = $sample.boot_seconds
                    if ($sample.status -ne 'ok') { throw "gameDroid 启动采集失败：$($sample.status)" }
                    if (-not $process.WaitForExit(750000)) { throw 'gameDroid 脚本超时' }
                    $run.vmm_exit_code = $process.ExitCode
                    if ($process.ExitCode -ne 0) { throw "gameDroid 退出码 $($process.ExitCode)" }
                    $output = Get-Content -LiteralPath $console -Raw
                    $marker = [regex]::Match($output, '(?m)^M0_RESULT\r*$')
                    if (-not $marker.Success -or -not (Test-Path -LiteralPath (Join-Path $directory.FullName 'geekbench-result.ppm'))) {
                        throw 'gameDroid 缺少 guest 结果标记或画面'
                    }
                    $shot = Join-Path $directory.FullName 'geekbench-result.ppm'
                }
                $identity = Get-Content -LiteralPath $console -Raw
                $run.guest_fingerprint = [regex]::Match($identity, '(?m)^([a-zA-Z0-9_./:-]+:[a-zA-Z0-9_.-]+/[a-zA-Z0-9_.-]+/[a-zA-Z0-9_.-]+:[a-zA-Z0-9_.-]+/[a-zA-Z0-9_.-]+)(?=\r*$|\[\s*\d+\.\d+\])').Groups[1].Value
                $run.guest_apk_sha256 = [regex]::Match($identity, '(?m)^([a-f0-9]{64})\s+/data/app/').Groups[1].Value
                if ($run.guest_fingerprint -cne $Fingerprint -or $run.guest_apk_sha256 -ne $manifest.apk_sha256) {
                    throw '实际 guest fingerprint 或 APK 哈希与本批输入不一致'
                }
                $steps = @(foreach ($m in [regex]::Matches($identity, 'actualSystemClockMillis=(\d+) newSystemClockMillis=(\d+)')) {
                    [long]$m.Groups[2].Value - [long]$m.Groups[1].Value
                })
                if ($steps.Count) {
                    $run.clock_step_ms = [long]($steps | ForEach-Object { [math]::Abs($_) } | Measure-Object -Maximum).Maximum
                }
                $auto = [regex]::Match($identity, 'mCurrentConfigurationInternal=ConfigurationInternal\{[^\r\n]*?mAutoDetectionEnabled=(true|false)')
                if ($auto.Success) { $run.auto_detection_enabled = $auto.Groups[1].Value -eq 'true' }
                if ($run.clock_step_ms -gt 1000) { throw "跑分期间客机墙钟跳变 $($run.clock_step_ms) ms" }
                if ($run.auto_detection_enabled) { throw '客机自动授时在跑分期间没有关闭' }
                $pattern = '(?m)^ *mCurrentFocus=Window\{[^\r\n]* com\.primatelabs\.geekbench5/com\.primatelabs\.geekbench\.BenchmarkDocumentActivity[^\r\n]*'
                $run.result_focus = [regex]::Match($identity, $pattern).Value.Trim()
                if (-not $run.result_focus -or -not (Test-Path -LiteralPath $shot)) {
                    throw '缺少客机 Geekbench 结果页焦点或截图'
                }
                $run.screenshot = $shot
                $ocr = & powershell.exe -NoProfile -NonInteractive -File (Join-Path $PSScriptRoot 'check-geekbench-result.ps1') -Path $shot
                if ($LASTEXITCODE -ne 0) { throw '截图缺少可读的 Geekbench 成绩' }
                $ocr | Set-Content -LiteralPath (Join-Path $directory.FullName 'score.json')
                $score = $ocr | ConvertFrom-Json
                $run.scores = @{ single_core = $score.single_core; multi_core = $score.multi_core }
                $run.timer_warning = $score.timer_warning
                if ($score.timer_warning) { throw 'Geekbench 将成绩标为 Invalid，提示计时器异常' }
                $run.valid = $true
            } catch {
                $failed++
                $run.error = $_.Exception.Message
                Write-Warning "$vmm 第 $round 轮失败：$($run.error)"
            } finally {
                if ($reader -and $reader.Reader) { $reader.Reader.Dispose() }
                Stop-M0ProcessTree $process
                $run | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $directory.FullName 'benchmark.json')
            }
            [pscustomobject]$run
        }
    }
} finally {
    Stop-M0ProcessTree $server
}
if ($failed) { throw "$failed 轮 Geekbench 无效。材料位于 $batch" }
