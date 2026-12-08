#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Read or change an Alibaba Cloud ECS instance's public bandwidth.

OpenWSA builds run on a pay-by-traffic instance: the bandwidth peak itself is not
billed, only the bytes actually transferred and the running compute. Setting the
peak once and leaving it is the intended workflow -- churning between 1 and 50
Mbps costs more in wall-clock time than it saves. Changes are the user's call;
see AGENTS.md.

Credentials come from the environment, or from the instance RAM role when one
is attached:

    ALIYUN_ACCESS_KEY_ID / ALIYUN_ACCESS_KEY_SECRET [ / ALIYUN_SECURITY_TOKEN ]

Examples:
    python3 tools/cloud/ecs-bandwidth.py show
    python3 tools/cloud/ecs-bandwidth.py stop
    python3 tools/cloud/ecs-bandwidth.py start --wait-ssh
    OPENWSA_ECS_INSTANCE=i-xxx python3 tools/cloud/ecs-bandwidth.py set 20

The instance id comes from --instance or OPENWSA_ECS_INSTANCE: the previous instance
i-6wefrbu40sgfbfoxhtga was released on 2026-12-06 and is not a default any more.

Standard library only, so it runs on a bare build machine.
"""

from __future__ import annotations

import argparse
import base64
import hashlib
import hmac
import json
import os
import socket
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid

DEFAULT_INSTANCE_TYPE_API = "2014-05-26"
DEFAULT_REGION = "ap-northeast-1"
METADATA = "http://100.100.100.200/latest/meta-data"


def default_instance() -> str:
    """Instance id from the environment; the previous one was released on 2026-12-06."""
    return os.environ.get("OPENWSA_ECS_INSTANCE", "")


def default_region() -> str:
    return os.environ.get("OPENWSA_ECS_REGION", DEFAULT_REGION)


def percent_encode(value: object) -> str:
    """RFC 3986 encoding as Alibaba Cloud expects for RPC signatures."""
    return urllib.parse.quote(str(value), safe="~")


def sign(params: dict[str, str], secret: str) -> str:
    canonical = "&".join(f"{percent_encode(k)}={percent_encode(params[k])}" for k in sorted(params))
    string_to_sign = "GET&%2F&" + percent_encode(canonical)
    digest = hmac.new((secret + "&").encode(), string_to_sign.encode(), hashlib.sha1).digest()
    return base64.b64encode(digest).decode()


def load_credentials() -> tuple[str, str, str | None, str]:
    key_id = os.environ.get("ALIYUN_ACCESS_KEY_ID")
    key_secret = os.environ.get("ALIYUN_ACCESS_KEY_SECRET")
    token = os.environ.get("ALIYUN_SECURITY_TOKEN") or None
    if key_id and key_secret:
        return key_id, key_secret, token, "environment"

    # A credentials file keeps the secret out of the shell history and out of
    # the conversation. Default to ~/.aliyun/ak.json.
    path = os.environ.get("ALIYUN_CREDENTIALS_FILE") or os.path.expanduser("~/.aliyun/ak.json")
    if os.path.exists(path):
        with open(path, encoding="utf-8") as handle:
            data = json.load(handle)
        return data["access_key_id"], data["access_key_secret"], data.get("security_token"), f"file:{path}"

    # Fall back to an attached RAM role, which needs no stored secret.
    try:
        with urllib.request.urlopen(f"{METADATA}/ram/security-credentials/", timeout=5) as response:
            role = response.read().decode().strip().splitlines()[0]
        with urllib.request.urlopen(f"{METADATA}/ram/security-credentials/{role}", timeout=5) as response:
            data = json.load(response)
        return data["AccessKeyId"], data["AccessKeySecret"], data["SecurityToken"], f"ram-role:{role}"
    except Exception as error:  # noqa: BLE001 - any failure means no role
        raise SystemExit(
            "No credentials. Set ALIYUN_ACCESS_KEY_ID and ALIYUN_ACCESS_KEY_SECRET, put them in "
            "~/.aliyun/ak.json, or attach a RAM role to the instance. Note the instance metadata "
            "endpoint (100.100.100.200) is only reachable from inside the instance, so the RAM-role "
            f"path only works when this runs on the build machine. ({error})"
        ) from error


def call(action: str, params: dict[str, str], region: str) -> dict:
    key_id, key_secret, token, _ = load_credentials()
    request = {
        "Action": action,
        "Format": "JSON",
        "Version": DEFAULT_INSTANCE_TYPE_API,
        "RegionId": region,
        "AccessKeyId": key_id,
        "SignatureMethod": "HMAC-SHA1",
        "SignatureVersion": "1.0",
        "SignatureNonce": str(uuid.uuid4()),
        "Timestamp": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        **params,
    }
    if token:
        request["SecurityToken"] = token
    request["Signature"] = sign(request, key_secret)

    url = f"https://ecs.{region}.aliyuncs.com/?" + urllib.parse.urlencode(request)
    try:
        with urllib.request.urlopen(url, timeout=30) as response:
            return json.load(response)
    except urllib.error.HTTPError as error:
        body = error.read().decode(errors="replace")
        raise SystemExit(f"{action} failed: HTTP {error.code}\n{body}") from error


def show(instance: str, region: str) -> None:
    data = call("DescribeInstances", {"InstanceIds": json.dumps([instance])}, region)
    instances = data.get("Instances", {}).get("Instance", [])
    if not instances:
        raise SystemExit(f"Instance {instance} not found in {region}.")
    info = instances[0]
    print(f"instance           {info.get('InstanceId')}")
    print(f"status             {info.get('Status')}")
    print(f"bandwidth_out      {info.get('InternetMaxBandwidthOut')} Mbps")
    print(f"bandwidth_in       {info.get('InternetMaxBandwidthIn')} Mbps")
    print(f"charge_type        {info.get('InstanceChargeType')}")
    print(f"public_ip          {', '.join(info.get('PublicIpAddress', {}).get('IpAddress', []))}")

    try:
        attr = call("DescribeInstanceAttribute", {"InstanceId": instance}, region)
    except SystemExit:
        return
    traffic = attr.get("InternetChargeType")
    note = " (pay-by-traffic: idle traffic costs nothing)" if traffic == "PayByTraffic" else ""
    print(f"internet_charge    {traffic}{note}")
    print(f"stopped_mode       {attr.get('StoppedMode')}")


def set_bandwidth(instance: str, region: str, mbps: int) -> None:
    data = call(
        "ModifyInstanceNetworkSpec",
        {"InstanceId": instance, "InternetMaxBandwidthOut": str(mbps)},
        region,
    )
    print(json.dumps(data, indent=2, ensure_ascii=False))


def stop_instance(instance: str, region: str, force: bool) -> None:
    # 必须是节能停机：KeepCharging 停机后仍按算力计费，构建结束忘了确认会持续烧钱。
    params = {"InstanceId": instance, "StoppedMode": "StopCharging"}
    if force:
        params["ForceStop"] = "true"
    print(json.dumps(call("StopInstance", params, region), indent=2, ensure_ascii=False))


def start_instance(instance: str, region: str, wait_ssh: bool, timeout: int) -> None:
    status, ip = instance_status(instance, region)
    if status != "Running":
        print(json.dumps(call("StartInstance", {"InstanceId": instance}, region), indent=2, ensure_ascii=False))
    else:
        print("already running")
    if not wait_ssh:
        return
    ip = wait_until_running(instance, region, timeout) or ip
    wait_for_ssh(ip, timeout)
    print(f"ssh root@{ip}")


def instance_status(instance: str, region: str) -> tuple[str, str | None]:
    data = call("DescribeInstances", {"InstanceIds": json.dumps([instance])}, region)
    items = data.get("Instances", {}).get("Instance", [])
    if not items:
        raise SystemExit(f"Instance {instance} not found in {region}.")
    info = items[0]
    return str(info.get("Status")), public_ip_of(info)


def public_ip_of(info: dict) -> str | None:
    addresses = info.get("PublicIpAddress", {}).get("IpAddress", [])
    return addresses[0] if addresses else None


def wait_until_running(instance: str, region: str, timeout: int) -> str | None:
    deadline = time.time() + timeout
    while time.time() < deadline:
        status, ip = instance_status(instance, region)
        if status == "Running" and ip:
            print(f"running, public ip {ip}")
            return ip
        time.sleep(5)
    raise SystemExit(f"Instance {instance} did not reach Running with a public IP within {timeout}s.")


def wait_for_ssh(ip: str, timeout: int) -> None:
    """Wait for TCP 22. The instance reports Running before sshd is actually up."""
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            with socket.create_connection((ip, 22), timeout=5):
                print("ssh is accepting connections")
                return
        except OSError:
            time.sleep(5)
    raise SystemExit(f"sshd on {ip}:22 did not accept a connection within {timeout}s.")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("command", choices=["show", "set", "stop", "start"])
    parser.add_argument("mbps", nargs="?", type=int, help="public bandwidth in Mbps, for set")
    parser.add_argument("--instance", default=None,
                        help="instance id (default: $OPENWSA_ECS_INSTANCE; the old "
                             "i-6wefrbu40sgfbfoxhtga was released on 2026-12-06)")
    parser.add_argument("--region", default=None, help="region id (default: $OPENWSA_ECS_REGION or ap-northeast-1)")
    parser.add_argument("--force", action="store_true", help="force stop, for stop")
    parser.add_argument(
        "--wait-ssh",
        action="store_true",
        help="for start: wait for Running and for sshd, then print the ssh target",
    )
    parser.add_argument("--timeout", type=int, default=300, help="seconds to wait with --wait-ssh")
    args = parser.parse_args()

    args.instance = args.instance or default_instance()
    args.region = args.region or default_region()
    if not args.instance:
        parser.error("no instance id: pass --instance or set OPENWSA_ECS_INSTANCE")

    if args.command == "show":
        show(args.instance, args.region)
        return 0
    if args.command == "set":
        if args.mbps is None:
            parser.error("set needs a bandwidth value in Mbps")
        set_bandwidth(args.instance, args.region, args.mbps)
        return 0
    if args.command == "stop":
        stop_instance(args.instance, args.region, args.force)
        return 0
    start_instance(args.instance, args.region, args.wait_ssh, args.timeout)
    return 0


if __name__ == "__main__":
    sys.exit(main())
