// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The checks a destructuring binding needs beyond the plain bindings it
//! expands to: the value is a tuple with one element per part, and no name is
//! bound twice.
//!
//! The parts are bound by the bindings the expansion wrote, each reading its
//! element of the tuple. A refused binding takes the error type, so those
//! reads add no second report of the same mistake.

use crate::ast::statement::VariableDeclaration;
use crate::ast::types::{Type, TypeKind};
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::diagnostics::spelled;
use crate::type_checker::TypeChecker;

impl TypeChecker {
    /// The type `declaration` binds when its value is `value`: `value` itself,
    /// unless the declaration destructures a value that is not a tuple of as
    /// many elements as it names parts, which is refused, binding the error
    /// type. `repair` says what to write instead of the parentheses.
    pub(crate) fn destructured_type(
        &mut self,
        declaration: &VariableDeclaration,
        value: Type,
        repair: &str,
    ) -> Type {
        if !declaration.destructures() || matches!(value.kind, TypeKind::Error) {
            return value;
        }
        let (message, help) = if let TypeKind::Tuple(elements) = &value.kind {
            if elements.len() == declaration.parts.len() {
                return value;
            }
            (
                format!(
                    "`{}` destructures a tuple of {} values, but the value it binds is a tuple of {}: {}",
                    declaration.name,
                    declaration.parts.len(),
                    elements.len(),
                    spelled(&value)
                ),
                "name one part per element; `_` skips one".to_string(),
            )
        } else {
            (
                format!(
                    "`{}` destructures a tuple, but the value it binds is {}",
                    declaration.name,
                    spelled(&value)
                ),
                repair.to_string(),
            )
        };
        self.report_error_with_help(
            DiagnosticCode::TypPatternMatch,
            message,
            declaration.name_span,
            help,
        );
        Type::new(TypeKind::Error, declaration.name_span)
    }

    /// Refuses a name `declaration` binds in more than one of its parts. Only
    /// one of them could be read after it, so the binding says something other
    /// than what its author meant.
    pub(crate) fn refuse_repeated_part(&mut self, declaration: &VariableDeclaration) {
        let names = declaration.bound_names();
        let Some((name, span)) = first_repeated(&names) else {
            return;
        };
        self.report_error_with_help(
            DiagnosticCode::TypShadowingNotAllowed,
            format!("'{name}' is bound twice in one destructuring; each part needs its own name"),
            span,
            "rename one of them, or write `_` for a part that is not read".to_string(),
        );
    }
}

/// The first name in `names` an earlier one already carries, at its second
/// place.
pub(crate) fn first_repeated<'n>(names: &[(&'n str, Span)]) -> Option<(&'n str, Span)> {
    names
        .iter()
        .enumerate()
        .find(|(position, (name, _))| {
            names[..*position]
                .iter()
                .any(|(earlier, _)| earlier == name)
        })
        .map(|(_, named)| *named)
}
