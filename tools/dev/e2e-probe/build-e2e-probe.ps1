# Build the guest-side end-to-end probe APK used by the host agent E2E run.
#
#   pwsh tools/dev/e2e-probe/build-e2e-probe.ps1
#
# Produces build/e2eprobe.apk (debug-signed, no native code). The probe posts a
# notification, reads/writes the clipboard and keeps an EditText focused so the
# host can verify notification forwarding, clipboard sync and IME commit text
# through logcat alone.
$ErrorActionPreference = 'Stop'

$root = $PSScriptRoot
$sdk = Join-Path $env:LOCALAPPDATA 'Android\Sdk'
$buildTools = Join-Path $sdk 'build-tools\37.0.0'
$jbr = 'C:\Program Files\Android\Android Studio\jbr'
if (-not (Test-Path $jbr)) { $jbr = $env:JAVA_HOME }

$androidJar = Join-Path $sdk 'platforms\android-37\android.jar'
foreach ($tool in @(
    (Join-Path $buildTools 'aapt2.exe'),
    (Join-Path $buildTools 'd8.bat'),
    (Join-Path $buildTools 'zipalign.exe'),
    (Join-Path $buildTools 'apksigner.bat'),
    (Join-Path $jbr 'bin\javac.exe'),
    $androidJar)) {
    if (-not (Test-Path $tool)) { throw "Missing tool: $tool" }
}

$out = Join-Path $root 'build'
if (Test-Path $out) { Remove-Item -Recurse -Force $out }
foreach ($d in 'classes', 'dex') { New-Item -ItemType Directory -Force (Join-Path $out $d) | Out-Null }

Write-Host '== java classes =='
$sources = Get-ChildItem (Join-Path $root 'java') -Recurse -Filter '*.java' |
    ForEach-Object { $_.FullName }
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
$unsigned = Join-Path $out 'e2eprobe-unsigned.apk'
& (Join-Path $buildTools 'aapt2.exe') link -o $unsigned `
    -I $androidJar --manifest (Join-Path $root 'AndroidManifest.xml')
if ($LASTEXITCODE -ne 0) { throw 'aapt2 link failed' }

Add-Type -AssemblyName System.IO.Compression.FileSystem
$zip = [System.IO.Compression.ZipFile]::Open($unsigned, 'Update')
try {
    $entry = $zip.CreateEntry('classes.dex')
    $stream = $entry.Open()
    try {
        [System.IO.File]::OpenRead($dex).CopyTo($stream)
    } finally {
        $stream.Dispose()
    }
} finally {
    $zip.Dispose()
}

Write-Host '== sign =='
$keystore = Join-Path $root 'debug.keystore'
if (-not (Test-Path $keystore)) {
    & (Join-Path $jbr 'bin\keytool.exe') -genkeypair -keystore $keystore `
        -storepass android -keypass android -alias androiddebugkey `
        -dname 'CN=Android Debug,O=Android,C=US' -keyalg RSA -keysize 2048 `
        -validity 10000 2>&1 | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'keytool failed' }
}
$env:JAVA_HOME = $jbr
if (-not (Test-Path $keystore)) {
& (Join-Path $jbr 'bin\keytool.exe') -genkeypair -keystore $keystore `
    -storepass android -keypass android -alias androiddebugkey `
    -dname 'CN=OpenWSA E2E,O=OpenWSA,C=US' -keyalg RSA -keysize 2048 `
    -validity 10000 2>&1 | Out-Null
if ($LASTEXITCODE -ne 0) { throw 'keytool failed' }
}
$aligned = Join-Path $out 'e2eprobe-aligned.apk'
& (Join-Path $buildTools 'zipalign.exe') -f -p 4 $unsigned $aligned
if ($LASTEXITCODE -ne 0) { throw 'zipalign failed' }
$signed = Join-Path $out 'e2eprobe.apk'
& (Join-Path $buildTools 'apksigner.bat') sign --ks $keystore `
    --ks-pass pass:android --key-pass pass:android --out $signed $aligned 2>&1 |
    Where-Object { $_ -notmatch 'WARNING' }
if ($LASTEXITCODE -ne 0) { throw 'apksigner sign failed' }
& (Join-Path $buildTools 'apksigner.bat') verify $signed 2>&1 |
    Where-Object { $_ -notmatch 'WARNING' }
if ($LASTEXITCODE -ne 0) { throw 'apksigner verify failed' }

$badging = & (Join-Path $buildTools 'aapt2.exe') dump badging $signed 2>&1
$badging | Where-Object { $_ -match 'package:' }
Write-Host "e2e probe APK: $signed ($((Get-Item $signed).Length) bytes)"

