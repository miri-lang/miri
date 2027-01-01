// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A value a function hands back with `return` is walked for what it keeps
//! as the same value ending the body is: a call keeping an argument, an
//! operator whose method keeps an operand, a call through a function value,
//! a statement of a match arm the value is, and a loop stepping through a
//! range inside it. Each test writes the function both ways, and the caller
//! sees the same keep from either: the argument is consumed, a later use is
//! refused, and its hook runs where its new owner ends.

use super::super::utils::*;

const HOLDER: &str = r#"
use system.collections.list

class Shown
    var n int
    fn drop(self)
        println(f"drop {self.n}")

class Holder
    var kept List<Shown>
    fn init()
        self.kept = List<Shown>()

fn keep(h out Holder, x Shown) int
    h.kept.push(x)
    return h.kept.length()
"#;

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
"#;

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
"#;

/// `program` after `prelude`, written twice: once with each `{kw}` spelled
/// `return `, once with it dropped, so the value is the body's tail.
fn returned_and_tail(prelude: &str, program: &str) -> [String; 2] {
    ["return ", ""].map(|kw| format!("{prelude}\n{}", program.replace("{kw}", kw)))
}

/// Both spellings of `program` refuse the later use of `consumed` with
/// MER_OWN_003, naming `keeper` as the call consuming it.
fn assert_both_refuse(prelude: &str, program: &str, consumed: &str, keeper: &str) {
    for source in returned_and_tail(prelude, program) {
        assert_compiler_error(&source, "MER_OWN_003");
        let message = format!("'{consumed}' was consumed by '{keeper}' and cannot be used again");
        assert_compiler_error(&source, &message);
    }
}

/// Both spellings of `program` run clean under the heap guard and print
/// `expected`.
fn assert_both_print(prelude: &str, program: &str, expected: &str) {
    for source in returned_and_tail(prelude, program) {
        assert_heap_guard_output(&source, expected);
    }
}

#[test]
fn an_argument_a_returned_call_keeps_is_consumed_as_a_tail_calls_is() {
    assert_both_refuse(
        HOLDER,
        r#"
fn via(h out Holder, x Shown) int
    {kw}keep(out h, x)

fn main()
    var h = Holder()
    let x = Shown(n: 1)
    println(f"{via(out h, x)}")
    println(f"{x.n}")
"#,
        "x",
        "via",
    );
}

#[test]
fn a_branch_a_returned_call_keeps_consumes_both_bindings_as_a_tail_calls_does() {
    assert_both_refuse(
        HOLDER,
        r#"
fn via(h out Holder, x Shown, y Shown, c bool) int
    {kw}keep(out h, x if c else y)

fn main()
    var h = Holder()
    let x = Shown(n: 1)
    let y = Shown(n: 2)
    println(f"{via(out h, x, y, true)}")
    println(f"{x.n}")
"#,
        "x",
        "via",
    );
}

/// The binding a returned call keeps through a branch is the callee's: the
/// one the branch does not hand over is released inside the callee, as the
/// tail call releases it.
#[test]
fn a_branch_a_returned_call_keeps_is_released_where_a_tail_calls_is() {
    assert_both_print(
        HOLDER,
        r#"
fn via(h out Holder, x Shown, y Shown, c bool) int
    {kw}keep(out h, x if c else y)

fn main()
    var h = Holder()
    if true
        let x = Shown(n: 1)
        let y = Shown(n: 2)
        println(f"{via(out h, x, y, true)}")
        println("called")
    println("after")
"#,
        "drop 2\n1\ncalled\nafter\ndrop 1",
    );
}

#[test]
fn a_keeping_call_nested_in_a_returned_call_consumes_its_argument_as_in_a_tail() {
    assert_both_refuse(
        HOLDER,
        r#"
fn wrap(n int) int
    return n + 1

fn via(h out Holder, x Shown) int
    {kw}wrap(keep(out h, x))

fn main()
    var h = Holder()
    let x = Shown(n: 1)
    println(f"{via(out h, x)}")
    println(f"{x.n}")
"#,
        "x",
        "via",
    );
}

#[test]
fn an_argument_a_returned_call_through_a_function_value_takes_is_consumed_as_in_a_tail() {
    assert_both_refuse(
        HOLDER,
        r#"
fn via(h out Holder, x Shown) int
    let f = keep
    {kw}f(out h, x)

fn main()
    var h = Holder()
    let x = Shown(n: 1)
    println(f"{via(out h, x)}")
    println(f"{x.n}")
"#,
        "x",
        "via",
    );
}

#[test]
fn an_operand_a_returned_operator_keeps_is_consumed_as_a_tail_operators_is() {
    assert_both_refuse(
        CONN,
        r#"
fn add(a Conn, b Conn) Conn
    {kw}a + b

fn main()
    let a = Conn(1, None)
    let b = Conn(2, None)
    let s = add(a, b)
    println(f"{s.id}")
    println(f"{b.id}")
"#,
        "b",
        "add",
    );
}

#[test]
fn a_branch_operand_a_returned_operator_keeps_is_consumed_as_a_tail_operators_is() {
    assert_both_refuse(
        CONN,
        r#"
fn add(a Conn, b Conn, d Conn, c bool) Conn
    {kw}a + (b if c else d)

fn main()
    let a = Conn(1, None)
    let b = Conn(2, None)
    let d = Conn(3, None)
    let s = add(a, b, d, true)
    println(f"{s.id}")
    println(f"{b.id}")
"#,
        "b",
        "add",
    );
}

/// A statement of a match arm the returned value is runs before the value
/// is made, and a call it makes keeps what it keeps.
#[test]
fn a_keeping_call_in_a_returned_match_arms_statement_consumes_its_argument() {
    assert_both_refuse(
        HOLDER,
        r#"
fn via(h out Holder, x Shown, c bool) int
    {kw}match c
        true
            let n = keep(out h, x)
            n + 1
        false: 0

fn main()
    var h = Holder()
    let x = Shown(n: 1)
    println(f"{via(out h, x, true)}")
    println(f"{x.n}")
"#,
        "x",
        "via",
    );
}

#[test]
fn a_keeping_method_a_returned_match_arm_calls_consumes_its_argument() {
    assert_both_refuse(
        HOLDER,
        r#"
fn via(h out Holder, x Shown, c bool) int
    {kw}match c
        true
            h.kept.push(x)
            1
        false: 0

fn main()
    var h = Holder()
    let x = Shown(n: 1)
    println(f"{via(out h, x, true)}")
    println(f"{x.n}")
"#,
        "x",
        "via",
    );
}

const STEPPING_WALK: &str = r#"
fn walk(a Day, last int, c bool) int
    {kw}match c
        true
            for d in a..Day(last, None)
                println(f"day {d.n}")
            1
        false: 0
"#;

#[test]
fn a_start_a_returned_match_arms_stepped_range_keeps_is_consumed() {
    let program = format!(
        "{STEPPING_WALK}\nfn main()\n    let x = Day(1, None)\n    \
         println(f\"{{walk(x, 3, true)}}\")\n    println(f\"{{x.n}}\")\n"
    );
    assert_both_refuse(DAYS, &program, "x", "walk");
}

/// The start a stepped range keeps is released with the last day the loop
/// holds, as the loop ends, whichever way the function hands its value back.
#[test]
fn a_start_a_returned_match_arms_stepped_range_keeps_is_released_with_the_loop() {
    let program = format!(
        "{STEPPING_WALK}\nfn main()\n    let x = Day(1, None)\n    if true\n        \
         println(f\"{{walk(x, 3, true)}}\")\n        println(\"called\")\n    \
         println(\"after\")\n"
    );
    assert_both_print(
        DAYS,
        &program,
        "day 1\nday 2\nclosed 3\nclosed 2\nclosed 1\nclosed 3\n1\ncalled\nafter",
    );
}
