// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Tests for the rule that no local owning a value whose release may run a
//! drop hook is live across a call that may end the process, re-derived from
//! the bodies alone. The mutation tests start from a program the type checker
//! accepts, a resource released with `drop()` before a helper that calls
//! `exit`, and delete that release: the body the type checker's refusal
//! keeps from ever being lowered. A generic body is checked at each copy the
//! program compiles: a value of its type parameter is a resource only at the
//! copies binding the parameter to one. A closure that takes over a
//! resource it captures holds it until the closure is released. A value a
//! call argument builds is the caller's until the call: handed over where the
//! callee keeps it, held to the end of the statement where the call lends it.
//! A value an operator operand builds is handed over where the operator's
//! method keeps it, and released once the operator answers where it lends it.

use super::resource_transfers::Compiled;
use miri::mir::verify::verify_exit_live_resources;
use miri::mir::{ArgMode, Body, Local, Operand, StatementKind, TerminatorKind};
use miri::type_checker::utils::ResourceTypes;

const RELEASED_FIRST: &str = r#"
use system.process

class Log
    var buf String
    fn drop(self)
        println(f"flushed {self.buf}")

fn finish(code int)
    exit(code)

fn main()
    let log = Log(buf: "pending")
    println(log.buf)
    log.drop()
    finish(0)
"#;

const EXITS_DIRECTLY: &str = r#"
use system.process

class Log
    var buf String
    fn drop(self)
        println(f"flushed {self.buf}")

fn main()
    let log = Log(buf: "pending")
    println(log.buf)
    log.drop()
    exit(0)
"#;

const RELEASED_IN_A_GENERIC_BODY: &str = r#"
use system.process

class Log
    var buf String
    fn drop(self)
        println(f"flushed {self.buf}")

fn finish<T>(x T)
    let done = x
    println("finished")

fn keep<T>(x T)
    let held = x
    finish(held)
    exit(0)

fn main()
    keep(1)
    let log = Log(buf: "pending")
    keep(log)
"#;

const CLOSURE_RELEASED_FIRST: &str = r#"
use system.process

class Log
    var buf String
    fn drop(self)
        println(f"flushed {self.buf}")

fn run(f fn())
    f()

fn main()
    let log = Log(buf: "pending")
    if log.buf.length() > 0
        let f = fn(): println(log.buf)
        run(f)
    else
        log.drop()
    exit(0)
"#;

const RELEASED_AT_A_JUMP: &str = r#"
use system.process

class Log
    var buf String
    fn drop(self)
        println(f"flushed {self.buf}")

fn run(f fn())
    f()

fn main()
    var i = 0
    while i < 3
        let l2 = Log(buf: "loop")
        i += 1
        if i == 2
            break
    for n in 0..3
        let held = Log(buf: "held")
        let f = fn(): println(held.buf)
        run(f)
        if n == 1
            continue
    exit(0)
"#;

const CLOSURE_LENT: &str = r#"
use system.process

class Log
    var buf String
    fn drop(self)
        println(f"flushed {self.buf}")

fn run(f fn())
    f()

fn main()
    let log = Log(buf: "pending")
    run(fn(): println(log.buf))
    log.drop()
    exit(0)
"#;

const KEPT_TEMPORARY: &str = r#"
use system.process

class Log
    var buf String
    fn drop(self)
        println(f"flushed {self.buf}")

fn sink(x Log)
    let held = x
    println(held.buf)

fn stop(x Log)
    sink(x)
    exit(1)

fn main()
    stop(Log(buf: "pending"))
"#;

const LENT_TEMPORARY: &str = r#"
use system.process

class Log
    var buf String
    fn drop(self)
        println(f"flushed {self.buf}")

fn show(x Log)
    println(x.buf)

fn main()
    show(Log(buf: "pending"))
    exit(1)
"#;

const OPERATOR_TEMPORARY: &str = r#"
use system.process

class Log
    var buf String
    fn equals(self, other Log) bool: return self.buf == other.buf
    fn drop(self)
        println(f"flushed {self.buf}")

fn make(buf String) Log
    return Log(buf: buf)

fn main()
    let same = make("a") == make("b")
    println(f"{same}")
    exit(1)
"#;

const KEPT_OPERAND: &str = r#"
use system.process

class Log implements Addable
    var buf String
    fn concat(self, other Log) Log
        let a = self
        let b = other
        a.drop()
        b.drop()
        exit(1)
        return Log(buf: "never")
    fn drop(self)
        println(f"flushed {self.buf}")

fn main()
    let joined = Log(buf: "a") + Log(buf: "b")
    println(joined.buf)
"#;

/// The local a body binds as `name`.
fn local_named(body: &Body, name: &str) -> Local {
    let index = (body.local_decls.iter())
        .position(|decl| decl.name.as_deref() == Some(name))
        .unwrap_or_else(|| panic!("no local `{name}`"));
    Local(index)
}

/// The local a body hands, as its first argument, to the function whose link
/// name ends with `callee`.
fn first_argument_to(body: &Body, callee: &str) -> Local {
    let suffix = format!(".{callee}");
    (body.basic_blocks.iter())
        .filter_map(|block| block.terminator.as_ref())
        .find_map(|terminator| {
            let TerminatorKind::Call { func, args, .. } = &terminator.kind else {
                return None;
            };
            let symbol = func.called_symbol()?;
            let named = symbol.link_name();
            (named.ends_with(&suffix) || named == callee).then(|| args.first()?.bare_local())?
        })
        .unwrap_or_else(|| panic!("a call of `{callee}` handing a local"))
}

/// Deletes every release of `local`: what `drop()` lowered to.
fn delete_releases(body: &mut Body, local: Local) {
    for block in &mut body.basic_blocks {
        block.statements.retain(|statement| {
            !matches!(
                &statement.kind,
                StatementKind::DecRef(place)
                | StatementKind::Dealloc(place)
                | StatementKind::StorageDead(place, _) if place.local == local
            )
        });
    }
}

/// Lends `local` to every call handing it over, as a call reading it only
/// does; with its end after the call deleted, the body still owns it there.
fn lend_instead_of_handing_over(body: &mut Body, local: Local) {
    for block in &mut body.basic_blocks {
        let Some(TerminatorKind::Call {
            args, arg_modes, ..
        }) = block.terminator.as_mut().map(|t| &mut t.kind)
        else {
            continue;
        };
        for (position, arg) in args.iter_mut().enumerate() {
            if arg.bare_local() != Some(local) {
                continue;
            }
            if let Operand::Move(place) = arg {
                *arg = Operand::Copy(place.clone());
            }
            if let Some(mode) = arg_modes.get_mut(position) {
                *mode = ArgMode::Borrowed;
            }
        }
    }
}

/// The lines the rule reports over the program `source` compiles to, once
/// `mutate` has changed its `main`.
fn violations_after(source: &str, mutate: impl FnOnce(&mut Body)) -> Vec<String> {
    violations_after_changing(source, "main", mutate)
}

/// The lines the rule reports over the program `source` compiles to, once
/// `mutate` has changed the body named `name`.
fn violations_after_changing(
    source: &str,
    name: &str,
    mutate: impl FnOnce(&mut Body),
) -> Vec<String> {
    let mut compiled = Compiled::of(source);
    let suffix = format!(".{name}");
    let changed = (compiled.bodies.iter_mut())
        .find(|(found, _)| found.ends_with(&suffix) || found == name)
        .map(|(_, body)| body)
        .unwrap_or_else(|| panic!("a body `{name}`"));
    mutate(changed);
    let checker = &compiled.checked.type_checker;
    let resources = ResourceTypes::of(
        checker.type_definitions(),
        checker.ownership_instantiations(),
    );
    verify_exit_live_resources(&compiled.bodies, String::clone, &resources)
        .into_iter()
        .map(|(name, violation)| format!("{name}: {violation}"))
        .collect()
}

#[test]
fn a_resource_released_before_a_call_that_may_end_the_process_passes() {
    assert_eq!(
        violations_after(RELEASED_FIRST, |_| {}),
        Vec::<String>::new()
    );
    assert_eq!(
        violations_after(EXITS_DIRECTLY, |_| {}),
        Vec::<String>::new()
    );
}

#[test]
fn a_resource_live_across_a_helper_that_exits_is_a_violation() {
    let found = violations_after(RELEASED_FIRST, |main| {
        let log = local_named(main, "log");
        delete_releases(main, log);
    });
    assert_eq!(found.len(), 1, "{found:#?}");
    assert!(found[0].contains("(log)"), "{found:#?}");
    assert!(found[0].contains("may end the process"), "{found:#?}");
}

#[test]
fn a_resource_live_across_exit_itself_is_a_violation() {
    let found = violations_after(EXITS_DIRECTLY, |main| {
        let log = local_named(main, "log");
        delete_releases(main, log);
    });
    assert_eq!(found.len(), 1, "{found:#?}");
    assert!(found[0].contains("(log)"), "{found:#?}");
}

#[test]
fn a_generic_binding_handed_on_before_the_exit_passes_at_every_copy() {
    assert_eq!(
        violations_after(RELEASED_IN_A_GENERIC_BODY, |_| {}),
        Vec::<String>::new()
    );
}

#[test]
fn a_generic_binding_live_across_exit_is_a_violation_at_the_copy_binding_a_resource() {
    let found = violations_after_changing(RELEASED_IN_A_GENERIC_BODY, "keep$Log", |keep| {
        let held = local_named(keep, "held");
        lend_instead_of_handing_over(keep, held);
        delete_releases(keep, held);
    });
    assert_eq!(found.len(), 1, "{found:#?}");
    assert!(found[0].contains("keep$Log"), "{found:#?}");
    assert!(found[0].contains("(held)"), "{found:#?}");
}

#[test]
fn a_generic_binding_live_across_exit_passes_at_a_hook_free_copy() {
    let found = violations_after_changing(RELEASED_IN_A_GENERIC_BODY, "keep$int", |keep| {
        let held = local_named(keep, "held");
        lend_instead_of_handing_over(keep, held);
        delete_releases(keep, held);
    });
    assert_eq!(found, Vec::<String>::new());
}

#[test]
fn a_closure_released_before_a_call_that_may_end_the_process_passes() {
    assert_eq!(
        violations_after(CLOSURE_RELEASED_FIRST, |_| {}),
        Vec::<String>::new()
    );
    assert_eq!(violations_after(CLOSURE_LENT, |_| {}), Vec::<String>::new());
}

#[test]
fn a_closure_holding_a_captured_resource_across_exit_is_a_violation() {
    let found = violations_after(CLOSURE_RELEASED_FIRST, |main| {
        let f = local_named(main, "f");
        delete_releases(main, f);
    });
    assert_eq!(found.len(), 1, "{found:#?}");
    assert!(found[0].contains("(f)"), "{found:#?}");
    assert!(found[0].contains("may end the process"), "{found:#?}");
}

#[test]
fn a_loop_body_binding_released_at_break_or_continue_passes() {
    assert_eq!(
        violations_after(RELEASED_AT_A_JUMP, |_| {}),
        Vec::<String>::new()
    );
}

#[test]
fn a_loop_body_binding_kept_past_break_is_a_violation() {
    let found = violations_after(RELEASED_AT_A_JUMP, |main| {
        let l2 = local_named(main, "l2");
        delete_releases(main, l2);
    });
    assert!(found.iter().any(|line| line.contains("(l2)")), "{found:#?}");
}

#[test]
fn a_closure_lent_to_a_call_leaves_the_resource_with_its_binding() {
    let found = violations_after(CLOSURE_LENT, |main| {
        let log = local_named(main, "log");
        delete_releases(main, log);
    });
    assert_eq!(found.len(), 1, "{found:#?}");
    assert!(found[0].contains("(log)"), "{found:#?}");
}

#[test]
fn a_value_built_for_a_callee_that_keeps_it_is_handed_over_before_the_exit() {
    assert_eq!(
        violations_after(KEPT_TEMPORARY, |_| {}),
        Vec::<String>::new()
    );
}

#[test]
fn a_value_built_for_a_callee_that_exits_and_lent_to_it_is_a_violation() {
    let found = violations_after(KEPT_TEMPORARY, |main| {
        let built = first_argument_to(main, "stop");
        lend_instead_of_handing_over(main, built);
    });
    assert_eq!(found.len(), 1, "{found:#?}");
    assert!(found[0].contains("may end the process"), "{found:#?}");
}

#[test]
fn a_value_built_for_a_lending_call_is_released_before_the_next_statement() {
    assert_eq!(
        violations_after(LENT_TEMPORARY, |_| {}),
        Vec::<String>::new()
    );
}

#[test]
fn a_value_built_for_a_lending_call_and_never_released_is_a_violation() {
    let found = violations_after(LENT_TEMPORARY, |main| {
        let built = first_argument_to(main, "show");
        delete_releases(main, built);
    });
    assert_eq!(found.len(), 1, "{found:#?}");
    assert!(found[0].contains("may end the process"), "{found:#?}");
}

#[test]
fn a_value_built_for_an_operator_is_released_once_the_operator_answers() {
    assert_eq!(
        violations_after(OPERATOR_TEMPORARY, |_| {}),
        Vec::<String>::new()
    );
}

#[test]
fn a_value_built_for_an_operator_and_never_released_is_a_violation() {
    let found = violations_after(OPERATOR_TEMPORARY, |main| {
        let built = first_argument_to(main, "equals");
        delete_releases(main, built);
    });
    assert_eq!(found.len(), 1, "{found:#?}");
    assert!(found[0].contains("may end the process"), "{found:#?}");
}

#[test]
fn a_value_built_for_an_operator_that_keeps_it_is_handed_over_before_the_exit() {
    assert_eq!(violations_after(KEPT_OPERAND, |_| {}), Vec::<String>::new());
}

#[test]
fn a_value_built_for_an_operator_that_exits_and_lent_to_it_is_a_violation() {
    let found = violations_after(KEPT_OPERAND, |main| {
        let built = first_argument_to(main, "concat");
        lend_instead_of_handing_over(main, built);
    });
    assert_eq!(found.len(), 1, "{found:#?}");
    assert!(found[0].contains("may end the process"), "{found:#?}");
}
