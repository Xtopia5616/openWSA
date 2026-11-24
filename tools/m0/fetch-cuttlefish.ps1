#requires -Version 7.0
<#
.SYNOPSIS
    下载 Google 预编译的 Cuttlefish 镜像与同构建的 host 包。

.DESCRIPTION
    M0 使用 `aosp_cf_x86_64_only_phone-userdebug` 预编译镜像。Android CI 的
    普通下载地址返回的是查看器页面，真正的文件在页面里签发的 GCS 地址上，
    且有效期只有一天。本脚本先取查看器页面、解出签名地址，再下载并校验
    SHA-256。

    构建号、目标与校验和记录在 cuttlefish.lock.json 中。默认按锁定值下载，
    这样不同时间、不同机器上的 M0 数据才可比较；-Latest 才去 CI 查询最新
    已知可用构建。

.PARAMETER BuildId
    覆盖锁定文件中的构建号。

.PARAMETER Destination
    镜像解压目录，默认 images/cuttlefish。

.PARAMETER Latest
    向 Android CI 查询该分支当前最新的已知可用构建，而不是用锁定值。

.PARAMETER UpdateLock
    下载完成后把实际构建号与校验和写回锁定文件。会改变 M0 的基线，谨慎使用。

.EXAMPLE
    ./fetch-cuttlefish.ps1

.EXAMPLE
    ./fetch-cuttlefish.ps1 -Latest -UpdateLock
#>
[CmdletBinding()]
param(
    [string]$BuildId,
    [string]$Destination = (Join-Path $PSScriptRoot 'images/cuttlefish'),
    [switch]$Latest,
    [switch]$UpdateLock
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Console]::OutputEncoding = [Text.Encoding]::UTF8

$lockPath = Join-Path $PSScriptRoot 'cuttlefish.lock.json'
$defaults = [ordered]@{
    branch  = 'aosp-android-latest-release'
    target  = 'aosp_cf_x86_64_only_phone-userdebug'
    build_id = '16968706'
    android = '17'
}
$lock = if (Test-Path $lockPath) {
    Get-Content $lockPath -Raw | ConvertFrom-Json -AsHashtable
} else {
    @{}
}
foreach ($key in $defaults.Keys) {
    if (-not $lock.ContainsKey($key)) { $lock[$key] = $defaults[$key] }
}

$branch = $lock.branch
$target = $lock.target
if ($BuildId) { $lock.build_id = $BuildId }

function Get-CiStatus([string]$branch, [string]$target) {
    $url = "https://ci.android.com/builds/branches/$branch/targets/$target/status.json"
    $status = Invoke-RestMethod -Uri $url -TimeoutSec 60
    if (-not $status.target.last_known_good_build -or $status.target.last_known_good_build -eq '0') {
        throw "Android CI 没有返回 $branch/$target 的已知可用构建"
    }
    $status.target.last_known_good_build
}

if ($Latest) {
    $lock.build_id = Get-CiStatus $branch $target
    Write-Host "最新已知可用构建：$($lock.build_id)"
}

$buildId = [string]$lock.build_id
$product = 'aosp_cf_x86_64_only_phone'
$files = @(
    [pscustomobject]@{
        Name = "$product-img-$buildId.zip"
        Kind = 'archive'
        Sha256 = if ($lock.ContainsKey('archive') -and $lock.archive.build_id -eq $buildId) { $lock.archive.sha256 } else { $null }
        Size = if ($lock.ContainsKey('archive') -and $lock.archive.build_id -eq $buildId) { $lock.archive.size } else { $null }
        Path = $null
    },
    [pscustomobject]@{
        Name = 'cvd-host_package.tar.gz'
        Kind = 'host'
        Sha256 = if ($lock.ContainsKey('host_package') -and $lock.host_package.build_id -eq $buildId) { $lock.host_package.sha256 } else { $null }
        Size = if ($lock.ContainsKey('host_package') -and $lock.host_package.build_id -eq $buildId) { $lock.host_package.size } else { $null }
        Path = $null
    }
)

function Get-ArtifactUrl([string]$buildId, [string]$target, [string]$name) {
    $viewer = "https://ci.android.com/builds/submitted/$buildId/$target/latest/$name"
    $page = Invoke-WebRequest -Uri $viewer -TimeoutSec 60
    $match = [regex]::Match($page.Content, '"artifactUrl":"([^"]+)"')
    if (-not $match.Success) {
        throw "在构建 $buildId 的页面里找不到 $name 的下载地址；构建可能已被清理"
    }
    $match.Groups[1].Value.Replace('\u0026', '&').Replace('\/', '/')
}

function Save-Artifact([string]$url, [string]$path) {
    $part = "$path.part"
    Remove-Item -Force $part -ErrorAction SilentlyContinue
    if (Get-Command curl.exe -ErrorAction SilentlyContinue) {
        & curl.exe -L --fail --retry 8 --retry-delay 5 --retry-all-errors -o $part $url
        if ($LASTEXITCODE -ne 0) {
            Remove-Item -Force $part -ErrorAction SilentlyContinue
            throw "下载失败（curl 退出码 $LASTEXITCODE）：$url"
        }
    } else {
        Invoke-WebRequest -Uri $url -OutFile $part -TimeoutSec 3600
    }
    Move-Item -Force $part $path
}

New-Item -ItemType Directory -Force $Destination | Out-Null
$source = Join-Path $PSScriptRoot 'cache'
New-Item -ItemType Directory -Force $source | Out-Null

foreach ($file in $files) {
    $path = Join-Path $source $file.Name
    if (-not (Test-Path $path) -or ((Get-Item $path).Length -eq 0)) {
        Write-Host "下载 $($file.Name)（构建 $buildId）..."
        $url = Get-ArtifactUrl $buildId $target $file.Name
        Save-Artifact $url $path
    }
    $item = Get-Item $path
    Write-Host ("{0}：{1:N1} MiB" -f $file.Name, ($item.Length / 1MB))
    if ($file.Size -and $item.Length -ne [long]$file.Size) {
        throw "$($file.Name) 大小是 $($item.Length)，锁定值是 $($file.Size)"
    }
    $sha = (Get-FileHash -Algorithm SHA256 $path).Hash
    if ($file.Sha256 -and $sha -ne $file.Sha256) {
        throw "$($file.Name) 的 SHA-256 是 $sha，锁定值是 $($file.Sha256)"
    }
    $file.Sha256 = $sha
    $file.Size = $item.Length
    $file.Path = $path
}

Write-Host "解压镜像到 $Destination ..."
Remove-Item -Recurse -Force (Join-Path $Destination 'image') -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force (Join-Path $Destination 'image') | Out-Null
tar.exe -xf (Join-Path $source "$product-img-$buildId.zip") -C (Join-Path $Destination 'image')
if ($LASTEXITCODE -ne 0) { throw "解压镜像失败（tar 退出码 $LASTEXITCODE）" }

Write-Host "解压 host 包到 $Destination ..."
Remove-Item -Recurse -Force (Join-Path $Destination 'host') -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force (Join-Path $Destination 'host') | Out-Null
tar.exe -xzf (Join-Path $source 'cvd-host_package.tar.gz') -C (Join-Path $Destination 'host')
if ($LASTEXITCODE -ne 0) { throw "解压 host 包失败（tar 退出码 $LASTEXITCODE）" }

if ($UpdateLock -or -not (Test-Path $lockPath)) {
    $lock = [ordered]@{
        branch       = $branch
        target       = $target
        build_id     = $buildId
        android      = $lock.android
        archive      = [ordered]@{ build_id = $buildId; sha256 = $files[0].Sha256; size = $files[0].Size }
        host_package = [ordered]@{ build_id = $buildId; sha256 = $files[1].Sha256; size = $files[1].Size }
    }
    $lock | ConvertTo-Json -Depth 4 | Set-Content -Encoding utf8 $lockPath
    Write-Host "已更新 $lockPath"
}

Write-Host "完成：构建 $buildId，镜像在 $(Join-Path $Destination 'image')"
