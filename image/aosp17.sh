#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
set -e -o pipefail

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source=image/lib.sh
source "$script_dir/lib.sh"

manifest_url=https://android.googlesource.com/platform/manifest
manifest_ref=refs/tags/android-17.0.0_r1
manifest_commit=5bc9a7ce1cd78dd53613bbfd0ebf506e1e4adb0f
default_product=aosp_cf_x86_64_only_phone
openwsa_product=openwsa_x86_64
openwsa_device_dir=device/openwsa/openwsa_x86_64

usage() {
    cat <<'EOF'
Usage: bash image/aosp17.sh {check|init|sync} AOSP_DIR
       bash image/aosp17.sh stage AOSP_DIR KERNEL_DIST [--digitalis DIGITALIS_DIR]
       bash image/aosp17.sh {preflight|build} AOSP_DIR [PRODUCT]
       bash image/aosp17.sh verify IMAGE_ZIP [HOST_TARBALL]

check      Print Linux build host and filesystem resources and check tool availability.
init       Initialize and verify the pinned manifest without downloading the source projects.
sync       Initialize and sync the pinned Android 17 source tree (requires >=250 GiB free).
stage      Install the OpenWSA device tree, a kernel.sh dist directory, and optional
           Digitalis prebuilts (containing digitalis-prebuilts.mk) into AOSP_DIR.
preflight  Run lunch and validate product/board variables, kernel cmdline, desktop/HAL
           invariants, and module lists without starting a multi-hour build.
build      Compile a Cuttlefish baseline (default) or openwsa_x86_64, and record the
           source manifest and SHA-256. Set OPENWSA_SKIP_HOST_PACKAGE=1 on incremental
           image rebuilds to reuse an existing cvd-host_package.tar.gz.
verify     Check the required entries in an image ZIP and (optional) Cuttlefish host tarball.

Set OPENWSA_AOSP_MIRROR to fetch from a mirror of android.googlesource.com.
The baseline build uses the prebuilt kernel in kernel/prebuilts. The openwsa_x86_64
product uses the kernel staged by the `stage` command.
EOF
}

verify_archives() {
    local image_zip=$1 host_tarball=${2:-} image_entries host_entries entry
    [[ -s $image_zip ]] || die "Image ZIP missing or empty: $image_zip"

    image_entries=$(unzip -Z1 "$(realpath -- "$image_zip")") || die "Cannot list $image_zip"
    for entry in boot.img init_boot.img vendor_boot.img super.img userdata.img vbmeta.img; do
        grep -Fxq "$entry" <<< "$image_entries" || die "$image_zip is missing $entry"
    done

    if [[ -n $host_tarball ]]; then
        [[ -s $host_tarball ]] || die "Host tarball missing or empty: $host_tarball"
        host_entries=$(tar -tzf "$(realpath -- "$host_tarball")" | sed 's|^\./||') || die "Cannot list $host_tarball"
        for entry in bin/assemble_cvd bin/launch_cvd bin/unpack_bootimg bin/avbtool; do
            grep -Fxq "$entry" <<< "$host_entries" || die "$host_tarball is missing $entry"
        done
    fi
}

# Compare the installed kernel and kernel modules with the staged kernel. The
# module vermagic is read from every installed .ko, so modules left over from a
# Google kernel build fail even when their file names match.
verify_product_kernel() {
    local product_out=$1 staged_dir=$2 release=$3
    [[ -f $product_out/kernel ]] || die "Build did not produce $product_out/kernel"
    cmp -s -- "$product_out/kernel" "$staged_dir/kernel-6.12" ||
        die "$product_out/kernel is not the staged bzImage"
    python3 "$script_dir/verify-modules.py" "$product_out" "$staged_dir" "$release"
}

# Copy the OpenWSA device tree, a kernel.sh dist directory, and optional
# Digitalis prebuilts into the AOSP tree.
stage_kernel() {
    local source_dir=$1 kernel_dist=$2 digitalis_dir=${3:-}
    local stage_root=$source_dir/$openwsa_device_dir
    local release kernel_sha256 gki_count vendor_count expected_count staged_count

    [[ -d $kernel_dist ]] || die "Kernel dist directory missing: $kernel_dist"
    [[ -f $kernel_dist/bzImage ]] || die "Kernel dist has no bzImage: $kernel_dist"
    [[ -f $kernel_dist/modules.builtin ]] || die "Kernel dist has no modules.builtin: $kernel_dist"
    check_kernel_dist "$kernel_dist"
    release=$(read_kernel_release "$kernel_dist")
    [[ -n $release ]] || die "Could not read the kernel release from $kernel_dist/bzImage"
    if [[ $release == *-dirty && ${OPENWSA_ALLOW_DIRTY_KERNEL:-0} != 1 ]]; then
        die "Refusing to stage a -dirty kernel ($release). Rebuild with image/kernel.sh or set OPENWSA_ALLOW_DIRTY_KERNEL=1."
    fi

    # This removal is destructive, so require the exact derived-device path.
    [[ $stage_root == "$source_dir/$openwsa_device_dir" && -n $source_dir ]] ||
        die "Refusing to clean unexpected staging path: $stage_root"
    rm -rf -- "$stage_root"
    mkdir -p -- "$stage_root/kernel/vendor_dlkm"
    cp -a -- "$script_dir/device/openwsa_x86_64/." "$stage_root/"

    cp -- "$kernel_dist/bzImage" "$stage_root/kernel/kernel-6.12"
    [[ -f $kernel_dist/kernel-release.txt && -f $kernel_dist/kernel.config ]] ||
        die "Kernel dist is missing kernel-release.txt or kernel.config: $kernel_dist"
    shopt -s nullglob
    local gki_modules=("$kernel_dist"/system_dlkm/*.ko)
    local vendor_modules=("$kernel_dist"/*.ko)
    shopt -u nullglob
    [[ ${#gki_modules[@]} -gt 0 ]] || die "No GKI modules in $kernel_dist/system_dlkm"
    [[ ${#vendor_modules[@]} -gt 0 ]] || die "No virtual device modules in $kernel_dist"
    cp -- "${gki_modules[@]}" "$stage_root/kernel/"
    cp -- "${vendor_modules[@]}" "$stage_root/kernel/vendor_dlkm/"

    # A module that the kernel built in must not be staged as a loadable module.
    local builtin_names builtin_module
    builtin_names=$(awk -F/ 'NF { print $NF }' "$kernel_dist/modules.builtin" | sort -u)
    for builtin_module in "${gki_modules[@]}" "${vendor_modules[@]}"; do
        if grep -Fxq -- "$(basename -- "$builtin_module")" <<< "$builtin_names"; then
            die "$(basename -- "$builtin_module") is built into the kernel but the dist ships it as a module"
        fi
    done

    expected_count=$(find "$kernel_dist" -name '*.ko' | wc -l)
    staged_count=$(find "$stage_root/kernel" -name '*.ko' | wc -l)
    [[ $expected_count == "$staged_count" ]] ||
        die "Staged $staged_count modules out of $expected_count in $kernel_dist"
    gki_count=$(find "$stage_root/kernel" -maxdepth 1 -name '*.ko' | wc -l)
    vendor_count=$(find "$stage_root/kernel/vendor_dlkm" -name '*.ko' | wc -l)

    cp -- "$kernel_dist/kernel-release.txt" "$kernel_dist/kernel.config" \
        "$kernel_dist/modules.builtin" "$stage_root/kernel/"
    printf '%s\n' "$release" > "$stage_root/kernel/kernel-release"
    kernel_sha256=$(sha256sum -- "$stage_root/kernel/kernel-6.12" | cut -d ' ' -f 1)
    {
        printf 'release=%s\n' "$release"
        printf 'kernel_sha256=%s\n' "$kernel_sha256"
        printf 'kernel_dist=%s\n' "$(realpath -- "$kernel_dist")"
        printf 'gki_modules=%s\n' "$gki_count"
        printf 'vendor_modules=%s\n' "$vendor_count"
    } > "$stage_root/kernel/staged-kernel.txt"

    printf 'Staged %s to %s\n' "$release" "$stage_root"
    printf '  kernel-6.12  %s\n' "$kernel_sha256"
    printf '  system_dlkm  %s modules\n' "$gki_count"
    printf '  vendor_dlkm  %s modules\n' "$vendor_count"

    if [[ -n $digitalis_dir ]]; then
        [[ -f $digitalis_dir/digitalis-prebuilts.mk ]] ||
            die "Digitalis prebuilt directory is missing digitalis-prebuilts.mk: $digitalis_dir"
        mkdir -p -- "$stage_root/digitalis"
        cp -a -- "$digitalis_dir/." "$stage_root/digitalis/"
        printf '  digitalis    %s\n' "$digitalis_dir"
    fi
}

if [[ $# == 1 && $1 == --help ]]; then
    usage
    exit 0
fi
if [[ ($# == 2 || $# == 3) && $1 == verify ]]; then
    verify_archives "$2" "${3:-}"
    printf 'Cuttlefish archive layout verified.\n'
    exit 0
fi
digitalis_dir=
if [[ ($# == 3 || $# == 5) && $1 == stage ]]; then
    action=stage
    source_dir=$(realpath -m -- "$2")
    kernel_dist=$(realpath -m -- "$3")
    if [[ $# == 5 ]]; then
        [[ $4 == --digitalis ]] || { usage >&2; exit 2; }
        digitalis_dir=$(realpath -m -- "$5")
    fi
    product=$openwsa_product
elif [[ $# -ge 2 && $# -le 3 && ($1 == build || $1 == preflight) ]]; then
    action=$1
    source_dir=$(realpath -m -- "$2")
    product=${3:-$default_product}
    kernel_dist=
elif [[ $# == 2 && $1 =~ ^(check|init|sync)$ ]]; then
    action=$1
    source_dir=$(realpath -m -- "$2")
    product=$default_product
    kernel_dist=
else
    usage >&2
    exit 2
fi
[[ $product =~ ^[a-z0-9_]+$ ]] || die "Invalid product name: $product"
lunch_target=$product-aosp_current-userdebug

require_linux_x86_64
[[ $source_dir != *[[:space:]]* ]] || die 'AOSP requires a source path without whitespace.'

if [[ $action == check ]]; then
    printf 'Build target: %s (%s)\n' "$lunch_target" "$manifest_ref"
    printf 'Source path: %s\n' "$source_dir"
    print_host_resources "$source_dir"
    printf 'AOSP build host guidance: 64 GB RAM and 400 GB free disk. On WSL, also check the Windows drive backing the VHDX.\n'
fi

require_native_filesystem "$source_dir"
require_tools git repo python3 flock
[[ $action != check && $action != build && $action != stage ]] || require_tools unzip tar sha256sum cmp find
[[ $action != check ]] || exit 0

if [[ $action == init || $action == sync ]]; then
    mkdir -p -- "$source_dir"
fi
cd -- "$source_dir"

# Serialize syncs, staging and builds against this checkout, including incremental builds.
exec 9>.openwsa-aosp17.lock
flock -n 9 || die "A sync or build already holds the lock in $source_dir"
apply_aosp_mirror

if [[ ($action == init || $action == sync) && ! -e .repo/manifest.xml ]]; then
    if [[ -d .repo/manifests.git ]]; then
        manifest_remote=$(git --git-dir=.repo/manifests.git config --get remote.origin.url || true)
        [[ -z $manifest_remote || $manifest_remote == "$manifest_url" ]] || die 'An incomplete Repo checkout uses a different manifest URL.'
    fi
    # Shallow clones keep every checked-out object local. A partial clone fetches blobs lazily
    # during checkout and the build, which stalls on an unreliable network.
    repo init --depth=1 --manifest-depth=1 -u "$manifest_url" -b "$manifest_ref"
fi
[[ -e .repo/manifest.xml ]] || die 'Run the sync command first.'
actual_commit=$(git -C .repo/manifests rev-parse HEAD)
[[ $actual_commit == "$manifest_commit" ]] || die "Manifest is $actual_commit. Expected $manifest_commit ($manifest_ref). Use a dedicated checkout."
local_manifests=(.repo/local_manifests/*.xml)
[[ ! -e ${local_manifests[0]} && ! -e .repo/local_manifest.xml ]] || die 'Use a checkout without local manifests for the Cuttlefish baseline.'

if [[ $action == init ]]; then
    printf 'Verified AOSP manifest %s (%s) in %s\n' "$manifest_ref" "$manifest_commit" "$source_dir"
    exit 0
fi
if [[ $action == sync ]]; then
    if [[ $(git --git-dir=.repo/manifests.git config --get repo.partialclone || true) == true ]]; then
        die 'This checkout was initialized as a partial clone. Use a new directory.'
    fi
    require_min_free_gib "$source_dir" 250
    repo sync -c --no-tags -j"$(getconf _NPROCESSORS_ONLN)"
    exit 0
fi

[[ -f build/envsetup.sh ]] || die 'AOSP sources are missing. Run the sync command first.'

if [[ $action == stage ]]; then
    stage_kernel "$source_dir" "$kernel_dist" "$digitalis_dir"
    exit 0
fi

require_clean_checkout
if [[ $product == "$openwsa_product" ]]; then
    [[ -f $source_dir/$openwsa_device_dir/kernel/kernel-release ]] ||
        die "The OpenWSA kernel is not staged. Run 'bash image/aosp17.sh stage' first."
fi

export OUT_DIR=out
mkdir -p -- "$OUT_DIR"

# AOSP supplies lunch, get_build_var, and m as shell functions.
# shellcheck source=/dev/null
source build/envsetup.sh
lunch "$lunch_target"
platform_sdk=$(get_build_var PLATFORM_SDK_VERSION)
target_arch=$(get_build_var TARGET_ARCH)
target_second_arch=$(get_build_var TARGET_2ND_ARCH)
target_product=$(get_build_var TARGET_PRODUCT)
target_device=$(get_build_var TARGET_DEVICE)
[[ $platform_sdk == 37 ]] || die 'Expected Android 17 (API 37).'
[[ $target_arch == x86_64 && -z $target_second_arch ]] || die 'Expected a 64-bit-only x86 target.'
[[ $target_product == "$product" ]] || die "Lunch selected $target_product, expected $product."
if [[ $product == "$openwsa_product" ]]; then
    [[ $target_device == "$openwsa_product" ]] || die "Unexpected TARGET_DEVICE: $target_device"
    board_cmdline=$(get_build_var BOARD_KERNEL_CMDLINE)
    for arg in intel_pstate=disable cpuidle.off=1 cpufreq.default_governor=performance; do
        grep -Fq -- "$arg" <<< "$board_cmdline" ||
            die "BOARD_KERNEL_CMDLINE is missing $arg (ADR-0011)"
    done
    ramdisk_modules=$(get_build_var BOARD_VENDOR_RAMDISK_KERNEL_MODULES)
    if grep -Eq '(^|[[:space:]])[^[:space:]]*/dummy-cpufreq\.ko($|[[:space:]])' <<< "$ramdisk_modules"; then
        die 'BOARD_VENDOR_RAMDISK_KERNEL_MODULES must not include dummy-cpufreq.ko (ADR-0011).'
    fi
    product_characteristics=$(get_build_var PRODUCT_CHARACTERISTICS)
    grep -Fq -- 'desktop' <<< "$product_characteristics" ||
        die "PRODUCT_CHARACTERISTICS must include desktop, got: $product_characteristics (ADR-0018)"
    product_copy_files=$(get_build_var PRODUCT_COPY_FILES)
    grep -Fq -- 'android.software.freeform_window_management.xml' <<< "$product_copy_files" ||
        die 'PRODUCT_COPY_FILES is missing android.software.freeform_window_management.xml (ADR-0018).'
    product_packages=$(get_build_var PRODUCT_PACKAGES)
    grep -Eq '(^|[[:space:]])com\.android\.hardware\.sensors($|[[:space:]])' <<< "$product_packages" ||
        die 'PRODUCT_PACKAGES is missing com.android.hardware.sensors (ADR-0018).'
    for forbidden_pkg in android.hardware.sensors@2.1-impl.cuttlefish com.google.cf.rild com.google.cf.nfc Dialer CarrierConfig EmergencyInfo com.android.hardware.uwb com.android.hardware.threadnetwork; do
        if grep -Eq "(^|[[:space:]])${forbidden_pkg//./\\.}(\$|[[:space:]])" <<< "$product_packages"; then
            die "PRODUCT_PACKAGES must not include $forbidden_pkg (ADR-0018)."
        fi
    done
    vendor_props=$(get_build_var PRODUCT_VENDOR_PROPERTIES)
    for prop in ro.vendor.disable_rename_eth0=true ro.vendor.virtwifi.port=eth0; do
        grep -Fq -- "$prop" <<< "$vendor_props" ||
            die "PRODUCT_VENDOR_PROPERTIES is missing $prop (ADR-0018)."
    done
    if [[ -f $source_dir/$openwsa_device_dir/digitalis/digitalis-prebuilts.mk || -f $source_dir/vendor/digitalis/prebuilts/digitalis-prebuilts.mk ]]; then
        all_props=$(printf '%s %s %s' \
            "$(get_build_var PRODUCT_SYSTEM_PROPERTIES)" \
            "$(get_build_var PRODUCT_PROPERTY_OVERRIDES)" \
            "$(get_build_var PRODUCT_PRODUCT_PROPERTIES)")
        grep -Fq -- 'ro.dalvik.vm.native.bridge=libberberis_arm64.so' <<< "$all_props" ||
            die 'Digitalis prebuilts are present but ro.dalvik.vm.native.bridge=libberberis_arm64.so is not set (ADR-0004).'
    elif [[ ${OPENWSA_REQUIRE_DIGITALIS:-0} == 1 ]]; then
        die 'Digitalis prebuilts are not staged or present under vendor/digitalis/prebuilts (ADR-0004).'
    else
        printf 'Warning: Digitalis prebuilts not staged yet; continuing without NativeBridge binary bundle (set OPENWSA_REQUIRE_DIGITALIS=1 to require).\n' >&2
    fi
fi

if [[ $action == preflight ]]; then
    printf 'AOSP preflight passed for %s\n' "$lunch_target"
    exit 0
fi

dist_dir=$(mktemp -d "$source_dir/$OUT_DIR/m2-dist.XXXXXX")
export DIST_DIR=$dist_dir
repo manifest -r -o "$dist_dir/source-manifest.xml"

if [[ ${OPENWSA_SKIP_HOST_PACKAGE:-0} == 1 ]]; then
    # Incremental image rebuild: reuse cvd-host_package.tar.gz from a previous build.
    m dist updatepackage
else
    # droid includes dist_files, which exports the Cuttlefish host package.
    m droid dist updatepackage
fi

if [[ $product == "$openwsa_product" ]]; then
    release=$(cat -- "$source_dir/$openwsa_device_dir/kernel/kernel-release")
    verify_product_kernel "$OUT_DIR/target/product/$product" "$source_dir/$openwsa_device_dir/kernel" "$release"
fi

(
    cd -- "$dist_dir"
    image_zips=("$product"-img-*.zip)
    [[ ${#image_zips[@]} == 1 && -f ${image_zips[0]} ]] || die "Expected one $product-img-*.zip in $dist_dir"
    if [[ ${OPENWSA_SKIP_HOST_PACKAGE:-0} == 1 ]]; then
        verify_archives "${image_zips[0]}"
        sha256sum -- "${image_zips[0]}" source-manifest.xml > SHA256SUMS.tmp
    else
        host_tarball=cvd-host_package.tar.gz
        verify_archives "${image_zips[0]}" "$host_tarball"
        sha256sum -- "${image_zips[0]}" "$host_tarball" source-manifest.xml > SHA256SUMS.tmp
    fi
    mv -- SHA256SUMS.tmp SHA256SUMS
)
printf 'Cuttlefish build verified: %s\n' "$dist_dir"
