#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Unit tests for tools/cloud/fetch-dist.py (no network, no credentials)."""

import importlib.util
import tempfile
import unittest
from pathlib import Path

TOOL = Path(__file__).resolve().parent.parent / "fetch-dist.py"


def load_tool():
    spec = importlib.util.spec_from_file_location("fetch_dist", TOOL)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


fetch_dist = load_tool()


class LogStateTests(unittest.TestCase):
    def test_running_log_is_not_complete(self) -> None:
        text = "[ 42% 10/24] //frameworks/base:services\nninja: build stopped: subcommand failed? no\n"
        self.assertEqual(fetch_dist.log_state(text), "running")

    def test_recursive_make_success_is_not_a_build_completion(self) -> None:
        # `m` prints this for every sub-target (m nothing, m se_freeze_test, ...); taking
        # it as completion made the fetch tool pull the previous, stale dist.
        text = "#### build completed successfully (9 seconds) ####\nTry enabling incremental analysis\n"
        self.assertEqual(fetch_dist.log_state(text), "running")

    def test_batch_complete_marker_wins(self) -> None:
        text = "===== batch-8 build complete 2026-12-04T02:40:00+08:00 =====\n"
        self.assertEqual(fetch_dist.log_state(text), "complete")

    def test_abort_marker_is_failure(self) -> None:
        text = "===== ABORTED 2026-12-04T01:46:46+08:00 =====\n"
        self.assertEqual(fetch_dist.log_state(text), "failed")

    def test_ninja_failure_is_failure(self) -> None:
        text = "01:46:46 ninja failed with: exit status 1\n"
        self.assertEqual(fetch_dist.log_state(text), "failed")

    def test_a_stray_failed_word_does_not_end_the_wait(self) -> None:
        # Compiler diagnostics can contain "FAILED:" without the build having stopped.
        text = "FAILED: out/foo\nwarning: treated as error\n[ 90% 90/100] ...\n"
        self.assertEqual(fetch_dist.log_state(text), "running")


class StartTimeTests(unittest.TestCase):
    def test_parses_the_batch_start_line(self) -> None:
        text = "===== batch-8 build start 2026-12-04T02:43:39+08:00 =====\n"
        # 2026-12-04T02:43:39+08:00 == 2026-12-03T18:43:39Z
        self.assertEqual(fetch_dist.last_start_epoch(text), 1796323419.0)

    def test_missing_start_line_is_zero(self) -> None:
        self.assertEqual(fetch_dist.last_start_epoch("no marker here\n"), 0.0)

    def test_the_last_start_line_wins(self) -> None:
        # A resumed run appends a second start line to the same log; the stale-dist guard
        # must use the newest run, not the first one.
        text = (
            "===== build start 2026-12-04T02:00:00+08:00 =====\n"
            "===== build start 2026-12-04T05:00:00+08:00 =====\n"
        )
        self.assertEqual(fetch_dist.find_start_epoch(text), fetch_dist.find_start_epoch(
            "===== build start 2026-12-04T05:00:00+08:00 =====\n"
        ))

    def test_inner_wrapper_banner_is_not_completion(self) -> None:
        # final-build.sh renames build-image.sh's banner so fetch-dist keeps waiting for
        # the outer "final build complete" marker.
        text = "===== build-image complete 2026-12-04T08:00:00+08:00 =====\n"
        self.assertEqual(fetch_dist.log_state(text), "running")
        text = "===== final build complete 2026-12-04T08:10:00+08:00 =====\n"
        self.assertEqual(fetch_dist.log_state(text), "complete")


class CurrentRunTests(unittest.TestCase):
    def test_a_previous_run_completion_does_not_end_the_wait(self) -> None:
        text = (
            "===== batch-7 build complete 2026-12-03T21:15:05+08:00 =====\n"
            "===== batch-8 build start 2026-12-04T02:02:26+08:00 =====\n"
            "[ 10% 1/10] //frameworks/base:services\n"
        )
        self.assertEqual(fetch_dist.log_state(fetch_dist.current_run(text)), "running")

    def test_text_without_a_start_marker_is_kept(self) -> None:
        text = "[ 99% 9/10] link\n"
        self.assertEqual(fetch_dist.current_run(text), text)


class ParseSumsTests(unittest.TestCase):
    def test_parses_two_column_lines(self) -> None:
        text = (
            "a" * 64 + "  openwsa_x86_64-img-builder.zip\n"
            + "B" * 64 + "  cvd-host_package.tar.gz\n"
        )
        sums = fetch_dist.parse_sums(text)
        self.assertEqual(sums["openwsa_x86_64-img-builder.zip"], "a" * 64)
        self.assertEqual(sums["cvd-host_package.tar.gz"], "b" * 64)

    def test_ignores_malformed_lines(self) -> None:
        sums = fetch_dist.parse_sums("not a sum\n\n" + "c" * 64 + "  one\n")
        self.assertEqual(list(sums), ["one"])


class ReuseTests(unittest.TestCase):
    def test_finds_a_matching_file_by_name_and_hash(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            nested = root / "image-batch5"
            nested.mkdir()
            payload = b"host package"
            (nested / "cvd-host_package.tar.gz").write_bytes(payload)
            import hashlib

            digest = hashlib.sha256(payload).hexdigest()
            found = fetch_dist.find_reusable("cvd-host_package.tar.gz", digest, [root])
            self.assertEqual(found, nested / "cvd-host_package.tar.gz")
            self.assertIsNone(fetch_dist.find_reusable("cvd-host_package.tar.gz", "0" * 64, [root]))

    def test_ignores_missing_roots(self) -> None:
        self.assertIsNone(fetch_dist.find_reusable("x", "0" * 64, [Path("does-not-exist")]))


class DistLayoutTests(unittest.TestCase):
    def test_both_dist_layouts_are_recognised(self) -> None:
        # build-image.sh --variants moves out/m2-dist.* to out/dist-<variant>; both are
        # products this tool must fetch.
        self.assertTrue(fetch_dist.is_dist_dir_name("m2-dist.AbC123"))
        self.assertTrue(fetch_dist.is_dist_dir_name("dist-user"))
        self.assertTrue(fetch_dist.is_dist_dir_name("dist-userdebug"))
        self.assertFalse(fetch_dist.is_dist_dir_name("dist"))
        self.assertFalse(fetch_dist.is_dist_dir_name("m2-dist"))
        self.assertFalse(fetch_dist.is_dist_dir_name("super.img"))

    def test_stale_directories_are_dropped(self) -> None:
        entries = [
            (100.0, "/out/dist-userdebug"),
            (50.0, "/out/dist-user"),
            (10.0, "/out/m2-dist.old"),
        ]
        self.assertEqual(fetch_dist.split_dists(entries, 60.0), ["/out/dist-userdebug"])

    def test_dists_are_newest_first(self) -> None:
        entries = [
            (100.0, "/out/dist-userdebug"),
            (200.0, "/out/dist-user"),
        ]
        self.assertEqual(fetch_dist.split_dists(entries, 0.0), ["/out/dist-user", "/out/dist-userdebug"])

    def test_one_dist_keeps_the_flat_destination(self) -> None:
        dest = Path("artifacts/final")
        self.assertEqual(
            fetch_dist.destinations(["/out/m2-dist.x"], dest),
            [("/out/m2-dist.x", dest)],
        )

    def test_several_dists_get_their_own_subdirectory(self) -> None:
        dest = Path("artifacts/final")
        self.assertEqual(
            fetch_dist.destinations(["/out/dist-user", "/out/dist-userdebug"], dest),
            [
                ("/out/dist-user", dest / "dist-user"),
                ("/out/dist-userdebug", dest / "dist-userdebug"),
            ],
        )


if __name__ == "__main__":
    unittest.main()
