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
dist_target=//common-modules/virtual-device:virtual_device_x86_64_dist

usage() {
    cat <<'EOF'
Usage: bash image/kernel.sh {check|sync} KERNEL_DIR
       bash image/kernel.sh build KERNEL_DIR {stock|openwsa} [BAZEL_FLAG...]
       bash image/kernel.sh verify DIST_DIR

check   Print build host resources and check tool availability.
sync    Check out the kernel sources of Android CI build 15076761 (android16-6.12),
        the build that produced the kernel in Cuttlefish 16644040 and 16968706.
build   Build the GKI kernel and virtual device modules with Kleaf.
        stock    the pinned sources and configuration unchanged
        openwsa  the OpenWSA x86_64 kernel with built-in virtio drivers
        Extra arguments are passed to Bazel before the target.
verify  Check a kernel dist directory against its SHA256SUMS and module vermagic.

Set OPENWSA_AOSP_MIRROR to fetch from a mirror of android.googlesource.com.
EOF
}

# Print the kernel release of a bzImage and fail if any module in the dist was built for another release.
check_dist() {
    python3 -I - "$1" <<'PY'
import struct, sys
from pathlib import Path

dist = Path(sys.argv[1])
image = (dist / "bzImage").read_bytes()
if image[0x202:0x206] != b"HdrS":
    sys.exit(f"{dist}/bzImage is not an x86 bzImage")
start = struct.unpack_from("<H", image, 0x20E)[0] + 0x200
release = image[start:image.index(b"\0", start)].split()[0].decode()
modules = sorted(dist.rglob("*.ko"))
if not modules:
    sys.exit(f"No kernel modules in {dist}")
wrong = []
for module in modules:
    data = module.read_bytes()
    at = data.find(b"vermagic=")
    vermagic = data[at + 9:data.index(b"\0", at)].split()[0].decode() if at >= 0 else ""
    if vermagic != release:
        wrong.append(f"{module.relative_to(dist)} ({vermagic or 'no vermagic'})")
if wrong:
    sys.exit(f"Modules not built for {release}:\n  " + "\n  ".join(wrong))
print(f"Kernel release {release}, {len(modules)} modules")
PY
}

# Repo stores a standalone manifest as .repo/manifests/default.xml.
require_pinned_manifest() {
    [[ -n $(git config --file .repo/manifests.git/config manifest.standalone) ]] &&
        cmp -s -- .repo/manifests/default.xml "$manifest" ||
        die "$source_dir does not use image/kernel/manifest_15076761.xml. Use a dedicated checkout."
}

restore_openwsa() {
    local failed=0
    if [[ $device_patched == true ]]; then
        git -C common-modules/virtual-device apply --reverse -- "$device_patch" "$goldfish_patch" || failed=1
    fi
    if [[ $common_patched == true ]]; then
        git -C common apply --reverse -- "$common_patch" || failed=1
    fi
    [[ $failed == 0 ]] || die 'Could not reverse all OpenWSA kernel patches.'
}

if [[ $# == 1 && $1 == --help ]]; then
    usage
    exit 0
fi
if [[ $# == 2 && $1 == verify ]]; then
    dist_dir=$(realpath -- "$2")
    (cd -- "$dist_dir" && sha256sum --quiet -c SHA256SUMS)
    check_dist "$dist_dir"
    exit 0
fi
if [[ $# -lt 2 || ! $1 =~ ^(check|sync|build)$ ]] ||
    [[ $1 != build && $# != 2 ]] ||
    [[ $1 == build && ( $# -lt 3 || ! $3 =~ ^(stock|openwsa)$ ) ]]; then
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
if [[ $variant == openwsa ]]; then
    # The local Bazel package provides the fragment to both kernel targets.
    mkdir -p openwsa
    cp -- "$fragment" openwsa/openwsa_defconfig
    # The base kernel already includes virtio-net. Keep the other device-specific drivers.
    sed '/^CONFIG_VIRTIO_NET=m$/d' common-modules/virtual-device/virtual_device_core.fragment \
        > openwsa/virtual_device_core.fragment
    printf 'exports_files(["openwsa_defconfig", "virtual_device_core.fragment"])\n' > openwsa/BUILD.bazel
    git -C common apply --check -- "$common_patch"
    git -C common-modules/virtual-device apply --check -- "$device_patch" "$goldfish_patch"
    common_patched=false
    device_patched=false
    trap restore_openwsa EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM
    git -C common apply -- "$common_patch"
    common_patched=true
    git -C common-modules/virtual-device apply -- "$device_patch" "$goldfish_patch"
    device_patched=true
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
check_dist "$dist_dir" | tee "$dist_dir/kernel-release.txt"
(
    cd -- "$dist_dir"
    find . -type f ! -name SHA256SUMS ! -name SHA256SUMS.tmp -printf '%P\0' | sort -z |
        xargs -0 sha256sum -- > SHA256SUMS.tmp
    mv -- SHA256SUMS.tmp SHA256SUMS
)
printf 'Kernel build verified: %s\n' "$dist_dir"
