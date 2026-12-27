// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A call through a function value an expression computes is judged by every
//! value the expression may compute.
//!
//! `(none ?? give_up)(6)` runs the payload of the left optional or the right
//! side, `(if c: f else: g)(6)` either branch, a block the value its last line
//! computes, `[f, g][0](6)` any element of the list written in place, and a
//! lambda called where it is written its own body. Each may end the process
//! exactly when one of those values may, so a resource live across one is
//! refused (MER_OWN_014), naming the function that exits. A computed value
//! whose functions no pass can see (an element of a list a binding holds, a
//! call's result) is assumed to end the process, and the calls written inside
//! the callee are judged as any other call is.

use super::utils::*;
use crate::utils::miri_run;

const CODE: &str = "MER_OWN_014";

const PRELUDE: &str = "use system.process

class Log
    var buf String
    fn drop(self)
        println(f\"flushed {self.buf}\")

fn give_up(n int) int
    if n > 5
        exit(n)
    return n

fn inc(n int) int
    return n + 1

fn twice(n int) int
    return n * 2
";

/// `PRELUDE` followed by `rest`.
fn with_prelude(rest: &str) -> String {
    format!("{PRELUDE}\n{rest}")
}

/// `PRELUDE` followed by a `main` running `body` while a `Log` is live, then
/// reading it.
fn with_live_log(body: &str) -> String {
    with_prelude(&format!(
        "fn main()
    let log = Log(buf: \"pending\")
{body}
    println(log.buf)"
    ))
}

/// Asserts `code` is refused at the line holding `marker`, the refusal
/// saying each of `fragments`.
fn assert_refused_naming(code: &str, marker: &str, fragments: &[&str]) {
    let diagnostic = format!("{:#?}", assert_refused_at(code, CODE, marker));
    for fragment in fragments {
        assert!(
            diagnostic.contains(fragment),
            "expected '{fragment}' in:\n{diagnostic}"
        );
    }
}

/// Asserts `code` compiles and runs successfully, printing exactly
/// `expected`.
fn assert_prints_exactly(code: &str, expected: &str) {
    let result = miri_run(code);
    assert!(result.success, "the program runs:\n{}", result.output());
    assert_eq!(result.stdout.trim_end(), expected, "{}", result.output());
}

const RAN_SEVEN: &str = "7\npending\nflushed pending";

#[test]
fn test_a_coalesce_callee_falling_back_to_a_function_that_exits_is_refused() {
    let code = with_live_log(
        "    let none (fn(int) int)? = None
    println(f\"{(none ?? give_up)(6)}\")",
    );
    assert_refused_naming(&code, "(none ?? give_up)(6)", &["'log'", "give_up", "exit"]);
}

#[test]
fn test_a_coalesce_callee_of_functions_that_return_runs() {
    let code = with_live_log(
        "    let none (fn(int) int)? = None
    println(f\"{(none ?? inc)(6)}\")",
    );
    assert_prints_exactly(&code, RAN_SEVEN);
}

/// The left side's payload is one of the values the callee computes.
#[test]
fn test_a_coalesce_callee_whose_present_payload_exits_is_refused() {
    let code = with_live_log(
        "    let some = Some(give_up)
    println(f\"{(some ?? inc)(6)}\")",
    );
    assert_refused_naming(&code, "(some ?? inc)(6)", &["'log'", "give_up", "exit"]);
}

#[test]
fn test_a_coalesce_callee_whose_present_payload_returns_runs() {
    let code = with_live_log(
        "    let some = Some(inc)
    println(f\"{(some ?? twice)(6)}\")",
    );
    assert_prints_exactly(&code, RAN_SEVEN);
}

/// A class whose field holds an optional function, with `main` storing
/// `stored` into it and calling `callee` while a `Log` is live.
fn with_optional_field(stored: &str, callee: &str) -> String {
    with_prelude(&format!(
        "class Step
    public var f (fn(int) int)?
    fn init()
        self.f = None

fn main()
    var step = Step()
    step.f = {stored}
    let log = Log(buf: \"pending\")
    println(f\"{{{callee}(6)}}\")
    println(log.buf)"
    ))
}

/// The left side of `??` reading an optional field holds each payload
/// stored into the field.
#[test]
fn test_a_coalesce_over_an_optional_field_given_a_function_that_exits_is_refused() {
    let code = with_optional_field("Some(give_up)", "(step.f ?? inc)");
    assert_refused_naming(&code, "(step.f ?? inc)(6)", &["'log'", "give_up", "exit"]);
}

#[test]
fn test_a_coalesce_over_an_optional_field_given_functions_that_return_runs() {
    let code = with_optional_field("Some(fn(n int) int: n + 1)", "(step.f ?? twice)");
    assert_prints_exactly(&code, RAN_SEVEN);
}

#[test]
fn test_an_if_expression_callee_with_a_branch_that_exits_is_refused() {
    let code = with_live_log(
        "    let c = 3 > 2
    println(f\"{(if c: twice else: give_up)(6)}\")",
    );
    assert_refused_naming(
        &code,
        "(if c: twice else: give_up)(6)",
        &["'log'", "give_up"],
    );
}

#[test]
fn test_an_if_expression_callee_whose_branches_return_runs() {
    let code = with_live_log(
        "    let c = 3 > 2
    println(f\"{(if c: inc else: twice)(6)}\")",
    );
    assert_prints_exactly(&code, RAN_SEVEN);
}

const STOPS: &str = "fn stops() bool
    if 3 > 2
        exit(3)
    return true
";

/// A call written in the callee runs before the call through it.
#[test]
fn test_a_call_that_exits_in_an_if_expression_callee_is_refused() {
    let code = with_prelude(&format!(
        "{STOPS}
fn main()
    let log = Log(buf: \"pending\")
    println(f\"{{(if stops(): inc else: twice)(6)}}\")
    println(log.buf)"
    ));
    assert_refused_naming(
        &code,
        "(if stops(): inc else: twice)(6)",
        &["'log'", "stops", "exit"],
    );
}

/// A body making such a call may end the process, so its caller is refused.
#[test]
fn test_a_body_calling_through_a_callee_whose_condition_exits_ends_the_process() {
    let code = with_prelude(&format!(
        "{STOPS}
fn step() int
    return (if stops(): inc else: twice)(6)

fn main()
    let log = Log(buf: \"pending\")
    println(f\"{{step()}}\")
    println(log.buf)"
    ));
    assert_refused_naming(&code, "{step()}", &["'log'", "step", "stops", "exit"]);
}

/// A `let` bound to an `if` expression whose branch is a block holds the
/// value the block's last line computes.
fn with_block_branch(last_line: &str) -> String {
    with_live_log(&format!(
        "    let c = 3 > 2
    let pick = if c
        let k = 1
        {last_line}
    else
        twice
    println(f\"{{pick(6)}}\")"
    ))
}

#[test]
fn test_a_block_valued_callee_ending_in_a_function_that_exits_is_refused() {
    let code = with_block_branch("give_up");
    assert_refused_naming(&code, "pick(6)", &["'log'", "give_up", "exit"]);
}

#[test]
fn test_a_block_valued_callee_ending_in_a_function_that_returns_runs() {
    let code = with_block_branch("inc");
    assert_prints_exactly(&code, RAN_SEVEN);
}

/// A list written in place holds exactly the functions it is written with.
#[test]
fn test_an_element_of_a_list_written_in_place_that_exits_is_refused() {
    let code = with_live_log("    println(f\"{[twice, give_up][1](6)}\")");
    assert_refused_naming(
        &code,
        "[twice, give_up][1](6)",
        &["'log'", "give_up", "exit"],
    );
}

#[test]
fn test_an_element_of_a_list_written_in_place_of_functions_that_return_runs() {
    let code = with_live_log("    println(f\"{[inc, twice][0](6)}\")");
    assert_prints_exactly(&code, RAN_SEVEN);
}

/// A list a binding holds may have been given any function since, so an
/// element of it is a value no pass follows, whatever it was written with.
#[test]
fn test_an_element_of_a_bound_list_is_assumed_to_end_the_process() {
    let code = with_live_log(
        "    let fs = [inc, twice]
    println(f\"{fs[0](6)}\")",
    );
    assert_refused_naming(&code, "fs[0](6)", &["'log'", "a function value"]);
}

/// What a call returns is a value no pass follows.
#[test]
fn test_a_function_a_call_returns_called_at_once_is_assumed_to_end_the_process() {
    let code = with_prelude(
        "fn make() fn(int) int
    return inc

fn main()
    let log = Log(buf: \"pending\")
    println(f\"{make()(6)}\")
    println(log.buf)",
    );
    assert_refused_naming(&code, "make()(6)", &["'log'", "a function value"]);
}

#[test]
fn test_a_lambda_called_where_it_is_written_that_exits_is_refused() {
    let code = with_live_log("    println(f\"{(fn(n int) int: give_up(n))(6)}\")");
    assert_refused_naming(&code, "give_up(n))(6)", &["'log'", "give_up", "exit"]);
}

#[test]
fn test_a_lambda_called_where_it_is_written_that_returns_runs() {
    let code = with_live_log("    println(f\"{(fn(n int) int: n + 1)(6)}\")");
    assert_prints_exactly(&code, RAN_SEVEN);
}
