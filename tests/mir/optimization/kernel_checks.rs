// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Tests for the passes that write a device body's proven checks on its
//! MIR: the program's `+`, `-` and `*` whose result fits are spelled as
//! their fitting intrinsic in a kernel and nowhere else, and only those,
//! never as the wrapping arithmetic a program means to wrap.

use miri::ast::math_intrinsic::MathIntrinsic;
use miri::mir::optimization::kernel_checks::elide_kernel_overflow_checks;
use miri::mir::{BinOp, Body, ExecutionModel, Rvalue, StatementKind};
use miri::pipeline::Pipeline;

const SOURCE: &str = "
use system.gpu
use system.collections.array

fn scale(x int) int
    return x * 4

fn main()
    gpu var out = Array<int, 64>()
    gpu forall i in 0..64
        out[i] = i * 4 + i * 100000000
    let host = out
    println(f\"{host[1]} {scale(3)}\")
";

fn bodies() -> Vec<(String, Body)> {
    Pipeline::new()
        .get_gpu_program_in(SOURCE, false)
        .expect("the program lowers")
        .bodies
}

/// Every binary operator and math intrinsic `body` computes.
fn operators(body: &Body) -> (Vec<BinOp>, Vec<MathIntrinsic>) {
    let mut found = (Vec::new(), Vec::new());
    for statement in body.basic_blocks.iter().flat_map(|data| &data.statements) {
        let (StatementKind::Assign(_, rvalue) | StatementKind::Reassign(_, rvalue)) =
            &statement.kind
        else {
            continue;
        };
        match rvalue {
            Rvalue::BinaryOp(op, ..) => found.0.push(*op),
            Rvalue::MathIntrinsic(intrinsic, _) => found.1.push(*intrinsic),
            _ => {}
        }
    }
    found
}

#[test]
fn test_a_kernel_product_that_fits_is_spelled_fitting_and_one_that_may_not_is_kept() {
    let bodies = bodies();
    let (_, kernel) = (bodies.iter())
        .find(|(_, body)| body.execution_model == ExecutionModel::GpuKernel)
        .expect("a kernel");
    let (binary, intrinsics) = operators(kernel);
    assert_eq!(
        binary.iter().filter(|op| **op == BinOp::Mul).count(),
        1,
        "{kernel}"
    );
    assert!(binary.contains(&BinOp::Add), "{kernel}");
    assert_eq!(
        (intrinsics.iter())
            .filter(|intrinsic| **intrinsic == MathIntrinsic::FittingMul)
            .count(),
        1,
        "{kernel}"
    );
}

#[test]
fn test_a_host_product_is_left_checked() {
    let mut bodies = bodies();
    let (_, scale) = (bodies.iter_mut())
        .find(|(name, _)| name.contains("scale"))
        .expect("the host function");
    assert!(!elide_kernel_overflow_checks(scale));
    assert!(operators(scale).0.contains(&BinOp::Mul), "{scale}");
}
