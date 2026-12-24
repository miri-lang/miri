// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Destructuring bindings as the plain bindings they stand for.
//!
//! `let (a, b) = pair` binds the tuple to one binding, named after its target
//! as written, `(a, b)`, then binds each part to its element: `let a =
//! (a, b).0`, `let b = (a, b).1`. A nested target, `(a, (b, c))`, takes its
//! element apart the same way. A `for` loop's destructured variable binds the
//! element whole, and its parts are bound the same way at the top of the
//! body, once per pass. A `_` part binds nothing.
//!
//! The tuple is evaluated once, and every stage after the parser sees only
//! bindings of one name each. The binding that holds the tuple keeps its parts,
//! so the type checker can refuse a value that is not a tuple of as many
//! elements as the target names, where the target is written.

use crate::ast::common::MemberVisibility;
use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::factory;
use crate::ast::literal::Literal;
use crate::ast::statement::{
    Statement, StatementKind, VariableDeclaration, VariableDeclarationType, DISCARDED_PART,
};
use crate::error::syntax::Span;

/// `declarations` with every destructuring binding followed by the bindings of
/// its parts.
pub fn expand_declarations(declarations: Vec<VariableDeclaration>) -> Vec<VariableDeclaration> {
    let mut expanded = Vec::with_capacity(declarations.len());
    for declaration in declarations {
        push_expanded(declaration, &mut expanded);
    }
    expanded
}

/// Binds the parts of a `for` loop's destructured `variables` at the top of
/// its `body`, so each pass binds them from the element it reads.
///
/// A part that destructures in turn is bound whole here; the statement
/// binding it is part of the body, so it is expanded with the body's other
/// statements, once ([`expand_declarations`]).
pub fn expand_loop_variables(variables: &[VariableDeclaration], body: &mut Statement) {
    let mut bindings = Vec::new();
    for variable in variables.iter().filter(|variable| variable.destructures()) {
        bindings.extend(part_bindings(variable));
    }
    let Some(first) = bindings.first() else {
        return;
    };
    let span = first.name_span;
    let parts = factory::variable_statement_with_span(bindings, MemberVisibility::Public, span);
    prepend_statement(body, parts);
}

/// Pushes `declaration` and, when it destructures, the bindings of its parts
/// after it.
///
/// The binding holding the whole tuple is never reassigned, so it is
/// immutable whatever keyword its parts were declared with.
fn push_expanded(mut declaration: VariableDeclaration, expanded: &mut Vec<VariableDeclaration>) {
    if !declaration.destructures() {
        expanded.push(declaration);
        return;
    }
    declaration.declaration_type = VariableDeclarationType::Immutable;
    let whole = declaration.clone();
    expanded.push(declaration);
    push_part_bindings(&whole, expanded);
}

/// Pushes the binding of each part of `whole` that binds a name, each
/// followed by the bindings of its own parts when it destructures.
fn push_part_bindings(whole: &VariableDeclaration, expanded: &mut Vec<VariableDeclaration>) {
    for binding in part_bindings(whole) {
        push_expanded(binding, expanded);
    }
}

/// A binding for each part of `whole` that binds a name, each initialized
/// with its element of the tuple `whole` names.
fn part_bindings(whole: &VariableDeclaration) -> impl Iterator<Item = VariableDeclaration> + '_ {
    (whole.parts.iter().enumerate())
        .filter(|(_, part)| !is_discarded(part))
        .map(|(index, part)| {
            let mut binding = part.clone();
            binding.initializer = Some(Box::new(element_of(whole, index, part.name_span)));
            binding
        })
}

/// Whether `part` is a `_`, which binds nothing.
fn is_discarded(part: &VariableDeclaration) -> bool {
    !part.destructures() && part.name == DISCARDED_PART
}

/// `whole.index`: the element of the tuple bound to `whole` that the part at
/// `index` binds, read where that part is written.
fn element_of(whole: &VariableDeclaration, index: usize, span: Span) -> Expression {
    let tuple = factory::identifier_with_span(&whole.name, span);
    let position = factory::literal_with_span(factory::int_literal(index as i128), span);
    factory::member_with_span(tuple, position, span)
}

/// The binding the part `declaration` reads its element from, named after
/// its target as written, `(a, b)`, and the element's position in it, when
/// `declaration` is a part of a destructuring: `Some(("(a, b)", 0))` for
/// the `a` of `(a, b)`. `None` for any other declaration: no name a program
/// writes spells a target, so no binding it writes is taken for a part.
pub fn destructured_part(declaration: &VariableDeclaration) -> Option<(&str, usize)> {
    let ExpressionKind::Member(tuple, position) = &declaration.initializer.as_deref()?.node else {
        return None;
    };
    let ExpressionKind::Identifier(whole, _) = &tuple.node else {
        return None;
    };
    let ExpressionKind::Literal(Literal::Integer(position)) = &position.node else {
        return None;
    };
    let index = usize::try_from(position.as_i128()?).ok()?;
    whole.starts_with('(').then_some((whole.as_str(), index))
}

/// Puts `statement` before everything `body` runs.
fn prepend_statement(body: &mut Statement, statement: Statement) {
    if let StatementKind::Block(statements) = &mut body.node {
        statements.insert(0, statement);
        return;
    }
    let span = body.span;
    let original = std::mem::replace(body, factory::block(Vec::new()));
    *body = factory::stmt_with_span(StatementKind::Block(vec![statement, original]), span);
}
