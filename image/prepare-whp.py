#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Export a Cuttlefish instance assembled on Linux for crosvm direct boot on Windows."""

import argparse
import ast
import json
import re
import shutil
import struct
import subprocess
import tempfile
from pathlib import Path


COMPOSITE_MAGIC = b"composite_disk\x1d"
BOOTCONFIG_MAGIC = b"#BOOTCONFIG\n"
WRITABLE_IMAGES = {"misc.img", "userdata.img", "metadata.img", "factory_reset_protected.img"}
LZ4_LEGACY_MAGIC = b"\x02\x21\x4c\x18"
LZ4_LEGACY_BLOCK = 8 << 20
CPIO_NEWC_MAGIC = b"070701"
RAMDISK_MODULES = "lib/modules/"


def lz4_legacy_decompress(data: bytes) -> bytes:
    """Decompress concatenated LZ4 legacy frames, the format of Cuttlefish and Kleaf ramdisks."""
    try:
        import lz4.block
    except ImportError:
        return subprocess.run(["lz4", "-dc"], input=data, stdout=subprocess.PIPE, check=True).stdout
    out = bytearray()
    pos = 0
    while pos + 4 <= len(data):
        if data[pos:pos + 4] == LZ4_LEGACY_MAGIC:
            pos += 4
            continue
        size = struct.unpack_from("<I", data, pos)[0]
        if size == 0 or pos + 4 + size > len(data):
            break
        out += lz4.block.decompress(data[pos + 4:pos + 4 + size], uncompressed_size=LZ4_LEGACY_BLOCK)
        pos += 4 + size
    return bytes(out)


def lz4_legacy_compress(data: bytes) -> bytes:
    try:
        import lz4.block
    except ImportError:
        return subprocess.run(["lz4", "-l", "-12", "-c"], input=data, stdout=subprocess.PIPE, check=True).stdout
    out = bytearray(LZ4_LEGACY_MAGIC)
    for start in range(0, len(data), LZ4_LEGACY_BLOCK):
        block = lz4.block.compress(
            data[start:start + LZ4_LEGACY_BLOCK], mode="high_compression", compression=12, store_size=False
        )
        out += struct.pack("<I", len(block)) + block
    return bytes(out)


def read_ramdisk(path: Path) -> bytes:
    data = path.read_bytes()
    if data.startswith(LZ4_LEGACY_MAGIC):
        return lz4_legacy_decompress(data)
    if data.startswith(CPIO_NEWC_MAGIC):
        return data
    raise ValueError(f"Expected an LZ4 legacy or uncompressed cpio ramdisk: {path}")


def cpio_files(archive: bytes) -> dict[str, bytes]:
    """Return the regular files of concatenated newc archives. A later entry replaces an earlier one."""
    files = {}
    pos = 0
    while pos + 110 <= len(archive):
        if archive[pos:pos + 6] != CPIO_NEWC_MAGIC:
            if archive[pos] == 0:
                pos += 1
                continue
            raise ValueError(f"Unexpected data at cpio offset {pos}")
        fields = [int(archive[pos + 6 + 8 * i:pos + 14 + 8 * i], 16) for i in range(13)]
        mode, file_size, name_size = fields[1], fields[6], fields[11]
        name_start = pos + 110
        name = archive[name_start:name_start + name_size - 1].decode()
        data_start = (name_start + name_size + 3) & ~3
        if name != "TRAILER!!!" and mode & 0o170000 == 0o100000:
            files[name] = archive[data_start:data_start + file_size]
        pos = (data_start + file_size + 3) & ~3
    return files


def cpio_archive(files: dict[str, bytes]) -> bytes:
    out = bytearray()

    def entry(inode: int, mode: int, name: str, data: bytes) -> None:
        encoded = name.encode() + b"\0"
        fields = (inode, mode, 0, 0, 1, 0, len(data), 0, 0, 0, 0, len(encoded), 0)
        out.extend(CPIO_NEWC_MAGIC + b"".join(b"%08X" % value for value in fields) + encoded)
        out.extend(b"\0" * (-len(out) % 4))
        out.extend(data)
        out.extend(b"\0" * (-len(out) % 4))

    for inode, (name, data) in enumerate(sorted(files.items()), start=1):
        entry(inode, 0o100644, name, data)
    entry(0, 0, "TRAILER!!!", b"")
    return bytes(out)


def kernel_release(bzimage: Path) -> str:
    data = bzimage.read_bytes()
    if data[0x202:0x206] != b"HdrS":
        raise ValueError(f"Expected an x86 bzImage: {bzimage}")
    start = struct.unpack_from("<H", data, 0x20E)[0] + 0x200
    return data[start:data.index(b"\0", start)].split()[0].decode()


def modinfo(module: bytes) -> dict[str, list[str]]:
    """Read the .modinfo section of an ELF64 little-endian kernel module."""
    if module[:6] != b"\x7fELF\x02\x01":
        raise ValueError("Expected an ELF64 little-endian kernel module")
    shoff, = struct.unpack_from("<Q", module, 0x28)
    shentsize, shnum, shstrndx = struct.unpack_from("<HHH", module, 0x3A)

    def section(index: int) -> tuple[int, int, int]:
        name, _, _, _, offset, size = struct.unpack_from("<IIQQQQ", module, shoff + index * shentsize)
        return name, offset, size

    _, names_offset, _ = section(shstrndx)
    for index in range(shnum):
        name, offset, size = section(index)
        if module[names_offset + name:module.index(b"\0", names_offset + name)] == b".modinfo":
            info: dict[str, list[str]] = {}
            for item in module[offset:offset + size].split(b"\0"):
                if b"=" in item:
                    key, value = item.decode().split("=", 1)
                    info.setdefault(key, []).append(value)
            return info
    raise ValueError("No .modinfo section")


def module_name(file_name: str) -> str:
    return file_name.removesuffix(".ko").replace("-", "_")


def replace_ramdisk_modules(
    vendor_ramdisks: list[str], kernel_dist: Path, release: str, extra_modules: list[str]
) -> tuple[bytes, dict]:
    """Build a cpio overlay that swaps the vendor ramdisk modules for the ones in a Kleaf kernel dist.

    Appended after the vendor ramdisks, the overlay replaces each module file with the dist module of
    the same name, and rewrites modules.load, modules.dep and modules.alias. A module missing from the
    dist must be listed in the dist's modules.builtin, and is dropped from the lists.
    """
    ramdisk = {}
    for source in vendor_ramdisks:
        ramdisk.update(cpio_files(read_ramdisk(Path(source))))
    if RAMDISK_MODULES + "modules.load" not in ramdisk:
        raise ValueError("The vendor ramdisk has no lib/modules/modules.load")
    old_load = ramdisk[RAMDISK_MODULES + "modules.load"].decode().split()

    dist = {}
    for path in kernel_dist.rglob("*.ko"):
        if path.name in dist and dist[path.name].read_bytes() != path.read_bytes():
            raise ValueError(f"Two different {path.name} in {kernel_dist}")
        dist.setdefault(path.name, path)
    by_name = {module_name(name): name for name in dist}
    builtin = set()
    for path in kernel_dist.rglob("modules.builtin"):
        builtin.update(module_name(Path(line).name) for line in path.read_text().split())

    # Ramdisk module file names, in the order of the original modules.load, then the requested extras.
    wanted = [name for name in old_load if name in dist]
    dropped = [name for name in old_load if name not in dist]
    unknown = [name for name in dropped if module_name(name) not in builtin]
    if unknown:
        raise ValueError(f"Not in the kernel dist and not built in: {', '.join(unknown)}")
    for name in extra_modules:
        name = name if name.endswith(".ko") else f"{name}.ko"
        if name not in dist:
            raise ValueError(f"--ramdisk-module {name} is not in {kernel_dist}")
        if name not in wanted:
            wanted.append(name)

    infos = {}
    pending = list(wanted)
    while pending:
        name = pending.pop()
        if name in infos:
            continue
        infos[name] = modinfo(dist[name].read_bytes())
        vermagic = infos[name].get("vermagic", [""])[0].split()
        if not vermagic or vermagic[0] != release:
            raise ValueError(f"{name} is built for {vermagic[0] if vermagic else 'no release'}, not {release}")
        for dependency in filter(None, ",".join(infos[name].get("depends", [])).split(",")):
            if dependency in by_name:
                pending.append(by_name[dependency])
            elif dependency not in builtin:
                raise ValueError(f"{name} depends on {dependency}, which is neither in the dist nor built in")

    def direct_dependencies(name: str) -> list[str]:
        names = filter(None, ",".join(infos[name].get("depends", [])).split(","))
        return [by_name[dependency] for dependency in names if dependency in by_name]

    def dependency_list(name: str) -> list[str]:
        # Like depmod: each module precedes its own dependencies, so loading runs from the end.
        order: list[str] = []

        def visit(module: str) -> None:
            for dependency in direct_dependencies(module):
                if dependency not in order:
                    visit(dependency)
                    order.append(dependency)

        visit(name)
        return order[::-1]

    overlay = {RAMDISK_MODULES + name: dist[name].read_bytes() for name in sorted(infos)}
    overlay[RAMDISK_MODULES + "modules.load"] = "".join(f"{name}\n" for name in wanted).encode()
    overlay[RAMDISK_MODULES + "modules.dep"] = "".join(
        f"/{RAMDISK_MODULES}{name}:" + "".join(f" /{RAMDISK_MODULES}{dep}" for dep in dependency_list(name)) + "\n"
        for name in sorted(infos)
    ).encode()
    aliases = "".join(
        f"alias {alias} {module_name(name)}\n" for name in sorted(infos) for alias in infos[name].get("alias", [])
    )
    overlay[RAMDISK_MODULES + "modules.alias"] = f"# Aliases extracted from modules themselves.\n{aliases}".encode()
    record = {
        "release": release,
        "modules_load": wanted,
        "added": sorted(set(infos) - set(old_load)),
        "dropped_builtin": dropped,
    }
    return lz4_legacy_compress(cpio_archive(overlay)), record


def unpack_boot_image(tool: Path, image: Path, out: Path) -> list[str]:
    arguments = subprocess.check_output(
        [tool, "--boot_img", image, "--out", out, "--format=mkbootimg", "-0"]
    )
    if not arguments.endswith(b"\0"):
        raise ValueError(f"Expected null-terminated mkbootimg arguments for {image}")
    return arguments[:-1].decode().split("\0")


def values_for(arguments: list[str], name: str) -> list[str]:
    return [value for option, value in zip(arguments, arguments[1:]) if option == name]


def vbmeta_config(assembly: Path) -> dict[str, str]:
    avbtool = assembly / "bin/avbtool"
    vbmeta = assembly / "vbmeta.img"

    def image_info(path: Path) -> str:
        return subprocess.check_output([avbtool, "info_image", "--image", path], text=True)

    root_info = image_info(vbmeta)
    algorithm = "sha512" if re.search(r"(?m)^Algorithm:\s+SHA512_", root_info) else "sha256"
    digest = subprocess.check_output(
        [avbtool, "calculate_vbmeta_digest", "--image", vbmeta, "--hash_algorithm", algorithm], text=True
    ).strip()
    chains = re.findall(
        r"(?m)^    Chain Partition descriptor:\n      Partition Name:[ \t]+([a-zA-Z0-9_-]+)$", root_info
    )
    size = 0
    for info in [root_info, *(image_info(assembly / f"{name}.img") for name in chains)]:
        blocks = re.findall(r"(?m)^(?:Header|Authentication|Auxiliary) Block:[ \t]+(\d+) bytes$", info)
        if len(blocks) != 3:
            raise ValueError("Could not determine the size of a Cuttlefish VBMeta image")
        size += sum(map(int, blocks))
    return {
        "androidboot.vbmeta.hash_alg": algorithm,
        "androidboot.vbmeta.size": str(size),
        "androidboot.vbmeta.digest": digest,
        "androidboot.veritymode": "enforcing",
    }


def write_boot_files(
    assembly: Path,
    instance: Path,
    out: Path,
    kernel_dist: Path | None = None,
    extra_modules: list[str] | None = None,
    native_bridge: str = "berberis",
) -> None:
    tool = assembly / "bin/unpack_bootimg"
    with tempfile.TemporaryDirectory() as temp:
        work = Path(temp)
        boot = unpack_boot_image(tool, assembly / "boot.img", work / "boot")
        init = unpack_boot_image(tool, assembly / "init_boot.img", work / "init")
        vendor = unpack_boot_image(tool, assembly / "vendor_boot.img", work / "vendor")
        vendor_ramdisks = values_for(vendor, "--vendor_ramdisk_fragment")
        if not vendor_ramdisks:
            vendor_ramdisks = values_for(vendor, "--vendor_ramdisk")
        init_ramdisks = values_for(init, "--ramdisk")
        kernels = values_for(boot, "--kernel")
        vendor_config = values_for(vendor, "--vendor_bootconfig")
        if not kernels or not vendor_ramdisks or not init_ramdisks or not vendor_config:
            raise ValueError("Expected kernel, vendor ramdisk, init ramdisk and bootconfig in the Cuttlefish images")

        config = {}
        vendor_config_text = Path(vendor_config[0]).read_text()
        persistent_config = (instance / "internal/bootconfig").read_bytes().split(b"\0", 1)[0].decode()
        for line in (vendor_config_text + "\n" + persistent_config).splitlines():
            if line.strip():
                key, value = line.strip().split("=", 1)
                config[key.strip()] = value.strip()

        config.update(vbmeta_config(assembly))
        # Keep these paths in sync with the Windows launch arguments in image/README.md.
        # A comma outside quotes gives Android two boot device values.
        config.update({
            "androidboot.boot_devices": "pci0000:00/0000:00:01.0,pci0000:00/0000:00:14.0",
            "androidboot.console": "ttyS0",
            "androidboot.serialconsole": "1",
            "androidboot.slot_suffix": "_a",
            "androidboot.force_normal_boot": "1",
            "androidboot.hypervisor.version": "openwsa-crosvm-whp",
            "androidboot.hypervisor.vm.supported": "0",
            "androidboot.vendor.apex.com.google.emulated.camera.provider.hal": "com.google.emulated.camera.provider.hal.v4l2",
            "androidboot.openwsa.native_bridge": native_bridge,
        })
        body = "".join(f"{key} = {value}\n" for key, value in config.items()).encode()
        bootconfig = body + struct.pack("<II", len(body), sum(body) & 0xFFFFFFFF) + BOOTCONFIG_MAGIC

        overlay = b""
        if kernel_dist:
            release = kernel_release(kernel_dist / "bzImage")
            overlay, record = replace_ramdisk_modules(vendor_ramdisks, kernel_dist, release, extra_modules or [])
            shutil.copyfile(kernel_dist / "bzImage", out / "kernel")
            (out / "kernel-dist.json").write_text(json.dumps(record, indent=2) + "\n")
        else:
            shutil.copyfile(kernels[0], out / "kernel")
        with (out / "initrd.img").open("wb") as initrd:
            for source in vendor_ramdisks:
                with Path(source).open("rb") as ramdisk:
                    shutil.copyfileobj(ramdisk, initrd)
            # The kernel unpacks the segments in order, so the overlay replaces the vendor modules.
            initrd.write(overlay)
            for source in init_ramdisks:
                with Path(source).open("rb") as ramdisk:
                    shutil.copyfileobj(ramdisk, initrd)
            initrd.write(bootconfig)
        cmdline = " ".join(values_for(boot, "--cmdline") + values_for(vendor, "--vendor_cmdline")).strip()
        # Keep the cpufreq/cpuidle arguments in sync with device/openwsa_x86_64/BoardConfig.mk (ADR-0011).
        # WHP exposes Hyper-V Reference TSC & synthetic timers (0021), so no_timer_check is not needed (ADR-0020).
        for argument in (
            "bootconfig",
            "intel_pstate=disable",
            "cpuidle.off=1",
            "cpufreq.default_governor=performance",
            # v4l2loopback options for the host camera bridge; keep in sync with BoardConfig.mk.
            # No card_label: v4l2loopback 0.12.7 has no such parameter (see BoardConfig.mk).
            "v4l2loopback.exclusive_caps=1",
            "v4l2loopback.video_nr=10",
            # The external camera HAL needs `numVideoBuffers 4`; the module default
            # (max_buffers=2) makes VIDIOC_REQBUFS return 2 and the HAL rejects the stream.
            "v4l2loopback.max_buffers=4",
        ):
            if argument not in cmdline.split():
                cmdline = f"{cmdline} {argument}".strip()
        (out / "cmdline.txt").write_text(cmdline + "\n")


def export_disk(assembly: Path, source_disk: Path, schema: Path, target_disk: Path) -> None:
    data = source_disk.read_bytes()
    if not data.startswith(COMPOSITE_MAGIC):
        raise ValueError(f"Expected a crosvm composite disk at {source_disk}")
    protoc = ["protoc", "-I", schema.parent, schema]
    text = subprocess.check_output(
        protoc + ["--decode=CompositeDisk"], input=data[len(COMPOSITE_MAGIC):]
    ).decode()
    components = target_disk.parent / target_disk.stem
    components.mkdir()
    copied = {}

    def localize_component(block: re.Match[str]) -> str:
        fields = block[1]
        path_field = re.search(r'^  file_path: ("(?:[^"\\]|\\.)*")$', fields, re.MULTILINE)
        if not path_field:
            raise ValueError(f"Missing file_path in {source_disk}")
        path = Path(ast.literal_eval("b" + path_field[1]).decode())
        if not path.is_absolute():
            path = source_disk.parent / path
        path = path.resolve(strict=True)
        if not path.is_relative_to(assembly) or not path.is_file():
            raise ValueError(f"Composite disk component is outside the Cuttlefish assembly: {path}")
        if path not in copied:
            name = re.sub(r"[^A-Za-z0-9_.-]", "_", path.name)
            target = components / f"{len(copied):02d}-{name}"
            subprocess.run(["cp", "--sparse=always", "--", path, target], check=True)
            copied[path] = target.relative_to(target_disk.parent).as_posix()
        # Cuttlefish writes through a QCOW2 overlay. This exported copy is writable per component.
        fields = fields[:path_field.start(1)] + json.dumps(copied[path]) + fields[path_field.end(1):]
        fields = re.sub(r"(?m)^  read_write_capability: \w+\n", "", fields)
        if path.name in WRITABLE_IMAGES:
            fields += "  read_write_capability: READ_WRITE\n"
        return "component_disks {\n" + fields + "}"

    text, count = re.subn(r"(?m)^component_disks \{\n((?:  [^\n]*\n)+)^\}", localize_component, text)
    if not count:
        raise ValueError(f"No components found in {source_disk}")
    encoded = subprocess.check_output(protoc + ["--encode=CompositeDisk"], input=text.encode())
    target_disk.write_bytes(COMPOSITE_MAGIC + encoded)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("assembly", type=Path, help="Cuttlefish host and image extraction directory")
    parser.add_argument("output", type=Path, help="new directory on the Windows drive (or a transfer directory)")
    parser.add_argument("--schema", type=Path, required=True, help="cdisk_spec.proto from the crosvm source tree")
    parser.add_argument("--instance", type=int, default=1, help="Cuttlefish instance number")
    parser.add_argument(
        "--kernel-dist", type=Path, help="Kleaf dist directory from image/kernel.sh; replaces the kernel and ramdisk modules"
    )
    parser.add_argument(
        "--ramdisk-module", action="append", default=[], metavar="NAME",
        help="also load this dist module in the first stage, e.g. virtio_balloon.ko (repeatable)",
    )
    parser.add_argument(
        "--native-bridge", choices=("berberis", "libndk", "off"), default="berberis",
        help="ARM64 NativeBridge mode written to androidboot.openwsa.native_bridge (default: berberis)",
    )
    args = parser.parse_args()
    if args.ramdisk_module and not args.kernel_dist:
        parser.error("--ramdisk-module needs --kernel-dist")
    kernel_dist = args.kernel_dist.resolve(strict=True) if args.kernel_dist else None

    assembly = args.assembly.resolve(strict=True)
    instance = assembly / "cuttlefish/instances" / f"cvd-{args.instance}"
    out = args.output.resolve()
    out.mkdir(parents=True)
    write_boot_files(assembly, instance, out, kernel_dist, args.ramdisk_module, args.native_bridge)
    schema = args.schema.resolve(strict=True)
    export_disk(assembly, instance / "os_composite.img", schema, out / "os.cdisk")
    export_disk(assembly, instance / "persistent_composite.img", schema, out / "persistent.cdisk")
    print(f"Prepared Windows crosvm boot files in {out}")


if __name__ == "__main__":
    main()
