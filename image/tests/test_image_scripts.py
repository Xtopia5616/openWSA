#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Unit tests for OpenWSA image helper scripts."""

import importlib.util
import io
import base64
import hashlib
import struct
import subprocess
import sys
import tempfile
import unittest
import zipfile
from contextlib import redirect_stdout
from pathlib import Path
from unittest import mock
from xml.etree import ElementTree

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

    def _setup_manifest_tree(self, root: Path, ramdisk_extra: tuple[str, ...] = ()) -> tuple[Path, Path]:
        """Product tree like Android 17: modules only in installed-files manifests."""
        product_out = root / "product_out"
        staged = root / "staged"
        (staged / "vendor_dlkm").mkdir(parents=True)
        product_out.mkdir()
        for mod in ("gki_a.ko", "gki_b.ko"):
            (staged / mod).write_bytes(make_ko_with_modinfo(self.RELEASE))
        for mod in ("virtio_gpu.ko", "early_mod.ko"):
            (staged / "vendor_dlkm" / mod).write_bytes(make_ko_with_modinfo(self.RELEASE))

        manifests = {
            "system_dlkm": ["gki_a.ko", "gki_b.ko"],
            "vendor_dlkm": ["virtio_gpu.ko"],
            "vendor-ramdisk": ["early_mod.ko", *ramdisk_extra],
        }
        for tag, mods in manifests.items():
            lines = [f"{1000 + i:>12}  /{tag}/lib/modules/{mod}" for i, mod in enumerate(mods)]
            (product_out / f"installed-files-{tag}.txt").write_text("\n".join(lines) + "\n")
        return product_out, staged

    def test_passes_with_manifest_only_partitions(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            product_out, staged = self._setup_manifest_tree(Path(tmp))
            with mock.patch("sys.argv", ["verify-modules.py", str(product_out), str(staged), self.RELEASE]):
                buf = io.StringIO()
                with redirect_stdout(buf):
                    rc = verify_modules.main()
            self.assertEqual(rc, 0)
            self.assertIn("system_dlkm 2", buf.getvalue())

    def test_allows_gki_module_in_first_stage_ramdisk(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            product_out, staged = self._setup_manifest_tree(Path(tmp), ramdisk_extra=("gki_a.ko",))
            with mock.patch("sys.argv", ["verify-modules.py", str(product_out), str(staged), self.RELEASE]):
                rc = verify_modules.main()
            self.assertEqual(rc, 0)

    def test_rejects_vendor_module_missing_from_manifest_vendor_dlkm(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            product_out, staged = self._setup_manifest_tree(Path(tmp))
            manifest = product_out / "installed-files-vendor_dlkm.txt"
            manifest.write_text("")
            with mock.patch("sys.argv", ["verify-modules.py", str(product_out), str(staged), self.RELEASE]):
                with self.assertRaises(SystemExit) as ctx:
                    verify_modules.main()
            self.assertIn("vendor_dlkm module mismatch", str(ctx.exception))

    def test_dummy_cpufreq_staged_but_not_installed_passes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            product_out, staged = self._setup_manifest_tree(Path(tmp))
            (staged / "vendor_dlkm" / "dummy-cpufreq.ko").write_bytes(make_ko_with_modinfo(self.RELEASE))
            with mock.patch("sys.argv", ["verify-modules.py", str(product_out), str(staged), self.RELEASE]):
                rc = verify_modules.main()
            self.assertEqual(rc, 0)

    def test_dummy_cpufreq_installed_in_vendor_dlkm_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            product_out, staged = self._setup_manifest_tree(Path(tmp))
            (staged / "vendor_dlkm" / "dummy-cpufreq.ko").write_bytes(make_ko_with_modinfo(self.RELEASE))
            manifest = product_out / "installed-files-vendor_dlkm.txt"
            manifest.write_text(manifest.read_text() + "     9999  /vendor_dlkm/lib/modules/dummy-cpufreq.ko\n")
            with mock.patch("sys.argv", ["verify-modules.py", str(product_out), str(staged), self.RELEASE]):
                with self.assertRaises(SystemExit) as ctx:
                    verify_modules.main()
            self.assertIn("dummy-cpufreq.ko", str(ctx.exception))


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


microg_fetch = load_module("microg_fetch", "microg/fetch.py")
MICROG_DIR = IMAGE_DIR / "microg"


def make_signed_apk(path: Path, cert_der: bytes, scheme_id: int = microg_fetch.SCHEME_V2) -> None:
    """A ZIP with an APK signing block whose first signer carries one certificate."""
    import zipfile

    with zipfile.ZipFile(path, "w") as z:
        z.writestr("AndroidManifest.xml", b"\0")
    raw = path.read_bytes()
    eocd = raw.rfind(b"PK\x05\x06")
    cd_offset = struct.unpack_from("<I", raw, eocd + 16)[0]

    def u32(n: int) -> bytes:
        return struct.pack("<I", n)

    digests = u32(0)
    certs = u32(len(cert_der)) + cert_der
    signed = u32(len(digests)) + digests + u32(len(certs)) + certs
    signer = u32(len(signed)) + signed
    signers = u32(len(signer)) + signer
    pair_value = u32(len(signers)) + signers
    pair = struct.pack("<Q", 4 + len(pair_value)) + struct.pack("<I", scheme_id) + pair_value
    block_size = len(pair) + 8 + 16
    block = struct.pack("<Q", block_size) + pair + struct.pack("<Q", block_size) + microg_fetch.SIG_BLOCK_MAGIC
    patched_eocd = bytearray(raw[eocd:])
    struct.pack_into("<I", patched_eocd, 16, cd_offset + len(block))
    path.write_bytes(raw[:cd_offset] + block + raw[cd_offset:eocd] + bytes(patched_eocd))


class MicroGTests(unittest.TestCase):
    def test_signing_certificate_is_read_from_v2_and_v3_blocks(self) -> None:
        import hashlib

        cert = b"0\x82fake-der-certificate"
        for scheme in (microg_fetch.SCHEME_V2, microg_fetch.SCHEME_V3):
            with tempfile.TemporaryDirectory() as tmp:
                apk = Path(tmp) / "a.apk"
                make_signed_apk(apk, cert, scheme)
                self.assertEqual(microg_fetch.signing_cert_sha256(apk), [hashlib.sha256(cert).hexdigest()])

    def test_unsigned_apk_is_rejected(self) -> None:
        import zipfile

        with tempfile.TemporaryDirectory() as tmp:
            apk = Path(tmp) / "a.apk"
            with zipfile.ZipFile(apk, "w") as z:
                z.writestr("AndroidManifest.xml", b"\0")
            with self.assertRaises(microg_fetch.FetchError):
                microg_fetch.signing_cert_sha256(apk)

    def test_verify_checks_size_hash_and_certificate(self) -> None:
        import hashlib

        cert = b"0\x82fake-der-certificate"
        with tempfile.TemporaryDirectory() as tmp:
            apk = Path(tmp) / "a.apk"
            make_signed_apk(apk, cert)
            asset = {"size": apk.stat().st_size, "sha256": microg_fetch.sha256_file(apk)}
            good_cert = hashlib.sha256(cert).hexdigest()
            self.assertIsNone(microg_fetch.verify(apk, asset, good_cert))
            self.assertIn("certificate", microg_fetch.verify(apk, asset, "0" * 64))
            self.assertIn("sha256", microg_fetch.verify(apk, dict(asset, sha256="0" * 64), good_cert))
            self.assertIn("size", microg_fetch.verify(apk, dict(asset, size=1), good_cert))
            self.assertEqual(microg_fetch.verify(Path(tmp) / "missing.apk", asset, good_cert), "missing")

    def test_lock_and_framework_patch_pin_the_same_certificate(self) -> None:
        import json

        lock = json.loads((MICROG_DIR / "microg.lock.json").read_text(encoding="utf-8"))
        patch = (MICROG_DIR / "patches/frameworks/base/0001-openwsa-restricted-signature-spoofing.patch").read_text(
            encoding="utf-8"
        )
        self.assertIn(f'"{lock["signing_cert_sha256"]}"', patch)
        self.assertEqual({a["package"] for a in lock["assets"]}, {"com.google.android.gms", "com.android.vending"})
        for package in {a["package"] for a in lock["assets"]}:
            self.assertIn(f'"{package}"', patch)
        self.assertEqual({a["install_as"] for a in lock["assets"]}, {"GmsCore.apk", "FakeStore.apk"})
        # microG 0.3.18 的自检同时比较 GET_SIGNATURES 与 GET_SIGNING_CERTIFICATES 的摘要，
        # 只伪造旧接口会让自检判签名不符；两个字段都必须替换。
        self.assertIn("info.signingInfo = fakeSigningInfo;", patch)
        self.assertIn("PackageManager.GET_SIGNING_CERTIFICATES", patch)

    def test_integration_xml_is_well_formed_and_consistent(self) -> None:
        import xml.etree.ElementTree as ET

        integration = MICROG_DIR / "integration"
        privapp = ET.parse(integration / "privapp-permissions-microg.xml").getroot()
        packages = {e.get("package"): e for e in privapp.findall("privapp-permissions")}
        self.assertEqual(set(packages), {"com.google.android.gms", "com.android.vending"})
        for package, element in packages.items():
            self.assertIn(
                "android.permission.FAKE_PACKAGE_SIGNATURE",
                [p.get("name") for p in element.findall("permission")],
                package,
            )
        # FakeStore must never hold the permissions that install or remove other apps.
        vending_granted = {p.get("name") for p in packages["com.android.vending"].findall("permission")}
        self.assertNotIn("android.permission.INSTALL_PACKAGES", vending_granted)
        self.assertNotIn("android.permission.DELETE_PACKAGES", vending_granted)

        defaults = ET.parse(integration / "default-permissions-microg.xml").getroot()
        self.assertEqual(
            {e.get("package") for e in defaults.findall("exception")},
            {"com.google.android.gms", "com.android.vending"},
        )
        sysconfig = ET.parse(integration / "sysconfig-microg.xml").getroot()
        self.assertEqual(sysconfig.tag, "config")

        bp = (integration / "Android.bp").read_text(encoding="utf-8")
        for module in ("GmsCore", "FakeStore"):
            self.assertIn(f'name: "{module}"', bp)
        self.assertEqual(bp.count("presigned: true"), 2)
        self.assertEqual(bp.count("system_ext_specific: true"), 5)
        mk = (integration / "microg-prebuilts.mk").read_text(encoding="utf-8")
        for module in ("GmsCore", "FakeStore", "privapp_permissions_org.microg",
                       "default_permissions_org.microg", "sysconfig_org.microg"):
            self.assertIn(module, mk)

    def test_aosp17_stages_microg_and_applies_its_patch(self) -> None:
        script = (IMAGE_DIR / "aosp17.sh").read_text(encoding="utf-8")
        self.assertIn("microg/fetch.py", script)
        self.assertIn("--no-microg", script)
        self.assertIn("OpenWsaSignatureSpoof.java", script)
        mk = (IMAGE_DIR / "device/openwsa_x86_64/openwsa_x86_64.mk").read_text(encoding="utf-8")
        self.assertIn("microg/microg-prebuilts.mk", mk)

    def test_preflight_failfast_compiles_the_targets_that_fail_late(self) -> None:
        script = (IMAGE_DIR / "aosp17.sh").read_text(encoding="utf-8")
        self.assertIn("--no-failfast", script)
        self.assertIn("OPENWSA_PREFLIGHT_FAILFAST", script)
        # --soong selects the full-tree verification; a bare preflight still compiles
        # nothing, so the cheap path stays cheap.
        self.assertIn("preflight_failfast=$preflight_soong", script)
        body = script[script.index("if [[ $action == preflight ]]"):]
        gated = body.index("preflight_failfast == 1")
        self.assertLess(gated, body.index("m system_ext_sepolicy.cil"))
        self.assertLess(gated, body.index("m services"))
        # The vendor API freeze test failed at 98% on 2026-12-04; it belongs here.
        self.assertLess(gated, body.index("m se_freeze_test"))

    def test_cloud_build_preflight_asks_for_the_full_tree_verification(self) -> None:
        script = (IMAGE_DIR.parent / "tools" / "cloud" / "build-image.sh").read_text(encoding="utf-8")
        self.assertIn('preflight "$source_dir" "$product" --soong', script)

    def test_cloud_build_applies_the_repo_patch_directory(self) -> None:
        # image/patches/system/sepolicy carries the camera neverallow carve-out; without
        # OPENWSA_AOSP_PATCH_DIR the staged agent sepolicy references an unknown type.
        script = (IMAGE_DIR.parent / "tools" / "cloud" / "build-image.sh").read_text(encoding="utf-8")
        self.assertIn("OPENWSA_AOSP_PATCH_DIR", script)
        self.assertIn("image/patches", script)


class BuildVariantTests(unittest.TestCase):
    """The release build needs `user`; userdebug stays the default."""

    def test_aosp17_defaults_to_userdebug_and_accepts_a_variant(self) -> None:
        script = (IMAGE_DIR / "aosp17.sh").read_text(encoding="utf-8")
        self.assertIn("build_variant=${OPENWSA_BUILD_VARIANT:-userdebug}", script)
        self.assertIn("lunch_target=$product-aosp_current-$build_variant", script)
        self.assertNotIn("lunch_target=$product-aosp_current-userdebug", script)
        self.assertIn("--variant)", script)

    def test_cloud_build_forwards_the_variant_to_preflight_and_build(self) -> None:
        script = (IMAGE_DIR.parent / "tools" / "cloud" / "build-image.sh").read_text(encoding="utf-8")
        self.assertIn('--variant "$v"', script)
        # A non-default variant must not reuse the userdebug preflight stamp.
        self.assertIn('.openwsa-staged.%s', script)


class OverlayTests(unittest.TestCase):
    """Resource types must match the framework's, or the overlay silently does nothing."""

    OVERLAY = IMAGE_DIR / "device/openwsa_x86_64/overlay/frameworks/base"

    def test_settings_provider_defaults_use_the_framework_resource_types(self) -> None:
        import xml.etree.ElementTree as ET

        root = ET.parse(self.OVERLAY / "packages/SettingsProvider/res/values/defaults.xml").getroot()
        tags = {e.get("name"): e.tag for e in root}
        # DatabaseHelper: res.getBoolean(R.bool.def_stay_on_while_plugged_in) ? 1 : 0
        self.assertEqual(tags["def_stay_on_while_plugged_in"], "bool")
        self.assertEqual(root.find("bool[@name='def_stay_on_while_plugged_in']").text, "true")
        self.assertEqual(tags["def_screen_off_timeout"], "integer")
        # Android 17 defaults this to true; with no HCI transport the adapter enable
        # starts a droid.bluetooth abort loop every ~25 s.
        self.assertEqual(tags["def_bluetooth_on"], "bool")
        self.assertEqual(root.find("bool[@name='def_bluetooth_on']").text, "false")

    def test_preflight_overlay_paths_mirror_the_overlay_tree(self) -> None:
        # PRODUCT_PACKAGE_OVERLAYS maps overlay/<path> onto <source>/<path>, so a
        # preflight entry that does not exist under the overlay root is both a typo and
        # an AOSP path that will not be found: batch-8 spent a run on
        # "packages/SettingsProvider/..." because the framework copy lives at
        # frameworks/base/packages/SettingsProvider.
        script = (IMAGE_DIR / "aosp17.sh").read_text(encoding="utf-8")
        block = script.split("<<'OVERLAYS'\n", 1)[1].split("\nOVERLAYS", 1)[0]
        root = IMAGE_DIR / "device/openwsa_x86_64/overlay"
        checked = 0
        for line in block.splitlines():
            parts = line.split()
            if not parts:
                continue
            self.assertEqual(len(parts), 3, line)
            self.assertTrue((root / parts[0]).is_file(), parts[0])
            checked += 1
        self.assertGreaterEqual(checked, 3)


class CameraStreamPolicyTests(unittest.TestCase):
    """The agent may write /dev/video10 only through the AOSP neverallow carve-out."""

    PATCH = IMAGE_DIR / "patches/system/sepolicy/0001-openwsa-agent-video-device.patch"
    AGENT_TE = IMAGE_DIR.parent / "guest/agent/integration/sepolicy/openwsa_agent.te"

    def test_patch_declares_and_excludes_the_agent_attribute(self) -> None:
        patch = self.PATCH.read_text(encoding="utf-8")
        self.assertIn("attribute openwsa_camera_writer_domain;", patch)
        self.assertIn("-openwsa_camera_writer_domain", patch)
        self.assertIn("video_device:chr_file", patch)

    def test_agent_policy_opts_into_the_patch_attribute(self) -> None:
        te = self.AGENT_TE.read_text(encoding="utf-8")
        self.assertIn("typeattribute openwsa_agent openwsa_camera_writer_domain;", te)
        self.assertIn("allow openwsa_agent video_device:chr_file rw_file_perms;", te)

    def test_agent_runs_at_a_matching_mls_level_for_the_camera_write(self) -> None:
        # The allow rule alone is not enough: an app process normally carries app
        # categories (s0:c39,...) while /dev/video10 is s0, and plat mls constrains
        # chr_file write to "eq l1 l2" (batch 9 acceptance: errno=13 under Enforcing).
        # Two exemptions were tried and rejected in the batch 10 preflight:
        # mlstrustedsubject hits private/mlstrustedsubject.te's app_data_file
        # neverallows, and system_app_data_file may only be used by user=system
        # (checkseapp). The agent therefore runs at levelFrom=none, so the levels are
        # equal and no exemption is needed.
        te = self.AGENT_TE.read_text(encoding="utf-8")
        self.assertNotRegex(te, r"(?m)^type openwsa_agent,[^;]*mlstrustedsubject")
        self.assertNotIn("allow openwsa_agent system_app_data_file", te)
        seapp = (
            IMAGE_DIR.parent / "guest/agent/integration/sepolicy/seapp_contexts"
        ).read_text(encoding="utf-8")
        self.assertRegex(seapp, r"(?m)^user=_app.*name=org\.openwsa\.agent.*levelFrom=none")
        self.assertIn("type=app_data_file", seapp)

    def test_preflight_rejects_a_stale_agent_policy(self) -> None:
        # A stale `stage --agent` would silently keep an old domain declaration or an
        # old data label; fail in preflight instead of after a full build.
        script = (IMAGE_DIR / "aosp17.sh").read_text(encoding="utf-8")
        self.assertIn("agent/sepolicy/openwsa_agent.te", script)
        self.assertIn("still carries mlstrustedsubject", script)
        self.assertIn("levelFrom=none", script)

    def test_node_mode_lets_the_agent_open_it_without_the_camera_group(self) -> None:
        # SELinux is not enough: the agent has no camera group, so /dev/video10 must
        # be openable by uid in DAC too (acceptance item 10, errno=13). The rule lives in
        # the patch that appends it to Cuttlefish's vendor ueventd.rc.
        patch = (
            IMAGE_DIR / "patches/device/google/cuttlefish/0001-openwsa-camera-video-device.patch"
        ).read_text(encoding="utf-8")
        rules = [line.lstrip("+").split() for line in patch.splitlines()
                 if line.lstrip("+").startswith("/dev/video10")]
        self.assertEqual(len(rules), 1, rules)
        self.assertEqual(rules[0][1], "0666")

    def test_product_does_not_copy_a_second_ueventd_rc(self) -> None:
        # Cuttlefish's vendor image installs /vendor/etc/ueventd.rc itself; a second rule
        # for that path fails the Soong graph. The rule is appended to that file by
        # image/patches/device/google/cuttlefish instead, and a copy addressed to /odm
        # never reached the image (batch 8 acceptance).
        mk = (IMAGE_DIR / "device/openwsa_x86_64/openwsa_x86_64.mk").read_text(encoding="utf-8")
        self.assertNotIn("openwsa_x86_64/ueventd.rc:", mk)
        self.assertNotIn("$(TARGET_COPY_OUT_ODM)/etc/ueventd.rc", mk)
        patch = (
            IMAGE_DIR / "patches/device/google/cuttlefish/0001-openwsa-camera-video-device.patch"
        ).read_text(encoding="utf-8")
        self.assertIn("a/shared/config/ueventd.rc", patch)
        self.assertIn("+/dev/video10    0666    system    camera", patch)

    def test_preflight_checks_the_patched_vendor_file_and_the_installed_one(self) -> None:
        # The patch can stop applying, or the file can fail to reach the image; both were
        # silent until after boot. Check the patched source in preflight and the installed
        # file at the end of the build.
        script = (IMAGE_DIR / "aosp17.sh").read_text(encoding="utf-8")
        self.assertIn("device/google/cuttlefish/shared/config/ueventd.rc", script)
        self.assertIn("Cuttlefish vendor ueventd.rc lacks the /dev/video10 0666 camera rule", script)
        self.assertIn("vendor/etc/ueventd.rc in the product out lacks the /dev/video10", script)
        self.assertNotIn("$tmp_stage/ueventd.rc", script)


class CameraBridgeCmdlineTests(unittest.TestCase):
    """v4l2loopback 0.12.7 has no card_label; the three sites must agree on that."""

    def test_board_cmdline_keeps_only_the_loopback_options_that_exist(self) -> None:
        board = (IMAGE_DIR / "device/openwsa_x86_64/BoardConfig.mk").read_text(encoding="utf-8")
        cmdline = [line for line in board.splitlines()
                   if line.startswith("BOARD_KERNEL_CMDLINE") and "v4l2loopback" in line]
        joined = "\n".join(cmdline)
        for option in ("v4l2loopback.exclusive_caps=1", "v4l2loopback.video_nr=10",
                       "v4l2loopback.max_buffers=4"):
            self.assertIn(option, joined)
        self.assertNotIn("card_label", joined)

    def test_loopback_buffer_count_matches_the_external_camera_hal(self) -> None:
        # `numVideoBuffers 4` in external_camera_config.xml; the module default of 2 makes
        # VIDIOC_REQBUFS return 2 and the HAL fails the stream.
        prep = (IMAGE_DIR / "prepare-whp.py").read_text(encoding="utf-8")
        self.assertIn("v4l2loopback.max_buffers=4", prep)
        script = (IMAGE_DIR / "aosp17.sh").read_text(encoding="utf-8")
        self.assertIn("v4l2loopback.max_buffers=4", script)

    def test_prepare_whp_does_not_pass_the_unknown_parameter(self) -> None:
        prep = (IMAGE_DIR / "prepare-whp.py").read_text(encoding="utf-8")
        self.assertNotIn("v4l2loopback.card_label", prep)

    def test_preflight_rejects_a_regressed_card_label(self) -> None:
        script = (IMAGE_DIR / "aosp17.sh").read_text(encoding="utf-8")
        self.assertIn("must not set v4l2loopback.card_label", script)

    def test_loopback_dqbuf_no_longer_requires_a_userspace_mmap(self) -> None:
        # The AOSP external camera HAL DQBUFs one frame right after STREAMON and only
        # mmaps when it actually keeps a frame; the upstream MAPPED assertion turns that
        # into -EINVAL and configureStreams fails ("DQBUF fails: Invalid argument").
        # v4l2loopback is built from the kernel tree (kernel-dist/v4l2loopback.ko), so
        # the fix lives in the virtual-device kernel patch, not in image/patches.
        patch = (IMAGE_DIR / "kernel/virtual-device-openwsa-x86_64.patch").read_text(
            encoding="utf-8")
        self.assertIn("v4l2loopback/v4l2loopback.c", patch)
        self.assertIn("dev->buffers[index].buffer.flags", patch)
        self.assertIn("V4L2_BUF_FLAG_MAPPED", patch)
        self.assertIn("-			return -EINVAL;", patch)


class DesktopAppPruningTests(unittest.TestCase):
    """Phone-only apps that ADR-0018 keeps out of the desktop image."""

    def test_product_drops_the_bluetooth_app(self) -> None:
        # com.android.bluetooth aborts every 25 s without a host HCI transport
        # (hci_hal_impl_android.cc: "Can't start HAL"); see batch 7 notes.
        mk = (IMAGE_DIR / "device/openwsa_x86_64/openwsa_x86_64.mk").read_text(encoding="utf-8")
        filtered = [line for line in mk.splitlines() if "filter-out" in line]
        self.assertTrue(filtered, "no PRODUCT_PACKAGES filter-out in the product makefile")
        self.assertIn("Bluetooth", filtered[0])
        # The com.android.bt APEX must stay: framework-bluetooth.jar is on BOOTCLASSPATH.
        self.assertNotIn("com.android.bt", filtered[0])

    def test_preflight_forbids_the_bluetooth_app(self) -> None:
        script = (IMAGE_DIR / "aosp17.sh").read_text(encoding="utf-8")
        forbidden = [line for line in script.splitlines() if "for forbidden_pkg in" in line]
        self.assertTrue(forbidden)
        self.assertIn("Bluetooth", forbidden[0])


class NfcRemovalTests(unittest.TestCase):
    """ADR-0018: a desktop product ships no NFC stack (batch 10)."""

    def test_makefile_patches_drop_the_app_and_apex_but_keep_the_boot_jar(self) -> None:
        # build/make carries the app/APEX selection and the NFC boot jar; the two
        # Cuttlefish RROs arrive through shared/device.mk. The first batch-10 boot
        # looped because framework-nfc had been dropped from the boot classpath:
        # zygote preloads android.nfc.NfcManager through SystemServiceRegistry.
        build_make = (
            IMAGE_DIR / "patches/build/make/0001-openwsa-drop-nfc-stack.patch"
        ).read_text(encoding="utf-8")
        self.assertIn("a/target/product/base_system.mk", build_make)
        self.assertIn("-        NfcNci", build_make)
        self.assertIn("-        com.android.nfcservices", build_make)
        self.assertIn("+    framework-nfc", build_make)
        self.assertIn("nfc_apex_bootclasspath_fragment", build_make)
        self.assertNotIn("-    com.android.nfc_extras", build_make)
        cuttlefish = (
            IMAGE_DIR / "patches/device/google/cuttlefish/0002-openwsa-drop-nfc-stack.patch"
        ).read_text(encoding="utf-8")
        self.assertIn("-    cuttlefish_overlay_nfc \\", cuttlefish)
        self.assertIn("-    cuttlefish_overlay_nfc_gsi \\", cuttlefish)

    def test_preflight_forbids_the_nfc_app_and_apex_but_requires_the_boot_jar(self) -> None:
        script = (IMAGE_DIR / "aosp17.sh").read_text(encoding="utf-8")
        forbidden = [line for line in script.splitlines() if "for forbidden_pkg in" in line]
        self.assertTrue(forbidden)
        for name in (
            "com.android.nfcservices",
            "cuttlefish_overlay_nfc",
            "cuttlefish_overlay_nfc_gsi",
        ):
            self.assertIn(name, forbidden[0])
        self.assertNotIn("com.android.nfc_extras", forbidden[0])
        self.assertIn("PRODUCT_BOOT_JARS must include framework-nfc", script)


class PreflightStaticChecksTests(unittest.TestCase):
    """Boot-time failures should surface in preflight (minutes), not after a rebuild."""

    def _agent_perm_checker(self) -> str:
        import re

        script = (IMAGE_DIR / "aosp17.sh").read_text(encoding="utf-8")
        match = re.search(r"<<'AGENTPERMS'\n(.*?)\nAGENTPERMS", script, re.S)
        self.assertIsNotNone(match, "the agent permission check is not in aosp17.sh")
        return match.group(1)

    def _run(self, tmp: Path, agent_whitelist: str, agent_manifest: str) -> subprocess.CompletedProcess:
        source = tmp / "source"
        agent = tmp / "agent"
        (source / "frameworks/base/core/res").mkdir(parents=True)
        agent.mkdir()
        (source / "frameworks/base/core/res/AndroidManifest.xml").write_text(
            '<manifest>'
            '<permission android:name="android.permission.WRITE_SECURE_SETTINGS" '
            'android:protectionLevel="signature|privileged" />'
            '<permission android:name="android.permission.CAMERA" '
            'android:protectionLevel="dangerous" />'
            '</manifest>',
            encoding="utf-8",
        )
        (agent / "AndroidManifest.xml").write_text(agent_manifest, encoding="utf-8")
        (agent / "privapp-permissions-openwsa-agent.xml").write_text(agent_whitelist, encoding="utf-8")
        checker = tmp / "checker.py"
        checker.write_text(self._agent_perm_checker(), encoding="utf-8")
        return subprocess.run(
            [sys.executable, str(checker), str(source), str(agent)],
            capture_output=True,
            text=True,
            check=False,
        )

    def test_privileged_permission_missing_from_allowlist_fails(self) -> None:
        manifest = (
            '<manifest>'
            '<uses-permission android:name="android.permission.WRITE_SECURE_SETTINGS" />'
            '<uses-permission android:name="android.permission.CAMERA" />'
            '</manifest>'
        )
        with tempfile.TemporaryDirectory() as tmp:
            result = self._run(Path(tmp), "<permissions/>", manifest)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("WRITE_SECURE_SETTINGS", result.stderr)
        self.assertNotIn("CAMERA", result.stderr)

    def test_matching_allowlist_passes(self) -> None:
        manifest = '<manifest><uses-permission android:name="android.permission.WRITE_SECURE_SETTINGS" /></manifest>'
        whitelist = (
            '<permissions><privapp-permissions package="org.openwsa.agent">'
            '<permission name="android.permission.WRITE_SECURE_SETTINGS" />'
            '</privapp-permissions></permissions>'
        )
        with tempfile.TemporaryDirectory() as tmp:
            result = self._run(Path(tmp), whitelist, manifest)
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_orphan_allowlist_entry_fails(self) -> None:
        manifest = '<manifest><uses-permission android:name="android.permission.WRITE_SECURE_SETTINGS" /></manifest>'
        whitelist = (
            '<permissions><privapp-permissions package="org.openwsa.agent">'
            '<permission name="android.permission.WRITE_SECURE_SETTINGS" />'
            '<permission name="android.permission.REMOVED_FROM_MANIFEST" />'
            '</privapp-permissions></permissions>'
        )
        with tempfile.TemporaryDirectory() as tmp:
            result = self._run(Path(tmp), whitelist, manifest)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("REMOVED_FROM_MANIFEST", result.stderr)

    def test_overlay_resources_are_checked_against_the_framework(self) -> None:
        script = (IMAGE_DIR / "aosp17.sh").read_text(encoding="utf-8")
        for name in (
            "config_disableLockscreenByDefault",
            "config_canInternalDisplayHostDesktops",
            "config_isDesktopModeSupported",
            "def_stay_on_while_plugged_in",
            "def_screen_off_timeout",
        ):
            self.assertIn(name, script)
        self.assertIn("the overlay would be a no-op", script)


class Codec2IntegrationTests(unittest.TestCase):
    """客机视频解码组件必须随设备树进 AOSP，并被装进 media.swcodec APEX。

    ADR-0023 把解码放在宿主，客机侧只有组件与协议；组件能编过不等于镜像里能
    找到它：模块要进 APEX、APEX 的 media_codecs.xml 要有声明、media_swcodec 要
    能开 vsock。这几处都是 AOSP 补丁，任何一处失效都表现为开机后“没有这个
    codec”，所以脚本里有对应的预检与构建末断言。
    """

    def test_stage_copies_the_component_into_the_device_tree(self) -> None:
        script = (IMAGE_DIR / "aosp17.sh").read_text(encoding="utf-8")
        self.assertIn('"$script_dir/../guest/codec2"', script)
        self.assertIn('"$tmp_stage/codec2"', script)
        bp = (IMAGE_DIR.parent / "guest/codec2/Android.bp").read_text(encoding="utf-8")
        self.assertIn('name: "libcodec2_soft_openwsa_avcdec"', bp)
        self.assertIn('"libcodec2_soft-defaults"', bp)

    def test_component_implements_the_documented_protocol(self) -> None:
        guest = IMAGE_DIR.parent / "guest/codec2"
        channel = (guest / "OpenWsaVideoChannel.cpp").read_text(encoding="utf-8")
        self.assertIn("kVideoPort = 5002", channel)
        for op in (
            "VIDEO_CONFIGURE",
            "VIDEO_SUBMIT",
            "VIDEO_POLL",
            "VIDEO_FLUSH",
            "VIDEO_DRAIN",
            "VIDEO_CLOSE",
        ):
            self.assertIn(op, channel)
        # 客机在 VIDEO_SUBMIT 头里带上客户端 configure 后的真实尺寸；vp9/av1 的宿主
        # rawvideo 读线程没有 SPS 可解析，只能靠这个提示。
        self.assertIn('"width"', channel)
        self.assertIn('"height"', channel)
        decoder = (guest / "OpenWsaVideoDecoder.cpp").read_text(encoding="utf-8")
        for codec in ("avc", "hevc", "vp9", "av1"):
            self.assertIn(f'"c2.openwsa.{codec}.decoder"', decoder)
        # CSD 是独立工作项，必须缓存后附到第一帧；单独 submit 会把宿主的时间戳
        # 队列顶偏（video_ffmpeg.rs 每收一次 submit 就排一个 pts）。
        self.assertIn("FLAG_CODEC_CONFIG", decoder)
        # MediaExtractor/MediaCodec 给 HEVC/Avc 的是 hvcC/avcC + 长度前缀样本，组件
        # 必须先归一化成 Annex-B，否则宿主 ffmpeg 收到配置记录会 0 帧。
        normalizer = (guest / "OpenWsaBitstreamNormalizer.cpp").read_text(encoding="utf-8")
        for needle in ("hvcC", "avcC", "nalLengthSize", "kStartCode"):
            self.assertIn(needle, normalizer)
        bp = (guest / "Android.bp").read_text(encoding="utf-8")
        for codec in ("avc", "hevc", "vp9", "av1"):
            self.assertIn(f'name: "libcodec2_soft_openwsa_{codec}dec"', bp)
        self.assertIn("OpenWsaVideoDecoderFactory.cpp", bp)

    def test_preflight_checks_every_registration_point(self) -> None:
        script = (IMAGE_DIR / "aosp17.sh").read_text(encoding="utf-8")
        for needle in (
            "frameworks/av/media/codec2/vndk/C2Store.cpp",
            "codecserviceregistrant/Android.bp",
            "media_codecs_sw.xml",
            "system/sepolicy/private/mediaswcodec.te",
            "mediaswcodec-x86_64.policy",
        ):
            self.assertIn(needle, script)
        self.assertIn("for codec in avc hevc vp9 av1", script)
        self.assertIn("libcodec2_soft_openwsa_hevcdec", script)
        self.assertIn("libcodec2_soft_openwsa_vp9dec", script)
        self.assertIn("libcodec2_soft_openwsa_av1dec", script)

    def test_patches_touch_the_files_the_preflight_checks(self) -> None:
        av_patch = (
            IMAGE_DIR / "patches/frameworks/av/0001-openwsa-avc-vsock-decoder.patch"
        ).read_text(encoding="utf-8")
        for codec, mime in (
            ("avc", "video/avc"),
            ("hevc", "video/hevc"),
            ("vp9", "video/x-vnd.on2.vp9"),
            ("av1", "video/av01"),
        ):
            self.assertIn(f"libcodec2_soft_openwsa_{codec}dec", av_patch)
            self.assertIn(f'c2.openwsa.{codec}.decoder" type="{mime}"', av_patch)
        for needle in ("socket: 1", "connect: 1", "poll: 1"):
            self.assertIn(needle, av_patch)
        sepolicy = (
            IMAGE_DIR / "patches/system/sepolicy/0002-openwsa-mediaswcodec-vsock.patch"
        ).read_text(encoding="utf-8")
        for needle in ("unconstrained_vsock_violators", "vsock_socket"):
            self.assertIn(needle, sepolicy)

    def test_build_checks_the_staged_apex_tree(self) -> None:
        # media.swcodec 是压缩 APEX（apex_payload.img），不能直接 unzip 看内容；
        # 构建末检查 Soong 暂存的 image.apex 目录，也就是真正被打包的那棵树。
        script = (IMAGE_DIR / "aosp17.sh").read_text(encoding="utf-8")
        self.assertIn("com.android.media.swcodec", script)
        self.assertIn("image.apex", script)
        self.assertIn("for codec in avc hevc vp9 av1", script)
        self.assertIn("libcodec2_soft_openwsa_${codec}dec.so", script)
        self.assertIn("etc/media_codecs.xml", script)


class FreezeScopeTests(unittest.TestCase):
    """ADR-0025：冻结镜像带镜像版本属性，且同一份源码能出 user 与 userdebug 两套。"""

    def test_product_sets_the_image_version_property(self) -> None:
        mk = (
            IMAGE_DIR / "device/openwsa_x86_64/openwsa_x86_64.mk"
        ).read_text(encoding="utf-8")
        self.assertIn("ro.openwsa.image.version=1.1.0", mk)

    def test_preflight_requires_the_image_version_property(self) -> None:
        script = (IMAGE_DIR / "aosp17.sh").read_text(encoding="utf-8")
        self.assertIn("ro.openwsa.image.version=1.1.0", script)
        self.assertIn("PRODUCT_PRODUCT_PROPERTIES is missing ro.openwsa.image.version", script)
        # PRODUCT_PRODUCT_PROPERTIES land in the product partition's build.prop, not the
        # system one; a build-end check against system/build.prop aborts a good build
        # (2026-12-05, first b12 user build).
        self.assertIn("product/etc/build.prop", script)
        self.assertIn("product_partition_prop", script)

    def test_cloud_build_supports_two_variants_from_one_tree(self) -> None:
        script = (IMAGE_DIR.parent / "tools/cloud/build-image.sh").read_text(encoding="utf-8")
        self.assertIn("--variants", script)
        # Stage is variant-independent and must run once, not once per variant.
        self.assertIn("stage_needed", script)
        # Each variant keeps its own dist, otherwise the second build's prune step
        # would delete the first image or the two zips would be indistinguishable.
        self.assertIn("dist-$v", script)
        self.assertIn("sha256sum -c SHA256SUMS", script)
        # Per-variant preflight stamps: the fail-fast compiles are variant-specific.
        self.assertIn(".openwsa-staged.%s", script)

    def test_interface_contract_document_exists(self) -> None:
        doc = IMAGE_DIR.parent / "docs/design/image-interface.md"
        self.assertTrue(doc.is_file(), "ADR-0025 要求的镜像接口契约文档缺失")
        text = doc.read_text(encoding="utf-8")
        for needle in ("vsock", "5000", "5001", "5002", "v4l2loopback", "00:14.0"):
            self.assertIn(needle, text)


class WifiReportingTests(unittest.TestCase):
    """ADR-0018: the guest reports an unmetered TRANSPORT_WIFI network on eth0.

    The desktop guest has no Wi-Fi device; the network is the host slirp NIC. AOSP
    lets `config_ethernet_interfaces` map an interface to the default capabilities
    ("*", which includes NOT_METERED) and override its transport ("1" = WIFI). The
    Cuttlefish static RRO replaces the whole array at runtime, so both the overlay
    and the base resource are patched; a patch that lands on only one of them can
    silently leave eth0 as ETHERNET until boot.
    """

    def test_overlay_maps_eth0_to_wifi_and_keeps_the_eth1_entry(self) -> None:
        patch = (
            IMAGE_DIR
            / "patches/device/google/cuttlefish/0003-openwsa-report-transport-wifi.patch"
        ).read_text(encoding="utf-8")
        self.assertIn("a/shared/overlays/connectivity/res/values/config.xml", patch)
        self.assertIn("config_ethernet_interfaces", patch)
        self.assertIn("+        <item>eth0;*;;1</item>", patch)
        # The array is replaced as a whole, so the existing eth1 restriction must stay.
        self.assertNotIn("-        <item>eth1;11,12,14;;</item>", patch)
        self.assertIn("         <item>eth1;11,12,14;;</item>", patch)

    def test_base_resource_also_carries_the_entry(self) -> None:
        patch = (
            IMAGE_DIR
            / "patches/packages/modules/Connectivity/0001-openwsa-report-transport-wifi.patch"
        ).read_text(encoding="utf-8")
        self.assertIn("a/service/ServiceConnectivityResources/res/values/config.xml", patch)
        self.assertIn("+        <item>eth0;*;;1</item>", patch)

    def test_preflight_checks_both_copies_and_the_eth1_entry(self) -> None:
        script = (IMAGE_DIR / "aosp17.sh").read_text(encoding="utf-8")
        self.assertIn("shared/overlays/connectivity/res/values/config.xml", script)
        self.assertIn("service/ServiceConnectivityResources/res/values/config.xml", script)
        self.assertIn("<item>eth0;*;;1</item>", script)
        self.assertIn("<item>eth1;11,12,14;;</item>", script)
        self.assertIn("Wi-Fi reporting is missing", script)


class AgentImageIntegrityTests(unittest.TestCase):
    """拖放与多窗口在代理 APK 里；镜像必须带当前包，而不是只带一个能开机的包。

    stage 只复制文件，旧包或半新包会安静地留在镜像里；拖放回归只有在开机后
    才能发现。预检因此用预编译包自带的 SHA256SUMS 校验暂存的 APK，并检查 dex
    里确实有宿主依赖的命令字符串。
    """

    def test_preflight_hashes_the_staged_agent_apk(self) -> None:
        script = (IMAGE_DIR / "aosp17.sh").read_text(encoding="utf-8")
        self.assertIn("sha256sum -c --quiet SHA256SUMS", script)
        self.assertIn("Staged agent APK does not match SHA256SUMS", script)

    def test_preflight_requires_the_drop_and_window_command_strings(self) -> None:
        script = (IMAGE_DIR / "aosp17.sh").read_text(encoding="utf-8")
        for op in (
            "FILE_RECEIVE",
            "APK_INSTALL",
            "WINDOW_CREATE",
            "DISPLAY_DENSITY",
            "window_id",
            "sys.openwsa.camera.stream",
            "agent_version",
        ):
            self.assertIn(op, script)
        self.assertIn("AGENTOPS", script)

    def _agent_ops_checker(self) -> str:
        import re

        script = (IMAGE_DIR / "aosp17.sh").read_text(encoding="utf-8")
        match = re.search(r"<<'AGENTOPS'\n(.*?)\nAGENTOPS", script, re.S)
        self.assertIsNotNone(match, "the agent dex check is not in aosp17.sh")
        return match.group(1)

    def _run(self, tmp: Path, entries: dict[str, bytes]) -> subprocess.CompletedProcess:
        apk = tmp / "openwsa-agent.apk"
        with zipfile.ZipFile(apk, "w") as zf:
            for name, data in entries.items():
                zf.writestr(name, data)
        checker = tmp / "check.py"
        checker.write_text(self._agent_ops_checker(), encoding="utf-8")
        return subprocess.run(
            [sys.executable, str(checker), str(apk)],
            capture_output=True,
            text=True,
            check=False,
        )

    def test_apk_with_drop_and_window_ops_passes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            result = self._run(
                Path(tmp),
                {
                    "classes.dex": (
                        b"FILE_RECEIVE\x00APK_INSTALL\x00WINDOW_CREATE\x00"
                        b"DISPLAY_DENSITY\x00window_id\x00sys.openwsa.camera.stream\x00"
                        b"agent_version\x00"
                    )
                },
            )
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_apk_missing_a_drop_op_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            result = self._run(Path(tmp), {"classes.dex": b"FILE_RECEIVE\x00"})
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("APK_INSTALL", result.stderr)


class WebViewOverlayTests(unittest.TestCase):
    """ADR-0025：冻结后仍要能换 WebView。

    WebViewUpdateService 在 startCoreServices 用系统 context 解析
    config_webview_packages，运行期 RRO 不影响 system AssetManager，所以该文件必须
    静态合并进 framework-res.apk；而 generic_system.mk 的
    PRODUCT_ENFORCE_RRO_TARGETS := * 会默认把 overlay 变成 RRO，必须显式排除。
    这些在任何一处失效时都是"开机后才发现 provider 列表没变"，所以在预检/构建末都查。
    """

    OVERLAY = "device/openwsa_x86_64/overlay_static/frameworks/base/core/res/res/xml/config_webview_packages.xml"

    def test_overlay_keeps_aosp_provider_and_adds_the_post_install_one(self) -> None:
        xml = (IMAGE_DIR / self.OVERLAY).read_text(encoding="utf-8")
        self.assertIn('packageName="com.android.webview"', xml)
        self.assertIn('packageName="org.openwsa.webview"', xml)
        self.assertIn('availableByDefault="true"', xml)
        self.assertIn('availableByDefault="false"', xml)
        root = ElementTree.fromstring(xml)
        self.assertEqual(root.tag, "webviewproviders")
        providers = root.findall("webviewprovider")
        self.assertGreaterEqual(len(providers), 2)

    def test_post_install_provider_signature_is_the_aosp_testkey(self) -> None:
        # 证书是公开 testkey 的 X.509 DER；改错/换 key 在 user 构建里只会表现为
        # "Incorrect signature" 的静默失效，所以把 DER 的 SHA-256 固定住。
        xml = (IMAGE_DIR / self.OVERLAY).read_text(encoding="utf-8")
        root = ElementTree.fromstring(xml)
        provider = next(
            p for p in root.findall("webviewprovider")
            if p.get("packageName") == "org.openwsa.webview"
        )
        signature = provider.findtext("signature")
        self.assertIsNotNone(signature)
        der = base64.b64decode(signature)
        self.assertEqual(len(der), 1196)
        self.assertEqual(
            hashlib.sha256(der).hexdigest(),
            "a40da80a59d170caa950cf15c18c454d47a39b26989d8b640ecd745ba71bf5dc",
        )

    def test_root_is_static_and_excluded_from_rro_enforcement(self) -> None:
        mk = (
            IMAGE_DIR / "device/openwsa_x86_64/openwsa_x86_64.mk"
        ).read_text(encoding="utf-8")
        self.assertIn(
            "PRODUCT_PACKAGE_OVERLAYS += device/openwsa/openwsa_x86_64/overlay_static",
            mk,
        )
        self.assertIn(
            "device/openwsa/openwsa_x86_64/overlay_static/frameworks/base/core/res/res",
            mk,
        )
        # The pre-existing framework-res overlay keeps its old (runtime RRO) behaviour;
        # freezing must not silently switch those booleans to static merging.
        self.assertNotIn(
            "device/openwsa/openwsa_x86_64/overlay/frameworks/base/core/res/res",
            mk.split("PRODUCT_ENFORCE_RRO_EXCLUDED_OVERLAYS", 1)[1].split("PRODUCT_COPY_FILES", 1)[0],
        )

    def test_preflight_and_build_end_check_the_static_merge(self) -> None:
        script = (IMAGE_DIR / "aosp17.sh").read_text(encoding="utf-8")
        self.assertIn("config_webview_packages.xml", script)
        self.assertIn("PRODUCT_ENFORCE_RRO_EXCLUDED_OVERLAYS", script)
        self.assertIn("org.openwsa.webview", script)
        # 构建末必须证明文件真的进了 framework-res.apk（静态合并），而不是只查源码。
        self.assertIn("framework-res.apk", script)
        self.assertIn("framework_res", script)


class FinalImageIntegrationTests(unittest.TestCase):
    """最终轮镜像新增项：V4L2 APEX/配置/重启触发器、openwsa_sharefs 与 NativeBridge 解耦。"""

    def test_camera_v4l2_apex_and_external_camera_config(self) -> None:
        board = (IMAGE_DIR / "device/openwsa_x86_64/BoardConfig.mk").read_text(encoding="utf-8")
        self.assertIn(
            "androidboot.vendor.apex.com.google.emulated.camera.provider.hal=com.google.emulated.camera.provider.hal.v4l2",
            board,
        )
        prep = (IMAGE_DIR / "prepare-whp.py").read_text(encoding="utf-8")
        self.assertIn(
            '"androidboot.vendor.apex.com.google.emulated.camera.provider.hal": "com.google.emulated.camera.provider.hal.v4l2"',
            prep,
        )
        xml_path = IMAGE_DIR / "device/openwsa_x86_64/external_camera_config.xml"
        root = ElementTree.parse(xml_path).getroot()
        self.assertEqual(root.tag, "ExternalCamera")
        limits = root.findall("./Device/FpsList/Limit")
        self.assertGreaterEqual(len(limits), 1)
        prev_w, prev_h, prev_fps = 0, 0, 1000.0
        for lim in limits:
            w = int(lim.get("width", "0"))
            h = int(lim.get("height", "0"))
            fps = float(lim.get("fpsBound", "0"))
            self.assertGreater(w, prev_w)
            self.assertGreater(h, prev_h)
            self.assertLess(fps, prev_fps)
            prev_w, prev_h, prev_fps = w, h, fps

    def test_camera_hal_stops_reconfiguring_the_stream_for_every_frame(self) -> None:
        # v4l2loopback has no V4L2_CAP_TIMEPERFRAME, so setV4l2FpsLocked() returned -EINVAL
        # without recording the rate; processCaptureRequest() then saw
        # requestFpsMax != mV4l2StreamingFps on every request and stopped/restarted the
        # whole stream (S_FMT+REQBUFS+QBUF+STREAMON) before each frame. REQBUFS resets every
        # buffer's bytesused to sizeimage, so the next DQBUF could return 4 bytes/pixel
        # against the 3 bytes/pixel clamp and the session died.
        patch = (
            IMAGE_DIR
            / "patches/hardware/interfaces/0001-camera-hal-producer-paced-fps-and-mjpeg-buffer.patch"
        ).read_text(encoding="utf-8")
        self.assertIn("ExternalCameraDeviceSession.cpp", patch)
        self.assertIn("mV4l2StreamingFps = fps;", patch)
        self.assertIn("ExternalCameraDeviceSession.h", patch)
        self.assertIn("kMaxBytesPerPixel = 4", patch)

    def test_openwsa_rc_has_camera_sharefs_and_native_bridge_triggers(self) -> None:
        rc = (IMAGE_DIR / "device/openwsa_x86_64/openwsa.rc").read_text(encoding="utf-8")
        self.assertIn("on property:sys.openwsa.camera.stream=1", rc)
        self.assertIn("restart vendor.camera.provider-ext", rc)
        self.assertIn("on property:sys.openwsa.sharefs=1", rc)
        for mode in ("berberis", "libndk", "off"):
            self.assertIn(f"property:ro.boot.openwsa.native_bridge={mode}", rc)
        # binfmt_misc must be mounted unconditionally at early-init. berberis.rc's
        # `on early-init && property:ro.enable.native.bridge.exec=1` is evaluated before
        # openwsa.rc writes that property, so it never runs; without this mount, exec'ing
        # an ARM64 ELF fails on a missing /proc/sys/fs/binfmt_misc/register.
        self.assertIn("on early-init\n    mount binfmt_misc binfmt_misc /proc/sys/fs/binfmt_misc", rc)
        prop_te = (IMAGE_DIR.parent / "guest/agent/integration/sepolicy/property.te").read_text(encoding="utf-8")
        self.assertIn("system_internal_prop(openwsa_agent_prop)", prop_te)
        agent_te = (IMAGE_DIR.parent / "guest/agent/integration/sepolicy/openwsa_agent.te").read_text(encoding="utf-8")
        self.assertIn("set_prop(openwsa_agent, openwsa_agent_prop)", agent_te)

    def test_sharefs_daemon_and_sepolicy_staged(self) -> None:
        sharefs = IMAGE_DIR.parent / "guest/sharefs"
        self.assertTrue((sharefs / "Android.bp").is_file())
        self.assertTrue((sharefs / "openwsa_sharefs.cpp").is_file())
        self.assertTrue((sharefs / "openwsa_sharefs.rc").is_file())
        te = (sharefs / "sepolicy/openwsa_sharefs.te").read_text(encoding="utf-8")
        self.assertIn("type openwsa_sharefs, domain, coredomain;", te)
        self.assertIn("unconstrained_vsock_violators", te)
        self.assertIn("allow mediaprovider_app fuse:", te)
        script = (IMAGE_DIR / "aosp17.sh").read_text(encoding="utf-8")
        self.assertIn("guest/sharefs", script)
        self.assertIn("openwsa_sharefs", script)

    def test_hwc3_reports_host_mode_changes_as_reconnects(self) -> None:
        # virtio-gpu hotplug keeps the connector connected and only swaps the mode set. The
        # ranchu HWC3 used to re-apply the new mode to the CRTC and still return kNoChange, so
        # SurfaceFlinger never re-read the display configs: it kept committing 720x1600 against
        # a CRTC that was already on the new mode and every atomic commit failed with EINVAL.
        patch = (
            IMAGE_DIR
            / "patches/device/generic/goldfish/0001-openwsa-hwc3-report-mode-changes.patch"
        ).read_text(encoding="utf-8")
        self.assertIn("DrmDisplay.cpp", patch)
        self.assertIn("DrmDisplay.h", patch)
        self.assertIn("DrmClient.cpp", patch)
        self.assertIn("ComposerClient.cpp", patch)
        self.assertIn("kModeChanged", patch)
        # The new state must reach SurfaceFlinger as a connect, not be filtered out.
        self.assertIn(".connected = change != DrmHotplugChange::kDisconnected", patch)
        # The comparison has to look at the mode set, not only at the connector status.
        self.assertIn("newModeBlobId != oldModeBlobId", patch)
        # A reconnect arrives for a display that already exists: re-create it so the reported
        # config is the new size, and keep the map insert from asserting on the old key.
        self.assertIn("destroyDisplayLocked(displayId);", patch)
        self.assertIn("mDisplays[displayId] = std::move(display);", patch)

    def test_native_bridge_decoupling_in_aosp17_and_prepare_whp(self) -> None:
        script = (IMAGE_DIR / "aosp17.sh").read_text(encoding="utf-8")
        self.assertIn("decouple_native_bridge_props", script)
        self.assertIn("must not hardcode ro.dalvik.vm.native.bridge", script)
        # The binfmt_misc mount cannot stay in berberis.rc: its early-init action is
        # evaluated before openwsa.rc sets ro.enable.native.bridge.exec, so preflight
        # has to require the explicit mount in openwsa.rc.
        self.assertIn("must mount binfmt_misc at early-init", script)
        # Ensure apply_aosp_patches actually iterates over patch dirs and does not recurse.
        apply_fn = script.split("apply_aosp_patches() {", 1)[1].split("\n}", 1)[0]
        self.assertIn('apply_patch_dir "$dir" "$record_file"', apply_fn)
        self.assertNotIn("apply_aosp_patches", apply_fn)
        # Ensure openwsa.rc lands in system_ext (init domain), not vendor (vendor_init).
        mk = (IMAGE_DIR / "device/openwsa_x86_64/openwsa_x86_64.mk").read_text(encoding="utf-8")
        self.assertIn("$(TARGET_COPY_OUT_SYSTEM_EXT)/etc/init/openwsa.rc", mk)
        self.assertNotIn("$(TARGET_COPY_OUT_VENDOR)/etc/init/openwsa.rc", mk)
        self.assertIn("system_ext/etc/init/openwsa.rc", script)
        prep = (IMAGE_DIR / "prepare-whp.py").read_text(encoding="utf-8")
        self.assertIn("--native-bridge", prep)
        self.assertIn('"androidboot.openwsa.native_bridge"', prep)


if __name__ == "__main__":
    unittest.main()
