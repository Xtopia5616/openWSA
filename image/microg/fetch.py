#!/usr/bin/env python3
"""Download and verify the pinned microG release APKs (ADR-0016).

    python3 image/microg/fetch.py DEST_DIR [--lock FILE] [--offline]

Each asset in microg.lock.json is fetched (resuming partial files), then checked for size,
SHA-256 and signing certificate. The certificate check reads the APK Signature Scheme v2/v3
block, so it does not depend on any Android tooling. The same certificate is hard-coded in the
framework patch (OpenWsaSignatureSpoof); a file that passes here is the only kind the patch
will honour. Files that already verify are left alone, so the script is safe to run on every
`image/aosp17.sh stage`.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import struct
import sys
import time
import urllib.error
import urllib.request
import zipfile
from pathlib import Path

LOCK = Path(__file__).with_name("microg.lock.json")
SIG_BLOCK_MAGIC = b"APK Sig Block 42"
SCHEME_V2 = 0x7109871A
SCHEME_V3 = 0xF05368C0


class FetchError(RuntimeError):
    pass


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def _read_u32(buf: bytes, pos: int) -> tuple[int, int]:
    if pos + 4 > len(buf):
        raise FetchError("truncated APK signing block")
    return struct.unpack_from("<I", buf, pos)[0], pos + 4


def signing_cert_sha256(apk: Path) -> list[str]:
    """SHA-256 of every DER certificate in the first v2/v3 signer of the APK."""
    data = apk.read_bytes()
    eocd = data.rfind(b"PK\x05\x06")
    if eocd < 0:
        raise FetchError(f"{apk.name}: no ZIP end-of-central-directory record")
    cd_offset = struct.unpack_from("<I", data, eocd + 16)[0]
    if data[cd_offset - 16:cd_offset] != SIG_BLOCK_MAGIC:
        raise FetchError(f"{apk.name}: no APK signing block (v1-only signatures are not accepted)")
    block_size = struct.unpack_from("<Q", data, cd_offset - 24)[0]
    start = cd_offset - block_size - 8
    if start < 0 or struct.unpack_from("<Q", data, start)[0] != block_size:
        raise FetchError(f"{apk.name}: malformed APK signing block")
    pos, end = start + 8, cd_offset - 24
    while pos < end:
        pair_len = struct.unpack_from("<Q", data, pos)[0]
        pair_id = struct.unpack_from("<I", data, pos + 8)[0]
        value = data[pos + 12:pos + 8 + pair_len]
        pos += 8 + pair_len
        if pair_id not in (SCHEME_V2, SCHEME_V3):
            continue
        # signers sequence -> first signer -> signed data -> digests, certificates
        _, p = _read_u32(value, 0)          # length of signers sequence
        _, p = _read_u32(value, p)          # length of first signer
        signed_len, p = _read_u32(value, p)
        signed = value[p:p + signed_len]
        digests_len, q = _read_u32(signed, 0)
        q += digests_len
        certs_len, q = _read_u32(signed, q)
        certs_end = q + certs_len
        found = []
        while q < certs_end:
            n, q = _read_u32(signed, q)
            found.append(hashlib.sha256(signed[q:q + n]).hexdigest())
            q += n
        if found:
            return found
    raise FetchError(f"{apk.name}: no v2/v3 signer certificate found")


def verify(path: Path, asset: dict, cert: str) -> str | None:
    """Return None when the file is the pinned asset, otherwise the reason it is not."""
    if not path.is_file():
        return "missing"
    if path.stat().st_size != asset["size"]:
        return f"size {path.stat().st_size} != {asset['size']}"
    digest = sha256_file(path)
    if digest != asset["sha256"]:
        return f"sha256 {digest} != {asset['sha256']}"
    try:
        certs = signing_cert_sha256(path)
    except (FetchError, struct.error, OSError) as exc:
        return str(exc)
    if certs != [cert]:
        return f"signing certificate {certs} is not the microG release key {cert}"
    with zipfile.ZipFile(path) as z:
        if "AndroidManifest.xml" not in z.namelist():
            return "no AndroidManifest.xml"
    return None


def download(url: str, dest: Path, size: int, attempts: int = 40) -> None:
    part = dest.with_name(dest.name + ".part")
    for attempt in range(1, attempts + 1):
        have = part.stat().st_size if part.exists() else 0
        if have == size:
            break
        if have > size:
            part.unlink()
            have = 0
        req = urllib.request.Request(url, headers={"User-Agent": "openwsa-microg-fetch"})
        if have:
            req.add_header("Range", f"bytes={have}-")
        try:
            with urllib.request.urlopen(req, timeout=60) as resp:
                if have and resp.status != 206:
                    part.unlink()
                    have = 0
                    continue
                with part.open("ab") as out:
                    while True:
                        chunk = resp.read(1 << 20)
                        if not chunk:
                            break
                        out.write(chunk)
        except (urllib.error.URLError, OSError, TimeoutError) as exc:
            print(f"  attempt {attempt}/{attempts}: {exc}", file=sys.stderr)
            time.sleep(min(2 * attempt, 15))
    if not part.exists() or part.stat().st_size != size:
        raise FetchError(f"{dest.name}: could not download {size} bytes from {url}")
    part.replace(dest)


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("dest", type=Path)
    ap.add_argument("--lock", type=Path, default=LOCK)
    ap.add_argument("--offline", action="store_true", help="verify only; never download")
    args = ap.parse_args(argv)

    lock = json.loads(args.lock.read_text(encoding="utf-8"))
    cert = lock["signing_cert_sha256"]
    args.dest.mkdir(parents=True, exist_ok=True)
    for asset in lock["assets"]:
        target = args.dest / asset["install_as"]
        problem = verify(target, asset, cert)
        if problem is None:
            print(f"microG {asset['install_as']}: verified ({asset['package']} {asset['version_code']})")
            continue
        if args.offline:
            raise FetchError(f"{target}: {problem}")
        print(f"microG {asset['install_as']}: {problem}; downloading {asset['asset']}")
        if target.exists():
            target.unlink()
        download(asset["url"], target, asset["size"])
        problem = verify(target, asset, cert)
        if problem is not None:
            target.unlink(missing_ok=True)
            raise FetchError(f"{asset['install_as']} failed verification after download: {problem}")
        print(f"microG {asset['install_as']}: downloaded and verified")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except FetchError as exc:
        print(f"Error: {exc}", file=sys.stderr)
        sys.exit(1)
