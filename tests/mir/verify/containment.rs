// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Tests for the rule that a call writing its receiver lends no value
//! containing that receiver's place.
//!
//! The caller calls the method `Node.reset`, which writes its receiver, on a
//! place of its local 1 and lends it another. An argument on the way to the
//! receiver, or naming it, is reported; a sibling, an element that may be the
//! same one, a value read before the call, and an argument of a method that
//! only reads are not.
//!
//! A resource has no value from before the call: lent beside a write of the
//! call that may release it, it is reported, whether the callee writes it
//! through an `out` argument or its receiver, or a closure it is handed does.

use crate::mir::analysis::heap_effects::{
    block, body_of, call_into, calling, copy, definitions, field, field_writing_method, holder,
    int_list, local, node, read_only_function, returning, span, store,
};
use miri::ast::types::TypeKind;
use miri::mir::place::{Bounds, PlaceElem};
use miri::mir::symbol::Symbol;
use miri::mir::terminator::ArgMode;
use miri::mir::type_facts::DropHookReach;
use miri::mir::verify::{verify_containment, VerificationViolation};
use miri::mir::{Body, Local, Operand, Place, Statement, TerminatorKind};
use miri::type_checker::utils::{Instantiations, ResourceTypes};

fn method(name: &str) -> Symbol {
    Symbol::method("Node", &[], name, &[])
}

fn call_method(name: &str, args: Vec<Operand>) -> TerminatorKind {
    call_into(Operand::function(method(name), span()), args, local(0), 1)
}

/// `main`, calling `Node.reset(receiver, lent)` after `setup`.
fn caller(receiver: Place, lent: Place, setup: Vec<Statement>) -> Body {
    body_of(
        &[TypeKind::Void, holder(), node(), holder(), TypeKind::Int],
        0,
        vec![
            block(
                setup,
                call_method("reset", vec![copy(receiver), copy(lent)]),
            ),
            returning(Vec::new()),
        ],
    )
}

fn found_in(program: Vec<(Symbol, Body)>) -> Vec<(Symbol, VerificationViolation)> {
    let definitions = definitions();
    let resources = ResourceTypes::of(&definitions, &Instantiations::new());
    let hooks = DropHookReach::new(&definitions, &resources);
    verify_containment(&program, Symbol::link_name, &hooks)
}

/// The findings for `main` beside `reset`, a method writing its receiver.
fn violations(main: Body) -> Vec<(Symbol, VerificationViolation)> {
    found_in(vec![
        (method("reset"), field_writing_method()),
        (method("main"), main),
    ])
}

fn element(index: usize, steps: &[PlaceElem]) -> Place {
    let mut projection = vec![PlaceElem::Index(Local(index), Bounds::Checked)];
    projection.extend_from_slice(steps);
    Place {
        local: Local(1),
        projection,
    }
}

#[test]
fn a_value_holding_the_written_receiver_is_reported() {
    let found = violations(caller(field(1, 0), local(1), Vec::new()));
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].0, method("main"));
    assert!(
        found[0].1.message.contains(
            "argument 1, `_1`, lends a value containing `_1.0`, the place the call writes"
        ),
        "{}",
        found[0].1.message
    );
}

#[test]
fn the_receiver_lent_to_its_own_method_is_reported() {
    for place in [local(1), field(1, 0)] {
        let found = violations(caller(place.clone(), place, Vec::new()));
        assert_eq!(found.len(), 1, "{found:?}");
    }
}

#[test]
fn a_sibling_and_a_part_of_the_receiver_are_not_reported() {
    for (receiver, lent) in [
        (field(1, 0), field(1, 1)),
        (local(1), field(1, 0)),
        (field(1, 0), local(3)),
    ] {
        let found = violations(caller(receiver, lent, Vec::new()));
        assert!(found.is_empty(), "{found:?}");
    }
}

/// A prefix is one whatever its indexes; two elements are siblings even at
/// one index, since each argument is the element from before the call.
#[test]
fn an_element_holding_the_receiver_is_reported_and_an_equal_element_is_not() {
    let below = element(2, &[PlaceElem::Field(0)]);
    let found = violations(caller(below, element(4, &[]), Vec::new()));
    assert_eq!(found.len(), 1, "{found:?}");
    for lent in [2, 4] {
        let found = violations(caller(element(2, &[]), element(lent, &[]), Vec::new()));
        assert!(found.is_empty(), "{found:?}");
    }
}

#[test]
fn a_temp_stands_for_the_place_the_block_copied_it_from() {
    let setup = vec![store(local(2), field(1, 0)), store(local(3), local(1))];
    let found = violations(caller(local(2), local(3), setup));
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].1.message.contains("`_1`"),
        "{}",
        found[0].1.message
    );
}

/// A temp written again after it was copied stands for what it holds at the
/// call, and a chain of copies is followed in the order it ran.
#[test]
fn a_temp_is_followed_by_its_last_copy() {
    let setup = vec![
        store(local(3), local(1)),
        store(local(3), field(1, 1)),
        store(local(2), local(3)),
    ];
    let found = violations(caller(field(1, 0), local(2), setup));
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn a_named_value_read_before_the_call_is_not_reported() {
    let mut main = caller(field(1, 0), local(3), vec![store(local(3), local(1))]);
    main.local_decls[3].name = Some("before".into());
    let found = violations(main);
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn a_method_that_only_reads_is_not_reported() {
    let found = found_in(vec![
        (method("reset"), read_only_function()),
        (method("main"), caller(field(1, 0), local(1), Vec::new())),
    ]);
    assert!(found.is_empty(), "{found:?}");
}

/// `fn reset(self, other)`: calls `inner` on a field of its receiver.
fn writing_through_another_method() -> Body {
    let mut body = calling(
        &[TypeKind::Void, holder(), holder()],
        2,
        call_method("inner", vec![copy(field(1, 0))]),
    );
    body.signature.receiver = Some(Local(1));
    body
}

#[test]
fn a_method_writing_through_a_method_it_calls_on_its_receiver_is_reported() {
    let program = |inner: Body| {
        vec![
            (method("reset"), writing_through_another_method()),
            (method("inner"), inner),
            (method("main"), caller(field(1, 0), local(1), Vec::new())),
        ]
    };
    let found = found_in(program(field_writing_method()));
    assert_eq!(found.len(), 1, "{found:?}");
    let found = found_in(program(read_only_function()));
    assert!(found.is_empty(), "{found:?}");
}

/// An `out` argument is held to the rules of taking a place instead.
#[test]
fn an_out_argument_is_left_to_its_own_rule() {
    let mut main = caller(field(1, 0), local(1), Vec::new());
    let terminator = main.basic_blocks[0].terminator.as_mut();
    let Some(TerminatorKind::Call { arg_modes, .. }) = terminator.map(|t| &mut t.kind) else {
        panic!("the first block ends in the call");
    };
    *arg_modes = vec![ArgMode::Borrowed, ArgMode::Out];
    let found = violations(main);
    assert!(found.is_empty(), "{found:?}");
}

/// An operator reads both its operands as they were before it.
#[test]
fn a_method_an_operator_runs_is_not_reported() {
    let main = body_of(
        &[TypeKind::Void, int_list(), node()],
        0,
        vec![
            block(
                Vec::new(),
                call_method("equals", vec![copy(local(1)), copy(local(1))]),
            ),
            returning(Vec::new()),
        ],
    );
    let found = found_in(vec![
        (method("equals"), field_writing_method()),
        (method("main"), main),
    ]);
    assert!(found.is_empty(), "{found:?}");
}

/// A resource of resources, a function for each way a call writes one, and
/// `main`.
const RESOURCES: &str = r#"
class Node
    public var val int
    fn drop()
        println(f"drop {self.val}")

class Probe
    public var held Node
    public var other Node

    fn reset(v int)
        self.held = Node(v)

    fn swapped(n Node)
        self.held = Node(n.val)

fn probe() Probe
    return Probe(held: Node(1), other: Node(2))

fn fill(d out Node, n Node)
    d = Node(n.val)

fn calls(f fn(), n Node)
    f()
    println(f"{n.val}")

fn main()
"#;

/// What the check finds in [`RESOURCES`] with `main` after reference
/// counting, `amend` applied to the arguments of the call of `callee` first.
fn found_in_resources(main: &str, callee: &str, amend: impl Fn(&mut Vec<Operand>)) -> Vec<String> {
    let (mut bodies, _) = miri::pipeline::Pipeline::new()
        .get_mir_program_with_rc(&format!("{RESOURCES}{main}"))
        .expect("the program compiles");
    let mut amended = 0;
    let blocks = (bodies.iter_mut())
        .filter(|(name, _)| name == "main")
        .flat_map(|(_, body)| &mut body.basic_blocks);
    for data in blocks {
        let terminator = data
            .terminator
            .as_mut()
            .map(|terminator| &mut terminator.kind);
        let Some(TerminatorKind::Call { func, args, .. }) = terminator else {
            continue;
        };
        if (func.called_symbol()).is_some_and(|symbol| symbol.to_string().ends_with(callee)) {
            amend(args);
            amended += 1;
        }
    }
    assert_eq!(amended, 1, "main calls {callee} once");
    let (_, main) = (bodies.iter().find(|(name, _)| name == "main")).expect("main");
    let hooks = DropHookReach::new(main.rc_classifier.definitions(), &main.resource_types);
    (verify_containment(&bodies, String::clone, &hooks).into_iter())
        .map(|(name, violation)| format!("{name}: {}", violation.message))
        .collect()
}

/// Lends, as the second argument, the field `held` of the value the program
/// binds `p` to.
fn lend_held(args: &mut [Operand]) {
    args[1] = copy(field(2, 0));
}

#[test]
fn a_resource_lent_beside_a_write_that_may_release_it_is_reported() {
    for (main, callee) in [
        ("    var p = probe()\n    p.swapped(p.other)\n", "swapped"),
        (
            "    var p = probe()\n    fill(out p.held, p.other)\n",
            "fill",
        ),
        (
            "    var p = probe()\n    calls(fn(): p.reset(1), p.other)\n",
            "calls",
        ),
    ] {
        let found = found_in_resources(main, callee, |_| {});
        assert!(found.is_empty(), "{main}: {found:?}");
        let found = found_in_resources(main, callee, |args| lend_held(args));
        assert_eq!(found.len(), 1, "{main}: {found:?}");
        assert!(
            found[0].contains("a resource, is lent to a call that overwrites"),
            "{found:?}"
        );
    }
}

/// Two elements are two places only at two different constant indexes.
#[test]
fn a_resource_at_an_index_that_may_be_the_written_one_is_reported() {
    let main = "    var ps = [probe(), probe()]\n    fill(out ps[0].held, ps[1].held)\n";
    let found = found_in_resources(main, "fill", |_| {});
    assert!(found.is_empty(), "{found:?}");
    let found = found_in_resources(main, "fill", |args| args[1] = args[0].clone());
    assert_eq!(found.len(), 1, "{found:?}");
}
