// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

mod aggregate;
mod folded;
mod tables;
mod writes;

use crate::integration::utils::{assert_compiler_error, assert_runs_many, assert_runs_with_output};

#[test]
fn const_declaration() {
    assert_runs_many(&[
        "const x = 10",
        "const y int = 20",
        "const s String = \"hello\"",
        "const b bool = true",
    ]);
}

#[test]
fn const_print_value() {
    assert_runs_with_output(
        r#"

const x = 42
print(f"{x}")
"#,
        "42",
    );
}

#[test]
fn const_in_expression() {
    assert_runs_with_output(
        r#"

const x = 10
print(f"{x + 5}")
"#,
        "15",
    );
}

#[test]
fn const_multiple_declarations() {
    assert_runs_with_output(
        r#"

const x = 10
const y = 20
print(f"{x + y}")
"#,
        "30",
    );
}

#[test]
fn const_visible_in_function_declared_before_it() {
    // A module `const` used inside a function body that appears earlier in
    // source order than the declaration. Top-level bindings are hoisted, so
    // the forward reference resolves.
    assert_runs_with_output(
        r#"
fn get() int:
    return G

const G = 42

fn main():
    print(f"{get()}")
"#,
        "42",
    );
}

#[test]
fn const_reassignment_is_error() {
    assert_compiler_error(
        "
const x = 10
x = 20
",
        "Cannot assign to constant",
    );
}
mod modules;
mod order;
