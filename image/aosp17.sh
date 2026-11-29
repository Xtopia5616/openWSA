#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
set -e -o pipefail

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source=image/lib.sh
source "$script_dir/lib.sh"

manifest_url=https://android.googlesource.com/platform/manifest
manifest_ref=refs/tags/android-17.0.0_r1
manifest_commit=5bc9a7ce1cd78dd53613bbfd0ebf506e1e4adb0f
product=aosp_cf_x86_64_only_phone
lunch_target=$product-aosp_current-userdebug

usage() {
    cat <<'EOF'
Usage: bash image/aosp17.sh {check|init|sync|build} AOSP_DIR
       bash image/aosp17.sh verify IMAGE_ZIP HOST_TARBALL

check  Print Linux build host and filesystem resources and check tool availability.
init   Initialize and verify the pinned manifest without downloading the source projects.
sync   Initialize and sync the pinned Android 17 source tree.
build  Compile the Cuttlefish baseline and record the source manifest and SHA-256.
verify Check the required entries in an image ZIP and a Cuttlefish host tarball.

Set OPENWSA_AOSP_MIRROR to fetch from a mirror of android.googlesource.com.
This build uses the prebuilt kernel in kernel/prebuilts. Build the kernel with image/kernel.sh.
EOF
}

verify_archives() {
    local image_zip=$1 host_tarball=$2 image_entries host_entries entry
    [[ -s $image_zip ]] || die "Image ZIP missing or empty: $image_zip"
    [[ -s $host_tarball ]] || die "Host tarball missing or empty: $host_tarball"

    image_entries=$(unzip -Z1 "$(realpath -- "$image_zip")") || die "Cannot list $image_zip"
    for entry in boot.img init_boot.img vendor_boot.img super.img userdata.img vbmeta.img; do
        grep -Fxq "$entry" <<< "$image_entries" || die "$image_zip is missing $entry"
    done

    host_entries=$(tar -tzf "$(realpath -- "$host_tarball")" | sed 's|^\./||') || die "Cannot list $host_tarball"
    for entry in bin/assemble_cvd bin/launch_cvd bin/unpack_bootimg bin/avbtool; do
        grep -Fxq "$entry" <<< "$host_entries" || die "$host_tarball is missing $entry"
    done
}

if [[ $# == 1 && $1 == --help ]]; then
    usage
    exit 0
fi
if [[ $# == 3 && $1 == verify ]]; then
    verify_archives "$2" "$3"
    printf 'Cuttlefish archive layout verified.\n'
    exit 0
fi
if [[ $# != 2 || ! $1 =~ ^(check|init|sync|build)$ ]]; then
    usage >&2
    exit 2
fi

action=$1
source_dir=$(realpath -m -- "$2")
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
[[ $action != check && $action != build ]] || require_tools unzip tar sha256sum
[[ $action != check ]] || exit 0

if [[ $action == init || $action == sync ]]; then
    mkdir -p -- "$source_dir"
fi
cd -- "$source_dir"

# Serialize syncs and builds against this checkout, including incremental builds.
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
    repo sync -c --no-tags -j"$(getconf _NPROCESSORS_ONLN)"
    exit 0
fi

[[ -f build/envsetup.sh ]] || die 'AOSP sources are missing. Run the sync command first.'
require_clean_checkout

export OUT_DIR=out
mkdir -p -- "$OUT_DIR"
dist_dir=$(mktemp -d "$source_dir/$OUT_DIR/m2-dist.XXXXXX")
export DIST_DIR=$dist_dir
repo manifest -r -o "$dist_dir/source-manifest.xml"

# AOSP supplies lunch, get_build_var, and m as shell functions.
# shellcheck source=/dev/null
source build/envsetup.sh
lunch "$lunch_target"
platform_sdk=$(get_build_var PLATFORM_SDK_VERSION)
target_arch=$(get_build_var TARGET_ARCH)
target_second_arch=$(get_build_var TARGET_2ND_ARCH)
[[ $platform_sdk == 37 ]] || die 'Expected Android 17 (API 37).'
[[ $target_arch == x86_64 && -z $target_second_arch ]] || die 'Expected a 64-bit-only x86 target.'
# droid includes dist_files, which exports the Cuttlefish host package.
m droid dist updatepackage

(
    cd -- "$dist_dir"
    image_zips=("$product"-img-*.zip)
    [[ ${#image_zips[@]} == 1 && -f ${image_zips[0]} ]] || die "Expected one $product-img-*.zip in $dist_dir"
    host_tarball=cvd-host_package.tar.gz
    verify_archives "${image_zips[0]}" "$host_tarball"
    sha256sum -- "${image_zips[0]}" "$host_tarball" source-manifest.xml > SHA256SUMS.tmp
    mv -- SHA256SUMS.tmp SHA256SUMS
)
printf 'Cuttlefish build verified: %s\n' "$dist_dir"
