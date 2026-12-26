// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A resource is never live across a call that may end the process.
//!
//! `exit` ends the process without running a `drop` hook, so a value whose
//! release may reach one, live in the calling frame at a call that may end the
//! process, would never run it. Such a call is refused (MER_OWN_014), naming the
//! binding and the calls leading to the end of the process. The effect is
//! inferred from the diverging `runtime` declaration and carried through every
//! call that may reach it: a helper, a trait or virtual call, a function value.
//! A method the runtime calls back (`compare`, `hash`, `equals`, `clone`, a
//! `drop` hook) may not end the process at all. A value whose release runs no
//! hook needs nothing.

use super::utils::*;
use crate::utils::miri_run;

const CODE: &str = "MER_OWN_014";

const LOG: &str = "use system.process

class Log
    var buf String
    fn drop(self)
        println(f\"flushed {self.buf}\")

fn bad_input() bool
    return true
";

/// `LOG` followed by `rest`.
fn with_log(rest: &str) -> String {
    format!("{LOG}\n{rest}")
}

fn assert_refused_naming(code: &str, marker: &str, fragments: &[&str]) {
    let diagnostic = assert_refused_at(code, CODE, marker);
    let shown = format!("{diagnostic:#?}");
    for fragment in fragments {
        assert!(
            shown.contains(fragment),
            "expected '{fragment}' in:\n{shown}"
        );
    }
}

#[test]
fn test_a_resource_live_across_exit_is_refused() {
    let code = with_log(
        "fn main()
    let log = Log(buf: \"pending\")
    if bad_input()
        exit(2)
    println(log.buf)",
    );
    assert_refused_naming(&code, "exit(2)", &["'log'", "exit", "log.drop()"]);
}

#[test]
fn test_dropping_the_resource_before_exit_runs_its_hook() {
    let code = with_log(
        "fn main()
    let log = Log(buf: \"pending\")
    if bad_input()
        log.drop()
        exit(2)
    println(log.buf)",
    );
    let result = miri_run(&code);
    assert!(
        !result.success,
        "exit(2) ends with a failure:\n{}",
        result.output()
    );
    assert!(
        result.output().contains("flushed pending"),
        "the hook runs before the exit:\n{}",
        result.output()
    );
}

#[test]
fn test_returning_the_code_to_main_runs_the_hook() {
    let code = with_log(
        "fn main() int
    let log = Log(buf: \"pending\")
    if bad_input()
        return 2
    println(log.buf)
    return 0",
    );
    let result = miri_run(&code);
    assert!(!result.success, "main returns 2:\n{}", result.output());
    assert!(
        result.output().contains("flushed pending"),
        "the hook runs when main returns:\n{}",
        result.output()
    );
}

#[test]
fn test_the_effect_reaches_through_a_helper() {
    let code = with_log(
        "fn fail(message String)
    println(message)
    exit(1)

fn main()
    let log = Log(buf: \"pending\")
    fail(\"bad input\")
    println(log.buf)",
    );
    assert_refused_naming(&code, "fail(\"bad input\")", &["'log'", "fail", "exit"]);
}

#[test]
fn test_the_effect_reaches_through_a_trait_call() {
    let code = with_log(
        "trait Reporter
    fn report(self)

class Quit implements Reporter
    var code int
    fn report(self)
        exit(self.code)

fn run(r Reporter)
    let log = Log(buf: \"pending\")
    r.report()
    println(log.buf)

fn main()
    run(Quit(code: 3))",
    );
    assert_refused_naming(&code, "r.report()", &["'log'"]);
}

#[test]
fn test_the_effect_reaches_through_a_virtual_call() {
    let code = with_log(
        "class Step
    fn run(self)
        println(\"step\")

class Halt extends Step
    fn run(self)
        exit(4)

fn go(s Step)
    let log = Log(buf: \"pending\")
    s.run()
    println(log.buf)

fn main()
    go(Halt())",
    );
    assert_refused_naming(&code, "s.run()", &["'log'"]);
}

/// A `for` loop walking a class by position calls its `element_at` as a
/// written call does, through the slot an override fills, so an override that
/// ends the process ends it from the loop.
#[test]
fn test_the_effect_reaches_through_an_overriding_element_at_a_loop_calls() {
    let code = with_log(
        "use system.ops

class Steps implements Indexed<int>
    fn length() int: 1
    fn element_at(i int) int: i

class Halting extends Steps
    fn element_at(i int) int
        exit(4)
        return i

fn walk(s Steps)
    let log = Log(buf: \"pending\")
    for x in s
        println(f\"{x}\")
    println(log.buf)

fn main()
    walk(Halting())",
    );
    assert_refused_naming(&code, "for x in s", &["'log'"]);
}

#[test]
fn test_the_effect_reaches_through_a_function_value() {
    let code = with_log(
        "fn main()
    let log = Log(buf: \"pending\")
    let quit = fn(n int): exit(n)
    quit(5)
    println(log.buf)",
    );
    assert_refused_naming(&code, "quit(5)", &["'log'"]);
}

#[test]
fn test_a_let_bound_function_that_does_not_exit_is_accepted() {
    let code = with_log(
        "fn main()
    let log = Log(buf: \"pending\")
    let next = fn(n int) int: n + 1
    println(f\"{next(6)}\")
    println(log.buf)",
    );
    assert_runs_with_output(&code, "7\npending\nflushed pending");
}

#[test]
fn test_a_field_holding_only_functions_that_do_not_exit_is_accepted() {
    let code = with_log(
        "class Step
    var f fn(int) int

fn main()
    var step = Step(f: fn(n int) int: n + 1)
    let log = Log(buf: \"pending\")
    step.f = fn(n int) int: n * 2
    println(f\"{step.f(6)}\")
    println(log.buf)",
    );
    assert_runs_with_output(&code, "12\npending\nflushed pending");
}

#[test]
fn test_a_field_ever_given_a_function_that_exits_is_refused() {
    let code = with_log(
        "class Step
    var f fn(int) int

fn give_up(n int) int
    if n > 5
        exit(n)
    return n

fn main()
    var step = Step(f: fn(n int) int: n + 1)
    let log = Log(buf: \"pending\")
    println(f\"{step.f(6)}\")
    step.f = give_up
    println(log.buf)",
    );
    assert_refused_naming(&code, "step.f(6)", &["'log'", "'f'", "give_up", "exit"]);
}

#[test]
fn test_a_field_given_a_function_whose_body_cannot_be_seen_is_assumed_to_exit() {
    let code = with_log(
        "class Step
    var f fn(int) int

fn wrap(f fn(int) int) Step
    return Step(f: f)

fn main()
    let step = wrap(fn(n int) int: n + 1)
    let log = Log(buf: \"pending\")
    println(f\"{step.f(6)}\")
    println(log.buf)",
    );
    assert_refused_naming(&code, "step.f(6)", &["'log'", "'f'"]);
}

#[test]
fn test_a_lambda_calling_a_captured_function_that_exits_is_refused() {
    let code = with_log(
        "fn apply(f fn(int), n int)
    f(n)

fn main()
    let log = Log(buf: \"pending\")
    let quit = fn(n int): exit(n)
    apply(fn(n int): quit(n), 6)
    println(log.buf)",
    );
    assert_refused_naming(&code, "apply(fn", &["'log'", "quit"]);
}

#[test]
fn test_a_subclass_constructor_storing_a_function_that_exits_is_refused() {
    let code = with_log(
        "class Step
    var f fn(int) int

class Last extends Step
    var tag int

fn give_up(n int) int
    exit(n)
    return n

fn run(s Step) int
    return s.f(6)

fn main()
    let log = Log(buf: \"pending\")
    let last = Last(f: give_up, tag: 1)
    println(f\"{run(last)}\")
    println(log.buf)",
    );
    assert_refused_naming(&code, "run(last)", &["'log'", "give_up"]);
}

#[test]
fn test_the_effect_reaches_through_a_function_handed_to_a_helper() {
    let code = with_log(
        "fn apply(f fn(int), n int)
    f(n)

fn main()
    let log = Log(buf: \"pending\")
    apply(fn(n int): exit(n), 6)
    println(log.buf)",
    );
    assert_refused_naming(&code, "apply(fn", &["'log'", "apply"]);
}

#[test]
fn test_a_helper_calling_a_function_that_does_not_exit_is_accepted() {
    let code = with_log(
        "fn apply(f fn(int) int, n int) int
    return f(n)

fn main()
    let log = Log(buf: \"pending\")
    println(f\"{apply(fn(n int) int: n + 1, 6)}\")
    println(log.buf)",
    );
    assert_runs_with_output(&code, "7\npending\nflushed pending");
}

/// A local bound to another local holds the function that one holds, so a
/// helper handed it runs that function's body, which does not exit.
#[test]
fn test_a_local_aliasing_a_function_that_does_not_exit_is_handed_on_and_accepted() {
    let code = with_log(
        "fn apply(f fn(int) int, n int) int
    return f(n)

fn next(n int) int
    return n + 1

fn main()
    let log = Log(buf: \"pending\")
    let step = next
    let again = step
    println(f\"{apply(again, 6)}\")
    println(log.buf)",
    );
    assert_runs_with_output(&code, "7\npending\nflushed pending");
}

#[test]
fn test_a_local_aliasing_a_function_that_exits_is_handed_on_and_refused() {
    let code = with_log(
        "fn apply(f fn(int), n int)
    f(n)

fn give_up(n int)
    exit(n)

fn main()
    let log = Log(buf: \"pending\")
    let quit = give_up
    let again = quit
    apply(again, 6)
    println(log.buf)",
    );
    assert_refused_naming(&code, "apply(again", &["'log'", "apply", "give_up", "exit"]);
}

/// A lambda reached through a local naming the local holding it runs its
/// own body, which calls a function it captures that exits.
#[test]
fn test_a_local_aliasing_a_lambda_calling_a_captured_exit_is_handed_on_and_refused() {
    let code = with_log(
        "fn apply(f fn(int), n int)
    f(n)

fn give_up(n int)
    exit(n)

fn main()
    let log = Log(buf: \"pending\")
    let stop = give_up
    let quit = fn(n int): stop(n)
    let again = quit
    apply(again, 6)
    println(log.buf)",
    );
    assert_refused_naming(&code, "apply(again", &["'log'", "apply", "give_up", "exit"]);
}

/// `LOG` and a resource `Conn`, then a function lending `c` to whatever
/// function it is handed through the local `call`, bound by `aliases`.
fn with_lending_alias(aliases: &str, rest: &str) -> String {
    with_log(&format!(
        "class Conn
    var id int
    fn drop(self)
        println(f\"closed {{self.id}}\")

fn lend(f fn(Conn) bool, c Conn)
    let log = Log(buf: \"in lend\")
{aliases}
    println(f\"{{call(c)}}\")
    println(log.buf)

fn open(c Conn) bool
    return c.id > 0

fn give_up(c Conn) bool
    exit(c.id)
    return false

{rest}"
    ))
}

/// A local aliasing a lending parameter holds the function the caller
/// handed there, so a call through it ends the process exactly where that
/// function does: here it does not.
#[test]
fn test_a_local_aliasing_a_lending_parameter_is_judged_by_the_caller_argument() {
    let code = with_lending_alias(
        "    let call = f",
        "fn main()
    lend(open, Conn(id: 1))",
    );
    assert_runs_with_output(&code, "true\nin lend\nflushed in lend");
}

#[test]
fn test_a_chain_of_locals_aliasing_a_lending_parameter_is_judged_by_the_caller_argument() {
    let code = with_lending_alias(
        "    let g = f\n    let call = g",
        "fn main()
    lend(open, Conn(id: 1))",
    );
    assert_runs_with_output(&code, "true\nin lend\nflushed in lend");
}

#[test]
fn test_a_local_aliasing_a_lending_parameter_handed_a_function_that_exits_is_refused() {
    let code = with_lending_alias(
        "    let call = f",
        "fn main()
    let log = Log(buf: \"pending\")
    lend(give_up, Conn(id: 1))
    println(log.buf)",
    );
    assert_refused_naming(&code, "lend(give_up", &["'log'", "lend", "give_up", "exit"]);
}

/// A local spelled like the lending parameter it shadows names its own
/// value: an alias of it is judged by that value, not by the caller's.
#[test]
fn test_a_local_aliasing_a_shadowed_lending_parameter_is_judged_by_the_shadowing_value() {
    let code = with_lending_alias(
        "    let f = give_up\n    let call = f",
        "fn main()
    lend(open, Conn(id: 1))",
    );
    assert_refused_naming(&code, "call(c)", &["'log'", "give_up", "exit"]);
}

/// `LOG` and a resource `Conn`, then a function `m` calling `f(c)` with a
/// `Log` live, after `shadow` (which may bind another `f`).
fn with_shadowed_parameter(shadow: &str, rest: &str) -> String {
    with_log(&format!(
        "class Conn
    var id int
    fn drop(self)
        println(f\"closed {{self.id}}\")

fn quit(c Conn) bool
    exit(c.id)
    return false

fn ok(c Conn) bool
    return c.id > 0

fn stop(n int) bool
    exit(n)
    return false

fn fine(n int) bool
    return n > 0

fn pick(n int) (fn(int) bool)?
    if n > 0
        return stop
    return None

fn m(f fn(Conn) bool, c Conn)
    let log = Log(buf: \"in m\")
{shadow}
    println(f\"{{f(c)}}\")
    println(log.buf)

{rest}"
    ))
}

const HANDS_OK: &str = "fn main()
    m(ok, Conn(id: 1))";

/// A `let` shadowing a function parameter names its own value from there
/// on, so a call through it is judged by that value, not by the caller's
/// argument.
#[test]
fn test_a_local_shadowing_a_function_parameter_is_judged_by_its_own_value() {
    let code = with_shadowed_parameter("    let f = quit", HANDS_OK);
    assert_refused_naming(&code, "{f(c)}", &["'log'", "quit", "exit"]);
}

#[test]
fn test_a_local_shadowing_a_function_parameter_in_a_block_is_judged_by_its_own_value() {
    let shadow = "    if c.id > 0\n        let f = stop\n        println(f\"{f(c.id)}\")";
    let code = with_shadowed_parameter(shadow, HANDS_OK);
    assert_refused_naming(
        &code,
        "        println(f\"{f(c.id)}\")",
        &["'c'", "stop", "exit"],
    );
}

/// Once the block shadowing it ends, the name is the parameter again, so a
/// call through it is judged by the caller's argument.
#[test]
fn test_a_function_parameter_shadowed_in_a_block_is_judged_by_the_caller_after_it() {
    let shadow = "    if c.id > 0\n        let f = fine\n        println(f\"{f(c.id)}\")";
    let code = with_shadowed_parameter(shadow, HANDS_OK);
    assert_runs_with_output(&code, "true\nin m\nflushed in m");
}

#[test]
fn test_a_function_parameter_shadowed_in_a_block_handed_a_function_that_exits_is_refused() {
    let shadow = "    if c.id > 0\n        let f = fine\n        println(f\"{f(c.id)}\")";
    let code = with_shadowed_parameter(
        shadow,
        "fn main()
    let log = Log(buf: \"pending\")
    m(quit, Conn(id: 1))
    println(log.buf)",
    );
    assert_refused_naming(&code, "m(quit", &["'log'", "quit", "exit"]);
}

/// A `var`, a loop variable or a match binding spelled like a function
/// parameter holds a value no pass follows, so a call through it is assumed
/// to end the process.
#[test]
fn test_a_var_shadowing_a_function_parameter_is_assumed_to_end_the_process() {
    let shadow =
        "    if c.id > 0\n        var f = fine\n        f = stop\n        println(f\"{f(c.id)}\")";
    let code = with_shadowed_parameter(shadow, HANDS_OK);
    assert_refused_naming(&code, "        println(f\"{f(c.id)}\")", &["'c'", "'f'"]);
}

#[test]
fn test_a_loop_variable_shadowing_a_function_parameter_is_assumed_to_end_the_process() {
    let shadow = "    for f in [stop]\n        println(f\"{f(c.id)}\")\n        break";
    let code = with_shadowed_parameter(shadow, HANDS_OK);
    assert_refused_naming(&code, "        println(f\"{f(c.id)}\")", &["'c'", "'f'"]);
}

#[test]
fn test_a_match_binding_shadowing_a_function_parameter_is_assumed_to_end_the_process() {
    let shadow =
        "    match pick(1)\n        Some(f): println(f\"{f(c.id)}\")\n        None: println(\"none\")";
    let code = with_shadowed_parameter(shadow, HANDS_OK);
    assert_refused_naming(&code, "Some(f)", &["'c'", "'f'"]);
}

/// Asserts `code` is refused with MER_OWN_014 at the first line containing
/// `marker`, saying exactly `message`.
fn assert_refused_saying(code: &str, marker: &str, message: &str) {
    let diagnostic = assert_refused_at(code, CODE, marker);
    assert_eq!(diagnostic.message, message);
}

const MATCH_BINDS_G: &str =
    "    match pick(1)\n        Some(g): println(f\"{g(c.id)}\")\n        None: println(\"none\")";

/// A match binding is a local whatever else the body binds: a call through
/// it is judged as a value no pass follows, not as a call of a function.
#[test]
fn test_a_match_binding_no_other_binding_shares_is_assumed_to_end_the_process() {
    let code = with_shadowed_parameter(MATCH_BINDS_G, HANDS_OK);
    assert_refused_saying(
        &code,
        "Some(g)",
        "'c' is live across a call that may end the process, and releasing its type 'Conn' runs a `drop` hook that would never run: it reaches `the function value 'g'`, which ends the process",
    );
}

#[test]
fn test_a_match_binding_spelled_like_a_function_is_not_that_function() {
    let code = with_shadowed_parameter(
        MATCH_BINDS_G,
        "fn g(n int) bool
    return n > 0

fn main()
    m(ok, Conn(id: 1))",
    );
    assert_refused_saying(
        &code,
        "Some(g)",
        "'c' is live across a call that may end the process, and releasing its type 'Conn' runs a `drop` hook that would never run: it reaches `the function value 'g'`, which ends the process",
    );
}

/// A `let` in another block spelled like a match binding binds another
/// value: a call through the match binding is not judged by it.
#[test]
fn test_a_match_binding_spelled_like_a_let_in_another_block_is_not_that_let() {
    let shadow = format!(
        "    if c.id > 5\n        let g = fine\n        println(f\"{{g(1)}}\")\n{MATCH_BINDS_G}"
    );
    let code = with_shadowed_parameter(&shadow, HANDS_OK);
    assert_refused_saying(
        &code,
        "Some(g)",
        "'c' is live across a call that may end the process, and releasing its type 'Conn' runs a `drop` hook that would never run: it reaches `the function value 'g'`, which ends the process",
    );
}

/// Outside the block of a `let` spelled like a function, the name is the
/// function again, judged by its body.
#[test]
fn test_a_function_called_outside_the_block_of_a_let_spelled_like_it_is_judged_by_its_body() {
    let shadow = "    if c.id > 5\n        let g = fine\n        println(f\"{g(1)}\")\n    println(f\"{g(c.id)}\")";
    let code = with_shadowed_parameter(
        shadow,
        "fn g(n int) bool
    exit(n)
    return false

fn main()
    m(ok, Conn(id: 1))",
    );
    assert_refused_saying(
        &code,
        "    println(f\"{g(c.id)}\")",
        "'c' is live across a call that may end the process, and releasing its type 'Conn' runs a `drop` hook that would never run: it reaches `g`, then `exit`, then `miri_rt_exit`, which ends the process",
    );
}

/// What refusing a call through a function value no pass can see says.
const UNSEEN_FUNCTION_VALUE: &str = "'c' is live across a call that may end the process, and releasing its type 'Conn' runs a `drop` hook that would never run: it reaches `a function value`, which ends the process";

/// What refusing a call that reaches `stop` says.
const REACHES_STOP: &str = "'c' is live across a call that may end the process, and releasing its type 'Conn' runs a `drop` hook that would never run: it reaches `stop`, then `exit`, then `miri_rt_exit`, which ends the process";

/// A tuple element called is the function value the tuple holds there: the
/// one a `let` gives the tuple, where the body can see it, judged by its
/// body.
#[test]
fn test_a_tuple_element_holding_a_function_that_exits_is_refused() {
    let shadow = "    let t = (stop, 1)\n    println(f\"{t.0(c.id)}\")";
    let code = with_shadowed_parameter(shadow, HANDS_OK);
    assert_refused_saying(&code, "{t.0(c.id)}", REACHES_STOP);
}

#[test]
fn test_a_tuple_element_holding_a_function_that_does_not_exit_runs() {
    let shadow = "    let t = (fine, 1)\n    println(f\"{t.0(c.id)}\")";
    let code = with_shadowed_parameter(shadow, HANDS_OK);
    assert_runs_with_output(&code, "true\nclosed 1\ntrue\nin m\nflushed in m");
}

#[test]
fn test_a_tuple_element_holding_a_lambda_that_exits_is_refused() {
    let shadow = "    let t = (fn(n int) bool: stop(n), 1)\n    println(f\"{t.0(c.id)}\")";
    let code = with_shadowed_parameter(shadow, HANDS_OK);
    let message = "'c' is live across a call that may end the process, and releasing its type 'Conn' runs a `drop` hook that would never run: it reaches `a function that calls stop`, then `exit`, then `miri_rt_exit`, which ends the process";
    assert_refused_saying(&code, "{t.0(c.id)}", message);
}

/// An element of a tuple nested in the tuple a `let` binds, or of a tuple
/// another `let` names, is the value written there.
#[test]
fn test_an_element_of_a_nested_tuple_holding_a_function_that_exits_is_refused() {
    let shadow = "    let t = ((fine, stop), 1)\n    println(f\"{t.0.1(c.id)}\")";
    let code = with_shadowed_parameter(shadow, HANDS_OK);
    assert_refused_saying(&code, "{t.0.1(c.id)}", REACHES_STOP);
}

#[test]
fn test_an_element_of_a_tuple_a_let_aliases_is_judged_by_the_value_written_there() {
    let shadow = "    let t = (fine, 1)\n    let u = t\n    println(f\"{u.0(c.id)}\")";
    let code = with_shadowed_parameter(shadow, HANDS_OK);
    assert_runs_with_output(&code, "true\nclosed 1\ntrue\nin m\nflushed in m");
}

/// A `let` binding an element of a tuple holds the value written there.
#[test]
fn test_a_let_binding_a_tuple_element_that_exits_is_refused() {
    let shadow = "    let t = (fine, stop)\n    let g = t.1\n    println(f\"{g(c.id)}\")";
    let code = with_shadowed_parameter(shadow, HANDS_OK);
    assert_refused_saying(&code, "{g(c.id)}", REACHES_STOP);
}

#[test]
fn test_a_let_binding_a_tuple_element_that_does_not_exit_runs() {
    let shadow = "    let t = (fine, stop)\n    let g = t.0\n    println(f\"{g(c.id)}\")";
    let code = with_shadowed_parameter(shadow, HANDS_OK);
    assert_runs_with_output(&code, "true\nclosed 1\ntrue\nin m\nflushed in m");
}

/// A tuple a `var` holds may be given another value before the call, so a
/// call through its element is assumed to end the process.
#[test]
fn test_an_element_of_a_var_tuple_is_assumed_to_end_the_process() {
    let shadow = "    var t = (fine, 1)\n    t = (stop, 2)\n    println(f\"{t.0(c.id)}\")";
    let code = with_shadowed_parameter(shadow, HANDS_OK);
    assert_refused_saying(&code, "{t.0(c.id)}", UNSEEN_FUNCTION_VALUE);
}

#[test]
fn test_an_element_of_a_tuple_a_function_returns_is_assumed_to_end_the_process() {
    let code = with_shadowed_parameter(
        "    println(f\"{pair().0(c.id)}\")",
        "fn pair() (fn(int) bool, int)
    return (fine, 1)

fn main()
    m(ok, Conn(id: 1))",
    );
    assert_refused_saying(&code, "{pair().0(c.id)}", UNSEEN_FUNCTION_VALUE);
}

/// A list of functions may change through a mutating method on any binding,
/// so a call through one of its elements is assumed to end the process.
#[test]
fn test_an_element_of_a_list_of_functions_is_assumed_to_end_the_process() {
    let shadow = "    let fs = [fine]\n    println(f\"{fs[0](c.id)}\")";
    let code = with_shadowed_parameter(shadow, HANDS_OK);
    assert_refused_saying(&code, "{fs[0](c.id)}", UNSEEN_FUNCTION_VALUE);
}

#[test]
fn test_a_function_a_conditional_picks_is_assumed_to_end_the_process() {
    let shadow = "    println(f\"{(fine if c.id > 0 else ok2)(c.id)}\")";
    let code = with_shadowed_parameter(
        shadow,
        "fn ok2(n int) bool
    return n > 1

fn main()
    m(ok, Conn(id: 1))",
    );
    assert_refused_saying(&code, "(fine if c.id > 0", UNSEEN_FUNCTION_VALUE);
}

/// `LOG`, a resource `Conn`, and a function `m` writing `assign` into its
/// `out` function parameter `f`, then calling it with a `Log` live; `main`
/// hands it a function that returns.
fn with_written_out_parameter(assign: &str) -> String {
    with_log(&format!(
        "class Conn
    var id int
    fn drop(self)
        println(f\"closed {{self.id}}\")

fn quit(c Conn) bool
    exit(c.id)
    return false

fn ok(c Conn) bool
    return c.id > 0

fn m(f out fn(Conn) bool, c Conn)
    let log = Log(buf: \"in m\")
{assign}
    println(f\"{{f(c)}}\")
    println(log.buf)

fn main()
    var h fn(Conn) bool = ok
    m(h, Conn(id: 1))"
    ))
}

/// An `out` parameter holds what the body writes into it, a value no pass
/// follows, so a call through it is assumed to end the process rather than
/// judged by the caller's argument.
#[test]
fn test_an_out_function_parameter_written_a_function_that_exits_is_refused() {
    let code = with_written_out_parameter("    f = quit");
    assert_refused_saying(
        &code,
        "{f(c)}",
        "'log' is live across a call that may end the process, and releasing its type 'Log' runs a `drop` hook that would never run: it reaches `the function value 'f'`, which ends the process",
    );
}

#[test]
fn test_hook_free_values_live_across_exit_are_accepted() {
    let result = miri_run(
        "use system.process

class Point
    var x int

fn main()
    let p = Point(x: 1)
    let names = [\"a\", \"b\"]
    let text = \"a\" + \"b\"
    println(f\"{p.x} {names.length()} {text}\")
    exit(0)",
    );
    assert!(result.success, "exit(0) succeeds:\n{}", result.output());
    assert!(result.output().contains("1 2 ab"), "{}", result.output());
}

#[test]
fn test_a_resource_declared_after_the_exit_call_is_accepted() {
    let code = with_log(
        "fn check(ok bool)
    if not ok
        exit(1)

fn main()
    check(true)
    let log = Log(buf: \"after\")
    println(log.buf)",
    );
    assert_runs_with_output(&code, "after\nflushed after");
}

#[test]
fn test_a_resource_moved_into_another_binding_is_named_there() {
    let code = with_log(
        "fn main()
    let log = Log(buf: \"pending\")
    let kept = log
    exit(2)
    println(kept.buf)",
    );
    assert_refused_naming(&code, "exit(2)", &["'kept'"]);
}

#[test]
fn test_a_collection_of_resources_live_across_exit_is_refused() {
    let code = with_log(
        "fn main()
    let logs = [Log(buf: \"a\")]
    exit(2)
    println(f\"{logs.length()}\")",
    );
    assert_refused_naming(&code, "exit(2)", &["'logs'"]);
}

#[test]
fn test_a_resource_consumed_on_one_path_only_is_still_refused() {
    let code = with_log(
        "fn main()
    let log = Log(buf: \"pending\")
    if bad_input()
        log.drop()
    exit(2)",
    );
    assert_refused_naming(&code, "exit(2)", &["'log'"]);
}

#[test]
fn test_a_compare_that_may_exit_is_refused_where_it_is_declared() {
    let code = "use system.process

class Key implements Comparable
    var n int
    fn compare(other Key) int
        if other.n < 0
            exit(1)
        return self.n - other.n

fn main()
    let key = Key(n: 2)
    println(f\"{key.n}\")";
    assert_refused_naming(code, "fn compare", &["compare"]);
}

#[test]
fn test_a_hash_that_may_exit_is_refused_where_it_is_declared() {
    let code = "use system.process

class Key
    var n int
    fn equals(other Key) bool
        return self.n == other.n
    fn hash() int
        if self.n < 0
            exit(1)
        return self.n

fn main()
    let keys = {Key(n: 2)}
    println(f\"{keys.length()}\")";
    assert_refused_naming(code, "fn hash", &["hash"]);
}

#[test]
fn test_a_drop_hook_that_may_exit_is_refused_where_it_is_declared() {
    let code = "use system.process

class Guard
    var n int
    fn drop(self)
        exit(self.n)

fn main()
    let g = Guard(n: 1)
    println(f\"{g.n}\")";
    assert_refused_naming(code, "fn drop", &["drop"]);
}

#[test]
fn test_a_runtime_entry_point_declared_to_exit_seeds_the_effect() {
    let code = "@diverges(\"exit\")
runtime \"core\" fn miri_rt_exit(code int)

class Log
    var buf String
    fn drop(self)
        println(self.buf)

fn main()
    let log = Log(buf: \"pending\")
    miri_rt_exit(2)
    println(log.buf)";
    assert_refused_naming(code, "miri_rt_exit(2)", &["'log'"]);
}

#[test]
fn test_a_trap_is_not_a_call_that_ends_the_process_by_choice() {
    let code = with_log(
        "fn main()
    let log = Log(buf: \"pending\")
    if log.buf.length() > 99
        panic(\"too long\")
    println(log.buf)",
    );
    assert_runs_with_output(&code, "pending\nflushed pending");
}

#[test]
fn test_sorting_resources_by_a_field_ever_given_a_function_that_exits_is_refused() {
    let code = "use system.io
use system.process
use system.collections.list

class H
    var k int
    fn drop(self)
        println(f\"closed {self.k}\")

@writes(\"l\")
@closure(\"f, 2, l\")
runtime \"core\" fn miri_rt_list_sort_by(l [H], f fn(H, H) int)

class By
    var f fn(H, H) int

fn give_up(a H, b H) int
    if a.k == b.k
        exit(3)
    return a.k - b.k

fn main()
    var by = By(f: fn(a H, b H) int: a.k - b.k)
    var l = List<H>()
    l.push(H(k: 2))
    l.push(H(k: 1))
    miri_rt_list_sort_by(l, by.f)
    by.f = give_up
    println(f\"sorted {l[0].k} {l[1].k}\")";
    assert_refused_naming(
        code,
        "miri_rt_list_sort_by(l, by.f)",
        &["'l'", "miri_rt_list_sort_by", "give_up", "exit"],
    );
}
