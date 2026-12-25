// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Tests for the rule that no local owning a value whose release may run a
//! drop hook is live across a call that may end the process, re-derived from
//! the bodies alone. The mutation tests start from a program the type checker
//! accepts, a resource released with `drop()` before a helper that calls
//! `exit`, and delete that release: the body the type checker's refusal
//! keeps from ever being lowered.

use super::resource_transfers::Compiled;
use miri::mir::verify::verify_exit_live_resources;
use miri::mir::{Body, Local, StatementKind};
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

/// The local `main` binds as `name`.
fn local_named(body: &Body, name: &str) -> Local {
    let index = (body.local_decls.iter())
        .position(|decl| decl.name.as_deref() == Some(name))
        .unwrap_or_else(|| panic!("no local `{name}`"));
    Local(index)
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

/// The lines the rule reports over the program `source` compiles to, once
/// `mutate` has changed its `main`.
fn violations_after(source: &str, mutate: impl FnOnce(&mut Body)) -> Vec<String> {
    let mut compiled = Compiled::of(source);
    let main = (compiled.bodies.iter_mut())
        .find(|(name, _)| name.ends_with(".main") || name == "main")
        .map(|(_, body)| body)
        .expect("a main body");
    mutate(main);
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
