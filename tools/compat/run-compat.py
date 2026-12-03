#!/usr/bin/env python3
"""OpenWSA M8 自动化应用兼容性测试与静态报告生成平台。

流程：批量安装 APK -> 启动应用 -> 存活观察 / 可选 adb Monkey 压力测试 ->
采集 logcat 崩溃/ANR/Berberis 转译诊断 -> 生成 results.json、Markdown 与静态 HTML 结果页。
"""

from __future__ import annotations

import argparse
import html
import json
import re
import shutil
import subprocess
import sys
import time
import zipfile
from dataclasses import asdict, dataclass
from datetime import datetime, timezone
from pathlib import Path


@dataclass
class AppCompatResult:
    package: str
    apk_name: str
    arch: str
    install_ok: bool
    launch_ok: bool
    monkey_events: int
    monkey_ok: bool
    status: str  # PASS | CRASH | ANR | INSTALL_FAIL | LAUNCH_FAIL
    berberis_hits: int
    notes: str
    duration_secs: float


def detect_apk_arch(apk_path: Path) -> str:
    """从 APK 的 lib/<abi>/ 目录推断首选架构标签。"""
    try:
        with zipfile.ZipFile(apk_path) as zf:
            abis = {
                parts[1]
                for name in zf.namelist()
                if name.startswith("lib/") and len(parts := name.split("/")) >= 3 and parts[1]
            }
    except (OSError, zipfile.BadZipFile):
        return "unknown"
    if not abis:
        return "pure-java"
    if "x86_64" in abis:
        return "x86_64"
    if "arm64-v8a" in abis:
        return "arm64-v8a (Digitalis)"
    return ",".join(sorted(abis))


def classify_logcat(log_text: str, package: str) -> tuple[str, int, str]:
    """分析 logcat 文本中的致命异常、ANR 与 Berberis 转译活动。"""
    berberis_hits = len(re.findall(r"berberis|libberberis|ndk_translation", log_text, re.I))
    pkg_pat = re.escape(package) if package else r"org\.openwsa"
    anr = re.search(rf"ANR in {pkg_pat}[^\r\n]*", log_text)
    if anr:
        return "ANR", berberis_hits, anr.group(0)[:180]
    fatal = re.search(
        rf"FATAL EXCEPTION[^\r\n]*\r?\n[^\r\n]*Process:\s*{pkg_pat}\b",
        log_text,
    ) or re.search(
        rf"(?:Fatal signal \d+[^\r\n]*{pkg_pat}|>>>\s*{pkg_pat}\s*<<<)",
        log_text,
    )
    if fatal:
        snippet = fatal.group(0).replace("\r", " ").replace("\n", " | ")
        return "CRASH", berberis_hits, snippet[:200]
    return "PASS", berberis_hits, "ok"


def extract_package_name(apk_path: Path, aapt2: Path | None) -> str:
    """优先使用 aapt2 dump badging 取真实包名，缺失时退回文件名推断。"""
    if aapt2 and aapt2.is_file():
        res = subprocess.run(
            [str(aapt2), "dump", "badging", str(apk_path)],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            check=False,
        )
        m = re.search(r"package:\s+name='([^']+)'", res.stdout)
        if m:
            return m.group(1)
    stem = apk_path.stem.split("-")[0]
    return f"org.openwsa.{stem}" if "." not in stem else stem


def find_aapt2() -> Path | None:
    sdk = Path.home() / "AppData" / "Local" / "Android" / "Sdk" / "build-tools"
    if sdk.is_dir():
        for cand in sorted(sdk.glob("*/aapt2.exe"), reverse=True):
            return cand
    return shutil.which("aapt2") and Path(shutil.which("aapt2")) or None


def run_openwsa(openwsa: Path, log_dir: Path, args: list[str], timeout: int = 60) -> tuple[int, str]:
    proc = subprocess.run(
        [str(openwsa), *args, "--log-dir", str(log_dir)],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
        check=False,
    )
    return proc.returncode, (proc.stdout + "\n" + proc.stderr).strip()


def latest_logcat_file(log_dir: Path) -> Path | None:
    runs = sorted(log_dir.glob("run-*"), key=lambda p: p.stat().st_mtime, reverse=True)
    for run in runs:
        lc = run / "logcat.log"
        if lc.is_file():
            return lc
    return None


def logcat_byte_offset(log_dir: Path) -> int:
    lc = latest_logcat_file(log_dir)
    return lc.stat().st_size if lc else 0


def read_logcat_delta(log_dir: Path, start_offset: int) -> str:
    lc = latest_logcat_file(log_dir)
    if not lc:
        return ""
    with lc.open("rb") as f:
        if start_offset > 0:
            f.seek(min(start_offset, lc.stat().st_size))
        return f.read().decode("utf-8", errors="replace")


def render_markdown(results: list[AppCompatResult], generated_at: str) -> str:
    total = len(results)
    passed = sum(1 for r in results if r.status == "PASS")
    rate = (passed * 100.0 / total) if total else 0.0
    lines = [
        "# OpenWSA 应用兼容性测试报告（M8）",
        "",
        f"- 生成时间：`{generated_at}`",
        f"- 样本总数：`{total}`，通过：`{passed}`，通过率：`{rate:.1f}%`",
        "",
        "| 包名 | APK | 架构 | 安装 | 启动 | Monkey | 状态 | Berberis 命中 | 说明 |",
        "|---|---|---|---:|---:|---:|---|---:|---|",
    ]
    for r in results:
        notes = r.notes.replace("|", "\\|")
        lines.append(
            f"| `{r.package}` | `{r.apk_name}` | `{r.arch}` | "
            f"{'OK' if r.install_ok else 'FAIL'} | {'OK' if r.launch_ok else 'FAIL'} | "
            f"{r.monkey_events} | **{r.status}** | {r.berberis_hits} | {notes} |"
        )
    lines.append("")
    return "\n".join(lines)


def render_html(results: list[AppCompatResult], generated_at: str) -> str:
    total = len(results)
    passed = sum(1 for r in results if r.status == "PASS")
    rate = (passed * 100.0 / total) if total else 0.0
    rows = []
    for r in results:
        badge = "pass" if r.status == "PASS" else "fail"
        rows.append(
            f"<tr><td><code>{html.escape(r.package)}</code></td>"
            f"<td>{html.escape(r.apk_name)}</td>"
            f"<td>{html.escape(r.arch)}</td>"
            f"<td>{'PASS' if r.install_ok else 'FAIL'}</td>"
            f"<td>{'PASS' if r.launch_ok else 'FAIL'}</td>"
            f"<td>{r.monkey_events}</td>"
            f"<td><span class='badge {badge}'>{html.escape(r.status)}</span></td>"
            f"<td>{r.berberis_hits}</td>"
            f"<td>{html.escape(r.notes)}</td></tr>"
        )
    return f"""<!DOCTYPE html>
<html lang="zh-CN">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<title>OpenWSA 应用兼容性结果页</title>
<style>
body {{ font-family: "Segoe UI", system-ui, sans-serif; margin: 2rem; background: #0f131a; color: #e6edf3; }}
h1 {{ margin-bottom: 0.25rem; }}
.summary {{ color: #9fb1c8; margin-bottom: 1.5rem; }}
input {{ padding: 0.5rem 0.75rem; width: 320px; margin-bottom: 1rem; border-radius: 6px; border: 1px solid #2d3646; background: #161b22; color: #fff; }}
table {{ width: 100%; border-collapse: collapse; background: #161b22; border-radius: 8px; overflow: hidden; }}
th, td {{ padding: 0.65rem 0.75rem; text-align: left; border-bottom: 1px solid #262e3d; font-size: 0.9rem; }}
th {{ background: #1c2330; color: #b8c7dc; }}
.badge {{ padding: 0.2rem 0.55rem; border-radius: 999px; font-weight: 600; font-size: 0.78rem; }}
.pass {{ background: #163b26; color: #56d364; }}
.fail {{ background: #461b1e; color: #ff7b72; }}
</style>
</head>
<body>
<h1>OpenWSA 应用兼容性测试平台（M8）</h1>
<p class="summary">生成时间: {html.escape(generated_at)} | 样本数: {total} | 通过: {passed} ({rate:.1f}%)</p>
<input id="q" type="search" placeholder="按包名或状态过滤..." oninput="filterRows()" />
<table id="tbl">
<thead><tr><th>包名</th><th>APK</th><th>架构</th><th>安装</th><th>启动</th><th>Monkey</th><th>状态</th><th>Berberis</th><th>摘要</th></tr></thead>
<tbody>{"".join(rows)}</tbody>
</table>
<script>
function filterRows() {{
  const q = document.getElementById('q').value.toLowerCase();
  for (const tr of document.querySelectorAll('#tbl tbody tr')) {{
    tr.style.display = tr.innerText.toLowerCase().includes(q) ? '' : 'none';
  }}
}}
</script>
</body>
</html>
"""


def test_single_apk(
    apk: Path,
    openwsa: Path,
    log_dir: Path,
    aapt2: Path | None,
    monkey_events: int,
    adb_target: str | None,
) -> AppCompatResult:
    t0 = time.monotonic()
    pkg = extract_package_name(apk, aapt2)
    arch = detect_apk_arch(apk)
    before_offset = logcat_byte_offset(log_dir)

    rc, out = run_openwsa(openwsa, log_dir, ["install", str(apk)], timeout=90)
    install_ok = rc == 0 and "客机已完成命令" in out
    if not install_ok:
        return AppCompatResult(
            package=pkg,
            apk_name=apk.name,
            arch=arch,
            install_ok=False,
            launch_ok=False,
            monkey_events=0,
            monkey_ok=False,
            status="INSTALL_FAIL",
            berberis_hits=0,
            notes=out.splitlines()[-1] if out else "install failed",
            duration_secs=round(time.monotonic() - t0, 2),
        )

    time.sleep(2)
    rc_l, out_l = run_openwsa(openwsa, log_dir, ["launch", pkg], timeout=45)
    launch_ok = rc_l == 0
    if not launch_ok:
        return AppCompatResult(
            package=pkg,
            apk_name=apk.name,
            arch=arch,
            install_ok=True,
            launch_ok=False,
            monkey_events=0,
            monkey_ok=False,
            status="LAUNCH_FAIL",
            berberis_hits=0,
            notes=out_l.splitlines()[-1] if out_l else "launch failed",
            duration_secs=round(time.monotonic() - t0, 2),
        )

    time.sleep(4)
    monkey_ran = 0
    monkey_ok = True
    if monkey_events > 0 and adb_target:
        mres = subprocess.run(
            ["adb", "-s", adb_target, "shell", "monkey", "-p", pkg, "--throttle", "30", "-v", str(monkey_events)],
            capture_output=True,
            text=True,
            timeout=60,
            check=False,
        )
        monkey_ran = monkey_events
        monkey_ok = mres.returncode == 0

    delta_log = read_logcat_delta(log_dir, before_offset)
    status, berb, notes = classify_logcat(delta_log, pkg)
    return AppCompatResult(
        package=pkg,
        apk_name=apk.name,
        arch=arch,
        install_ok=True,
        launch_ok=True,
        monkey_events=monkey_ran,
        monkey_ok=monkey_ok,
        status=status,
        berberis_hits=berb,
        notes=notes,
        duration_secs=round(time.monotonic() - t0, 2),
    )


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="OpenWSA 自动化应用兼容性测试平台")
    parser.add_argument("--apk", action="append", default=[], help="待测 APK 路径（可重复）")
    parser.add_argument("--apk-dir", type=Path, help="批量扫描的 APK 目录")
    parser.add_argument("--openwsa", type=Path, default=Path("target/release/openwsa.exe"))
    parser.add_argument("--log-dir", type=Path, default=Path(".artifacts/compat-vm"))
    parser.add_argument("--out-dir", type=Path, default=Path(".artifacts/compat-report"))
    parser.add_argument("--markdown-out", type=Path, help="同步写入 Markdown 报告的路径")
    parser.add_argument("--monkey-events", type=int, default=0, help="通过 adb 执行的 Monkey 事件数")
    parser.add_argument("--adb-target", default="", help="可选 adb 序列号（例如 127.0.0.1:6520）")
    args = parser.parse_args(argv)

    apks = [Path(p) for p in args.apk]
    if args.apk_dir and args.apk_dir.is_dir():
        apks.extend(sorted(args.apk_dir.glob("*.apk")))
    if not apks:
        print("错误：请通过 --apk 或 --apk-dir 提供至少一个 APK", file=sys.stderr)
        return 2

    aapt2 = find_aapt2()
    adb_target = args.adb_target or None
    results = [
        test_single_apk(apk, args.openwsa, args.log_dir, aapt2, args.monkey_events, adb_target)
        for apk in apks
    ]
    generated_at = datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    args.out_dir.mkdir(parents=True, exist_ok=True)
    (args.out_dir / "results.json").write_text(
        json.dumps({"generated_at": generated_at, "results": [asdict(r) for r in results]}, indent=2, ensure_ascii=False),
        encoding="utf-8",
    )
    (args.out_dir / "index.html").write_text(render_html(results, generated_at), encoding="utf-8")
    md = render_markdown(results, generated_at)
    (args.out_dir / "COMPATIBILITY.md").write_text(md, encoding="utf-8")
    if args.markdown_out:
        args.markdown_out.parent.mkdir(parents=True, exist_ok=True)
        args.markdown_out.write_text(md, encoding="utf-8")
    print(f"compat report written to {args.out_dir} ({len(results)} APKs)")
    return 0 if all(r.status == "PASS" for r in results) else 1


if __name__ == "__main__":
    raise SystemExit(main())
