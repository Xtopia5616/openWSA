#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Inject a user-supplied libndk_translation package into a local OpenWSA media
# directory using single-partition repackaging (ADR-0004 C2).
#
# OpenWSA does NOT distribute libndk_translation. Users supply their own bundle,
# optionally pinned with --sha256, and this script verifies, injects into system,
# re-signs vbmeta, and enables --native-bridge libndk via prepare-whp / bootconfig.
set -euo pipefail

usage() {
    cat <<'EOF'
Usage: tools/compat/install-libndk.sh --media MEDIA_DIR --host-tools CVD_BIN_DIR \
           --bundle LIBNDK_TAR_OR_DIR [--sha256 EXPECTED_HEX] [--keys KEY_DIR] [--out OUT_DIR]
EOF
}

media_dir=
host_tools=
bundle=
expected_sha=
key_dir=
out_dir=

while [[ $# -gt 0 ]]; do
    case $1 in
        --media) media_dir=$2; shift 2 ;;
        --host-tools) host_tools=$2; shift 2 ;;
        --bundle) bundle=$2; shift 2 ;;
        --sha256) expected_sha=$2; shift 2 ;;
        --keys) key_dir=$2; shift 2 ;;
        --out) out_dir=$2; shift 2 ;;
        -h|--help) usage; exit 0 ;;
        *) echo "Unknown argument: $1" >&2; usage >&2; exit 2 ;;
    esac
done

[[ -n $media_dir && -n $host_tools && -n $bundle ]] || { usage >&2; exit 2; }
[[ -e $bundle ]] || { echo "libndk bundle not found: $bundle" >&2; exit 1; }

if [[ -n $expected_sha ]]; then
    [[ -f $bundle ]] || { echo "--sha256 requires a file bundle: $bundle" >&2; exit 1; }
    actual_sha=$(sha256sum -- "$bundle" | cut -d ' ' -f 1)
    [[ $actual_sha == "${expected_sha,,}" ]] || {
        echo "SHA-256 mismatch: expected $expected_sha, got $actual_sha" >&2
        exit 1
    }
fi

work=$(mktemp -d "${TMPDIR:-/tmp}/openwsa-libndk.XXXXXX")
trap 'rm -rf -- "$work"' EXIT

if [[ -d $bundle ]]; then
    src_root=$bundle
else
    mkdir -p -- "$work/extract"
    case $bundle in
        *.tar.gz|*.tgz) tar -xzf "$bundle" -C "$work/extract" ;;
        *.zip) unzip -q "$bundle" -d "$work/extract" ;;
        *) echo "Unsupported bundle format (expected directory, .tar.gz, or .zip): $bundle" >&2; exit 1 ;;
    esac
    src_root=$work/extract
fi

main_so=$(find "$src_root" -name 'libndk_translation.so' -print -quit)
[[ -n $main_so ]] || {
    echo "libndk_translation.so not found inside $bundle" >&2
    exit 1
}

overlay=$work/system_overlay
mkdir -p -- "$overlay/lib64"
cp -- "$main_so" "$overlay/lib64/libndk_translation.so"
while IFS= read -r -d '' proxy_so; do
    cp -- "$proxy_so" "$overlay/lib64/"
done < <(find "$src_root" -name 'libndk_translation_proxy_*.so' -print0)

repo_root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
repack_args=(
    --media "$media_dir"
    --host-tools "$host_tools"
    --partition system
    --overlay "$overlay"
)
[[ -z $key_dir ]] || repack_args+=(--keys "$key_dir")
[[ -z $out_dir ]] || repack_args+=(--out "$out_dir")

bash "$repo_root/image/repack-partition.sh" "${repack_args[@]}"
printf 'Installed libndk_translation into system partition. Boot with: openwsa run --native-bridge libndk\n'
