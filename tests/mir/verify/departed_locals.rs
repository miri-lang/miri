// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Tests for the rule that a local which gave up its value — a `move` handed
//! it on, a release gave it up, its storage ended — is neither read nor
//! released again until something re-binds it, and that a place under a
//! local a release gave up is not read until a store fills it again.
//!
//! Each broken fixture is the defect the rule exists for, built by hand; each
//! accepted one is the shape the passes producing a `move` actually leave, so
//! the rule is seen telling the two apart rather than reporting nothing.

use miri::ast::literal::Literal;
use miri::ast::types::{Type, TypeKind};
use miri::error::syntax::Span;
use miri::mir::block::{BasicBlock, BasicBlockData};
use miri::mir::place::PlaceElem;
use miri::mir::symbol::Symbol;
use miri::mir::verify::{verify_departed_locals, VerificationViolation};
use miri::mir::{
    Body, Constant, Discriminant, EndCause, ExecutionModel, FlagOf, Local, LocalDecl, Operand,
    Place, Rvalue, Statement, StatementKind, Terminator, TerminatorKind,
};
use miri::type_checker::value_class::CountedAggregates;
use miri::type_checker::ModuleId;

fn span() -> Span {
    Span::new(0, 0)
}

fn string_ty() -> Type {
    Type::new(TypeKind::String, span())
}

fn place(local: usize) -> Place {
    Place::new(Local(local))
}

fn stmt(kind: StatementKind) -> Statement {
    Statement { kind, span: span() }
}

fn constant(ty: Type, literal: Literal) -> Operand {
    Operand::Constant(Box::new(Constant {
        ty,
        literal,
        span: span(),
    }))
}

fn assign_fresh(local: usize) -> Statement {
    let fresh = constant(string_ty(), Literal::String("x".to_string()));
    stmt(StatementKind::Assign(place(local), Rvalue::Use(fresh)))
}

fn assign(dest: usize, operand: Operand) -> Statement {
    stmt(StatementKind::Assign(place(dest), Rvalue::Use(operand)))
}

fn moved(local: usize) -> Operand {
    Operand::Move(place(local))
}

fn copied(local: usize) -> Operand {
    Operand::Copy(place(local))
}

fn decref(local: usize) -> Statement {
    stmt(StatementKind::DecRef(place(local)))
}

fn storage_dead(local: usize) -> Statement {
    stmt(StatementKind::storage_dead(place(local)))
}

fn consumed_end(local: usize) -> Statement {
    stmt(StatementKind::StorageDead(place(local), EndCause::Consumed))
}

fn block(statements: Vec<Statement>, kind: TerminatorKind) -> BasicBlockData {
    BasicBlockData {
        statements,
        terminator: Some(Terminator { kind, span: span() }),
        is_cleanup: false,
    }
}

fn goto(target: usize) -> TerminatorKind {
    TerminatorKind::Goto {
        target: BasicBlock(target),
    }
}

fn branch(then_block: usize, else_block: usize) -> TerminatorKind {
    TerminatorKind::SwitchInt {
        discr: constant(Type::new(TypeKind::Boolean, span()), Literal::Boolean(true)),
        targets: vec![(Discriminant::bool_true(), BasicBlock(then_block))],
        otherwise: BasicBlock(else_block),
    }
}

/// A call to a program function handing back a string into `destination`.
fn call(args: Vec<Operand>, destination: usize, target: usize) -> TerminatorKind {
    let mut func = Operand::function(
        Symbol::declared_function(&ModuleId::Program, "callee"),
        span(),
    );
    if let Operand::Function(function) = &mut func {
        function.ty = string_ty();
    }
    TerminatorKind::Call {
        func,
        args,
        arg_modes: Vec::new(),
        arg_handles: Vec::new(),
        flags: miri::mir::CallFlags::default(),
        destination: place(destination),
        target: Some(BasicBlock(target)),
    }
}

/// A body of `blocks` whose local 0 is the void return slot and locals 1 to
/// 3 are strings.
fn body_of(blocks: Vec<BasicBlockData>, model: ExecutionModel) -> Body {
    let mut body = Body::new(0, span(), model);
    body.new_local(LocalDecl::new(Type::new(TypeKind::Void, span()), span()));
    for _ in 1..=3 {
        body.new_local(LocalDecl::new(string_ty(), span()));
    }
    body.basic_blocks.extend(blocks);
    body
}

fn host_body(blocks: Vec<BasicBlockData>) -> Body {
    body_of(blocks, ExecutionModel::Cpu)
}

fn messages(violations: &[VerificationViolation]) -> String {
    violations
        .iter()
        .map(VerificationViolation::to_string)
        .collect::<Vec<_>>()
        .join("; ")
}

/// `body` raises exactly one finding, against `_1`, carrying every fragment.
fn assert_one_finding(body: &Body, fragments: &[&str]) {
    let violations = verify_departed_locals(body);
    let text = messages(&violations);
    assert_eq!(violations.len(), 1, "expected one finding, got: {text}");
    assert_eq!(violations[0].local, Local(1), "{text}");
    for fragment in fragments {
        assert!(text.contains(fragment), "expected `{fragment}` in: {text}");
    }
}

fn assert_clean(body: &Body) {
    let violations = verify_departed_locals(body);
    assert!(violations.is_empty(), "{}", messages(&violations));
}

#[test]
fn a_release_after_a_move_is_flagged() {
    let body = host_body(vec![block(
        vec![assign_fresh(1), assign(2, moved(1)), decref(1), decref(2)],
        TerminatorKind::Return,
    )]);
    assert_one_finding(&body, &["bb0[1]", "bb0[2]", "released"]);
}

#[test]
fn a_release_after_a_join_one_of_whose_paths_moved_is_flagged() {
    let body = host_body(vec![
        block(vec![assign_fresh(1)], branch(1, 2)),
        block(vec![assign(2, moved(1)), decref(2)], goto(3)),
        block(Vec::new(), goto(3)),
        block(vec![decref(1)], TerminatorKind::Return),
    ]);
    assert_one_finding(&body, &["bb1[0]", "bb3[0]"]);
}

#[test]
fn a_release_after_the_moved_local_is_re_bound_is_accepted() {
    let body = host_body(vec![block(
        vec![
            assign_fresh(1),
            assign(2, moved(1)),
            assign_fresh(1),
            decref(1),
            decref(2),
        ],
        TerminatorKind::Return,
    )]);
    assert_clean(&body);
}

#[test]
fn a_read_after_a_call_took_the_local_by_move_is_flagged() {
    let body = host_body(vec![
        block(vec![assign_fresh(1)], call(vec![moved(1)], 3, 1)),
        block(
            vec![assign(2, copied(1)), decref(3)],
            TerminatorKind::Return,
        ),
    ]);
    assert_one_finding(&body, &["bb0 terminator", "bb1[0]", "read"]);
}

/// One reference handed on twice by one call: each parameter would own it.
fn field_of(local: usize) -> Operand {
    Operand::Copy(Place {
        local: Local(local),
        projection: vec![PlaceElem::Field(0)],
    })
}

#[test]
fn a_field_read_beside_the_move_in_one_call_is_accepted() {
    let body = host_body(vec![
        block(
            vec![assign_fresh(1)],
            call(vec![field_of(1), moved(1)], 3, 1),
        ),
        block(vec![decref(3)], TerminatorKind::Return),
    ]);
    assert_clean(&body);
}

#[test]
fn a_field_read_after_a_call_moved_the_local_beside_it_is_flagged() {
    let body = host_body(vec![
        block(
            vec![assign_fresh(1)],
            call(vec![field_of(1), moved(1)], 3, 1),
        ),
        block(
            vec![stmt(StatementKind::Assign(
                place(2),
                Rvalue::Use(field_of(1)),
            ))],
            TerminatorKind::Return,
        ),
    ]);
    assert_one_finding(&body, &["bb0 terminator", "bb1[0]", "read"]);
}

#[test]
fn a_local_moved_twice_in_one_call_is_flagged() {
    let body = host_body(vec![
        block(vec![assign_fresh(1)], call(vec![moved(1), moved(1)], 3, 1)),
        block(vec![decref(3)], TerminatorKind::Return),
    ]);
    assert_one_finding(&body, &["bb0 terminator", "moved again"]);
}

/// The same call reading the local once by copy and once by move hands its
/// reference on once.
#[test]
fn a_local_moved_once_beside_a_copy_in_one_call_is_accepted() {
    let body = host_body(vec![
        block(vec![assign_fresh(1)], call(vec![copied(1), moved(1)], 3, 1)),
        block(vec![decref(3)], TerminatorKind::Return),
    ]);
    assert_clean(&body);
}

#[test]
fn a_copy_on_write_handing_the_value_back_is_accepted() {
    let body = host_body(vec![
        block(vec![assign_fresh(1)], call(vec![moved(1)], 3, 1)),
        block(vec![assign(1, moved(3)), decref(1)], TerminatorKind::Return),
    ]);
    assert_clean(&body);
}

#[test]
fn a_second_read_before_the_copy_on_write_hands_the_value_back_is_flagged() {
    let body = host_body(vec![
        block(vec![assign_fresh(1)], call(vec![moved(1)], 3, 1)),
        block(
            vec![assign(2, copied(1)), assign(1, moved(3)), decref(1)],
            TerminatorKind::Return,
        ),
    ]);
    assert_one_finding(&body, &["bb0 terminator", "bb1[0]"]);
}

#[test]
fn a_call_writing_its_result_into_the_moved_local_re_binds_it() {
    let body = host_body(vec![
        block(vec![assign_fresh(1)], call(vec![moved(1)], 1, 1)),
        block(vec![decref(1)], TerminatorKind::Return),
    ]);
    assert_clean(&body);
}

#[test]
fn the_end_of_a_moved_local_s_storage_is_not_a_release() {
    let body = host_body(vec![block(
        vec![
            assign_fresh(1),
            assign(2, moved(1)),
            storage_dead(1),
            decref(2),
        ],
        TerminatorKind::Return,
    )]);
    assert_clean(&body);
}

#[test]
fn a_move_on_one_turn_of_a_loop_is_seen_by_the_next_turn() {
    let body = host_body(vec![
        block(vec![assign_fresh(1)], goto(1)),
        block(vec![assign(2, copied(1))], branch(2, 3)),
        block(vec![assign(3, moved(1)), decref(3)], goto(1)),
        block(vec![decref(1)], TerminatorKind::Return),
    ]);
    let violations = verify_departed_locals(&body);
    let text = messages(&violations);
    assert!(text.contains("bb2[0]") && text.contains("bb1[0]"), "{text}");
}

#[test]
fn a_body_running_on_a_gpu_is_not_checked() {
    let body = body_of(
        vec![block(
            vec![assign_fresh(1), assign(2, moved(1)), decref(1)],
            TerminatorKind::Return,
        )],
        ExecutionModel::GpuKernel,
    );
    assert_clean(&body);
}

#[test]
fn a_move_of_a_projection_is_flagged() {
    let mut projected = place(1);
    projected.projection.push(miri::mir::PlaceElem::Field(0));
    let body = host_body(vec![block(
        vec![assign_fresh(1), assign(2, Operand::Move(projected))],
        TerminatorKind::Return,
    )]);
    assert_one_finding(&body, &["through a projection", "bb0[1]"]);
}

/// A drop-flagged end: `_1` is moved on one arm and its storage ends there,
/// clearing its flag, `_4`, which is set where `_1` is bound. The release
/// behind the set flag is reached only by the path that did not move it,
/// unless `clears_where_moved` is false.
fn flag_guarded_release(flag_marks_one: bool, clears_where_moved: bool) -> Body {
    let flag = 4;
    let set = |value: bool| {
        let operand = constant(
            Type::new(TypeKind::Boolean, span()),
            Literal::Boolean(value),
        );
        assign(flag, operand)
    };
    let mut body = host_body(vec![
        block(vec![assign_fresh(1), set(true)], branch(1, 2)),
        block(
            [assign(2, moved(1)), consumed_end(1)]
                .into_iter()
                .chain(clears_where_moved.then(|| set(false)))
                .collect(),
            goto(3),
        ),
        block(vec![], goto(3)),
        block(
            vec![],
            TerminatorKind::SwitchInt {
                discr: copied(flag),
                targets: vec![(Discriminant::bool_false(), BasicBlock(5))],
                otherwise: BasicBlock(4),
            },
        ),
        block(vec![decref(1), storage_dead(1)], goto(5)),
        block(vec![], TerminatorKind::Return),
    ]);
    let mut decl = LocalDecl::new(Type::new(TypeKind::Boolean, span()), span());
    if flag_marks_one {
        decl.flag_of = Some(FlagOf::Drop(Local(1)));
    }
    body.new_local(decl);
    body
}

#[test]
fn a_release_behind_the_set_drop_flag_of_a_moved_local_is_accepted() {
    assert_clean(&flag_guarded_release(true, true));
}

#[test]
fn a_release_behind_a_flag_that_guards_nothing_is_still_flagged() {
    assert_one_finding(&flag_guarded_release(false, true), &["released", "bb4[0]"]);
}

#[test]
fn a_release_behind_a_flag_never_cleared_where_the_local_was_moved_is_flagged() {
    assert_one_finding(&flag_guarded_release(true, false), &["released", "bb4[0]"]);
}

fn moved_end(local: usize) -> Statement {
    stmt(StatementKind::StorageDead(place(local), EndCause::Moved))
}

/// A call took the binding by `move`, so its end there releases nothing.
#[test]
fn a_moved_end_after_the_call_that_moved_the_local_is_accepted() {
    let body = host_body(vec![
        block(vec![assign_fresh(1)], call(vec![moved(1)], 3, 1)),
        block(vec![moved_end(1), decref(3)], TerminatorKind::Return),
    ]);
    assert_clean(&body);
}

/// A consuming end written as moved where nothing moved the binding keeps a
/// reference nothing releases.
#[test]
fn a_moved_end_no_move_reaches_is_flagged() {
    let body = host_body(vec![
        block(vec![assign_fresh(1)], call(vec![copied(1)], 3, 1)),
        block(vec![moved_end(1), decref(3)], TerminatorKind::Return),
    ]);
    assert_one_finding(&body, &["bb1[0]", "ended as moved"]);
}

/// Every path into a moved end must have moved the binding.
#[test]
fn a_moved_end_one_path_into_which_never_moved_the_local_is_flagged() {
    let body = host_body(vec![
        block(vec![assign_fresh(1)], branch(1, 2)),
        block(vec![assign(2, moved(1)), decref(2)], goto(3)),
        block(Vec::new(), goto(3)),
        block(vec![moved_end(1)], TerminatorKind::Return),
    ]);
    assert_one_finding(&body, &["bb3[0]", "ended as moved"]);
}

/// A binding whose storage starts and ends with nothing binding it between
/// holds no reference, so its end releases nothing and may be written moved.
#[test]
fn a_moved_end_of_a_binding_never_bound_since_its_storage_started_is_accepted() {
    let body = host_body(vec![block(
        vec![stmt(StatementKind::StorageLive(place(1))), moved_end(1)],
        TerminatorKind::Return,
    )]);
    assert_clean(&body);
}

/// A binding bound after its storage starts holds a reference again.
#[test]
fn a_moved_end_of_a_binding_bound_since_its_storage_started_is_flagged() {
    let body = host_body(vec![block(
        vec![
            stmt(StatementKind::StorageLive(place(1))),
            assign_fresh(1),
            moved_end(1),
        ],
        TerminatorKind::Return,
    )]);
    assert_one_finding(&body, &["bb0[2]", "ended as moved"]);
}

/// A binding re-bound after a move holds a reference again.
#[test]
fn a_moved_end_after_the_moved_local_is_re_bound_is_flagged() {
    let body = host_body(vec![
        block(vec![assign_fresh(1)], call(vec![moved(1)], 3, 1)),
        block(
            vec![assign_fresh(1), moved_end(1), decref(3)],
            TerminatorKind::Return,
        ),
    ]);
    assert_one_finding(&body, &["bb1[1]", "ended as moved"]);
}

/// A moved end spelled as a consuming one is released by reference counting
/// after the move took the reference: the release after a move is the finding.
#[test]
fn a_moved_binding_released_at_a_consuming_end_is_flagged() {
    let body = host_body(vec![
        block(vec![assign_fresh(1)], call(vec![moved(1)], 3, 1)),
        block(
            vec![decref(1), consumed_end(1), decref(3)],
            TerminatorKind::Return,
        ),
    ]);
    assert_one_finding(&body, &["bb0 terminator", "bb1[0]", "released"]);
}

/// The caller of a function owning the handle it keeps, with its `move` of
/// the handle turned into a copy: the moved end after the call is reached
/// with the handle still held.
#[test]
fn a_kept_argument_whose_move_is_turned_into_a_copy_is_flagged() {
    use super::resource_transfers::{owned_local, Compiled, KEEPER};
    let compiled = Compiled::of(KEEPER);
    let (mut body, _) = compiled.body("main");
    let h = owned_local(&body, "h");
    assert!(verify_departed_locals(&body).is_empty(), "{body}");
    for block in &mut body.basic_blocks {
        if let Some(TerminatorKind::Call { args, .. }) = block
            .terminator
            .as_mut()
            .map(|terminator| &mut terminator.kind)
        {
            for arg in args.iter_mut() {
                if *arg == Operand::Move(Place::new(h)) {
                    *arg = Operand::Copy(Place::new(h));
                }
            }
        }
    }
    let found = verify_departed_locals(&body);
    let text = messages(&found);
    assert_eq!(found.len(), 1, "{text}\n{body}");
    assert_eq!(found[0].local, h, "{text}");
    assert!(text.contains("ended as moved"), "{text}");
}

/// A body like [`host_body`] whose local 1 is a `String?`, held as its
/// payload's own pointer, and local 2 a string.
fn optional_payload_body(statements: Vec<Statement>) -> Body {
    let mut body = Body::new(0, span(), ExecutionModel::Cpu);
    body.new_local(LocalDecl::new(Type::new(TypeKind::Void, span()), span()));
    let optional = Type::new(TypeKind::Option(Box::new(string_ty())), span());
    body.new_local(LocalDecl::new(optional, span()));
    body.new_local(LocalDecl::new(string_ty(), span()));
    body.basic_blocks
        .push(block(statements, TerminatorKind::Return));
    body
}

fn payload_of(local: usize) -> Place {
    Place {
        local: Local(local),
        projection: vec![miri::mir::place::PlaceElem::Field(0)],
    }
}

#[test]
fn moving_the_payload_of_an_optional_held_as_its_pointer_moves_the_optional() {
    let body = optional_payload_body(vec![
        assign(2, Operand::Move(payload_of(1))),
        decref(1),
        decref(2),
    ]);
    assert_one_finding(&body, &["bb0[0]", "bb0[1]", "released"]);
}

#[test]
fn moving_the_payload_of_an_optional_and_ending_it_is_accepted() {
    let body = optional_payload_body(vec![
        assign(2, Operand::Move(payload_of(1))),
        storage_dead(1),
        decref(2),
    ]);
    assert_clean(&body);
}

#[test]
fn moving_a_field_of_a_value_other_than_an_optional_is_flagged() {
    let mut body = optional_payload_body(vec![
        assign(2, Operand::Move(payload_of(1))),
        storage_dead(1),
        decref(2),
    ]);
    body.local_decls[1].ty = string_ty();
    assert_one_finding(&body, &["projection"]);
}

/// A body like [`optional_payload_body`] whose blocks are `blocks`.
fn optional_payload_blocks(blocks: Vec<BasicBlockData>) -> Body {
    let mut body = optional_payload_body(Vec::new());
    body.basic_blocks = blocks.into();
    body
}

#[test]
fn a_call_handed_the_payload_of_an_optional_by_move_moves_the_optional() {
    let body = optional_payload_blocks(vec![
        block(Vec::new(), call(vec![Operand::Move(payload_of(1))], 2, 1)),
        block(vec![moved_end(1), decref(2)], TerminatorKind::Return),
    ]);
    assert_clean(&body);
}

#[test]
fn a_read_of_an_optional_after_a_call_took_its_payload_by_move_is_flagged() {
    let body = optional_payload_blocks(vec![
        block(Vec::new(), call(vec![Operand::Move(payload_of(1))], 2, 1)),
        block(
            vec![assign(2, copied(1)), moved_end(1), decref(2)],
            TerminatorKind::Return,
        ),
    ]);
    assert_one_finding(&body, &["bb0", "bb1[0]"]);
}

/// A body like [`optional_payload_body`] whose local 1 is a `String??`: a
/// box holding a `String?` held as its payload's own pointer.
fn boxed_payload_body(statements: Vec<Statement>) -> Body {
    let mut body = optional_payload_body(statements);
    let inner = Type::new(TypeKind::Option(Box::new(string_ty())), span());
    body.local_decls[1].ty = Type::new(TypeKind::Option(Box::new(inner)), span());
    body
}

fn boxed_payload_of(local: usize) -> Place {
    let mut payload = payload_of(local);
    payload
        .projection
        .push(miri::mir::place::PlaceElem::Field(0));
    payload
}

/// Writes `None` into the box local 1 holds.
fn empty_box_of_one() -> Statement {
    let inner = Type::new(TypeKind::Option(Box::new(string_ty())), span());
    let absent = constant(inner, Literal::None);
    stmt(StatementKind::Assign(payload_of(1), Rvalue::Use(absent)))
}

#[test]
fn taking_a_payload_out_of_a_box_and_emptying_its_hole_is_accepted() {
    let body = boxed_payload_body(vec![
        assign(2, Operand::Move(boxed_payload_of(1))),
        empty_box_of_one(),
        decref(1),
        decref(2),
    ]);
    assert_clean(&body);
}

#[test]
fn taking_a_payload_out_of_a_box_without_emptying_its_hole_is_flagged() {
    let body = boxed_payload_body(vec![
        assign(2, Operand::Move(boxed_payload_of(1))),
        decref(1),
        decref(2),
    ]);
    assert_one_finding(&body, &["through a projection", "bb0[0]"]);
}

#[test]
fn a_read_between_a_take_and_the_emptying_of_its_hole_is_flagged() {
    let body = boxed_payload_body(vec![
        assign(2, Operand::Move(boxed_payload_of(1))),
        stmt(StatementKind::IncRef(place(1))),
        empty_box_of_one(),
        decref(1),
        decref(2),
    ]);
    assert_one_finding(&body, &["through a projection", "bb0[0]"]);
}

/// A body whose local 1 is an enum `Holder` with one variant `A(String?)`,
/// local 2 a `String?` and local 3 a `String`.
fn enum_payload_body(statements: Vec<Statement>) -> Body {
    use miri::mir::rc::RcClassifier;
    use miri::type_checker::context::{EnumDefinition, TypeDefinition};
    use std::collections::{BTreeMap, HashMap};
    let optional = Type::new(TypeKind::Option(Box::new(string_ty())), span());
    let holder = TypeDefinition::Enum(EnumDefinition {
        declared_order: vec!["A".to_string()],
        variants: BTreeMap::from([("A".to_string(), vec![optional.clone()])]),
        generics: None,
        methods: BTreeMap::new(),
        module: String::new(),
        must_use: false,
        non_exhaustive: false,
    });
    let definitions = HashMap::from([("Holder".to_string(), holder)]);
    let mut body = Body::new(0, span(), ExecutionModel::Cpu);
    body.rc_classifier =
        RcClassifier::new(std::rc::Rc::new(definitions), CountedAggregates::SHIPPED);
    body.new_local(LocalDecl::new(Type::new(TypeKind::Void, span()), span()));
    let enum_ty = Type::new(TypeKind::Custom("Holder".to_string(), None), span());
    body.new_local(LocalDecl::new(enum_ty, span()));
    body.new_local(LocalDecl::new(optional, span()));
    body.new_local(LocalDecl::new(string_ty(), span()));
    body.basic_blocks
        .push(block(statements, TerminatorKind::Return));
    body
}

/// The payload field of the enum local 1 holds.
fn enum_field_of_one() -> Place {
    Place {
        local: Local(1),
        projection: vec![PlaceElem::Field(1)],
    }
}

/// Writes `None` into the payload field of the enum local 1 holds.
fn empty_enum_field_of_one() -> Statement {
    let optional = Type::new(TypeKind::Option(Box::new(string_ty())), span());
    let absent = constant(optional, Literal::None);
    stmt(StatementKind::Assign(
        enum_field_of_one(),
        Rvalue::Use(absent),
    ))
}

#[test]
fn taking_an_optional_out_of_an_enum_payload_and_emptying_its_field_is_accepted() {
    let body = enum_payload_body(vec![
        assign(2, Operand::Move(enum_field_of_one())),
        empty_enum_field_of_one(),
        decref(1),
        decref(2),
    ]);
    assert_clean(&body);
}

#[test]
fn taking_an_optional_out_of_an_enum_payload_without_emptying_its_field_is_flagged() {
    let body = enum_payload_body(vec![
        assign(2, Operand::Move(enum_field_of_one())),
        decref(1),
        decref(2),
    ]);
    assert_one_finding(&body, &["through a projection", "bb0[0]"]);
}

/// A payload held as one counted pointer moves out whole, and the null its
/// hole is left with is read only by the enum's release.
#[test]
fn moving_an_enum_payload_held_as_a_pointer_and_filling_its_hole_is_accepted() {
    let body = enum_payload_body(vec![
        assign(3, Operand::Move(enum_field_of_one())),
        empty_enum_field_of_one(),
        decref(1),
        decref(3),
    ]);
    assert_clean(&body);
}

/// A payload held as bytes has no hole a null can fill.
#[test]
fn moving_an_enum_payload_into_a_value_held_as_bytes_is_flagged() {
    let mut body = enum_payload_body(Vec::new());
    let int = body.new_local(LocalDecl::new(Type::new(TypeKind::Int, span()), span()));
    body.basic_blocks[0].statements = vec![
        assign(int.0, Operand::Move(enum_field_of_one())),
        empty_enum_field_of_one(),
        decref(1),
    ];
    assert_one_finding(&body, &["through a projection", "bb0[0]"]);
}

/// A body like [`enum_payload_body`] whose local 4 is a `Holder?`: an
/// optional around the enum, held as the enum's own pointer.
fn optional_enum_body(statements: Vec<Statement>) -> Body {
    let mut body = enum_payload_body(statements);
    let enum_ty = body.local_decls[1].ty.clone();
    let optional = Type::new(TypeKind::Option(Box::new(enum_ty)), span());
    body.new_local(LocalDecl::new(optional, span()));
    body
}

/// Takes the enum out of the optional local 4 holds into local 1, then the
/// optional its field holds into local 2, then hands its payload to local 3:
/// the chain a keeper handed `r` out of `Some(e)`, `Holder.A(q)`, `Some(r)`
/// runs. `fills` writes `None` into the hole the field's take leaves.
fn chained_take(fills: bool) -> Vec<Statement> {
    let mut statements = vec![
        assign(1, Operand::Move(payload_of(4))),
        moved_end(4),
        assign(2, Operand::Move(enum_field_of_one())),
    ];
    if fills {
        statements.push(empty_enum_field_of_one());
    }
    statements.extend([
        decref(1),
        consumed_end(1),
        assign(3, Operand::Move(payload_of(2))),
        moved_end(2),
        decref(3),
    ]);
    statements
}

#[test]
fn taking_an_enum_out_of_an_optional_then_the_optional_its_field_holds_is_accepted() {
    assert_clean(&optional_enum_body(chained_take(true)));
}

#[test]
fn a_chained_take_leaving_the_enum_field_unfilled_is_flagged() {
    let body = optional_enum_body(chained_take(false));
    assert_one_finding(&body, &["through a projection", "bb0[2]"]);
}

fn int_ty() -> Type {
    Type::new(TypeKind::Int, span())
}

/// `_1[_2]`, an element of the list local 1 holds.
fn element() -> Place {
    Place {
        local: Local(1),
        projection: vec![PlaceElem::index(Local(2))],
    }
}

/// A read of the string local 3 holds: its length taken into `_2`.
fn read_of_three() -> Statement {
    stmt(StatementKind::Assign(place(2), Rvalue::Len(place(3))))
}

/// A body whose local 1 is a list of strings, local 2 an index into it and
/// local 3 a string read out of it: `_1` gets a value, `_2` is zero and `_3`
/// is read out of `_1[_2]`, then `middle` runs and both storages end.
fn list_body(middle: Vec<Statement>) -> Body {
    let mut body = Body::new(0, span(), ExecutionModel::Cpu);
    let list = Type::new(
        TypeKind::Custom(
            "List".to_string(),
            Some(miri::ast::type_arguments::type_arguments([string_ty()])),
        ),
        span(),
    );
    for ty in [
        Type::new(TypeKind::Void, span()),
        list,
        int_ty(),
        string_ty(),
    ] {
        body.new_local(LocalDecl::new(ty, span()));
    }
    let zero = constant(
        int_ty(),
        Literal::Integer(miri::ast::literal::IntegerLiteral::I64(0)),
    );
    let mut statements = vec![
        assign_fresh(1),
        assign(2, zero),
        assign(3, Operand::Copy(element())),
    ];
    statements.extend(middle);
    statements.extend([storage_dead(3), storage_dead(1)]);
    body.basic_blocks
        .push(block(statements, TerminatorKind::Return));
    body
}

/// A string read out of a list after the list was released reads a block
/// the release may have freed, whether the string it gives is a borrow or a
/// value of its own: the read is refused, naming the release.
#[test]
fn a_copy_out_of_a_list_after_its_release_is_flagged() {
    let rebinding = stmt(StatementKind::Reassign(
        place(3),
        Rvalue::Use(Operand::Copy(element())),
    ));
    let body = list_body(vec![read_of_three(), decref(1), rebinding, read_of_three()]);
    assert_one_finding(&body, &["read at bb0[5]", "release at bb0[4]"]);
}

/// Reference counting releases what a local held right before giving it a
/// new value: the store re-binds the local, so a read after it is accepted.
#[test]
fn a_release_right_before_a_store_giving_the_local_a_new_value_is_accepted() {
    let body = host_body(vec![block(
        vec![
            assign_fresh(1),
            decref(1),
            stmt(StatementKind::Reassign(
                place(1),
                Rvalue::Use(constant(string_ty(), Literal::String("y".to_string()))),
            )),
            assign(2, copied(1)),
            decref(1),
        ],
        TerminatorKind::Return,
    )]);
    assert_clean(&body);
}

#[test]
fn a_read_after_a_join_one_of_whose_paths_released_is_flagged() {
    let body = host_body(vec![
        block(vec![assign_fresh(1)], branch(1, 2)),
        block(vec![decref(1)], goto(3)),
        block(Vec::new(), goto(3)),
        block(vec![assign(2, copied(1))], TerminatorKind::Return),
    ]);
    assert_one_finding(&body, &["read at bb3[0]", "release at bb1[0]"]);
}

#[test]
fn a_read_after_the_storage_of_the_local_ended_is_flagged() {
    let body = host_body(vec![block(
        vec![
            assign_fresh(1),
            decref(1),
            storage_dead(1),
            assign(2, copied(1)),
        ],
        TerminatorKind::Return,
    )]);
    assert_one_finding(&body, &["read at bb0[3]", "release at bb0[1]"]);
}

#[test]
fn a_read_after_the_storage_of_an_unreleased_local_ended_is_flagged() {
    let body = host_body(vec![block(
        vec![assign_fresh(1), storage_dead(1), assign(2, copied(1))],
        TerminatorKind::Return,
    )]);
    assert_one_finding(&body, &["read at bb0[2]", "storage ended at bb0[1]"]);
}

#[test]
fn a_store_under_a_local_after_its_dealloc_is_flagged() {
    let mut field = place(1);
    field.projection.push(PlaceElem::Field(0));
    let body = host_body(vec![block(
        vec![
            assign_fresh(1),
            stmt(StatementKind::Dealloc(place(1))),
            stmt(StatementKind::Assign(field, Rvalue::Use(copied(2)))),
        ],
        TerminatorKind::Return,
    )]);
    assert_one_finding(&body, &["read at bb0[2]", "release at bb0[1]"]);
}

#[test]
fn a_release_after_a_release_is_flagged() {
    let body = host_body(vec![block(
        vec![assign_fresh(1), decref(1), decref(1)],
        TerminatorKind::Return,
    )]);
    assert_one_finding(&body, &["released at bb0[2]", "release at bb0[1]"]);
}

/// A local whose storage starts again holds nothing until something binds
/// it, and is read only after that.
#[test]
fn a_read_after_the_storage_of_an_ended_local_starts_again_and_it_is_bound_is_accepted() {
    let body = host_body(vec![block(
        vec![
            assign_fresh(1),
            decref(1),
            storage_dead(1),
            stmt(StatementKind::StorageLive(place(1))),
            assign_fresh(1),
            assign(2, copied(1)),
            decref(1),
        ],
        TerminatorKind::Return,
    )]);
    assert_clean(&body);
}

/// `_<local>.<path…>`: the field reached from `local` through each index of
/// `path` in turn.
fn field_place(local: usize, path: &[usize]) -> Place {
    Place {
        local: Local(local),
        projection: path.iter().map(|&index| PlaceElem::Field(index)).collect(),
    }
}

fn decref_place(place: Place) -> Statement {
    stmt(StatementKind::DecRef(place))
}

fn copy_into_two(place: Place) -> Statement {
    stmt(StatementKind::Assign(
        Place::new(Local(2)),
        Rvalue::Use(Operand::Copy(place)),
    ))
}

fn store_fresh(place: Place) -> Statement {
    let fresh = constant(string_ty(), Literal::String("y".to_string()));
    stmt(StatementKind::Reassign(place, Rvalue::Use(fresh)))
}

/// A body binding `_1`, then running `middle`.
fn field_body(middle: Vec<Statement>) -> Body {
    let mut statements = vec![assign_fresh(1)];
    statements.extend(middle);
    host_body(vec![block(statements, TerminatorKind::Return)])
}

/// A release of a field gives up the reference the field held, so reading
/// the field again before a store into it reads a value the release may
/// have freed.
#[test]
fn a_read_of_a_field_after_its_release_is_flagged() {
    let body = field_body(vec![
        decref_place(field_place(1, &[0])),
        copy_into_two(field_place(1, &[0])),
    ]);
    assert_one_finding(&body, &["read at bb0[2]", "release of `_1.0` at bb0[1]"]);
}

/// Copying or moving the whole local reads every field it holds, the
/// released one among them.
#[test]
fn a_read_of_the_whole_local_after_the_release_of_its_field_is_flagged() {
    let body = field_body(vec![
        decref_place(field_place(1, &[0])),
        copy_into_two(place(1)),
    ]);
    assert_one_finding(&body, &["read at bb0[2]", "release of `_1.0` at bb0[1]"]);
}

#[test]
fn a_read_under_a_released_field_is_flagged() {
    let body = field_body(vec![
        decref_place(field_place(1, &[0])),
        copy_into_two(field_place(1, &[0, 1])),
    ]);
    assert_one_finding(&body, &["read at bb0[2]", "release of `_1.0` at bb0[1]"]);
}

#[test]
fn a_store_under_a_released_field_is_flagged() {
    let body = field_body(vec![
        decref_place(field_place(1, &[0])),
        store_fresh(field_place(1, &[0, 1])),
    ]);
    assert_one_finding(&body, &["read at bb0[2]", "release of `_1.0` at bb0[1]"]);
}

#[test]
fn a_field_released_twice_is_flagged() {
    let body = field_body(vec![
        decref_place(field_place(1, &[0])),
        decref_place(field_place(1, &[0])),
    ]);
    assert_one_finding(
        &body,
        &["released at bb0[2]", "release of `_1.0` at bb0[1]"],
    );
}

#[test]
fn a_read_of_a_field_after_a_join_one_of_whose_paths_released_it_is_flagged() {
    let body = host_body(vec![
        block(vec![assign_fresh(1)], branch(1, 2)),
        block(vec![decref_place(field_place(1, &[0]))], goto(3)),
        block(Vec::new(), goto(3)),
        block(
            vec![copy_into_two(field_place(1, &[0]))],
            TerminatorKind::Return,
        ),
    ]);
    assert_one_finding(&body, &["read at bb3[0]", "release of `_1.0` at bb1[0]"]);
}

/// Reference counting releases what a field held right before storing its
/// new value: the store gives the field a value again.
#[test]
fn a_release_of_a_field_right_before_a_store_into_it_is_accepted() {
    let body = field_body(vec![
        decref_place(field_place(1, &[0])),
        store_fresh(field_place(1, &[0])),
        copy_into_two(field_place(1, &[0])),
    ]);
    assert_clean(&body);
}

#[test]
fn a_release_of_a_field_then_a_store_of_the_whole_local_is_accepted() {
    let body = field_body(vec![
        decref_place(field_place(1, &[0])),
        store_fresh(place(1)),
        copy_into_two(field_place(1, &[0])),
    ]);
    assert_clean(&body);
}

#[test]
fn a_release_of_a_nested_field_then_a_store_into_its_parent_is_accepted() {
    let body = field_body(vec![
        decref_place(field_place(1, &[0, 1])),
        store_fresh(field_place(1, &[0])),
        copy_into_two(field_place(1, &[0, 1])),
    ]);
    assert_clean(&body);
}

#[test]
fn a_read_of_a_sibling_of_a_released_field_is_accepted() {
    let body = field_body(vec![
        decref_place(field_place(1, &[0])),
        copy_into_two(field_place(1, &[1])),
    ]);
    assert_clean(&body);
}

/// A read of the parent of a released nested field reads the released
/// field too.
#[test]
fn a_read_of_the_parent_of_a_released_nested_field_is_flagged() {
    let body = field_body(vec![
        decref_place(field_place(1, &[0, 1])),
        copy_into_two(field_place(1, &[0])),
    ]);
    assert_one_finding(&body, &["read at bb0[2]", "release of `_1.0.1` at bb0[1]"]);
}

fn incref_place(place: Place) -> Statement {
    stmt(StatementKind::IncRef(place))
}

/// Reference counting writes a store of a field into itself, `x.f = x.f`,
/// as a retain of the copied value before the release of the replaced one:
/// the pair leaves the field holding the reference it held.
#[test]
fn a_store_of_a_field_into_itself_retained_before_its_release_is_accepted() {
    let body = field_body(vec![
        incref_place(field_place(1, &[0])),
        decref_place(field_place(1, &[0])),
        stmt(StatementKind::Reassign(
            field_place(1, &[0]),
            Rvalue::Use(Operand::Copy(field_place(1, &[0]))),
        )),
    ]);
    assert_clean(&body);
}

#[test]
fn a_retain_of_a_field_answers_for_one_release_only() {
    let body = field_body(vec![
        incref_place(field_place(1, &[0])),
        decref_place(field_place(1, &[0])),
        decref_place(field_place(1, &[0])),
        copy_into_two(field_place(1, &[0])),
    ]);
    assert_one_finding(&body, &["read at bb0[4]", "release of `_1.0` at bb0[3]"]);
}

/// A retain of the value a store then replaces answers for nothing the
/// field holds after the store.
#[test]
fn a_retain_of_a_field_before_a_store_into_it_answers_for_no_later_release() {
    let body = field_body(vec![
        incref_place(field_place(1, &[0])),
        store_fresh(field_place(1, &[0])),
        decref_place(field_place(1, &[0])),
        copy_into_two(field_place(1, &[0])),
    ]);
    assert_one_finding(&body, &["read at bb0[4]", "release of `_1.0` at bb0[3]"]);
}

/// A `Dealloc` frees whatever the count says, so no retain answers for it.
#[test]
fn a_retain_of_a_field_answers_for_no_dealloc() {
    let body = field_body(vec![
        incref_place(field_place(1, &[0])),
        stmt(StatementKind::Dealloc(field_place(1, &[0]))),
        copy_into_two(field_place(1, &[0])),
    ]);
    assert_one_finding(&body, &["read at bb0[3]", "release of `_1.0` at bb0[2]"]);
}

/// `_1[_2]` with `_2` an index.
fn element_by_two() -> Place {
    Place {
        local: Local(1),
        projection: vec![PlaceElem::index(Local(2))],
    }
}

#[test]
fn a_read_of_an_element_after_its_release_is_flagged() {
    let body = list_body(vec![
        decref_place(element_by_two()),
        stmt(StatementKind::Assign(
            place(3),
            Rvalue::Use(Operand::Copy(element_by_two())),
        )),
    ]);
    assert_one_finding(&body, &["read at bb0[4]", "release of `_1[_2]` at bb0[3]"]);
}

/// Giving the index a new value makes the place name another element.
#[test]
fn a_read_of_an_element_after_its_index_is_re_bound_is_accepted() {
    let one = constant(
        int_ty(),
        Literal::Integer(miri::ast::literal::IntegerLiteral::I64(1)),
    );
    let body = list_body(vec![
        decref_place(element_by_two()),
        stmt(StatementKind::Reassign(place(2), Rvalue::Use(one))),
        stmt(StatementKind::Reassign(
            place(3),
            Rvalue::Use(Operand::Copy(element_by_two())),
        )),
    ]);
    assert_clean(&body);
}

/// A loop releasing its value at the end of each pass and binding a new one
/// at the start of the next.
#[test]
fn a_loop_releasing_each_pass_and_binding_again_is_accepted() {
    let body = host_body(vec![
        block(Vec::new(), goto(1)),
        block(vec![assign_fresh(1), assign(2, copied(1))], branch(2, 3)),
        block(vec![decref(1)], goto(1)),
        block(vec![decref(1)], TerminatorKind::Return),
    ]);
    assert_clean(&body);
}

/// The findings for `decref target; reassign target = copy value`, in a body
/// whose local 1 is a string, locals 2 and 3 indexes and local 4 a string:
/// the shape a store giving a place a value read out of that place is left
/// in when the value is not read into a temporary before the release.
fn replaced_findings(target: Place, value: Place) -> Vec<VerificationViolation> {
    let mut body = Body::new(0, span(), ExecutionModel::Cpu);
    for kind in [
        TypeKind::Void,
        TypeKind::String,
        TypeKind::Int,
        TypeKind::Int,
        TypeKind::String,
    ] {
        body.new_local(LocalDecl::new(Type::new(kind, span()), span()));
    }
    let store = StatementKind::Reassign(target.clone(), Rvalue::Use(Operand::Copy(value)));
    let mut replacing = BasicBlockData::new(None);
    replacing.statements = vec![decref_place(target), stmt(store)];
    body.basic_blocks.push(replacing);
    verify_departed_locals(&body)
}

/// `_<local>` followed by `steps`.
fn place_at(local: usize, steps: &[PlaceElem]) -> Place {
    Place {
        local: Local(local),
        projection: steps.to_vec(),
    }
}

/// The finding names the store reading its value and the release before it.
fn assert_read_after_its_release(found: &[VerificationViolation]) {
    let text = messages(found);
    assert_eq!(found.len(), 1, "expected one finding, got: {text}");
    for fragment in ["read at bb0[1]", "release", "at bb0[0]"] {
        assert!(text.contains(fragment), "expected `{fragment}` in: {text}");
    }
}

/// `n = n.kids[0]` with the value not read first: the store reads its value
/// out of the block its release may have freed.
#[test]
fn a_variable_given_a_value_read_out_of_itself_is_flagged() {
    let read = [PlaceElem::Field(1), PlaceElem::index(Local(2))];
    assert_read_after_its_release(&replaced_findings(place_at(1, &[]), place_at(1, &read)));
}

#[test]
fn a_field_given_a_value_read_out_of_itself_is_flagged() {
    let kids = PlaceElem::Field(1);
    let read = [kids.clone(), PlaceElem::index(Local(2)), kids.clone()];
    let found = replaced_findings(place_at(1, &[kids]), place_at(1, &read));
    assert_read_after_its_release(&found);
}

/// Two index locals may hold the same number, so a value read out of
/// another element may be read out of the one just released.
#[test]
fn an_element_given_a_value_read_out_of_an_element_is_flagged() {
    let target = place_at(1, &[PlaceElem::index(Local(2))]);
    let read = [PlaceElem::index(Local(3)), PlaceElem::Field(0)];
    assert_read_after_its_release(&replaced_findings(target, place_at(1, &read)));
}

#[test]
fn a_value_read_through_a_temporary_is_accepted() {
    let found = replaced_findings(place_at(1, &[]), place_at(4, &[]));
    assert!(found.is_empty(), "{}", messages(&found));
}

/// A store reads a value beside its target itself: a sibling field, or
/// another element read whole.
#[test]
fn a_value_read_beside_the_target_is_accepted() {
    let sibling = replaced_findings(
        place_at(1, &[PlaceElem::Field(0)]),
        place_at(1, &[PlaceElem::Field(1), PlaceElem::index(Local(2))]),
    );
    let element_over_element = replaced_findings(
        place_at(1, &[PlaceElem::index(Local(2))]),
        place_at(1, &[PlaceElem::index(Local(3))]),
    );
    assert!(sibling.is_empty(), "{}", messages(&sibling));
    assert!(
        element_over_element.is_empty(),
        "{}",
        messages(&element_over_element)
    );
}
