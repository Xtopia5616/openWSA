# Build the OpenWSA guest agent APK (docs/design/guest-agent.md section 6).
#
#   pwsh guest/agent/build-agent.ps1 [-KeyDir <dir>] [-DebugSign] [-NoPrebuilts]
#
# Produces guest/agent/build/openwsa-agent.apk (x86_64 native lib only), signed by
# default with the AOSP public platform key (tools/dev/android-test-keys) so local builds
# can overwrite-install over the frozen system priv-app via APK_INSTALL. On success the
# prebuilt bundle for `aosp17.sh stage --agent` is written too (.artifacts/openwsa-agent-prebuilts).
param(
    [string]$KeyDir,
    [switch]$DebugSign,
    [switch]$NoPrebuilts
)
$ErrorActionPreference = 'Stop'

$root = $PSScriptRoot
$repo = (Resolve-Path (Join-Path $root '..\..')).Path
if (-not $KeyDir) { $KeyDir = Join-Path $repo 'tools\dev\android-test-keys' }

$sdk = Join-Path $env:LOCALAPPDATA 'Android\Sdk'
$buildTools = Join-Path $sdk 'build-tools\37.0.0'
$ndk = Join-Path $repo '.artifacts\ndk\android-ndk-r28c'
if (-not (Test-Path $ndk)) {
    $ndkRoot = Join-Path $sdk 'ndk'
    if (Test-Path $ndkRoot) {
        $candNdk = Get-ChildItem $ndkRoot -Directory | Sort-Object Name -Descending | Select-Object -First 1
        if ($candNdk) { $ndk = $candNdk.FullName }
    }
}
$clang = Join-Path $ndk 'toolchains\llvm\prebuilt\windows-x86_64\bin\clang.exe'
$sysroot = Join-Path $ndk 'toolchains\llvm\prebuilt\windows-x86_64\sysroot'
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
    $clang, $androidJar,
    (Join-Path $jbr 'bin\javac.exe'))) {
    if (-not (Test-Path $tool)) { throw "Missing tool: $tool" }
}

$out = Join-Path $root 'build'
# Keep the debug signing key across rebuilds: the output directory is wiped below, and a
# regenerated key would change the APK's signer on every build for no reason. A key that
# is missing (fresh clone, cleaned tree) is generated on demand; other test APKs reuse it.
$keystoreFile = Join-Path $out 'debug.keystore'
$keystoreBytes = if (Test-Path $keystoreFile) { [System.IO.File]::ReadAllBytes($keystoreFile) } else { $null }
if (Test-Path $out) { Remove-Item -Recurse -Force $out }
foreach ($d in 'lib\x86_64', 'classes', 'dex', 'gen', 'res-compiled') {
    New-Item -ItemType Directory -Force (Join-Path $out $d) | Out-Null
}
if ($keystoreBytes) { [System.IO.File]::WriteAllBytes($keystoreFile, $keystoreBytes) }
if (-not $keystoreBytes) {
    & (Join-Path $jbr 'bin\keytool.exe') -genkeypair -keystore $keystoreFile `
        -storepass android -keypass android -alias androiddebugkey `
        -dname 'CN=OpenWSA Agent Debug,O=OpenWSA,C=US' -keyalg RSA -keysize 2048 `
        -validity 10000 2>&1 | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'keytool failed' }
}

Write-Host '== native library (x86_64 only) =='
$lib = Join-Path $out 'lib\x86_64\libopenwsa_agent.so'
& $clang --target=x86_64-linux-android35 -shared -fPIC -O2 -Wall -Werror `
    --sysroot $sysroot -o $lib (Join-Path $root 'jni\agentbridge.c') -llog
if ($LASTEXITCODE -ne 0) { throw 'clang failed' }

Write-Host '== resources =='
$aapt2 = Join-Path $buildTools 'aapt2.exe'
& $aapt2 compile --dir (Join-Path $root 'res') -o (Join-Path $out 'res-compiled')
if ($LASTEXITCODE -ne 0) { throw 'aapt2 compile failed' }
$manifestPath = Join-Path $root 'AndroidManifest.xml'
$manifestText = Get-Content -LiteralPath $manifestPath -Raw
$versionCode = if ($manifestText -match 'android:versionCode="(\d+)"') { $Matches[1] } else { '1' }
$versionName = if ($manifestText -match 'android:versionName="([^"]+)"') { $Matches[1] } else { '0.1.0' }

$unsigned = Join-Path $out 'openwsa-agent-unsigned.apk'
$flata = Get-ChildItem (Join-Path $out 'res-compiled') -Filter '*.flat' | ForEach-Object { $_.FullName }
& $aapt2 link -o $unsigned -I $androidJar --manifest $manifestPath `
    --java (Join-Path $out 'gen') --min-sdk-version 35 --target-sdk-version 35 `
    --version-code $versionCode --version-name $versionName @flata
if ($LASTEXITCODE -ne 0) { throw 'aapt2 link failed' }

Write-Host '== java classes =='
$sources = @(Get-ChildItem (Join-Path $root 'src') -Recurse -Filter '*.java' |
    ForEach-Object { $_.FullName })
$sources += Get-ChildItem (Join-Path $out 'gen') -Recurse -Filter '*.java' |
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
Add-Type -AssemblyName System.IO.Compression.FileSystem
$zip = [System.IO.Compression.ZipFile]::Open($unsigned, 'Update')
try {
    foreach ($pair in @(
            @{ Name = 'classes.dex'; Path = $dex },
            @{ Name = 'lib/x86_64/libopenwsa_agent.so'; Path = $lib })) {
        [void][System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile(
            $zip, $pair.Path, $pair.Name, [System.IO.Compression.CompressionLevel]::Optimal)
    }
} finally {
    $zip.Dispose()
}

Write-Host '== sign =='
$ErrorActionPreference = 'Continue'
$env:JAVA_HOME = $jbr
$aligned = Join-Path $out 'openwsa-agent-aligned.apk'
$signed = Join-Path $out 'openwsa-agent.apk'
& (Join-Path $buildTools 'zipalign.exe') -f -p 4 $unsigned $aligned
if ($LASTEXITCODE -ne 0) { throw 'zipalign failed' }

$platformKey = Join-Path $KeyDir 'platform.pk8'
$platformCert = Join-Path $KeyDir 'platform.x509.pem'
if (-not $DebugSign) {
    if (-not (Test-Path $platformKey) -or -not (Test-Path $platformCert)) {
        throw "Missing platform signing keys in $KeyDir (pass -DebugSign to use debug keystore)"
    }
    & (Join-Path $buildTools 'apksigner.bat') sign --key $platformKey --cert $platformCert `
        --out $signed $aligned 2>&1 | Where-Object { $_ -notmatch 'WARNING' }
    if ($LASTEXITCODE -ne 0) { throw 'apksigner sign (platform) failed' }
    $verifyOut = & (Join-Path $buildTools 'apksigner.bat') verify --print-certs $signed 2>&1
    if ($LASTEXITCODE -ne 0) { throw 'apksigner verify failed' }
    $certLine = ($verifyOut | Where-Object { $_ -match 'SHA-256 digest:' }) -join "`n"
    if ($certLine -notmatch 'c8a2e9bccf597c2fb6dc66bee293fc13f2fc47ec77bc6b2b0d52c11f51192ab8') {
        throw "Platform certificate SHA-256 mismatch: $certLine"
    }
    Write-Host 'signed with AOSP platform key (c8a2e9bc...92ab8)'
} else {
    $keystore = Join-Path $root 'build\debug.keystore'
    if (-not (Test-Path $keystore)) {
        & (Join-Path $jbr 'bin\keytool.exe') -genkeypair -keystore $keystore `
            -storepass android -keypass android -alias androiddebugkey `
            -dname 'CN=OpenWSA Agent Debug,O=OpenWSA,C=US' -keyalg RSA -keysize 2048 `
            -validity 10000 2>&1 | Out-Null
        if ($LASTEXITCODE -ne 0) { throw 'keytool failed' }
    }
    & (Join-Path $buildTools 'apksigner.bat') sign --ks $keystore --ks-pass pass:android `
        --key-pass pass:android --out $signed $aligned 2>&1 | Where-Object { $_ -notmatch 'WARNING' }
    if ($LASTEXITCODE -ne 0) { throw 'apksigner sign failed' }
    & (Join-Path $buildTools 'apksigner.bat') verify $signed 2>&1 | Where-Object { $_ -notmatch 'WARNING' }
    if ($LASTEXITCODE -ne 0) { throw 'apksigner verify failed' }
}

$badging = & $aapt2 dump badging $signed 2>&1
$badging | Where-Object { $_ -match '^package:|native-code' }
if (($badging -join "`n") -notmatch "native-code: 'x86_64'") { throw 'APK missing x86_64 native code' }
Write-Host "signed APK: $signed ($((Get-Item $signed).Length) bytes)"

# Also write the `aosp17.sh stage --agent` bundle, so a fresh checkout can build the
# launcher (which looks for guest/agent/build/openwsa-agent.apk) and an image from the
# same two scripts without keeping binaries in Git. -NoPrebuilts skips this, and the
# bundle can be produced later on its own with make-agent-prebuilts.ps1.
if (-not $NoPrebuilts) {
    & (Join-Path $root 'make-agent-prebuilts.ps1')
    if ($LASTEXITCODE -ne 0) { throw 'make-agent-prebuilts.ps1 failed' }
}
