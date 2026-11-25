#!/usr/bin/env python3
"""列出 Cuttlefish initrd 的结构与 cpio 条目，供改写 initrd 时定位。

Cuttlefish 的 initrd 由若干段 legacy LZ4 流拼接而成，每段是
`[魔数 02 21 4c 18][块长 u32][块]... [块长 0]`，最后接 bootconfig 段
`[文本][size u32][checksum u32]["#BOOTCONFIG\n"]`。`tools/m0/initrd-bootconfig.py`
只改 bootconfig；要往 initrd 里加文件，得先按段解压、合并 cpio、重新压缩。

用法：

    python tools/m0/initrd-list.py .m0/prepared-hvc/initrd-ttyS0.img
"""
import struct
import sys

import lz4.block

LZ4_MAGIC = b"\x02\x21\x4c\x18"
BOOTCONFIG_MAGIC = b"#BOOTCONFIG\n"
BLOCK_MAX = 8 * 1024 * 1024


def split_bootconfig(data: bytes) -> tuple[bytes, int, int, bytes]:
    """返回 (lz4 部分, bootconfig 大小, checksum, bootconfig 文本)。"""
    if data[-len(BOOTCONFIG_MAGIC):] != BOOTCONFIG_MAGIC:
        raise SystemExit("尾部没有 #BOOTCONFIG 标记，这可能不是 Cuttlefish 的 initrd")
    size = struct.unpack("<I", data[-20:-16])[0]
    checksum = struct.unpack("<I", data[-16:-12])[0]
    start = len(data) - 20 - size
    text = data[start: len(data) - 20]
    if (sum(text) & 0xFFFFFFFF) != checksum:
        raise SystemExit("bootconfig checksum 不匹配，这可能不是 Cuttlefish 的 initrd")
    return data[:start], size, checksum, text


def decompress_frames(prefix: bytes) -> bytes:
    out = bytearray()
    pos = 0
    frames = 0
    while pos + 4 <= len(prefix):
        if prefix[pos: pos + 4] != LZ4_MAGIC:
            print(f"偏移 {pos} 处不是 legacy LZ4 魔数，停止（{prefix[pos:pos + 8].hex()}）")
            break
        pos += 4
        frames += 1
        while pos + 4 <= len(prefix):
            # 段与段之间可以没有 0 长度终止块，直接接下一段的魔数。
            if prefix[pos: pos + 4] == LZ4_MAGIC:
                break
            csize = struct.unpack("<I", prefix[pos: pos + 4])[0]
            pos += 4
            if csize == 0:
                continue
            if pos + csize > len(prefix):
                print(f"块长 {csize} 超出剩余数据，停止")
                return bytes(out)
            block = prefix[pos: pos + csize]
            pos += csize
            out += lz4.block.decompress(block, uncompressed_size=BLOCK_MAX)
    print(f"LZ4：{frames} 段，用掉 {pos} / {len(prefix)} 字节，解出 {len(out)} 字节")
    return bytes(out)


def list_cpio(data: bytes) -> None:
    entries = []
    off = 0
    while off + 110 <= len(data):
        magic = data[off: off + 6]
        if magic not in (b"070701", b"070702"):
            print(f"偏移 {off} 处 cpio 魔数不对（{data[off:off + 16].hex()}），停止")
            break
        fields = [int(data[off + 6 + i * 8: off + 14 + i * 8], 16) for i in range(13)]
        mode, filesize, namesize = fields[1], fields[6], fields[11]
        name = data[off + 110: off + 110 + namesize - 1].decode("utf-8", "replace")
        header = 110 + namesize
        header += (-header) % 4
        entries.append((name, filesize, mode))
        off += header + filesize
        off += (-off) % 4
        if name == "TRAILER!!!":
            break
    print(f"cpio：{len(entries)} 个条目")
    for name, filesize, mode in entries:
        print(f"{mode:07o} {filesize:9d} {name}")


def main() -> int:
    path = sys.argv[1] if len(sys.argv) > 1 else r".m0\prepared-hvc\initrd-ttyS0.img"
    data = open(path, "rb").read()
    prefix, size, checksum, text = split_bootconfig(data)
    print(f"文件 {len(data)} 字节，bootconfig {size} 字节，checksum {checksum}")
    print(f"bootconfig 前 120 字节：{text[:120]!r}")
    list_cpio(decompress_frames(prefix))
    return 0


if __name__ == "__main__":
    sys.exit(main())
