// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use super::utils::*;

#[test]
fn test_assert_panics_when_closure_panics() {
    assert_runs_with_output(
        r#"
use system.testing

fn main()
    assert_panics(fn(): panic("boom"))
    println("ok")
"#,
        "ok",
    );
}

#[test]
fn test_assert_panics_with_expected_substring_pass() {
    assert_runs_with_output(
        r#"
use system.testing

fn main()
    assert_panics(fn(): panic("division by zero"), "division")
    println("ok")
"#,
        "ok",
    );
}

#[test]
fn test_assert_panics_when_closure_does_not_panic() {
    assert_runtime_error(
        r#"
use system.testing

fn main()
    assert_panics(fn(): print(""))
"#,
        "closure did not panic",
    );
}

#[test]
fn test_assert_panics_expected_substring_mismatch() {
    assert_runtime_error(
        r#"
use system.testing

fn main()
    assert_panics(fn(): panic("real reason"), "different message")
"#,
        "expected panic containing",
    );
}

#[test]
fn test_assert_panics_with_capturing_closure() {
    // The closure captures `reason` from the enclosing scope. Verifies the
    // closure layout / env-pointer plumbing survives the forked child the
    // closure runs in.
    assert_runs_with_output(
        r#"
use system.testing

fn main()
    let reason = "capture-path failed"
    assert_panics(fn(): panic(reason), "capture-path")
    println("ok")
"#,
        "ok",
    );
}

#[test]
fn test_assert_panics_inside_user_function() {
    // Verifies a closure can be run in a process of its own from a function
    // other than main.
    assert_runs_with_output(
        r#"
use system.testing

fn check_boom()
    assert_panics(fn(): panic("inside"))

fn main()
    check_boom()
    println("ok")
"#,
        "ok",
    );
}

#[test]
fn test_assert_panics_releases_a_formatted_message() {
    assert_heap_guard_output(
        r#"
use system.testing

fn stop(n int)
    panic(f"bad {n}")

fn main()
    assert_panics(fn(): stop(1), "bad 1")
    println("ok")
"#,
        "ok",
    );
}

#[test]
fn test_assert_panics_releases_a_concatenated_message() {
    assert_heap_guard_output(
        r#"
use system.testing

fn stop(reason String)
    panic("bad: " + reason)

fn main()
    assert_panics(fn(): stop("range"), "bad: range")
    println("ok")
"#,
        "ok",
    );
}

#[test]
fn test_assert_panics_releases_a_message_passed_as_a_parameter() {
    assert_heap_guard_output(
        r#"
use system.testing

fn stop(message String)
    panic(message)

fn main()
    let built = f"range {3} out of {2}"
    assert_panics(fn(): stop(built), "range 3")
    println(built)
"#,
        "range 3 out of 2",
    );
}

#[test]
fn test_assert_panics_releases_what_the_panicking_frames_held() {
    assert_heap_guard_output(
        r#"
use system.testing

fn stop(n int)
    let xs = [n, n + 1, n + 2]
    let label = f"{n}"
    if xs.length() == 3 and label.length() == 1
        panic(f"stopped at {xs[2]}")

fn main()
    assert_panics(fn(): stop(1), "stopped at 3")
    println("ok")
"#,
        "ok",
    );
}

#[test]
fn test_assert_panics_keeps_the_closures_output_in_order() {
    assert_heap_guard_output(
        r#"
use system.testing

fn main()
    println("first")
    assert_panics(fn() 
        println("inside")
        panic("boom")
    )
    println("last")
"#,
        "first\ninside\nlast",
    );
}

#[test]
fn test_assert_panics_nested_in_the_closure_of_another() {
    assert_heap_guard_output(
        r#"
use system.testing

fn main()
    assert_panics(fn()
        assert_panics(fn(): panic(f"inner {1}"), "inner 1")
        panic(f"outer {2}")
    , "outer 2")
    println("ok")
"#,
        "ok",
    );
}

#[test]
fn test_assert_panics_lets_another_fault_in_the_closure_end_the_program() {
    assert_runtime_error(
        r#"
use system.testing

fn divide(a int, b int) int
    return a / b

fn main()
    assert_panics(fn()
        println(f"{divide(1, 0)}")
    )
    println("unreachable")
"#,
        "division by zero",
    );
}

#[test]
fn test_assert_panics_catches_a_refused_parameter_guard() {
    assert_heap_guard_output(
        r#"
use system.testing

fn pos(x int > 0)
    println(f"ran {x}")

fn zero() int
    0

fn main()
    assert_panics(fn(): pos(zero()), "x must be > 0")
    println("ok")
"#,
        "ok",
    );
}

#[test]
fn test_assert_panics_lets_a_failed_assertion_in_the_closure_end_the_program() {
    assert_runtime_error(
        r#"
use system.testing

fn main()
    assert_panics(fn()
        assert(1 == 2, "inner check")
    )
    println("unreachable")
"#,
        "inner check",
    );
}

/// The closure ends on a call that returns a value; `assert_panics` takes a
/// function returning nothing, so the value is discarded and the guard's
/// refusal is what the assertion sees.
#[test]
fn test_assert_panics_takes_a_closure_ending_on_a_call_that_returns_a_value() {
    assert_heap_guard_output(
        r#"
use system.testing

fn root(n int >= 0) int
    n

fn refuses(n int)
    assert_panics(fn(): root(n), "n must be >= 0")

fn main()
    refuses(-4)
    println("ok")
"#,
        "ok",
    );
}
