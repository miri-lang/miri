// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A resource a closure captures is live as long as the closure holds it.
//!
//! A closure the program keeps (bound to a name, stored in a field or a list,
//! handed to a keeper) takes over each resource it captures, and releasing
//! the closure runs the resource's `drop` hook. Such a closure, live across a
//! call that may end the process, holds a value whose hook would never run:
//! the call is refused (MER_OWN_014), naming the captured binding and the
//! closure holding it. A closure released before the call (its block ends, or
//! the function creating it returns) runs the hook, and a closure lent to a
//! call only borrows what it captures, which stays the caller's to release.

use super::utils::*;
use crate::utils::{miri_check_json, miri_run};

const CODE: &str = "MER_OWN_014";

const LOG: &str = "use system.process

class Log
    var buf String
    fn drop(self)
        println(f\"flushed {self.buf}\")

fn run(f fn())
    f()
";

/// `LOG` followed by `rest`.
fn with_log(rest: &str) -> String {
    format!("{LOG}\n{rest}")
}

/// The MER_OWN_014 refusals of `code`, each as its debug rendering.
fn exit_refusals(code: &str) -> Vec<String> {
    (miri_check_json(code).diagnostics.into_iter())
        .filter(|d| d.code.as_deref() == Some(CODE))
        .map(|d| format!("{d:#?}"))
        .collect()
}

/// Asserts `code` is refused once, at the line holding `marker`, the
/// refusal saying each of `fragments` and none of `absent`.
fn assert_refused_once_naming(code: &str, marker: &str, fragments: &[&str], absent: &[&str]) {
    let diagnostic = format!("{:#?}", assert_refused_at(code, CODE, marker));
    for fragment in fragments {
        assert!(
            diagnostic.contains(fragment),
            "expected '{fragment}' in:\n{diagnostic}"
        );
    }
    for fragment in absent {
        assert!(
            !diagnostic.contains(fragment),
            "did not expect '{fragment}' in:\n{diagnostic}"
        );
    }
    let found = exit_refusals(code);
    assert_eq!(found.len(), 1, "one refusal of:\n{code}\n{found:#?}");
}

/// Asserts `code` compiles and runs to an exit with code 1, printing
/// `flushed pending` after `before`: the hook ran before the process ended.
fn assert_hook_runs_before_the_exit(code: &str, before: &str) {
    let result = miri_run(code);
    let output = result.output();
    assert!(!result.success, "exit(1) ends with a failure:\n{output}");
    let ran = output.find(before);
    let flushed = output.find("flushed pending");
    assert!(
        matches!((ran, flushed), (Some(ran), Some(flushed)) if ran < flushed),
        "expected '{before}' and then 'flushed pending' in:\n{output}"
    );
}

#[test]
fn test_a_resource_a_closure_bound_to_a_name_captures_is_refused_naming_both() {
    let code = with_log(
        "fn main()
    let log = Log(buf: \"pending\")
    let f = fn(): println(log.buf)
    run(f)
    exit(1)",
    );
    assert_refused_once_naming(
        &code,
        "exit(1)",
        &["'log'", "closure 'f'", "exit"],
        &["release 'log' before the call"],
    );
}

#[test]
fn test_a_resource_a_nested_closure_reads_is_held_by_the_closure_bound_to_a_name() {
    let code = with_log(
        "fn main()
    let log = Log(buf: \"pending\")
    let f = fn(): run(fn(): println(log.buf))
    run(f)
    exit(1)",
    );
    assert_refused_once_naming(&code, "exit(1)", &["'log'", "closure 'f'", "exit"], &[]);
}

#[test]
fn test_a_closure_that_ends_the_process_itself_is_refused_where_it_is_called() {
    let code = with_log(
        "fn main()
    let log = Log(buf: \"pending\")
    let fail = fn()
        println(log.buf)
        exit(1)
    fail()",
    );
    assert_refused_once_naming(&code, "fail()", &["'log'", "closure 'fail'"], &[]);
}

#[test]
fn test_a_closure_stored_in_a_field_holds_what_it_captures_across_exit() {
    let code = with_log(
        "class Task
    var work fn()

fn main()
    let log = Log(buf: \"pending\")
    let task = Task(work: fn(): println(log.buf))
    task.work()
    exit(1)",
    );
    assert_refused_once_naming(&code, "exit(1)", &["'log'", "a closure"], &[]);
}

#[test]
fn test_a_closure_stored_in_a_list_holds_what_it_captures_across_exit() {
    let code = with_log(
        "fn main()
    let log = Log(buf: \"pending\")
    let steps = [fn(): println(log.buf)]
    println(f\"{steps.length()}\")
    exit(1)",
    );
    assert_refused_once_naming(&code, "exit(1)", &["'log'", "a closure"], &[]);
}

#[test]
fn test_a_closure_whose_block_ends_before_the_exit_runs_the_hook() {
    let code = with_log(
        "fn main()
    let log = Log(buf: \"pending\")
    if log.buf.length() > 0
        let f = fn(): println(log.buf)
        run(f)
    else
        log.drop()
    println(\"exiting\")
    exit(1)",
    );
    assert_hook_runs_before_the_exit(&code, "pending");
    let output = miri_run(&code).output();
    let released = output.find("flushed pending");
    let exiting = output.find("exiting");
    assert!(
        matches!((released, exiting), (Some(released), Some(exiting)) if released < exiting),
        "the closure is released where its block ends:\n{output}"
    );
}

#[test]
fn test_a_closure_created_and_used_in_a_function_of_its_own_runs_the_hook() {
    let code = with_log(
        "fn report()
    let log = Log(buf: \"pending\")
    let f = fn(): println(log.buf)
    run(f)

fn main()
    report()
    exit(1)",
    );
    assert_hook_runs_before_the_exit(&code, "pending");
}

#[test]
fn test_a_closure_lent_to_a_call_leaves_the_value_to_be_dropped_before_the_exit() {
    let code = with_log(
        "fn main()
    let log = Log(buf: \"pending\")
    run(fn(): println(log.buf))
    log.drop()
    exit(1)",
    );
    assert_hook_runs_before_the_exit(&code, "pending");
}

#[test]
fn test_returning_the_code_from_main_releases_the_closure_and_runs_the_hook() {
    let code = with_log(
        "fn main() int
    let log = Log(buf: \"pending\")
    let f = fn(): println(log.buf)
    run(f)
    return 1",
    );
    assert_hook_runs_before_the_exit(&code, "pending");
}

const KEEP_HELD: &str = "fn look<T>(x T)
    println(\"looked\")

fn keep<T>(x T)
    let held = x
    let f = fn(): look(held)
    f()
    exit(0)
";

#[test]
fn test_a_closure_capturing_a_value_of_a_type_parameter_is_refused_at_the_copy_binding_a_resource()
{
    let code = with_log(&format!(
        "{KEEP_HELD}
fn main()
    keep(1)
    let log = Log(buf: \"pending\")
    keep(log)"
    ));
    assert_refused_once_naming(
        &code,
        "exit(0)",
        &["'held'", "closure 'f'", "compiled at `Log`"],
        &[],
    );
}

#[test]
fn test_a_closure_capturing_a_value_of_a_type_parameter_at_hook_free_copies_is_accepted() {
    let code = format!(
        "use system.process

{KEEP_HELD}
fn main()
    keep(3)"
    );
    let result = miri_run(&code);
    assert!(result.success, "exit(0) succeeds:\n{}", result.output());
    assert!(result.output().contains("looked"), "{}", result.output());
}
