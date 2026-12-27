// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! `int` is 64 bits on the host and 32 on a GPU, so a store of an `int`
//! value is accepted where the destination holds every value of 64 bits,
//! and a store into an `int` only from a type no wider than 32 bits. An
//! `i128` holds every `int`; `int` holds no `i128` or `u128`, and a `u128`
//! holds no negative `int`.

use super::super::utils::*;

fn store_program(source: &str, destination: &str) -> String {
    format!(
        "
fn take(v {destination}) {destination}
    return v

fn main()
    let a {source} = 5
    let b {destination} = a
    println(f\"{{b}} {{take(a)}}\")
"
    )
}

#[test]
fn an_int_is_stored_and_passed_where_an_i128_is_declared() {
    assert_runs_with_output(&store_program("int", "i128"), "5 5");
}

#[test]
fn a_128_bit_integer_is_refused_where_an_int_is_declared() {
    for wide in ["i128", "u128"] {
        assert_compiler_error(
            &store_program(wide, "int"),
            &format!("Type mismatch for variable 'b': expected int, got {wide}"),
        );
    }
}

#[test]
fn an_int_is_refused_where_a_u128_is_declared() {
    assert_compiler_error(
        &store_program("int", "u128"),
        "Type mismatch for variable 'b': expected u128, got int",
    );
}

#[test]
fn a_128_bit_integer_is_refused_as_an_int_argument() {
    for wide in ["i128", "u128"] {
        let program = format!(
            "
fn take(v int) int
    return v

fn main()
    let a {wide} = 5
    println(f\"{{take(a)}}\")
"
        );
        assert_compiler_error(
            &program,
            &format!("Type mismatch for argument 'v': expected int, got {wide}"),
        );
    }
}
