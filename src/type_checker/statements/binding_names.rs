// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The names a value binding may take.
//!
//! A value binding is a parameter, a loop variable, a `let` or `var`, or a
//! name a pattern binds. Its name starts with a lower-case letter, after any
//! leading underscores: an upper-case name is a type or a constant, which is
//! what lets a match arm read `CELL:` as a comparison with the constant
//! rather than as a new binding. And no binding takes the name of a constant
//! in scope, because inside it the name would stop meaning the constant.
//! Where both rules apply, only the shadowing is reported: it is the more
//! specific fact.
//!
//! The repair renames the binding and every read of it. Reads are resolved
//! as the body is checked, so the repair is written onto the diagnostic once
//! every body is ([`TypeChecker::attach_binding_renames`]), and only for a
//! binding whose reads all resolve through its name's own place: a local, a
//! lambda's parameter, a `for` loop's variable, in the file being compiled. A
//! function's parameter keeps the help alone, because a call may name it.

use std::collections::HashMap;

use crate::ast::common::Parameter;
use crate::ast::statement::VariableDeclaration;
use crate::ast::types::Type;
use crate::diagnostics::{DiagnosticCode, RepairRequest};
use crate::error::syntax::Span;
use crate::type_checker::context::{Context, SymbolInfo};
use crate::type_checker::TypeChecker;

/// The renames of refused bindings, each waiting for the reads of its
/// binding, by where the binding's name starts.
#[derive(Debug, Default)]
pub(crate) struct BindingRenames {
    pending: HashMap<usize, PendingRename>,
}

/// A refused binding's rename.
#[derive(Debug)]
struct PendingRename {
    /// The refusal's message and place, which identify it among the errors.
    refusal: (String, Span),
    spelling: String,
    replacement: String,
    /// Where each read of the binding starts.
    reads: Vec<usize>,
}

impl TypeChecker {
    /// Refuses the value binding `name`, written at `span`, when it takes the
    /// name of a constant in scope or starts with an upper-case letter.
    pub(crate) fn check_value_binding_name(&mut self, name: &str, span: Span, context: &Context) {
        if !self.refuse_constant_shadowing(name, span, context) {
            self.refuse_upper_case_value_name(name, span);
        }
    }

    /// Checks the name of `param`, a lambda's, offering the rename.
    pub(crate) fn check_lambda_parameter_name(&mut self, param: &Parameter, context: &Context) {
        let reported = self.diagnostics.errors.len();
        self.check_parameter_name(param, context);
        self.offer_binding_rename(reported, &param.name, param.name_span);
    }

    /// Checks the name of each variable a `for` loop binds, offering the
    /// rename.
    pub(crate) fn check_for_variable_names(
        &mut self,
        variables: &[VariableDeclaration],
        context: &Context,
    ) {
        for variable in variables {
            let reported = self.diagnostics.errors.len();
            self.check_loop_variable_names(std::slice::from_ref(variable), context);
            self.offer_binding_rename(reported, &variable.name, variable.name_span);
        }
    }

    /// Records the rename of the binding `name`, written at `name_span`, onto
    /// the one refusal reported since there were `reported` errors, when the
    /// rename is determined and its reads can all be found.
    pub(crate) fn offer_binding_rename(&mut self, reported: usize, name: &str, name_span: Span) {
        let refused_once = self.diagnostics.errors.len() == reported + 1;
        let in_own_file = self.modules.current_source_override.is_none();
        let (Some(refusal), Some(replacement)) = (
            self.diagnostics
                .errors
                .last()
                .filter(|_| refused_once && in_own_file),
            lower_cased_value_name(name).filter(|_| !name_span.is_empty()),
        ) else {
            return;
        };
        let pending = PendingRename {
            refusal: (refusal.to_string(), refusal.span),
            spelling: name.to_string(),
            replacement,
            reads: Vec::new(),
        };
        self.binding_renames
            .pending
            .insert(name_span.start, pending);
    }

    /// Notes a read, at `span`, of the binding `info` describes, when that
    /// binding waits for a rename.
    pub(crate) fn note_binding_read(&mut self, info: &SymbolInfo, span: Span) {
        if self.modules.current_source_override.is_some() {
            return;
        }
        let Some(declared) = info.declared_at else {
            return;
        };
        if let Some(pending) = self.binding_renames.pending.get_mut(&declared.start) {
            pending.reads.push(span.start);
        }
    }

    /// Writes each waiting rename onto the refusal it repairs: the binding's
    /// own name, then every read of it.
    pub(crate) fn attach_binding_renames(&mut self) {
        for (start, pending) in std::mem::take(&mut self.binding_renames.pending) {
            let mut sites = pending.reads;
            sites.push(start);
            sites.sort_unstable();
            sites.dedup();
            let (message, span) = &pending.refusal;
            let refusal = (self.diagnostics.errors.iter_mut())
                .find(|error| error.span == *span && error.to_string() == *message);
            if let Some(refusal) = refusal.filter(|error| error.repair.is_none()) {
                refusal.repair = Some(RepairRequest::RenameBinding {
                    sites,
                    spelling: pending.spelling,
                    replacement: pending.replacement,
                });
            }
        }
    }

    /// Refuses the name of `param`, a function's, a method's or a lambda's.
    /// A parameter the compiler wrote has no name span and was named where
    /// its name was written, so it is not checked again.
    pub(crate) fn check_parameter_name(&mut self, param: &Parameter, context: &Context) {
        if !param.name_span.is_empty() {
            self.check_value_binding_name(&param.name, param.name_span, context);
        }
    }

    /// Refuses the name of each variable a loop binds. A variable that
    /// destructures is named by its parts, which the body binds as `let`s
    /// and checks there.
    pub(crate) fn check_loop_variable_names(
        &mut self,
        variables: &[VariableDeclaration],
        context: &Context,
    ) {
        for variable in variables.iter().filter(|variable| !variable.destructures()) {
            if !variable.name_span.is_empty() {
                self.check_value_binding_name(&variable.name, variable.name_span, context);
            }
        }
    }

    /// Refuses the name a pattern spanning `span` binds against a value of
    /// `subject_type`. An upper-case name that is a variant of the subject's
    /// enum is that variant written without its enum, and is refused as such.
    pub(crate) fn check_pattern_binding_name(
        &mut self,
        name: &str,
        subject_type: &Type,
        span: Span,
        context: &Context,
    ) {
        if span.is_empty() {
            return;
        }
        let variant_of = lower_cased_value_name(name)
            .and_then(|_| self.variant_enum_of(name, subject_type, context));
        match variant_of {
            Some(enum_name) => self.refuse_unqualified_variant(enum_name, name, span),
            None => self.check_value_binding_name(name, span, context),
        }
    }

    /// Refuses a binding named `name`, written at `span`, when a constant of
    /// that name is in scope, and answers whether it did.
    pub(crate) fn refuse_constant_shadowing(
        &mut self,
        name: &str,
        span: Span,
        context: &Context,
    ) -> bool {
        if !context
            .resolve_info(name)
            .is_some_and(|info| info.is_constant)
        {
            return false;
        }
        let help = match lower_cased_value_name(name) {
            Some(renamed) => format!(
                "rename '{name}' to '{renamed}'; a binding never takes the name of a constant"
            ),
            None => format!(
                "give the binding a name of its own; inside it, '{name}' would stop meaning \
                 the constant"
            ),
        };
        self.report_error_with_help(
            DiagnosticCode::TypShadowingNotAllowed,
            format!("Cannot shadow constant '{}'.", name),
            span,
            help,
        );
        true
    }

    /// Refuses the value binding `name`, written at `span`, when its first
    /// letter after any leading underscores is upper case.
    pub(crate) fn refuse_upper_case_value_name(&mut self, name: &str, span: Span) {
        let Some(renamed) = lower_cased_value_name(name) else {
            return;
        };
        self.report_error_with_help(
            DiagnosticCode::NamValueBindingStartsUpperCase,
            format!(
                "'{name}' binds a value, and a value's name starts with a lower-case letter; an \
                 upper-case name is a type or a constant"
            ),
            span,
            format!("rename '{name}' to '{renamed}'"),
        );
    }
}

/// `name` with its first letter after any leading underscores written lower
/// case, or `None` when that letter is not upper case or there is none.
///
/// A name written all in capitals, as a constant is (`CELL`, `MAX_SIDE`), is
/// lower-cased whole (`cell`, `max_side`); any other keeps the rest of its
/// letters as written (`XPos` becomes `xPos`).
pub(crate) fn lower_cased_value_name(name: &str) -> Option<String> {
    let rest = name.trim_start_matches('_');
    let first = rest.chars().next().filter(|first| first.is_uppercase())?;
    if is_written_in_capitals(name) {
        return Some(name.to_lowercase());
    }
    let underscores = &name[..name.len() - rest.len()];
    let tail = &rest[first.len_utf8()..];
    Some(format!("{underscores}{}{tail}", first.to_lowercase()))
}

/// Whether every letter of `name` is a capital, and nothing in it but
/// letters, digits and underscores.
fn is_written_in_capitals(name: &str) -> bool {
    name.chars()
        .all(|character| character.is_uppercase() || character.is_ascii_digit() || character == '_')
}

#[cfg(test)]
mod tests {
    use super::lower_cased_value_name;

    #[test]
    fn an_upper_case_first_letter_is_lower_cased() {
        assert_eq!(lower_cased_value_name("Count").as_deref(), Some("count"));
        assert_eq!(lower_cased_value_name("XPos").as_deref(), Some("xPos"));
    }

    #[test]
    fn a_name_written_in_capitals_is_lower_cased_whole() {
        assert_eq!(lower_cased_value_name("CELL").as_deref(), Some("cell"));
        assert_eq!(
            lower_cased_value_name("MAX_SIDE").as_deref(),
            Some("max_side")
        );
        assert_eq!(lower_cased_value_name("TOP_I8").as_deref(), Some("top_i8"));
        assert_eq!(lower_cased_value_name("_CELL").as_deref(), Some("_cell"));
        assert_eq!(lower_cased_value_name("X").as_deref(), Some("x"));
    }

    #[test]
    fn leading_underscores_are_kept_and_skipped() {
        assert_eq!(lower_cased_value_name("_Count").as_deref(), Some("_count"));
        assert_eq!(lower_cased_value_name("_Total").as_deref(), Some("_total"));
        assert_eq!(lower_cased_value_name("__Xs").as_deref(), Some("__xs"));
    }

    #[test]
    fn a_lower_case_name_or_one_with_no_letter_needs_no_rename() {
        assert_eq!(lower_cased_value_name("count"), None);
        assert_eq!(lower_cased_value_name("cELL"), None);
        assert_eq!(lower_cased_value_name("_unused"), None);
        assert_eq!(lower_cased_value_name("_"), None);
        assert_eq!(lower_cased_value_name("__"), None);
        assert_eq!(lower_cased_value_name("(A, b)"), None);
        assert_eq!(lower_cased_value_name("$tmp"), None);
    }
}
