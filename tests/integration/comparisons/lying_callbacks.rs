// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Collection operations keep their promise whatever the program code they
//! call back answers.
//!
//! A list, map, set or array acts on what an element's `hash`, `equals` and
//! `compare`, a closure and an iterator answer, and a method may write its
//! receiver, so an answer that changes from one call to the next is ordinary
//! code. Whatever the answers, the operation ends and yields at most a wrong
//! result: no trap, no leak, no out-of-bounds access, use after free or double
//! release.
//!
//! Each cell crosses one lying implementation with the entry points that call
//! it. A cell is built once and run twice, under the heap guard and the leak
//! check, the second time with `MallocScribble` set, each run within a time
//! limit. It passes when every run exits cleanly, every entry point it names
//! reports that it returned and the program reaches its end. What the
//! operations answer is not checked: a wrong result is what a lie earns.
//!
//! Lies the type checker refuses cannot be built, so they have no cell: a
//! method writing a parameter other than its receiver (an `equals` or
//! `compare` writing `other`) and a closure writing an element it is handed,
//! itself or through a method that writes its receiver, are refused as writes
//! to an immutable binding.
//!
//! The rule each entry point keeps, checked by reading the runtime:
//!
//! - Probe loops in a map and a set run at most once around the table, and a
//!   sort's merge reads only inside the two runs it merges, so no answer can
//!   stretch a search or a read past the storage.
//! - A list's sort, by element `compare` or by closure, holds the storage apart
//!   from the list while program code runs; an array's sort runs over its live
//!   storage, which `compare` reaches only through a reference cycle.
//! - Map and set entry points hold the container for as long as an element's
//!   `equals` or `hash` runs, so that code dropping the last other reference
//!   frees nothing under the probe.
//! - Positional walks in the standard library (`contains`, `index_of`,
//!   `unique`, `filter`, `map`, `reduce`, `min`, `max`) read the length once
//!   and stop there; they trust the length the runtime keeps, which is why
//!   a length that overcounts its entries turns into a missing element.
//! - A `for` loop over an iterator stops at the first `None` and never asks
//!   again.

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::super::utils::{assert_heap_guard_output, assert_only_refusal, assert_refused_at};
use crate::hook_check_pending::hook_checked_output;
use crate::utils::{forced_run_args, miri_cmd};

/// How long building one cell may take.
const BUILD_BUDGET: Duration = Duration::from_secs(120);

/// How long one run of a cell may take before it is taken to hang. A cell
/// makes a few hundred collection operations, far under a second of work.
const RUN_BUDGET: Duration = Duration::from_secs(30);

const PRELUDE: &str = "use system.collections.list
use system.collections.map
use system.collections.set
";

/// A lying element type: the class `name` declared by `declaration`.
struct Lie {
    name: &'static str,
    declaration: &'static str,
}

/// One entry point a cell calls: the body of `fn label()`, written over the
/// element type `ELEM` and the fill size `FILL`.
struct EntryPoint {
    label: &'static str,
    body: &'static str,
}

const HASH_CHANGES_BETWEEN_CALLS: Lie = Lie {
    name: "Drift",
    declaration: "
class Drift implements Hashable
    var k int
    var calls int
    fn init(k int)
        self.k = k
        self.calls = 0
    public fn equals(other Self) bool
        return self.k == other.k
    public fn hash() int
        self.calls += 1
        return self.calls
",
};

const EQUALS_NEVER_TRUE: Lie = Lie {
    name: "Never",
    declaration: "
class Never implements Hashable
    var k int
    fn init(k int)
        self.k = k
    public fn equals(_other Self) bool
        return false
    public fn hash() int
        return self.k
",
};

const EQUALS_ALWAYS_TRUE: Lie = Lie {
    name: "Always",
    declaration: "
class Always implements Hashable
    var k int
    fn init(k int)
        self.k = k
    public fn equals(_other Self) bool
        return true
    public fn hash() int
        return self.k
",
};

/// `equals` and `hash` each write the value the other one reads.
const EQUALS_AND_HASH_WRITE_THE_ELEMENT: Lie = Lie {
    name: "Scribble",
    declaration: "
class Scribble implements Hashable
    var k int
    fn init(k int)
        self.k = k
    public fn equals(other Self) bool
        self.k += 1
        return self.k == other.k
    public fn hash() int
        self.k = (self.k * 3 + 1) % 1000
        return self.k
",
};

/// Every element hashes alike, and each stored element answers `equals` true
/// the first time it is asked and false after: the element writes its count of
/// questions into itself.
const EQUALS_TRUE_ONCE_PER_ELEMENT: Lie = Lie {
    name: "Once",
    declaration: "
class Once implements Hashable
    var k int
    var asked int
    fn init(k int)
        self.k = k
        self.asked = 0
    public fn equals(_other Self) bool
        self.asked += 1
        return self.asked == 1
    public fn hash() int
        return 7
",
};

const COMPARE_INCONSISTENT: Lie = Lie {
    name: "Fickle",
    declaration: "
class Fickle implements Comparable
    var k int
    fn init(k int)
        self.k = k
    public fn compare(other Self) int
        return (self.k * 7 + other.k * 3) % 3 - 1
",
};

const COMPARE_ALWAYS_GREATER: Lie = Lie {
    name: "Greater",
    declaration: "
class Greater implements Comparable
    var k int
    fn init(k int)
        self.k = k
    public fn compare(_other Self) int
        return 1
",
};

const COMPARE_WRITES_THE_ELEMENT: Lie = Lie {
    name: "Restless",
    declaration: "
class Restless implements Comparable
    var k int
    fn init(k int)
        self.k = k
    public fn compare(other Self) int
        self.k += 2
        return self.k - other.k
",
};

/// The map every map entry point starts from: `FILL` insertions over at most
/// thirteen keys, each value a string built at run time.
const MAP_FILL: &str = "
fn filled() Map<ELEM, String>
    var m = Map<ELEM, String>()
    for i in 0..FILL
        m.set(ELEM(i % 13), f\"v{i}\")
    return m
";

const MAP_INSERT: EntryPoint = EntryPoint {
    label: "insert_and_grow",
    body: "    let m = filled()
    println(f\"{m.length()}\")
",
};

const MAP_OVERWRITE: EntryPoint = EntryPoint {
    label: "overwrite_one_key",
    body: "    var m = Map<ELEM, String>()
    let key = ELEM(3)
    for i in 0..20
        m.set(key, f\"v{i}\")
    println(f\"{m.length()}\")
",
};

const MAP_LOOKUP: EntryPoint = EntryPoint {
    label: "lookup",
    body: "    let m = filled()
    var hits = 0
    for i in 0..40
        if m.contains_key(ELEM(i)): hits += 1
        match m.get(ELEM(i))
            Some(v): hits += v.length()
            None: hits += 0
    println(f\"{hits}\")
",
};

const MAP_REMOVE: EntryPoint = EntryPoint {
    label: "remove",
    body: "    var m = filled()
    var gone = 0
    for i in 0..40
        if m.remove(ELEM(i)): gone += 1
    println(f\"{gone} {m.length()}\")
",
};

const MAP_COPY: EntryPoint = EntryPoint {
    label: "copy",
    body: "    let m = filled()
    let c = m.clone()
    var w = m
    w.set(ELEM(99), \"x\")
    w.remove(ELEM(1))
    println(f\"{c.length()} {w.length()} {m.length()}\")
",
};

const MAP_WALK: EntryPoint = EntryPoint {
    label: "walk",
    body: "    let m = filled()
    var total = 0
    for k in m
        total += k.k
    for k, v in m
        total += v.length()
    println(f\"{total}\")
",
};

const MAP_CLOSURES: EntryPoint = EntryPoint {
    label: "closures",
    body: "    let m = filled()
    let even = m.filter(fn(k ELEM, v String) bool: k.k % 2 == 0)
    let longer = m.map(fn(k ELEM, v String) String: v + \"!\")
    let joined = m.reduce(\"\", fn(acc String, k ELEM, v String) String: acc + v)
    println(f\"{even.length()} {longer.length()} {joined.length()}\")
",
};

const MAP_EQUALITY: EntryPoint = EntryPoint {
    label: "equality",
    body: "    let m = filled()
    let c = m.clone()
    println(f\"{m == c} {m.hash() == c.hash()}\")
",
};

const MAP_ENTRY_POINTS: [EntryPoint; 8] = [
    MAP_INSERT,
    MAP_OVERWRITE,
    MAP_LOOKUP,
    MAP_REMOVE,
    MAP_COPY,
    MAP_WALK,
    MAP_CLOSURES,
    MAP_EQUALITY,
];

/// The set every set entry point starts from: `FILL` additions over at most
/// thirteen distinct elements.
const SET_FILL: &str = "
fn filled() Set<ELEM>
    var s = Set<ELEM>()
    for i in 0..FILL
        s.add(ELEM(i % 13))
    return s
";

const SET_INSERT: EntryPoint = EntryPoint {
    label: "insert_and_grow",
    body: "    let s = filled()
    println(f\"{s.length()}\")
",
};

const SET_ADD_ONE_ELEMENT: EntryPoint = EntryPoint {
    label: "add_one_element_repeatedly",
    body: "    var s = Set<ELEM>()
    let e = ELEM(3)
    for i in 0..20
        s.add(e)
    println(f\"{s.length()}\")
",
};

const SET_LOOKUP: EntryPoint = EntryPoint {
    label: "lookup",
    body: "    let s = filled()
    var hits = 0
    for i in 0..40
        if s.contains(ELEM(i)): hits += 1
    println(f\"{hits}\")
",
};

const SET_REMOVE: EntryPoint = EntryPoint {
    label: "remove",
    body: "    var s = filled()
    var gone = 0
    for i in 0..40
        if s.remove(ELEM(i)): gone += 1
    println(f\"{gone} {s.length()}\")
",
};

const SET_COPY: EntryPoint = EntryPoint {
    label: "copy",
    body: "    let s = filled()
    let c = s.clone()
    var w = s
    w.add(ELEM(99))
    w.remove(ELEM(1))
    println(f\"{c.length()} {w.length()} {s.length()}\")
",
};

const SET_WALK: EntryPoint = EntryPoint {
    label: "walk",
    body: "    let s = filled()
    var total = 0
    for e in s
        total += e.k
    println(f\"{total}\")
",
};

const SET_CLOSURES: EntryPoint = EntryPoint {
    label: "closures",
    body: "    let s = filled()
    let even = s.filter(fn(e ELEM) bool: e.k % 2 == 0)
    let moved = s.map(fn(e ELEM) ELEM: ELEM(e.k + 1))
    let sum = s.reduce(ELEM(0), fn(acc ELEM, e ELEM) ELEM: ELEM(acc.k + e.k))
    println(f\"{even.length()} {moved.length()} {sum.k}\")
",
};

const SET_EQUALITY: EntryPoint = EntryPoint {
    label: "equality",
    body: "    let s = filled()
    let c = s.clone()
    println(f\"{s == c} {s.hash() == c.hash()}\")
",
};

const SET_ENTRY_POINTS: [EntryPoint; 8] = [
    SET_INSERT,
    SET_ADD_ONE_ELEMENT,
    SET_LOOKUP,
    SET_REMOVE,
    SET_COPY,
    SET_WALK,
    SET_CLOSURES,
    SET_EQUALITY,
];

/// The list every equality entry point of a list starts from.
const LIST_FILL: &str = "
fn filled() List<ELEM>
    var l = List<ELEM>()
    for i in 0..FILL
        l.push(ELEM(i % 13))
    return l
";

const LIST_ENTRY_POINTS: [EntryPoint; 4] = [
    EntryPoint {
        label: "search",
        body: "    let l = filled()
    var hits = 0
    for i in 0..40
        if l.contains(ELEM(i)): hits += 1
        match l.index_of(ELEM(i))
            Some(at): hits += at
            None: hits += 0
    println(f\"{hits}\")
",
    },
    EntryPoint {
        label: "remove_item",
        body: "    var l = filled()
    var gone = 0
    for i in 0..40
        if l.remove(ELEM(i)): gone += 1
    println(f\"{gone} {l.length()}\")
",
    },
    EntryPoint {
        label: "dedupe",
        body: "    let l = filled()
    println(f\"{l.unique().length()}\")
",
    },
    EntryPoint {
        label: "equality_and_hash",
        body: "    let l = filled()
    let c = l.clone()
    var held = Set<List<ELEM>>()
    held.add(l)
    held.add(c)
    println(f\"{l == c} {held.length()} {held.contains(c)}\")
",
    },
];

/// The list every order entry point starts from: `FILL` elements in an order
/// a sort has to change.
const ORDER_FILL: &str = "
fn filled() List<ELEM>
    var l = List<ELEM>()
    for i in 0..FILL
        l.push(ELEM((i * 37) % FILL))
    return l
";

const ORDER_ENTRY_POINTS: [EntryPoint; 5] = [
    EntryPoint {
        label: "sort",
        body: "    var l = filled()
    l.sort()
    var total = 0
    for x in l
        total += x.k
    println(f\"{l.length()} {total}\")
",
    },
    EntryPoint {
        label: "sort_beside_a_copy",
        body: "    var l = filled()
    let c = l.clone()
    l.sort()
    println(f\"{l.length()} {c.length()}\")
",
    },
    EntryPoint {
        label: "sorted_through_its_compare",
        body: "    let l = filled()
    let s = l.sorted_by(fn(a ELEM, b ELEM) int: a.compare(b))
    println(f\"{s.length()}\")
",
    },
    EntryPoint {
        label: "array_sort",
        body: "    var a = [ELEM(4), ELEM(1), ELEM(7), ELEM(2), ELEM(8), ELEM(0), ELEM(5), ELEM(3), ELEM(6)]
    a.sort()
    var total = 0
    for x in a
        total += x.k
    println(f\"{a.length()} {total}\")
",
    },
    EntryPoint {
        label: "extremes",
        body: "    let l = filled()
    let low = l.min()
    let high = l.max()
    println(f\"{low != None} {high != None}\")
",
    },
];

/// The source of the cell crossing `lie` with `entry_points`, each started
/// from what `fill` builds with `count` insertions. `main` calls every entry
/// point, says each returned, and ends by printing `end`.
fn cell_program(lie: &Lie, fill: &str, count: usize, entry_points: &[&EntryPoint]) -> String {
    let mut program = format!("{PRELUDE}{}{fill}", lie.declaration);
    for entry in entry_points {
        program.push_str(&format!("\nfn {}()\n{}", entry.label, entry.body));
    }
    program.push_str("\nfn main()\n");
    for entry in entry_points {
        program.push_str(&format!(
            "    {label}()\n    println(\"{label} done\")\n",
            label = entry.label
        ));
    }
    program.push_str("    println(\"end\")\n");
    program
        .replace("ELEM", lie.name)
        .replace("FILL", &count.to_string())
}

/// The directory the standard library is read from.
fn stdlib_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("src")
        .join("stdlib")
}

/// Builds `program` into `dir`, returning the executable.
fn build_cell(program: &str, dir: &Path) -> PathBuf {
    let source = dir.join("cell.mi");
    std::fs::write(&source, program).unwrap();
    let executable = dir.join("cell");
    let output = miri_cmd()
        .env("MIRI_STDLIB_PATH", stdlib_path())
        .env("MIRI_VERIFY_MIR", "1")
        .env_remove("MIRI_CC")
        .env_remove("CC")
        .arg("build")
        .arg(&source)
        .arg("-o")
        .arg(&executable)
        .args(forced_run_args("build"))
        .timeout(BUILD_BUDGET)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "the cell does not build:\n{program}\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    executable
}

/// Runs `executable` under the heap guard and the leak check, with
/// `MallocScribble` set when `scribble` is, and asserts that it exits cleanly
/// within [`RUN_BUDGET`], that each of `labels` reports it returned and that
/// the program reached its end.
fn assert_clean_run(executable: &Path, labels: &[&str], scribble: bool) {
    let mut command = assert_cmd::Command::new(executable);
    command
        .env("MIRI_HEAP_GUARD", "1")
        .env("MIRI_LEAK_CHECK", "1")
        .timeout(RUN_BUDGET);
    if scribble {
        command.env("MallocScribble", "1");
    } else {
        command.env_remove("MallocScribble");
    }
    let output = hook_checked_output(&mut command);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let report = format!(
        "scribble={scribble}, {:?}:\n{stdout}{stderr}",
        output.status
    );
    assert!(
        output.status.success(),
        "the cell trapped, crashed or ran past {RUN_BUDGET:?}, {report}"
    );
    assert!(
        !stderr.contains("MIRI_HEAP_GUARD:") && !stderr.contains("MIRI_LEAK_CHECK:"),
        "the heap guard or the leak check reported, {report}"
    );
    for label in labels {
        assert!(
            stdout.lines().any(|line| line == format!("{label} done")),
            "`{label}` did not return, {report}"
        );
    }
    assert_eq!(stdout.lines().last(), Some("end"), "{report}");
}

/// Builds the cell crossing `lie` with `entry_points` and runs it twice, the
/// second time with `MallocScribble` set.
fn assert_cell_keeps_the_rule(lie: &Lie, fill: &str, count: usize, entry_points: &[&EntryPoint]) {
    let dir = tempfile::tempdir().unwrap();
    let executable = build_cell(&cell_program(lie, fill, count, entry_points), dir.path());
    let labels: Vec<&str> = entry_points.iter().map(|entry| entry.label).collect();
    assert_clean_run(&executable, &labels, false);
    assert_clean_run(&executable, &labels, true);
}

/// Every entry point of `entry_points` but those labelled in `except`.
fn all_but<'a>(entry_points: &'a [EntryPoint], except: &[&str]) -> Vec<&'a EntryPoint> {
    entry_points
        .iter()
        .filter(|entry| !except.contains(&entry.label))
        .collect()
}

/// The entry points of `entry_points` labelled in `only`.
fn only<'a>(entry_points: &'a [EntryPoint], only: &[&str]) -> Vec<&'a EntryPoint> {
    entry_points
        .iter()
        .filter(|entry| only.contains(&entry.label))
        .collect()
}

#[test]
fn a_map_keeps_the_rule_when_hash_changes_between_calls() {
    let entries = all_but(&MAP_ENTRY_POINTS, &[]);
    assert_cell_keeps_the_rule(&HASH_CHANGES_BETWEEN_CALLS, MAP_FILL, 40, &entries);
}

#[test]
fn a_map_keeps_the_rule_when_equals_is_never_true() {
    let entries = all_but(&MAP_ENTRY_POINTS, &[]);
    assert_cell_keeps_the_rule(&EQUALS_NEVER_TRUE, MAP_FILL, 40, &entries);
}

#[test]
fn a_map_keeps_the_rule_when_equals_is_always_true() {
    let entries = all_but(&MAP_ENTRY_POINTS, &[]);
    assert_cell_keeps_the_rule(&EQUALS_ALWAYS_TRUE, MAP_FILL, 40, &entries);
}

#[test]
fn a_map_keeps_the_rule_when_equals_and_hash_write_the_key() {
    let entries = all_but(&MAP_ENTRY_POINTS, &[]);
    assert_cell_keeps_the_rule(&EQUALS_AND_HASH_WRITE_THE_ELEMENT, MAP_FILL, 40, &entries);
}

/// Six keys never fill the table; the insertion that would overflow it is
/// checked by the cells below.
#[test]
fn a_map_below_its_capacity_keeps_the_rule_when_equals_is_true_once_per_key() {
    let entries = all_but(&MAP_ENTRY_POINTS, &[]);
    assert_cell_keeps_the_rule(&EQUALS_TRUE_ONCE_PER_ELEMENT, MAP_FILL, 6, &entries);
}

/// An insert reads once whether the map holds its key, and that answer
/// decides both growth and placement, so a key answered "held" and then "not
/// held" never fills the table and writes over a live entry.
#[test]
fn a_full_map_whose_equals_is_true_once_per_key_releases_every_entry() {
    let entries = only(&MAP_ENTRY_POINTS, &["insert_and_grow"]);
    assert_cell_keeps_the_rule(&EQUALS_TRUE_ONCE_PER_ELEMENT, MAP_FILL, 9, &entries);
}

/// The length counts only the entries the map holds, so `filter`, `map` and
/// `reduce`, which walk by position up to it, hand their closures only live
/// keys.
#[test]
fn a_map_overfilled_by_a_lying_equals_hands_its_closures_only_entries_it_holds() {
    let entries = only(&MAP_ENTRY_POINTS, &["closures"]);
    assert_cell_keeps_the_rule(&EQUALS_TRUE_ONCE_PER_ELEMENT, MAP_FILL, 40, &entries);
}

#[test]
fn a_set_keeps_the_rule_when_equals_is_never_true() {
    let entries = all_but(&SET_ENTRY_POINTS, &[]);
    assert_cell_keeps_the_rule(&EQUALS_NEVER_TRUE, SET_FILL, 40, &entries);
}

#[test]
fn a_set_keeps_the_rule_when_equals_is_always_true() {
    let entries = all_but(&SET_ENTRY_POINTS, &[]);
    assert_cell_keeps_the_rule(&EQUALS_ALWAYS_TRUE, SET_FILL, 40, &entries);
}

#[test]
fn a_set_keeps_the_rule_when_hash_changes_between_calls() {
    let entries = all_but(&SET_ENTRY_POINTS, &["copy", "equality"]);
    assert_cell_keeps_the_rule(&HASH_CHANGES_BETWEEN_CALLS, SET_FILL, 40, &entries);
}

#[test]
fn a_set_keeps_the_rule_when_equals_and_hash_write_the_element() {
    let entries = all_but(&SET_ENTRY_POINTS, &["copy", "equality"]);
    assert_cell_keeps_the_rule(&EQUALS_AND_HASH_WRITE_THE_ELEMENT, SET_FILL, 40, &entries);
}

/// Five elements never make the table grow; the growth itself and the copy
/// are checked by the cells below.
#[test]
fn a_set_below_its_load_limit_keeps_the_rule_when_equals_is_true_once_per_element() {
    let entries = all_but(&SET_ENTRY_POINTS, &["copy", "equality"]);
    assert_cell_keeps_the_rule(&EQUALS_TRUE_ONCE_PER_ELEMENT, SET_FILL, 5, &entries);
}

/// Growth places each element it moves in a free slot without asking
/// `equals`, so an element called the same as one already moved is not
/// written over it.
#[test]
fn a_growing_set_whose_equals_is_true_once_per_element_releases_every_element() {
    let entries = only(&SET_ENTRY_POINTS, &["insert_and_grow"]);
    assert_cell_keeps_the_rule(&EQUALS_TRUE_ONCE_PER_ELEMENT, SET_FILL, 14, &entries);
}

/// Adding one element again and again while its hash changes stores it more
/// than once; growth keeps every copy it holds a reference for.
#[test]
fn a_set_handed_one_element_whose_hash_changes_releases_every_copy() {
    let entries = only(&SET_ENTRY_POINTS, &["add_one_element_repeatedly"]);
    assert_cell_keeps_the_rule(&HASH_CHANGES_BETWEEN_CALLS, SET_FILL, 40, &entries);
}

/// The same, through an `equals` and a `hash` that write the element they are
/// asked about.
#[test]
fn a_set_handed_one_element_that_rewrites_itself_releases_every_copy() {
    let entries = only(&SET_ENTRY_POINTS, &["add_one_element_repeatedly"]);
    assert_cell_keeps_the_rule(&EQUALS_AND_HASH_WRITE_THE_ELEMENT, SET_FILL, 40, &entries);
}

/// The length counts only the elements the set holds, so `filter`, `map` and
/// `reduce`, which walk by position up to it, hand their closures only live
/// elements.
#[test]
fn a_set_overgrown_by_a_lying_equals_hands_its_closures_only_elements_it_holds() {
    let entries = only(&SET_ENTRY_POINTS, &["closures"]);
    assert_cell_keeps_the_rule(&EQUALS_TRUE_ONCE_PER_ELEMENT, SET_FILL, 40, &entries);
}

/// A set's copy keeps every slot of the source and asks no element's `hash`
/// or `equals`, so an element a changing hash stored twice is copied twice and
/// each copy is released, whether the copy is written or compared with `==`.
#[test]
fn a_copy_of_a_set_whose_hash_changes_releases_what_it_does_not_keep() {
    let entries = only(&SET_ENTRY_POINTS, &["copy", "equality"]);
    assert_cell_keeps_the_rule(&HASH_CHANGES_BETWEEN_CALLS, SET_FILL, 40, &entries);
}

/// The same, through an `equals` and a `hash` that write the element they are
/// asked about.
#[test]
fn a_copy_of_a_set_whose_elements_rewrite_themselves_releases_what_it_does_not_keep() {
    let entries = only(&SET_ENTRY_POINTS, &["copy", "equality"]);
    assert_cell_keeps_the_rule(&EQUALS_AND_HASH_WRITE_THE_ELEMENT, SET_FILL, 40, &entries);
}

/// The same, through an `equals` that is true once per element, in a set too
/// small to grow.
#[test]
fn a_copy_of_a_set_whose_equals_is_true_once_per_element_releases_what_it_does_not_keep() {
    let entries = only(&SET_ENTRY_POINTS, &["copy", "equality"]);
    assert_cell_keeps_the_rule(&EQUALS_TRUE_ONCE_PER_ELEMENT, SET_FILL, 5, &entries);
}

#[test]
fn a_list_keeps_the_rule_when_hash_changes_between_calls() {
    let entries = all_but(&LIST_ENTRY_POINTS, &[]);
    assert_cell_keeps_the_rule(&HASH_CHANGES_BETWEEN_CALLS, LIST_FILL, 40, &entries);
}

#[test]
fn a_list_keeps_the_rule_when_equals_is_never_true() {
    let entries = all_but(&LIST_ENTRY_POINTS, &[]);
    assert_cell_keeps_the_rule(&EQUALS_NEVER_TRUE, LIST_FILL, 40, &entries);
}

#[test]
fn a_list_keeps_the_rule_when_equals_is_always_true() {
    let entries = all_but(&LIST_ENTRY_POINTS, &[]);
    assert_cell_keeps_the_rule(&EQUALS_ALWAYS_TRUE, LIST_FILL, 40, &entries);
}

#[test]
fn a_list_keeps_the_rule_when_equals_and_hash_write_the_element() {
    let entries = all_but(&LIST_ENTRY_POINTS, &[]);
    assert_cell_keeps_the_rule(&EQUALS_AND_HASH_WRITE_THE_ELEMENT, LIST_FILL, 40, &entries);
}

#[test]
fn a_list_keeps_the_rule_when_equals_is_true_once_per_element() {
    let entries = all_but(&LIST_ENTRY_POINTS, &[]);
    assert_cell_keeps_the_rule(&EQUALS_TRUE_ONCE_PER_ELEMENT, LIST_FILL, 40, &entries);
}

#[test]
fn a_sort_keeps_the_rule_when_compare_is_inconsistent() {
    let entries = all_but(&ORDER_ENTRY_POINTS, &[]);
    assert_cell_keeps_the_rule(&COMPARE_INCONSISTENT, ORDER_FILL, 60, &entries);
}

#[test]
fn a_sort_keeps_the_rule_when_compare_always_answers_greater() {
    let entries = all_but(&ORDER_ENTRY_POINTS, &[]);
    assert_cell_keeps_the_rule(&COMPARE_ALWAYS_GREATER, ORDER_FILL, 60, &entries);
}

#[test]
fn a_sort_keeps_the_rule_when_compare_writes_the_element() {
    let entries = all_but(&ORDER_ENTRY_POINTS, &["sorted_through_its_compare"]);
    assert_cell_keeps_the_rule(&COMPARE_WRITES_THE_ELEMENT, ORDER_FILL, 60, &entries);
}

/// A closure is lent the elements it orders, so the entry point left out above
/// does not compile: its `compare` writes one of them. `sorted_by` takes
/// `fn(a T, b T) int`, so declaring the closure's parameter `out` makes it
/// another type, refused too; a function that hands its elements over `out`
/// says so in its parameter's type.
#[test]
fn a_closure_ordering_by_a_compare_that_writes_its_lent_element_is_refused() {
    let program = format!(
        "use system.collections.list\n{}\nfn main()\n    let l = List([Restless(2), Restless(1)])\n    let s = l.sorted_by(fn(a Restless, b Restless) int: a.compare(b))\n    println(f\"{{s.length()}}\")\n",
        COMPARE_WRITES_THE_ELEMENT.declaration
    );
    let refusal = assert_only_refusal(
        "MER_TYP_042",
        &program,
        "a.compare(b)",
        "'compare' writes 'a', a parameter its caller lends: only a parameter declared 'out' is written for the caller",
    );
    assert_eq!(
        refusal.help.as_deref(),
        Some("declare the parameter 'a' 'out' ('a out Restless') to write the caller's value, or copy it into a 'var' ('var copy = a') and write the copy")
    );
    assert!(
        refusal.repair.is_none(),
        "a closure's parameter agrees with the type it is passed as: {:?}",
        refusal.repair
    );
}

/// A sort written over a callback type that declares `out` hands each element
/// to a `compare` that writes it, and the write lands in the list.
#[test]
fn a_closure_declaring_its_element_out_orders_by_a_compare_that_writes_it() {
    let program = |main: &str| {
        format!(
            "use system.collections.list
{}
fn order(l out [Restless], compare fn(a out Restless, b Restless) int)
    for i in 1..l.length()
        var at = i
        while at > 0
            let before = l[at - 1]
            if compare(out l[at], before) >= 0
                break
            l[at - 1] = l[at]
            l[at] = before
            at -= 1

fn main()
    var l = List([Restless(9), Restless(5), Restless(1)])
{main}
",
            COMPARE_WRITES_THE_ELEMENT
                .declaration
                .replace("var k", "public var k")
        )
    };
    assert_heap_guard_output(
        &program(
            "    order(out l, fn(a out Restless, b Restless) int: a.compare(b))
    println(f\"{l[0].k} {l[1].k} {l[2].k}\")",
        ),
        "5 7 9",
    );
    assert_refused_at(
        &program(
            "    let s = l.sorted_by(fn(a out Restless, b Restless) int: a.compare(b)) // SORT
    println(f\"{s.length()}\")",
        ),
        "MER_TYP_002",
        "SORT",
    );
}

/// An element type with no order of its own, sorted by closures that lie.
const PLAIN_ELEMENT: Lie = Lie {
    name: "Plain",
    declaration: "
class Plain
    var k int
    fn init(k int)
        self.k = k
",
};

#[test]
fn a_sort_by_closure_keeps_the_rule_when_the_closure_lies() {
    let entries = [
        EntryPoint {
            label: "inconsistent",
            body:
                "    let s = filled().sorted_by(fn(a ELEM, b ELEM) int: (a.k * 7 + b.k * 3) % 3 - 1)
    println(f\"{s.length()}\")
",
        },
        EntryPoint {
            label: "always_greater",
            body: "    let s = filled().sorted_by(fn(a ELEM, b ELEM) int: 1)
    println(f\"{s.length()}\")
",
        },
        EntryPoint {
            label: "always_less_over_an_array",
            body: "    let a = [ELEM(4), ELEM(1), ELEM(7), ELEM(2), ELEM(8), ELEM(0), ELEM(5)]
    let s = a.sorted_by(fn(x ELEM, y ELEM) int: -1)
    println(f\"{s.length()}\")
",
        },
    ];
    let entries: Vec<&EntryPoint> = entries.iter().collect();
    assert_cell_keeps_the_rule(&PLAIN_ELEMENT, ORDER_FILL, 60, &entries);
}

/// An iterator whose `next` answers `None` and then elements again, every
/// third call.
const ITERATOR_ANSWERING_AFTER_ITS_END: Lie = Lie {
    name: "Revived",
    declaration: "
class Revival implements Iterator<int>
    var n int
    fn init(n int)
        self.n = n
    public fn next() int?
        self.n += 1
        if self.n % 3 == 0
            return None
        return Some(self.n)

class Revived implements Iterable<int>
    var start int
    fn init(start int)
        self.start = start
    public fn iterator() Iterator<int>
        return Revival(self.start)
",
};

#[test]
fn a_for_loop_keeps_the_rule_when_its_iterator_answers_after_its_end() {
    let entries = [EntryPoint {
        label: "walk",
        body: "    var total = 0
    var passes = 0
    for x in ELEM(0)
        total += x
        passes += 1
    for x in ELEM(1)
        passes += 1
    println(f\"{total} {passes}\")
",
    }];
    let entries: Vec<&EntryPoint> = entries.iter().collect();
    assert_cell_keeps_the_rule(&ITERATOR_ANSWERING_AFTER_ITS_END, "", 0, &entries);
}
