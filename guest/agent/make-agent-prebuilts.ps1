# Assemble the `aosp17.sh stage --agent` bundle from the built APK and integration files.
#
#   pwsh guest/agent/make-agent-prebuilts.ps1 [-Out <dir>]
#
# Output: <dir>/{openwsa-agent.apk, Android.bp, openwsa-agent-prebuilts.mk,
#                privapp-permissions-openwsa-agent.xml, default-permissions-openwsa-agent.xml,
#                sepolicy/...} and <dir>.tar.gz
param([string]$Out)
$ErrorActionPreference = 'Stop'

$root = $PSScriptRoot
$repo = (Resolve-Path (Join-Path $root '..\..')).Path
if (-not $Out) { $Out = Join-Path $repo '.artifacts\openwsa-agent-prebuilts' }
$apk = Join-Path $root 'build\openwsa-agent.apk'
if (-not (Test-Path $apk)) { throw "Missing $apk; run build-agent.ps1 first." }

if (Test-Path $Out) { Remove-Item -Recurse -Force $Out }
New-Item -ItemType Directory -Force $Out | Out-Null
$int = Join-Path $root 'integration'
Copy-Item $apk (Join-Path $Out 'openwsa-agent.apk')
Copy-Item (Join-Path $int 'Android.bp.in') (Join-Path $Out 'Android.bp')
Copy-Item (Join-Path $int 'openwsa-agent-prebuilts.mk') $Out
Copy-Item (Join-Path $int 'privapp-permissions-openwsa-agent.xml') $Out
Copy-Item (Join-Path $int 'default-permissions-openwsa-agent.xml') $Out
# The manifest goes along so `aosp17.sh preflight` can check the agent's
# signature|privileged permissions against the framework before compiling anything.
Copy-Item (Join-Path $root 'AndroidManifest.xml') $Out
Copy-Item (Join-Path $int 'sepolicy') (Join-Path $Out 'sepolicy') -Recurse

$hash = (Get-FileHash (Join-Path $Out 'openwsa-agent.apk') -Algorithm SHA256).Hash.ToLower()
[System.IO.File]::WriteAllText((Join-Path $Out 'SHA256SUMS'), "$hash  openwsa-agent.apk`n")

$tar = "$Out.tar.gz"
if (Test-Path $tar) { Remove-Item $tar }
tar -czf $tar -C $Out .
if ($LASTEXITCODE -ne 0) { throw 'tar failed' }
Write-Host "bundle: $Out"
Write-Host "tar   : $tar (sha256 $hash)"
