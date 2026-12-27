#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Final freeze round: build the `user` and `userdebug` variants (or the subset named
# in OPENWSA_VARIANTS) with every gate the final-image plan requires, then leave the
# dists in out/dist-<variant> for tools/cloud/fetch-dist.py.
#
# Run it as the builder user, detached, so the instance can be disconnected:
#
#   su - builder -c 'setsid nohup /data/builder/openwsa/tools/cloud/final-build.sh >/dev/null 2>&1 &'
#
# The instance is prepared once with tools/cloud/prep-build-host.sh; the AOSP tree is
# synced with OPENWSA_DIGITALIS_SOURCE=1. Re-running resumes an interrupted build.
#
# Environment overrides:
#   OPENWSA_REPO         repo checkout on the build machine (/data/builder/openwsa)
#   OPENWSA_AOSP_DIR     AOSP checkout (/data/builder/openwsa-aosp17)
#   OPENWSA_KERNEL_DIST  kernel.sh dist directory (/data/builder/kernel-dist)
#   OPENWSA_AGENT_DIR    make-agent-prebuilts.ps1 output (/data/builder/agent-prebuilts)
#   OPENWSA_LOG_DIR      log directory (/data/builder/logs)
#   OPENWSA_LOG          full log path ($OPENWSA_LOG_DIR/build-final.log)
#   OPENWSA_MICROG_CACHE microG APK cache (/data/builder/microg-cache)
#   OPENWSA_BUILD_JOBS   ninja parallelism (fixed at 4 unless overridden)
#   OPENWSA_MIN_FREE_GIB fail a cold build below this much free space (default 300
#                        for both variants, 150 for a single-variant run)
#   OPENWSA_MIN_FREE_RESUME_GIB  same for a resume with an existing out/ (default 80)
#   OPENWSA_VARIANTS     comma-separated subset of `user,userdebug` (default both).
#                        A machine without a cloud instance runs the variants one at
#                        a time through tools/cloud/final-build-local.sh, because
#                        two sets of out/ (232 GB) plus the ~230 GB source tree do
#                        not fit on a 512 GB disk.
set -euo pipefail

REPO=${OPENWSA_REPO:-/data/builder/openwsa}
SRC=${OPENWSA_AOSP_DIR:-/data/builder/openwsa-aosp17}
KDIST=${OPENWSA_KERNEL_DIST:-/data/builder/kernel-dist}
AGENT=${OPENWSA_AGENT_DIR:-/data/builder/agent-prebuilts}
LOGDIR=${OPENWSA_LOG_DIR:-/data/builder/logs}
LOG=${OPENWSA_LOG:-$LOGDIR/build-final.log}
PRODUCT=${OPENWSA_PRODUCT:-openwsa_x86_64}
IMAGE_VERSION=${OPENWSA_IMAGE_VERSION:-1.1.0}
MIN_FREE_GIB=${OPENWSA_MIN_FREE_GIB:-}
IFS=, read -r -a VARIANTS <<< "${OPENWSA_VARIANTS:-user,userdebug}"
[[ ${#VARIANTS[@]} -gt 0 ]] || { echo 'OPENWSA_VARIANTS is empty' >&2; exit 1; }
for variant in "${VARIANTS[@]}"; do
    case $variant in
        user|userdebug|eng) ;;
        *) echo "unknown variant '$variant' in OPENWSA_VARIANTS" >&2; exit 1 ;;
    esac
done
# Two variants keep both sets of out/ alive (232 GB), so the cold build needs the
# full headroom. A single-variant run only ever owns one set (116 GB) plus its own
# dist, which is what makes a sequential freeze round possible on a 512 GB disk.
if [[ -z $MIN_FREE_GIB ]]; then
    if [[ ${#VARIANTS[@]} -gt 1 ]]; then MIN_FREE_GIB=300; else MIN_FREE_GIB=150; fi
fi

# 16-core / 64 GB instances OOM with the default ninja parallelism: every r8 job
# reserves about 4 GB and eight of them push the machine into minutes-long reclaim
# stalls. The plan fixes 4. ccache is mandatory: build-image.sh turns it on and
# aosp17.sh dies without the binary, so it must never be a silent decision.
export OPENWSA_BUILD_JOBS=${OPENWSA_BUILD_JOBS:-4}
export OPENWSA_CCACHE=${OPENWSA_CCACHE:-1}
export OPENWSA_MICROG_CACHE=${OPENWSA_MICROG_CACHE:-/data/builder/microg-cache}
# Rename the inner banner so fetch-dist does not treat the two-variant build as finished
# before the per-variant assertions below run; it waits for this script's own marker.
export OPENWSA_COMPLETE_MARKER="build-image complete"
# The freeze image must contain ARM translation, microG and the agent; a missing
# stage artifact otherwise only prints a note and ships a silently reduced image.
export OPENWSA_REQUIRE_DIGITALIS=1
export OPENWSA_REQUIRE_AGENT=1
export OPENWSA_REQUIRE_MICROG=1
# Both variants need cvd-host_package.tar.gz in their own dist.
unset OPENWSA_SKIP_HOST_PACKAGE

fail() {
    # fetch-dist only sees the marker; an explicit exit does not fire the ERR trap.
    echo "$*" >&2
    echo "===== ABORTED $(date -Is) ==="
    exit 1
}

install -d "$LOGDIR"
cd "$REPO" || fail "repo checkout not found: $REPO"
exec >>"$LOG" 2>&1
trap 'echo "===== ABORTED $(date -Is) ====="' ERR

echo "===== final build start $(date -Is) ====="
echo "repo=$REPO src=$SRC kernel=$KDIST agent=$AGENT product=$PRODUCT"
echo "variants=${VARIANTS[*]} jobs=$OPENWSA_BUILD_JOBS ccache=$OPENWSA_CCACHE"
if git -C "$REPO" rev-parse --git-dir >/dev/null 2>&1; then
    echo "repo head: $(git -C "$REPO" log --oneline -1)"
    if [[ -n $(git -C "$REPO" status --porcelain 2>/dev/null) ]]; then
        echo "WARNING: repo working tree is dirty; the build uses the files as uploaded"
    fi
else
    echo "repo head: no git metadata (tree uploaded as files)"
fi
df -hP "$(dirname "$SRC")" | tail -1

echo "--- preconditions ---"
[[ -d $SRC/.repo ]] || fail "no AOSP checkout at $SRC (repo sync first)"
# Serialise final-build invocations and keep a second one from resetting the projects a
# running build is using. The lock is released just before build-image.sh takes it.
exec 8>"$SRC/.openwsa-build.lock"
flock -n 8 || fail "another build is already running for $SRC"
[[ -d $KDIST ]] || fail "no kernel dist at $KDIST (upload image/kernel.sh output)"
[[ -d $AGENT ]] || fail "no agent prebuilts at $AGENT (upload make-agent-prebuilts.ps1 output)"
[[ -d $REPO/image/device/openwsa_x86_64 ]] || fail "device tree missing under $REPO"
[[ -d $REPO/image/patches ]] || fail "image/patches missing under $REPO; the camera neverallow patch would not be applied"

for tool in ccache flock lz4 python3 git sha256sum; do
    command -v "$tool" >/dev/null 2>&1 || fail "missing tool '$tool' (run tools/cloud/prep-build-host.sh --apply)"
done

# The kernel dist is the one checked by image/kernel.sh verify inside build-image.sh;
# check the files stage_kernel() requires so a truncated upload fails now instead of
# after the stage step.
for entry in bzImage kernel-release.txt kernel.config modules.builtin; do
    [[ -f $KDIST/$entry ]] || fail "kernel dist is missing $entry"
done
compgen -G "$KDIST/*.ko" >/dev/null || fail "kernel dist has no virtual-device modules"
compgen -G "$KDIST/system_dlkm/*.ko" >/dev/null || fail "kernel dist has no GKI modules under system_dlkm/"

# The agent APK must match the prebuilt bundle's own hash; a stale package otherwise
# keeps building, and the image then ships an agent from an earlier round.
( cd "$AGENT" && sha256sum -c --quiet SHA256SUMS ) || fail "agent prebuilts do not match SHA256SUMS"
grep -q 'levelFrom=none' "$AGENT/sepolicy/seapp_contexts" ||
    fail 'AGENT POLICY STALE: seapp_contexts lacks levelFrom=none'
for artifact in openwsa-agent.apk Android.bp openwsa-agent-prebuilts.mk; do
    [[ -f $AGENT/$artifact ]] || fail "agent prebuilts are missing $artifact"
done

# Version and the files this round adds. These are the checks that would otherwise
# only fail at boot acceptance, after the instance has been paid for.
grep -Fq "ro.openwsa.image.version=$IMAGE_VERSION" image/device/openwsa_x86_64/openwsa_x86_64.mk ||
    fail "device tree does not set ro.openwsa.image.version=$IMAGE_VERSION"
for file in \
    image/device/openwsa_x86_64/external_camera_config.xml \
    image/device/openwsa_x86_64/openwsa.rc \
    guest/sharefs/Android.bp \
    guest/sharefs/openwsa_sharefs.cpp \
    guest/sharefs/sepolicy/openwsa_sharefs.te \
    image/patches/system/sepolicy/0001-openwsa-agent-video-device.patch \
    image/microg/microg.lock.json; do
    [[ -f $file ]] || fail "missing file required by the final image: $file"
done
grep -Fq 'com.google.emulated.camera.provider.hal.v4l2' image/device/openwsa_x86_64/BoardConfig.mk ||
    fail 'BoardConfig.mk does not switch the camera provider to the .v4l2 variant'
grep -Fq 'androidboot.openwsa.native_bridge' image/prepare-whp.py ||
    fail 'prepare-whp.py does not write the androidboot.openwsa.native_bridge switch'
grep -Fq 'ro.boot.openwsa.native_bridge' image/device/openwsa_x86_64/openwsa.rc ||
    fail 'openwsa.rc does not configure ro.dalvik.vm.native.bridge from bootconfig'
grep -Fq 'mount binfmt_misc binfmt_misc /proc/sys/fs/binfmt_misc' image/device/openwsa_x86_64/openwsa.rc ||
    fail 'openwsa.rc does not mount binfmt_misc (berberis.rc gates its mount on a property written later)'
grep -Fq 'eth0;*;;1' image/patches/device/google/cuttlefish/0003-openwsa-report-transport-wifi.patch ||
    fail 'unmetered Wi-Fi reporting patch is missing'
for codec in avc hevc vp9 av1; do
    grep -q "libcodec2_soft_openwsa_${codec}dec" guest/codec2/Android.bp ||
        fail "guest/codec2/Android.bp does not build the ${codec} decoder"
done

# Digitalis is a sync-time decision; a tree synced without it cannot be fixed by
# staging later, and OPENWSA_REQUIRE_DIGITALIS would fail preflight after the
# expensive stage. Catch it here.
[[ -f $SRC/.repo/local_manifests/openwsa-digitalis.xml ]] ||
    fail "AOSP tree was synced without OPENWSA_DIGITALIS_SOURCE=1 (missing local manifest)"
[[ -d $SRC/frameworks/libs/binary_translation ]] ||
    fail "Digitalis source is not in the AOSP tree; resync with OPENWSA_DIGITALIS_SOURCE=1"

# A hard stop during a patched compile check leaves the checkout dirty and the next
# preflight fails at git apply --check. build-image.sh repairs this too when its
# interrupted marker is present; doing it here makes a deliberate rerun safe as well.
patch_projects=()
patch_root=$(realpath -m -- "$REPO/image/patches")
while IFS= read -r dir; do
    rel=${dir#"$patch_root"/}
    if [[ $rel != "$dir" && -n $rel ]]; then
        patch_projects+=("$rel")
    fi
done < <(find "$patch_root" -type f -name '*.patch' -printf '%h\n' | sort -u)
if [[ -d $REPO/image/microg/patches ]]; then
    patch_projects+=(frameworks/base)
fi
# decouple_native_bridge_props() rewrites this project for the NativeBridge switch.
patch_projects+=(frameworks/libs/binary_translation)
declare -A restored=()
for proj in "${patch_projects[@]}"; do
    [[ -d $SRC/$proj/.git ]] || continue
    [[ -z ${restored[$proj]:-} ]] || continue
    restored[$proj]=1
    if [[ -n $(git -C "$SRC/$proj" status --porcelain 2>/dev/null) ]]; then
        echo "restoring patched project: $proj"
        git -C "$SRC/$proj" reset --hard -q
        git -C "$SRC/$proj" clean -fdq
    fi
done

# A thin data disk fills up mid-build and the only way back is a full resync. A cold
# two-variant build needs ~232 GB for out/ plus two dists, so require the full headroom
# then; a resume already owns that space and only needs room for the remaining deltas.
free_gib=$(df -Pk "$SRC" | awk 'NR==2 {print int($4 / 1024 / 1024)}')
if [[ -d $SRC/out ]]; then
    min_free=${OPENWSA_MIN_FREE_RESUME_GIB:-80}
    echo "free space on the source disk: ${free_gib} GiB (resume: existing out/, need >= ${min_free} GiB)"
else
    min_free=$MIN_FREE_GIB
    echo "free space on the source disk: ${free_gib} GiB (cold build, need >= ${min_free} GiB)"
fi
(( free_gib >= min_free )) ||
    fail "only ${free_gib} GiB free on $SRC, need at least ${min_free} GiB (prune old dists/out or grow the data disk)"

# Ubuntu 24.04 restricts unprivileged user namespaces; every compile then prints
# "Build sandboxing disabled" and the Trusty target fails on nsjail. sysctl may be
# absent on older kernels, where the check is a no-op.
userns=$(sysctl -n kernel.apparmor_restrict_unprivileged_userns 2>/dev/null || echo 0)
[[ $userns == 0 ]] ||
    fail "kernel.apparmor_restrict_unprivileged_userns=$userns (run tools/cloud/prep-build-host.sh --apply)"
clone=$(sysctl -n kernel.unprivileged_userns_clone 2>/dev/null || echo 1)
[[ $clone == 1 ]] || fail "kernel.unprivileged_userns_clone=$clone (run tools/cloud/prep-build-host.sh --apply)"

echo "preconditions ok"

# Release the final-build lock: build-image.sh takes the same lock for the build itself.
flock -u 8
exec 8>&-

echo "--- stage + preflight(--soong) + build: ${VARIANTS[*]} ---"
# --force-stage re-runs stage and preflight even after an interruption. That costs a
# few minutes on a resume but guarantees the uploaded agent prebuilts, codec2 sources
# and device tree are in the tree, which is the failure this round cannot afford.
bash "$REPO/tools/cloud/build-image.sh" --force-stage --variants "$(IFS=,; echo "${VARIANTS[*]}")" \
    --source "$SRC" --kernel-dist "$KDIST" --agent "$AGENT" --product "$PRODUCT"

echo "--- per-variant assertions ---"
for variant in "${VARIANTS[@]}"; do
    dist=$SRC/out/dist-$variant
    echo "== $variant: $dist =="
    [[ -d $dist ]] || fail "MISSING dist for $variant"
    ( cd "$dist" && sha256sum -c SHA256SUMS ) || fail "dist checksums failed for $variant"
    compgen -G "$dist/*.zip" >/dev/null || fail "no image ZIP in $dist"
    [[ -f $dist/cvd-host_package.tar.gz ]] || fail "no cvd-host_package.tar.gz in $dist"
    [[ -f $dist/source-manifest.xml ]] || fail "no source-manifest.xml in $dist"
    ls -lh "$dist"
done

echo "--- collect ---"
for variant in "${VARIANTS[@]}"; do
    echo "dist ($variant): $SRC/out/dist-$variant"
done
if [[ ${#VARIANTS[@]} -gt 1 ]]; then
    cat <<EOF
Pulling is done from the local machine (the instance is left running for it):
  python tools/cloud/fetch-dist.py --log $LOG --dest .artifacts/image-final \\
      --seed-bundle .artifacts/image-final/seed-bundle.tar.gz --stop
EOF
else
    echo "Single-variant run: dists stay in out/dist-<variant>; on a local machine leave"
    echo "enough space for the next variant, or let final-build-local.sh park and prune."
fi

echo "===== final build complete $(date -Is) ====="
