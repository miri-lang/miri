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

/// `ty` as a diagnostic spells it: as a program writes it (`[int?]`,
/// `{String: int}`, `([int], int)`, `fn(int) int`), at every depth, rather
/// than in the internal form the type's own display gives. The spelling is
/// the formatter's, so a type copied out of a diagnostic parses back.
pub(crate) fn spelled(ty: &crate::ast::types::Type) -> String {
    crate::ast::formatter::types::type_text(&ty.kind)
}

/// `param` as it is written once declared `out`: `n out int`, or `out int`
/// where a function type gives it no name.
pub(crate) fn spelled_out_declaration(param: &crate::ast::common::Parameter) -> String {
    let declared = crate::ast::formatter::expression_text(&param.typ);
    match param.name.as_str() {
        "" => format!("out {declared}"),
        name => format!("{name} out {declared}"),
    }
}

/// [`spelled`] for a bare kind, for a caller holding no [`Type`] around it.
///
/// [`Type`]: crate::ast::types::Type
pub(crate) fn spelled_kind(kind: &crate::ast::types::TypeKind) -> String {
    crate::ast::formatter::types::type_text(kind)
}
