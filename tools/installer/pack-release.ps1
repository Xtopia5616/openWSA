<#
.SYNOPSIS
打包 OpenWSA 的 GitHub Release 分发压缩包（支持纯启动器包、VMM 组件包、系统镜像包与开箱即用整合包）。

.DESCRIPTION
输出的命名规范与图形化启动器「组件与下载」页面完全匹配，上传到 GitHub Releases 后用户可直接在应用内一键识别与下载安装：
- OpenWSA-v<版本>-win64-launcher.zip   ：独立启动器（openwsa.exe + openwsa-gui.exe + 安装脚本）
- OpenWSA-v<版本>-win64-vmm-crosvm.zip ：VMM 运行时（crosvm.exe + gfxstream_backend.dll）
- OpenWSA-v<版本>-win64-media.zip      ：Android 系统镜像目录（media/）
- OpenWSA-v<版本>-win64-bundle.zip     ：开箱即用完整整合包（解压双击 openwsa-gui.exe 即可使用）
- SHA256SUMS.txt                       ：全部发行包的 SHA-256 校验清单
#>
[CmdletBinding()]
param(
    [string]$Version,
    [string]$OutDir,
    [string]$CrosvmExe,
    [string]$GfxstreamDll,
    [string]$MediaDir,
    [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path

if (-not $Version) {
    $cargoToml = Get-Content -LiteralPath (Join-Path $repoRoot 'Cargo.toml') -Raw
    if ($cargoToml -match '(?m)^version\s*=\s*"([^"]+)"') {
        $Version = $Matches[1]
    } else {
        $Version = '0.2.3'
    }
}
if (-not $OutDir) {
    $OutDir = Join-Path $repoRoot "dist\v$Version"
}

function Find-FirstFile {
    param([string[]]$Candidates)
    foreach ($c in $Candidates) {
        if ($c -and (Test-Path -LiteralPath $c -PathType Leaf)) {
            return (Resolve-Path -LiteralPath $c).Path
        }
    }
    return $null
}

# 与 crosvm.exe 同目录的运行时 DLL。crosvm 静态加载这些库，缺任一文件都会在没有提示的情况下退出，
# 所以 VMM 运行时包与整合包必须把它同目录下的 DLL 一起发。
$runtimeDlls = @('gfxstream_backend.dll', 'libslirp-0.dll', 'r8Brain.dll')

function Test-OpenWsaMediaDir {
    param([string]$Dir)
    if (-not $Dir -or -not (Test-Path -LiteralPath $Dir -PathType Container)) { return $false }
    foreach ($f in @('kernel', 'initrd.img', 'cmdline.txt', 'os.cdisk')) {
        if (-not (Test-Path -LiteralPath (Join-Path $Dir $f) -PathType Leaf)) { return $false }
    }
    return $true
}

if (-not $SkipBuild) {
    Write-Host '[1/4] 编译优化版启动器（cargo build --release --workspace）...'
    Push-Location $repoRoot
    try {
        & cargo build --release --workspace
        if ($LASTEXITCODE -ne 0) { throw "cargo build 失败（退出码 $LASTEXITCODE）" }
    } finally {
        Pop-Location
    }
}

$openwsaExe = Join-Path $repoRoot 'target\release\openwsa.exe'
$openwsaGuiExe = Join-Path $repoRoot 'target\release\openwsa-gui.exe'
if (-not (Test-Path -LiteralPath $openwsaExe -PathType Leaf)) {
    throw "未找到 $openwsaExe，请去掉 -SkipBuild 重新构建。"
}

if (-not $CrosvmExe) {
    $CrosvmExe = Find-FirstFile @(
        (Join-Path $repoRoot '.artifacts\crosvm-gfx\release\crosvm.exe'),
        (Join-Path $repoRoot '.m1\crosvm\release\crosvm.exe'),
        (Join-Path $repoRoot '.m1\crosvm-sandbox\release\crosvm.exe'),
        (Join-Path $repoRoot '.m0\crosvm\target\release\crosvm.exe'),
        (Join-Path $repoRoot '.m0\src\crosvm\target\release\crosvm.exe'),
        (Join-Path $env:LOCALAPPDATA 'OpenWSA\crosvm.exe')
    )
}

if (-not $GfxstreamDll) {
    $gfxCandidates = @()
    if ($CrosvmExe) {
        $gfxCandidates += (Join-Path (Split-Path -Parent $CrosvmExe) 'gfxstream_backend.dll')
    }
    $gfxCandidates += @(
        (Join-Path $repoRoot '.artifacts\gfxstream-build\gfxstream_backend.dll'),
        (Join-Path $repoRoot '.m1\gfxstream-build\gfxstream_backend.dll'),
        (Join-Path $env:LOCALAPPDATA 'OpenWSA\gfxstream_backend.dll')
    )
    $GfxstreamDll = Find-FirstFile $gfxCandidates
}

if (-not $MediaDir) {
    foreach ($cand in @(
        (Join-Path $repoRoot 'media'),
        (Join-Path $repoRoot '.artifacts\whp-digitalis'),
        (Join-Path $repoRoot '.artifacts\whp-m2-final'),
        (Join-Path $env:LOCALAPPDATA 'OpenWSA\media')
    )) {
        if (Test-OpenWsaMediaDir $cand) {
            $MediaDir = (Resolve-Path -LiteralPath $cand).Path
            break
        }
    }
}

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$staging = Join-Path $OutDir '.staging'
if (Test-Path -LiteralPath $staging) { Remove-Item -Recurse -Force $staging }
New-Item -ItemType Directory -Force -Path $staging | Out-Null

function Compress-FolderZip {
    param([string]$SourceDir, [string]$ZipPath)
    if (Test-Path -LiteralPath $ZipPath) { Remove-Item -Force $ZipPath }
    # 使用 Windows 11 内置 bsdtar 打包 zip，对 GB 级系统镜像更稳定且更快
    & tar.exe -a -c -f $ZipPath -C $SourceDir .
    if ($LASTEXITCODE -ne 0) {
        Compress-Archive -Path (Join-Path $SourceDir '*') -DestinationPath $ZipPath -Force
    }
}

$artifacts = @()

Write-Host '[2/4] 打包独立启动器包...'
$launcherStage = Join-Path $staging 'launcher'
New-Item -ItemType Directory -Force -Path $launcherStage | Out-Null
Copy-Item -Force -LiteralPath $openwsaExe -Destination (Join-Path $launcherStage 'openwsa.exe')
if (Test-Path -LiteralPath $openwsaGuiExe -PathType Leaf) {
    Copy-Item -Force -LiteralPath $openwsaGuiExe -Destination (Join-Path $launcherStage 'openwsa-gui.exe')
}
Copy-Item -Force -LiteralPath (Join-Path $repoRoot 'tools\installer\install-openwsa.ps1') -Destination $launcherStage
Copy-Item -Force -LiteralPath (Join-Path $repoRoot 'tools\installer\uninstall-openwsa.ps1') -Destination $launcherStage
Copy-Item -Force -LiteralPath (Join-Path $repoRoot 'README.md') -Destination $launcherStage
Copy-Item -Force -LiteralPath (Join-Path $repoRoot 'LICENSE') -Destination $launcherStage

$agentApk = Join-Path $repoRoot 'guest\agent\build\openwsa-agent.apk'
$agentManifest = Join-Path $repoRoot 'guest\agent\AndroidManifest.xml'
if (Test-Path -LiteralPath $agentApk -PathType Leaf) {
    Copy-Item -Force -LiteralPath $agentApk -Destination (Join-Path $launcherStage 'openwsa-agent.apk')
    if ((Test-Path -LiteralPath $agentManifest -PathType Leaf) -and
        ([System.IO.File]::ReadAllText($agentManifest) -match 'android:versionCode="(\d+)"')) {
        [System.IO.File]::WriteAllText((Join-Path $launcherStage 'openwsa-agent.version'), $Matches[1])
    }
}

$launcherZip = Join-Path $OutDir "OpenWSA-v$Version-win64-launcher.zip"
Compress-FolderZip $launcherStage $launcherZip
$artifacts += $launcherZip
Write-Host "  已生成：$launcherZip"

if ($CrosvmExe) {
    Write-Host "[3/4] 打包 VMM 运行时包（来源：$CrosvmExe）..."
    $vmmStage = Join-Path $staging 'vmm'
    New-Item -ItemType Directory -Force -Path $vmmStage | Out-Null
    Copy-Item -Force -LiteralPath $CrosvmExe -Destination (Join-Path $vmmStage 'crosvm.exe')
    if ($GfxstreamDll) {
        Copy-Item -Force -LiteralPath $GfxstreamDll -Destination (Join-Path $vmmStage 'gfxstream_backend.dll')
    }
    $crosvmDir = Split-Path -Parent $CrosvmExe
    foreach ($dll in $runtimeDlls) {
        if ($dll -eq 'gfxstream_backend.dll') { continue }
        $path = Join-Path $crosvmDir $dll
        if (Test-Path -LiteralPath $path -PathType Leaf) {
            Copy-Item -Force -LiteralPath $path -Destination $vmmStage
        } else {
            throw "crosvm.exe 依赖 $dll，但它的目录 $crosvmDir 里没有；缺这个文件 crosvm 会静默退出。"
        }
    }
    $vmmZip = Join-Path $OutDir "OpenWSA-v$Version-win64-vmm-crosvm.zip"
    Compress-FolderZip $vmmStage $vmmZip
    $artifacts += $vmmZip
    Write-Host "  已生成：$vmmZip"
} else {
    Write-Warning '未找到 crosvm.exe，跳过 VMM 运行时包（可传 -CrosvmExe <路径>）。'
}

if ($MediaDir) {
    Write-Host "[3/4] 打包 Android 系统镜像包（来源：$MediaDir）..."
    $mediaStage = Join-Path $staging 'media-pkg\media'
    New-Item -ItemType Directory -Force -Path $mediaStage | Out-Null
    Copy-Item -Recurse -Force -Path (Join-Path $MediaDir '*') -Destination $mediaStage
    $mediaZip = Join-Path $OutDir "OpenWSA-v$Version-win64-media.zip"
    Compress-FolderZip (Join-Path $staging 'media-pkg') $mediaZip
    $artifacts += $mediaZip
    Write-Host "  已生成：$mediaZip"
} else {
    Write-Warning '未找到 Android 系统镜像目录，跳过镜像包（可传 -MediaDir <目录>）。'
}

if ($CrosvmExe -and $MediaDir) {
    Write-Host '[3/4] 打包开箱即用完整整合包...'
    $bundleStage = Join-Path $staging 'bundle'
    New-Item -ItemType Directory -Force -Path $bundleStage | Out-Null
    Copy-Item -Recurse -Force -Path (Join-Path $launcherStage '*') -Destination $bundleStage
    Copy-Item -Force -LiteralPath $CrosvmExe -Destination (Join-Path $bundleStage 'crosvm.exe')
    if ($GfxstreamDll) {
        Copy-Item -Force -LiteralPath $GfxstreamDll -Destination (Join-Path $bundleStage 'gfxstream_backend.dll')
    }
    foreach ($dll in $runtimeDlls) {
        if ($dll -eq 'gfxstream_backend.dll') { continue }
        $path = Join-Path (Split-Path -Parent $CrosvmExe) $dll
        if (Test-Path -LiteralPath $path -PathType Leaf) {
            Copy-Item -Force -LiteralPath $path -Destination $bundleStage
        } else {
            throw "整合包缺少 crosvm 依赖的 $dll；缺这个文件 crosvm 会静默退出。"
        }
    }
    $bundleMedia = Join-Path $bundleStage 'media'
    New-Item -ItemType Directory -Force -Path $bundleMedia | Out-Null
    Copy-Item -Recurse -Force -Path (Join-Path $MediaDir '*') -Destination $bundleMedia
    $bundleZip = Join-Path $OutDir "OpenWSA-v$Version-win64-bundle.zip"
    Compress-FolderZip $bundleStage $bundleZip
    $artifacts += $bundleZip
    Write-Host "  已生成：$bundleZip"
}

Write-Host '[4/4] 生成 SHA256SUMS.txt...'
$hashLines = foreach ($a in $artifacts) {
    $h = (Get-FileHash -Algorithm SHA256 -LiteralPath $a).Hash.ToLowerInvariant()
    "$h  $(Split-Path -Leaf $a)"
}
$shaFile = Join-Path $OutDir 'SHA256SUMS.txt'
Set-Content -LiteralPath $shaFile -Value $hashLines -Encoding UTF8

Remove-Item -Recurse -Force $staging
Write-Host ""
Write-Host "打包完成！输出目录：$OutDir"
Get-ChildItem -LiteralPath $OutDir | Select-Object Name, Length | Format-Table -AutoSize
