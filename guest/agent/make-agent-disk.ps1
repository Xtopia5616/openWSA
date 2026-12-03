# Pack the agent APK into a 512-byte-aligned image for attaching as read-only vdc
# (development deployment; docs/design/guest-agent.md section 6).
$ErrorActionPreference = 'Stop'

$apk = Join-Path $PSScriptRoot 'build\openwsa-agent.apk'
if (-not (Test-Path $apk)) { throw "Missing $apk; run build-agent.ps1 first." }

$img = Join-Path $PSScriptRoot 'build\openwsa-agent.img'
$bytes = [System.IO.File]::ReadAllBytes($apk)
$sector = 512
$aligned = [int]([math]::Ceiling($bytes.Length / $sector) * $sector)
$out = New-Object byte[] $aligned
[Array]::Copy($bytes, $out, $bytes.Length)
[System.IO.File]::WriteAllBytes($img, $out)

Write-Host "APK : $($bytes.Length) bytes"
Write-Host "IMG : $img ($aligned bytes, $($aligned / $sector) sectors)"
Write-Host "Guest: head -c $($bytes.Length) /dev/block/vdc > /data/local/tmp/agent.apk && pm install -r /data/local/tmp/agent.apk"
