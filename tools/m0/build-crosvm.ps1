#requires -Version 7.0
<#
.SYNOPSIS
    克隆并构建 OpenWSA 使用的 crosvm Windows 分支（WHP 后端）。

.DESCRIPTION
    M0 需要 crosvm 的 Windows 构建，并打开三个在本仓库记录过的配置：
    - composite-disk：Cuttlefish 的磁盘是 composite disk 描述符；
    - stats：crosvm 统计 VMM 出口；
    - vmm/crosvm/ 下的本地补丁（qcow2 backing format、输入错误循环、8250 串口输入、
      退出统计死锁、net 队列启动、窗口显示与 DIB 呈现），按文件名顺序应用。

    源码放在仓库外（默认 .m0/crosvm），许可证 BSD-3-Clause。构建产物不提交。

.PARAMETER Source
    crosvm 检出目录。

.PARAMETER Commit
    固定提交。M0 数据只对同一提交可比。

.PARAMETER ProtocDir
    protoc 安装目录；缺省时下载到 tools/m0/cache/protoc。

.PARAMETER GfxstreamLibDir
    含 gfxstream_backend.lib 的目录。指定后打开 gfxstream 与 gfxstream_display，
    并将构建产物放在 -TargetDir（默认 .m1/crosvm）。

.PARAMETER TargetDir
    Cargo 构建目录。更换 gfxstream 导入库时使用新的目录。

.PARAMETER Sandbox
    编译 Windows sandbox 特性。默认将产物放在 .m1/crosvm-sandbox。

.EXAMPLE
    ./build-crosvm.ps1
#>
[CmdletBinding()]
param(
    [string]$Source = (Join-Path $PSScriptRoot '../../.m0/crosvm'),
    [string]$Commit = '573d0db04bf77a7ed439d03b2c5619004bffd1c4',
    [string]$ProtocDir,
    [string]$GfxstreamLibDir,
    [string]$TargetDir,
    [switch]$Sandbox,
    [switch]$Force
)

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.Encoding]::UTF8

$repo = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$patchDir = Join-Path $repo 'vmm/crosvm'
$cache = Join-Path $repo 'tools/m0/cache'

# cargo 的 build script（crosvm 的 proto 生成）会把临时目录建在 $TMP 下。仓外的
# 临时目录在受控环境（Defender 受控文件夹、受限令牌、非交互会话）里会报
# "os error 5 拒绝访问"，构建在 proto 阶段就失败，且每次随机挂在不同 crate 上。
# 统一指到仓内，构建可复现。
$tmpRoot = Join-Path $repo '.m0/tmp'
New-Item -ItemType Directory -Force -Path $tmpRoot | Out-Null
$env:TMP = $tmpRoot
$env:TEMP = $tmpRoot
if (-not $ProtocDir) { $ProtocDir = Join-Path $cache 'protoc' }
$protocVersion = '21.12'
$protocSha = '71852A30CF62975358EDFCBBFF93086E8857A079C8E4D6904881AA968D65C7F9'
$protocZip = Join-Path $cache "protoc-$protocVersion.zip"
$features = 'all-msvc64,whpx,stats,composite-disk'
if ($Sandbox) {
    $features += ',sandbox'
    if (-not $TargetDir) { $TargetDir = Join-Path $repo '.m1/crosvm-sandbox' }
}
if ($GfxstreamLibDir) {
    $GfxstreamLibDir = (Resolve-Path -LiteralPath $GfxstreamLibDir).Path
    if (-not (Test-Path -LiteralPath (Join-Path $GfxstreamLibDir 'gfxstream_backend.lib') -PathType Leaf)) {
        throw "缺少 gfxstream_backend.lib：$GfxstreamLibDir"
    }
    $features += ',gfxstream,gfxstream_display'
    if (-not $TargetDir) { $TargetDir = Join-Path $repo '.m1/crosvm' }
}
$cargoArgs = @('build', '--release', '--features', $features)
if ($TargetDir) {
    $TargetDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($TargetDir)
    $cargoArgs += @('--target-dir', $TargetDir)
}

New-Item -ItemType Directory -Force $cache | Out-Null

if (-not (Test-Path (Join-Path $Source '.git'))) {
    Write-Host "克隆 crosvm 到 $Source ..."
    New-Item -ItemType Directory -Force (Split-Path $Source) | Out-Null
    git clone https://chromium.googlesource.com/crosvm/crosvm $Source
    if ($LASTEXITCODE -ne 0) { throw 'git clone 失败' }
}

Push-Location $Source
$previousGfxstreamPath = $env:GFXSTREAM_PATH_RELEASE
try {
    $Source = (Get-Location).Path
    git fetch origin $Commit --depth 1
    if ($LASTEXITCODE -ne 0) { git fetch origin }
    git checkout --force $Commit
    if ($LASTEXITCODE -ne 0) { throw "无法检出 $Commit" }
    git submodule update --init --recursive
    if ($LASTEXITCODE -ne 0) { throw 'git submodule 失败' }

    foreach ($patch in Get-ChildItem $patchDir -Filter '*.patch' | Sort-Object Name) {
        git apply --reverse --check $patch.FullName 2>$null
        if ($LASTEXITCODE -eq 0) {
            Write-Host "补丁已应用：$($patch.Name)"
            continue
        }
        Write-Host "应用补丁：$($patch.Name)"
        # Track new patch files so the next forced checkout can reset them too.
        git apply --intent-to-add $patch.FullName
        if ($LASTEXITCODE -ne 0) { throw "无法应用 $($patch.Name)" }
    }

    if (-not (Test-Path (Join-Path $ProtocDir 'bin/protoc.exe'))) {
        if (-not (Test-Path $protocZip)) {
            $url = "https://github.com/protocolbuffers/protobuf/releases/download/v$protocVersion/protoc-$protocVersion-win64.zip"
            Write-Host "下载 protoc $protocVersion ..."
            & curl.exe -L --fail --retry 5 --retry-all-errors -o $protocZip $url
            if ($LASTEXITCODE -ne 0) { throw 'protoc 下载失败' }
        }
        $hash = (Get-FileHash -Algorithm SHA256 $protocZip).Hash
        if ($hash -ne $protocSha) { throw "protoc 校验失败：$hash" }
        Expand-Archive -Force $protocZip $ProtocDir
    }

    $env:PATH = "$(Join-Path $ProtocDir 'bin');$env:PATH"
    if ($GfxstreamLibDir) { $env:GFXSTREAM_PATH_RELEASE = $GfxstreamLibDir }
    Write-Host "构建 crosvm（release，$features）..."
    cargo @cargoArgs
    if ($LASTEXITCODE -ne 0) { throw 'cargo build 失败' }

    if (-not $TargetDir) { $TargetDir = Join-Path $Source 'target' }
    $binary = Join-Path $TargetDir 'release/crosvm.exe'
    if (-not (Test-Path $binary)) { throw "没有找到 $binary" }
    Write-Host "完成：$binary"
    $binary
} finally {
    if ($GfxstreamLibDir) { $env:GFXSTREAM_PATH_RELEASE = $previousGfxstreamPath }
    Pop-Location
}

