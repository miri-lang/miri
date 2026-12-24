// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A binding at a module's top level is never a resource.
//!
//! Only the entry program's top-level code runs, as `main`: a file that
//! declares no `main` has its statements wrapped in one, and a statement
//! beside a declared `main` is refused as one that never runs. A module the
//! program imports has no such wrapping, so a `let` or `var` at its top level
//! belongs to no scope that ends. A resource there would have no point at
//! which its `drop` hook runs, and no order among such hooks at process exit
//! to state. So a binding at a module's top level whose type may reach a hook
//! (the class or enum declaring one, or an optional, a tuple, a collection or
//! a class holding one) is refused where it is declared, with the repair of
//! creating the value inside `main` or the function that uses it, where the
//! scope rules release it. A binding whose release runs no hook is not
//! refused by this rule, and a `const`, which needs a compile-time value, is
//! refused without one by its own rule.
//!
//! Whether a type is a resource is decided once every body is checked and the
//! instances the program reaches are known ([`TypeChecker::resource_types`]),
//! so each binding is held where it is declared, with the file it is written
//! in, and reported then.

use std::rc::Rc;

use crate::ast::statement::{VariableDeclaration, VariableDeclarationType};
use crate::ast::types::Type;
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::context::Context;
use crate::type_checker::diagnostics::spelled;
use crate::type_checker::held_sources::{HeldSources, SourceOverride};
use crate::type_checker::module_loader::PROGRAM_MODULE;
use crate::type_checker::TypeChecker;

/// The bindings declared at the top level of an imported module, held until
/// the program's resources are known.
#[derive(Debug, Default)]
pub(crate) struct ModuleBindings {
    held: Vec<HeldModuleBinding>,
    sources: HeldSources,
}

/// One binding declared at the top level of an imported module.
#[derive(Debug)]
struct HeldModuleBinding {
    /// The name it binds.
    name: String,
    ty: Type,
    /// The statement declaring it, where the report lands.
    statement: Span,
    /// The file the module is read from.
    source: Option<Rc<SourceOverride>>,
}

impl TypeChecker {
    /// Holds the binding `decl`, of type `ty` and declared by the statement at
    /// `statement`, when it is a `let` or `var` at the top level of a module
    /// the program imports. A destructuring is held through each part it
    /// binds, which is registered as a binding of its own. A declaration seen
    /// again, as the declaration pass and the body pass both see it, is held
    /// once.
    pub(crate) fn hold_module_binding(
        &mut self,
        decl: &VariableDeclaration,
        ty: &Type,
        statement: Span,
        context: &Context,
    ) {
        let at_module_top_level =
            context.scopes.len() == 1 && self.current_module() != PROGRAM_MODULE;
        let is_constant = decl.declaration_type == VariableDeclarationType::Constant;
        if !at_module_top_level || is_constant || decl.destructures() || self.suppress_diagnostics {
            return;
        }
        let source =
            (self.module_bindings.sources).share(self.modules.current_source_override.as_ref());
        let name = decl.name.clone();
        let is_held = self.module_bindings.held.iter().any(|held| {
            held.statement == statement && held.name == name && same_source(&held.source, &source)
        });
        if !is_held {
            self.module_bindings.held.push(HeldModuleBinding {
                name,
                ty: ty.clone(),
                statement,
                source,
            });
        }
    }

    /// Refuses each held module-level binding whose type is a resource, in the
    /// file of the module declaring it.
    pub(crate) fn report_module_bindings_holding_resources(&mut self) {
        let held = std::mem::take(&mut self.module_bindings.held);
        for binding in held {
            if !self.resource_types().holds(&binding.ty.kind) {
                continue;
            }
            self.report_in_source(binding.source.as_deref(), |checker| {
                checker.report_module_resource(&binding);
            });
        }
    }

    fn report_module_resource(&mut self, binding: &HeldModuleBinding) {
        let name = &binding.name;
        let ty = spelled(&binding.ty);
        self.report_error_with_help(
            DiagnosticCode::OwnModuleBindingHoldsResource,
            format!(
                "module-level binding '{name}' holds a resource: releasing its type '{ty}' may \
                 run a `drop` hook, and a module's top-level statements belong to no scope that \
                 ends, so a binding there is never a resource"
            ),
            binding.statement,
            format!(
                "create '{name}' inside `main` or the function that uses it, and lend it to the \
                 functions that need it: there its scope ends and runs the hook in a known order."
            ),
        );
    }
}

/// Whether two held sources name the same file; `None` is the program's own.
fn same_source(a: &Option<Rc<SourceOverride>>, b: &Option<Rc<SourceOverride>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.0 == b.0,
        (None, None) => true,
        (Some(_), None) | (None, Some(_)) => false,
    }
}
