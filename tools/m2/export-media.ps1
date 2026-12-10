#requires -Version 7.0
<#
.SYNOPSIS
    用一次封版构建产物重新导出 WHP 直连启动的 media（kernel / initrd / cmdline / *.cdisk）。

.DESCRIPTION
    launch（`openwsa run`）读的是 `.artifacts\whp-prepared`（`target\release\media` 是指向它的
    junction）。换了镜像却不重导 media，跑的还是旧镜像里的 super.img / vendor_dlkm。

    `image/prepare-whp.py` 的输入不是 image zip，而是 Cuttlefish 在 Linux 里 assemble 出来的
    实例目录，所以这里照着 `tools/m2/accept.ps1` 的前三步走，但不启动 VM：

      1. 解包 image zip 与 host 包到 work/assembly/
      2. WSL 里跑 Cuttlefish 的 bin/assemble_cvd（生成 composite disk 与实例目录）
      3. WSL 里跑 image/prepare-whp.py 导出到 <target>.new
      4. 把旧的 <target> 改名备份，把 <target>.new 换成 <target>（junction 不删、不重建）

    不要用 `--kernel-dist` 传本机 `.artifacts\kernel-dist`：那可能是旧内核，prepare-whp 会把它
    覆盖到新镜像导出物上。镜像自身 boot.img / vendor_boot.img 里的内核就是用构建时的
    kernel-dist 打的，不传才是这份镜像的真实内核。确实要替换时再显式传（脚本会校验 release）。

.PARAMETER Image
    `openwsa_x86_64-img-builder.zip`（.artifacts\image-final\<variant>\ 下）

.PARAMETER HostPackage
    同目录的 `cvd-host_package.tar.gz`

.PARAMETER Target
    导出目录，默认 `.artifacts\whp-prepared`（`target\release\media` 的 junction 目标）

.PARAMETER WorkDir
    assemble 工作目录，默认 `.artifacts\export`

.EXAMPLE
    pwsh -File tools\m2\export-media.ps1 `
        -Image .artifacts\image-final\userdebug\openwsa_x86_64-img-builder.zip `
        -HostPackage .artifacts\image-final\userdebug\cvd-host_package.tar.gz
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Image,
    [Parameter(Mandatory)][string]$HostPackage,
    [string]$Target,
    [string]$WorkDir,
    [string]$WslDistro = 'Debian',
    [string]$KernelDist,
    [int]$Cpus = 2,
    [int]$MemoryMiB = 4096,
    [switch]$KeepAssembly
)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
if (-not $Target)  { $Target = Join-Path $repo '.artifacts/whp-prepared' }
if (-not $WorkDir) { $WorkDir = Join-Path $repo '.artifacts/export' }
if (-not (Test-Path $WorkDir)) { New-Item -ItemType Directory -Force -Path $WorkDir | Out-Null }
$WorkDir = (Resolve-Path $WorkDir).Path
$Image       = (Resolve-Path $Image).Path
$HostPackage = (Resolve-Path $HostPackage).Path
if ($KernelDist) { $KernelDist = (Resolve-Path $KernelDist).Path }
# Target 允许还不存在（导出会补上），但父目录必须存在。
$Target = [System.IO.Path]::GetFullPath($Target)
$targetParent = Split-Path $Target -Parent
if (-not (Test-Path $targetParent)) { New-Item -ItemType Directory -Force -Path $targetParent | Out-Null }

function Step($m) { Write-Host "== $m ==" -ForegroundColor Cyan }
function Ok($m)   { Write-Host "   OK  $m" -ForegroundColor Green }

function ToWsl([string]$p) {
    $d = $p.Substring(0, 1).ToLower()
    return "/mnt/$d/" + ($p.Substring(3) -replace '\\', '/')
}
function InvokeWsl([string]$command, [string]$what) {
    $out = & wsl -d $WslDistro -- bash -lc $command 2>&1
    if ($LASTEXITCODE -ne 0) {
        $out | Select-Object -Last 20 | ForEach-Object { Write-Host "   $_" }
        throw "$what 失败（wsl exit $LASTEXITCODE）"
    }
    return $out
}

# ---------------------------------------------------------------- 1. 解包
$assembly = Join-Path $WorkDir 'assembly'
Step "解包到 $assembly"
if (Test-Path $assembly) { Remove-Item $assembly -Recurse -Force }
New-Item -ItemType Directory -Force -Path $assembly | Out-Null
$wa = ToWsl $assembly
InvokeWsl "cd '$wa' && tar -xzf '$(ToWsl $HostPackage)' && unzip -qo '$(ToWsl $Image)'" '解包' | Out-Null
if (-not (Test-Path (Join-Path $assembly 'bin/assemble_cvd'))) { throw 'host 包里没有 bin/assemble_cvd，host 包不完整？' }
Ok 'host 包 + 镜像已解包'

# ---------------------------------------------------------------- 2. assemble_cvd
Step 'assemble_cvd（WSL）'
$instance = Join-Path $assembly 'cuttlefish/instances/cvd-1'
if (Test-Path $instance) { Remove-Item $instance -Recurse -Force }
# 与 accept.ps1 相同的两个坑：HOME 必须指到 assembly；stdin 是 tty 时 CheckNoTTY 直接 abort。
InvokeWsl "cd '$wa' && HOME='$wa' ./bin/assemble_cvd --cpus=$Cpus --memory_mb=$MemoryMiB --gpu_mode=gfxstream_guest_angle --noresume > assemble.log 2>&1 < /dev/null" 'assemble_cvd（细节见 assembly/assemble.log）' | Out-Null
if (-not (Test-Path (Join-Path $instance 'os_composite.img'))) {
    Get-Content (Join-Path $assembly 'assemble.log') -Tail 20 | ForEach-Object { Write-Host "   $_" }
    throw 'assemble_cvd 没有生成 os_composite.img'
}
Ok 'composite disk 与实例目录就绪'

# ---------------------------------------------------------------- 3. prepare-whp
Step 'prepare-whp.py（WSL）'
$new = "$Target.new"
if (Test-Path $new) { Remove-Item $new -Recurse -Force }
$wn = ToWsl $new
$schema = Join-Path $repo '.m0/crosvm/protos/src/cdisk_spec.proto'
if (-not (Test-Path $schema)) { throw "缺 $schema（来自 crosvm 源码树），无法导出 composite disk 描述" }
$kdArg = if ($KernelDist) { "--kernel-dist '$(ToWsl $KernelDist)'" } else { '' }
# 输出目录由 prepare-whp.py 自己创建（已存在会 FileExistsError），这里不能先 mkdir。
InvokeWsl "cd '$(ToWsl $repo)' && python3 image/prepare-whp.py '$wa' '$wn' --schema '$(ToWsl $schema)' $kdArg" 'prepare-whp.py' |
    Select-Object -Last 5 | ForEach-Object { Write-Host "   $_" }

foreach ($required in @('kernel', 'initrd.img', 'cmdline.txt', 'os.cdisk', 'persistent.cdisk')) {
    $p = Join-Path $new $required
    if (-not (Test-Path $p) -or (Get-Item $p).Length -eq 0) { throw "导出结果缺 $required" }
}
Ok 'kernel / initrd / cmdline / *.cdisk 已导出'

# ---------------------------------------------------------------- 4. 换用新导出
Step "替换 $Target"
$backup = $null
if (Test-Path $Target) {
    $backup = "$Target.bak-" + (Get-Date -Format 'yyyyMMdd-HHmmss')
    Move-Item -LiteralPath $Target -Destination $backup
    Ok "旧导出改名到 $backup"
}
Move-Item -LiteralPath $new -Destination $Target
Ok '新导出就位（target\release\media junction 未动）'

$cmdline = Get-Content (Join-Path $Target 'cmdline.txt') -Raw
if ($cmdline -notmatch 'v4l2loopback\.max_buffers=4') {
    Write-Warning '新 media 的 cmdline.txt 没有 v4l2loopback.max_buffers=4（镜像命令行未带？启动器 build_kernel_cmdline 仍会补）'
}

$rows = Get-ChildItem $Target | ForEach-Object {
    [pscustomobject]@{
        Name = $_.Name
        MiB  = if ($_.PSIsContainer) { '-' } else { [math]::Round($_.Length / 1MB, 1) }
        Time = $_.LastWriteTime.ToString('yyyy-MM-dd HH:mm:ss')
    }
}
$rows | Format-Table -AutoSize | Out-String | Write-Host
Write-Host "cmdline.txt: $($cmdline.Trim())"

if (-not $KeepAssembly) {
    Remove-Item $assembly -Recurse -Force -ErrorAction SilentlyContinue
    Ok 'assembly 已清理（需要保留请加 -KeepAssembly）'
}
if ($backup) { Write-Host "旧导出保留在 $backup（确认无误后可删）" }
Write-Host '完成。下一步：用 --camera-auto --logcat 起 VM，看 <run_dir>\logcat.log。' -ForegroundColor Green
