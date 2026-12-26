// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A closure captures every name its body reads from the scope that creates
//! it, a read inside a closure nested in its body included: the nested closure
//! is built from the outer closure's environment, so the outer one must hold
//! what the nested one reads. The rule for the outer closure is the one for a
//! capture it reads itself, at every depth: kept, it takes each resource over
//! where it is created, and its hook runs when the closure is released; lent
//! to a call, it borrows them and the caller keeps them.

use super::super::utils::*;

const LOG: &str = r#"
class Log
    public var buf String
    fn init(buf String)
        self.buf = buf
    fn drop(self)
        println(f"flushed {self.buf}")

fn run(g fn())
    g()
"#;

fn with_log(program: &str) -> String {
    format!("{LOG}\n{program}")
}

/// Asserts `program` is refused at `log.drop()` because the closure bound to
/// `f` took `log` over.
fn assert_taken_by_the_closure(program: &str) {
    let refusal = assert_refused_at(&with_log(program), "MER_OWN_003", "log.drop()");
    assert!(
        (refusal.message).contains("'log' was consumed by 'a closure that captures it'"),
        "{refusal:#?}"
    );
}

/// A kept closure whose nested closure reads a resource takes it over, as
/// one reading it in its own body does: dropping it afterwards is refused.
#[test]
fn a_resource_a_nested_closure_reads_is_taken_by_the_kept_closure_around_it() {
    assert_taken_by_the_closure(
        r#"
fn main()
    let log = Log("pending")
    let f = fn(): run(fn(): println(log.buf))
    run(f)
    log.drop()
"#,
    );
}

/// The same rule two closures deep.
#[test]
fn a_resource_read_two_closures_deep_is_taken_by_the_kept_closure_around_them() {
    assert_taken_by_the_closure(
        r#"
fn main()
    let log = Log("pending")
    let f = fn(): run(fn(): run(fn(): println(log.buf)))
    run(f)
    log.drop()
"#,
    );
}

/// The nested closure reads the outer closure's own capture, so the outer
/// closure holds the resource: its hook runs once, when the closure is
/// released at the end of its block.
#[test]
fn a_resource_a_nested_closure_reads_is_released_with_the_kept_closure() {
    assert_heap_guard_output(
        &with_log(
            r#"
fn main()
    let log = Log("pending")
    if true
        let f = fn(): run(fn(): println(log.buf))
        run(f)
    println("after")
"#,
        ),
        "pending\nflushed pending\nafter",
    );
}

/// A closure lent to a call borrows what a closure nested in it reads: the
/// caller still owns the resource and releases it at its own scope end.
#[test]
fn a_resource_a_nested_closure_reads_stays_the_callers_when_the_outer_closure_is_lent() {
    assert_heap_guard_output(
        &with_log(
            r#"
fn main()
    let log = Log("pending")
    run(fn(): run(fn(): println(log.buf)))
    println(f"still {log.buf}")
"#,
        ),
        "pending\nstill pending\nflushed pending",
    );
}

/// A local of the outer closure's body read by the nested closure is no
/// capture of the outer closure, though it shadows a name the outer closure
/// captures before it: the caller's value of that name is only read, and
/// stays usable after the closure is created.
#[test]
fn a_local_shadowing_a_capture_read_by_a_nested_closure_is_not_taken_from_the_caller() {
    assert_heap_guard_output(
        &with_log(
            r#"
fn main()
    let log = "outer"
    let f = fn()
        println(log)
        let log = Log("inner")
        run(fn(): println(log.buf))
    run(f)
    println(f"still {log}")
"#,
        ),
        "outer\ninner\nflushed inner\nstill outer",
    );
}

const HOLD: &str = r#"
fn look<T>(x T)
    println("looked")

fn hold<T>(x T)
    let f = fn(): run(fn(): look(x))
    run(f)
    look(x)
"#;

/// A value of a type parameter a nested closure reads is taken over by the
/// kept closure around it at the copy where the value is a resource, as one
/// the kept closure reads itself: a later use is refused there, naming the
/// copy.
#[test]
fn a_value_of_a_type_parameter_a_nested_closure_reads_is_taken_at_a_hooked_copy() {
    let program = with_log(&format!("{HOLD}\nfn main()\n    hold(Log(\"pending\"))\n"));
    let refusal = assert_refused_at(&program, "MER_OWN_003", "    look(x)");
    let note = "the body is compiled at `Log`, where the value is a resource";
    assert!((refusal.message).contains(note), "{refusal:#?}");
}

/// The same function runs at `int`, where the value is no resource.
#[test]
fn a_value_of_a_type_parameter_a_nested_closure_reads_runs_at_int() {
    assert_heap_guard_output(
        &with_log(&format!("{HOLD}\nfn main()\n    hold(5)\n")),
        "looked\nlooked",
    );
}
