// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A lambda calling a function parameter it captures ends the process
//! exactly where the function the caller hands there does.
//!
//! A call through one of a body's own function-typed parameters makes the
//! body end the process where its caller's argument may. A lambda the body
//! creates and calls while it runs makes the same call when it reads the
//! parameter: directly, through a lambda around it, through a lambda the body
//! holds, or handing the parameter on to another function. So a call of such
//! a lambda is judged at the body's callers, by the argument each hands it
//! (MER_OWN_014 where it may end the process), never assumed to end it.

use super::utils::*;

const CODE: &str = "MER_OWN_014";

/// A `Log` whose hook prints, a `Conn`, a function that ends the process and
/// one that does not, and a body `m` calling, with a `Log` live, a lambda
/// `g` that `lambdas` binds; then `rest`.
fn with_capturing_lambda(lambdas: &str, rest: &str) -> String {
    format!(
        "use system.process

class Log
    var buf String
    fn drop(self)
        println(f\"flushed {{self.buf}}\")

class Conn
    var id int

fn fine(c Conn) bool
    return c.id > 0

fn stop(c Conn) bool
    exit(c.id)
    return false

fn lend(f fn(Conn) bool, c Conn) bool
    return f(c)

fn m(f fn(Conn) bool, c Conn)
    let log = Log(buf: \"in m\")
{lambdas}
    println(f\"{{g(c)}}\")
    println(log.buf)

{rest}"
    )
}

const HANDS_FINE: &str = "fn main()
    m(fine, Conn(id: 1))";

const HANDS_STOP: &str = "fn main()
    let log = Log(buf: \"pending\")
    m(stop, Conn(id: 1))
    println(log.buf)";

const RUNS_FINE: &str = "true\nin m\nflushed in m";

/// Asserts `code` is refused at the line holding `marker`, the refusal
/// saying each of `fragments`.
fn assert_refused_naming(code: &str, marker: &str, fragments: &[&str]) {
    let shown = format!("{:#?}", assert_refused_at(code, CODE, marker));
    for fragment in fragments {
        assert!(
            shown.contains(fragment),
            "expected '{fragment}' in:\n{shown}"
        );
    }
}

const CALLS_F: &str = "    let g = fn(x Conn) bool: f(x)";

#[test]
fn test_a_lambda_calling_a_captured_parameter_handed_a_function_that_does_not_exit_runs() {
    let code = with_capturing_lambda(CALLS_F, HANDS_FINE);
    assert_runs_with_output(&code, RUNS_FINE);
}

#[test]
fn test_a_lambda_calling_a_captured_parameter_handed_a_function_that_exits_is_refused() {
    let code = with_capturing_lambda(CALLS_F, HANDS_STOP);
    assert_refused_naming(&code, "m(stop", &["'log'", "m, handed stop", "exit"]);
}

/// A lambda created inside another reads the parameter of the body around
/// both.
const CALLS_F_TWO_LEVELS: &str = "    let g = fn(x Conn) bool
        let h = fn(y Conn) bool: f(y)
        return h(x)";

#[test]
fn test_a_parameter_captured_through_two_lambdas_handed_a_function_that_does_not_exit_runs() {
    let code = with_capturing_lambda(CALLS_F_TWO_LEVELS, HANDS_FINE);
    assert_runs_with_output(&code, RUNS_FINE);
}

#[test]
fn test_a_parameter_captured_through_two_lambdas_handed_a_function_that_exits_is_refused() {
    let code = with_capturing_lambda(CALLS_F_TWO_LEVELS, HANDS_STOP);
    assert_refused_naming(&code, "m(stop", &["'log'", "m, handed stop", "exit"]);
}

/// A lambda calling a lambda the body holds runs the held one, which reads
/// the body's own parameter even where the caller declares a parameter
/// spelled like it.
const CALLS_HELD_LAMBDA: &str = "    let h = fn(y Conn) bool: f(y)
    let k = fn(f fn(Conn) bool, x Conn) bool: h(x)
    let g = fn(x Conn) bool: k(stop, x)";

#[test]
fn test_a_lambda_calling_a_held_lambda_that_calls_a_captured_parameter_runs() {
    let code = with_capturing_lambda(CALLS_HELD_LAMBDA, HANDS_FINE);
    assert_runs_with_output(&code, RUNS_FINE);
}

#[test]
fn test_a_lambda_calling_a_held_lambda_that_calls_a_captured_parameter_is_refused() {
    let code = with_capturing_lambda(CALLS_HELD_LAMBDA, HANDS_STOP);
    assert_refused_naming(&code, "m(stop", &["'log'", "m, handed stop", "exit"]);
}

/// A lambda handing a captured parameter on to a function calling it.
const LENDS_F: &str = "    let g = fn(x Conn) bool: lend(f, x)";

#[test]
fn test_a_lambda_lending_a_captured_parameter_on_handed_a_function_that_does_not_exit_runs() {
    let code = with_capturing_lambda(LENDS_F, HANDS_FINE);
    assert_runs_with_output(&code, RUNS_FINE);
}

#[test]
fn test_a_lambda_lending_a_captured_parameter_on_handed_a_function_that_exits_is_refused() {
    let code = with_capturing_lambda(LENDS_F, HANDS_STOP);
    assert_refused_naming(&code, "m(stop", &["'log'", "m, handed stop", "exit"]);
}

/// A lambda handing a function a lambda it writes in place, which calls the
/// captured parameter.
const HANDS_ON_A_LAMBDA: &str = "    let g = fn(x Conn) bool: lend(fn(y Conn) bool: f(y), x)";

#[test]
fn test_a_lambda_handing_on_a_lambda_calling_a_captured_parameter_runs() {
    let code = with_capturing_lambda(HANDS_ON_A_LAMBDA, HANDS_FINE);
    assert_runs_with_output(&code, RUNS_FINE);
}

#[test]
fn test_a_lambda_handing_on_a_lambda_calling_a_captured_parameter_is_refused() {
    let code = with_capturing_lambda(HANDS_ON_A_LAMBDA, HANDS_STOP);
    assert_refused_naming(&code, "m(stop", &["'log'", "m, handed stop", "exit"]);
}

/// A lambda stored into a field may run once the body creating it has
/// returned, so a call through the field is assumed to end the process.
#[test]
fn test_a_field_holding_a_lambda_calling_a_captured_parameter_is_assumed_to_end_the_process() {
    let lambdas =
        "    let s = Holder(h: fn(x Conn) bool: f(x))\n    let g = fn(x Conn) bool: s.h(x)";
    let rest = format!("class Holder\n    var h fn(Conn) bool\n\n{HANDS_FINE}");
    let code = with_capturing_lambda(lambdas, &rest);
    assert_refused_naming(&code, "{g(c)}", &["'log'", "'f'", "held by the field 'h'"]);
}

/// A lambda capturing a local of the body, rather than a parameter, is
/// judged by what the local holds.
#[test]
fn test_a_lambda_calling_a_captured_local_function_that_exits_is_refused() {
    let lambdas = "    let q = stop\n    let g = fn(x Conn) bool: q(x)";
    let code = with_capturing_lambda(lambdas, HANDS_FINE);
    assert_refused_naming(&code, "{g(c)}", &["'log'", "stop", "exit"]);
}

#[test]
fn test_a_lambda_calling_a_captured_var_function_is_assumed_to_end_the_process() {
    let lambdas = "    var q = fine\n    q = stop\n    let g = fn(x Conn) bool: q(x)";
    let code = with_capturing_lambda(lambdas, HANDS_FINE);
    assert_refused_naming(&code, "{g(c)}", &["'log'", "'q'"]);
}
