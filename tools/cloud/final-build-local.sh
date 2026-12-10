#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Run the freeze round on a machine without a cloud build instance.
#
# A 512 GB disk cannot hold both variants at once: out/ is ~232 GB with both, the
# source tree is ~230 GB. This driver therefore calls final-build.sh once per
# variant -- every gate in it still runs -- and between variants moves the dist
# out of out/ and deletes out/. The price is that the second variant is a cold
# build; the gain is that no round trip and no cloud instance are involved.
#
#   bash tools/cloud/final-build-local.sh                 # user, then userdebug
#   OPENWSA_VARIANTS=userdebug bash tools/cloud/final-build-local.sh
#
# Before the first run this expects, next to the AOSP tree:
#   $OPENWSA_KERNEL_DIST   image/kernel.sh output        (default ~/openwsa-kernel-dist)
#   $OPENWSA_AGENT_DIR     make-agent-prebuilts.ps1 output (default ~/openwsa-agent-prebuilts)
#   $OPENWSA_MICROG_CACHE  verified microG APKs          (default ~/.cache/openwsa/microg;
#                                                         stage downloads them when absent)
# and a tree synced with OPENWSA_DIGITALIS_SOURCE=1.
#
# Dist parking defaults to ~/openwsa-dists and should be on the same VHDX, not on
# the Windows volume: moving 13 GB across the 9p mount for every variant is slow
# and eats the space the next build needs.
set -euo pipefail

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
src=${OPENWSA_AOSP_DIR:-$HOME/openwsa-aosp17}
park=${OPENWSA_DIST_PARK:-$HOME/openwsa-dists}
kdist=${OPENWSA_KERNEL_DIST:-$HOME/openwsa-kernel-dist}
agent=${OPENWSA_AGENT_DIR:-$HOME/openwsa-agent-prebuilts}
# final-build.sh otherwise falls back to the cloud path (/data/builder/microg-cache),
# which does not exist on a local WSL build host. Keep the local cache under $HOME.
microg=${OPENWSA_MICROG_CACHE:-$HOME/.cache/openwsa/microg}
logdir=${OPENWSA_LOG_DIR:-$HOME/openwsa-logs}
# Minimal headroom for one variant: out/ ~116 GB plus its dist and the tail of the
# build (the m2-dist directory is renamed, not copied, so this is the real peak).
need_gib=${OPENWSA_MIN_FREE_GIB:-150}
IFS=, read -r -a variants <<< "${OPENWSA_VARIANTS:-user,userdebug}"

[[ -d $src/.repo ]] || { echo "no AOSP checkout at $src (OPENWSA_AOSP_DIR)" >&2; exit 1; }
[[ -d $kdist ]] || { echo "no kernel dist at $kdist (OPENWSA_KERNEL_DIST)" >&2; exit 1; }
[[ -d $agent ]] || { echo "no agent prebuilts at $agent (OPENWSA_AGENT_DIR)" >&2; exit 1; }
install -d "$park" "$logdir"

for v in "${variants[@]}"; do
    free_gib=$(df -Pk "$src" | awk 'NR==2 {print int($4 / 1024 / 1024)}')
    echo "== $v: ${free_gib} GiB free (need ${need_gib} GiB) =="
    if (( free_gib < need_gib )); then
        echo "not enough space for $v: prune $park or $src/out first" >&2
        exit 1
    fi

    log=$logdir/build-final-$v.log
    echo "building $v -> $log"
    if ! OPENWSA_REPO=$root \
        OPENWSA_AOSP_DIR=$src \
        OPENWSA_KERNEL_DIST=$kdist \
        OPENWSA_AGENT_DIR=$agent \
        OPENWSA_MICROG_CACHE=$microg \
        OPENWSA_LOG_DIR=$logdir \
        OPENWSA_LOG=$log \
        OPENWSA_VARIANTS=$v \
            bash "$root/tools/cloud/final-build.sh"; then
        echo "===== $v failed; tail of $log =====" >&2
        tail -n 40 "$log" >&2 || true
        exit 1
    fi

    [[ -d $src/out/dist-$v ]] || { echo "no dist for $v under $src/out" >&2; exit 1; }
    rm -rf -- "${park:?}/$v"
    mv -- "$src/out/dist-$v" "$park/$v"
    ( cd -- "$park/$v" && sha256sum -c SHA256SUMS )
    echo "parked: $park/$v"

    # The next variant shares out/ and would need a second 116 GB; deleting it here
    # is what keeps the freeze round inside the disk. final-build.sh always passes
    # --force-stage, so the next run redoes stage and preflight anyway.
    if [[ ${OPENWSA_KEEP_OUT:-0} == 1 ]]; then
        echo "keeping $src/out (OPENWSA_KEEP_OUT=1)"
    else
        echo "removing $src/out ($(du -sh "$src/out" 2>/dev/null | cut -f1))"
        rm -rf -- "$src/out"
    fi
done

echo
echo "===== local final build complete ====="
for v in "${variants[@]}"; do
    echo "dist ($v): $park/$v"
    find "$park/$v" -maxdepth 1 -type f -printf '  %10s  %f\n' | sort -k2
done
echo "Copy the zips you want to keep out of $park before the next round: the VHDX does not shrink by itself."
