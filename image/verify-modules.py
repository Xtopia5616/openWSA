#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Verify that a product build consumed a staged OpenWSA kernel.

Arguments: PRODUCT_OUT STAGED_KERNEL_DIR KERNEL_RELEASE

The staged directory is the one written by `image/aosp17.sh stage`. Every
installed .ko must be built for KERNEL_RELEASE. system_dlkm must contain every
staged GKI module. vendor_dlkm must contain every staged virtual device module
that is not in the first stage ramdisk. Modules used in the first stage ramdisk
may also exist in system_dlkm, because the ramdisk carries a copy for early
boot.

Android 17 builds `system_dlkm` and `vendor_dlkm` straight into EROFS images and
leaves no .ko files in the product tree, so the partition content is read from
`installed-files-<partition>.txt` when the directory has no modules. The staged
kernel was already checked module by module by `image/kernel.sh verify`, so a
manifest-only partition still pins the module set.
"""

import sys
from pathlib import Path

# Product partition name -> suffix of its installed-files manifest.
MANIFESTS = {
    "system_dlkm": "system_dlkm",
    "vendor_dlkm": "vendor_dlkm",
    "vendor_ramdisk": "vendor-ramdisk",
    "ramdisk": "ramdisk",
}


def _vermagic(module: Path) -> str:
    data = module.read_bytes()
    at = data.find(b"vermagic=")
    if at < 0:
        return ""
    return data[at + 9 : data.index(b"\0", at)].split()[0].decode()


def _collect_dir(module_dir: Path, release: str) -> dict[str, Path]:
    modules = {}
    for module in sorted(module_dir.glob("*.ko")):
        vermagic = _vermagic(module)
        if vermagic != release:
            sys.exit(f"{module} has vermagic {vermagic or 'none'}, expected {release}")
        modules[module.name] = module
    return modules


def _collect_manifest(product_out: Path, partition: str) -> dict[str, None]:
    manifest = product_out / f"installed-files-{MANIFESTS[partition]}.txt"
    if not manifest.is_file():
        return {}
    modules = {}
    for line in manifest.read_text(errors="replace").splitlines():
        fields = line.split()
        if not fields:
            continue
        path = fields[-1]
        if path.endswith(".ko"):
            modules[path.rsplit("/", 1)[-1]] = None
    return modules


def collect(product_out: Path, partition: str, release: str) -> dict[str, Path | None]:
    module_root = product_out / partition / "lib" / "modules"
    modules: dict[str, Path | None] = {}
    if module_root.is_dir():
        module_dirs = [path for path in sorted(module_root.glob("*")) if path.is_dir()]
        if len(module_dirs) > 1:
            sys.exit(f"Expected one module directory under {module_root}, found {module_dirs}")
        if module_dirs:
            module_dir = module_dirs[0]
            if module_dir.name != release:
                sys.exit(f"{module_dir} is for another kernel release, not {release}")
            modules = _collect_dir(module_dir, release)
        elif any(module_root.glob("*.ko")):
            modules = _collect_dir(module_root, release)
    if modules:
        return modules
    return _collect_manifest(product_out, partition)


# dummy-cpufreq is a test driver with a two-entry frequency table. Loading it
# registers a fake policy that Android turns into bogus CPU capacity, which
# ADR-0011 rules out, so the product does not install it on any partition.
EXCLUDED_MODULES = {"dummy-cpufreq.ko"}


def main() -> int:
    if len(sys.argv) != 4:
        sys.exit("Usage: verify-modules.py PRODUCT_OUT STAGED_KERNEL_DIR KERNEL_RELEASE")
    product_out, staged, release = Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3]
    staged_gki = {module.name for module in staged.glob("*.ko")} - EXCLUDED_MODULES
    staged_vendor = {
        module.name for module in (staged / "vendor_dlkm").glob("*.ko")
    } - EXCLUDED_MODULES
    if not staged_gki or not staged_vendor:
        sys.exit(f"Expected staged GKI and virtual device modules in {staged}")
    staged_all = staged_gki | staged_vendor

    installed = {
        partition: collect(product_out, partition, release)
        for partition in ("system_dlkm", "vendor_dlkm", "vendor_ramdisk", "ramdisk")
    }
    if not installed["system_dlkm"]:
        sys.exit(f"No modules installed under {product_out / 'system_dlkm'}")

    system_names = set(installed["system_dlkm"])
    if system_names != staged_gki:
        missing = sorted(staged_gki - system_names)
        extra = sorted(system_names - staged_gki)
        sys.exit(f"system_dlkm module mismatch. Missing: {missing}. Extra: {extra}.")

    ramdisk_names = set(installed["vendor_ramdisk"]) | set(installed["ramdisk"])
    if "dummy-cpufreq.ko" in ramdisk_names:
        sys.exit("dummy-cpufreq.ko must not be loaded in the first-stage ramdisk (ADR-0011)")

    # The first stage ramdisk may carry GKI modules for early boot; those are not
    # vendor modules and staying out of vendor_dlkm is the point.
    ramdisk_vendor = ramdisk_names & staged_vendor
    expected_vendor = staged_vendor - ramdisk_vendor
    vendor_names = set(installed["vendor_dlkm"])
    if vendor_names != expected_vendor:
        missing = sorted(expected_vendor - vendor_names)
        extra = sorted(vendor_names - expected_vendor)
        sys.exit(f"vendor_dlkm module mismatch. Missing: {missing}. Extra: {extra}.")
    if vendor_names & ramdisk_names:
        sys.exit(f"Modules installed twice in vendor_dlkm and the ramdisk: {sorted(vendor_names & ramdisk_names)}")

    installed_all = set().union(*(modules.keys() for modules in installed.values()))
    if installed_all != staged_all:
        missing = sorted(staged_all - installed_all)
        extra = sorted(installed_all - staged_all)
        sys.exit(f"Installed modules do not match the staged kernel. Missing: {missing}. Extra: {extra}.")

    summary = ", ".join(
        f"{partition} {len(modules)}" for partition, modules in installed.items() if modules
    )
    print(f"Installed kernel modules: {len(installed_all)} ({summary}) at vermagic {release}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
