// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Shared helpers for the MIR tests.
//!
//! # Which assertion style to use
//!
//! - [`mir_snapshot_test`] — the *shape* of the lowered body is the claim: how
//!   many basic blocks exist, in what order they are emitted, which temps they
//!   use, how the terminators wire them together. It compares the whole
//!   pretty-printed body, so it is brittle on purpose: any lowering reorder
//!   breaks it, which is exactly the regression these tests exist to catch.
//!   When lowering legitimately changes, re-read the new shape and update the
//!   expectation — do not weaken the test into a substring check.
//! - [`mir_snapshot_contains_test`] — one targeted property of the printed body
//!   (a specific statement, cast, intrinsic, or terminator is present) where the
//!   surrounding shape is not part of the claim. Use it so the test does not
//!   accidentally re-assert unrelated lowering.
//! - A direct assertion over the [`Body`] returned by [`mir_lower_code`] — the
//!   property is not visible in the printed form (storage classes, launch
//!   arguments, declaration order) or is only expressible by walking the body.
//!
//! # What belongs in this file
//!
//! Lowering, snapshot comparison, and query primitives that walk a [`Body`].
//! Assertions belong in the tests, where the expectation is visible to the
//! reader: a helper that pairs [`mir_lower_code`] with a single `assert!` only
//! hides the expectation behind a name. A multi-assert routine used by exactly
//! one test file lives in that file, not here.

use miri::ast::literal::{IntegerLiteral, Literal};
use miri::ast::statement::{Statement as AstStatement, StatementKind as AstStatementKind};
use miri::ast::types::{Type, TypeKind};
use miri::error::lowering::LoweringError;
use miri::error::syntax::Span;
use miri::mir::compiler_intrinsics::{compiler_intrinsic, compiler_intrinsic_names};
use miri::mir::lowering::{lower_function, Lowered};
use miri::mir::rc::RcClassifier;
use miri::mir::symbol::RuntimeCallee;
use miri::mir::{
    ArgMode, Body, Constant, GpuIntrinsic, LocalDecl, Operand, Place, Rvalue, StatementKind,
    Terminator, TerminatorKind,
};
use miri::pipeline::Pipeline;
use miri::runtime_effects::{ParamUse, RuntimeEffect};
use miri::type_checker::TypeChecker;
use std::collections::HashMap;
use std::rc::Rc;

/// The reference-counting classifier of a program declaring class `name`
/// with a drop hook, for a hand-built body that holds one.
pub fn classifier_with_drop_hook(name: &str) -> RcClassifier {
    let source = format!(
        "class {name}\n    handle int\n    fn drop(self)\n        return\n\nfn main()\n    let x = 1\n"
    );
    mir_lower_code(&source).rc_classifier
}

pub fn mir_lower_code(source: &str) -> Body {
    mir_lower_main(source).body
}

/// Lower `main`, or the first function when there is none, with what its
/// lowering requests of the rest of the program.
pub fn mir_lower_main(source: &str) -> Lowered {
    let pipeline = Pipeline::new();
    let result = pipeline.frontend(source).expect("Frontend failed");

    let func_stmt = result
        .ast
        .body
        .iter()
        .find(|stmt| {
            if let AstStatementKind::FunctionDeclaration(func) = &stmt.node {
                func.name == "main"
            } else {
                false
            }
        })
        .or_else(|| {
            result
                .ast
                .body
                .iter()
                .find(|stmt| matches!(stmt.node, AstStatementKind::FunctionDeclaration(..)))
        })
        .expect("No function declaration found in source");

    lower_function(func_stmt, &result.type_checker, false, false).expect("Lowering failed")
}

/// The function `name` of `source`, type checked as a host program and
/// lowered as it is declared, or as a body running on a GPU (`on_gpu`): a
/// lowering seam the type checker does not reach, which refuses some of what
/// a GPU body is handed.
pub fn lower_named(source: &str, name: &str, on_gpu: bool) -> Body {
    lower_named_amended(source, (name, on_gpu), |_, _| {})
        .expect("Lowering failed")
        .body
}

/// [`lower_named`], with `amend` handed the type checker and the function's
/// declaration between checking and lowering: a seam for a record lowering
/// must refuse to disagree with. Answers lowering's own result.
pub fn lower_named_amended(
    source: &str,
    (name, on_gpu): (&str, bool),
    amend: impl FnOnce(&mut TypeChecker, &AstStatement),
) -> Result<Lowered, LoweringError> {
    let pipeline = Pipeline::new();
    let mut result = pipeline.frontend(source).expect("Frontend failed");
    let mut stmt = result
        .ast
        .body
        .iter()
        .find(|s| matches!(&s.node, AstStatementKind::FunctionDeclaration(f) if f.name == name))
        .unwrap_or_else(|| panic!("no function `{name}`"))
        .clone();
    if let AstStatementKind::FunctionDeclaration(decl) = &mut stmt.node {
        decl.properties.is_gpu |= on_gpu;
    }
    amend(&mut result.type_checker, &stmt);
    lower_function(&stmt, &result.type_checker, false, false)
}

/// One `out` argument as a call hands it over: the operand, the place its
/// value was copied from in the call's block, and the place the block the
/// call continues in first stores it back into.
pub struct OutHandover {
    pub operand: Place,
    pub copied_from: Option<Place>,
    pub stored_back_into: Option<Place>,
}

/// Every `out` argument of every call in `body`, in block order.
pub fn out_handovers(body: &Body) -> Vec<OutHandover> {
    let mut found = Vec::new();
    for block in &body.basic_blocks {
        let Some(TerminatorKind::Call {
            args,
            arg_modes,
            target,
            ..
        }) = block.terminator.as_ref().map(|t| &t.kind)
        else {
            continue;
        };
        for (arg, mode) in args.iter().zip(arg_modes) {
            let (ArgMode::Out, Operand::Copy(place) | Operand::Move(place)) = (mode, arg) else {
                continue;
            };
            let copied_from = block.statements.iter().rev().find_map(|s| match &s.kind {
                StatementKind::Assign(to, Rvalue::Use(Operand::Copy(from))) if to == place => {
                    Some(from.clone())
                }
                _ => None,
            });
            let stored_back_into = target
                .and_then(|t| body.basic_blocks[t.0].statements.first())
                .and_then(|s| match &s.kind {
                    StatementKind::Assign(to, Rvalue::Use(Operand::Copy(from)))
                        if from == place =>
                    {
                        Some(to.clone())
                    }
                    _ => None,
                });
            found.push(OutHandover {
                operand: place.clone(),
                copied_from,
                stored_back_into,
            });
        }
    }
    found
}

/// Normalize MIR output for comparison by trimming lines and removing empty lines.
fn normalize_mir_output(output: &str) -> String {
    output
        .lines()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Snapshot test for MIR lowering.
/// Compares the actual MIR output against expected output.
/// Both are normalized (trimmed, empty lines removed) before comparison.
pub fn mir_snapshot_test(source: &str, expected_mir: &str) {
    let body = mir_lower_code(source);
    let actual = format!("{}", body);
    let actual_normalized = normalize_mir_output(&actual);
    let expected_normalized = normalize_mir_output(expected_mir);

    if actual_normalized != expected_normalized {
        panic!(
            "\n\nMIR snapshot mismatch!\n\n\
             === SOURCE ===\n{}\n\n\
             === EXPECTED ===\n{}\n\n\
             === ACTUAL ===\n{}\n",
            source.trim(),
            expected_normalized,
            actual_normalized
        );
    }
}

/// Snapshot test that only checks if the actual MIR contains the expected substrings.
/// Useful for partial validation when full MIR is too verbose.
pub fn mir_snapshot_contains_test(source: &str, expected_fragments: &[&str]) {
    let body = mir_lower_code(source);
    let actual = format!("{}", body);

    for fragment in expected_fragments {
        assert!(
            actual.contains(fragment),
            "\n\nMIR missing expected fragment!\n\n\
             === SOURCE ===\n{}\n\n\
             === MISSING FRAGMENT ===\n{}\n\n\
             === ACTUAL MIR ===\n{}\n",
            source.trim(),
            fragment,
            actual
        );
    }
}

/// Checks that a declaration reaches MIR lowering without a frontend error.
///
/// Class and trait declarations lower no function body of their own, so
/// `tests/mir/class.rs` can only assert that they pass the frontend; the helper
/// makes that limit explicit at every call site.
pub fn mir_frontend_succeeds(source: &str) {
    let pipeline = Pipeline::new();
    pipeline.frontend(source).expect("Frontend should succeed");
}

pub fn local_decl<'a>(body: &'a Body, name: &str) -> Option<&'a LocalDecl> {
    body.local_decls
        .iter()
        .find(|d| d.name.as_deref() == Some(name))
}

pub fn find_local_idx(body: &Body, name: &str) -> Option<usize> {
    body.local_decls
        .iter()
        .position(|d| d.name.as_deref() == Some(name))
}

pub fn has_local(body: &Body, name: &str) -> bool {
    local_decl(body, name).is_some()
}

pub fn count_assignments(body: &Body, block_idx: usize) -> usize {
    body.basic_blocks[block_idx]
        .statements
        .iter()
        .filter(|s| matches!(&s.kind, StatementKind::Assign(..)))
        .count()
}

pub fn get_assignment_order(body: &Body, block_idx: usize) -> Vec<usize> {
    body.basic_blocks[block_idx]
        .statements
        .iter()
        .filter_map(|stmt| {
            if let StatementKind::Assign(place, _) = &stmt.kind {
                Some(place.local.0)
            } else {
                None
            }
        })
        .collect()
}

pub fn count_assignments_to(body: &Body, block_idx: usize, local_idx: usize) -> usize {
    body.basic_blocks[block_idx]
        .statements
        .iter()
        .filter(|s| {
            if let StatementKind::Assign(place, _) = &s.kind {
                place.local.0 == local_idx
            } else {
                false
            }
        })
        .count()
}

pub fn terminator_of(body: &Body, block_idx: usize) -> Option<&Terminator> {
    body.basic_blocks[block_idx].terminator.as_ref()
}

pub fn last_terminator(body: &Body) -> &Terminator {
    body.basic_blocks
        .last()
        .expect("No basic blocks")
        .terminator
        .as_ref()
        .expect("No terminator")
}

pub fn has_gpu_launch(body: &Body) -> bool {
    body.basic_blocks.iter().any(|bb| {
        bb.terminator
            .as_ref()
            .is_some_and(|t| matches!(t.kind, TerminatorKind::GpuLaunch { .. }))
    })
}

/// Buffer-argument count and per-argument read-only flags of the first
/// `GpuLaunch` terminator, or `None` when the body launches no kernel.
pub fn gpu_launch_buffer_args(body: &Body) -> Option<(usize, Vec<bool>)> {
    body.basic_blocks.iter().find_map(|bb| {
        if let Some(TerminatorKind::GpuLaunch { launch_args, .. }) =
            bb.terminator.as_ref().map(|t| &t.kind)
        {
            return Some((launch_args.len(), launch_args.arg_read_only().to_vec()));
        }
        None
    })
}

/// Whether the body assigns the given GPU intrinsic, matching the dimension of
/// the thread/block/grid intrinsics rather than only their variant.
pub fn has_gpu_intrinsic(body: &Body, expected: &GpuIntrinsic) -> bool {
    body.basic_blocks.iter().any(|bb| {
        bb.statements.iter().any(|stmt| {
            if let StatementKind::Assign(_, Rvalue::GpuIntrinsic(intrinsic)) = &stmt.kind {
                gpu_intrinsics_match(intrinsic, expected)
            } else {
                false
            }
        })
    })
}

fn gpu_intrinsics_match(actual: &GpuIntrinsic, expected: &GpuIntrinsic) -> bool {
    if std::mem::discriminant(actual) != std::mem::discriminant(expected) {
        return false;
    }
    match (actual, expected) {
        (GpuIntrinsic::ThreadIdx(a), GpuIntrinsic::ThreadIdx(b)) => a == b,
        (GpuIntrinsic::BlockIdx(a), GpuIntrinsic::BlockIdx(b)) => a == b,
        (GpuIntrinsic::BlockDim(a), GpuIntrinsic::BlockDim(b)) => a == b,
        (GpuIntrinsic::GridDim(a), GpuIntrinsic::GridDim(b)) => a == b,
        _ => true,
    }
}

pub fn make_int_const(val: i32) -> Operand {
    Operand::Constant(Box::new(Constant {
        span: Span::default(),
        ty: Type::new(TypeKind::Int, Span::default()),
        literal: Literal::Integer(IntegerLiteral::I32(val)),
    }))
}

pub fn make_string_const(val: &str) -> Operand {
    Operand::Constant(Box::new(Constant {
        span: Span::default(),
        ty: Type::new(TypeKind::String, Span::default()),
        literal: Literal::String(val.to_string()),
    }))
}

/// The callee for the runtime entry point `name` as a compiled program names
/// it: carrying the compiler's own record of it, or the record the stdlib's
/// `runtime` declaration states.
///
/// Panics when neither describes `name`; a test calling an entry point no
/// program could call states its record with [`runtime_callee_stating`].
pub fn runtime_callee(name: &str) -> RuntimeCallee {
    if let Some(intrinsic) = compiler_intrinsic(name) {
        return intrinsic.callee();
    }
    let effect = STDLIB_RUNTIME_EFFECTS.with(|declared| declared.get(name).cloned());
    match effect {
        Some(effect) => RuntimeCallee::new(name, effect),
        None => panic!("neither the compiler nor the stdlib describes `{name}`"),
    }
}

/// Every runtime entry point a compiled program can call, with its record:
/// the compiler's own, then the stdlib's, each sorted by name.
pub fn every_runtime_record() -> Vec<RuntimeCallee> {
    let mut declared: Vec<RuntimeCallee> = STDLIB_RUNTIME_EFFECTS.with(|declared| {
        (declared.iter())
            .map(|(name, effect)| RuntimeCallee::new(name, effect.clone()))
            .collect()
    });
    declared.sort_by(|a, b| a.name().cmp(b.name()));
    let mut owned: Vec<RuntimeCallee> = compiler_intrinsic_names().map(runtime_callee).collect();
    owned.sort_by(|a, b| a.name().cmp(b.name()));
    owned.extend(declared);
    owned
}

/// What every stdlib `runtime` declaration states, keyed by entry point.
pub fn declared_runtime_effects() -> HashMap<String, Rc<RuntimeEffect>> {
    STDLIB_RUNTIME_EFFECTS.with(HashMap::clone)
}

/// A callee for the runtime entry point `name`, doing what `params` say to
/// its arguments and handing back a value its caller owns.
pub fn runtime_callee_stating(name: &str, params: Vec<ParamUse>) -> RuntimeCallee {
    RuntimeCallee::new(name, Rc::new(RuntimeEffect::new(params)))
}

thread_local! {
    /// What every stdlib `runtime` declaration states, keyed by entry point.
    static STDLIB_RUNTIME_EFFECTS: HashMap<String, Rc<RuntimeEffect>> = stdlib_runtime_effects();
}

fn stdlib_runtime_effects() -> HashMap<String, Rc<RuntimeEffect>> {
    let source = "
use system.io
use system.time
use system.os
use system.process
use system.gpu
use system.text
use system.fs
use system.testing
use system.ops
use system.string
use system.collections.list
use system.collections.set
use system.collections.map
use system.collections.array
use system.collections.queue
use system.memory

fn main()
    return
";
    match Pipeline::new().frontend(source) {
        Ok(result) => result.type_checker.runtime_effects,
        Err(error) => panic!("the stdlib does not type-check: {error:?}"),
    }
}

/// `[elem; size]`, written at a span of its own so a round trip that keeps
/// spans shows.
pub fn constant_array_type(elem: TypeKind, size: i128) -> Type {
    use miri::ast::type_arguments::{type_argument, value_argument};
    let elem = type_argument(Type::new(elem, Span::new(5, 7)));
    Type::new(
        TypeKind::Array(Box::new(elem), Box::new(value_argument(size))),
        Span::new(2, 9),
    )
}

/// `(i8, f32)`, the element of [`pairs_table`].
pub fn i8_f32_pair() -> TypeKind {
    use miri::ast::type_arguments::type_arguments;
    TypeKind::Tuple(type_arguments([
        Type::new(TypeKind::I8, Span::new(1, 3)),
        Type::new(TypeKind::F32, Span::new(4, 6)),
    ]))
}

/// The constant table `[(1, 0.5), (-2, 2.0)]` of declared type
/// `[(i8, f32); 2]`.
pub fn pairs_table() -> miri::mir::ConstantTable {
    use miri::ast::literal::FloatLiteral;
    use miri::mir::ConstantLeaf;
    let pair = |int: i8, float: f32| {
        ConstantLeaf::Tuple(vec![
            ConstantLeaf::Scalar(Literal::Integer(IntegerLiteral::I8(int))),
            ConstantLeaf::Scalar(Literal::Float(FloatLiteral::F32(float.to_bits()))),
        ])
    };
    miri::mir::ConstantTable {
        ty: constant_array_type(i8_f32_pair(), 2),
        elements: vec![pair(1, 0.5), pair(-2, 2.0)],
    }
}

/// The constant table of `values` of declared type `[elem; values.len()]`,
/// each value a literal of the integer kind `elem`.
pub fn integer_table(elem: TypeKind, values: &[i128]) -> miri::mir::ConstantTable {
    use miri::mir::ConstantLeaf;
    let elements = (values.iter())
        .map(|value| {
            let literal = IntegerLiteral::from_type_kind(&elem, *value)
                .map_or(Literal::None, Literal::Integer);
            ConstantLeaf::Scalar(literal)
        })
        .collect();
    miri::mir::ConstantTable {
        ty: constant_array_type(elem, values.len() as i128),
        elements,
    }
}
