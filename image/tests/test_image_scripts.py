#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Unit tests for OpenWSA image helper scripts."""

import importlib.util
import io
import struct
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest import mock

IMAGE_DIR = Path(__file__).resolve().parent.parent


def load_module(name: str, filename: str):
    spec = importlib.util.spec_from_file_location(name, IMAGE_DIR / filename)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


verify_modules = load_module("verify_modules", "verify-modules.py")
prepare_whp = load_module("prepare_whp", "prepare-whp.py")


def make_ko_with_modinfo(vermagic: str, depends: str = "", aliases: list[str] | None = None) -> bytes:
    """Construct a minimal ELF64 little-endian binary containing a .modinfo section."""
    entries = [f"vermagic={vermagic} SMP preempt mod_unload"]
    if depends:
        entries.append(f"depends={depends}")
    for alias in aliases or []:
        entries.append(f"alias={alias}")
    modinfo_data = b"\0".join(entry.encode() for entry in entries) + b"\0"
    shstrtab = b"\0.modinfo\0.shstrtab\0"

    ehdr_size = 64
    shdr_size = 64
    modinfo_offset = ehdr_size
    shstrtab_offset = modinfo_offset + len(modinfo_data)
    shoff = shstrtab_offset + len(shstrtab)

    ehdr = bytearray(ehdr_size)
    ehdr[0:6] = b"\x7fELF\x02\x01"
    ehdr[6] = 1
    struct.pack_into("<HHIQQQIHHHHHH", ehdr, 16, 1, 62, 1, 0, 0, shoff, 0, ehdr_size, 0, 0, shdr_size, 3, 2)

    shdr_null = b"\0" * shdr_size
    shdr_modinfo = struct.pack("<IIQQQQIIQQ", 1, 1, 0, 0, modinfo_offset, len(modinfo_data), 0, 0, 1, 0)
    shdr_shstrtab = struct.pack("<IIQQQQIIQQ", 10, 3, 0, 0, shstrtab_offset, len(shstrtab), 0, 0, 1, 0)
    return bytes(ehdr) + modinfo_data + shstrtab + shdr_null + shdr_modinfo + shdr_shstrtab


def make_bzimage(release: str) -> bytes:
    """Construct a minimal x86 bzImage header carrying a kernel release string."""
    cmd_offset = 0x400
    payload = f"{release} (builder@openwsa) #1 SMP\0".encode()
    buf = bytearray(cmd_offset + len(payload))
    buf[0x202:0x206] = b"HdrS"
    struct.pack_into("<H", buf, 0x20E, cmd_offset - 0x200)
    buf[cmd_offset : cmd_offset + len(payload)] = payload
    return bytes(buf)


class VerifyModulesTests(unittest.TestCase):
    RELEASE = "6.12.74-android16-6-g5d97738d6b33"

    def _setup_tree(self, root: Path, release: str = RELEASE) -> tuple[Path, Path]:
        product_out = root / "product_out"
        staged = root / "staged"
        (staged / "vendor_dlkm").mkdir(parents=True)
        for mod in ("gki_a.ko", "gki_b.ko"):
            (staged / mod).write_bytes(make_ko_with_modinfo(release))
        for mod in ("virtio_gpu.ko", "virtio_snd.ko", "early_mod.ko"):
            (staged / "vendor_dlkm" / mod).write_bytes(make_ko_with_modinfo(release))

        for partition, mods in (
            ("system_dlkm", ("gki_a.ko", "gki_b.ko")),
            ("vendor_dlkm", ("virtio_gpu.ko", "virtio_snd.ko")),
            ("vendor_ramdisk", ("early_mod.ko",)),
        ):
            mod_dir = product_out / partition / "lib" / "modules" / release
            mod_dir.mkdir(parents=True)
            for mod in mods:
                (mod_dir / mod).write_bytes(make_ko_with_modinfo(release))
        return product_out, staged

    def test_valid_layout_passes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            product_out, staged = self._setup_tree(Path(tmp))
            with mock.patch("sys.argv", ["verify-modules.py", str(product_out), str(staged), self.RELEASE]):
                buf = io.StringIO()
                with redirect_stdout(buf):
                    rc = verify_modules.main()
            self.assertEqual(rc, 0)
            self.assertIn(self.RELEASE, buf.getvalue())

    def test_rejects_mismatched_vermagic(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            product_out, staged = self._setup_tree(Path(tmp))
            bad = product_out / "vendor_dlkm" / "lib" / "modules" / self.RELEASE / "virtio_gpu.ko"
            bad.write_bytes(make_ko_with_modinfo("6.12.74-android16-6-gdeadbeef-dirty"))
            with mock.patch("sys.argv", ["verify-modules.py", str(product_out), str(staged), self.RELEASE]):
                with self.assertRaises(SystemExit) as ctx:
                    verify_modules.main()
            self.assertIn("vermagic", str(ctx.exception))

    def test_rejects_dummy_cpufreq_in_ramdisk(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            product_out, staged = self._setup_tree(Path(tmp))
            (staged / "vendor_dlkm" / "dummy-cpufreq.ko").write_bytes(make_ko_with_modinfo(self.RELEASE))
            ramdisk_mod = product_out / "vendor_ramdisk" / "lib" / "modules" / self.RELEASE / "dummy-cpufreq.ko"
            ramdisk_mod.write_bytes(make_ko_with_modinfo(self.RELEASE))
            with mock.patch("sys.argv", ["verify-modules.py", str(product_out), str(staged), self.RELEASE]):
                with self.assertRaises(SystemExit) as ctx:
                    verify_modules.main()
            self.assertIn("dummy-cpufreq.ko", str(ctx.exception))

    def test_rejects_duplicate_module_in_vendor_dlkm_and_ramdisk(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            product_out, staged = self._setup_tree(Path(tmp))
            dup = product_out / "vendor_dlkm" / "lib" / "modules" / self.RELEASE / "early_mod.ko"
            dup.write_bytes(make_ko_with_modinfo(self.RELEASE))
            with mock.patch("sys.argv", ["verify-modules.py", str(product_out), str(staged), self.RELEASE]):
                with self.assertRaises(SystemExit):
                    verify_modules.main()


class PrepareWhpTests(unittest.TestCase):
    RELEASE = "6.12.74-android16-6-g5d97738d6b33"

    def test_cpio_round_trip_and_override(self) -> None:
        first = prepare_whp.cpio_archive({"lib/modules/a.txt": b"old", "lib/modules/b.txt": b"keep"})
        second = prepare_whp.cpio_archive({"lib/modules/a.txt": b"new"})
        parsed = prepare_whp.cpio_files(first + second)
        self.assertEqual(parsed, {"lib/modules/a.txt": b"new", "lib/modules/b.txt": b"keep"})

    def test_kernel_release_and_modinfo(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            bzimage = Path(tmp) / "bzImage"
            bzimage.write_bytes(make_bzimage(self.RELEASE))
            self.assertEqual(prepare_whp.kernel_release(bzimage), self.RELEASE)

        ko = make_ko_with_modinfo(self.RELEASE, depends="zsmalloc,crypto_base", aliases=["pci:v00001AF4*"])
        info = prepare_whp.modinfo(ko)
        self.assertEqual(info["vermagic"], [f"{self.RELEASE} SMP preempt mod_unload"])
        self.assertEqual(info["depends"], ["zsmalloc,crypto_base"])
        self.assertEqual(info["alias"], ["pci:v00001AF4*"])

    def test_replace_ramdisk_modules_drops_builtin_and_adds_extra(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            ramdisk_path = root / "vendor_ramdisk.cpio"
            ramdisk_path.write_bytes(
                prepare_whp.cpio_archive({
                    "lib/modules/modules.load": b"virtio_blk.ko\nvirtio_gpu.ko\n",
                    "lib/modules/virtio_blk.ko": b"old_blk",
                    "lib/modules/virtio_gpu.ko": b"old_gpu",
                })
            )

            dist = root / "dist"
            dist.mkdir()
            (dist / "modules.builtin").write_text("kernel/drivers/block/virtio_blk.ko\n")
            (dist / "virtio_gpu.ko").write_bytes(
                make_ko_with_modinfo(self.RELEASE, aliases=["pci:v00001AF4d00001050*"])
            )
            (dist / "zram.ko").write_bytes(make_ko_with_modinfo(self.RELEASE, depends="zsmalloc"))
            (dist / "zsmalloc.ko").write_bytes(make_ko_with_modinfo(self.RELEASE))

            with mock.patch.object(prepare_whp, "lz4_legacy_compress", side_effect=lambda data: data):
                overlay_bytes, record = prepare_whp.replace_ramdisk_modules(
                    [str(ramdisk_path)], dist, self.RELEASE, ["zram.ko"]
                )

            overlay = prepare_whp.cpio_files(overlay_bytes)
            self.assertEqual(record["modules_load"], ["virtio_gpu.ko", "zram.ko"])
            self.assertEqual(record["dropped_builtin"], ["virtio_blk.ko"])
            self.assertEqual(record["added"], ["zram.ko", "zsmalloc.ko"])
            self.assertEqual(
                overlay["lib/modules/modules.load"].decode().splitlines(),
                ["virtio_gpu.ko", "zram.ko"],
            )
            deps = overlay["lib/modules/modules.dep"].decode()
            self.assertIn("/lib/modules/zram.ko: /lib/modules/zsmalloc.ko", deps)
            self.assertIn("alias pci:v00001AF4d00001050* virtio_gpu", overlay["lib/modules/modules.alias"].decode())


if __name__ == "__main__":
    unittest.main()
