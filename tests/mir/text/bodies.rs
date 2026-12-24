// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A whole body reads back from its text form: its locals with every fact
//! they carry, its signature, generics, captures and device metadata, and
//! every block, the program's tables handed to the parser. A malformed body
//! is a parse error at its line and column.

use std::rc::Rc;

use super::statements::PROGRAM;
use super::{bodies, runtime};
use miri::mir::text::{body_without_spans, parse_body, print_body, ProgramTables};
use miri::mir::Body;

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
    let bodies = bodies(source);
    for (index, body) in bodies.iter().enumerate() {
        let name = format!("body{index}");
        let printed =
            print_body(&name, body).unwrap_or_else(|why| panic!("{name} prints: {why:?}"));
        let (read_name, parsed) = parse_body(&printed, &runtime, &tables_of(body))
            .unwrap_or_else(|e| panic!("{e}\n{printed}"));
        assert_eq!(read_name, name);
        assert_eq!(parsed, body_without_spans(body), "{printed}");
    }
    bodies.len()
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
        rc_classifier: Default::default(),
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
