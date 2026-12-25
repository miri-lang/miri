// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A class hierarchy has one order.
//!
//! The class that implements `Comparable`, by naming it or a trait that
//! extends it, gives every class below it the `compare` they order through.
//! A class below it declaring a `compare` of its own would give the hierarchy
//! a second order: two values held at the base could each sort before the
//! other, depending on which one's `compare` runs, and a sort would see both.
//! So the declaration is refused (MER_TYP_106), with the repair of writing the
//! order once in the base over a method the subclasses override. With one
//! `compare` per hierarchy, `x < y`, `x.compare(y)` and every container's
//! element order run the same body whatever the runtime classes are.

use crate::ast::statement::{FunctionDeclarationData, Statement, StatementKind};
use crate::ast::types::{ORDERING_METHOD_NAME, ORDERING_TRAIT_NAME};
use crate::diagnostics::DiagnosticCode;
use crate::type_checker::context::{class_ancestry, trait_is_or_extends};
use crate::type_checker::diagnostics::shown_type_name;
use crate::type_checker::TypeChecker;

impl TypeChecker {
    /// Refuse the instance `compare` the class `name` declares among
    /// `method_statements` when a class it extends, `base_name` or one above
    /// it, implements `Comparable` (MER_TYP_106).
    pub(super) fn refuse_compare_below_comparable(
        &mut self,
        name: &str,
        base_name: &str,
        method_statements: &[&Statement],
    ) {
        let Some(compare) = declared_compare(method_statements) else {
            return;
        };
        let Some(implementer) = self.comparable_implementer(base_name) else {
            return;
        };
        let class = shown_type_name(name);
        let implementer = shown_type_name(&implementer);
        self.report_error_with_help(
            DiagnosticCode::TypOrderRedeclared,
            format!(
                "'{class}' declares its own 'compare', but '{implementer}' implements \
                 {ORDERING_TRAIT_NAME}: a class hierarchy has one order, written once in \
                 '{implementer}'"
            ),
            compare.name_span,
            format!(
                "remove 'compare' from '{class}' and write the order once in '{implementer}': \
                 to order values of '{class}' differently, have the 'compare' of \
                 '{implementer}' call a method '{class}' overrides on both values, as in \
                 `return self.key() - other.key()`"
            ),
        );
    }

    /// The topmost class in the lineage of `class`, itself included, whose own
    /// `implements` clause names `Comparable` or a trait extending it; `None`
    /// when no class in it implements `Comparable`.
    fn comparable_implementer(&self, class: &str) -> Option<String> {
        let definitions = &self.type_table.global_type_definitions;
        class_ancestry(class, definitions)
            .filter(|(_, definition)| {
                (definition.traits.iter())
                    .any(|named| trait_is_or_extends(named, ORDERING_TRAIT_NAME, definitions))
            })
            .last()
            .map(|(implementer, _)| implementer.to_string())
    }
}

/// The instance method named `compare` among a class's own declarations.
fn declared_compare<'s>(
    method_statements: &[&'s Statement],
) -> Option<&'s FunctionDeclarationData> {
    method_statements.iter().find_map(|statement| {
        let StatementKind::FunctionDeclaration(declaration) = &statement.node else {
            return None;
        };
        let is_compare =
            declaration.name == ORDERING_METHOD_NAME && !declaration.properties.is_static;
        is_compare.then_some(declaration.as_ref())
    })
}
