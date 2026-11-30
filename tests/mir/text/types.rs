// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The text form of a type reads back to the type it was printed from, its
//! spans aside, for every kind a body's locals hold; a malformed type is a
//! parse error at its line and column, never a panic.

use miri::ast::bounds::{Bound, Bounds};
use miri::ast::type_arguments::{type_argument, ArithOp, TypeArgKind, ValueArg};
use miri::ast::types::{Type, TypeDeclarationKind, TypeKind};
use miri::ast::IdNode;
use miri::error::syntax::Span;
use miri::mir::text::{parse_type, print_type, without_spans};
use miri::pipeline::Pipeline;

fn ty(kind: TypeKind) -> Type {
    Type::new(kind, Span::new(3, 9))
}

fn named(name: &str) -> Type {
    ty(TypeKind::Custom(name.to_string(), None))
}

fn value(value: ValueArg) -> miri::ast::type_arguments::TypeArgument {
    IdNode::new(7, TypeArgKind::Value(value), Span::new(1, 2))
}

/// Asserts `ty` prints as `text` and reads back to itself.
fn assert_round_trip(ty: &Type, text: &str) {
    let printed = print_type(ty).expect("the type prints");
    assert_eq!(printed, text);
    let parsed = parse_type(&printed).unwrap_or_else(|e| panic!("`{printed}` reads back: {e}"));
    assert_eq!(
        parsed,
        without_spans(ty),
        "`{printed}` reads back to the type"
    );
}

#[test]
fn scalars_and_structural_types_read_back() {
    let int = || ty(TypeKind::Int);
    assert_round_trip(&int(), "int");
    assert_round_trip(&ty(TypeKind::List(Box::new(type_argument(int())))), "[int]");
    let array = TypeKind::Array(
        Box::new(type_argument(int())),
        Box::new(value(ValueArg::Int(4))),
    );
    assert_round_trip(&ty(array), "[int; #4]");
    let map = TypeKind::Map(
        Box::new(type_argument(ty(TypeKind::String))),
        Box::new(type_argument(named("Res"))),
    );
    assert_round_trip(&ty(map), "{string: Res}");
    assert_round_trip(
        &ty(TypeKind::Set(Box::new(type_argument(named("Res"))))),
        "{Res}",
    );
    assert_round_trip(&ty(TypeKind::Tuple(vec![])), "()");
    assert_round_trip(&ty(TypeKind::Tuple(vec![type_argument(int())])), "(int,)");
    let pair = TypeKind::Tuple(vec![
        type_argument(int()),
        type_argument(ty(TypeKind::Boolean)),
    ]);
    assert_round_trip(&ty(pair), "(int, bool)");
}

#[test]
fn named_generic_and_wrapped_types_read_back() {
    let args = Some(vec![
        type_argument(ty(TypeKind::String)),
        type_argument(named("K")),
    ]);
    assert_round_trip(
        &ty(TypeKind::Custom("Map".to_string(), args)),
        "Map<string, K>",
    );
    assert_round_trip(
        &ty(TypeKind::Custom("Box".to_string(), Some(vec![]))),
        "Box<>",
    );
    assert_round_trip(&named("system.io.File"), "\"system.io.File\"");
    assert_round_trip(&named("int"), "\"int\"");
    let bound = Bounds::new(vec![Bound::new(
        TypeDeclarationKind::Implements,
        named("Hashable"),
    )]);
    assert_round_trip(
        &ty(TypeKind::Generic("T".to_string(), bound)),
        "'T(implements Hashable)",
    );
    assert_round_trip(
        &ty(TypeKind::Generic("Real'".to_string(), Bounds::none())),
        "'\"Real'\"",
    );
    assert_round_trip(&ty(TypeKind::Option(Box::new(named("Res")))), "option<Res>");
    let marked = IdNode::new(
        1,
        TypeArgKind::Type(Box::new(named("Res")), true),
        Span::new(0, 1),
    );
    assert_round_trip(&ty(TypeKind::List(Box::new(marked))), "[Res?]");
}

#[test]
fn a_value_generic_written_with_arithmetic_reads_back() {
    let size = ValueArg::Binary(
        ArithOp::Mul,
        Box::new(ValueArg::Name("N".to_string())),
        Box::new(ValueArg::Int(-2)),
    );
    let array = TypeKind::Array(
        Box::new(type_argument(ty(TypeKind::F32))),
        Box::new(value(size)),
    );
    assert_round_trip(&ty(array), "[f32; #(N * -2)]");
}

#[test]
fn a_malformed_type_is_an_error_at_its_line_and_column() {
    let error = parse_type("[int;\n  #4 }").expect_err("an unclosed array");
    assert_eq!((error.line, error.column), (2, 6), "{error}");
    assert!(error.message.contains("expected `]`"), "{error}");
    let error = parse_type("fn").expect_err("a function type with no parameters");
    assert_eq!(error.line, 1, "{error}");
    let error = parse_type("int $").expect_err("a stray character");
    assert_eq!((error.line, error.column), (1, 5), "{error}");
}

/// Every type the locals of `source`'s bodies are declared with.
fn local_types(source: &str) -> Vec<Type> {
    let bodies = Pipeline::new()
        .get_mir_bodies_with_rc(source)
        .expect("the program lowers");
    (bodies.into_iter())
        .flat_map(|(_, body)| body.local_decls.into_iter().map(|decl| decl.ty))
        .collect()
}

#[test]
fn every_local_type_of_a_program_reads_back() {
    let source = r#"
use system.collections.list
use system.collections.map
use system.collections.set

class Res implements Hashable
    var n int
    fn init(n int)
        self.n = n
    fn drop(self)
        println(f"drop {self.n}")
    public fn equals(other Res) bool: self.n == other.n
    public fn hash() int: self.n

fn pick<T>(items [T], at int) T?
    if at < items.length(): return Some(items[at])
    return None

fn main()
    var m = Map<String, Res>()
    m.set("a", Res(1))
    let s = Set<int>()
    let pairs = [(1, "x"), (2, "y")]
    let total = m.reduce(Res(0), fn(acc Res, k String, v Res) Res: Res(acc.n + v.n))
    let first = pick(List([1, 2]), 0)
    println(f"{total.n} {s.length()} {pairs.length()} {first ?? 0}")
"#;
    let types = local_types(source);
    assert!(
        types.len() > 50,
        "the program declares locals: {}",
        types.len()
    );
    for ty in &types {
        let Ok(printed) = print_type(ty) else {
            panic!("a local's type prints: {ty:?}");
        };
        let parsed = parse_type(&printed).unwrap_or_else(|e| panic!("`{printed}`: {e}"));
        assert_eq!(parsed, without_spans(ty), "`{printed}` reads back");
    }
}

#[test]
fn a_generic_function_type_and_a_wide_literal_read_back() {
    let source = r#"
fn apply<T>(f fn(T) T, x T) T: f(x)

fn main()
    let big u128 = 340282366920938463463374607431768211455
    let id = fn(x int) int: x
    println(f"{apply(id, 3)} {big}")
"#;
    for ty in local_types(source) {
        let printed = print_type(&ty).unwrap_or_else(|why| panic!("{ty:?} prints: {why:?}"));
        let parsed = parse_type(&printed).unwrap_or_else(|e| panic!("`{printed}`: {e}"));
        assert_eq!(parsed, without_spans(&ty), "`{printed}` reads back");
    }
}
