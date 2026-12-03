# Pack the ARM64 probe APK into a 512-byte-aligned image so it can be attached
# as the read-only vdc disk (same technique as the GPU probe).
$ErrorActionPreference = 'Stop'

$apk = Join-Path $PSScriptRoot 'build\arm64probe.apk'
if (-not (Test-Path $apk)) { throw "Missing $apk; run build-arm64-probe.ps1 and sign-arm64-probe.ps1 first." }

$img = Join-Path $PSScriptRoot 'build\arm64probe.img'
$bytes = [System.IO.File]::ReadAllBytes($apk)
$sector = 512
$aligned = [int]([math]::Ceiling($bytes.Length / $sector) * $sector)
$out = New-Object byte[] $aligned
[Array]::Copy($bytes, $out, $bytes.Length)
[System.IO.File]::WriteAllBytes($img, $out)

Write-Host "APK : $((Get-Item $apk).Length) bytes"
Write-Host "IMG : $img ($aligned bytes, $($aligned / $sector) sectors)"
