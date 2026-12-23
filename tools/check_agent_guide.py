#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright (c) Viacheslav Shynkarenko
"""Keeps the agent guide short and its routes real.

`AGENTS.md` is loaded into every agent session, so every line of it is paid for
on every task. This check fails when:

  * `AGENTS.md` is longer than MAX_LINES;
  * a path it names in backticks does not exist;
  * a file in `.claude/rules/` has no `paths:` list (it would load everywhere),
    or is not named in `AGENTS.md` (an agent that does not load rules by path
    would never find it).

Run from anywhere:

    python3 tools/check_agent_guide.py

Exits 1 and lists each problem when one is found.
"""

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
GUIDE = ROOT / "AGENTS.md"
RULES = ROOT / ".claude" / "rules"
MAX_LINES = 200

# A backticked token is checked as a path when it starts with one of these.
PATH_PREFIXES = (".claude/", ".github/", "skills/", "tools/", "docs/", "src/", "tests/", "examples/", "assets/", "bench/")
ROOT_FILES = re.compile(r"^[A-Z][A-Za-z_.]*\.(md|toml|json)$")


def named_paths(text):
    """Backticked tokens of the guide that claim to be a path in this repository."""
    for token in re.findall(r"`([^`\s]+)`", text):
        if any(mark in token for mark in "*<>$"):
            continue
        if token.startswith("../"):
            continue
        if token.startswith(PATH_PREFIXES) or ROOT_FILES.match(token):
            yield token


def main():
    problems = []
    text = GUIDE.read_text(encoding="utf-8")
    lines = text.count("\n")
    if lines > MAX_LINES:
        problems.append(f"AGENTS.md has {lines} lines; the limit is {MAX_LINES}. Move what applies to one part of the tree into .claude/rules/.")
    for token in sorted(set(named_paths(text))):
        if not (ROOT / token).exists():
            problems.append(f"AGENTS.md names `{token}`, which does not exist.")
    for rule in sorted(RULES.glob("*.md")):
        relative = rule.relative_to(ROOT).as_posix()
        head = rule.read_text(encoding="utf-8").split("---", 2)
        if len(head) < 3 or "paths:" not in head[1]:
            problems.append(f"{relative} has no `paths:` list, so it would load in every session.")
        if relative not in text:
            problems.append(f"{relative} is not named in AGENTS.md.")
    for problem in problems:
        print(f"  {problem}")
    if problems:
        print("  ✗ agent guide check failed")
        return 1
    print(f"  AGENTS.md: {lines} lines (limit {MAX_LINES}); {len(list(RULES.glob('*.md')))} scoped rule files, all routed.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
