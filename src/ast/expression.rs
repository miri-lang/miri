// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use crate::ast::call_arguments::CallArguments;
use crate::ast::common::{FunctionProperties, Parameter};
use crate::ast::format_spec::FormatSpec;
use crate::ast::literal::Literal;
use crate::ast::node::IdNode;
use crate::ast::operator::{AssignmentOp, BinaryOp, GuardOp, UnaryOp};
use crate::ast::pattern::MatchBranch;
use crate::ast::statement::{IfStatementType, Statement};
use crate::ast::types::{Type, TypeDeclarationKind};
use crate::error::syntax::Span;
use std::fmt;

/// Data for a lambda expression, boxed to reduce `ExpressionKind` enum size.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LambdaData {
    pub generics: Option<Vec<Expression>>,
    pub params: Vec<Parameter>,
    pub return_type: Option<Box<Expression>>,
    pub body: Box<Statement>,
    pub properties: FunctionProperties,
}

/// The kind of range expression.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RangeExpressionType {
    /// Exclusive range: `1..10`
    Exclusive,
    /// Inclusive range: `1..=10`
    Inclusive,
    /// An iterable object (e.g. a string or collection used in a for loop).
    IterableObject,
}

/// The kind of import path in a `use` statement.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ImportPathKind {
    /// Single item import: `use foo.bar`
    Simple,
    /// Wildcard import: `use foo.*`
    Wildcard,
    /// Multi-item import: `use foo.{bar, baz as b}`
    Multi(Vec<(Expression, Option<Box<Expression>>)>),
}

/// Represents a left-hand side expression, which can be an identifier or a more complex expression
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum LeftHandSideExpression {
    Identifier(Box<Expression>),
    Member(Box<Expression>),
    Index(Box<Expression>),
}

impl LeftHandSideExpression {
    /// The expression the target is written as.
    pub fn expression(&self) -> &Expression {
        match self {
            LeftHandSideExpression::Identifier(e)
            | LeftHandSideExpression::Member(e)
            | LeftHandSideExpression::Index(e) => e,
        }
    }

    pub fn span(&self) -> Span {
        match self {
            LeftHandSideExpression::Identifier(e) => e.span,
            LeftHandSideExpression::Member(e) => e.span,
            LeftHandSideExpression::Index(e) => e.span,
        }
    }
}

/// Represents an expression
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ExpressionKind {
    /// A literal value (e.g., number, string, boolean).
    Literal(Literal),

    /// An identifier (e.g., variable name) with an optional class qualifier.
    Identifier(String, Option<String>),

    /// A binary operation (e.g., `a + b`).
    Binary(Box<Expression>, BinaryOp, Box<Expression>),

    /// A logical operation (e.g., `a && b`).
    Logical(Box<Expression>, BinaryOp, Box<Expression>),

    /// A unary operation (e.g., `-a`, `!a`).
    Unary(UnaryOp, Box<Expression>),

    /// An assignment operation (e.g., `a = b`).
    Assignment(Box<LeftHandSideExpression>, AssignmentOp, Box<Expression>),

    /// A conditional expression (`then if condition else otherwise`, or an
    /// `if` read as a value): the value when the condition holds, the
    /// condition, and the value when it does not.
    Conditional(
        Box<Expression>,
        Box<Expression>,
        Option<Box<Expression>>,
        IfStatementType,
    ),

    /// A range expression (e.g., `1..10`).
    Range(
        Box<Expression>,
        Option<Box<Expression>>,
        RangeExpressionType,
    ),

    /// A guard expression.
    Guard(GuardOp, Box<Expression>),

    /// A member access expression (e.g., `object.property`).
    Member(Box<Expression>, Box<Expression>),

    /// An index access expression (e.g., `object[index]`).
    Index(Box<Expression>, Box<Expression>),

    /// A function call (e.g., `foo(a, out b)`).
    Call(Box<Expression>, CallArguments),

    /// An import path (e.g., `use a.b.c`).
    ImportPath(Vec<Expression>, ImportPathKind),

    /// A type expression wrapper (e.g., when a type is used as an expression).
    Type(Box<Type>, bool),

    /// A type parameter as declared: its name, the types its bounds name
    /// (none, one, or several joined with `and`) and the keyword they are
    /// written after (e.g., `T implements Comparable and Hashable`).
    GenericType(Box<Expression>, Vec<Expression>, TypeDeclarationKind),

    /// A type declaration expression (e.g., `T extends SomeClass`): its
    /// name, its own type parameters, the keyword and the types it names
    /// (several joined with `and` after `implements` or `includes`).
    TypeDeclaration(
        Box<Expression>,
        Option<Vec<Expression>>,
        TypeDeclarationKind,
        Vec<Expression>,
    ),

    /// An enum value reference (e.g., `Option::Some(5)`).
    EnumValue(Box<Expression>, Vec<Expression>),

    /// A struct member declaration (e.g., in a struct definition `x int`).
    StructMember(Box<Expression>, Box<Expression>),

    /// A lambda function (e.g., `fn (x int) int: x + 1`).
    /// Boxed to reduce enum size since lambda data is large.
    Lambda(Box<LambdaData>),

    /// A list literal (e.g., `[1, 2, 3]`).
    List(Vec<Expression>),

    /// An array literal (fixed size).
    Array(Vec<Expression>, Box<Expression>),

    /// A map literal (e.g., `{'a': 1, 'b': 2}`).
    Map(Vec<(Expression, Expression)>),

    /// A tuple literal (e.g., `(1, "a")`).
    Tuple(Vec<Expression>),

    /// A set literal (e.g., `{1, 2, 3}`).
    Set(Vec<Expression>),

    /// A match expression.
    Match(Box<Expression>, Vec<MatchBranch>),

    /// An interpolated string (f-string e.g. `f"hello {name}"`): its parts in
    /// order, and the format spec written after `:` in an interpolation, keyed
    /// by the index of the part it formats.
    FormattedString(Vec<Expression>, Vec<(usize, FormatSpec)>),

    /// A named argument in a function call (e.g., `foo(a: 1)`).
    NamedArgument(String, Box<Expression>),

    /// A super reference for calling parent class methods (e.g., `super.init()`).
    Super,

    /// A block expression: a sequence of statements followed by a final expression.
    /// Used for multi-statement blocks in if-expressions, e.g.:
    /// let result = if true
    ///     let y = 20
    ///     x + y
    Block(Vec<Statement>, Box<Expression>),

    /// A cast expression (e.g., `x as int`, `3.14 as float`).
    /// The first Expression is the value being cast; the second is the target type
    /// (parsed as a type expression).
    Cast(Box<Expression>, Box<Expression>),
}

/// An expression node (wraps `ExpressionKind` with an ID and span).
pub type Expression = IdNode<ExpressionKind>;

/// Wraps an expression in `Some(Box<...>)` for use in optional fields.
pub fn opt_expr(expr: Expression) -> Option<Box<Expression>> {
    Some(Box::new(expr))
}

impl fmt::Display for ExpressionKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Only leaf-like variants have a source-form rendering at this layer;
        // composite expressions fall through to Debug because pretty-printing
        // them belongs to a downstream formatter, not the AST.
        match self {
            ExpressionKind::Type(t, _) => write!(f, "{}", t),
            ExpressionKind::Identifier(name, _) => write!(f, "{}", name),
            ExpressionKind::GenericType(name, _, _) => write!(f, "{}", name.node),
            ExpressionKind::Literal(literal) => write!(f, "{}", literal),
            ExpressionKind::Binary(..)
            | ExpressionKind::Logical(..)
            | ExpressionKind::Unary(..)
            | ExpressionKind::Assignment(..)
            | ExpressionKind::Conditional(..)
            | ExpressionKind::Range(..)
            | ExpressionKind::Guard(..)
            | ExpressionKind::Member(..)
            | ExpressionKind::Index(..)
            | ExpressionKind::Call(..)
            | ExpressionKind::ImportPath(..)
            | ExpressionKind::TypeDeclaration(..)
            | ExpressionKind::EnumValue(..)
            | ExpressionKind::StructMember(..)
            | ExpressionKind::Lambda(..)
            | ExpressionKind::List(..)
            | ExpressionKind::Array(..)
            | ExpressionKind::Map(..)
            | ExpressionKind::Tuple(..)
            | ExpressionKind::Set(..)
            | ExpressionKind::Match(..)
            | ExpressionKind::FormattedString(..)
            | ExpressionKind::NamedArgument(..)
            | ExpressionKind::Super
            | ExpressionKind::Block(..)
            | ExpressionKind::Cast(..) => write!(f, "{:?}", self),
        }
    }
}

/// The parameter position each written argument binds, with the expression
/// that supplies its value: a named argument binds the parameter it names,
/// every other the position it is written in.
///
/// The type checker has refused a name no parameter carries, so a name that
/// matches none here keeps its written position.
pub fn bind_arguments_to_parameters<'a>(
    args: &'a [Expression],
    param_names: &[&str],
) -> Vec<(usize, &'a Expression)> {
    args.iter()
        .enumerate()
        .map(|(written, arg)| {
            let ExpressionKind::NamedArgument(name, value) = &arg.node else {
                return (written, arg);
            };
            let position = param_names
                .iter()
                .position(|param| *param == name.as_str())
                .unwrap_or(written);
            (position, value.as_ref())
        })
        .collect()
}
