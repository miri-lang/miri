// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! How `==` compares two instances of a class.
//!
//! A class instance is a value, so there is no identity to compare it by:
//! `==` on a class runs an `equals` or is refused. The `equals` is the one the
//! class writes or inherits, or the one `Equatable`'s default gives a class
//! that writes none, which compares every field. Such a default, and
//! `Hashable`'s default `hash`, are bodies that call a field intrinsic alone
//! ([`FieldIntrinsic`]); the trait declaring one records it, and a class
//! running it has the generated form. [`TypeChecker::class_equality`] is the
//! one answer every question about a class's `==` reads.
//!
//! A generated `equals` compares the fields of the class it is compiled for,
//! so it is refused where it could be asked about anything else: a class
//! extending one whose `equals` is generated would be compared as its base,
//! and a field `==` cannot compare leaves it with nothing to compare. A
//! generated `hash` folds the same fields, so it stands only beside a
//! generated `equals`.

use super::context::{resolve_method_source, Context, MethodSource, TypeDefinition};
use super::operators::Uncomparable;
use super::TypeChecker;
use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::field_intrinsic::FieldIntrinsic;
use crate::ast::statement::{Statement, StatementKind};
use crate::ast::types::{Type, EQUALS_METHOD_NAME, HASH_METHOD_NAME};
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::diagnostics::shown_type_name;
use crate::type_checker::CalleeKind;
use std::collections::BTreeSet;

/// Where the `equals` `==` runs on a class's instances comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClassEquality {
    /// An `equals` the class or a class it extends writes, or a trait default
    /// the program wrote.
    Written,
    /// The `equals` generated over the class's fields.
    Generated,
    /// No `equals` at all: `==` on the class is refused.
    Absent,
}

impl TypeChecker {
    /// How `==` compares two instances of the class `class`.
    pub(crate) fn class_equality(&self, class: &str) -> ClassEquality {
        match self.method_source(class, EQUALS_METHOD_NAME) {
            None => ClassEquality::Absent,
            Some(true) => ClassEquality::Generated,
            Some(false) => ClassEquality::Written,
        }
    }

    /// Whether the class `class` runs the `hash` generated over its fields.
    pub(crate) fn runs_generated_hash(&self, class: &str) -> bool {
        self.method_source(class, HASH_METHOD_NAME) == Some(true)
    }

    /// Whether the class `class` runs a body for `method`, and whether that
    /// body is a generated one; `None` when it runs none.
    fn method_source(&self, class: &str, method: &str) -> Option<bool> {
        let definitions = &self.type_table.global_type_definitions;
        match resolve_method_source(definitions, class, method)? {
            MethodSource::Default(default) => Some(matches!(
                definitions.get(default.trait_name),
                Some(TypeDefinition::Trait(definition))
                    if definition.generated_defaults.contains(method)
            )),
            MethodSource::Declared { .. } | MethodSource::AbstractOnly { .. } => Some(false),
        }
    }

    /// The methods among a trait's `statements` whose default body is a call
    /// of a field intrinsic alone, resolved where the trait is declared.
    pub(crate) fn generated_defaults(
        &self,
        statements: &[&Statement],
        context: &Context,
    ) -> BTreeSet<String> {
        statements
            .iter()
            .filter_map(|statement| {
                let StatementKind::FunctionDeclaration(decl) = &statement.node else {
                    return None;
                };
                decl.body
                    .as_deref()
                    .and_then(returned_call)
                    .filter(|callee| names_field_intrinsic(callee, context))
                    .map(|_| decl.name.clone())
            })
            .collect()
    }

    /// Refuses what a class's generated `equals` or `hash` cannot answer:
    /// extending a class whose `equals` is generated, a field `==` cannot
    /// compare, and a generated `hash` beside an `equals` it does not fold.
    pub(crate) fn check_generated_members(&mut self, class: &str, base: Option<&str>, span: Span) {
        if let Some(base) = base {
            if self.class_equality(base) == ClassEquality::Generated {
                self.refuse_extended_generated_equality(class, base, span);
            }
        }
        match self.class_equality(class) {
            ClassEquality::Generated => self.refuse_uncomparable_fields(class, span),
            ClassEquality::Written if self.runs_generated_hash(class) => {
                self.refuse_generated_hash_beside_written_equals(class, span)
            }
            ClassEquality::Absent if self.runs_generated_hash(class) => {
                self.refuse_generated_hash_without_equality(class, span)
            }
            ClassEquality::Written | ClassEquality::Absent => {}
        }
    }

    // TODO: extending a class whose `equals` is generated should compile: the
    // subclass's generated `equals` compares the fields it adds, and two
    // instances of different classes held at the base compare unequal. That
    // needs a MIR operand reading an instance's runtime class (the vtable
    // word), which lowering has none of, and `==` at the base dispatching to
    // the subclass's copy. Until both exist the clause is refused here.
    /// Refuse `class` extending `base` when `base`'s `equals` is generated,
    /// which compares only `base`'s fields and cannot tell the two apart.
    fn refuse_extended_generated_equality(&mut self, class: &str, base: &str, span: Span) {
        let (class, base) = (shown_type_name(class), shown_type_name(base));
        self.report_error_with_help(
            DiagnosticCode::TypEqualityNotSupported,
            format!(
                "'{class}' extends '{base}', whose `equals` is generated: it compares the \
                 fields of '{base}' alone and cannot tell two classes extending it apart"
            ),
            span,
            format!(
                "write `public fn equals(other Self) bool` on '{base}', comparing what makes \
                 two of its values equal"
            ),
        );
    }

    /// Refuses the generated `equals` of `class` at the first field `==`
    /// cannot compare, naming it.
    fn refuse_uncomparable_fields(&mut self, class: &str, span: Span) {
        let Some((field, field_ty, reason)) = self.first_uncomparable_field(class) else {
            return;
        };
        let shown = shown_type_name(class);
        self.report_error_with_help(
            DiagnosticCode::TypEqualityNotSupported,
            format!(
                "'{shown}' implements Equatable with a generated `equals`, but its field \
                 '{field}' is a '{field_ty}', which `==` cannot compare: {}",
                reason.message()
            ),
            span,
            format!(
                "write `public fn equals(other Self) bool` on '{shown}', comparing the fields \
                 that make two of its values equal"
            ),
        );
    }

    /// The first field of `class`, inherited fields first, that `==` cannot
    /// compare, with its type and the reason.
    fn first_uncomparable_field(&self, class: &str) -> Option<(String, Type, Uncomparable)> {
        let definitions = &self.type_table.global_type_definitions;
        let Some(TypeDefinition::Class(definition)) = definitions.get(class) else {
            return None;
        };
        super::context::collect_class_fields_all(definition, definitions)
            .into_iter()
            .find_map(|(field, info)| {
                let reason = self.check_type_structurally_comparable(&info.ty).err()?;
                Some((field.to_string(), info.ty.clone(), reason))
            })
    }

    fn refuse_generated_hash_beside_written_equals(&mut self, class: &str, span: Span) {
        let shown = shown_type_name(class);
        self.report_error_with_help(
            DiagnosticCode::TypHashingNotSupported,
            format!(
                "'{shown}' defines its own 'equals' but no 'hash' consistent with it: the \
                 generated 'hash' folds every field, which its 'equals' may not compare"
            ),
            span,
            format!(
                "write 'public fn hash() int' on '{shown}', returning the same value for any \
                 two values its 'equals' calls equal"
            ),
        );
    }

    fn refuse_generated_hash_without_equality(&mut self, class: &str, span: Span) {
        let shown = shown_type_name(class);
        self.report_error_with_help(
            DiagnosticCode::TypEqualityNotSupported,
            format!(
                "'{shown}' implements Hashable but has no `equals`: a hash places values `==` \
                 then matches"
            ),
            span,
            format!(
                "add Equatable to the traits '{shown}' implements: its generated `equals` and \
                 `hash` compare and fold the same fields"
            ),
        );
    }
}

/// The callee of the call a body returns and does nothing else: `return f(..)`
/// or `: f(..)`.
fn returned_call(body: &Statement) -> Option<&Expression> {
    let statement = if let StatementKind::Block(statements) = &body.node {
        let [only] = statements.as_slice() else {
            return None;
        };
        only
    } else {
        body
    };
    let value = if let StatementKind::Return(Some(value)) = &statement.node {
        value.as_ref()
    } else if let StatementKind::Expression(value) = &statement.node {
        value
    } else {
        return None;
    };
    let ExpressionKind::Call(callee, _) = &value.node else {
        return None;
    };
    Some(callee.as_ref())
}

/// Whether `callee` names, where it is written, a declaration made
/// `intrinsic` under one of the field intrinsics' names.
fn names_field_intrinsic(callee: &Expression, context: &Context) -> bool {
    let ExpressionKind::Identifier(name, _) = &callee.node else {
        return false;
    };
    context.resolve_info(name).is_some_and(|info| {
        CalleeKind::of(info) == CalleeKind::Intrinsic
            && FieldIntrinsic::from_name(info.original_name.as_deref().unwrap_or(name)).is_some()
    })
}
