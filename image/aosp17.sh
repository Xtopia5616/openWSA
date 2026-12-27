#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
set -e -o pipefail

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source=image/lib.sh
source "$script_dir/lib.sh"

manifest_url=https://android.googlesource.com/platform/manifest
manifest_ref=refs/tags/android-17.0.0_r2
manifest_commit=8946a827cad2f74782fc4aa96ce9196e56a40d15
default_product=aosp_cf_x86_64_only_phone
openwsa_product=openwsa_x86_64
openwsa_device_dir=device/openwsa/openwsa_x86_64

# Digitalis source integration (ADR-0004). Upstream AOSP Berberis carries only a
# RISC-V backend; Digitalis for android17 adds the ARM64 one. The prebuilt bundle
# cannot be used on Android 17 because its product makefile copies guest ELF
# libraries through PRODUCT_COPY_FILES, which fsgen rejects ("outside of the
# source root"), so the translator is built from source instead. Both revisions
# are pinned to the commit the upstream prebuilt bundle was stamped from
# (MANIFEST.txt: manifest-sha 9cd17507, binary_translation-sha 5d66dd11).
# Repo joins <remote fetch> with <project name>, so split the GitHub URL the way
# the upstream manifest does: organisation in fetch, repository in name.
digitalis_bt_fetch=https://github.com/DigitalisX64
digitalis_bt_name=platform_frameworks_libs_binary_translation
digitalis_bt_branch=android17
digitalis_bt_commit=5d66dd11e23f7822c13ef7f8f50b64d01bdcaf5d
digitalis_overlay_name=openwsa-digitalis.xml

usage() {
    cat <<'EOF'
Usage: bash image/aosp17.sh {check|init|sync} AOSP_DIR
       bash image/aosp17.sh stage AOSP_DIR KERNEL_DIST [--digitalis DIGITALIS_DIR] [--agent AGENT_DIR]
                                                       [--microg MICROG_DIR | --no-microg]
       bash image/aosp17.sh preflight AOSP_DIR [PRODUCT] [--soong] [--patches PATCH_DIR] [--variant V]
       bash image/aosp17.sh build AOSP_DIR [PRODUCT] [--patches PATCH_DIR] [--variant V]
       bash image/aosp17.sh verify IMAGE_ZIP [HOST_TARBALL]

check      Print Linux build host and filesystem resources and check tool availability.
init       Initialize and verify the pinned manifest without downloading the source projects.
sync       Initialize and sync the pinned Android 17 source tree (requires >=250 GiB free).
stage      Incrementally install the OpenWSA device tree, a kernel.sh dist directory,
           and optional Digitalis / decoupled guest agent prebuilts into AOSP_DIR while
           preserving mtimes on unchanged files for incremental cloud builds.
preflight  Run lunch and validate product/board variables, kernel cmdline, desktop/HAL
           invariants, staged copy sources, and module lists without starting a build.
           Pass --soong (or OPENWSA_PREFLIGHT_SOONG=1) on a full tree to run the
           full-tree verification: `m nothing` for the Kati/Soong dependency graph,
           then the fail-fast compiles that otherwise fail near the end of a
           multi-hour build — `m system_ext_sepolicy.cil` (neverallow rules, e.g.
           video_device), `m services` (microG's presigned APKs and the
           signature-spoofing patch) and `m se_freeze_test` (new public policy
           attributes against the frozen vendor API). Pass --no-failfast (or
           OPENWSA_PREFLIGHT_FAILFAST=0) to keep --soong zero-compile.
build      Compile a Cuttlefish baseline (default) or openwsa_x86_64, and record the
           source manifest and SHA-256. Zero-byte build artifacts left by an
           interrupted run are removed first. Set OPENWSA_SKIP_HOST_PACKAGE=1 on
           incremental image rebuilds to reuse an existing cvd-host_package.tar.gz.
verify     Check the required entries in an image ZIP and (optional) Cuttlefish host tarball.

Optional flags / environment:
  --variant user|userdebug|eng / OPENWSA_BUILD_VARIANT
                         Lunch target variant (default userdebug). A release build uses
                         `--variant user`; it shares out/ with userdebug, so it re-plans
                         and recompiles the variant-dependent modules.
  --patches PATCH_DIR / OPENWSA_AOSP_PATCH_DIR
                         Apply per-project *.patch files (e.g. PATCH_DIR/frameworks/base/*.patch)
                         after verifying a clean checkout, and restore projects on exit.
  OPENWSA_AOSP_MIRROR    Fetch from a mirror of android.googlesource.com.
  OPENWSA_CCACHE=1       Enable USE_CCACHE=1 with the host ccache binary for incremental builds.
  OPENWSA_BUILD_JOBS=N   Cap ninja parallelism with `m -jN` for the build. 16-core / 64 GB hosts
                         need 4-6: every r8 job reserves 4 GB and 8 jobs OOM the machine.
  OPENWSA_REPO_JOBS=N    Parallel fetches for sync (default 4). android.googlesource.com
                         answers aggressive values with HTTP 429, which fails a sync
                         after most of the tree is already on disk.
  OPENWSA_REQUIRE_DIGITALIS=1
                         Fail preflight/build if Digitalis prebuilts are not staged.
  OPENWSA_REQUIRE_AGENT=1
                         Fail preflight/build if decoupled guest agent prebuilts are not staged.
  --microg MICROG_DIR / OPENWSA_MICROG_CACHE
                         Where `stage` keeps the pinned microG APKs (default
                         ~/.cache/openwsa/microg). Missing or unverified files are downloaded
                         from the GitHub release named in image/microg/microg.lock.json and
                         checked against a SHA-256 and the microG signing certificate.
  --no-microg / OPENWSA_MICROG=0
                         Leave microG out of the image (ADR-0016). By default `stage` includes
                         it, and preflight/build apply the signature-spoofing patch from
                         image/microg/patches to frameworks/base.
  OPENWSA_REQUIRE_MICROG=1
                         Fail preflight/build if microG is not staged.
  OPENWSA_DIGITALIS_SOURCE=1
                         Integrate Digitalis from source (ADR-0004): sync swaps
                         frameworks/libs/binary_translation for the Digitalis android17
                         fork through a Repo local manifest. Commit this choice before
                         syncing; it cannot be mixed into a tree synced without it.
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

# Write the Repo local manifest that swaps frameworks/libs/binary_translation for
# the Digitalis fork (OPENWSA_DIGITALIS_SOURCE=1). `repo sync` reads local
# manifests on its next run, so the file is only rewritten when its content
# changes and data_manifest_drift can stay quiet on repeat runs.
write_digitalis_overlay() {
    local manifest_dir=$1 target="$1/$digitalis_overlay_name" desired
    mkdir -p -- "$manifest_dir"
    desired=$(
        cat <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!-- Generated by image/aosp17.sh (OPENWSA_DIGITALIS_SOURCE=1). Do not edit. -->
<!-- ADR-0004: Digitalis replaces AOSP's RISC-V-only Berberis with an ARM64 backend. -->
<manifest>
  <remote name="digitalis"
          fetch="$digitalis_bt_fetch"
          revision="$digitalis_bt_branch" />
  <remove-project name="platform/frameworks/libs/binary_translation" />
  <project path="frameworks/libs/binary_translation"
           name="$digitalis_bt_name"
           remote="digitalis"
           revision="$digitalis_bt_commit" />
</manifest>
EOF
    )
    if [[ -f $target ]] && [[ $(cat -- "$target") == "$desired" ]]; then
        printf 'Digitalis overlay already current: %s\n' "$target"
        return 0
    fi
    printf '%s\n' "$desired" >"$target"
    printf 'Wrote Digitalis overlay: %s\n' "$target"
}

# Remove a previously written overlay so a tree can return to stock Berberis.
clear_digitalis_overlay() {
    local target=$1/$digitalis_overlay_name
    [[ -e $target ]] || return 0
    rm -f -- "$target"
    printf 'Removed Digitalis overlay: %s\n' "$target"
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
prebuilt_tmp_dirs=()

cleanup_stage_tmp() {
    local dir
    if [[ -n ${stage_tmp_dir:-} ]]; then
        rm -rf -- "$stage_tmp_dir"
        stage_tmp_dir=
    fi
    for dir in "${prebuilt_tmp_dirs[@]}"; do
        rm -rf -- "$dir"
    done
    prebuilt_tmp_dirs=()
}

# Accept a directory that already holds the prebuilt project, or the tarball
# the upstream project publishes. The tarball unpacks to a single top-level
# directory (digitalis-prebuilts/, ...), so the directory holding the marker
# file is located rather than assumed. Extracted trees are registered for
# removal by cleanup_stage_tmp.
#
# Sets $resolved_bundle rather than printing to stdout: the result has to
# reach the caller's shell, and an extracted tree registered from inside a
# command substitution would never be visible to cleanup_stage_tmp.
resolved_bundle=
resolve_prebuilt_bundle() {
    local bundle=$1 marker=$2 extract_dir found
    resolved_bundle=
    if [[ -d $bundle ]]; then
        resolved_bundle=$bundle
        return 0
    fi
    [[ -f $bundle ]] || {
        printf 'Prebuilt bundle not found: %s\n' "$bundle" >&2
        return 1
    }
    case $bundle in
    *.tar.gz | *.tgz) ;;
    *)
        printf 'Prebuilt bundle must be a directory or a .tar.gz: %s\n' "$bundle" >&2
        return 1
        ;;
    esac
    extract_dir=$(mktemp -d "${TMPDIR:-/tmp}/openwsa-prebuilt.XXXXXX")
    prebuilt_tmp_dirs+=("$extract_dir")
    if ! tar -xzf "$bundle" -C "$extract_dir"; then
        printf 'Could not extract prebuilt bundle: %s\n' "$bundle" >&2
        return 1
    fi
    found=$(find "$extract_dir" -name "$marker" -print -quit)
    if [[ -z $found ]]; then
        printf '%s not found inside %s\n' "$marker" "$bundle" >&2
        return 1
    fi
    resolved_bundle=$(dirname -- "$found")
    return 0
}

# Copy the OpenWSA device tree, a kernel.sh dist directory, and optional
# Digitalis / decoupled guest agent prebuilts into the AOSP tree.
stage_kernel() {
    local source_dir=$1 kernel_dist=$2 digitalis_dir=${3:-} agent_dir=${4:-} microg_dir=${5:-}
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
        resolve_prebuilt_bundle "$digitalis_dir" digitalis-prebuilts.mk || exit 1
        digitalis_dir=$resolved_bundle
        [[ -f $digitalis_dir/digitalis-prebuilts.mk ]] ||
            die "Digitalis prebuilt directory is missing digitalis-prebuilts.mk: $digitalis_dir"
    fi
    if [[ -n $agent_dir ]]; then
        resolve_prebuilt_bundle "$agent_dir" openwsa-agent-prebuilts.mk || exit 1
        agent_dir=$resolved_bundle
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

    # 客机视频解码组件（ADR-0023）。它不进设备树的脚本/属性，而是一个普通的
    # Soong 模块：模块名由 image/patches/frameworks/av 的补丁加进 media.swcodec
    # APEX 的运行时依赖，所以源码必须和产品一起落进 AOSP 树。
    [[ -f $script_dir/../guest/codec2/Android.bp ]] ||
        die "guest/codec2/Android.bp is missing; the Codec2 component would not be built."
    cp -a -- "$script_dir/../guest/codec2" "$tmp_stage/codec2"

    # 共享目录 FUSE 守护进程（ADR-0013 方案 B1）：挂载 /mnt/openwsa 与 /data/media/0/OpenWSA。
    [[ -f $script_dir/../guest/sharefs/Android.bp ]] ||
        die "guest/sharefs/Android.bp is missing; openwsa_sharefs would not be built."
    cp -a -- "$script_dir/../guest/sharefs" "$tmp_stage/sharefs"

    # The camera DAC rule is not copied into the image: it is appended to Cuttlefish's
    # shared/config/ueventd.rc by image/patches/device/google/cuttlefish, so the one file
    # the vendor image already installs carries it. A second PRODUCT_COPY_FILES rule for
    # vendor/etc/ueventd.rc would give that path two rules and fail the Soong graph, and
    # a copy addressed to /odm never reached the image at all (batch 8 acceptance).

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
    # microG (ADR-0016). A tree staged without it loses the microg/ directory, because the
    # sync below removes everything the new stage does not contain.
    if [[ -n $microg_dir ]]; then
        require_tools python3
        python3 -I "$script_dir/microg/fetch.py" "$microg_dir" ||
            die "Could not fetch and verify the pinned microG release into $microg_dir"
        mkdir -p -- "$tmp_stage/microg"
        cp -a -- "$script_dir/microg/integration/." "$tmp_stage/microg/"
        cp -a -- "$script_dir/microg/patches" "$tmp_stage/microg/patches"
        cp -- "$microg_dir/GmsCore.apk" "$microg_dir/FakeStore.apk" "$tmp_stage/microg/"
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
    if [[ -n $microg_dir ]]; then
        printf '  microg       %s\n' "$microg_dir"
    else
        printf '  microg       not staged\n'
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

# Apply every *.patch under one directory; the first path component(s) name the AOSP project.
# Called by apply_aosp_patches, which owns the traps and the record file.
apply_patch_dir() {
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

# apply_aosp_patches RECORD_FILE DIR...
# A failed `git apply --check` stops here, in preflight, before any compile starts: the
# error names the patch and the hunk that no longer matches the source tree.
apply_aosp_patches() {
    local record_file=$1 dir
    shift

    trap restore_aosp_patches EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM

    if [[ -n $record_file ]]; then
        : > "$record_file"
    fi
    for dir in "$@"; do
        apply_patch_dir "$dir" "$record_file"
    done
}

# Remove static ro.dalvik.vm.native.bridge / ro.enable.native.bridge.exec definitions from
# system/build.prop so openwsa.rc can set them once at early-init from bootconfig
# (androidboot.openwsa.native_bridge=berberis|libndk|off, ADR-0004). Registered in
# patched_projects so restore_aosp_patches resets the checkout cleanly on exit.
decouple_native_bridge_props() {
    local rel_proj target head changed
    for rel_proj in build/make frameworks/libs/binary_translation; do
        local proj_dir=$source_dir/$rel_proj
        [[ -d $proj_dir ]] || continue
        if [[ $rel_proj == build/make ]]; then
            target=$proj_dir/target/product/runtime_libart.mk
        else
            target=$proj_dir/enable_arm64_to_x86_64.mk
        fi
        [[ -f $target ]] || continue
        if ! grep -Eq 'ro\.dalvik\.vm\.native\.bridge|ro\.enable\.native\.bridge\.exec' "$target"; then
            continue
        fi
        local already=0 p
        for p in "${patched_projects[@]}"; do
            if [[ $p == "$proj_dir" ]]; then
                already=1
                break
            fi
        done
        if [[ $already == 0 ]]; then
            head=$(git -C "$proj_dir" rev-parse HEAD)
            patched_projects+=("$proj_dir")
            patched_heads+=("$head")
        fi
        changed=$(python3 - "$target" <<'PY'
import pathlib, re, sys
p = pathlib.Path(sys.argv[1])
lines = p.read_text(encoding="utf-8").splitlines(keepends=True)
out = []
removed = 0
for line in lines:
    if re.search(r'\bro\.dalvik\.vm\.native\.bridge\b|\bro\.enable\.native\.bridge\.exec\b', line) and not line.lstrip().startswith('#'):
        removed += 1
        continue
    out.append(line)
if removed:
    p.write_text("".join(out), encoding="utf-8")
print(removed)
PY
)
        if [[ $changed != 0 ]]; then
            printf 'Decoupled %s static native-bridge prop line(s) in %s\n' "$changed" "${target#"$source_dir"/}"
            if [[ -n ${patches_record:-} ]]; then
                printf 'decouple-native-bridge  %s\n' "${target#"$source_dir"/}" >> "$patches_record"
            fi
        fi
    done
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
microg_dir=
patch_dir=${OPENWSA_AOSP_PATCH_DIR:-}
build_variant=${OPENWSA_BUILD_VARIANT:-userdebug}
preflight_soong=${OPENWSA_PREFLIGHT_SOONG:-0}
preflight_failfast=${OPENWSA_PREFLIGHT_FAILFAST:-}
microg_enabled=${OPENWSA_MICROG:-1}
[[ $microg_enabled == 0 || $microg_enabled == 1 ]] || die "OPENWSA_MICROG must be 0 or 1, got: $microg_enabled"
if [[ $# -ge 3 && $1 == stage ]]; then
    action=stage
    source_dir=$(realpath -m -- "$2")
    kernel_dist=$(realpath -m -- "$3")
    shift 3
    if [[ $microg_enabled == 1 ]]; then
        microg_dir=${OPENWSA_MICROG_CACHE:-${HOME:?HOME is not set}/.cache/openwsa/microg}
    fi
    while [[ $# -gt 0 ]]; do
        case $1 in
            --microg)
                [[ $# -ge 2 ]] || { usage >&2; exit 2; }
                microg_dir=$(realpath -m -- "$2")
                shift 2
                ;;
            --no-microg)
                microg_dir=
                shift
                ;;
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
            --failfast)
                [[ $action == preflight ]] || { usage >&2; exit 2; }
                preflight_failfast=1
                shift
                ;;
            --no-failfast)
                [[ $action == preflight ]] || { usage >&2; exit 2; }
                preflight_failfast=0
                shift
                ;;
            --patches)
                [[ $# -ge 2 ]] || { usage >&2; exit 2; }
                patch_dir=$2
                shift 2
                ;;
            --variant)
                [[ $# -ge 2 ]] || { usage >&2; exit 2; }
                build_variant=$2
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
# `--soong` asks for the full-tree verification, and that includes the two compiles
# that otherwise fail hours into the build. Keep the cheap preflight cheap: without
# --soong neither flag is set and nothing compiles. OPENWSA_PREFLIGHT_FAILFAST=0 or
# --no-failfast opts out on a tree that is known to break both targets.
if [[ -z $preflight_failfast ]]; then
    preflight_failfast=$preflight_soong
fi
[[ $product =~ ^[a-z0-9_]+$ ]] || die "Invalid product name: $product"
[[ $build_variant =~ ^(user|userdebug|eng)$ ]] ||
    die "Invalid build variant: $build_variant (want user, userdebug or eng)"
lunch_target=$product-aosp_current-$build_variant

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

# The Cuttlefish baseline requires a stock checkout, so a local manifest is
# refused unless it is the one this script wrote for Digitalis (ADR-0004).
# The overlay file is itself the record of the choice, so later stage/preflight/
# build runs pick it up without repeating the environment variable.
digitalis_source=${OPENWSA_DIGITALIS_SOURCE:-0}
if [[ $digitalis_source == 1 ]]; then
    write_digitalis_overlay .repo/local_manifests
elif [[ $digitalis_source != 0 ]]; then
    die "OPENWSA_DIGITALIS_SOURCE must be 0 or 1, got: $digitalis_source"
elif [[ $action != sync && -f .repo/local_manifests/$digitalis_overlay_name ]]; then
    digitalis_source=1
fi
for local_manifest in .repo/local_manifests/*.xml .repo/local_manifest.xml; do
    [[ -e $local_manifest ]] || continue
    [[ $digitalis_source == 1 && $local_manifest == .repo/local_manifests/$digitalis_overlay_name ]] && continue
    die "Use a checkout without local manifests for the Cuttlefish baseline (found $local_manifest)."
done

if [[ $action == init ]]; then
    printf 'Verified AOSP manifest %s (%s) in %s\n' "$manifest_ref" "$manifest_commit" "$source_dir"
    exit 0
fi
if [[ $action == sync ]]; then
    if [[ $(git --git-dir=.repo/manifests.git config --get repo.partialclone || true) == true ]]; then
        die 'This checkout was initialized as a partial clone. Use a new directory.'
    fi
    require_min_free_gib "$source_dir" 250
    # android.googlesource.com answers many concurrent fetches with HTTP 429 /
    # RESOURCE_EXHAUSTED. That fails a sync only after most of the tree is already
    # on disk, so keep the default modest; per-project fetching means a low job
    # count mostly affects how long a sync takes, not how much it downloads.
    sync_jobs=${OPENWSA_REPO_JOBS:-4}
    [[ $sync_jobs =~ ^[0-9]+$ ]] || die "OPENWSA_REPO_JOBS must be a number, got: $sync_jobs"
    if [[ $digitalis_source == 1 ]]; then
        printf 'Syncing with the Digitalis ARM64 binary_translation fork (ADR-0004).\n'
        # The project changes remotes (android.googlesource.com -> the Digitalis
        # fork), and Repo refuses to rewrite an existing work tree without
        # --force-sync. It carries no local work: build/preflight require a clean
        # checkout and any patch stack is applied on top, not committed.
        repo sync -c --no-tags -j"$sync_jobs" --force-sync frameworks/libs/binary_translation
        repo sync -c --no-tags -j"$sync_jobs"
    else
        repo sync -c --no-tags -j"$sync_jobs"
    fi
    if [[ $digitalis_source == 1 ]]; then
        # A sync that silently kept stock Berberis would produce an image with no
        # ARM64 backend at all, so verify the swap landed.
        bt_commit=$(git -C frameworks/libs/binary_translation rev-parse HEAD 2>/dev/null || true)
        [[ $bt_commit == "$digitalis_bt_commit" ]] ||
            die "frameworks/libs/binary_translation is at '${bt_commit}', expected Digitalis $digitalis_bt_commit (ADR-0004)."
        printf 'Digitalis binary_translation verified at %s\n' "$bt_commit"
    fi
    exit 0
fi

[[ -f build/envsetup.sh ]] || die 'AOSP sources are missing. Run the sync command first.'

if [[ $action == stage ]]; then
    stage_kernel "$source_dir" "$kernel_dist" "$digitalis_dir" "$agent_dir" "$microg_dir"
    exit 0
fi

require_clean_checkout
if [[ $product == "$openwsa_product" ]]; then
    [[ -f $source_dir/$openwsa_device_dir/kernel/kernel-release ]] ||
        die "The OpenWSA kernel is not staged. Run 'bash image/aosp17.sh stage' first."
fi

# Patch directories: the one the caller named (or image/patches), plus the microG
# signature-spoofing patch that `stage` copied into the device tree. The baseline product has no
# device tree, so it never gets microG.
patch_dirs=()
[[ -z $patch_dir ]] || patch_dirs+=("$patch_dir")
microg_staged=0
if [[ $product == "$openwsa_product" && -f $source_dir/$openwsa_device_dir/microg/microg-prebuilts.mk ]]; then
    microg_staged=1
    [[ -d $source_dir/$openwsa_device_dir/microg/patches ]] ||
        die "microG is staged but $openwsa_device_dir/microg/patches is missing; run 'bash image/aosp17.sh stage' again."
    patch_dirs+=("$source_dir/$openwsa_device_dir/microg/patches")
fi
if [[ $microg_staged == 0 && ${OPENWSA_REQUIRE_MICROG:-0} == 1 && $product == "$openwsa_product" ]]; then
    die 'microG is required but not staged (run stage without --no-microg; ADR-0016).'
fi

if [[ $action == build ]]; then
    manifest_snapshot=$(mktemp "${TMPDIR:-/tmp}/openwsa-manifest.XXXXXX")
    trap restore_aosp_patches EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM
    repo manifest -r -o "$manifest_snapshot"
    if [[ ${#patch_dirs[@]} -gt 0 ]]; then
        patches_record=$(mktemp "${TMPDIR:-/tmp}/openwsa-patches.XXXXXX")
    fi
fi

if [[ ${#patch_dirs[@]} -gt 0 ]]; then
    apply_aosp_patches "$patches_record" "${patch_dirs[@]}"
fi
if [[ $product == "$openwsa_product" ]]; then
    if [[ $action == build && -z ${patches_record:-} ]]; then
        patches_record=$(mktemp "${TMPDIR:-/tmp}/openwsa-patches.XXXXXX")
    fi
    trap restore_aosp_patches EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM
    decouple_native_bridge_props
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
    for arg in v4l2loopback.exclusive_caps=1 v4l2loopback.video_nr=10 v4l2loopback.max_buffers=4; do
        grep -Fq -- "$arg" <<< "$board_cmdline" ||
            die "BOARD_KERNEL_CMDLINE is missing $arg (camera bridge)"
    done
    # v4l2loopback 0.12.7 has no card_label parameter: the option is silently ignored,
    # so requiring it only made the camera-bridge check look like it did something.
    if grep -Fq -- v4l2loopback.card_label <<< "$board_cmdline"; then
        die 'BOARD_KERNEL_CMDLINE must not set v4l2loopback.card_label: the kernel module has no such parameter'
    fi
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
    grep -Fq -- 'vendor/etc/external_camera_config.xml' <<< "$product_copy_files" ||
        die 'PRODUCT_COPY_FILES is missing vendor/etc/external_camera_config.xml.'
    grep -Fq -- 'system_ext/etc/init/openwsa.rc' <<< "$product_copy_files" ||
        die 'PRODUCT_COPY_FILES is missing system_ext/etc/init/openwsa.rc.'
    board_bootconfig=$(get_build_var BOARD_BOOTCONFIG)
    grep -Fq -- 'androidboot.vendor.apex.com.google.emulated.camera.provider.hal=com.google.emulated.camera.provider.hal.v4l2' <<< "$board_bootconfig" ||
        die 'BOARD_BOOTCONFIG must select com.google.emulated.camera.provider.hal.v4l2.'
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
    grep -Eq '(^|[[:space:]])openwsa_sharefs($|[[:space:]])' <<< "$product_packages" ||
        die 'PRODUCT_PACKAGES is missing openwsa_sharefs (ADR-0013).'
    sharefs_stage=$source_dir/$openwsa_device_dir/sharefs
    [[ -f $sharefs_stage/Android.bp && -f $sharefs_stage/sepolicy/openwsa_sharefs.te && -f $sharefs_stage/sepolicy/file_contexts ]] ||
        die "Staged openwsa_sharefs or its sepolicy is missing under $sharefs_stage"
    # The NFC app, APEX and the two runtime overlays are removed by
    # image/patches/build/make and image/patches/device/google/cuttlefish. The
    # framework-nfc boot jar MUST stay: zygote preloads android.nfc.NfcManager
    # through SystemServiceRegistry, and the first batch-10 boot looped with
    # NoClassDefFoundError after the jar was dropped. Checked here so an AOSP
    # rename or an over-eager patch fails in preflight, not at boot.
    product_boot_jars=$(get_build_var PRODUCT_BOOT_JARS)
    grep -Eq 'framework-nfc($|[[:space:]])' <<< "$product_boot_jars" ||
        die 'PRODUCT_BOOT_JARS must include framework-nfc: zygote preloads android.nfc.NfcManager (batch 10 first boot).'
    for forbidden_pkg in android.hardware.sensors@2.1-impl.cuttlefish com.google.cf.rild com.google.cf.nfc NfcNci Dialer CarrierConfig EmergencyInfo com.android.hardware.uwb com.android.hardware.threadnetwork Bluetooth com.android.nfcservices cuttlefish_overlay_nfc cuttlefish_overlay_nfc_gsi; do
        if grep -Eq "(^|[[:space:]])${forbidden_pkg//./\\.}(\$|[[:space:]])" <<< "$product_packages"; then
            die "PRODUCT_PACKAGES must not include $forbidden_pkg (ADR-0018)."
        fi
    done
    # The camera DAC rule is patched into the vendor ueventd.rc that Cuttlefish installs.
    # Check the patched source here: a rule that stops applying, or a file that never
    # reaches the image, would otherwise only show up after boot as a 0660 /dev/video10
    # (batch 8 shipped exactly that). The installed file is checked again after the build.
    grep -Eq '^/dev/video10[[:space:]]+0666[[:space:]]+system[[:space:]]+camera' \
        "$source_dir/device/google/cuttlefish/shared/config/ueventd.rc" ||
        die 'Cuttlefish vendor ueventd.rc lacks the /dev/video10 0666 camera rule (image/patches/device/google/cuttlefish).'
    grep -Eq '^/dev/hvc[0-9]+' "$source_dir/device/google/cuttlefish/shared/config/ueventd.rc" ||
        die 'Cuttlefish vendor ueventd.rc lost its /dev/hvc* rules (image/patches/device/google/cuttlefish).'
    # The camera write needs three things to line up, and batches 8 and 9 each lost one
    # silently: the node mode (checked above), the neverallow carve-out plus allow rule,
    # and an MLS level match. An app process normally carries app categories (s0:c39,...)
    # while the node is s0, and plat mls constrains chr_file write to "eq l1 l2", so the
    # write is denied under Enforcing even with the allow rule (batch 9: errno=13). The
    # agent's seapp_contexts runs it at levelFrom=none (s0) so the equality holds; the
    # mlstrustedsubject exemption is *not* usable because private/mlstrustedsubject.te
    # neverallows that domain from touching app_data_file at all (batch 10 preflight).
    # Check the staged policy and seapp_contexts, so a stale `stage --agent` fails here
    # instead of after a build.
    agent_sepolicy=$source_dir/$openwsa_device_dir/agent/sepolicy/openwsa_agent.te
    agent_seapp=$source_dir/$openwsa_device_dir/agent/sepolicy/seapp_contexts
    if [[ -f $source_dir/$openwsa_device_dir/agent/openwsa-agent-prebuilts.mk || -f $agent_sepolicy ]]; then
        [[ -f $agent_sepolicy ]] ||
            die "Staged agent sepolicy is missing: $agent_sepolicy (rerun stage --agent)."
        if grep -Eq '^type[[:space:]]+openwsa_agent,[^;]*mlstrustedsubject' "$agent_sepolicy"; then
            die 'Staged openwsa_agent.te still carries mlstrustedsubject; private/mlstrustedsubject.te neverallows app_data_file access and the policy compile will fail.'
        fi
        grep -Fq 'allow openwsa_agent video_device:chr_file rw_file_perms;' "$agent_sepolicy" ||
            die 'Staged openwsa_agent.te lacks the video_device write allow (rerun stage --agent).'
        [[ -f $agent_seapp ]] ||
            die "Staged agent seapp_contexts is missing: $agent_seapp (rerun stage --agent)."
        grep -Eq '^user=_app.*name=org\.openwsa\.agent.*levelFrom=none' "$agent_seapp" ||
            die 'Staged seapp_contexts must run the agent at levelFrom=none; otherwise MLS denies the /dev/video10 write (batch 9 acceptance).'
        [[ -f $source_dir/$openwsa_device_dir/agent/sepolicy/property.te && -f $source_dir/$openwsa_device_dir/agent/sepolicy/property_contexts ]] ||
            die 'Staged agent sepolicy is missing property.te or property_contexts (rerun make-agent-prebuilts.ps1).'
    fi
    # Video decode bridge (ADR-0023). The components are normal Soong modules, but
    # everything that makes them reachable is an AOSP patch: the platform store's
    # library list, the media.swcodec APEX runtime dependencies, the APEX's
    # media_codecs.xml, the mediaswcodec vsock policy and its seccomp filter. A
    # patch that stops applying, or a module that stops being packaged, would
    # otherwise only show up as "codec not found" after boot, so check each piece
    # here. The APEX contents are checked again after the build.
    codec2_stage=$source_dir/$openwsa_device_dir/codec2
    [[ -f $codec2_stage/Android.bp ]] ||
        die "The Codec2 component is not staged: $codec2_stage (run 'bash image/aosp17.sh stage' again)."
    for codec in avc hevc vp9 av1; do
        grep -Fq "libcodec2_soft_openwsa_${codec}dec.so" \
            "$source_dir/frameworks/av/media/codec2/vndk/C2Store.cpp" ||
            die "C2Store.cpp does not register libcodec2_soft_openwsa_${codec}dec.so (image/patches/frameworks/av)."
        grep -Fq "\"libcodec2_soft_openwsa_${codec}dec\"" \
            "$source_dir/frameworks/av/media/module/codecserviceregistrant/Android.bp" ||
            die "libcodec2-runtime-libs does not list libcodec2_soft_openwsa_${codec}dec; the library would not be inside the media.swcodec APEX."
        grep -Fq "c2.openwsa.${codec}.decoder" \
            "$source_dir/frameworks/av/media/libstagefright/data/media_codecs_sw.xml" ||
            die "media_codecs_sw.xml has no c2.openwsa.${codec}.decoder entry (image/patches/frameworks/av)."
        grep -Fq "name: \"libcodec2_soft_openwsa_${codec}dec\"" "$codec2_stage/Android.bp" ||
            die "guest/codec2/Android.bp does not build libcodec2_soft_openwsa_${codec}dec."
    done
    grep -Fq 'typeattribute mediaswcodec unconstrained_vsock_violators;' \
        "$source_dir/system/sepolicy/private/mediaswcodec.te" ||
        die 'mediaswcodec.te lacks the vsock exemption for the video bridge (image/patches/system/sepolicy).'
    grep -Fq 'allow mediaswcodec self:vsock_socket' \
        "$source_dir/system/sepolicy/private/mediaswcodec.te" ||
        die 'mediaswcodec.te lacks the vsock client allow rule (image/patches/system/sepolicy).'
    for syscall in socket connect poll; do
        grep -Fq "$syscall: 1" \
            "$source_dir/frameworks/av/services/mediacodec/seccomp_policy/mediaswcodec-x86_64.policy" ||
            die "mediaswcodec-x86_64.policy does not allow $syscall; the decoder cannot reach vsock 5002."
    done
    # Language packs for the first-boot host language (LOCALE_INFO). The default stays en_US.
    product_locales=$(get_build_var PRODUCT_LOCALES)
    [[ ${product_locales%% *} == en_US ]] ||
        die "PRODUCT_LOCALES must start with en_US, got: $product_locales"
    for locale in zh_CN zh_TW zh_HK; do
        grep -Eq "(^|[[:space:]])$locale($|[[:space:]])" <<< "$product_locales" ||
            die "PRODUCT_LOCALES is missing $locale."
    done
    # Overlay resources are silent no-ops when the name or type does not match Android 17's:
    # the build succeeds and the setting only "doesn't take" after boot. Check them against
    # the checked-out framework here, where the answer costs a minute instead of a rebuild.
    while read -r res_file res_type res_name; do
        [[ -n $res_file ]] || continue
        [[ -f $source_dir/$res_file ]] || die "Overlay target missing: $res_file"
        grep -Eq "<${res_type}[[:space:]]+name=\"$res_name\"" "$source_dir/$res_file" ||
            die "Overlay $res_name is not a <$res_type> in $res_file; the overlay would be a no-op."
    done <<'OVERLAYS'
frameworks/base/core/res/res/values/config.xml bool config_disableLockscreenByDefault
frameworks/base/core/res/res/values/config.xml bool config_canInternalDisplayHostDesktops
frameworks/base/core/res/res/values/config.xml bool config_isDesktopModeSupported
frameworks/base/packages/SettingsProvider/res/values/defaults.xml bool def_stay_on_while_plugged_in
frameworks/base/packages/SettingsProvider/res/values/defaults.xml integer def_screen_off_timeout
frameworks/base/packages/SettingsProvider/res/values/defaults.xml bool def_bluetooth_on
OVERLAYS
    # WebView provider list (ADR-0025). WebViewUpdateService parses this file from the
    # system context during startCoreServices, and Resources.getSystem() never attaches
    # runtime overlay paths, so the list must be statically merged into framework-res.apk.
    # That needs three things to line up: the overlay file, the separate static overlay
    # root in PRODUCT_PACKAGE_OVERLAYS, and that root's framework-res res directory in
    # PRODUCT_ENFORCE_RRO_EXCLUDED_OVERLAYS (otherwise generic_system.mk's
    # PRODUCT_ENFORCE_RRO_TARGETS := * turns it into a runtime RRO and the parse keeps
    # reading the AOSP default).
    webview_overlay=$source_dir/$openwsa_device_dir/overlay_static/frameworks/base/core/res/res/xml/config_webview_packages.xml
    [[ -f $webview_overlay ]] ||
        die "WebView provider overlay is missing: $webview_overlay (ADR-0025)."
    grep -Fq 'packageName="org.openwsa.webview"' "$webview_overlay" ||
        die 'The WebView overlay has no org.openwsa.webview provider (ADR-0025).'
    grep -Fq 'packageName="com.android.webview"' "$webview_overlay" ||
        die 'The WebView overlay lost the AOSP com.android.webview provider (ADR-0025).'
    [[ -f $source_dir/frameworks/base/core/res/res/xml/config_webview_packages.xml ]] ||
        die 'AOSP has no frameworks/base/core/res/res/xml/config_webview_packages.xml; the overlay target is stale (ADR-0025).'
    package_overlays=$(get_build_var PRODUCT_PACKAGE_OVERLAYS)
    grep -Fq -- 'device/openwsa/openwsa_x86_64/overlay_static' <<< "$package_overlays" ||
        die 'PRODUCT_PACKAGE_OVERLAYS is missing the static WebView overlay root (ADR-0025).'
    rro_excluded=$(get_build_var PRODUCT_ENFORCE_RRO_EXCLUDED_OVERLAYS)
    grep -Fq -- 'device/openwsa/openwsa_x86_64/overlay_static/frameworks/base/core/res/res' <<< "$rro_excluded" ||
        die 'PRODUCT_ENFORCE_RRO_EXCLUDED_OVERLAYS does not exclude the static WebView overlay; it would ship as a runtime RRO and the provider list would be a silent no-op (ADR-0025).'
    # A signature|privileged permission missing from the privapp allowlist crashes
    # system_server during systemReady (tested in the M3 agent bring-up). The agent's
    # manifest ships with its prebuilts so this can be checked before any compile.
    agent_stage=$source_dir/$openwsa_device_dir/agent
    if [[ -f $agent_stage/openwsa-agent-prebuilts.mk ]]; then
        [[ -f $agent_stage/AndroidManifest.xml ]] ||
            die "Staged agent has no AndroidManifest.xml: rerun make-agent-prebuilts.ps1 so the allowlist can be checked."
        if ! python3 - "$source_dir" "$agent_stage" <<'AGENTPERMS'
import pathlib
import re
import sys
import xml.etree.ElementTree as ET

source = pathlib.Path(sys.argv[1])
agent = pathlib.Path(sys.argv[2])
manifest = (agent / "AndroidManifest.xml").read_text(encoding="utf-8")
used = set(re.findall(r'<uses-permission[^>]*android:name="([^"]+)"', manifest))
granted = {
    node.get("name")
    for node in ET.parse(agent / "privapp-permissions-openwsa-agent.xml").getroot().iter("permission")
    if node.get("name")
}
framework = (source / "frameworks/base/core/res/AndroidManifest.xml").read_text(
    encoding="utf-8", errors="replace"
)
levels = {}
for tag in re.findall(r"<permission\b[^>]*>", framework):
    name = re.search(r'android:name="([^"]+)"', tag)
    level = re.search(r'android:protectionLevel="([^"]+)"', tag)
    if name and level:
        levels[name.group(1)] = level.group(1)
errors = []
missing = sorted(p for p in used if "privileged" in levels.get(p, "") and p not in granted)
if missing:
    errors.append("signature|privileged permissions missing from the allowlist: " + ", ".join(missing))
orphans = sorted(p for p in granted if p not in used)
if orphans:
    errors.append("allowlist entries the agent does not request: " + ", ".join(orphans))
for line in errors:
    print(line, file=sys.stderr)
sys.exit(1 if errors else 0)
AGENTPERMS
        then
            die 'Agent privileged permissions do not match the allowlist.'
        fi
    fi
    # Drag-and-drop and multi-window are implemented inside the decoupled agent APK,
    # and stage only proves the files were copied: a stale bundle or a partially
    # regenerated one boots fine and silently loses FILE_RECEIVE / APK_INSTALL. Hash
    # the staged APK against the bundle's own SHA256SUMS and look for the command
    # strings the host relies on, so both fail here instead of after the drop.
    agent_apk=$agent_stage/openwsa-agent.apk
    if [[ -f $agent_stage/openwsa-agent-prebuilts.mk ]]; then
        [[ -s $agent_apk ]] ||
            die "Staged agent has no openwsa-agent.apk: rerun guest/agent/make-agent-prebuilts.ps1."
        [[ -f $agent_stage/SHA256SUMS ]] ||
            die "Staged agent has no SHA256SUMS: rerun guest/agent/make-agent-prebuilts.ps1."
        if ! ( cd "$agent_stage" && sha256sum -c --quiet SHA256SUMS ); then
            die 'Staged agent APK does not match SHA256SUMS; rerun guest/agent/make-agent-prebuilts.ps1.'
        fi
        if ! python3 - "$agent_apk" <<'AGENTOPS'
import sys
import zipfile

required = (
    "FILE_RECEIVE",
    "APK_INSTALL",
    "WINDOW_CREATE",
    "DISPLAY_DENSITY",
    "window_id",
    "sys.openwsa.camera.stream",
    "agent_version",
)
with zipfile.ZipFile(sys.argv[1]) as apk:
    dex = b"".join(apk.read(name) for name in apk.namelist() if name.endswith(".dex"))
missing = [op for op in required if op.encode() not in dex]
if missing:
    print("agent APK is missing " + ", ".join(missing), file=sys.stderr)
sys.exit(1 if missing else 0)
AGENTOPS
        then
            die 'Staged agent APK lacks the drag-and-drop / multi-window command strings (rerun guest/agent/build-agent.ps1).'
        fi
    fi
    vendor_props=$(get_build_var PRODUCT_VENDOR_PROPERTIES)
    for prop in ro.vendor.disable_rename_eth0=true ro.vendor.virtwifi.port=eth0; do
        grep -Fq -- "$prop" <<< "$vendor_props" ||
            die "PRODUCT_VENDOR_PROPERTIES is missing $prop (ADR-0018)."
    done
    # Image identity (ADR-0025). The agent reports this string in STATUS_REPORT and the
    # launcher prints it from `openwsa status`; a release image without it cannot be
    # told apart from a development build after the fact, so fail here.
    product_props=$(get_build_var PRODUCT_PRODUCT_PROPERTIES)
    grep -Fq -- 'ro.openwsa.image.version=1.1.0' <<< "$product_props" ||
        die 'PRODUCT_PRODUCT_PROPERTIES is missing ro.openwsa.image.version=1.1.0 (ADR-0025).'
    # Unmetered Wi-Fi reporting (ADR-0018). The guest has no Wi-Fi device; the desktop
    # network is the host slirp NIC eth0. `config_ethernet_interfaces` can map an
    # interface to the "*" default capabilities (NOT_METERED is in the default set)
    # and override its transport; entry "eth0;*;;1" reports TRANSPORT_WIFI. The
    # Cuttlefish static RRO replaces the whole array at runtime, and the base resource
    # is the fallback when it does not, so both are patched and checked here.
    wifi_overlay=$source_dir/device/google/cuttlefish/shared/overlays/connectivity/res/values/config.xml
    wifi_base=$source_dir/packages/modules/Connectivity/service/ServiceConnectivityResources/res/values/config.xml
    for wifi_file in "$wifi_overlay" "$wifi_base"; do
        [[ -f $wifi_file ]] ||
            die "Wi-Fi reporting target is missing: $wifi_file"
        grep -Fq '<item>eth0;*;;1</item>' "$wifi_file" ||
            die "Wi-Fi reporting is missing from $wifi_file (image/patches/*0001|0003-openwsa-report-transport-wifi)."
    done
    grep -Fq '<item>eth1;11,12,14;;</item>' "$wifi_overlay" ||
        die 'Cuttlefish connectivity overlay lost the eth1 restriction entry (image/patches/device/google/cuttlefish).'
    # Digitalis can arrive two ways: built from source after the sync overlay
    # swapped in the fork, or as the upstream prebuilt bundle staged from the
    # device tree. Both must end with the translator property set and the
    # ARM64 guest ABI advertised.
    digitalis_prebuilt=
    if [[ -f $source_dir/$openwsa_device_dir/digitalis/digitalis-prebuilts.mk || -f $source_dir/vendor/digitalis/prebuilts/digitalis-prebuilts.mk ]]; then
        digitalis_prebuilt=1
    fi
    digitalis_in_tree=$([[ -f $source_dir/frameworks/libs/binary_translation/enable_arm64_to_x86_64.mk ]] && echo 1 || true)
    if [[ -n $digitalis_prebuilt || -n $digitalis_in_tree ]]; then
        if [[ -n $digitalis_in_tree ]]; then
            printf 'Digitalis: building from source (frameworks/libs/binary_translation fork)\n'
        else
            printf 'Digitalis: using the prebuilt bundle\n'
        fi
        all_props=$(printf '%s %s %s' \
            "$(get_build_var PRODUCT_SYSTEM_PROPERTIES)" \
            "$(get_build_var PRODUCT_PROPERTY_OVERRIDES)" \
            "$(get_build_var PRODUCT_PRODUCT_PROPERTIES)")
        if grep -Eq 'ro\.dalvik\.vm\.native\.bridge=' <<< "$all_props"; then
            die 'ro.dalvik.vm.native.bridge must not be statically set in build.prop; openwsa.rc sets it from bootconfig (ADR-0004).'
        fi
        grep -Fq 'ro.boot.openwsa.native_bridge' "$source_dir/$openwsa_device_dir/openwsa.rc" ||
            die 'openwsa.rc must configure ro.dalvik.vm.native.bridge from ro.boot.openwsa.native_bridge.'
        # berberis.rc mounts binfmt_misc only when ro.enable.native.bridge.exec is already 1
        # at early-init; openwsa.rc writes it during early-init and is parsed later, so that
        # mount never runs. Without the explicit mount here, exec'ing an ARM64 ELF fails on
        # a missing /proc/sys/fs/binfmt_misc/register.
        grep -Fq 'mount binfmt_misc binfmt_misc /proc/sys/fs/binfmt_misc' "$source_dir/$openwsa_device_dir/openwsa.rc" ||
            die 'openwsa.rc must mount binfmt_misc at early-init (berberis.rc gates its mount on a property set later).'
        # The guest world and the arm64-v8a ABI list are created at image build
        # time from the board config. Without it ARM64-only APKs fail with
        # INSTALL_FAILED_NO_MATCHING_ABIS.
        native_bridge_arch=$(get_build_var TARGET_NATIVE_BRIDGE_ARCH)
        [[ $native_bridge_arch == arm64 ]] ||
            die "Digitalis is enabled but TARGET_NATIVE_BRIDGE_ARCH is '${native_bridge_arch}', expected arm64 (ADR-0004)."
        native_bridge_abi=$(get_build_var TARGET_NATIVE_BRIDGE_ABI)
        [[ $native_bridge_abi == arm64-v8a ]] ||
            die "Digitalis is enabled but TARGET_NATIVE_BRIDGE_ABI is '${native_bridge_abi}', expected arm64-v8a (ADR-0004)."
        target_abilist=$(get_build_var TARGET_CPU_ABI_LIST 2>/dev/null || true)
        if [[ -n $target_abilist ]] && ! grep -Fq -- 'arm64-v8a' <<< "$target_abilist"; then
            die "TARGET_CPU_ABI_LIST does not include arm64-v8a (got: $target_abilist); ARM64-only APKs cannot install (ADR-0004)."
        fi
    elif [[ ${OPENWSA_REQUIRE_DIGITALIS:-0} == 1 ]]; then
        die 'Digitalis is required but neither the source fork nor the prebuilt bundle is present (ADR-0004).'
    else
        printf 'Warning: Digitalis not enabled; continuing without NativeBridge (set OPENWSA_REQUIRE_DIGITALIS=1 to require).\n' >&2
    fi
    if [[ -f $source_dir/$openwsa_device_dir/agent/openwsa-agent-prebuilts.mk || -f $source_dir/vendor/openwsa/agent/openwsa-agent-prebuilts.mk ]]; then
        printf 'Guest desktop agent prebuilts: present\n'
    elif [[ ${OPENWSA_REQUIRE_AGENT:-0} == 1 ]]; then
        die 'Guest desktop agent prebuilts are not staged or present under vendor/openwsa/agent (pass --agent to stage).'
    else
        printf 'Note: Guest desktop agent prebuilts not staged yet (pass --agent to stage or set OPENWSA_REQUIRE_AGENT=1 to require).\n' >&2
    fi
    if [[ $microg_staged == 1 ]]; then
        # microG (ADR-0016). The patch has been applied by now, so its new class must exist.
        for microg_apk in GmsCore.apk FakeStore.apk; do
            [[ -s $source_dir/$openwsa_device_dir/microg/$microg_apk ]] ||
                die "microG is staged without $microg_apk; run 'bash image/aosp17.sh stage' again."
        done
        for microg_pkg in GmsCore FakeStore privapp_permissions_org.microg default_permissions_org.microg sysconfig_org.microg; do
            grep -Eq "(^|[[:space:]])${microg_pkg//./\\.}(\$|[[:space:]])" <<< "$product_packages" ||
                die "PRODUCT_PACKAGES is missing $microg_pkg although microG is staged (ADR-0016)."
        done
        # GmsCore declares <uses-library com.android.location.provider> as required; without the
        # library the package fails to install and microG silently disappears.
        grep -Eq '(^|[[:space:]])com\.android\.location\.provider($|[[:space:]])' <<< "$product_packages" ||
            die 'PRODUCT_PACKAGES is missing com.android.location.provider, which GmsCore requires (ADR-0016).'
        [[ -f frameworks/base/services/core/java/com/android/server/pm/OpenWsaSignatureSpoof.java ]] ||
            die 'The microG signature-spoofing patch is not applied to frameworks/base (ADR-0016).'
        grep -Fq 'android.permission.FAKE_PACKAGE_SIGNATURE' frameworks/base/core/res/AndroidManifest.xml ||
            die 'frameworks/base/core/res/AndroidManifest.xml does not declare FAKE_PACKAGE_SIGNATURE (ADR-0016).'
        printf 'microG: staged and the signature-spoofing patch applies to frameworks/base\n'
    else
        printf 'Note: microG not staged (stage without --no-microg to include it, ADR-0016).\n' >&2
    fi
fi

# Enable ccache for preflight as well as for the build. Soong records CC_WRAPPER and
# USE_CCACHE in its environment and re-plans the whole build graph when either value
# flips between runs. Preflight compiles the fail-fast targets (`m nothing`,
# `m system_ext_sepolicy.cil`, `m services`), so it has to see the same environment as
# `build`; otherwise every batch pays a full re-plan before the first compile.
if [[ ${OPENWSA_CCACHE:-0} == 1 ]]; then
    require_tools ccache
    export USE_CCACHE=1
    CCACHE_EXEC=$(command -v ccache)
    export CCACHE_EXEC
    printf 'Enabled ccache (%s) for incremental AOSP build.\n' "$CCACHE_EXEC"
fi

if [[ $action == preflight ]]; then
    if [[ $preflight_soong == 1 ]]; then
        printf 'Running zero-compile Soong/Kati graph verification (m nothing)...\n'
        m nothing
    fi
    if [[ $preflight_failfast == 1 ]]; then
        # A framework- or product-level mistake re-plans ~100k ninja steps and only
        # shows up at the end of a multi-hour build. These anyway-cheap targets are the
        # ones that did: a SELinux neverallow (2026-12-03, stopped at 99%), microG's
        # presigned APK checks, and the vendor API freeze test (2026-12-04, stopped at
        # 98% because a new public attribute is not in the frozen 202604 prebuilt).
        printf 'Compiling fail-fast targets: SELinux policy, services and the freeze test...\n'
        m system_ext_sepolicy.cil
        m se_freeze_test
        m services
        # The Codec2 components and openwsa_sharefs are compiled here to catch
        # header/API drift before the full build.
        m openwsa_sharefs libcodec2_soft_openwsa_avcdec libcodec2_soft_openwsa_hevcdec \
            libcodec2_soft_openwsa_vp9dec libcodec2_soft_openwsa_av1dec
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

# A build that was killed mid-write (instance stop, power loss) can leave empty
# .o/.a/.so/.rsp files behind. ninja treats them as up to date, so the next run
# fails later on unrelated modules with undefined symbols. Deleting them makes
# ninja rebuild the missing outputs.
if [[ -d $OUT_DIR ]]; then
    repaired=$(find "$OUT_DIR" -type f \( -name '*.o' -o -name '*.a' -o -name '*.so' \
        -o -name '*.bc' -o -name '*.rsp' \) -size 0 -print -delete 2>/dev/null | wc -l)
    [[ $repaired == 0 ]] || printf 'Removed %s empty build artifacts left by an interrupted run.\n' "$repaired"
fi

if [[ ${OPENWSA_SKIP_HOST_PACKAGE:-0} == 1 ]]; then
    # Incremental image rebuild: reuse cvd-host_package.tar.gz from a previous build.
    if [[ -n ${OPENWSA_BUILD_JOBS:-} ]]; then
        m -j"$OPENWSA_BUILD_JOBS" dist updatepackage
    else
        m dist updatepackage
    fi
else
    # droid includes dist_files, which exports the Cuttlefish host package.
    if [[ -n ${OPENWSA_BUILD_JOBS:-} ]]; then
        m -j"$OPENWSA_BUILD_JOBS" droid dist updatepackage
    else
        m droid dist updatepackage
    fi
fi

trap - EXIT INT TERM
if [[ ${#patched_projects[@]} -gt 0 ]]; then
    restore_aosp_patches
fi

if [[ $product == "$openwsa_product" ]]; then
    # The copy can silently not land in a partition image (batch 8: the rule was addressed
    # to /odm and the built odm image did not contain it). Check the installed file instead
    # of trusting the rule, so the next boot is not the first place this shows up.
    ueventd_installed=$OUT_DIR/target/product/$product/vendor/etc/ueventd.rc
    grep -Eq '^/dev/video10[[:space:]]+0666[[:space:]]+system[[:space:]]+camera' "$ueventd_installed" ||
        die "vendor/etc/ueventd.rc in the product out lacks the /dev/video10 0666 camera rule: $ueventd_installed"
    release=$(cat -- "$source_dir/$openwsa_device_dir/kernel/kernel-release")
    verify_product_kernel "$OUT_DIR/target/product/$product" "$source_dir/$openwsa_device_dir/kernel" "$release"
    # The decoder only works if the libraries really are inside the media.swcodec APEX
    # and the APEX's own media_codecs.xml declares them: a runtime_libs entry that
    # packaged nothing, or an XML entry that landed in the wrong file, both build
    # cleanly. The APEX is a compressed payload (apex_payload.img), so inspect the
    # staged image.apex tree that gets packed instead of trying to unzip the APEX.
    swcodec_tree=$(find "$OUT_DIR/soong/.intermediates/frameworks/av/apex/com.android.media.swcodec" \
        -maxdepth 3 -type d -name image.apex 2>/dev/null | head -1)
    [[ -n $swcodec_tree ]] || die 'media.swcodec image.apex staging tree not found under out/soong/.intermediates.'
    for codec in avc hevc vp9 av1; do
        [[ -f $swcodec_tree/lib64/libcodec2_soft_openwsa_${codec}dec.so ]] ||
            die "media.swcodec APEX does not contain lib64/libcodec2_soft_openwsa_${codec}dec.so ($swcodec_tree)"
        grep -Fq "c2.openwsa.${codec}.decoder" "$swcodec_tree/etc/media_codecs.xml" ||
            die "media.swcodec APEX media_codecs.xml does not declare c2.openwsa.${codec}.decoder ($swcodec_tree)"
    done
    # Freeze identity (ADR-0025): build.prop must name the variant and the image version,
    # otherwise the two variants are indistinguishable after the build and the agent's
    # STATUS_REPORT cannot identify the image. ro.build.type lives in the system
    # build.prop; PRODUCT_PRODUCT_PROPERTIES (ro.openwsa.image.version) land in the
    # product partition's build.prop, so check that file for the version.
    product_build_prop=$OUT_DIR/target/product/$product/system/build.prop
    [[ -f $product_build_prop ]] || die "build.prop missing: $product_build_prop"
    grep -Fq "ro.build.type=$build_variant" "$product_build_prop" ||
        die "build.prop ro.build.type is not $build_variant ($product_build_prop)"
    if grep -Eq '^ro\.dalvik\.vm\.native\.bridge=' "$product_build_prop"; then
        die "system/build.prop must not hardcode ro.dalvik.vm.native.bridge ($product_build_prop)"
    fi
    product_partition_prop=$OUT_DIR/target/product/$product/product/etc/build.prop
    [[ -f $product_partition_prop ]] ||
        die "product partition build.prop missing: $product_partition_prop"
    grep -Fq 'ro.openwsa.image.version=1.1.0' "$product_partition_prop" ||
        die "product build.prop has no ro.openwsa.image.version=1.1.0 ($product_partition_prop)"
    for installed_file in \
        vendor/etc/external_camera_config.xml \
        system_ext/etc/init/openwsa.rc \
        system_ext/bin/openwsa_sharefs \
        system_ext/etc/init/openwsa_sharefs.rc; do
        [[ -f $OUT_DIR/target/product/$product/$installed_file ]] ||
            die "Built product out is missing $installed_file"
    done
    # The WebView provider list only takes effect when it is baked into framework-res.apk;
    # shipped as a runtime RRO it is a silent no-op (see preflight, ADR-0025).
    framework_res=$OUT_DIR/target/product/$product/system/framework/framework-res.apk
    [[ -f $framework_res ]] || die "framework-res.apk is missing: $framework_res"
    unzip -p "$framework_res" res/xml/config_webview_packages.xml | grep -Fq 'org.openwsa.webview' ||
        die 'framework-res.apk does not contain the OpenWSA WebView provider list; the overlay stayed a runtime RRO (ADR-0025).'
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
