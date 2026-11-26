#requires -Version 7.0
. (Join-Path $PSScriptRoot 'measurement.ps1')

function Start-M0GameDroidPortal([ipaddress]$HostAddress, [int]$Port, [string]$LogDir) {
    if ($HostAddress.AddressFamily -ne [Net.Sockets.AddressFamily]::InterNetwork -or
        $HostAddress.Equals([ipaddress]::Any)) { throw 'HostAddress 必须是客机可访问的宿主 IPv4 地址' }
    $prefix = Join-Path $LogDir 'portal'
    # Start the interpreter directly so the process handle owns the listening socket on Windows.
    $python = & python -c 'import sys; print(sys.executable)'
    if ($LASTEXITCODE -ne 0 -or -not $python) { throw '无法定位 Python 解释器' }
    $server = Start-M0Process $python @((Join-Path $PSScriptRoot 'net204.py'), '--bind', "$HostAddress", '--port', "$Port") $prefix -Hidden
    try {
        $clock = [Diagnostics.Stopwatch]::StartNew()
        while ($clock.Elapsed.TotalSeconds -lt 5 -and -not $server.HasExited) {
            if (Select-String -LiteralPath "$prefix.out.log" -Pattern '^net204: serving 204' -Quiet) {
                return $server
            }
            Start-Sleep -Milliseconds 100
        }
        throw "HTTP 204 服务启动失败，见 $prefix.err.log"
    } catch {
        Stop-M0ProcessTree $server
        throw
    }
}

function New-M0GameDroidScript([string]$Path, [ipaddress]$HostAddress, [int]$Port, [string]$GuestScript) {
    $prefix = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'scripts/gamedroid-network.script') -Raw
    $body = Get-Content -LiteralPath $GuestScript -Raw
    $marker = '# M0_NETWORK_SETUP'
    if (-not $body.Contains($marker)) { throw "客机脚本缺少 $marker" }
    $network = $prefix.Replace('http://HOST:PORT', "http://${HostAddress}:${Port}").TrimEnd()
    $body.Replace($marker, $network) | Set-Content -LiteralPath $Path
}
