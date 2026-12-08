<#
.SYNOPSIS
OpenWSA 卸载脚本：清理安装目录、用户 PATH 与开始菜单快捷方式（默认保留日志/实例数据可选删除）。
#>
[CmdletBinding(SupportsShouldProcess = $true)]
param(
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'OpenWSA'),
    [switch]$RemoveUserData
)

$ErrorActionPreference = 'Stop'

$lnkPath = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\OpenWSA.lnk'
if ((Test-Path -LiteralPath $lnkPath) -and $PSCmdlet.ShouldProcess($lnkPath, '删除开始菜单快捷方式')) {
    Remove-Item -Force -LiteralPath $lnkPath
}
$appShortcutsDir = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\OpenWSA'
if ($RemoveUserData -and (Test-Path -LiteralPath $appShortcutsDir) -and $PSCmdlet.ShouldProcess($appShortcutsDir, '删除 OpenWSA 应用快捷方式目录')) {
    Remove-Item -Recurse -Force -LiteralPath $appShortcutsDir
}

$extKey = 'HKCU:\Software\Classes\.apk'
if (Test-Path -LiteralPath $extKey) {
    $cur = (Get-ItemProperty -Path $extKey -Name '(Default)' -ErrorAction SilentlyContinue).'(Default)'
    if ($cur -eq 'OpenWSA.APK' -and $PSCmdlet.ShouldProcess($extKey, '移除 .apk 关联')) {
        Remove-Item -Recurse -Force -LiteralPath $extKey
    }
}
$progIdKey = 'HKCU:\Software\Classes\OpenWSA.APK'
if ((Test-Path -LiteralPath $progIdKey) -and $PSCmdlet.ShouldProcess($progIdKey, '删除 OpenWSA.APK 文件类型')) {
    Remove-Item -Recurse -Force -LiteralPath $progIdKey
}

$userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
if ($userPath) {
    $kept = $userPath -split ';' | Where-Object {
        $_ -and $_.Trim() -ne '' -and ($_.TrimEnd('\') -ine $InstallDir.TrimEnd('\'))
    }
    $newPath = $kept -join ';'
    if ($newPath -ne $userPath -and $PSCmdlet.ShouldProcess('HKCU:\Environment\Path', "移除 $InstallDir")) {
        [Environment]::SetEnvironmentVariable('Path', $newPath, 'User')
    }
}

if (Test-Path -LiteralPath $InstallDir) {
    if ($RemoveUserData) {
        if ($PSCmdlet.ShouldProcess($InstallDir, '完整删除安装目录及用户数据')) {
            Remove-Item -Recurse -Force -LiteralPath $InstallDir
        }
    } else {
        foreach ($bin in @('openwsa.exe', 'openwsa-gui.exe', 'crosvm.exe', 'gfxstream_backend.dll')) {
            $p = Join-Path $InstallDir $bin
            if ((Test-Path -LiteralPath $p) -and $PSCmdlet.ShouldProcess($p, "删除 $bin")) {
                Remove-Item -Force -LiteralPath $p
            }
        }
        Write-Host "已卸载二进制文件，用户目录保留于：$InstallDir（传 -RemoveUserData 可一并清理）"
    }
}
