#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Local WSL2 single-partition micro-repackaging & vbmeta re-signing (ADR-0004 C2).
#
# Replaces or overlays files inside one dynamic logical partition (system,
# system_ext, vendor, product) inside a Cuttlefish image ZIP or exported media
# directory, rebuilds the EROFS/ext4 image, repacks super.img, and re-signs
# vbmeta.img with AOSP testkeys while preserving dm-verity enforcing.
set -euo pipefail

usage() {
    cat <<'EOF'
Usage: image/repack-partition.sh --media MEDIA_DIR --host-tools CVD_BIN_DIR \
           --partition {system|system_ext|vendor|product} --overlay DIR \
           [--keys KEY_DIR] [--out OUT_MEDIA_DIR]

Requirements (in WSL2 + Cuttlefish host package bin/):
  - lpunpack, lpmake, avbtool, simg2img (or img2simg), mkfs.erofs (or e2fsdroid/mke2fs)
  - AOSP public test keys (testkey_rsa4096.pem / testkey_rsa2048.pem) from the seed bundle
EOF
}

media_dir=
host_tools=
partition=
overlay_dir=
key_dir=
out_dir=

while [[ $# -gt 0 ]]; do
    case $1 in
        --media) media_dir=$2; shift 2 ;;
        --host-tools) host_tools=$2; shift 2 ;;
        --partition) partition=$2; shift 2 ;;
        --overlay) overlay_dir=$2; shift 2 ;;
        --keys) key_dir=$2; shift 2 ;;
        --out) out_dir=$2; shift 2 ;;
        -h|--help) usage; exit 0 ;;
        *) echo "Unknown argument: $1" >&2; usage >&2; exit 2 ;;
    esac
done

[[ -n $media_dir && -n $host_tools && -n $partition && -n $overlay_dir ]] || {
    usage >&2
    exit 2
}
[[ $partition =~ ^(system|system_ext|vendor|product)$ ]] || {
    echo "Invalid partition: $partition" >&2
    exit 2
}

media_dir=$(realpath -m -- "$media_dir")
host_tools=$(realpath -m -- "$host_tools")
overlay_dir=$(realpath -m -- "$overlay_dir")
[[ -d $media_dir && -d $host_tools && -d $overlay_dir ]] || {
    echo "Input directory does not exist" >&2
    exit 1
}

export PATH="$host_tools:$PATH"
for tool in lpunpack lpmake avbtool mkfs.erofs; do
    command -v "$tool" >/dev/null 2>&1 || {
        echo "Missing required tool in PATH or --host-tools: $tool" >&2
        exit 1
    }
done

find_key() {
    local name=$1
    if [[ -n $key_dir && -f $key_dir/$name ]]; then
        printf '%s\n' "$key_dir/$name"
        return 0
    fi
    return 1
}

work=$(mktemp -d "${TMPDIR:-/tmp}/openwsa-repack.XXXXXX")
trap 'rm -rf -- "$work"' EXIT

# Locate super.img and vbmeta.img either directly (image dir) or under os/ (exported WHP dir).
super_src=$media_dir/super.img
vbmeta_src=$media_dir/vbmeta.img
is_whp_dir=0
if [[ ! -f $super_src && -d $media_dir/os ]]; then
    is_whp_dir=1
    super_src=$(find "$media_dir/os" -maxdepth 1 -name '*super*.img' | head -1)
    vbmeta_src=$(find "$media_dir/os" -maxdepth 1 -name '*vbmeta*.img' ! -name '*system*' ! -name '*vendor*' | head -1)
fi
[[ -f $super_src && -f $vbmeta_src ]] || {
    echo "Could not find super.img and vbmeta.img under $media_dir" >&2
    exit 1
}

super_raw=$work/super.raw.img
if python3 -c "import sys; sys.exit(0 if open(sys.argv[1], 'rb').read(4) == b'\\x3a\\xff\\x26\\xed' else 1)" "$super_src"; then
    simg2img "$super_src" "$super_raw"
else
    cp -- "$super_src" "$super_raw"
fi

unpack_dir=$work/partitions
mkdir -p -- "$unpack_dir"
lpunpack "$super_raw" "$unpack_dir"

part_img=$unpack_dir/${partition}_a.img
part_name=${partition}_a
if [[ ! -f $part_img ]]; then
    part_img=$unpack_dir/${partition}.img
    part_name=$partition
fi
[[ -f $part_img ]] || {
    echo "Partition image for $partition not found in super.img" >&2
    exit 1
}

# Extract filesystem tree (EROFS via fsck.erofs --extract, or debugfs/mount for ext4).
fs_root=$work/fs_root
mkdir -p -- "$fs_root"
if command -v fsck.erofs >/dev/null 2>&1 && fsck.erofs --extract="$fs_root" "$part_img" >/dev/null 2>&1; then
    fs_type=erofs
else
    mkdir -p -- "$work/mnt"
    sudo mount -o loop,ro "$part_img" "$work/mnt"
    cp -a -- "$work/mnt/." "$fs_root/"
    sudo umount "$work/mnt"
    fs_type=ext4
fi

# Overlay files onto extracted root, preserving permissions.
cp -a -- "$overlay_dir/." "$fs_root/"

new_part=$work/${part_name}.new.img
if [[ $fs_type == erofs ]]; then
    mkfs.erofs -zlz4hc,9 "$new_part" "$fs_root"
else
    size_bytes=$(stat -c '%s' "$part_img")
    truncate -s "$((size_bytes + 64 * 1024 * 1024))" "$new_part"
    mke2fs -t ext4 -d "$fs_root" -L "$partition" "$new_part"
    e2fsck -fy "$new_part" || true
    resize2fs -M "$new_part"
fi

# Re-sign AVB hashtree footer on the rebuilt partition if avbtool info_image shows one.
if avbtool info_image --image "$part_img" >/dev/null 2>&1; then
    avb_key=$(find_key testkey_rsa4096.pem || find_key testkey_rsa2048.pem || true)
    avb_algo=SHA256_RSA4096
    if [[ -n $avb_key && $avb_key == *2048* ]]; then
        avb_algo=SHA256_RSA2048
    fi
    avbtool erase_footer --image "$new_part" || true
    if [[ -n $avb_key ]]; then
        avbtool add_hashtree_footer --image "$new_part" --partition_name "$partition" \
            --algorithm "$avb_algo" --key "$avb_key" --do_not_generate_fec
    else
        avbtool add_hashtree_footer --image "$new_part" --partition_name "$partition" --do_not_generate_fec
    fi
fi
cp -- "$new_part" "$part_img"

# Rebuild super.img using lpmake.
super_size=$(stat -c '%s' "$super_raw")
lpmake_args=(
    --metadata-size 65536
    --super-name super
    --metadata-slots 2
    --device "super:${super_size}"
    --group "google_dynamic_partitions_a:${super_size}"
)
total_part_size=0
for img in "$unpack_dir"/*.img; do
    pname=$(basename -- "$img" .img)
    psize=$(stat -c '%s' "$img")
    [[ $psize -gt 0 ]] || continue
    total_part_size=$((total_part_size + psize))
    lpmake_args+=(--partition "${pname}:readonly:${psize}:google_dynamic_partitions_a" --image "${pname}=${img}")
done
lpmake_args+=(--output "$work/super.new.img")
if [[ $is_whp_dir == 0 ]]; then
    lpmake_args+=(--sparse)
fi
lpmake "${lpmake_args[@]}"

# Update vbmeta.img (and vbmeta_system.img if present) descriptors while preserving
# boot / init_boot / vendor_boot and peer logical partition descriptors.
vbmeta_out=$work/vbmeta.new.img
cp -- "$vbmeta_src" "$vbmeta_out"
vbmeta_sys_src=
if [[ $is_whp_dir == 1 ]]; then
    vbmeta_sys_src=$(find "$media_dir/os" -maxdepth 1 -name '*vbmeta_system*.img' | head -1)
elif [[ -f $media_dir/vbmeta_system.img ]]; then
    vbmeta_sys_src=$media_dir/vbmeta_system.img
fi
vbmeta_sys_out=$work/vbmeta_system.new.img

avb_root_key=$(find_key testkey_rsa4096.pem || find_key testkey_rsa2048.pem || true)
if [[ -n $avb_root_key ]]; then
    algo=SHA256_RSA4096
    [[ $avb_root_key != *2048* ]] || algo=SHA256_RSA2048

    declare -a root_include_imgs=()
    declare -a sys_include_imgs=()
    if [[ $is_whp_dir == 1 ]]; then
        for pattern in '*boot*.img'; do
            while IFS= read -r -d '' extra_img; do
                base_extra=$(basename -- "$extra_img")
                [[ $base_extra != *vbmeta* ]] || continue
                if avbtool info_image --image "$extra_img" >/dev/null 2>&1; then
                    root_include_imgs+=("$extra_img")
                fi
            done < <(find "$media_dir/os" -maxdepth 1 -name "$pattern" -print0)
        done
    else
        for extra_name in boot.img init_boot.img vendor_boot.img; do
            if [[ -f $media_dir/$extra_name ]] && avbtool info_image --image "$media_dir/$extra_name" >/dev/null 2>&1; then
                root_include_imgs+=("$media_dir/$extra_name")
            fi
        done
    fi

    for img in "$unpack_dir"/*.img; do
        pname=$(basename -- "$img" .img)
        base_pname=${pname%_a}
        base_pname=${base_pname%_b}
        if ! avbtool info_image --image "$img" >/dev/null 2>&1; then
            continue
        fi
        if [[ -n $vbmeta_sys_src && $base_pname =~ ^(system|system_ext|product)$ ]]; then
            sys_include_imgs+=("$img")
        else
            root_include_imgs+=("$img")
        fi
    done

    vbmeta_args=(--output "$vbmeta_out" --algorithm "$algo" --key "$avb_root_key")
    for inc in "${root_include_imgs[@]}"; do
        vbmeta_args+=(--include_descriptors_from_image "$inc")
    done

    if [[ -n $vbmeta_sys_src && ${#sys_include_imgs[@]} -gt 0 ]]; then
        sys_args=(--output "$vbmeta_sys_out" --algorithm "$algo" --key "$avb_root_key")
        for inc in "${sys_include_imgs[@]}"; do
            sys_args+=(--include_descriptors_from_image "$inc")
        done
        avbtool make_vbmeta_image "${sys_args[@]}"
        avbtool extract_public_key --key "$avb_root_key" --output "$work/vbmeta_sys.avbpubkey"
        ril=$(avbtool info_image --image "$vbmeta_src" | python3 -c '
import re, sys
text = sys.stdin.read()
m = re.search(r"Partition Name:\s+vbmeta_system\s*\n\s*Rollback Index Location:\s+(\d+)", text)
print(m.group(1) if m else "1")
')
        vbmeta_args+=(--chain_partition "vbmeta_system:${ril}:$work/vbmeta_sys.avbpubkey")
    fi

    avbtool make_vbmeta_image "${vbmeta_args[@]}"
fi

target_dir=${out_dir:-$media_dir}
if [[ $target_dir != "$media_dir" ]]; then
    mkdir -p -- "$target_dir"
    cp -a -- "$media_dir/." "$target_dir/"
fi
if [[ $is_whp_dir == 1 ]]; then
    cp -- "$work/super.new.img" "$(find "$target_dir/os" -maxdepth 1 -name '*super*.img' | head -1)"
    cp -- "$vbmeta_out" "$(find "$target_dir/os" -maxdepth 1 -name '*vbmeta*.img' ! -name '*system*' ! -name '*vendor*' | head -1)"
    if [[ -f $vbmeta_sys_out ]]; then
        cp -- "$vbmeta_sys_out" "$(find "$target_dir/os" -maxdepth 1 -name '*vbmeta_system*.img' | head -1)"
    fi
else
    cp -- "$work/super.new.img" "$target_dir/super.img"
    cp -- "$vbmeta_out" "$target_dir/vbmeta.img"
    if [[ -f $vbmeta_sys_out ]]; then
        cp -- "$vbmeta_sys_out" "$target_dir/vbmeta_system.img"
    fi
fi
printf 'Repackaged partition %s into %s (super bytes=%s)\n' "$partition" "$target_dir" "$total_part_size"
