#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright (c) Viacheslav Shynkarenko

"""Run one slice of the `mod` integration test binary.

CI spreads the binary over several runners: `test_shard.py 2/3` runs the
second of three slices. The slices are cut from the binary's own test list,
so every test it holds runs in exactly one slice, a test added tomorrow
included, and the run fails if a slice comes up empty or the slices do not
add up to the list.

The tests are dealt out one at a time over the sorted list, the first to
slice 1, the second to slice 2 and so on, so every module lands in every
slice in near-equal parts. What a test costs depends on its module far more
than on its count: an `integration` test compiles, links and runs a program,
a `parser` test takes microseconds, and a benchmark identity test builds
every port of its workload. Dealing whole modules by count put two minutes of
benchmark ports on one runner. A module whose tests share costly state stays
in one slice, as one unit dealt like a test: it is listed in
`SHARED_STATE_MODULES` with what its tests share.

Usage: test_shard.py INDEX/COUNT [libtest arguments...]
"""

import json
import subprocess
import sys


def mod_binary():
    """Build the integration binary and return its path."""
    build = subprocess.run(
        ["cargo", "test", "--test", "mod", "--no-run", "--message-format=json"],
        check=True,
        stdout=subprocess.PIPE,
        text=True,
    )
    for line in build.stdout.splitlines():
        message = json.loads(line)
        target = message.get("target", {})
        if message.get("executable") and target.get("name") == "mod":
            return message["executable"]
    sys.exit("test_shard: cargo built no `mod` test binary")


def test_names(binary):
    """Every test the binary holds, ignored ones included."""
    listing = subprocess.run(
        [binary, "--list", "--format", "terse"],
        check=True,
        stdout=subprocess.PIPE,
        text=True,
    )
    suffix = ": test"
    return sorted(
        line[: -len(suffix)] for line in listing.stdout.splitlines() if line.endswith(suffix)
    )


# Modules whose tests read one costly computation, which a second slice would
# repeat. Every other module's tests share nothing costlier than a compiled
# regular expression.
SHARED_STATE_MODULES = {
    # Both gates read one run of every explain example, each its own compile.
    "cli::explain_snippets",
}


def units(names):
    """The sorted tests as dealing units: one per test, one per shared module."""
    dealt, grouped = [], {}
    for name in names:
        module = name.rsplit("::", 1)[0]
        if module in SHARED_STATE_MODULES:
            if module not in grouped:
                grouped[module] = []
                dealt.append(grouped[module])
            grouped[module].append(name)
        else:
            dealt.append([name])
    return dealt


def slices(names, count):
    """Deal the units out into `count` slices, one at a time in turn."""
    dealt = [[] for _ in range(count)]
    for index, unit in enumerate(units(names)):
        dealt[index % count].extend(unit)
    return dealt


def parse_shard(argument):
    index, _, count = argument.partition("/")
    if not (index.isdigit() and count.isdigit()) or not 1 <= int(index) <= int(count):
        sys.exit(f"test_shard: expected INDEX/COUNT with 1 <= INDEX <= COUNT, got {argument!r}")
    return int(index), int(count)


def main():
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    index, count = parse_shard(sys.argv[1])
    binary = mod_binary()
    names = test_names(binary)
    dealt = slices(names, count)
    if sorted(sum(dealt, [])) != names or any(not part for part in dealt):
        sys.exit("test_shard: the slices do not cover the test list exactly once")
    mine = dealt[index - 1]
    print(f"test_shard: slice {index}/{count} runs {len(mine)} of {len(names)} tests", flush=True)
    run = subprocess.run([binary, "--exact", *sys.argv[2:], *mine])
    sys.exit(run.returncode)


if __name__ == "__main__":
    main()
