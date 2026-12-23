#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright (c) Viacheslav Shynkarenko

"""Run one slice of the test binaries `mod` and `integration`.

CI spreads the binaries over several runners: `test_shard.py 2/3` runs the
second of three slices. The slices are cut from the binaries' own test lists,
so every test they hold runs in exactly one slice, a test added tomorrow
included, and the run fails if a slice comes up empty or the slices do not
add up to the lists. `--target NAME`, given once or more, names the binaries
to slice; without it the slices cover both.

The tests are dealt out one at a time over the sorted list, the first to
slice 1, the second to slice 2 and so on, so every module lands in every
slice in near-equal parts. What a test costs depends on its module far more
than on its count: an `integration` test compiles, links and runs a program,
a `parser` test takes microseconds, and a benchmark identity test builds
every port of its workload. Dealing whole modules by count put two minutes of
benchmark ports on one runner. A module whose tests share costly state stays
in one slice, as one unit dealt like a test: it is listed in
`SHARED_STATE_MODULES` with what its tests share.

Usage: test_shard.py INDEX/COUNT [--target NAME]... [libtest arguments...]
"""

import json
import subprocess
import sys


DEFAULT_TARGETS = ["mod", "integration"]


def binaries(targets):
    """Build the named test binaries in one cargo run and return their paths."""
    command = ["cargo", "test", "--no-run", "--message-format=json"]
    for target in targets:
        command += ["--test", target]
    build = subprocess.run(command, check=True, stdout=subprocess.PIPE, text=True)
    built = {}
    for line in build.stdout.splitlines():
        message = json.loads(line)
        name = message.get("target", {}).get("name")
        if message.get("executable") and name in targets:
            built[name] = message["executable"]
    missing = [target for target in targets if target not in built]
    if missing:
        sys.exit(f"test_shard: cargo built no test binary for {', '.join(missing)}")
    return [built[target] for target in targets]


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
    """The sorted tests as dealing units: one per test, one per shared module.

    Each name is the binary and the test's path, separated by a space."""
    dealt, grouped = [], {}
    for name in names:
        module = name.split(" ", 1)[-1].rsplit("::", 1)[0]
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


def parse_targets(arguments):
    """Split `--target NAME` pairs off the front of the libtest arguments."""
    targets = []
    while len(arguments) >= 2 and arguments[0] == "--target":
        targets.append(arguments[1])
        arguments = arguments[2:]
    if arguments and arguments[0] == "--target":
        sys.exit("test_shard: --target needs a test binary name")
    return targets or DEFAULT_TARGETS, arguments


def main():
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    index, count = parse_shard(sys.argv[1])
    targets, libtest = parse_targets(sys.argv[2:])
    paths = binaries(targets)
    # A test is dealt by its binary and its name, so two binaries holding a
    # module of the same name still deal every test once.
    names = sorted(
        f"{target} {name}" for target, path in zip(targets, paths) for name in test_names(path)
    )
    dealt = slices(names, count)
    if sorted(sum(dealt, [])) != names or any(not part for part in dealt):
        sys.exit("test_shard: the slices do not cover the test list exactly once")
    mine = dealt[index - 1]
    print(f"test_shard: slice {index}/{count} runs {len(mine)} of {len(names)} tests", flush=True)
    failed = []
    for target, path in zip(targets, paths):
        chosen = [entry.split(" ", 1)[1] for entry in mine if entry.split(" ", 1)[0] == target]
        if not chosen:
            continue
        print(f"test_shard: {target} runs {len(chosen)} tests", flush=True)
        if subprocess.run([path, "--exact", *libtest, *chosen]).returncode != 0:
            failed.append(target)
    if failed:
        sys.exit(f"test_shard: tests failed in {', '.join(failed)}")


if __name__ == "__main__":
    main()
