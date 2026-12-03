import importlib.util
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path

MODULE_PATH = Path(__file__).resolve().parents[1] / "run-compat.py"
SPEC = importlib.util.spec_from_file_location("run_compat", MODULE_PATH)
run_compat = importlib.util.module_from_spec(SPEC)
assert SPEC and SPEC.loader
sys.modules["run_compat"] = run_compat
SPEC.loader.exec_module(run_compat)


class CompatHarnessTest(unittest.TestCase):
    def test_detect_apk_arch_handles_arm64_x86_64_and_java(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            t = Path(tmp)
            arm = t / "arm.apk"
            with zipfile.ZipFile(arm, "w") as zf:
                zf.writestr("lib/arm64-v8a/libdemo.so", b"elf")
            self.assertEqual(run_compat.detect_apk_arch(arm), "arm64-v8a (Digitalis)")

            x64 = t / "x64.apk"
            with zipfile.ZipFile(x64, "w") as zf:
                zf.writestr("lib/arm64-v8a/libdemo.so", b"elf")
                zf.writestr("lib/x86_64/libdemo.so", b"elf")
            self.assertEqual(run_compat.detect_apk_arch(x64), "x86_64")

            java = t / "java.apk"
            with zipfile.ZipFile(java, "w") as zf:
                zf.writestr("classes.dex", b"dex")
            self.assertEqual(run_compat.detect_apk_arch(java), "pure-java")

    def test_classify_logcat_detects_crash_anr_and_berberis(self) -> None:
        crash_log = "I berberis: translating libfoo.so\nE AndroidRuntime: FATAL EXCEPTION: main\nE AndroidRuntime: Process: org.example.app"
        st, hits, note = run_compat.classify_logcat(crash_log, "org.example.app")
        self.assertEqual(st, "CRASH")
        self.assertGreaterEqual(hits, 1)
        self.assertIn("FATAL EXCEPTION", note)

        anr_log = "E ActivityManager: ANR in org.example.app (org.example.app/.Main)"
        st2, _, _ = run_compat.classify_logcat(anr_log, "org.example.app")
        self.assertEqual(st2, "ANR")

        ok_log = (
            "F libc    : Fatal signal 6 (SIGABRT) in tid 1110 (droid.bluetooth)\n"
            "I ActivityTaskManager: Displayed org.example.app/.Main"
        )
        st3, _, _ = run_compat.classify_logcat(ok_log, "org.example.app")
        self.assertEqual(st3, "PASS")

    def test_render_html_and_markdown_contain_rows(self) -> None:
        rows = [
            run_compat.AppCompatResult(
                package="org.openwsa.e2eprobe",
                apk_name="e2eprobe.apk",
                arch="pure-java",
                install_ok=True,
                launch_ok=True,
                monkey_events=0,
                monkey_ok=True,
                status="PASS",
                berberis_hits=0,
                notes="ok",
                duration_secs=3.2,
            )
        ]
        md = run_compat.render_markdown(rows, "2026-12-03T00:00:00Z")
        html_doc = run_compat.render_html(rows, "2026-12-03T00:00:00Z")
        self.assertIn("org.openwsa.e2eprobe", md)
        self.assertIn("100.0%", md)
        self.assertIn("<title>OpenWSA 应用兼容性结果页</title>", html_doc)
        self.assertIn("org.openwsa.e2eprobe", html_doc)

    def test_logcat_delta_reads_past_200kb(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            run_dir = Path(tmp) / "run-1"
            run_dir.mkdir()
            lc = run_dir / "logcat.log"
            lc.write_bytes(b"X" * 250_000)
            off = run_compat.logcat_byte_offset(Path(tmp))
            with lc.open("ab") as f:
                f.write(b"\nI berberis: trans#5100\n")
            delta = run_compat.read_logcat_delta(Path(tmp), off)
            st, hits, _ = run_compat.classify_logcat(delta, "org.openwsa.arm64probe")
            self.assertEqual(st, "PASS")
            self.assertGreaterEqual(hits, 1)


if __name__ == "__main__":
    unittest.main()
