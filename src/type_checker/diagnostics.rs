// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Diagnostic collection for type checking results.
//!
//! This module provides the [`DiagnosticCollector`] struct, which aggregates
//! type errors, warnings, and deduplication state for a single type-checking pass.

use crate::error::diagnostic::Diagnostic;
use crate::error::syntax::Span;
use crate::error::type_error::TypeError;
use std::collections::HashSet;

/// The name a diagnostic shows for the type `identity`: the name its
/// declaration writes. A type a module keeps private is registered under an
/// identity carrying the module's path, which no reader wrote.
pub(crate) fn shown_type_name(identity: &str) -> &str {
    crate::ast::type_identity::source_name(identity)
}

/// Collects type checking diagnostics: errors, warnings, and reported error deduplication.
#[derive(Debug, Clone)]
pub struct DiagnosticCollector {
    /// Type errors encountered during checking.
    pub errors: Vec<TypeError>,
    /// Type warnings encountered during checking.
    pub warnings: Vec<Diagnostic>,
    /// The errors already reported, so a body checked twice (a generic body
    /// at two instantiations) reports each of its errors once.
    pub(crate) reported_errors: HashSet<ReportKey>,
}

/// What makes two error reports the same report: the file they are in, the
/// message, and the position in that file. A span alone is a line and column,
/// so without the file the same error at the same place in two modules would
/// be one report and the second module's would be lost.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct ReportKey {
    /// The path of the imported module the error is in; `None` for the
    /// program's own file.
    pub(crate) file: Option<String>,
    pub(crate) message: String,
    pub(crate) span: Span,
}

impl Default for DiagnosticCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl DiagnosticCollector {
    /// Creates a new empty diagnostic collector.
    pub fn new() -> Self {
        Self {
            errors: Vec::new(),
            warnings: Vec::new(),
            reported_errors: HashSet::new(),
        }
    }

    /// Adds a type error to the collection.
    pub(crate) fn push_error(&mut self, error: TypeError) {
        self.errors.push(error);
    }

    /// Adds a type warning to the collection.
    pub(crate) fn push_warning(&mut self, warning: Diagnostic) {
        self.warnings.push(warning);
    }

    /// Extends the error list with errors from another collection.
    pub(crate) fn extend_errors(&mut self, errors: Vec<TypeError>) {
        self.errors.extend(errors);
    }

    /// Extends the warning list with warnings from another collection.
    pub(crate) fn extend_warnings(&mut self, warnings: Vec<Diagnostic>) {
        self.warnings.extend(warnings);
    }

    /// Returns `true` if there are no errors.
    pub(crate) fn is_empty(&self) -> bool {
        self.errors.is_empty()
    }

    /// Clones the error list.
    pub(crate) fn clone_errors(&self) -> Vec<TypeError> {
        self.errors.clone()
    }

    /// Records that the error `key` names has been reported. Returns `true`
    /// the first time, `false` when it was already reported.
    pub(crate) fn mark_reported(&mut self, key: ReportKey) -> bool {
        self.reported_errors.insert(key)
    }
}

/// `ty` as a diagnostic spells it: a collection reads back as the source
/// writes it, `List<int?>`, at every depth, rather than as the internal
/// `List(int?)` the type's own display gives. Every other type displays as
/// it does elsewhere.
pub(crate) fn spelled(ty: &crate::ast::types::Type) -> String {
    use crate::ast::types::TypeKind;
    let mut normalized = ty.clone();
    crate::ast::normalize::normalize_type(&mut normalized);
    if let TypeKind::Option(inner) = &normalized.kind {
        return format!("{}?", spelled(inner));
    }
    if let TypeKind::Function(function) = &normalized.kind {
        return spelled_function(function);
    }
    if crate::type_checker::generics::extract_value_generic(&normalized).is_some() {
        return normalized.to_string();
    }
    let TypeKind::Custom(name, Some(arguments)) = &normalized.kind else {
        return normalized.to_string();
    };
    let arguments: Vec<String> = arguments.iter().map(spelled_type_argument).collect();
    format!("{name}<{}>", arguments.join(", "))
}

/// A written type argument as a diagnostic spells it: a type through
/// [`spelled`], a value as written.
fn spelled_argument(argument: &crate::ast::Expression) -> String {
    if let crate::ast::ExpressionKind::Type(ty, nullable) = &argument.node {
        let written = spelled(ty);
        return if *nullable {
            format!("{written}?")
        } else {
            written
        };
    }
    argument.node.to_string()
}

/// A type argument as a diagnostic spells it: a type through [`spelled`],
/// with the `?` it was written with, and a value as written.
fn spelled_type_argument(argument: &crate::ast::TypeArgument) -> String {
    match &argument.node {
        crate::ast::type_arguments::TypeArgKind::Type(ty, nullable) => {
            let written = spelled(ty);
            if *nullable {
                format!("{written}?")
            } else {
                written
            }
        }
        crate::ast::type_arguments::TypeArgKind::Value(value) => value.to_string(),
    }
}

/// A function type as a diagnostic spells it, with each parameter and the
/// result through [`spelled_argument`], so a nullable result keeps its `?`.
// TODO: this prints the internal form `Function(int) -> int`, not the
// `fn(int) int` a program writes, so a type copied out of a diagnostic does
// not parse back; several integration tests pin the internal form.
fn spelled_function(function: &crate::ast::types::FunctionTypeData) -> String {
    let parameters: Vec<String> = function
        .params
        .iter()
        .map(|parameter| {
            let mode = if parameter.is_out { "out " } else { "" };
            format!("{mode}{}", spelled_argument(&parameter.typ))
        })
        .collect();
    let result = function
        .return_type
        .as_deref()
        .map(|ret| format!(" -> {}", spelled_argument(ret)))
        .unwrap_or_default();
    format!("Function({}){result}", parameters.join(", "))
}
