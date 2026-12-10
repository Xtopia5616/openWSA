#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Run or resume a full OpenWSA image build on a headless build machine.
#
# Wrap around image/aosp17.sh for machines that get interrupted: it verifies the
# staged kernel, runs stage/preflight once (recorded by a stamp file), then runs
# the build, which is resumable. When the previous run did not finish (the
# .openwsa-building marker is still there), it also repairs the empty objects and
# half-written jars a hard stop leaves behind, and restores the AOSP projects the
# interrupted preflight/build left patched; on a normal resume that walk of out/
# is skipped, which saves about three minutes.
#
# Preflight runs the fail-fast compiles as part of `--soong` (`m
# system_ext_sepolicy.cil` and `m services`), so a SELinux neverallow or a broken
# microG prebuilt fails in minutes instead of at the end of the build. Export
# OPENWSA_PREFLIGHT_FAILFAST=0 to keep preflight zero-compile.
#
# Typical cloud use:
#   tools/cloud/build-image.sh --source "$HOME/openwsa-aosp17" \
#                              --kernel-dist "$HOME/openwsa-kernel-dist"
#   # interrupted? run the same command again; stage/preflight are skipped and
#   # ninja continues from the existing out/.
set -euo pipefail

# Print a terminal marker on any failure, the same one final-build.sh prints. A
# preflight failure otherwise leaves the log ending in an Error line with nothing a
# watcher can match, and the fetch-dist wait would sit there until its timeout.
trap 'echo "===== ABORTED $(date -Is) ====="' ERR

abort() {
    # Explicit exits do not fire the ERR trap; keep the watcher contract for them too.
    echo "$*" >&2
    echo "===== ABORTED $(date -Is) ====="
    exit 1
}

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
cd "$root"

source_dir=${OPENWSA_AOSP_DIR:-$HOME/openwsa-aosp17}
kernel_dist=${OPENWSA_KERNEL_DIST:-$HOME/openwsa-kernel-dist}
product=openwsa_x86_64
variant=userdebug
variants=()
agent_dir=
no_microg=0
force_stage=0
log=${OPENWSA_BUILD_LOG:-}

usage() {
    cat <<'EOF'
Run or resume a full OpenWSA image build on a headless build machine.

Wrap around image/aosp17.sh for machines that get interrupted: verify the staged
kernel, run stage/preflight once (recorded by a stamp file), then run the build.
image/aosp17.sh already removes empty build artifacts left by a killed run.

Options:
  --source DIR        AOSP checkout (default: $OPENWSA_AOSP_DIR or ~/openwsa-aosp17)
  --kernel-dist DIR   image/kernel.sh dist directory (default: $OPENWSA_KERNEL_DIST
                      or ~/openwsa-kernel-dist)
  --product NAME      lunch product suffix (default: openwsa_x86_64)
  --variant V         lunch variant: user, userdebug (default) or eng. The release build
                      is `--variant user`; it shares out/ and recompiles the
                      variant-dependent modules, so budget the disk for a second set.
  --variants A,B      build several variants from the same source tree, one after the
                      other (ADR-0025 freeze: `--variants user,userdebug`). Stage runs
                      once, preflight runs per variant (its own stamp), and each variant's
                      dist is kept in out/dist-<variant> with its own SHA256SUMS. Implies
                      a per-variant build-end assertion pass. Takes precedence over
                      --variant.
  --agent DIR         guest agent prebuilts (guest/agent/make-agent-prebuilts.ps1 output),
                      passed to `aosp17.sh stage --agent`; changing it needs --force-stage
  --no-microg         leave microG out of the image (ADR-0021); microG is staged by default
                      and its pinned APKs are downloaded and verified on the build machine
  --force-stage       re-run stage and preflight even when the stamp exists
  --log FILE          tee all output to FILE

Run the same command again after an interruption: stage/preflight are skipped and
ninja continues from the existing out/.
EOF
}

while [[ $# -gt 0 ]]; do
    case $1 in
        --source) source_dir=$2; shift 2 ;;
        --kernel-dist) kernel_dist=$2; shift 2 ;;
        --product) product=$2; shift 2 ;;
        --variant) variant=$2; shift 2 ;;
        --variants)
            IFS=, read -r -a variants <<< "$2"
            shift 2
            ;;
        --agent) agent_dir=$2; shift 2 ;;
        --no-microg) no_microg=1; shift ;;
        --force-stage) force_stage=1; shift ;;
        --log) log=$2; shift 2 ;;
        -h|--help) usage; exit 0 ;;
        *)
            echo "unknown argument: $1" >&2
            usage >&2
            exit 2
            ;;
    esac
done

source_dir=$(realpath -m -- "$source_dir")
kernel_dist=$(realpath -m -- "$kernel_dist")

if [[ ${#variants[@]} -gt 0 ]]; then
    for v in "${variants[@]}"; do
        [[ $v =~ ^(user|userdebug|eng)$ ]] || { echo "invalid variant: $v" >&2; exit 2; }
    done
else
    [[ $variant =~ ^(user|userdebug|eng)$ ]] || { echo "invalid variant: $variant" >&2; exit 2; }
    variants=("$variant")
fi

# The camera neverallow carve-out lives in image/patches/system/sepolicy; preflight and
# build only apply per-project patches when OPENWSA_AOSP_PATCH_DIR is set, so default it
# here instead of relying on every caller to export it. Without it the agent's own
# sepolicy rule references a type that does not exist and the policy compile fails.
if [[ -z ${OPENWSA_AOSP_PATCH_DIR:-} && -d $root/image/patches ]]; then
    export OPENWSA_AOSP_PATCH_DIR=$root/image/patches
fi
# Normalise the patch root so the interrupted-run repair can strip it as a string
# prefix; a trailing slash or a relative path would silently match no project.
if [[ -n ${OPENWSA_AOSP_PATCH_DIR:-} ]]; then
    OPENWSA_AOSP_PATCH_DIR=$(realpath -m -- "$OPENWSA_AOSP_PATCH_DIR")
    export OPENWSA_AOSP_PATCH_DIR
fi

# preflight and build must see the same environment: Soong records CC_WRAPPER and
# USE_CCACHE, and re-plans the whole build graph when either flips between runs.
export OPENWSA_CCACHE=${OPENWSA_CCACHE:-1}

# Two runs sharing out/ corrupt ninja's state and each other's zero-byte repair, and a
# collision at the start of a paid instance hour wastes the whole run. Hold an exclusive
# lock for the whole stage/preflight/build sequence; re-running after an interruption is
# fine because the previous process is gone and the lock is free.
exec 9>"$source_dir/.openwsa-build.lock"
if ! flock -n 9; then
    abort "another build is already running for $source_dir"
fi

stamp_for() {
    local v=$1
    # The stamp records "stage and preflight passed for this source tree". A different
    # variant needs its own preflight (the fail-fast compiles are variant-specific), so
    # it gets its own stamp; userdebug keeps the original file name for existing
    # checkouts.
    if [[ $v == userdebug ]]; then
        printf '%s/.openwsa-staged\n' "$source_dir"
    else
        printf '%s/.openwsa-staged.%s\n' "$source_dir" "$v"
    fi
}
if [[ -n $log ]]; then
    mkdir -p -- "$(dirname -- "$log")"
    exec >"$log" 2>&1
fi

echo "===== build start $(date -Is) ====="
echo "repo:        $root"
echo "source:      $source_dir"
echo "kernel-dist: $kernel_dist"
echo "product:     $product"
echo "variants:    ${variants[*]}"
echo "patches:     ${OPENWSA_AOSP_PATCH_DIR:-none}"

# A hard stop (spot-instance preemption, instance stop, power loss) leaves zero-byte
# objects and half-written jars that ninja treats as up to date; the build then fails
# much later on unrelated modules. Repairing that costs a full walk of out/ (232 GB,
# ~3 minutes), so only do it when the previous run did not finish: the marker below is
# written before the first output and removed after the build completes.
marker=$source_dir/.openwsa-building
if [[ -f $marker ]]; then
    echo "previous run did not finish ($(cat -- "$marker" 2>/dev/null || true)); repairing its outputs"
    # out/ is absent when the interrupted run died before Soong laid down its first
    # output (an aborted sync leaves the marker but no tree). find would then exit 1
    # and, with pipefail, abort the whole build for nothing.
    if [[ -d $source_dir/out ]]; then
        repaired=$(find "$source_dir/out" -type f \( -name '*.o' -o -name '*.a' -o -name '*.so' \
            -o -name '*.bc' -o -name '*.rsp' \) -size 0 -print -delete 2>/dev/null | wc -l)
        echo "removed $repaired empty build artifacts"
    else
        echo "out/ does not exist yet; nothing to repair"
    fi
    python3 - "$source_dir" "$marker" <<'PY'
import os
import sys
import zipfile

root = os.path.join(sys.argv[1], "out")
try:
    cutoff = os.stat(sys.argv[2]).st_mtime
except OSError:
    cutoff = 0
bad = []
for dirpath, _dirs, files in os.walk(root):
    for name in files:
        if not name.endswith((".jar", ".zip", ".srcjar", ".apk", ".apex")):
            continue
        path = os.path.join(dirpath, name)
        try:
            if os.stat(path).st_mtime < cutoff:
                continue
        except OSError:
            continue
        try:
            with zipfile.ZipFile(path) as archive:
                if archive.testzip() is not None:
                    bad.append(path)
        except Exception:
            bad.append(path)
for path in bad:
    try:
        os.unlink(path)
    except OSError:
        pass
print(f"removed {len(bad)} corrupt zip-like intermediates")
PY
    # preflight and build apply the repo's per-project patches (and the microG patch) to
    # a clean checkout and restore them on a normal exit. A hard stop leaves those
    # projects dirty and the next preflight fails at `git apply --check`; restore them
    # here, in the same interrupted-run branch as the other repairs.
    patch_projects=()
    if [[ -n ${OPENWSA_AOSP_PATCH_DIR:-} && -d $OPENWSA_AOSP_PATCH_DIR ]]; then
        patch_root=$(realpath -m -- "$OPENWSA_AOSP_PATCH_DIR")
        while IFS= read -r dir; do
            rel=${dir#"$patch_root"/}
            if [[ $rel != "$dir" && -n $rel ]]; then
                patch_projects+=("$rel")
            fi
        done < <(find "$patch_root" -type f -name '*.patch' -printf '%h\n' | sort -u)
    fi
    if [[ -d $root/image/microg/patches ]]; then
        patch_projects+=(frameworks/base)
    fi
    # decouple_native_bridge_props() rewrites this project's product makefile for the
    # NativeBridge switch and registers it as patched too (image/aosp17.sh).
    patch_projects+=(frameworks/libs/binary_translation)
    declare -A restored=()
    for proj in "${patch_projects[@]}"; do
        [[ -d $source_dir/$proj/.git ]] || continue
        [[ -z ${restored[$proj]:-} ]] || continue
        restored[$proj]=1
        if [[ -n $(git -C "$source_dir/$proj" status --porcelain 2>/dev/null) ]]; then
            echo "restoring patched project: $proj"
            git -C "$source_dir/$proj" reset --hard -q
            git -C "$source_dir/$proj" clean -fdq
        fi
    done
    rm -f -- "$marker"
fi
date -Is >"$marker"

bash image/kernel.sh verify "$kernel_dist"

# Every run creates a new out/m2-dist.* directory (13 GB with the host package) and the
# old ones stay behind: four batches filled 62 GB of the data disk. Keep the newest
# *completed* directory -- the one with SHA256SUMS, which is what gets downloaded -- and
# drop the rest, including partial directories left by a failed run. Without this the
# disk fills up mid-batch and the only way back is a 119 GB source resync.
shopt -s nullglob
dists=("$source_dir"/out/m2-dist.*)
keep=
for dist in "${dists[@]}"; do
    [[ -f $dist/SHA256SUMS ]] || continue
    if [[ -z $keep || $dist -nt $keep ]]; then
        keep=$dist
    fi
done
for dist in "${dists[@]}"; do
    [[ $dist == "$keep" ]] && continue
    echo "pruning dist: $dist"
    rm -rf -- "$dist"
done
shopt -u nullglob

# Stage and preflight. Stage writes the device tree and is variant-independent, so it
# runs once for all variants; preflight is variant-specific (its fail-fast compiles are)
# and keeps one stamp per variant. --force-stage re-runs both.
stage_needed=0
if [[ $force_stage == 1 ]]; then
    stage_needed=1
else
    for v in "${variants[@]}"; do
        [[ -f $(stamp_for "$v") ]] || stage_needed=1
    done
fi
if [[ $stage_needed == 1 ]]; then
    stage_args=()
    [[ -z $agent_dir ]] || stage_args+=(--agent "$(realpath -m -- "$agent_dir")")
    [[ $no_microg == 0 ]] || stage_args+=(--no-microg)
    bash image/aosp17.sh stage "$source_dir" "$kernel_dist" "${stage_args[@]}"
else
    echo "stage skipped: every variant already has a preflight stamp (pass --force-stage to redo)"
fi

# One dist directory per variant: both are kept so the freeze package has the user and
# userdebug images side by side, each with its own SHA256SUMS. They are moved out of the
# m2-dist.* namespace so the prune step below (which keeps only the newest completed
# m2-dist) cannot delete the variant built earlier.
final_dists=()
for v in "${variants[@]}"; do
    stamp=$(stamp_for "$v")
    echo "--- variant $v ---"
    if [[ $force_stage == 1 || ! -f $stamp ]]; then
        # --soong runs the full-tree verification, which includes the fail-fast compiles
        # (SELinux neverallow, microG presigned APKs) before the long build.
        # OPENWSA_PREFLIGHT_FAILFAST=0 keeps preflight zero-compile.
        echo "preflight:   --soong --variant $v"
        bash image/aosp17.sh preflight "$source_dir" "$product" --soong --variant "$v"
        date -Is >"$stamp"
        echo "stage and preflight recorded in $stamp"
    else
        echo "preflight skipped: $stamp exists (remove it or pass --force-stage)"
    fi

    before=$(ls -d "$source_dir"/out/m2-dist.* 2>/dev/null || true)
    bash image/aosp17.sh build "$source_dir" "$product" --variant "$v"
    dist=
    for candidate in "$source_dir"/out/m2-dist.*; do
        [[ -d $candidate && -f $candidate/SHA256SUMS ]] || continue
        if [[ -z $dist || $candidate -nt $dist ]]; then
            dist=$candidate
        fi
    done
    [[ -n $dist ]] || abort "no completed dist for variant $v"
    if [[ -n $before ]] && grep -qxF -- "$dist" <<< "$before"; then
        abort "dist for variant $v is an old directory, not this build's: $dist"
    fi
    variant_dist=$source_dir/out/dist-$v
    rm -rf -- "$variant_dist"
    mv -- "$dist" "$variant_dist"
    ( cd -- "$variant_dist" && sha256sum -c SHA256SUMS )
    final_dists+=("$variant_dist")
done

rm -f -- "$marker"

for variant_dist in "${final_dists[@]}"; do
    echo "dist ($(basename -- "$variant_dist")): $variant_dist"
    ls -lh -- "$variant_dist"
done
echo "===== ${OPENWSA_COMPLETE_MARKER:-build complete} $(date -Is) ====="
