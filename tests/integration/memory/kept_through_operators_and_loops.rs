// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A function keeps what the calls the compiler makes in its body keep. An
//! operator calls its method, a `for` loop calls the walked value's
//! `iterator()`, and a loop stepping through a range calls `successor()` on
//! the variable that starts as the range's start. So a function whose
//! `x + y` hands `y` to a `concat` keeping it keeps `y`, one walking a
//! parameter with a loop whose `iterator()` keeps the value keeps that
//! parameter, and one stepping from a parameter whose `successor()` keeps
//! its receiver keeps that parameter. The caller's binding is consumed at
//! the call, and its hook runs where the new owner ends. An operator or a
//! loop keeping nothing leaves the function lending its parameter.

use super::super::utils::*;

const CONN: &str = r#"
use system.ops

class Conn implements Addable
    public var id int
    var peer Conn?
    fn init(id int, peer Conn?)
        self.id = id
        self.peer = peer
    fn drop(self)
        println(f"closed {self.id}")
    public fn concat(other Conn) Conn
        return Conn(self.id + 10, Some(other))

fn join(x Conn, y Conn) Conn
    return x + y
"#;

fn with_conn(program: &str) -> String {
    format!("{CONN}\n{program}")
}

/// `join` hands `y` to the `concat` keeping it, so the call hands `b` to
/// `join`: `b` is released with the sum holding it, not where its binding
/// would have ended.
#[test]
fn an_operand_an_operator_keeps_is_released_with_the_functions_result() {
    assert_heap_guard_output(
        &with_conn(
            r#"
fn main()
    let a = Conn(1, None)
    let b = Conn(2, None)
    if true
        let _sum = join(a, b)
        println("built")
    println("after")
"#,
        ),
        "built\nclosed 11\nclosed 2\nafter\nclosed 1",
    );
}

#[test]
fn an_argument_a_function_keeps_through_an_operator_cannot_be_used_again() {
    assert_compiler_error(
        &with_conn(
            r#"
fn main()
    let a = Conn(1, None)
    let b = Conn(2, None)
    let _sum = join(a, b)
    println(f"{b.id}")
"#,
        ),
        "'b' was consumed by 'join' and cannot be used again",
    );
}

#[test]
fn an_argument_a_function_keeps_through_an_operator_is_reported_with_its_code() {
    assert_compiler_error(
        &with_conn(
            r#"
fn main()
    let a = Conn(1, None)
    let b = Conn(2, None)
    let _sum = join(a, b)
    println(f"{b.id}")
"#,
        ),
        "MER_OWN_003",
    );
}

/// The "consumed because" chain names the operator's method as the step
/// the function takes.
#[test]
fn an_argument_kept_through_an_operator_names_its_method_in_the_chain() {
    assert_compiler_error(
        &with_conn(
            r#"
fn main()
    let a = Conn(1, None)
    let b = Conn(2, None)
    let _sum = join(a, b)
    println(f"{b.id}")
"#,
        ),
        "join \u{2192} calls Conn.concat (passes its argument)",
    );
}

/// The operand `concat` only reads stays lent: `a` is still the caller's.
#[test]
fn an_operand_the_operator_only_reads_stays_the_callers() {
    assert_heap_guard_output(
        &with_conn(
            r#"
fn main()
    let a = Conn(1, None)
    let b = Conn(2, None)
    let _sum = join(a, b)
    println(f"{a.id}")
"#,
        ),
        "1\nclosed 11\nclosed 2\nclosed 1",
    );
}

/// An operator whose method keeps nothing leaves the function lending both
/// operands: the caller goes on using them, and each is released where its
/// binding ends.
#[test]
fn an_operand_a_non_keeping_operator_reads_stays_lent() {
    assert_heap_guard_output(
        r#"
use system.ops

class Num implements Addable
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"closed {self.id}")
    public fn concat(other Num) Num
        return Num(self.id + other.id)

fn sum(x Num, y Num) Num
    return x + y

fn main()
    let a = Num(1)
    let b = Num(2)
    if true
        let s = sum(a, b)
        println(f"sum {s.id}")
    println(f"{a.id} {b.id}")
"#,
        "sum 3\nclosed 3\n1 2\nclosed 2\nclosed 1",
    );
}

const BAG: &str = r#"
use system.ops

class Bag implements Iterable<int>
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"closed bag {self.id}")
    public fn iterator() Iterator<int>
        return BagIter(Some(self), 0)

class BagIter implements Iterator<int>
    var bag Bag?
    var n int
    fn init(bag Bag?, n int)
        self.bag = bag
        self.n = n
    public fn next() int?
        if self.n < 2
            self.n = self.n + 1
            return Some(self.n)
        return None

fn walk(bag Bag)
    for x in bag
        println(f"x {x}")
    println("walked")
"#;

fn with_bag(program: &str) -> String {
    format!("{BAG}\n{program}")
}

/// `walk` hands its parameter to the loop's `iterator()`, which keeps it,
/// so the call hands the bag to `walk`: it is released with the loop's
/// iterator, as the loop ends.
#[test]
fn an_iterable_a_loop_keeps_is_released_with_the_functions_iterator() {
    assert_heap_guard_output(
        &with_bag(
            r#"
fn main()
    let bag = Bag(1)
    walk(bag)
    println("after")
"#,
        ),
        "x 1\nx 2\nclosed bag 1\nwalked\nafter",
    );
}

#[test]
fn an_argument_a_function_keeps_through_a_loop_cannot_be_used_again() {
    assert_compiler_error(
        &with_bag(
            r#"
fn main()
    let bag = Bag(1)
    walk(bag)
    println(f"{bag.id}")
"#,
        ),
        "'bag' was consumed by 'walk' and cannot be used again",
    );
}

#[test]
fn an_argument_a_function_keeps_through_a_loop_is_reported_with_its_code() {
    assert_compiler_error(
        &with_bag(
            r#"
fn main()
    let bag = Bag(1)
    walk(bag)
    println(f"{bag.id}")
"#,
        ),
        "MER_OWN_003",
    );
}

/// The "consumed because" chain names the loop's `iterator()` as the step
/// the function takes.
#[test]
fn an_argument_kept_through_a_loop_names_its_iterator_in_the_chain() {
    assert_compiler_error(
        &with_bag(
            r#"
fn main()
    let bag = Bag(1)
    walk(bag)
    println(f"{bag.id}")
"#,
        ),
        "walk \u{2192} calls Bag.iterator (passes its argument)",
    );
}

/// A loop whose `iterator()` keeps nothing leaves the function lending the
/// value it walks.
#[test]
fn an_iterable_a_non_keeping_loop_walks_stays_lent() {
    assert_heap_guard_output(
        r#"
use system.ops

class Bag implements Iterable<int>
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"closed bag {self.id}")
    public fn iterator() Iterator<int>
        return Steps(0)

class Steps implements Iterator<int>
    var n int
    fn init(n int)
        self.n = n
    public fn next() int?
        if self.n < 2
            self.n = self.n + 1
            return Some(self.n)
        return None

fn walk(bag Bag)
    for x in bag
        println(f"x {x}")
    println("walked")

fn main()
    let bag = Bag(1)
    walk(bag)
    println(f"after {bag.id}")
"#,
        "x 1\nx 2\nwalked\nafter 1\nclosed bag 1",
    );
}

const DAYS: &str = r#"
use system.ops

class Day implements Steppable
    public var n int
    var prev Day?
    fn init(n int, prev Day?)
        self.n = n
        self.prev = prev
    fn drop(self)
        println(f"closed {self.n}")
    public fn compare(other Self) int
        return self.n - other.n
    public fn successor() Self
        return Day(self.n + 1, Some(self))

fn walk(a Day, b Day)
    for d in a..b
        println(f"day {d.n}")
    println("walked")
"#;

fn with_days(program: &str) -> String {
    format!("{DAYS}\n{program}")
}

/// `walk` starts its loop at its parameter, and the loop hands the value it
/// replaces to a `successor` that keeps it, so the call hands `x` to
/// `walk`: it is released with the last day the loop holds, as the loop
/// ends, not where its binding would have ended.
#[test]
fn a_start_a_stepped_range_keeps_is_released_with_the_functions_loop() {
    assert_heap_guard_output(
        &with_days(
            r#"
fn main()
    let x = Day(1, None)
    let y = Day(3, None)
    if true
        walk(x, y)
        println("called")
    println(f"after {y.n}")
"#,
        ),
        "day 1\nday 2\nclosed 3\nclosed 2\nclosed 1\nwalked\ncalled\nafter 3\nclosed 3",
    );
}

#[test]
fn an_argument_a_function_keeps_through_a_stepped_range_cannot_be_used_again() {
    assert_compiler_error(
        &with_days(
            r#"
fn main()
    let x = Day(1, None)
    let y = Day(3, None)
    walk(x, y)
    println(f"{x.n}")
"#,
        ),
        "'x' was consumed by 'walk' and cannot be used again",
    );
}

#[test]
fn an_argument_a_function_keeps_through_a_stepped_range_is_reported_with_its_code() {
    assert_compiler_error(
        &with_days(
            r#"
fn main()
    let x = Day(1, None)
    let y = Day(3, None)
    walk(x, y)
    println(f"{x.n}")
"#,
        ),
        "MER_OWN_003",
    );
}

/// The "consumed because" chain names the loop's `successor()` as the step
/// the function takes.
#[test]
fn an_argument_kept_through_a_stepped_range_names_its_successor_in_the_chain() {
    assert_compiler_error(
        &with_days(
            r#"
fn main()
    let x = Day(1, None)
    let y = Day(3, None)
    walk(x, y)
    println(f"{x.n}")
"#,
        ),
        "walk \u{2192} calls Day.successor (passes its argument)",
    );
}

/// The end is only compared against, never stepped from, so a function
/// stepping up to its parameter leaves it the caller's: lent for the loop,
/// and released where the caller's binding ends.
#[test]
fn the_end_of_a_stepped_range_stays_the_callers() {
    assert_heap_guard_output(
        &with_days(
            r#"
fn main()
    let x = Day(1, None)
    let y = Day(3, None)
    walk(x, y)
    println(f"after {y.n}")
"#,
        ),
        "day 1\nday 2\nclosed 3\nclosed 2\nclosed 1\nwalked\nafter 3\nclosed 3",
    );
}

/// A loop stepping from a binding of the body's own hands it to the
/// `successor` keeping it in the same way: the binding is consumed by the
/// loop, and a later use is refused.
#[test]
fn a_binding_a_stepped_range_starts_at_cannot_be_used_after_the_loop() {
    assert_compiler_error(
        &with_days(
            r#"
fn main()
    let x = Day(1, None)
    let y = Day(3, None)
    for d in x..y
        println(f"day {d.n}")
    println(f"{x.n}")
"#,
        ),
        "'x' was consumed by 'Day.successor' and cannot be used again",
    );
}

/// A binding the loop starts at and nothing uses afterwards is handed to the
/// loop, and released with the last day it holds.
#[test]
fn a_binding_a_stepped_range_starts_at_is_released_with_the_loop() {
    assert_heap_guard_output(
        &with_days(
            r#"
fn main()
    let x = Day(1, None)
    let y = Day(3, None)
    for d in x..y
        println(f"day {d.n}")
    println(f"after {y.n}")
"#,
        ),
        "day 1\nday 2\nclosed 3\nclosed 2\nclosed 1\nafter 3\nclosed 3",
    );
}

/// A `successor` that builds the next value without keeping its receiver
/// leaves the function lending the start: the caller goes on using it, and
/// it is released where the caller's binding ends.
#[test]
fn a_start_a_non_keeping_stepped_range_reads_stays_lent() {
    assert_heap_guard_output(
        r#"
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

fn walk(a Day, b Day)
    for d in a..b
        println(f"day {d.n}")

fn main()
    let x = Day(1)
    let y = Day(3)
    walk(x, y)
    println(f"after {x.n}")
"#,
        "day 1\nday 2\nclosed 2\nclosed 3\nafter 1\nclosed 3\nclosed 1",
    );
}
