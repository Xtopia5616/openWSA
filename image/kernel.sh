#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
set -e -o pipefail

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source=image/lib.sh
source "$script_dir/lib.sh"

manifest=$script_dir/kernel/manifest_15076761.xml
fragment=$script_dir/kernel/openwsa_defconfig
goldfish_patch=$script_dir/kernel/goldfish-x86_64-no-compat.patch
common_patch=$script_dir/kernel/common-openwsa-x86_64.patch
device_patch=$script_dir/kernel/virtual-device-openwsa-x86_64.patch
common_commit=3ec022196c4e9d5c1434599cdda63f622dd6f586
config_target=//common-modules/virtual-device:virtual_device_x86_64_config
dist_target=//common-modules/virtual-device:virtual_device_x86_64_dist

usage() {
    cat <<'EOF'
Usage: bash image/kernel.sh {check|sync} KERNEL_DIR
       bash image/kernel.sh {preflight|build} KERNEL_DIR {stock|openwsa} [BAZEL_FLAG...]
       bash image/kernel.sh verify DIST_DIR

check      Print build host resources and check tool availability.
sync       Check out the kernel sources of Android CI build 15076761 (android16-6.12),
           the build that produced the kernel in Cuttlefish 16644040 and 16968706.
preflight  Run fast static fragment/assertion checks and Kleaf config merge only
           (fails in seconds instead of waiting for a full kernel compile).
build      Build the GKI kernel and virtual device modules with Kleaf.
           stock    the pinned sources and configuration unchanged
           openwsa  the OpenWSA x86_64 kernel with built-in virtio drivers
           Extra arguments are passed to Bazel before the target.
verify     Check a kernel dist directory against its SHA256SUMS and module vermagic.

Set OPENWSA_AOSP_MIRROR to fetch from a mirror of android.googlesource.com.
EOF
}

# Repo stores a standalone manifest as .repo/manifests/default.xml.
require_pinned_manifest() {
    if [[ -z $(git config --file .repo/manifests.git/config manifest.standalone) ]] ||
        ! cmp -s -- .repo/manifests/default.xml "$manifest"; then
        die "$source_dir does not use image/kernel/manifest_15076761.xml. Use a dedicated checkout."
    fi
}

# Check for =m/=y conflicts between openwsa_defconfig and upstream fragments before
# invoking Bazel, and strip any built-in symbols from virtual_device_core.fragment.
prepare_openwsa_fragments() {
    local builtin_syms sym conflict=0
    mkdir -p openwsa
    cp -- "$fragment" openwsa/openwsa_defconfig
    cp -- common-modules/virtual-device/virtual_device_core.fragment openwsa/virtual_device_core.fragment

    builtin_syms=$(sed -n 's/^\(CONFIG_[A-Za-z0-9_]*\)=y$/\1/p' "$fragment")
    for sym in $builtin_syms; do
        sed -i "/^${sym}=m$/d" openwsa/virtual_device_core.fragment
        if grep -Eq "^${sym}=m$" common-modules/virtual-device/virtual_device.fragment; then
            printf 'Error: %s=y in openwsa_defconfig conflicts with =m in virtual_device.fragment\n' "$sym" >&2
            conflict=1
        fi
    done
    [[ $conflict == 0 ]] || die 'Resolve fragment conflicts before running Kleaf.'
    printf 'exports_files(["openwsa_defconfig", "virtual_device_core.fragment"])\n' > openwsa/BUILD.bazel
}

restore_openwsa() {
    local failed=0
    if [[ -n ${device_head:-} ]]; then
        git -C common-modules/virtual-device reset --hard -q "$device_head" || failed=1
        git -C common-modules/virtual-device clean -fdq || failed=1
    fi
    if [[ -n ${common_head:-} ]]; then
        git -C common reset --hard -q "$common_head" || failed=1
        git -C common clean -fdq || failed=1
    fi
    [[ $failed == 0 ]] || die 'Could not restore OpenWSA kernel checkouts to their manifest revisions.'
}

if [[ $# == 1 && $1 == --help ]]; then
    usage
    exit 0
fi
if [[ $# == 2 && $1 == verify ]]; then
    dist_dir=$(realpath -- "$2")
    (cd -- "$dist_dir" && sha256sum --quiet -c SHA256SUMS)
    check_kernel_dist "$dist_dir"
    exit 0
fi
if [[ $# -lt 2 || ! $1 =~ ^(check|sync|preflight|build)$ ]] ||
    [[ $1 != build && $1 != preflight && $# != 2 ]] ||
    [[ ( $1 == build || $1 == preflight ) && ( $# -lt 3 || ! $3 =~ ^(stock|openwsa)$ ) ]]; then
    usage >&2
    exit 2
fi

action=$1
source_dir=$(realpath -m -- "$2")
require_linux_x86_64
[[ $source_dir != *[[:space:]]* ]] || die 'Use a source path without whitespace.'

if [[ $action == check ]]; then
    printf 'Kernel: android16-6.12 at %s (Android CI build 15076761)\n' "$common_commit"
    printf 'Source path: %s\n' "$source_dir"
    print_host_resources "$source_dir"
    printf 'Kernel build host guidance: 16 or more CPUs, 32 GB RAM and 150 GB free disk. On WSL, also check the Windows drive backing the VHDX.\n'
fi
require_native_filesystem "$source_dir"
require_tools git repo python3 flock sha256sum tar
[[ $action != check ]] || exit 0

mkdir -p -- "$source_dir"
cd -- "$source_dir"
exec 9>.openwsa-kernel.lock
flock -n 9 || die "A sync or build already holds the lock in $source_dir"
apply_aosp_mirror

if [[ $action == sync ]]; then
    if [[ ! -e .repo/manifest.xml ]]; then
        # The manifest pins every project to a commit. A depth of 1 fetches only those commits.
        repo init --standalone-manifest --depth=1 -u "file://$manifest"
    fi
    require_pinned_manifest
    repo sync -c --no-tags -j"$(getconf _NPROCESSORS_ONLN)"
fi

[[ -e .repo/manifest.xml && -x tools/bazel ]] || die 'Kernel sources are missing. Run the sync command first.'
require_pinned_manifest
[[ $(git -C common rev-parse HEAD) == "$common_commit" ]] || die "common is not at $common_commit."
require_clean_checkout
if [[ $action == sync ]]; then
    printf 'Kernel sources ready in %s\n' "$source_dir"
    exit 0
fi

variant=$3
shift 3
common_head=
device_head=
if [[ $variant == openwsa ]]; then
    prepare_openwsa_fragments
    git -C common apply --check -- "$common_patch"
    git -C common-modules/virtual-device apply --check -- "$device_patch" "$goldfish_patch"
    common_head=$(git -C common rev-parse HEAD)
    device_head=$(git -C common-modules/virtual-device rev-parse HEAD)
    trap restore_openwsa EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM
    # Commit patches temporarily on the detached HEAD so --config=stamp does not
    # append a -dirty suffix to UTS_RELEASE (ADR-0010).
    git -C common apply -- "$common_patch"
    git -C common add -A
    git -C common -c user.name='OpenWSA Build' -c user.email='build@openwsa.local' \
        commit -q -m 'openwsa: temporary kernel build patch'
    git -C common-modules/virtual-device apply -- "$device_patch" "$goldfish_patch"
    git -C common-modules/virtual-device add -A
    git -C common-modules/virtual-device -c user.name='OpenWSA Build' -c user.email='build@openwsa.local' \
        commit -q -m 'openwsa: temporary virtual-device build patches'
fi

# Always validate .config merging before a full kernel compile so fragment or
# Kconfig mismatches fail in seconds instead of after 10+ minutes.
tools/bazel build --config=stamp "$@" "$config_target" 9>&-
if [[ $action == preflight ]]; then
    if [[ $variant == openwsa ]]; then
        trap - EXIT
        restore_openwsa
        trap - INT TERM
    fi
    printf 'Kernel preflight passed for variant %s\n' "$variant"
    exit 0
fi

mkdir -p out
dist_dir=$(mktemp -d "$source_dir/out/kernel-$variant.XXXXXX")
# The build script holds the lock; the persistent Bazel server must not inherit it.
tools/bazel run --config=stamp "$@" "$dist_target" -- --destdir="$dist_dir" 9>&-
if [[ $variant == openwsa ]]; then
    trap - EXIT
    restore_openwsa
    trap - INT TERM
    cp -- "$fragment" "$common_patch" "$device_patch" "$goldfish_patch" "$dist_dir/"
fi

[[ -f $dist_dir/bzImage && -f $dist_dir/initramfs.img ]] || die "Expected bzImage and initramfs.img in $dist_dir"
# Kleaf ships the base kernel's loadable modules in an archive.
mkdir -- "$dist_dir/system_dlkm"
tar -xzf "$dist_dir/system_dlkm_staging_archive.tar.gz" -C "$dist_dir/system_dlkm" \
    --strip-components=4 --wildcards --no-wildcards-match-slash './flatten/lib/modules/*.ko'
repo manifest -r -o "$dist_dir/source-manifest.xml"
# Kleaf already enforces the fragment on .config. The extracted copy records the result.
if PATH="$source_dir/prebuilts/kernel-build-tools/linux-x86/bin:$PATH" \
    common/scripts/extract-ikconfig "$dist_dir/bzImage" > "$dist_dir/kernel.config" 2>/dev/null; then
    :
else
    rm -f -- "$dist_dir/kernel.config"
    printf 'Warning: could not extract the kernel configuration from bzImage\n' >&2
fi
release=$(read_kernel_release "$dist_dir")
[[ $release != *-dirty ]] || die "Kernel release unexpectedly has a -dirty suffix: $release"
check_kernel_dist "$dist_dir" | tee "$dist_dir/kernel-release.txt"
(
    cd -- "$dist_dir"
    # shellcheck disable=SC2094
    find . -type f ! -name SHA256SUMS ! -name SHA256SUMS.tmp -printf '%P\0' | sort -z |
        xargs -0 sha256sum -- > SHA256SUMS.tmp
    mv -- SHA256SUMS.tmp SHA256SUMS
)
printf 'Kernel build verified: %s\n' "$dist_dir"
