#!/usr/bin/env python3
"""PreToolUse hook for Bash: the git rules of this repository that have no exceptions.

Blocked for every caller:
  * `git stash`: a stash of a clean path makes no entry, so the next pop takes
    whatever the maintainer had stashed.
  * `git add -A`, `git add --all`, `git add .`: an unrelated file swept into a
    commit is its own defect. Files are staged by name.

Blocked inside a subagent:
  * every git command that is not read-only. Only the thread that owns the
    branch commits.

Exit status 2 blocks the call and the text on stderr is what the caller reads.
The command is matched as text, so a script that runs git is not seen here.
"""

import json
import re
import sys

READ_ONLY = {
    "blame",
    "cat-file",
    "describe",
    "diff",
    "grep",
    "log",
    "ls-files",
    "ls-tree",
    "merge-base",
    "rev-parse",
    "shortlog",
    "show",
    "status",
}

# `git`, its global options (`-C dir`, `-c key=value`, `--no-pager`), then the verb.
GIT_CALL = re.compile(
    r"(?:^|[\s;&|(`])git((?:\s+(?:-[Cc]\s+\S+|--[\w-]+(?:=\S+)?))*)\s+([a-z][\w-]*)([^;&|\n]*)"
)
QUOTED = re.compile(r"'[^']*'|\"(?:[^\"\\]|\\.)*\"")


def refusal(command, in_subagent):
    """The reason this command is refused, or None when it may run."""
    # A quoted argument (a commit message, an echo) is not a command.
    bare = QUOTED.sub("''", command)
    for match in GIT_CALL.finditer(bare):
        verb, rest = match.group(2), match.group(3).split()
        if verb == "stash":
            return (
                "git stash is forbidden in this repository: copy the work to /tmp "
                "or commit it on your branch instead."
            )
        if verb == "add" and any(arg in ("-A", "--all", ".") for arg in rest):
            return "Stage the files you touched by name; `git add -A` and `git add .` are forbidden here."
        if in_subagent and verb not in READ_ONLY:
            return (
                f"A subagent may not run `git {verb}`. Read-only git only "
                "(status, diff, log, show); report back and the thread that owns the branch commits."
            )
    return None


def main():
    try:
        event = json.load(sys.stdin)
    except ValueError:
        return 0
    command = (event.get("tool_input") or {}).get("command") or ""
    reason = refusal(command, bool(event.get("agent_id")))
    if reason:
        print(reason, file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
