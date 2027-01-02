// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Tests for the rule that a runtime entry point writes a collection in place
//! only where every path to the write made it the program's own.
//!
//! Each shape the lowering emits appears twice: once as lowering writes it,
//! with nothing reported, and once with the step that made the write safe
//! removed or undone, with one finding naming the written place and the entry
//! point.

use crate::mir::utils::{runtime_callee, runtime_callee_stating};
use miri::ast::common::MemberVisibility;
use miri::ast::literal::{IntegerLiteral, Literal};
use miri::ast::type_arguments::{TypeArgKind, TypeArgument};
use miri::ast::types::{Type, TypeKind};
use miri::error::syntax::Span;
use miri::mir::block::{BasicBlock, BasicBlockData};
use miri::mir::facts::OwnershipFacts;
use miri::mir::place::PlaceElem;
use miri::mir::rc::RcClassifier;
use miri::mir::symbol::Symbol;
use miri::mir::verify::{verify_unshared_writes, VerificationViolation};
use miri::mir::{
    AggregateKind, BinOp, Body, Constant, Discriminant, ExecutionModel, Local, LocalDecl, Operand,
    Place, Rvalue, Statement, StatementKind, Terminator, TerminatorKind,
};
use miri::runtime_effects::ParamUse;
use miri::runtime_fns::rt;
use miri::type_checker::context::{
    ClassDefinition, EnumDefinition, FieldInfo, StructDefinition, TypeDefinition,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

fn span() -> Span {
    Span::new(0, 0)
}

fn ty(kind: TypeKind) -> Type {
    Type::new(kind, span())
}

fn type_expr(kind: TypeKind) -> TypeArgument {
    TypeArgument::new(0, TypeArgKind::Type(Box::new(ty(kind)), false), span())
}

fn int() -> TypeKind {
    TypeKind::Int
}

fn list_of(element: TypeKind) -> TypeKind {
    TypeKind::List(Box::new(type_expr(element)))
}

fn list() -> TypeKind {
    list_of(int())
}

/// Sixteen ints: beside a list they make a value too large to hold in place.
fn sixteen_ints() -> TypeKind {
    TypeKind::Tuple(vec![type_expr(int()); 16])
}

/// `([int], <sixteen ints>)`, a tuple held as one counted block.
fn list_pair() -> TypeKind {
    TypeKind::Tuple(vec![type_expr(list()), type_expr(sixteen_ints())])
}

/// `Map<int, ([int], <sixteen ints>)>`.
fn map_of_pairs() -> TypeKind {
    TypeKind::Map(Box::new(type_expr(int())), Box::new(type_expr(list_pair())))
}

fn map_of_lists() -> TypeKind {
    TypeKind::Map(Box::new(type_expr(int())), Box::new(type_expr(list())))
}

fn array() -> TypeKind {
    let size = miri::ast::type_arguments::value_argument(3);
    TypeKind::Array(Box::new(type_expr(int())), Box::new(size))
}

/// `struct Bag` holding one list of ints beside sixteen ints: one counted
/// block.
fn bag() -> TypeKind {
    TypeKind::Custom("Bag".to_string(), None)
}

/// `struct Pouch` holding one list of ints: the list's pointer, held in
/// place.
fn pouch() -> TypeKind {
    TypeKind::Custom("Pouch".to_string(), None)
}

/// `class Crate` holding one list of ints.
fn crate_class() -> TypeKind {
    TypeKind::Custom("Crate".to_string(), None)
}

/// A type the program does not define, so its release may run a drop hook.
fn hooked() -> TypeKind {
    TypeKind::Custom("Resource".to_string(), None)
}

fn definitions() -> HashMap<String, TypeDefinition> {
    let items = ("items".to_string(), ty(list()), MemberVisibility::Public);
    let wide = (
        "wide".to_string(),
        ty(sixteen_ints()),
        MemberVisibility::Public,
    );
    let struct_of = |fields| StructDefinition {
        fields,
        generics: None,
        module: "test".to_string(),
    };
    let pouch = struct_of(vec![items.clone()]);
    let bag = struct_of(vec![items, wide]);
    let items = FieldInfo {
        ty: ty(list()),
        mutable: true,
        visibility: MemberVisibility::Public,
        initializer: None,
    };
    let crate_class = ClassDefinition {
        name: "Crate".to_string(),
        generics: None,
        base_class: None,
        base_class_args: None,
        traits: Vec::new(),
        trait_args: HashMap::new(),
        fields: vec![("items".to_string(), items)],
        methods: BTreeMap::new(),
        module: "test".to_string(),
        is_abstract: false,
        runtime_settled_methods: BTreeSet::new(),
        has_equality: false,
    };
    let label = EnumDefinition {
        variants: miri::type_checker::enum_variants::EnumVariants::from([
            ("Blank".to_string(), Vec::new()),
            ("Named".to_string(), vec![ty(list())]),
        ]),
        generics: None,
        methods: BTreeMap::new(),
        module: "test".to_string(),
        must_use: false,
        non_exhaustive: false,
    };
    HashMap::from([
        ("Bag".to_string(), TypeDefinition::Struct(bag)),
        ("Pouch".to_string(), TypeDefinition::Struct(pouch)),
        ("Crate".to_string(), TypeDefinition::Class(crate_class)),
        ("Label".to_string(), TypeDefinition::Enum(label)),
    ])
}

/// A body whose local `i` has kind `kinds[i]`; local 0 is the return slot.
fn body_of(kinds: &[TypeKind], arg_count: usize, blocks: Vec<BasicBlockData>) -> Body {
    let mut body = Body::new(arg_count, span(), ExecutionModel::Cpu);
    for kind in kinds {
        body.new_local(LocalDecl::new(ty(kind.clone()), span()));
    }
    body.basic_blocks = blocks;
    body.rc_classifier = RcClassifier::new(Rc::new(definitions()));
    body
}

fn local(index: usize) -> Place {
    Place::new(Local(index))
}

fn field(index: usize, at: usize) -> Place {
    Place {
        local: Local(index),
        projection: vec![PlaceElem::Field(at)],
    }
}

fn element(index: usize, by: usize) -> Place {
    Place {
        local: Local(index),
        projection: vec![PlaceElem::index(Local(by))],
    }
}

fn constant(value: i64) -> Operand {
    Operand::Constant(Box::new(Constant {
        span: span(),
        ty: ty(int()),
        literal: Literal::Integer(IntegerLiteral::I64(value)),
    }))
}

fn statement(kind: StatementKind) -> Statement {
    Statement { kind, span: span() }
}

fn assign(dest: Place, rvalue: Rvalue) -> Statement {
    statement(StatementKind::Assign(dest, rvalue))
}

fn move_into(dest: usize, source: usize) -> Statement {
    assign(local(dest), Rvalue::Use(Operand::Move(local(source))))
}

fn copy_into(dest: usize, source: usize) -> Statement {
    assign(local(dest), Rvalue::Use(Operand::Copy(local(source))))
}

fn set(dest: usize, value: i64) -> Statement {
    assign(local(dest), Rvalue::Use(constant(value)))
}

fn retain(place: Place) -> Statement {
    statement(StatementKind::IncRef(place))
}

fn release(place: Place) -> Statement {
    statement(StatementKind::DecRef(place))
}

fn block(statements: Vec<Statement>, kind: TerminatorKind) -> BasicBlockData {
    BasicBlockData {
        statements,
        terminator: Some(Terminator { kind, span: span() }),
        is_cleanup: false,
    }
}

fn returning(statements: Vec<Statement>) -> BasicBlockData {
    block(statements, TerminatorKind::Return)
}

fn goto(target: usize) -> TerminatorKind {
    TerminatorKind::Goto {
        target: BasicBlock(target),
    }
}

/// `switchInt(answer) -> [0: no, otherwise: yes]`.
fn branch(answer: usize, no: usize, yes: usize) -> TerminatorKind {
    TerminatorKind::SwitchInt {
        discr: Operand::Copy(local(answer)),
        targets: vec![(Discriminant::from(0), BasicBlock(no))],
        otherwise: BasicBlock(yes),
    }
}

fn call(func: Operand, args: Vec<Operand>, dest: Place, target: usize) -> TerminatorKind {
    TerminatorKind::Call {
        func,
        args,
        arg_modes: Vec::new(),
        arg_handles: Vec::new(),
        flags: miri::mir::CallFlags::default(),
        destination: dest,
        target: Some(BasicBlock(target)),
    }
}

fn runtime(name: &str, args: Vec<Operand>, dest: usize, target: usize) -> TerminatorKind {
    let callee = if name == UNKNOWN {
        runtime_callee_stating(name, vec![ParamUse::Writes])
    } else {
        runtime_callee(name)
    };
    call(Operand::runtime(callee, span()), args, local(dest), target)
}

/// A call to a function of the program, handed `args`.
fn program(args: Vec<Operand>, dest: usize, target: usize) -> TerminatorKind {
    call(
        Operand::function(Symbol::entry(), span()),
        args,
        local(dest),
        target,
    )
}

fn copy(place: Place) -> Operand {
    Operand::Copy(place)
}

fn moved(place: Place) -> Operand {
    Operand::Move(place)
}

/// `push(place, 7)`.
fn push(place: Place, dest: usize, target: usize) -> TerminatorKind {
    runtime(rt::LIST_PUSH, vec![copy(place), constant(7)], dest, target)
}

fn findings(body: &Body) -> Vec<VerificationViolation> {
    verify_unshared_writes(body, &OwnershipFacts::default())
}

/// Asserts `body` has exactly one finding, on `place`'s write through `name`.
fn assert_one_finding(body: &Body, place: &str, name: &str) {
    let found = findings(body);
    assert_eq!(found.len(), 1, "{found:?}");
    let message = &found[0].message;
    assert!(
        message.contains(&format!("`{place}`")) && message.contains(name),
        "{message}"
    );
}

/// Asserts every finding of `body` is on `place`'s write through `name`,
/// and one of them on `place` itself: code that may reach a parameter also
/// forgets what was known of the values holding `place`.
fn assert_write_flagged(body: &Body, place: &str, name: &str) {
    let found = findings(body);
    let on_write =
        |message: &str| message.contains(&format!("`{place}`")) && message.contains(name);
    assert!(
        found.iter().all(|violation| on_write(&violation.message)),
        "{found:?}"
    );
    assert!(
        (found.iter()).any(|violation| !violation.message.contains("which holds it")),
        "{found:?}"
    );
}

fn assert_clean(body: &Body) {
    let found = findings(body);
    assert!(found.is_empty(), "{found:?}");
}

/// Locals: 0 void, 1 `[int]`, 2 `[int]` the copy-on-write result, 3 void,
/// 4 `[int]` spare, 5 void.
fn list_locals() -> Vec<TypeKind> {
    vec![
        TypeKind::Void,
        list(),
        list(),
        TypeKind::Void,
        list(),
        TypeKind::Void,
    ]
}

/// `_1 = new; _2 = cow(move _1); _1 = move _2; <between>; push(_1, 7)`.
fn copied_then_pushed(between: Vec<Statement>) -> Body {
    let blocks = vec![
        block(Vec::new(), runtime(rt::LIST_NEW, vec![constant(8)], 1, 1)),
        block(
            Vec::new(),
            runtime(rt::LIST_COW, vec![moved(local(1))], 2, 2),
        ),
        block(
            [vec![move_into(1, 2)], between].concat(),
            push(local(1), 3, 3),
        ),
        returning(Vec::new()),
    ];
    body_of(&list_locals(), 0, blocks)
}

#[test]
fn a_list_copied_on_write_then_pushed_is_clean() {
    assert_clean(&copied_then_pushed(Vec::new()));
}

#[test]
fn a_list_pushed_with_no_copy_on_write_is_flagged() {
    let blocks = vec![
        block(Vec::new(), program(Vec::new(), 1, 1)),
        block(Vec::new(), push(local(1), 3, 2)),
        returning(Vec::new()),
    ];
    assert_one_finding(&body_of(&list_locals(), 0, blocks), "_1", rt::LIST_PUSH);
}

#[test]
fn a_list_just_built_and_pushed_to_twice_is_clean() {
    let blocks = vec![
        block(Vec::new(), runtime(rt::LIST_NEW, vec![constant(8)], 1, 1)),
        block(Vec::new(), push(local(1), 3, 2)),
        block(Vec::new(), push(local(1), 3, 3)),
        returning(Vec::new()),
    ];
    assert_clean(&body_of(&list_locals(), 0, blocks));
}

#[test]
fn a_list_retained_into_another_name_after_its_copy_is_flagged() {
    let body = copied_then_pushed(vec![retain(local(1)), copy_into(4, 1)]);
    assert_one_finding(&body, "_1", rt::LIST_PUSH);
}

/// `copied_then_pushed` twice over, through the same copy-on-write result
/// `_2`, as a duplicated loop body reuses its temps: `_2` is given a value
/// twice and each value is moved straight on.
#[test]
fn a_copy_on_write_result_given_twice_and_each_time_moved_on_is_clean() {
    let blocks = vec![
        block(Vec::new(), runtime(rt::LIST_NEW, vec![constant(8)], 1, 1)),
        block(
            Vec::new(),
            runtime(rt::LIST_COW, vec![moved(local(1))], 2, 2),
        ),
        block(vec![move_into(1, 2)], push(local(1), 3, 3)),
        block(
            Vec::new(),
            runtime(rt::LIST_COW, vec![moved(local(1))], 2, 4),
        ),
        block(vec![move_into(1, 2)], push(local(1), 3, 5)),
        returning(Vec::new()),
    ];
    assert_clean(&body_of(&list_locals(), 0, blocks));
}

#[test]
fn a_copy_on_write_result_copied_before_its_move_is_flagged() {
    let blocks = vec![
        block(Vec::new(), runtime(rt::LIST_NEW, vec![constant(8)], 1, 1)),
        block(
            Vec::new(),
            runtime(rt::LIST_COW, vec![moved(local(1))], 2, 2),
        ),
        block(vec![copy_into(4, 2), move_into(1, 2)], push(local(1), 3, 3)),
        returning(Vec::new()),
    ];
    assert_one_finding(&body_of(&list_locals(), 0, blocks), "_1", rt::LIST_PUSH);
}

#[test]
fn a_copy_on_write_result_copied_after_its_move_is_flagged() {
    let body = copied_then_pushed(vec![copy_into(4, 2)]);
    assert_one_finding(&body, "_1", rt::LIST_PUSH);
}

/// One value of `_2` moved into two names leaves the first one shared.
#[test]
fn a_copy_on_write_result_moved_twice_is_flagged() {
    let body = copied_then_pushed(vec![move_into(4, 2)]);
    assert_one_finding(&body, "_1", rt::LIST_PUSH);
}

/// `copied_then_pushed` with a call to a function of the program handed
/// `handed` just before the push.
fn copied_then_called(handed: usize) -> Body {
    let blocks = vec![
        block(Vec::new(), runtime(rt::LIST_NEW, vec![constant(8)], 1, 1)),
        block(
            Vec::new(),
            runtime(rt::LIST_COW, vec![moved(local(1))], 2, 2),
        ),
        block(
            vec![move_into(1, 2)],
            program(vec![copy(local(handed))], 5, 3),
        ),
        block(Vec::new(), push(local(1), 3, 4)),
        returning(Vec::new()),
    ];
    body_of(&list_locals(), 0, blocks)
}

#[test]
fn a_list_handed_to_a_function_of_the_program_before_its_write_is_flagged() {
    assert_one_finding(&copied_then_called(1), "_1", rt::LIST_PUSH);
}

#[test]
fn a_private_list_not_handed_to_a_function_of_the_program_stays_checked() {
    assert_clean(&copied_then_called(4));
}

/// `copied_then_called` with the list a parameter, declared `out` or lent.
fn parameter_then_called(handed: usize, is_out: bool) -> Body {
    let mut body = copied_then_called(handed);
    body.arg_count = 1;
    body.basic_blocks[0] = block(Vec::new(), goto(1));
    body.signature.out_params = vec![is_out];
    body
}

/// The caller's place is taken for the call, so once the body has made an
/// `out` parameter its own, no function it calls reaches it by another name.
#[test]
fn an_out_parameter_not_handed_to_a_function_of_the_program_stays_checked() {
    assert_clean(&parameter_then_called(4, true));
}

#[test]
fn a_lent_parameter_after_a_call_to_a_function_of_the_program_is_flagged() {
    assert_one_finding(&parameter_then_called(4, false), "_1", rt::LIST_PUSH);
}

#[test]
fn an_out_parameter_handed_to_a_function_of_the_program_is_flagged() {
    assert_one_finding(&parameter_then_called(1, true), "_1", rt::LIST_PUSH);
}

/// Locals: 0 void, 1 `Bag` (the receiver), 2 bool, 3 `[int]`, 4 void, 5 void,
/// 6 a value whose release runs a drop hook, 7 bool, 8 `Bag` the rebuilt
/// receiver.
fn bag_locals() -> Vec<TypeKind> {
    vec![
        TypeKind::Void,
        bag(),
        TypeKind::Boolean,
        list(),
        TypeKind::Void,
        TypeKind::Void,
        hooked(),
        TypeKind::Boolean,
        bag(),
    ]
}

/// The copy path of a struct or tuple held in `holder`, as lowering writes
/// it: each element retained, a fresh aggregate of `kind` built from them
/// into `into`, the old one released and the new one moved in.
fn rebuilt_holder(
    holder: usize,
    kind: AggregateKind,
    elements: &[usize],
    into: usize,
) -> Vec<Statement> {
    let counted = elements.iter().map(|&at| retain(field(holder, at)));
    let operands = elements.iter().map(|&at| copy(field(holder, at))).collect();
    counted
        .chain([
            assign(local(into), Rvalue::Aggregate(kind, operands)),
            release(local(holder)),
            statement(StatementKind::Reassign(
                local(holder),
                Rvalue::Use(moved(local(into))),
            )),
        ])
        .collect()
}

/// `self.items.push(7)` on a struct receiver, as lowering writes it: the
/// check on `_1` and its copy path rebuilding the struct, the check on
/// `_1.0` and its copy path, then `before_write` in the block the push ends.
fn checked_field_then_pushed(no: usize, yes: usize, before_write: Vec<Statement>) -> Body {
    let blocks = vec![
        block(
            Vec::new(),
            runtime(rt::RC_IS_SHARED, vec![copy(local(1))], 7, 6),
        ),
        block(Vec::new(), branch(2, no, yes)),
        block(
            Vec::new(),
            runtime(rt::LIST_CLONE, vec![copy(field(1, 0))], 3, 4),
        ),
        block(before_write, push(field(1, 0), 4, 5)),
        block(
            vec![
                release(field(1, 0)),
                statement(StatementKind::Reassign(
                    field(1, 0),
                    Rvalue::Use(moved(local(3))),
                )),
            ],
            goto(3),
        ),
        returning(Vec::new()),
        block(Vec::new(), branch(7, 8, 7)),
        block(
            rebuilt_holder(1, AggregateKind::Struct(ty(bag())), &[0, 1], 8),
            goto(8),
        ),
        block(
            Vec::new(),
            runtime(rt::RC_IS_SHARED, vec![copy(field(1, 0))], 2, 1),
        ),
    ];
    let mut body = body_of(&bag_locals(), 1, blocks);
    body.signature.receiver = Some(Local(1));
    body
}

#[test]
fn a_field_checked_and_copied_on_the_shared_path_is_clean() {
    assert_clean(&checked_field_then_pushed(3, 2, Vec::new()));
}

/// The struct holding the field is a parameter another name may hold: a
/// copy path that checks it and then skips its rebuild leaves the push
/// landing in a field of a block that name still holds.
#[test]
fn a_field_written_while_the_struct_holding_it_may_be_shared_is_flagged() {
    let mut body = checked_field_then_pushed(3, 2, Vec::new());
    body.basic_blocks[7].statements.clear();
    let found = findings(&body);
    assert_eq!(found.len(), 1, "{found:?}");
    let message = &found[0].message;
    assert!(
        message.contains("`_1.0`") && message.contains("`_1`, which holds it"),
        "{message}"
    );
}

/// The same struct held in place is the parameter's own bytes, which no
/// other name holds: only the list in it can be shared.
#[test]
fn a_field_of_a_struct_held_in_place_needs_no_check_of_the_struct() {
    let mut body = checked_field_then_pushed(3, 2, Vec::new());
    body.basic_blocks[7].statements.clear();
    for held in [1, 8] {
        body.local_decls[held].ty = ty(pouch());
    }
    assert_clean(&body);
}

/// `[int]?`, held as the list's own pointer, null when absent.
fn optional_list() -> TypeKind {
    TypeKind::Option(Box::new(ty(list())))
}

/// `([int], int)`, held as its bytes.
fn small_list_pair() -> TypeKind {
    TypeKind::Tuple(vec![type_expr(list()), type_expr(int())])
}

/// Every type with no block of its own holding a list, with the path from
/// its local `_1` to the list.
fn holders_without_a_block() -> Vec<(TypeKind, Place)> {
    let optional_pouch = TypeKind::Option(Box::new(ty(pouch())));
    let within_optional = Place {
        local: Local(1),
        projection: vec![PlaceElem::Field(0), PlaceElem::Field(0)],
    };
    vec![
        (pouch(), field(1, 0)),
        (small_list_pair(), field(1, 0)),
        (optional_list(), field(1, 0)),
        (optional_pouch, within_optional),
    ]
}

/// A push into `held`, a list reached from the local `_1` of type `holder`:
/// the check on the list and its copy path, a call to a function of the
/// program handed nothing of `_1`, then `before_write` in the block the push
/// ends. `_6` is a spare local of the holder's type.
fn list_in_a_local_called_then_pushed(
    (holder, held): &(TypeKind, Place),
    before_write: Vec<Statement>,
) -> Body {
    let locals = [
        TypeKind::Void,
        holder.clone(),
        TypeKind::Boolean,
        list(),
        TypeKind::Void,
        TypeKind::Void,
        holder.clone(),
    ];
    let own = vec![
        release(held.clone()),
        statement(StatementKind::Reassign(
            held.clone(),
            Rvalue::Use(moved(local(3))),
        )),
    ];
    let blocks = vec![
        block(
            Vec::new(),
            runtime(rt::RC_IS_SHARED, vec![copy(held.clone())], 2, 1),
        ),
        block(Vec::new(), branch(2, 3, 2)),
        block(
            Vec::new(),
            runtime(rt::LIST_CLONE, vec![copy(held.clone())], 3, 4),
        ),
        block(Vec::new(), program(Vec::new(), 5, 5)),
        block(own, goto(3)),
        block(before_write, push(held.clone(), 4, 6)),
        returning(Vec::new()),
    ];
    body_of(&locals, 0, blocks)
}

/// The bytes of a local are its own, so a function handed nothing of them
/// reaches no list they name.
#[test]
fn a_list_in_a_local_without_a_block_stays_checked_across_a_call_handed_nothing_of_it() {
    for holder in holders_without_a_block() {
        assert_clean(&list_in_a_local_called_then_pushed(&holder, Vec::new()));
    }
}

/// A class instance is reached by every name of it, one the called function
/// may hold included.
#[test]
fn a_list_in_a_class_instance_is_forgotten_across_a_call_handed_nothing_of_it() {
    let body = list_in_a_local_called_then_pushed(&(crate_class(), field(1, 0)), Vec::new());
    assert_one_finding(&body, "_1.0", rt::LIST_PUSH);
}

/// Copying a value with no block of its own retains each list among its
/// members, so a list checked before the copy is shared after it.
#[test]
fn a_list_in_a_local_copied_after_its_check_is_flagged() {
    for holder in holders_without_a_block() {
        let taken = vec![retain(local(1)), copy_into(6, 1)];
        let found = findings(&list_in_a_local_called_then_pushed(&holder, taken));
        assert_eq!(found.len(), 1, "{:?}: {found:?}", holder.0);
        let message = &found[0].message;
        assert!(
            message.contains(&format!("writes `{}` in place", holder.1)),
            "{message}"
        );
    }
}

#[test]
fn a_field_written_from_the_shared_edge_with_no_copy_is_flagged() {
    let mut body = checked_field_then_pushed(2, 3, Vec::new());
    body.basic_blocks[4].terminator = Some(Terminator::new(goto(5), span()));
    assert_one_finding(&body, "_1.0", rt::LIST_PUSH);
}

#[test]
fn a_field_of_a_receiver_after_a_release_that_runs_a_drop_hook_is_flagged() {
    let body = checked_field_then_pushed(3, 2, vec![release(local(6))]);
    assert_write_flagged(&body, "_1.0", rt::LIST_PUSH);
}

#[test]
fn a_field_of_a_receiver_after_a_call_to_a_function_of_the_program_is_flagged() {
    let mut body = checked_field_then_pushed(3, 2, Vec::new());
    let write = body.basic_blocks[3].terminator.take();
    let program_call = program(Vec::new(), 5, 9);
    body.basic_blocks[3].terminator = Some(Terminator::new(program_call, span()));
    body.basic_blocks.push(BasicBlockData {
        statements: Vec::new(),
        terminator: write,
        is_cleanup: false,
    });
    assert_write_flagged(&body, "_1.0", rt::LIST_PUSH);
}

#[test]
fn a_field_of_a_receiver_after_a_runtime_call_that_runs_a_closure_is_flagged() {
    let mut body = checked_field_then_pushed(3, 2, Vec::new());
    let write = body.basic_blocks[3].terminator.take();
    let sort = runtime(rt::LIST_SORT_BY, vec![copy(local(3)), copy(local(6))], 5, 9);
    body.basic_blocks[3].terminator = Some(Terminator::new(sort, span()));
    body.basic_blocks.push(BasicBlockData {
        statements: Vec::new(),
        terminator: write,
        is_cleanup: false,
    });
    let found = findings(&body);
    assert!(
        found
            .iter()
            .any(|violation| violation.message.contains("`_1.0`")),
        "{found:?}"
    );
}

/// Locals: 0 void, 1 `[[int]]`, 2 `[[int]]`, 3 void, 4 int, 5 int, 6 bool,
/// 7 void.
fn nested_locals() -> Vec<TypeKind> {
    vec![
        TypeKind::Void,
        list_of(list()),
        list_of(list()),
        TypeKind::Void,
        int(),
        int(),
        TypeKind::Boolean,
        TypeKind::Void,
    ]
}

/// `nested[i].push(7)`, the element checked unshared on its "no" edge, then
/// `between` before the push.
fn checked_element_then_pushed(between: Vec<Statement>) -> Body {
    let blocks = vec![
        block(Vec::new(), runtime(rt::LIST_NEW, vec![constant(8)], 1, 1)),
        block(
            vec![set(4, 0)],
            runtime(rt::RC_IS_SHARED, vec![copy(element(1, 4))], 6, 2),
        ),
        block(Vec::new(), branch(6, 3, 4)),
        block(between, push(element(1, 4), 7, 5)),
        block(Vec::new(), TerminatorKind::Unreachable),
        returning(Vec::new()),
    ];
    body_of(&nested_locals(), 0, blocks)
}

#[test]
fn an_element_checked_unshared_then_pushed_is_clean() {
    assert_clean(&checked_element_then_pushed(Vec::new()));
}

#[test]
fn an_element_whose_index_is_reassigned_after_its_check_is_flagged() {
    let bump = assign(
        local(4),
        Rvalue::BinaryOp(BinOp::Add, Box::new(copy(local(4))), Box::new(constant(1))),
    );
    let body = checked_element_then_pushed(vec![bump]);
    assert_one_finding(&body, "_1[_4]", rt::LIST_PUSH);
}

#[test]
fn an_element_whose_sibling_is_retained_after_its_check_is_flagged() {
    let body = checked_element_then_pushed(vec![set(5, 1), retain(element(1, 5))]);
    assert_one_finding(&body, "_1[_4]", rt::LIST_PUSH);
}

/// `nested[i].push(7)` in two copies, one taken or the other as a versioned
/// loop's are, each checking the element into the same answer `_6`: the
/// answer is given a value twice. `stray` replaces the second copy's check
/// with a store of 0 into `_6` and a jump straight to the first copy's
/// branch, so that branch is no longer entered from its check alone.
fn element_checked_in_two_copies(stray: bool) -> Body {
    let second = if stray {
        block(vec![set(6, 0)], goto(3))
    } else {
        block(
            Vec::new(),
            runtime(rt::RC_IS_SHARED, vec![copy(element(1, 4))], 6, 7),
        )
    };
    let blocks = vec![
        block(Vec::new(), runtime(rt::LIST_NEW, vec![constant(8)], 1, 1)),
        block(vec![set(4, 0), set(5, 0)], branch(5, 2, 6)),
        block(
            Vec::new(),
            runtime(rt::RC_IS_SHARED, vec![copy(element(1, 4))], 6, 3),
        ),
        block(Vec::new(), branch(6, 4, 5)),
        block(Vec::new(), push(element(1, 4), 7, 10)),
        block(Vec::new(), TerminatorKind::Unreachable),
        second,
        block(Vec::new(), branch(6, 8, 9)),
        block(Vec::new(), push(element(1, 4), 7, 10)),
        block(Vec::new(), TerminatorKind::Unreachable),
        returning(Vec::new()),
    ];
    body_of(&nested_locals(), 0, blocks)
}

#[test]
fn an_element_checked_in_both_copies_of_a_versioned_loop_is_clean() {
    assert_clean(&element_checked_in_two_copies(false));
}

#[test]
fn a_check_answer_reaching_its_branch_from_another_block_is_not_a_check() {
    let body = element_checked_in_two_copies(true);
    assert_one_finding(&body, "_1[_4]", rt::LIST_PUSH);
}

/// A loop pushing onto `_1`, copied on write once before it, whose body
/// ends with `tail` before jumping back.
fn hoisted_copy_loop(tail: TerminatorKind) -> Body {
    let mut locals = list_locals();
    locals.push(TypeKind::Boolean);
    let blocks = vec![
        block(Vec::new(), runtime(rt::LIST_NEW, vec![constant(8)], 1, 1)),
        block(
            Vec::new(),
            runtime(rt::LIST_COW, vec![moved(local(1))], 2, 2),
        ),
        block(vec![move_into(1, 2)], goto(3)),
        block(vec![set(6, 1)], branch(6, 6, 4)),
        block(Vec::new(), push(local(1), 3, 5)),
        block(Vec::new(), tail),
        returning(Vec::new()),
    ];
    body_of(&locals, 0, blocks)
}

#[test]
fn a_copy_on_write_hoisted_out_of_a_loop_covers_the_push_inside_it() {
    assert_clean(&hoisted_copy_loop(goto(3)));
}

#[test]
fn a_loop_handing_its_list_to_a_function_of_the_program_is_flagged() {
    let body = hoisted_copy_loop(program(vec![copy(local(1))], 5, 3));
    assert_one_finding(&body, "_1", rt::LIST_PUSH);
}

#[test]
fn a_runtime_write_keeps_its_own_place_unshared_for_the_next_write() {
    // A runtime write keeps nothing it is handed
    // (`tests/runtime_fns.rs::a_runtime_write_keeps_nothing_it_is_handed`), so
    // the push leaves `_1` as unshared as it found it, and the sort after it
    // needs no check of its own.
    let mut locals = list_locals();
    locals.push(TypeKind::RawPtr);
    let blocks = vec![
        block(Vec::new(), runtime(rt::LIST_NEW, vec![constant(8)], 1, 1)),
        block(
            Vec::new(),
            runtime(rt::LIST_COW, vec![moved(local(1))], 2, 2),
        ),
        block(vec![move_into(1, 2)], push(local(1), 3, 3)),
        block(
            Vec::new(),
            runtime(rt::LIST_SORT_BY, vec![copy(local(1)), copy(local(6))], 5, 4),
        ),
        returning(Vec::new()),
    ];
    assert_clean(&body_of(&locals, 0, blocks));
}

/// `list_clear(self)` on a list receiver, after `before`.
fn receiver_cleared(before: Vec<TerminatorKind>) -> Body {
    let count = before.len();
    let mut blocks: Vec<BasicBlockData> = before
        .into_iter()
        .enumerate()
        .map(|(at, kind)| block(Vec::new(), retarget(kind, at + 1)))
        .collect();
    blocks.push(block(
        Vec::new(),
        runtime(rt::LIST_CLEAR, vec![copy(local(1))], 3, count + 1),
    ));
    blocks.push(returning(Vec::new()));
    let mut body = body_of(&list_locals(), 1, blocks);
    body.signature.receiver = Some(Local(1));
    body
}

fn retarget(mut kind: TerminatorKind, to: usize) -> TerminatorKind {
    if let TerminatorKind::Call { target, .. } = &mut kind {
        *target = Some(BasicBlock(to));
    }
    kind
}

fn receiver_unique() -> TerminatorKind {
    runtime(rt::RECEIVER_UNIQUE, vec![copy(local(1))], 5, 0)
}

#[test]
fn a_receiver_found_unique_then_cleared_is_clean() {
    assert_clean(&receiver_cleared(vec![receiver_unique()]));
}

#[test]
fn a_receiver_cleared_with_no_uniqueness_check_is_flagged() {
    assert_one_finding(&receiver_cleared(Vec::new()), "_1", rt::LIST_CLEAR);
}

#[test]
fn a_receiver_handed_to_a_function_of_the_program_after_its_check_is_flagged() {
    let body = receiver_cleared(vec![receiver_unique(), program(vec![copy(local(1))], 5, 0)]);
    assert_one_finding(&body, "_1", rt::LIST_CLEAR);
}

/// Locals of the map-entry shape: 0 void, 1 `Map<int, [int]>`, 2 the map's
/// copy, 3 the key, 4 the looked-up entry, 5 bool, 6 the entry's clone,
/// 7 the key re-spelled, 8 void, 9 the entry looked up again, 10 void.
fn map_locals() -> Vec<TypeKind> {
    vec![
        TypeKind::Void,
        map_of_lists(),
        map_of_lists(),
        int(),
        list(),
        TypeKind::Boolean,
        list(),
        int(),
        TypeKind::Void,
        list(),
        TypeKind::Void,
    ]
}

/// `m[1].push(7)`: the entry looked up and checked, cloned and stored back
/// under a re-spelled key on its shared path, then looked up again and
/// written. `before_lookup` runs just before the second lookup.
fn map_entry_pushed(before_lookup: Vec<Statement>) -> Body {
    let get = |dest: usize, target: usize| {
        runtime(
            rt::MAP_GET_CHECKED,
            vec![copy(local(1)), copy(local(3))],
            dest,
            target,
        )
    };
    let blocks = vec![
        block(Vec::new(), runtime(rt::MAP_NEW, Vec::new(), 1, 1)),
        block(
            Vec::new(),
            runtime(rt::MAP_COW, vec![moved(local(1))], 2, 2),
        ),
        block(vec![move_into(1, 2), set(3, 1)], get(4, 3)),
        block(
            Vec::new(),
            runtime(rt::RC_IS_SHARED, vec![copy(local(4))], 5, 4),
        ),
        block(Vec::new(), branch(5, 7, 5)),
        block(
            Vec::new(),
            runtime(rt::LIST_CLONE, vec![copy(local(4))], 6, 6),
        ),
        block(
            vec![copy_into(7, 3)],
            runtime(
                rt::MAP_SET,
                vec![copy(local(1)), copy(local(7)), copy(local(6))],
                8,
                7,
            ),
        ),
        block(before_lookup, get(9, 8)),
        block(Vec::new(), push(local(9), 10, 9)),
        returning(Vec::new()),
    ];
    body_of(&map_locals(), 0, blocks)
}

#[test]
fn a_map_entry_checked_or_stored_back_under_a_re_spelled_key_is_clean() {
    assert_clean(&map_entry_pushed(Vec::new()));
}

#[test]
fn a_map_entry_whose_key_is_reassigned_before_the_lookup_is_flagged() {
    assert_one_finding(&map_entry_pushed(vec![set(3, 2)]), "_9", rt::LIST_PUSH);
}

#[test]
fn a_map_entry_written_with_no_check_is_flagged() {
    let mut body = map_entry_pushed(Vec::new());
    body.basic_blocks[2].terminator = Some(Terminator::new(
        runtime(
            rt::MAP_GET_CHECKED,
            vec![copy(local(1)), copy(local(3))],
            9,
            8,
        ),
        span(),
    ));
    assert_one_finding(&body, "_9", rt::LIST_PUSH);
}

/// `_4 = move _1; goto; _1 = move _4; push(_1)`, with `_1` copied on write
/// first when `is_copied` holds.
fn round_trip(is_copied: bool) -> Body {
    let made = if is_copied {
        runtime(rt::LIST_COW, vec![moved(local(1))], 2, 2)
    } else {
        program(Vec::new(), 2, 2)
    };
    let blocks = vec![
        block(Vec::new(), runtime(rt::LIST_NEW, vec![constant(8)], 1, 1)),
        block(Vec::new(), made),
        block(vec![move_into(1, 2), move_into(4, 1)], goto(3)),
        block(vec![move_into(1, 4)], push(local(1), 3, 4)),
        returning(Vec::new()),
    ];
    body_of(&list_locals(), 0, blocks)
}

#[test]
fn a_list_moved_out_and_straight_back_stays_checked() {
    assert_clean(&round_trip(true));
}

#[test]
fn a_list_moved_out_and_back_that_was_never_checked_is_flagged() {
    assert_one_finding(&round_trip(false), "_1", rt::LIST_PUSH);
}

#[test]
fn a_list_stored_as_an_element_is_not_a_write() {
    let mut locals = list_locals();
    locals[1] = list_of(list());
    locals[2] = list_of(list());
    let blocks = vec![
        block(Vec::new(), runtime(rt::LIST_NEW, vec![constant(8)], 1, 1)),
        block(
            Vec::new(),
            runtime(rt::LIST_COW, vec![moved(local(1))], 2, 2),
        ),
        block(vec![move_into(1, 2)], goto(3)),
        block(
            vec![retain(local(4))],
            runtime(rt::LIST_PUSH, vec![copy(local(1)), copy(local(4))], 3, 4),
        ),
        returning(Vec::new()),
    ];
    assert_clean(&body_of(&locals, 0, blocks));
}

#[test]
fn a_list_at_the_written_position_of_the_same_entry_point_is_flagged() {
    let blocks = vec![
        block(
            vec![retain(local(4))],
            runtime(rt::LIST_PUSH, vec![copy(local(4)), constant(7)], 3, 1),
        ),
        returning(Vec::new()),
    ];
    assert_one_finding(&body_of(&list_locals(), 0, blocks), "_4", rt::LIST_PUSH);
}

/// A body whose only reachable block returns, and whose `bb1` pushes onto an
/// unchecked list; `bb0` jumps to it when `is_reached` holds.
fn stray_write(is_reached: bool) -> Body {
    let first = if is_reached {
        goto(1)
    } else {
        TerminatorKind::Return
    };
    let blocks = vec![
        block(Vec::new(), first),
        block(Vec::new(), push(local(4), 3, 2)),
        returning(Vec::new()),
    ];
    body_of(&list_locals(), 0, blocks)
}

#[test]
fn a_write_in_an_unreachable_block_is_not_reported() {
    assert_clean(&stray_write(false));
}

#[test]
fn the_same_write_once_reachable_is_reported() {
    assert_one_finding(&stray_write(true), "_4", rt::LIST_PUSH);
}

const UNKNOWN: &str = "miri_rt_user_fill";

/// An entry point a program declares as writing what it is handed, handed
/// `_1` after `made` defined it.
fn unknown_writer(made: Vec<BasicBlockData>) -> Body {
    let count = made.len();
    let mut blocks = made;
    blocks.push(block(
        Vec::new(),
        runtime(UNKNOWN, vec![copy(local(1))], 3, count + 1),
    ));
    blocks.push(returning(Vec::new()));
    body_of(&list_locals(), 0, blocks)
}

#[test]
fn an_unknown_entry_point_handed_an_unchecked_list_is_flagged() {
    let made = vec![block(Vec::new(), program(Vec::new(), 1, 1))];
    assert_one_finding(&unknown_writer(made), "_1", UNKNOWN);
}

#[test]
fn an_unknown_entry_point_handed_a_copied_list_is_clean() {
    let made = vec![
        block(Vec::new(), runtime(rt::LIST_NEW, vec![constant(8)], 1, 1)),
        block(
            Vec::new(),
            runtime(rt::LIST_COW, vec![moved(local(1))], 2, 2),
        ),
        block(vec![move_into(1, 2)], goto(3)),
    ];
    assert_clean(&unknown_writer(made));
}

/// `_1 = <aggregate of kind>(..); fill(_1)`, `_1` of `kind_of_one`.
fn aggregate_written(kind: AggregateKind, kind_of_one: TypeKind, operands: Vec<Operand>) -> Body {
    let locals = vec![TypeKind::Void, kind_of_one, list(), TypeKind::Void];
    let blocks = vec![
        block(
            vec![assign(local(1), Rvalue::Aggregate(kind, operands))],
            runtime(UNKNOWN, vec![copy(local(1))], 3, 1),
        ),
        returning(Vec::new()),
    ];
    body_of(&locals, 0, blocks)
}

#[test]
fn a_struct_just_built_is_written_in_place_cleanly() {
    let body = aggregate_written(
        AggregateKind::Struct(ty(bag())),
        bag(),
        vec![moved(local(2))],
    );
    assert_clean(&body);
}

#[test]
fn a_tuple_just_built_is_written_in_place_cleanly() {
    let body = aggregate_written(
        AggregateKind::Tuple(ty(list_pair())),
        list_pair(),
        vec![moved(local(2)), constant(1)],
    );
    assert_clean(&body);
}

#[test]
fn an_array_just_built_may_be_immortal_and_is_flagged() {
    let body = aggregate_written(
        AggregateKind::Array,
        array(),
        vec![constant(1), constant(2), constant(3)],
    );
    assert_one_finding(&body, "_1", UNKNOWN);
}

/// Locals: 0 void, 1 `Crate`, 2 bool, 3 `[int]`, 4 void, 5 void, 6 `Crate`.
fn crate_locals() -> Vec<TypeKind> {
    vec![
        TypeKind::Void,
        crate_class(),
        TypeKind::Boolean,
        list(),
        TypeKind::Void,
        TypeKind::Void,
        crate_class(),
    ]
}

/// A class instance just built, its field checked unshared, then `between`
/// and `call` before the field is pushed onto.
fn crate_field_pushed(between: Vec<Statement>, call: Option<TerminatorKind>) -> Body {
    let built = assign(
        local(1),
        Rvalue::Aggregate(
            AggregateKind::Class(ty(crate_class()), miri::mir::FilledFields::All),
            vec![moved(local(3))],
        ),
    );
    let push_block = if call.is_some() { 4 } else { 3 };
    let mut blocks = vec![
        block(
            vec![built],
            runtime(rt::RC_IS_SHARED, vec![copy(field(1, 0))], 2, 1),
        ),
        block(Vec::new(), branch(2, 3, 2)),
        block(Vec::new(), TerminatorKind::Unreachable),
        block(
            between,
            call.map_or_else(|| goto(push_block), |kind| retarget(kind, push_block)),
        ),
    ];
    if push_block == 4 {
        blocks.push(block(Vec::new(), push(field(1, 0), 4, 5)));
    } else {
        blocks[3].terminator = Some(Terminator::new(push(field(1, 0), 4, 4), span()));
    }
    blocks.push(returning(Vec::new()));
    body_of(&crate_locals(), 0, blocks)
}

#[test]
fn a_class_instance_no_other_name_holds_keeps_its_checked_field_across_a_call() {
    let body = crate_field_pushed(Vec::new(), Some(program(Vec::new(), 5, 0)));
    assert_clean(&body);
}

#[test]
fn a_class_instance_another_name_holds_loses_its_checked_field_at_a_call() {
    let body = crate_field_pushed(
        vec![retain(local(1)), copy_into(6, 1)],
        Some(program(Vec::new(), 5, 0)),
    );
    assert_one_finding(&body, "_1.0", rt::LIST_PUSH);
}

#[test]
fn another_name_of_a_class_instance_does_not_share_the_fields_block() {
    let body = crate_field_pushed(vec![retain(local(1)), copy_into(6, 1)], None);
    assert_clean(&body);
}

#[test]
fn an_empty_map_just_built_is_written_in_place_cleanly() {
    let locals = vec![TypeKind::Void, map_of_lists(), list(), TypeKind::Void];
    let blocks = vec![
        block(
            vec![
                assign(local(1), Rvalue::Aggregate(AggregateKind::Map, Vec::new())),
                retain(local(2)),
            ],
            runtime(
                rt::MAP_SET,
                vec![copy(local(1)), constant(1), copy(local(2))],
                3,
                1,
            ),
        ),
        returning(Vec::new()),
    ];
    assert_clean(&body_of(&locals, 0, blocks));
}

#[test]
fn a_map_with_elements_built_by_aggregate_is_not_taken_as_fresh() {
    let locals = vec![TypeKind::Void, map_of_lists(), list(), TypeKind::Void];
    let blocks = vec![
        block(
            vec![assign(
                local(1),
                Rvalue::Aggregate(AggregateKind::Map, vec![constant(1), copy(local(2))]),
            )],
            runtime(
                rt::MAP_SET,
                vec![copy(local(1)), constant(1), copy(local(2))],
                3,
                1,
            ),
        ),
        returning(Vec::new()),
    ];
    assert_one_finding(&body_of(&locals, 0, blocks), "_1", rt::MAP_SET);
}

#[test]
fn the_host_array_a_readback_fills_is_not_checked() {
    let locals = vec![TypeKind::Void, array(), TypeKind::Void];
    let blocks = vec![
        block(
            vec![assign(
                local(1),
                Rvalue::Aggregate(AggregateKind::Array, vec![constant(0)]),
            )],
            runtime("miri_gpu_readback", vec![constant(3), copy(local(1))], 2, 1),
        ),
        returning(Vec::new()),
    ];
    assert_clean(&body_of(&locals, 0, blocks));
}

/// A call to a function of the program taking `taken` `out`, its only
/// argument.
fn program_taking(taken: Place, dest: usize, target: usize) -> TerminatorKind {
    TerminatorKind::Call {
        func: Operand::function(Symbol::entry(), span()),
        args: vec![copy(taken)],
        arg_modes: vec![miri::mir::ArgMode::Out],
        arg_handles: Vec::new(),
        flags: miri::mir::CallFlags::default(),
        destination: local(dest),
        target: Some(BasicBlock(target)),
    }
}

/// Locals: 0 void, 1 `[[int]]`, 2 int, 3 void, 4 `[int]`, 5 void.
fn nested_list_locals() -> Vec<TypeKind> {
    vec![
        TypeKind::Void,
        list_of(list()),
        int(),
        TypeKind::Void,
        list(),
        TypeKind::Void,
    ]
}

/// `_1` from `first`, `_2 = 0`, then `f(out _1[_2])`.
fn element_taken_out(first: TerminatorKind) -> Body {
    let blocks = vec![
        block(Vec::new(), first),
        block(vec![set(2, 0)], program_taking(element(1, 2), 3, 2)),
        returning(Vec::new()),
    ];
    body_of(&nested_list_locals(), 0, blocks)
}

#[test]
fn an_element_taken_out_of_a_list_just_built_is_clean() {
    assert_clean(&element_taken_out(runtime(
        rt::LIST_NEW,
        vec![constant(8)],
        1,
        1,
    )));
}

#[test]
fn an_element_taken_out_of_a_list_another_name_may_hold_is_flagged() {
    let body = element_taken_out(program(Vec::new(), 1, 1));
    assert_one_finding(&body, "_1", "takes `_1[_2]` out");
}

#[test]
fn a_field_taken_out_of_a_struct_just_built_is_clean() {
    let built = Rvalue::Aggregate(AggregateKind::Struct(ty(bag())), vec![moved(local(3))]);
    let blocks = vec![
        block(Vec::new(), runtime(rt::LIST_NEW, vec![constant(8)], 3, 1)),
        block(
            vec![assign(local(1), built)],
            program_taking(field(1, 0), 4, 2),
        ),
        returning(Vec::new()),
    ];
    assert_clean(&body_of(&bag_locals(), 0, blocks));
}

#[test]
fn a_field_taken_out_of_a_struct_another_name_may_hold_is_flagged() {
    let blocks = vec![
        block(Vec::new(), program(Vec::new(), 1, 1)),
        block(Vec::new(), program_taking(field(1, 0), 4, 2)),
        returning(Vec::new()),
    ];
    assert_one_finding(&body_of(&bag_locals(), 0, blocks), "_1", "takes `_1.0` out");
}

#[test]
fn a_field_taken_out_of_a_class_instance_needs_no_proof_of_the_instance() {
    let mut kinds = bag_locals();
    kinds[1] = crate_class();
    let blocks = vec![
        block(Vec::new(), program(Vec::new(), 1, 1)),
        block(Vec::new(), program_taking(field(1, 0), 4, 2)),
        returning(Vec::new()),
    ];
    assert_clean(&body_of(&kinds, 0, blocks));
}

/// `_1 = new; _4 = new; _2 = 0; _1[_2] = move _4; <taken>; push(_1[_2], 7)`,
/// with `<taken>` a call taking `_1[_2]` out when `is_taken`.
fn element_pushed_after(is_taken: bool) -> Body {
    let stored = assign(element(1, 2), Rvalue::Use(moved(local(4))));
    let push_block = if is_taken { 4 } else { 3 };
    let mut blocks = vec![
        block(Vec::new(), runtime(rt::LIST_NEW, vec![constant(8)], 1, 1)),
        block(Vec::new(), runtime(rt::LIST_NEW, vec![constant(8)], 4, 2)),
    ];
    let after_store = if is_taken {
        blocks.push(block(
            vec![set(2, 0), stored],
            program_taking(element(1, 2), 3, 3),
        ));
        Vec::new()
    } else {
        vec![set(2, 0), stored]
    };
    blocks.push(block(after_store, push(element(1, 2), 5, push_block)));
    blocks.push(returning(Vec::new()));
    body_of(&nested_list_locals(), 0, blocks)
}

#[test]
fn an_element_stored_unshared_and_pushed_is_clean() {
    assert_clean(&element_pushed_after(false));
}

#[test]
fn an_element_taken_out_is_no_longer_known_unshared_after_the_call() {
    assert_one_finding(&element_pushed_after(true), "_1[_2]", rt::LIST_PUSH);
}

/// `main` of a program writing an element of its copy of a constant table,
/// as the pipeline compiles it, with the ownership facts it recorded.
fn table_copy_written() -> (Body, OwnershipFacts) {
    let values = (0..20)
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    main_of(&format!(
        "use system.io\n\nconst TABLE = [{values}]\n\nfn main()\n    var m = TABLE\n    \
         m[0] = 9\n    println(f\"{{m[0]}}\")\n"
    ))
}

/// The lowered `main` of a program that copies a constant grid of tables
/// and stores into an element of one of its rows.
fn grid_copy_written() -> (Body, OwnershipFacts) {
    let row = (0..20)
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    main_of(&format!(
        "use system.io\n\nconst GRID = [[{row}], [{row}]]\n\nfn main()\n    var g = GRID\n    \
         g[0][1] = 5\n    println(f\"{{g[0][1]}}\")\n"
    ))
}

/// The lowered `main` of `source`, with the ownership facts it was lowered
/// with.
fn main_of(source: &str) -> (Body, OwnershipFacts) {
    let (bodies, facts) = miri::pipeline::Pipeline::new()
        .get_mir_program_with_rc(source)
        .expect("the program should compile");
    (bodies.into_iter().zip(facts.iter()))
        .find(|((name, _), _)| name.ends_with("main"))
        .map(|((_, body), facts)| (body, facts.ownership().clone()))
        .expect("the program has a main")
}

/// `body` with every copy-on-write of an array cut out: the call jumps
/// straight on, and the store handing its result back is gone.
fn without_array_copy_on_write(mut body: Body) -> Body {
    for index in 0..body.basic_blocks.len() {
        let Some(TerminatorKind::Call {
            func,
            destination,
            target: Some(target),
            ..
        }) = body.basic_blocks[index]
            .terminator
            .as_ref()
            .map(|t| &t.kind)
        else {
            continue;
        };
        if func.called_runtime_name() != Some(rt::ARRAY_COW) {
            continue;
        }
        let (copy, target) = (destination.clone(), *target);
        body.basic_blocks[target.0].statements.retain(|statement| {
            !matches!(&statement.kind, StatementKind::Assign(_, Rvalue::Use(Operand::Move(source))) if *source == copy)
        });
        body.basic_blocks[index].terminator =
            Some(Terminator::new(TerminatorKind::Goto { target }, span()));
    }
    body
}

/// The answer of every sharing check `body` asks of an element (a place
/// reached through an index) rather than of a whole local.
fn element_sharing_answers(body: &Body) -> Vec<Place> {
    (body.basic_blocks.iter())
        .filter_map(|block| match block.terminator.as_ref().map(|t| &t.kind) {
            Some(TerminatorKind::Call {
                func,
                args,
                destination,
                ..
            }) if func.called_runtime_name() == Some(rt::RC_IS_SHARED)
                && args.iter().any(|arg| {
                    arg.place().is_some_and(|place| {
                        (place.projection.iter()).any(|step| matches!(step, PlaceElem::Index(..)))
                    })
                }) =>
            {
                Some(destination.clone())
            }
            _ => None,
        })
        .collect()
}

/// `body` with every branch on one of `answers` sent down its not-shared
/// arm, so the copy that arm skips is never made.
fn assuming_unshared(mut body: Body, answers: &[Place]) -> Body {
    for block in &mut body.basic_blocks {
        let Some(terminator) = block.terminator.as_mut() else {
            continue;
        };
        let TerminatorKind::SwitchInt { discr, targets, .. } = &terminator.kind else {
            continue;
        };
        let decides = discr.place().is_some_and(|place| answers.contains(place));
        if let (true, Some((_, unshared))) = (decides, targets.first()) {
            terminator.kind = TerminatorKind::Goto { target: *unshared };
        }
    }
    body
}

/// An element stored into a copy of a constant table lands in the block the
/// copy-on-write handed back; with that call cut out it would land in the
/// read-only table every read shares.
#[test]
fn an_element_store_into_a_table_copy_needs_its_copy_on_write() {
    let (body, ownership) = table_copy_written();
    let intact = verify_unshared_writes(&body, &ownership);
    assert!(intact.is_empty(), "{intact:?}");
    let cut = without_array_copy_on_write(body);
    let found = verify_unshared_writes(&cut, &ownership);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].local_name, "m", "{found:?}");
}

/// A row of a copied grid is itself shared with the constant: a store into
/// it needs the row's own copy-on-write, not only the grid's.
#[test]
fn an_element_store_into_a_row_of_a_grid_copy_needs_the_row_copy_on_write() {
    let (body, ownership) = grid_copy_written();
    let intact = verify_unshared_writes(&body, &ownership);
    assert!(intact.is_empty(), "{intact:?}");
    let row_checks = element_sharing_answers(&body);
    assert_eq!(row_checks.len(), 1, "the row is checked before the store");
    let cut = assuming_unshared(body, &row_checks);
    let found = verify_unshared_writes(&cut, &ownership);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].message.contains("[") && found[0].message.contains("which it indexes"),
        "the finding names the row the store indexes: {found:?}"
    );
}

/// The lowered function of `source` whose symbol ends in `suffix`, with
/// the ownership facts it was lowered with.
fn function_of(source: &str, suffix: &str) -> (Body, OwnershipFacts) {
    let (bodies, facts) = miri::pipeline::Pipeline::new()
        .get_mir_program_with_rc(source)
        .expect("the program should compile");
    (bodies.into_iter().zip(facts.iter()))
        .find(|((name, _), _)| name.ends_with(suffix))
        .map(|((_, body), facts)| (body, facts.ownership().clone()))
        .unwrap_or_else(|| panic!("the program has no function ending in `{suffix}`"))
}

/// A program running an atomic on a buffer a second name holds, both in
/// `main` and through `bump`, which runs one on its parameter.
const SHARED_ATOMIC_BUFFER: &str = "use system.io\nuse system.gpu.atomic\n\
    use system.collections.array\n\nfn bump(hits Array<Atomic<u32>, 2>)\n    \
    atomic_add(hits, 1, 1 as u32)\n\nfn main()\n    var a = Array<Atomic<u32>, 2>()\n    \
    let b = a\n    atomic_add(a, 0, 5 as u32)\n    let ha = a\n    let hb = b\n    \
    println(f\"{ha[0]} {hb[0]}\")\n";

/// An atomic writes the block of the buffer it indexes, so it needs the
/// buffer's copy-on-write as a store does; with that call cut out it would
/// write the block the second name holds.
#[test]
fn an_atomic_on_a_shared_buffer_needs_its_copy_on_write() {
    let (body, ownership) = function_of(SHARED_ATOMIC_BUFFER, "main");
    let intact = verify_unshared_writes(&body, &ownership);
    assert!(intact.is_empty(), "{intact:?}");
    let cut = without_array_copy_on_write(body);
    let found = verify_unshared_writes(&cut, &ownership);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].local_name, "a", "{found:?}");
    assert!(found[0].message.contains("atomic"), "{found:?}");
}

/// An atomic on a parameter writes it where it is: its caller made the
/// buffer the callee's own before the call.
#[test]
fn an_atomic_on_a_parameter_needs_no_copy_on_write() {
    let (body, ownership) = function_of(SHARED_ATOMIC_BUFFER, "bump");
    let found = verify_unshared_writes(&body, &ownership);
    assert!(found.is_empty(), "{found:?}");
}

/// A loop whose bound is known only at run time is versioned into two
/// copies sharing their temps, so the copy-on-write result handed back
/// before each element store is given a value in both; each value is moved
/// straight into the list, so every store lands in a block only it holds.
/// The loop is versioned: its guarded copy proves `host[idx]` in bounds.
#[test]
fn an_element_store_in_a_versioned_loop_keeps_its_copy_on_write() {
    let (body, ownership) = main_of(
        "use system.io\nuse system.collections.list\n\nfn count(s String) int\n    \
         s.length()\n\nfn main()\n    let n = count(\"abcdef\")\n    \
         let host = [5, 1, 9, 3, 7, 2]\n    var bins = List([0, 0, 0, 0, 0, 0, 0, 0])\n    \
         var total = 0\n    for idx in 0..n\n        let t = host[idx]\n        \
         if t == 9\n            total = total + 1\n        else\n            \
         let bin = 8 * t / 9\n            bins.set(bin, bins[bin] + 1)\n    \
         println(f\"{bins[1]} {total}\")\n",
    );
    let proofs = miri::mir::proven_indexes::proven_indexes(&body);
    assert!(
        !proofs.is_empty(),
        "the loop is not versioned: no read is proven in bounds\n{body}"
    );
    let found = verify_unshared_writes(&body, &ownership);
    assert!(found.is_empty(), "{found:?}");
}

/// Locals: 0 void, 1 `([int], int)` a parameter, 2 bool, 3 `[int]`, 4 void,
/// 5 int, 6 bool, 7 `([int], int)` the rebuilt tuple.
fn pair_locals() -> Vec<TypeKind> {
    vec![
        TypeKind::Void,
        list_pair(),
        TypeKind::Boolean,
        list(),
        TypeKind::Void,
        int(),
        TypeKind::Boolean,
        list_pair(),
    ]
}

/// `t.0[i] = 7` on a tuple parameter, as lowering writes it: the check on
/// `_1` and its copy path, `copy_path` statements long, rebuilding the
/// tuple; the check on `_1.0` and its copy path cloning the list; then the
/// store.
fn tuple_element_stored(copy_path: Vec<Statement>) -> Body {
    let stored = assign(
        Place {
            local: Local(1),
            projection: vec![PlaceElem::Field(0), PlaceElem::index(Local(5))],
        },
        Rvalue::Use(constant(7)),
    );
    let blocks = vec![
        block(
            Vec::new(),
            runtime(rt::RC_IS_SHARED, vec![copy(local(1))], 2, 1),
        ),
        block(Vec::new(), branch(2, 3, 2)),
        block(copy_path, goto(3)),
        block(
            vec![set(5, 0)],
            runtime(rt::RC_IS_SHARED, vec![copy(field(1, 0))], 6, 4),
        ),
        block(Vec::new(), branch(6, 6, 5)),
        block(
            Vec::new(),
            runtime(rt::LIST_CLONE, vec![copy(field(1, 0))], 3, 7),
        ),
        returning(vec![stored]),
        block(
            vec![
                release(field(1, 0)),
                statement(StatementKind::Reassign(
                    field(1, 0),
                    Rvalue::Use(moved(local(3))),
                )),
            ],
            goto(6),
        ),
    ];
    body_of(&pair_locals(), 1, blocks)
}

/// The copy path of a tuple rebuilds it from its elements into a fresh
/// block only the parameter then holds.
#[test]
fn an_element_stored_through_a_tuple_rebuilt_on_its_copy_path_is_clean() {
    let tuple = AggregateKind::Tuple(ty(list_pair()));
    assert_clean(&tuple_element_stored(rebuilt_holder(1, tuple, &[0, 1], 7)));
}

/// A copy path that skips the rebuild leaves the store landing in a list
/// held by a tuple another name may hold.
#[test]
fn an_element_stored_through_a_tuple_never_rebuilt_is_flagged() {
    let found = findings(&tuple_element_stored(Vec::new()));
    assert_eq!(found.len(), 1, "{found:?}");
    let message = &found[0].message;
    assert!(
        message.contains("`_1.0[_5]`") && message.contains("`_1`, which holds it"),
        "{message}"
    );
}

/// A rebuilt tuple another name copies before it is moved in is not the
/// parameter's alone.
#[test]
fn an_element_stored_through_a_rebuilt_tuple_copied_before_its_move_is_flagged() {
    let tuple = AggregateKind::Tuple(ty(list_pair()));
    let mut copy_path = rebuilt_holder(1, tuple, &[0, 1], 7);
    copy_path.insert(2, retain(local(7)));
    let found = findings(&tuple_element_stored(copy_path));
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].message.contains("`_1`, which holds it"),
        "{found:?}"
    );
}

/// The lowered `main` of a program writing, by an element store and by a
/// push, the list held in a tuple that a second binding shares. The tuple is
/// too large to hold in place, so the two bindings share one block.
fn shared_tuple_written() -> (Body, OwnershipFacts) {
    main_of(
        "use system.io\nuse system.collections.list\n\nfn main()\n    \
         var a = List([1, 2, 3])\n    \
         let wide = (1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16)\n    \
         var t = (a, wide)\n    var u = t\n    \
         t.0[0] = 100\n    t.0.push(9)\n    \
         println(f\"{a[0]} {t.0[0]} {u.0[0]} {t.0.length()} {u.0.length()}\")\n",
    )
}

/// The answer of every sharing check `body` asks of a whole tuple local.
fn tuple_sharing_answers(body: &Body) -> Vec<Place> {
    (body.basic_blocks.iter())
        .filter_map(|block| match block.terminator.as_ref().map(|t| &t.kind) {
            Some(TerminatorKind::Call {
                func,
                args,
                destination,
                ..
            }) if func.called_runtime_name() == Some(rt::RC_IS_SHARED)
                && args.iter().any(|arg| {
                    arg.place().is_some_and(|place| {
                        place.projection.is_empty()
                            && matches!(body.local_decls[place.local.0].ty.kind, TypeKind::Tuple(_))
                    })
                }) =>
            {
                Some(destination.clone())
            }
            _ => None,
        })
        .collect()
}

/// A tuple a second binding shares is copied before the list it holds is
/// written, by an element store and by a runtime write alike; with the
/// tuple's copy paths cut out, both writes land in a block the other
/// binding still holds.
#[test]
fn a_write_into_a_list_in_a_shared_tuple_needs_the_tuple_copied_first() {
    let (body, ownership) = shared_tuple_written();
    let intact = verify_unshared_writes(&body, &ownership);
    assert!(intact.is_empty(), "{intact:?}");
    let tuple_checks = tuple_sharing_answers(&body);
    assert_eq!(
        tuple_checks.len(),
        2,
        "the tuple is checked before each write"
    );
    let cut = assuming_unshared(body, &tuple_checks);
    let found = verify_unshared_writes(&cut, &ownership);
    let holder = |violation: &VerificationViolation| {
        violation.local_name == "t" && violation.message.contains("which holds it")
    };
    assert!(
        found
            .iter()
            .any(|v| holder(v) && v.message.contains("stores into")),
        "the element store is flagged: {found:?}"
    );
    assert!(
        found
            .iter()
            .any(|v| holder(v) && v.message.contains(rt::LIST_PUSH)),
        "the push is flagged: {found:?}"
    );
}

/// A tuple held by a map is checked through its lookup, copied back into
/// the map on the shared path, and looked up again before the list it holds
/// is pushed onto; the list's own copy releases and replaces a field of the
/// entry, which leaves the entry known. With the entry's check cut out, the
/// push lands in a tuple another name may hold.
#[test]
fn a_write_into_a_list_in_a_tuple_held_by_a_map_needs_the_entry_checked() {
    let (body, ownership) = main_of(
        "use system.io\nuse system.collections.list\nuse system.collections.map\n\n\
         fn wide() (int, int, int, int, int, int, int, int, int, int, int, int, int, int, int, int)\n    \
         (1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16)\n\n\
         fn main()\n    var a = List([1, 2, 3])\n    var m = {\"k\": (a, wide())}\n    var keep = m[\"k\"]\n    m[\"k\"].0.push(9)\n    \
         println(f\"{a.length()} {keep.0.length()} {m['k'].0.length()}\")\n",
    );
    let intact = verify_unshared_writes(&body, &ownership);
    assert!(intact.is_empty(), "{intact:?}");
    let entry_checks = tuple_sharing_answers(&body);
    assert_eq!(
        entry_checks.len(),
        1,
        "the entry is checked before the push"
    );
    let cut = assuming_unshared(body, &entry_checks);
    let found = verify_unshared_writes(&cut, &ownership);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].message.contains(rt::LIST_PUSH) && found[0].message.contains("which holds it"),
        "{found:?}"
    );
}

/// Locals: 0 void, 1 `Map<int, ([int], int)>`, 2 int, 3 and 5
/// `([int], int)` two lookups of one entry, 4 and 6 bool, 7 `[int]`, 8 void,
/// 9 `Map<int, ([int], int)>`.
fn pair_map_locals() -> Vec<TypeKind> {
    vec![
        TypeKind::Void,
        map_of_pairs(),
        int(),
        list_pair(),
        TypeKind::Boolean,
        list_pair(),
        TypeKind::Boolean,
        list(),
        TypeKind::Void,
        map_of_pairs(),
    ]
}

/// `m[1].0.push(7)`: the entry looked up into `_3` and checked, looked up
/// again into `_5`, whose list is checked, then `between` before the push
/// onto `_5.0`.
fn entry_list_pushed(between: Vec<Statement>) -> Body {
    let get = |dest: usize, target: usize| {
        runtime(
            rt::MAP_GET_CHECKED,
            vec![copy(local(1)), copy(local(2))],
            dest,
            target,
        )
    };
    let blocks = vec![
        block(Vec::new(), runtime(rt::MAP_NEW, Vec::new(), 1, 1)),
        block(
            Vec::new(),
            runtime(rt::MAP_COW, vec![moved(local(1))], 9, 2),
        ),
        block(vec![move_into(1, 9), set(2, 1)], get(3, 3)),
        block(
            Vec::new(),
            runtime(rt::RC_IS_SHARED, vec![copy(local(3))], 4, 4),
        ),
        block(Vec::new(), branch(4, 5, 10)),
        block(Vec::new(), get(5, 6)),
        block(
            Vec::new(),
            runtime(rt::RC_IS_SHARED, vec![copy(field(5, 0))], 6, 7),
        ),
        block(Vec::new(), branch(6, 8, 10)),
        block(between, push(field(5, 0), 8, 9)),
        returning(Vec::new()),
        block(Vec::new(), TerminatorKind::Unreachable),
    ];
    body_of(&pair_map_locals(), 0, blocks)
}

/// The list in an entry stays known while nothing names it a second time.
#[test]
fn a_list_in_a_map_entry_checked_through_its_lookup_is_clean() {
    assert_clean(&entry_list_pushed(Vec::new()));
}

/// Two lookups of one key name one entry: a second name taken of the list
/// through the first lookup shares the list the second one writes.
#[test]
fn a_list_in_a_map_entry_shared_through_another_lookup_is_flagged() {
    let shared = vec![
        retain(field(3, 0)),
        assign(local(7), Rvalue::Use(copy(field(3, 0)))),
    ];
    assert_one_finding(&entry_list_pushed(shared), "_5.0", rt::LIST_PUSH);
}

/// Locals: 0 void, 1 `[[int]]`, 2 int, 3 void, 4 `[int]` the borrow of an
/// element, 5 void, 6 `[[int]]` a borrow of the whole list, 7 `[int]` a
/// borrow of the element borrow.
fn borrow_locals() -> Vec<TypeKind> {
    vec![
        TypeKind::Void,
        list_of(list()),
        int(),
        TypeKind::Void,
        list(),
        TypeKind::Void,
        list_of(list()),
        list(),
    ]
}

/// `_1 = new; _2 = 0; <defined>; f(_handed); push(_1, 7)`, with every local
/// `defined` gives a value recorded as borrowing from `_1`.
fn borrow_lent_then_pushed(defined: Vec<Statement>, handed: usize) -> (Body, OwnershipFacts) {
    let mut ownership = OwnershipFacts::default();
    for written in defined.iter().filter_map(Statement::written_place) {
        ownership
            .borrowed_locals
            .insert(written.local, vec![Local(1)]);
    }
    let blocks = vec![
        block(Vec::new(), runtime(rt::LIST_NEW, vec![constant(8)], 1, 1)),
        block(
            [vec![set(2, 0)], defined].concat(),
            program(vec![copy(local(handed))], 3, 2),
        ),
        block(Vec::new(), push(local(1), 5, 3)),
        returning(Vec::new()),
    ];
    (body_of(&borrow_locals(), 0, blocks), ownership)
}

fn element_borrow() -> Statement {
    assign(local(4), Rvalue::Use(copy(element(1, 2))))
}

/// A borrow of an element names that element alone: a callee handed it may
/// keep the element, but nothing inside an element reaches the block of a
/// list no other name holds, so the list stays the program's own.
#[test]
fn a_list_whose_element_borrow_is_handed_to_a_function_of_the_program_stays_checked() {
    let (body, ownership) = borrow_lent_then_pushed(vec![element_borrow()], 4);
    let found = verify_unshared_writes(&body, &ownership);
    assert!(found.is_empty(), "{found:?}");
}

/// A borrow copied whole out of an element borrow names that element too.
#[test]
fn a_list_whose_element_borrow_is_copied_into_another_borrow_and_handed_on_stays_checked() {
    let rebound = copy_into(7, 4);
    let (body, ownership) = borrow_lent_then_pushed(vec![element_borrow(), rebound], 7);
    let found = verify_unshared_writes(&body, &ownership);
    assert!(found.is_empty(), "{found:?}");
}

/// A borrow of the whole list is a second name of its block, and a callee
/// handed it may keep a reference of its own: the push may land in a block
/// two names share.
#[test]
fn a_list_whose_whole_borrow_is_handed_to_a_function_of_the_program_is_flagged() {
    let (body, ownership) = borrow_lent_then_pushed(vec![copy_into(6, 1)], 6);
    let found = verify_unshared_writes(&body, &ownership);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].message.contains("`_1`"), "{found:?}");
}

/// A borrow copied out of a whole borrow of the list names the list's block
/// too.
#[test]
fn a_list_whose_whole_borrow_is_copied_into_another_borrow_and_handed_on_is_flagged() {
    let mut ownership = OwnershipFacts::default();
    ownership.borrowed_locals.insert(Local(6), vec![Local(1)]);
    ownership
        .borrowed_locals
        .insert(Local(7), vec![Local(6), Local(1)]);
    let blocks = vec![
        block(Vec::new(), runtime(rt::LIST_NEW, vec![constant(8)], 1, 1)),
        block(
            vec![copy_into(6, 1), copy_into(7, 6)],
            program(vec![copy(local(7))], 3, 2),
        ),
        block(Vec::new(), push(local(1), 5, 3)),
        returning(Vec::new()),
    ];
    let found = verify_unshared_writes(&body_of(&borrow_locals(), 0, blocks), &ownership);
    assert_eq!(found.len(), 1, "{found:?}");
}

/// A borrow given a value by a call names whatever the callee handed back:
/// nothing says it is not the whole list, so handing it on forgets the list.
#[test]
fn a_list_whose_borrow_a_call_gave_is_handed_on_is_flagged() {
    let mut ownership = OwnershipFacts::default();
    ownership.borrowed_locals.insert(Local(4), vec![Local(1)]);
    let blocks = vec![
        block(Vec::new(), runtime(rt::LIST_NEW, vec![constant(8)], 1, 1)),
        block(vec![element_borrow()], program(Vec::new(), 4, 2)),
        block(Vec::new(), program(vec![copy(local(4))], 3, 3)),
        block(Vec::new(), push(local(1), 5, 4)),
        returning(Vec::new()),
    ];
    let found = verify_unshared_writes(&body_of(&borrow_locals(), 0, blocks), &ownership);
    assert_eq!(found.len(), 1, "{found:?}");
}

/// The lowered program: an element read into a binding borrows it, the
/// binding is lent to a function and to an operator's method, and the list
/// is written in place after each, by an index store and by a push.
#[test]
fn a_list_written_after_its_element_borrow_is_lent_keeps_its_proof() {
    let prelude = "use system.io\nuse system.ops\nuse system.collections.list\n\n\
                   class Num implements Addable\n    public var id int\n    \
                   fn init(id int)\n        self.id = id\n    fn drop(self)\n        \
                   println(f\"closed {self.id}\")\n    public fn concat(other Num) Num\n        \
                   return Num(self.id + other.id)\n\nfn look(n Num) int\n    return n.id\n\n";
    let mains = [
        "fn main()\n    var l = List<Num>()\n    l.push(Num(1))\n    var y = l[0]\n    \
         let k = look(y)\n    l[0] = Num(7)\n    println(f\"{k}\")\n",
        "fn main()\n    var l = List<Num>()\n    l.push(Num(1))\n    var y = l[0]\n    \
         let z = Num(5) + y\n    l[0] = Num(7)\n    println(f\"{z.id}\")\n",
        "fn main()\n    var l = List<Num>()\n    l.push(Num(1))\n    let y = l[0]\n    \
         let k = look(y)\n    l.push(Num(7))\n    println(f\"{k}\")\n",
    ];
    for main in mains {
        let (body, ownership) = main_of(&format!("{prelude}{main}"));
        let found = verify_unshared_writes(&body, &ownership);
        assert!(found.is_empty(), "{main}\n{found:?}");
    }
}

/// Locals: 0 void, 1 `Bag?`, 2 `Bag`, 3 `[int]`, 4 void, 5 `Bag`.
fn optional_bag_locals() -> Vec<TypeKind> {
    vec![
        TypeKind::Void,
        TypeKind::Option(Box::new(ty(bag()))),
        bag(),
        list(),
        TypeKind::Void,
        bag(),
    ]
}

/// `_3 = new; _2 = Bag { move _3 }; <between>; _1 = Some(move _2);
/// StorageDead(_2); f(out _1.0.0)`: a value built afresh, wrapped `Some`
/// into an optional, whose payload's field a call takes `out`.
fn wrapped_then_taken(between: Vec<Statement>) -> Body {
    let built = Rvalue::Aggregate(AggregateKind::Struct(ty(bag())), vec![moved(local(3))]);
    let optional = ty(TypeKind::Option(Box::new(ty(bag()))));
    let wrapped = Rvalue::Aggregate(AggregateKind::Option(optional), vec![moved(local(2))]);
    let mut statements = vec![assign(local(2), built)];
    statements.extend(between);
    statements.push(assign(local(1), wrapped));
    statements.push(statement(StatementKind::storage_dead(local(2))));
    let payload_field = Place {
        local: Local(1),
        projection: vec![PlaceElem::Field(0), PlaceElem::Field(0)],
    };
    let blocks = vec![
        block(Vec::new(), runtime(rt::LIST_NEW, vec![constant(8)], 3, 1)),
        block(statements, program_taking(payload_field, 4, 2)),
        returning(Vec::new()),
    ];
    body_of(&optional_bag_locals(), 0, blocks)
}

#[test]
fn a_payload_taken_out_of_a_value_just_built_and_wrapped_in_some_is_clean() {
    assert_clean(&wrapped_then_taken(Vec::new()));
}

#[test]
fn a_payload_taken_out_of_a_wrapped_value_another_name_copied_is_flagged() {
    let body = wrapped_then_taken(vec![copy_into(5, 2)]);
    assert_one_finding(&body, "_1.0", "takes `_1.0.0` out");
}

#[test]
fn a_payload_taken_out_of_a_wrapped_value_not_known_unshared_is_flagged() {
    let optional = ty(TypeKind::Option(Box::new(ty(bag()))));
    let wrapped = Rvalue::Aggregate(AggregateKind::Option(optional), vec![moved(local(2))]);
    let payload_field = Place {
        local: Local(1),
        projection: vec![PlaceElem::Field(0), PlaceElem::Field(0)],
    };
    let blocks = vec![
        block(Vec::new(), program(Vec::new(), 2, 1)),
        block(
            vec![assign(local(1), wrapped)],
            program_taking(payload_field, 4, 2),
        ),
        returning(Vec::new()),
    ];
    let body = body_of(&optional_bag_locals(), 0, blocks);
    assert_one_finding(&body, "_1.0", "takes `_1.0.0` out");
}

/// `enum Label`: `Blank` (discriminant 0) and `Named([int])` (discriminant
/// 1), an enum held as a counted block.
fn label() -> TypeKind {
    TypeKind::Custom("Label".to_string(), None)
}

/// `Label.Named(..)` built into `dest`, its payload an empty list `_4`.
fn named_into(dest: usize) -> Statement {
    let kind = AggregateKind::Enum(Rc::from("Label"), Rc::from("Named"));
    assign(
        local(dest),
        Rvalue::Aggregate(kind, vec![constant(1), moved(local(4))]),
    )
}

/// `_1` given by `statements`, then `f(out _1.<1>0)`: the payload field of
/// the `Named` variant `_1` holds, taken out for a call.
fn payload_taken_out(statements: Vec<Statement>) -> Body {
    let locals = vec![TypeKind::Void, label(), TypeKind::Void, label(), list()];
    let payload = Place {
        local: Local(1),
        projection: vec![PlaceElem::VariantField {
            variant: 1,
            field: 0,
        }],
    };
    let blocks = vec![
        block(statements, program_taking(payload, 2, 1)),
        returning(Vec::new()),
    ];
    body_of(&locals, 0, blocks)
}

#[test]
fn a_payload_field_taken_out_of_an_enum_just_built_is_clean() {
    assert_clean(&payload_taken_out(vec![named_into(1)]));
}

#[test]
fn a_payload_field_taken_out_of_an_enum_another_name_holds_is_flagged() {
    let shared = payload_taken_out(vec![named_into(3), copy_into(1, 3)]);
    let found = findings(&shared);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0]
            .message
            .contains("`_1.<1>0` out for a call while `_1`"),
        "{}",
        found[0].message
    );
}

/// `String?`, an optional held as the string's own pointer.
fn optional_string() -> TypeKind {
    TypeKind::Option(Box::new(ty(TypeKind::String)))
}

/// `String??`, whose outer layer is a box of its own around the string's
/// nullable pointer.
fn boxed_optional_string() -> TypeKind {
    TypeKind::Option(Box::new(ty(optional_string())))
}

/// `Some(<operand>)` built as a `String??`: a box of its own.
fn boxed_some(operand: Operand) -> Rvalue {
    Rvalue::Aggregate(
        AggregateKind::Option(ty(boxed_optional_string())),
        vec![operand],
    )
}

/// Locals: 0 void, 1 `String??`, 2 `String??`, 3 bool, 4 `String??` the
/// rebuilt box, 5 `String?`.
fn boxed_layer_locals() -> Vec<TypeKind> {
    vec![
        TypeKind::Void,
        boxed_optional_string(),
        boxed_optional_string(),
        TypeKind::Boolean,
        boxed_optional_string(),
        optional_string(),
    ]
}

/// `_1.0 = move _5`: a store into the box the outer layer of `_1` holds.
fn stored_through_box() -> Statement {
    assign(field(1, 0), Rvalue::Use(moved(local(5))))
}

#[test]
fn a_store_through_a_boxed_optional_layer_just_built_is_clean() {
    let blocks = vec![returning(vec![
        assign(local(1), boxed_some(moved(local(5)))),
        stored_through_box(),
    ])];
    assert_clean(&body_of(&boxed_layer_locals(), 0, blocks));
}

#[test]
fn a_store_through_a_boxed_optional_layer_another_name_holds_is_flagged() {
    let blocks = vec![returning(vec![
        assign(local(2), boxed_some(moved(local(5)))),
        copy_into(1, 2),
        stored_through_box(),
    ])];
    let found = findings(&body_of(&boxed_layer_locals(), 0, blocks));
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0]
            .message
            .contains("stores into `_1.0` in place while `_1`, which holds it"),
        "{}",
        found[0].message
    );
}

/// `_1` shares `_2`'s box; the box is checked and, when shared, rebuilt
/// from its content and written back before `_1.0` is stored into, as
/// lowering writes it. `skip_rebuild` leaves the shared path without it.
fn boxed_layer_checked_then_stored(skip_rebuild: bool) -> Body {
    let rebuilt = vec![
        assign(local(4), boxed_some(copy(field(1, 0)))),
        statement(StatementKind::Reassign(
            local(1),
            Rvalue::Use(moved(local(4))),
        )),
    ];
    let blocks = vec![
        block(
            vec![
                assign(local(2), boxed_some(moved(local(5)))),
                copy_into(1, 2),
            ],
            runtime(rt::RC_IS_SHARED, vec![copy(local(1))], 3, 1),
        ),
        block(Vec::new(), branch(3, 3, 2)),
        block(if skip_rebuild { Vec::new() } else { rebuilt }, goto(3)),
        returning(vec![stored_through_box()]),
    ];
    body_of(&boxed_layer_locals(), 0, blocks)
}

#[test]
fn a_store_through_a_boxed_optional_layer_checked_and_rebuilt_is_clean() {
    assert_clean(&boxed_layer_checked_then_stored(false));
}

#[test]
fn a_store_through_a_boxed_optional_layer_checked_but_not_rebuilt_is_flagged() {
    let found = findings(&boxed_layer_checked_then_stored(true));
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].message.contains("`_1.0`"), "{}", found[0].message);
}
