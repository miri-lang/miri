// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! `@diverges`: a `runtime` declaration states how its entry point ends the
//! process, `@diverges("exit")` or `@diverges("trap")`; a Miri function is
//! marked bare, its kind coming from its body.

use super::utils::*;

#[test]
fn test_a_runtime_declaration_states_how_it_diverges() {
    assert_runs_with_output(
        "@reads(\"message\")
@diverges(\"trap\")
runtime \"core\" fn miri_rt_panic(message String)

fn main()
    println(\"ok\")",
        "ok",
    );
}

#[test]
fn test_a_bare_diverges_on_a_runtime_declaration_is_refused() {
    assert_compiler_error(
        "@diverges
runtime \"core\" fn miri_rt_exit(code int)

fn main()
    println(\"ok\")",
        "Attribute @diverges requires a string literal argument",
    );
}

#[test]
fn test_an_unknown_divergence_kind_is_refused() {
    assert_compiler_error(
        "@diverges(\"crash\")
runtime \"core\" fn miri_rt_exit(code int)

fn main()
    println(\"ok\")",
        "`@diverges` takes \"exit\" or \"trap\"",
    );
}

#[test]
fn test_a_kind_on_a_miri_function_is_refused() {
    assert_compiler_error(
        "@diverges(\"exit\")
fn stop()
    panic(\"stop\")

fn main()
    stop()",
        "Attribute @diverges does not take an argument",
    );
}
