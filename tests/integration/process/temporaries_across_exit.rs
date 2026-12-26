// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A resource a statement builds to read is a temporary of the calling frame,
//! released where the statement ends.
//!
//! An argument the callee only reads (`stop(Log(..))` with `stop` lending its
//! parameter), the receiver of a method that only reads it, and a value read
//! through (`Log(..).buf`) each hold what they build until the statement ends.
//! Live across a call that may end the process, such a temporary is refused
//! (MER_OWN_014), named as the temporary, with the repair that binds it and
//! releases it first. An argument the callee keeps is the callee's from the
//! call on: whether its hook runs before the exit is the callee's own body's
//! question, judged there and nowhere else.
//!
//! An operand an operator builds (`make() == checked(may_exit())`) is held
//! the same way, but only until the operator answers, and a value an f-string
//! formats only until it is formatted: neither is live across what the rest
//! of the statement calls.

use super::utils::*;
use crate::utils::{miri_check_json, miri_run};

const CODE: &str = "MER_OWN_014";

const LOG: &str = "use system.process

class Log
    var buf String
    fn drop(self)
        println(f\"flushed {self.buf}\")

fn may_exit() int
    if bad_input()
        exit(1)
    return 0

fn bad_input() bool
    return true
";

/// `LOG` followed by `rest`.
fn with_log(rest: &str) -> String {
    format!("{LOG}\n{rest}")
}

/// The MER_OWN_014 refusals of `code`, each as its debug rendering.
fn exit_refusals(code: &str) -> Vec<String> {
    (miri_check_json(code).diagnostics.into_iter())
        .filter(|d| d.code.as_deref() == Some(CODE))
        .map(|d| format!("{d:#?}"))
        .collect()
}

/// Asserts `code` is refused once, at the line holding `marker`, the
/// refusal saying each of `fragments`.
fn assert_refused_once_naming(code: &str, marker: &str, fragments: &[&str]) {
    let diagnostic = format!("{:#?}", assert_refused_at(code, CODE, marker));
    for fragment in fragments {
        assert!(
            diagnostic.contains(fragment),
            "expected '{fragment}' in:\n{diagnostic}"
        );
    }
    let found = exit_refusals(code);
    assert_eq!(found.len(), 1, "one refusal of:\n{code}\n{found:#?}");
}

/// Asserts `code` is accepted and, run, ends with `exit(1)` after printing
/// `expected`.
fn assert_exits_failing_after(code: &str, expected: &str) {
    assert_eq!(
        exit_refusals(code),
        Vec::<String>::new(),
        "accepted:\n{code}"
    );
    let result = miri_run(code);
    assert!(!result.success, "exit(1) fails:\n{}", result.output());
    assert!(
        result.output().contains(expected),
        "expected '{expected}' in:\n{}",
        result.output()
    );
}

const TEMPORARY: &str = "the temporary value this statement builds";
const BIND_IT: &str = "bind the value to a name and release it with `drop()` before the call";

#[test]
fn test_an_argument_built_for_a_lending_callee_that_exits_is_refused() {
    let code = with_log(
        "fn stop(x Log)
    println(x.buf)
    exit(1)

fn main()
    stop(Log(buf: \"pending\"))",
    );
    assert_refused_once_naming(
        &code,
        "stop(Log(",
        &[TEMPORARY, "'Log'", "`stop`", "exit", BIND_IT],
    );
}

#[test]
fn test_an_argument_built_for_a_generic_lending_callee_that_exits_is_refused() {
    let code = with_log(
        "fn keep<T>(x T)
    println(\"kept\")
    exit(1)

fn main()
    keep(Log(buf: \"pending\"))",
    );
    assert_refused_once_naming(&code, "keep(Log(", &[TEMPORARY, "`keep", BIND_IT]);
}

#[test]
fn test_an_argument_built_for_a_named_parameter_is_refused() {
    let code = with_log(
        "fn stop(code int, x Log)
    println(x.buf)
    exit(code)

fn main()
    stop(code: 1, x: Log(buf: \"pending\"))",
    );
    assert_refused_once_naming(&code, "stop(code: 1", &[TEMPORARY, BIND_IT]);
}

#[test]
fn test_a_receiver_built_for_a_lending_method_that_exits_is_refused() {
    let code = "use system.process

class Log
    var buf String
    fn drop(self)
        println(f\"flushed {self.buf}\")
    fn finish(self)
        println(self.buf)
        exit(1)

fn main()
    Log(buf: \"pending\").finish()";
    assert_refused_once_naming(code, ").finish()", &[TEMPORARY, "finish", BIND_IT]);
}

#[test]
fn test_a_value_read_through_lives_to_the_end_of_the_statement() {
    let code = with_log(
        "fn show(s String, n int)
    println(f\"{s} {n}\")

fn main()
    show(Log(buf: \"pending\").buf, may_exit())",
    );
    assert_refused_once_naming(
        &code,
        "show(Log(",
        &[
            TEMPORARY,
            "`may_exit`",
            "released where the statement ends",
            BIND_IT,
        ],
    );
}

#[test]
fn test_an_argument_a_callee_keeps_is_live_until_the_call_takes_it() {
    let code = with_log(
        "fn take(x Log, n int)
    let held = x
    println(f\"{held.buf} {n}\")

fn main()
    take(Log(buf: \"pending\"), may_exit())",
    );
    assert_refused_once_naming(&code, "take(Log(", &[TEMPORARY, "`may_exit`"]);
}

#[test]
fn test_an_argument_a_callee_keeps_and_releases_before_exiting_runs_its_hook() {
    let code = with_log(
        "fn sink(x Log)
    let held = x
    println(held.buf)

fn stop(x Log)
    sink(x)
    exit(1)

fn main()
    stop(Log(buf: \"pending\"))",
    );
    assert_exits_failing_after(&code, "pending\nflushed pending");
}

#[test]
fn test_an_argument_a_callee_keeps_across_its_own_exit_is_refused_in_the_callee_only() {
    let code = with_log(
        "class Box
    var l Log

fn stop(x Log)
    let b = Box(l: x)
    println(b.l.buf)
    exit(3)

fn main()
    stop(Log(buf: \"pending\"))",
    );
    assert_refused_once_naming(&code, "exit(3)", &["'b'"]);
}

#[test]
fn test_an_argument_built_for_a_call_that_returns_is_released_before_the_next_statement() {
    let code = with_log(
        "fn show(x Log)
    println(x.buf)

fn main()
    show(Log(buf: \"pending\"))
    exit(1)",
    );
    assert_exits_failing_after(&code, "pending\nflushed pending");
}

#[test]
fn test_an_argument_built_after_the_call_that_may_exit_is_accepted() {
    let code = with_log(
        "fn show(n int, x Log)
    println(f\"{x.buf} {n}\")

fn main()
    show(may_exit(), Log(buf: \"pending\"))",
    );
    assert_eq!(exit_refusals(&code), Vec::<String>::new());
}

#[test]
fn test_a_value_an_if_condition_reads_through_lives_to_the_end_of_the_if() {
    let code = with_log(
        "fn make() Log
    return Log(buf: \"x\")

fn main()
    if make().buf == \"x\"
        exit(3)
    println(\"no\")",
    );
    assert_refused_once_naming(&code, "exit(3)", &[TEMPORARY]);
}

#[test]
fn test_a_value_a_loop_condition_reads_through_is_released_before_the_body() {
    let code = with_log(
        "fn make() Log
    return Log(buf: \"x\")

fn main()
    var n = 0
    while make().buf.length() > n
        n = n + 1
        exit(1)",
    );
    assert_exits_failing_after(&code, "flushed x");
}

const COMPARED: &str = "use system.process

class Log
    var buf String
    fn equals(self, other Log) bool: return self.buf == other.buf
    fn drop(self)
        println(f\"flushed {self.buf}\")

fn make(buf String) Log
    return Log(buf: buf)

fn checked(n int) Log
    return Log(buf: f\"{n}\")

fn may_exit() int
    if bad_input()
        exit(1)
    return 0

fn bad_input() bool
    return true
";

/// `COMPARED` followed by `rest`.
fn with_compared(rest: &str) -> String {
    format!("{COMPARED}\n{rest}")
}

#[test]
fn test_an_operand_built_before_its_sibling_exits_is_refused() {
    let code = with_compared(
        "fn main()
    let same = make(\"a\") == checked(may_exit())
    println(f\"{same}\")",
    );
    assert_refused_once_naming(
        &code,
        "let same = make(",
        &[TEMPORARY, "'Log'", "`may_exit`", BIND_IT],
    );
}

#[test]
fn test_an_operand_an_if_condition_builds_before_its_sibling_exits_is_refused() {
    let code = with_compared(
        "fn main()
    if make(\"a\") == checked(may_exit())
        println(\"same\")",
    );
    assert_refused_once_naming(&code, "if make(", &[TEMPORARY, "`may_exit`", BIND_IT]);
}

#[test]
fn test_operands_an_operator_method_that_exits_reads_are_refused() {
    let code = "use system.process

class Log implements Addable
    var buf String
    fn concat(self, other Log) Log
        if self.buf == other.buf
            exit(1)
        return Log(buf: self.buf + other.buf)
    fn drop(self)
        println(f\"flushed {self.buf}\")

fn main()
    let joined = Log(buf: \"a\") + Log(buf: \"a\")
    println(joined.buf)";
    let diagnostic = format!("{:#?}", assert_refused_at(code, CODE, "let joined = Log("));
    for fragment in [TEMPORARY, "`Log.concat`", BIND_IT] {
        assert!(
            diagnostic.contains(fragment),
            "expected '{fragment}' in:\n{diagnostic}"
        );
    }
    let found = exit_refusals(code);
    assert_eq!(found.len(), 2, "one refusal per operand:\n{found:#?}");
}

#[test]
fn test_operands_are_released_when_the_operator_answers() {
    let code = with_compared(
        "fn main()
    if make(\"a\") == make(\"b\") or may_exit() == 0
        println(\"same\")",
    );
    assert_exits_failing_after(&code, "flushed a\nflushed b");
}

#[test]
fn test_an_operand_that_builds_no_resource_is_accepted() {
    let code = with_compared(
        "fn main()
    let same = 1 == may_exit()
    println(f\"{same}\")",
    );
    assert_eq!(exit_refusals(&code), Vec::<String>::new());
}

#[test]
fn test_operands_an_operator_method_keeps_are_its_own_from_the_call() {
    let code = "use system.process

class Log implements Addable
    var buf String
    fn concat(self, other Log) Log
        let a = self
        let b = other
        a.drop()
        b.drop()
        exit(1)
        return Log(buf: \"never\")
    fn drop(self)
        println(f\"flushed {self.buf}\")

fn main()
    let joined = Log(buf: \"a\") + Log(buf: \"b\")
    println(joined.buf)";
    assert_exits_failing_after(code, "flushed a\nflushed b");
}

#[test]
fn test_a_resource_an_fstring_formats_is_released_before_the_next_element() {
    let code = "use system.process

enum Gate
    Open
    Shut
    fn drop(self)
        println(\"gate released\")

fn make() Gate
    return Gate.Open

fn may_exit() int
    if bad_input()
        exit(1)
    return 0

fn bad_input() bool
    return true

fn main()
    println(f\"{make()} {may_exit()}\")";
    assert_exits_failing_after(code, "gate released");
}
