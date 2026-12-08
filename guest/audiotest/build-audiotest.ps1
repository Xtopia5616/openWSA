# Build the guest audio playback/record acceptance APK (b12).
#
#   pwsh guest/audiotest/build-audiotest.ps1
#
# Produces guest/audiotest/build/openwsa-audiotest.apk. Install it in the guest with
# `openwsa install <apk>`; it is a normal debug-signed app (the agent installs it with
# INSTALL_PACKAGES). The app plays 1 s of a 440 Hz tone through AudioTrack and records
# 1 s from AudioRecord, then writes/notifies the result (tag OpenWsaAudioTest).
$ErrorActionPreference = 'Stop'

$root = $PSScriptRoot
$repo = (Resolve-Path (Join-Path $root '..\..')).Path

$sdk = Join-Path $env:LOCALAPPDATA 'Android\Sdk'
$buildTools = Join-Path $sdk 'build-tools\37.0.0'
$jbr = 'C:\Program Files\Android\Android Studio\jbr'
if (-not (Test-Path $jbr)) { $jbr = $env:JAVA_HOME }

$androidJar = Join-Path $sdk 'platforms\android-37\android.jar'
if (-not (Test-Path $androidJar)) {
    $candidate = Get-ChildItem (Join-Path $sdk 'platforms') -Directory |
        Sort-Object Name -Descending | Select-Object -First 1
    $androidJar = Join-Path $candidate.FullName 'android.jar'
}

foreach ($tool in @(
    (Join-Path $buildTools 'aapt2.exe'),
    (Join-Path $buildTools 'd8.bat'),
    (Join-Path $buildTools 'zipalign.exe'),
    (Join-Path $buildTools 'apksigner.bat'),
    $androidJar,
    (Join-Path $jbr 'bin\javac.exe'))) {
    if (-not (Test-Path $tool)) { throw "Missing tool: $tool" }
}

$out = Join-Path $root 'build'
# Reuse the agent's debug key: this app is only a debug tool, and a stable signer
# keeps reinstall (`pm install -r`) simple across rebuilds.
$keystore = Join-Path $repo 'guest\agent\build\debug.keystore'
if (-not (Test-Path $keystore)) {
    throw "Missing debug keystore: $keystore (run guest/agent/build-agent.ps1 first)"
}
if (Test-Path $out) { Remove-Item -Recurse -Force $out }
foreach ($d in 'classes', 'dex') {
    New-Item -ItemType Directory -Force (Join-Path $out $d) | Out-Null
}

Write-Host '== package resources =='
$aapt2 = Join-Path $buildTools 'aapt2.exe'
$unsigned = Join-Path $out 'openwsa-audiotest-unsigned.apk'
$aaptArgs = @(
    '-o', $unsigned,
    '-I', $androidJar,
    '--manifest', (Join-Path $root 'AndroidManifest.xml'),
    '--min-sdk-version', '32',
    '--target-sdk-version', '32',
    '--version-code', '1',
    '--version-name', '0.1.0'
)
$assets = Join-Path $root 'assets'
if (Test-Path $assets) { $aaptArgs += @('-A', $assets) }
& $aapt2 link @aaptArgs
if ($LASTEXITCODE -ne 0) { throw 'aapt2 link failed' }

Write-Host '== java classes =='
$sources = @(Get-ChildItem (Join-Path $root 'src') -Recurse -Filter '*.java' |
    ForEach-Object { $_.FullName })
& (Join-Path $jbr 'bin\javac.exe') --release 17 -nowarn -encoding UTF-8 `
    -classpath $androidJar -d (Join-Path $out 'classes') $sources
if ($LASTEXITCODE -ne 0) { throw 'javac failed' }

Write-Host '== dex =='
$classFiles = Get-ChildItem (Join-Path $out 'classes') -Recurse -Filter '*.class' |
    ForEach-Object { $_.FullName }
& (Join-Path $buildTools 'd8.bat') --lib $androidJar --min-api 35 `
    --output (Join-Path $out 'dex') $classFiles
if ($LASTEXITCODE -ne 0) { throw 'd8 failed' }
$dex = Join-Path $out 'dex\classes.dex'
if (-not (Test-Path $dex)) { throw 'no classes.dex produced' }

Write-Host '== package =='
Add-Type -AssemblyName System.IO.Compression.FileSystem
$zip = [System.IO.Compression.ZipFile]::Open($unsigned, 'Update')
try {
    [void][System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile(
        $zip, $dex, 'classes.dex', [System.IO.Compression.CompressionLevel]::Optimal)
} finally {
    $zip.Dispose()
}

Write-Host '== sign =='
$env:JAVA_HOME = $jbr
$aligned = Join-Path $out 'openwsa-audiotest-aligned.apk'
$signed = Join-Path $out 'openwsa-audiotest.apk'
& (Join-Path $buildTools 'zipalign.exe') -f -p 4 $unsigned $aligned
if ($LASTEXITCODE -ne 0) { throw 'zipalign failed' }
& (Join-Path $buildTools 'apksigner.bat') sign --ks $keystore --ks-pass pass:android `
    --key-pass pass:android --out $signed $aligned 2>&1 | Where-Object { $_ -notmatch 'WARNING' }
if ($LASTEXITCODE -ne 0) { throw 'apksigner sign failed' }
& (Join-Path $buildTools 'apksigner.bat') verify $signed 2>&1 | Where-Object { $_ -notmatch 'WARNING' }
if ($LASTEXITCODE -ne 0) { throw 'apksigner verify failed' }
Write-Host "signed APK: $signed ($((Get-Item $signed).Length) bytes)"
