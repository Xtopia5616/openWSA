#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Require a Developer Certificate of Origin sign-off on every commit in a range.

Usage:
  python tools/dev/check-signoff.py                 # HEAD..HEAD (the last commit)
  python tools/dev/check-signoff.py --range a..b    # every commit in the range
  python tools/dev/check-signoff.py --range origin/main..HEAD

A commit passes when its message ends with a `Signed-off-by:` trailer whose
address matches the commit author or committer. Merge commits are skipped.
"""

from __future__ import annotations

import subprocess
import sys

SIGNOFF = "Signed-off-by:"


def git(*args: str) -> str:
    return subprocess.run(
        ("git", *args), check=True, capture_output=True, text=True, encoding="utf-8"
    ).stdout


def commits_in_range(rev: str) -> list[str]:
    return [line for line in git("rev-list", rev).splitlines() if line]


def check(rev: str) -> int:
    problems = 0
    for commit in commits_in_range(rev):
        parents = git("rev-list", "--parents", "-n", "1", commit).split()
        if len(parents) > 2:
            continue  # merge commit
        message = git("show", "-s", "--format=%B", commit)
        identity = {
            git("show", "-s", "--format=%ae", commit).strip().lower(),
            git("show", "-s", "--format=%ce", commit).strip().lower(),
        }
        signed = [
            line.split(SIGNOFF, 1)[1].strip().strip("<>").rsplit(None, 1)[-1].strip("<>").lower()
            for line in message.splitlines()
            if line.strip().startswith(SIGNOFF)
        ]
        if not signed:
            print(f"{commit[:12]}: missing {SIGNOFF} trailer")
            problems += 1
        elif not identity & set(signed):
            print(
                f"{commit[:12]}: {SIGNOFF} address {', '.join(signed)} "
                f"does not match the author/committer ({', '.join(sorted(identity))})"
            )
            problems += 1
    return problems


if __name__ == "__main__":
    args = sys.argv[1:]
    rev = "HEAD"
    if len(args) == 2 and args[0] == "--range":
        rev = args[1]
    elif args:
        sys.exit("usage: check-signoff.py [--range <rev-range>]")
    count = check(rev)
    print(f"commits without a valid sign-off: {count}")
    sys.exit(1 if count else 0)
