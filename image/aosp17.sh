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
       bash image/aosp17.sh stage AOSP_DIR KERNEL_DIST [--digitalis DIGITALIS_DIR] [--agent AGENT_DIR]
       bash image/aosp17.sh preflight AOSP_DIR [PRODUCT] [--soong] [--patches PATCH_DIR]
       bash image/aosp17.sh build AOSP_DIR [PRODUCT] [--patches PATCH_DIR]
       bash image/aosp17.sh verify IMAGE_ZIP [HOST_TARBALL]

check      Print Linux build host and filesystem resources and check tool availability.
init       Initialize and verify the pinned manifest without downloading the source projects.
sync       Initialize and sync the pinned Android 17 source tree (requires >=250 GiB free).
stage      Incrementally install the OpenWSA device tree, a kernel.sh dist directory,
           and optional Digitalis / decoupled guest agent prebuilts into AOSP_DIR while
           preserving mtimes on unchanged files for incremental cloud builds.
preflight  Run lunch and validate product/board variables, kernel cmdline, desktop/HAL
           invariants, staged copy sources, and module lists without starting a build.
           Pass --soong (or OPENWSA_PREFLIGHT_SOONG=1) on a full tree to also run
           `m nothing` for zero-compile Kati/Soong dependency verification.
build      Compile a Cuttlefish baseline (default) or openwsa_x86_64, and record the
           source manifest and SHA-256. Set OPENWSA_SKIP_HOST_PACKAGE=1 on incremental
           image rebuilds to reuse an existing cvd-host_package.tar.gz.
verify     Check the required entries in an image ZIP and (optional) Cuttlefish host tarball.

Optional flags / environment:
  --patches PATCH_DIR / OPENWSA_AOSP_PATCH_DIR
                         Apply per-project *.patch files (e.g. PATCH_DIR/frameworks/base/*.patch)
                         after verifying a clean checkout, and restore projects on exit.
  OPENWSA_AOSP_MIRROR    Fetch from a mirror of android.googlesource.com.
  OPENWSA_CCACHE=1       Enable USE_CCACHE=1 with the host ccache binary for incremental builds.
  OPENWSA_REQUIRE_DIGITALIS=1
                         Fail preflight/build if Digitalis prebuilts are not staged.
  OPENWSA_REQUIRE_AGENT=1
                         Fail preflight/build if decoupled guest agent prebuilts are not staged.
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

# Sync src_root into dst_root while preserving unchanged files (and their mtimes)
# so incremental AOSP builds do not repack boot/DLKM/super images needlessly.
sync_tree_preserving_unchanged() {
    local src_root=$1 dst_root=$2
    python3 -I - "$src_root" "$dst_root" <<'PY'
import filecmp
import os
import shutil
import stat
import sys
from pathlib import Path

src_root = Path(sys.argv[1])
dst_root = Path(sys.argv[2])
dst_root.mkdir(parents=True, exist_ok=True)

src_entries: dict[Path, Path] = {}
for root, dirs, files in os.walk(src_root):
    root_path = Path(root)
    rel_dir = root_path.relative_to(src_root)
    for d in dirs:
        src_d = root_path / d
        rel = rel_dir / d
        if src_d.is_symlink():
            src_entries[rel] = src_d
        else:
            (dst_root / rel).mkdir(parents=True, exist_ok=True)
    for f in files:
        src_f = root_path / f
        src_entries[rel_dir / f] = src_f

removed = 0
for root, dirs, files in os.walk(dst_root, topdown=False):
    root_path = Path(root)
    rel_dir = root_path.relative_to(dst_root)
    for f in files:
        rel = rel_dir / f
        if rel not in src_entries:
            (dst_root / rel).unlink()
            removed += 1
    for d in dirs:
        dst_d = root_path / d
        rel = rel_dir / d
        if dst_d.is_symlink():
            if rel not in src_entries:
                dst_d.unlink()
                removed += 1
        elif rel not in src_entries:
            try:
                dst_d.rmdir()
            except OSError:
                pass

updated = 0
preserved = 0
for rel, src_path in sorted(src_entries.items()):
    dst_path = dst_root / rel
    dst_path.parent.mkdir(parents=True, exist_ok=True)
    if src_path.is_symlink():
        target = os.readlink(src_path)
        if dst_path.is_symlink() and os.readlink(dst_path) == target:
            preserved += 1
            continue
        if dst_path.exists() or dst_path.is_symlink():
            if dst_path.is_dir() and not dst_path.is_symlink():
                shutil.rmtree(dst_path)
            else:
                dst_path.unlink()
        os.symlink(target, dst_path)
        updated += 1
        continue

    if dst_path.is_symlink() or dst_path.is_dir():
        if dst_path.is_dir() and not dst_path.is_symlink():
            shutil.rmtree(dst_path)
        else:
            dst_path.unlink()

    if dst_path.is_file():
        src_mode = stat.S_IMODE(src_path.stat().st_mode)
        dst_mode = stat.S_IMODE(dst_path.stat().st_mode)
        if src_mode == dst_mode and filecmp.cmp(src_path, dst_path, shallow=False):
            preserved += 1
            continue

    shutil.copy2(src_path, dst_path)
    updated += 1

print(f"Synced stage tree: updated={updated}, removed={removed}, preserved={preserved}")
PY
}

stage_tmp_dir=

cleanup_stage_tmp() {
    if [[ -n ${stage_tmp_dir:-} ]]; then
        rm -rf -- "$stage_tmp_dir"
        stage_tmp_dir=
    fi
}

# Copy the OpenWSA device tree, a kernel.sh dist directory, and optional
# Digitalis / decoupled guest agent prebuilts into the AOSP tree.
stage_kernel() {
    local source_dir=$1 kernel_dist=$2 digitalis_dir=${3:-} agent_dir=${4:-}
    local stage_root=$source_dir/$openwsa_device_dir
    local tmp_stage release kernel_sha256 gki_count vendor_count expected_count staged_count

    [[ -d $kernel_dist ]] || die "Kernel dist directory missing: $kernel_dist"
    [[ -f $kernel_dist/bzImage ]] || die "Kernel dist has no bzImage: $kernel_dist"
    [[ -f $kernel_dist/modules.builtin ]] || die "Kernel dist has no modules.builtin: $kernel_dist"
    check_kernel_dist "$kernel_dist"
    release=$(read_kernel_release "$kernel_dist")
    [[ -n $release ]] || die "Could not read the kernel release from $kernel_dist/bzImage"
    if [[ $release == *-dirty && ${OPENWSA_ALLOW_DIRTY_KERNEL:-0} != 1 ]]; then
        die "Refusing to stage a -dirty kernel ($release). Rebuild with image/kernel.sh or set OPENWSA_ALLOW_DIRTY_KERNEL=1."
    fi
    [[ -f $kernel_dist/kernel-release.txt && -f $kernel_dist/kernel.config ]] ||
        die "Kernel dist is missing kernel-release.txt or kernel.config: $kernel_dist"
    if [[ -n $digitalis_dir ]]; then
        [[ -f $digitalis_dir/digitalis-prebuilts.mk ]] ||
            die "Digitalis prebuilt directory is missing digitalis-prebuilts.mk: $digitalis_dir"
    fi
    if [[ -n $agent_dir ]]; then
        [[ -f $agent_dir/openwsa-agent-prebuilts.mk ]] ||
            die "Agent prebuilt directory is missing openwsa-agent-prebuilts.mk: $agent_dir"
    fi

    # Require the exact derived-device path before syncing into AOSP_DIR.
    [[ $stage_root == "$source_dir/$openwsa_device_dir" && -n $source_dir ]] ||
        die "Refusing unexpected staging path: $stage_root"

    tmp_stage=$(mktemp -d "${TMPDIR:-/tmp}/openwsa-stage.XXXXXX")
    stage_tmp_dir=$tmp_stage
    trap cleanup_stage_tmp EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM
    mkdir -p -- "$tmp_stage/kernel/vendor_dlkm"
    cp -a -- "$script_dir/device/openwsa_x86_64/." "$tmp_stage/"

    cp -- "$kernel_dist/bzImage" "$tmp_stage/kernel/kernel-6.12"
    shopt -s nullglob
    local gki_modules=("$kernel_dist"/system_dlkm/*.ko)
    local vendor_modules=("$kernel_dist"/*.ko)
    shopt -u nullglob
    [[ ${#gki_modules[@]} -gt 0 ]] || die "No GKI modules in $kernel_dist/system_dlkm"
    [[ ${#vendor_modules[@]} -gt 0 ]] || die "No virtual device modules in $kernel_dist"
    cp -- "${gki_modules[@]}" "$tmp_stage/kernel/"
    cp -- "${vendor_modules[@]}" "$tmp_stage/kernel/vendor_dlkm/"

    # A module that the kernel built in must not be staged as a loadable module.
    local builtin_names builtin_module
    builtin_names=$(awk -F/ 'NF { print $NF }' "$kernel_dist/modules.builtin" | sort -u)
    for builtin_module in "${gki_modules[@]}" "${vendor_modules[@]}"; do
        if grep -Fxq -- "$(basename -- "$builtin_module")" <<< "$builtin_names"; then
            die "$(basename -- "$builtin_module") is built into the kernel but the dist ships it as a module"
        fi
    done

    expected_count=$(find "$kernel_dist" -name '*.ko' | wc -l)
    staged_count=$(find "$tmp_stage/kernel" -name '*.ko' | wc -l)
    [[ $expected_count == "$staged_count" ]] ||
        die "Staged $staged_count modules out of $expected_count in $kernel_dist"
    gki_count=$(find "$tmp_stage/kernel" -maxdepth 1 -name '*.ko' | wc -l)
    vendor_count=$(find "$tmp_stage/kernel/vendor_dlkm" -name '*.ko' | wc -l)

    cp -- "$kernel_dist/kernel-release.txt" "$kernel_dist/kernel.config" \
        "$kernel_dist/modules.builtin" "$tmp_stage/kernel/"
    printf '%s\n' "$release" > "$tmp_stage/kernel/kernel-release"
    kernel_sha256=$(sha256sum -- "$tmp_stage/kernel/kernel-6.12" | cut -d ' ' -f 1)
    {
        printf 'release=%s\n' "$release"
        printf 'kernel_sha256=%s\n' "$kernel_sha256"
        printf 'kernel_dist=%s\n' "$(realpath -- "$kernel_dist")"
        printf 'gki_modules=%s\n' "$gki_count"
        printf 'vendor_modules=%s\n' "$vendor_count"
    } > "$tmp_stage/kernel/staged-kernel.txt"

    if [[ -n $digitalis_dir ]]; then
        mkdir -p -- "$tmp_stage/digitalis"
        cp -a -- "$digitalis_dir/." "$tmp_stage/digitalis/"
    fi
    if [[ -n $agent_dir ]]; then
        mkdir -p -- "$tmp_stage/agent"
        cp -a -- "$agent_dir/." "$tmp_stage/agent/"
    fi

    sync_tree_preserving_unchanged "$tmp_stage" "$stage_root"
    trap - EXIT INT TERM
    cleanup_stage_tmp

    printf 'Staged %s to %s\n' "$release" "$stage_root"
    printf '  kernel-6.12  %s\n' "$kernel_sha256"
    printf '  system_dlkm  %s modules\n' "$gki_count"
    printf '  vendor_dlkm  %s modules\n' "$vendor_count"
    if [[ -n $digitalis_dir ]]; then
        printf '  digitalis    %s\n' "$digitalis_dir"
    fi
    if [[ -n $agent_dir ]]; then
        printf '  agent        %s\n' "$agent_dir"
    fi
}

patched_projects=()
patched_heads=()
manifest_snapshot=
patches_record=

restore_aosp_patches() {
    local i failed=0 proj head
    for (( i=${#patched_projects[@]}-1; i>=0; i-- )); do
        proj=${patched_projects[$i]}
        head=${patched_heads[$i]}
        git -C "$proj" reset --hard -q "$head" || failed=1
        git -C "$proj" clean -fdq || failed=1
    done
    patched_projects=()
    patched_heads=()
    rm -f -- "${manifest_snapshot:-}" "${patches_record:-}"
    if [[ $failed != 0 ]]; then
        printf 'Error: Could not restore all patched AOSP projects.\n' >&2
    fi
}

apply_project_patches() {
    local rel_proj=$1 record_file=$2
    shift 2
    local patches=("$@")
    local proj_dir=$source_dir/$rel_proj
    local head p

    head=$(git -C "$proj_dir" rev-parse HEAD)
    patched_projects+=("$proj_dir")
    patched_heads+=("$head")
    git -C "$proj_dir" apply --check -- "${patches[@]}"
    git -C "$proj_dir" apply -- "${patches[@]}"
    if [[ -n $record_file ]]; then
        for p in "${patches[@]}"; do
            printf '%s  %s\n' "$(sha256sum -- "$p" | cut -d ' ' -f 1)" "${p#"$patch_dir"/}" >> "$record_file"
        done
    fi
    printf 'Applied %s patch(es) to %s\n' "${#patches[@]}" "$rel_proj"
}

apply_aosp_patches() {
    local patch_dir=$1 record_file=${2:-}
    local patch_files=() proj_patches=()
    local patch_file rel_path rel_project current_project=

    [[ -d $patch_dir ]] || die "Patch directory missing: $patch_dir"
    mapfile -t patch_files < <(find "$patch_dir" -type f -name '*.patch' | LC_ALL=C sort)
    [[ ${#patch_files[@]} -gt 0 ]] || return 0

    for patch_file in "${patch_files[@]}"; do
        rel_path=${patch_file#"$patch_dir"/}
        rel_project=$(dirname -- "$rel_path")
        [[ $rel_project != . ]] || die "Patches must live under an AOSP project subdirectory: $patch_file"
        git -C "$source_dir/$rel_project" rev-parse --git-dir >/dev/null 2>&1 ||
            die "Patch target is not a Git repository: $rel_project"
    done

    trap restore_aosp_patches EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM

    if [[ -n $record_file ]]; then
        : > "$record_file"
    fi

    for patch_file in "${patch_files[@]}"; do
        rel_path=${patch_file#"$patch_dir"/}
        rel_project=$(dirname -- "$rel_path")
        if [[ -n $current_project && $rel_project != "$current_project" ]]; then
            apply_project_patches "$current_project" "$record_file" "${proj_patches[@]}"
            proj_patches=()
        fi
        current_project=$rel_project
        proj_patches+=("$patch_file")
    done
    if [[ -n $current_project ]]; then
        apply_project_patches "$current_project" "$record_file" "${proj_patches[@]}"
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
agent_dir=
patch_dir=${OPENWSA_AOSP_PATCH_DIR:-}
preflight_soong=${OPENWSA_PREFLIGHT_SOONG:-0}
if [[ $# -ge 3 && $1 == stage ]]; then
    action=stage
    source_dir=$(realpath -m -- "$2")
    kernel_dist=$(realpath -m -- "$3")
    shift 3
    while [[ $# -gt 0 ]]; do
        case $1 in
            --digitalis)
                [[ $# -ge 2 ]] || { usage >&2; exit 2; }
                digitalis_dir=$(realpath -m -- "$2")
                shift 2
                ;;
            --agent)
                [[ $# -ge 2 ]] || { usage >&2; exit 2; }
                agent_dir=$(realpath -m -- "$2")
                shift 2
                ;;
            *)
                usage >&2
                exit 2
                ;;
        esac
    done
    product=$openwsa_product
elif [[ $# -ge 2 && ($1 == build || $1 == preflight) ]]; then
    action=$1
    source_dir=$(realpath -m -- "$2")
    shift 2
    product=$default_product
    if [[ $# -ge 1 && $1 != --* ]]; then
        product=$1
        shift
    fi
    while [[ $# -gt 0 ]]; do
        case $1 in
            --soong)
                [[ $action == preflight ]] || { usage >&2; exit 2; }
                preflight_soong=1
                shift
                ;;
            --patches)
                [[ $# -ge 2 ]] || { usage >&2; exit 2; }
                patch_dir=$2
                shift 2
                ;;
            *)
                usage >&2
                exit 2
                ;;
        esac
    done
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
if [[ -n $patch_dir ]]; then
    patch_dir=$(realpath -m -- "$patch_dir")
elif [[ -d $script_dir/patches ]]; then
    patch_dir=$script_dir/patches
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
    stage_kernel "$source_dir" "$kernel_dist" "$digitalis_dir" "$agent_dir"
    exit 0
fi

require_clean_checkout
if [[ $product == "$openwsa_product" ]]; then
    [[ -f $source_dir/$openwsa_device_dir/kernel/kernel-release ]] ||
        die "The OpenWSA kernel is not staged. Run 'bash image/aosp17.sh stage' first."
fi

if [[ $action == build ]]; then
    manifest_snapshot=$(mktemp "${TMPDIR:-/tmp}/openwsa-manifest.XXXXXX")
    trap restore_aosp_patches EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM
    repo manifest -r -o "$manifest_snapshot"
    if [[ -n $patch_dir ]]; then
        patches_record=$(mktemp "${TMPDIR:-/tmp}/openwsa-patches.XXXXXX")
    fi
fi

if [[ -n $patch_dir ]]; then
    apply_aosp_patches "$patch_dir" "$patches_record"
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
    for copy_entry in $product_copy_files; do
        copy_src=${copy_entry%%:*}
        if [[ $copy_src == device/openwsa/* || $copy_src == vendor/digitalis/* || $copy_src == vendor/openwsa/* ]]; then
            [[ -e $source_dir/$copy_src ]] ||
                die "PRODUCT_COPY_FILES references missing staged file: $copy_src"
        fi
    done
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
    if [[ -f $source_dir/$openwsa_device_dir/agent/openwsa-agent-prebuilts.mk || -f $source_dir/vendor/openwsa/agent/openwsa-agent-prebuilts.mk ]]; then
        printf 'Guest desktop agent prebuilts: present\n'
    elif [[ ${OPENWSA_REQUIRE_AGENT:-0} == 1 ]]; then
        die 'Guest desktop agent prebuilts are not staged or present under vendor/openwsa/agent (pass --agent to stage).'
    else
        printf 'Note: Guest desktop agent prebuilts not staged yet (pass --agent to stage or set OPENWSA_REQUIRE_AGENT=1 to require).\n' >&2
    fi
fi

if [[ $action == preflight ]]; then
    if [[ $preflight_soong == 1 ]]; then
        printf 'Running zero-compile Soong/Kati graph verification (m nothing)...\n'
        m nothing
    fi
    if [[ ${#patched_projects[@]} -gt 0 ]]; then
        trap - EXIT INT TERM
        restore_aosp_patches
    fi
    printf 'AOSP preflight passed for %s\n' "$lunch_target"
    exit 0
fi

dist_dir=$(mktemp -d "$source_dir/$OUT_DIR/m2-dist.XXXXXX")
export DIST_DIR=$dist_dir
mv -- "$manifest_snapshot" "$dist_dir/source-manifest.xml"
manifest_snapshot=
sha_inputs=(source-manifest.xml)
if [[ -n $patches_record ]]; then
    if [[ -s $patches_record ]]; then
        mv -- "$patches_record" "$dist_dir/applied-patches.txt"
        sha_inputs+=(applied-patches.txt)
    else
        rm -f -- "$patches_record"
    fi
    patches_record=
fi

if [[ ${OPENWSA_CCACHE:-0} == 1 ]]; then
    require_tools ccache
    export USE_CCACHE=1
    CCACHE_EXEC=$(command -v ccache)
    export CCACHE_EXEC
    printf 'Enabled ccache (%s) for incremental AOSP build.\n' "$CCACHE_EXEC"
fi

if [[ ${OPENWSA_SKIP_HOST_PACKAGE:-0} == 1 ]]; then
    # Incremental image rebuild: reuse cvd-host_package.tar.gz from a previous build.
    m dist updatepackage
else
    # droid includes dist_files, which exports the Cuttlefish host package.
    m droid dist updatepackage
fi

trap - EXIT INT TERM
if [[ ${#patched_projects[@]} -gt 0 ]]; then
    restore_aosp_patches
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
        sha256sum -- "${image_zips[0]}" "${sha_inputs[@]}" > SHA256SUMS.tmp
    else
        host_tarball=cvd-host_package.tar.gz
        verify_archives "${image_zips[0]}" "$host_tarball"
        sha256sum -- "${image_zips[0]}" "$host_tarball" "${sha_inputs[@]}" > SHA256SUMS.tmp
    fi
    mv -- SHA256SUMS.tmp SHA256SUMS
)
printf 'Cuttlefish build verified: %s\n' "$dist_dir"
