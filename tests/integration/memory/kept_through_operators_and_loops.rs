// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A function keeps what the calls the compiler makes in its body keep. An
//! operator calls its method and a `for` loop calls the walked value's
//! `iterator()`, so a function whose `x + y` hands `y` to a `concat` keeping
//! it keeps `y`, and one walking a parameter with a loop whose `iterator()`
//! keeps the value keeps that parameter. The caller's binding is consumed at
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
