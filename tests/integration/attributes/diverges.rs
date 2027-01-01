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

/// A function a body declares `@diverges` is its own function: a top-level
/// function of its name still returns, so a path ending in a call to it
/// still needs its value.
#[test]
fn test_a_diverging_local_function_leaves_a_top_level_one_of_its_name_returning() {
    assert_compiler_error(
        "fn stop(_m String)
    println(\"returned\")

fn helper()
    @diverges
    fn stop(m String)
        panic(m)
    println(\"x\")

fn pick(flag bool) int
    if flag
        return 2
    stop(\"no\")

fn main()
    helper()
    println(f'{pick(false)}')",
        "Invalid return type: expected int, got void",
    );
}

/// A top-level `@diverges` function, followed by `program`.
fn beside_a_diverging_stop(program: &str) -> String {
    format!("@diverges\nfn stop(m String)\n    panic(m)\n\n{program}")
}

const NO_VALUE: &str = "Invalid return type: expected int, got void";

/// A binding holding a function value declares no function: whatever binds
/// it, a path ending in a call through it returns, so the path still needs
/// its value.
#[test]
fn test_a_path_ending_in_a_call_through_a_binding_named_like_a_diverging_function_needs_its_value()
{
    let bindings = [
        "fn pick(flag bool) int
    let stop = fn(m String): println(m)
    if flag
        return 2
    stop(\"no\")",
        "fn pick(flag bool) int
    var stop = fn(m String): println(m)
    if flag
        return 2
    stop(\"no\")",
        "fn pick(flag bool) int
    let (stop, _n) = (fn(m String): println(m), 1)
    if flag
        return 2
    stop(\"no\")",
        "fn pick(flag bool, stop fn(m String)) int
    if flag
        return 2
    stop(\"no\")",
        "fn pick(given (fn(m String))?) int
    if let Some(stop) = given
        stop(\"no\")
    else
        return 3",
    ];
    for pick in bindings {
        assert_compiler_error(
            &beside_a_diverging_stop(&format!("{pick}\n\nfn main()\n    println(\"x\")")),
            NO_VALUE,
        );
    }
}

/// The same inside a lambda, for its own parameter and for a binding it
/// captures.
#[test]
fn test_a_lambda_path_ending_in_a_call_through_a_shadowing_binding_needs_its_value() {
    for main in [
        "    let pick = fn(flag bool, stop fn(m String)) int
        if flag
            return 2
        stop(\"no\")
    println(f\"{pick(true, fn(m String): println(m))}\")",
        "    let stop = fn(m String): println(m)
    let pick = fn(flag bool) int
        if flag
            return 2
        stop(\"no\")
    println(f\"{pick(true)}\")",
    ] {
        assert_compiler_error(
            &beside_a_diverging_stop(&format!("fn main()\n{main}")),
            NO_VALUE,
        );
    }
}

/// A branch, an arm or a default calling through a shadowing binding supplies
/// the nothing it returns, where a diverging call would need to supply none.
#[test]
fn test_a_branch_calling_through_a_shadowing_binding_supplies_no_value() {
    for main in [
        "    let given int? = None
    let stop = fn(m String): println(m)
    let x int = given ?? stop(\"no\")
    println(f\"{x}\")",
        "    for stop in [fn(m String): println(m)]
        let x int = if false: 1 else: stop(\"no\")
        println(f\"{x}\")",
        "    let given (fn(m String))? = Some(fn(m String): println(m))
    let x int = match given
        Some(stop): stop(\"no\")
        None: 3
    println(f\"{x}\")",
    ] {
        assert_compiler_error(
            &beside_a_diverging_stop(&format!("fn main()\n{main}")),
            "this expression produces no value: its type is `void`",
        );
    }
}

/// A constructor path ending in a call through a shadowing binding returns,
/// so it leaves the fields it did not set unset.
#[test]
fn test_a_constructor_path_ending_in_a_call_through_a_shadowing_binding_sets_every_field() {
    assert_compiler_error(
        &beside_a_diverging_stop(
            "class Box
    var n int
    fn init(flag bool, stop fn(m String))
        if flag
            self.n = 1
        else
            stop(\"no\")

fn main()
    let b = Box(true, fn(m String): println(m))
    println(f\"{b.n}\")",
        ),
        "'n'",
    );
}

/// What follows a call through a shadowing binding runs.
#[test]
fn test_code_after_a_call_through_a_shadowing_binding_runs() {
    assert_runs_with_output(
        &beside_a_diverging_stop(
            "fn pick(stop fn(m String)) int
    stop(\"no\")
    return 7

fn last(stop fn(m String) int) int
    stop(\"no\")

fn main()
    println(f\"{pick(fn(m String): println(m))}\")
    println(f\"{last(fn(m String) int: m.length())}\")
    let stop = fn(m String): println(m)
    stop(\"end\")",
        ),
        "no\n7\n2\nend",
    );
}

/// Shadowing the name in one body leaves the function diverging in every
/// other, and where the shadow is out of scope.
#[test]
fn test_a_call_of_the_diverging_function_outside_the_shadow_still_diverges() {
    assert_runs_with_output(
        &beside_a_diverging_stop(
            "fn pick(flag bool) int
    if flag
        let stop = fn(m String): println(m)
        stop(\"local\")
        return 2
    stop(\"no\")

fn main()
    println(f\"{pick(true)}\")",
        ),
        "local\n2",
    );
}

/// An imported diverging function, under its own name or an alias, is
/// shadowed as one of the same file is, and diverges where it is not.
#[test]
fn test_a_binding_shadows_an_imported_diverging_function() {
    let lib = "@diverges\npublic fn stop(m String)\n    panic(m)\n";
    for (import, name) in [("stop", "stop"), ("stop as halt", "halt")] {
        let pick = |parameter: &str| {
            format!(
                "use local.lib.{{{import}}}

fn pick(flag bool{parameter}) int
    if flag
        return 2
    {name}(\"no\")

fn main()
    println(\"x\")
"
            )
        };
        let shadowed = pick(&format!(", {name} fn(m String)"));
        let report = check_project_report(&[("main.mi", &shadowed), ("lib.mi", lib)]);
        assert!(report.contains(NO_VALUE), "{name}: {report}");
        check_project(&[("main.mi", &pick("")), ("lib.mi", lib)]);
    }
}
