// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Tests for the path-sensitive reference-counting verifier.
//!
//! Each fixture is a hand-built MIR body rather than lowered Miri source, because
//! the defects being reproduced are ones lowering no longer emits: the point is to
//! prove the verifier still recognizes them, and a body built by hand pins the
//! exact statement placement that made each one a bug.
//!
//! Every seam appears twice — once broken, once corrected — so a test passing
//! because the verifier is right is distinguishable from one passing because the
//! verifier reports nothing at all.

mod abi_translation;
mod absent_values;
mod class_equality_checks;
mod closure_captures;
mod collection_types;
mod containment;
mod departed_locals;
mod device_out_places;
mod device_releases;
mod drop_flags;
mod exit_live_resources;
mod in_bounds;
mod kernel_in_bounds;
mod launch_aliasing;
mod lending_parameters;
mod lent_arguments;
mod lent_captures;
mod lent_results;
mod local_borrows;
mod optional_representation;
mod optional_spelling;
mod out_places;
mod own_parameter_widths;
mod owned_copies;
mod parameter_writes;
mod reached_agreement;
mod resolved_self;
mod resource_transfers;
mod same_class;
mod slot_conventions;
mod stable_collections;
mod unshared_writes;
mod value_arguments;
mod value_calls;
mod value_representation;
mod vtable_slots;
mod walked_places;

use crate::mir::utils::runtime_callee;
use miri::ast::literal::{IntegerLiteral, Literal};
use miri::ast::type_arguments::type_argument;
use miri::ast::types::{Type, TypeKind};
use miri::error::syntax::Span;
use miri::mir::block::{BasicBlock, BasicBlockData};
use miri::mir::body::{BindingResidency, DeviceHandleId};
use miri::mir::facts::{OwnershipFacts, ProgramFacts};
use miri::mir::optimization::owned_params::refuse_indirectly_reached_keepers;
use miri::mir::symbol::{ClosureKind, GpuKernelKind, Symbol};
use miri::mir::verify::{
    verify_body, verify_callees, verify_collection_element_ownership,
    verify_cross_residency_readback, verify_owned_argument_modes,
    verify_owners_are_called_directly, VerificationViolation,
};
use miri::mir::{
    AggregateKind, ArgMode, Body, Constant, Discriminant, ExecutionModel, GpuLaunchArgs, Local,
    LocalDecl, Operand, Place, Rvalue, Statement, StatementKind, Terminator, TerminatorKind,
};
use miri::type_checker::ModuleId;
use std::collections::HashSet;

fn span() -> Span {
    Span::new(0, 0)
}

fn string_ty() -> Type {
    Type::new(TypeKind::String, span())
}

fn void_ty() -> Type {
    Type::new(TypeKind::Void, span())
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

/// An rvalue handing its destination a freshly allocated managed value.
fn fresh_string() -> Rvalue {
    Rvalue::Use(constant(string_ty(), Literal::String("x".to_string())))
}

fn storage_live(local: usize) -> Statement {
    stmt(StatementKind::StorageLive(place(local)))
}

fn storage_dead(local: usize) -> Statement {
    stmt(StatementKind::storage_dead(place(local)))
}

fn decref(local: usize) -> Statement {
    stmt(StatementKind::DecRef(place(local)))
}

fn dealloc(local: usize) -> Statement {
    stmt(StatementKind::Dealloc(place(local)))
}

fn assign_fresh(local: usize) -> Statement {
    stmt(StatementKind::Assign(place(local), fresh_string()))
}

fn incref(local: usize) -> Statement {
    stmt(StatementKind::IncRef(place(local)))
}

fn assign_copy(dest: usize, source: usize) -> Statement {
    stmt(StatementKind::Assign(
        place(dest),
        Rvalue::Use(Operand::Copy(place(source))),
    ))
}

fn terminator(kind: TerminatorKind) -> Terminator {
    Terminator { kind, span: span() }
}

fn goto(target: usize) -> Terminator {
    terminator(TerminatorKind::Goto {
        target: BasicBlock(target),
    })
}

fn branch(then_block: usize, else_block: usize) -> Terminator {
    terminator(TerminatorKind::SwitchInt {
        discr: constant(Type::new(TypeKind::Boolean, span()), Literal::Boolean(true)),
        targets: vec![(Discriminant::bool_true(), BasicBlock(then_block))],
        otherwise: BasicBlock(else_block),
    })
}

fn callee(return_ty: Type) -> Operand {
    let mut callee = Operand::function(
        Symbol::declared_function(&ModuleId::Program, "callee"),
        span(),
    );
    if let Operand::Function(function) = &mut callee {
        function.ty = return_ty;
    }
    callee
}

/// A call whose destination is unmanaged, so it moves no ownership of its own.
fn call_returning_void(arg: usize, destination: usize, target: usize) -> Terminator {
    terminator(TerminatorKind::Call {
        func: callee(void_ty()),
        args: vec![Operand::Copy(place(arg))],
        arg_modes: Vec::new(),
        arg_handles: Vec::new(),
        flags: miri::mir::CallFlags::default(),
        destination: place(destination),
        target: Some(BasicBlock(target)),
    })
}

/// A call handing back a freshly owned managed value.
fn call_returning_string(destination: usize, target: usize) -> Terminator {
    terminator(TerminatorKind::Call {
        func: callee(string_ty()),
        args: Vec::new(),
        arg_modes: Vec::new(),
        arg_handles: Vec::new(),
        flags: miri::mir::CallFlags::default(),
        destination: place(destination),
        target: Some(BasicBlock(target)),
    })
}

/// A call to a named runtime intrinsic, spelling the callee the way lowering does.
fn runtime_call(name: &str, args: Vec<Operand>, destination: usize, target: usize) -> Terminator {
    terminator(TerminatorKind::Call {
        func: Operand::runtime(runtime_callee(name), span()),
        args,
        arg_modes: Vec::new(),
        arg_handles: Vec::new(),
        flags: miri::mir::CallFlags::default(),
        destination: place(destination),
        target: Some(BasicBlock(target)),
    })
}

fn ret() -> Terminator {
    terminator(TerminatorKind::Return)
}

fn block(statements: Vec<Statement>, terminator: Terminator) -> BasicBlockData {
    BasicBlockData {
        statements,
        terminator: Some(terminator),
        is_cleanup: false,
    }
}

/// A body whose local `i` has type `local_tys[i]`; local 0 is the return slot and
/// locals `1..=arg_count` are the parameters.
fn body_of(local_tys: &[Type], arg_count: usize, blocks: Vec<BasicBlockData>) -> Body {
    let mut body = Body::new(arg_count, span(), ExecutionModel::Cpu);
    for local_ty in local_tys {
        body.new_local(LocalDecl::new(local_ty.clone(), span()));
    }
    for block in blocks {
        body.basic_blocks.push(block);
    }
    body
}

/// Locals: 0 the return slot, 1 the managed temp, 2 an unmanaged call destination.
/// The tuple type whose elements are `elements`.
fn tuple_of(elements: Vec<Type>) -> Type {
    let elements = elements
        .into_iter()
        .map(miri::ast::type_arguments::type_argument)
        .collect();
    Type::new(TypeKind::Tuple(elements), span())
}

fn temp_body(blocks: Vec<BasicBlockData>) -> Body {
    body_of(&[void_ty(), string_ty(), void_ty()], 0, blocks)
}

fn messages(violations: &[VerificationViolation]) -> String {
    violations
        .iter()
        .map(|violation| violation.to_string())
        .collect::<Vec<_>>()
        .join("; ")
}

fn assert_clean(body: &Body, what: &str) {
    assert_clean_with(body, &OwnershipFacts::default(), what);
}

fn assert_clean_with(body: &Body, ownership: &OwnershipFacts, what: &str) {
    let violations = verify_body(body, ownership);
    assert!(
        violations.is_empty(),
        "expected no findings for {}, got: {}",
        what,
        messages(&violations)
    );
}

#[test]
fn clean_body_reports_nothing_and_a_finding_names_its_local() {
    let balanced = temp_body(vec![block(
        vec![storage_live(1), assign_fresh(1), decref(1), storage_dead(1)],
        ret(),
    )]);
    assert_clean(&balanced, "an acquire and release on one path");

    let leaking = temp_body(vec![block(
        vec![storage_live(1), assign_fresh(1), storage_dead(1)],
        ret(),
    )]);
    let violations = verify_body(&leaking, &OwnershipFacts::default());
    assert_eq!(violations.len(), 1, "got: {}", messages(&violations));
    let rendered = violations[0].to_string();
    assert!(
        rendered.starts_with("_1 (_1): "),
        "a finding reads as `local (name): message`, got {}",
        rendered
    );
}

/// A match arm ending in `return` skipped the scope pop that released the local,
/// leaving the release on the fall-through path and nowhere else.
#[test]
fn match_arm_returning_without_its_scope_pop_is_flagged() {
    let broken = temp_body(vec![
        block(vec![storage_live(1), assign_fresh(1)], branch(1, 2)),
        block(Vec::new(), ret()),
        block(vec![decref(1), storage_dead(1)], ret()),
    ]);

    let violations = verify_body(&broken, &OwnershipFacts::default());
    assert_eq!(violations.len(), 1, "got: {}", messages(&violations));
    assert_eq!(violations[0].local, Local(1));
    assert!(
        violations[0].message.contains("still owns 1 reference"),
        "got: {}",
        violations[0].message
    );
}

#[test]
fn match_arm_releasing_on_every_exit_is_clean() {
    let fixed = temp_body(vec![
        block(vec![storage_live(1), assign_fresh(1)], branch(1, 2)),
        block(vec![decref(1), storage_dead(1)], ret()),
        block(vec![decref(1), storage_dead(1)], ret()),
    ]);
    assert_clean(&fixed, "a match arm releasing on both exits");
}

/// The temporary holding a method call's argument was never released.
#[test]
fn method_call_argument_temp_left_unreleased_is_flagged() {
    let broken = temp_body(vec![
        block(
            vec![storage_live(1), assign_fresh(1)],
            call_returning_void(1, 2, 1),
        ),
        block(Vec::new(), ret()),
    ]);

    let violations = verify_body(&broken, &OwnershipFacts::default());
    assert_eq!(violations.len(), 1, "got: {}", messages(&violations));
    assert_eq!(violations[0].local, Local(1));
}

#[test]
fn method_call_argument_temp_released_after_the_call_is_clean() {
    let fixed = temp_body(vec![
        block(
            vec![storage_live(1), assign_fresh(1)],
            call_returning_void(1, 2, 1),
        ),
        block(vec![decref(1), storage_dead(1)], ret()),
    ]);
    assert_clean(&fixed, "an argument temp released after its call");
}

/// The value a coalescing operator produced was stranded on one of its branches.
#[test]
fn coalesce_result_stranded_on_one_branch_is_flagged() {
    let broken = temp_body(vec![
        block(vec![storage_live(1)], call_returning_string(1, 1)),
        block(Vec::new(), branch(2, 3)),
        block(vec![decref(1), storage_dead(1)], ret()),
        block(Vec::new(), ret()),
    ]);

    let violations = verify_body(&broken, &OwnershipFacts::default());
    assert_eq!(violations.len(), 1, "got: {}", messages(&violations));
    assert_eq!(violations[0].local, Local(1));
    assert!(
        violations[0].message.contains("still owns 1 reference"),
        "got: {}",
        violations[0].message
    );
}

#[test]
fn coalesce_result_released_on_both_branches_is_clean() {
    let fixed = temp_body(vec![
        block(vec![storage_live(1)], call_returning_string(1, 1)),
        block(Vec::new(), branch(2, 3)),
        block(vec![decref(1), storage_dead(1)], ret()),
        block(vec![decref(1), storage_dead(1)], ret()),
    ]);
    assert_clean(&fixed, "a coalesce result released on both branches");
}

/// Two edges into one block disagreeing about ownership is the shape every seam
/// bug takes; the finding has to name both edges to be actionable.
#[test]
fn join_divergence_names_both_incoming_blocks_and_their_counts() {
    // Both edges write the local, so the disagreement is about how many references
    // they hold rather than about whether it was written at all.
    let body = temp_body(vec![
        block(vec![storage_live(1)], branch(1, 2)),
        block(vec![assign_fresh(1)], goto(3)),
        block(vec![assign_fresh(1), decref(1)], goto(3)),
        block(vec![decref(1), storage_dead(1)], ret()),
    ]);

    let violations = verify_body(&body, &OwnershipFacts::default());
    let divergence = violations
        .iter()
        .find(|violation| violation.message.contains("diverges"))
        .unwrap_or_else(|| {
            panic!(
                "expected a divergence finding, got: {}",
                messages(&violations)
            )
        });
    assert!(
        divergence.message.contains("entering bb3")
            && divergence.message.contains("bb1 owns 1")
            && divergence.message.contains("bb2 owns 0"),
        "the finding must name the merge and both edges, got: {}",
        divergence.message
    );
}

#[test]
fn releasing_more_references_than_are_owned_is_flagged() {
    let body = temp_body(vec![block(
        vec![
            storage_live(1),
            assign_fresh(1),
            decref(1),
            decref(1),
            storage_dead(1),
        ],
        ret(),
    )]);

    let violations = verify_body(&body, &OwnershipFacts::default());
    assert_eq!(violations.len(), 1, "got: {}", messages(&violations));
    assert!(
        violations[0].message.contains("double-release"),
        "got: {}",
        violations[0].message
    );
}

/// A parameter is caller-owned: releasing it in the callee corrupts the caller's
/// count. This check predates the dataflow analysis and must keep firing.
#[test]
fn decref_on_a_parameter_is_flagged() {
    let body = body_of(
        &[void_ty(), string_ty()],
        1,
        vec![block(vec![decref(1)], ret())],
    );

    let violations = verify_body(&body, &OwnershipFacts::default());
    assert_eq!(violations.len(), 1, "got: {}", messages(&violations));
    assert_eq!(violations[0].local, Local(1));
    assert!(
        violations[0].message.contains("caller-owned"),
        "got: {}",
        violations[0].message
    );
}

/// Releasing what a store through a parameter replaced — `self.value = x` in a
/// method — releases a value the object owns, not the caller's own reference.
#[test]
fn decref_through_a_parameter_projection_is_not_flagged() {
    let field = Place {
        local: Local(1),
        projection: vec![miri::mir::PlaceElem::Field(0)],
    };
    let body = body_of(
        &[void_ty(), collection_ty("Tagged", &[])],
        1,
        vec![block(vec![stmt(StatementKind::DecRef(field))], ret())],
    );
    assert_clean(&body, "a DecRef of a field reached through a parameter");
}

/// A back edge must reach a fixpoint rather than looping forever, whether or not
/// the body inside it balances.
#[test]
fn balanced_loop_body_reaches_a_fixpoint_and_reports_nothing() {
    let body = temp_body(vec![
        block(vec![storage_live(1)], goto(1)),
        block(Vec::new(), branch(2, 3)),
        block(vec![assign_fresh(1), decref(1)], goto(1)),
        block(vec![storage_dead(1)], ret()),
    ]);
    assert_clean(&body, "a loop acquiring and releasing each iteration");
}

#[test]
fn loop_acquiring_without_releasing_terminates_and_is_flagged() {
    let body = temp_body(vec![
        block(vec![storage_live(1)], goto(1)),
        block(Vec::new(), branch(2, 3)),
        block(vec![assign_fresh(1)], goto(1)),
        block(vec![storage_dead(1)], ret()),
    ]);

    let violations = verify_body(&body, &OwnershipFacts::default());
    assert!(
        violations
            .iter()
            .all(|violation| violation.local == Local(1)),
        "every finding here is about the same local, got: {}",
        messages(&violations)
    );
    assert!(
        violations
            .iter()
            .any(|violation| violation.message.contains("more than 8")),
        "a count that outgrew the cap must say so rather than name a number it never reached, got: {}",
        messages(&violations)
    );
}

/// A slot is not cleared when its storage starts: around a loop it still reads
/// what the previous pass released, so a pass that never binds it and still
/// releases it frees that value again.
#[test]
fn releasing_a_binding_its_loop_pass_never_bound_is_flagged() {
    let body = temp_body(vec![
        block(Vec::new(), goto(1)),
        block(Vec::new(), branch(2, 5)),
        block(vec![storage_live(1)], branch(3, 4)),
        block(vec![assign_fresh(1)], goto(4)),
        block(vec![decref(1), storage_dead(1)], goto(1)),
        block(Vec::new(), ret()),
    ]);

    let violations = verify_body(&body, &OwnershipFacts::default());
    assert!(
        violations
            .iter()
            .any(|violation| violation.local == Local(1)
                && (violation.message.contains("diverges")
                    || violation.message.contains("started again"))),
        "a release of a slot an earlier pass released must be flagged, got: {}",
        messages(&violations)
    );
}

/// A temporary only some passes of a loop build is released twice by an end
/// every pass reaches, whether or not its storage was ever marked as started:
/// the pass that skipped it releases what an earlier pass did.
#[test]
fn releasing_a_temporary_a_later_pass_skipped_is_flagged() {
    let body = temp_body(vec![
        block(Vec::new(), goto(1)),
        block(Vec::new(), branch(2, 5)),
        block(Vec::new(), branch(3, 4)),
        block(vec![assign_fresh(1)], goto(4)),
        block(vec![decref(1), storage_dead(1)], goto(1)),
        block(Vec::new(), ret()),
    ]);

    let violations = verify_body(&body, &OwnershipFacts::default());
    assert!(
        (violations.iter())
            .any(|violation| violation.local == Local(1) && violation.message.contains("diverges")),
        "a pass releasing what an earlier pass released must be flagged, got: {}",
        messages(&violations)
    );
}

/// The first time a binding's storage starts its slot reads null, so a release
/// before anything binds it does nothing.
#[test]
fn releasing_a_binding_before_its_first_bind_is_clean() {
    let body = temp_body(vec![block(
        vec![
            storage_live(1),
            decref(1),
            assign_fresh(1),
            decref(1),
            storage_dead(1),
        ],
        ret(),
    )]);
    assert_clean(&body, "a release of a binding whose storage started once");
}

/// Unreachable blocks are dead code, not paths; findings inside them would be
/// noise the reader cannot act on.
#[test]
fn unreachable_blocks_are_not_analysed() {
    let body = temp_body(vec![
        block(
            vec![storage_live(1), assign_fresh(1), decref(1), storage_dead(1)],
            ret(),
        ),
        block(vec![decref(1), decref(1)], ret()),
    ]);
    assert_clean(&body, "a body whose only defect is in an unreachable block");
}

/// Aliasing lowers to `IncRef(source)` immediately followed by
/// `Assign(dest, Copy(source))`, and that increment pays for the destination's
/// reference. Crediting the source instead leaves the destination at zero, so its
/// release reads as a double-release while the source reads as a leak — the defect
/// that made an earlier verifier report every aliasing program in the suite.
#[test]
fn an_incref_funds_the_destination_it_precedes_not_the_local_it_names() {
    let body = body_of(
        &[void_ty(), string_ty(), string_ty()],
        0,
        vec![block(
            vec![
                storage_live(1),
                assign_fresh(1),
                storage_live(2),
                incref(1),
                assign_copy(2, 1),
                decref(2),
                storage_dead(2),
                decref(1),
                storage_dead(1),
            ],
            ret(),
        )],
    );
    assert_clean(&body, "an alias funded by the IncRef that precedes it");
}

/// Without a funding increment the same copy is a borrow, so releasing the alias
/// is releasing a reference nobody acquired.
#[test]
fn a_copy_with_no_funding_incref_is_a_borrow() {
    let body = body_of(
        &[void_ty(), string_ty(), string_ty()],
        0,
        vec![block(
            vec![
                storage_live(1),
                assign_fresh(1),
                storage_live(2),
                assign_copy(2, 1),
                storage_dead(2),
                decref(1),
                storage_dead(1),
            ],
            ret(),
        )],
    );
    assert_clean(&body, "a borrow that is never released");

    // The borrow is released once too often: it is given a reference of its own
    // first, so the state is a local that had one and gave it away — not one that
    // was never written, whose release reads null and does nothing.
    let released = body_of(
        &[void_ty(), string_ty(), string_ty()],
        0,
        vec![block(
            vec![
                storage_live(1),
                assign_fresh(1),
                storage_live(2),
                assign_fresh(2),
                assign_copy(2, 1),
                decref(2),
                decref(2),
                storage_dead(2),
                decref(1),
                storage_dead(1),
            ],
            ret(),
        )],
    );
    let violations = verify_body(&released, &OwnershipFacts::default());
    assert_eq!(violations.len(), 1, "got: {}", messages(&violations));
    assert_eq!(violations[0].local, Local(2));
    assert!(
        violations[0].message.contains("double-release"),
        "got: {}",
        violations[0].message
    );
}

/// A cast re-types a managed value in place rather than copying it, so it carries
/// the source's reference across and the source must not be released as well.
///
/// A local that keeps holding the value past the cast is a second holder, and the
/// retain paying for it is what makes both releases correct.
#[test]
fn a_cast_carries_the_reference_of_the_local_it_reads() {
    let body = body_of(
        &[void_ty(), string_ty(), string_ty()],
        0,
        vec![block(
            vec![
                storage_live(1),
                assign_fresh(1),
                storage_live(2),
                stmt(StatementKind::Assign(
                    place(2),
                    Rvalue::Cast(Box::new(Operand::Copy(place(1))), string_ty()),
                )),
                storage_dead(1),
                decref(2),
                storage_dead(2),
            ],
            ret(),
        )],
    );
    assert_clean(&body, "a cast moving a reference to its destination");

    let second_holder = body_of(
        &[void_ty(), string_ty(), string_ty()],
        0,
        vec![block(
            vec![
                storage_live(1),
                assign_fresh(1),
                storage_live(2),
                incref(1),
                stmt(StatementKind::Assign(
                    place(2),
                    Rvalue::Cast(Box::new(Operand::Copy(place(1))), string_ty()),
                )),
                decref(2),
                storage_dead(2),
                decref(1),
                storage_dead(1),
            ],
            ret(),
        )],
    );
    assert_clean(&second_holder, "a retained cast leaving the source held");
}

/// The retain before a cast pays for the source keeping its value, even when the
/// source is aliased again later in the block: the cast takes the source's
/// reference over, so the scan for what a retain funds stops there and the later
/// alias is funded by its own retain (`let s A = b` then `let t = b`).
#[test]
fn a_retained_cast_then_an_alias_of_the_same_source_balance() {
    let statements = |retain_before_cast: bool| {
        let mut statements = vec![storage_live(1), assign_fresh(1), storage_live(2)];
        if retain_before_cast {
            statements.push(incref(1));
        }
        statements.extend([
            stmt(StatementKind::Assign(
                place(2),
                Rvalue::Cast(Box::new(Operand::Copy(place(1))), string_ty()),
            )),
            storage_live(3),
            incref(1),
            assign_copy(3, 1),
            decref(3),
            storage_dead(3),
            decref(2),
            storage_dead(2),
            decref(1),
            storage_dead(1),
        ]);
        statements
    };
    let types = [void_ty(), string_ty(), string_ty(), string_ty()];
    let body = body_of(&types, 0, vec![block(statements(true), ret())]);
    assert_clean(&body, "a retained cast then a retained alias");

    // Without the retain before the cast, the cast takes the source's only
    // reference and the source's own release is one too many.
    let unfunded = body_of(&types, 0, vec![block(statements(false), ret())]);
    let violations = verify_body(&unfunded, &OwnershipFacts::default());
    assert!(
        violations
            .iter()
            .any(|v| v.local == Local(1) && v.message.contains("double-release")),
        "got: {}",
        messages(&violations)
    );
}

/// Field and index reads are borrows by design: moving out of a projection takes
/// the field, not the aggregate holding it.
#[test]
fn moving_out_of_a_projection_does_not_consume_its_base() {
    let string_expr = || miri::ast::type_arguments::type_argument(string_ty());
    let tuple_ty = Type::new(TypeKind::Tuple(vec![string_expr(), string_expr()]), span());
    let field = Place {
        local: Local(1),
        projection: vec![miri::mir::PlaceElem::Field(0)],
    };
    let body = body_of(
        &[void_ty(), tuple_ty, string_ty()],
        0,
        vec![block(
            vec![
                storage_live(1),
                assign_fresh(1),
                storage_live(2),
                stmt(StatementKind::Assign(
                    place(2),
                    Rvalue::Use(Operand::Move(field)),
                )),
                decref(2),
                storage_dead(2),
                decref(1),
                storage_dead(1),
            ],
            ret(),
        )],
    );
    assert_clean(&body, "a move out of a field leaving its base owned");
}

/// One defect per local: the states after a finding are consequences of it, and
/// reporting each of them buries the cause the reader has to fix.
#[test]
fn a_local_is_reported_once_and_does_not_cascade() {
    let body = temp_body(vec![block(
        vec![
            storage_live(1),
            assign_fresh(1),
            decref(1),
            decref(1),
            decref(1),
            storage_dead(1),
        ],
        ret(),
    )]);

    let violations = verify_body(&body, &OwnershipFacts::default());
    assert_eq!(
        violations.len(),
        1,
        "three releases against one reference is one defect, got: {}",
        messages(&violations)
    );
}

/// Taking a reference out of a local that already gave its away is the same defect
/// as releasing one twice, and has to be reported rather than clamped to zero — a
/// consumed local that silently settles at zero is a release the verifier never
/// mentions.
#[test]
fn consuming_a_local_that_owns_nothing_is_flagged() {
    let body = body_of(
        &[void_ty(), string_ty(), string_ty()],
        0,
        vec![block(
            vec![
                storage_live(1),
                assign_fresh(1),
                decref(1),
                storage_live(2),
                stmt(StatementKind::Assign(
                    place(2),
                    Rvalue::Use(Operand::Move(place(1))),
                )),
                decref(2),
                storage_dead(2),
                storage_dead(1),
            ],
            ret(),
        )],
    );

    let violations = verify_body(&body, &OwnershipFacts::default());
    assert!(
        violations
            .iter()
            .any(|violation| violation.local == Local(1)
                && violation.message.contains("double-release")),
        "moving out of a local that owns nothing must be reported, got: {}",
        messages(&violations)
    );
}

/// A value handed to a container is the container's to release, so the caller
/// holding no reference at scope end is correct rather than a leak.
///
/// This is the shape lowering emits for `list.push(item)`: the item is retained
/// into a temp, the temp is passed by copy, and nothing in the caller releases it.
#[test]
fn a_value_donated_into_a_container_is_not_a_leak() {
    let donating = temp_body(vec![
        block(
            vec![storage_live(1), assign_fresh(1)],
            runtime_call(
                "miri_rt_list_push",
                vec![
                    constant(void_ty(), Literal::Identifier("receiver".to_string())),
                    Operand::Copy(place(1)),
                ],
                2,
                1,
            ),
        ),
        block(vec![storage_dead(1)], ret()),
    ]);
    assert_clean(&donating, "a value donated into a container");
}

/// Donation is per intrinsic and per argument position: the same local passed to
/// the same intrinsic in a position that does not donate is still the caller's.
#[test]
fn only_the_donating_argument_position_transfers_ownership() {
    let wrong_position = temp_body(vec![
        block(
            vec![storage_live(1), assign_fresh(1)],
            runtime_call(
                "miri_rt_list_push",
                vec![
                    Operand::Copy(place(1)),
                    constant(void_ty(), Literal::Identifier("item".to_string())),
                ],
                2,
                1,
            ),
        ),
        block(vec![storage_dead(1)], ret()),
    ]);

    let violations = verify_body(&wrong_position, &OwnershipFacts::default());
    assert!(
        violations
            .iter()
            .any(|violation| violation.local == Local(1) && violation.message.contains("leaks")),
        "the receiver position keeps the caller's reference, got: {}",
        messages(&violations)
    );
}

/// A call to something else entirely donates nothing, so the same fixture minus
/// the intrinsic name still reports the leak — the clean result above comes from
/// the donation table, not from calls being ignored.
#[test]
fn an_ordinary_call_does_not_donate_its_argument() {
    let ordinary = temp_body(vec![
        block(
            vec![storage_live(1), assign_fresh(1)],
            call_returning_void(1, 2, 1),
        ),
        block(vec![storage_dead(1)], ret()),
    ]);

    let violations = verify_body(&ordinary, &OwnershipFacts::default());
    assert!(
        violations
            .iter()
            .any(|violation| violation.local == Local(1) && violation.message.contains("leaks")),
        "a call that is not a donating intrinsic keeps the caller's reference, got: {}",
        messages(&violations)
    );
}

/// A donated argument is spelled `move` when the value came straight from a
/// binding, and `copy` when lowering retained it into a temp first. Both hand the
/// reference over.
#[test]
fn a_donated_argument_transfers_however_it_is_spelled() {
    let moved = temp_body(vec![
        block(
            vec![storage_live(1), assign_fresh(1)],
            runtime_call(
                "miri_rt_map_set",
                vec![
                    constant(void_ty(), Literal::Identifier("receiver".to_string())),
                    constant(void_ty(), Literal::Identifier("key".to_string())),
                    Operand::Move(place(1)),
                ],
                2,
                1,
            ),
        ),
        block(vec![storage_dead(1)], ret()),
    ]);
    assert_clean(&moved, "a donated argument spelled as a move");
}

/// A body whose local 1, a `String?` held as its payload's own pointer, is
/// made, then its payload moved into a list by `miri_rt_list_push`, then
/// `after` runs before the optional ends.
fn payload_pushed_out_of_its_optional(after: Vec<Statement>) -> Body {
    let mut body = temp_body(vec![
        block(
            vec![storage_live(1), assign_fresh(1)],
            runtime_call(
                "miri_rt_list_push",
                vec![
                    constant(void_ty(), Literal::Identifier("receiver".to_string())),
                    Operand::Move(Place {
                        local: Local(1),
                        projection: vec![miri::mir::place::PlaceElem::Field(0)],
                    }),
                ],
                2,
                1,
            ),
        ),
        block([after, vec![storage_dead(1)]].concat(), ret()),
    ]);
    body.local_decls[1].ty = Type::new(TypeKind::Option(Box::new(string_ty())), span());
    body
}

/// A store handed the payload of an optional held as its payload's own
/// pointer by `move` takes the optional's one reference, so the optional
/// ends holding nothing: the shape a matched payload pushed onto a list
/// lowers to.
#[test]
fn a_payload_moved_out_of_its_optional_into_a_container_takes_the_optionals_reference() {
    let stored = payload_pushed_out_of_its_optional(Vec::new());
    assert_clean(&stored, "a payload moved out of its optional into a list");
}

/// The optional whose payload a store took holds nothing more, so releasing
/// it as well is a double release rather than silence.
#[test]
fn releasing_an_optional_whose_payload_a_container_took_is_flagged() {
    let released_twice = payload_pushed_out_of_its_optional(vec![decref(1)]);
    let violations = verify_body(&released_twice, &OwnershipFacts::default());
    assert!(
        violations
            .iter()
            .any(|violation| violation.local == Local(1)
                && violation.message.contains("double-release")),
        "releasing an optional a store took the payload of must be reported, got: {}",
        messages(&violations)
    );
}

/// Donating a value the caller does not own is a double-release, not silence:
/// the container will release a reference that was never acquired.
#[test]
fn donating_a_reference_the_caller_does_not_own_is_flagged() {
    let over_donated = temp_body(vec![
        block(
            vec![storage_live(1), assign_fresh(1), decref(1)],
            runtime_call(
                "miri_rt_set_add",
                vec![
                    constant(void_ty(), Literal::Identifier("receiver".to_string())),
                    Operand::Copy(place(1)),
                ],
                2,
                1,
            ),
        ),
        block(vec![storage_dead(1)], ret()),
    ]);

    let violations = verify_body(&over_donated, &OwnershipFacts::default());
    assert!(
        violations
            .iter()
            .any(|violation| violation.local == Local(1)
                && violation.message.contains("double-release")),
        "donating a reference that was already released must be reported, got: {}",
        messages(&violations)
    );
}

/// A call that ends the process takes its path with it: what the caller was still
/// holding is never released, and there is nobody left to release it for.
///
/// This is the shape an assertion lowers to — the failure branch builds the message
/// strings, hands them to the reporting intrinsic, and never comes back.
#[test]
fn a_path_ending_in_a_diverging_call_carries_no_leak() {
    let aborting = temp_body(vec![
        block(Vec::new(), branch(1, 2)),
        block(
            vec![storage_live(1), assign_fresh(1)],
            runtime_call("miri_rt_assert_fail", vec![Operand::Copy(place(1))], 2, 2),
        ),
        block(Vec::new(), ret()),
    ]);
    assert_clean(&aborting, "a path that ends in a diverging call");
}

/// Reading a field out retains it first, and that retain pays for the local the
/// field lands in — not for the value that holds the field.
///
/// Crediting the holder instead makes every field read look like a reference the
/// container acquired and never released, and leaves the reader's own release
/// looking like one release too many.
#[test]
fn a_retained_field_read_credits_the_local_it_lands_in() {
    let string_expr = || miri::ast::type_arguments::type_argument(string_ty());
    let tuple_ty = Type::new(TypeKind::Tuple(vec![string_expr(), string_expr()]), span());
    let field = Place {
        local: Local(1),
        projection: vec![miri::mir::PlaceElem::Field(0)],
    };
    // The same read spelled as a plain copy and as a cast: lowering emits the cast
    // form when the field's declared type differs from the local receiving it.
    let read_forms = [
        Rvalue::Use(Operand::Copy(field.clone())),
        Rvalue::Cast(Box::new(Operand::Copy(field.clone())), string_ty()),
    ];
    for read in read_forms {
        let body = body_of(
            &[void_ty(), tuple_ty.clone(), string_ty()],
            0,
            vec![block(
                vec![
                    storage_live(1),
                    assign_fresh(1),
                    storage_live(2),
                    stmt(StatementKind::IncRef(field.clone())),
                    stmt(StatementKind::Assign(place(2), read)),
                    decref(2),
                    storage_dead(2),
                    decref(1),
                    storage_dead(1),
                ],
                ret(),
            )],
        );
        assert_clean(&body, "a retained field read");
    }
}

/// A reference retained to be stored inside a value belongs to that value, not to
/// the local it was read from, and not to the value being built.
///
/// Crediting either one turns the storing local's own release into a
/// double-release. The store itself takes nothing over: an aggregate built without
/// a retain is copying values whose references the builder still holds and still
/// releases.
#[test]
fn a_reference_retained_for_a_slot_belongs_to_neither_local() {
    let stored = temp_body(vec![block(
        vec![
            storage_live(1),
            assign_fresh(1),
            incref(1),
            stmt(StatementKind::Assign(
                place(2),
                Rvalue::Aggregate(
                    miri::mir::rvalue::AggregateKind::Tuple(tuple_of(vec![string_ty()])),
                    vec![Operand::Copy(place(1))],
                ),
            )),
            decref(1),
            storage_dead(1),
        ],
        ret(),
    )]);
    assert_clean(&stored, "a reference retained for a slot of a value");

    let copied_without_retaining = temp_body(vec![block(
        vec![
            storage_live(1),
            assign_fresh(1),
            stmt(StatementKind::Assign(
                place(2),
                Rvalue::Aggregate(
                    miri::mir::rvalue::AggregateKind::Tuple(tuple_of(vec![string_ty()])),
                    vec![Operand::Copy(place(1))],
                ),
            )),
            decref(1),
            storage_dead(1),
        ],
        ret(),
    )]);
    assert_clean(
        &copied_without_retaining,
        "an aggregate built from values the builder still owns",
    );
}

/// Rebinding a variable declared without a value releases an old value that is not
/// there yet, and the release path reads null and does nothing.
///
/// Reporting it would flag every `var x T` followed by an assignment. A local that
/// did hold a reference and released it is a different state, and releasing that
/// one again is still reported.
#[test]
fn releasing_a_local_that_was_never_written_is_not_a_double_release() {
    let declared_then_assigned = temp_body(vec![block(
        vec![
            storage_live(1),
            decref(1),
            assign_fresh(1),
            decref(1),
            storage_dead(1),
        ],
        ret(),
    )]);
    assert_clean(
        &declared_then_assigned,
        "a release of a variable declared without a value",
    );

    let released_twice = temp_body(vec![block(
        vec![
            storage_live(1),
            assign_fresh(1),
            decref(1),
            decref(1),
            storage_dead(1),
        ],
        ret(),
    )]);
    let violations = verify_body(&released_twice, &OwnershipFacts::default());
    assert!(
        violations
            .iter()
            .any(|violation| violation.message.contains("double-release")),
        "releasing a written local twice is still reported, got: {}",
        messages(&violations)
    );
}

/// Rebinding retains the new value before releasing the old one, and the retain
/// pays for the binding rather than for whatever it currently holds.
///
/// Crediting the retain where it is written instead of where the new value lands
/// lets the release in between consume it, leaving the binding owning nothing and
/// its own release reading as one too many.
#[test]
fn a_retain_before_a_rebinding_pays_for_the_new_value() {
    let rebound = temp_body(vec![block(
        vec![
            storage_live(1),
            assign_fresh(1),
            storage_live(2),
            assign_fresh(2),
            incref(1),
            decref(2),
            stmt(StatementKind::Reassign(
                place(2),
                Rvalue::Use(Operand::Copy(place(1))),
            )),
            decref(1),
            storage_dead(1),
            decref(2),
            storage_dead(2),
        ],
        ret(),
    )]);
    assert_clean(&rebound, "a rebinding that releases the old value first");
}

/// An edge that never writes the local does not disagree with one that did.
///
/// The exhaustive switch a match lowers to carries a default edge that falls
/// straight through, leaving the result unwritten. It reads null there, so the
/// release downstream frees what the taken arm produced and does nothing on the
/// default — both paths are correct, and reporting it would flag every match.
#[test]
fn an_edge_that_never_writes_the_local_is_not_a_divergence() {
    let with_a_default_edge = temp_body(vec![
        block(vec![storage_live(1)], branch(1, 2)),
        block(vec![assign_fresh(1)], goto(2)),
        block(vec![decref(1), storage_dead(1)], ret()),
    ]);
    assert_clean(&with_a_default_edge, "a merge with an unwritten edge");
}

/// A call that hands back a reference its container keeps owning gives its
/// destination nothing to release.
///
/// Indexing a map reads through to the entry the map still holds. Counting that as
/// a fresh reference reports every map index as a leak.
#[test]
fn a_borrowed_result_is_not_a_reference_to_release() {
    let indexed = temp_body(vec![
        block(
            Vec::new(),
            runtime_call("miri_rt_map_get_checked", Vec::new(), 1, 1),
        ),
        block(Vec::new(), ret()),
    ]);
    assert_clean(&indexed, "a borrowed result of a map index");
}

/// A call of a method lending a borrow of its receiver, stamped
/// `lends_result`, into `destination`.
fn call_lending_a_string(destination: usize, target: usize) -> Terminator {
    let mut call = call_returning_string(destination, target);
    if let TerminatorKind::Call { flags, .. } = &mut call.kind {
        flags.lends_result = true;
    }
    call
}

/// A call of a method lending a borrow of its receiver gives its
/// destination nothing to release, as a map index does, and releasing it
/// takes a reference the receiver still holds.
#[test]
fn a_lent_method_result_is_not_a_reference_to_release() {
    let lent = temp_body(vec![
        block(Vec::new(), call_lending_a_string(1, 1)),
        block(Vec::new(), ret()),
    ]);
    assert_clean(&lent, "a borrowed result of a lending method");
    let released = temp_body(vec![
        block(Vec::new(), call_lending_a_string(1, 1)),
        block(vec![decref(1)], ret()),
    ]);
    let found = verify_body(&released, &OwnershipFacts::default());
    assert!(!found.is_empty(), "releasing a lent result must be flagged");
    let owned = temp_body(vec![
        block(Vec::new(), call_returning_string(1, 1)),
        block(Vec::new(), ret()),
    ]);
    let found = verify_body(&owned, &OwnershipFacts::default());
    assert!(
        !found.is_empty(),
        "an owned result left unreleased must be flagged"
    );
}

/// End to end through the real compiler with findings fatal.
///
/// The program is trivial on purpose: what it proves is that everything reaching
/// the verifier alongside it — the prelude and every stdlib body the program links
/// — is clean too, because strict mode rejects the whole compilation for a finding
/// in any of them.
#[test]
fn a_clean_program_compiles_with_findings_fatal() {
    let result = crate::utils::miri_run_with_env(
        r#"
fn main()
    let a = "hello"
    let b = a
    println(b)
"#,
        "MIRI_VERIFY_MIR",
        "1",
    );
    assert!(
        result.success,
        "aliasing a managed value must pass the verifier: {}",
        result.output()
    );
    assert!(result.stdout.contains("hello"), "got: {}", result.output());
    assert!(
        !result.stderr.contains("MIR invariant violation"),
        "got: {}",
        result.stderr
    );
}

#[test]
fn dealloc_with_exactly_one_ownership_verifies_clean() {
    let clean = temp_body(vec![block(
        vec![
            storage_live(1),
            assign_fresh(1),
            dealloc(1),
            storage_dead(1),
        ],
        ret(),
    )]);
    assert_clean(&clean, "a dealloc with delta = 1");
}

#[test]
fn dealloc_with_delta_two_is_flagged() {
    let over_specialized = temp_body(vec![block(
        vec![
            storage_live(1),
            assign_fresh(1),
            incref(1),
            dealloc(1),
            storage_dead(1),
        ],
        ret(),
    )]);
    let violations = verify_body(&over_specialized, &OwnershipFacts::default());
    assert_eq!(violations.len(), 1, "got: {}", messages(&violations));
    assert_eq!(violations[0].local, Local(1));
    assert!(
        violations[0].message.contains("non-uniquely-owned"),
        "got: {}",
        violations[0].message
    );
}

#[test]
fn dealloc_with_delta_zero_is_flagged() {
    let double_free = temp_body(vec![block(
        vec![
            storage_live(1),
            assign_fresh(1),
            dealloc(1),
            dealloc(1),
            storage_dead(1),
        ],
        ret(),
    )]);
    let violations = verify_body(&double_free, &OwnershipFacts::default());
    assert_eq!(violations.len(), 1, "got: {}", messages(&violations));
    assert_eq!(violations[0].local, Local(1));
    // The message matters, not just the count: releasing an unowned place is a
    // double release under `DecRef`, but freeing one unconditionally is a
    // uniqueness failure. Asserting the wording keeps this test discriminating
    // if the two rules are ever collapsed back together.
    assert!(
        violations[0].message.contains("non-uniquely-owned"),
        "got: {}",
        violations[0].message
    );
}

#[test]
fn dealloc_in_one_arm_and_decref_in_the_other_verifies_clean() {
    // A pass that proves uniqueness on only one path may release through
    // `Dealloc` there and leave `DecRef` on the other. Both arms release the
    // single reference exactly once, so the join carries no ownership and the
    // mixed shape is legal.
    let mixed = body_of(
        &[void_ty(), string_ty()],
        0,
        vec![
            block(vec![storage_live(1), assign_fresh(1)], branch(1, 2)),
            block(vec![dealloc(1)], goto(3)),
            block(vec![decref(1)], goto(3)),
            block(vec![storage_dead(1)], ret()),
        ],
    );
    assert_clean(&mixed, "a dealloc on one arm and a decref on the other");
}

/// A body whose local 1 is a `gpu`-resident parameter carrying `handle`, local 2
/// a host binding of the same type, and local 3 an unmanaged call destination.
///
/// The parameter borrows its caller's device buffer, which the caller may have
/// launched on, so it starts unfenced.
fn cross_residency_body(handle: u64, blocks: Vec<BasicBlockData>) -> Body {
    let mut body = body_of(&[void_ty(), string_ty(), string_ty(), void_ty()], 1, blocks);
    body.local_decls[1].residency = BindingResidency::Gpu;
    body.local_decls[1].device_handle = Some(DeviceHandleId(handle));
    body
}

/// [`cross_residency_body`] with local 1 a binding the body declares rather than
/// a parameter: it has no device buffer until a launch touches it.
fn declared_binding_body(handle: u64, blocks: Vec<BasicBlockData>) -> Body {
    let mut body = cross_residency_body(handle, blocks);
    body.arg_count = 0;
    body
}

/// The handle argument a readback call carries, spelled as lowering spells it.
fn handle_argument(handle: u64) -> Operand {
    constant(
        Type::new(TypeKind::Int, span()),
        Literal::Integer(IntegerLiteral::I64(handle as i64)),
    )
}

#[test]
fn copying_a_gpu_binding_to_the_host_without_a_readback_is_reported() {
    // The defect 15.48 recorded: the copy runs, the host binding keeps its own
    // initial contents, and the program exits 0 having transferred nothing.
    let unfenced = cross_residency_body(7, vec![block(vec![assign_copy(2, 1)], ret())]);

    let violations = verify_cross_residency_readback(&unfenced);
    assert_eq!(
        violations.len(),
        1,
        "expected one finding, got: {}",
        messages(&violations)
    );
    assert_eq!(violations[0].local, Local(1));
    assert!(
        violations[0].message.contains("no readback"),
        "got: {}",
        violations[0].message
    );
}

#[test]
fn a_readback_before_the_copy_verifies_clean() {
    let fenced = cross_residency_body(
        7,
        vec![
            block(
                Vec::new(),
                runtime_call(
                    "miri_gpu_readback",
                    vec![handle_argument(7), Operand::Copy(place(1))],
                    3,
                    1,
                ),
            ),
            block(vec![assign_copy(2, 1)], ret()),
        ],
    );

    let violations = verify_cross_residency_readback(&fenced);
    assert!(
        violations.is_empty(),
        "a fenced copy must verify clean, got: {}",
        messages(&violations)
    );
}

/// The readback has to name the handle being copied: fencing a different
/// binding's buffer leaves this one's transfer as silent as no fence at all.
#[test]
fn a_readback_of_another_handle_does_not_fence_this_copy() {
    let wrong_handle = cross_residency_body(
        7,
        vec![
            block(
                Vec::new(),
                runtime_call(
                    "miri_gpu_readback",
                    vec![handle_argument(9), Operand::Copy(place(1))],
                    3,
                    1,
                ),
            ),
            block(vec![assign_copy(2, 1)], ret()),
        ],
    );

    let violations = verify_cross_residency_readback(&wrong_handle);
    assert_eq!(
        violations.len(),
        1,
        "expected one finding, got: {}",
        messages(&violations)
    );
}

/// A body copying local 1 into local 2, a gpu binding carrying `target_handle`.
fn gpu_to_gpu_copy(target_handle: u64) -> Body {
    let mut body = cross_residency_body(7, vec![block(vec![assign_copy(2, 1)], ret())]);
    body.local_decls[2].residency = BindingResidency::Gpu;
    body.local_decls[2].device_handle = Some(DeviceHandleId(target_handle));
    body
}

/// A binding that shares the source's device handle (a move out of a borrowed
/// parameter) keeps the value on the device, so nothing has to be fenced for it.
#[test]
fn a_move_into_a_binding_sharing_the_device_buffer_needs_no_readback() {
    assert_fenced(&gpu_to_gpu_copy(7), "a move that keeps the device buffer");
}

/// A copy into a gpu binding with a buffer of its own (`b = a`) copies the
/// source's host array, which lags whatever the device did to it.
#[test]
fn a_copy_into_a_gpu_binding_with_its_own_buffer_needs_a_readback() {
    assert_one_unfenced_read(&gpu_to_gpu_copy(8));
}

/// Until a launch touches it a declared binding has no device buffer, so its
/// host value is its only copy and reading it needs no readback.
#[test]
fn a_declared_binding_no_launch_touched_needs_no_readback() {
    let untouched = declared_binding_body(7, vec![block(vec![assign_copy(2, 1)], ret())]);
    assert_fenced(&untouched, "a binding no launch touched");
}

#[test]
fn a_launch_leaves_a_declared_binding_unfenced() {
    let launched = declared_binding_body(
        7,
        vec![
            block(Vec::new(), launch_over_binding(7, 1)),
            block(vec![assign_copy(2, 1)], ret()),
        ],
    );
    assert_one_unfenced_read(&launched);
}

/// A fresh activation opens the handle with no device buffer, so it fences the
/// handle the way a readback does — a binding redeclared on each turn of a loop
/// starts current however the previous turn left it.
#[test]
fn an_activation_fences_its_handle() {
    let reactivated = cross_residency_body(
        7,
        vec![
            block(
                Vec::new(),
                runtime_call("miri_gpu_acquire", vec![handle_argument(7)], 3, 1),
            ),
            block(vec![assign_copy(2, 1)], ret()),
        ],
    );
    assert_fenced(&reactivated, "a copy after a fresh activation");
}

/// An upload into another binding's buffer copies the source's host array, so
/// the source has to be fenced as for any other host read.
#[test]
fn uploading_one_gpu_binding_into_another_needs_a_readback_of_the_source() {
    let upload = cross_residency_body(
        7,
        vec![
            block(
                Vec::new(),
                runtime_call(
                    "miri_gpu_upload",
                    vec![handle_argument(8), Operand::Copy(place(1))],
                    3,
                    1,
                ),
            ),
            block(Vec::new(), ret()),
        ],
    );
    assert_one_unfenced_read(&upload);
}

/// A call that stores a gpu binding as an element of a host container keeps
/// its host array, so the binding has to be fenced as for any other host read.
#[test]
fn storing_a_gpu_binding_in_a_host_container_needs_a_readback() {
    let stored = cross_residency_body(
        7,
        vec![
            block(Vec::new(), stores_local_1(ArgMode::Donated)),
            block(Vec::new(), ret()),
        ],
    );
    assert_one_unfenced_read(&stored);
    let message = &verify_cross_residency_readback(&stored)[0].message;
    assert!(
        message.contains("is stored as an element"),
        "got: {message}"
    );
}

/// A call that only lends a gpu binding reads at most its length, which the
/// host array holds whatever the device did.
#[test]
fn lending_a_gpu_binding_to_a_call_needs_no_readback() {
    let lent = cross_residency_body(
        7,
        vec![
            block(Vec::new(), stores_local_1(ArgMode::Borrowed)),
            block(Vec::new(), ret()),
        ],
    );
    assert_fenced(&lent, "a call that only lends the binding");
}

/// A call passing local 1 second, after local 2, in `mode`.
fn stores_local_1(mode: ArgMode) -> Terminator {
    let mut call = runtime_call(
        "miri_rt_set_add",
        vec![Operand::Copy(place(2)), Operand::Copy(place(1))],
        3,
        1,
    );
    if let TerminatorKind::Call { arg_modes, .. } = &mut call.kind {
        *arg_modes = vec![ArgMode::Borrowed, mode];
    }
    call
}

/// Capturing a gpu binding into a closure copies its host array into the
/// closure's environment, a host boundary the same as `let h = g`: without a
/// readback the closure holds the host array's initial values.
fn closure_capture(dest: usize, captured: usize) -> Statement {
    let closure_ty = Type::new(TypeKind::RawPtr, span());
    stmt(StatementKind::Assign(
        place(dest),
        Rvalue::Aggregate(
            AggregateKind::Closure(Symbol::closure(ClosureKind::Lambda, 0, &[]), closure_ty),
            vec![Operand::Copy(place(captured))],
        ),
    ))
}

#[test]
fn capturing_a_gpu_binding_without_a_readback_is_reported() {
    let unfenced = cross_residency_body(7, vec![block(vec![closure_capture(2, 1)], ret())]);

    let violations = verify_cross_residency_readback(&unfenced);
    assert_eq!(
        violations.len(),
        1,
        "expected one finding, got: {}",
        messages(&violations)
    );
    assert_eq!(violations[0].local, Local(1));
    assert!(
        violations[0].message.contains("captured"),
        "got: {}",
        violations[0].message
    );
}

#[test]
fn a_readback_before_the_capture_verifies_clean() {
    let fenced = cross_residency_body(
        7,
        vec![
            block(
                Vec::new(),
                runtime_call(
                    "miri_gpu_readback",
                    vec![handle_argument(7), Operand::Copy(place(1))],
                    3,
                    1,
                ),
            ),
            block(vec![closure_capture(2, 1)], ret()),
        ],
    );

    let violations = verify_cross_residency_readback(&fenced);
    assert!(
        violations.is_empty(),
        "a fenced capture must verify clean, got: {}",
        messages(&violations)
    );
}

/// A readback of local 1's buffer under `handle`, continuing at `target`.
fn readback_of_binding(handle: u64, target: usize) -> Terminator {
    runtime_call(
        "miri_gpu_readback",
        vec![handle_argument(handle), Operand::Copy(place(1))],
        3,
        target,
    )
}

/// `dest = (source, 0)`: a tuple built around a whole local.
fn tuple_around(dest: usize, source: usize) -> Statement {
    stmt(StatementKind::Assign(
        place(dest),
        Rvalue::Aggregate(
            AggregateKind::Tuple(tuple_of(vec![
                Type::new(TypeKind::RawPtr, span()),
                Type::new(TypeKind::Int, span()),
            ])),
            vec![
                Operand::Copy(place(source)),
                constant(
                    Type::new(TypeKind::Int, span()),
                    Literal::Integer(IntegerLiteral::I64(0)),
                ),
            ],
        ),
    ))
}

/// A kernel launch over local 1's buffer under `handle`, continuing at `target`.
fn launch_over_binding(handle: u64, target: usize) -> Terminator {
    let launch_args = GpuLaunchArgs::new(
        vec![Operand::Copy(place(1))],
        vec![Some(DeviceHandleId(handle))],
        vec![false],
        vec![false],
    )
    .expect("one capture, one entry per metadata vector");
    let int_operand = || {
        constant(
            Type::new(TypeKind::Int, span()),
            Literal::Integer(IntegerLiteral::I64(1)),
        )
    };
    terminator(TerminatorKind::GpuLaunch {
        kernel: Operand::function(Symbol::gpu_kernel(GpuKernelKind::Forall, 0), span()),
        grid: int_operand(),
        block: int_operand(),
        launch_args,
        scalar_args: Vec::new(),
        uniform_bound_x: None,
        uniform_bound_y: None,
        uniform_bound_z: None,
        uniform_start_x: None,
        uniform_start_y: None,
        uniform_start_z: None,
        literal_grid: None,
        destination: place(3),
        target: Some(BasicBlock(target)),
    })
}

/// A call passing local 1 to a body specialized to launch on its buffer.
fn specialized_call_on_binding(handle: u64, target: usize) -> Terminator {
    terminator(TerminatorKind::Call {
        func: callee(void_ty()),
        args: vec![Operand::Copy(place(1))],
        arg_modes: Vec::new(),
        arg_handles: vec![Some(DeviceHandleId(handle))],
        flags: miri::mir::CallFlags::default(),
        destination: place(3),
        target: Some(BasicBlock(target)),
    })
}

fn assert_one_unfenced_read(body: &Body) {
    let violations = verify_cross_residency_readback(body);
    assert_eq!(
        violations.len(),
        1,
        "expected one finding, got: {}",
        messages(&violations)
    );
    assert_eq!(violations[0].local, Local(1));
    assert!(
        violations[0].message.contains("no readback"),
        "got: {}",
        violations[0].message
    );
}

fn assert_fenced(body: &Body, what: &str) {
    let violations = verify_cross_residency_readback(body);
    assert!(
        violations.is_empty(),
        "{} must verify clean, got: {}",
        what,
        messages(&violations)
    );
}

/// `let t = (g, 1)` puts the host array into the tuple as surely as `let h = g`
/// copies it: without a readback the tuple holds the initial values.
#[test]
fn a_gpu_binding_built_into_a_tuple_without_a_readback_is_reported() {
    let unfenced = cross_residency_body(7, vec![block(vec![tuple_around(2, 1)], ret())]);
    assert_one_unfenced_read(&unfenced);
}

#[test]
fn a_readback_before_the_tuple_verifies_clean() {
    let fenced = cross_residency_body(
        7,
        vec![
            block(Vec::new(), readback_of_binding(7, 1)),
            block(vec![tuple_around(2, 1)], ret()),
        ],
    );
    assert_fenced(&fenced, "a fenced tuple");
}

/// Comparing a gpu binding with a host value reads the host array.
#[test]
fn a_gpu_binding_read_by_an_operator_without_a_readback_is_reported() {
    let comparison = stmt(StatementKind::Assign(
        place(3),
        Rvalue::BinaryOp(
            miri::mir::BinOp::Eq,
            Box::new(Operand::Copy(place(1))),
            Box::new(Operand::Copy(place(2))),
        ),
    ));
    let unfenced = cross_residency_body(7, vec![block(vec![comparison], ret())]);
    assert_one_unfenced_read(&unfenced);
}

/// A call argument is the type checker's residency gate to judge: what reaches
/// a call is either a device buffer or a binding whose callee reads only its
/// length, and MIR cannot tell the second from a data read.
#[test]
fn a_gpu_binding_passed_to_a_call_is_left_to_the_residency_gate() {
    let length_only = cross_residency_body(
        7,
        vec![
            block(Vec::new(), launch_over_binding(7, 1)),
            block(Vec::new(), call_returning_void(1, 3, 2)),
            block(Vec::new(), ret()),
        ],
    );
    assert_fenced(&length_only, "a call argument");
}

/// An upload leaves the host array and the device buffer holding the same
/// values, so a copy after it reads what the device holds.
#[test]
fn an_upload_after_the_launch_fences_the_copy() {
    let uploaded = cross_residency_body(
        7,
        vec![
            block(Vec::new(), launch_over_binding(7, 1)),
            block(
                Vec::new(),
                runtime_call(
                    "miri_gpu_upload",
                    vec![handle_argument(7), Operand::Copy(place(2))],
                    3,
                    2,
                ),
            ),
            block(vec![assign_copy(2, 1)], ret()),
        ],
    );
    assert_fenced(&uploaded, "a copy after an upload");
}

/// A residency-specialized callee launches on the caller's device buffer and
/// never reads the host array, so the argument needs no fence.
#[test]
fn a_gpu_binding_passed_to_a_residency_specialized_call_needs_no_readback() {
    let on_device = cross_residency_body(
        7,
        vec![
            block(Vec::new(), specialized_call_on_binding(7, 1)),
            block(Vec::new(), ret()),
        ],
    );
    assert_fenced(&on_device, "a residency-specialized argument");
}

/// A launch reads its capture on the device, not the host array.
#[test]
fn a_kernel_launch_over_a_gpu_binding_needs_no_readback() {
    let on_device = cross_residency_body(
        7,
        vec![
            block(Vec::new(), launch_over_binding(7, 1)),
            block(Vec::new(), ret()),
        ],
    );
    assert_fenced(&on_device, "a launch capture");
}

/// A readback anywhere in the body used to fence every copy in it. One that
/// runs after the copy has written nothing the copy could see.
#[test]
fn a_readback_after_the_copy_does_not_fence_it() {
    let late = cross_residency_body(
        7,
        vec![
            block(vec![assign_copy(2, 1)], readback_of_binding(7, 1)),
            block(Vec::new(), ret()),
        ],
    );
    assert_one_unfenced_read(&late);
}

/// A launch after the readback leaves results on the device that the host
/// array does not hold, so the copy after the launch is unfenced again.
#[test]
fn a_launch_between_the_readback_and_the_copy_reopens_the_fence() {
    let relaunched = cross_residency_body(
        7,
        vec![
            block(Vec::new(), readback_of_binding(7, 1)),
            block(Vec::new(), launch_over_binding(7, 2)),
            block(vec![assign_copy(2, 1)], ret()),
        ],
    );
    assert_one_unfenced_read(&relaunched);
}

/// A call specialized to launch on the buffer reopens the fence as a launch
/// does.
#[test]
fn a_specialized_call_between_the_readback_and_the_copy_reopens_the_fence() {
    let relaunched = cross_residency_body(
        7,
        vec![
            block(Vec::new(), readback_of_binding(7, 1)),
            block(Vec::new(), specialized_call_on_binding(7, 2)),
            block(vec![assign_copy(2, 1)], ret()),
        ],
    );
    assert_one_unfenced_read(&relaunched);
}

/// A readback on one arm fences nothing on the path through the other arm.
#[test]
fn a_readback_on_one_branch_does_not_fence_a_copy_after_the_join() {
    let one_arm = cross_residency_body(
        7,
        vec![
            block(Vec::new(), branch(1, 3)),
            block(Vec::new(), readback_of_binding(7, 2)),
            block(Vec::new(), goto(3)),
            block(vec![assign_copy(2, 1)], ret()),
        ],
    );
    assert_one_unfenced_read(&one_arm);
}

#[test]
fn a_readback_on_every_branch_fences_a_copy_after_the_join() {
    let both_arms = cross_residency_body(
        7,
        vec![
            block(Vec::new(), branch(1, 2)),
            block(Vec::new(), readback_of_binding(7, 3)),
            block(Vec::new(), readback_of_binding(7, 3)),
            block(vec![assign_copy(2, 1)], ret()),
        ],
    );
    assert_fenced(&both_arms, "a copy fenced on every incoming path");
}

/// Launch, read back, copy, repeat: every turn of the loop fences its own copy.
#[test]
fn a_loop_that_relaunches_and_reads_back_each_turn_verifies_clean() {
    let looping = cross_residency_body(
        7,
        vec![
            block(Vec::new(), goto(1)),
            block(Vec::new(), launch_over_binding(7, 2)),
            block(Vec::new(), readback_of_binding(7, 3)),
            block(vec![assign_copy(2, 1)], branch(1, 4)),
            block(Vec::new(), ret()),
        ],
    );
    assert_fenced(&looping, "a copy fenced on every turn of a loop");
}

/// A gpu scalar reads back through a one-element array seeded from the
/// scalar's host value. The seed is the readback's own destination, written
/// before the readback fills it, not a host copy of the result.
#[test]
fn seeding_a_scalar_readback_wrapper_needs_no_readback() {
    let mut scalar = cross_residency_body(
        7,
        vec![
            block(
                vec![stmt(StatementKind::Assign(
                    place(4),
                    Rvalue::Aggregate(AggregateKind::Array, vec![Operand::Copy(place(1))]),
                ))],
                runtime_call(
                    "miri_gpu_readback",
                    vec![handle_argument(7), Operand::Copy(place(4))],
                    3,
                    1,
                ),
            ),
            block(vec![assign_copy(2, 1)], ret()),
        ],
    );
    scalar.new_local(LocalDecl::new(string_ty(), span()));
    assert_fenced(&scalar, "a scalar readback wrapper");
}

/// A built-in collection class reference, e.g. `Set<String>`, spelled the way
/// the type checker records an instantiated receiver.
fn collection_ty(class_name: &str, args: &[TypeKind]) -> Type {
    let args = args
        .iter()
        .map(|kind| type_argument(Type::new(kind.clone(), span())))
        .collect();
    Type::new(TypeKind::Custom(class_name.to_string(), Some(args)), span())
}

/// The set of symbols `names` spells.
/// The functions the program declares as `names`.
fn symbols(names: &[&str]) -> HashSet<Symbol> {
    names
        .iter()
        .map(|name| Symbol::declared_function(&ModuleId::Program, name))
        .collect()
}

/// Locals: 0 the return slot, 1 a receiver typed `receiver`, 2 the call's result.
/// The body's one call hands the receiver to `symbol`.
fn collection_call_body(receiver: Type, symbol: &str) -> Body {
    body_of(
        &[void_ty(), receiver.clone(), receiver],
        0,
        vec![
            block(
                Vec::new(),
                terminator(TerminatorKind::Call {
                    func: Operand::function(
                        Symbol::declared_function(&ModuleId::Program, symbol),
                        span(),
                    ),
                    args: vec![Operand::Copy(place(1))],
                    arg_modes: Vec::new(),
                    arg_handles: Vec::new(),
                    flags: miri::mir::CallFlags::default(),
                    destination: place(2),
                    target: Some(BasicBlock(1)),
                }),
            ),
            block(Vec::new(), ret()),
        ],
    )
}

/// `Set.map` is declared on `Set` and takes a function value, so its shared body
/// never releases what that function returns: a `Set<String>` receiver has to
/// reach the per-instantiation symbol instead.
#[test]
fn a_shared_set_transform_over_reference_counted_elements_is_reported() {
    let body = collection_call_body(collection_ty("Set", &[TypeKind::String]), "Set_map");

    let violations =
        verify_collection_element_ownership(&body, &symbols(&["Set_map"]), &HashSet::new());
    assert_eq!(
        violations.len(),
        1,
        "expected one finding, got: {}",
        messages(&violations)
    );
    assert!(
        violations[0].message.contains("Set_map"),
        "the finding must name the shared symbol, got: {}",
        messages(&violations)
    );
}

#[test]
fn a_per_instantiation_set_transform_verifies_clean() {
    let body = collection_call_body(collection_ty("Set", &[TypeKind::String]), "Set_map__String");

    let violations =
        verify_collection_element_ownership(&body, &symbols(&["Set_map"]), &HashSet::new());
    assert!(
        violations.is_empty(),
        "a per-instantiation body must verify clean, got: {}",
        messages(&violations)
    );
}

/// A map's values are released one by one as surely as its keys, so a
/// reference-counted value alone puts the receiver under the rule.
#[test]
fn a_shared_map_transform_over_reference_counted_values_is_reported() {
    let body = collection_call_body(
        collection_ty("Map", &[TypeKind::Int, TypeKind::String]),
        "Map_filter",
    );

    let violations =
        verify_collection_element_ownership(&body, &symbols(&["Map_filter"]), &HashSet::new());
    assert_eq!(
        violations.len(),
        1,
        "expected one finding, got: {}",
        messages(&violations)
    );
}

#[test]
fn a_shared_set_transform_over_plain_integers_verifies_clean() {
    let body = collection_call_body(collection_ty("Set", &[TypeKind::Int]), "Set_map");

    let violations =
        verify_collection_element_ownership(&body, &symbols(&["Set_map"]), &HashSet::new());
    assert!(
        violations.is_empty(),
        "nothing reference-counted is handed over, got: {}",
        messages(&violations)
    );
}

/// A method that settles element ownership through the runtime is correct in
/// its shared body, and the caller's exemption says so.
#[test]
fn a_runtime_backed_map_method_verifies_clean() {
    let body = collection_call_body(
        collection_ty("Map", &[TypeKind::String, TypeKind::Int]),
        "Map_get",
    );
    let exempt = symbols(&["Map_get"]);

    let violations = verify_collection_element_ownership(&body, &exempt, &exempt);
    assert!(
        violations.is_empty(),
        "an exempt symbol must verify clean, got: {}",
        messages(&violations)
    );
}

/// Locals: 0 the return slot, 1 a receiver typed `receiver`, 2 an element typed
/// `element`, 3 the call's result. The body's one call hands the element to
/// `symbol`.
fn element_call_body(receiver: Type, element: Type, symbol: &str) -> Body {
    body_of(
        &[void_ty(), receiver, element, void_ty()],
        0,
        vec![
            block(
                Vec::new(),
                runtime_call(
                    symbol,
                    vec![Operand::Copy(place(1)), Operand::Copy(place(2))],
                    3,
                    1,
                ),
            ),
            block(Vec::new(), ret()),
        ],
    )
}

/// A set copies its whole slot out of the buffer the caller spills the element
/// into, and the caller sizes that buffer from the element's own type: eight
/// bytes handed to a sixteen-byte slot leave half of it filled by whatever lay
/// beside it, which no lookup can match.
#[test]
fn an_element_narrower_than_the_slot_it_is_stored_in_is_reported() {
    let body = element_call_body(
        collection_ty("Set", &[TypeKind::I128]),
        Type::new(TypeKind::Int, span()),
        "miri_rt_set_add",
    );

    let violations = verify_body(&body, &OwnershipFacts::default());
    assert_eq!(
        violations.len(),
        1,
        "expected one finding, got: {}",
        messages(&violations)
    );
    assert!(
        violations[0].message.contains("miri_rt_set_add")
            && violations[0].message.contains("8 bytes")
            && violations[0].message.contains("16 bytes"),
        "the finding must name the symbol and both widths, got: {}",
        messages(&violations)
    );
}

#[test]
fn an_element_spelled_at_the_slot_type_verifies_clean() {
    let body = element_call_body(
        collection_ty("Set", &[TypeKind::I128]),
        Type::new(TypeKind::I128, span()),
        "miri_rt_set_add",
    );
    assert_clean(&body, "an element as wide as the slot it is stored in");
}

/// A map value goes to the second element position, so a width check reading
/// only the key would pass a body storing a truncated value.
#[test]
fn a_map_value_narrower_than_its_slot_is_reported() {
    let body = body_of(
        &[
            void_ty(),
            collection_ty("Map", &[TypeKind::Int, TypeKind::I128]),
            Type::new(TypeKind::Int, span()),
            Type::new(TypeKind::Int, span()),
            void_ty(),
        ],
        0,
        vec![
            block(
                Vec::new(),
                runtime_call(
                    "miri_rt_map_set",
                    vec![
                        Operand::Copy(place(1)),
                        Operand::Copy(place(2)),
                        Operand::Copy(place(3)),
                    ],
                    4,
                    1,
                ),
            ),
            block(Vec::new(), ret()),
        ],
    );

    let violations = verify_body(&body, &OwnershipFacts::default());
    assert_eq!(
        violations.len(),
        1,
        "the key fills its slot and only the value does not, got: {}",
        messages(&violations)
    );
    assert!(
        violations[0].message.contains("argument 2"),
        "the finding must name the argument that misses its slot, or a check that \
         read the key against the value's slot would read the same, got: {}",
        messages(&violations)
    );
}

/// A key filling its slot while the value does not is the other way round, and
/// has to be told apart from it by the finding alone.
#[test]
fn a_map_key_narrower_than_its_slot_names_the_key_argument() {
    let body = body_of(
        &[
            void_ty(),
            collection_ty("Map", &[TypeKind::I128, TypeKind::Int]),
            Type::new(TypeKind::Int, span()),
            Type::new(TypeKind::Int, span()),
            void_ty(),
        ],
        0,
        vec![
            block(
                Vec::new(),
                runtime_call(
                    "miri_rt_map_set",
                    vec![
                        Operand::Copy(place(1)),
                        Operand::Copy(place(2)),
                        Operand::Copy(place(3)),
                    ],
                    4,
                    1,
                ),
            ),
            block(Vec::new(), ret()),
        ],
    );

    let violations = verify_body(&body, &OwnershipFacts::default());
    assert_eq!(
        violations.len(),
        1,
        "the value fills its slot and only the key does not, got: {}",
        messages(&violations)
    );
    assert!(
        violations[0].message.contains("argument 1"),
        "the finding must name the key argument, got: {}",
        messages(&violations)
    );
}

/// A canonical collection spelling reaches the width table as a shape it has no
/// entry for. The pass reports what it can read and stays silent about the rest;
/// it never fails on a body it was asked to check.
#[test]
fn a_slot_spelled_as_a_canonical_collection_verifies_clean() {
    let inner = TypeKind::Set(Box::new(type_argument(Type::new(TypeKind::Int, span()))));
    let body = element_call_body(
        collection_ty("Set", &[inner]),
        Type::new(TypeKind::Int, span()),
        "miri_rt_set_add",
    );
    assert_clean(&body, "a slot spelled as a canonical collection");
}

/// A body lowered once for every instantiation spells its element as its own
/// type parameter, which has no width until the instantiation gives it one.
#[test]
fn an_element_typed_by_an_unpinned_type_parameter_verifies_clean() {
    let mut body = element_call_body(
        collection_ty("Set", &[TypeKind::I128]),
        Type::new(TypeKind::Custom("T".to_string(), None), span()),
        "miri_rt_set_add",
    );
    body.generics.type_params.insert("T".to_string());
    assert_clean(&body, "an element typed by an unpinned type parameter");
}

fn bool_ty() -> Type {
    Type::new(TypeKind::Boolean, span())
}

/// `flag = value`.
fn assign_flag(flag: usize, value: bool) -> Statement {
    stmt(StatementKind::Assign(
        place(flag),
        Rvalue::Use(constant(bool_ty(), Literal::Boolean(value))),
    ))
}

/// `switchInt(flag)`: to `when_clear` on false, else to `when_set`.
fn switch_on_flag(flag: usize, when_clear: usize, when_set: usize) -> Terminator {
    terminator(TerminatorKind::SwitchInt {
        discr: Operand::Copy(place(flag)),
        targets: vec![(Discriminant::bool_false(), BasicBlock(when_clear))],
        otherwise: BasicBlock(when_set),
    })
}

/// A declared binding launched on, then copied behind a test of flag local 4:
/// read back when the flag is set, copied directly when it is clear. The flag
/// is set after the launch when `set_after_launch`, and is known to the body as
/// the handle's stale flag when `registered`.
fn flag_guarded_copy(set_after_launch: bool, registered: bool) -> Body {
    let after_launch = if set_after_launch {
        vec![assign_flag(4, true)]
    } else {
        Vec::new()
    };
    let mut body = declared_binding_body(
        7,
        vec![
            block(vec![assign_flag(4, false)], launch_over_binding(7, 1)),
            block(after_launch, switch_on_flag(4, 3, 2)),
            block(Vec::new(), readback_of_binding(7, 4)),
            block(vec![assign_copy(2, 1)], ret()),
            block(vec![assign_flag(4, false)], goto(3)),
        ],
    );
    body.new_local(LocalDecl::new(bool_ty(), span()));
    if registered {
        body.local_decls[4].flag_of = Some(miri::mir::FlagOf::Stale(DeviceHandleId(7)));
    }
    body
}

/// The clear branch of a flag set by every launch fences the read: the device
/// has not run since the flag was last cleared by a readback.
#[test]
fn the_clear_branch_of_a_stale_flag_fences_the_read() {
    assert_fenced(&flag_guarded_copy(true, true), "a copy on a clear flag");
}

/// A flag the launch did not set proves nothing when found clear.
#[test]
fn a_flag_left_clear_by_a_launch_does_not_fence_the_read() {
    assert_one_unfenced_read(&flag_guarded_copy(false, true));
}

/// Only the flags the readback pass keeps count: branching on any other
/// boolean fences nothing.
#[test]
fn a_boolean_the_body_does_not_keep_as_a_stale_flag_fences_nothing() {
    assert_one_unfenced_read(&flag_guarded_copy(true, false));
}

/// Readback calls in `body`.
fn readback_calls(body: &Body) -> usize {
    body.basic_blocks
        .iter()
        .filter(|block| {
            matches!(
                block.terminator.as_ref().map(|t| &t.kind),
                Some(TerminatorKind::Call { func, .. })
                    if func.called_runtime_name() == Some("miri_gpu_readback")
            )
        })
        .count()
}

/// A loop whose first block reads a declared binding and whose back edge
/// launches on it: the read is behind on some entries and current on the first,
/// so the pass guards it with a flag, which it has to set before the loop
/// without running that assignment again on every turn.
#[test]
fn the_readback_pass_keeps_a_flag_for_a_read_at_the_head_of_a_loop() {
    let mut looping = declared_binding_body(
        7,
        vec![
            block(vec![assign_copy(2, 1)], branch(1, 2)),
            block(Vec::new(), launch_over_binding(7, 0)),
            block(Vec::new(), ret()),
        ],
    );
    assert_one_unfenced_read(&looping);

    miri::mir::residency::insert_readbacks(&mut looping);

    assert_fenced(&looping, "the pass's output");
    assert_eq!(readback_calls(&looping), 1, "one guarded readback");
    let flags: Vec<_> = (looping.local_decls.iter())
        .filter_map(|decl| decl.stale_flag_of())
        .collect();
    assert_eq!(flags, vec![DeviceHandleId(7)], "one flag for handle 7");
    let enters_the_entry_block = looping
        .basic_blocks
        .iter()
        .filter_map(|block| block.terminator.as_ref())
        .any(|t| t.successors().contains(&BasicBlock(0)));
    assert!(
        !enters_the_entry_block,
        "the flag's initialization must run once, before the loop:\n{looping}"
    );
}

/// A read every path reaches behind reads back unconditionally, and a second
/// read with no launch between finds the host array current.
#[test]
fn the_readback_pass_reads_back_once_for_two_reads_after_a_launch() {
    let mut twice = declared_binding_body(
        7,
        vec![
            block(Vec::new(), launch_over_binding(7, 1)),
            block(vec![assign_copy(2, 1), tuple_around(2, 1)], ret()),
        ],
    );

    miri::mir::residency::insert_readbacks(&mut twice);

    assert_fenced(&twice, "the pass's output");
    assert_eq!(readback_calls(&twice), 1);
    assert!(
        (twice.local_decls.iter()).all(|decl| decl.stale_flag_of().is_none()),
        "no read needs a flag"
    );
}

/// `dest = source`, replacing the value `dest` held.
fn reassign_copy(dest: usize, source: usize) -> Statement {
    stmt(StatementKind::Reassign(
        place(dest),
        Rvalue::Use(Operand::Copy(place(source))),
    ))
}

/// Locals 1 and 2 are declared gpu arrays carrying handles `first` and `second`,
/// 3 a call's discarded result, 4 and 5 host arrays.
fn two_gpu_arrays_body(first: u64, second: u64, blocks: Vec<BasicBlockData>) -> Body {
    let array = collection_ty("Array", &[TypeKind::Int]);
    let mut body = body_of(
        &[
            void_ty(),
            array.clone(),
            array.clone(),
            void_ty(),
            array.clone(),
            array,
        ],
        0,
        blocks,
    );
    for (local, handle) in [(1, first), (2, second)] {
        body.local_decls[local].residency = BindingResidency::Gpu;
        body.local_decls[local].device_handle = Some(DeviceHandleId(handle));
    }
    body
}

fn assert_one_unfenced_read_of(body: &Body, local: usize) {
    let violations = verify_cross_residency_readback(body);
    assert_eq!(
        violations.len(),
        1,
        "expected one finding, got: {}",
        messages(&violations)
    );
    assert_eq!(
        violations[0].local,
        Local(local),
        "{}",
        messages(&violations)
    );
}

/// Two bindings share one device buffer when one took the other's over. An
/// upload of a new value into it through one of them overwrites what the device
/// holds for the other, so the other's host array — which lags the launch — has
/// nothing current to be read back from: the upload fences only the binding it
/// assigns, never its sharer.
#[test]
fn an_upload_into_a_shared_device_buffer_does_not_fence_the_other_binding() {
    let overwritten = two_gpu_arrays_body(
        7,
        7,
        vec![
            block(Vec::new(), launch_over_binding(7, 1)),
            block(
                Vec::new(),
                runtime_call(
                    "miri_gpu_upload",
                    vec![handle_argument(7), Operand::Copy(place(4))],
                    3,
                    2,
                ),
            ),
            block(vec![reassign_copy(1, 4), assign_copy(5, 2)], ret()),
        ],
    );
    assert_one_unfenced_read_of(&overwritten, 2);
}

/// A readback copies the device buffer into the one binding it names. A second
/// binding sharing the handle keeps its own lagging host array, so its read is
/// still unfenced.
#[test]
fn a_readback_into_one_binding_does_not_fence_another_sharing_its_handle() {
    let one_read_back = two_gpu_arrays_body(
        7,
        7,
        vec![
            block(Vec::new(), launch_over_binding(7, 1)),
            block(
                Vec::new(),
                runtime_call(
                    "miri_gpu_readback",
                    vec![handle_argument(7), Operand::Copy(place(1))],
                    3,
                    2,
                ),
            ),
            block(vec![assign_copy(4, 1), assign_copy(5, 2)], ret()),
        ],
    );
    assert_one_unfenced_read_of(&one_read_back, 2);
}

/// `gpu var b = a` hands `a`'s device buffer to `b`'s handle. The move itself
/// reads nothing back — `a`'s handle is left with no buffer — but `b`'s host
/// array lags whatever the device did to the buffer it now owns.
fn transferred_body(after: Vec<Statement>) -> Body {
    two_gpu_arrays_body(
        7,
        8,
        vec![
            block(Vec::new(), launch_over_binding(7, 1)),
            block(
                Vec::new(),
                runtime_call(
                    "miri_gpu_transfer",
                    vec![handle_argument(7), handle_argument(8)],
                    3,
                    2,
                ),
            ),
            block(after, ret()),
        ],
    )
}

#[test]
fn a_transfer_leaves_the_target_lagging_the_buffer_it_took_over() {
    let transferred = transferred_body(vec![assign_copy(2, 1), assign_copy(5, 2)]);
    assert_one_unfenced_read_of(&transferred, 2);
}

/// `swap(out a, out b)` exchanges the two handles' buffers, so each host array
/// lags what the other binding's launches wrote.
fn exchanged_body(after: Vec<Statement>) -> Body {
    two_gpu_arrays_body(
        7,
        8,
        vec![
            block(Vec::new(), launch_over_binding(7, 1)),
            block(
                Vec::new(),
                runtime_call(
                    "miri_gpu_exchange",
                    vec![handle_argument(7), handle_argument(8)],
                    3,
                    2,
                ),
            ),
            block(after, ret()),
        ],
    )
}

#[test]
fn an_exchange_leaves_both_bindings_lagging() {
    let first = exchanged_body(vec![assign_copy(4, 1)]);
    assert_one_unfenced_read_of(&first, 1);
    let second = exchanged_body(vec![assign_copy(5, 2)]);
    assert_one_unfenced_read_of(&second, 2);
}

#[test]
fn the_readback_pass_fences_both_bindings_of_an_exchange() {
    let mut exchanged = exchanged_body(vec![assign_copy(4, 1), assign_copy(5, 2)]);

    miri::mir::residency::insert_readbacks(&mut exchanged);

    assert_fenced(&exchanged, "the pass's output");
    assert_eq!(readback_calls(&exchanged), 2, "{exchanged}");
}

#[test]
fn the_readback_pass_fences_a_binding_that_took_a_buffer_over() {
    let mut transferred = transferred_body(vec![assign_copy(2, 1), assign_copy(5, 2)]);

    miri::mir::residency::insert_readbacks(&mut transferred);

    assert_fenced(&transferred, "the pass's output");
    assert_eq!(readback_calls(&transferred), 1, "{transferred}");
}

/// Each binding sharing a handle reads its own host array back.
#[test]
fn the_readback_pass_reads_back_each_binding_sharing_a_handle() {
    let mut shared = two_gpu_arrays_body(
        7,
        7,
        vec![
            block(Vec::new(), launch_over_binding(7, 1)),
            block(vec![assign_copy(4, 1), assign_copy(5, 2)], ret()),
        ],
    );

    miri::mir::residency::insert_readbacks(&mut shared);

    assert_fenced(&shared, "the pass's output");
    assert_eq!(readback_calls(&shared), 2, "{shared}");
}

/// A body whose one call goes through `func`, into the unmanaged local 2.
fn body_calling(func: Operand) -> Body {
    temp_body(vec![
        block(
            Vec::new(),
            terminator(TerminatorKind::Call {
                func,
                args: Vec::new(),
                arg_modes: Vec::new(),
                arg_handles: Vec::new(),
                flags: miri::mir::CallFlags::default(),
                destination: place(2),
                target: Some(BasicBlock(1)),
            }),
        ),
        block(Vec::new(), ret()),
    ])
}

/// A body whose one launch names its kernel by `kernel`.
fn body_launching(kernel: Operand) -> Body {
    let mut launch = launch_over_binding(1, 1);
    if let TerminatorKind::GpuLaunch { kernel: slot, .. } = &mut launch.kind {
        *slot = kernel;
    }
    body_of(
        &[void_ty(), string_ty(), void_ty(), void_ty()],
        0,
        vec![block(Vec::new(), launch), block(Vec::new(), ret())],
    )
}

/// A call whose callee is spelled as a name rather than the function's symbol
/// names no function: lowering produced something no later pass can resolve.
#[test]
fn a_call_through_a_constant_callee_is_refused() {
    let body = body_calling(constant(
        void_ty(),
        Literal::Identifier("miri.foo".to_string()),
    ));
    let violations = verify_callees(&body);
    assert_eq!(violations.len(), 1, "got: {}", messages(&violations));
    assert_eq!(violations[0].local, Local(2));
    assert!(
        violations[0]
            .message
            .starts_with("a call's callee is the constant"),
        "got: {}",
        messages(&violations)
    );
    assert_eq!(
        verify_body(&body, &OwnershipFacts::default()).len(),
        1,
        "verify_body reports the refusal and nothing else"
    );
}

/// A callee naming its function's symbol, or a place holding the closure the
/// call goes through, is what lowering produces and is accepted.
#[test]
fn a_call_through_a_function_or_a_place_is_accepted() {
    for func in [
        callee(void_ty()),
        Operand::Copy(place(1)),
        Operand::Move(place(1)),
    ] {
        let violations = verify_callees(&body_calling(func.clone()));
        assert!(
            violations.is_empty(),
            "{func} must be accepted, got: {}",
            messages(&violations)
        );
    }
}

/// A launch whose kernel is not the kernel's symbol — a constant naming it, or
/// a place — names no kernel to launch.
#[test]
fn a_launch_naming_its_kernel_by_anything_but_its_symbol_is_refused() {
    for kernel in [
        constant(void_ty(), Literal::Identifier("kernel_0".to_string())),
        Operand::Copy(place(1)),
    ] {
        let violations = verify_callees(&body_launching(kernel.clone()));
        assert_eq!(violations.len(), 1, "{kernel}: {}", messages(&violations));
        assert_eq!(violations[0].local, Local(3));
        assert!(
            violations[0].message.starts_with("a launch's kernel is"),
            "got: {}",
            messages(&violations)
        );
    }
}

/// A launch naming its kernel by the kernel's symbol is accepted.
#[test]
fn a_launch_naming_its_kernel_by_its_symbol_is_accepted() {
    let body = body_launching(Operand::function(
        Symbol::gpu_kernel(GpuKernelKind::Forall, 0),
        span(),
    ));
    let violations = verify_callees(&body);
    assert!(violations.is_empty(), "got: {}", messages(&violations));
}

/// `fn callee(text String)` taking its parameter over: locals 0 the return slot,
/// 1 the owned parameter, 2 the local it is moved into. Its ownership is
/// [`owned_param`].
fn owned_param_body(statements: Vec<Statement>) -> Body {
    body_of(
        &[void_ty(), string_ty(), string_ty()],
        1,
        vec![block(statements, ret())],
    )
}

/// The ownership of a body taking its one parameter over.
fn owned_param() -> OwnershipFacts {
    OwnershipFacts {
        owned_params: vec![true],
        ..OwnershipFacts::default()
    }
}

/// The facts of `program`, with every body lowered under the callee's symbol
/// taking its one parameter over.
fn owned_callee_facts(program: &[(Symbol, Body)]) -> ProgramFacts {
    let mut facts = ProgramFacts::of(program);
    for ((symbol, _), facts) in program.iter().zip(facts.iter_mut()) {
        if *symbol == callee_symbol() {
            *facts.ownership_mut() = owned_param();
        }
    }
    facts
}

fn move_into(dest: usize, source: usize) -> Statement {
    stmt(StatementKind::Assign(
        place(dest),
        Rvalue::Use(Operand::Move(place(source))),
    ))
}

#[test]
fn owned_param_never_released_leaks_at_the_return() {
    let violations = verify_body(&owned_param_body(Vec::new()), &owned_param());
    assert_eq!(violations.len(), 1, "got: {}", messages(&violations));
    assert_eq!(violations[0].local, Local(1));
    assert!(
        violations[0].message.contains("still owns 1 reference"),
        "got: {}",
        violations[0].message
    );
}

#[test]
fn owned_param_moved_into_a_released_local_is_clean() {
    assert_clean_with(
        &owned_param_body(vec![
            storage_live(2),
            move_into(2, 1),
            decref(2),
            storage_dead(2),
            storage_dead(1),
        ]),
        &owned_param(),
        "an owned parameter released through the local it moved into",
    );
}

#[test]
fn releasing_an_owned_param_directly_is_not_flagged_as_a_caller_release() {
    assert_clean_with(
        &owned_param_body(vec![decref(1), storage_dead(1)]),
        &owned_param(),
        "an owned parameter released in place",
    );
}

/// A caller handing its temp `_1` to `callee` in the mode `mode`, then letting
/// the temp die without releasing it.
fn caller_passing_temp(mode: ArgMode) -> Body {
    temp_body(vec![
        block(
            vec![storage_live(1), assign_fresh(1)],
            terminator(TerminatorKind::Call {
                func: callee(void_ty()),
                args: vec![Operand::Copy(place(1))],
                arg_modes: vec![mode],
                arg_handles: Vec::new(),
                flags: miri::mir::CallFlags::default(),
                destination: place(2),
                target: Some(BasicBlock(1)),
            }),
        ),
        block(vec![storage_dead(1)], ret()),
    ])
}

#[test]
fn an_owned_argument_is_consumed_by_the_call() {
    assert_clean(
        &caller_passing_temp(ArgMode::Owned),
        "a temp handed over at a call",
    );
    let lent = verify_body(
        &caller_passing_temp(ArgMode::Borrowed),
        &OwnershipFacts::default(),
    );
    assert_eq!(
        lent.len(),
        1,
        "a lent temp the caller never releases leaks: {}",
        messages(&lent)
    );
}

fn callee_symbol() -> Symbol {
    Symbol::declared_function(&ModuleId::Program, "callee")
}

#[test]
fn a_call_whose_mode_disagrees_with_its_callee_is_reported() {
    let program = |mode: ArgMode| {
        vec![
            (callee_symbol(), owned_param_body(Vec::new())),
            (Symbol::entry(), caller_passing_temp(mode)),
        ]
    };
    let agreeing = program(ArgMode::Owned);
    assert!(
        verify_owned_argument_modes(&agreeing, &owned_callee_facts(&agreeing)).is_empty(),
        "a call passing owned what its callee takes over agrees with it"
    );
    let lending = program(ArgMode::Borrowed);
    let missed = verify_owned_argument_modes(&lending, &owned_callee_facts(&lending));
    assert_eq!(missed.len(), 1, "a call lending what its callee releases");
    assert_eq!(missed[0].0, Symbol::entry());

    let borrowing_callee = program(ArgMode::Owned);
    let borrowing_facts = ProgramFacts::of(&borrowing_callee);
    assert_eq!(
        verify_owned_argument_modes(&borrowing_callee, &borrowing_facts).len(),
        1,
        "a call handing over what its callee only borrows"
    );
}

/// A program whose entry point pushes its string temp `_1` onto a list,
/// passing the list and the element in `modes`.
fn list_push_program(modes: Vec<ArgMode>) -> Vec<(Symbol, Body)> {
    let mut push = runtime_call(
        "miri_rt_list_push",
        vec![
            constant(void_ty(), Literal::Identifier("list".to_string())),
            Operand::Copy(place(1)),
        ],
        2,
        1,
    );
    if let TerminatorKind::Call { arg_modes, .. } = &mut push.kind {
        *arg_modes = modes;
    }
    let caller = temp_body(vec![
        block(vec![storage_live(1), assign_fresh(1)], push),
        block(vec![storage_dead(1)], ret()),
    ]);
    vec![(Symbol::entry(), caller)]
}

fn argument_mode_findings(program: &[(Symbol, Body)]) -> Vec<(Symbol, VerificationViolation)> {
    verify_owned_argument_modes(program, &ProgramFacts::of(program))
}

#[test]
fn an_element_a_container_stores_is_passed_donated() {
    let donated = list_push_program(vec![ArgMode::Borrowed, ArgMode::Donated]);
    assert!(
        argument_mode_findings(&donated).is_empty(),
        "the stored element is donated and the list lent: {:?}",
        argument_mode_findings(&donated)
    );
    let lent = argument_mode_findings(&list_push_program(Vec::new()));
    assert_eq!(lent.len(), 1, "an element the list keeps, passed lent");
    assert!(
        lent[0].1.message.contains("miri_rt_list_push"),
        "the finding names the entry point: {}",
        lent[0].1.message
    );
    let receiver = list_push_program(vec![ArgMode::Donated, ArgMode::Donated]);
    assert_eq!(
        argument_mode_findings(&receiver).len(),
        1,
        "a list the call writes in place but does not keep, passed donated"
    );
}

#[test]
fn a_donation_to_a_function_of_the_program_is_reported() {
    let program = vec![
        (callee_symbol(), owned_param_body(Vec::new())),
        (Symbol::entry(), caller_passing_temp(ArgMode::Donated)),
    ];
    assert_eq!(
        argument_mode_findings(&program).len(),
        1,
        "only a runtime container keeps a donated reference"
    );
}

/// A callee taking its parameter over, called owned by the entry point.
fn owned_call_program() -> Vec<(Symbol, Body)> {
    vec![
        (callee_symbol(), owned_param_body(Vec::new())),
        (Symbol::entry(), caller_passing_temp(ArgMode::Owned)),
    ]
}

#[test]
fn a_function_taking_a_parameter_over_named_as_a_value_is_reported() {
    let mut program = owned_call_program();
    let (_, caller) = &mut program[1];
    caller.basic_blocks[0]
        .statements
        .push(stmt(StatementKind::Assign(
            place(2),
            Rvalue::Use(Operand::function(callee_symbol(), span())),
        )));
    let found = verify_owned_argument_modes(&program, &owned_callee_facts(&program));
    assert_eq!(
        found.len(),
        1,
        "a call through the value lends the argument"
    );
    assert_eq!(found[0].0, Symbol::entry());
    let message = &found[0].1.message;
    assert!(
        message.contains("which takes a parameter over, as a value"),
        "the finding names the value: {message}"
    );
}

#[test]
fn a_function_taking_a_parameter_over_called_from_a_gpu_body_is_reported() {
    let mut program = owned_call_program();
    program[1].1.execution_model = ExecutionModel::GpuDevice;
    let found = verify_owned_argument_modes(&program, &owned_callee_facts(&program));
    assert_eq!(found.len(), 1, "a GPU body funds no reference");
    assert_eq!(found[0].0, Symbol::entry());
}

#[test]
fn a_function_taking_a_parameter_over_lowered_twice_is_reported() {
    let mut program = owned_call_program();
    program.push((callee_symbol(), owned_param_body(Vec::new())));
    let found = verify_owned_argument_modes(&program, &owned_callee_facts(&program));
    assert_eq!(found.len(), 1, "two bodies under one symbol");
    assert_eq!(found[0].0, callee_symbol());
}

/// A program whose entry point appends a constant to its string `_1`, handing
/// `_1` to the append by `move` in `modes`, into `_2`, which it then releases.
fn string_append_program(modes: Vec<ArgMode>) -> Vec<(Symbol, Body)> {
    let mut append = runtime_call(
        "miri_rt_string_append",
        vec![Operand::Move(place(1)), fresh_string_operand()],
        2,
        1,
    );
    if let TerminatorKind::Call { arg_modes, .. } = &mut append.kind {
        *arg_modes = modes;
    }
    let caller = body_of(
        &[void_ty(), string_ty(), string_ty()],
        0,
        vec![
            block(vec![storage_live(1), assign_fresh(1)], append),
            block(vec![decref(2), storage_dead(2), storage_dead(1)], ret()),
        ],
    );
    vec![(Symbol::entry(), caller)]
}

fn fresh_string_operand() -> Operand {
    constant(string_ty(), Literal::String("x".to_string()))
}

#[test]
fn an_append_receiver_is_handed_over_and_its_count_balances() {
    let owned = string_append_program(vec![ArgMode::Owned, ArgMode::Borrowed]);
    assert!(
        argument_mode_findings(&owned).is_empty(),
        "the receiver the append takes over is handed over: {:?}",
        argument_mode_findings(&owned)
    );
    let violations = verify_body(&owned[0].1, &OwnershipFacts::default());
    assert!(
        violations.is_empty(),
        "the receiver is released once, by the call: {violations:?}"
    );
    let lent = argument_mode_findings(&string_append_program(Vec::new()));
    assert_eq!(
        lent.len(),
        1,
        "a receiver the append takes over, passed lent"
    );
}

/// A callee whose signature keeps its one parameter, as a function owning a
/// resource it keeps is lowered, called by the entry point in `mode`. Its
/// facts are the fresh facts of the program: the signature alone makes the
/// parameter taken over.
fn kept_param_program(mode: ArgMode) -> Vec<(Symbol, Body)> {
    let mut callee = owned_param_body(Vec::new());
    callee.signature.kept_params = vec![true];
    vec![
        (callee_symbol(), callee),
        (Symbol::entry(), caller_passing_temp(mode)),
    ]
}

#[test]
fn a_parameter_the_signature_keeps_is_taken_over_without_the_optimisation() {
    let program = kept_param_program(ArgMode::Owned);
    let facts = ProgramFacts::of(&program);
    assert!(facts
        .iter()
        .next()
        .is_some_and(|callee| callee.ownership().is_owned_param(Local(1))));
    assert!(
        verify_owned_argument_modes(&program, &facts).is_empty(),
        "a call handing over what the callee keeps agrees with it"
    );
}

#[test]
fn a_call_lending_a_parameter_the_callee_keeps_is_reported() {
    let program = kept_param_program(ArgMode::Borrowed);
    let found = verify_owned_argument_modes(&program, &ProgramFacts::of(&program));
    assert_eq!(found.len(), 1, "a call lending what its callee keeps");
    assert_eq!(found[0].0, Symbol::entry());
}

#[test]
fn a_function_keeping_a_parameter_named_as_a_value_is_reported() {
    let mut program = kept_param_program(ArgMode::Owned);
    program[1].1.basic_blocks[0]
        .statements
        .push(stmt(StatementKind::Assign(
            place(2),
            Rvalue::Use(Operand::function(callee_symbol(), span())),
        )));
    let found = verify_owned_argument_modes(&program, &ProgramFacts::of(&program));
    assert_eq!(
        found.len(),
        1,
        "a call through the value lends the argument"
    );
    assert_eq!(found[0].0, Symbol::entry());
    let message = &found[0].1.message;
    assert!(
        message.contains("which takes a parameter over, as a value"),
        "the finding names the value: {message}"
    );
}

/// A closure built over a function taking a parameter over reaches it
/// through no call naming it, so the closure's calls lend what it releases.
#[test]
fn a_function_keeping_a_parameter_a_closure_is_built_over_is_reported() {
    let mut program = kept_param_program(ArgMode::Owned);
    program[1].1.basic_blocks[0]
        .statements
        .push(stmt(StatementKind::Assign(
            place(2),
            Rvalue::Aggregate(
                AggregateKind::Closure(callee_symbol(), void_ty()),
                Vec::new(),
            ),
        )));
    let found = verify_owned_argument_modes(&program, &ProgramFacts::of(&program));
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0]
            .1
            .message
            .contains("which takes a parameter over, as a value"),
        "{}",
        found[0].1.message
    );
}

/// A closure body owning its parameters is reached through its value, so
/// building the closure is no mention of it.
#[test]
fn a_closure_body_keeping_a_parameter_built_into_a_closure_is_not_reported() {
    let mut program = kept_param_program(ArgMode::Owned);
    program[0].1.captures.closure = Some(callee_symbol());
    program[1].1.basic_blocks[0]
        .statements
        .push(stmt(StatementKind::Assign(
            place(2),
            Rvalue::Aggregate(
                AggregateKind::Closure(callee_symbol(), void_ty()),
                Vec::new(),
            ),
        )));
    let found = verify_owned_argument_modes(&program, &ProgramFacts::of(&program));
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn a_function_keeping_a_parameter_called_through_a_runtime_thunk_is_reported() {
    let program = kept_param_program(ArgMode::Owned);
    let facts = ProgramFacts::of(&program);
    let called_directly = verify_owners_are_called_directly(&program, &facts, &HashSet::new());
    assert!(called_directly.is_empty(), "every call to it is a MIR call");
    let thunk = HashSet::from([callee_symbol()]);
    let found = verify_owners_are_called_directly(&program, &facts, &thunk);
    assert_eq!(found.len(), 1, "a runtime thunk lends every argument");
    assert_eq!(found[0].0, callee_symbol());
    let message = &found[0].1.message;
    assert!(
        message.contains("is called through a runtime thunk"),
        "the finding names the thunk: {message}"
    );
}

#[test]
fn a_keeper_reached_only_by_direct_calls_passes_the_reach_check() {
    let program = kept_param_program(ArgMode::Owned);
    assert_eq!(
        refuse_indirectly_reached_keepers(&program, &HashSet::new()),
        Ok(())
    );
}

/// The reach check runs on every build: a keeper named as a value is a fault
/// of the compiler, whatever let it through.
#[test]
fn a_keeper_named_as_a_value_fails_the_reach_check() {
    let mut program = kept_param_program(ArgMode::Owned);
    program[1].1.basic_blocks[0]
        .statements
        .push(stmt(StatementKind::Assign(
            place(2),
            Rvalue::Use(Operand::function(callee_symbol(), span())),
        )));
    let refused = refuse_indirectly_reached_keepers(&program, &HashSet::new());
    assert!(
        refused
            .as_ref()
            .is_err_and(|reason| reason.contains("keeps a parameter")),
        "{refused:?}"
    );
}

/// The reach check refuses on every build, verifier or not, a direct call
/// lending an argument its callee keeps: the callee would release a
/// reference the caller still holds.
#[test]
fn a_direct_call_lending_a_kept_argument_fails_the_reach_check() {
    let program = kept_param_program(ArgMode::Borrowed);
    let refused = refuse_indirectly_reached_keepers(&program, &HashSet::new());
    assert!(
        refused
            .as_ref()
            .is_err_and(|reason| reason.contains("lends argument 0")
                && reason.contains(&callee_symbol().link_name())),
        "{refused:?}"
    );
}

/// A closure built over a keeper reaches it through no call naming it, so
/// the closure lends what the keeper releases.
#[test]
fn a_keeper_a_closure_is_built_over_fails_the_reach_check() {
    let mut program = kept_param_program(ArgMode::Owned);
    program[1].1.basic_blocks[0]
        .statements
        .push(stmt(StatementKind::Assign(
            place(2),
            Rvalue::Aggregate(
                AggregateKind::Closure(callee_symbol(), void_ty()),
                Vec::new(),
            ),
        )));
    let refused = refuse_indirectly_reached_keepers(&program, &HashSet::new());
    assert!(
        refused
            .as_ref()
            .is_err_and(|reason| reason.contains("keeps a parameter")),
        "{refused:?}"
    );
}

/// A closure body owns its function type's convention and is reached by
/// the calls made through its value, which the value-call check holds it
/// to, so building the closure is no refused reach.
#[test]
fn a_closure_body_keeping_a_parameter_passes_the_reach_check() {
    let mut program = kept_param_program(ArgMode::Owned);
    program[0].1.captures.closure = Some(callee_symbol());
    program[1].1.basic_blocks[0]
        .statements
        .push(stmt(StatementKind::Assign(
            place(2),
            Rvalue::Aggregate(
                AggregateKind::Closure(callee_symbol(), void_ty()),
                Vec::new(),
            ),
        )));
    assert_eq!(
        refuse_indirectly_reached_keepers(&program, &HashSet::new()),
        Ok(())
    );
}

#[test]
fn a_keeper_filling_a_vtable_slot_fails_the_reach_check() {
    let program = kept_param_program(ArgMode::Owned);
    let slot = HashSet::from([callee_symbol()]);
    assert!(refuse_indirectly_reached_keepers(&program, &slot).is_err());
}

/// The post-pass body of `cond` from the keeper fixture, with its ownership,
/// and the local its kept handle moves into.
fn kept_handle_body() -> (Body, OwnershipFacts, Local) {
    use resource_transfers::{owned_local, Compiled, KEEPER};
    let (body, ownership) = Compiled::of(KEEPER).body("cond");
    let h = owned_local(&body, "h");
    (body, ownership, h)
}

#[test]
fn a_kept_parameter_is_released_exactly_once_on_every_path() {
    let (body, ownership, _) = kept_handle_body();
    assert_clean_with(&body, &ownership, "a kept handle released behind its flag");
}

#[test]
fn a_kept_parameter_whose_scope_end_release_is_deleted_leaks() {
    let (mut body, ownership, h) = kept_handle_body();
    for block in &mut body.basic_blocks {
        block
            .statements
            .retain(|statement| statement.kind != StatementKind::DecRef(Place::new(h)));
    }
    let found = verify_body(&body, &ownership);
    assert!(
        found
            .iter()
            .any(|violation| violation.local == h && violation.message.contains("leaks")),
        "the path keeping no handle leaks it: {}\n{body}",
        messages(&found)
    );
}

#[test]
fn a_kept_parameter_whose_flag_guard_is_deleted_is_released_twice() {
    let (mut body, ownership, h) = kept_handle_body();
    let flag = (body.local_decls.iter().enumerate())
        .find(|(_, decl)| decl.drop_flag_of() == Some(h))
        .map(|(index, _)| Local(index))
        .expect("the kept handle has a drop flag");
    for block in &mut body.basic_blocks {
        let Some(terminator) = block.terminator.as_mut() else {
            continue;
        };
        if let TerminatorKind::SwitchInt {
            discr, otherwise, ..
        } = &terminator.kind
        {
            if discr.place() == Some(&Place::new(flag)) {
                terminator.kind = TerminatorKind::Goto { target: *otherwise };
            }
        }
    }
    let found = verify_body(&body, &ownership);
    assert!(
        found
            .iter()
            .any(|violation| violation.local == h && violation.message.contains("double-release")),
        "the path that handed the handle on releases it again: {}\n{body}",
        messages(&found)
    );
}

/// The program `main` and `Keeper.put_on` of the receiver keeper fixture
/// make, each under the symbol a call names it by, with the call in `main`
/// handing `put_on` its receiver.
fn receiver_keeper_program() -> Vec<(Symbol, Body)> {
    use resource_transfers::{Compiled, RECEIVER_KEEPER};
    let compiled = Compiled::of(RECEIVER_KEEPER);
    let (main, _) = compiled.body("main");
    let (put_on, _) = compiled.body("put_on");
    let symbol = (main.basic_blocks.iter())
        .filter_map(|block| block.terminator.as_ref())
        .find_map(|terminator| match &terminator.kind {
            TerminatorKind::Call { func, .. } => func
                .called_symbol()
                .filter(|symbol| symbol.link_name().ends_with(".put_on"))
                .cloned(),
            _ => None,
        })
        .expect("`main` calls `put_on`");
    vec![(symbol, put_on), (Symbol::entry(), main)]
}

/// The findings of the owned-argument rule on `program` naming `put_on`.
fn put_on_mode_violations(program: &[(Symbol, Body)]) -> Vec<String> {
    verify_owned_argument_modes(program, &ProgramFacts::of(program))
        .into_iter()
        .map(|(_, violation)| violation.message)
        .filter(|message| message.contains(".put_on"))
        .collect()
}

#[test]
fn a_call_handing_over_the_receiver_its_method_keeps_agrees_with_it() {
    let program = receiver_keeper_program();
    assert_eq!(program[0].1.signature.kept_params, vec![true, false]);
    assert!(
        put_on_mode_violations(&program).is_empty(),
        "{:?}",
        put_on_mode_violations(&program)
    );
}

#[test]
fn a_call_lending_the_receiver_its_method_keeps_is_reported() {
    let mut program = receiver_keeper_program();
    pass_put_on_argument(&mut program, 0, ArgMode::Borrowed);
    let found = put_on_mode_violations(&program);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].contains("lends argument 0, but the callee takes it over"),
        "the finding names the receiver and the rule: {}",
        found[0]
    );
    assert!(
        found[0].contains("Keeper.put_on"),
        "the finding names the callee: {}",
        found[0]
    );
}

/// Sets the mode `main` passes argument `position` of `put_on` in.
fn pass_put_on_argument(program: &mut [(Symbol, Body)], position: usize, mode: ArgMode) {
    for block in &mut program[1].1.basic_blocks {
        let Some(TerminatorKind::Call {
            func, arg_modes, ..
        }) = block
            .terminator
            .as_mut()
            .map(|terminator| &mut terminator.kind)
        else {
            continue;
        };
        if func
            .called_symbol()
            .is_some_and(|symbol| symbol.link_name().ends_with(".put_on"))
        {
            arg_modes[position] = mode;
        }
    }
}

/// The reverse mutation: a call handing over an argument the method does not
/// keep promises the method a reference it never releases.
#[test]
fn a_call_handing_over_an_argument_its_method_does_not_keep_is_reported() {
    let mut program = receiver_keeper_program();
    pass_put_on_argument(&mut program, 1, ArgMode::Owned);
    let found = put_on_mode_violations(&program);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].contains("hands over argument 1, but the callee only borrows it"),
        "the finding names the argument and the rule: {}",
        found[0]
    );
    assert!(found[0].contains("Keeper.put_on"), "{}", found[0]);
}

/// The callee-side mutation: a method whose signature no longer keeps its
/// receiver, called by a caller that still hands it over.
#[test]
fn a_receiver_handed_to_a_method_that_no_longer_keeps_it_is_reported() {
    let mut program = receiver_keeper_program();
    program[0].1.signature.kept_params = vec![false, false];
    let found = put_on_mode_violations(&program);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].contains("hands over argument 0, but the callee only borrows it"),
        "the finding names the receiver and the rule: {}",
        found[0]
    );
    assert!(found[0].contains("Keeper.put_on"), "{}", found[0]);
}
