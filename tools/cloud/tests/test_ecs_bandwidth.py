#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Unit tests for tools/cloud/ecs-bandwidth.py (no network, no credentials)."""

import importlib.util
import unittest
import unittest.mock
from pathlib import Path

TOOL = Path(__file__).resolve().parent.parent / "ecs-bandwidth.py"


def load_tool():
    spec = importlib.util.spec_from_file_location("ecs_bandwidth", TOOL)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


ecs = load_tool()


class PercentEncodeTests(unittest.TestCase):
    def test_reserved_characters_follow_rfc3986(self) -> None:
        self.assertEqual(ecs.percent_encode("a b"), "a%20b")
        self.assertEqual(ecs.percent_encode("*"), "%2A")
        self.assertEqual(ecs.percent_encode("/"), "%2F")
        self.assertEqual(ecs.percent_encode("a=b&c"), "a%3Db%26c")

    def test_tilde_is_left_alone(self) -> None:
        self.assertEqual(ecs.percent_encode("~u~"), "~u~")

    def test_numbers_become_strings(self) -> None:
        self.assertEqual(ecs.percent_encode(20), "20")


class PublicIpTests(unittest.TestCase):
    def test_first_public_address(self) -> None:
        info = {"PublicIpAddress": {"IpAddress": ["1.2.3.4", "5.6.7.8"]}}
        self.assertEqual(ecs.public_ip_of(info), "1.2.3.4")

    def test_no_address(self) -> None:
        self.assertIsNone(ecs.public_ip_of({"PublicIpAddress": {}}))
        self.assertIsNone(ecs.public_ip_of({}))


class SignatureTests(unittest.TestCase):
    SECRET = "test-secret"

    def test_signature_is_stable_for_sorted_parameters(self) -> None:
        params = {"Action": "DescribeInstances", "Version": "2014-05-26", "RegionId": "ap-northeast-1"}
        first = ecs.sign(params, self.SECRET)
        shuffled = dict(reversed(list(params.items())))
        self.assertEqual(first, ecs.sign(shuffled, self.SECRET))

    def test_signature_changes_with_secret(self) -> None:
        params = {"Action": "DescribeInstances"}
        self.assertNotEqual(ecs.sign(params, "one"), ecs.sign(params, "two"))

    def test_known_signature(self) -> None:
        """Pin the signing algorithm so a refactor cannot silently change it."""
        params = {
            "Action": "DescribeInstances",
            "Format": "JSON",
            "Version": "2014-05-26",
            "AccessKeyId": "test-key",
            "SignatureMethod": "HMAC-SHA1",
            "SignatureVersion": "1.0",
            "SignatureNonce": "fixed-nonce",
            "Timestamp": "2026-12-02T00:00:00Z",
            "RegionId": "ap-northeast-1",
            "InstanceIds": '["i-test"]',
        }
        self.assertEqual(ecs.sign(params, self.SECRET), "mUIk8gU8yUwU9QgNQWkNYXPrk7A=")


class ArgumentTests(unittest.TestCase):
    def test_instance_defaults_to_the_environment(self) -> None:
        # The old i-6wefrbu40sgfbfoxhtga was released; a hard-coded default would point
        # every command at a dead instance.
        with unittest.mock.patch.dict("os.environ", {"OPENWSA_ECS_INSTANCE": "i-env"}, clear=False):
            self.assertEqual(ecs.default_instance(), "i-env")

    def test_instance_is_required_without_the_environment(self) -> None:
        with unittest.mock.patch.dict("os.environ", {}, clear=True):
            self.assertEqual(ecs.default_instance(), "")

    def test_region_default_and_override(self) -> None:
        with unittest.mock.patch.dict("os.environ", {}, clear=True):
            self.assertEqual(ecs.default_region(), "ap-northeast-1")
        with unittest.mock.patch.dict("os.environ", {"OPENWSA_ECS_REGION": "cn-beijing"}, clear=False):
            self.assertEqual(ecs.default_region(), "cn-beijing")


if __name__ == "__main__":
    unittest.main()
