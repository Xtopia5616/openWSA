# SPDX-License-Identifier: Apache-2.0
#
# One script that turns a bare Windows 10/11 box (including a rented one) into an
# OpenWSA build host: a reachable-after-reboot access path plus a WSL2 Ubuntu with
# the AOSP build dependencies. No winget, no Microsoft Store.
#
#   .\windows-build-host.ps1                    # enable features, install access; stops for a reboot
#   .\windows-build-host.ps1 -Phase Finish      # after the reboot: import Ubuntu, size the disk, install deps
#   .\windows-build-host.ps1 -Phase Verify      # what the machine ended up with (also runs at the end of Finish)
#   .\windows-build-host.ps1 -Phase All         # Prepare + Finish in one go when no reboot is pending
#
# Access (skip with -SkipSsh / -SkipTailscale):
#   OpenSSH server, Administrators-group key installed, password auth disabled, autostart.
#   Tailscale, autostart, so the box is reachable by a stable 100.x address even when
#   the provider's RDP port mapping changes or the public RDP path is unreliable.
#
# Disk layout: the Linux tree lives in ONE ext4 VHDX under -RootDir. Nothing here
# repartitions or reinstalls Windows. A sequential two-variant freeze round needs
# ~330 GiB inside that filesystem (source ~180 + one variant's out/ ~116 + dist ~12),
# so -DiskGiB has to fit what the Windows volume can spare; the script clamps it and
# says so.
#
# Before the reboot, connect once through each path you intend to rely on:
#   ssh -i <key> administrator@<tailscale-ip>
#   mstsc /v:<tailscale-ip>
# The reboot is only to activate the optional features; it should be a verification,
# not a gamble.
[CmdletBinding()]
param(
    [ValidateSet('Prepare', 'Finish', 'Verify', 'All')]
    [string]$Phase = 'All',

    # Access
    [string]$AuthorizedKey,
    [int]$SshPort = 22,
    [switch]$SkipSsh,
    [switch]$WithTailscale,
    [int]$SshInstallTimeoutSec = 180,

    # Kernel. wsl --update talks to Windows Update and can hang indefinitely when that
    # is blocked; after the first successful install the marker file skips it.
    [switch]$SkipKernel,
    [int]$KernelUpdateTimeoutSec = 90,

    # Downloads. Defaults are the Tsinghua mirror on purpose: the machines this
    # script targets sit behind a plain Chinese uplink with no way to reach
    # cloud-images.ubuntu.com, GitHub or Tailscale, and nothing here may assume a VPN.
    [string]$RootfsUrl = 'https://mirrors.huaweicloud.com/ubuntu-cloud-images/wsl/jammy/current/ubuntu-jammy-wsl-amd64-ubuntu22.04lts.rootfs.tar.gz',
    [string]$AptMirror = 'https://mirrors.tuna.tsinghua.edu.cn/ubuntu/',

    # WSL2 distribution and sizing
    [string]$Distro = 'Ubuntu-22.04',
    [string]$RootDir = 'C:\WSL',
    [int]$DiskGiB = 380,
    [int]$MemoryGB = 56,
    [int]$Processors = 40,
    [switch]$SkipPackages
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$SumsUrl = ($RootfsUrl -replace '/[^/]+$', '/SHA256SUMS')
$KernelMsiUrl = 'https://wslstorestorage.blob.core.windows.net/wslblob/wsl_update_x64.msi'
$TailscaleMsi = 'https://pkgs.tailscale.com/stable/tailscale-setup-latest-amd64.msi'
$TailscaleExe = 'C:\Program Files\Tailscale\tailscale.exe'
$AdminKeyFile = Join-Path $env:ProgramData 'ssh\administrators_authorized_keys'
$SshdConfig = Join-Path $env:ProgramData 'ssh\sshd_config'

$Packages = @(
    'git', 'python3', 'ccache', 'lz4', 'rsync', 'zip', 'unzip', 'curl', 'tar', 'gnupg',
    'build-essential', 'flex', 'bison', 'zlib1g-dev', 'libncurses-dev', 'libxml2-utils',
    'xsltproc', 'fontconfig', 'x11proto-core-dev', 'libx11-dev', 'libgl1-mesa-dev',
    'openssh-client', 'file', 'bc', 'cpio', 'gettext', 'libssl-dev'
)

# ---------------------------------------------------------------- output helpers

function Step($message) { Write-Host "== $message" -ForegroundColor Cyan }
function Ok($message) { Write-Host "ok:   $message" -ForegroundColor Green }
function Warn($message) { Write-Host "warn: $message" -ForegroundColor Yellow }
function Fail($message) {
    Write-Host "FAIL: $message" -ForegroundColor Red
    throw $message
}

# ------------------------------------------------------------------ host helpers

function Assert-Admin {
    $principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
    if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        Fail 'run this from an elevated PowerShell (Administrator)'
    }
}

function Get-WindowsBuild { [int](Get-CimInstance Win32_OperatingSystem).BuildNumber }

function Test-Feature($name) {
    (Get-WindowsOptionalFeature -Online -FeatureName $name -ErrorAction SilentlyContinue).State -eq 'Enabled'
}

function Enable-Feature($name) {
    if (Test-Feature $name) { Ok "$name is enabled"; return $false }
    Write-Host "enabling $name ..."
    $result = Enable-WindowsOptionalFeature -Online -FeatureName $name -All -NoRestart
    if ($result.RestartNeeded) { Ok "$name enabled (reboot required)"; return $true }
    Ok "$name enabled"
    return $false
}

function Get-WslExe { Join-Path $env:SystemRoot 'System32\wsl.exe' }

function Invoke-Wsl {
    # Never throws on a non-zero exit code: an unsupported flag is how older WSL
    # builds answer, and the caller needs to see that instead of an exception.
    param([string[]]$Arguments)
    $out = & (Get-WslExe) @Arguments 2>&1
    [pscustomobject]@{ ExitCode = $LASTEXITCODE; Output = ($out | Out-String) }
}

function Download($url, $Destination) {
    Write-Host "downloading $url"
    $dir = Split-Path -Parent $Destination
    if (-not (Test-Path $dir)) { New-Item -ItemType Directory -Path $dir -Force | Out-Null }
    & curl.exe -fL --retry 3 --retry-delay 5 -o $Destination $url
    if ($LASTEXITCODE -ne 0 -or -not (Test-Path $Destination)) {
        [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
        Invoke-WebRequest -Uri $url -OutFile $Destination -UseBasicParsing
    }
}

function Try-Download($url, $Destination) {
    $dir = Split-Path -Parent $Destination
    if (-not (Test-Path $dir)) { New-Item -ItemType Directory -Path $dir -Force | Out-Null }
    Write-Host "downloading $url"
    & curl.exe -fL --retry 2 --retry-delay 3 --connect-timeout 20 -o $Destination $url
    if ($LASTEXITCODE -eq 0 -and (Test-Path $Destination) -and (Get-Item $Destination).Length -gt 0) { return $true }
    Write-Host "  curl exited $LASTEXITCODE, falling back to Invoke-WebRequest" -ForegroundColor Yellow
    Remove-Item $Destination -Force -ErrorAction SilentlyContinue
    try {
        [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
        Invoke-WebRequest -Uri $url -OutFile $Destination -UseBasicParsing -ErrorAction Stop
        return (Test-Path $Destination) -and (Get-Item $Destination).Length -gt 0
    } catch {
        Write-Host "  $($_.Exception.Message)" -ForegroundColor Yellow
        Remove-Item $Destination -Force -ErrorAction SilentlyContinue
        return $false
    }
}

function Get-FreeGiB($Path) {
    $root = Split-Path -Qualifier $Path
    [math]::Round((Get-PSDrive $root.TrimEnd(':')).Free / 1GB)
}

function Write-UnixScript($Path, $Content) {
    # bash rejects a BOM and a CRLF here-string: write UTF-8 without BOM, LF endings.
    $normalised = $Content -replace "`r`n", "`n"
    [System.IO.File]::WriteAllText($Path, $normalised, (New-Object System.Text.UTF8Encoding $false))
}

function ConvertTo-WslPath($WindowsPath) {
    '/mnt/' + $WindowsPath.Substring(0, 1).ToLower() + '/' + $WindowsPath.Substring(3).Replace('\', '/')
}

# --------------------------------------------------------------- access helpers

function Set-KeyFileAcl([string]$Path) {
    # Built-in group names are localized; grant by SID instead.
    #   S-1-5-32-544 = Administrators, S-1-5-18 = SYSTEM.
    & icacls.exe $Path /inheritance:r /grant '*S-1-5-32-544:F' /grant '*S-1-5-18:F' | Out-Null
    if ($LASTEXITCODE -ne 0) { Fail "icacls failed on $Path (exit $LASTEXITCODE)" }
}

function Install-SshKey([string]$Key) {
    if ($Key -notmatch '^(ssh-ed25519|ssh-rsa|ecdsa-sha2-\S+)\s+\S+') {
        Fail '-AuthorizedKey does not look like a public key line'
    }
    $dir = Split-Path -Parent $AdminKeyFile
    if (-not (Test-Path $dir)) { New-Item -ItemType Directory -Force $dir | Out-Null }
    $text = ($Key.Trim() -replace "`r`n", "`n") + "`n"
    [IO.File]::WriteAllText($AdminKeyFile, $text, [Text.Encoding]::ASCII)
    Set-KeyFileAcl $AdminKeyFile
    Ok "key installed in $AdminKeyFile"
}

function Ensure-SshdConfig {
    if (Test-Path $SshdConfig) { return }
    $dir = Split-Path -Parent $SshdConfig
    if (-not (Test-Path $dir)) { New-Item -ItemType Directory -Force $dir | Out-Null }
    # An interrupted Add-WindowsCapability can leave the capability reported as
    # Installed while %ProgramData%\ssh stays empty. The inbox sshd is happy with
    # a minimal config, so rebuild one instead of failing the whole phase.
    $default = @(
        'Port 22'
        'ListenAddress 0.0.0.0'
        'PubkeyAuthentication yes'
        'PasswordAuthentication no'
        'PermitRootLogin no'
        'Subsystem sftp sftp-server.exe'
        'Match Group administrators'
        '       AuthorizedKeysFile __PROGRAMDATA__/ssh/administrators_authorized_keys'
    )
    Set-Content -Path $SshdConfig -Value $default -Encoding ascii
    Warn "sshd_config was missing; wrote a minimal default to $SshdConfig"
}

function Set-SshdOption([string]$Name, [string]$Value) {
    Ensure-SshdConfig
    $found = $false
    $lines = foreach ($line in (Get-Content $SshdConfig)) {
        if ($line -match "^\s*#?\s*$([regex]::Escape($Name))\s") {
            $found = $true
            "$Name $Value"
        } else {
            $line
        }
    }
    if (-not $found) { $lines = @($lines) + "$Name $Value" }
    Set-Content -Path $SshdConfig -Value $lines -Encoding ascii
}

function Install-SshServer {
    Step 'OpenSSH server'
    $capability = Get-WindowsCapability -Online -Name 'OpenSSH.Server~~~~0.0.1.0'
    if ($capability.State -ne 'Installed') {
        # This capability is served by Windows Update. On a box whose WU is blocked
        # or throttled the call hangs for minutes without failing, so it runs as a
        # job with a wall-clock limit and the phase continues without sshd.
        Write-Host "installing OpenSSH.Server (state: $($capability.State)); served by Windows Update, limit ${SshInstallTimeoutSec}s"
        $job = Start-Job -ScriptBlock { Add-WindowsCapability -Online -Name 'OpenSSH.Server~~~~0.0.1.0' }
        $finished = Wait-Job $job -Timeout $SshInstallTimeoutSec
        if (-not $finished) {
            Stop-Job $job -ErrorAction SilentlyContinue
            Remove-Job $job -Force -ErrorAction SilentlyContinue
            Warn "OpenSSH.Server did not install within ${SshInstallTimeoutSec}s (Windows Update is the usual cause)"
            Warn 'continuing without sshd: drive the box over RDP, or rerun with -SkipSsh'
            return
        }
        try { Receive-Job $job -ErrorAction Stop | Out-Null } catch {
            Remove-Job $job -Force -ErrorAction SilentlyContinue
            Warn "OpenSSH.Server install failed: $($_.Exception.Message)"
            Warn 'continuing without sshd: drive the box over RDP, or rerun with -SkipSsh'
            return
        }
        Remove-Job $job -Force -ErrorAction SilentlyContinue
        if (-not (Get-Service sshd -ErrorAction SilentlyContinue)) {
            Warn 'capability reported success but the sshd service is missing; skipping sshd setup'
            return
        }
        Ok 'OpenSSH.Server installed'
    } else {
        Ok 'OpenSSH.Server already installed'
    }

    # The capability is not always complete even when it reports Installed: the
    # service and the payload can be missing after an interrupted install.
    $sshdExe = Join-Path $env:WINDIR 'System32\OpenSSH\sshd.exe'
    if (-not (Test-Path $sshdExe)) {
        $alt = 'C:\Program Files\OpenSSH\sshd.exe'
        if (Test-Path $alt) { $sshdExe = $alt }
    }
    if (-not (Test-Path $sshdExe)) {
        Warn 'sshd.exe not found; continuing without sshd (drive the box over RDP)'
        return
    }
    if (-not (Get-Service sshd -ErrorAction SilentlyContinue)) {
        New-Service -Name sshd -BinaryPathName "`"$sshdExe`"" -StartupType Automatic `
            -DisplayName 'OpenSSH SSH Server' | Out-Null
        Warn "sshd service was missing; registered $sshdExe"
    }
    $hostKeys = Get-ChildItem (Split-Path -Parent $SshdConfig) -Filter 'ssh_host_*_key' -ErrorAction SilentlyContinue
    if (-not $hostKeys) {
        & (Join-Path (Split-Path -Parent $sshdExe) 'ssh-keygen.exe') -A 2>&1 | Out-Null
    }

    if ($AuthorizedKey) {
        Install-SshKey $AuthorizedKey
        # Only disable password auth once a key is in place, or the box locks itself out.
        Set-SshdOption 'PubkeyAuthentication' 'yes'
        Set-SshdOption 'PasswordAuthentication' 'no'
        Ok 'sshd_config: PubkeyAuthentication yes, PasswordAuthentication no'
    } else {
        Set-SshdOption 'PubkeyAuthentication' 'yes'
        Warn 'no -AuthorizedKey given: password auth stays enabled, the box is reachable only with an account password'
    }

    if ($SshPort -ne 22) {
        Set-SshdOption 'Port' "$SshPort"
        if (-not (Get-NetFirewallRule -Name "OpenWSA-SSH-$SshPort" -ErrorAction SilentlyContinue)) {
            New-NetFirewallRule -Name "OpenWSA-SSH-$SshPort" -DisplayName "OpenWSA SSH $SshPort" `
                -Direction Inbound -Protocol TCP -LocalPort $SshPort -Action Allow | Out-Null
            Ok "firewall rule for port $SshPort created"
        }
    }

    Set-Service sshd -StartupType Automatic
    if ((Get-Service sshd).Status -ne 'Running') { Start-Service sshd }
    Restart-Service sshd
    Start-Sleep -Seconds 2
    $listening = Test-NetConnection -ComputerName '127.0.0.1' -Port $SshPort -InformationLevel Quiet -WarningAction SilentlyContinue
    if ($listening) {
        Ok "sshd $((Get-Service sshd).Status) / Automatic, listening on $SshPort"
    } else {
        Warn "sshd is $((Get-Service sshd).Status) / Automatic but nothing listens on $SshPort; see Event Viewer > Applications and Services Logs > OpenSSH"
    }
}

function Get-TailscaleIp {
    if (-not (Test-Path $TailscaleExe)) { return $null }
    $ip = & $TailscaleExe ip -4 2>$null
    if ($LASTEXITCODE -ne 0 -or -not $ip) { return $null }
    return ($ip | Select-Object -First 1).Trim()
}

function Install-Tailscale {
    Step 'Tailscale'
    if (Test-Path $TailscaleExe) {
        Ok 'already installed'
    } else {
        $msi = Join-Path $env:TEMP 'tailscale-setup-amd64.msi'
        Download $TailscaleMsi $msi
        Write-Host ("downloaded {0:N1} MB" -f ((Get-Item $msi).Length / 1MB))
        $p = Start-Process msiexec.exe -ArgumentList "/i `"$msi`" /quiet /norestart" -Wait -PassThru
        if ($p.ExitCode -ne 0) { Fail "msiexec failed with exit code $($p.ExitCode)" }
        Ok 'installed'
    }

    $svc = Get-Service Tailscale -ErrorAction SilentlyContinue
    if ($svc -and $svc.StartType -ne 'Automatic') { Set-Service Tailscale -StartupType Automatic }

    $ip = Get-TailscaleIp
    if ($ip) {
        Ok "logged in, Tailscale IP: $ip"
    } else {
        Warn 'not logged in yet; run this on the box and open the printed URL in any browser:'
        Write-Host "        & `"$TailscaleExe`" up"
        Write-Host '      then rerun:  .\windows-build-host.ps1 -Phase Verify'
    }
}

# --------------------------------------------------------------- phase functions

function Invoke-Prepare {
    Step 'host'
    $build = Get-WindowsBuild
    $caption = (Get-CimInstance Win32_OperatingSystem).Caption
    $ramGiB = [math]::Round((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory / 1GB, 1)
    Write-Host "$caption (build $build), ${ramGiB} GiB RAM"
    if ($build -lt 19041) {
        Warn "build $build is older than 19041; WSL2 works but 'wsl --update' and --set-default-version may be missing"
    }
    if ($build -lt 22000) {
        Warn "build $build < 22000: this box can build the image but cannot run the WHP acceptance (ADR-0001 needs Windows 11)"
    }

    Step 'optional features'
    $reboot = $false
    foreach ($feature in 'Microsoft-Windows-Subsystem-Linux', 'VirtualMachinePlatform') {
        if (Enable-Feature $feature) { $reboot = $true }
    }

    Step 'WSL2 kernel'
    $kernelMarker = Join-Path $RootDir '.kernel-ok'
    if ($SkipKernel -or (Test-Path $kernelMarker)) {
        Ok 'kernel step skipped (already installed, or -SkipKernel)'
    } else {
        # wsl --update can block forever when Windows Update is unreachable, which is
        # the normal case on these boxes. Give it a deadline and fall through to the MSI.
        $proc = Start-Process -FilePath (Get-WslExe) -ArgumentList '--update' -NoNewWindow -PassThru -ErrorAction SilentlyContinue
        $done = $false
        if ($proc) { $done = $proc.WaitForExit($KernelUpdateTimeoutSec * 1000) }
        if ($done -and $proc.ExitCode -eq 0) {
            Ok 'wsl --update succeeded'
            New-Item -ItemType File -Path $kernelMarker -Force | Out-Null
        } else {
            if ($proc -and -not $done) {
                try { $proc.Kill() } catch { }
                Warn "wsl --update still running after ${KernelUpdateTimeoutSec}s; killed it"
            }
            Warn 'falling back to the WSL2 kernel MSI'
            $msi = Join-Path $env:TEMP 'wsl_update_x64.msi'
            Download $KernelMsiUrl $msi
            Start-Process msiexec.exe -ArgumentList "/i `"$msi`" /qn /norestart" -Wait
            New-Item -ItemType File -Path $kernelMarker -Force | Out-Null
            Ok 'kernel MSI installed'
        }
    }

    # Access comes before the reboot: it is the whole point of surviving the reboot.
    if (-not $SkipSsh) { Install-SshServer }
    if ($WithTailscale) { Install-Tailscale }

    $script:RebootPending = $reboot
    if ($reboot) {
        Write-Host ''
        Write-Host 'Reboot now, then run:' -ForegroundColor Yellow
        Write-Host "  .\windows-build-host.ps1 -Phase Finish -DiskGiB $DiskGiB" -ForegroundColor Yellow
        Write-Host 'Before rebooting, connect once through the paths you will rely on.' -ForegroundColor Yellow
        return
    }
    Ok 'no reboot needed'
}

function Invoke-Finish {
    Step 'preconditions'
    foreach ($feature in 'Microsoft-Windows-Subsystem-Linux', 'VirtualMachinePlatform') {
        if (-not (Test-Feature $feature)) { Fail "$feature is still disabled; reboot and rerun -Phase Finish" }
    }
    Ok 'both optional features are enabled'

    $list = Invoke-Wsl @('--list', '--quiet')
    if ($list.ExitCode -ne 0) { $list = Invoke-Wsl @('-l', '-q') }
    # Older wsl.exe writes UTF-16 when redirected; strip the interleaved NULs first.
    $names = (($list.Output -replace "`0", '') -split "`r?`n") | ForEach-Object { $_.Trim() }
    if ($names -contains $Distro) {
        Ok "distribution $Distro already exists"
    } else {
        Step 'download the Ubuntu root filesystem'
        $cache = Join-Path $RootDir 'cache'
        $tar = Join-Path $cache (Split-Path -Leaf $RootfsUrl)
        $sums = Join-Path $cache 'SHA256SUMS'
        # A failed earlier attempt can leave a truncated tarball behind; never feed
        # that to wsl --import.
        if ((Test-Path $tar) -and (Get-Item $tar).Length -lt 300MB) {
            Warn "removing truncated $tar"
            Remove-Item $tar -Force
        }
        if (-not (Test-Path $tar)) {
            # Mirrors disagree about this file: several return 403 for it (TUNA,
            # USTC, aliyun, BFSU as of 2026-12) while huaweicloud and NJU serve it.
            # Try the requested URL first, then the same path on the known-good hosts.
            $leafName = Split-Path -Leaf $RootfsUrl
            $relPath = ($RootfsUrl -replace '^https?://[^/]+', '')
            $candidates = @($RootfsUrl) + @(
                'https://mirrors.huaweicloud.com',
                'https://mirror.nju.edu.cn'
            ) | ForEach-Object { if ($_ -match '^https?://') { $_ } else { $_ + $relPath } } | Select-Object -Unique
            $got = $false
            foreach ($u in $candidates) {
                if (Try-Download $u $tar) { $got = $true; break }
                Warn "failed: $u"
            }
            if (-not $got) { Fail "could not download $leafName from any mirror" }
        }
        $sumsBase = ($RootfsUrl -replace '/[^/]+$', '/SHA256SUMS')
        if (-not (Try-Download $sumsBase $sums)) { Warn 'could not download SHA256SUMS; verification skipped' }
        $leaf = Split-Path -Leaf $tar
        if ((Test-Path $sums) -and (Test-Path $tar)) {
            $expected = (Get-Content $sums | Where-Object { $_ -match [regex]::Escape($leaf) }) -split '\s+' | Select-Object -First 1
            if ($expected) {
                $actual = (Get-FileHash $tar -Algorithm SHA256).Hash.ToLower()
                if ($actual -ne $expected.ToLower()) { Fail "rootfs checksum mismatch: expected $expected, got $actual" }
                Ok "rootfs checksum matches ($actual)"
            } else {
                Warn 'SHA256SUMS has no entry for this file; skipping verification'
            }
        }

        Step "import $Distro"
        $target = Join-Path $RootDir $Distro
        New-Item -ItemType Directory -Path $target -Force | Out-Null
        $import = Invoke-Wsl @('--import', $Distro, $target, $tar, '--version', '2')
        if ($import.ExitCode -ne 0) {
            $message = (($import.Output -replace "`0", '')).Trim()
            if ($message -match 'already exists') { Ok "$Distro already exists" }
            else { Fail "wsl --import failed: $message" }
        } else {
            Ok "imported into $target"
        }
        Remove-Item $tar -Force -ErrorAction SilentlyContinue
    }

    $setDefault = Invoke-Wsl @('--set-default-version', '2')
    if ($setDefault.ExitCode -ne 0) { Warn "wsl --set-default-version 2: $($setDefault.Output.Trim())" }
    else { Ok 'default WSL version: 2' }

    Step 'wslconfig'
    $configPath = Join-Path $env:USERPROFILE '.wslconfig'
    Set-Content -Path $configPath -Encoding ASCII -Value @"
[wsl2]
memory=${MemoryGB}GB
processors=$Processors
swap=8GB
"@
    Ok "wrote $configPath (memory ${MemoryGB}GB, processors $Processors)"

    Step 'disk size'
    $vhdx = Join-Path (Join-Path $RootDir $Distro) 'ext4.vhdx'
    if (-not (Test-Path $vhdx)) { Fail "cannot find $vhdx; the import may have used a different layout" }
    $maxGiB = (Get-FreeGiB $RootDir) - 20
    if ($DiskGiB -gt $maxGiB) {
        Warn "requested $DiskGiB GiB but only $maxGiB GiB can be spared on $(Split-Path -Qualifier $RootDir); using that"
        $DiskGiB = [int]$maxGiB
    }
    if ($DiskGiB -lt 300) {
        Warn "only $DiskGiB GiB will be available; the sequential two-variant round wants ~330 GiB"
    }
    Invoke-Wsl @('--shutdown') | Out-Null
    $resize = Invoke-Wsl @('--manage', $Distro, '--resize', "${DiskGiB}GB")
    if ($resize.ExitCode -eq 0) {
        Ok "VHDX limit set to ${DiskGiB} GB"
    } else {
        Warn 'wsl --manage --resize failed; trying Resize-VHD'
        if (Get-Command Resize-VHD -ErrorAction SilentlyContinue) {
            Resize-VHD -Path $vhdx -SizeBytes ($DiskGiB * 1GB)
            Ok "VHDX grown to ${DiskGiB} GB with Resize-VHD"
        } else {
            Warn 'Resize-VHD unavailable (no Hyper-V module); grow it by hand:'
            Write-Host "        diskpart: select vdisk file=$vhdx ; expand vdisk maximum=$($DiskGiB * 1024)"
        }
    }

    if (-not $SkipPackages) {
        Step 'packages inside the distribution'
        # The Linux half is a separate file on purpose: keeping shell code out of
        # here-strings means a copy that mangles quoting cannot corrupt this script.
        $payload = Join-Path $PSScriptRoot 'windows-build-host.sh'
        if (-not (Test-Path $payload)) {
            Fail "missing $payload next to this script; copy both files to the same folder"
        }
        $scriptPath = Join-Path $env:TEMP 'openwsa-wsl-bootstrap.sh'
        Write-UnixScript $scriptPath (Get-Content $payload -Raw)
        $wslArgs = @('-d', $Distro, '-u', 'root', '--', 'env', "OPENWSA_APT_MIRROR=$AptMirror", 'bash', (ConvertTo-WslPath $scriptPath)) + $Packages
        $result = Invoke-Wsl $wslArgs
        if ($result.ExitCode -ne 0) { Fail "package setup failed: $($result.Output.Trim())" }
        Ok 'build dependencies installed'
    }

    Invoke-Verify
}

function Invoke-Verify {
    Step 'access'
    $term = Get-Service TermService -ErrorAction SilentlyContinue
    if ($term -and $term.StartType -eq 'Automatic' -and $term.Status -eq 'Running') {
        Ok "TermService (RDP): $($term.Status) / Automatic"
    } elseif ($term) {
        Warn "TermService (RDP): $($term.Status) / $($term.StartType) - RDP may not come back on its own"
    }

    $ssh = Get-Service sshd -ErrorAction SilentlyContinue
    if ($ssh -and $ssh.StartType -eq 'Automatic') { Ok "sshd: $($ssh.Status) / Automatic" }
    elseif ($ssh) { Warn "sshd: $($ssh.Status) / $($ssh.StartType)" }
    else { Warn 'sshd not installed' }

    if (Test-Path $AdminKeyFile) {
        $keys = (Get-Content $AdminKeyFile | Where-Object { $_ -match '^\s*(ssh-|ecdsa-)' }).Count
        Ok "administrators_authorized_keys: $keys key(s), ACL $(if ((& icacls.exe $AdminKeyFile) -match 'SYSTEM') { 'ok' } else { 'check' })"
    } elseif ($ssh) {
        Warn "no $AdminKeyFile; password auth may be the only way in"
    }

    if (Test-Path $TailscaleExe) {
        $ip = Get-TailscaleIp
        if ($ip) { Ok "Tailscale IP: $ip" }
        else { Warn 'Tailscale installed but not logged in (run: tailscale up)' }
    } else {
        Warn 'Tailscale not installed'
    }

    Step 'distribution'
    $status = Invoke-Wsl @('--status')
    Write-Host ($status.Output.Trim())

    $kernel = (Invoke-Wsl @('-d', $Distro, '--', 'uname', '-r')).Output.Trim()
    $cores  = (Invoke-Wsl @('-d', $Distro, '--', 'nproc')).Output.Trim()
    $memKiB = (Invoke-Wsl @('-d', $Distro, '--', 'grep', '^MemTotal', '/proc/meminfo')).Output
    $rootDf = (Invoke-Wsl @('-d', $Distro, '--', 'df', '-h', '/')).Output.Trim()
    $repoExe = Invoke-Wsl @('-d', $Distro, '--', 'repo', '--version')

    if ($memKiB -match '(\d+)') {
        $memGiB = [math]::Round([int64]$Matches[1] / 1048576, 1)
    } else {
        $memGiB = 'unknown'
    }
    Write-Host "   kernel: $kernel"
    Write-Host "   cpus:   $cores"
    Write-Host "   memory: $memGiB GiB"
    Write-Host ($rootDf -split "`r?`n" | Where-Object { $_ -match '/' } | Select-Object -Last 1 | ForEach-Object { "   rootfs: $_" })
    if ($repoExe.ExitCode -eq 0) { Ok 'repo tool present' } else { Warn 'repo tool missing (/usr/local/bin/repo)' }

    if ($kernel -and $kernel -notmatch 'microsoft') {
        Warn "kernel '$kernel' does not look like WSL2; check that the distribution is version 2 (wsl -l -v)"
    } elseif ($kernel) {
        Ok "WSL2 kernel: $kernel"
    }
}

# ------------------------------------------------------------------------ driver

if (-not (Test-Path $RootDir)) { New-Item -ItemType Directory -Path $RootDir -Force | Out-Null }
$log = Join-Path $RootDir ('setup-' + (Get-Date -Format 'yyyyMMdd-HHmmss') + '.log')
$script:RebootPending = $false

$transcript = $false
try {
    Start-Transcript -Path $log -Force | Out-Null
    $transcript = $true
    Write-Host "log: $log"

    Assert-Admin
    if ($Phase -in 'Prepare', 'All') { Invoke-Prepare }
    if ($Phase -eq 'All' -and $script:RebootPending) {
        Write-Host 'stopping: reboot, then rerun with -Phase Finish' -ForegroundColor Yellow
        return
    }
    if ($Phase -in 'Finish', 'All') { Invoke-Finish }
    if ($Phase -eq 'Verify') { Invoke-Verify }
}
catch {
    Write-Host $_.Exception.Message -ForegroundColor Red
    exit 1
}
finally {
    if ($transcript) { Stop-Transcript | Out-Null }
    Write-Host "the full transcript is at $log"
}
