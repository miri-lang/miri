// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Tests for the check that a loop writing elements through its binding
//! walks a place nothing in the loop resizes or replaces. Each program is
//! lowered whole; a change the type checker would refuse is then injected
//! into the loop by hand, and the check has to find it.

use crate::mir::utils::{make_int_const, runtime_callee, runtime_callee_stating};
use miri::error::syntax::Span;
use miri::mir::block::BasicBlock;
use miri::mir::symbol::Symbol;
use miri::mir::verify::verify_walked_places;
use miri::mir::{
    AggregateKind, ArgMode, BinOp, Body, CallFlags, Local, Operand, Place, PlaceElem, Rvalue,
    Statement, StatementKind, Terminator, TerminatorKind,
};
use miri::pipeline::Pipeline;
use miri::runtime_effects::ParamUse;
use miri::runtime_fns::rt;
use miri::type_checker::ModuleId;

/// The lowered `main` of `source`, after every pass reference counting runs.
fn main_of(source: &str) -> Body {
    let (bodies, _) = Pipeline::new()
        .get_mir_program_with_rc(source)
        .expect("the program should compile");
    (bodies.into_iter())
        .find(|(name, _)| name.ends_with("main"))
        .map(|(_, body)| body)
        .expect("the program has a main")
}

const ASSIGNING: &str = "use system.collections.list\nfn main()\n    var xs = List([1, 2, 3])\n    for x in xs\n        x += 1\n    println(f\"{xs[0]}\")\n";

const NESTED: &str = "use system.collections.list\nfn main()\n    var g = List([List([1, 2]), List([3])])\n    for row in g\n        for x in row\n            x *= 2\n    println(f\"{g[0][0]}\")\n";

const SORTING: &str = "use system.collections.list\nfn sorted(start [[int]]) [[int]]\n    var g = start\n    for row in g\n        row.sort()\n    return g\nfn main()\n    println(f\"{sorted(List([List([2, 1])]))[0][0]}\")\n";

/// The local the program names `name`.
fn named(body: &Body, name: &str) -> Local {
    (body.local_decls.iter().enumerate())
        .find(|(_, decl)| decl.name.as_deref() == Some(name))
        .map(|(index, _)| Local(index))
        .unwrap_or_else(|| panic!("no local named {name}:\n{body}"))
}

/// The locals lowering marks as the index a loop writing through its
/// binding counts by.
fn walking_indexes(body: &Body) -> Vec<Local> {
    (body.local_decls.iter().enumerate())
        .filter(|(_, decl)| decl.is_walking_index)
        .map(|(index, _)| Local(index))
        .collect()
}

/// The place a statement of `body` writes by `index`, cut before that index:
/// the place the loop counting by it walks.
fn walked_by(body: &Body, index: Local) -> Place {
    (body.basic_blocks.iter().flat_map(|data| &data.statements))
        .find_map(|statement| {
            let (StatementKind::Assign(dest, _) | StatementKind::Reassign(dest, _)) =
                &statement.kind
            else {
                return None;
            };
            let cut = (dest.projection.iter())
                .position(|step| matches!(step, PlaceElem::Index(local, _) if *local == index))?;
            Some(Place {
                local: dest.local,
                projection: dest.projection[..cut].to_vec(),
            })
        })
        .unwrap_or_else(|| panic!("nothing written by {index}:\n{body}"))
}

/// The block holding the statement that adds one to `index`.
fn step_block(body: &Body, index: Local) -> usize {
    (body.basic_blocks.iter().enumerate())
        .find(|(_, data)| {
            data.statements.iter().any(|statement| {
                matches!(
                    &statement.kind,
                    StatementKind::Assign(dest, Rvalue::BinaryOp(BinOp::Add, ..))
                        | StatementKind::Reassign(dest, Rvalue::BinaryOp(BinOp::Add, ..))
                        if *dest == Place::new(index)
                )
            })
        })
        .map(|(block, _)| block)
        .unwrap_or_else(|| panic!("no step of {index}:\n{body}"))
}

/// `body` with the block stepping `index` calling `callee` on `args`
/// before it jumps on, its result stored into a fresh int.
fn calling_at_the_step(body: Body, index: Local, callee: &str, args: Vec<Operand>) -> Body {
    let callee = runtime_callee(callee);
    ending_the_step_with(body, index, |target, result| {
        Terminator::runtime_call(
            Operand::runtime(callee, Span::default()),
            args,
            result,
            Some(target),
            Span::default(),
        )
    })
}

/// `body` with the block stepping `index` ending in the call `call` makes
/// of the block it jumps on to and a fresh int to store its result into.
fn ending_the_step_with(
    mut body: Body,
    index: Local,
    call: impl FnOnce(BasicBlock, Place) -> Terminator,
) -> Body {
    let block = step_block(&body, index);
    let target = match body.basic_blocks[block]
        .terminator
        .as_ref()
        .map(|t| &t.kind)
    {
        Some(TerminatorKind::Goto { target }) => *target,
        other => panic!("the step block ends in {other:?}"),
    };
    let result = body.new_local(miri::mir::LocalDecl::new(
        miri::ast::types::Type::new(miri::ast::types::TypeKind::Int, Span::default()),
        Span::default(),
    ));
    body.basic_blocks[block].terminator = Some(call(target, Place::new(result)));
    body
}

/// A call to a function of the program handed `args` as `arg_modes` say,
/// with `flags`, storing its result into `destination` unless the call is
/// given one of its own.
fn program_call(
    (args, arg_modes): (Vec<Operand>, Vec<ArgMode>),
    flags: CallFlags,
    destination: Option<Place>,
) -> impl FnOnce(BasicBlock, Place) -> Terminator {
    move |target, result| {
        let kind = TerminatorKind::Call {
            func: Operand::function(
                Symbol::declared_function(&ModuleId::Program, "touch"),
                Span::default(),
            ),
            args,
            arg_modes,
            arg_handles: Vec::new(),
            flags,
            destination: destination.unwrap_or(result),
            target: Some(target),
        };
        Terminator::new(kind, Span::default())
    }
}

/// What the check reports of `ASSIGNING` once the block stepping its loop
/// ends in the call `call` builds from the walked list.
fn reported_with(
    call: impl FnOnce(Place) -> Box<dyn FnOnce(BasicBlock, Place) -> Terminator>,
) -> Vec<String> {
    let body = main_of(ASSIGNING);
    let index = walking_indexes(&body)[0];
    let xs = Place::new(named(&body, "xs"));
    let changed = ending_the_step_with(body, index, call(xs));
    messages(&changed)
}

fn messages(body: &Body) -> Vec<String> {
    verify_walked_places(body)
        .into_iter()
        .map(|violation| violation.message)
        .collect()
}

#[test]
fn a_loop_assigning_its_binding_counts_by_a_walking_index() {
    let body = main_of(ASSIGNING);
    assert_eq!(walking_indexes(&body).len(), 1, "{body}");
    assert_eq!(messages(&body), Vec::<String>::new(), "{body}");
}

#[test]
fn a_loop_only_reading_its_binding_counts_by_no_walking_index() {
    let body = main_of(
        "use system.collections.list\nfn main()\n    var xs = List([1, 2, 3])\n    var total = 0\n    for x in xs\n        total += x\n    println(f\"{total}\")\n",
    );
    assert_eq!(walking_indexes(&body), Vec::<Local>::new(), "{body}");
}

#[test]
fn a_nested_loop_and_the_copies_its_writes_make_change_no_walked_place() {
    let body = main_of(NESTED);
    assert_eq!(walking_indexes(&body).len(), 2, "{body}");
    assert_eq!(messages(&body), Vec::<String>::new(), "{body}");
}

#[test]
fn a_loop_whose_method_writes_each_row_changes_no_walked_place() {
    let (bodies, _) = Pipeline::new()
        .get_mir_program_with_rc(SORTING)
        .expect("the program should compile");
    let body = (bodies.into_iter())
        .find(|(name, _)| name.ends_with(".sorted"))
        .map(|(_, body)| body)
        .expect("the program has sorted");
    assert_eq!(messages(&body), Vec::<String>::new(), "{body}");
}

#[test]
fn a_push_onto_the_walked_list_inside_the_loop_is_flagged() {
    let body = main_of(ASSIGNING);
    let index = walking_indexes(&body)[0];
    let xs = named(&body, "xs");
    let pushed = calling_at_the_step(
        body,
        index,
        rt::LIST_PUSH,
        vec![Operand::Copy(Place::new(xs)), make_int_const(4)],
    );
    let found = messages(&pushed);
    assert!(
        found
            .iter()
            .any(|message| message.contains("writes in place")),
        "{found:?}\n{pushed}"
    );
}

#[test]
fn a_push_onto_the_row_an_inner_loop_walks_is_flagged() {
    let body = main_of(NESTED);
    let inner = *walking_indexes(&body).last().expect("two walking indexes");
    let row = walked_by(&body, inner);
    let pushed = calling_at_the_step(
        body,
        inner,
        rt::LIST_PUSH,
        vec![Operand::Copy(row), make_int_const(4)],
    );
    let found = messages(&pushed);
    assert!(
        found
            .iter()
            .any(|message| message.contains("writes in place")),
        "{found:?}\n{pushed}"
    );
}

#[test]
fn replacing_the_walked_list_inside_the_loop_is_flagged() {
    let mut body = main_of(ASSIGNING);
    let index = walking_indexes(&body)[0];
    let xs = named(&body, "xs");
    let block = step_block(&body, index);
    let spare = (body.local_decls.iter().enumerate())
        .find(|(local, decl)| *local != xs.0 && decl.ty == body.local_decls[xs.0].ty)
        .map(|(local, _)| Local(local))
        .expect("a second list local");
    body.basic_blocks[block].statements.push(Statement {
        kind: StatementKind::Assign(
            Place::new(xs),
            Rvalue::Use(Operand::Copy(Place::new(spare))),
        ),
        span: Span::default(),
    });
    let found = messages(&body);
    assert!(
        found.iter().any(|message| message.contains("replaces")),
        "{found:?}\n{body}"
    );
}

#[test]
fn handing_the_walked_list_out_to_a_call_is_flagged() {
    let found = reported_with(|xs| {
        Box::new(program_call(
            (vec![Operand::Copy(xs)], vec![ArgMode::Out]),
            CallFlags::default(),
            None,
        ))
    });
    assert!(
        found.iter().any(|message| message.contains("hands `out`")),
        "{found:?}"
    );
}

#[test]
fn moving_the_walked_list_into_a_call_is_flagged() {
    let found = reported_with(|xs| {
        Box::new(program_call(
            (vec![Operand::Move(xs)], vec![ArgMode::Owned]),
            CallFlags::default(),
            None,
        ))
    });
    assert!(
        found.iter().any(|message| message.contains("moves away")),
        "{found:?}"
    );
}

#[test]
fn a_call_writing_the_walked_list_as_its_receiver_is_flagged() {
    let writes_receiver = CallFlags {
        unique_receiver: true,
        ..CallFlags::default()
    };
    let found = reported_with(|xs| {
        Box::new(program_call(
            (vec![Operand::Copy(xs)], vec![ArgMode::Borrowed]),
            writes_receiver,
            None,
        ))
    });
    assert!(
        found
            .iter()
            .any(|message| message.contains("writes the receiver")),
        "{found:?}"
    );
}

#[test]
fn a_call_reading_the_walked_list_changes_nothing() {
    let found = reported_with(|xs| {
        Box::new(program_call(
            (vec![Operand::Copy(xs)], vec![ArgMode::Borrowed]),
            CallFlags::default(),
            None,
        ))
    });
    assert_eq!(found, Vec::<String>::new());
}

#[test]
fn a_runtime_entry_point_overwriting_the_walked_list_is_flagged() {
    let found = reported_with(|xs| {
        let callee = runtime_callee_stating("overwrite_value", vec![ParamUse::Overwrites]);
        Box::new(move |target, result| {
            Terminator::runtime_call(
                Operand::runtime(callee, Span::default()),
                vec![Operand::Copy(xs)],
                result,
                Some(target),
                Span::default(),
            )
        })
    });
    assert!(
        found.iter().any(|message| message.contains("overwrites")),
        "{found:?}"
    );
}

#[test]
fn storing_a_call_result_into_the_walked_list_is_flagged() {
    let found = reported_with(|xs| {
        Box::new(program_call(
            (Vec::new(), Vec::new()),
            CallFlags::default(),
            Some(xs),
        ))
    });
    assert!(
        found
            .iter()
            .any(|message| message.contains("stores a result into")),
        "{found:?}"
    );
}

const THROUGH_AN_ENTRY: &str = "use system.collections.list\nfn main()\n    var m = {\"a\": List([1, 2]), \"b\": List([3])}\n    for k, v in m\n        for x in v\n            x *= 2\n    println(f\"{m['a'][0]}\")\n";

/// `THROUGH_AN_ENTRY` with the block stepping its inner loop calling the
/// map entry point `callee` on the map, the loop's key and `rest`.
fn calling_on_the_walked_entry(callee: &str, rest: impl FnOnce(&Body) -> Vec<Operand>) -> Body {
    let body = main_of(THROUGH_AN_ENTRY);
    let index = walking_indexes(&body)[0];
    let map = Operand::Copy(Place::new(named(&body, "m")));
    let key = Operand::Copy(Place::new(named(&body, "k")));
    let args = [vec![map, key], rest(&body)].concat();
    calling_at_the_step(body, index, callee, args)
}

#[test]
fn a_loop_walking_a_list_through_a_map_entry_changes_no_walked_place() {
    let body = main_of(THROUGH_AN_ENTRY);
    assert_eq!(walking_indexes(&body).len(), 1, "{body}");
    assert_eq!(messages(&body), Vec::<String>::new(), "{body}");
}

/// The list walked lies in a struct the map holds in place: making it the
/// entry's own before the loop writes it puts the struct back into the map.
#[test]
fn a_loop_walking_a_list_in_a_struct_a_map_holds_changes_no_walked_place() {
    let body = main_of("use system.collections.list\nstruct Q\n    xs [int]\nfn main()\n    var m = {\"a\": Q(xs: List([1, 2]))}\n    for k, v in m\n        for x in v.xs\n            x *= 2\n    println(f\"{m['a'].xs[0]}\")\n");
    assert_eq!(walking_indexes(&body).len(), 1, "{body}");
    assert_eq!(messages(&body), Vec::<String>::new(), "{body}");
}

#[test]
fn storing_another_list_under_the_walked_entry_is_flagged() {
    // Any value but a copy of the entry itself replaces the list walked.
    let stored = calling_on_the_walked_entry(rt::MAP_SET, |_| vec![make_int_const(7)]);
    let found = messages(&stored);
    assert!(
        found
            .iter()
            .any(|message| message.contains("writes in place")),
        "{found:?}\n{stored}"
    );
}

#[test]
fn removing_the_walked_entry_inside_the_loop_is_flagged() {
    let removed = calling_on_the_walked_entry(rt::MAP_REMOVE, |_| Vec::new());
    let found = messages(&removed);
    assert!(
        found
            .iter()
            .any(|message| message.contains("writes in place")),
        "{found:?}\n{removed}"
    );
}

const THROUGH_A_PAYLOAD: &str = "use system.collections.list\nstruct Leaf\n    values [int]\nstruct Holder\n    child Leaf?\nfn main()\n    var h = Holder(child: Leaf(values: List([1, 2])))\n    match h.child\n        Some(var x)\n            for v in x.values\n                v = v * 10\n        None: println(\"none\")\n    if let Some(x) = h.child\n        println(f\"{x.values[0]}\")\n";

/// The first local `body` declares at the type spelled `spelling` that the
/// program does not name: a temporary lowering made.
fn temporary_at(body: &Body, spelling: &str) -> Local {
    (body.local_decls.iter().enumerate())
        .find(|(_, decl)| decl.name.is_none() && decl.ty.kind.to_string() == spelling)
        .map(|(local, _)| Local(local))
        .unwrap_or_else(|| panic!("no temporary at {spelling}:\n{body}"))
}

/// The type of the optional the first `Some(..)` `body` builds is built at.
fn built_optional_type(body: &Body) -> miri::ast::types::Type {
    (body.basic_blocks.iter().flat_map(|data| &data.statements))
        .find_map(|statement| {
            let (StatementKind::Assign(_, rvalue) | StatementKind::Reassign(_, rvalue)) =
                &statement.kind
            else {
                return None;
            };
            let Rvalue::Aggregate(AggregateKind::Option(ty), _) = rvalue else {
                return None;
            };
            Some(ty.clone())
        })
        .unwrap_or_else(|| panic!("no Some built:\n{body}"))
}

/// `THROUGH_A_PAYLOAD` with the block stepping its loop storing, into the
/// optional whose payload holds the list the loop walks, `Some` of the local
/// `held` declares and fills from the walked place, after what it fills it
/// with.
fn storing_some_into_the_walked_optional(
    held: impl FnOnce(&mut Body, &Place) -> (Local, Vec<Statement>),
) -> Body {
    let mut body = main_of(THROUGH_A_PAYLOAD);
    let index = walking_indexes(&body)[0];
    let walked = walked_by(&body, index);
    let optional = Place {
        local: walked.local,
        projection: walked.projection[..walked.projection.len() - 2].to_vec(),
    };
    let built = AggregateKind::Option(built_optional_type(&body));
    let (stored, mut statements) = held(&mut body, &walked);
    statements.push(Statement {
        kind: StatementKind::Reassign(
            optional,
            Rvalue::Aggregate(built, vec![Operand::Move(Place::new(stored))]),
        ),
        span: Span::default(),
    });
    let block = step_block(&body, index);
    body.basic_blocks[block].statements.extend(statements);
    body
}

#[test]
fn a_copy_of_the_payload_written_back_as_some_changes_no_walked_place() {
    let body = main_of(THROUGH_A_PAYLOAD);
    assert_eq!(walking_indexes(&body).len(), 1, "{body}");
    assert_eq!(messages(&body), Vec::<String>::new(), "{body}");
}

#[test]
fn storing_another_leaf_as_some_into_the_walked_optional_is_flagged() {
    // The leaf built before the loop is no copy of the payload the loop walks
    // a list of, so storing it replaces the list walked.
    let replaced =
        storing_some_into_the_walked_optional(|body, _| (temporary_at(body, "Leaf"), Vec::new()));
    let found = messages(&replaced);
    assert!(
        found.iter().any(|message| message.contains("replaces")),
        "{found:?}\n{replaced}"
    );
}

#[test]
fn storing_the_walked_list_as_some_into_the_walked_optional_is_flagged() {
    // The walked list moved out and stored as the payload holding it is a
    // copy of the list, not of the payload, and replaces what the optional
    // held.
    let replaced = storing_some_into_the_walked_optional(|body, walked| {
        let ty = body.local_decls[temporary_at(body, "List(int)").0]
            .ty
            .clone();
        let moved = body.new_local(miri::mir::LocalDecl::new(ty, Span::default()));
        let take = Statement {
            kind: StatementKind::Assign(
                Place::new(moved),
                Rvalue::Use(Operand::Move(walked.clone())),
            ),
            span: Span::default(),
        };
        (moved, vec![take])
    });
    let found = messages(&replaced);
    assert!(
        found.iter().any(|message| message.contains("replaces")),
        "{found:?}\n{replaced}"
    );
}
