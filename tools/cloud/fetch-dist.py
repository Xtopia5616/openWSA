#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Wait for an OpenWSA cloud build, pull its dist, verify it, and optionally stop the instance.

The build itself writes its log on the build machine. This tool watches that log, then
copies every dist directory this run produced that carries a ``SHA256SUMS`` file to the
local machine, checks each hash, and (with ``--stop``) stops the instance with
``StoppedMode=StopCharging``.

Both layouts count as a dist: the single ``out/m2-dist.*`` directory a plain
``aosp17.sh build`` leaves behind, and the ``out/dist-<variant>`` directories
``build-image.sh --variants`` moves them to. A build with two variants therefore pulls
both images in one go; with more than one directory, each one lands in a
``--dest`` subdirectory named after it (``.artifacts/final/dist-user`` and so on), and a
single directory keeps the old flat layout.

Why a tool instead of a few scp commands: the fixed cost of a batch is dominated by the
instance hour and the transfer, and the tail of the batch (discover the right dist, pull
2 GB, verify, stop) is where a human leaves the instance idle. It also reuses an already
downloaded host package when its hash in ``SHA256SUMS`` matches a local copy, which saves
the 858 MB of ``cvd-host_package.tar.gz`` that has been identical in every build so far.

``--seed-bundle`` packs the local offline seed bundle (keys, headers, partition metadata)
on the build machine before stopping, so the instance can be released without losing the
material local repackaging needs. Stopping without it prints a reminder.

When the build does not finish before ``--timeout`` (default 720 minutes) and ``--stop``
is given, the instance is stopped anyway: an interruption only costs a rerun, while an
idle paid instance costs money. ``--no-stop-on-timeout`` keeps it running.

Examples:
    python tools/cloud/fetch-dist.py --log /data/builder/logs/build-final.log \
        --dest .artifacts/image-final --seed-bundle .artifacts/image-final/seed-bundle.tar.gz --stop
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
import shlex
import shutil
import subprocess
import sys
import time
from datetime import datetime

HERE = pathlib.Path(__file__).resolve().parent
# The instance is recreated with a new key pair each time; OPENWSA_SSH_KEY wins, then
# the key the earlier batch runs used when it still exists.
_DEFAULT_KEYS = ("~/.ssh/id_ed25519_zhixin", "~/.ssh/id_ed25519")


def default_key() -> str:
    configured = os.environ.get("OPENWSA_SSH_KEY")
    if configured:
        return os.path.expanduser(configured)
    for candidate in _DEFAULT_KEYS:
        path = os.path.expanduser(candidate)
        if pathlib.Path(path).exists():
            return path
    return os.path.expanduser(_DEFAULT_KEYS[0])


def load_ecs():
    spec = importlib.util.spec_from_file_location("ecs_bandwidth", HERE / "ecs-bandwidth.py")
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    spec.loader.exec_module(module)
    return module


SSH_OPTIONS = ["-o", "BatchMode=yes", "-o", "ConnectTimeout=15", "-o", "StrictHostKeyChecking=accept-new"]


def ssh(host: str, key: str, command: str, timeout: int = 60) -> subprocess.CompletedProcess:
    # The build log carries UTF-8 Chinese; on Windows the default locale codec (GBK)
    # raises UnicodeDecodeError while the build is still writing, and the caller then
    # parses a None segment. Decode explicitly and never fail on a split character.
    try:
        return subprocess.run(
            ["ssh", "-i", key, *SSH_OPTIONS, host, command],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=timeout,
        )
    except subprocess.TimeoutExpired:
        return subprocess.CompletedProcess([], 124, "", f"ssh timed out after {timeout}s")


def scp(host: str, key: str, remote: str, local: pathlib.Path) -> None:
    try:
        subprocess.run(
            ["scp", "-i", key, *SSH_OPTIONS, f"{host}:{shlex.quote(remote)}", str(local)],
            check=True,
        )
    except subprocess.TimeoutExpired as error:
        raise subprocess.CalledProcessError(124, error.cmd or ["scp"]) from error


def tail_log(host: str, key: str, log: str, size: int = 6000) -> tuple[str, int]:
    """Return the log tail and the ssh exit status.

    A failed ssh (wrong key, host key changed, instance gone) used to look exactly like a
    quiet log, so the watcher sat until its timeout and then stopped a healthy instance.
    """
    result = ssh(host, key, f"tail -c {size} {shlex.quote(log)} 2>/dev/null", timeout=45)
    return (result.stdout or ""), result.returncode


def remote_last_start(host: str, key: str, log: str) -> float:
    """Epoch of the last 'build start' line in the whole log, not just in the tail.

    The tail window is 200 KB and a cold build writes megabytes after its start line, so
    the in-memory search almost always found nothing and the stale-dist guard degraded to
    "since = 0". grep runs on the build machine, where the whole file is cheap.
    """
    result = ssh(
        host,
        key,
        f"grep -a 'build start' {shlex.quote(log)} 2>/dev/null | tail -n 1",
        timeout=60,
    )
    return find_start_epoch(result.stdout or "")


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


def find_start_epoch(text: str) -> float:
    """Epoch of the last '===== ... build start <iso>' line in `text`, or 0."""
    epoch = 0.0
    for line in text.splitlines():
        if "build start" not in line or not line.strip().startswith("====="):
            continue
        match = re.search(r"(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d[+-]\d\d:\d\d)", line)
        if match:
            epoch = datetime.fromisoformat(match.group(1)).timestamp()
    return epoch


def last_start_epoch(text: str) -> float:
    """Epoch of the last build start line in a log segment, or 0 when absent."""
    return find_start_epoch(text)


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


def is_dist_dir_name(name: str) -> bool:
    """True for both dist layouts: out/m2-dist.XXXXXX and out/dist-<variant>."""
    return name.startswith("m2-dist.") or name.startswith("dist-")


def split_dists(entries: list[tuple[float, str]], since: float) -> list[str]:
    """Return the dist paths written after `since`, newest first.

    `entries` is (mtime, path) as printed by `find -printf '%T@ %p'`; entries older than
    the run's start line are from a previous batch and must not be fetched.
    """
    picked = [
        (mtime, path)
        for mtime, path in entries
        if mtime >= since and is_dist_dir_name(pathlib.Path(path).name)
    ]
    picked.sort(key=lambda item: item[0], reverse=True)
    return [path for _mtime, path in picked]


def destinations(dists: list[str], dest: pathlib.Path) -> list[tuple[str, pathlib.Path]]:
    """Map remote dist directories to local ones.

    One dist keeps the flat `--dest` layout every earlier batch used; several (the
    two-variant freeze build) each get `dest/<dist name>` so both images stay side by side.
    """
    if len(dists) == 1:
        return [(dists[0], dest)]
    return [(dist, dest / pathlib.Path(dist).name) for dist in dists]


def discover_dists(host: str, key: str, source_dir: str, since: float) -> list[str]:
    """Dist directories of this run that carry SHA256SUMS, newest first."""
    command = (
        f"find {shlex.quote(source_dir + '/out')} -maxdepth 1 -type d "
        "\\( -name 'm2-dist.*' -o -name 'dist-*' \\) -printf '%T@ %p\\n' 2>/dev/null"
    )
    result = ssh(host, key, command)
    entries: list[tuple[float, str]] = []
    for line in result.stdout.splitlines():
        parts = line.split(maxsplit=1)
        if len(parts) != 2:
            continue
        try:
            mtime = float(parts[0])
        except ValueError:
            continue
        entries.append((mtime, parts[1].strip()))
    dists = []
    for path in split_dists(entries, since):
        probe = ssh(host, key, f"test -f {shlex.quote(path)}/SHA256SUMS && echo yes")
        if probe.stdout.strip() == "yes":
            dists.append(path)
    return dists


def fetch_seed_bundle(
    host: str,
    key: str,
    repo_dir: str,
    source_dir: str,
    product: str,
    local: pathlib.Path,
) -> bool:
    """Pack the seed bundle on the build machine, pull the tarball and verify its hash."""
    script = str(pathlib.PurePosixPath(repo_dir) / "tools/cloud/pack-seed-bundle.sh")
    remote_out = str(pathlib.PurePosixPath(source_dir).parent / "seed-bundle")
    quoted_script = shlex.quote(script)
    command = (
        f"test -f {quoted_script} || {{ echo {shlex.quote('MISSING ' + script)} >&2; exit 127; }}; "
        f"bash {quoted_script} --source {shlex.quote(source_dir)} "
        f"--out {shlex.quote(remote_out)} --product {shlex.quote(product)}"
    )
    print("packing seed bundle on the build machine...", flush=True)
    result = ssh(host, key, command, timeout=900)
    if result.returncode != 0:
        print(result.stdout[-2000:])
        print(result.stderr[-2000:])
        return False
    notes = ssh(host, key, f"cat {shlex.quote(remote_out + '/partial.txt')} 2>/dev/null")
    if notes.stdout.strip():
        print("seed bundle is partial:")
        for line in notes.stdout.strip().splitlines():
            print(f"  {line}")
    tar = f"{remote_out}.tar.gz"
    digest_result = ssh(host, key, f"sha256sum {shlex.quote(tar)} | cut -d' ' -f1")
    remote_digest = digest_result.stdout.strip()
    if len(remote_digest) != 64:
        print(f"cannot read the seed bundle hash: {digest_result.stdout!r} {digest_result.stderr[-500:]!r}")
        return False
    local.parent.mkdir(parents=True, exist_ok=True)
    try:
        scp(host, key, tar, local)
    except subprocess.CalledProcessError as error:
        print(f"seed bundle scp failed ({error.returncode})")
        return False
    local_digest = sha256_file(local)
    if local_digest != remote_digest:
        print(f"seed bundle hash mismatch: remote {remote_digest}, local {local_digest}")
        return False
    print(f"seed bundle: {local} ({local.stat().st_size} bytes, sha256 {local_digest[:16]}...)")
    return True



def wait_for_build(host: str, key: str, log: str, timeout: float, interval: float) -> tuple[str, str]:
    deadline = time.time() + timeout
    state = "running"
    last_print = 0.0
    segment = ""
    consecutive_errors = 0
    while time.time() < deadline:
        text, returncode = tail_log(host, key, log, 200_000)
        if returncode != 0:
            consecutive_errors += 1
            if consecutive_errors >= 3:
                raise SystemExit(
                    f"cannot read the build log over ssh ({consecutive_errors} failures); "
                    "check the key, the host and --log"
                )
            time.sleep(interval)
            continue
        consecutive_errors = 0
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


def wait_for_log(host: str, key: str, log: str, timeout: float = 300.0, interval: float = 10.0) -> bool:
    """Wait for the build log to appear, failing fast on an ssh-level error.

    The watcher is often started right after the detached build, so the log file can be
    a few seconds away; a missing file is not an error until the grace period is over. An
    ssh failure (wrong key, changed host key) fails immediately instead of looking like a
    quiet log and burning the whole timeout.
    """
    deadline = time.time() + timeout
    first = True
    while True:
        result = ssh(host, key, f"test -f {shlex.quote(log)} && echo yes", timeout=30)
        if result.stdout.strip() == "yes":
            return True
        if result.returncode == 255:
            print(f"ssh to {host} failed: {result.stderr.strip()[-300:]}", flush=True)
            return False
        if time.time() >= deadline:
            return False
        if first:
            print(f"waiting for the build log {log} ...", flush=True)
            first = False
        time.sleep(interval)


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
            if mode != "StopCharging":
                # AGENTS.md asks for a second stop attempt rather than just reporting.
                print(f"stopped with StoppedMode={mode}; asking for StopCharging again", flush=True)
                try:
                    ecs.call("StopInstance", {"InstanceId": instance, "StoppedMode": "StopCharging"}, region)
                    attr = ecs.call("DescribeInstanceAttribute", {"InstanceId": instance}, region)
                    mode = attr.get("StoppedMode")
                except SystemExit:
                    pass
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
    parser.add_argument("--key", default=None, help="ssh key (default: $OPENWSA_SSH_KEY, then ~/.ssh/id_ed25519*)")
    parser.add_argument("--timeout", type=float, default=720, help="minutes of build time to wait (default 720)")
    parser.add_argument("--interval", type=float, default=30, help="log poll interval in seconds")
    parser.add_argument("--reuse-root", action="append", default=[""], help="local tree to reuse matching files from")
    parser.add_argument("--seed-bundle", type=pathlib.Path, default=None,
                        help="pack and pull the local offline seed bundle to this .tar.gz before stopping")
    parser.add_argument("--repo-dir", default="/data/builder/openwsa", help="OpenWSA repo checkout on the build machine")
    parser.add_argument("--product", default="openwsa_x86_64", help="product for the seed bundle")
    parser.add_argument("--stop", action="store_true", help="stop the instance (StopCharging) after verification")
    parser.add_argument("--no-stop-on-timeout", action="store_true",
                        help="keep the instance running when the build does not finish before --timeout")
    args = parser.parse_args()

    ecs = load_ecs()
    instance = args.instance or ecs.default_instance()
    region = args.region or ecs.default_region()
    # --host is enough to watch and pull; the instance id is only needed to resolve the
    # address or to stop it.
    if (not args.host or args.stop) and not instance:
        raise SystemExit(
            "no instance: pass --instance or set OPENWSA_ECS_INSTANCE "
            "(the old i-6wefrbu40sgfbfoxhtga was released on 2026-12-06)"
        )
    host = args.host or resolve_host(ecs, instance, region)
    key = os.path.expanduser(args.key) if args.key else default_key()

    print(f"host: {host}")
    print(f"log:  {args.log}")
    # The log is created by the detached build wrapper a moment after it starts, so wait
    # a few minutes for it; an ssh-level failure still aborts immediately.
    if not wait_for_log(host, key, args.log):
        raise SystemExit(f"cannot read {args.log} over ssh: check the key, the host and --log")
    state, segment = wait_for_build(host, key, args.log, args.timeout * 60, args.interval)
    print(f"build state: {state}")
    if state != "complete":
        tail, _ = tail_log(host, key, args.log, 4000)
        print(tail)
        if args.seed_bundle:
            print("seed bundle not pulled: it needs the finished product tree")
        if state == "timeout" and args.stop and not args.no_stop_on_timeout:
            print(f"build still running after {args.timeout:g} minutes; stopping the instance anyway "
                  "(an interrupted build resumes from out/; --no-stop-on-timeout keeps it)", flush=True)
            stop_instance(ecs, instance, region)
        return 2

    # A complete banner alone is not enough: a stale dist would pass verification and
    # hide a build that never produced its own. Require the dist to be newer than this
    # run's start line, read from the whole remote log rather than the local tail.
    since = remote_last_start(host, key, args.log)
    if since == 0.0:
        since = last_start_epoch(segment)
    dists = discover_dists(host, key, args.source_dir, max(since - 5, 0))
    if not dists:
        raise SystemExit(
            "build reported complete but no out/m2-dist.* or out/dist-* newer than the run start has SHA256SUMS"
        )
    print("dists:")
    for dist in dists:
        print(f"  {dist}")

    roots = []
    for item in args.reuse_root:
        root = pathlib.Path(item) if item else pathlib.Path(".artifacts")
        if root.is_dir():
            roots.append(root)
    failed = False
    for remote, local in destinations(dists, args.dest):
        print(f"--- {remote} -> {local}")
        ok, notes = fetch(host, key, remote, local, roots)
        for note in notes:
            print(f"  {note}")
        print(f"verify {pathlib.Path(remote).name}: {'OK' if ok else 'FAILED'}")
        failed = failed or not ok
    if failed:
        return 3

    if args.seed_bundle:
        if not fetch_seed_bundle(host, key, args.repo_dir, args.source_dir, args.product, args.seed_bundle):
            return 4
    elif args.stop:
        print("note: --stop without --seed-bundle; the local offline seed bundle was not pulled")

    if args.stop:
        stop_instance(ecs, instance, region)
    return 0


if __name__ == "__main__":
    sys.exit(main())
