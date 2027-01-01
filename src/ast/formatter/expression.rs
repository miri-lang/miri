// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Renders expressions back to Miri source syntax.
//!
//! Parentheses are added from a precedence table rather than around every
//! composite operand. The table mirrors the layering of the expression rules in
//! the published grammar, so an operand is wrapped exactly when re-parsing the
//! unwrapped form would build a different tree.

use crate::ast::call_arguments::CallArguments;
use crate::ast::expression::{
    Expression, ExpressionKind, ImportPathKind, LambdaData, LeftHandSideExpression,
    RangeExpressionType,
};
use crate::ast::operator::BinaryOp;
use crate::ast::statement::IfStatementType;
use crate::error::syntax::Span;

use super::helpers::{
    assignment_operator, binary_operator, function_modifiers, guard_operator, literal,
    parameter_list, unary_operator,
};
use super::sink::Sink;
use super::statement::statement as format_statement;
use super::types::{generic_arguments, type_expression};

/// Binding strength of an expression form, low to high. The values mirror the
/// order of the expression rules in the grammar; a larger number binds tighter.
mod precedence {
    /// A lambda body extends as far as it can, so a lambda is wrapped wherever
    /// it appears as an operand.
    pub const LAMBDA: u8 = 0;
    pub const ASSIGNMENT: u8 = 1;
    pub const CONDITIONAL: u8 = 2;
    pub const NULL_COALESCE: u8 = 3;
    /// Only the `or` keyword; `|` binds at [`ADDITIVE`].
    pub const LOGICAL_OR: u8 = 4;
    /// Only the `and` keyword; `&` binds at [`ADDITIVE`].
    pub const LOGICAL_AND: u8 = 5;
    pub const EQUALITY: u8 = 6;
    pub const RELATIONAL: u8 = 7;
    pub const RANGE: u8 = 8;
    pub const ADDITIVE: u8 = 9;
    pub const MULTIPLICATIVE: u8 = 10;
    pub const UNARY: u8 = 11;
    pub const POSTFIX: u8 = 12;
    pub const PRIMARY: u8 = 13;
}

/// The widest line a conditional value is written on before it is laid out
/// in its block form instead.
const MAX_LINE_WIDTH: usize = 100;

/// Render an expression at the top of its own precedence context.
pub fn expression(sink: &mut Sink, expr: &Expression, indent: usize) {
    render(sink, expr, indent, precedence::LAMBDA);
}

/// Render an expression statement that starts its own line.
///
/// An assignment written as a statement of its own gives its value the layout
/// [`statement_value`] chooses; any other expression renders as anywhere else.
pub fn statement_expression(sink: &mut Sink, expr: &Expression, indent: usize) {
    if let ExpressionKind::Assignment(target, operator, value) = &expr.node {
        assignment_target(sink, target, indent);
        assignment_operator_between(sink, *operator);
        value_at(sink, value, indent, precedence::ASSIGNMENT);
        return;
    }
    expression(sink, expr, indent);
}

/// Render `value`, the whole value of a lone binding or of an assignment
/// statement, either starting its own line.
///
/// Only there can a conditional with an `else` be written in its block form,
/// `if condition` with each branch indented below it, because the block ends at
/// the dedent that also ends the statement. It is written that way when a
/// branch holds statements, which the one-line form cannot spell, and when the
/// one-line form would run past [`MAX_LINE_WIDTH`]; otherwise it stays on one
/// line, `value if condition else alternative`.
pub fn statement_value(sink: &mut Sink, value: &Expression, indent: usize) {
    value_at(sink, value, indent, precedence::LAMBDA);
}

/// Render `value`, the value of a `return`.
///
/// A conditional with an `else` takes its block form only when a branch holds
/// statements, which the one-line form cannot spell; its length alone leaves
/// it on the `return` line, so a long one-line `return` keeps its line. One
/// written postfix whose last `else` takes a block keeps that form.
pub fn returned_value(sink: &mut Sink, value: &Expression, indent: usize) {
    let block_form = ElseChain::of(value)
        .filter(|chain| chain.has_statement_branch() && !chain.ends_on_postfix_block());
    if let Some(chain) = block_form {
        block_conditional(sink, &chain, indent);
        return;
    }
    expression(sink, value, indent);
}

fn value_at(sink: &mut Sink, value: &Expression, indent: usize, minimum: u8) {
    let Some(chain) = ElseChain::of(value) else {
        render(sink, value, indent, minimum);
        return;
    };
    if chain.ends_on_postfix_block() {
        render(sink, value, indent, minimum);
        return;
    }
    if !chain.has_statement_branch() {
        let start = sink.checkpoint();
        render(sink, value, indent, minimum);
        if sink.widest_line_since(start) <= MAX_LINE_WIDTH {
            return;
        }
        sink.rewind(start);
    }
    block_conditional(sink, &chain, indent);
}

/// A conditional with an `else`, the only kind that has a block form.
struct ElseChain<'a> {
    value: &'a Expression,
    condition: &'a Expression,
    alternative: &'a Expression,
    form: &'a IfStatementType,
}

impl<'a> ElseChain<'a> {
    fn of(expr: &'a Expression) -> Option<Self> {
        let ExpressionKind::Conditional(value, condition, Some(alternative), form) = &expr.node
        else {
            return None;
        };
        Some(Self {
            value,
            condition,
            alternative,
            form,
        })
    }

    /// Whether a branch anywhere along the `else if` chain holds statements.
    fn has_statement_branch(&self) -> bool {
        is_statement_block(self.value)
            || match Self::of(self.alternative) {
                Some(rest) => rest.has_statement_branch(),
                None => is_statement_block(self.alternative),
            }
    }

    /// Whether every link was written postfix, `value if condition else`,
    /// and the last `else` takes an indented block: the form
    /// [`conditional`] writes back as it was written.
    fn ends_on_postfix_block(&self) -> bool {
        if !self.is_written_postfix() || is_statement_block(self.value) {
            return false;
        }
        match Self::of(self.alternative) {
            Some(rest) => rest.ends_on_postfix_block(),
            None => is_statement_block(self.alternative),
        }
    }

    /// Whether the value was written before its condition, as the postfix
    /// form spells it; the prefix form writes it after.
    fn is_written_postfix(&self) -> bool {
        self.value.span.start < self.condition.span.start
    }
}

fn is_statement_block(expr: &Expression) -> bool {
    matches!(expr.node, ExpressionKind::Block(..))
}

/// `if condition` with the value indented below it, then `else` and the
/// alternative; an alternative that is itself a conditional with an `else`
/// continues the chain as `else if`.
fn block_conditional(sink: &mut Sink, chain: &ElseChain<'_>, indent: usize) {
    sink.emit(match chain.form {
        IfStatementType::If => "if ",
        IfStatementType::Unless => "unless ",
    });
    expression(sink, chain.condition, indent);
    conditional_branch(sink, chain.value, indent);
    sink.emit_line(indent);
    sink.emit("else");
    match ElseChain::of(chain.alternative) {
        Some(rest) => {
            sink.emit(" ");
            block_conditional(sink, &rest, indent);
        }
        None => conditional_branch(sink, chain.alternative, indent),
    }
}

/// One branch of a conditional in block form, indented below its keyword.
fn conditional_branch(sink: &mut Sink, value: &Expression, indent: usize) {
    let (statements, tail) = if let ExpressionKind::Block(statements, tail) = &value.node {
        (statements.as_slice(), tail.as_ref())
    } else {
        (&[][..], value)
    };
    for entry in statements {
        sink.emit_line(indent + 1);
        format_statement(sink, entry, indent + 1);
    }
    sink.emit_line(indent + 1);
    statement_value(sink, tail, indent + 1);
    sink.end_block();
}

/// Render `expr`, wrapping it in parentheses when it binds more loosely than
/// `minimum`.
fn render(sink: &mut Sink, expr: &Expression, indent: usize, minimum: u8) {
    let needs_parentheses = precedence_of(&expr.node) < minimum;
    if needs_parentheses {
        sink.emit("(");
    }
    kind(sink, &expr.node, expr.span, indent);
    if needs_parentheses {
        sink.emit(")");
    }
}

/// The binding strength of one expression form.
fn precedence_of(kind: &ExpressionKind) -> u8 {
    match kind {
        ExpressionKind::Assignment(..) => precedence::ASSIGNMENT,
        ExpressionKind::Conditional(..) => precedence::CONDITIONAL,
        ExpressionKind::Binary(_, operator, _) | ExpressionKind::Logical(_, operator, _) => {
            binary_precedence(*operator)
        }
        ExpressionKind::Range(..) => precedence::RANGE,
        ExpressionKind::Guard(..) => precedence::RELATIONAL,
        ExpressionKind::Unary(..) => precedence::UNARY,
        ExpressionKind::Member(..)
        | ExpressionKind::Index(..)
        | ExpressionKind::Call(..)
        | ExpressionKind::Cast(..)
        | ExpressionKind::EnumValue(..) => precedence::POSTFIX,
        ExpressionKind::Lambda(..) => precedence::LAMBDA,
        ExpressionKind::Literal(..)
        | ExpressionKind::Identifier(..)
        | ExpressionKind::ImportPath(..)
        | ExpressionKind::Type(..)
        | ExpressionKind::GenericType(..)
        | ExpressionKind::TypeDeclaration(..)
        | ExpressionKind::StructMember(..)
        | ExpressionKind::List(..)
        | ExpressionKind::Array(..)
        | ExpressionKind::Map(..)
        | ExpressionKind::Tuple(..)
        | ExpressionKind::Set(..)
        | ExpressionKind::Match(..)
        | ExpressionKind::FormattedString(..)
        | ExpressionKind::NamedArgument(..)
        | ExpressionKind::Super
        | ExpressionKind::Block(..) => precedence::PRIMARY,
    }
}

/// The binding strength of a binary operator.
fn binary_precedence(operator: BinaryOp) -> u8 {
    match operator {
        BinaryOp::NullCoalesce => precedence::NULL_COALESCE,
        BinaryOp::Or => precedence::LOGICAL_OR,
        BinaryOp::And => precedence::LOGICAL_AND,
        BinaryOp::Equal | BinaryOp::NotEqual => precedence::EQUALITY,
        BinaryOp::LessThan
        | BinaryOp::LessThanEqual
        | BinaryOp::GreaterThan
        | BinaryOp::GreaterThanEqual
        | BinaryOp::In
        | BinaryOp::Not => precedence::RELATIONAL,
        BinaryOp::Range => precedence::RANGE,
        // `|`, `&` and `^` bind at the additive level, with `+` and `-`: the
        // parser reads all five through one predicate (`is_additive_op`), and
        // only the `and` / `or` keywords sit at the logical levels.
        BinaryOp::Add
        | BinaryOp::Sub
        | BinaryOp::BitwiseOr
        | BinaryOp::BitwiseAnd
        | BinaryOp::BitwiseXor => precedence::ADDITIVE,
        BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod => precedence::MULTIPLICATIVE,
    }
}

/// Render one expression form.
fn kind(sink: &mut Sink, node: &ExpressionKind, span: Span, indent: usize) {
    match node {
        ExpressionKind::Literal(value) => literal(sink, value, span),
        ExpressionKind::Identifier(name, qualifier) => identifier(sink, name, qualifier.as_deref()),
        ExpressionKind::Binary(left, operator, right)
        | ExpressionKind::Logical(left, operator, right) => {
            binary(sink, left, *operator, right, indent)
        }
        ExpressionKind::Unary(operator, operand) => unary(sink, *operator, operand, indent),
        ExpressionKind::Assignment(target, operator, value) => {
            assignment(sink, target, *operator, value, indent)
        }
        ExpressionKind::Conditional(value, condition, alternative, form) => {
            conditional(sink, value, condition, alternative.as_deref(), form, indent)
        }
        ExpressionKind::Range(start, end, form) => range(sink, start, end.as_deref(), form, indent),
        ExpressionKind::Guard(operator, bound) => guard(sink, *operator, bound, indent),
        ExpressionKind::Member(object, member) => member_access(sink, object, member, indent),
        ExpressionKind::Index(object, index) => index_access(sink, object, index, indent),
        ExpressionKind::Call(callee, arguments) => call(sink, callee, arguments, indent),
        ExpressionKind::ImportPath(segments, form) => import_path(sink, segments, form, indent),
        ExpressionKind::Type(declared, is_nullable) => {
            type_expression(sink, declared, *is_nullable, span)
        }
        ExpressionKind::GenericType(name, arguments, declaration) => {
            generic_type(sink, name, arguments, declaration, indent)
        }
        ExpressionKind::TypeDeclaration(name, generics, declaration, bound) => {
            type_declaration(sink, name, generics.as_deref(), declaration, bound, indent)
        }
        ExpressionKind::EnumValue(path, payload) => enum_value(sink, path, payload, indent),
        ExpressionKind::StructMember(name, declared) => struct_member(sink, name, declared, indent),
        ExpressionKind::Lambda(data) => lambda(sink, data, indent),
        ExpressionKind::List(elements) => sequence(sink, "[", elements, "]", indent),
        ExpressionKind::Array(elements, _) => sequence(sink, "[", elements, "]", indent),
        ExpressionKind::Map(entries) => map(sink, entries, indent),
        ExpressionKind::Tuple(elements) => sequence(sink, "(", elements, ")", indent),
        ExpressionKind::Set(elements) => sequence(sink, "{", elements, "}", indent),
        ExpressionKind::Match(subject, branches) => {
            super::statement::match_expression(sink, subject, branches, indent)
        }
        ExpressionKind::FormattedString(parts, specs) => {
            formatted_string(sink, parts, specs, indent)
        }
        ExpressionKind::NamedArgument(name, value) => named_argument(sink, name, value, indent),
        ExpressionKind::Super => sink.emit("super"),
        ExpressionKind::Block(statements, value) => block(sink, statements, value, indent),
        ExpressionKind::Cast(value, target) => cast(sink, value, target, indent),
    }
}

/// `target op value`
fn assignment(
    sink: &mut Sink,
    target: &LeftHandSideExpression,
    operator: crate::ast::operator::AssignmentOp,
    value: &Expression,
    indent: usize,
) {
    assignment_target(sink, target, indent);
    assignment_operator_between(sink, operator);
    render(sink, value, indent, precedence::ASSIGNMENT);
}

/// ` op ` between an assignment's target and its value.
fn assignment_operator_between(sink: &mut Sink, operator: crate::ast::operator::AssignmentOp) {
    sink.emit(" ");
    sink.emit(assignment_operator(operator));
    sink.emit(" ");
}

/// A parameter guard such as `> 0`.
fn guard(
    sink: &mut Sink,
    operator: crate::ast::operator::GuardOp,
    bound: &Expression,
    indent: usize,
) {
    sink.emit(guard_operator(operator));
    sink.emit(" ");
    render(sink, bound, indent, precedence::RANGE);
}

/// `object.member`
fn member_access(sink: &mut Sink, object: &Expression, member: &Expression, indent: usize) {
    render(sink, object, indent, precedence::POSTFIX);
    sink.emit(".");
    render(sink, member, indent, precedence::PRIMARY);
}

/// `object[index]`
fn index_access(sink: &mut Sink, object: &Expression, index: &Expression, indent: usize) {
    render(sink, object, indent, precedence::POSTFIX);
    sink.emit("[");
    expression(sink, index, indent);
    sink.emit("]");
}

/// `callee(arguments)`
fn call(sink: &mut Sink, callee: &Expression, arguments: &CallArguments, indent: usize) {
    render(sink, callee, indent, precedence::POSTFIX);
    let is_out = |position| arguments.out_mark(position).is_some();
    argument_list(sink, arguments, is_out, indent);
}

/// `Name<Argument>`
/// `name<A>` where a call writes type arguments, or `T is Bound` where a type
/// parameter is declared with one: the same node carries both, told apart by
/// whether it declares a bound.
fn generic_type(
    sink: &mut Sink,
    name: &Expression,
    bounds: &[Expression],
    declaration: &crate::ast::types::TypeDeclarationKind,
    indent: usize,
) {
    render(sink, name, indent, precedence::PRIMARY);
    if bounds.is_empty() {
        return;
    }
    match declaration {
        crate::ast::types::TypeDeclarationKind::None => {
            sink.emit("<");
            bound_list(sink, bounds, indent);
            sink.emit(">");
        }
        crate::ast::types::TypeDeclarationKind::Is
        | crate::ast::types::TypeDeclarationKind::Extends
        | crate::ast::types::TypeDeclarationKind::Implements
        | crate::ast::types::TypeDeclarationKind::Includes => {
            sink.emit(" ");
            sink.emit(&declaration.to_string());
            sink.emit(" ");
            bound_list(sink, bounds, indent);
        }
    }
}

/// `A and B and C`: the types a bound list names, as written.
fn bound_list(sink: &mut Sink, bounds: &[Expression], indent: usize) {
    for (index, bound) in bounds.iter().enumerate() {
        if index > 0 {
            sink.emit(" and ");
        }
        expression(sink, bound, indent);
    }
}

/// `Enum.Variant(payload)`
fn enum_value(sink: &mut Sink, path: &Expression, payload: &[Expression], indent: usize) {
    render(sink, path, indent, precedence::POSTFIX);
    if !payload.is_empty() {
        argument_list(sink, payload, |_| false, indent);
    }
}

/// `name Type`, as written in a struct body.
fn struct_member(sink: &mut Sink, name: &Expression, declared: &Expression, indent: usize) {
    render(sink, name, indent, precedence::PRIMARY);
    sink.emit(" ");
    render(sink, declared, indent, precedence::PRIMARY);
}

/// `name: value`, as written at a call site.
fn named_argument(sink: &mut Sink, name: &str, value: &Expression, indent: usize) {
    sink.emit(name);
    sink.emit(": ");
    expression(sink, value, indent);
}

/// `value as Type`
fn cast(sink: &mut Sink, value: &Expression, target: &Expression, indent: usize) {
    render(sink, value, indent, precedence::POSTFIX);
    sink.emit(" as ");
    render(sink, target, indent, precedence::PRIMARY);
}

/// `name`, or `Qualifier.name` when the reference carries a class qualifier.
fn identifier(sink: &mut Sink, name: &str, qualifier: Option<&str>) {
    if let Some(qualifier) = qualifier {
        sink.emit(qualifier);
        sink.emit(".");
    }
    sink.emit(name);
}

/// `left op right`, wrapping either side that binds more loosely.
///
/// Every binary operator in the grammar is left-associative, so the right
/// operand needs one level more strength than the left to stay unwrapped.
fn binary(
    sink: &mut Sink,
    left: &Expression,
    operator: BinaryOp,
    right: &Expression,
    indent: usize,
) {
    let strength = binary_precedence(operator);
    // A range does not chain, so neither side may re-associate.
    let left_minimum = if operator == BinaryOp::Range {
        strength + 1
    } else {
        strength
    };
    render(sink, left, indent, left_minimum);
    sink.emit(" ");
    sink.emit(binary_operator(operator));
    sink.emit(" ");
    render(sink, right, indent, strength + 1);
}

/// A prefix or postfix unary operator applied to its operand.
/// Every unary operator the grammar has is written in front of its operand.
///
/// A space follows the operator when the operand starts with the same symbol.
/// `- - x` written without one is `--x`, which the lexer reads as a single
/// decrement operator: a rewrite that joins them gives back a different
/// program.
fn unary(
    sink: &mut Sink,
    operator: crate::ast::operator::UnaryOp,
    operand: &Expression,
    indent: usize,
) {
    let symbol = unary_operator(operator);
    sink.emit(symbol);
    if would_join_into_one_operator(symbol, operand) {
        sink.emit(" ");
    }
    render(sink, operand, indent, precedence::UNARY);
}

/// Whether writing `symbol` straight against `operand` spells a longer
/// operator than the two of them.
fn would_join_into_one_operator(symbol: &str, operand: &Expression) -> bool {
    let ExpressionKind::Unary(inner, _) = &operand.node else {
        return false;
    };
    let inner_symbol = unary_operator(*inner);
    symbol.ends_with('-') && inner_symbol.starts_with('-')
        || symbol.ends_with('+') && inner_symbol.starts_with('+')
}

/// The left-hand side of an assignment.
fn assignment_target(sink: &mut Sink, target: &LeftHandSideExpression, indent: usize) {
    match target {
        LeftHandSideExpression::Identifier(expr)
        | LeftHandSideExpression::Member(expr)
        | LeftHandSideExpression::Index(expr) => render(sink, expr, indent, precedence::POSTFIX),
    }
}

/// `value if condition else alternative`, the postfix form the parser reads.
/// An alternative that holds statements is the block indented below `else`.
fn conditional(
    sink: &mut Sink,
    value: &Expression,
    condition: &Expression,
    alternative: Option<&Expression>,
    form: &IfStatementType,
    indent: usize,
) {
    render(sink, value, indent, precedence::NULL_COALESCE);
    match form {
        IfStatementType::If => sink.emit(" if "),
        IfStatementType::Unless => sink.emit(" unless "),
    }
    render(sink, condition, indent, precedence::CONDITIONAL);
    match alternative {
        Some(block) if is_statement_block(block) => {
            sink.emit(" else");
            conditional_branch(sink, block, indent);
        }
        Some(alternative) => {
            sink.emit(" else ");
            render(sink, alternative, indent, precedence::CONDITIONAL);
        }
        None => {}
    }
}

/// `start..end`, `start..=end`, or a bare iterable.
fn range(
    sink: &mut Sink,
    start: &Expression,
    end: Option<&Expression>,
    form: &RangeExpressionType,
    indent: usize,
) {
    match form {
        RangeExpressionType::IterableObject => {
            expression(sink, start, indent);
        }
        RangeExpressionType::Exclusive | RangeExpressionType::Inclusive => {
            render(sink, start, indent, precedence::RANGE + 1);
            sink.emit(match form {
                RangeExpressionType::Inclusive => "..=",
                RangeExpressionType::Exclusive | RangeExpressionType::IterableObject => "..",
            });
            if let Some(end) = end {
                render(sink, end, indent, precedence::RANGE + 1);
            }
        }
    }
}

/// `use a.b`, `use a.*`, `use a.{b, c as d}`.
fn import_path(sink: &mut Sink, segments: &[Expression], form: &ImportPathKind, indent: usize) {
    for (index, segment) in segments.iter().enumerate() {
        if index > 0 {
            sink.emit(".");
        }
        expression(sink, segment, indent);
    }
    match form {
        ImportPathKind::Simple => {}
        ImportPathKind::Wildcard => sink.emit(".*"),
        ImportPathKind::Multi(items) => {
            sink.emit(".{");
            for (index, (item, alias)) in items.iter().enumerate() {
                if index > 0 {
                    sink.emit(", ");
                }
                expression(sink, item, indent);
                if let Some(alias) = alias {
                    sink.emit(" as ");
                    expression(sink, alias, indent);
                }
            }
            sink.emit("}");
        }
    }
}

/// `Name<G> declaration Bound`, as written in a generic parameter list.
fn type_declaration(
    sink: &mut Sink,
    name: &Expression,
    generics: Option<&[Expression]>,
    declaration: &crate::ast::types::TypeDeclarationKind,
    targets: &[Expression],
    indent: usize,
) {
    render(sink, name, indent, precedence::PRIMARY);
    generic_arguments(sink, generics);
    if targets.is_empty() {
        return;
    }
    match declaration {
        crate::ast::types::TypeDeclarationKind::None => sink.emit(" "),
        crate::ast::types::TypeDeclarationKind::Is
        | crate::ast::types::TypeDeclarationKind::Extends
        | crate::ast::types::TypeDeclarationKind::Implements
        | crate::ast::types::TypeDeclarationKind::Includes => {
            sink.emit(" ");
            sink.emit(&declaration.to_string());
            sink.emit(" ");
        }
    }
    bound_list(sink, targets, indent);
}

/// An anonymous function or arrow lambda.
fn lambda(sink: &mut Sink, data: &LambdaData, indent: usize) {
    sink.emit("fn");
    function_modifiers_suffix(sink, data);
    generic_arguments(sink, data.generics.as_deref());
    parameter_list(sink, &data.params);
    if let Some(return_type) = &data.return_type {
        sink.emit(" ");
        render(sink, return_type, indent, precedence::PRIMARY);
    }
    super::statement::lambda_body(sink, &data.body, indent);
}

/// Modifiers that a lambda carries, such as `async`.
fn function_modifiers_suffix(sink: &mut Sink, data: &LambdaData) {
    let mut modifiers = Sink::new();
    function_modifiers(&mut modifiers, &data.properties);
    if modifiers.is_empty() {
        return;
    }
    sink.emit(" ");
    sink.emit(modifiers.text().trim_end());
}

/// A parenthesised argument list, each argument at a position `is_out` names
/// written after `out`.
fn argument_list(
    sink: &mut Sink,
    arguments: &[Expression],
    is_out: impl Fn(usize) -> bool,
    indent: usize,
) {
    sink.emit("(");
    for (index, argument) in arguments.iter().enumerate() {
        if index > 0 {
            close_open_block(sink, indent);
            sink.emit(", ");
        }
        if is_out(index) {
            sink.emit("out ");
        }
        expression(sink, argument, indent);
    }
    close_open_block(sink, indent);
    sink.emit(")");
}

/// Start a fresh line at `indent` when the text ends in a block body.
///
/// The parser closes a block only at a dedent, so a separator or closer
/// written on the block's last line would be read as part of the block — or,
/// after a comment there, be swallowed by it. On the line below, at the
/// enclosing statement's indent, it continues the expression the block sits in.
fn close_open_block(sink: &mut Sink, indent: usize) {
    if sink.ends_in_open_block() {
        sink.emit_line(indent);
    }
}

/// A bracketed, braced, or parenthesised sequence of elements.
fn sequence(sink: &mut Sink, open: &str, elements: &[Expression], close: &str, indent: usize) {
    sink.emit(open);
    for (index, element) in elements.iter().enumerate() {
        if index > 0 {
            close_open_block(sink, indent);
            sink.emit(", ");
        }
        expression(sink, element, indent);
    }
    close_open_block(sink, indent);
    sink.emit(close);
}

/// `{key: value, ...}`, or `{}` when empty.
fn map(sink: &mut Sink, entries: &[(Expression, Expression)], indent: usize) {
    sink.emit("{");
    for (index, (key, value)) in entries.iter().enumerate() {
        if index > 0 {
            close_open_block(sink, indent);
            sink.emit(", ");
        }
        expression(sink, key, indent);
        sink.emit(": ");
        expression(sink, value, indent);
    }
    close_open_block(sink, indent);
    sink.emit("}");
}

/// An interpolated string: literal parts are text, the rest are `{...}` holes.
fn formatted_string(
    sink: &mut Sink,
    parts: &[Expression],
    specs: &[(usize, crate::ast::format_spec::FormatSpec)],
    indent: usize,
) {
    sink.emit("f\"");
    for (index, part) in parts.iter().enumerate() {
        let spec = specs
            .iter()
            .find(|(at, _)| *at == index)
            .map(|(_, spec)| spec);
        // A literal segment is the text between holes; anything else is a
        // hole, and so is anything a spec formats.
        if let (ExpressionKind::Literal(crate::ast::literal::Literal::String(text)), None) =
            (&part.node, spec)
        {
            sink.emit(&super::helpers::escape_string(text));
            continue;
        }
        sink.emit("{");
        sink.interpolation(|sink| expression(sink, part, indent));
        if let Some(spec) = spec {
            sink.emit(":");
            sink.emit(&spec.text);
        }
        sink.emit("}");
    }
    sink.emit("\"");
}

/// A block whose last expression is its value.
fn block(sink: &mut Sink, statements: &[crate::ast::Statement], value: &Expression, indent: usize) {
    for entry in statements {
        sink.emit_line(indent + 1);
        format_statement(sink, entry, indent + 1);
    }
    sink.emit_line(indent + 1);
    expression(sink, value, indent + 1);
}
