// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use crate::mir::utils::{make_int_const, make_string_const, mir_lower_code};
use miri::ast::expression::ExpressionKind;
use miri::ast::statement::{Statement, StatementKind as AstStatementKind};
use miri::ast::types::{Type, TypeKind};
use miri::error::syntax::Span;
use miri::mir::lowering::lower_class_method;
use miri::mir::lowering::Lowered;
use miri::mir::{AggregateKind, Body, FilledFields, Rvalue, StatementKind};
use miri::pipeline::Pipeline;

/// The tuple type `(int, int)`.
fn int_pair() -> Type {
    let int =
        || miri::ast::type_arguments::type_argument(Type::new(TypeKind::Int, Span::default()));
    Type::new(TypeKind::Tuple(vec![int(), int()]), Span::default())
}

fn assert_display(rvalue: &Rvalue, expected: &str) {
    assert_eq!(format!("{}", rvalue), expected);
}

#[test]
fn test_aggregate_tuple_display() {
    let rvalue = Rvalue::Aggregate(
        AggregateKind::Tuple(int_pair()),
        vec![make_int_const(1), make_int_const(2)],
    );
    assert_display(&rvalue, "(const Integer(I32(1)), const Integer(I32(2)))");
}

#[test]
fn test_aggregate_array_display() {
    let rvalue = Rvalue::Aggregate(
        AggregateKind::Array,
        vec![make_int_const(1), make_int_const(2), make_int_const(3)],
    );
    assert_display(
        &rvalue,
        "[const Integer(I32(1)), const Integer(I32(2)), const Integer(I32(3))]",
    );
}

#[test]
fn test_aggregate_list_display() {
    let rvalue = Rvalue::Aggregate(
        AggregateKind::List,
        vec![make_int_const(1), make_int_const(2)],
    );
    assert_display(&rvalue, "[const Integer(I32(1)), const Integer(I32(2))]");
}

#[test]
fn test_aggregate_set_display() {
    let rvalue = Rvalue::Aggregate(
        AggregateKind::Set,
        vec![make_int_const(1), make_int_const(2)],
    );
    assert_display(&rvalue, "{const Integer(I32(1)), const Integer(I32(2))}");
}

#[test]
fn test_aggregate_map_display() {
    let rvalue = Rvalue::Aggregate(
        AggregateKind::Map,
        vec![
            make_string_const("a"),
            make_int_const(1),
            make_string_const("b"),
            make_int_const(2),
        ],
    );
    assert_display(
        &rvalue,
        "{const String(\"a\"): const Integer(I32(1)), const String(\"b\"): const Integer(I32(2))}",
    );
}

#[test]
fn test_aggregate_struct_display() {
    let ty = Type::new(TypeKind::Custom("Point".to_string(), None), Span::default());
    let rvalue = Rvalue::Aggregate(
        AggregateKind::Struct(ty),
        vec![make_int_const(10), make_int_const(20)],
    );
    assert_display(
        &rvalue,
        "Point { const Integer(I32(10)), const Integer(I32(20)) }",
    );
}

#[test]
fn test_aggregate_equality() {
    let a = Rvalue::Aggregate(
        AggregateKind::Tuple(int_pair()),
        vec![make_int_const(1), make_int_const(2)],
    );
    let b = Rvalue::Aggregate(
        AggregateKind::Tuple(int_pair()),
        vec![make_int_const(1), make_int_const(2)],
    );
    assert_eq!(a, b);
}

#[test]
fn test_aggregate_cloning() {
    let original = Rvalue::Aggregate(
        AggregateKind::Array,
        vec![make_int_const(1), make_int_const(2)],
    );
    let cloned = original.clone();
    assert_eq!(original, cloned);
}

/// The method `method` of class `class`, as the parser produced it.
fn class_method<'a>(ast: &'a [Statement], class: &str, method: &str) -> Option<&'a Statement> {
    ast.iter()
        .filter_map(|stmt| {
            let AstStatementKind::Class(data) = &stmt.node else {
                return None;
            };
            Some(data)
        })
        .find(|data| matches!(&data.name.node, ExpressionKind::Identifier(name, _) if name == class))?
        .body
        .iter()
        .find(|member| {
            matches!(&member.node, AstStatementKind::FunctionDeclaration(func) if func.name == method)
        })
}

/// The type every `Some(..)` aggregate in `body` carries, in statement order.
fn optional_aggregate_types(body: &Body) -> Vec<TypeKind> {
    body.basic_blocks
        .iter()
        .flat_map(|block| &block.statements)
        .filter_map(|statement| {
            let (StatementKind::Assign(_, rvalue) | StatementKind::Reassign(_, rvalue)) =
                &statement.kind
            else {
                return None;
            };
            let Rvalue::Aggregate(AggregateKind::Option(ty), _) = rvalue else {
                return None;
            };
            Some(ty.kind.clone())
        })
        .collect()
}

#[test]
fn some_stored_into_a_class_field_carries_the_optional_type() {
    let source = r#"
class Node
    var value int

class Tree
    var left Node?

    fn attach(n Node)
        self.left = Some(n)

fn main()
    let t = Tree(left: None)
    t.attach(Node(value: 1))
"#;
    let result = Pipeline::new().frontend(source).expect("frontend failed");
    let method = class_method(&result.ast.body, "Tree", "attach").expect("Tree.attach not parsed");
    let tree = Type::new(TypeKind::Custom("Tree".to_string(), None), Span::default());
    let Lowered { body, .. } =
        lower_class_method(method, tree, &result.type_checker, false).expect("lowering failed");
    let node = Type::new(TypeKind::Custom("Node".to_string(), None), Span::default());
    assert_eq!(
        optional_aggregate_types(&body),
        vec![TypeKind::Option(Box::new(node))],
        "`Some(n)` stored into `self.left` must carry `Node?`:\n{body}"
    );
}

/// The type every tuple aggregate in `body` carries, in statement order.
fn tuple_aggregate_types(body: &Body) -> Vec<String> {
    body.basic_blocks
        .iter()
        .flat_map(|block| &block.statements)
        .filter_map(|statement| {
            let (StatementKind::Assign(_, rvalue) | StatementKind::Reassign(_, rvalue)) =
                &statement.kind
            else {
                return None;
            };
            let Rvalue::Aggregate(AggregateKind::Tuple(ty), _) = rvalue else {
                return None;
            };
            Some(ty.kind.to_string())
        })
        .collect()
}

#[test]
fn a_tuple_literal_carries_the_tuple_type_its_elements_are_stored_at() {
    let body = mir_lower_code(
        r#"
fn main()
    let t = (7 as i8, 1234567890123, 2.5 as f32)
    let held (int?, String) = (3, "s")
"#,
    );
    assert_eq!(
        tuple_aggregate_types(&body),
        vec![
            "Tuple(i8, int, f32)".to_string(),
            "Tuple(int?, String)".to_string()
        ],
        "each tuple literal must carry its own tuple type:\n{body}"
    );
}

#[test]
fn a_range_value_is_built_as_a_range_struct_of_three_fields() {
    let body = mir_lower_code(
        r#"
fn main()
    let r = 2..5
"#,
    );
    let built: Vec<String> = body
        .basic_blocks
        .iter()
        .flat_map(|block| &block.statements)
        .filter_map(|statement| match &statement.kind {
            StatementKind::Assign(_, Rvalue::Aggregate(AggregateKind::Struct(ty), operands)) => {
                Some(format!("{} with {} fields", ty.kind, operands.len()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        built,
        vec!["Range<int> with 3 fields".to_string()],
        "a range value is built as the `Range` struct `(start, end, inclusive)`:\n{body}"
    );
    assert!(
        tuple_aggregate_types(&body).is_empty(),
        "a range value builds no tuple:\n{body}"
    );
}

/// The fields each class aggregate of `body` fills, with how many operands
/// it carries.
fn filled_fields(body: &Body) -> Vec<(FilledFields, usize)> {
    (body.basic_blocks.iter())
        .flat_map(|block| &block.statements)
        .filter_map(|statement| match &statement.kind {
            StatementKind::Assign(_, Rvalue::Aggregate(AggregateKind::Class(_, filled), ops)) => {
                Some((filled.clone(), ops.len()))
            }
            _ => None,
        })
        .collect()
}

/// The instance `init` is called on names the fields that hold a value: an
/// initialized one and an optional one. A field `init` assigns has none, so
/// nothing stands for it.
#[test]
fn an_instance_built_for_init_lists_only_the_fields_holding_a_value() {
    let body = mir_lower_code(
        r#"
class Inner
    var n int

class Outer
    var inner Inner
    var count = 7
    var total int
    var next Outer?

    fn init()
        self.inner = Inner(1)
        self.total = 0

fn main()
    let o = Outer()
    println(f"{o.count}")
"#,
    );
    assert_eq!(
        filled_fields(&body),
        vec![(FilledFields::Only([1, 3].into()), 2)],
        "{body}"
    );
}

#[test]
fn an_instance_with_every_field_started_and_one_with_no_init_fill_them_all() {
    let body = mir_lower_code(
        r#"
class Started
    var count = 7
    var next Started?
    fn init()
        self.count += 1

class Plain
    var n int
    var next Plain?

fn main()
    let s = Started()
    let p = Plain(3)
    println(f"{s.count} {p.n}")
"#,
    );
    assert_eq!(
        filled_fields(&body),
        vec![(FilledFields::All, 2), (FilledFields::All, 2)],
        "{body}"
    );
}
