// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The mentions one walk records, read off small functions.

use super::*;
use crate::ast::Program;
use crate::lexer::Lexer;
use crate::parser::Parser;
use crate::type_checker::loop_places::tests::{checked, for_statements};

/// The mentions of the binding `name` in the body itself, outside any
/// closure or nested function.
fn of_binding<'s, 'b>(
    uses: &'s BodyWrites<'b>,
    name: &'s str,
) -> impl Iterator<Item = &'s Mention<'b>> + 's {
    (uses.mentions.iter())
        .filter(move |mention| mention.scope == Scope::Body && mention.name() == name)
}

fn parse(source: &str) -> Program {
    let mut lexer = Lexer::new(source);
    let mut parser = Parser::new(&mut lexer, source);
    match parser.parse() {
        Ok(program) => program,
        Err(error) => panic!("the fixture should parse: {error:?}"),
    }
}

/// The body of the function `name` the program declares at its top level.
fn body_of<'p>(program: &'p Program, name: &str) -> &'p Statement {
    let mut pending: Vec<&Statement> = program.body.iter().collect();
    while let Some(statement) = pending.pop() {
        match &statement.node {
            StatementKind::FunctionDeclaration(declaration) if declaration.name == name => {
                if let Some(body) = declaration.body.as_deref() {
                    return body;
                }
            }
            StatementKind::Block(statements) => pending.extend(statements),
            _ => {}
        }
    }
    panic!("the fixture declares `{name}`")
}

/// What each mention of `binding` in the body itself is, as a short word.
fn roles_of(source: &str, function: &str, binding: &str) -> Vec<&'static str> {
    let program = parse(source);
    let uses = BodyWrites::of(body_of(&program, function));
    let words = of_binding(&uses, binding).map(|mention| match mention.role {
        Some(Role::Assigned { .. }) => "assigned",
        Some(Role::Receiver { .. }) => "receiver",
        Some(Role::Argument {
            through_cast: true, ..
        }) => "cast-argument",
        Some(Role::Argument { is_bare: true, .. }) => "argument",
        Some(Role::Argument { .. }) => "path-argument",
        None if mention.place == Place::Read => "read",
        None => "value",
    });
    words.collect()
}

#[test]
fn a_store_through_a_parameter_starts_an_assigned_path() {
    let source = r#"
fn f(xs [int], p Point)
    xs[0] = 1
    p.x = 2
"#;
    assert_eq!(roles_of(source, "f", "xs"), ["assigned"]);
    assert_eq!(roles_of(source, "f", "p"), ["assigned"]);
}

#[test]
fn a_method_call_makes_the_root_of_its_receiver_path_a_receiver() {
    let source = r#"
fn f(xs [int], h Holder)
    xs.push(1)
    h.items.push(2)
"#;
    assert_eq!(roles_of(source, "f", "xs"), ["receiver"]);
    assert_eq!(roles_of(source, "f", "h"), ["receiver"]);
}

#[test]
fn an_argument_is_seen_through_its_label_but_a_cast_is_marked() {
    let source = r#"
fn f(xs [int], h Holder, ys [int])
    g(xs)
    g(h.items)
    g(ys as [int])
"#;
    assert_eq!(roles_of(source, "f", "xs"), ["argument"]);
    assert_eq!(roles_of(source, "f", "h"), ["path-argument"]);
    assert_eq!(roles_of(source, "f", "ys"), ["cast-argument"]);
}

#[test]
fn reads_are_told_from_other_uses() {
    let source = r#"
fn f(xs [int]) int
    let n = xs[0] + xs.length()
    let copy = xs
    return xs[n]
"#;
    assert_eq!(
        roles_of(source, "f", "xs"),
        ["read", "receiver", "value", "read"]
    );
}

/// `s += y` hands `y` to the operator `s + y` runs and stores the result:
/// `y` is only read, as the right side of `s = s + y` is.
#[test]
fn a_compound_assignment_reads_its_value_as_the_operator_does() {
    let source = r#"
fn f(x int, y int) int
    var s = x
    s += y
    s = s + y
    return s
"#;
    assert_eq!(roles_of(source, "f", "y"), ["read", "read"]);
}

#[test]
fn a_closure_or_nested_function_is_not_the_body_itself() {
    let source = r#"
fn f(xs [int])
    let push = fn(): xs.push(1)
    fn inner()
        xs.push(2)
"#;
    let program = parse(source);
    let uses = BodyWrites::of(body_of(&program, "f"));
    assert_eq!(of_binding(&uses, "xs").count(), 0);
    let scopes: Vec<Scope> = (uses.mentions.iter())
        .filter(|mention| mention.name() == "xs")
        .map(|mention| mention.scope)
        .collect();
    assert_eq!(scopes, [Scope::Closure, Scope::Nested]);
}

/// The scope name resolution recorded for each mention of `binding` in the
/// body of `function` itself, in source order.
fn binding_scopes_of(source: &str, function: &str, binding: &str) -> Vec<Option<usize>> {
    let result = checked(source);
    let uses = BodyWrites::of(body_of(&result.ast, function));
    let mut mentions: Vec<&Mention> = of_binding(&uses, binding).collect();
    mentions.sort_by_key(|mention| mention.expression.span.start);
    (mentions.into_iter())
        .map(|mention| {
            let scopes = &result.type_checker.binding_scopes;
            scopes.get(&mention.expression.id).copied()
        })
        .collect()
}

/// A function body's top level is its parameters' scope, so a parameter
/// and a `let` redeclaring it there answer one scope, while a `let`
/// redeclaring it in an inner block answers another: the scope tells
/// bindings apart only across scopes.
#[test]
fn a_parameter_and_a_let_redeclaring_it_at_the_top_level_answer_one_scope() {
    let source = r#"
use system.collections.list

fn f(es [int]) int
    let n = es.length()
    let es = List([n])
    if n > 0
        let es = List([n, n])
        return es.length()
    return es.length()
fn main()
    println(f"{f(List([1]))}")
"#;
    let scopes = binding_scopes_of(source, "f", "es");
    let [Some(parameter), Some(inner), Some(redeclared)] = scopes[..] else {
        panic!("every mention of `es` answers a scope: {scopes:?}");
    };
    assert_eq!(parameter, redeclared);
    assert_ne!(parameter, inner);
}

/// Whether the type checker finds each loop of `source` written through its
/// binding, in source order.
fn written_loops(source: &str) -> Vec<bool> {
    let result = checked(source);
    let mut statements = Vec::new();
    for_statements(&result.ast.body, &mut statements);
    let writes = &result.type_checker.loops.writes;
    (statements.into_iter())
        .map(|statement| writes.binds_slot(statement))
        .collect()
}

#[test]
fn a_loop_is_written_when_a_method_writes_its_binding_and_not_when_one_reads_it() {
    let source = r#"
use system.collections.list

fn main()
    var grid = List([List([3, 1])])
    var n = 0
    for row in grid
        row.sort()
    for row in grid
        n += row.length()
    println(f"{n}")
"#;
    assert_eq!(written_loops(source), [true, false]);
}

#[test]
fn a_write_through_an_inner_loops_binding_writes_every_loop_it_nests_in() {
    let source = r#"
use system.collections.list

fn main()
    var cube = List([List([List([3, 1])])])
    for plane in cube
        for row in plane
            row.sort()
    for plane in cube
        for row in plane
            println(f"{row.length()}")
"#;
    assert_eq!(written_loops(source), [true, true, false, false]);
}

/// A loop binds its element slot only when a method called on the binding is
/// shown to write it: a class method writing its receiver is, a trait method
/// no implementer writes is not, and neither is a method that only reads.
#[test]
fn a_receiver_is_written_only_when_its_method_is_shown_to_write() {
    let source = r#"
use system.collections.list

trait Shape
    fn area() int

class Counter
    var n int
    fn bump()
        self.n += 1
    fn get() int
        return self.n

fn total(shapes [Shape]) int
    var n = 0
    for shape in shapes
        n += shape.area()
    return n

fn main()
    var counters = List([Counter(n: 1)])
    var n = 0
    for c in counters
        c.bump()
    for c in counters
        n += c.get()
    println(f"{n} {total(List<Shape>())}")
"#;
    assert_eq!(written_loops(source), [false, true, false]);
}

#[test]
fn a_loop_binding_written_over_a_parameter_writes_the_parameter() {
    let source = r#"
use system.collections.list

fn sort_rows(rows out [[int]])
    for row in rows
        row.sort()

fn count_rows(rows [[int]]) int
    var n = 0
    for row in rows
        n += row.length()
    return n

fn main()
    var rows = List([List([3, 1])])
    sort_rows(out rows)
    println(f"{count_rows(List([List([3, 1])]))}")
"#;
    let result = checked(source);
    let writes = &result.type_checker.parameter_writes;
    let written: Vec<&str> = (result.ast.body.iter())
        .filter_map(|statement| {
            let StatementKind::FunctionDeclaration(declaration) = &statement.node else {
                return None;
            };
            Some(declaration)
        })
        .filter(|declaration| declaration.params.iter().any(|param| writes.writes(param)))
        .map(|declaration| declaration.name.as_str())
        .collect();
    assert_eq!(written, ["sort_rows"]);
}
