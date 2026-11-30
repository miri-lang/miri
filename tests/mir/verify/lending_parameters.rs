// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Tests for the rule that a function-typed parameter whose calls lend is
//! only ever called, every call through it lends those positions, and every
//! closure handed to it owns none of them.

use miri::mir::verify::{verify_value_calls, SlotBodies, VerificationViolation};
use miri::mir::{ArgMode, Operand, Place, Rvalue, Statement, StatementKind, TerminatorKind};
use miri::pipeline::Pipeline;
use miri::type_checker::context::TypeDefinition;
use miri::type_checker::utils::Instantiations;
use std::collections::HashMap;

const LENDING: &str = r#"
use system.collections.list

class Conn
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"closed {self.id}")

class Pool
    var items List<Conn>
    fn init()
        self.items = List<Conn>()
    fn add(c Conn)
        self.items.push(c)
    fn count(f fn(Conn) bool) int
        var n = 0
        for c in self.items
            if f(c): n += 1
        return n

fn is_first(c Conn) bool
    return c.id == 1

fn main()
    let pool = Pool()
    pool.add(Conn(1))
    let n = pool.count(fn(c Conn) bool: c.id > 0)
    let m = pool.count(is_first)
    println(f"{n} {m}")
"#;

/// The bodies the MIR passes leave for [`LENDING`], with its type table.
fn compiled() -> (
    Vec<(String, miri::mir::Body)>,
    HashMap<String, TypeDefinition>,
) {
    let pipeline = Pipeline::new();
    let (bodies, _) = pipeline
        .get_mir_program_with_rc(LENDING)
        .expect("the fixture compiles");
    let checked = pipeline
        .frontend_script(LENDING)
        .expect("the fixture type checks");
    (bodies, checked.type_checker.type_definitions().clone())
}

fn violations_in(
    bodies: &[(String, miri::mir::Body)],
    definitions: &HashMap<String, TypeDefinition>,
) -> Vec<(String, VerificationViolation)> {
    let slot_bodies = SlotBodies::new();
    verify_value_calls(bodies, definitions, (&Instantiations::new(), &slot_bodies))
}

/// Asserts `found` holds a violation in a body whose name contains `body`
/// and whose message contains `message`.
fn assert_reported(found: &[(String, VerificationViolation)], body: &str, message: &str) {
    let reported = (found.iter())
        .any(|(name, violation)| name.contains(body) && violation.to_string().contains(message));
    assert!(reported, "no `{message}` in `{body}`: {found:#?}");
}

/// The body of `Pool.count`.
fn count_body(bodies: &mut [(String, miri::mir::Body)]) -> &mut miri::mir::Body {
    (bodies.iter_mut())
        .find(|(name, _)| name.ends_with("Pool.count"))
        .map(|(_, body)| body)
        .expect("the body of `Pool.count`")
}

/// The modes of the call through `f` in `body`.
fn call_through_f(body: &mut miri::mir::Body) -> &mut Vec<ArgMode> {
    (body.basic_blocks.iter_mut())
        .filter_map(|block| block.terminator.as_mut())
        .find_map(|terminator| match &mut terminator.kind {
            TerminatorKind::Call {
                func: Operand::Copy(_) | Operand::Move(_),
                arg_modes,
                ..
            } => Some(arg_modes),
            _ => None,
        })
        .expect("the call through `f`")
}

const CONVENTION: &str = "against the value's convention";
const SIGNATURE: &str = "is a closure body whose convention owns the parameters";
const ESCAPES: &str = "reads it other than as a call's callee";

#[test]
fn control_the_lowered_fixture_lends_through_its_parameter() {
    let (mut bodies, definitions) = compiled();
    let count = count_body(&mut bodies);
    assert_eq!(count.signature.lent_value_params.len(), 1, "{count}");
    assert_ne!(call_through_f(count).first(), Some(&ArgMode::Owned));
    let found = violations_in(&bodies, &definitions);
    assert!(found.is_empty(), "{found:#?}");
}

#[test]
fn a_call_through_a_lending_parameter_handing_over_is_refused() {
    let (mut bodies, definitions) = compiled();
    let modes = call_through_f(count_body(&mut bodies));
    if modes.is_empty() {
        modes.push(ArgMode::Owned);
    } else {
        modes[0] = ArgMode::Owned;
    }
    assert_reported(
        &violations_in(&bodies, &definitions),
        "Pool.count",
        CONVENTION,
    );
}

#[test]
fn a_closure_handed_to_a_lending_parameter_owning_what_it_is_lent_is_refused() {
    let (mut bodies, definitions) = compiled();
    let (name, lambda) = (bodies.iter_mut())
        .find(|(name, body)| body.captures.closure.is_some() && name.contains("lambda"))
        .expect("the lambda's body");
    let name = name.clone();
    lambda.signature.kept_params = vec![false, true];
    assert_reported(&violations_in(&bodies, &definitions), &name, SIGNATURE);
}

#[test]
fn a_lending_parameter_read_other_than_as_a_callee_is_refused() {
    let (mut bodies, definitions) = compiled();
    let count = count_body(&mut bodies);
    let (&param, _) = (count.signature.lent_value_params.iter().next()).expect("a lent parameter");
    let ty = count.local_decls[param.0].ty.clone();
    let copy = count.new_local(miri::mir::LocalDecl::new(ty, count.span));
    count.basic_blocks[0].statements.push(Statement {
        kind: StatementKind::Assign(
            Place::new(copy),
            Rvalue::Use(Operand::Copy(Place::new(param))),
        ),
        span: count.span,
    });
    assert_reported(&violations_in(&bodies, &definitions), "Pool.count", ESCAPES);
}

#[test]
fn a_body_whose_lending_is_dropped_leaves_its_lent_closures_refused() {
    let (mut bodies, definitions) = compiled();
    let count = count_body(&mut bodies);
    count.signature.lent_value_params.clear();
    let found = violations_in(&bodies, &definitions);
    assert_reported(&found, "Pool.count", CONVENTION);
    assert_reported(&found, "lambda", SIGNATURE);
}
