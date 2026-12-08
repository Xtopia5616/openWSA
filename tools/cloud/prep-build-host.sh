#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Prepare an Ubuntu 24.04 host for an unattended OpenWSA AOSP build.
#
# Run it once after the ECS instance and its data disk are attached, as root:
#
#   sudo bash tools/cloud/prep-build-host.sh --apply
#
# Without --apply it only reports (safe from any account) and exits non-zero when a
# required item is missing. --apply writes the sysctl and limits drop-ins, installs
# the missing packages, creates the builder account and the directory layout. It never
# partitions, formats or mounts a disk: if /data is not the separate ext4 data disk,
# it stops and says what to fix in the console, because formatting the wrong device
# from a script is not recoverable.
set -euo pipefail

DATA=${OPENWSA_DATA_DIR:-/data}
BUILDER=${OPENWSA_BUILDER_USER:-builder}
APPLY=0
MIN_FREE_GIB=${OPENWSA_PREP_MIN_FREE_GIB:-500}
PACKAGES=(git python3 repo ccache lz4 rsync zip unzip curl tar gnupg
          build-essential flex bison zlib1g-dev libncurses-dev libxml2-utils xsltproc fontconfig
          x11proto-core-dev libx11-dev libgl1-mesa-dev)
FAILURES=0
WARNINGS=0

usage() {
    cat <<'EOF'
Usage: prep-build-host.sh [--apply]

Check (default) or apply the host-side prerequisites for tools/cloud/final-build.sh:
  - Ubuntu 24.04, 64 GiB RAM, /data a separate ext4 data disk with >= 500 GiB free
  - kernel.apparmor_restrict_unprivileged_userns=0 (Ubuntu 24.04 nsjail/Trusty)
  - git/python3/repo/ccache/lz4/rsync/zip/unzip/curl/tar and the AOSP build
    dependencies (build-essential, flex, bison, zlib1g-dev, libncurses-dev, libxml2-utils,
    xsltproc, fontconfig)
  - builder account with its home and build directories on /data
  - file handle and inotify limits, NTP time sync

--apply needs root; it never partitions, formats or mounts anything.
EOF
}

while [[ $# -gt 0 ]]; do
    case $1 in
        --apply) APPLY=1; shift ;;
        -h|--help) usage; exit 0 ;;
        *) echo "unknown argument: $1" >&2; usage >&2; exit 2 ;;
    esac
done

ok() { printf 'ok:   %s\n' "$*"; }
warn() { printf 'warn: %s\n' "$*"; WARNINGS=$((WARNINGS + 1)); }
fail() { printf 'FAIL: %s\n' "$*"; FAILURES=$((FAILURES + 1)); }

as_root() {
    if [[ $EUID -eq 0 ]]; then "$@"; else sudo "$@"; fi
}

echo "== host =="
if [[ -r /etc/os-release ]]; then
    . /etc/os-release
    if [[ ${ID:-} == ubuntu && ${VERSION_ID:-} == 24.04 ]]; then
        ok "Ubuntu 24.04 (${PRETTY_NAME:-})"
    else
        warn "expected Ubuntu 24.04, found ${PRETTY_NAME:-unknown}"
    fi
else
    warn "cannot read /etc/os-release"
fi
uname -r
ok "kernel $(uname -r)"

mem_gib=$(awk '/MemTotal/ {print int($2 / 1024 / 1024)}' /proc/meminfo)
if (( mem_gib >= 60 )); then
    ok "memory: ${mem_gib} GiB"
elif (( mem_gib >= 32 )); then
    warn "memory: ${mem_gib} GiB; 64 GiB is the documented target for a dual-variant build"
else
    fail "memory: ${mem_gib} GiB; AOSP with r8 needs 64 GiB"
fi

echo "== /data data disk =="
data_ok=0
if mountpoint -q "$DATA"; then
    fs_type=$(findmnt -n -o FSTYPE --target "$DATA")
    if [[ $fs_type == ext4 ]]; then
        ok "$DATA is a separate ext4 mount"
    else
        warn "$DATA is mounted but its filesystem is $fs_type; ext4 is what was tested"
    fi
    free_gib=$(df -Pk "$DATA" | awk 'NR==2 {print int($4 / 1024 / 1024)}')
    if (( free_gib >= MIN_FREE_GIB )); then
        ok "$DATA free space: ${free_gib} GiB"
        data_ok=1
    else
        fail "$DATA has ${free_gib} GiB free, need >= ${MIN_FREE_GIB} GiB (userdebug out/ alone is ~232 GB)"
    fi
else
    fail "$DATA is not a separate mount; attach and mount the ext4 data disk in the console first"
fi
root_free=$(df -Pk / | awk 'NR==2 {print int($4 / 1024 / 1024)}')
if (( root_free >= 20 )); then
    ok "system disk free space: ${root_free} GiB"
else
    fail "system disk has only ${root_free} GiB free; logs, ccache and temp files need room"
fi
if [[ $APPLY == 1 && ($data_ok != 1 || root_free -lt 20) ]]; then
    # Creating the account and build directories on a wrong disk is worse than stopping
    # here: the build would run out of space mid-way and nothing in this script can
    # repartition safely.
    echo "refusing --apply: fix the storage layout first; no account or directory was touched" >&2
    exit 1
fi

echo "== builder account and directories =="
builder_home=$(getent passwd "$BUILDER" 2>/dev/null | cut -d: -f6 || true)
if [[ -n $builder_home ]]; then
    ok "account $BUILDER exists (home: $builder_home)"
    if [[ $builder_home == "$DATA"/* ]]; then
        ok "home is on the data disk"
    else
        fail "home $builder_home is not under $DATA; ccache and AOSP temporary files would fill the system disk"
    fi
else
    if [[ $APPLY == 1 ]]; then
        if [[ -d $DATA/$BUILDER ]]; then
            as_root useradd --user-group --home-dir "$DATA/$BUILDER" --no-create-home --shell /bin/bash "$BUILDER"
        else
            as_root useradd --user-group --create-home --home-dir "$DATA/$BUILDER" --shell /bin/bash "$BUILDER"
        fi
        ok "created account $BUILDER with home $DATA/$BUILDER"
        builder_home=$DATA/$BUILDER
    else
        fail "account $BUILDER does not exist (--apply creates it with home $DATA/$BUILDER)"
    fi
fi
# rsync over ssh needs an authorized key for the builder account. The console instance
# is usually reached as root, so seed builder from root's key when it is available.
if [[ $APPLY == 1 ]] && as_root test -s /root/.ssh/authorized_keys; then
    builder_keys=$DATA/$BUILDER/.ssh/authorized_keys
    if [[ ! -s $builder_keys ]]; then
        as_root install -d -m 700 -o "$BUILDER" -g "$BUILDER" "$DATA/$BUILDER/.ssh"
        as_root install -m 600 -o "$BUILDER" -g "$BUILDER" /root/.ssh/authorized_keys "$builder_keys"
        ok "copied root authorized_keys to $BUILDER (rsync builder@ works)"
    fi
elif [[ $APPLY == 1 ]]; then
    warn "root has no usable ~/.ssh/authorized_keys; upload as root (then chown) or add a key for $BUILDER"
fi
for dir in "$DATA/$BUILDER/openwsa-aosp17" "$DATA/$BUILDER/kernel-dist" "$DATA/$BUILDER/agent-prebuilts" \
           "$DATA/$BUILDER/microg-cache" "$DATA/$BUILDER/logs"; do
    if [[ -d $dir ]]; then
        ok "directory $dir"
    elif [[ $APPLY == 1 ]]; then
        as_root install -d -o "$BUILDER" -g "$BUILDER" "$dir"
        ok "created directory $dir"
    else
        fail "directory $dir is missing"
    fi
done
# The repo is uploaded before this script runs (it lives in the repo); hand it to the
# builder account so stage/build do not need root.
if [[ $APPLY == 1 && -d $DATA/$BUILDER/openwsa ]]; then
    as_root chown -R "$BUILDER:$BUILDER" "$DATA/$BUILDER/openwsa"
    ok "chowned $DATA/$BUILDER/openwsa to $BUILDER"
fi

echo "== unprivileged user namespaces (Ubuntu 24.04 sandboxing) =="
userns=$(sysctl -n kernel.apparmor_restrict_unprivileged_userns 2>/dev/null || echo 0)
clone=$(sysctl -n kernel.unprivileged_userns_clone 2>/dev/null || echo 1)
if [[ $userns == 0 && $clone == 1 ]]; then
    ok "unprivileged user namespaces allowed"
elif [[ $APPLY == 1 ]]; then
    as_root tee /etc/sysctl.d/99-openwsa-userns.conf >/dev/null <<'EOF'
kernel.apparmor_restrict_unprivileged_userns=0
kernel.unprivileged_userns_clone=1
EOF
    as_root sysctl --system >/dev/null
    ok "wrote /etc/sysctl.d/99-openwsa-userns.conf and reloaded sysctl"
else
    fail "kernel.apparmor_restrict_unprivileged_userns=$userns kernel.unprivileged_userns_clone=$clone (--apply fixes this)"
fi

echo "== limits =="
if [[ $APPLY == 1 ]]; then
    as_root tee /etc/sysctl.d/99-openwsa-build.conf >/dev/null <<'EOF'
fs.inotify.max_user_watches=524288
fs.inotify.max_user_instances=1024
EOF
    as_root tee /etc/security/limits.d/99-openwsa.conf >/dev/null <<EOF
$BUILDER soft nofile 524288
$BUILDER hard nofile 524288
root soft nofile 524288
root hard nofile 524288
EOF
    as_root sysctl -p /etc/sysctl.d/99-openwsa-build.conf >/dev/null
    ok "file handle and inotify limits written"
else
    # Read the drop-in instead of su-ing into the account: as a normal user that would
    # prompt for the builder password.
    if [[ -r /etc/security/limits.d/99-openwsa.conf ]] &&
        grep -Eq "^${BUILDER}[[:space:]]+(soft|hard)[[:space:]]+nofile[[:space:]]+[0-9]{5,}" /etc/security/limits.d/99-openwsa.conf; then
        ok "open file limit for $BUILDER: configured in /etc/security/limits.d/99-openwsa.conf"
    else
        warn "no open-file limit drop-in for $BUILDER; AOSP recommends at least 65536 (--apply fixes this)"
    fi
    watches=$(sysctl -n fs.inotify.max_user_watches 2>/dev/null || echo 0)
    if (( watches >= 524288 )); then
        ok "fs.inotify.max_user_watches: $watches"
    else
        warn "fs.inotify.max_user_watches is $watches; large trees may exhaust it (--apply fixes this)"
    fi
fi

echo "== packages =="
missing=()
for package in "${PACKAGES[@]}"; do
    if dpkg -s "$package" >/dev/null 2>&1; then
        continue
    fi
    if command -v "$package" >/dev/null 2>&1; then
        continue
    fi
    missing+=("$package")
done
if (( ${#missing[@]} == 0 )); then
    ok "all build packages are installed"
elif [[ $APPLY == 1 ]]; then
    as_root apt-get install -y --no-install-recommends "${missing[@]}" ||
        { as_root apt-get update && as_root apt-get install -y --no-install-recommends "${missing[@]}"; } ||
        { echo "cannot install: ${missing[*]}" >&2
          echo "install them by hand; repo can also come from https://storage.googleapis.com/git-repo-downloads/repo" >&2
          exit 1; }
    ok "installed: ${missing[*]}"
else
    fail "missing packages: ${missing[*]} (--apply installs them)"
fi

# repo is not in every Ubuntu mirror; fall back to the upstream launcher.
if [[ $APPLY == 1 ]] && ! command -v repo >/dev/null 2>&1; then
    as_root apt-get install -y --no-install-recommends repo >/dev/null 2>&1 || true
    if ! command -v repo >/dev/null 2>&1; then
        as_root curl -fsSL https://storage.googleapis.com/git-repo-downloads/repo -o /usr/local/bin/repo
        as_root chmod +x /usr/local/bin/repo
    fi
fi
if command -v repo >/dev/null 2>&1; then
    ok "repo: $(command -v repo)"
else
    fail "repo is not installed (--apply installs the apt package or downloads it)"
fi

echo "== clock =="
if command -v timedatectl >/dev/null 2>&1; then
    if [[ $(timedatectl show -p NTPSynchronized --value 2>/dev/null || echo no) == yes ]]; then
        ok "clock is NTP-synchronised"
    else
        warn "clock is not NTP-synchronised; soong stamps and logs drift"
    fi
fi

echo "== network =="
if curl -fsSI --max-time 10 https://android.googlesource.com/ >/dev/null 2>&1; then
    ok "android.googlesource.com is reachable"
else
    warn "android.googlesource.com is not reachable; set OPENWSA_AOSP_MIRROR for sync"
fi

echo
if (( FAILURES > 0 )); then
    echo "$FAILURES check(s) failed, $WARNINGS warning(s)"
    exit 1
fi
echo "all checks passed, $WARNINGS warning(s)"
if [[ $APPLY == 0 ]]; then
    echo "next: upload the repo, kernel dist, agent prebuilts and microG cache, then run final-build.sh"
fi
