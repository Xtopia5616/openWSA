#!/bin/bash
# Linux-side half of tools/cloud/windows-build-host.ps1.
#
# Runs inside the imported WSL2 distribution as root, once, after the VHDX has
# been grown. Everything here is idempotent: re-running only re-checks.
#
# Usage: bash windows-build-host.sh <package> [<package> ...]

set -euo pipefail

# These hosts reach the plain Chinese internet only: no GitHub, no
# cloud-images.ubuntu.com, no way to run a VPN. Everything below therefore goes
# through a domestic mirror and falls back to the upstream URL only if asked.
APT_MIRROR=${OPENWSA_APT_MIRROR:-}
REPO_MIRROR=${OPENWSA_REPO_MIRROR:-https://mirrors.tuna.tsinghua.edu.cn/git/git-repo}
REPO_UPSTREAM=https://storage.googleapis.com/git-repo-downloads/repo

use_apt_mirror() {
    [[ -n $APT_MIRROR ]] || return 0
    local file
    for file in /etc/apt/sources.list /etc/apt/sources.list.d/*.list /etc/apt/sources.list.d/*.sources; do
        [[ -f $file ]] || continue
        sed -i -E "s#https?://([a-z0-9.-]*)archive\.ubuntu\.com/ubuntu#${APT_MIRROR%/}#g; \
                   s#https?://security\.ubuntu\.com/ubuntu#${APT_MIRROR%/}#g; \
                   s#https?://([a-z0-9.-]*)ports\.ubuntu\.com/ubuntu-ports#${APT_MIRROR%/}-ports#g" "$file"
    done
    echo "apt mirror: $APT_MIRROR"
}

apt_update() {
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -qq
}

install_packages() {
    [[ $# -gt 0 ]] || return 0
    apt-get install -y -qq --no-install-recommends "$@"
}

install_repo_tool() {
    command -v repo >/dev/null 2>&1 && return 0
    if ! curl -fsSL --retry 2 "$REPO_MIRROR" -o /usr/local/bin/repo; then
        curl -fsSL --retry 2 "$REPO_UPSTREAM" -o /usr/local/bin/repo
    fi
    chmod +x /usr/local/bin/repo
}

# nsjail needs unprivileged user namespaces. Ubuntu 23.10+ (including 24.04)
# sets kernel.apparmor_restrict_unprivileged_userns=1 by default, which makes
# every AOSP build print "Build sandboxing disabled" and breaks the Trusty target.
# On 22.04 the key does not exist and the write below is a no-op.
set_userns() {
    local key=$1 want=$2 path slug
    path=/proc/sys/$(printf '%s' "$key" | tr . /)
    [[ -e $path ]] || return 0
    slug=$(printf '%s' "$key" | tr . -)
    printf '%s=%s\n' "$key" "$want" > "/etc/sysctl.d/99-openwsa-$slug.conf"
}

apply_userns() {
    set_userns kernel.apparmor_restrict_unprivileged_userns 0
    set_userns kernel.unprivileged_userns_clone 1
    sysctl --system >/dev/null 2>&1 || true
}

# An imported rootfs keeps its original filesystem size until it is grown.
grow_rootfs() {
    local root_dev
    root_dev=$(findmnt -no SOURCE /)
    resize2fs "$root_dev" >/dev/null 2>&1 || true
}

report() {
    echo "packages ok: $(repo --version 2>/dev/null | head -1)"
    echo "rootfs: $(df -h / | awk 'NR == 2 { print $2 " total, " $4 " free" }')"
}

use_apt_mirror
apt_update
install_packages "$@"
install_repo_tool
apply_userns
grow_rootfs
report
