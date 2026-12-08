# 构建 SAF 读写探针（平台签名，直接访问 OpenWSA DocumentsProvider）。
#
#   pwsh tools/dev/saf-probe/build-saf-probe.ps1
#   pwsh tools/dev/saf-probe/build-saf-probe.ps1 -KeyDir <含 platform.pk8/platform.x509.pem 的目录>
#
# 不指定 -KeyDir 时用挂到仓库里的 AOSP 测试密钥目录 tools/dev/android-test-keys。
# 产物 build/safprobe.apk 用平台密钥签名，装上后可以拿到 MANAGE_DOCUMENTS。
param(
    [string]$KeyDir = (Join-Path $PSScriptRoot '..\android-test-keys')
)

$ErrorActionPreference = 'Stop'

$root = $PSScriptRoot
$sdk = Join-Path $env:LOCALAPPDATA 'Android\Sdk'
$buildTools = Join-Path $sdk 'build-tools\37.0.0'
$jbr = 'C:\Program Files\Android\Android Studio\jbr'
if (-not (Test-Path $jbr)) { $jbr = $env:JAVA_HOME }
$androidJar = Join-Path $sdk 'platforms\android-37\android.jar'
$key = Join-Path $KeyDir 'platform.pk8'
$cert = Join-Path $KeyDir 'platform.x509.pem'

foreach ($tool in @(
    (Join-Path $buildTools 'aapt2.exe'),
    (Join-Path $buildTools 'd8.bat'),
    (Join-Path $buildTools 'zipalign.exe'),
    (Join-Path $buildTools 'apksigner.bat'),
    (Join-Path $jbr 'bin\javac.exe'),
    $androidJar, $key, $cert)) {
    if (-not (Test-Path $tool)) { throw "Missing tool: $tool" }
}

$out = Join-Path $root 'build'
if (Test-Path $out) { Remove-Item -Recurse -Force $out }
foreach ($d in 'classes', 'dex') { New-Item -ItemType Directory -Force (Join-Path $out $d) | Out-Null }

Write-Host '== java classes =='
$sources = Get-ChildItem (Join-Path $root 'java') -Recurse -Filter '*.java' | ForEach-Object { $_.FullName }
& (Join-Path $jbr 'bin\javac.exe') --release 17 -nowarn -encoding UTF-8 `
    -classpath $androidJar -d (Join-Path $out 'classes') $sources
if ($LASTEXITCODE -ne 0) { throw 'javac failed' }

Write-Host '== dex =='
$classFiles = Get-ChildItem (Join-Path $out 'classes') -Recurse -Filter '*.class' | ForEach-Object { $_.FullName }
& (Join-Path $buildTools 'd8.bat') --lib $androidJar --min-api 35 --output (Join-Path $out 'dex') $classFiles
if ($LASTEXITCODE -ne 0) { throw 'd8 failed' }
$dex = Join-Path $out 'dex\classes.dex'
if (-not (Test-Path $dex)) { throw 'no classes.dex produced' }

Write-Host '== package =='
$unsigned = Join-Path $out 'safprobe-unsigned.apk'
& (Join-Path $buildTools 'aapt2.exe') link -o $unsigned -I $androidJar --manifest (Join-Path $root 'AndroidManifest.xml')
if ($LASTEXITCODE -ne 0) { throw 'aapt2 link failed' }

Add-Type -AssemblyName System.IO.Compression.FileSystem
$zip = [System.IO.Compression.ZipFile]::Open($unsigned, 'Update')
try {
    $entry = $zip.CreateEntry('classes.dex')
    $stream = $entry.Open()
    try { [System.IO.File]::OpenRead($dex).CopyTo($stream) } finally { $stream.Dispose() }
} finally { $zip.Dispose() }

Write-Host '== sign with platform key =='
$aligned = Join-Path $out 'safprobe-aligned.apk'
& (Join-Path $buildTools 'zipalign.exe') -f -p 4 $unsigned $aligned
if ($LASTEXITCODE -ne 0) { throw 'zipalign failed' }
$signed = Join-Path $out 'safprobe.apk'
& (Join-Path $buildTools 'apksigner.bat') sign --key $key --cert $cert --out $signed $aligned 2>&1 |
    Where-Object { $_ -notmatch 'WARNING' }
if ($LASTEXITCODE -ne 0) { throw 'apksigner sign failed' }
& (Join-Path $buildTools 'apksigner.bat') verify --print-certs $signed 2>&1 |
    Where-Object { $_ -match 'SHA-256|Signer' }
Write-Host "saf probe APK: $signed ($((Get-Item $signed).Length) bytes)"

