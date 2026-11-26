#requires -Version 7.0
<#
.SYNOPSIS
    在 gameDroid 实验客机内验证 DHCP、本地 204 与公网 TCP。
.PARAMETER Prepared
    gameDroid prepared 目录。客机可能写入 os.layout 中列为 rw 的组件，请使用实验副本。
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$GameDroid,
    [Parameter(Mandatory)][string]$Prepared,
    [Parameter(Mandatory)][ipaddress]$HostAddress,
    [ValidateRange(1024,65535)][int]$PortalPort = 8099,
    [string]$LogDir = '.m0/logs/gamedroid-network'
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'gamedroid-network.ps1')
$GameDroid = (Resolve-Path -LiteralPath $GameDroid).Path
$Prepared = (Resolve-Path -LiteralPath $Prepared).Path
$run = New-M0RunDirectory $LogDir
Write-Host "日志目录 $run"
$scriptPath = Join-Path $run 'network.script'
New-M0GameDroidScript $scriptPath $HostAddress $PortalPort (Join-Path $PSScriptRoot 'scripts/gamedroid-public-tcp.script')
$server = $vm = $null
try {
    $server = Start-M0GameDroidPortal $HostAddress $PortalPort $run
    $prefix = Join-Path $run 'gamedroid'
    $vm = Start-M0Process $GameDroid @($Prepared, '--cpus', '2', '--memory', '4096', '--script', $scriptPath) $prefix -WorkingDirectory $run
    if (-not $vm.WaitForExit(240000)) { throw "gameDroid 网络检查超时，见 $prefix.out.log" }
    if ($vm.ExitCode -ne 0) { throw "gameDroid 网络检查退出码 $($vm.ExitCode)，见 $prefix.err.log" }
    $markers = @(Get-Content -LiteralPath "$prefix.out.log" | ForEach-Object { $_.Trim() })
    foreach ($marker in 'M0_ETH2_IPV4', 'M0_VALIDATED', 'M0_PUBLIC_ROUTE', 'M0_PUBLIC_TCP') {
        if ($marker -cnotin $markers) { throw "缺少客机标记 $marker，见 $prefix.out.log" }
    }
    Write-Host 'eth2 已获取 IPv4，Android 验证通过，公网 HTTP/TCP 请求已收到响应。'
} finally {
    Stop-M0ProcessTree $vm
    Stop-M0ProcessTree $server
}
