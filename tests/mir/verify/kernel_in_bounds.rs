// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Tests for the check that every index a device body marks proven lies
//! inside the fixed-size array it indexes. The marks the passes made verify
//! clean; a mark forged onto an index that may leave its array, or one left
//! standing after the guard that proved it is widened, is flagged.

use miri::ast::literal::{IntegerLiteral, Literal};
use miri::mir::place::PlaceContext;
use miri::mir::proven_indexes::{mark_in_bounds, proven_indexes};
use miri::mir::verify::verify_in_bounds;
use miri::mir::visitor::Visitor;
use miri::mir::{
    BasicBlock, BinOp, Body, Bounds, ExecutionModel, InBounds, Local, Operand, Place, PlaceElem,
    Rvalue, StatementKind,
};
use miri::pipeline::Pipeline;

/// The kernel `main` launches over `0..count`, storing `value` into each
/// element `i` of a 64-element buffer read through `src`.
fn kernel(value: &str, count: u32) -> Body {
    let source = format!(
        "
use system.gpu
use system.collections.array

fn main()
    gpu var out = Array<i32, 64>()
    gpu let src = Array<i32, 64>()
    gpu forall i in 0..{count}
        out[i] = {value}
    let host = out
    println(f\"{{host[0]}}\")
"
    );
    let program = Pipeline::new()
        .get_gpu_program_in(&source, false)
        .expect("the program lowers");
    let (_, body) = (program.bodies.into_iter())
        .find(|(_, body)| body.execution_model == ExecutionModel::GpuKernel)
        .expect("the program launches a kernel");
    body
}

/// Every index the body checks, where it stands.
#[derive(Default)]
struct CheckedIndexes {
    found: Vec<(BasicBlock, Local, Local)>,
}

impl Visitor for CheckedIndexes {
    fn visit_place(&mut self, place: &Place, _context: PlaceContext, location: BasicBlock) {
        if let Some(PlaceElem::Index(index, Bounds::Checked)) = place.projection.first() {
            self.found.push((location, place.local, *index));
        }
    }
}

/// `body` with every index it checks forged proven.
fn forged(mut body: Body) -> Body {
    let mut sites = Vec::new();
    for (block, data) in body.basic_blocks.iter().enumerate() {
        for (position, statement) in data.statements.iter().enumerate() {
            let mut checked = CheckedIndexes::default();
            checked.visit_statement(BasicBlock(block), statement);
            sites.extend(
                checked
                    .found
                    .into_iter()
                    .map(|(_, collection, index)| InBounds {
                        block: BasicBlock(block),
                        position,
                        collection,
                        index,
                    }),
            );
        }
    }
    assert!(!sites.is_empty(), "the kernel checks an index");
    for site in sites {
        assert!(mark_in_bounds(&mut body, site));
    }
    body
}

fn messages(body: &Body) -> Vec<String> {
    verify_in_bounds(body)
        .into_iter()
        .map(|violation| violation.message)
        .collect()
}

#[test]
fn test_the_marks_the_passes_made_have_no_violation() {
    let body = kernel("src[i % 8 * 8 + 7]", 64);
    assert_eq!(proven_indexes(&body).len(), 2, "{body}");
    assert_eq!(messages(&body), Vec::<String>::new());
}

#[test]
fn test_a_mark_on_an_index_one_past_the_end_is_flagged() {
    let found = messages(&forged(kernel("src[i + 1]", 64)));
    assert!(
        found
            .iter()
            .any(|m| m.contains("may hold 1 to 64") && m.contains("64 elements")),
        "{found:?}"
    );
}

#[test]
fn test_a_mark_on_an_index_read_from_memory_is_flagged() {
    let found = messages(&forged(kernel("src[src[i] as int]", 64)));
    assert!(found.iter().any(|m| m.contains("may hold")), "{found:?}");
}

/// The launch guard widened past the buffer after the marks were made:
/// the marks it proved no longer hold.
#[test]
fn test_a_mark_left_after_its_guard_is_widened_is_flagged() {
    let mut body = kernel("src[i]", 64);
    assert!(!proven_indexes(&body).is_empty(), "{body}");
    let guard = (body.basic_blocks.iter_mut())
        .flat_map(|data| data.statements.iter_mut())
        .find_map(|statement| match &mut statement.kind {
            StatementKind::Assign(_, Rvalue::BinaryOp(BinOp::Lt, _, bound)) => Some(bound),
            _ => None,
        })
        .expect("the launch guards its threads");
    let Operand::Constant(constant) = &mut **guard else {
        panic!("the guard compares with a constant");
    };
    constant.literal = Literal::Integer(IntegerLiteral::I64(65));
    let found = messages(&body);
    assert!(
        found.iter().any(|m| m.contains("may hold 0 to 64")),
        "{found:?}"
    );
}
