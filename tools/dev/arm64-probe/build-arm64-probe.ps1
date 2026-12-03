# Build an ARM64-only APK for the Digitalis translation check (ADR-0004).
#
# Produces build/arm64probe-unsigned.apk containing only lib/arm64-v8a/, so the
# package manager on an x86_64-only image must reject it with
# INSTALL_FAILED_NO_MATCHING_ABIS and accept it once the ARM64 native bridge is
# present. Signing is left to build-arm64-probe.ps1.
$ErrorActionPreference = 'Stop'

$root = $PSScriptRoot
$repo = (Resolve-Path (Join-Path $root '..\..\..')).Path

$sdk = Join-Path $env:LOCALAPPDATA 'Android\Sdk'
$buildTools = Join-Path $sdk 'build-tools\37.0.0'
$ndk = Join-Path $repo '.artifacts\ndk\android-ndk-r28c'
$clang = Join-Path $ndk 'toolchains\llvm\prebuilt\windows-x86_64\bin\clang.exe'
$sysroot = Join-Path $ndk 'toolchains\llvm\prebuilt\windows-x86_64\sysroot'
$jbr = 'C:\Program Files\Android\Android Studio\jbr'

foreach ($tool in @(
    (Join-Path $buildTools 'aapt2.exe'),
    (Join-Path $buildTools 'd8.bat'),
    (Join-Path $buildTools 'zipalign.exe'),
    (Join-Path $buildTools 'apksigner.bat'),
    $clang,
    (Join-Path $jbr 'bin\javac.exe'))) {
    if (-not (Test-Path $tool)) { throw "Missing tool: $tool" }
}

$out = Join-Path $root 'build'
if (Test-Path $out) { Remove-Item -Recurse -Force $out }
New-Item -ItemType Directory -Force $out | Out-Null
New-Item -ItemType Directory -Force (Join-Path $out 'lib\arm64-v8a') | Out-Null
New-Item -ItemType Directory -Force (Join-Path $out 'classes') | Out-Null
New-Item -ItemType Directory -Force (Join-Path $out 'dex') | Out-Null

Write-Host '== native library (arm64-v8a only) =='
$lib = Join-Path $out 'lib\arm64-v8a\libarm64probe.so'
& $clang --target=aarch64-linux-android35 -shared -fPIC -O2 `
    --sysroot $sysroot -o $lib (Join-Path $root 'arm64probe.c') -llog
if ($LASTEXITCODE -ne 0) { throw 'clang failed' }
if (-not (Test-Path $lib)) { throw 'libarm64probe.so not produced' }

Write-Host '== java classes =='
$androidJar = Join-Path $sdk 'platforms\android-37\android.jar'
if (-not (Test-Path $androidJar)) {
    $candidate = Get-ChildItem (Join-Path $sdk 'platforms') -Directory |
        Sort-Object Name -Descending | Select-Object -First 1
    $androidJar = Join-Path $candidate.FullName 'android.jar'
}
if (-not (Test-Path $androidJar)) { throw "No android.jar under $sdk\platforms" }
$sources = Get-ChildItem (Join-Path $root 'java') -Recurse -Filter '*.java' |
    ForEach-Object { $_.FullName }
# The JBR is JDK 25; -bootclasspath is no longer accepted, so compile against
# android.jar with --release and no platform classes.
& (Join-Path $jbr 'bin\javac.exe') --release 17 -nowarn `
    -classpath $androidJar -d (Join-Path $out 'classes') $sources
if ($LASTEXITCODE -ne 0) { throw 'javac failed' }

Write-Host '== dex =='
& (Join-Path $buildTools 'd8.bat') --lib $androidJar --min-api 35 `
    --output (Join-Path $out 'dex') (Join-Path $out 'classes\org\openwsa\arm64probe\Probe.class')
if ($LASTEXITCODE -ne 0) { throw 'd8 failed' }
$dex = Get-ChildItem (Join-Path $out 'dex') -Filter '*.dex' | Select-Object -First 1
if (-not $dex) { throw 'no classes.dex produced' }

Write-Host '== package =='
# aapt2 link dereferences symlinks and skips a bare classes.dex next to the
# inputs, so stage it in its own directory and add it to the archive explicitly.
$unsigned = Join-Path $out 'arm64probe-unsigned.apk'
& (Join-Path $buildTools 'aapt2.exe') link -o $unsigned `
    -I $androidJar --manifest (Join-Path $root 'AndroidManifest.xml')
if ($LASTEXITCODE -ne 0) { throw 'aapt2 link failed' }

Write-Host '== add dex and native library to the archive =='
Add-Type -AssemblyName System.IO.Compression.FileSystem
$zip = [System.IO.Compression.ZipFile]::Open($unsigned, 'Update')
try {
    foreach ($pair in @(
            @{ Name = 'classes.dex'; Path = $dex.FullName },
            @{ Name = 'lib/arm64-v8a/libarm64probe.so'; Path = $lib })) {
        $entry = $zip.CreateEntry($pair.Name)
        $stream = $entry.Open()
        try {
            [System.IO.File]::OpenRead($pair.Path).CopyTo($stream)
        } finally {
            $stream.Dispose()
        }
    }
} finally {
    $zip.Dispose()
}

Write-Host "unsigned APK: $unsigned"
$entries = & (Join-Path $buildTools 'aapt2.exe') dump badging $unsigned 2>&1
$entries | Where-Object { $_ -match 'native-code|package:' }
if ($entries -match 'x86') { throw 'APK unexpectedly carries x86 libraries' }
