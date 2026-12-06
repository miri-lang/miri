// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A lambda written without a return type returns what its body's last
//! expression gives it, unless that expression is an assignment.

use super::super::utils::*;

#[test]
fn an_unannotated_lambda_returns_its_last_expression() {
    assert_runs_with_output(
        r#"
fn main()
    let x = 3
    let f = fn()
        x + 1
    println(f"{f()}")
"#,
        "4",
    );
}

#[test]
fn an_unannotated_lambda_ending_in_an_assignment_returns_nothing() {
    assert_runs_with_output(
        r#"
class Counter
    public var n int
    fn init()
        self.n = 0

fn main()
    var c = Counter()
    let set = fn()
        c.n = 5
    set()
    println(f"{c.n}")
"#,
        "5",
    );
}

#[test]
fn an_unannotated_lambda_returning_a_managed_value_releases_it() {
    assert_heap_guard_output(
        r#"
fn main()
    let s = "a" + "b"
    let f = fn()
        s + "x"
    println(f())
"#,
        "abx",
    );
}

/// A closure writes a field of an object it captured, through the capture,
/// whether the store is its last statement or not.
#[test]
fn a_closure_writes_through_a_captured_object() {
    assert_heap_guard_output(
        r#"
class Inner
    public var name String
    fn init()
        self.name = "a" + ""

class Holder
    public var n int
    public var label String
    public var inner Inner
    fn init()
        self.n = 0
        self.label = "x" + ""
        self.inner = Inner()

fn stored(b int) int
    var h = Holder()
    let f = fn()
        h.n = b
    f()
    return h.n

fn main()
    var t = Holder()
    let g = fn()
        t.label = "y" + "z"
        t.inner.name = "q" + "r"
        println("set")
    g()
    println(f"{stored(7)} {t.label} {t.inner.name}")
"#,
        "set\n7 yz qr",
    );
}

/// A lambda written without a return type, passed where a function returning
/// nothing is declared, runs its body and discards the value it ends on, as an
/// expression statement does.
#[test]
fn an_unannotated_lambda_passed_where_nothing_is_returned_discards_its_value() {
    assert_runs_with_output(
        r#"
fn noisy(n int) int
    println(f"ran {n}")
    n * 2

fn run(f fn())
    f()

fn main()
    run(fn(): noisy(21))
    println("done")
"#,
        "ran 21\ndone",
    );
}

#[test]
fn an_unannotated_lambda_stored_where_nothing_is_returned_discards_its_value() {
    assert_runs_with_output(
        r#"
fn noisy(n int) int
    println(f"ran {n}")
    n * 2

fn main()
    let f fn() = fn(): noisy(4)
    f()
    f()
"#,
        "ran 4\nran 4",
    );
}

#[test]
fn a_discarded_managed_value_is_released() {
    assert_heap_guard_output(
        r#"
fn label(n int) String
    f"item {n}" + "!"

fn run(f fn())
    f()

fn main()
    run(fn(): label(3))
    println("done")
"#,
        "done",
    );
}

#[test]
fn a_discarded_resource_runs_its_drop_hook_once() {
    assert_runs_with_output(
        r#"
class Res
    public var n int
    fn init(n int)
        self.n = n
    fn drop(self)
        println(f"drop {self.n}")

fn run(f fn())
    f()
    println("ran")

fn main()
    run(fn(): Res(7))
    println("done")
"#,
        "drop 7\nran\ndone",
    );
}

/// A return type the author wrote is kept: a `fn() int` is refused where a
/// `fn()` is declared, since its caller would read a result nobody wrote.
#[test]
fn a_lambda_with_a_written_return_type_is_refused_where_nothing_is_returned() {
    assert_compiler_error(
        r#"
fn run(f fn())
    f()

fn main()
    run(fn() int: 5)
"#,
        "expected Function(), got Function() -> int",
    );
}

/// A function value already bound has the type it was inferred at; only the
/// lambda written in the slot takes the slot's result.
#[test]
fn a_bound_function_value_returning_a_value_is_refused_where_nothing_is_returned() {
    assert_compiler_error(
        r#"
fn run(f fn())
    f()

fn main()
    let g = fn(): 5
    run(g)
"#,
        "expected Function(), got Function() -> int",
    );
}

/// The help reads the result the lambda's body gives it, not only the one
/// written: an unannotated lambda whose result is an `i32` where an `int` is
/// declared is rewritten with the declared result.
#[test]
fn an_unannotated_lambda_at_other_widths_is_rewritten_with_its_inferred_result() {
    assert_compiler_error(
        r#"
fn apply(f fn(x int) int) int
    f(1)

fn main()
    println(f"{apply(fn(x i32): x)}")
"#,
        "write the function as `fn(x int) int`",
    );
}

/// A value whose type must be used is refused when a lambda's body discards
/// it, exactly as it is when a statement does.
#[test]
fn a_discarded_must_use_value_is_refused_in_a_lambda_returning_nothing() {
    assert_compiler_error(
        r#"
use system.result

fn check(n int) Result<int, String>
    if n < 0
        return Result.Err("negative")
    return Result.Ok(n)

fn run(f fn())
    f()

fn main()
    run(fn(): check(1))
"#,
        "Unused value of type 'Result': this value must be used",
    );
}

#[test]
fn an_unannotated_lambda_stored_where_an_optional_function_returning_nothing_is_declared() {
    assert_runs_with_output(
        r#"
fn noisy(n int) int
    println(f"ran {n}")
    n

fn main()
    let g fn()? = fn(): noisy(2)
    if let Some(f) = g
        f()
"#,
        "ran 2",
    );
}
