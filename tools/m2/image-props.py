#!/usr/bin/env python3
"""从 prepare-whp 产出的 initrd.img 读镜像属性，供 user 变体验收使用。

user 构建是 ro.debuggable=0：init 不启动 ttyS0 的 console shell，镜像里也没有 su，
所以 `getprop` / OWPROBE 那套在客机里跑不起来。属性改为从镜像自身的 ramdisk 读：
initrd.img = vendor ramdisk + 模块 overlay + init ramdisk + bootconfig，各段里的
prop.default 就是客机启动时加载的属性；veritymode 等来自 bootconfig（由 vbmeta 生成）。
"""

import argparse
import importlib.util
import json
import struct
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def load_prepare_whp():
    spec = importlib.util.spec_from_file_location('prepare_whp', ROOT / 'image' / 'prepare-whp.py')
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def cpio_members(raw):
    pos = 0
    while pos + 110 <= len(raw):
        if raw[pos:pos + 6] not in (b'070701', b'070702'):
            break
        header = raw[pos:pos + 110]
        fields = [int(header[6 + i * 8:14 + i * 8], 16) for i in range(13)]
        size, name_size = fields[6], fields[11]
        name = raw[pos + 110:pos + 110 + name_size - 1].decode('utf-8', 'replace')
        start = (pos + 110 + name_size + 3) & ~3
        yield name, raw[start:start + size]
        pos = (start + size + 3) & ~3
        if name == 'TRAILER!!!':
            break


def parse_props(text):
    props = {}
    for line in text.splitlines():
        line = line.strip()
        if not line or line.startswith('#') or '=' not in line:
            continue
        key, value = line.split('=', 1)
        props[key.strip()] = value.strip()
    return props


def read_bootconfig(data):
    marker = b'#BOOTCONFIG\n'
    idx = data.rfind(marker)
    if idx < 0:
        return {}
    size, checksum = struct.unpack('<II', data[idx - 8:idx])
    body = data[idx - 8 - size:idx - 8]
    if (sum(body) & 0xffffffff) != checksum:
        raise SystemExit('bootconfig 校验失败：%s' % marker)
    config = {}
    for line in body.decode('utf-8', 'replace').splitlines():
        line = line.strip()
        if line and '=' in line:
            key, value = line.split('=', 1)
            config[key.strip()] = value.strip()
    return config


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--initrd', required=True, type=Path, help='prepare-whp 产出的 initrd.img')
    parser.add_argument('--json', required=True, type=Path, help='输出 JSON 路径')
    args = parser.parse_args()

    prepare_whp = load_prepare_whp()
    data = args.initrd.read_bytes()
    raw = prepare_whp.read_ramdisk(args.initrd)

    props = {}
    prop_files = []
    for name, content in cpio_members(raw):
        if name in ('prop.default', 'default.prop'):
            prop_files.append(name)
            props.update(parse_props(content.decode('utf-8', 'replace')))

    bootconfig = read_bootconfig(data)
    fingerprint_key = 'ro.build.fingerprint'
    if fingerprint_key not in props:
        fingerprint_key = 'ro.product.build.fingerprint'

    selinux = 'permissive' if bootconfig.get('androidboot.selinux') == 'permissive' else 'enforcing'

    result = {
        'sdk': props.get('ro.build.version.sdk'),
        'release': props.get('ro.build.version.release'),
        'build_id': props.get('ro.build.id'),
        'build_type': props.get('ro.build.type'),
        'debuggable': props.get('ro.debuggable'),
        'fingerprint': props.get(fingerprint_key),
        'fingerprint_key': fingerprint_key,
        'veritymode': bootconfig.get('androidboot.veritymode'),
        'selinux': selinux,
        'vbmeta_digest': bootconfig.get('androidboot.vbmeta.digest'),
        'bootconfig': {k: v for k, v in bootconfig.items() if k.startswith('androidboot.')},
        'prop_default_members': prop_files,
    }
    args.json.write_text(json.dumps(result, indent=2, ensure_ascii=False) + '\n', encoding='utf-8')
    print(json.dumps({k: result[k] for k in ('sdk', 'build_type', 'debuggable', 'fingerprint', 'veritymode', 'selinux')},
                     ensure_ascii=False))


if __name__ == '__main__':
    main()
