#requires -Version 7.0
<#
.SYNOPSIS
    采样宿主时钟相对网络时间的偏差，并读取 W32Time 服务的状态。
.DESCRIPTION
    宿主的偏差经 crosvm 的虚拟 RTC 原样带进客机。客机在 Geekbench 的测量窗口内应用网络
    时间建议，墙钟前跳、单调钟不跳，两套计时失去同步，本轮就被应用标为 Invalid。跑分前
    用本脚本把宿主的时钟状态记下来，材料里才有偏差的来源与量级。

    本脚本只读取状态，不改本机时钟。恢复同步需要管理员权限，另行执行：

        Set-Service W32Time -StartupType Automatic
        Start-Service W32Time
        w32tm /resync

    采样有两条路：NTP 走 w32tm /stripchart，精度高，UDP 123 被拦时没有读数；HTTP 的
    Date 头作复核，只能确认量级，响应头按秒取整。
.OUTPUTS
    一个 JSON 对象：w32time 的状态与启动类型、每个时间源的采样值、偏差中位数与是否落在
    容差内。采样失败时对应字段为 null，脚本照常结束。
#>
[CmdletBinding()]
param(
    [string[]]$Server = @('pool.ntp.org', 'ntp.aliyun.com'),
    [ValidateRange(1, 10)][int]$Samples = 1,
    [double]$ToleranceSeconds = 1,
    [string]$HttpHost = 'example.com',
    [string]$OutFile
)

$ErrorActionPreference = 'Stop'

function Get-NtpOffset([string]$Name, [int]$Count) {
    $raw = & w32tm /stripchart /computer:$Name /samples:$Count /dataonly 2>&1 | Out-String
    $values = @(foreach ($m in [regex]::Matches($raw, '([+-]\d+\.\d+)s')) { [double]$m.Groups[1].Value })
    if ($values.Count -gt 0) {
        return [pscustomobject]@{ server = $Name; offsets_seconds = $values; error = $null }
    }
    $reason = ($raw -split "\r?\n" | Where-Object { $_ -match '0x[0-9A-Fa-f]{8}' } | Select-Object -First 1)
    [pscustomobject]@{
        server = $Name; offsets_seconds = @()
        error = if ($reason) { $reason.Trim() } else { 'w32tm 没有返回采样值' }
    }
}

function Get-HttpDateOffset([string]$Name) {
    $client = $null
    $reader = $null
    try {
        $client = [Net.Sockets.TcpClient]::new($Name, 80)
        $client.ReceiveTimeout = 8000
        $watch = [Diagnostics.Stopwatch]::StartNew()
        $stream = $client.GetStream()
        $request = [Text.Encoding]::ASCII.GetBytes("HEAD / HTTP/1.0`r`nHost: $Name`r`n`r`n")
        $stream.Write($request, 0, $request.Length)
        $reader = [IO.StreamReader]::new($stream)
        $header = $null
        while ($null -ne ($line = $reader.ReadLine())) {
            if ($line.Length -eq 0) { break }
            if ($line -like 'Date:*') { $header = $line.Substring(5).Trim() }
        }
        $watch.Stop()
        if (-not $header) { throw '响应头里没有 Date' }
        $serverUtc = [DateTime]::Parse($header, [Globalization.CultureInfo]::InvariantCulture,
            [Globalization.DateTimeStyles]::AdjustToUniversal -bor [Globalization.DateTimeStyles]::AssumeUniversal)
        $midpoint = (Get-Date).ToUniversalTime().AddMilliseconds(-$watch.ElapsedMilliseconds / 2)
        [pscustomobject]@{
            host = $Name
            offset_seconds = [math]::Round(($midpoint - $serverUtc).TotalSeconds, 2)
            rtt_ms = $watch.ElapsedMilliseconds
            error = $null
        }
    } catch {
        [pscustomobject]@{ host = $Name; offset_seconds = $null; rtt_ms = $null; error = $_.Exception.Message }
    } finally {
        if ($reader) { $reader.Dispose() }
        if ($client) { $client.Dispose() }
    }
}

$service = $null
try {
    $service = Get-Service -Name W32Time
} catch {
    Write-Verbose "读取 W32Time 状态失败：$($_.Exception.Message)"
}
$w32time = [ordered]@{
    status = if ($service) { $service.Status.ToString() } else { $null }
    start_type = if ($service) { $service.StartType.ToString() } else { $null }
}

$ntp = @(foreach ($name in $Server) { Get-NtpOffset $name $Samples })
$http = Get-HttpDateOffset $HttpHost

$offsetSamples = @($ntp | ForEach-Object { $_.offsets_seconds } | Sort-Object)
$offset = $null
$source = $null
if ($offsetSamples.Count -gt 0) {
    $mid = [int][math]::Floor($offsetSamples.Count / 2)
    $offset = if ($offsetSamples.Count % 2) { $offsetSamples[$mid] } else { ($offsetSamples[$mid - 1] + $offsetSamples[$mid]) / 2 }
    $source = 'ntp'
} elseif ($null -ne $http.offset_seconds) {
    $offset = $http.offset_seconds
    $source = 'http_date'
}

[ordered]@{
    sampled_utc = (Get-Date).ToUniversalTime().ToString('o')
    w32time = $w32time
    tolerance_seconds = $ToleranceSeconds
    offset_seconds = $offset
    offset_source = $source
    within_tolerance = if ($null -eq $offset) { $null } else { [math]::Abs([double]$offset) -le $ToleranceSeconds }
    ntp = $ntp
    http_date = $http
    remediation = 'Start-Service W32Time; w32tm /resync；默认时间源不可达时用 w32tm /config /manualpeerlist:"ntp.aliyun.com,0x9" /syncfromflags:manual /update（需要管理员权限）'
} | ConvertTo-Json -Depth 5 | ForEach-Object {
    if ($OutFile) { Set-Content -LiteralPath $OutFile -Value $_ }
    $_
}
