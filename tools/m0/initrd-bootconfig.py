#!/usr/bin/env python3
r"""改写 initrd 尾部 bootconfig 里的 androidboot 参数。

Cuttlefish 镜像把 androidboot.* 写在 initrd 末尾的 bootconfig 段里：

    [initrd 数据][bootconfig 文本][size: uint32 LE][checksum: uint32 LE]["#BOOTCONFIG\n"]

kernel 先应用 bootconfig，再应用命令行；同名参数以先出现的为准，所以命令行里的
`androidboot.console=hvc0` 压不过 bootconfig 里的 `ttyS0`。要让 console shell 换到
virtio-console（Windows 上只有它有可用的输入路径），只能改 bootconfig 本身。

checksum 是 bootconfig 文本的逐字节求和（低 32 位）。`--set` 用来改键，长度变了会
重算 size 与 checksum。

    python initrd-bootconfig.py --in initrd.img --out initrd-hvc.img \
        --set androidboot.console=hvc0 --set androidboot.serialno=OPENWSA0001

只处理 initrd 末尾的 bootconfig 段；bootconfig.txt（unpack_bootimg 解出的可读副本）
不参与。
"""
import argparse
import struct
import sys

MAGIC = b"#BOOTCONFIG\n"


def read_bootconfig(data: bytes) -> tuple[bytes, bytes, bytes]:
    if len(data) < 20 or data[-len(MAGIC):] != MAGIC:
        raise SystemExit("initrd 末尾没有 bootconfig 段")
    size = struct.unpack("<I", data[-20:-16])[0]
    checksum = struct.unpack("<I", data[-16:-12])[0]
    start = len(data) - 20 - size
    if start < 0:
        raise SystemExit("bootconfig size 超出文件长度")
    body = data[start:len(data) - 20]
    if (sum(body) & 0xFFFFFFFF) != checksum:
        raise SystemExit(
            f"bootconfig checksum 不匹配（存的是 {checksum:#x}，算出来 "
            f"{(sum(body) & 0xFFFFFFFF):#x}）；这不是我们能识别的格式"
        )
    return data[:start], body, data[len(data) - 20:]


def set_key(text: str, key: str, value: str) -> str:
    lines = text.splitlines(keepends=True)
    prefix = key + " = "
    for i, line in enumerate(lines):
        if line.strip().startswith(key) and "=" in line:
            ending = "\r\n" if line.endswith("\r\n") else "\n"
            lines[i] = f'{prefix}"{value}"{ending}'
            return "".join(lines)
    raise SystemExit(f"bootconfig 里没有 {key}")


def add_key(text: str, key: str, value: str) -> str:
    """新增一个键；键已存在时按 `set_key` 覆盖。"""
    if any(
        line.strip().startswith(key) and "=" in line for line in text.splitlines()
    ):
        return set_key(text, key, value)
    if text and not text.endswith("\n"):
        text += "\n"
    return text + f'{key} = "{value}"\n'


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--in", dest="src", required=True)
    ap.add_argument("--out", dest="dst", required=True)
    ap.add_argument(
        "--set",
        action="append",
        default=[],
        metavar="KEY=VALUE",
        help="改一个已存在的 androidboot 键，可重复",
    )
    ap.add_argument(
        "--add",
        action="append",
        default=[],
        metavar="KEY=VALUE",
        help="新增或覆盖一个 androidboot 键，可重复",
    )
    args = ap.parse_args()

    data = open(args.src, "rb").read()
    prefix, body, _trailer = read_bootconfig(data)
    text = body.decode("utf-8")
    for item in args.set:
        if "=" not in item:
            raise SystemExit(f"--set 需要 KEY=VALUE：{item}")
        key, _, value = item.partition("=")
        text = set_key(text, key.strip(), value.strip())
    for item in args.add:
        if "=" not in item:
            raise SystemExit(f"--add 需要 KEY=VALUE：{item}")
        key, _, value = item.partition("=")
        text = add_key(text, key.strip(), value.strip())

    new_body = text.encode("utf-8")
    new_checksum = sum(new_body) & 0xFFFFFFFF
    out = prefix + new_body + struct.pack("<II", len(new_body), new_checksum) + MAGIC
    open(args.dst, "wb").write(out)
    print(
        f"bootconfig {len(body)} -> {len(new_body)} 字节，checksum "
        f"{new_checksum:#x}，initrd {len(data)} -> {len(out)} 字节：{args.dst}"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
