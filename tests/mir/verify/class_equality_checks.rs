// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Tests for the rule that an `equals` reached through its vtable slot on a
//! value held at a class other classes extend runs only behind the true edge
//! of a runtime class comparison of its receiver and argument.
//!
//! The accepted body is the one the compiler lowers for `x == y`; each
//! refusal mutates it, removing the comparison or the edge it guards.

use miri::ast::types::TypeKind;
use miri::mir::dispatch::VtableLayout;
use miri::mir::verify::{verify_class_equality_checks, EqualityParameters};
use miri::mir::{Body, Operand, Rvalue, Statement, StatementKind, TerminatorKind};
use miri::pipeline::Pipeline;
use miri::type_checker::context::TypeDefinition;
use std::collections::HashMap;

const SOURCE: &str = r#"
class Named implements Equatable
    var name String
    fn init(name String)
        self.name = name

class Tagged extends Named
    var tag int
    fn init(name String, tag int)
        super.init(name)
        self.tag = tag

fn main()
    let x Named = Tagged("a", 1)
    let y Named = Named("a")
    println(f"{x == y}")
"#;

/// The body of `main` and the program's type table.
fn lowered() -> (Body, HashMap<String, TypeDefinition>) {
    lowered_from(SOURCE)
}

/// The body of `main` `source` lowers to and the program's type table.
fn lowered_from(source: &str) -> (Body, HashMap<String, TypeDefinition>) {
    let pipeline = Pipeline::new();
    let body = (pipeline.get_mir_bodies_with_rc(source))
        .expect("pipeline should lower the program")
        .into_iter()
        .find(|(symbol, _)| symbol.ends_with("main"))
        .map(|(_, body)| body)
        .expect("the program has a main");
    let result = (pipeline.get_lowered_result(source)).expect("pipeline should lower the program");
    (body, result.type_checker.type_definitions().clone())
}

/// How many calls through a vtable slot `body` makes.
fn virtual_call_count(body: &Body) -> usize {
    (body.basic_blocks.iter())
        .filter_map(|block| block.terminator.as_ref())
        .filter(|terminator| matches!(terminator.kind, TerminatorKind::VirtualCall { .. }))
        .count()
}

fn violations(body: &Body, definitions: &HashMap<String, TypeDefinition>) -> usize {
    let layout = VtableLayout::of(definitions);
    let parameters = EqualityParameters::of(definitions);
    verify_class_equality_checks(body, &parameters, &layout).len()
}

/// The index of the block ending in the switch on the runtime class
/// comparison.
fn checking_block(body: &Body) -> usize {
    (body.basic_blocks.iter())
        .position(|block| {
            block.statements.iter().any(|statement| {
                matches!(
                    statement.kind,
                    StatementKind::Assign(_, Rvalue::SameClass(..))
                )
            })
        })
        .expect("the comparison checks the runtime classes")
}

#[test]
fn a_virtual_equals_behind_the_true_edge_of_a_class_check_is_accepted() {
    let (body, definitions) = lowered();
    assert_eq!(violations(&body, &definitions), 0);
}

#[test]
fn a_virtual_equals_whose_class_check_was_removed_is_refused() {
    let (mut body, definitions) = lowered();
    let block = checking_block(&body);
    body.basic_blocks[block].statements.retain(|statement| {
        !matches!(
            statement.kind,
            StatementKind::Assign(_, Rvalue::SameClass(..))
        )
    });
    assert_eq!(violations(&body, &definitions), 1);
}

#[test]
fn a_virtual_equals_reached_past_the_class_check_is_refused() {
    let (mut body, definitions) = lowered();
    let block = checking_block(&body);
    let terminator = body.basic_blocks[block]
        .terminator
        .as_mut()
        .expect("the checking block ends");
    let TerminatorKind::SwitchInt { targets, .. } = &terminator.kind else {
        panic!("the class check ends in a switch: {terminator:?}");
    };
    let on_true = targets[0].1;
    terminator.kind = TerminatorKind::Goto { target: on_true };
    assert_eq!(violations(&body, &definitions), 1);
}

#[test]
fn a_virtual_equals_behind_a_check_of_other_places_is_refused() {
    let (mut body, definitions) = lowered();
    let block = checking_block(&body);
    for statement in &mut body.basic_blocks[block].statements {
        if let StatementKind::Assign(_, Rvalue::SameClass(left, right)) = &mut statement.kind {
            *right = left.clone();
        }
    }
    assert_eq!(violations(&body, &definitions), 1);
}

#[test]
fn a_virtual_method_named_equals_taking_an_int_needs_no_class_check() {
    let (body, definitions) = lowered_from(
        r#"
class P
    var a int
    fn init(a int)
        self.a = a
    fn equals(other int) bool
        return self.a == other

class S extends P
    var b int
    fn init(a int, b int)
        super.init(a)
        self.b = b
    fn equals(other int) bool
        return self.b == other

fn main()
    let s P = S(1, 2)
    let n = 2
    println(f"{s.equals(n)}")
"#,
    );
    assert_eq!(virtual_call_count(&body), 1, "the call reads the slot");
    assert_eq!(violations(&body, &definitions), 0);
}

/// The body `source` lowers whose symbol ends with `suffix`, and the
/// program's type table.
fn body_ending(source: &str, suffix: &str) -> (Body, HashMap<String, TypeDefinition>) {
    let pipeline = Pipeline::new();
    let body = (pipeline.get_mir_bodies_with_rc(source))
        .expect("pipeline should lower the program")
        .into_iter()
        .find(|(symbol, _)| symbol.ends_with(suffix))
        .map(|(_, body)| body)
        .unwrap_or_else(|| panic!("the program lowers a body ending with {suffix}"));
    let result = (pipeline.get_lowered_result(source)).expect("pipeline should lower the program");
    (body, result.type_checker.type_definitions().clone())
}

const MAP_OF_BASE_VALUES: &str = r#"
use system.collections.map

class Named implements Equatable, Hashable
    var name String
    fn init(name String)
        self.name = name

class Tagged extends Named
    var tag int
    fn init(name String, tag int)
        super.init(name)
        self.tag = tag

fn main()
    var m = Map<String, Named>()
    m["k"] = Tagged("a", 1)
    var m2 = Map<String, Named>()
    m2["k"] = Named("a")
    println(f"{m == m2}")
"#;

#[test]
fn an_equals_passed_a_copy_of_the_compared_values_is_accepted() {
    let (body, definitions) = body_ending(MAP_OF_BASE_VALUES, "Map$String$Named.equals");
    assert_eq!(violations(&body, &definitions), 0);
}

const NARROWED_AT_A_BOUND: &str = r#"
class Named
    var name String
    fn init(name String)
        self.name = name
    public fn equals(other Named) bool
        return self.name == other.name
    public fn hash() int
        return self.name.hash()

class Tagged extends Named
    var tag int
    fn init(name String, tag int)
        super.init(name)
        self.tag = tag
    public fn equals(other Self) bool
        return super.equals(other) and self.tag == other.tag
    public fn hash() int
        return super.hash()

fn eq<T extends Named>(a T, b Named) bool
    return a.equals(b)

fn main()
    let r = eq(Tagged("a", 1), Named("a"))
    println(f"{r}")
"#;

#[test]
fn a_direct_call_of_a_narrowed_equals_without_a_class_check_is_refused() {
    let (mut body, definitions) = body_ending(NARROWED_AT_A_BOUND, "eq$Tagged");
    assert_eq!(
        violations(&body, &definitions),
        0,
        "the lowered body is checked"
    );
    let block = checking_block(&body);
    body.basic_blocks[block].statements.retain(|statement| {
        !matches!(
            statement.kind,
            StatementKind::Assign(_, Rvalue::SameClass(..))
        )
    });
    assert_eq!(violations(&body, &definitions), 1);
}

/// Removes every runtime class comparison from `body`.
fn remove_class_checks(body: &mut Body) {
    for block in &mut body.basic_blocks {
        block.statements.retain(|statement| {
            !matches!(
                statement.kind,
                StatementKind::Assign(_, Rvalue::SameClass(..))
            )
        });
    }
}

/// The index of the block ending in the call through a vtable slot.
fn virtual_call_block(body: &Body) -> usize {
    (body.basic_blocks.iter())
        .position(|block| {
            (block.terminator.as_ref()).is_some_and(|terminator| {
                matches!(terminator.kind, TerminatorKind::VirtualCall { .. })
            })
        })
        .expect("the body calls through a vtable slot")
}

#[test]
fn a_copy_of_the_argument_written_again_after_the_class_check_is_refused() {
    let (mut body, definitions) = body_ending(MAP_OF_BASE_VALUES, "Map$String$Named.equals");
    let block = virtual_call_block(&body);
    let TerminatorKind::VirtualCall { args, .. } = &body.basic_blocks[block]
        .terminator
        .as_ref()
        .expect("the block ends in the call")
        .kind
    else {
        panic!("the block ends in a call through a vtable slot");
    };
    let receiver = args[0].place().expect("the receiver is a place").clone();
    let copy = args[1].place().expect("the argument is a place").clone();
    let statements = &mut body.basic_blocks[block].statements;
    let template = statements
        .iter()
        .find(|statement| statement.written_place() == Some(&copy))
        .expect("the argument is a copy written in the call block")
        .clone();
    statements.push(Statement {
        kind: StatementKind::Assign(copy, Rvalue::Use(Operand::Copy(receiver))),
        span: template.span,
    });
    assert_eq!(violations(&body, &definitions), 1);
}

#[test]
fn an_equals_on_a_receiver_whose_class_cannot_be_read_is_refused() {
    let (mut body, definitions) = lowered();
    let block = virtual_call_block(&body);
    let TerminatorKind::VirtualCall { args, .. } = &body.basic_blocks[block]
        .terminator
        .as_ref()
        .expect("the block ends in the call")
        .kind
    else {
        panic!("the block ends in a call through a vtable slot");
    };
    let receiver = args[0].place().expect("the receiver is a place").local;
    body.local_decls[receiver.0].ty.kind = TypeKind::Int;
    assert_eq!(violations(&body, &definitions), 1);
}

const ELEMENTS_OF_A_BASE: &str = r#"
use system.collections.set

class Named implements Equatable, Hashable
    var name String
    fn init(name String)
        self.name = name

class Tagged extends Named
    var tag int
    fn init(name String, tag int)
        super.init(name)
        self.tag = tag

fn main()
    let s Set<Named> = {Named("a")}
    let t Named = Tagged("a", 1)
    println(f"{s.contains(t)}")
"#;

#[test]
fn an_element_equality_body_without_its_class_check_is_refused() {
    let (mut body, definitions) = body_ending(ELEMENTS_OF_A_BASE, "Named.$equals");
    assert_eq!(
        violations(&body, &definitions),
        0,
        "the lowered body is checked"
    );
    remove_class_checks(&mut body);
    assert_eq!(violations(&body, &definitions), 1);
}

#[test]
fn a_written_equals_call_without_its_class_check_is_refused() {
    let (mut body, definitions) = lowered_from(
        r#"
class Named implements Equatable
    var name String
    fn init(name String)
        self.name = name

class Tagged extends Named
    var tag int
    fn init(name String, tag int)
        super.init(name)
        self.tag = tag

fn main()
    let x Named = Tagged("a", 1)
    let y Named = Named("a")
    println(f"{x.equals(y)}")
"#,
    );
    assert_eq!(
        violations(&body, &definitions),
        0,
        "the lowered body is checked"
    );
    remove_class_checks(&mut body);
    assert_eq!(violations(&body, &definitions), 1);
}

#[test]
fn an_equals_on_copies_of_two_fields_behind_their_class_check_is_accepted() {
    let (body, definitions) = lowered_from(
        r#"
class P implements Equatable, Hashable
    var a int
    fn init(a int)
        self.a = a

class S extends P
    var b String
    fn init(a int, b String)
        super.init(a)
        self.b = b

class H implements Equatable
    var p P
    fn init(p P)
        self.p = p

fn main()
    let h1 = H(P(1))
    let h2 = H(S(1, "b"))
    println(f"{h1.p == h2.p}")
"#,
    );
    assert_eq!(virtual_call_count(&body), 1, "the call reads the slot");
    assert_eq!(violations(&body, &definitions), 0);
}

#[test]
fn a_hash_through_its_vtable_slot_needs_no_class_check() {
    let (body, definitions) = lowered_from(
        r#"
class Named implements Equatable, Hashable
    var name String
    fn init(name String)
        self.name = name

class Tagged extends Named
    var tag int
    fn init(name String, tag int)
        super.init(name)
        self.tag = tag

fn main()
    let x Named = Tagged("a", 1)
    println(f"{x.hash()}")
"#,
    );
    assert_eq!(virtual_call_count(&body), 1, "the call reads the slot");
    assert_eq!(violations(&body, &definitions), 0);
}

/// The shared drop hook of `Pair` reads `T` open. It is compiled because
/// `filled`, called on a value nothing named an argument of, is compiled at
/// Slot's open parameter, where it holds a `Slot<T>` whose `Pair<T>` Pair's
/// shared thunk releases.
#[test]
fn an_equals_in_a_body_shared_by_every_instantiation_is_not_judged() {
    let (body, definitions) = body_ending(
        r#"
use system.io
use system.ops

class Pair<T implements Equatable>
    var a T
    var b T

    fn drop()
        println(f"dropped {self.a.equals(self.b)}")

enum Slot<T implements Equatable>
    Empty
    Full(Pair<T>)

    fn filled() bool
        match self
            Slot.Empty: return false
            Slot.Full(_): return true

fn main()
    let s = Pair<String>(a: "x", b: "y")
    let e = Slot.Empty
    println(f"{e.filled()}")
    println("live")
"#,
        "miri.Pair.drop",
    );
    assert_eq!(
        virtual_call_count(&body),
        1,
        "the call reads the trait's slot"
    );
    assert_eq!(violations(&body, &definitions), 0);
}
