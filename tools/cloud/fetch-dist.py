#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Wait for an OpenWSA cloud build, pull its dist, verify it, and optionally stop the instance.

The build itself writes its log on the build machine. This tool watches that log, then
copies the newest ``out/m2-dist.*`` directory that carries a ``SHA256SUMS`` file to the
local machine, checks every hash, and (with ``--stop``) stops the instance with
``StoppedMode=StopCharging``.

Why a tool instead of a few scp commands: the fixed cost of a batch is dominated by the
instance hour and the transfer, and the tail of the batch (discover the right dist, pull
2 GB, verify, stop) is where a human leaves the instance idle. It also reuses an already
downloaded host package when its hash in ``SHA256SUMS`` matches a local copy, which saves
the 858 MB of ``cvd-host_package.tar.gz`` that has been identical in every build so far.

Examples:
    python tools/cloud/fetch-dist.py --log /data/builder/logs/build-b8.log \
        --dest .artifacts/image-batch8 --stop
    python tools/cloud/fetch-dist.py --log ... --dest ... --host root@1.2.3.4

Standard library only; the ECS helpers are read from tools/cloud/ecs-bandwidth.py.
"""

from __future__ import annotations

import argparse
import hashlib
import importlib.util
import os
import pathlib
import re
import shutil
import subprocess
import sys
import time
from datetime import datetime

HERE = pathlib.Path(__file__).resolve().parent
DEFAULT_KEY = os.path.expanduser("~/.ssh/id_ed25519_zhixin")


def load_ecs():
    spec = importlib.util.spec_from_file_location("ecs_bandwidth", HERE / "ecs-bandwidth.py")
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    spec.loader.exec_module(module)
    return module


def ssh(host: str, key: str, command: str, timeout: int = 60) -> subprocess.CompletedProcess:
    # The build log carries UTF-8 Chinese; on Windows the default locale codec (GBK)
    # raises UnicodeDecodeError while the build is still writing, and the caller then
    # parses a None segment. Decode explicitly and never fail on a split character.
    return subprocess.run(
        ["ssh", "-i", key, "-o", "BatchMode=yes", "-o", "ConnectTimeout=15", host, command],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
    )


def scp(host: str, key: str, remote: str, local: pathlib.Path) -> None:
    subprocess.run(
        ["scp", "-i", key, "-o", "BatchMode=yes", f"{host}:{remote}", str(local)],
        check=True,
    )


def tail_log(host: str, key: str, log: str, size: int = 6000) -> str:
    result = ssh(host, key, f"tail -c {size} {log} 2>/dev/null", timeout=45)
    return result.stdout or ""


def log_state(text: str) -> str:
    """Classify the tail of a build log: complete, failed, or still running."""
    # `m` prints "#### build completed successfully" for every sub-target (m nothing,
    # m se_freeze_test, ...), which is why a bare substring match for "build complete"
    # declared the build finished during preflight and pulled a stale dist. Only the
    # script's own "=====" banner lines count.
    for line in text.splitlines():
        stripped = line.strip()
        if stripped.startswith("=====") and "build complete" in stripped:
            return "complete"
        if stripped.startswith("=====") and "ABORTED" in stripped:
            return "failed"
        if "ninja failed with:" in stripped or "failed to build some targets" in stripped:
            return "failed"
    return "running"


def last_start_epoch(text: str) -> float:
    """Epoch of the last '===== ... build start <iso>' line, or 0 when absent."""
    for line in reversed(text.splitlines()):
        if "build start" not in line or not line.strip().startswith("====="):
            continue
        match = re.search(r"(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d[+-]\d\d:\d\d)", line)
        if match:
            return datetime.fromisoformat(match.group(1)).timestamp()
    return 0.0


def current_run(text: str) -> str:
    """Drop everything before the last 'build start' so a previous run's end marker
    (the log is appended to) cannot be mistaken for this run's."""
    marker = text.rfind("build start")
    return text[marker:] if marker >= 0 else text


def parse_sums(text: str) -> dict[str, str]:
    """SHA256SUMS -> {file name: digest}. Names are kept relative to the dist dir."""
    sums = {}
    for line in text.splitlines():
        parts = line.split()
        if len(parts) != 2 or len(parts[0]) != 64:
            continue
        sums[parts[1]] = parts[0].lower()
    return sums


def sha256_file(path: pathlib.Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(8 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def find_reusable(name: str, digest: str, roots: list[pathlib.Path]) -> pathlib.Path | None:
    """Return a local file named `name` whose hash is `digest`, searching the reuse roots."""
    for root in roots:
        if not root.is_dir():
            continue
        for candidate in root.rglob(name):
            try:
                if sha256_file(candidate) == digest:
                    return candidate
            except OSError:
                continue
    return None


def newest_dist(host: str, key: str, source_dir: str, since: float) -> str:
    """Newest m2-dist.* with SHA256SUMS that was written after `since`."""
    command = (
        f"find {source_dir}/out -maxdepth 1 -type d -name 'm2-dist.*' "
        "-printf '%T@ %p\\n' 2>/dev/null | sort -rn"
    )
    result = ssh(host, key, command)
    for line in result.stdout.splitlines():
        parts = line.split(maxsplit=1)
        if len(parts) != 2:
            continue
        try:
            mtime = float(parts[0])
        except ValueError:
            continue
        if mtime < since:
            break  # the list is newest first
        path = parts[1].strip()
        probe = ssh(host, key, f"test -f {path}/SHA256SUMS && echo yes")
        if probe.stdout.strip() == "yes":
            return path
    return ""


def wait_for_build(host: str, key: str, log: str, timeout: float, interval: float) -> tuple[str, str]:
    deadline = time.time() + timeout
    state = "running"
    last_print = 0.0
    segment = ""
    while time.time() < deadline:
        # A wide window is needed to find this run's "build start" line; the log grows to
        # several MB and the batch script appends to it.
        text = tail_log(host, key, log, 200_000)
        segment = current_run(text)
        state = log_state(segment)
        if state != "running":
            return state, segment
        now = time.time()
        if now - last_print >= 60:
            last_line = next((line for line in reversed(segment.splitlines()) if line.strip()), "")
            print(f"  [{time.strftime('%H:%M:%S')}] {last_line[-160:]}", flush=True)
            last_print = now
        time.sleep(interval)
    return "timeout", segment


def resolve_host(ecs, instance: str, region: str) -> str:
    data = ecs.call("DescribeInstances", {"InstanceIds": f'["{instance}"]'}, region)
    items = data.get("Instances", {}).get("Instance", [])
    if not items:
        raise SystemExit(f"instance {instance} not found in {region}")
    info = items[0]
    if info.get("Status") != "Running":
        raise SystemExit(f"instance {instance} is {info.get('Status')}, not Running")
    addresses = info.get("PublicIpAddress", {}).get("IpAddress", [])
    if not addresses:
        raise SystemExit(f"instance {instance} has no public IP")
    return f"root@{addresses[0]}"


def fetch(host: str, key: str, dist: str, dest: pathlib.Path, reuse_roots: list[pathlib.Path]) -> tuple[bool, list[str]]:
    dest.mkdir(parents=True, exist_ok=True)
    sums_path = dest / "SHA256SUMS"
    try:
        scp(host, key, f"{dist}/SHA256SUMS", sums_path)
    except subprocess.CalledProcessError as error:
        return False, [f"SHA256SUMS: scp failed ({error.returncode})"]
    sums = parse_sums(sums_path.read_text(encoding="utf-8"))
    if not sums:
        return False, ["SHA256SUMS is empty or unparsable"]

    problems: list[str] = []
    skipped: list[str] = []
    for name, digest in sums.items():
        target = dest / name
        if target.is_file() and sha256_file(target) == digest:
            skipped.append(f"{name} (already verified)")
            continue
        reusable = find_reusable(name, digest, reuse_roots)
        if reusable is not None:
            print(f"  reuse {name} from {reusable}", flush=True)
            if target.exists():
                target.unlink()
            if reusable.stat().st_dev == dest.stat().st_dev:
                os.link(reusable, target)
            else:
                shutil.copyfile(reusable, target)
            skipped.append(f"{name} (reused)")
            continue
        print(f"  fetch {name}", flush=True)
        try:
            scp(host, key, f"{dist}/{name}", target)
        except subprocess.CalledProcessError as error:
            problems.append(f"{name}: scp failed ({error.returncode})")
            continue
        got = sha256_file(target)
        if got != digest:
            problems.append(f"{name}: expected {digest}, got {got}")
    return not problems, problems + skipped


def stop_instance(ecs, instance: str, region: str) -> None:
    ecs.call("StopInstance", {"InstanceId": instance, "StoppedMode": "StopCharging"}, region)
    for _ in range(60):
        data = ecs.call("DescribeInstances", {"InstanceIds": f'["{instance}"]'}, region)
        info = data["Instances"]["Instance"][0]
        if info.get("Status") == "Stopped":
            attr = ecs.call("DescribeInstanceAttribute", {"InstanceId": instance}, region)
            mode = attr.get("StoppedMode")
            print(f"stopped, StoppedMode={mode}")
            if mode != "StopCharging":
                raise SystemExit(f"instance stopped with StoppedMode={mode}; expected StopCharging")
            return
        time.sleep(5)
    raise SystemExit("instance did not report Stopped within 5 minutes")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--log", required=True, help="build log path on the build machine")
    parser.add_argument("--dest", required=True, type=pathlib.Path, help="local directory for the dist")
    parser.add_argument("--source-dir", default="/data/builder/openwsa-aosp17", help="AOSP checkout on the build machine")
    parser.add_argument("--host", help="root@ip; resolved from the instance when omitted")
    parser.add_argument("--instance", default=None)
    parser.add_argument("--region", default=None)
    parser.add_argument("--key", default=DEFAULT_KEY)
    parser.add_argument("--timeout", type=float, default=150, help="minutes of build time to wait")
    parser.add_argument("--interval", type=float, default=30, help="log poll interval in seconds")
    parser.add_argument("--reuse-root", action="append", default=[""], help="local tree to reuse matching files from")
    parser.add_argument("--stop", action="store_true", help="stop the instance (StopCharging) after verification")
    args = parser.parse_args()

    ecs = load_ecs()
    instance = args.instance or ecs.DEFAULT_INSTANCE
    region = args.region or ecs.DEFAULT_REGION
    host = args.host or resolve_host(ecs, instance, region)
    key = os.path.expanduser(args.key)

    print(f"host: {host}")
    print(f"log:  {args.log}")
    state, segment = wait_for_build(host, key, args.log, args.timeout * 60, args.interval)
    print(f"build state: {state}")
    if state != "complete":
        print(tail_log(host, key, args.log, 4000))
        return 2

    # A complete banner alone is not enough: a stale dist would pass verification and
    # hide a build that never produced its own. Require the dist to be newer than this
    # run's start line.
    since = last_start_epoch(segment)
    dist = newest_dist(host, key, args.source_dir, max(since - 5, 0))
    if not dist:
        raise SystemExit("build reported complete but no m2-dist.* newer than the run start has SHA256SUMS")
    print(f"dist: {dist}")

    roots = []
    for item in args.reuse_root:
        root = pathlib.Path(item) if item else pathlib.Path(".artifacts")
        if root.is_dir():
            roots.append(root)
    ok, notes = fetch(host, key, dist, args.dest, roots)
    for note in notes:
        print(f"  {note}")
    print(f"verify: {'OK' if ok else 'FAILED'}")
    if not ok:
        return 3

    if args.stop:
        stop_instance(ecs, instance, region)
    return 0


if __name__ == "__main__":
    sys.exit(main())
