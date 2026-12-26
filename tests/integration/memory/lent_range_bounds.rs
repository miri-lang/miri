// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A loop stepping through a range lends it its bounds. The end is only
//! compared against, and the variable borrows the start for the first pass;
//! each later value `successor` gives is the variable's own. So a value
//! whose release runs a drop hook keeps its one holder while the loop runs,
//! and a `successor` keeping nothing leaves both bounds usable after it. A
//! range value lends its bounds the same way. A `compare` or `steppable`
//! keeping an operand would take a bound the loop reads again, so the loop
//! is refused, naming that method.

use super::super::utils::*;

const DAY: &str = r#"
use system.ops

class Day implements Steppable
    public var n int
    fn init(n int)
        self.n = n
    fn drop(self)
        println(f"closed {self.n}")
    public fn compare(other Self) int
        return self.n - other.n
    public fn successor() Self
        return Day(self.n + 1)
"#;

fn with_day(program: &str) -> String {
    format!("{DAY}\n{program}")
}

/// A function stepping between its parameters borrows both: each value the
/// loop steps to is released when the next replaces it or the loop ends,
/// and the caller's bounds are released where their bindings end.
#[test]
fn a_function_stepping_between_its_parameters_lends_both() {
    assert_heap_guard_output(
        &with_day(
            r#"
fn walk(a Day, b Day)
    for d in a..b
        println(f"day {d.n}")

fn main()
    let x = Day(1)
    let y = Day(3)
    walk(x, y)
    println(f"after {x.n} {y.n}")
"#,
        ),
        "day 1\nday 2\nclosed 2\nclosed 3\nafter 1 3\nclosed 3\nclosed 1",
    );
}

/// An inclusive range lends its bounds the same way: the loop runs at the
/// end and leaves before asking for its successor.
#[test]
fn an_inclusive_range_between_parameters_lends_both() {
    assert_heap_guard_output(
        &with_day(
            r#"
fn walk(a Day, b Day)
    for d in a..=b
        println(f"day {d.n}")

fn main()
    let x = Day(1)
    let y = Day(2)
    walk(x, y)
    println(f"after {x.n} {y.n}")
"#,
        ),
        "day 1\nday 2\nclosed 2\nafter 1 2\nclosed 2\nclosed 1",
    );
}

/// A loop over two bindings of the body's own lends them, and both are
/// usable after it.
#[test]
fn a_loop_between_bindings_leaves_both_usable() {
    assert_heap_guard_output(
        &with_day(
            r#"
fn main()
    let x = Day(1)
    let y = Day(3)
    for d in x..y
        println(f"day {d.n}")
    println(f"after {x.n} {y.n}")
"#,
        ),
        "day 1\nday 2\nclosed 2\nclosed 3\nafter 1 3\nclosed 3\nclosed 1",
    );
}

/// Leaving in the first pass, the variable still borrowing the start,
/// releases nothing; leaving later releases the value it holds.
#[test]
fn leaving_a_lending_loop_early_releases_only_the_values_it_stepped_to() {
    assert_heap_guard_output(
        &with_day(
            r#"
fn first(a Day, b Day)
    for d in a..b
        println(f"first {d.n}")
        break

fn second(a Day, b Day) int
    for d in a..b
        if d.n == 2
            return d.n
    return 0

fn main()
    let x = Day(1)
    let y = Day(4)
    first(x, y)
    println(f"second {second(x, y)}")
    println(f"after {x.n} {y.n}")
"#,
        ),
        "first 1\nclosed 2\nsecond 2\nafter 1 4\nclosed 4\nclosed 1",
    );
}

/// A range value lends its bounds as `r.start..r.end` does: the function
/// stepping through it and a loop over it in the body that built it both
/// leave it usable.
#[test]
fn a_range_value_lends_its_bounds() {
    assert_heap_guard_output(
        &with_day(
            r#"
fn walk(r Range<Day>)
    for d in r
        println(f"day {d.n}")

fn main()
    let r = Day(1)..Day(3)
    walk(r)
    for d in r
        println(f"again {d.n}")
    println(f"after {r.start.n} {r.end.n}")
"#,
        ),
        "day 1\nday 2\nclosed 2\nclosed 3\nagain 1\nagain 2\nclosed 2\nclosed 3\nafter 1 3\nclosed 1\nclosed 3",
    );
}

/// A day whose `compare` keeps the day it is compared against.
const KEEPING_COMPARE: &str = r#"
use system.ops

class Day implements Steppable
    public var n int
    var kept Day?
    fn init(n int)
        self.n = n
        self.kept = None
    fn drop(self)
        println(f"closed {self.n}")
    public fn compare(other Self) int
        let diff = self.n - other.n
        self.kept = Some(other)
        return diff
    public fn successor() Self
        return Day(self.n + 1)
"#;

/// The loop compares its variable against the end on every pass, so a
/// `compare` keeping the end takes a value the loop reads again: refused,
/// naming the method.
#[test]
fn a_compare_keeping_the_end_refuses_the_loop() {
    let program = format!(
        "{KEEPING_COMPARE}\nfn walk(a Day, b Day)\n    for d in a..b\n        println(f\"day {{d.n}}\")\n"
    );
    let diagnostic = assert_refused_at(&program, "MER_OWN_003", "for d in a..b");
    assert!(
        diagnostic.message.contains("Day.compare"),
        "the refusal names the keeping method: {diagnostic:#?}"
    );
}

/// A day whose `steppable` keeps its receiver.
const KEEPING_STEPPABLE: &str = r#"
use system.ops

class Day implements Steppable
    public var n int
    var kept Day?
    fn init(n int)
        self.n = n
        self.kept = None
    fn drop(self)
        println(f"closed {self.n}")
    public fn compare(other Self) int
        return self.n - other.n
    public fn successor() Self
        return Day(self.n + 1)
    public fn steppable() bool
        let me = Holder(self)
        return me.day.n > 0

class Holder
    public var day Day
    fn init(day Day)
        self.day = day
"#;

/// The loop asks `steppable()` of each bound before the first pass and
/// reads both again after, so a `steppable` keeping its receiver is refused
/// at the loop, naming the method.
#[test]
fn a_steppable_keeping_its_receiver_refuses_the_loop() {
    let program = format!(
        "{KEEPING_STEPPABLE}\nfn main()\n    let x = Day(1)\n    let y = Day(3)\n    for d in x..y\n        println(f\"day {{d.n}}\")\n"
    );
    let diagnostic = assert_refused_at(&program, "MER_OWN_003", "for d in x..y");
    assert!(
        diagnostic.message.contains("Day.steppable"),
        "the refusal names the keeping method: {diagnostic:#?}"
    );
}

/// A value without a drop hook is held by a reference of the keeper's own,
/// so a `compare` keeping the end is accepted and the loop runs.
#[test]
fn a_compare_keeping_a_value_without_a_hook_runs() {
    assert_runs_with_output(
        r#"
use system.ops

class Day implements Steppable
    public var n int
    var kept Day?
    fn init(n int)
        self.n = n
        self.kept = None
    public fn compare(other Self) int
        let diff = self.n - other.n
        self.kept = Some(other)
        return diff
    public fn successor() Self
        return Day(self.n + 1)

fn main()
    let x = Day(1)
    let y = Day(3)
    for d in x..y
        println(f"day {d.n}")
    println(f"after {x.n} {y.n}")
"#,
        "day 1\nday 2\nafter 1 3",
    );
}
