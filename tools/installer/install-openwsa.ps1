<#
.SYNOPSIS
OpenWSA Windows 安装与 WHP 启用引导脚本（M4 交付物）。

.DESCRIPTION
1. 调用 `openwsa.exe doctor --strict` 校验系统版本、WHP、可用提交内存（≥4 GiB）与 Vulkan 硬件 ICD。
2. 若宿主未开启 Windows Hypervisor Platform (`HypervisorPlatform`)，引导在管理员权限下启用并提示重启。
3. 将 `openwsa.exe`、`crosvm.exe`、`gfxstream_backend.dll`（及可选镜像目录）部署到目标安装目录，注册开始菜单快捷方式与用户 PATH。
#>
[CmdletBinding(SupportsShouldProcess = $true)]
param(
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'OpenWSA'),
    [string]$OpenWsaExe,
    [string]$CrosvmExe,
    [string]$GfxstreamDll,
    [string]$MediaDir,
    [switch]$EnableWhp,
    [switch]$CheckOnly,
    [switch]$SkipShortcut,
    [switch]$SkipPath,
    [switch]$SkipApkAssoc
)

$ErrorActionPreference = 'Stop'
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path

if (-not $OpenWsaExe) {
    $OpenWsaExe = Join-Path $repoRoot 'target\release\openwsa.exe'
}
if (-not $CrosvmExe) {
    $CrosvmExe = Join-Path $repoRoot '.artifacts\crosvm-gfx\release\crosvm.exe'
}
if (-not $GfxstreamDll) {
    $GfxstreamDll = Join-Path $repoRoot '.artifacts\gfxstream-build\gfxstream_backend.dll'
}

if (-not (Test-Path -LiteralPath $OpenWsaExe -PathType Leaf)) {
    throw "未找到 openwsa.exe：$OpenWsaExe（请先执行 cargo build --release --workspace --offline）"
}

Write-Host "[1/4] 执行环境预检：openwsa.exe doctor --strict"
$doctorOutput = & $OpenWsaExe doctor --strict 2>&1
$doctorExit = $LASTEXITCODE
$doctorOutput | ForEach-Object { Write-Host "  $_" }

if ($doctorExit -ne 0) {
    $whpFeature = Get-WindowsOptionalFeature -Online -FeatureName 'HypervisorPlatform' -ErrorAction SilentlyContinue
    if ($whpFeature -and $whpFeature.State -ne 'Enabled') {
        Write-Warning '检测到 Windows Hypervisor Platform (HypervisorPlatform) 尚未开启。'
        $isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
        if ($EnableWhp -and $isAdmin) {
            if ($PSCmdlet.ShouldProcess('HypervisorPlatform', 'Enable-WindowsOptionalFeature')) {
                $res = Enable-WindowsOptionalFeature -Online -FeatureName 'HypervisorPlatform' -All -NoRestart
                if ($res.RestartNeeded) {
                    Write-Host '已启用 HypervisorPlatform，请重启 Windows 后再次运行安装脚本完成安装。'
                    exit 3010
                }
            }
        } else {
            Write-Host '请以管理员身份运行以下命令开启 WHP 后重启：'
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

Write-Host "[2/4] 部署二进制文件到 $InstallDir"
if ($PSCmdlet.ShouldProcess($InstallDir, '创建安装目录并复制 OpenWSA 组件')) {
    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    Copy-Item -Force -LiteralPath $OpenWsaExe -Destination (Join-Path $InstallDir 'openwsa.exe')
    if (Test-Path -LiteralPath $CrosvmExe -PathType Leaf) {
        Copy-Item -Force -LiteralPath $CrosvmExe -Destination (Join-Path $InstallDir 'crosvm.exe')
    } else {
        Write-Warning "未找到 crosvm.exe（$CrosvmExe），运行时请通过 --crosvm 指定。"
    }
    if (Test-Path -LiteralPath $GfxstreamDll -PathType Leaf) {
        Copy-Item -Force -LiteralPath $GfxstreamDll -Destination (Join-Path $InstallDir 'gfxstream_backend.dll')
    } else {
        Write-Warning "未找到 gfxstream_backend.dll（$GfxstreamDll），GLES/Vulkan 加速可能回退软件渲染。"
    }

    if ($MediaDir) {
        if (-not (Test-Path -LiteralPath $MediaDir -PathType Container)) {
            throw "指定的镜像目录不存在：$MediaDir"
        }
        $dstMedia = Join-Path $InstallDir 'media'
        New-Item -ItemType Directory -Force -Path $dstMedia | Out-Null
        Copy-Item -Force -Recurse -Path (Join-Path $MediaDir '*') -Destination $dstMedia
    }
}

Write-Host "[3/4] 配置用户 PATH"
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

Write-Host "[4/5] 注册开始菜单快捷方式"
if (-not $SkipShortcut) {
    $programsDir = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs'
    $lnkPath = Join-Path $programsDir 'OpenWSA.lnk'
    if ($PSCmdlet.ShouldProcess($lnkPath, '创建 OpenWSA 开始菜单快捷方式')) {
        $wsh = New-Object -ComObject WScript.Shell
        $sc = $wsh.CreateShortcut($lnkPath)
        $sc.TargetPath = Join-Path $InstallDir 'openwsa.exe'
        $sc.Arguments = 'run --dpi auto --balloon-page-reporting'
        $sc.WorkingDirectory = $InstallDir
        $sc.Description = 'OpenWSA — Windows Hypervisor Platform Android Runtime'
        $sc.Save()
    }
}

Write-Host "[5/5] 注册 .apk 双击安装关联"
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

Write-Host "安装完成：$InstallDir"
Write-Host "  预检：`"$(Join-Path $InstallDir 'openwsa.exe')`" doctor --strict"
Write-Host "  启动：`"$(Join-Path $InstallDir 'openwsa.exe')`" run --media <镜像目录> --dpi auto"
