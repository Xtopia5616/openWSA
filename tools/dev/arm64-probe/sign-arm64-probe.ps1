# Sign the ARM64 probe APK with a local debug keystore (ADR-0004 verification).
$ErrorActionPreference = 'Stop'

$sdk = Join-Path $env:LOCALAPPDATA 'Android\Sdk'
$buildTools = Join-Path $sdk 'build-tools\37.0.0'
$jbr = 'C:\Program Files\Android\Android Studio\jbr'
$build = Join-Path $PSScriptRoot 'build'
$env:JAVA_HOME = $jbr

$keystore = Join-Path $build 'debug.keystore'
$unsigned = Join-Path $build 'arm64probe-unsigned.apk'
$aligned = Join-Path $build 'arm64probe-aligned.apk'
$signed = Join-Path $build 'arm64probe.apk'
Remove-Item $aligned, $signed -ErrorAction SilentlyContinue

if (-not (Test-Path $keystore)) {
    & (Join-Path $jbr 'bin\keytool.exe') -genkeypair -keystore $keystore `
        -storepass android -keypass android -alias androiddebugkey `
        -dname 'CN=Android Debug,O=Android,C=US' -keyalg RSA -keysize 2048 `
        -validity 10000 2>&1 | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'keytool failed' }
}

& (Join-Path $buildTools 'zipalign.exe') -f -p 4 $unsigned $aligned
if ($LASTEXITCODE -ne 0) { throw 'zipalign failed' }

& (Join-Path $buildTools 'apksigner.bat') sign --ks $keystore `
    --ks-pass pass:android --key-pass pass:android --out $signed $aligned 2>&1 |
    Where-Object { $_ -notmatch 'WARNING' }
if ($LASTEXITCODE -ne 0) { throw 'apksigner sign failed' }

& (Join-Path $buildTools 'apksigner.bat') verify $signed 2>&1 |
    Where-Object { $_ -notmatch 'WARNING' }
if ($LASTEXITCODE -ne 0) { throw 'apksigner verify failed' }

Write-Host "signed APK: $signed ($((Get-Item $signed).Length) bytes)"
$badging = & (Join-Path $buildTools 'aapt2.exe') dump badging $signed 2>&1
$badging | Where-Object { $_ -match 'native-code' }
if ($badging -match 'x86') { throw 'APK carries x86 libraries' }
