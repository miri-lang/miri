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
use crate::utils::{miri_check_json, miri_run};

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

/// Asserts `code` runs and prints exactly `expected`, so the hook it
/// prints from runs once.
fn assert_prints_exactly(code: &str, expected: &str) {
    let result = miri_run(code);
    assert!(result.success, "expected a run:\n{}", result.output());
    assert_eq!(result.stdout.trim_end(), expected, "{}", result.output());
}

const GIVE_UP: &str = "fn give_up(n int) int
    if n > 5
        exit(n)
    return n
";

/// A class whose `init` stores its parameter into a function-typed field,
/// built in `main` as `body` says.
fn with_init_storing_its_parameter(body: &str) -> String {
    with_log(&format!(
        "{GIVE_UP}
class Step
    var f fn(int) int
    fn init(f fn(int) int)
        self.f = f

fn main()
{body}
    let log = Log(buf: \"pending\")
    println(f\"{{step.f(6)}}\")
    println(log.buf)"
    ))
}

/// An `init` storing its parameter stores what each construction hands it.
#[test]
fn test_a_field_an_init_stores_its_parameter_into_holds_what_each_construction_hands_it() {
    let code = with_init_storing_its_parameter("    let step = Step(fn(n int) int: n + 1)");
    assert_prints_exactly(&code, "7\npending\nflushed pending");
}

#[test]
fn test_a_construction_handing_an_init_a_function_that_exits_is_refused() {
    let code = with_init_storing_its_parameter("    let step = Step(give_up)");
    assert_refused_naming(&code, "step.f(6)", &["'log'", "'f'", "give_up", "exit"]);
}

#[test]
fn test_a_construction_naming_the_init_parameter_it_hands_a_function_that_exits_is_refused() {
    let code = with_init_storing_its_parameter(
        "    let fine = Step(f: fn(n int) int: n + 1)
    println(f\"{fine.f(1)}\")
    let step = Step(f: give_up)",
    );
    assert_refused_naming(&code, "step.f(6)", &["'log'", "'f'", "give_up", "exit"]);
}

/// An `init` handing its parameter on to the base class's `init` stores
/// what each construction of the subclass hands it.
#[test]
fn test_a_subclass_init_relaying_a_function_that_exits_to_the_base_init_is_refused() {
    let code = with_log(&format!(
        "{GIVE_UP}
class Step
    var f fn(int) int
    fn init(f fn(int) int)
        self.f = f

class Last extends Step
    fn init(g fn(int) int)
        super.init(g)

fn main()
    let first = Step(fn(n int) int: n + 1)
    println(f\"{{first.f(1)}}\")
    let step = Last(give_up)
    let log = Log(buf: \"pending\")
    println(f\"{{step.f(6)}}\")
    println(log.buf)"
    ));
    assert_refused_naming(&code, "step.f(6)", &["'log'", "'f'", "give_up", "exit"]);
}

/// A construction a field's declared initializer makes stores what it
/// hands, as one in a body does.
#[test]
fn test_a_field_initializer_constructing_with_a_function_that_exits_is_refused() {
    let code = with_init_storing_its_parameter(
        "    let fine = Step(fn(n int) int: n + 1)
    println(f\"{fine.f(1)}\")
    let step = Holder().inner",
    )
    .replace(
        "fn main()",
        "class Holder
    var inner Step = Step(give_up)

fn main()",
    );
    assert_refused_naming(&code, "step.f(6)", &["'log'", "'f'", "give_up", "exit"]);
}

#[test]
fn test_a_parameter_default_constructing_with_a_function_that_exits_is_refused() {
    let code = with_init_storing_its_parameter(
        "    let fine = Step(fn(n int) int: n + 1)
    println(f\"{fine.f(1)}\")
    let step = make()",
    )
    .replace(
        "fn main()",
        "fn make(s Step = Step(give_up)) Step
    return s

fn main()",
    );
    assert_refused_naming(&code, "step.f(6)", &["'log'", "'f'", "give_up", "exit"]);
}

/// A construction building its instance field by field in a field's
/// declared initializer, or in a parameter's default value, stores what
/// it hands.
#[test]
fn test_field_by_field_constructions_outside_a_body_store_a_function_that_exits() {
    for (declaration, built) in [
        (
            "class Holder\n    var inner Step = Step(f: give_up)",
            "Holder().inner",
        ),
        (
            "fn make(s Step = Step(f: give_up)) Step\n    return s",
            "make()",
        ),
    ] {
        let code = with_log(&format!(
            "{GIVE_UP}
class Step
    var f fn(int) int

{declaration}

fn main()
    let fine = Step(f: fn(n int) int: n + 1)
    println(f\"{{fine.f(1)}}\")
    let step = {built}
    let log = Log(buf: \"pending\")
    println(f\"{{step.f(6)}}\")
    println(log.buf)"
        ));
        assert_refused_naming(&code, "step.f(6)", &["'log'", "'f'", "give_up", "exit"]);
    }
}

/// A field copied out of another holds what that one holds.
#[test]
fn test_a_field_copied_from_fields_holding_functions_that_do_not_exit_is_accepted() {
    let code = with_log(
        "class Step
    var f fn(int) int

class Other
    var g fn(int) int

fn main()
    var a = Step(f: fn(n int) int: n + 1)
    let b = Step(f: fn(n int) int: n * 2)
    a.f = b.f
    var o = Other(g: fn(n int) int: n - 1)
    o.g = a.f
    let log = Log(buf: \"pending\")
    println(f\"{o.g(6)}\")
    println(log.buf)",
    );
    assert_prints_exactly(&code, "12\npending\nflushed pending");
}

#[test]
fn test_a_field_copied_from_one_ever_given_a_function_that_exits_is_refused() {
    let code = with_log(&format!(
        "{GIVE_UP}
class Step
    var f fn(int) int

class Other
    var g fn(int) int

fn main()
    let a = Step(f: give_up)
    var o = Other(g: fn(n int) int: n - 1)
    let g = a.f
    o.g = g
    let log = Log(buf: \"pending\")
    println(f\"{{o.g(6)}}\")
    println(log.buf)"
    ));
    assert_refused_naming(&code, "o.g(6)", &["'log'", "'g'", "give_up", "exit"]);
}

/// A field a `let`-bound name is stored into holds the value the `let`
/// binds.
#[test]
fn test_a_field_given_a_let_bound_function_that_does_not_exit_is_accepted() {
    let code = with_log(
        "class Step
    var f fn(int) int

fn main()
    let g = fn(n int) int: n + 1
    var step = Step(f: g)
    let log = Log(buf: \"pending\")
    let h = fn(n int) int: n * 2
    step.f = h
    println(f\"{step.f(6)}\")
    println(log.buf)",
    );
    assert_prints_exactly(&code, "12\npending\nflushed pending");
}

#[test]
fn test_a_field_given_a_let_bound_function_that_exits_is_refused() {
    let code = with_log(&format!(
        "{GIVE_UP}
class Step
    var f fn(int) int

fn main()
    let g = fn(n int) int: give_up(n)
    let step = Step(f: g)
    let log = Log(buf: \"pending\")
    println(f\"{{step.f(6)}}\")
    println(log.buf)"
    ));
    assert_refused_naming(&code, "step.f(6)", &["'log'", "'f'", "give_up", "exit"]);
}

#[test]
fn test_a_field_assigned_a_let_bound_name_of_a_function_that_exits_is_refused() {
    let code = with_log(&format!(
        "{GIVE_UP}
class Step
    var f fn(int) int

fn main()
    var step = Step(f: fn(n int) int: n + 1)
    let g = give_up
    step.f = g
    let log = Log(buf: \"pending\")
    println(f\"{{step.f(6)}}\")
    println(log.buf)"
    ));
    assert_refused_naming(&code, "step.f(6)", &["'log'", "'f'", "give_up", "exit"]);
}

/// A match binding spelled like a `let` in another block is not that
/// `let`: the value it stores is one no pass follows.
#[test]
fn test_a_field_given_a_match_binding_spelled_like_a_let_is_assumed_to_exit() {
    let code = with_log(&format!(
        "{GIVE_UP}
class Step
    var f fn(int) int

fn pick(n int) (fn(int) int)?
    if n > 0
        return give_up
    return None

fn build(n int) Step
    if n > 9
        let g = fn(k int) int: k + 1
        println(f\"{{g(1)}}\")
    match pick(n)
        Some(g): return Step(f: g)
        None: return Step(f: fn(k int) int: k)

fn main()
    let step = build(1)
    let log = Log(buf: \"pending\")
    println(f\"{{step.f(6)}}\")
    println(log.buf)"
    ));
    assert_refused_naming(&code, "step.f(6)", &["'log'", "'f'"]);
}

const MAKE_OR_EXIT: &str = "fn make_or_exit(n int) int
    if n > 5
        exit(n)
    return n
";

/// `declarations` after `MAKE_OR_EXIT`, then a `main` running `body` while
/// a `Log` is live, then reading the log.
fn with_live_log(declarations: &str, body: &str) -> String {
    with_log(&format!(
        "{MAKE_OR_EXIT}
{declarations}

fn main()
    let log = Log(buf: \"pending\")
{body}
    println(log.buf)"
    ))
}

const HOLDER: &str = "class Holder
    var n int = make_or_exit(6)";

/// A construction runs the declared initializer of each field it leaves to
/// one, so it may end the process where the initializer may.
#[test]
fn test_a_construction_running_a_field_initializer_that_may_exit_is_refused() {
    let code = with_live_log(HOLDER, "    let h = Holder()\n    println(f\"{h.n}\")");
    let fragments = ["'log'", "Holder", "'n'", "make_or_exit", "exit"];
    assert_refused_naming(&code, "Holder()", &fragments);
}

#[test]
fn test_a_construction_setting_the_field_an_initializer_that_may_exit_starts_runs() {
    for built in ["Holder(n: 4)", "Holder(4)"] {
        let code = with_live_log(
            HOLDER,
            &format!("    let h = {built}\n    println(f\"{{h.n}}\")"),
        );
        assert_prints_exactly(&code, "4\npending\nflushed pending");
    }
}

#[test]
fn test_a_construction_running_field_initializers_that_do_not_exit_runs() {
    let declarations = "fn twice(n int) int
    return n * 2

class Holder
    var n int = twice(1)
    var m int = 3";
    let code = with_live_log(
        declarations,
        "    let h = Holder()\n    println(f\"{h.n + h.m}\")",
    );
    assert_prints_exactly(&code, "5\npending\nflushed pending");
}

/// A subclass's construction runs the initializers of the fields it
/// inherits.
#[test]
fn test_a_subclass_construction_running_a_base_field_initializer_that_may_exit_is_refused() {
    let declarations = format!("{HOLDER}\n\nclass Child extends Holder\n    var m int = 2");
    let code = with_live_log(
        &declarations,
        "    let c = Child()\n    println(f\"{c.n}\")",
    );
    let fragments = ["'log'", "Child", "'n'", "make_or_exit", "exit"];
    assert_refused_naming(&code, "Child()", &fragments);
}

/// A construction running an `init` runs every field initializer first,
/// whatever it hands the `init`.
#[test]
fn test_a_construction_running_an_init_beside_a_field_initializer_that_may_exit_is_refused() {
    let declarations = format!("{HOLDER}\n    var m int\n\n    fn init(m int)\n        self.m = m");
    let code = with_live_log(
        &declarations,
        "    let h = Holder(4)\n    println(f\"{h.n}\")",
    );
    let fragments = ["'log'", "Holder", "'n'", "make_or_exit", "exit"];
    assert_refused_naming(&code, "Holder(4)", &fragments);
}

/// A body making such a construction may end the process itself.
#[test]
fn test_a_call_of_a_body_constructing_with_an_initializer_that_may_exit_is_refused() {
    let declarations = format!("{HOLDER}\n\nfn build() Holder\n    return Holder()");
    let code = with_live_log(
        &declarations,
        "    let h = build()\n    println(f\"{h.n}\")",
    );
    let fragments = ["'log'", "build", "Holder", "make_or_exit", "exit"];
    assert_refused_naming(&code, "let h = build()", &fragments);
}

const DEFAULTED: &str = "fn f(n int = make_or_exit(6)) int
    return n";

/// A call handing no argument to a parameter runs its default value there.
#[test]
fn test_a_call_leaving_a_parameter_to_a_default_that_may_exit_is_refused() {
    let code = with_live_log(DEFAULTED, "    println(f\"{f()}\")");
    let fragments = ["'log'", "'n'", "make_or_exit", "exit"];
    assert_refused_naming(&code, "f()", &fragments);
}

#[test]
fn test_a_call_handing_the_parameter_a_default_that_may_exit_runs() {
    for call in ["f(4)", "f(n: 4)"] {
        let code = with_live_log(DEFAULTED, &format!("    println(f\"{{{call}}}\")"));
        assert_prints_exactly(&code, "4\npending\nflushed pending");
    }
}

/// A default calling an earlier parameter ends the process where the
/// argument handed there does.
#[test]
fn test_a_default_calling_an_earlier_parameter_handed_a_function_that_exits_is_refused() {
    let declarations = "fn quit() int
    return make_or_exit(6)

fn fine() int
    return 2

fn g(h fn() int, n int = h()) int
    return n";
    let refused = with_live_log(declarations, "    println(f\"{g(quit)}\")");
    assert_refused_naming(&refused, "g(quit)", &["'log'", "quit", "exit"]);
    let body = "    println(f\"{g(fine)}\")\n    println(f\"{g(quit, 4)}\")";
    let accepted = with_live_log(declarations, body);
    assert_prints_exactly(&accepted, "2\n4\npending\nflushed pending");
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

/// A function a conditional picks is either branch: a call through it is
/// judged by both.
#[test]
fn test_a_function_a_conditional_picks_from_functions_that_return_runs() {
    let shadow = "    println(f\"{(fine if c.id > 0 else ok2)(c.id)}\")";
    let code = with_shadowed_parameter(
        shadow,
        "fn ok2(n int) bool
    return n > 1

fn main()
    m(ok, Conn(id: 1))",
    );
    assert_runs_with_output(&code, "true\nclosed 1\ntrue\nin m\nflushed in m");
}

#[test]
fn test_a_function_a_conditional_picks_that_exits_is_refused() {
    let shadow = "    println(f\"{(fine if c.id > 0 else stop)(c.id)}\")";
    let code = with_shadowed_parameter(shadow, HANDS_OK);
    assert_refused_saying(&code, "(fine if c.id > 0", REACHES_STOP);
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

/// A class whose field holds an optional function, given `None` by its
/// `init`, with `main` storing into it and matching it as `body` says while
/// a resource is live.
fn with_optional_step(body: &str) -> String {
    with_log(&format!(
        "{GIVE_UP}
class Step
    public var f (fn(int) int)?
    fn init()
        self.f = None

fn main()
    var step = Step()
{body}
    println(log.buf)"
    ))
}

/// A match binding the payload of a field of an optional function type
/// holds what the field does: each function stored into it through `Some`,
/// and `None` adds nothing.
#[test]
fn test_a_match_binding_of_an_optional_field_given_only_functions_that_return_is_accepted() {
    let code = with_optional_step(
        "    step.f = Some(fn(n int) int: n + 1)
    let log = Log(buf: \"pending\")
    match step.f
        Some(f): println(f\"{f(6)}\")
        None: println(\"none\")
    step.f = None",
    );
    assert_prints_exactly(&code, "7\npending\nflushed pending");
}

#[test]
fn test_a_match_binding_of_an_optional_field_ever_given_a_function_that_exits_is_refused() {
    let code = with_optional_step(
        "    step.f = Some(fn(n int) int: n + 1)
    step.f = Some(give_up)
    let log = Log(buf: \"pending\")
    match step.f
        Some(f): println(f\"{f(6)}\")
        None: println(\"none\")",
    );
    assert_refused_naming(&code, "f(6)", &["'log'", "give_up", "exit", "'f'"]);
}

/// A field given a function that exits through a `let` wrapping it in
/// `Some` holds it as one written in place does.
#[test]
fn test_a_match_binding_of_an_optional_field_given_a_let_bound_optional_that_exits_is_refused() {
    let code = with_optional_step(
        "    let stop = Some(give_up)
    step.f = stop
    let log = Log(buf: \"pending\")
    match step.f
        Some(f): println(f\"{f(6)}\")
        None: println(\"none\")",
    );
    assert_refused_naming(&code, "f(6)", &["'log'", "give_up", "exit"]);
}

/// `if let` binds the payload as a match arm does.
#[test]
fn test_an_if_let_binding_of_an_optional_field_given_only_functions_that_return_is_accepted() {
    let code = with_optional_step(
        "    step.f = Some(fn(n int) int: n + 1)
    let log = Log(buf: \"pending\")
    if let Some(f) = step.f
        println(f\"{f(6)}\")",
    );
    assert_prints_exactly(&code, "7\npending\nflushed pending");
}

#[test]
fn test_an_if_let_binding_of_an_optional_field_ever_given_a_function_that_exits_is_refused() {
    let code = with_optional_step(
        "    step.f = Some(give_up)
    let log = Log(buf: \"pending\")
    if let Some(f) = step.f
        println(f\"{f(6)}\")",
    );
    assert_refused_naming(&code, "f(6)", &["'log'", "give_up", "exit"]);
}

/// A payload binding spelled like a `let` elsewhere in the body reads the
/// field, and the `let` its own value.
#[test]
fn test_a_payload_binding_spelled_like_a_let_holding_a_function_that_exits_reads_the_field() {
    let code = with_optional_step(
        "    step.f = Some(fn(n int) int: n + 1)
    if bad_input()
        let f = give_up
        println(f\"{f(1)}\")
    let log = Log(buf: \"pending\")
    match step.f
        Some(f): println(f\"{f(6)}\")
        None: println(\"none\")",
    );
    assert_prints_exactly(&code, "1\n7\npending\nflushed pending");
}

/// A binding the arm declares again over the payload's name is judged by
/// its own value, never by the field.
#[test]
fn test_a_let_shadowing_a_payload_binding_with_a_function_that_exits_is_refused() {
    let code = with_optional_step(
        "    step.f = Some(fn(n int) int: n + 1)
    let log = Log(buf: \"pending\")
    match step.f
        Some(f)
            let f = give_up
            println(f\"{f(6)}\")
        None: println(\"none\")",
    );
    assert_refused_naming(&code, "f(6)", &["'log'", "give_up", "exit"]);
}

#[test]
fn test_a_var_shadowing_a_payload_binding_is_a_value_no_pass_follows() {
    let code = with_optional_step(
        "    step.f = Some(fn(n int) int: n + 1)
    let log = Log(buf: \"pending\")
    match step.f
        Some(f)
            var f = give_up
            println(f\"{f(6)}\")
        None: println(\"none\")",
    );
    assert_refused_naming(&code, "f(6)", &["'log'"]);
}

/// A payload bound `var` is a copy the arm may write another function into.
#[test]
fn test_a_payload_bound_var_by_if_var_is_a_value_no_pass_follows() {
    let code = with_optional_step(
        "    step.f = Some(fn(n int) int: n + 1)
    let log = Log(buf: \"pending\")
    if var Some(f) = step.f
        f = give_up
        println(f\"{f(6)}\")",
    );
    assert_refused_naming(&code, "f(6)", &["'log'", "the function value 'f'"]);
}

/// A payload bound as the field's own slot, `Some(var g)`, stores into the
/// field whatever is written through it.
#[test]
fn test_a_write_through_a_payload_slot_of_an_optional_field_makes_it_unseen() {
    let code = with_optional_step(
        "    step.f = Some(fn(n int) int: n + 1)
    match step.f
        Some(var g): g = give_up
        None: println(\"none\")
    let log = Log(buf: \"pending\")
    match step.f
        Some(f): println(f\"{f(6)}\")
        None: println(\"none\")",
    );
    assert_refused_naming(&code, "f(6)", &["'log'", "'f'"]);
}

/// A function the arm declares spelled like the payload binding is called
/// by that name, never the payload.
#[test]
fn test_a_function_declared_in_the_arm_spelled_like_a_payload_binding_is_judged_by_its_body() {
    let code = with_optional_step(
        "    step.f = Some(fn(n int) int: n + 1)
    let log = Log(buf: \"pending\")
    match step.f
        Some(f)
            fn f(n int) int
                return give_up(n)
            println(f\"{f(6)}\")
        None: println(\"none\")",
    );
    assert_refused_naming(&code, "f(6)", &["'log'"]);
}

/// A class whose field holds a function, given one that returns, with `main`
/// reading it as `body` says while a resource is live.
fn with_function_field(body: &str) -> String {
    with_log(&format!(
        "{GIVE_UP}
class Step
    var f fn(int) int

fn main()
    var step = Step(f: fn(n int) int: n + 1)
{body}
    println(log.buf)"
    ))
}

/// A `let` binding a field's function value holds what the field holds, so
/// a call through it is judged as a call through the field is: by every
/// function the program stores there, a store after the call included.
#[test]
fn test_a_let_alias_of_a_field_given_only_functions_that_return_is_accepted() {
    let code = with_function_field(
        "    let g = step.f
    let log = Log(buf: \"pending\")
    println(f\"{g(6)}\")
    step.f = fn(n int) int: n * 2",
    );
    assert_heap_guard_output(&code, "7\npending\nflushed pending");
}

#[test]
fn test_a_let_alias_of_a_field_ever_given_a_function_that_exits_is_refused() {
    let code = with_function_field(
        "    step.f = give_up
    let g = step.f
    let log = Log(buf: \"pending\")
    println(f\"{g(6)}\")",
    );
    let fragments = ["'log'", "give_up", "exit", "held by the field 'f'"];
    assert_refused_naming(&code, "g(6)", &fragments);
}

/// A store the program makes after the `let` reaches the `let` that reads
/// the field again on the next turn of the loop.
#[test]
fn test_a_let_alias_of_a_field_given_a_function_that_exits_after_the_let_is_refused() {
    let code = with_function_field(
        "    let log = Log(buf: \"pending\")
    for i in 0..2
        let g = step.f
        println(f\"{g(6)}\")
        step.f = give_up",
    );
    let fragments = ["'log'", "give_up", "exit", "held by the field 'f'"];
    assert_refused_naming(&code, "g(6)", &fragments);
}

/// A `var` given the field's value and another function on one path holds a
/// value no pass follows where the paths meet.
#[test]
fn test_a_var_alias_of_a_field_reassigned_on_one_path_is_a_value_no_pass_follows() {
    let code = with_function_field(
        "    var g = step.f
    if bad_input()
        g = fn(n int) int: n * 2
    step.f = fn(n int) int: n - 1
    let log = Log(buf: \"pending\")
    println(f\"{g(6)}\")",
    );
    assert_refused_naming(&code, "g(6)", &["'log'", "the function value 'g'"]);
}

/// A `let` binding a field's function value inside a lambda is judged by
/// the field where the lambda is called.
#[test]
fn test_a_let_alias_of_a_field_inside_a_lambda_given_only_functions_that_return_is_accepted() {
    let code = with_function_field(
        "    step.f = fn(n int) int: n * 2
    let log = Log(buf: \"pending\")
    let k = fn(n int) int
        let g = step.f
        return g(n)
    println(f\"{k(6)}\")",
    );
    assert_heap_guard_output(&code, "12\npending\nflushed pending");
}

#[test]
fn test_a_let_alias_of_a_field_inside_a_lambda_ever_given_a_function_that_exits_is_refused() {
    let code = with_function_field(
        "    step.f = give_up
    let log = Log(buf: \"pending\")
    let k = fn(n int) int
        let g = step.f
        return g(n)
    println(f\"{k(6)}\")",
    );
    assert_refused_naming(&code, "k(6)", &["'log'", "give_up", "exit"]);
}

/// A lambda written in an arm reads the arm's payload binding as the arm
/// does: a call through it is judged by the field.
#[test]
fn test_a_lambda_in_an_arm_calling_the_payload_given_only_functions_that_return_is_accepted() {
    let code = with_optional_step(
        "    step.f = Some(fn(n int) int: n + 1)
    let log = Log(buf: \"pending\")
    match step.f
        Some(f)
            let g = fn() int: f(6)
            println(f\"{g()}\")
        None: println(\"none\")",
    );
    assert_heap_guard_output(&code, "7\npending\nflushed pending");
}

#[test]
fn test_a_lambda_in_an_arm_calling_the_payload_ever_given_a_function_that_exits_is_refused() {
    let code = with_optional_step(
        "    step.f = Some(fn(n int) int: n + 1)
    step.f = Some(give_up)
    let log = Log(buf: \"pending\")
    match step.f
        Some(f)
            let g = fn() int: f(6)
            println(f\"{g()}\")
        None: println(\"none\")",
    );
    assert_refused_naming(&code, "g()", &["'log'", "give_up", "exit"]);
}

/// A lambda called where it is written, and one nested in another, read
/// the arm's payload binding as the arm does.
#[test]
fn test_lambdas_in_an_arm_written_in_place_or_nested_calling_the_payload_are_accepted() {
    for call in ["(fn() int: f(6))()", "(fn() int: (fn() int: f(6))())()"] {
        let code = with_optional_step(&format!(
            "    step.f = Some(fn(n int) int: n + 1)
    let log = Log(buf: \"pending\")
    match step.f
        Some(f): println(f\"{{{call}}}\")
        None: println(\"none\")"
        ));
        assert_heap_guard_output(&code, "7\npending\nflushed pending");
    }
}

/// A resource a lambda written in an arm holds across its call through the
/// payload binding is judged by the field, as in the arm itself.
#[test]
fn test_a_resource_in_a_lambda_in_an_arm_across_a_call_of_the_payload_is_judged_by_the_field() {
    let body = |stored: &str| {
        with_optional_step(&format!(
            "    step.f = Some({stored})
    let log = Log(buf: \"pending\")
    match step.f
        Some(f)
            let g = fn() int
                let inner = Log(buf: \"inner\")
                let n = f(6)
                println(inner.buf)
                return n
            println(f\"{{g()}}\")
        None: println(\"none\")"
        ))
    };
    let printed = "inner\nflushed inner\n7\npending\nflushed pending";
    assert_heap_guard_output(&body("fn(n int) int: n + 1"), printed);
    let code = body("give_up");
    let line = code.lines().position(|line| line.contains("let n = f(6)"));
    let refused = (miri_check_json(&code).diagnostics.into_iter())
        .filter(|d| d.code.as_deref() == Some(CODE) && d.line == line.map(|at| at + 1))
        .map(|d| d.message);
    let refused: Vec<String> = refused.collect();
    assert!(
        refused
            .iter()
            .any(|m| m.contains("'inner'") && m.contains("give_up")),
        "'inner' is refused across the call of the payload: {refused:#?}"
    );
}

/// A `let` aliasing a function value inside a match arm or a block-valued
/// `if` branch, as `main` writes it around a call `g(6)` with a resource
/// live: the payload of an optional field (`Some(f)`, `let g = f`) or the
/// field itself (`let g = step.f`), the field given `stored`.
fn nested_aliases(stored: &str) -> [String; 4] {
    let payload = |nested: &str| {
        with_optional_step(&format!(
            "    step.f = Some({stored})
    let log = Log(buf: \"pending\")
    match step.f
        Some(f)
{nested}
        None: println(\"none\")"
        ))
    };
    let field = |nested: &str| {
        with_function_field(&format!(
            "    step.f = {stored}
    let log = Log(buf: \"pending\")
{nested}"
        ))
    };
    [
        payload("            let g = f\n            println(f\"{g(6)}\")"),
        payload(
            "            let r = if bad_input()
                let g = f
                g(6)
            else
                0
            println(f\"{r}\")",
        ),
        field(
            "    match bad_input()
        true
            let g = step.f
            println(f\"{g(6)}\")
        false: println(\"none\")",
        ),
        field(
            "    let r = if bad_input()
        let g = step.f
        g(6)
    else
        0
    println(f\"{r}\")",
        ),
    ]
}

/// A `let` in a match arm or a block-valued branch aliasing a field, or the
/// payload of one, holds what the field holds: a call through it is judged
/// by every function the program stores there.
#[test]
fn test_a_let_alias_in_an_arm_or_a_block_of_a_field_given_only_functions_that_return_is_accepted() {
    for code in nested_aliases("fn(n int) int: n + 1") {
        assert_heap_guard_output(&code, "7\npending\nflushed pending");
    }
}

#[test]
fn test_a_let_alias_in_an_arm_or_a_block_of_a_field_ever_given_a_function_that_exits_is_refused() {
    for code in nested_aliases("give_up") {
        assert_refused_naming(&code, "g(6)", &["'log'", "give_up", "exit"]);
    }
}

/// A class whose fields `f` and `h` are given a function that returns and
/// one that exits, with `main` reading them as `body` says while a
/// resource is live.
fn with_two_function_fields(body: &str) -> String {
    with_log(&format!(
        "{GIVE_UP}
class Step
    var f fn(int) int
    var h fn(int) int

fn main()
    var step = Step(f: fn(n int) int: n + 1, h: give_up)
{body}
    println(log.buf)"
    ))
}

/// Two arms each binding `g` to a different field: each `g` is the one its
/// arm binds, so the arm whose field holds a function that exits is
/// refused, naming it, and the other is not, whichever arm it is.
#[test]
fn test_a_let_alias_spelled_alike_in_two_arms_is_judged_by_its_own_field() {
    let arm = |field: &str| {
        let n = if field == "f" { 6 } else { 7 };
        format!("            let g = step.{field}\n            println(f\"{{g({n})}}\")")
    };
    for (first, second) in [("f", "h"), ("h", "f")] {
        let code = with_two_function_fields(&format!(
            "    let log = Log(buf: \"pending\")
    match bad_input()
        true
{}
        false
{}",
            arm(first),
            arm(second),
        ));
        let at = |marker: &str| code.lines().position(|line| line.contains(marker));
        let refused: Vec<(Option<usize>, String)> = (miri_check_json(&code).diagnostics)
            .into_iter()
            .filter(|d| d.code.as_deref() == Some(CODE))
            .map(|d| (d.line, d.message))
            .collect();
        let exiting = at("g(7)").map(|line| line + 1);
        assert!(
            refused.iter().all(|(line, _)| *line == exiting)
                && (refused.iter()).any(|(_, m)| m.contains("'log'") && m.contains("give_up")),
            "only the call through the field given give_up is refused:\n{code}\n{refused:#?}"
        );
    }
}

/// A `let` in an arm spelled like a `let` after the match leaves the latter
/// judged by its own value.
#[test]
fn test_a_let_after_a_match_spelled_like_a_let_in_an_arm_is_judged_by_its_own_value() {
    let code = with_two_function_fields(
        "    match bad_input()
        true: println(\"none\")
        false
            let g = step.h
            println(f\"{g(7)}\")
    let log = Log(buf: \"pending\")
    let g = step.f
    println(f\"{g(6)}\")",
    );
    assert_heap_guard_output(&code, "none\n7\npending\nflushed pending");
}

/// A `var` in an arm given the field's value and another function on one
/// path holds a value no pass follows where the paths meet.
#[test]
fn test_a_var_alias_in_an_arm_reassigned_on_one_path_is_a_value_no_pass_follows() {
    let code = with_function_field(
        "    let log = Log(buf: \"pending\")
    match bad_input()
        true
            var g = step.f
            if bad_input()
                g = fn(n int) int: n * 2
            println(f\"{g(6)}\")
        false: println(\"none\")",
    );
    assert_refused_naming(&code, "g(6)", &["'log'", "the function value 'g'"]);
}

/// A `let` in an arm naming a function is judged by that function's body.
#[test]
fn test_a_let_alias_in_an_arm_of_a_named_function_that_returns_is_accepted() {
    let code = with_log(
        "fn inc(n int) int
    return n + 1

fn main()
    let log = Log(buf: \"pending\")
    match bad_input()
        true
            let g = inc
            println(f\"{g(6)}\")
        false: println(\"none\")
    println(log.buf)",
    );
    assert_heap_guard_output(&code, "7\npending\nflushed pending");
}

/// A lambda stored into a field from a match arm, calling the arm's payload
/// binding, is judged by what the matched field holds.
fn lambda_stored_from_an_arm(stored: &str) -> String {
    with_log(&format!(
        "{GIVE_UP}
class Opt
    public var f (fn(int) int)?
    fn init()
        self.f = None

class Step
    var f fn(int) int

fn main()
    var opt = Opt()
    opt.f = Some({stored})
    var step = Step(f: fn(n int) int: n + 2)
    match opt.f
        Some(f)
            step.f = fn(n int) int: f(n)
        None: println(\"none\")
    let log = Log(buf: \"pending\")
    println(f\"{{step.f(6)}}\")
    println(log.buf)"
    ))
}

#[test]
fn test_a_lambda_stored_from_an_arm_calling_the_payload_given_only_functions_that_return_is_accepted(
) {
    let code = lambda_stored_from_an_arm("fn(n int) int: n + 1");
    assert_heap_guard_output(&code, "7\npending\nflushed pending");
}

#[test]
fn test_a_lambda_stored_from_an_arm_calling_the_payload_ever_given_a_function_that_exits_is_refused(
) {
    let code = lambda_stored_from_an_arm("give_up");
    assert_refused_naming(&code, "step.f(6)", &["'log'", "give_up", "exit"]);
}

/// A lambda stored back into the field whose payload it calls, or into a
/// field of the class whose field it calls, reaches the field again: the
/// field is judged by the other functions stored there.
#[test]
fn test_a_lambda_stored_into_the_field_it_calls_through_is_judged_by_the_other_stores() {
    let payload = with_optional_step(
        "    step.f = Some(fn(n int) int: n + 1)
    match step.f
        Some(f)
            step.f = Some(fn(n int) int: f(n) + 1)
        None: println(\"none\")
    let log = Log(buf: \"pending\")
    match step.f
        Some(f): println(f\"{f(6)}\")
        None: println(\"none\")",
    );
    assert_heap_guard_output(&payload, "8\npending\nflushed pending");
    let field = with_function_field(
        "    var other = Step(f: fn(n int) int: n + 2)
    step.f = fn(n int) int: other.f(n)
    let log = Log(buf: \"pending\")
    println(f\"{step.f(6)}\")",
    );
    assert_heap_guard_output(&field, "8\npending\nflushed pending");
}

/// `main` binding `name` to an `int` inside a match arm, a block of an
/// `if`, or as the arm's match binding, and reading it there: a binding
/// spelled `name` that is not in scope where `main` later reads `name`.
fn binding_elsewhere(name: &str) -> [String; 3] {
    [
        format!(
            "    match bad_input()
        true
            let {name} = 1
            println(f\"{{{name}}}\")
        false: println(\"none\")"
        ),
        format!(
            "    if bad_input()
        let {name} = 1
        println(f\"{{{name}}}\")"
        ),
        format!(
            "    let count int? = 1
    match count
        Some({name}): println(f\"{{{name}}}\")
        None: println(\"none\")"
        ),
    ]
}

/// A construction whose callee is spelled like a binding made elsewhere in
/// the body runs the class's `init`, which stores what it is handed: the
/// field holds the function that exits.
#[test]
fn test_a_construction_spelled_like_a_binding_elsewhere_stores_what_its_init_is_handed() {
    for elsewhere in &binding_elsewhere("Step")[..2] {
        let code = with_init_storing_its_parameter(&format!(
            "{elsewhere}
    let step = Step(give_up)"
        ));
        assert_refused_naming(&code, "step.f(6)", &["'log'", "'f'", "give_up", "exit"]);
    }
}

/// A class holding a function in its field `f`, built by a lambda in
/// `main`, after `elsewhere`, from the function `stored`.
fn built_by_a_lambda(elsewhere: &str, stored: &str) -> String {
    with_log(&format!(
        "{GIVE_UP}
fn twice(n int) int
    return n * 2

class Step
    var f fn(int) int

fn main()
{elsewhere}
    let make = fn() Step: Step(f: {stored})
    let step = make()
    let log = Log(buf: \"pending\")
    println(f\"{{step.f(6)}}\")
    println(log.buf)"
    ))
}

/// A class holding a function in its field `f`, which `main` sets, after
/// `elsewhere`, to the function `stored`.
fn stored_in_place(elsewhere: &str, stored: &str) -> String {
    with_log(&format!(
        "{GIVE_UP}
fn twice(n int) int
    return n * 2

class Step
    var f fn(int) int

fn main()
    var step = Step(f: fn(n int) int: n + 1)
{elsewhere}
    step.f = {stored}
    let log = Log(buf: \"pending\")
    println(f\"{{step.f(6)}}\")
    println(log.buf)"
    ))
}

/// A function stored by a name the body binds elsewhere is the function:
/// the field holds it.
#[test]
fn test_a_function_stored_by_a_name_spelled_like_a_binding_elsewhere_is_the_stored_function() {
    for elsewhere in binding_elsewhere("twice") {
        let code = stored_in_place(&elsewhere, "twice");
        assert_heap_guard_output(&code, "1\n12\npending\nflushed pending");
    }
    for elsewhere in binding_elsewhere("give_up") {
        let code = stored_in_place(&elsewhere, "give_up");
        assert_refused_naming(&code, "step.f(6)", &["'log'", "give_up", "exit"]);
    }
}

/// A lambda reading a function by a name the body around it binds
/// elsewhere reads the function: the field it builds holds that function.
#[test]
fn test_a_lambda_storing_a_function_spelled_like_a_binding_elsewhere_stores_the_function() {
    for elsewhere in binding_elsewhere("twice") {
        let code = built_by_a_lambda(&elsewhere, "twice");
        assert_heap_guard_output(&code, "1\n12\npending\nflushed pending");
    }
    for elsewhere in binding_elsewhere("give_up") {
        let code = built_by_a_lambda(&elsewhere, "give_up");
        assert_refused_naming(&code, "step.f(6)", &["'log'", "give_up", "exit"]);
    }
}

/// A function stored by a name a `let` in scope binds, while another `let`
/// spelled alike sits in an arm or a block, is the value of the `let` the
/// read names: the field holds it.
#[test]
fn test_a_function_stored_through_a_let_spelled_like_one_elsewhere_is_the_let_value() {
    for elsewhere in &binding_elsewhere("g")[..2] {
        let code = stored_in_place(&format!("    let g = twice\n{elsewhere}"), "g");
        assert_heap_guard_output(&code, "1\n12\npending\nflushed pending");
        let code = stored_in_place(&format!("    let g = give_up\n{elsewhere}"), "g");
        assert_refused_naming(&code, "step.f(6)", &["'log'", "give_up", "exit"]);
    }
}

/// A class whose field initializer binds `let g = {bound}` in a block and
/// then yields `then`, written with `g`, or else `otherwise`, built in
/// `main` as `body` says.
fn initializer_binding_g(
    field: &str,
    bound: &str,
    (then, otherwise): (&str, &str),
    body: &str,
) -> String {
    with_log(&format!(
        "{GIVE_UP}
fn twice(n int) int
    return n * 2

class Step
    var f fn(int) int
    fn init(f fn(int) int)
        self.f = f

class Holder
    var {field} = if bad_input()
        let g = {bound}
        {then}
    else
        {otherwise}

fn main()
{body}"
    ))
}

/// A call through a `let` a field initializer binds in a block runs the
/// function the `let` binds: a construction running the initializer ends
/// the process only where that function does.
#[test]
fn test_a_call_through_a_let_a_field_initializer_binds_runs_the_let_value() {
    let body = "    let log = Log(buf: \"pending\")
    let held = Holder()
    println(f\"{held.n}\")
    println(log.buf)";
    let code = initializer_binding_g("n int", "twice", ("g(6)", "0"), body);
    assert_heap_guard_output(&code, "12\npending\nflushed pending");
    let code = initializer_binding_g("n int", "give_up", ("g(6)", "0"), body);
    assert_refused_naming(&code, "Holder()", &["'log'", "give_up", "exit"]);
}

/// A construction in a field initializer handing a function by a `let` the
/// initializer binds in a block stores the function the `let` binds.
#[test]
fn test_a_construction_in_a_field_initializer_handed_a_let_stores_the_let_value() {
    let body = "    let fine = Step(fn(n int) int: n + 1)
    println(f\"{fine.f(1)}\")
    let step = Holder().inner
    let log = Log(buf: \"pending\")
    println(f\"{step.f(6)}\")
    println(log.buf)";
    let code = initializer_binding_g("inner Step", "give_up", ("Step(g)", "Step(twice)"), body);
    assert_refused_naming(&code, "step.f(6)", &["'log'", "'f'", "give_up", "exit"]);
    let code = initializer_binding_g("inner Step", "twice", ("Step(g)", "Step(twice)"), body);
    assert_heap_guard_output(&code, "2\n12\npending\nflushed pending");
}

/// A class whose `init` stores, in a block, a `let g = {bound}` declared
/// there over its parameter `g`, and the parameter elsewhere.
fn init_storing_a_let_over_its_parameter(bound: &str) -> String {
    with_log(&format!(
        "{GIVE_UP}
fn twice(n int) int
    return n * 2

class Step
    var f fn(int) int
    fn init(g fn(int) int)
        if bad_input()
            let g = {bound}
            self.f = g
        else
            self.f = g

fn main()
    let step = Step(twice)
    let log = Log(buf: \"pending\")
    println(f\"{{step.f(6)}}\")
    println(log.buf)"
    ))
}

/// An `init` storing a `let` spelled like its parameter stores the `let`'s
/// value there, not what the construction hands it.
#[test]
fn test_an_init_storing_a_let_spelled_like_its_parameter_stores_the_let_value() {
    let code = init_storing_a_let_over_its_parameter("twice");
    assert_heap_guard_output(&code, "12\npending\nflushed pending");
    let code = init_storing_a_let_over_its_parameter("give_up");
    assert_refused_naming(&code, "step.f(6)", &["'log'", "'f'", "give_up", "exit"]);
}
