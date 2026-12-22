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

use crate::ast::statement::VariableDeclaration;
use crate::ast::types::{Type, TypeKind};
use crate::ast::{Expression, ExpressionKind};
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::context::Context;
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
    /// compile-time value. A read would otherwise find nothing to read: a
    /// module's top-level statements never run.
    ///
    /// An integer operation in the initializer that overflows the type it
    /// computes at is refused where it is written, and not here.
    ///
    /// TODO: a fold the program would stop on that is not such an operation
    /// (a negative repetition count, a repetition past the compile-time size
    /// cap) or a float result that is NaN also leaves the initializer without
    /// a value, and is refused here with the message for a value not known
    /// until the program runs, which is not why. The refusal should name the
    /// count, the cap or the NaN.
    pub(crate) fn refuse_const_without_value(
        &mut self,
        decl: &VariableDeclaration,
        ty: &Type,
        span: Span,
    ) {
        if decl.initializer.is_none() || matches!(ty.kind, TypeKind::Error) {
            return;
        }
        let name = &decl.name;
        self.report_error_with_help(
            DiagnosticCode::TypConstantWithoutValue,
            format!(
                "'{name}' is a `const`, but its value is not known at compile time: a `const` \
                 holds a number, a bool, a string, or an array or tuple literal of them"
            ),
            span,
            format!(
                "return the value from a function, `fn {fn_name}()`, and call it where '{name}' \
                 is read, or bind it with `let` in the function that uses it.",
                fn_name = name.to_lowercase()
            ),
        );
    }
}
