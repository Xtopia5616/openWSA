<#
.SYNOPSIS
OpenWSA Windows 首次安装、WHP 启用引导与自动配置脚本。

.DESCRIPTION
支持两种运行场景：
- 发行包解压目录（脚本同目录或上级目录已含 openwsa.exe / crosvm.exe / media）
- 源码仓库目录（自动查找 target\release、target\debug 与 .artifacts，支持 -AutoBuild 自动编译）

安装步骤：
1. 自动探测 openwsa.exe、crosvm.exe、gfxstream_backend.dll 与镜像目录（media）。
2. 调用 `openwsa.exe doctor --strict` 校验 Windows 11、WHP、可用提交内存与硬件 Vulkan；
   若 WHP 未启用，支持交互式或 `-AutoElevate` / `-EnableWhp` 通过 UAC 提权一键开启并提示重启。
3. 部署组件到目标安装目录（默认 `%LOCALAPPDATA%\OpenWSA`）。
4. 注册用户 PATH、开始菜单快捷方式与 `.apk` 双击安装关联。
5. 调用 `openwsa.exe setup --auto` 按本机 CPU/内存/显卡自动生成推荐的 `settings.toml`。
#>
[CmdletBinding(SupportsShouldProcess = $true)]
param(
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'OpenWSA'),
    [string]$OpenWsaExe,
    [string]$CrosvmExe,
    [string]$GfxstreamDll,
    [string]$MediaDir,
    [switch]$AutoBuild,
    [switch]$EnableWhp,
    [switch]$AutoElevate,
    [switch]$CheckOnly,
    [switch]$SkipShortcut,
    [switch]$SkipPath,
    [switch]$SkipApkAssoc,
    [switch]$SkipAutoConfig,
    [switch]$LaunchGui,
    [switch]$NonInteractive
)

$ErrorActionPreference = 'Stop'
$scriptDir = $PSScriptRoot
$repoRoot = $null
$candidateRoot = Join-Path $scriptDir '..\..'
if (Test-Path -LiteralPath (Join-Path $candidateRoot 'Cargo.toml') -PathType Leaf) {
    $repoRoot = (Resolve-Path $candidateRoot).Path
}
$parentDir = Split-Path -Parent $scriptDir

function Find-FirstFile {
    param([string[]]$Candidates)
    foreach ($c in $Candidates) {
        if ($c -and (Test-Path -LiteralPath $c -PathType Leaf)) {
            return (Resolve-Path -LiteralPath $c).Path
        }
    }
    return $null
}

function Test-OpenWsaMediaDir {
    param([string]$Dir)
    if (-not $Dir -or -not (Test-Path -LiteralPath $Dir -PathType Container)) {
        return $false
    }
    foreach ($f in @('kernel', 'initrd.img', 'cmdline.txt', 'os.cdisk')) {
        if (-not (Test-Path -LiteralPath (Join-Path $Dir $f) -PathType Leaf)) {
            return $false
        }
    }
    return $true
}

function Find-FirstMediaDir {
    param([string[]]$Candidates)
    foreach ($c in $Candidates) {
        if (Test-OpenWsaMediaDir $c) {
            return (Resolve-Path -LiteralPath $c).Path
        }
    }
    return $null
}

function Test-InteractiveHost {
    if ($NonInteractive) { return $false }
    try {
        return [Environment]::UserInteractive -and -not [Console]::IsInputRedirected
    } catch {
        return $false
    }
}

# 1. 自动探测可执行文件与镜像目录（兼容发布包解压目录与源码仓库）
if (-not $OpenWsaExe) {
    $exeCandidates = @(
        (Join-Path $scriptDir 'openwsa.exe'),
        (Join-Path $parentDir 'openwsa.exe'),
        (Join-Path (Get-Location).Path 'openwsa.exe')
    )
    if ($repoRoot) {
        $exeCandidates += @(
            (Join-Path $repoRoot 'target\release\openwsa.exe'),
            (Join-Path $repoRoot 'target\debug\openwsa.exe')
        )
    }
    $OpenWsaExe = Find-FirstFile $exeCandidates
}

if (-not $OpenWsaExe -or -not (Test-Path -LiteralPath $OpenWsaExe -PathType Leaf)) {
    if ($repoRoot) {
        $shouldBuild = $AutoBuild
        if (-not $shouldBuild -and (Test-InteractiveHost)) {
            $ans = Read-Host '未找到已编译的 openwsa.exe，是否现在运行 cargo build --release --workspace 编译？[Y/n]'
            if ([string]::IsNullOrWhiteSpace($ans) -or $ans -match '^(y|yes)$') {
                $shouldBuild = $true
            }
        }
        if ($shouldBuild) {
            Write-Host '[准备] 正在编译 OpenWSA 启动器（cargo build --release --workspace）...'
            Push-Location $repoRoot
            try {
                & cargo build --release --workspace
                if ($LASTEXITCODE -ne 0) {
                    throw "cargo build 失败（退出码 $LASTEXITCODE）。"
                }
            } finally {
                Pop-Location
            }
            $OpenWsaExe = Join-Path $repoRoot 'target\release\openwsa.exe'
        }
    }
}

if (-not $OpenWsaExe -or -not (Test-Path -LiteralPath $OpenWsaExe -PathType Leaf)) {
    throw '未找到 openwsa.exe。请从发行包目录运行本脚本，或先执行 cargo build --release --workspace（也可传 -AutoBuild）。'
}

$exeParent = Split-Path -Parent $OpenWsaExe
$OpenWsaGuiExe = Join-Path $exeParent 'openwsa-gui.exe'

if (-not $CrosvmExe) {
    $crosvmCandidates = @(
        (Join-Path $exeParent 'crosvm.exe'),
        (Join-Path $scriptDir 'crosvm.exe'),
        (Join-Path $parentDir 'crosvm.exe')
    )
    if ($repoRoot) {
        $crosvmCandidates += @(
            (Join-Path $repoRoot '.artifacts\crosvm-gfx\release\crosvm.exe'),
            (Join-Path $repoRoot '.m1\crosvm\release\crosvm.exe'),
            (Join-Path $repoRoot '.m1\crosvm-sandbox\release\crosvm.exe'),
            (Join-Path $repoRoot '.m0\crosvm\target\release\crosvm.exe'),
            (Join-Path $repoRoot '.m0\src\crosvm\target\release\crosvm.exe')
        )
    }
    $CrosvmExe = Find-FirstFile $crosvmCandidates
}

if (-not $GfxstreamDll) {
    $gfxCandidates = @(
        (Join-Path $exeParent 'gfxstream_backend.dll'),
        (Join-Path $scriptDir 'gfxstream_backend.dll'),
        (Join-Path $parentDir 'gfxstream_backend.dll')
    )
    if ($CrosvmExe) {
        $gfxCandidates = @((Join-Path (Split-Path -Parent $CrosvmExe) 'gfxstream_backend.dll')) + $gfxCandidates
    }
    if ($repoRoot) {
        $gfxCandidates += (Join-Path $repoRoot '.artifacts\gfxstream-build\gfxstream_backend.dll')
    }
    $GfxstreamDll = Find-FirstFile $gfxCandidates
}

if (-not $MediaDir) {
    $mediaCandidates = @(
        (Join-Path $exeParent 'media'),
        (Join-Path $scriptDir 'media'),
        (Join-Path $parentDir 'media'),
        (Join-Path (Get-Location).Path 'media')
    )
    if ($repoRoot) {
        $mediaCandidates += @(
            (Join-Path $repoRoot 'media'),
            (Join-Path $repoRoot '.artifacts\whp-digitalis'),
            (Join-Path $repoRoot '.artifacts\whp-m2-final')
        )
    }
    $MediaDir = Find-FirstMediaDir $mediaCandidates
    if ($MediaDir) {
        Write-Host "[探测] 已自动发现 Android 镜像目录：$MediaDir"
    }
}

Write-Host '[1/6] 执行环境预检：openwsa.exe doctor --strict'
$doctorOutput = & $OpenWsaExe doctor --strict 2>&1
$doctorExit = $LASTEXITCODE
$doctorOutput | ForEach-Object { Write-Host "  $_" }

if ($doctorExit -ne 0) {
    $whpFeature = Get-WindowsOptionalFeature -Online -FeatureName 'HypervisorPlatform' -ErrorAction SilentlyContinue
    if ($whpFeature -and $whpFeature.State -ne 'Enabled') {
        Write-Warning '检测到 Windows Hypervisor Platform (HypervisorPlatform) 尚未开启。'
        $isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
        if ($isAdmin -and ($EnableWhp -or $AutoElevate -or (Test-InteractiveHost))) {
            $doEnable = $EnableWhp -or $AutoElevate
            if (-not $doEnable) {
                $ans = Read-Host '是否立即启用 Windows Hypervisor Platform？[Y/n]'
                $doEnable = [string]::IsNullOrWhiteSpace($ans) -or ($ans -match '^(y|yes)$')
            }
            if ($doEnable -and $PSCmdlet.ShouldProcess('HypervisorPlatform', 'Enable-WindowsOptionalFeature')) {
                $res = Enable-WindowsOptionalFeature -Online -FeatureName 'HypervisorPlatform' -All -NoRestart
                if ($res.RestartNeeded) {
                    Write-Host '已启用 HypervisorPlatform，请重启 Windows 后再次运行安装脚本完成安装。'
                    exit 3010
                }
            }
        } else {
            $wantElevate = $AutoElevate
            if (-not $wantElevate -and -not $CheckOnly -and (Test-InteractiveHost)) {
                $ans = Read-Host '需要管理员权限开启 WHP，是否现在弹出 UAC 提权窗口一键启用？[Y/n]'
                $wantElevate = [string]::IsNullOrWhiteSpace($ans) -or ($ans -match '^(y|yes)$')
            }
            if ($wantElevate) {
                Write-Host '正在请求管理员权限启用 HypervisorPlatform...'
                $cmd = "Write-Host '正在启用 Windows Hypervisor Platform...' -ForegroundColor Cyan; " +
                    "`$r = Enable-WindowsOptionalFeature -Online -FeatureName HypervisorPlatform -All -NoRestart; " +
                    "if (`$r.RestartNeeded) { Write-Host '已启用 WHP，请重启 Windows 后重新运行安装脚本。' -ForegroundColor Green } " +
                    "else { Write-Host 'WHP 已启用。' -ForegroundColor Green }; " +
                    "Read-Host '按回车键关闭窗口'"
                Start-Process -FilePath 'powershell.exe' -Verb RunAs -ArgumentList @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-Command', $cmd) -Wait
                Write-Host 'WHP 启用窗口已结束。如提示需要重启，请重启 Windows 后再次运行本脚本。'
                exit 3010
            }
            Write-Host '请以管理员身份运行以下命令开启 WHP 后重启，或运行 openwsa setup --enable-whp：'
            Write-Host '  Enable-WindowsOptionalFeature -Online -FeatureName HypervisorPlatform -All'
            if (-not $CheckOnly) {
                throw "环境预检未通过（退出码 $doctorExit），请先启用 WHP 或排查 doctor 输出。"
            }
        }
    } elseif (-not $CheckOnly) {
        throw "环境预检未通过（退出码 $doctorExit）。"
    }
}

if ($CheckOnly) {
    Write-Host "[完成] -CheckOnly 预检结束（doctor exit=$doctorExit）。"
    exit $doctorExit
}

Write-Host "[2/6] 部署组件到 $InstallDir"
$installedCrosvm = $null
$installedMedia = $null
if ($PSCmdlet.ShouldProcess($InstallDir, '创建安装目录并复制 OpenWSA 组件')) {
    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    Copy-Item -Force -LiteralPath $OpenWsaExe -Destination (Join-Path $InstallDir 'openwsa.exe')
    if (Test-Path -LiteralPath $OpenWsaGuiExe -PathType Leaf) {
        Copy-Item -Force -LiteralPath $OpenWsaGuiExe -Destination (Join-Path $InstallDir 'openwsa-gui.exe')
    }
    if ($CrosvmExe -and (Test-Path -LiteralPath $CrosvmExe -PathType Leaf)) {
        $installedCrosvm = Join-Path $InstallDir 'crosvm.exe'
        Copy-Item -Force -LiteralPath $CrosvmExe -Destination $installedCrosvm
    } else {
        Write-Warning '未找到 crosvm.exe，安装后请在图形界面「启动设置」中选择或放到安装目录。'
    }
    if ($GfxstreamDll -and (Test-Path -LiteralPath $GfxstreamDll -PathType Leaf)) {
        Copy-Item -Force -LiteralPath $GfxstreamDll -Destination (Join-Path $InstallDir 'gfxstream_backend.dll')
    } else {
        Write-Warning '未找到 gfxstream_backend.dll，图形渲染可能回退为 2d 模式。'
    }

    # crosvm 静态加载 libslirp-0.dll 与 r8Brain.dll；缺任一文件进程会以 0xC0000135
    # 在加载阶段就退出，日志里什么也不留。所以把 crosvm.exe 同目录下的运行时 DLL
    # 全部装上，装完再实际跑一次确认它能加载。
    if ($installedCrosvm) {
        $crosvmDir = Split-Path -Parent $CrosvmExe
        foreach ($dll in Get-ChildItem -LiteralPath $crosvmDir -Filter '*.dll' -File -ErrorAction SilentlyContinue) {
            $dest = Join-Path $InstallDir $dll.Name
            if ((Test-Path -LiteralPath $dest) -and ((Get-Item -LiteralPath $dest).Length -eq $dll.Length)) { continue }
            Copy-Item -Force -LiteralPath $dll.FullName -Destination $dest
        }
        $probe = Start-Process -FilePath $installedCrosvm -ArgumentList '--help' -NoNewWindow -Wait -PassThru `
            -RedirectStandardOutput ([System.IO.Path]::GetTempFileName()) -RedirectStandardError ([System.IO.Path]::GetTempFileName())
        if ($probe.ExitCode -eq -1073741515) {
            $have = (Get-ChildItem -LiteralPath $InstallDir -Filter '*.dll' -File | ForEach-Object Name) -join ', '
            throw "安装后的 crosvm.exe 无法加载依赖 DLL（0xC0000135）。安装目录里现有的 DLL：$have；来源目录 $crosvmDir 应含 gfxstream_backend.dll、libslirp-0.dll、r8Brain.dll。"
        }
    }

    if ($MediaDir) {
        if (-not (Test-OpenWsaMediaDir $MediaDir)) {
            throw "指定的镜像目录不完整（需含 kernel / initrd.img / cmdline.txt / os.cdisk）：$MediaDir"
        }
        $dstMedia = Join-Path $InstallDir 'media'
        $srcResolved = (Resolve-Path -LiteralPath $MediaDir).Path.TrimEnd('\')
        $dstResolved = $dstMedia.TrimEnd('\')
        if ($srcResolved -ine $dstResolved) {
            New-Item -ItemType Directory -Force -Path $dstMedia | Out-Null
            Copy-Item -Force -Recurse -Path (Join-Path $MediaDir '*') -Destination $dstMedia
        }
        $installedMedia = $dstMedia
    } else {
        Write-Warning '未发现 Android 系统镜像目录，安装后请在「启动设置」中选择镜像目录，或传入 -MediaDir 重新运行。'
    }
}

Write-Host '[3/6] 配置用户 PATH'
if (-not $SkipPath -and $PSCmdlet.ShouldProcess('HKCU:\Environment\Path', "添加 $InstallDir")) {
    $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    $parts = @()
    if ($userPath) {
        $parts = $userPath -split ';' | Where-Object { $_ -and $_.Trim() -ne '' }
    }
    if (-not ($parts | Where-Object { $_.TrimEnd('\') -ieq $InstallDir.TrimEnd('\') })) {
        $newPath = (($parts + $InstallDir) -join ';')
        [Environment]::SetEnvironmentVariable('Path', $newPath, 'User')
        Write-Host "  已加入用户 PATH：$InstallDir"
    } else {
        Write-Host "  用户 PATH 已包含：$InstallDir"
    }
}

Write-Host '[4/6] 注册开始菜单快捷方式'
if (-not $SkipShortcut) {
    $programsDir = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs'
    $lnkPath = Join-Path $programsDir 'OpenWSA.lnk'
    $guiInstalled = Join-Path $InstallDir 'openwsa-gui.exe'
    $shortcutTarget = if (Test-Path -LiteralPath $guiInstalled -PathType Leaf) {
        $guiInstalled
    } else {
        Join-Path $InstallDir 'openwsa.exe'
    }
    if ($PSCmdlet.ShouldProcess($lnkPath, '创建 OpenWSA 开始菜单快捷方式')) {
        $wsh = New-Object -ComObject WScript.Shell
        $sc = $wsh.CreateShortcut($lnkPath)
        $sc.TargetPath = $shortcutTarget
        $sc.WorkingDirectory = $InstallDir
        $sc.Description = 'OpenWSA — Windows Hypervisor Platform Android Runtime'
        $sc.Save()
    }
}

Write-Host '[5/6] 注册 .apk 双击安装关联'
if (-not $SkipApkAssoc -and $PSCmdlet.ShouldProcess('HKCU:\Software\Classes\.apk', '关联 .apk 到 openwsa install')) {
    $exePath = Join-Path $InstallDir 'openwsa.exe'
    $extKey = 'HKCU:\Software\Classes\.apk'
    $progIdKey = 'HKCU:\Software\Classes\OpenWSA.APK'
    New-Item -Path $extKey -Force | Out-Null
    Set-ItemProperty -Path $extKey -Name '(Default)' -Value 'OpenWSA.APK'
    New-Item -Path $progIdKey -Force | Out-Null
    Set-ItemProperty -Path $progIdKey -Name '(Default)' -Value 'Android Application Package (OpenWSA)'
    New-Item -Path (Join-Path $progIdKey 'DefaultIcon') -Force | Out-Null
    Set-ItemProperty -Path (Join-Path $progIdKey 'DefaultIcon') -Name '(Default)' -Value "`"$exePath`",0"
    New-Item -Path (Join-Path $progIdKey 'shell\open\command') -Force | Out-Null
    Set-ItemProperty -Path (Join-Path $progIdKey 'shell\open\command') -Name '(Default)' -Value "`"$exePath`" install `"%1`""
}

Write-Host '[6/6] 按本机硬件自动生成初始配置（openwsa setup --auto）'
$installedExe = Join-Path $InstallDir 'openwsa.exe'
if (-not $SkipAutoConfig -and (Test-Path -LiteralPath $installedExe -PathType Leaf)) {
    if ($PSCmdlet.ShouldProcess($installedExe, '运行 openwsa setup --auto 生成推荐配置')) {
        $setupArgs = @('setup', '--auto')
        if ($installedCrosvm) { $setupArgs += @('--crosvm', $installedCrosvm) }
        if ($installedMedia) { $setupArgs += @('--media', $installedMedia) }
        & $installedExe @setupArgs
    }
}

Write-Host ''
Write-Host "安装完成：$InstallDir"
Write-Host "  图形界面：开始菜单「OpenWSA」或 `"$installedExe`""
Write-Host "  首次引导：`"openwsa setup`""
Write-Host "  环境预检：`"openwsa doctor --strict`""
Write-Host "  命令行启动：`"openwsa run --dpi auto`""

$shouldLaunch = $LaunchGui
if (-not $shouldLaunch -and (Test-InteractiveHost)) {
    $ans = Read-Host '是否立即打开 OpenWSA 图形化启动器？[Y/n]'
    $shouldLaunch = [string]::IsNullOrWhiteSpace($ans) -or ($ans -match '^(y|yes)$')
}
if ($shouldLaunch) {
    $guiPath = Join-Path $InstallDir 'openwsa-gui.exe'
    $target = if (Test-Path -LiteralPath $guiPath -PathType Leaf) { $guiPath } else { $installedExe }
    if (Test-Path -LiteralPath $target -PathType Leaf) {
        Start-Process -FilePath $target -WorkingDirectory $InstallDir
    }
}
