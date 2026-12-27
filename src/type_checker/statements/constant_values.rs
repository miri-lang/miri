// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The value a binding that cannot be reassigned holds at compile time, when
//! it is an array or tuple literal, and the refusal of a `const` that holds
//! no compile-time value.
//!
//! A `const` holds a number, a bool, a string, or an array or tuple literal
//! whose every element is itself one of those. A number, bool or string is
//! recorded as a [`Literal`](crate::ast::literal::Literal); an array or tuple
//! is recorded as the literal itself with every element replaced by its
//! value, so the literal no longer names any binding and reads the same
//! wherever it is lowered. Each read builds it, as the literal would be built
//! where it is written; values are copied on write, so building one per read
//! cannot be observed.

use crate::ast::formatter::helpers::binary_operator;
use crate::ast::operator::BinaryOp;
use crate::ast::statement::VariableDeclaration;
use crate::ast::types::{Type, TypeKind};
use crate::ast::{Expression, ExpressionKind};
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::context::Context;
use crate::type_checker::diagnostics::spelled;
use crate::type_checker::statements::constant_operators::Unfolded;
use crate::type_checker::TypeChecker;

impl TypeChecker {
    /// The array or tuple `init` evaluates to at compile time: an array or
    /// tuple literal of constants, or the name of a binding that holds one.
    /// `None` when `init` is anything else or an element of it has no
    /// compile-time value.
    pub(crate) fn aggregate_value(
        &self,
        init: &Expression,
        context: &Context,
    ) -> Option<Expression> {
        self.constant_aggregate(init, context)
            .or_else(|| Self::named_aggregate(init, context))
    }

    /// `init`, an array or tuple literal, with each element written as its
    /// compile-time value.
    fn constant_aggregate(&self, init: &Expression, context: &Context) -> Option<Expression> {
        let node = if let ExpressionKind::List(items) = &init.node {
            ExpressionKind::List(self.constant_elements(items, context)?)
        } else if let ExpressionKind::Array(items, size) = &init.node {
            ExpressionKind::Array(self.constant_elements(items, context)?, size.clone())
        } else if let ExpressionKind::Tuple(items) = &init.node {
            ExpressionKind::Tuple(self.constant_elements(items, context)?)
        } else {
            return None;
        };
        Some(Expression {
            id: init.id,
            node,
            span: init.span,
        })
    }

    fn constant_elements(
        &self,
        items: &[Expression],
        context: &Context,
    ) -> Option<Vec<Expression>> {
        (items.iter())
            .map(|item| self.constant_element(item, context))
            .collect()
    }

    /// One element of an array or tuple literal written as its compile-time
    /// value: a nested array or tuple, or a number, bool or string literal
    /// typed as the element is.
    fn constant_element(&self, item: &Expression, context: &Context) -> Option<Expression> {
        if let Some(aggregate) = self.aggregate_value(item, context) {
            return Some(aggregate);
        }
        let kind = &self.get_type(item.id)?.kind;
        let literal = self.constant_literal(item, kind, context)?;
        Some(Expression {
            id: item.id,
            node: ExpressionKind::Literal(literal),
            span: item.span,
        })
    }

    /// The array or tuple the binding `init` names holds, when it cannot be
    /// reassigned.
    fn named_aggregate(init: &Expression, context: &Context) -> Option<Expression> {
        let ExpressionKind::Identifier(name, _) = &init.node else {
            return None;
        };
        let info = context.resolve_info(name)?;
        if info.mutable && !info.is_constant {
            return None;
        }
        info.aggregate_value.as_deref().cloned()
    }

    /// Refuses the `const` declared by `decl` when its initializer has no
    /// compile-time value, saying why. A read would otherwise find nothing to
    /// read: a module's top-level statements never run.
    ///
    /// An integer operation in the initializer that overflows the type it
    /// computes at is refused where it is written, and not here.
    pub(crate) fn refuse_const_without_value(
        &mut self,
        decl: &VariableDeclaration,
        ty: &Type,
        span: Span,
        context: &Context,
    ) {
        let Some(init) = decl.initializer.as_deref() else {
            return;
        };
        if matches!(ty.kind, TypeKind::Error) {
            return;
        }
        let reason = self.unfolded_reason(init, &ty.kind, context);
        if let Some((message, help)) = no_value_refusal(&decl.name, ty, &reason) {
            self.report_error_with_help(
                DiagnosticCode::TypConstantWithoutValue,
                message,
                span,
                help,
            );
        }
    }

    /// Why `init` has no compile-time value at `kind`: why the first element
    /// of an array or tuple literal that has none has none, or why folding
    /// `init` gives none.
    fn unfolded_reason(&self, init: &Expression, kind: &TypeKind, context: &Context) -> Unfolded {
        let (ExpressionKind::List(items)
        | ExpressionKind::Array(items, _)
        | ExpressionKind::Tuple(items)) = &init.node
        else {
            return self
                .constant_fold(init, kind, context)
                .err()
                .unwrap_or(Unfolded::NotConstant);
        };
        (items.iter())
            .filter(|item| self.constant_element(item, context).is_none())
            .find_map(|item| {
                let kind = &self.get_type(item.id)?.kind;
                Some(self.unfolded_reason(item, kind, context))
            })
            .unwrap_or(Unfolded::NotConstant)
    }
}

/// The message and help refusing the `const` `name` of type `ty` for
/// `reason`; `None` when the reason is refused where it is written.
fn no_value_refusal(name: &str, ty: &Type, reason: &Unfolded) -> Option<(String, String)> {
    let function = name.to_lowercase();
    let run_time_help = format!(
        "return the value from a function, `fn {function}()`, and call it where '{name}' is \
         read, or bind it with `let` in the function that uses it."
    );
    Some(match reason {
        Unfolded::RefusedWhereWritten => return None,
        Unfolded::NotConstant => (
            format!(
                "'{name}' is a `const`, but its value is not known at compile time: a `const` \
                 holds a number, a bool, a string, or an array or tuple literal of them"
            ),
            run_time_help,
        ),
        Unfolded::NotANumber(op) => nan_refusal(*op, name, &function, ty),
        Unfolded::OutOfRange { op, value, kind } => overflow_refusal(*op, *value, name, kind),
        Unfolded::DivisionByZero(op) => (
            format!(
                "'{name}' is a `const`, but its value is a division by zero: the `{}` in its \
                 initializer divides by zero, and the program would stop on it",
                binary_operator(*op)
            ),
            "change the divisor to a constant other than zero".to_string(),
        ),
        Unfolded::NegativeCount(count) => (
            format!(
                "'{name}' is a `const`, but its value is a string repeated {count} times: a \
                 repetition count must be zero or more, and the program would stop on a \
                 negative one"
            ),
            "repeat the string zero or more times; zero times is the empty string".to_string(),
        ),
        Unfolded::TooLong(length) => (
            too_long(name, *length),
            format!("build it while the program runs: {run_time_help}"),
        ),
    })
}

/// The message and help for a float operation `op` that gives NaN in the
/// initializer of the `const` `name` of type `ty`: a value that may be
/// missing is an optional, which the reader cannot pass over the way a NaN
/// is passed over.
fn nan_refusal(op: BinaryOp, name: &str, function: &str, ty: &Type) -> (String, String) {
    (
        format!(
            "'{name}' is a `const`, but its value is NaN: the `{}` in its initializer gives \
             NaN, which is no number and is not equal to itself, so no `const` holds one",
            binary_operator(op)
        ),
        format!(
            "a value that may be missing is an optional, which every reader has to handle: \
             return `None` from a function, `fn {function}() {}?`, and call it where '{name}' \
             is read",
            spelled(ty)
        ),
    )
}

/// The message and help for an integer operation `op` whose result `value`
/// (`None` past 128 bits) `kind` cannot hold, in the initializer of the
/// `const` `name`.
fn overflow_refusal(
    op: BinaryOp,
    value: Option<i128>,
    name: &str,
    kind: &TypeKind,
) -> (String, String) {
    let result = value.map_or_else(|| "a value past 128 bits".to_string(), |v| v.to_string());
    let kind = crate::type_checker::diagnostics::spelled_kind(kind);
    (
        format!(
            "'{name}' is a `const`, but its value overflows: the `{}` in its initializer gives \
             {result}, which `{kind}` cannot hold, and the program would stop on the overflow",
            binary_operator(op)
        ),
        format!(
            "declare the constants it computes from at a type wide enough for every step, or \
             change the arithmetic so every step stays inside `{kind}`"
        ),
    )
}

/// The message for a repetition of `length` bytes (`None` past `usize`) in
/// the initializer of the `const` `name`.
fn too_long(name: &str, length: Option<usize>) -> String {
    match length {
        Some(length) => format!(
            "'{name}' is a `const`, but its value is a string of {length} bytes, longer than \
             the 1 MiB the compiler builds a repeated string to"
        ),
        None => format!(
            "'{name}' is a `const`, but its value is a string longer than the 1 MiB the \
             compiler builds a repeated string to"
        ),
    }
}
