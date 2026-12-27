// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use super::utils::*;

#[test]
fn test_result_ok_match() {
    assert_runs_with_output(
        r#"
use system.result

fn divide(a int, b int) Result<int, String>
    if b == 0
        return Result.Err("division by zero")
    return Result.Ok(a / b)

fn main()
    match divide(10, 2)
        Result.Ok(value): println(f"{value}")
        Result.Err(msg): println("Error: " + msg)
"#,
        "5",
    );
}

#[test]
fn test_result_err_match() {
    assert_runs_with_output(
        r#"
use system.result

fn divide(a int, b int) Result<int, String>
    if b == 0
        return Result.Err("division by zero")
    return Result.Ok(a / b)

fn main()
    match divide(10, 0)
        Result.Ok(value): println(f"{value}")
        Result.Err(msg): println("Error: " + msg)
"#,
        "Error: division by zero",
    );
}

#[test]
fn test_result_ok_construction() {
    assert_runs_with_output(
        r#"
use system.result

fn main()
    let r Result<int, String> = Result.Ok(42)
    match r
        Result.Ok(v): println(f"{v}")
        Result.Err(e): println(e)
"#,
        "42",
    );
}

#[test]
fn test_result_err_construction() {
    assert_runs_with_output(
        r#"
use system.result

fn main()
    let r Result<int, String> = Result.Err("something went wrong")
    match r
        Result.Ok(v): println(f"{v}")
        Result.Err(e): println(e)
"#,
        "something went wrong",
    );
}

#[test]
fn test_result_returned_from_function() {
    assert_runs_with_output(
        r#"
use system.result

fn parse_positive(n int) Result<int, String>
    if n < 0
        return Result.Err("negative number")
    return Result.Ok(n * 2)

fn main()
    match parse_positive(5)
        Result.Ok(v): println(f"ok:{v}")
        Result.Err(e): println(f"err:{e}")
    match parse_positive(-3)
        Result.Ok(v): println(f"ok:{v}")
        Result.Err(e): println(f"err:{e}")
"#,
        "ok:10\nerr:negative number",
    );
}

/// Nothing gives `Result.Ok(5)` an error type, so its error arm never runs.
/// What that arm builds out of its binding, a tuple, an array or one nested in
/// another, compiles as the binding does.
#[test]
fn test_an_error_arm_nothing_gives_a_type_builds_from_its_binding() {
    assert_runs_with_output(
        r#"
use system.io

fn main()
    let r = Result.Ok(5)
    match r
        Result.Ok(v): println(f"ok:{v}")
        Result.Err(e)
            let _pair = (e, 1)
            let _nested = ((e, 1), 2)
            let _one = [e]
            let _grid = [[e]]
            println("err")
"#,
        "ok:5",
    );
}

/// A set literal built from the binding of an error arm nothing gives a type
/// to holds that binding, so it is spelled at the name the binding carries.
#[test]
fn test_an_error_arm_nothing_gives_a_type_builds_a_set_from_its_binding() {
    assert_runs_with_output(
        r#"
use system.io

fn main()
    let r = Result.Ok(5)
    match r
        Result.Ok(v): println(f"ok:{v}")
        Result.Err(e)
            let s = {e}
            println(f"err:{s.length()}")
"#,
        "ok:5",
    );
}

/// A map literal keyed by the binding of an error arm nothing gives a type to
/// holds that binding as a key.
#[test]
fn test_an_error_arm_nothing_gives_a_type_builds_a_map_from_its_binding() {
    assert_runs_with_output(
        r#"
use system.io

fn main()
    let r = Result.Ok(5)
    match r
        Result.Ok(v): println(f"ok:{v}")
        Result.Err(e)
            let m = {e: 1}
            println(f"err:{m.length()}")
"#,
        "ok:5",
    );
}

/// A set of lists, the inner list built from the binding of an error arm
/// nothing gives a type to.
#[test]
fn test_an_error_arm_nothing_gives_a_type_builds_a_set_of_lists_from_its_binding() {
    assert_runs_with_output(
        r#"
use system.io

fn main()
    let r = Result.Ok(5)
    match r
        Result.Ok(v): println(f"ok:{v}")
        Result.Err(e)
            let s = {[e]}
            println(f"err:{s.length()}")
"#,
        "ok:5",
    );
}

/// An optional built from the binding of an error arm nothing gives a type
/// to.
#[test]
fn test_an_error_arm_nothing_gives_a_type_builds_an_optional_from_its_binding() {
    assert_runs_with_output(
        r#"
use system.io

fn main()
    let r = Result.Ok(5)
    match r
        Result.Ok(v): println(f"ok:{v}")
        Result.Err(e)
            let o = Some(e)
            match o
                Some(_): println("err:some")
                None: println("err:none")
"#,
        "ok:5",
    );
}

/// A generic struct built from the binding of an error arm nothing gives a
/// type to holds it in the field its parameter types.
#[test]
fn test_an_error_arm_nothing_gives_a_type_builds_a_generic_struct_from_its_binding() {
    assert_runs_with_output(
        r#"
use system.io

struct Pair<T>
    a T
    b int

fn main()
    let r = Result.Ok(5)
    match r
        Result.Ok(v): println(f"ok:{v}")
        Result.Err(e)
            let p = Pair(a: e, b: 1)
            println(f"err:{p.b}")
"#,
        "ok:5",
    );
}

/// The struct's other field holds a string moved into it in the arm that
/// never runs; the path that runs still owns and releases the string.
#[test]
fn test_an_error_arm_nothing_gives_a_type_builds_a_generic_struct_beside_a_string() {
    assert_heap_guard_output(
        r#"
use system.io

struct Tagged<T>
    a T
    label String

fn main()
    let label = "la" + "bel"
    let r = Result.Ok(5)
    match r
        Result.Ok(v): println(f"ok:{v} {label}")
        Result.Err(e)
            let t = Tagged(a: e, label: label)
            println(f"err:{t.label}")
"#,
        "ok:5 label",
    );
}

/// The struct's other field holds a class with a drop hook, moved into it in
/// the arm that never runs; the path that runs drops it once.
#[test]
fn test_an_error_arm_nothing_gives_a_type_builds_a_generic_struct_beside_a_hooked_class() {
    assert_heap_guard_output(
        r#"
use system.io

class Hook
    var id int
    fn drop(self)
        println(f"drop {self.id}")

struct Held<T>
    a T
    hook Hook

fn main()
    let hook = Hook(id: 7)
    let r = Result.Ok(5)
    match r
        Result.Ok(v): println(f"ok:{v} {hook.id}")
        Result.Err(e)
            let h = Held(a: e, hook: hook)
            println(f"err:{h.hook.id}")
"#,
        "ok:5 7\ndrop 7",
    );
}
