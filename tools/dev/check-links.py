#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Check that relative Markdown links point at files that exist."""

from __future__ import annotations

import re
import sys
from pathlib import Path

LINK = re.compile(r"\[[^\]]*\]\(([^)]+)\)")
SKIP_PREFIXES = ("http://", "https://", "mailto:", "#")


def check(root: Path) -> int:
    problems = 0
    for path in sorted(root.rglob("*.md")):
        if any(part in {".artifacts", "target", "vendor", ".git"} for part in path.parts):
            continue
        text = path.read_text(encoding="utf-8", errors="replace")
        for match in LINK.finditer(text):
            target = match.group(1).strip()
            if target.startswith(SKIP_PREFIXES) or " " in target and not target.startswith("<"):
                continue
            target = target.split("#", 1)[0].strip("<>")
            if not target:
                continue
            resolved = (path.parent / target).resolve()
            if not resolved.exists():
                line = text[: match.start()].count("\n") + 1
                print(f"{path.relative_to(root)}:{line}: missing {target}")
                problems += 1
    return problems


if __name__ == "__main__":
    root = Path(sys.argv[1] if len(sys.argv) > 1 else ".").resolve()
    count = check(root)
    print(f"broken links: {count}")
    sys.exit(1 if count else 0)
