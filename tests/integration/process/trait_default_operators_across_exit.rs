// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! An operator on a trait default's `self` may end the process exactly when
//! the call it stands for does.
//!
//! In a default, `self + other` is `self.concat(other)`, and `w += other` on
//! `var w = self` is `w = w.concat(other)`: each reaches the `concat` of
//! every class inheriting the default. When one of those may end the
//! process, a resource live across the operator is refused (MER_OWN_014) at
//! the operator's line, naming the class's method, as the written call is;
//! and a call of the default from elsewhere may end the process through it.
//! When no class's `concat` may, the default runs and every hook runs.

use super::utils::*;
use crate::utils::{miri_check_json, miri_run};

const CODE: &str = "MER_OWN_014";

/// `Joining`'s default `joined` runs `BODY`; `Hard`'s `concat` ends the
/// process, `Soft`'s answers.
const JOINING: &str = r#"use system.ops
use system.process

class Log
    var buf String
    fn drop(self)
        println(f"flushed {self.buf}")

trait Joining extends Addable
    fn joined(other Self) Self
BODY

class Hard implements Joining
    public var n int
    fn init(n int)
        self.n = n
    public fn concat(other Self) Self
        exit(3)
        return Hard(self.n + other.n)

class Soft implements Joining
    public var n int
    fn init(n int)
        self.n = n
    public fn concat(other Self) Self
        return Soft(self.n + other.n)
"#;

/// The default holding `log` across `let r = {sum}`.
fn held_across(sum: &str) -> String {
    format!(
        "        let log = Log(buf: \"pending\")
        let r = {sum}
        println(log.buf)
        return r"
    )
}

/// The default holding `log` across `{step}` on `var w = self`.
fn held_across_compound(step: &str) -> String {
    format!(
        "        let log = Log(buf: \"pending\")
        var w = self
        {step}
        println(log.buf)
        return w"
    )
}

/// `JOINING` with `body` as the default's, followed by `main`.
fn joining(body: &str, main: &str) -> String {
    format!("{}\n{main}", JOINING.replace("BODY", body))
}

/// A `main` calling the default on values of each class.
const CALLS_EACH: &str = r#"fn main()
    println(f"{Soft(1).joined(Soft(2)).n}")
    println(f"{Hard(1).joined(Hard(2)).n}")
"#;

/// A `main` holding `log` across a call of the default on `Hard` values.
const HOLDS_ACROSS_THE_DEFAULT: &str = r#"fn main()
    let log = Log(buf: "main")
    let h = Hard(1).joined(Hard(2))
    println(f"{log.buf} {h.n}")
"#;

/// Asserts `operator_form` and `call_form` are both refused at the line
/// holding their marker, which is the same line, naming each of
/// `fragments`, and that the refusals say the same thing.
fn assert_refused_as_the_call(
    (operator_form, operator_marker): (&str, &str),
    (call_form, call_marker): (&str, &str),
    fragments: &[&str],
) {
    let by_operator = assert_refused_at(operator_form, CODE, operator_marker);
    let by_call = assert_refused_at(call_form, CODE, call_marker);
    let rendered = format!("{by_operator:#?}");
    for fragment in fragments {
        assert!(
            rendered.contains(fragment),
            "expected '{fragment}' in:\n{rendered}"
        );
    }
    assert_eq!(by_operator.line, by_call.line, "{rendered}\n{by_call:#?}");
    assert_eq!(by_operator.message, by_call.message);
    assert_eq!(by_operator.help, by_call.help);
}

#[test]
fn test_a_resource_held_across_an_operator_on_a_trait_default_self_is_refused_as_the_call_is() {
    assert_refused_as_the_call(
        (
            &joining(&held_across("self + other"), CALLS_EACH),
            "let r = self + other",
        ),
        (
            &joining(&held_across("self.concat(other)"), CALLS_EACH),
            "let r = self.concat(other)",
        ),
        &["'log'", "`Hard.concat`", "`exit`", "log.drop()"],
    );
}

#[test]
fn test_a_resource_held_across_a_compound_operator_on_a_copy_of_self_is_refused_as_the_call_is() {
    assert_refused_as_the_call(
        (
            &joining(&held_across_compound("w += other"), CALLS_EACH),
            "w += other",
        ),
        (
            &joining(&held_across_compound("w = w.concat(other)"), CALLS_EACH),
            "w = w.concat(other)",
        ),
        &["'log'", "`Hard.concat`", "`exit`", "log.drop()"],
    );
}

#[test]
fn test_a_call_of_a_trait_default_ending_the_process_through_an_operator_is_refused_as_through_the_call(
) {
    let marker = "let h = Hard(1).joined(Hard(2))";
    assert_refused_as_the_call(
        (
            &joining("        return self + other", HOLDS_ACROSS_THE_DEFAULT),
            marker,
        ),
        (
            &joining(
                "        return self.concat(other)",
                HOLDS_ACROSS_THE_DEFAULT,
            ),
            marker,
        ),
        &["'log'", "`Joining.joined`", "`Hard.concat`", "`exit`"],
    );
}

#[test]
fn test_an_operator_on_a_trait_default_self_at_classes_that_cannot_exit_runs() {
    let code = joining(&held_across("self + other"), CALLS_EACH).replace(
        "        exit(3)\n        return Hard",
        "        return Hard",
    );
    assert!(
        (miri_check_json(&code).diagnostics.iter()).all(|d| d.code.as_deref() != Some(CODE)),
        "no class's concat may end the process:\n{code}"
    );
    let result = miri_run(&code);
    assert!(result.success, "the program runs:\n{}", result.output());
    assert_eq!(
        result.stdout.trim(),
        "pending\nflushed pending\n3\npending\nflushed pending\n3",
        "{}",
        result.output()
    );
}
