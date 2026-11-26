# SPDX-License-Identifier: GPL-3.0-or-later
#Requires -Version 7.0
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Crosvm,
    [Parameter(Mandatory)][string]$GameDroid,
    [Parameter(Mandatory)][string]$Prepared,
    [Parameter(Mandatory)][string]$CrosvmDisk,
    [Parameter(Mandatory)][string]$CmdlineFile,
    [Parameter(Mandatory)][string]$ProbeDisk,
    [Parameter(Mandatory)][string]$RendererDll,
    [Parameter(Mandatory)][ValidatePattern('^[0-9a-f]{4}:[0-9a-f]{4}$')][string]$GpuPciId,
    [Parameter(Mandatory)][ValidateNotNullOrEmpty()][string]$GpuModel,
    [string]$ExpectedAndroidBuild = '16644040',
    [string]$LogDir = (Join-Path $PSScriptRoot '../../.m1/gpu-matrix')
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot '../m0/measurement.ps1')

function Read-GpuProbe([string]$Path) {
    $log = Get-Content -LiteralPath $Path -Raw
    if (-not $log) { throw "Empty console log at $Path" }
    $fingerprint = [regex]::Match($log, '(?m)^generic/aosp_cf_x86_64_only_phone/[^:\r\n]+:[^\r\n]+/(?<build>\d+):[^\r\n]+')
    if (-not $fingerprint.Success -or $fingerprint.Groups['build'].Value -ne $ExpectedAndroidBuild) {
        throw "Expected Cuttlefish build $ExpectedAndroidBuild in $Path"
    }
    $vulkan = [regex]::Match($log, '(?m)^Vulkan device=(?<name>Virtio-GPU GFXStream [^\r\n]+) vendor=0x(?<vendor>[a-fA-F0-9]{4}) device=0x(?<device>[a-fA-F0-9]{4}) type=(?<type>[12]) api=(?<api>[\d.]+)\r?$')
    $gles = [regex]::Match($log, '(?m)^GLES renderer=(?<renderer>[^\r\n]+) version=(?<version>[^\r\n]+)')
    if (-not $vulkan.Success -or -not $gles.Success -or $log -notmatch '(?m)^VULKAN=PASS\r?$' -or
        $log -notmatch '(?m)^GLES=PASS\r?$') {
        throw "Missing hardware gfxstream Vulkan or GLES readback in $Path"
    }
    $guestPciId = '{0}:{1}' -f $vulkan.Groups['vendor'].Value, $vulkan.Groups['device'].Value
    $vkName = $vulkan.Groups['name'].Value
    $glName = $gles.Groups['renderer'].Value
    if ($guestPciId -ne $GpuPciId -or
        -not $vkName.Contains($GpuModel, [StringComparison]::OrdinalIgnoreCase) -or
        -not $glName.Contains($GpuModel, [StringComparison]::OrdinalIgnoreCase) -or
        "$vkName $glName" -match 'SwiftShader|llvmpipe|lavapipe|WARP|Microsoft Basic Render Driver|Software Rasterizer') {
        throw "Expected hardware GPU $GpuModel ($GpuPciId) in both probes. Got $guestPciId, Vulkan '$vkName', GLES '$glName'. See $Path"
    }
    [ordered]@{
        fingerprint = $fingerprint.Value
        gpu_pci_id = $guestPciId
        vulkan_device = $vkName
        vulkan_api = $vulkan.Groups['api'].Value
        gles_renderer = $glName
        gles_version = $gles.Groups['version'].Value
    }
}

function Get-MatrixInput([string]$Path) {
    $hash = Get-FileHash -LiteralPath $Path
    [ordered]@{ path = $hash.Path; sha256 = $hash.Hash }
}

$Crosvm = (Resolve-Path -LiteralPath $Crosvm).Path
$GameDroid = (Resolve-Path -LiteralPath $GameDroid).Path
$Prepared = (Resolve-Path -LiteralPath $Prepared).Path
$CrosvmDisk = (Resolve-Path -LiteralPath $CrosvmDisk).Path
$CmdlineFile = (Resolve-Path -LiteralPath $CmdlineFile).Path
$ProbeDisk = (Resolve-Path -LiteralPath $ProbeDisk).Path
$RendererDll = (Resolve-Path -LiteralPath $RendererDll).Path
$vendor, $device = $GpuPciId.Split(':')
$hostGpus = @(Get-CimInstance Win32_VideoController |
    Where-Object PNPDeviceID -Match "^PCI\\VEN_${vendor}&DEV_${device}(?:&|\\)" |
    Select-Object Name, DriverVersion, PNPDeviceID)
if (-not $hostGpus) { throw "Windows does not report a PCI video controller with ID $GpuPciId" }

$runDir = New-M0RunDirectory $LogDir
Write-Host "M1 GPU logs: $runDir"
$os = Get-CimInstance Win32_OperatingSystem
$report = [ordered]@{
    started_at = (Get-Date).ToString('o')
    windows = $os.Caption
    windows_build = $os.BuildNumber
    host_gpus = $hostGpus
    expected_gpu_pci_id = $GpuPciId
    expected_gpu_model = $GpuModel
    expected_android_build = $ExpectedAndroidBuild
    vcpus = 2
    memory_mib = 2048
    display = '720x1080'
    renderer = Get-MatrixInput $RendererDll
    probe_disk = Get-MatrixInput $ProbeDisk
    kernel = Get-MatrixInput (Join-Path $Prepared 'kernel')
    initrd = Get-MatrixInput (Join-Path $Prepared 'initrd-gpu.img')
    crosvm = [ordered]@{ binary = Get-MatrixInput $Crosvm; passed = $false }
    gamedroid = [ordered]@{ binary = Get-MatrixInput $GameDroid; passed = $false }
    passed = $false
}

$oldPath = $env:PATH
$env:PATH = "$(Split-Path -Parent $RendererDll);$oldPath"
try {
    $crosvmLogs = Join-Path $runDir 'crosvm'
    $report.crosvm.log_directory = $crosvmLogs
    try {
        $arguments = @{
            Crosvm = $Crosvm
            Kernel = $report.kernel.path
            Initrd = $report.initrd.path
            CmdlineFile = $CmdlineFile
            Disk = $CrosvmDisk
            GpuMode = 'gfxstream-guest-angle'
            DisplayPreset = 'Legacy'
            Cpus = 2
            MemoryMiB = 2048
            ExtraBlock = "$ProbeDisk,ro=true,sparse=false"
            ConsoleScript = Join-Path $PSScriptRoot 'scripts/crosvm-gpu.script'
            LogDir = $crosvmLogs
            Seconds = 180
            ConsoleTimeoutSeconds = 210
        }
        try {
            & (Join-Path $PSScriptRoot '../../vmm/crosvm/run-direct.ps1') @arguments | Out-Host
        } finally {
            if (Test-Path -LiteralPath $crosvmLogs) {
                $logs = Get-ChildItem -LiteralPath $crosvmLogs -Directory | Select-Object -First 1
                if ($logs) {
                    $report.crosvm.log_directory = $logs.FullName
                    $report.crosvm.run_json = Join-Path $logs.FullName 'run.json'
                    $report.crosvm.console = Join-Path $logs.FullName 'console.out.log'
                }
            }
        }
        $run = Get-Content -LiteralPath $report.crosvm.run_json -Raw | ConvertFrom-Json
        if (-not $run.valid) { throw "Invalid crosvm run. See $($report.crosvm.run_json)" }
        $report.crosvm.probe = Read-GpuProbe $report.crosvm.console
        $report.crosvm.passed = $true
    } catch {
        $report.crosvm.error = $_.Exception.Message
        Write-Warning $report.crosvm.error
    }

    $prefix = Join-Path $runDir 'gamedroid'
    $report.gamedroid.console = "$prefix.out.log"
    $process = $null
    try {
        $arguments = @($Prepared, '--gpu', $RendererDll, '--cpus', '2', '--memory', '2048',
            '--display', $report.display, '--apk', $ProbeDisk,
            '--script', (Join-Path $PSScriptRoot 'scripts/gamedroid-gpu.script'),
            '--screenshot', (Join-Path $runDir 'gamedroid-frame.ppm'))
        $process = Start-M0Process $GameDroid $arguments $prefix -Hidden
        if (-not $process.WaitForExit(300000)) { throw "gameDroid timed out. See $($report.gamedroid.console)" }
        $report.gamedroid.exit_code = $process.ExitCode
        if ($process.ExitCode -ne 0) { throw "gameDroid exited with code $($process.ExitCode). See $prefix.err.log" }
        $report.gamedroid.probe = Read-GpuProbe $report.gamedroid.console
        $report.gamedroid.passed = $true
    } catch {
        $report.gamedroid.error = $_.Exception.Message
        Write-Warning $report.gamedroid.error
    } finally {
        if ($process) {
            if (-not $process.HasExited) { Stop-M0ProcessTree $process }
            $process.Dispose()
        }
    }
    if ($report.crosvm.passed -and $report.gamedroid.passed) {
        $report.passed = $report.crosvm.probe.fingerprint -ceq $report.gamedroid.probe.fingerprint
        if (-not $report.passed) { $report.error = 'The Android build fingerprints differ' }
    }
} finally {
    $env:PATH = $oldPath
    $reportPath = Join-Path $runDir 'result.json'
    $report | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $reportPath -Encoding utf8
}
if (-not $report.passed) { throw "M1 GPU matrix did not pass on $GpuPciId. See $reportPath" }
Write-Output $reportPath
