// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A constant table read into an array local of a kernel renders as the
//! same WGSL constant expression the array built from its constants does,
//! each scalar at the element type of the local it is read into; a leaf no
//! WGSL array constructor holds is refused rather than rendered in part.

use crate::mir::utils::{constant_array_type, integer_table};
use miri::ast::literal::{FloatLiteral, IntegerLiteral, Literal};
use miri::ast::types::{Type, TypeKind};
use miri::codegen::backend::Backend;
use miri::codegen::wgsl::{WgslBackend, WgslOptions};
use miri::error::syntax::Span;
use miri::mir::backend::{BackendMetadata, GpuBodyMetadata};
use miri::mir::{
    AggregateKind, BasicBlockData, Body, ConstantLeaf, ConstantTable, ExecutionModel, LocalDecl,
    Operand, Place, Rvalue, Statement, StatementKind, Terminator, TerminatorKind,
};
use std::rc::Rc;

fn span() -> Span {
    Span::new(0, 0)
}

/// A kernel whose one local, of type `array`, is assigned `value`.
fn kernel_reading(array: Type, value: Rvalue) -> Body {
    let mut body = Body::new(0, span(), ExecutionModel::GpuKernel);
    body.local_decls
        .push(LocalDecl::new(Type::new(TypeKind::Void, span()), span()));
    let table = body.new_local(LocalDecl::new(array, span()));
    body.backend_metadata = Some(BackendMetadata::Gpu(GpuBodyMetadata {
        workgroup_size: Some([1, 1, 1]),
        grid_size: None,
        logical_extent: None,
        required_capabilities: Vec::new(),
        is_frame_step: false,
    }));
    let mut block = BasicBlockData::new(None);
    block.statements.push(Statement {
        kind: StatementKind::Assign(Place::new(table), value),
        span: span(),
    });
    block.terminator = Some(Terminator::new(TerminatorKind::Return, span()));
    body.basic_blocks.push(block);
    body
}

fn compile(body: &Body) -> Result<String, String> {
    let artifact = WgslBackend
        .compile(&[("k", body)], &WgslOptions::default())
        .map_err(|error| format!("{error:?}"))?;
    String::from_utf8(artifact.bytes).map_err(|error| error.to_string())
}

/// The kernel reading `table`, and the one building the same array from
/// its leaves as constants of the element type.
fn table_and_array_kernels(table: ConstantTable, elem: TypeKind) -> (Body, Body) {
    let constants = (table.elements.iter())
        .map(|leaf| {
            let ConstantLeaf::Scalar(literal) = leaf else {
                panic!("a scalar table: {leaf:?}");
            };
            Operand::Constant(Box::new(miri::mir::Constant {
                span: span(),
                ty: Type::new(elem.clone(), span()),
                literal: literal.clone(),
            }))
        })
        .collect();
    let array = kernel_reading(
        table.ty.clone(),
        Rvalue::Aggregate(AggregateKind::Array, constants),
    );
    let read = kernel_reading(table.ty.clone(), Rvalue::ConstantTable(Rc::new(table)));
    (read, array)
}

fn float_table(elem: TypeKind, values: &[f32]) -> ConstantTable {
    ConstantTable {
        ty: constant_array_type(elem, values.len() as i128),
        elements: (values.iter())
            .map(|value| ConstantLeaf::Scalar(Literal::Float(FloatLiteral::F32(value.to_bits()))))
            .collect(),
    }
}

#[test]
fn a_constant_table_renders_as_the_array_built_from_its_constants() {
    let tables = [
        (integer_table(TypeKind::I32, &[3, -4, 5]), TypeKind::I32),
        (integer_table(TypeKind::U32, &[0, 7]), TypeKind::U32),
        (
            float_table(TypeKind::F32, &[0.5, -1.25, 2.0]),
            TypeKind::F32,
        ),
    ];
    for (table, elem) in tables {
        let (read, array) = table_and_array_kernels(table, elem);
        let built = compile(&array).expect("the array kernel compiles");
        assert!(built.contains("array<"), "{built}");
        assert_eq!(compile(&read).as_deref(), Ok(built.as_str()));
    }
}

#[test]
fn a_constant_table_scalar_renders_at_the_element_type_of_its_local() {
    let table = ConstantTable {
        ty: constant_array_type(TypeKind::F32, 1),
        elements: vec![ConstantLeaf::Scalar(Literal::Float(FloatLiteral::F64(
            0.1f64.to_bits(),
        )))],
    };
    let source = compile(&kernel_reading(
        table.ty.clone(),
        Rvalue::ConstantTable(Rc::new(table)),
    ))
    .expect("the kernel compiles");
    assert!(source.contains("array<f32, 1>(0.1)"), "{source}");
    let table = integer_table(TypeKind::U32, &[9]);
    let wide = ConstantTable {
        elements: vec![ConstantLeaf::Scalar(Literal::Integer(IntegerLiteral::I64(
            9,
        )))],
        ..table
    };
    let source = compile(&kernel_reading(
        wide.ty.clone(),
        Rvalue::ConstantTable(Rc::new(wide)),
    ))
    .expect("the kernel compiles");
    assert!(source.contains("array<u32, 1>(9u)"), "{source}");
}

#[test]
fn a_constant_table_leaf_no_wgsl_array_holds_is_refused() {
    let leaves = [
        ConstantLeaf::String("a".to_string()),
        ConstantLeaf::Tuple(vec![ConstantLeaf::Scalar(Literal::Boolean(true))]),
        ConstantLeaf::Table(Rc::new(integer_table(TypeKind::I32, &[1]))),
        ConstantLeaf::Scalar(Literal::String("a".to_string())),
    ];
    for leaf in leaves {
        let table = ConstantTable {
            ty: constant_array_type(TypeKind::I32, 1),
            elements: vec![leaf],
        };
        let error = compile(&kernel_reading(
            table.ty.clone(),
            Rvalue::ConstantTable(Rc::new(table)),
        ))
        .expect_err("no WGSL array of scalars holds the leaf");
        assert!(error.contains("a constant table leaf holding"), "{error}");
    }
}

/// A helper's float narrowing rewrites scalar types alone, so an array of
/// `f64` keeps its width, and a table read into one renders at it, as the
/// array built from the same constants does. Checked as text only: no
/// device runs it.
#[test]
fn a_constant_table_of_f64_renders_at_f64_as_the_built_array_does() {
    let (read, array) =
        table_and_array_kernels(float_table(TypeKind::F64, &[0.5, -2.0]), TypeKind::F64);
    let built = compile(&array).expect("the array kernel compiles");
    assert!(built.contains("array<f64, 2>("), "{built}");
    assert_eq!(compile(&read).as_deref(), Ok(built.as_str()));
}
