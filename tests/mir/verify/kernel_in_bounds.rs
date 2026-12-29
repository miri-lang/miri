// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Tests for the check that every index a device body marks proven lies
//! inside the fixed-size array it indexes, and that every operation it
//! spells as fitting keeps its result inside the values the device computes
//! it in. The marks the passes made verify clean; a mark forged onto an
//! index that may leave its array or a product that may overflow, or one
//! left standing after the guard that proved it is widened, is flagged. The
//! wrapping arithmetic a program or lowering writes is not judged.

use miri::ast::literal::{IntegerLiteral, Literal};
use miri::mir::place::PlaceContext;
use miri::mir::proven_indexes::{mark_in_bounds, proven_indexes};
use miri::mir::verify::{verify_in_bounds, verify_kernel_fitting};
use miri::mir::visitor::Visitor;
use miri::mir::{
    BasicBlock, BinOp, Body, Bounds, ExecutionModel, InBounds, Local, MathIntrinsic, Operand,
    Place, PlaceElem, Rvalue, StatementKind,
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
    launched_kernel(&source)
}

/// The kernel the program `source` launches.
fn launched_kernel(source: &str) -> Body {
    let program = Pipeline::new()
        .get_gpu_program_in(source, false)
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

/// Every product `body` computes, by the operator or an intrinsic.
fn products(body: &Body) -> Vec<Rvalue> {
    (body.basic_blocks.iter())
        .flat_map(|data| &data.statements)
        .filter_map(|statement| match &statement.kind {
            StatementKind::Assign(_, rvalue) | StatementKind::Reassign(_, rvalue) => match rvalue {
                Rvalue::BinaryOp(BinOp::Mul, ..)
                | Rvalue::MathIntrinsic(
                    MathIntrinsic::WrappingMul | MathIntrinsic::FittingMul,
                    _,
                ) => Some(rvalue.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// `body` with every product it computes, checked or wrapping, forged
/// fitting.
fn forged_fitting(mut body: Body) -> Body {
    let mut forged = 0;
    for statement in body
        .basic_blocks
        .iter_mut()
        .flat_map(|data| &mut data.statements)
    {
        let (StatementKind::Assign(_, rvalue) | StatementKind::Reassign(_, rvalue)) =
            &mut statement.kind
        else {
            continue;
        };
        let operands = match rvalue {
            Rvalue::BinaryOp(BinOp::Mul, lhs, rhs) => vec![(**lhs).clone(), (**rhs).clone()],
            Rvalue::MathIntrinsic(MathIntrinsic::WrappingMul, operands) => operands.clone(),
            _ => continue,
        };
        *rvalue = Rvalue::MathIntrinsic(MathIntrinsic::FittingMul, operands);
        forged += 1;
    }
    assert!(forged > 0, "the kernel computes a product: {body}");
    body
}

fn fitting_messages(body: &Body) -> Vec<String> {
    verify_kernel_fitting(body)
        .into_iter()
        .map(|violation| violation.message)
        .collect()
}

#[test]
fn test_the_fitting_marks_the_pass_made_have_no_violation() {
    let body = kernel("(i * 4 + 7) as i32", 64);
    let fitting = (products(&body).into_iter())
        .filter(|rvalue| matches!(rvalue, Rvalue::MathIntrinsic(MathIntrinsic::FittingMul, _)))
        .count();
    assert_eq!(fitting, 1, "{body}");
    assert_eq!(fitting_messages(&body), Vec::<String>::new());
}

#[test]
fn test_a_fitting_mark_on_a_product_that_may_overflow_is_flagged() {
    let body = kernel("(i * 100000000) as i32", 64);
    assert_eq!(fitting_messages(&body), Vec::<String>::new(), "{body}");
    let found = fitting_messages(&forged_fitting(body));
    assert!(
        found.iter().any(|m| m.contains("may be 0 to 6300000000")),
        "{found:?}"
    );
}

/// A program's `wrapping_mul` means to wrap: it is not judged, though the
/// same product marked fitting is.
#[test]
fn test_a_wrapping_product_a_program_writes_is_not_judged() {
    let body = launched_kernel(
        "
use system.gpu
use system.math
use system.collections.array

fn main()
    gpu var out = Array<int, 64>()
    gpu forall i in 0..64
        out[i] = wrapping_mul(i, 100000000)
    let host = out
    println(f\"{host[1]}\")
",
    );
    assert!(
        (products(&body).iter())
            .any(|rvalue| matches!(rvalue, Rvalue::MathIntrinsic(MathIntrinsic::WrappingMul, _))),
        "{body}"
    );
    assert_eq!(fitting_messages(&body), Vec::<String>::new(), "{body}");
    let found = fitting_messages(&forged_fitting(body));
    assert!(
        found.iter().any(|m| m.contains("recorded to fit")),
        "{found:?}"
    );
}

/// A loop over a runtime range numbers its threads by lowering's own
/// wrapping arithmetic over a grid no compile-time bound limits: it is not
/// judged, though the same product marked fitting is.
#[test]
fn test_lowering_wrapping_thread_index_is_not_judged() {
    let body = launched_kernel(
        "
use system.gpu
use system.collections.array

fn main()
    gpu var out = Array<int, 64>()
    var n = 64
    gpu forall i in 0..n
        out[i] = 1
    let host = out
    println(f\"{host[1]}\")
",
    );
    assert!(
        (products(&body).iter())
            .any(|rvalue| matches!(rvalue, Rvalue::MathIntrinsic(MathIntrinsic::WrappingMul, _))),
        "{body}"
    );
    assert_eq!(fitting_messages(&body), Vec::<String>::new(), "{body}");
    let found = fitting_messages(&forged_fitting(body));
    assert!(
        found.iter().any(|m| m.contains("recorded to fit")),
        "{found:?}"
    );
}
