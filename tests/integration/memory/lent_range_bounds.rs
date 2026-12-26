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

/// `program` after the day whose `compare` keeps the day it is compared
/// against.
fn with_keeping_compare(program: &str) -> String {
    format!("{KEEPING_COMPARE}\n{program}")
}

/// Asserts `program` is refused at the loop `marker` names, the refusal
/// naming every part of `named`.
fn assert_loop_refused_naming(program: &str, marker: &str, named: &[&str]) {
    let diagnostic = assert_refused_at(program, "MER_OWN_003", marker);
    for part in named {
        assert!(
            diagnostic.message.contains(part),
            "the refusal names '{part}': {diagnostic:#?}"
        );
    }
}

/// A loop over a range value reads its bounds as `r.start..r.end` does, so
/// a `compare` keeping one is refused at the loop, naming the method.
#[test]
fn a_compare_keeping_a_bound_refuses_a_loop_over_a_range_value() {
    let program = with_keeping_compare(
        r#"
fn walk(r Range<Day>)
    for d in r
        println(f"day {d.n}")

fn main()
    walk(Day(1)..Day(3))
"#,
    );
    assert_loop_refused_naming(&program, "for d in r", &["Day.compare", "r.end"]);
}

/// A range a field holds lends its bounds the same way, and is refused the
/// same way.
#[test]
fn a_compare_keeping_a_bound_refuses_a_loop_over_a_range_field() {
    let program = with_keeping_compare(
        r#"
class Trip
    public var r Range<Day>
    fn init(r Range<Day>)
        self.r = r
    fn walk()
        for d in self.r
            println(f"day {d.n}")

fn main()
    let trip = Trip(Day(1)..Day(3))
    trip.walk()
"#,
    );
    assert_loop_refused_naming(&program, "for d in self.r", &["Day.compare", "self.r"]);
}

/// A range bound from a call, and an inclusive one, are range values like
/// any other: a keeping `compare` refuses the loop over each.
#[test]
fn a_compare_keeping_a_bound_refuses_a_loop_over_a_returned_or_inclusive_range() {
    let returned = with_keeping_compare(
        r#"
fn span() Range<Day>
    return Day(1)..Day(3)

fn main()
    let r = span()
    for d in r
        println(f"day {d.n}")
"#,
    );
    assert_loop_refused_naming(&returned, "for d in r", &["Day.compare"]);
    let inclusive = with_keeping_compare(
        r#"
fn main()
    let r = Day(1)..=Day(3)
    for d in r
        println(f"day {d.n}")
"#,
    );
    assert_loop_refused_naming(&inclusive, "for d in r", &["Day.compare"]);
}

/// A `steppable` keeping its receiver is refused over a range value too.
#[test]
fn a_steppable_keeping_its_receiver_refuses_a_loop_over_a_range_value() {
    let program = format!(
        "{KEEPING_STEPPABLE}\nfn walk(r Range<Day>)\n    for d in r\n        println(f\"day {{d.n}}\")\n"
    );
    assert_loop_refused_naming(&program, "for d in r", &["Day.steppable"]);
}

/// A generic body stepping between values of its type parameter is refused
/// at the copy whose `compare` keeps a bound, the refusal naming the method
/// and the copy.
#[test]
fn a_compare_keeping_a_bound_refuses_a_generic_loop_at_that_copy() {
    let program = with_keeping_compare(
        r#"
fn walk<T implements Steppable>(a T, b T)
    for d in a..b
        println("step")

fn main()
    walk(Day(1), Day(3))
"#,
    );
    assert_loop_refused_naming(&program, "for d in a..b", &["T.compare", "`Day`"]);
}

/// A generic body stepping through a range value of its type parameter is
/// refused at that copy the same way.
#[test]
fn a_compare_keeping_a_bound_refuses_a_generic_loop_over_a_range_value_at_that_copy() {
    let program = with_keeping_compare(
        r#"
fn walk<T implements Steppable>(r Range<T>)
    for d in r
        println("step")

fn main()
    walk(Day(1)..Day(3))
"#,
    );
    assert_loop_refused_naming(&program, "for d in r", &["T.compare", "`Day`"]);
}

/// A method of a generic class stepping through a range its field holds is
/// refused at the instantiation whose `compare` keeps a bound.
#[test]
fn a_compare_keeping_a_bound_refuses_a_generic_class_loop_over_its_range_field() {
    let program = with_keeping_compare(
        r#"
class Walker<T implements Steppable>
    var r Range<T>
    fn init(r Range<T>)
        self.r = r
    fn walk()
        for d in self.r
            println("step")

fn main()
    let w = Walker<Day>(Day(1)..Day(3))
    w.walk()
"#,
    );
    assert_loop_refused_naming(&program, "for d in self.r", &["T.compare", "`Day`"]);
}

/// A day without a drop hook whose `compare` keeps the day it is compared
/// against.
const KEEPING_COMPARE_WITHOUT_A_HOOK: &str = r#"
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
"#;

/// Without a hook a kept bound is held by a reference of the keeper's own,
/// so a loop over a range value and a generic copy at that type both run.
#[test]
fn a_compare_keeping_a_value_without_a_hook_runs_over_a_range_value_and_in_a_generic_body() {
    assert_runs_with_output(
        &format!(
            r#"{KEEPING_COMPARE_WITHOUT_A_HOOK}
fn walk(r Range<Day>)
    for d in r
        println(f"day {{d.n}}")

fn step<T implements Steppable>(a T, b T)
    for d in a..b
        println("step")

fn main()
    let r = Day(1)..Day(3)
    walk(r)
    step(Day(1), Day(3))
    println(f"after {{r.start.n}} {{r.end.n}}")
"#
        ),
        "day 1\nday 2\nstep\nstep\nafter 1 3",
    );
}

/// A day whose `compare` keeps the day it is compared against, and which
/// runs no hook of its own but holds a tag that does.
const KEEPING_COMPARE_HOLDING_A_HOOK: &str = r#"
use system.ops

class Tag
    public var n int
    fn init(n int)
        self.n = n
    fn drop(self)
        println(f"closed {self.n}")

class Day implements Steppable
    public var n int
    var tag Tag
    var kept Day?
    fn init(n int)
        self.n = n
        self.tag = Tag(n)
        self.kept = None
    public fn compare(other Self) int
        let diff = self.n - other.n
        self.kept = Some(other)
        return diff
    public fn successor() Self
        return Day(self.n + 1)
"#;

/// Releasing a day runs its tag's hook, so a day is a resource though it
/// declares no hook: the loop stepping between two days is refused, and so
/// is the generic loop at the copy binding its type parameter to `Day`.
#[test]
fn a_compare_keeping_a_bound_that_holds_a_hook_refuses_the_loop_concrete_and_generic() {
    let concrete = format!(
        "{KEEPING_COMPARE_HOLDING_A_HOOK}\nfn walk(a Day, b Day)\n    for d in a..b\n        println(f\"day {{d.n}}\")\n"
    );
    assert_loop_refused_naming(&concrete, "for d in a..b", &["Day.compare"]);
    let generic = format!(
        r#"{KEEPING_COMPARE_HOLDING_A_HOOK}
fn walk<T implements Steppable>(a T, b T)
    for d in a..b
        println("step")

fn main()
    walk(Day(1), Day(3))
"#
    );
    assert_loop_refused_naming(&generic, "for d in a..b", &["T.compare", "`Day`"]);
}
