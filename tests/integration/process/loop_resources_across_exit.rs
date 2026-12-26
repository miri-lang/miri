// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A resource a loop body binds is released where its block ends, on every
//! way out of the body.
//!
//! `break` and `continue` leave the body's block, so a value it binds, and a
//! closure bound in it with the values it holds, is released at the jump and
//! is not live at a call after the loop that may end the process. A value
//! bound before the loop is still live there and is refused (MER_OWN_014), and
//! a jump out of an inner loop releases only what the inner body binds. A
//! call in a loop body is refused once for each value live across it, however
//! many passes the walk takes to see every value live there.

use super::utils::*;
use crate::utils::{miri_check, miri_check_json, miri_run, strip_ansi};

const CODE: &str = "MER_OWN_014";

const LOG: &str = "use system.process

class Log
    var buf String
    fn drop(self)
        println(f\"flushed {self.buf}\")

fn run(f fn())
    f()

fn bad_input() bool
    return true
";

/// `LOG` followed by `rest`.
fn with_log(rest: &str) -> String {
    format!("{LOG}\n{rest}")
}

/// Asserts `code` compiles and runs to `exit(1)`, printing exactly
/// `expected`: each hook ran once, before the process ended.
fn assert_exits_printing(code: &str, expected: &str) {
    let result = miri_run(code);
    assert!(
        !result.success,
        "exit(1) ends with a failure:\n{}",
        result.output()
    );
    assert_eq!(result.stdout, expected, "stderr:\n{}", result.stderr);
}

/// The MER_OWN_014 refusals of `code`, each as its debug rendering.
fn exit_refusals(code: &str) -> Vec<String> {
    (miri_check_json(code).diagnostics.into_iter())
        .filter(|d| d.code.as_deref() == Some(CODE))
        .map(|d| format!("{d:#?}"))
        .collect()
}

/// Asserts `code` is refused at the line holding `marker` exactly once for
/// each of `named`, in the JSON report and in the printed one, and that no
/// refusal of it names `absent`.
fn assert_refused_once_each(code: &str, marker: &str, named: &[&str], absent: &str) {
    assert_refused_at(code, CODE, marker);
    let found = exit_refusals(code);
    for name in named {
        let naming: Vec<&String> = found.iter().filter(|d| d.contains(name)).collect();
        assert_eq!(naming.len(), 1, "one refusal names {name}:\n{found:#?}");
    }
    assert_eq!(
        found.len(),
        named.len(),
        "one refusal per value:\n{found:#?}"
    );
    let naming_absent: Vec<&String> = found.iter().filter(|d| d.contains(absent)).collect();
    assert!(
        naming_absent.is_empty(),
        "no refusal names '{absent}':\n{naming_absent:#?}"
    );
    let printed = strip_ansi(&miri_check(code).output());
    let headers = printed.matches(&format!("error[{CODE}]")).count();
    assert_eq!(
        headers,
        named.len(),
        "one printed refusal per value:\n{printed}"
    );
}

#[test]
fn test_a_while_body_binding_released_at_break_is_not_live_at_exit() {
    let code = with_log(
        "fn main()
    var i = 0
    while i < 3
        let l2 = Log(buf: f\"{i}\")
        i += 1
        if i == 2
            break
    println(\"exiting\")
    exit(1)",
    );
    assert_exits_printing(&code, "flushed 0\nflushed 1\nexiting\n");
}

#[test]
fn test_a_while_body_binding_released_at_continue_is_not_live_at_exit() {
    let code = with_log(
        "fn main()
    var i = 0
    while i < 3
        let l2 = Log(buf: f\"{i}\")
        i += 1
        if i == 2
            continue
        println(l2.buf)
    println(\"exiting\")
    exit(1)",
    );
    assert_exits_printing(&code, "0\nflushed 0\nflushed 1\n2\nflushed 2\nexiting\n");
}

#[test]
fn test_a_for_body_binding_released_at_break_is_not_live_at_exit() {
    let code = with_log(
        "fn main()
    for n in 0..4
        let l2 = Log(buf: f\"{n}\")
        if n == 1
            break
    println(\"exiting\")
    exit(1)",
    );
    assert_exits_printing(&code, "flushed 0\nflushed 1\nexiting\n");
}

#[test]
fn test_a_for_body_binding_released_at_continue_is_not_live_at_exit() {
    let code = with_log(
        "fn main()
    for n in 0..3
        let l2 = Log(buf: f\"{n}\")
        if n == 1
            continue
        println(l2.buf)
    println(\"exiting\")
    exit(1)",
    );
    assert_exits_printing(&code, "0\nflushed 0\nflushed 1\n2\nflushed 2\nexiting\n");
}

#[test]
fn test_breaking_nested_loops_releases_each_body_binding_before_exit() {
    let code = with_log(
        "fn main()
    var i = 0
    while i < 2
        let outer = Log(buf: f\"outer {i}\")
        i += 1
        for n in 0..2
            let inner = Log(buf: f\"inner {n}\")
            if n == 0
                break
        if i == 1
            break
    println(\"exiting\")
    exit(1)",
    );
    assert_exits_printing(&code, "flushed inner 0\nflushed outer 0\nexiting\n");
}

#[test]
fn test_an_inner_break_keeps_the_outer_body_binding_live_at_exit() {
    let code = with_log(
        "fn main()
    var i = 0
    while i < 2
        let outer = Log(buf: f\"outer {i}\")
        i += 1
        for n in 0..2
            let inner = Log(buf: f\"inner {n}\")
            if n == 0
                break
        if bad_input()
            exit(1)",
    );
    assert_refused_once_each(&code, "exit(1)", &["'outer'"], "'inner'");
}

#[test]
fn test_a_closure_bound_in_a_loop_body_is_released_at_break_before_exit() {
    let code = with_log(
        "fn main()
    var i = 0
    while i < 3
        let log = Log(buf: f\"{i}\")
        let f = fn(): println(log.buf)
        run(f)
        i += 1
        if i == 2
            break
    println(\"exiting\")
    exit(1)",
    );
    assert_exits_printing(&code, "0\nflushed 0\n1\nflushed 1\nexiting\n");
}

#[test]
fn test_a_binding_declared_before_the_loop_is_live_at_exit_after_break() {
    let code = with_log(
        "fn main()
    let log = Log(buf: \"pending\")
    var i = 0
    while i < 3
        let l2 = Log(buf: f\"{i}\")
        i += 1
        if i == 2
            break
    exit(1)",
    );
    assert_refused_once_each(&code, "exit(1)", &["'log'"], "'l2'");
}

#[test]
fn test_an_exit_in_an_inner_loop_body_refuses_each_live_value_once() {
    let code = with_log(
        "fn main()
    let log = Log(buf: \"pending\")
    var i = 0
    while i < 2
        let outer = Log(buf: f\"outer {i}\")
        i += 1
        for n in 0..2
            let inner = Log(buf: f\"inner {n}\")
            if bad_input()
                exit(1)",
    );
    let named = ["'log'", "'outer'", "'inner'"];
    assert_refused_once_each(&code, "exit(1)", &named, "'l2'");
}

#[test]
fn test_an_exit_in_a_for_body_refuses_each_live_value_once() {
    let code = with_log(
        "fn main()
    let log = Log(buf: \"pending\")
    for n in 0..3
        let l2 = Log(buf: f\"{n}\")
        if bad_input()
            exit(1)",
    );
    assert_refused_once_each(&code, "exit(1)", &["'log'", "'l2'"], "'outer'");
}

#[test]
fn test_a_closure_created_in_a_loop_body_is_refused_once_for_its_own_exit() {
    let code = with_log(
        "fn main()
    var i = 0
    while i < 2
        i += 1
        let fail = fn()
            let held = Log(buf: \"held\")
            println(held.buf)
            if bad_input()
                exit(1)
        run(fail)",
    );
    assert_refused_once_each(&code, "exit(1)", &["'held'"], "'log'");
}

#[test]
fn test_a_generic_body_value_live_across_an_exit_in_a_loop_is_refused_once() {
    let code = with_log(
        "fn hold<T>(value T)
    let kept = value
    var i = 0
    while i < 2
        i += 1
        if bad_input()
            exit(1)

fn main()
    let log = Log(buf: \"pending\")
    hold(log)",
    );
    assert_refused_once_each(&code, "exit(1)", &["'kept'"], "'log'");
}
