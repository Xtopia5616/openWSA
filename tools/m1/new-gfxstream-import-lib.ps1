#requires -Version 7.0
<#
.SYNOPSIS
    为本机已有的 gfxstream DLL 生成 crosvm 所需的 MSVC 导入库。
.DESCRIPTION
    从 x64 Visual Studio Developer PowerShell 运行。保留 DLL 的原始文件名，
    使 crosvm 可以从 PATH 加载该 DLL 及其依赖。
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Dll,
    [Parameter(Mandatory)][string]$OutputDir
)
$ErrorActionPreference = 'Stop'

$dllFile = Get-Item -LiteralPath $Dll
$symbols = dumpbin.exe /nologo /exports $dllFile.FullName | ForEach-Object {
    if ($_ -match '^\s+\d+\s+[0-9A-F]+\s+[0-9A-F]+\s+((?:stream_renderer_|gfxstream_backend_)\w+)\s*(?:=.+)?$') {
        $Matches[1]
    }
}
if ($LASTEXITCODE -ne 0 -or 'stream_renderer_init' -notin $symbols -or
    'gfxstream_backend_setup_window' -notin $symbols) {
    throw 'DLL 缺少 crosvm gfxstream 所需的导出，或 dumpbin 读取失败'
}

$directory = (New-Item -ItemType Directory -Path $OutputDir -Force).FullName
$definition = Join-Path $directory 'gfxstream_backend.def'
$library = Join-Path $directory 'gfxstream_backend.lib'
@("LIBRARY `"$($dllFile.Name)`"", 'EXPORTS') + $symbols | Set-Content -LiteralPath $definition -Encoding ascii
lib.exe /nologo /machine:X64 "/def:$definition" "/out:$library" | Write-Host
if ($LASTEXITCODE -ne 0) { throw '生成 gfxstream_backend.lib 失败' }
$library
