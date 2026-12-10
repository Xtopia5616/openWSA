#requires -Version 7.0
<#
.SYNOPSIS
    一条命令完成 OpenWSA 镜像的 WHP 启动验收：解包 → assemble_cvd → prepare-whp → 启动 → 解析。

.DESCRIPTION
    把 2026-12-09 那轮手工验收的步骤固化成脚本，输入的只有构建产物：

      1. 解包 image zip 与 host 包到工作目录的 assembly/
      2. 在 WSL 里跑 Cuttlefish 的 bin/assemble_cvd（生成 composite disk 与实例目录）
      3. 在 WSL 里跑 image/prepare-whp.py（导出 kernel / initrd / cmdline / *.cdisk）
      3.5 用 tools/m2/image-props.py 从 initrd 的 prop.default / bootconfig 读镜像属性
      4. 启动 crosvm（串口只等启动标记）并抓 logcat
      5. 解析 run.json、logcat 与镜像属性，打印 PASS/FAIL 表

    为什么不用 getprop/OWPROBE：`user` 构建 ro.debuggable=0，init 不启动 ttyS0 的 console
    shell，镜像里也没有 su，客机里执行不了命令。API/指纹/verity 因此取自镜像自身，
    VULKAN/GLES 取自 SurfaceFlinger/ANGLE 在 logcat 里打出的 Vulkan/GLES 设备行，
    并核对宿主侧 gfxstream 日志。

    验收判据见 docs/status/2026-12-09-user-acceptance.md。

.EXAMPLE
    ./tools/m2/accept.ps1 -Image .artifacts/image-userdebug/openwsa_x86_64-img-builder.zip `
        -HostPackage .artifacts/image-userdebug/cvd-host_package.tar.gz `
        -KernelDist .artifacts/kernel-dist -Variant userdebug
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Image,
    [Parameter(Mandatory)][string]$HostPackage,
    [string]$KernelDist,
    [string]$WorkDir,
    [string]$WslDistro = 'Debian',
    [string]$Crosvm,
    [string]$GfxstreamLibDir,
    [ValidateSet('2d', 'gfxstream-guest-angle')][string]$GpuMode = 'gfxstream-guest-angle',
    [string]$DisplayPreset = 'Legacy',
    [int]$Cpus = 2,
    [int]$MemoryMiB = 4096,
    [int]$ProbeTimeoutSec = 900,
    [string]$Variant = 'unknown',
    [switch]$KeepAssembly
)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
# 不放 .m2：那个目录带 Low 完整性标签与沙箱 ACE，继承下来的镜像文件会被 crosvm 的块设备子进程拒绝（os error 5）。
if (-not $WorkDir) { $WorkDir = Join-Path $repo '.artifacts/accept' }
$resolved = (Resolve-Path $WorkDir -ErrorAction SilentlyContinue)
if (-not $resolved) { New-Item -ItemType Directory -Force -Path $WorkDir | Out-Null }
$WorkDir = (Resolve-Path $WorkDir).Path

$Image       = (Resolve-Path $Image).Path
$HostPackage = (Resolve-Path $HostPackage).Path
if ($KernelDist) { $KernelDist = (Resolve-Path $KernelDist).Path }
if (-not $Crosvm) {
    foreach ($c in @('.m1/crosvm/release/crosvm.exe', '.m0/crosvm/target/release/crosvm.exe')) {
        $p = Join-Path $repo $c
        if (Test-Path $p) { $Crosvm = $p; break }
    }
    if (-not $Crosvm) { throw '找不到 crosvm.exe，请用 -Crosvm 指定，或先跑 tools/m0/build-crosvm.ps1' }
} else { $Crosvm = (Resolve-Path $Crosvm).Path }
if ($GfxstreamLibDir) { $GfxstreamLibDir = (Resolve-Path $GfxstreamLibDir).Path }

function Step($m) { Write-Host "== $m ==" -ForegroundColor Cyan }
function Ok($m)   { Write-Host "   OK  $m" -ForegroundColor Green }
function Bad($m)  { Write-Host "  FAIL $m" -ForegroundColor Red }

function ToWsl([string]$p) {
    $d = $p.Substring(0,1).ToLower()
    return "/mnt/$d/" + ($p.Substring(3) -replace '\\','/')
}
function InvokeWsl([string]$command, [string]$what) {
    $out = & wsl -d $WslDistro -- bash -lc $command 2>&1
    if ($LASTEXITCODE -ne 0) {
        $out | Select-Object -Last 15 | ForEach-Object { Write-Host "   $_" }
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
$legacy = Join-Path $assembly 'bin/assemble_cvd'
if (-not (Test-Path $legacy)) { throw "host 包里没有 bin/assemble_cvd，host 包不完整？" }
Ok 'host 包 + 镜像已解包'

# ---------------------------------------------------------------- 2. assemble_cvd
Step 'assemble_cvd（WSL）'
$instance = Join-Path $assembly 'cuttlefish/instances/cvd-1'
if (Test-Path $instance) { Remove-Item $instance -Recurse -Force }
# assemble_cvd 把 $HOME 当成 cuttlefish 根，必须显式指到 assembly，否则去找 $HOME/etc/cvd_config。
# 另外它有一道 CheckNoTTY：stdin 是终端就直接 abort（exit 134），所以必须喂 /dev/null。
InvokeWsl "cd '$wa' && HOME='$wa' ./bin/assemble_cvd --cpus=$Cpus --memory_mb=$MemoryMiB --gpu_mode=gfxstream_guest_angle --noresume > assemble.log 2>&1 < /dev/null" 'assemble_cvd（细节见 assembly/assemble.log）' | Out-Null
if (-not (Test-Path (Join-Path $instance 'os_composite.img'))) {
    Get-Content (Join-Path $assembly 'assemble.log') -Tail 15 | ForEach-Object { Write-Host "   $_" }
    throw 'assemble_cvd 没有生成 os_composite.img'
}
Ok 'composite disk 与实例目录就绪'

# ---------------------------------------------------------------- 3. prepare-whp
Step 'prepare-whp.py（WSL）'
$prepared = Join-Path $WorkDir 'prepared'
if (Test-Path $prepared) { Remove-Item $prepared -Recurse -Force }
$wp = ToWsl $prepared
$schema = Join-Path $repo '.m0/crosvm/protos/src/cdisk_spec.proto'
if (-not (Test-Path $schema)) { throw "缺 $schema（来自 crosvm 源码树），无法导出 composite disk 描述" }
$kdArg = if ($KernelDist) { "--kernel-dist '$(ToWsl $KernelDist)'" } else { '' }
# 输出目录由 prepare-whp.py 自己创建（已存在会 FileExistsError），这里不能先 mkdir。
InvokeWsl "cd '$(ToWsl $repo)' && python3 image/prepare-whp.py '$wa' '$wp' --schema '$(ToWsl $schema)' $kdArg" 'prepare-whp.py' | Select-Object -Last 3 | ForEach-Object { Write-Host "   $_" }
Ok 'kernel / initrd / cmdline / *.cdisk 已导出'

# ---------------------------------------------------------------- 3.5 镜像属性
Step '读取镜像属性（user 无串口 shell，getprop 不可用）'
$propsJson = Join-Path $WorkDir 'image-props.json'
InvokeWsl "cd '$(ToWsl $repo)' && python3 tools/m2/image-props.py --initrd '$(ToWsl (Join-Path $prepared 'initrd.img'))' --json '$(ToWsl $propsJson)'" 'image-props.py' | ForEach-Object { Write-Host "   $_" }
$props = Get-Content $propsJson -Raw | ConvertFrom-Json
Ok "SDK $($props.sdk)，build.type=$($props.build_type)，$($props.fingerprint_key) 已读"

# ---------------------------------------------------------------- 4. 启动
Step '启动（crosvm WHP，gfxstream）'
$probe = Join-Path $WorkDir 'probe.script'
# user 构建 ro.debuggable=0，init 不启动 ttyS0 的 console shell，镜像里也没有 su；
# 串口只负责等启动标记，其余判据取自 logcat（ANGLE / SurfaceFlinger / virtio-gpu）与镜像属性。
@(
    'expect ^\[\s*\d+\.\d+\]\s+init:\s+processing\s+action\s+\(sys\.boot_completed=1\)\s+from --timeout 300',
    'quit'
) | Set-Content $probe -Encoding ascii

$runDir = Join-Path $WorkDir ('run-' + (Get-Date -Format 'yyyyMMdd-HHmmss'))
if ($GfxstreamLibDir) { $env:PATH = "$GfxstreamLibDir;$env:PATH" }
& (Join-Path $repo 'vmm/crosvm/run-direct.ps1') `
    -Kernel (Join-Path $prepared 'kernel') `
    -Initrd (Join-Path $prepared 'initrd.img') `
    -CmdlineFile (Join-Path $prepared 'cmdline.txt') `
    -Disk (Join-Path $prepared 'os.cdisk') `
    -ExtraBlock (Join-Path $prepared 'persistent.cdisk') `
    -LogcatPipe '\\.\pipe\cf-logcat' `
    -ConsoleScript $probe `
    -Crosvm $Crosvm `
    -GpuMode $GpuMode `
    -DisplayPreset $DisplayPreset `
    -Cpus $Cpus `
    -MemoryMiB $MemoryMiB `
    -Seconds $ProbeTimeoutSec `
    -LogDir $runDir | Out-Null
$logDir = (Get-ChildItem $runDir -Directory | Sort-Object Name -Descending | Select-Object -First 1).FullName
Ok "运行日志 $logDir"

# ---------------------------------------------------------------- 5. 解析
Step '解析结果'
$run = Get-Content (Join-Path $logDir 'run.json') -Raw | ConvertFrom-Json
$logcat = @(Get-Content (Join-Path $logDir 'logcat.log') -ErrorAction SilentlyContinue)
$console = @(Get-Content (Join-Path $logDir 'console.out.log') -ErrorAction SilentlyContinue)
$hostOut = @(Get-Content (Join-Path $logDir 'main_stdout.log') -ErrorAction SilentlyContinue)

$kernel = $null
$kernelLine = ($logcat + $console) | Select-String 'Linux version ' | Select-Object -First 1
if ($kernelLine -and $kernelLine.Line -match 'Linux version (\S+)') { $kernel = $Matches[1] }

# 客机 GPU 判据：ANGLE 在 SurfaceFlinger 里建了 Vulkan 设备、GLES 走 ANGLE，logcat 里带完整设备名。
# 这与探针二进制的 VULKAN/GLES 判据等价（同一套 gfxstream/ANGLE 栈），区别是探测由 surfaceflinger 发起。
$angle = $logcat | Select-String 'ANGLE\s*:.*Renderer \(Vulkan' | Select-Object -Last 1
$sfVersion = $logcat | Select-String 'SurfaceFlinger: version\s*: OpenGL ES' | Select-Object -Last 1
$sfRenderer = $logcat | Select-String 'SurfaceFlinger: renderer\s*: ANGLE' | Select-Object -Last 1
$vulkan = if ($angle) { (($angle.Line -replace '.*Renderer \(', '') -replace '\)$', '') } else { '-' }
$gles = if ($sfRenderer) { (($sfRenderer.Line -replace '.*SurfaceFlinger: renderer\s*:\s*', '') -replace '\s+$', '') } else { '-' }

$permissiveAvc = $logcat | Select-String 'permissive=1' | Select-Object -First 1
$selinux = if ($props.selinux -eq 'permissive' -or $permissiveAvc) { 'permissive' } else { 'enforcing' }

$hostVk = $hostOut | Select-String 'Gfxstream initialized successfully' | Select-Object -First 1
$hostAdapter = $hostOut | Select-String 'Selecting Vulkan device:' | Select-Object -First 1
$hostGpu = if ($hostAdapter) { ($hostAdapter.Line -replace '.*Selecting Vulkan device:\s*', '').Trim() } else { '-' }

$bootOk = ($run.measurement.status -eq 'ok') -and ($run.measurement.boot_seconds -gt 0)
$exitOk = ($run.vmm_exit_code -eq 0) -and ($run.console_exit_code -eq 0) -and ($run.stop_exit_code -eq 0) -and
          $run.valid -and (-not $run.console_timed_out)
$rows = @(
    [pscustomobject]@{ 项 = '启动耗时'; 值 = ('{0:N2} s' -f $run.measurement.boot_seconds); 判定 = $(if ($bootOk) {'PASS'} else {'FAIL'}) },
    [pscustomobject]@{ 项 = 'boot_completed'; 值 = $(if ($bootOk) {'1'} else {'-'}); 判定 = $(if ($bootOk) {'PASS'} else {'FAIL'}) },
    [pscustomobject]@{ 项 = 'API 级别'; 值 = $props.sdk; 判定 = $(if ($props.sdk -eq '37') {'PASS'} else {'FAIL'}) },
    [pscustomobject]@{ 项 = '指纹'; 值 = $props.fingerprint; 判定 = $(if ($props.fingerprint -match ":$Variant/") {'PASS'} else {'FAIL'}) },
    [pscustomobject]@{ 项 = 'dm-verity'; 值 = $props.veritymode; 判定 = $(if ($props.veritymode -eq 'enforcing') {'PASS'} else {'FAIL'}) },
    [pscustomobject]@{ 项 = 'SELinux'; 值 = $selinux; 判定 = $(if ($selinux -eq 'enforcing') {'PASS'} else {'FAIL'}) },
    [pscustomobject]@{ 项 = '内核'; 值 = $kernel; 判定 = $(if ($kernel) {'PASS'} else {'FAIL'}) },
    [pscustomobject]@{ 项 = 'VULKAN'; 值 = $vulkan; 判定 = $(if ($vulkan -match 'Virtio-GPU GFXStream') {'PASS'} else {'FAIL'}) },
    [pscustomobject]@{ 项 = 'GLES'; 值 = $gles; 判定 = $(if ($sfVersion -and $gles -match 'ANGLE' -and $gles -match 'Virtio-GPU GFXStream') {'PASS'} else {'FAIL'}) },
    [pscustomobject]@{ 项 = '宿主 gfxstream'; 值 = $hostGpu; 判定 = $(if ($hostVk -and $hostAdapter) {'PASS'} else {'FAIL'}) },
    [pscustomobject]@{ 项 = '退出码'; 值 = "vmm=$($run.vmm_exit_code) console=$($run.console_exit_code) stop=$($run.stop_exit_code) valid=$($run.valid)"; 判定 = $(if ($exitOk) {'PASS'} else {'FAIL'}) }
)
$rows | Format-Table -AutoSize | Out-String | Write-Host

$failed = @($rows | Where-Object { $_.判定 -ne 'PASS' })
$summary = Join-Path $WorkDir 'accept-result.json'
[pscustomobject]@{
    variant = $Variant; image = (Split-Path $Image -Leaf); log_dir = $logDir
    boot_seconds = $run.measurement.boot_seconds; rows = $rows
    passed = ($rows.Count - $failed.Count); failed = $failed.Count
    image_props = $props
    evidence = [pscustomobject]@{
        kernel_line = if ($kernelLine) { $kernelLine.Line } else { $null }
        vulkan_logcat = if ($angle) { $angle.Line } else { $null }
        gles_logcat = if ($sfVersion) { $sfVersion.Line } else { $null }
        gles_renderer_logcat = if ($sfRenderer) { $sfRenderer.Line } else { $null }
        host_gfxstream = if ($hostVk) { $hostVk.Line } else { $null }
        host_adapter = if ($hostAdapter) { $hostAdapter.Line } else { $null }
        selinux_permissive_avc = if ($permissiveAvc) { $permissiveAvc.Line } else { $null }
    }
} | ConvertTo-Json -Depth 6 | Set-Content $summary -Encoding utf8
Write-Host "结果写入 $summary"

if (-not $KeepAssembly) {
    Remove-Item $assembly -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item $prepared -Recurse -Force -ErrorAction SilentlyContinue
}
if ($failed.Count -gt 0) { exit 1 } else { Write-Host '全部 PASS' -ForegroundColor Green; exit 0 }
