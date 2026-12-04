#!/usr/bin/env bash
# Batch-12 cloud build: the frozen image. Builds the `user` and `userdebug` variants from
# one source tree (ADR-0025) with the four host-decode Codec2 components, unmetered Wi-Fi
# reporting and the decoupled agent prebuilts. Runs as user builder on the build machine;
# re-running resumes an interrupted build.
#
#   su - builder -c 'setsid nohup /data/builder/b12-build.sh >/dev/null 2>&1 &'
set -euo pipefail

REPO=/data/builder/openwsa
SRC=/data/builder/openwsa-aosp17
KDIST=/data/builder/kernel-dist
AGENT=/data/builder/agent-prebuilts
LOGDIR=/data/builder/logs
LOG=$LOGDIR/build-b12.log
PRODUCT=openwsa_x86_64

export OPENWSA_BUILD_JOBS=4
export OPENWSA_CCACHE=1
export OPENWSA_MICROG_CACHE=/data/builder/microg-cache
export OPENWSA_REQUIRE_AGENT=1
export OPENWSA_REQUIRE_MICROG=1
export OPENWSA_REQUIRE_DIGITALIS=1
# The freeze package needs cvd-host_package.tar.gz next to both images.
unset OPENWSA_SKIP_HOST_PACKAGE

install -d "$LOGDIR"
cd "$REPO"
exec >>"$LOG" 2>&1
trap 'echo "===== ABORTED $(date -Is) ====="' ERR

echo "===== batch-12 build start $(date -Is) ====="
echo "repo head: $(git log --oneline -1)"
echo "repo=$REPO src=$SRC kernel=$KDIST agent=$AGENT jobs=$OPENWSA_BUILD_JOBS"
df -h /data | tail -1

# Preconditions that would otherwise silently produce a wrong freeze image.
echo "--- preconditions ---"
for f in guest/codec2/Android.bp guest/codec2/OpenWsaVideoDecoder.cpp; do
    [[ -f $f ]] || { echo "MISSING $f: local closure not deployed"; exit 1; }
done
for codec in avc hevc vp9 av1; do
    grep -q "libcodec2_soft_openwsa_${codec}dec" guest/codec2/Android.bp ||
        { echo "Android.bp does not build ${codec}"; exit 1; }
done
grep -q 'eth0;\*;;1' "$REPO/image/patches/device/google/cuttlefish/0003-openwsa-report-transport-wifi.patch" ||
    { echo 'Wi-Fi reporting patch missing'; exit 1; }
grep -q 'ro.openwsa.image.version=1.0.0' image/device/openwsa_x86_64/openwsa_x86_64.mk ||
    { echo 'image version property missing'; exit 1; }
grep -q 'levelFrom=none' "$AGENT/sepolicy/seapp_contexts" ||
    { echo 'AGENT POLICY STALE: seapp_contexts lacks levelFrom=none'; exit 1; }
( cd "$AGENT" && sha256sum -c --quiet SHA256SUMS ) ||
    { echo 'AGENT PREBUILTS STALE: openwsa-agent.apk does not match SHA256SUMS'; exit 1; }
echo "preconditions ok; agent apk $(sha256sum "$AGENT/openwsa-agent.apk" | cut -d' ' -f1)"

# A hard stop during the microG patch compile check leaves frameworks/base patched; the
# next preflight would fail on the dirty checkout.
echo "--- restore frameworks/base ---"
git -C "$SRC/frameworks/base" reset --hard -q || true
git -C "$SRC/frameworks/base" clean -fdq || true

echo "--- stage + preflight(--soong) + build: user, userdebug ---"
bash tools/cloud/build-image.sh --force-stage --variants user,userdebug \
    --source "$SRC" --kernel-dist "$KDIST" --agent "$AGENT"

echo "--- per-variant assertions ---"
for variant in user userdebug; do
    dist=$SRC/out/dist-$variant
    echo "== $variant: $dist =="
    [[ -d $dist ]] || { echo "MISSING dist for $variant"; exit 1; }
    ls -lh "$dist"
    ( cd "$dist" && sha256sum -c SHA256SUMS )
done

echo "===== batch-12 build complete $(date -Is) ====="
