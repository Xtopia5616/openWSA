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
"""

import sys
from pathlib import Path


def collect(product_out: Path, partition: str, release: str) -> dict[str, Path]:
    module_root = product_out / partition / "lib" / "modules"
    if not module_root.is_dir():
        return {}
    module_dirs = [path for path in sorted(module_root.glob("*")) if path.is_dir()]
    if len(module_dirs) > 1:
        sys.exit(f"Expected one module directory under {module_root}, found {module_dirs}")
    if not module_dirs:
        return {}
    module_dir = module_dirs[0]
    if module_dir.name != release:
        sys.exit(f"{module_dir} is for another kernel release, not {release}")
    modules = {}
    for module in sorted(module_dir.glob("*.ko")):
        data = module.read_bytes()
        at = data.find(b"vermagic=")
        vermagic = data[at + 9 : data.index(b"\0", at)].split()[0].decode() if at >= 0 else ""
        if vermagic != release:
            sys.exit(f"{module} has vermagic {vermagic or 'none'}, expected {release}")
        modules[module.name] = module
    return modules


def main() -> int:
    if len(sys.argv) != 4:
        sys.exit("Usage: verify-modules.py PRODUCT_OUT STAGED_KERNEL_DIR KERNEL_RELEASE")
    product_out, staged, release = Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3]
    staged_gki = {module.name for module in staged.glob("*.ko")}
    staged_vendor = {module.name for module in (staged / "vendor_dlkm").glob("*.ko")}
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
    expected_vendor = staged_vendor - ramdisk_names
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
