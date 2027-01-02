// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A whole body reads back from its text form: its locals with every fact
//! they carry, its signature, generics, captures and device metadata, and
//! every block, the program's tables handed to the parser. A malformed body
//! is a parse error at its line and column.

use std::rc::Rc;

use super::statements::PROGRAM;
use super::{bodies, runtime};
use miri::mir::rc::RcClassifier;
use miri::mir::text::{body_without_spans, parse_body, print_body, ProgramTables};
use miri::mir::{Body, ConstantTable, Rvalue, StatementKind};

/// The tables a body read back from `body`'s text answers from: `body`'s own.
fn tables_of(body: &Body) -> ProgramTables {
    ProgramTables {
        rc_classifier: body.rc_classifier.clone(),
        resource_types: Rc::clone(&body.resource_types),
    }
}

/// Asserts every body of `source` prints and reads back, and returns how
/// many there are.
fn assert_bodies_read_back(source: &str) -> usize {
    assert_read_back(&bodies(source)).len()
}

/// Asserts each of `bodies` prints and reads back, and returns each one's
/// text.
fn assert_read_back(bodies: &[Body]) -> Vec<String> {
    let mut texts = Vec::new();
    for (index, body) in bodies.iter().enumerate() {
        let name = format!("body{index}");
        let printed =
            print_body(&name, body).unwrap_or_else(|why| panic!("{name} prints: {why:?}"));
        let (read_name, parsed) = parse_body(&printed, &runtime, &tables_of(body))
            .unwrap_or_else(|e| panic!("{e}\n{printed}"));
        assert_eq!(read_name, name);
        assert_eq!(parsed, body_without_spans(body), "{printed}");
        texts.push(printed);
    }
    texts
}

/// A program declaring a `count`-entry table, `0` to `count - 1`, and
/// reading it in `reads` places of `main`.
fn table_read_program(count: usize, reads: usize) -> String {
    let elements: Vec<String> = (0..count).map(|value| value.to_string()).collect();
    let reads: String = (0..reads)
        .map(|read| format!("    total += TABLE[(i + {read}) % {count}]\n"))
        .collect();
    format!(
        "use system.io\n\nconst TABLE = [{}]\n\nfn main()\n    var total = 0\n    var i = 0\n{reads}    println(f\"{{total}}\")\n",
        elements.join(", ")
    )
}

/// A table is written once per body, in the section before its blocks, and
/// each read names it by its place there, so a dump grows with the table and
/// the reads apart, never with their product; the body reads back.
#[test]
fn a_constant_table_read_in_a_hundred_places_prints_its_leaves_once() {
    let texts = assert_read_back(&bodies(&table_read_program(10_000, 100)));
    let count = |needle: &str| -> usize { texts.iter().map(|t| t.matches(needle).count()).sum() };
    assert_eq!(count("i64 9999]"), 1, "the last leaf is written once");
    assert_eq!(count("i64 5000, "), 1, "a middle leaf is written once");
    assert_eq!(count(" = table 0;"), 100, "each read names the table");
    let longest = texts.iter().map(String::len).max().unwrap_or(0);
    assert!(
        longest < 200_000,
        "the dump holds one table: {longest} bytes"
    );
}

/// Two tables read in one body are numbered in the order of their first
/// read, and each read names its own.
#[test]
fn two_constant_tables_read_in_one_body_are_numbered_by_first_read() {
    let source = "use system.io\n\nconst A = [1, 2, 3]\nconst B = [7, 8, 9]\n\nfn main()\n    var i = 0\n    let x = B[i] + A[i] + B[i + 1]\n    println(f\"{x}\")\n";
    let texts = assert_read_back(&bodies(source));
    let main = (texts.iter())
        .find(|text| text.contains("table 0:"))
        .expect("a body reads the tables");
    assert!(
        main.contains("table 0: <Array<int, #3>> [i64 7, i64 8, i64 9]"),
        "{main}"
    );
    assert!(
        main.contains("table 1: <Array<int, #3>> [i64 1, i64 2, i64 3]"),
        "{main}"
    );
    assert_eq!(main.matches(" = table 0;").count(), 2, "{main}");
    assert_eq!(main.matches(" = table 1;").count(), 1, "{main}");
}

/// The tables `body`'s statements read, one per read.
fn table_reads(body: &Body) -> Vec<&Rc<ConstantTable>> {
    (body.basic_blocks.iter())
        .flat_map(|block| &block.statements)
        .filter_map(|statement| match &statement.kind {
            StatementKind::Assign(_, Rvalue::ConstantTable(table)) => Some(table),
            _ => None,
        })
        .collect()
}

/// The tables of a hand-written body: one section entry read in two places
/// reads back as one shared table.
#[test]
fn a_table_section_entry_read_twice_reads_back_as_one_table() {
    let text = "body \"f\" cpu args 0 {\n  let _0: ()\n  let _1: [int; #2]\n  let _2: [int; #2]\n  table 0: <[int; #2]> [i64 4, i64 5]\n  bb0: {\n    _1 = table 0;\n    _2 = table 0;\n    return\n  }\n}\n";
    let (_, body) = parse_body(text, &runtime, &empty_tables()).expect("the body parses");
    let reads = table_reads(&body);
    assert_eq!(reads.len(), 2);
    assert!(Rc::ptr_eq(reads[0], reads[1]), "both reads share one table");
    assert_eq!(reads[0].elements.len(), 2);
    let cleared = body_without_spans(&body);
    let cleared_reads = table_reads(&cleared);
    assert!(
        Rc::ptr_eq(cleared_reads[0], reads[0]) && Rc::ptr_eq(cleared_reads[1], reads[0]),
        "a table holding no span is kept, not rebuilt"
    );
}

/// Clearing a body's spans clears each table it reads once, however many
/// statements read it.
#[test]
fn clearing_spans_clears_a_table_read_in_many_places_once() {
    let bodies = bodies(&table_read_program(50, 10));
    let main = (bodies.iter())
        .find(|body| table_reads(body).len() == 10)
        .expect("a body reads the table ten times");
    let cleared = body_without_spans(main);
    let reads = table_reads(&cleared);
    assert!(
        reads.iter().all(|read| Rc::ptr_eq(read, reads[0])),
        "every read shares one cleared table"
    );
    assert_eq!(reads[0].elements.len(), 50);
}

/// The tables no parsed body has: an empty program-wide set.
fn empty_tables() -> ProgramTables {
    ProgramTables {
        rc_classifier: RcClassifier::new(Default::default()),
        resource_types: Default::default(),
    }
}

#[test]
fn a_read_of_a_table_the_section_does_not_hold_is_an_error_at_its_line_and_column() {
    let text = "body \"f\" cpu args 0 {\n  let _0: ()\n  let _1: [int; #2]\n  table 0: <[int; #2]> [i64 4, i64 5]\n  bb0: {\n    _1 = table 1;\n    return\n  }\n}\n";
    let error = parse_body(text, &runtime, &empty_tables()).expect_err("no table 1");
    assert_eq!((error.line, error.column), (6, 16), "{error}");
    assert!(
        error
            .message
            .contains("this body's table section holds tables 0 to 0"),
        "{error}"
    );
}

#[test]
fn a_table_section_entry_out_of_order_is_an_error_at_its_line_and_column() {
    let text = "body \"f\" cpu args 0 {\n  let _0: ()\n  table 1: <[int; #1]> [i64 4]\n  bb0: {\n    return\n  }\n}\n";
    let error = parse_body(text, &runtime, &empty_tables()).expect_err("table 1 before 0");
    assert_eq!((error.line, error.column), (3, 9), "{error}");
    assert!(
        error.message.contains("expected the next table, `table 0`"),
        "{error}"
    );
}

#[test]
fn every_body_of_a_host_program_reads_back() {
    assert!(assert_bodies_read_back(PROGRAM) > 5);
}

#[test]
fn the_index_a_loop_writing_through_its_binding_counts_by_reads_back() {
    let source = "use system.collections.list\nfn main()\n    var xs = List([1, 2])\n    for x in xs\n        x += 1\n    println(f\"{xs[0]}\")\n";
    let marked = bodies(source)
        .iter()
        .flat_map(|body| &body.local_decls)
        .filter(|decl| decl.is_walking_index)
        .count();
    assert_eq!(marked, 1);
    assert!(assert_bodies_read_back(source) > 0);
}

#[test]
fn a_payload_field_of_a_variant_prints_by_its_variant_and_reads_back() {
    let source = "
use system.io

enum Shape
    Circle(int)
    Rect(int, int)

fn main()
    var s = Shape.Rect(2, 3)
    match s
        Shape.Rect(w, var h)
            h += w
        default
            println(\"other\")
";
    let texts = assert_read_back(&bodies(source));
    assert!(
        texts.iter().any(|text| text.contains(".<1>1")),
        "the slot is `Rect`'s field 1: {texts:?}"
    );
}

/// An enum declared out of the order of its names: the number a payload field
/// names its variant by is the one the value is built with, its declared
/// position.
#[test]
fn a_payload_field_names_its_variant_by_the_tag_it_is_built_with() {
    let source = "
enum Shape
    Rect(int, int)
    Circle(int)

fn main()
    var s = Shape.Rect(2, 3)
    match s
        Shape.Rect(w, var h)
            h += w
        default
            println(\"other\")
";
    let texts = assert_read_back(&bodies(source));
    let main = (texts.iter())
        .find(|text| text.contains(".<0>1"))
        .unwrap_or_else(|| panic!("the slot is `Rect`'s field 1: {texts:?}"));
    assert!(
        main.contains(r#"aggregate enum "Shape" "Rect"(const i32 0: int"#),
        "{main}"
    );
}

#[test]
fn generic_bodies_and_closures_read_back() {
    let source = "
use system.collections.list

class Box<T>
    var item T
    fn init(item T)
        self.item = item
    fn get() T: self.item

fn twice<T>(f fn(T) T, x T) T: f(f(x))

fn main()
    let b = Box<String>(\"x\")
    let n = 2
    let add = fn(x int) int: x + n
    println(f\"{b.get()} {twice(add, 1)}\")
";
    assert!(assert_bodies_read_back(source) > 3);
}

#[test]
fn a_program_launching_a_kernel_reads_back() {
    let source = "
use system.gpu

fn main()
    gpu var out = Array<int, 8>()
    gpu forall i in 0..8
        out[i] = i * 2
    let host = out
    println(f\"{host[7]}\")
";
    assert!(assert_bodies_read_back(source) > 0);
}

/// A kernel calling a function `main` declares calls that function itself,
/// written with its declaring statement, and reads back.
#[test]
fn a_kernel_calling_a_function_a_body_declares_reads_back() {
    let source = "
use system.collections.array

fn main()
    fn half(at int) f32
        return (at as f32) * 0.5
    gpu var out = Array<f32, 4>()
    forall i in 0..4
        out[i] = half(i)
    let host = out
    println(f\"{host[3]}\")
";
    let texts = assert_read_back(&bodies(source));
    assert!(
        texts.iter().any(|text| text.contains("\"half\"<> nested ")),
        "{texts:#?}"
    );
}

/// A 1-D kernel numbers its threads from two `u32` terms, the thread's place
/// in its workgroup and the workgroup's first thread; the `int` locals
/// lowering widens them into are marked so and read back.
#[test]
fn the_widened_terms_a_kernel_numbers_its_threads_from_read_back() {
    let source = "
use system.gpu

fn main()
    gpu var out = Array<int, 8>()
    gpu forall i in 0..8
        out[i] = i
";
    let marked = bodies(source)
        .iter()
        .flat_map(|body| &body.local_decls)
        .filter(|decl| decl.is_thread_index_widening)
        .count();
    assert_eq!(marked, 2);
    assert!(assert_bodies_read_back(source) > 0);
}

#[test]
fn a_malformed_body_is_an_error_at_its_line_and_column() {
    let text = "body \"f\" cpu args 0 {\n  let _1: int\n}\n";
    let tables = ProgramTables {
        rc_classifier: RcClassifier::new(Default::default()),
        resource_types: Default::default(),
    };
    let error = parse_body(text, &runtime, &tables).expect_err("a local out of order");
    assert_eq!((error.line, error.column), (2, 7), "{error}");
    assert!(
        error.message.contains("expected the next local, `_0`"),
        "{error}"
    );
}

/// A pass settles the type of a placeholder local after lowering made it;
/// the local's MIR-level type follows, so the body reads back.
#[test]
fn a_local_whose_type_a_pass_settles_reads_back() {
    let source = r#"
use system.collections.set

fn main()
    var s = Set<Option<Option<int>>>()
    s.add(Some(None))
    s.add(None)
    println(f"{s.length()}")
"#;
    assert!(assert_bodies_read_back(source) > 0);
}

/// A body holding a form the text cannot write fails the round trip, by
/// name, rather than being printed lossily.
#[test]
fn a_body_the_text_form_cannot_write_is_a_finding() {
    use miri::ast::common::Parameter;
    use miri::ast::expression::ExpressionKind;
    use miri::ast::literal::{IntegerLiteral, Literal};
    use miri::ast::types::{FunctionTypeData, Type, TypeKind};
    use miri::ast::IdNode;
    use miri::error::syntax::Span;
    use miri::mir::body::{Body, ExecutionModel, LocalDecl};
    use miri::mir::text::round_trip_failures;

    let int = Type::new(TypeKind::Int, Span::default());
    let typed = IdNode::new(
        0,
        ExpressionKind::Type(Box::new(int.clone()), false),
        Span::default(),
    );
    let default = IdNode::new(
        0,
        ExpressionKind::Literal(Literal::Integer(IntegerLiteral::I64(1))),
        Span::default(),
    );
    let param = Parameter {
        name: "x".to_string(),
        name_span: Span::default(),
        typ: Box::new(typed),
        guard: None,
        default_value: Some(Box::new(default)),
        is_out: false,
        residency: None,
    };
    let function = FunctionTypeData {
        generics: None,
        params: vec![param],
        return_type: None,
    };
    let mut body = Body::new(0, Span::default(), ExecutionModel::Cpu);
    body.new_local(LocalDecl::new(int, Span::default()));
    let ty = Type::new(TypeKind::Function(Box::new(function)), Span::default());
    body.new_local(LocalDecl::new(ty, Span::default()));
    let found = round_trip_failures(&[("f".to_string(), body)], &runtime);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].starts_with("fn f: has no text form: parameter `x`"),
        "{found:?}"
    );
}

/// A body binding a string it names `s` and ending it, in the text form.
const NAMED_STRING: &str = "body \"main\" cpu args 0 {
  let _0: int
  let _1: string name \"s\" user
  bb0: {
    live _1;
    _1 = use const str \"a\": string;
    _0 = use const i8 0: int;
    dead _1 scope;
    return
  }
}
";

/// A text that leaves out one fact of the body it was printed from reads
/// back as another body, and the round trip names the line of the body's
/// own text it first differs at.
#[test]
fn a_text_leaving_out_a_fact_of_its_body_reads_back_differently() {
    use miri::mir::text::read_back_failure;

    let (name, body) = parse_body(NAMED_STRING, &runtime, &empty_tables()).expect("it parses");
    let printed = print_body(&name, &body).expect("it prints");
    assert_eq!(read_back_failure(&name, &body, &printed, &runtime), None);
    let without_user = printed.replace(" name \"s\" user", " name \"s\"");
    assert_ne!(without_user, printed, "the fact is left out");
    assert_eq!(
        read_back_failure(&name, &body, &without_user, &runtime).as_deref(),
        Some(
            "fn main: reads back differently from its text form, \
             first at line 9: `let _1: string name \"s\" user`"
        )
    );
}

/// A body displays as its text form: MIR has one printer.
#[test]
fn a_body_displays_as_its_text_form() {
    let (_, body) = parse_body(NAMED_STRING, &runtime, &empty_tables()).expect("it parses");
    assert_eq!(body.to_string(), print_body("", &body).expect("it prints"));
}
