// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A constant table read into an array local of a kernel is declared once at
//! module scope, as the same WGSL constant expression the array built from
//! its constants is, each scalar at the element type of the local it is read
//! into, and read there; a table holding a value no constant expression
//! gives is built where it is read; a leaf no WGSL array constructor holds is
//! refused rather than rendered in part. The length of an array a kernel
//! holds is the extent its type declares.

use crate::mir::utils::{constant_array_type, integer_table};
use miri::ast::literal::{FloatLiteral, IntegerLiteral, Literal};
use miri::ast::types::{Type, TypeKind};
use miri::codegen::backend::Backend;
use miri::codegen::wgsl::{WgslBackend, WgslOptions};
use miri::error::syntax::Span;
use miri::mir::backend::{BackendMetadata, GpuBodyMetadata};
use miri::mir::{
    AggregateKind, BasicBlockData, Body, Bounds, ConstantLeaf, ConstantTable, ExecutionModel,
    Local, LocalDecl, Operand, Place, PlaceElem, Rvalue, Statement, StatementKind, Terminator,
    TerminatorKind,
};
use std::rc::Rc;

fn span() -> Span {
    Span::new(0, 0)
}

/// A kernel whose one local, of type `array`, is assigned `value`.
fn kernel_reading(array: Type, value: Rvalue) -> Body {
    let mut body = empty_kernel();
    let table = body.new_local(LocalDecl::new(array, span()));
    push_statement(&mut body, StatementKind::Assign(Place::new(table), value));
    body
}

/// A kernel with no local but its return slot, ending in one block that
/// returns.
fn empty_kernel() -> Body {
    let mut body = Body::new(0, span(), ExecutionModel::GpuKernel);
    body.local_decls
        .push(LocalDecl::new(Type::new(TypeKind::Void, span()), span()));
    body.backend_metadata = Some(BackendMetadata::Gpu(GpuBodyMetadata {
        workgroup_size: Some([1, 1, 1]),
        grid_size: None,
        logical_extent: None,
        required_capabilities: Vec::new(),
        is_frame_step: false,
        reads_frame_inputs: false,
    }));
    let mut block = BasicBlockData::new(None);
    block.terminator = Some(Terminator::new(TerminatorKind::Return, span()));
    body.basic_blocks.push(block);
    body
}

/// Appends `kind` to the one block of `body`.
fn push_statement(body: &mut Body, kind: StatementKind) {
    body.basic_blocks[0]
        .statements
        .push(Statement { kind, span: span() });
}

/// `local[index]`, its index proven in range.
fn element(local: Local, index: Local) -> Place {
    Place {
        local,
        projection: vec![PlaceElem::Index(index, Bounds::Proven)],
    }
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
        assert_table_declared_as_built_array(table, elem);
    }
}

/// The array the kernel `source` assigns to its local `_1`.
fn built_array(source: &str) -> &str {
    let line = (source.lines())
        .find_map(|line| line.trim().strip_prefix("_1 = "))
        .unwrap_or_else(|| panic!("the kernel assigns `_1`:\n{source}"));
    line.trim_end_matches(';')
}

/// The kernel reading `table` declares it at module scope as the array the
/// kernel building it from its constants assigns.
fn assert_table_declared_as_built_array(table: ConstantTable, elem: TypeKind) {
    let (read, array) = table_and_array_kernels(table, elem);
    let built = compile(&array).expect("the array kernel compiles");
    let read = compile(&read).expect("the table kernel compiles");
    let declaration = format!("const _table_0 = {};", built_array(&built));
    assert!(
        read.lines().any(|line| line == declaration),
        "expected `{declaration}`:\n{read}"
    );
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
    let table = float_table(TypeKind::F64, &[0.5, -2.0]);
    let (_, array) = table_and_array_kernels(table.clone(), TypeKind::F64);
    let built = compile(&array).expect("the array kernel compiles");
    assert!(built.contains("array<f64, 2>("), "{built}");
    assert_table_declared_as_built_array(table, TypeKind::F64);
}

/// A kernel reading `first` into one local and `second` into another, then
/// an element of each into an `i32` local, after `write` has run on the
/// first local.
fn kernel_reading_two_tables(
    first: ConstantTable,
    second: ConstantTable,
    write: impl FnOnce(&mut Body, Local, Local),
) -> Body {
    let mut body = empty_kernel();
    let array = first.ty.clone();
    let i32_type = || Type::new(TypeKind::I32, span());
    let (one, two) = (
        body.new_local(LocalDecl::new(array.clone(), span())),
        body.new_local(LocalDecl::new(array, span())),
    );
    let index = body.new_local(LocalDecl::new(i32_type(), span()));
    let read = body.new_local(LocalDecl::new(i32_type(), span()));
    for (local, table) in [(one, first), (two, second)] {
        push_statement(
            &mut body,
            StatementKind::Assign(Place::new(local), Rvalue::ConstantTable(Rc::new(table))),
        );
    }
    write(&mut body, one, index);
    for local in [one, two] {
        push_statement(
            &mut body,
            StatementKind::Assign(
                Place::new(read),
                Rvalue::Use(Operand::Copy(element(local, index))),
            ),
        );
    }
    body
}

/// Two reads of one table, each holding its own copy of it, as a narrowed
/// device body's reads do, share one module-scope declaration, and every
/// element is read out of it: no local holds the table.
#[test]
fn reads_of_equal_tables_share_one_declaration_read_in_place() {
    let table = integer_table(TypeKind::I32, &[3, -4, 5]);
    let body = kernel_reading_two_tables(table.clone(), table, |_, _, _| {});
    let source = compile(&body).expect("the kernel compiles");
    assert_eq!(
        source.matches("array<i32, 3>(3, -4, 5)").count(),
        1,
        "{source}"
    );
    assert!(
        source.contains("const _table_0 = array<i32, 3>(3, -4, 5);"),
        "{source}"
    );
    assert_eq!(source.matches("_4 = _table_0[_3];").count(), 2, "{source}");
    assert!(!source.contains("_1") && !source.contains("_2"), "{source}");
}

/// Two tables of different elements are two declarations.
#[test]
fn different_tables_are_declared_apart() {
    let body = kernel_reading_two_tables(
        integer_table(TypeKind::I32, &[3, -4, 5]),
        integer_table(TypeKind::I32, &[3, -4, 6]),
        |_, _, _| {},
    );
    let source = compile(&body).expect("the kernel compiles");
    for declaration in [
        "const _table_0 = array<i32, 3>(3, -4, 5);",
        "const _table_1 = array<i32, 3>(3, -4, 6);",
    ] {
        assert!(source.contains(declaration), "{source}");
    }
}

/// A local an element is written into after the table is read holds a copy
/// of its own, so the write never reaches the declaration another read sees.
#[test]
fn a_table_local_written_after_the_read_holds_its_own_copy() {
    let table = integer_table(TypeKind::I32, &[3, -4, 5]);
    let body = kernel_reading_two_tables(table.clone(), table, |body, one, index| {
        let seven = Operand::Constant(Box::new(miri::mir::Constant {
            span: span(),
            ty: Type::new(TypeKind::I32, span()),
            literal: Literal::Integer(IntegerLiteral::I32(7)),
        }));
        push_statement(
            body,
            StatementKind::Assign(element(one, index), Rvalue::Use(seven)),
        );
    });
    let source = compile(&body).expect("the kernel compiles");
    for expected in [
        "var<function> _1: array<i32, 3>;",
        "_1 = _table_0;",
        "_1[_3] = 7;",
        "_4 = _1[_3];",
        "_4 = _table_0[_3];",
    ] {
        assert!(source.contains(expected), "missing `{expected}`:\n{source}");
    }
    assert!(!source.contains("_2"), "{source}");
}

/// A table holding an `f32` infinity reads it through the infinity helper,
/// which no constant expression calls, so it is built where it is read and
/// declared nowhere.
#[test]
fn a_table_holding_infinity_is_built_where_it_is_read() {
    let table = float_table(TypeKind::F32, &[0.5, f32::INFINITY]);
    let body = kernel_reading_two_tables(table.clone(), table, |_, _, _| {});
    let source = compile(&body).expect("the kernel compiles");
    for local in ["_1", "_2"] {
        let built = format!("{local} = array<f32, 2>(0.5, _float_infinity__f32());");
        assert!(source.contains(&built), "missing `{built}`:\n{source}");
    }
    assert!(!source.contains("const "), "{source}");
}

/// A kernel whose array local, of type `array`, has its length read into an
/// `int` local.
fn kernel_measuring(array: Type) -> Body {
    let mut body = empty_kernel();
    let measured = body.new_local(LocalDecl::new(array, span()));
    let length = body.new_local(LocalDecl::new(Type::new(TypeKind::Int, span()), span()));
    push_statement(
        &mut body,
        StatementKind::Assign(Place::new(length), Rvalue::Len(Place::new(measured))),
    );
    body
}

#[test]
fn the_length_of_a_fixed_size_array_renders_as_the_extent_its_type_declares() {
    let source = compile(&kernel_measuring(constant_array_type(TypeKind::I32, 3)))
        .expect("the kernel compiles");
    assert!(
        source.lines().any(|line| line.trim() == "_2 = 3;"),
        "expected `_2 = 3;`:\n{source}"
    );
}

#[test]
fn the_length_of_a_value_that_is_no_fixed_size_array_is_refused_rather_than_guessed() {
    let error = compile(&kernel_measuring(Type::new(TypeKind::I32, span())))
        .expect_err("an `i32` has no length");
    assert!(error.contains("no fixed-size array"), "{error}");
}
