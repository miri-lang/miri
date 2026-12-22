// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A class names a trait once in its whole lineage.
//!
//! A trait an ancestor class implements, by naming it or by naming a trait that
//! extends it, is implemented by every class below it: its methods already
//! answer through the ancestor. Naming it again in a subclass's `implements`
//! clause would give the clause a meaning no reader can see, and naming it at
//! other type arguments would ask one class to implement one trait twice. Both
//! are refused at the clause, with the repair of removing it. A trait no
//! ancestor implements may still be named.

use crate::ast::expression::Expression;
use crate::ast::types::Type;
use crate::diagnostics::DiagnosticCode;
use crate::type_checker::context::{class_ancestry, trait_is_or_extends, ClassDefinition};
use crate::type_checker::TypeChecker;
use std::collections::HashMap;

/// An ancestor class with the substitution that writes its generic parameters
/// in the terms of the class being declared.
pub(super) struct AncestorInOwnTerms<'a> {
    pub(super) name: &'a str,
    pub(super) definition: &'a ClassDefinition,
    pub(super) substitution: HashMap<String, Type>,
}

/// A trait as a subclass's `implements` clause names it.
struct ClauseTrait<'a> {
    written: &'a str,
    identity: &'a str,
    arguments: Option<&'a Vec<Type>>,
}

/// The class in an ancestor's lineage that implements a trait a subclass
/// names, and how: the trait the ancestor's clause names (the named trait
/// itself or one extending it) at its arguments in the subclass's terms.
struct ImplementingAncestor<'a> {
    ancestor: &'a str,
    through: &'a str,
    arguments: Vec<Type>,
}

impl TypeChecker {
    /// Refuse every trait in `clauses` that a class `name` extends already
    /// implements (MER_TYP_102), returning the identities refused so the
    /// class's own conformance checks pass over them.
    pub(crate) fn refuse_reimplemented_traits(
        &mut self,
        name: &str,
        base_name: &str,
        base_direct_args: &Option<Vec<Type>>,
        clauses: &[Expression],
        trait_direct_args: &HashMap<String, Vec<Type>>,
    ) -> Vec<String> {
        let mut refused = Vec::new();
        let mut refusals = Vec::new();
        for clause in clauses {
            let Ok(written) = self.extract_type_name(clause) else {
                continue;
            };
            let identity = self.written_type_identity(written).to_string();
            let Some(found) = self.implementing_ancestor(base_name, base_direct_args, &identity)
            else {
                continue;
            };
            let clause_trait = ClauseTrait {
                written,
                identity: &identity,
                arguments: trait_direct_args.get(&identity),
            };
            refusals.push((
                reimplementation_refusal(name, &clause_trait, &found),
                clause.span,
            ));
            refused.push(identity);
        }
        for ((message, help), span) in refusals {
            self.report_error_with_help(DiagnosticCode::TypTraitReimplemented, message, span, help);
        }
        refused
    }

    /// The nearest class `base_name` is or extends whose `implements` clause
    /// names `trait_name` or a trait extending it.
    fn implementing_ancestor(
        &self,
        base_name: &str,
        base_direct_args: &Option<Vec<Type>>,
        trait_name: &str,
    ) -> Option<ImplementingAncestor<'_>> {
        let definitions = &self.type_table.global_type_definitions;
        self.ancestors_in_own_terms(base_name, base_direct_args)
            .into_iter()
            .find_map(|ancestor| {
                let through = (ancestor.definition.traits.iter())
                    .find(|named| trait_is_or_extends(named, trait_name, definitions))?;
                let arguments = self.trait_arguments(&ancestor, through);
                Some(ImplementingAncestor {
                    ancestor: ancestor.name,
                    through,
                    arguments,
                })
            })
    }

    /// The type arguments `ancestor` names `trait_name` at, in the terms of
    /// the class being declared; none when it names the trait bare.
    pub(super) fn trait_arguments(
        &self,
        ancestor: &AncestorInOwnTerms,
        trait_name: &str,
    ) -> Vec<Type> {
        (ancestor.definition.trait_args.get(trait_name)).map_or_else(Vec::new, |args| {
            (args.iter())
                .map(|arg| self.substitute_type(arg, &ancestor.substitution))
                .collect()
        })
    }

    /// Each class `base_name` is or extends, nearest first, with the
    /// substitution writing its generic parameters in the terms of the class
    /// that extends `base_name` at `base_direct_args`.
    pub(super) fn ancestors_in_own_terms(
        &self,
        base_name: &str,
        base_direct_args: &Option<Vec<Type>>,
    ) -> Vec<AncestorInOwnTerms<'_>> {
        let definitions = &self.type_table.global_type_definitions;
        let mut ancestors = Vec::new();
        let mut args = base_direct_args.clone();
        let mut substitution: HashMap<String, Type> = HashMap::new();
        for (name, definition) in class_ancestry(base_name, definitions) {
            substitution = match (&definition.generics, &args) {
                (Some(generics), Some(args)) if generics.len() == args.len() => (generics.iter())
                    .zip(args)
                    .map(|(g, a)| (g.name.clone(), self.substitute_type(a, &substitution)))
                    .collect(),
                (Some(_) | None, Some(_) | None) => HashMap::new(),
            };
            ancestors.push(AncestorInOwnTerms {
                name,
                definition,
                substitution: substitution.clone(),
            });
            args = definition.base_class_args.clone();
        }
        ancestors
    }
}

/// The message and help refusing class `name` naming `named` when `found`
/// already implements it.
fn reimplementation_refusal(
    name: &str,
    named: &ClauseTrait,
    found: &ImplementingAncestor,
) -> (String, String) {
    let ancestor = found.ancestor;
    let spelling = spelled(named.written, named.arguments);
    let conflicts = found.through == named.identity
        && !found.arguments.is_empty()
        && named.arguments != Some(&found.arguments);
    if conflicts {
        let implemented = spelled(named.written, Some(&found.arguments));
        return (
            format!(
                "'{name}' names '{spelling}', but '{ancestor}' already implements '{implemented}'"
            ),
            format!(
                "a class implements a trait once, at the type arguments its ancestor chose; \
                 remove '{spelling}' from the implements clause of '{name}'"
            ),
        );
    }
    let how = if found.through == named.identity {
        String::new()
    } else {
        format!(" through '{}'", found.through)
    };
    (
        format!("'{name}' names '{spelling}', which '{ancestor}' already implements{how}"),
        format!(
            "remove '{spelling}' from the implements clause of '{name}'; \
             '{name}' implements it through '{ancestor}'"
        ),
    )
}

/// `trait_name` spelled with `arguments`, as `Conv<int>`, or bare without any.
fn spelled(trait_name: &str, arguments: Option<&Vec<Type>>) -> String {
    match arguments {
        Some(args) if !args.is_empty() => {
            let args: Vec<String> = args.iter().map(ToString::to_string).collect();
            format!("{trait_name}<{}>", args.join(", "))
        }
        Some(_) | None => trait_name.to_string(),
    }
}
