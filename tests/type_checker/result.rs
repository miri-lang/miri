// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use super::utils::*;
use miri::ast::bounds::Bounds;
use miri::ast::factory::*;
use miri::ast::types::{open_argument_name, Type, TypeKind};

/// The type a binding initialized by `source` holds.
fn binding_type(source: &str, name: &str) -> Type {
    let result = type_checker_result(source);
    match result.type_checker.get_variable_type(name) {
        Some(ty) => ty.clone(),
        None => panic!("no type was recorded for `{name}`"),
    }
}

#[test]
fn a_bare_present_variant_leaves_the_error_side_open() {
    let source = "
use system.result
let r = Ok(10)
    ";
    let open = make_type(TypeKind::Generic(open_argument_name("E"), Bounds::none()));
    type_checker_vars_type_test(source, vec![("r", type_result(type_int(), open))]);
}

#[test]
fn a_bare_error_variant_leaves_the_present_side_open() {
    let source = "
use system.result
let r = Err(\"error\")
    ";
    let open = make_type(TypeKind::Generic(open_argument_name("T"), Bounds::none()));
    type_checker_vars_type_test(source, vec![("r", type_result(open, type_string()))]);
}

#[test]
fn a_bare_variant_infers_the_type_its_qualified_spelling_does() {
    for (bare, qualified) in [
        ("Ok(10)", "Result.Ok(10)"),
        ("Err(\"e\")", "Result.Err(\"e\")"),
    ] {
        let source = |value: &str| format!("use system.result\nlet r = {value}\n");
        assert_eq!(
            binding_type(&source(bare), "r"),
            binding_type(&source(qualified), "r"),
            "`{bare}` and `{qualified}` infer different types"
        );
    }
}

#[test]
fn test_result_ok_assignment() {
    let source = "
use system.result
let r result<int, String> = Ok(10)
    ";
    type_checker_vars_type_test(source, vec![("r", type_result(type_int(), type_string()))]);
}

#[test]
fn test_result_err_assignment() {
    let source = "
use system.result
let r result<int, String> = Err(\"fail\")
    ";
    type_checker_vars_type_test(source, vec![("r", type_result(type_int(), type_string()))]);
}

#[test]
fn test_result_ok_type_mismatch() {
    let source = "
use system.result
let r result<int, String> = Ok(\"wrong\")
    ";
    type_checker_error_test(source, "Type mismatch");
}

#[test]
fn test_result_err_type_mismatch() {
    let source = "
use system.result
let r result<int, String> = Err(10)
    ";
    type_checker_error_test(source, "Type mismatch");
}

#[test]
fn test_result_methods_is_ok() {
    let source = "
use system.result
let r = Ok(10)
r.is_ok()
    ";
    type_checker_expr_type_test(source, type_bool());
}

#[test]
fn test_result_methods_is_err() {
    let source = "
use system.result
let r = Err(\"error\")
r.is_err()
    ";
    type_checker_expr_type_test(source, type_bool());
}

#[test]
fn test_result_methods_unwrap_removed() {
    // unwrap() was removed from Result to satisfy the no-stdlib-panics rule.
    // Users must use `match` or `unwrap_or(...)` instead.
    let source = "
use system.result
let r = Ok(10)
r.unwrap()
    ";
    type_checker_error_test(source, "has no method");
}

#[test]
fn test_nested_result() {
    let source = "
use system.result
let r result<result<int, String>, bool> = Ok(Ok(10))
    ";
    type_checker_vars_type_test(
        source,
        vec![(
            "r",
            type_result(type_result(type_int(), type_string()), type_bool()),
        )],
    );
}

#[test]
fn test_nested_result_unwrap_or_extracts() {
    let source = "
use system.result
let r result<result<int, String>, bool> = Ok(Ok(10))
let inner = r.unwrap_or(Ok(0))
inner.unwrap_or(0)
    ";
    type_checker_expr_type_test(source, type_int());
}

#[test]
fn test_ok_argument_count() {
    let source = "
use system.result
let r = Ok(1, 2)
    ";
    type_checker_error_test(source, "Too many positional arguments");
}

#[test]
fn test_err_argument_count() {
    let source = "
use system.result
let r = Err()
    ";
    type_checker_error_test(source, "Missing argument for parameter 'error'");
}

#[test]
fn test_result_invalid_member() {
    let source = "
use system.result
let r = Ok(10)
r.foo
    ";
    type_checker_error_test(source, "has no method");
}

#[test]
fn test_result_match_bind() {
    let source = "
use system.result
let r = Ok(10)
let v = match r
    x: x.unwrap_or(0)
v
    ";
    type_checker_expr_type_test(source, type_int());
}

#[test]
fn test_result_match_shadow_ok_fails() {
    let source = "
use system.result
let r = Ok(10)
match r
    Ok: Ok.unwrap_or(0)
    ";
    // Ok resolves to the constructor function, which doesn't have unwrap_or()
    type_checker_error_test(source, "does not have members");
}

#[test]
fn test_result_custom_struct_error() {
    let source = "
use system.result
struct MyError
    code int
    message String

let e = MyError(code: 404, message: \"Not Found\")
let r result<int, MyError> = Err(e)
    ";
    type_checker_vars_type_test(
        source,
        vec![("r", type_result(type_int(), type_custom("MyError", None)))],
    );
}

#[test]
fn test_result_custom_struct_error_mismatch() {
    let source = "
use system.result
struct MyError
    code int

struct OtherError
    code int

let e = OtherError(code: 500)
let r result<int, MyError> = Err(e)
    ";
    type_checker_error_test(source, "Type mismatch");
}

#[test]
fn test_result_custom_error_return() {
    let source = "
use system.result
struct MyError
    msg String

fn fail() result<int, MyError>
    return Err(MyError(msg: \"fail\"))

let r = fail()
    ";
    type_checker_vars_type_test(
        source,
        vec![("r", type_result(type_int(), type_custom("MyError", None)))],
    );
}
