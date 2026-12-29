// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A function reading a binding the script's top-level code declares.
//!
//! A script's top-level statements are wrapped in a synthetic `main`, so a
//! `let` or `var` written there is that code's local: no function the file
//! declares can see it. Each such read fails to resolve, and reporting every
//! one as an undefined name would point at the reads, call the binding a type
//! when its name is capitalized, and never say what to write instead.
//!
//! The reads and assignments are noted instead and reported once, after every
//! body is checked, at the statement declaring the binding, with each as a
//! related note. A module-level value every function reads is written `const`;
//! a binding no function assigns, whose value is known before the program runs
//! and whose statement binds it alone, is rewritten so by the `let-to-const`
//! repair. A binding a function assigns is lent to it with `out` instead.

use crate::ast::statement::{StatementKind, VariableDeclaration, VariableDeclarationType};
use crate::ast::{Expression, Program, Statement};
use crate::diagnostics::{DiagnosticCode, RepairRequest};
use crate::error::diagnostic::RelatedNote;
use crate::error::syntax::Span;
use crate::type_checker::context::Context;
use crate::type_checker::hygiene::names::References;
use crate::type_checker::module_loader::PROGRAM_MODULE;
use crate::type_checker::TypeChecker;

/// How code outside the script's own reaches one of its bindings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScriptBindingUse {
    Read,
    /// The binding is the target of an assignment, which no `const` allows.
    Assignment,
}

impl ScriptBindingUse {
    fn verb(self) -> &'static str {
        match self {
            Self::Read => "reads",
            Self::Assignment => "assigns",
        }
    }

    fn participle(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Assignment => "assigned",
        }
    }
}

/// The bindings a script's top-level code declares, in the order written.
#[derive(Debug, Default)]
pub(crate) struct ScriptBindings {
    bindings: Vec<ScriptBinding>,
}

/// One binding the script's top-level code declares.
#[derive(Debug)]
struct ScriptBinding {
    name: String,
    /// Where the name is written, which tells its declaration apart from a
    /// function's own binding of the same name.
    name_span: Span,
    /// The statement declaring it, where the report lands.
    statement: Span,
    /// Whether it is a `var`, which no `const` can stand in for.
    is_mutable: bool,
    /// Where the `let` keyword starts, when the statement binds this name
    /// alone; a keyword shared between bindings is never rewritten.
    let_keyword: Option<usize>,
    /// Whether its initializer has a value known before the program runs and
    /// reads no binding but a `const`, so it compiles as a `const`.
    has_constant_value: bool,
    /// Each use by code outside the script's own, with who makes it.
    uses: Vec<(Span, String, ScriptBindingUse)>,
}

impl TypeChecker {
    /// Records the bindings the top-level code of the script being checked
    /// declares. A program that writes its own `main` is not a script, and
    /// its top-level bindings are the file's, so nothing is recorded.
    pub(crate) fn collect_script_bindings(&mut self, program: &Program) {
        let Some(script_main) = self.script_main else {
            return;
        };
        let body = (program.body.iter())
            .filter(|statement| statement.id == script_main)
            .find_map(|statement| {
                let StatementKind::FunctionDeclaration(main) = &statement.node else {
                    return None;
                };
                main.body.as_deref()
            });
        let Some(StatementKind::Block(statements)) = body.map(|body| &body.node) else {
            return;
        };
        for statement in statements {
            self.script_bindings.record(statement);
        }
    }

    /// Notes whether the binding declared at `decl` is one the script's
    /// top-level code declares whose value a `const` could hold.
    pub(crate) fn note_script_binding_value(
        &mut self,
        decl: &VariableDeclaration,
        context: &Context,
    ) {
        let Some(binding) = self.script_bindings.declared_at(decl) else {
            return;
        };
        binding.has_constant_value = decl
            .initializer
            .as_deref()
            .is_some_and(|init| reads_only_constants(init, context))
            && context
                .resolve_info(&decl.name)
                .is_some_and(|info| info.value.is_some());
    }

    /// Notes a use of `name` that resolved to nothing, when `name` is a
    /// binding of the script's top-level code used from outside that code.
    /// Returns whether it was noted; a noted use is reported with the
    /// binding, not where it is written.
    pub(crate) fn note_script_binding_use(
        &mut self,
        name: &str,
        span: Span,
        kind: ScriptBindingUse,
        context: &Context,
    ) -> bool {
        if self.suppress_diagnostics || self.current_module() != PROGRAM_MODULE {
            return false;
        }
        let reader = match (&context.current_class, &context.current_function) {
            (None, Some(function)) if function == "main" => return false,
            (Some(class), Some(method)) => format!("method '{class}.{method}'"),
            (None, Some(function)) => format!("function '{function}'"),
            (_, None) => "a declaration outside that code".to_string(),
        };
        let Some(binding) = self.script_bindings.named(name) else {
            return false;
        };
        if !binding.uses.iter().any(|(used, _, _)| *used == span) {
            binding.uses.push((span, reader, kind));
        }
        true
    }

    /// Reports each binding of the script's top-level code that code outside
    /// it uses, at the statement declaring it.
    pub(crate) fn report_script_bindings_read_by_functions(&mut self) {
        let bindings = std::mem::take(&mut self.script_bindings.bindings);
        for binding in &bindings {
            let Some((_, first_user, first_use)) = binding.uses.first() else {
                continue;
            };
            let (help, repair) = binding.repair();
            if matches!(repair, Some(RepairRequest::LetToConst { .. })) {
                self.withdraw_upper_case_refusal(binding.name_span);
            } else {
                self.withhold_upper_case_rename(binding.name_span);
            }
            let related = (binding.uses.iter())
                .map(|(span, user, kind)| {
                    RelatedNote::at(format!("{} here, by {user}", kind.participle()), *span)
                })
                .collect();
            self.report_error_with_related(
                DiagnosticCode::TypScriptBindingReadByFunction,
                format!(
                    "{first_user} {} '{}', but a binding the script's top-level code \
                     declares is visible to that code alone",
                    first_use.verb(),
                    binding.name
                ),
                binding.statement,
                Some(help),
                related,
                repair,
            );
        }
    }

    /// Withdraws the refusal of the binding written at `name_span` for its
    /// upper-case name: rewritten as the `const` it is read as, the name is
    /// a constant's, which is what an upper-case name means.
    fn withdraw_upper_case_refusal(&mut self, name_span: Span) {
        self.diagnostics.errors.retain(|error| {
            error.span != name_span
                || error.kind.properties().code != DiagnosticCode::NamValueBindingStartsUpperCase
        });
    }

    /// Withholds the rename repairing the upper-case name of the binding
    /// written at `name_span`: a function's reads of it resolve to no
    /// binding, so the rename could not reach them.
    fn withhold_upper_case_rename(&mut self, name_span: Span) {
        let refusals = (self.diagnostics.errors.iter_mut()).filter(|error| {
            error.span == name_span
                && error.kind.properties().code == DiagnosticCode::NamValueBindingStartsUpperCase
        });
        for refusal in refusals {
            refusal.repair = None;
        }
    }
}

impl ScriptBindings {
    /// Records the bindings `statement` declares, when it is a `let` or `var`.
    /// A name declared twice keeps its first declaration.
    fn record(&mut self, statement: &Statement) {
        let StatementKind::Variable(decls, _) = &statement.node else {
            return;
        };
        let alone = decls.len() == 1;
        for decl in decls {
            let is_mutable = match decl.declaration_type {
                VariableDeclarationType::Immutable => false,
                VariableDeclarationType::Mutable | VariableDeclarationType::Unmarked => true,
                VariableDeclarationType::Constant => continue,
            };
            let names = match decl.destructures() {
                true => decl
                    .parts
                    .iter()
                    .map(|part| (&part.name, part.name_span))
                    .collect(),
                false => vec![(&decl.name, decl.name_span)],
            };
            let rewritable = alone && !is_mutable && !decl.destructures();
            for (name, name_span) in names {
                if self.bindings.iter().any(|binding| binding.name == *name) {
                    continue;
                }
                self.bindings.push(ScriptBinding {
                    name: name.clone(),
                    name_span,
                    statement: statement.span,
                    is_mutable,
                    let_keyword: rewritable.then_some(statement.span.start),
                    has_constant_value: false,
                    uses: Vec::new(),
                });
            }
        }
    }

    fn named(&mut self, name: &str) -> Option<&mut ScriptBinding> {
        self.bindings
            .iter_mut()
            .find(|binding| binding.name == name)
    }

    /// The binding `decl` declares, when it is one of these and not a
    /// function's own binding of the same name.
    fn declared_at(&mut self, decl: &VariableDeclaration) -> Option<&mut ScriptBinding> {
        (self.bindings.iter_mut())
            .find(|binding| binding.name == decl.name && binding.name_span == decl.name_span)
    }
}

impl ScriptBinding {
    /// The help, and the rewrite as a `const` when that rewrite compiles.
    fn repair(&self) -> (String, Option<RepairRequest>) {
        let name = &self.name;
        let assigned = (self.uses.iter()).any(|(_, _, kind)| *kind == ScriptBindingUse::Assignment);
        if assigned {
            return (
                format!(
                    "declare '{name}' with `var` and lend it to the function as an `out` \
                     argument: a function assigns its own bindings and what its caller lends it \
                     with `out`, not the script's variables."
                ),
                None,
            );
        }
        if self.is_mutable {
            return (
                format!(
                    "pass '{name}' to the function as an argument: a function sees its \
                     parameters, its own bindings and the file's `const` declarations, not the \
                     script's variables."
                ),
                None,
            );
        }
        match self.let_keyword.filter(|_| self.has_constant_value) {
            Some(keyword_start) => (
                format!(
                    "declare '{name}' with `const`: a top-level `const` is visible to every \
                     function in the file."
                ),
                Some(RepairRequest::LetToConst { keyword_start }),
            ),
            None => (
                format!(
                    "pass '{name}' to the function as an argument, or declare it with `const` \
                     when its value is known before the program runs."
                ),
                None,
            ),
        }
    }
}

/// Whether every name `init` reads is a `const`, which stays visible at the
/// top level where a `const` initializer is checked.
fn reads_only_constants(init: &Expression, context: &Context) -> bool {
    References::of_expression(init).names().all(|name| {
        context
            .resolve_info(name)
            .is_some_and(|info| info.is_constant)
    })
}
