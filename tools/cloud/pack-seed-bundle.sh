#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Collect the "local offline seed bundle" (本地离线火种包) from an AOSP 17 build
# checkout before stopping the cloud instance. With this ~hundred-MB bundle,
# single-partition repackaging, vbmeta re-signing, NDK .so hotfixes, and
# user-provided libndk_translation injection run 100% locally in WSL2.
set -euo pipefail

usage() {
    cat <<'EOF'
Usage: tools/cloud/pack-seed-bundle.sh --source AOSP_DIR --out OUT_DIR [--product NAME]
                                      [--force] [--allow-partial]

Collects:
  - keys/        AOSP public product/APEX test keys (platform, testkey, media.swcodec, etc.)
  - sysroot/     AOSP 17 platform headers & device shared libraries (libc++.so, liblog.so, Codec2)
  - metadata/    super/vbmeta layout info & partition sizes from PRODUCT_OUT
  - partial.txt  optional items that were not found (empty when complete)
  - SHA256SUMS

Required items fail the run: the product/apex signing keys, misc_info.txt, super_empty.img
and the swcodec APEX keys are what local repackaging cannot work without. Optional ones
(sysroot libraries, file_contexts) are listed in partial.txt instead.

--force         allow --out to point at an existing non-seed directory
--allow-partial only warn when a required item is missing (the tarball is still written)
EOF
}

source_dir=${OPENWSA_AOSP_DIR:-$HOME/openwsa-aosp17}
out_dir=
product=openwsa_x86_64
force=0
allow_partial=0

while [[ $# -gt 0 ]]; do
    case $1 in
        --source) source_dir=$2; shift 2 ;;
        --out) out_dir=$2; shift 2 ;;
        --product) product=$2; shift 2 ;;
        --force) force=1; shift ;;
        --allow-partial) allow_partial=1; shift ;;
        -h|--help) usage; exit 0 ;;
        *) echo "Unknown argument: $1" >&2; usage >&2; exit 2 ;;
    esac
done

[[ -n $out_dir ]] || { echo "--out is required" >&2; usage >&2; exit 2; }
source_dir=$(realpath -m -- "$source_dir")
out_dir=$(realpath -m -- "$out_dir")

# This is the only script here that recursively deletes from the build machine; a typo
# like --out /data/builder or --out $HOME must stop before rm -rf runs. Both the source
# tree and every directory above it are off limits (the parent holds the kernel dist,
# the agent prebuilts and the microG cache).
if [[ $out_dir == "/" || $out_dir == "$HOME" || $out_dir == "$source_dir" || $out_dir == "$source_dir"/* ]]; then
    echo "refusing --out $out_dir: it would delete the source tree or the home directory" >&2
    exit 2
fi
ancestor=$source_dir
while [[ $ancestor != "/" && $ancestor != "." ]]; do
    ancestor=$(dirname -- "$ancestor")
    if [[ $out_dir == "$ancestor" ]]; then
        echo "refusing --out $out_dir: it is an ancestor of the source tree" >&2
        exit 2
    fi
done
if [[ -e $out_dir && -n $(ls -A -- "$out_dir" 2>/dev/null) ]] &&
    [[ ! -f $out_dir/SHA256SUMS && ! -f $out_dir/partial.txt ]] && (( force == 0 )); then
    echo "refusing to delete the non-empty directory $out_dir (not a previous seed bundle); pass --force" >&2
    exit 2
fi

product_out=$source_dir/out/target/product/$product

[[ -d $source_dir/build/make/target/product/security ]] || {
    echo "Missing AOSP security keys under $source_dir" >&2
    exit 1
}

rm -rf -- "$out_dir"
mkdir -p -- "$out_dir/keys/product" "$out_dir/keys/apex" "$out_dir/sysroot/lib64" "$out_dir/sysroot/include" "$out_dir/metadata"
optional_missing=()

# 1. Public AOSP signing keys (for vbmeta, partition AVB, APK platform key, and APEX re-signing).
cp -a -- "$source_dir/build/make/target/product/security/." "$out_dir/keys/product/"
for apex_key_dir in \
    "$source_dir/frameworks/av/apex" \
    "$source_dir/system/apex" \
    "$source_dir/packages/modules"; do
    [[ -d $apex_key_dir ]] || continue
    while IFS= read -r -d '' f; do
        rel=${f#"$source_dir"/}
        mkdir -p -- "$out_dir/keys/apex/$(dirname -- "$rel")"
        cp -a -- "$f" "$out_dir/keys/apex/$rel"
    done < <(find "$apex_key_dir" -type f \( -name '*.pem' -o -name '*.pk8' -o -name '*.avbpubkey' -o -name '*.x509.pem' \) -print0)
done

# 2. Device-side shared libraries and platform headers for local NDK C++20 ABI-compatible builds.
#    Some of these moved into runtime APEXes in Android 17, so search those as well; a
#    missing library is reported in partial.txt instead of failing silently.
for lib in libc++.so liblog.so libcutils.so libutils.so libbase.so libcodec2.so libcodec2_vndk.so \
           libcodec2_soft_common.so libstagefright_foundation.so; do
    found=0
    for candidate in \
        "$product_out/system/lib64/$lib" \
        "$product_out/system_ext/lib64/$lib" \
        "$product_out/apex/com.android.runtime/lib64/$lib" \
        "$product_out/apex/com.android.media.swcodec/lib64/$lib"; do
        if [[ -f $candidate ]]; then
            cp -L -- "$candidate" "$out_dir/sysroot/lib64/"
            found=1
            break
        fi
    done
    if [[ $found == 0 ]]; then
        optional_missing+=("sysroot/lib64/$lib")
    fi
done

for inc_src in \
    "frameworks/av/media/codec2/core/include:codec2-core" \
    "frameworks/av/media/codec2/vndk/include:codec2-vndk" \
    "frameworks/av/media/codec2/components/base/include:codec2-base" \
    "frameworks/av/media/module/foundation/include:media-foundation" \
    "frameworks/native/libs/nativewindow/include:nativewindow" \
    "system/logging/liblog/include:liblog" \
    "system/core/include:system-core"; do
    src_rel=${inc_src%%:*}
    dst_name=${inc_src##*:}
    if [[ -d $source_dir/$src_rel ]]; then
        cp -a -- "$source_dir/$src_rel" "$out_dir/sysroot/include/$dst_name"
    else
        optional_missing+=("sysroot/include/$dst_name")
    fi
done

# 3. Partition layout & AVB metadata for offline single-partition repackaging.
for meta_file in \
    "$product_out/misc_info.txt" \
    "$product_out/super_empty.img" \
    "$product_out/system/etc/selinux/plat_file_contexts" \
    "$product_out/system_ext/etc/selinux/system_ext_file_contexts" \
    "$product_out/vendor/etc/selinux/vendor_file_contexts" \
    "$product_out/product/etc/selinux/product_file_contexts"; do
    if [[ -f $meta_file ]]; then
        cp -- "$meta_file" "$out_dir/metadata/"
    else
        optional_missing+=("metadata/$(basename -- "$meta_file")")
    fi
done

# 4. Required items: local repackaging is impossible without these, so a build that did
#    not produce them (or a wrong --product) fails here instead of shipping a bundle
#    that only looks complete.
required=(
    keys/product/platform.pk8
    keys/product/platform.x509.pem
    keys/apex/frameworks/av/apex/com.android.media.swcodec.pk8
    keys/apex/frameworks/av/apex/com.android.media.swcodec.x509.pem
    keys/apex/frameworks/av/apex/com.android.media.swcodec.pem
    metadata/misc_info.txt
    metadata/super_empty.img
)
required_missing=()
for item in "${required[@]}"; do
    [[ -e $out_dir/$item ]] || required_missing+=("$item")
done

{
    printf '# optional items not found (local repackaging still works; sysroot needs may\n'
    printf '# need a matching header/lib from the source tree)\n'
    printf '%s\n' "${optional_missing[@]}"
    if (( ${#required_missing[@]} > 0 )); then
        printf '# REQUIRED items not found:\n'
        printf '%s\n' "${required_missing[@]}"
    fi
} > "$out_dir/partial.txt"

if (( ${#optional_missing[@]} > 0 )); then
    printf 'Warning: %d optional item(s) missing, see partial.txt\n' "${#optional_missing[@]}" >&2
fi
if (( ${#required_missing[@]} > 0 )); then
    printf 'Missing required seed bundle items:\n' >&2
    printf '  %s\n' "${required_missing[@]}" >&2
    if [[ $allow_partial == 0 ]]; then
        echo "Refusing to write a partial seed bundle; pass --allow-partial to override" >&2
        exit 1
    fi
fi

(
    # Write the hash list outside the tree: a temp file inside $out_dir would be
    # picked up by the find that produces it.
    sums=$(mktemp)
    cd -- "$out_dir"
    find . -type f ! -name SHA256SUMS -print0 | LC_ALL=C sort -z | xargs -0 sha256sum -- > "$sums"
    mv -- "$sums" SHA256SUMS
)
tar -czf "${out_dir}.tar.gz" -C "$(dirname -- "$out_dir")" "$(basename -- "$out_dir")"
printf 'Seed bundle ready: %s (%s)\n' "${out_dir}.tar.gz" "$(du -sh -- "${out_dir}.tar.gz" | cut -f1)"
