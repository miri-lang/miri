// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Tests for the check on locals a body records as borrowing from a place it
//! owns or is lent. Each body reads a string out of a list — one the body
//! owns, or a parameter — into `_3` and records `_3` as borrowing it; a body
//! where nothing touches the list while `_3` holds the string passes, and
//! each body that changes the list, or asks whether `_3` is shared, inside
//! that range is refused. A parameter's list may be reached by other code, so
//! a borrow of its element is refused across anything that may release a
//! value another name holds.

use super::{
    block, body_of, collection_ty, goto, messages, place, ret, runtime_call, stmt, string_ty,
    void_ty,
};
use miri::ast::literal::{IntegerLiteral, Literal};
use miri::ast::types::{Type, TypeKind};
use miri::mir::block::{BasicBlock, BasicBlockData};
use miri::mir::facts::OwnershipFacts;
use miri::mir::place::PlaceElem;
use miri::mir::rc::RcClassifier;
use miri::mir::symbol::Symbol;
use miri::mir::verify::{verify_body, verify_local_borrows, CreditedCalls};
use miri::mir::{
    ArgMode, Body, Local, Operand, Place, Rvalue, Statement, StatementKind, Terminator,
    TerminatorKind,
};
use miri::runtime_fns::rt;
use miri::type_checker::context::{ClassDefinition, TypeDefinition};
use miri::type_checker::value_class::CountedAggregates;
use miri::type_checker::ModuleId;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::{Deref, DerefMut};
use std::rc::Rc;

/// A body with the locals it records as borrowing.
struct Recorded {
    body: Body,
    ownership: OwnershipFacts,
}

impl Deref for Recorded {
    type Target = Body;

    fn deref(&self) -> &Body {
        &self.body
    }
}

impl DerefMut for Recorded {
    fn deref_mut(&mut self) -> &mut Body {
        &mut self.body
    }
}

/// What the verifiers credit a body with whose calls ending `blocks` are
/// harmless.
fn harmless_at(blocks: &HashSet<BasicBlock>) -> CreditedCalls {
    CreditedCalls {
        harmless: blocks.clone(),
        ..CreditedCalls::default()
    }
}

fn int_ty() -> Type {
    Type::new(TypeKind::Int, miri::error::syntax::Span::new(0, 0))
}

fn element() -> Place {
    Place {
        local: Local(1),
        projection: vec![PlaceElem::index(Local(2))],
    }
}

/// `_1`, the list, gets a value of its own, and `_2` the index.
fn list_and_index() -> Vec<Statement> {
    let zero = super::constant(int_ty(), Literal::Integer(IntegerLiteral::I64(0)));
    vec![
        super::storage_live(1),
        super::assign_fresh(1),
        stmt(StatementKind::Assign(place(2), Rvalue::Use(zero))),
        super::storage_live(3),
        stmt(StatementKind::Assign(
            place(3),
            Rvalue::Use(Operand::Copy(element())),
        )),
    ]
}

/// A read of the borrow: its length taken into `_2`. A borrow's range runs
/// to its last read, so each body reads `_3` before its storage ends.
fn read_of_borrow() -> Statement {
    stmt(StatementKind::Assign(place(2), Rvalue::Len(place(3))))
}

/// The last read of `_3` and the end of its storage, then the list's
/// release and end.
fn end_of_borrow_and_list() -> Vec<Statement> {
    vec![
        read_of_borrow(),
        super::storage_dead(3),
        super::decref(1),
        super::storage_dead(1),
    ]
}

/// Locals: 0 the return slot, 1 a list of strings the body owns, 2 the index,
/// 3 the string read out of the list, 4 a call's result. `_3` is recorded as
/// borrowing `_1[_2]`.
fn borrowing_body(blocks: Vec<BasicBlockData>) -> Recorded {
    let body = body_of(
        &[
            void_ty(),
            collection_ty("List", &[TypeKind::String]),
            int_ty(),
            string_ty(),
            collection_ty("List", &[TypeKind::String]),
        ],
        0,
        blocks,
    );
    Recorded {
        body,
        ownership: OwnershipFacts {
            borrowed_locals: HashMap::from([(Local(3), vec![Local(1)])]),
            ..OwnershipFacts::default()
        },
    }
}

fn single_block(middle: Vec<Statement>) -> Recorded {
    let mut statements = list_and_index();
    statements.extend(middle);
    statements.extend(end_of_borrow_and_list());
    borrowing_body(vec![block(statements, ret())])
}

fn assert_refused(body: &Recorded, what: &str) {
    let violations = verify_local_borrows(body, &body.ownership, None);
    assert!(
        violations
            .iter()
            .any(|violation| violation.local == Local(3)),
        "{what} must refuse the borrow, got: {}",
        messages(&violations)
    );
}

#[test]
fn a_borrow_whose_list_stays_holds_no_reference_and_is_no_leak() {
    let body = single_block(Vec::new());
    let violations = verify_body(&body, &body.ownership);
    assert!(violations.is_empty(), "got: {}", messages(&violations));
}

/// Without the record the same body leaks the string it read, so the check
/// that passes above is the one that decides.
#[test]
fn the_same_read_unrecorded_is_a_leak() {
    let mut body = single_block(Vec::new());
    body.ownership.borrowed_locals.clear();
    let violations = verify_body(&body, &body.ownership);
    assert!(
        violations
            .iter()
            .any(|violation| violation.local == Local(3)),
        "got: {}",
        messages(&violations)
    );
}

#[test]
fn a_borrow_whose_list_is_released_while_it_holds_is_refused() {
    let body = single_block(vec![super::decref(1)]);
    assert_refused(&body, "releasing the list inside the range");
    assert!(
        !verify_body(&body, &body.ownership).is_empty(),
        "verify_body reports the refused borrow"
    );
}

#[test]
fn a_borrow_whose_list_is_rebound_while_it_holds_is_refused() {
    let body = single_block(vec![stmt(StatementKind::Reassign(
        place(1),
        super::fresh_string(),
    ))]);
    assert_refused(&body, "rebinding the list inside the range");
}

/// The list goes to its copy-on-write entry point between the read and the
/// end of the borrow's storage, and the block after starts with `after`.
fn handed_to_copy_on_write(after: Vec<Statement>) -> Recorded {
    let mut statements = after;
    statements.extend(end_of_borrow_and_list());
    borrowing_body(vec![
        block(
            list_and_index(),
            runtime_call(rt::LIST_COW, vec![Operand::Move(place(1))], 4, 1),
        ),
        block(statements, ret()),
    ])
}

/// What came back holds the borrowed string, and nothing says how long.
#[test]
fn a_borrow_whose_list_is_moved_into_a_call_while_it_holds_is_refused() {
    let body = handed_to_copy_on_write(Vec::new());
    assert_refused(&body, "moving the list into a call inside the range");
}

/// The list, or a copy sharing its strings, is the owner's again at once, so
/// the borrowed one is held throughout.
#[test]
fn a_borrow_whose_list_is_made_its_owners_alone_holds() {
    let body = handed_to_copy_on_write(vec![stmt(StatementKind::Assign(
        place(1),
        Rvalue::Use(Operand::Move(place(4))),
    ))]);
    let violations = verify_local_borrows(&body, &body.ownership, None);
    assert!(violations.is_empty(), "{}", messages(&violations));
}

/// A borrowed list element asked whether it is shared would answer no and
/// be written in place, inside the list it was read from.
#[test]
fn a_borrow_asked_whether_it_is_shared_is_refused() {
    let body = borrowing_body(vec![
        block(
            list_and_index(),
            runtime_call(rt::RC_IS_SHARED, vec![Operand::Copy(place(3))], 0, 1),
        ),
        block(end_of_borrow_and_list(), ret()),
    ]);
    assert_refused(&body, "a uniqueness check on the borrow");
}

/// A borrow's range runs to its last read: a path from the definition that
/// never reads it again reaches the return with nothing to protect, while
/// a path reading it after its owner is released is refused.
#[test]
fn a_borrow_read_on_one_path_and_not_the_other_ends_at_its_last_read() {
    let body = borrowing_body(vec![
        block(list_and_index(), super::branch(1, 2)),
        block(end_of_borrow_and_list(), ret()),
        block(Vec::new(), goto(3)),
        block(Vec::new(), ret()),
    ]);
    assert_held(&body, "a path to the return that never reads the borrow");
    let released = borrowing_body(vec![
        block(list_and_index(), super::branch(1, 2)),
        block(end_of_borrow_and_list(), ret()),
        block(vec![super::decref(1), read_of_borrow()], goto(3)),
        block(Vec::new(), ret()),
    ]);
    assert_refused(&released, "a read of the borrow after its list is released");
}

/// A borrow defined again on each pass of a loop ends at its last read of
/// the pass: its list may be released and rebound before the next pass
/// reads the borrow afresh, but not before the borrow is read again.
#[test]
fn a_borrow_redefined_on_each_pass_of_a_loop_ends_at_the_last_read_of_the_pass() {
    let zero = super::constant(int_ty(), Literal::Integer(IntegerLiteral::I64(0)));
    let start = vec![
        super::storage_live(1),
        super::assign_fresh(1),
        stmt(StatementKind::Assign(place(2), Rvalue::Use(zero))),
        super::storage_live(3),
    ];
    let pass = |middle: Vec<Statement>| {
        let mut statements = vec![stmt(StatementKind::Assign(
            place(3),
            Rvalue::Use(Operand::Copy(element())),
        ))];
        statements.extend(middle);
        statements
    };
    let end = vec![
        super::storage_dead(3),
        super::decref(1),
        super::storage_dead(1),
    ];
    let body = borrowing_body(vec![
        block(start.clone(), goto(1)),
        block(
            pass(vec![
                read_of_borrow(),
                super::decref(1),
                super::assign_fresh(1),
            ]),
            super::branch(1, 2),
        ),
        block(end.clone(), ret()),
    ]);
    assert_held(&body, "a release after the last read of each pass");
    let released_first = borrowing_body(vec![
        block(start, goto(1)),
        block(
            pass(vec![
                super::decref(1),
                read_of_borrow(),
                super::assign_fresh(1),
            ]),
            super::branch(1, 2),
        ),
        block(end, ret()),
    ]);
    assert_refused(&released_first, "a release before a read of the pass");
}

/// Past its last read a borrow protects nothing: its list may be released
/// before its storage ends.
#[test]
fn a_borrow_whose_list_is_released_after_its_last_read_holds() {
    let mut statements = list_and_index();
    statements.extend([read_of_borrow(), super::decref(1), super::storage_dead(3)]);
    statements.push(super::storage_dead(1));
    let body = borrowing_body(vec![block(statements, ret())]);
    let violations = verify_local_borrows(&body, &body.ownership, None);
    assert!(
        !violations
            .iter()
            .any(|violation| violation.local == Local(3)),
        "the release follows the borrow's last read, got: {}",
        messages(&violations)
    );
}

/// The statements reading `_1[_2]` into `_3`, for a body whose list `_1`
/// is a parameter.
fn parameter_element() -> Vec<Statement> {
    let zero = super::constant(int_ty(), Literal::Integer(IntegerLiteral::I64(0)));
    vec![
        stmt(StatementKind::Assign(place(2), Rvalue::Use(zero))),
        super::storage_live(3),
        stmt(StatementKind::Assign(
            place(3),
            Rvalue::Use(Operand::Copy(element())),
        )),
    ]
}

/// A body whose list `_1` is a parameter it borrows, with `_3` recorded as
/// borrowing `_1[_2]`: block 0 reads the element and ends in `terminator`,
/// block 1 runs `middle` and ends the borrow.
fn parameter_borrowing_body(terminator: Terminator, middle: Vec<Statement>) -> Recorded {
    let mut end = middle;
    end.push(read_of_borrow());
    end.push(super::storage_dead(3));
    let mut body = borrowing_body(vec![
        block(parameter_element(), terminator),
        block(end, ret()),
    ]);
    body.arg_count = 1;
    body
}

/// A call to the function of the program `callee` with no arguments,
/// returning to block 1.
fn unrelated_call() -> Terminator {
    unrelated_call_returning_to(1)
}

/// A call to the function of the program `callee` with no arguments,
/// returning to block `target`.
fn unrelated_call_returning_to(target: usize) -> Terminator {
    let mut call = call(function_named("callee"), Vec::new());
    if let TerminatorKind::Call { target: next, .. } = &mut call.kind {
        *next = Some(BasicBlock(target));
    }
    call
}

/// The caller's reference keeps a parameter's list alive, and nothing runs
/// while `_3` holds its element, so the borrow holds.
#[test]
fn a_borrow_of_a_parameter_element_holds_while_nothing_runs() {
    let body = parameter_borrowing_body(goto(1), Vec::new());
    assert_held(&body, "an element of a parameter, nothing running");
}

/// Other code may reach the list a parameter holds, so a call not known to
/// release nothing another name holds ends the borrow: with no heap facts
/// every call to the program is such a call.
#[test]
fn a_borrow_of_a_parameter_element_across_a_call_with_no_heap_facts_is_refused() {
    let body = parameter_borrowing_body(unrelated_call(), Vec::new());
    assert_refused(&body, "a call with no heap facts");
}

/// A call the pass stamped quiet (`Body::quiet_calls`) is no credit to the
/// check: it reads only the harmless calls its own rule found, so a false
/// stamp — the defect it guards — still refuses the borrow.
#[test]
fn a_borrow_across_a_call_the_pass_falsely_stamped_quiet_is_refused() {
    let mut body = parameter_borrowing_body(unrelated_call(), Vec::new());
    crate::mir::analysis::heap_effects::stamp_quiet(&mut body, 0);
    assert_refused(&body, "a call only the pass found quiet");
}

/// The same call found harmless keeps the borrow; facts that do not name it
/// leave it harmful.
#[test]
fn a_borrow_of_a_parameter_element_holds_only_across_a_call_found_harmless() {
    let body = parameter_borrowing_body(unrelated_call(), Vec::new());
    let quiet = HashSet::from([BasicBlock(0)]);
    let violations = verify_local_borrows(&body, &body.ownership, Some(&harmless_at(&quiet)));
    assert!(violations.is_empty(), "got: {}", messages(&violations));
    let elsewhere = HashSet::from([BasicBlock(1)]);
    let violations = verify_local_borrows(&body, &body.ownership, Some(&harmless_at(&elsewhere)));
    assert!(
        violations
            .iter()
            .any(|violation| violation.local == Local(3)),
        "a call the facts do not name must refuse the borrow, got: {}",
        messages(&violations)
    );
}

/// A release that may run a drop hook can run code reaching the list, so it
/// ends a borrow of a parameter's element.
#[test]
fn a_borrow_of_a_parameter_element_across_a_hooked_release_is_refused() {
    let mut body = parameter_borrowing_body(goto(1), vec![super::decref(4)]);
    body.local_decls[4].ty = Type::new(
        TypeKind::Custom("Hooked".to_string(), None),
        miri::error::syntax::Span::new(0, 0),
    );
    assert_refused(&body, "a release whose type is not known to run no hook");
}

/// The end of a borrowed parameter's binding leaves the caller's reference
/// in place; the end of a local owner's storage releases what it holds.
#[test]
fn the_storage_end_of_a_parameter_owner_keeps_the_borrow_and_of_a_local_owner_refuses_it() {
    let body = parameter_borrowing_body(goto(1), vec![super::storage_dead(1)]);
    assert_held(&body, "the end of a parameter's binding");
    let local = single_block(vec![super::storage_dead(1)]);
    assert_refused(&local, "the end of a local owner's storage");
}

/// The record must name every owner the body shows: RC elision keeps the
/// retains of exactly the recorded owners.
#[test]
fn a_borrow_whose_owner_is_not_recorded_is_refused() {
    let mut body = single_block(Vec::new());
    body.ownership.borrowed_locals = HashMap::from([(Local(3), vec![Local(4)])]);
    assert_refused(&body, "a record missing the owner");
}

/// A callee writes a parameter in place when nothing else holds it, so
/// lending the list to a Miri function while the borrow holds may free the
/// borrowed string.
#[test]
fn a_borrow_whose_list_is_lent_to_a_function_while_it_holds_is_refused() {
    let body = borrowing_body(vec![
        block(list_and_index(), super::call_returning_void(1, 0, 1)),
        block(end_of_borrow_and_list(), ret()),
    ]);
    assert_refused(&body, "lending the list to a function inside the range");
}

/// A runtime entry point that only reads the list leaves the borrow valid.
#[test]
fn a_borrow_whose_list_is_lent_to_a_reader_holds() {
    let body = borrowing_body(vec![
        block(
            list_and_index(),
            runtime_call(rt::LIST_LEN, vec![Operand::Copy(place(1))], 0, 1),
        ),
        block(end_of_borrow_and_list(), ret()),
    ]);
    let violations = verify_local_borrows(&body, &body.ownership, None);
    assert!(violations.is_empty(), "got: {}", messages(&violations));
}

/// Locals as in [`borrowing_body`], but `_1` is a list of lists of integers
/// and `_3` the row read out of it — a value a callee writing its parameter
/// copies on entry. `_4` is a second list of integers.
fn row_borrowing_body(call: Terminator) -> Recorded {
    let row = collection_ty("List", &[TypeKind::Int]);
    let body = body_of(
        &[
            void_ty(),
            collection_ty("List", std::slice::from_ref(&row.kind)),
            int_ty(),
            row.clone(),
            row,
        ],
        0,
        vec![
            block(list_and_index(), call),
            block(end_of_borrow_and_list(), ret()),
        ],
    );
    Recorded {
        body,
        ownership: OwnershipFacts {
            borrowed_locals: HashMap::from([(Local(3), vec![Local(1)])]),
            ..OwnershipFacts::default()
        },
    }
}

/// A call to `callee` handing it `args`, each with its mode, returning to
/// block 1.
fn call(callee: Operand, args: Vec<(Operand, ArgMode)>) -> Terminator {
    let (args, arg_modes) = args.into_iter().unzip();
    Terminator {
        kind: TerminatorKind::Call {
            func: callee,
            args,
            arg_modes,
            arg_handles: Vec::new(),
            flags: miri::mir::CallFlags::default(),
            destination: place(0),
            target: Some(BasicBlock(1)),
        },
        span: miri::error::syntax::Span::new(0, 0),
    }
}

fn function_named(name: &str) -> Operand {
    Operand::function(
        Symbol::declared_function(&ModuleId::Program, name),
        miri::error::syntax::Span::new(0, 0),
    )
}

fn method_named(name: &str) -> Operand {
    let int = int_ty();
    Operand::function(
        Symbol::method("List", [&int], name, []),
        miri::error::syntax::Span::new(0, 0),
    )
}

fn lent(local: usize) -> (Operand, ArgMode) {
    (Operand::Copy(place(local)), ArgMode::Borrowed)
}

fn assert_held(body: &Recorded, what: &str) {
    let violations = verify_local_borrows(body, &body.ownership, None);
    assert!(violations.is_empty(), "{what}: {}", messages(&violations));
}

/// A function writing a list parameter writes a copy it binds on entry, which
/// takes a reference of its own, so a borrowed row lent to it stays valid.
#[test]
fn a_borrowed_row_lent_to_a_function_holds() {
    let body = row_borrowing_body(call(function_named("callee"), vec![lent(3)]));
    assert_held(&body, "lending the row to a function");
}

/// A method's receiver is not copied on entry: a write through it checks
/// that it arrived unique, which a borrowed row's count — its owner's —
/// would answer yes to.
#[test]
fn a_borrowed_row_handed_to_a_method_as_its_receiver_is_refused() {
    let body = row_borrowing_body(call(method_named("sort"), vec![lent(3)]));
    assert_refused(&body, "the row as a method's receiver");
}

/// A method the verifiers find harmless stores into nothing but its own
/// locals, so it never writes the receiver it is lent and a borrowed row's
/// count is never asked to answer for a write.
#[test]
fn a_borrowed_row_lent_as_the_receiver_of_a_harmless_method_holds() {
    let body = row_borrowing_body(call(method_named("is_empty"), vec![lent(3)]));
    let harmless = HashSet::from([BasicBlock(0)]);
    let violations = verify_local_borrows(&body, &body.ownership, Some(&harmless_at(&harmless)));
    assert!(violations.is_empty(), "got: {}", messages(&violations));
    let violations = verify_local_borrows(&body, &body.ownership, Some(&CreditedCalls::default()));
    assert!(
        violations
            .iter()
            .any(|violation| violation.local == Local(3)),
        "a method not found harmless may write its receiver: {}",
        messages(&violations)
    );
}

/// Past the receiver, a method's parameters are copied on entry like a
/// function's.
#[test]
fn a_borrowed_row_lent_to_a_method_past_its_receiver_holds() {
    let body = row_borrowing_body(call(method_named("append"), vec![lent(4), lent(3)]));
    assert_held(&body, "lending the row to a method past its receiver");
}

/// An owned argument and a closure's are refused: the callee takes over the
/// first, and what a closure binds on entry is not known at the call.
#[test]
fn a_borrowed_row_passed_owned_or_to_a_closure_is_refused() {
    let owned = row_borrowing_body(call(
        function_named("callee"),
        vec![(Operand::Copy(place(3)), ArgMode::Owned)],
    ));
    assert_refused(&owned, "the row passed owned");
    let closure = row_borrowing_body(call(Operand::Copy(place(4)), vec![lent(3)]));
    assert_refused(&closure, "the row lent to a closure");
}

/// The list lent as the receiver of `size`, a method of the program, while
/// `_3` borrows its element.
fn owner_lent_as_receiver() -> Recorded {
    borrowing_body(vec![
        block(list_and_index(), call(method_named("size"), vec![lent(1)])),
        block(end_of_borrow_and_list(), ret()),
    ])
}

/// A method the verifiers find harmless stores into nothing but its own
/// locals, so the list it is lent as its receiver stays as it was.
#[test]
fn a_borrow_whose_owner_is_lent_to_a_harmless_method_holds() {
    let body = owner_lent_as_receiver();
    let harmless = HashSet::from([BasicBlock(0)]);
    let violations = verify_local_borrows(&body, &body.ownership, Some(&harmless_at(&harmless)));
    assert!(violations.is_empty(), "got: {}", messages(&violations));
}

/// Any other method may write its receiver in place.
#[test]
fn a_borrow_whose_owner_is_lent_to_a_method_not_found_harmless_is_refused() {
    let body = owner_lent_as_receiver();
    assert_refused(
        &body,
        "the owner as the receiver of a method that may write it",
    );
    let violations = verify_local_borrows(&body, &body.ownership, Some(&CreditedCalls::default()));
    assert!(
        violations
            .iter()
            .any(|violation| violation.local == Local(3)),
        "got: {}",
        messages(&violations)
    );
}

/// The list lent whole to `count`, a function of the program, while `_3`
/// borrows its element.
fn owner_lent_to_function() -> Recorded {
    borrowing_body(vec![
        block(
            list_and_index(),
            call(function_named("count"), vec![lent(1)]),
        ),
        block(end_of_borrow_and_list(), ret()),
    ])
}

/// A function the verifiers find harmless stores into nothing but its own
/// locals, a copy it binds on entry of a parameter it writes among them, so
/// the list it is lent stays as it was.
#[test]
fn a_borrow_whose_owner_is_lent_to_a_harmless_function_holds() {
    let body = owner_lent_to_function();
    let harmless = HashSet::from([BasicBlock(0)]);
    let violations = verify_local_borrows(&body, &body.ownership, Some(&harmless_at(&harmless)));
    assert!(violations.is_empty(), "got: {}", messages(&violations));
}

/// A function not found harmless may reach the owner another way.
#[test]
fn a_borrow_whose_owner_is_lent_to_a_function_not_found_harmless_is_refused() {
    let body = owner_lent_to_function();
    let violations = verify_local_borrows(&body, &body.ownership, Some(&CreditedCalls::default()));
    assert!(
        violations
            .iter()
            .any(|violation| violation.local == Local(3)),
        "got: {}",
        messages(&violations)
    );
}

/// Locals as in [`row_borrowing_body`], but `_1` is a list of class
/// instances and `_3` the instance read out of it — a reference by design,
/// which a callee's writes reach through its own count. `_4` is a second list
/// of instances.
fn instance_borrowing_body(call: Terminator) -> Recorded {
    let instance = Type::new(
        TypeKind::Custom("Gauge".to_string(), None),
        miri::error::syntax::Span::new(0, 0),
    );
    let list = collection_ty("List", std::slice::from_ref(&instance.kind));
    let mut recorded = row_borrowing_body(call);
    recorded.body.local_decls[1].ty = list.clone();
    recorded.body.local_decls[3].ty = instance;
    recorded.body.local_decls[4].ty = list;
    recorded.body.rc_classifier = RcClassifier::new(
        Rc::new(HashMap::from([(
            "Gauge".to_string(),
            TypeDefinition::Class(gauge_class()),
        )])),
        CountedAggregates::SHIPPED,
    );
    recorded
}

fn gauge_class() -> ClassDefinition {
    ClassDefinition {
        name: "Gauge".to_string(),
        generics: None,
        base_class: None,
        base_class_args: None,
        traits: Vec::new(),
        trait_args: HashMap::new(),
        fields: Vec::new(),
        methods: BTreeMap::new(),
        module: "test".to_string(),
        is_abstract: false,
        runtime_settled_methods: BTreeSet::new(),
        has_equality: false,
    }
}

/// A borrowed instance handed over by copy is funded by a retain at the
/// call, so the borrow holds.
#[test]
fn a_borrowed_instance_handed_over_by_copy_holds() {
    let body = instance_borrowing_body(call(
        function_named("callee"),
        vec![(Operand::Copy(place(3)), ArgMode::Owned)],
    ));
    assert_held(&body, "the instance handed over by copy");
}

/// A move hands the callee the caller's own reference, which a borrowed
/// instance does not hold: the callee's release would free its owner's.
#[test]
fn a_borrowed_instance_handed_over_by_move_is_refused() {
    let body = instance_borrowing_body(call(
        function_named("callee"),
        vec![(Operand::Move(place(3)), ArgMode::Owned)],
    ));
    assert_refused(&body, "the instance handed over by move");
}

/// A string is not copied on entry by a callee writing it, so a borrowed
/// string lent to a function is refused.
#[test]
fn a_borrowed_string_lent_to_a_function_is_refused() {
    let body = borrowing_body(vec![
        block(
            list_and_index(),
            call(function_named("callee"), vec![lent(3)]),
        ),
        block(end_of_borrow_and_list(), ret()),
    ]);
    assert_refused(&body, "lending the string to a function");
}

/// Locals: 0 the return slot, 1 a map of lists of strings the body owns, 2
/// the key and index, 3 the string read out of the entry, 4 the entry the
/// map hands back as a borrow. Block 0 looks the entry up, block 1 reads
/// `_4[_2]` into `_3`, runs `middle` and ends in `terminator`, block 2 ends
/// the borrow and the map. `_3` is recorded as borrowing from `recorded`.
fn entry_borrowing_body(
    middle: Vec<Statement>,
    terminator: Terminator,
    recorded: Vec<Local>,
) -> Recorded {
    let list = collection_ty("List", &[TypeKind::String]);
    let zero = super::constant(int_ty(), Literal::Integer(IntegerLiteral::I64(0)));
    let lookup = vec![
        super::storage_live(1),
        super::assign_fresh(1),
        stmt(StatementKind::Assign(place(2), Rvalue::Use(zero))),
    ];
    let mut read = vec![
        super::storage_live(3),
        stmt(StatementKind::Assign(
            place(3),
            Rvalue::Use(Operand::Copy(Place {
                local: Local(4),
                projection: vec![PlaceElem::index(Local(2))],
            })),
        )),
    ];
    read.extend(middle);
    let body = body_of(
        &[
            void_ty(),
            collection_ty("Map", &[TypeKind::Int, list.kind.clone()]),
            int_ty(),
            string_ty(),
            list,
        ],
        0,
        vec![
            block(
                lookup,
                runtime_call(
                    rt::MAP_GET_CHECKED,
                    vec![Operand::Copy(place(1)), Operand::Copy(place(2))],
                    4,
                    1,
                ),
            ),
            block(read, terminator),
            block(end_of_borrow_and_list(), ret()),
        ],
    );
    Recorded {
        body,
        ownership: OwnershipFacts {
            borrowed_locals: HashMap::from([(Local(3), recorded)]),
            ..OwnershipFacts::default()
        },
    }
}

/// An entry a map hands back holds no reference of its own: the map does.
/// A borrow read out of it relies on the map, which must be recorded.
#[test]
fn a_borrow_out_of_a_map_entry_must_record_the_map() {
    let body = entry_borrowing_body(Vec::new(), goto(2), vec![Local(4)]);
    assert_refused(&body, "a record missing the map the entry is held by");
    let body = entry_borrowing_body(Vec::new(), goto(2), vec![Local(4), Local(1)]);
    assert_held(&body, "a borrow out of an entry while nothing runs");
}

/// A call handed the entry, whose list it may empty, ends a borrow read out
/// of it unless it is known quiet. One handed nothing cannot reach the map,
/// which the body alone holds.
#[test]
fn a_borrow_out_of_a_map_entry_holds_across_a_call_only_when_it_cannot_reach_the_entry() {
    let handed_nothing = entry_borrowing_body(
        Vec::new(),
        unrelated_call_returning_to(2),
        vec![Local(4), Local(1)],
    );
    assert_held(&handed_nothing, "a call handed nothing");
    let mut handing_the_entry = call(function_named("callee"), vec![lent(4)]);
    if let TerminatorKind::Call { target, .. } = &mut handing_the_entry.kind {
        *target = Some(BasicBlock(2));
    }
    let body = entry_borrowing_body(Vec::new(), handing_the_entry, vec![Local(4), Local(1)]);
    assert_refused(&body, "a call handed the entry, with no heap facts");
    let quiet = HashSet::from([BasicBlock(1)]);
    let violations = verify_local_borrows(&body, &body.ownership, Some(&harmless_at(&quiet)));
    assert!(violations.is_empty(), "got: {}", messages(&violations));
}

/// Rebinding the map releases the entry the borrow reads.
#[test]
fn a_borrow_out_of_a_map_entry_whose_map_is_rebound_is_refused() {
    let rebind = stmt(StatementKind::Reassign(place(1), super::fresh_string()));
    let body = entry_borrowing_body(vec![rebind], goto(2), vec![Local(4), Local(1)]);
    assert_refused(&body, "rebinding the map inside the range");
}

/// Locals: 0 the return slot, 1 a map of strings the body owns, 2 the key, 3
/// a binding the program wrote naming the whole entry (`let v = m[k]`), 4 the
/// entry the map hands back as a borrow. Block 0 looks the entry up, block 1
/// names it, runs `middle` and reads the binding, then ends it and the map.
/// `_3` is recorded as borrowing from `recorded`.
fn entry_binding_body(middle: Vec<Statement>, recorded: Vec<Local>) -> Recorded {
    let mut body = entry_borrowing_body(middle, goto(2), recorded);
    body.local_decls[1].ty = collection_ty("Map", &[TypeKind::Int, TypeKind::String]);
    body.local_decls[4].ty = string_ty();
    body.local_decls[3].is_user_variable = true;
    let statements = &mut body.basic_blocks[1].statements;
    statements[1] = stmt(StatementKind::Assign(
        place(3),
        Rvalue::Use(Operand::Copy(place(4))),
    ));
    statements.push(read_of_borrow());
    body
}

/// A binding naming an entry a map lends is a second name for it: the map
/// holds what both read, and must be recorded.
#[test]
fn a_program_binding_naming_a_map_entry_borrows_from_the_map() {
    let body = entry_binding_body(Vec::new(), vec![Local(4), Local(1)]);
    assert_held(&body, "a binding naming an entry while nothing runs");
    let body = entry_binding_body(Vec::new(), vec![Local(4)]);
    assert_refused(&body, "a record missing the map the entry is held by");
}

/// Rebinding the map releases the entry the binding names.
#[test]
fn a_program_binding_naming_an_entry_whose_map_is_rebound_is_refused() {
    let rebind = stmt(StatementKind::Reassign(place(1), super::fresh_string()));
    let body = entry_binding_body(vec![rebind], vec![Local(4), Local(1)]);
    assert_refused(&body, "rebinding the map inside the range");
}

/// A local that holds a lent entry on one definition and a value of its own
/// on another owns that value, so a binding naming it whole would hold a
/// value nothing else releases.
#[test]
fn a_program_binding_naming_a_local_that_is_not_only_a_lent_entry_is_refused() {
    let mut body = entry_binding_body(Vec::new(), vec![Local(4), Local(1)]);
    let own = stmt(StatementKind::Assign(place(4), super::fresh_string()));
    body.basic_blocks[0].statements.push(own);
    assert_refused(&body, "naming a local that also holds a value of its own");
}

/// A forged record of a borrow read out of a map: a map's entry is not part
/// of the map's own value, so the check's own reach refuses the borrow
/// without asking the inference.
#[test]
fn a_borrow_recorded_out_of_a_map_entry_is_refused() {
    let mut body = single_block(Vec::new());
    body.local_decls[1].ty = collection_ty("Map", &[TypeKind::Int, TypeKind::String]);
    assert_refused(&body, "a map entry's borrow");
}

/// Locals: 0 the return slot, 1 a list the body owns, 2 unused, 3 a
/// temporary the compiler made, defined as a copy of the whole list and
/// recorded as borrowing it — the way a match names its subject.
fn whole_alias_body(middle: Vec<Statement>) -> Recorded {
    let list = || collection_ty("List", &[TypeKind::String]);
    let mut statements = vec![
        super::storage_live(1),
        super::assign_fresh(1),
        super::storage_live(3),
        stmt(StatementKind::Assign(
            place(3),
            Rvalue::Use(Operand::Copy(place(1))),
        )),
    ];
    statements.extend(middle);
    statements.extend(end_of_borrow_and_list());
    let body = body_of(
        &[void_ty(), list(), int_ty(), list()],
        0,
        vec![block(statements, ret())],
    );
    Recorded {
        body,
        ownership: OwnershipFacts {
            borrowed_locals: HashMap::from([(Local(3), vec![Local(1)])]),
            ..OwnershipFacts::default()
        },
    }
}

#[test]
fn a_temporary_naming_a_whole_local_that_stays_borrows_it() {
    let body = whole_alias_body(Vec::new());
    let violations = verify_body(&body, &body.ownership);
    assert!(violations.is_empty(), "got: {}", messages(&violations));
}

#[test]
fn a_temporary_naming_a_whole_local_released_while_it_holds_is_refused() {
    let body = whole_alias_body(vec![super::decref(1)]);
    assert_refused(&body, "releasing the named local inside the range");
}

/// Locals as [`whole_alias_body`], plus 4, a second temporary copying the
/// whole list inside `_3`'s range, read and ended there — two branch values
/// of one call reading the same binding. `_4` is recorded as borrowing the
/// list when `second_borrows`.
fn second_view_body(second_borrows: bool) -> Recorded {
    let list = || collection_ty("List", &[TypeKind::String]);
    let mut statements = vec![
        super::storage_live(1),
        super::assign_fresh(1),
        super::storage_live(3),
        stmt(StatementKind::Assign(
            place(3),
            Rvalue::Use(Operand::Copy(place(1))),
        )),
        super::storage_live(4),
        stmt(StatementKind::Assign(
            place(4),
            Rvalue::Use(Operand::Copy(place(1))),
        )),
        stmt(StatementKind::Assign(place(2), Rvalue::Len(place(4)))),
        super::storage_dead(4),
    ];
    statements.extend(end_of_borrow_and_list());
    let body = body_of(
        &[void_ty(), list(), int_ty(), list(), list()],
        0,
        vec![block(statements, ret())],
    );
    let mut borrowed_locals = HashMap::from([(Local(3), vec![Local(1)])]);
    if second_borrows {
        borrowed_locals.insert(Local(4), vec![Local(1)]);
    }
    Recorded {
        body,
        ownership: OwnershipFacts {
            borrowed_locals,
            ..OwnershipFacts::default()
        },
    }
}

/// A second borrow of the same whole local takes no reference, so it leaves
/// the owner as the first borrow found it.
#[test]
fn a_second_borrow_naming_the_same_whole_local_leaves_the_first_one() {
    let body = second_view_body(true);
    let violations = verify_body(&body, &body.ownership);
    assert!(violations.is_empty(), "got: {}", messages(&violations));
}

/// A copy that is no borrow retains the owner inside the first borrow's
/// range.
#[test]
fn a_counted_copy_of_the_whole_local_inside_a_borrow_is_refused() {
    let body = second_view_body(false);
    assert_refused(&body, "a counted copy of the borrowed local");
}

/// A binding the program wrote holds a reference of its own: only a
/// temporary may borrow a whole local.
#[test]
fn a_program_binding_naming_a_whole_local_is_refused() {
    let mut body = whole_alias_body(Vec::new());
    body.local_decls[3].is_user_variable = true;
    assert_refused(&body, "a program binding copying a whole local");
}

/// The body [`whole_alias_body`] builds, its `_3` a copy of the list on one
/// path and the absent value on the other, as the value of `l if c else None`
/// is, then read where the paths meet.
fn alias_or_absent_body() -> Recorded {
    let mut body = whole_alias_body(Vec::new());
    body.local_decls[3].ty = Type::new(
        TypeKind::Option(Box::new(collection_ty("List", &[TypeKind::String]))),
        miri::error::syntax::Span::new(0, 0),
    );
    let absent = super::constant(body.local_decls[3].ty.clone(), Literal::None);
    let condition = super::constant(int_ty(), Literal::Integer(IntegerLiteral::I64(0)));
    let mut entry = list_and_index();
    entry.pop();
    entry.push(stmt(StatementKind::Assign(
        place(2),
        Rvalue::Use(condition),
    )));
    let branch = Terminator::new(
        TerminatorKind::SwitchInt {
            discr: Operand::Copy(place(2)),
            targets: vec![(miri::mir::Discriminant::from(0), BasicBlock(1))],
            otherwise: BasicBlock(2),
        },
        miri::error::syntax::Span::new(0, 0),
    );
    let lent = stmt(StatementKind::Assign(
        place(3),
        Rvalue::Use(Operand::Copy(place(1))),
    ));
    let absent = stmt(StatementKind::Assign(place(3), Rvalue::Use(absent)));
    body.basic_blocks = vec![
        block(entry, branch),
        block(vec![lent], goto(3)),
        block(vec![absent], goto(3)),
        block(end_of_borrow_and_list(), ret()),
    ];
    body
}

/// The absent value holds no reference, so a temporary given it on one path
/// and a whole local on the other owes no release on either.
#[test]
fn a_temporary_naming_a_whole_local_or_nothing_borrows_it() {
    let body = alias_or_absent_body();
    let violations = verify_body(&body, &body.ownership);
    assert!(violations.is_empty(), "got: {}", messages(&violations));
}

/// The owner still has to stay while the temporary holds its value, whatever
/// the other path gives it.
#[test]
fn a_temporary_naming_a_whole_local_or_nothing_is_refused_across_its_release() {
    let mut body = alias_or_absent_body();
    body.basic_blocks[3].statements.insert(0, super::decref(1));
    assert_refused(&body, "releasing the named local where the paths meet");
}

/// Only a temporary: a binding the program wrote holds a value of its own.
#[test]
fn a_program_binding_naming_a_whole_local_or_nothing_is_refused() {
    let mut body = alias_or_absent_body();
    body.local_decls[3].is_user_variable = true;
    assert_refused(&body, "a program binding given a whole local or nothing");
}

/// Any other constant may be a value the temporary would have to release.
#[test]
fn a_temporary_naming_a_whole_local_or_a_constant_is_refused() {
    let mut body = alias_or_absent_body();
    let text = super::constant(string_ty(), Literal::String("held".to_string()));
    body.basic_blocks[2].statements[0] = stmt(StatementKind::Assign(place(3), Rvalue::Use(text)));
    assert_refused(&body, "a constant other than the absent value");
}

/// A temporary only ever given the absent value reads no place, so there is
/// nothing it could borrow.
#[test]
fn a_temporary_given_only_the_absent_value_is_no_borrow() {
    let mut body = alias_or_absent_body();
    body.basic_blocks[1].statements.clear();
    assert_refused(&body, "a record of a borrow that reads nothing");
}

/// Locals: 0 the return slot, 1 a list of strings the body owns, 2 the
/// index, 3 the string read out of the list, recorded as borrowing it, 4 a
/// binding the program wrote naming the whole of `_3` (`let z = y`),
/// recorded as borrowing `_3` and the list.
fn borrow_alias_body() -> Recorded {
    let mut statements = list_and_index();
    statements.extend([
        super::storage_live(4),
        stmt(StatementKind::Assign(
            place(4),
            Rvalue::Use(Operand::Copy(place(3))),
        )),
        stmt(StatementKind::Assign(place(2), Rvalue::Len(place(4)))),
        super::storage_dead(4),
    ]);
    statements.extend(end_of_borrow_and_list());
    let mut body = body_of(
        &[
            void_ty(),
            collection_ty("List", &[TypeKind::String]),
            int_ty(),
            string_ty(),
            string_ty(),
        ],
        0,
        vec![block(statements, ret())],
    );
    body.local_decls[4].is_user_variable = true;
    Recorded {
        body,
        ownership: OwnershipFacts {
            borrowed_locals: HashMap::from([
                (Local(3), vec![Local(1)]),
                (Local(4), vec![Local(3), Local(1)]),
            ]),
            ..OwnershipFacts::default()
        },
    }
}

/// A binding the program wrote naming a whole borrow is a second name for
/// what that one reads, and shares its owners.
#[test]
fn a_program_binding_naming_a_whole_borrow_borrows_with_it() {
    let body = borrow_alias_body();
    let violations = verify_body(&body, &body.ownership);
    assert!(violations.is_empty(), "got: {}", messages(&violations));
}

/// The same binding, once the local it names holds a reference of its own,
/// would hold none: only a borrow's second name borrows.
#[test]
fn a_program_binding_naming_a_whole_local_no_record_says_borrows_is_refused() {
    let mut body = borrow_alias_body();
    body.ownership.borrowed_locals.remove(&Local(3));
    let violations = verify_local_borrows(&body, &body.ownership, None);
    assert!(
        violations
            .iter()
            .any(|violation| violation.local == Local(4)),
        "naming an owner must refuse the borrow, got: {}",
        messages(&violations)
    );
}

/// Locals: 0 the return slot, 1 a list of strings the body owns, 2 the
/// index, 3 a temporary naming the whole list the way a match names its
/// subject, recorded as borrowing it, 4 a string read out of `_3`. The list
/// is released and rebound after the last read of `_3` but before the last
/// read of `_4`, the way a write to the matched value runs while a payload
/// binding is still read. `_4` holds the reference its copy takes, released
/// before its storage ends, unless `borrowed`, when it is recorded as
/// borrowing `_3` and `_1` instead.
fn alias_read_past_a_release_body(borrowed: bool) -> Recorded {
    let list = || collection_ty("List", &[TypeKind::String]);
    let zero = super::constant(int_ty(), Literal::Integer(IntegerLiteral::I64(0)));
    let read_of_alias = Place {
        local: Local(3),
        projection: vec![PlaceElem::index(Local(2))],
    };
    let mut statements = vec![
        super::storage_live(1),
        super::assign_fresh(1),
        stmt(StatementKind::Assign(place(2), Rvalue::Use(zero))),
        super::storage_live(3),
        stmt(StatementKind::Assign(
            place(3),
            Rvalue::Use(Operand::Copy(place(1))),
        )),
        super::storage_live(4),
        stmt(StatementKind::Assign(
            place(4),
            Rvalue::Use(Operand::Copy(read_of_alias)),
        )),
    ];
    statements.extend([
        super::decref(1),
        super::assign_fresh(1),
        stmt(StatementKind::Assign(place(2), Rvalue::Len(place(4)))),
    ]);
    if !borrowed {
        statements.push(super::decref(4));
    }
    statements.extend([
        super::storage_dead(4),
        super::storage_dead(3),
        super::decref(1),
        super::storage_dead(1),
    ]);
    let body = body_of(
        &[void_ty(), list(), int_ty(), list(), string_ty()],
        0,
        vec![block(statements, ret())],
    );
    let mut borrowed_locals = HashMap::from([(Local(3), vec![Local(1)])]);
    if borrowed {
        borrowed_locals.insert(Local(4), vec![Local(3), Local(1)]);
    }
    Recorded {
        body,
        ownership: OwnershipFacts {
            borrowed_locals,
            ..OwnershipFacts::default()
        },
    }
}

/// A temporary naming a whole local borrows it to its own last read: a read
/// out of it that holds a reference of its own may outlive a release of the
/// named local.
#[test]
fn a_temporary_naming_a_whole_local_released_after_its_last_read_holds() {
    let body = alias_read_past_a_release_body(false);
    let violations = verify_body(&body, &body.ownership);
    assert!(violations.is_empty(), "got: {}", messages(&violations));
}

/// A borrow read out of that temporary relies on the named local too, so
/// one read past the release is refused.
#[test]
fn a_borrow_read_out_of_a_temporary_naming_a_whole_local_past_its_release_is_refused() {
    let body = alias_read_past_a_release_body(true);
    let violations = verify_local_borrows(&body, &body.ownership, None);
    assert!(
        violations
            .iter()
            .any(|violation| violation.local == Local(4)),
        "reading `_4` past the release of `_1` must refuse it, got: {}",
        messages(&violations)
    );
    assert!(
        !violations
            .iter()
            .any(|violation| violation.local == Local(3)),
        "`_3` is last read before the release, got: {}",
        messages(&violations)
    );
}

/// `_3` reads a string out of the list `_1` and `_4`, a binding the program
/// wrote, names `_3` whole; `_3`'s storage ends while `_4` is still read.
/// `_4` is recorded as borrowing `_3` and `_1`, and `_3` as borrowing `_1`
/// when `parent_borrows`; otherwise `_3` holds the reference its copy takes,
/// and releases it where its storage ends.
fn alias_read_past_its_parent_end_body(parent_borrows: bool) -> Recorded {
    let mut statements = list_and_index();
    statements.extend([
        super::storage_live(4),
        stmt(StatementKind::Assign(
            place(4),
            Rvalue::Use(Operand::Copy(place(3))),
        )),
    ]);
    if !parent_borrows {
        statements.push(super::decref(3));
    }
    statements.extend([
        super::storage_dead(3),
        stmt(StatementKind::Assign(place(2), Rvalue::Len(place(4)))),
        super::storage_dead(4),
        super::decref(1),
        super::storage_dead(1),
    ]);
    let mut recorded = borrowing_body(vec![block(statements, ret())]);
    recorded.local_decls[4].ty = string_ty();
    recorded.local_decls[4].is_user_variable = true;
    let borrowed = &mut recorded.ownership.borrowed_locals;
    if !parent_borrows {
        borrowed.clear();
    }
    borrowed.insert(Local(4), vec![Local(3), Local(1)]);
    recorded
}

/// A borrowed local holds no reference, so the end of its storage releases
/// nothing: a binding naming it whole still reads what `_1` holds past it,
/// the way an arm's binding reads what an alternative of the arm bound.
#[test]
fn a_binding_naming_a_borrow_is_read_past_the_end_of_that_borrow() {
    let body = alias_read_past_its_parent_end_body(true);
    let violations = verify_body(&body, &body.ownership);
    assert!(violations.is_empty(), "got: {}", messages(&violations));
}

/// An owner holding a reference of its own releases it where its storage
/// ends, so a borrow of what it holds read past that end is refused.
#[test]
fn a_borrow_read_past_the_end_of_an_owner_holding_its_own_reference_is_refused() {
    let body = alias_read_past_its_parent_end_body(false);
    let violations = verify_local_borrows(&body, &body.ownership, None);
    assert!(
        violations
            .iter()
            .any(|violation| violation.local == Local(4)),
        "reading `_4` past the end of `_3` must refuse it, got: {}",
        messages(&violations)
    );
}

/// The body `single_block` builds, with `_1` a tuple of two strings rather
/// than a list: `_3` reads the element `_2` picks at run time.
fn tuple_element_body() -> Recorded {
    let string_argument = || miri::ast::type_arguments::TypeArgument {
        id: 0,
        node: miri::ast::type_arguments::TypeArgKind::Type(Box::new(string_ty()), false),
        span: miri::error::syntax::Span::new(0, 0),
    };
    let tuple = Type::new(
        TypeKind::Tuple(vec![string_argument(), string_argument()]),
        miri::error::syntax::Span::new(0, 0),
    );
    let mut statements = list_and_index();
    statements.extend(end_of_borrow_and_list());
    let body = body_of(
        &[void_ty(), tuple, int_ty(), string_ty()],
        0,
        vec![block(statements, ret())],
    );
    Recorded {
        body,
        ownership: OwnershipFacts {
            borrowed_locals: HashMap::from([(Local(3), vec![Local(1)])]),
            ..OwnershipFacts::default()
        },
    }
}

/// A tuple's element picked by a run-time index is one of its fields, a step
/// inside the tuple's own value.
#[test]
fn a_borrow_of_a_tuple_element_picked_at_run_time_holds() {
    let body = tuple_element_body();
    let violations = verify_local_borrows(&body, &body.ownership, None);
    assert!(violations.is_empty(), "got: {}", messages(&violations));
}

fn named_ty(name: &str) -> Type {
    Type::new(
        TypeKind::Custom(name.to_string(), None),
        miri::error::syntax::Span::new(0, 0),
    )
}

/// `Shelf`, a class holding `held` in its first field and an int in its
/// second; `Pair`, a struct of a string and an int; `Tagged`, an enum whose
/// variants hold a string at different payload fields.
fn shelf_definitions(held: Type) -> HashMap<String, TypeDefinition> {
    use miri::ast::MemberVisibility;
    use miri::type_checker::context::{EnumDefinition, FieldInfo, StructDefinition};
    let field = |ty: Type| FieldInfo {
        ty,
        mutable: true,
        visibility: MemberVisibility::Public,
        initializer: None,
    };
    let shelf = ClassDefinition {
        name: "Shelf".to_string(),
        fields: vec![
            ("held".to_string(), field(held)),
            ("count".to_string(), field(int_ty())),
        ],
        ..gauge_class()
    };
    let pair = StructDefinition {
        fields: vec![
            ("name".to_string(), string_ty(), MemberVisibility::Public),
            ("count".to_string(), int_ty(), MemberVisibility::Public),
        ],
        generics: None,
        module: "test".to_string(),
    };
    let tagged = EnumDefinition {
        declared_order: vec!["Front".to_string(), "Back".to_string()],
        variants: BTreeMap::from([
            ("Front".to_string(), vec![string_ty(), int_ty()]),
            ("Back".to_string(), vec![int_ty(), string_ty()]),
        ]),
        generics: None,
        methods: BTreeMap::new(),
        module: "test".to_string(),
        must_use: false,
        non_exhaustive: false,
    };
    let nest = StructDefinition {
        fields: vec![
            (
                "pair".to_string(),
                named_ty("Pair"),
                MemberVisibility::Public,
            ),
            ("count".to_string(), int_ty(), MemberVisibility::Public),
        ],
        generics: None,
        module: "test".to_string(),
    };
    HashMap::from([
        ("Shelf".to_string(), TypeDefinition::Class(shelf)),
        ("Pair".to_string(), TypeDefinition::Struct(pair)),
        ("Nest".to_string(), TypeDefinition::Struct(nest)),
        ("Tagged".to_string(), TypeDefinition::Enum(tagged)),
    ])
}

/// Locals: 0 the return slot, 1 a `Shelf` the body owns, holding `held`,
/// 2 an int, 3 the string read out of `_1` at `read`. `_3` is recorded as
/// borrowing from `_1`; `middle` runs while it holds the string.
fn shelf_borrowing_body(held: Type, read: Vec<PlaceElem>, middle: Vec<Statement>) -> Recorded {
    let zero = super::constant(int_ty(), Literal::Integer(IntegerLiteral::I64(0)));
    let mut statements = vec![
        super::storage_live(1),
        super::assign_fresh(1),
        stmt(StatementKind::Assign(place(2), Rvalue::Use(zero))),
        super::storage_live(3),
        stmt(StatementKind::Assign(
            place(3),
            Rvalue::Use(Operand::Copy(Place {
                local: Local(1),
                projection: read,
            })),
        )),
    ];
    statements.extend(middle);
    statements.extend(end_of_borrow_and_list());
    let mut body = body_of(
        &[void_ty(), named_ty("Shelf"), int_ty(), string_ty()],
        0,
        vec![block(statements, ret())],
    );
    body.rc_classifier =
        RcClassifier::new(Rc::new(shelf_definitions(held)), CountedAggregates::SHIPPED);
    Recorded {
        body,
        ownership: OwnershipFacts {
            borrowed_locals: HashMap::from([(Local(3), vec![Local(1)])]),
            ..OwnershipFacts::default()
        },
    }
}

/// A store into `_1` at `projection`.
fn store_into_shelf(projection: Vec<PlaceElem>, value: Rvalue) -> Statement {
    stmt(StatementKind::Assign(
        Place {
            local: Local(1),
            projection,
        },
        value,
    ))
}

fn int_value() -> Rvalue {
    Rvalue::Use(super::constant(
        int_ty(),
        Literal::Integer(IntegerLiteral::I64(1)),
    ))
}

/// A store into a field of the owner beside the one the borrow reads leaves
/// the borrowed value where it was.
#[test]
fn a_borrow_across_a_store_beside_the_field_it_reads_holds() {
    let body = shelf_borrowing_body(
        string_ty(),
        vec![PlaceElem::Field(0)],
        vec![store_into_shelf(vec![PlaceElem::Field(1)], int_value())],
    );
    assert_held(&body, "a store into the field beside the one read");
}

/// A store into the field the borrow reads replaces the borrowed value.
#[test]
fn a_borrow_across_a_store_into_the_field_it_reads_is_refused() {
    let body = shelf_borrowing_body(
        string_ty(),
        vec![PlaceElem::Field(0)],
        vec![store_into_shelf(
            vec![PlaceElem::Field(0)],
            super::fresh_string(),
        )],
    );
    assert_refused(&body, "a store into the field read");
}

/// A release of the field beside the one the borrow reads leaves the
/// borrowed value where it was; a release of the field it reads does not.
#[test]
fn a_borrow_across_a_release_beside_the_field_it_reads_holds_and_of_it_is_refused() {
    let release = |field| {
        stmt(StatementKind::DecRef(Place {
            local: Local(1),
            projection: vec![PlaceElem::Field(field)],
        }))
    };
    let beside = shelf_borrowing_body(string_ty(), vec![PlaceElem::Field(0)], vec![release(1)]);
    assert_held(&beside, "a release of the field beside the one read");
    let read = shelf_borrowing_body(string_ty(), vec![PlaceElem::Field(0)], vec![release(0)]);
    assert_refused(&read, "a release of the field read");
}

/// Two fields of a struct are separate slots: a store into one leaves a
/// borrow of the other holding.
#[test]
fn a_borrow_across_a_store_beside_its_struct_field_holds() {
    let body = shelf_borrowing_body(
        named_ty("Pair"),
        vec![PlaceElem::Field(0), PlaceElem::Field(0)],
        vec![store_into_shelf(
            vec![PlaceElem::Field(0), PlaceElem::Field(1)],
            int_value(),
        )],
    );
    assert_held(&body, "a store beside the struct field read");
}

/// Payload fields of different variants of an enum may share a slot, so a
/// store into one is a change to a borrow of another.
#[test]
fn a_borrow_across_a_store_into_another_payload_field_of_its_enum_is_refused() {
    let body = shelf_borrowing_body(
        named_ty("Tagged"),
        vec![PlaceElem::Field(0), PlaceElem::Field(1)],
        vec![store_into_shelf(
            vec![PlaceElem::Field(0), PlaceElem::Field(2)],
            super::fresh_string(),
        )],
    );
    assert_refused(&body, "a store into another payload field of the enum read");
}

/// `Token`, a class with a drop hook; `Shelf`, a class holding a string in
/// its first field and `beside` in its second.
fn hooked_shelf_definitions(beside: Type) -> HashMap<String, TypeDefinition> {
    use miri::ast::MemberVisibility;
    use miri::type_checker::context::{FieldInfo, MethodInfo};
    let field = |ty: Type| FieldInfo {
        ty,
        mutable: true,
        visibility: MemberVisibility::Public,
        initializer: None,
    };
    let drop_hook = MethodInfo {
        generics: Vec::new(),
        params: Vec::new(),
        is_out_flags: Vec::new(),
        guards: Vec::new(),
        return_type: void_ty(),
        visibility: MemberVisibility::Public,
        is_constructor: false,
        is_abstract: false,
        is_static: false,
        attributes: Vec::new(),
    };
    let token = ClassDefinition {
        name: "Token".to_string(),
        fields: vec![("id".to_string(), field(int_ty()))],
        methods: BTreeMap::from([("drop".to_string(), drop_hook)]),
        ..gauge_class()
    };
    let shelf = ClassDefinition {
        name: "Shelf".to_string(),
        fields: vec![
            ("held".to_string(), field(string_ty())),
            ("beside".to_string(), field(beside)),
        ],
        ..gauge_class()
    };
    HashMap::from([
        ("Token".to_string(), TypeDefinition::Class(token)),
        ("Shelf".to_string(), TypeDefinition::Class(shelf)),
    ])
}

/// [`shelf_borrowing_body`] over [`hooked_shelf_definitions`]: `_3` borrows
/// the string in `_1.0` while `_1.released` is released, the body's table of
/// resources knowing the shelf when `knows_the_shelf`.
fn hooked_shelf_body(beside: Type, released: usize, knows_the_shelf: bool) -> Recorded {
    let release = stmt(StatementKind::DecRef(shelf_field(released)));
    hooked_shelf_running(beside, vec![release], knows_the_shelf)
}

/// [`shelf_borrowing_body`] over [`hooked_shelf_definitions`]: `_3` borrows
/// the string in `_1.0` while `middle` runs. The body's table of resources
/// is decided over every definition when `knows_the_shelf`, and otherwise
/// over all but the shelf's, so it knows the token's hook but not whether
/// the shelf is a resource.
fn hooked_shelf_running(beside: Type, middle: Vec<Statement>, knows_the_shelf: bool) -> Recorded {
    use miri::type_checker::utils::{Instantiations, ResourceTypes};
    let mut recorded = shelf_borrowing_body(string_ty(), vec![PlaceElem::Field(0)], middle);
    let definitions = hooked_shelf_definitions(beside);
    let mut decided_over = definitions.clone();
    if !knows_the_shelf {
        decided_over.remove("Shelf");
    }
    recorded.body.resource_types =
        Rc::new(ResourceTypes::of(&decided_over, &Instantiations::new()));
    recorded.body.rc_classifier =
        RcClassifier::new(Rc::new(definitions), CountedAggregates::SHIPPED);
    recorded
}

fn function_ty() -> Type {
    use miri::ast::types::FunctionTypeData;
    Type::new(
        TypeKind::Function(Box::new(FunctionTypeData {
            generics: None,
            params: Vec::new(),
            return_type: None,
        })),
        miri::error::syntax::Span::new(0, 0),
    )
}

/// A hook run by releasing the field beside the one read receives only that
/// field's value. The instance read through is a resource, which nothing but
/// its owner holds, so the hook cannot reach the borrowed string.
#[test]
fn a_borrow_across_a_hooked_release_beside_it_in_a_resource_holds() {
    let body = hooked_shelf_body(named_ty("Token"), 1, true);
    assert_held(
        &body,
        "a hooked release beside the field read, in a resource",
    );
}

/// Not known to be a resource, the instance read through may have other
/// holders, which the released value's hook could write through.
#[test]
fn a_borrow_across_a_hooked_release_beside_it_in_an_instance_not_known_a_resource_is_refused() {
    let body = hooked_shelf_body(named_ty("Token"), 1, false);
    assert_refused(
        &body,
        "a hooked release beside, the shelf not known a resource",
    );
}

/// A closure field may run a hook when released, yet holding one does not
/// make the instance a resource: another name may hold the same instance,
/// and a hook the closure's captures run may write the read field through it.
#[test]
fn a_borrow_across_a_closure_release_beside_it_in_a_shared_instance_is_refused() {
    let body = hooked_shelf_body(function_ty(), 1, true);
    assert_refused(
        &body,
        "a closure release beside, in an instance others may hold",
    );
}

/// A release of the field read is a change whatever the instance is.
#[test]
fn a_borrow_across_a_release_of_the_field_it_reads_in_a_resource_is_refused() {
    let body = hooked_shelf_body(named_ty("Token"), 0, true);
    assert_refused(&body, "a release of the field read, in a resource");
}

/// `_3 = _1[_2]` again, rebinding the borrow to a fresh read.
fn rebinding_of_borrow() -> Statement {
    stmt(StatementKind::Reassign(
        place(3),
        Rvalue::Use(Operand::Copy(element())),
    ))
}

/// A borrow rebound by another read out of the same list is a definition
/// of its own: each range holds while the list stays.
#[test]
fn a_borrow_rebound_to_another_read_holds_over_each_range() {
    let body = single_block(vec![read_of_borrow(), rebinding_of_borrow()]);
    let violations = verify_body(&body, &body.ownership);
    assert!(violations.is_empty(), "got: {}", messages(&violations));
}

/// The range a rebinding starts is watched like the first one.
#[test]
fn a_borrow_rebound_and_then_outlived_by_its_list_is_refused() {
    let body = single_block(vec![
        read_of_borrow(),
        rebinding_of_borrow(),
        super::decref(1),
    ]);
    assert_refused(
        &body,
        "releasing the list inside the range a rebinding starts",
    );
}

/// A borrow's range ends at a redefinition that comes before any later
/// read: the list is released and given a value again after the last read
/// of the first value, and the read after the rebinding reads the second.
#[test]
fn a_borrow_whose_list_changes_between_its_last_read_and_its_rebinding_holds() {
    let body = single_block(vec![
        read_of_borrow(),
        super::decref(1),
        super::assign_fresh(1),
        rebinding_of_borrow(),
    ]);
    assert_held(&body, "a change after the last read of the first value");
}

/// A read between the change and the rebinding reads the first value, out
/// of the released list: the range runs to it, whatever the rebinding
/// after it defines.
#[test]
fn a_borrow_read_after_a_change_and_before_its_rebinding_is_refused() {
    let body = single_block(vec![
        super::decref(1),
        super::assign_fresh(1),
        read_of_borrow(),
        rebinding_of_borrow(),
    ]);
    assert_refused(&body, "a read of the first value after its list changed");
}

/// `_1.field`, a field of the shelf.
fn shelf_field(field: usize) -> Place {
    Place {
        local: Local(1),
        projection: vec![PlaceElem::Field(field)],
    }
}

/// [`hooked_shelf_running`] with `call` run while `_3` borrows the string in
/// `_1.0`, the call returning to the block holding the borrow's last read.
fn shelf_calling_body(beside: Type, call: Terminator, knows_the_shelf: bool) -> Recorded {
    let mut recorded = hooked_shelf_running(beside, Vec::new(), knows_the_shelf);
    let entry = &mut recorded.body.basic_blocks[0];
    let tail = entry
        .statements
        .split_off(entry.statements.len() - end_of_borrow_and_list().len());
    let after = block(tail, ret());
    entry.terminator = Some(call);
    recorded.body.basic_blocks.push(after);
    recorded
}

/// A method of the program handed the field at `field` of the shelf, lent.
fn method_handed_shelf_field(field: usize) -> Terminator {
    call(
        method_named("bump"),
        vec![(Operand::Copy(shelf_field(field)), ArgMode::Borrowed)],
    )
}

/// A call handed only the field beside the one read reaches only that
/// field's value, and any hook it runs receives only a value released out
/// of it. The instance read through is a resource, which nothing but its
/// owner holds, so neither can reach the borrowed string.
#[test]
fn a_borrow_across_a_call_handed_the_field_beside_it_in_a_resource_holds() {
    let method = shelf_calling_body(named_ty("Token"), method_handed_shelf_field(1), true);
    assert_held(&method, "a method handed the field beside, in a resource");
    let check = runtime_call(rt::RC_IS_SHARED, vec![Operand::Copy(shelf_field(1))], 0, 1);
    let checked = shelf_calling_body(named_ty("Token"), check, true);
    assert_held(
        &checked,
        "a uniqueness check on the field beside, in a resource",
    );
}

/// Not known to be a resource, the instance read through may have other
/// holders, which the call or a hook it runs could write through.
#[test]
fn a_borrow_across_a_call_handed_the_field_beside_it_in_an_instance_not_known_a_resource_is_refused(
) {
    let body = shelf_calling_body(named_ty("Token"), method_handed_shelf_field(1), false);
    assert_refused(
        &body,
        "a method handed the field beside, the shelf not known a resource",
    );
}

/// A call handed the field read may replace it, whatever the instance is.
#[test]
fn a_borrow_across_a_call_handed_the_field_it_reads_in_a_resource_is_refused() {
    let body = shelf_calling_body(named_ty("Token"), method_handed_shelf_field(0), true);
    assert_refused(&body, "a method handed the field read, in a resource");
}

/// A call handed the whole shelf may write the field read.
#[test]
fn a_borrow_across_a_call_handed_the_whole_owner_in_a_resource_is_refused() {
    let whole = call(method_named("bump"), vec![lent(1)]);
    let body = shelf_calling_body(named_ty("Token"), whole, true);
    assert_refused(&body, "a method handed the whole shelf, in a resource");
}

/// [`shelf_calling_body`] with one more shelf `_4`, given `value` before
/// `_3` reads the string in `_1.0`, the call run with it in hand.
fn shelf_calling_beside_another(value: Rvalue, call: Terminator) -> Recorded {
    let mut recorded = shelf_calling_body(named_ty("Token"), call, true);
    let shelf = miri::mir::LocalDecl::new(named_ty("Shelf"), miri::error::syntax::Span::new(0, 0));
    recorded.body.new_local(shelf);
    let define = stmt(StatementKind::Assign(place(4), value));
    recorded.body.basic_blocks[0].statements.insert(2, define);
    recorded
}

fn second_name_for_the_shelf() -> Rvalue {
    Rvalue::Use(Operand::Copy(place(1)))
}

/// Another shelf no operation names beside the one read through leads
/// nowhere near it, so a call may do anything to it.
#[test]
fn a_borrow_across_a_call_handed_an_unrelated_instance_of_the_same_type_holds() {
    let handed = call(method_named("bump"), vec![lent(4)]);
    let body = shelf_calling_beside_another(super::fresh_string(), handed);
    assert_held(&body, "a method handed an unrelated shelf");
}

/// A second name for the shelf leads to the string read, though the argument
/// is no owner itself.
#[test]
fn a_borrow_across_a_call_handed_a_second_name_for_its_owner_is_refused() {
    let handed = call(method_named("bump"), vec![lent(4)]);
    let body = shelf_calling_beside_another(second_name_for_the_shelf(), handed);
    assert_refused(&body, "a method handed a second name for the shelf");
}

/// A harmless argument naming the owner beside what the borrow reads says
/// nothing of the arguments after it.
#[test]
fn a_borrow_across_a_call_handed_a_field_beside_it_and_a_second_name_for_its_owner_is_refused() {
    let beside = (Operand::Copy(shelf_field(1)), ArgMode::Borrowed);
    let handed = call(method_named("bump"), vec![beside, lent(4)]);
    let body = shelf_calling_beside_another(second_name_for_the_shelf(), handed);
    assert_refused(&body, "a field beside, then a second name for the shelf");
}

/// The callee assigns an `out` place: a string read out of a second name for
/// the shelf leads nowhere, yet assigning it releases the string borrowed.
#[test]
fn a_borrow_across_a_call_assigning_its_place_through_a_second_name_is_refused() {
    let slot = Place {
        local: Local(4),
        projection: vec![PlaceElem::Field(0)],
    };
    let lent_slot = (Operand::Copy(slot.clone()), ArgMode::Borrowed);
    let read = call(method_named("bump"), vec![lent_slot]);
    let body = shelf_calling_beside_another(second_name_for_the_shelf(), read);
    assert_held(&body, "a call reading the string through a second name");
    let assigned = call(
        method_named("bump"),
        vec![(Operand::Copy(slot), ArgMode::Out)],
    );
    let body = shelf_calling_beside_another(second_name_for_the_shelf(), assigned);
    assert_refused(
        &body,
        "a call assigning the string's place through a second name",
    );
}

/// The call itself names a fresh shelf beside a field of the owner, which
/// ties the two only once it has run: before it, the fresh shelf leads
/// nowhere near the string read.
#[test]
fn a_borrow_across_a_call_handed_a_fresh_value_beside_a_field_of_its_owner_holds() {
    let beside = (Operand::Copy(shelf_field(1)), ArgMode::Borrowed);
    let handed = call(
        method_named("bump"),
        vec![beside, (Operand::Move(place(4)), ArgMode::Owned)],
    );
    let body = shelf_calling_beside_another(super::fresh_string(), handed);
    assert_held(&body, "a fresh shelf handed beside a field of the owner");
}

/// [`shelf_calling_beside_another`] handing the call the other shelf `_4`,
/// which a statement after the borrow's last read makes a second name for
/// the shelf read through; `loops` sends that block back to the call's.
fn shelf_named_again_after_the_call(loops: bool) -> Recorded {
    let handed = call(method_named("bump"), vec![lent(4)]);
    let mut recorded = shelf_calling_beside_another(super::fresh_string(), handed);
    let after = &mut recorded.body.basic_blocks[1];
    let ended = (after.statements.iter())
        .position(|statement| *statement == super::storage_dead(3))
        .map_or(0, |at| at + 1);
    let named_again = stmt(StatementKind::Assign(place(4), second_name_for_the_shelf()));
    after.statements.insert(ended, named_again);
    if loops {
        after.terminator = Some(goto(0));
    }
    recorded
}

/// A statement that runs only once the call has returned ties nothing the
/// call is handed: before the call, the other shelf leads nowhere near the
/// string read.
#[test]
fn a_borrow_across_a_call_handed_a_value_tied_to_its_owner_only_after_it_returns_holds() {
    let body = shelf_named_again_after_the_call(false);
    assert_held(&body, "a shelf named again only after the call");
}

/// Around a loop the statement after the call runs before its next pass, so
/// the other shelf it is handed there is a second name for the owner.
#[test]
fn a_borrow_across_a_call_handed_a_value_a_loop_ties_to_its_owner_first_is_refused() {
    let body = shelf_named_again_after_the_call(true);
    assert_refused(&body, "a shelf named again before the call's next pass");
}

/// A closure that may have captured the shelf leads to it like any argument.
#[test]
fn a_borrow_across_a_call_of_a_closure_built_beside_its_owner_is_refused() {
    let run = call(Operand::Copy(place(4)), Vec::new());
    let mut unrelated = shelf_calling_beside_another(super::fresh_string(), run.clone());
    unrelated.body.local_decls[4].set_ty(function_ty());
    assert_held(&unrelated, "a closure no operation ties to the shelf");
    let mut capturing = shelf_calling_beside_another(second_name_for_the_shelf(), run);
    capturing.body.local_decls[4].set_ty(function_ty());
    assert_refused(&capturing, "a closure given the shelf");
}

/// [`hooked_shelf_running`] with a token `_4` released while `_3` borrows
/// the string in `_1.0`: a value no owner holds.
fn shelf_releasing_a_token(knows_the_shelf: bool) -> Recorded {
    let release = stmt(StatementKind::DecRef(place(4)));
    let mut recorded = hooked_shelf_running(named_ty("Token"), vec![release], knows_the_shelf);
    let token = miri::mir::LocalDecl::new(named_ty("Token"), miri::error::syntax::Span::new(0, 0));
    recorded.body.new_local(token);
    recorded
}

/// The hook a release of a value no owner holds runs receives only that
/// value. The instance read through is a resource, which nothing but its
/// owner holds, so the hook cannot reach the borrowed string.
#[test]
fn a_borrow_across_a_hooked_release_of_a_value_no_owner_holds_in_a_resource_holds() {
    let body = shelf_releasing_a_token(true);
    assert_held(&body, "a hooked release of another value, in a resource");
}

/// Not known to be a resource, the instance read through may be held by the
/// released value too, and its hook could write the read field.
#[test]
fn a_borrow_across_a_hooked_release_of_a_value_no_owner_holds_in_an_instance_not_known_a_resource_is_refused(
) {
    let body = shelf_releasing_a_token(false);
    assert_refused(
        &body,
        "a hooked release of another value, the shelf not known a resource",
    );
}

/// The place of the `Pair` struct the copy-on-write bodies borrow out of:
/// `_1` itself, or `_1` at `path` when `_1` is a `Nest` holding it.
fn pair_at(path: &[PlaceElem]) -> Place {
    Place {
        local: Local(1),
        projection: path.to_vec(),
    }
}

/// A field of the `Pair` struct at `path` in `_1`.
fn pair_field_at(path: &[PlaceElem], field: usize) -> Place {
    let mut place = pair_at(path);
    place.projection.push(PlaceElem::Field(field));
    place
}

/// A field of the `Pair` struct local `_1`.
fn pair_field(field: usize) -> Place {
    pair_field_at(&[], field)
}

/// `_5`, a copy of the `Pair` at `path` in `_1` built field for field, the
/// way a write copies a shared struct before it writes.
fn copy_of_pair_at(path: &[PlaceElem]) -> Statement {
    stmt(StatementKind::Assign(
        place(5),
        Rvalue::Aggregate(
            miri::mir::AggregateKind::Struct(named_ty("Pair")),
            vec![
                Operand::Copy(pair_field_at(path, 0)),
                Operand::Copy(pair_field_at(path, 1)),
            ],
        ),
    ))
}

/// [`pair_written_after_a_check_at`] over the `Pair` struct local `_1`.
fn pair_written_after_a_check(copy: Vec<Statement>, after: Vec<Statement>) -> Recorded {
    pair_written_after_a_check_at(&[], copy, after)
}

/// Locals: 0 the return slot, 1 a struct the body owns — a `Pair`, or a
/// `Nest` holding one at `path` — 2 an int, 3 the string read out of the
/// pair's field 0, 4 the answer to whether the pair is shared, 5 the copy
/// written back. `_3` is recorded as borrowing from `_1`. While it holds the
/// string, the body asks whether the pair is shared and, when it is, runs
/// `copy` (which ends by writing a copy back into the pair); both paths then
/// run `after`.
fn pair_written_after_a_check_at(
    path: &[PlaceElem],
    copy: Vec<Statement>,
    after: Vec<Statement>,
) -> Recorded {
    let zero = super::constant(int_ty(), Literal::Integer(IntegerLiteral::I64(0)));
    let entry = vec![
        super::storage_live(1),
        super::assign_fresh(1),
        stmt(StatementKind::Assign(place(2), Rvalue::Use(zero))),
        super::storage_live(3),
        stmt(StatementKind::Assign(
            place(3),
            Rvalue::Use(Operand::Copy(pair_field_at(path, 0))),
        )),
    ];
    let check = runtime_call(rt::RC_IS_SHARED, vec![Operand::Copy(pair_at(path))], 4, 1);
    let answer = Terminator {
        kind: TerminatorKind::SwitchInt {
            discr: Operand::Copy(place(4)),
            targets: vec![(miri::mir::Discriminant::from(0), BasicBlock(3))],
            otherwise: BasicBlock(2),
        },
        span: miri::error::syntax::Span::new(0, 0),
    };
    let mut tail = after;
    tail.extend(end_of_borrow_and_list());
    let owner = if path.is_empty() { "Pair" } else { "Nest" };
    let mut body = body_of(
        &[
            void_ty(),
            named_ty(owner),
            int_ty(),
            string_ty(),
            Type::new(TypeKind::Boolean, miri::error::syntax::Span::new(0, 0)),
            named_ty("Pair"),
        ],
        0,
        vec![
            block(entry, check),
            block(Vec::new(), answer),
            block(copy, goto(3)),
            block(tail, ret()),
        ],
    );
    body.rc_classifier = RcClassifier::new(
        Rc::new(shelf_definitions(string_ty())),
        CountedAggregates::SHIPPED,
    );
    Recorded {
        body,
        ownership: OwnershipFacts {
            borrowed_locals: HashMap::from([(Local(3), vec![Local(1)])]),
            ..OwnershipFacts::default()
        },
    }
}

/// [`copy_written_back_at`] into the `Pair` struct local `_1`.
fn copy_written_back(before_write_back: Vec<Statement>) -> Vec<Statement> {
    copy_written_back_at(&[], before_write_back)
}

/// The copy a write makes of the shared `Pair` at `path` in `_1`: each
/// counted field retained, the copy built, the old block released and the
/// copy written back.
fn copy_written_back_at(path: &[PlaceElem], before_write_back: Vec<Statement>) -> Vec<Statement> {
    let mut copy = vec![
        super::storage_live(5),
        stmt(StatementKind::IncRef(pair_field_at(path, 0))),
        copy_of_pair_at(path),
    ];
    copy.extend(before_write_back);
    copy.extend([
        stmt(StatementKind::DecRef(pair_at(path))),
        stmt(StatementKind::Reassign(
            pair_at(path),
            Rvalue::Use(Operand::Move(place(5))),
        )),
    ]);
    copy
}

/// A store into `_1` at field `field`.
fn store_into_pair(field: usize, value: Rvalue) -> Statement {
    stmt(StatementKind::Assign(pair_field(field), value))
}

/// Asking whether the whole struct is shared reads only its count, and the
/// copy written back holds every field value it held: a store beside the
/// field read after both leaves the borrowed value where it was.
#[test]
fn a_borrow_across_a_copy_on_write_of_its_struct_and_a_store_beside_holds() {
    let body = pair_written_after_a_check(
        copy_written_back(Vec::new()),
        vec![store_into_pair(1, int_value())],
    );
    assert_held(&body, "a copy-on-write of the struct, then a store beside");
}

/// The check and the copy change nothing, but the store after them into the
/// field read replaces the borrowed value.
#[test]
fn a_borrow_across_a_copy_on_write_of_its_struct_and_a_store_into_its_field_is_refused() {
    let body = pair_written_after_a_check(
        copy_written_back(Vec::new()),
        vec![store_into_pair(0, super::fresh_string())],
    );
    assert_refused(
        &body,
        "a copy-on-write of the struct, then a store into the field read",
    );
}

/// A copy whose field read is replaced before it is written back no longer
/// holds the borrowed value: writing it back releases that value.
#[test]
fn a_borrow_across_a_copy_written_back_after_its_field_was_replaced_is_refused() {
    let replace = stmt(StatementKind::Assign(
        Place {
            local: Local(5),
            projection: vec![PlaceElem::Field(0)],
        },
        super::fresh_string(),
    ));
    let body = pair_written_after_a_check(copy_written_back(vec![replace]), Vec::new());
    assert_refused(
        &body,
        "a copy written back after its field read was replaced",
    );
}

/// A value written back whole that is not built out of the struct's own
/// fields replaces the borrowed value.
#[test]
fn a_borrow_across_a_struct_rebound_to_another_value_is_refused() {
    let mut copy = copy_written_back(Vec::new());
    copy[2] = stmt(StatementKind::Assign(
        place(5),
        Rvalue::Aggregate(
            miri::mir::AggregateKind::Struct(named_ty("Pair")),
            vec![
                super::constant(string_ty(), Literal::String("y".to_string())),
                Operand::Copy(pair_field(1)),
            ],
        ),
    ));
    let body = pair_written_after_a_check(copy, Vec::new());
    assert_refused(
        &body,
        "a struct rebound to a value not built from its fields",
    );
}

/// The `Pair` a `Nest` local holds at its field 0.
const NESTED_PAIR: [PlaceElem; 1] = [PlaceElem::Field(0)];

/// A struct nested in a struct local is copied and written back into its
/// own projected place, `_1.0`, the way `o.inner.n = 4` writes: the copy
/// holds every field value the place held, so a store beside the field read
/// after it leaves the borrowed value where it was.
#[test]
fn a_borrow_across_a_copy_on_write_of_its_nested_struct_and_a_store_beside_holds() {
    let beside = stmt(StatementKind::Assign(
        pair_field_at(&NESTED_PAIR, 1),
        int_value(),
    ));
    let body = pair_written_after_a_check_at(
        &NESTED_PAIR,
        copy_written_back_at(&NESTED_PAIR, Vec::new()),
        vec![beside],
    );
    assert_held(
        &body,
        "a copy-on-write of the nested struct, then a store beside",
    );
}

/// The copy written back into the nested place changes nothing, but the
/// store after it into the field read replaces the borrowed value.
#[test]
fn a_borrow_across_a_copy_on_write_of_its_nested_struct_and_a_store_into_its_field_is_refused() {
    let into_read = stmt(StatementKind::Assign(
        pair_field_at(&NESTED_PAIR, 0),
        super::fresh_string(),
    ));
    let body = pair_written_after_a_check_at(
        &NESTED_PAIR,
        copy_written_back_at(&NESTED_PAIR, Vec::new()),
        vec![into_read],
    );
    assert_refused(
        &body,
        "a copy-on-write of the nested struct, then a store into the field read",
    );
}

/// A copy whose field read is replaced before it is written back into the
/// nested place no longer holds the borrowed value: writing it back
/// releases that value.
#[test]
fn a_borrow_across_a_copy_written_back_into_a_nested_place_after_its_field_was_replaced_is_refused()
{
    let replace = stmt(StatementKind::Assign(
        Place {
            local: Local(5),
            projection: vec![PlaceElem::Field(0)],
        },
        super::fresh_string(),
    ));
    let body = pair_written_after_a_check_at(
        &NESTED_PAIR,
        copy_written_back_at(&NESTED_PAIR, vec![replace]),
        Vec::new(),
    );
    assert_refused(
        &body,
        "a copy written back into a nested place after its field read was replaced",
    );
}

/// A copy of the nested struct written back into a place it was not built
/// out of — the `Nest` owner whole rather than its pair — is no write-back
/// of a copy: releasing the owner releases the borrowed value.
#[test]
fn a_borrow_across_a_copy_of_a_nested_struct_written_back_whole_into_its_owner_is_refused() {
    let mut copy = copy_written_back_at(&NESTED_PAIR, Vec::new());
    let last = copy.len() - 1;
    copy[last - 1] = super::decref(1);
    copy[last] = stmt(StatementKind::Reassign(
        place(1),
        Rvalue::Use(Operand::Move(place(5))),
    ));
    let body = pair_written_after_a_check_at(&NESTED_PAIR, copy, Vec::new());
    assert_refused(
        &body,
        "a copy of the nested struct written back whole into its owner",
    );
}

/// A body borrowing an element of its list parameter, as
/// [`parameter_borrowing_body`], whose local `_4` is a `Shelf` (a string,
/// then an int) and whose element read is followed by `middle`.
fn parameter_borrow_beside_shelf(middle: Vec<Statement>) -> Recorded {
    let mut body = parameter_borrowing_body(goto(1), middle);
    body.local_decls[4].set_ty(named_ty("Shelf"));
    body.rc_classifier = RcClassifier::new(
        Rc::new(shelf_definitions(string_ty())),
        CountedAggregates::SHIPPED,
    );
    body
}

/// A store into `_4` at `projection`.
fn store_into_local_shelf(projection: Vec<PlaceElem>, value: Rvalue) -> Statement {
    stmt(StatementKind::Assign(
        Place {
            local: Local(4),
            projection,
        },
        value,
    ))
}

/// A word with no count stored through a class field releases nothing and
/// stores no reference, so a borrow other code may reach stands across it.
#[test]
fn a_borrow_of_a_parameter_element_across_a_word_stored_through_a_class_field_holds() {
    let body = parameter_borrow_beside_shelf(vec![store_into_local_shelf(
        vec![PlaceElem::Field(1)],
        int_value(),
    )]);
    assert_held(&body, "a word stored through a class field");
}

/// A counted value stored through a class field releases what the field
/// held, which other code may reach, so it ends the borrow.
#[test]
fn a_borrow_of_a_parameter_element_across_a_string_stored_through_a_class_field_is_refused() {
    let body = parameter_borrow_beside_shelf(vec![store_into_local_shelf(
        vec![PlaceElem::Field(0)],
        super::fresh_string(),
    )]);
    assert_refused(&body, "a string stored through a class field");
}

/// A word stored into an element of a list a class field holds is no slot
/// of its own by the verifier's rule: the list's block may be shared by
/// other names.
#[test]
fn a_borrow_of_a_parameter_element_across_a_word_stored_into_a_held_element_is_refused() {
    let mut body = parameter_borrowing_body(
        goto(1),
        vec![store_into_local_shelf(
            vec![PlaceElem::Field(0), PlaceElem::index(Local(2))],
            int_value(),
        )],
    );
    body.local_decls[4].set_ty(named_ty("Shelf"));
    let held = super::collection_ty("List", &[TypeKind::Int]);
    body.rc_classifier =
        RcClassifier::new(Rc::new(shelf_definitions(held)), CountedAggregates::SHIPPED);
    assert_refused(&body, "a word stored into an element a class field holds");
}

/// Two methods reading a resource out of one they are lent past a write to
/// their own: `reads_beside` out of another class, `reads_same` out of its
/// own, which the caller may hand it twice.
const READING_PAST_A_WRITE: &str = r#"
class Node
    public var val int
    fn drop()
        println(f"drop {self.val}")

class Shelf
    public var node Node

class Probe
    public var held Node

    fn reads_beside(s Shelf)
        let x = s.node
        self.held = Node(x.val)
        println(f"{x.val}")

    fn reads_same(s Probe)
        let x = s.held
        self.held = Node(x.val)
        println(f"{x.val}")

fn main()
    var p = Probe(held: Node(1))
    p.reads_beside(Shelf(node: Node(2)))
    let q = Probe(held: Node(3))
    p.reads_same(q)
"#;

/// Whether `method` of [`READING_PAST_A_WRITE`] records its binding `x` as a
/// borrow of `s`, and whether the check bears a record saying so out.
fn records_and_bears_out(method: &str) -> (bool, bool) {
    let (bodies, facts) = miri::pipeline::Pipeline::new()
        .get_mir_program_with_rc(READING_PAST_A_WRITE)
        .expect("the program compiles");
    let (body, facts) = (bodies.iter().zip(facts.iter()))
        .find(|((name, _), _)| name.ends_with(method))
        .map(|((_, body), facts)| (body, facts))
        .expect("the method");
    let x = Local(crate::mir::utils::find_local_idx(body, "x").expect("x"));
    let recorded = facts.ownership().borrowed_locals.contains_key(&x);
    let claimed = OwnershipFacts {
        borrowed_locals: HashMap::from([(x, vec![Local(2)])]),
        ..facts.ownership().clone()
    };
    let credited = CreditedCalls {
        harmless: (0..body.basic_blocks.len()).map(BasicBlock).collect(),
        ..CreditedCalls::default()
    };
    let violations = verify_local_borrows(body, &claimed, Some(&credited));
    (recorded, violations.is_empty())
}

/// No slot of a `Probe` is one a read out of a `Shelf` goes through, so the
/// store leaves the borrow standing by the inference's rule and by the
/// check's own.
#[test]
fn a_read_out_of_another_class_is_a_borrow_past_a_store_to_the_receiver() {
    assert_eq!(records_and_bears_out("reads_beside"), (true, true));
}

/// The receiver and the argument may be one instance, whose slot the store
/// replaces: the inference keeps the count, and the check refuses a record
/// that drops it.
#[test]
fn a_read_out_of_the_receivers_own_class_is_no_borrow_past_its_store() {
    assert_eq!(records_and_bears_out("reads_same"), (false, false));
}
