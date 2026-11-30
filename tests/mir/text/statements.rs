// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The text form of a statement reads back to the statement it was printed
//! from, its spans aside, for every statement a program's bodies hold after
//! reference counting, a function named by its symbol and a closure built
//! over its captures included. A malformed statement is a parse error at its
//! line and column.

use super::{bodies, runtime};
use miri::mir::text::{parse_statement, print_statement, statement_without_spans};
use miri::mir::{Body, Statement};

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
