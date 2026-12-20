// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Tests for the check that a loop writing elements through its binding
//! walks a place nothing in the loop resizes or replaces. Each program is
//! lowered whole; a change the type checker would refuse is then injected
//! into the loop by hand, and the check has to find it.

use crate::mir::utils::{make_int_const, runtime_callee};
use miri::error::syntax::Span;
use miri::mir::verify::verify_walked_places;
use miri::mir::{
    BinOp, Body, Local, Operand, Place, PlaceElem, Rvalue, Statement, StatementKind, Terminator,
    TerminatorKind,
};
use miri::pipeline::Pipeline;
use miri::runtime_fns::rt;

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
fn calling_at_the_step(mut body: Body, index: Local, callee: &str, args: Vec<Operand>) -> Body {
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
    body.basic_blocks[block].terminator = Some(Terminator::runtime_call(
        Operand::runtime(runtime_callee(callee), Span::default()),
        args,
        Place::new(result),
        Some(target),
        Span::default(),
    ));
    body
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
