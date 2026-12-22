// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The text form of a statement reads back to the statement it was printed
//! from, its spans aside, for every statement a program's bodies hold after
//! reference counting, a function named by its symbol, a closure built
//! over its captures and a constant table of every leaf kind included. A
//! malformed statement is a parse error at its line and column.

use super::{bodies, runtime};
use crate::mir::utils::{constant_array_type, integer_table, pairs_table};
use miri::ast::literal::Literal;
use miri::ast::types::TypeKind;
use miri::error::syntax::Span;
use miri::mir::text::{parse_statement, print_statement, statement_without_spans};
use miri::mir::{
    Body, ConstantLeaf, ConstantTable, Local, Place, Rvalue, Statement, StatementKind,
};
use std::rc::Rc;

pub const PROGRAM: &str = r#"
use system.collections.list
use system.collections.map

class Res
    var n int
    fn init(n int)
        self.n = n
    fn drop(self)
        println(f"drop {self.n}")

enum Shape
    Circle(float)
    Square(int)

fn area(s Shape) float
    match s
        Shape.Circle(r): return r * r * 3.14
        Shape.Square(k): return (k * k) as float

fn main()
    var m = Map<String, Res>()
    m.set("a", Res(1))
    var l = List([1, 2, 3])
    l.push(4)
    let t = (1, "x", true)
    let f = 2.5 / 0.5
    var total = 0
    for x in l
        total += x * 2 - 1
    let shapes = [Shape.Circle(1.0), Shape.Square(2)]
    let doubled = l.map(fn(x int) int: x * 2)
    let k = 3
    let add_k = fn(x int) int: x + k
    println(f"{total} {t.1} {f} {area(shapes[1])} {m.length()} {-total} {not t.2} {doubled[0]} {add_k(1)}")
"#;

/// Asserts each statement of `bodies` prints and reads back, and returns
/// how many there are.
fn assert_statements_read_back(bodies: &[Body]) -> usize {
    let statements: Vec<&Statement> = (bodies.iter())
        .flat_map(|body| body.basic_blocks.iter().flat_map(|block| &block.statements))
        .collect();
    for statement in &statements {
        let printed = print_statement(statement)
            .unwrap_or_else(|why| panic!("{statement:?} prints: {why:?}"));
        let parsed =
            parse_statement(&printed, &runtime).unwrap_or_else(|e| panic!("`{printed}`: {e}"));
        assert_eq!(
            parsed,
            statement_without_spans(statement),
            "`{printed}` reads back"
        );
    }
    statements.len()
}

#[test]
fn every_statement_of_a_program_reads_back() {
    let read = assert_statements_read_back(&bodies(PROGRAM));
    assert!(read > 200, "the program's bodies hold statements: {read}");
}

/// An instance built for `init` is written with the fields it fills.
#[test]
fn an_instance_built_before_init_reads_back_with_its_filled_fields() {
    let source = r#"
class Node
    var value int
    var tag = 7
    var next Node?
    fn init(value int)
        self.value = value

fn main()
    let n = Node(3)
    println(f"{n.value}")
"#;
    let bodies = bodies(source);
    assert_statements_read_back(&bodies);
    let printed: Vec<String> = (bodies.iter())
        .flat_map(|body| body.basic_blocks.iter().flat_map(|block| &block.statements))
        .filter_map(|statement| print_statement(statement).ok())
        .filter(|text| text.contains("aggregate class"))
        .collect();
    assert!(
        printed.iter().any(|text| text.contains("only [1, 2]")),
        "{printed:?}"
    );
    let error = parse_statement("_1 = aggregate class<Node> only [x] ()", &runtime)
        .expect_err("a field that is no position");
    assert!(error.message.contains("a field position"), "{error}");
}

#[test]
fn device_statements_read_back() {
    let source = "
use system.gpu
use system.gpu.atomic
use system.math

fn main()
    gpu var hist = Array<Atomic<u32>, 4>()
    gpu var out = Array<f32, 8>()
    gpu forall i in 0..8
        atomic_add(hist, i % 4, 1 as u32)
        out[i] = sqrt(i as f32) + 1.0
";
    let read = assert_statements_read_back(&bodies(source));
    assert!(read > 10, "the kernel holds statements: {read}");
}

#[test]
fn a_malformed_statement_is_an_error_at_its_line_and_column() {
    let error = parse_statement("_1 = bin add(copy _2)", &runtime).expect_err("one operand of two");
    assert!(error.message.contains("expected 2 operands"), "{error}");
    let error = parse_statement("dead _3 later", &runtime).expect_err("an unknown end");
    assert_eq!((error.line, error.column), (1, 9), "{error}");
    let error =
        parse_statement("_1 = use const i8 300: i8", &runtime).expect_err("an i8 past its range");
    assert!(error.message.contains("`300` is no i8"), "{error}");
}

#[test]
fn a_symbol_naming_an_unknown_runtime_entry_point_is_refused() {
    let error = parse_statement(
        "_1 = use func (runtime \"miri_rt_nothing\"): fn()",
        &runtime,
    )
    .expect_err("no such entry point");
    assert!(
        error
            .message
            .contains("no runtime entry point is named `miri_rt_nothing`"),
        "{error}"
    );
}

/// `_1 = table` of `table`, written at a span of its own.
fn table_statement(table: ConstantTable) -> Statement {
    Statement {
        kind: StatementKind::Assign(Place::new(Local(1)), Rvalue::ConstantTable(Rc::new(table))),
        span: Span::new(4, 8),
    }
}

/// Asserts `statement` prints and reads back, and returns its text.
fn assert_reads_back(statement: &Statement) -> String {
    let printed =
        print_statement(statement).unwrap_or_else(|why| panic!("{statement:?} prints: {why:?}"));
    let parsed = parse_statement(&printed, &runtime).unwrap_or_else(|e| panic!("`{printed}`: {e}"));
    assert_eq!(
        parsed,
        statement_without_spans(statement),
        "`{printed}` reads back"
    );
    printed
}

#[test]
fn a_constant_table_of_tuples_prints_its_type_and_every_leaf() {
    let printed = assert_reads_back(&table_statement(pairs_table()));
    assert_eq!(
        printed,
        "_1 = table <[(i8, f32); #2]> [(i8 1, f32 1056964608), (i8 -2, f32 1073741824)]"
    );
}

#[test]
fn a_constant_table_of_strings_and_of_tables_reads_back() {
    let names = ConstantTable {
        ty: constant_array_type(TypeKind::String, 2),
        elements: vec![
            ConstantLeaf::String("a \"quoted\"\nline".to_string()),
            ConstantLeaf::String(String::new()),
        ],
    };
    let row = |values: &[i128]| ConstantLeaf::Table(Rc::new(integer_table(TypeKind::I32, values)));
    let grid = ConstantTable {
        ty: constant_array_type(constant_array_type(TypeKind::I32, 2).kind, 2),
        elements: vec![row(&[1, 2]), row(&[-3, 4])],
    };
    let flags = ConstantTable {
        ty: constant_array_type(TypeKind::Boolean, 2),
        elements: vec![
            ConstantLeaf::Scalar(Literal::Boolean(true)),
            ConstantLeaf::Scalar(Literal::Boolean(false)),
        ],
    };
    for table in [names, grid, flags] {
        assert_reads_back(&table_statement(table));
    }
}

#[test]
fn a_constant_table_leaf_holding_no_number_or_boolean_has_no_form() {
    let table = ConstantTable {
        ty: constant_array_type(TypeKind::String, 1),
        elements: vec![ConstantLeaf::Scalar(Literal::String("text".to_string()))],
    };
    let why = print_statement(&table_statement(table)).expect_err("a string is no scalar leaf");
    assert!(why.0.contains("a number or a boolean"), "{why:?}");
}

#[test]
fn a_constant_table_leaf_that_is_no_constant_is_a_parse_error() {
    let error = parse_statement("_1 = table <[int; #1]> [copy _2]", &runtime)
        .expect_err("a place is no table leaf");
    assert!(error.message.contains("expected a table leaf"), "{error}");
    assert_eq!((error.line, error.column), (1, 25), "{error}");
}

/// A table shown in a diagnostic or a MIR listing is its type and length;
/// the text printer above is the form that writes every leaf.
#[test]
fn a_constant_table_displays_its_type_and_length_alone() {
    let values: Vec<i128> = (0..5000).collect();
    let table = integer_table(TypeKind::I32, &values);
    let shown = Rvalue::ConstantTable(Rc::new(table)).to_string();
    assert!(shown.ends_with("[5000 elements]"), "{shown}");
    assert!(shown.len() < 80, "{shown}");
}

/// A comparison of two instances' runtime classes names both places, and
/// reads back to the places it was printed from.
#[test]
fn a_runtime_class_comparison_prints_both_places_and_reads_back() {
    let statement = Statement {
        kind: StatementKind::Assign(
            Place::new(Local(1)),
            Rvalue::SameClass(Place::new(Local(2)), Place::new(Local(3))),
        ),
        span: Span::new(4, 8),
    };
    assert_eq!(assert_reads_back(&statement), "_1 = same_class(_2, _3)");
}

#[test]
fn a_runtime_class_comparison_of_one_place_is_a_parse_error() {
    let error = parse_statement("_1 = same_class(_2)", &runtime).expect_err("one place of two");
    assert!(error.message.contains("`,`"), "{error}");
}

#[test]
fn a_runtime_class_comparison_displays_both_places() {
    let shown = Rvalue::SameClass(Place::new(Local(2)), Place::new(Local(3))).to_string();
    assert_eq!(shown, "SameClass(_2, _3)");
}
