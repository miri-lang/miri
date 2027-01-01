// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A variant built without every type argument of its enum — `Result.Err(e)`,
//! `None`, a payload-free `Maybe.Nothing` — handed to a generic call beside a
//! value whose type is known. The call's parameter is bound from the known
//! value, whichever side it is written on, and the open variant is built at
//! that type. The variant's unbound argument is a slot of its own, never the
//! parameter of the same name that the callee or the calling body declares.

use super::utils::*;

const SAME: &str = r#"
use system.io

fn same<T>(a T, b T) bool
    a == b
"#;

fn with_same(main: &str) -> String {
    format!("{SAME}\n{main}")
}

#[test]
fn an_error_variant_after_a_known_result_takes_its_type() {
    assert_runs_with_output(
        &with_same(
            r#"
fn main()
    let r Result<int, String> = Result.Err("x" + "")
    println(f"{same(r, Result.Err('x'))} {same(r, Result.Err('y'))}")
"#,
        ),
        "true false",
    );
}

#[test]
fn an_error_variant_before_a_known_result_takes_its_type() {
    assert_runs_with_output(
        &with_same(
            r#"
fn main()
    let r Result<int, String> = Result.Ok(4)
    println(f"{same(Result.Err('x'), r)} {same(Result.Ok(4), r)}")
"#,
        ),
        "false true",
    );
}

#[test]
fn an_absent_optional_on_either_side_takes_the_known_optional() {
    assert_runs_with_output(
        &with_same(
            r#"
fn main()
    let o i64? = Some(7)
    let n i64? = None
    println(f"{same(o, None)} {same(None, o)} {same(None, n)}")
"#,
        ),
        "false false true",
    );
}

#[test]
fn a_payload_free_variant_on_either_side_takes_the_known_enum() {
    assert_runs_with_output(
        &with_same(
            r#"
enum Maybe<T>
    Nothing
    Just(T)

fn main()
    let m Maybe<int> = Maybe.Just(1)
    let n Maybe<int> = Maybe.Nothing
    println(f"{same(m, Maybe.Nothing)} {same(Maybe.Nothing, m)} {same(Maybe.Nothing, n)}")
"#,
        ),
        "false false true",
    );
}

#[test]
fn assert_eq_compares_a_result_with_a_written_error() {
    assert_runs_with_output(
        r#"
use system.io
use system.testing.{assert_eq}

fn parse(text String) Result<int, String>
    Result.Err(f"bad {text}")

fn main()
    assert_eq(parse("x"), Result.Err("bad x"))
    println("compared")
"#,
        "compared",
    );
}

#[test]
fn an_error_variant_inside_a_generic_body_is_not_its_parameter() {
    assert_runs_with_output(
        r#"
use system.io

fn check<T>(x T) bool
    let e Result<int, String> = Result.Err("x")
    e == Result.Err("x")

fn main()
    println(f"{check(1)} {check('s')}")
"#,
        "true true",
    );
}

#[test]
fn an_error_variant_whose_payload_disagrees_is_refused() {
    assert_compiler_error(
        &with_same(
            r#"
fn main()
    let r Result<int, String> = Result.Ok(1)
    let equal = same(r, Result.Err(2))
    println(f"{equal}")
"#,
        ),
        "expected Result<int, String>, got Result<int, int>",
    );
}
