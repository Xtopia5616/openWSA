#!/usr/bin/env python3
"""从 logcat-host.py 落盘的 logcat 里挑出冷启动的关键时间点。

每行形如 `[t=  37.1s] 11-25 06:26:56.630 ...`，方括号里是宿主侧相对时间。

    python tools/m0/logcat-timeline.py .m0/logs/logcat1/logcat.log
"""
import argparse
import re

MARKERS = [
    ("display power mode 2 (on)", "Finished setting power mode 2 on physical display"),
    ("FallbackHome displayed", "Displayed com.android.settings/.FallbackHome"),
    ("sys.boot_completed=1", "processing action (sys.boot_completed=1)"),
    ("home resumed", "wm_set_resumed_activity: [0,com.android.launcher3"),

]
APP_DISPLAYED = re.compile(r"Displayed (com\.[\w.]+/[^\s:]+) for user 0: (\+[\w.]+)")
STAMP = re.compile(r"^\[t=\s*([\d.]+)s\]")


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("log")
    args = ap.parse_args()

    found = {}
    apps = []
    with open(args.log, "r", encoding="utf-8", errors="replace") as f:
        for line in f:
            m = STAMP.match(line)
            if not m:
                continue
            t = float(m.group(1))
            for label, needle in MARKERS:
                if label not in found and needle in line:
                    found[label] = t
            am = APP_DISPLAYED.search(line)
            if am and (am.group(1), am.group(2)) not in apps:
                apps.append((am.group(1), am.group(2)))
                found.setdefault(f"app displayed {am.group(1)}", t)

    for label, _ in MARKERS:
        if label in found:
            print(f"{found[label]:7.1f}s  {label}")
    for label, t in found.items():
        if label.startswith("app displayed"):
            print(f"{t:7.1f}s  {label}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

