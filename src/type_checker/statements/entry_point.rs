// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Shape checks over a file's own top-level statements.
//!
//! These run against the entry program only, before any body is checked. They
//! answer three questions the per-statement passes cannot, because each is a
//! property of the file as a whole: whether every top-level statement can
//! actually execute, whether two declarations claim the same name, and whether
//! an import is written more than once.

use crate::ast::expression::ImportPathKind;
use crate::ast::statement::{FunctionDeclarationData, StatementKind};
use crate::ast::types::{Type, TypeKind};
use crate::ast::{Expression, ExpressionKind, Parameter, Program, Statement};
use crate::diagnostics::{DiagnosticCode, RepairRequest};
use crate::pipeline::is_script_body_statement;
use crate::type_checker::diagnostics::spelled;
use crate::type_checker::hygiene::names::References;
use crate::type_checker::module_loader::PROGRAM_MODULE;
use crate::type_checker::TypeChecker;
use std::collections::{HashMap, HashSet};

impl TypeChecker {
    /// Reports the top-level statements of `program` that cannot run or that
    /// redeclare a name already taken in the same file.
    pub(crate) fn check_top_level_shape(&mut self, program: &Program) {
        if declares_main(program) {
            self.report_unreachable_top_level_statements(program);
        }
        self.report_duplicate_function_declarations(program);
        self.report_duplicate_imports(program);
    }

    /// Refuses a program entry point whose signature the program could not be
    /// started with: `main` is called with no arguments, and what it returns
    /// is the process's exit status.
    ///
    /// A parameter would be read from an argument nothing passed, and a
    /// result that is no integer would be taken for a status it does not
    /// hold, so either is refused where it is written. Only the entry
    /// program's own top-level `main` is the entry point; a method or a
    /// nested function of that name, or one in an imported module, is not.
    pub(crate) fn check_entry_point_signature(
        &mut self,
        declaration: EntryPointCandidate<'_>,
        return_type: &Type,
    ) {
        if !declaration.is_entry_point(self.current_module()) {
            return;
        }
        if let Some(param) = declaration.params.first() {
            self.report_error_with_help(
                DiagnosticCode::TypInvalidMainSignature,
                format!(
                    "'main' takes no parameters, but declares '{}': nothing passes the program \
                     an argument for it",
                    param.name
                ),
                param.name_span,
                "remove the parameters; a program reads its command-line arguments while it \
                 runs, not as parameters of 'main'."
                    .to_string(),
            );
        }
        let returns_status = matches!(return_type.kind, TypeKind::Void | TypeKind::Error)
            || self.is_integer(return_type);
        if let (false, Some(written)) = (returns_status, declaration.return_type) {
            self.report_error_with_help(
                DiagnosticCode::TypInvalidMainSignature,
                format!(
                    "'main' returns the program's exit status, so it returns an integer or \
                     nothing, not '{}'",
                    spelled(return_type)
                ),
                written.span,
                "declare 'main' with no return type, or return an integer status such as \
                 'int'."
                    .to_string(),
            );
        }
    }

    /// A statement beside a declared `main` is never lowered, because
    /// script-mode wrapping — the only thing that would have given it a body to
    /// live in — is skipped for a file that names its own entry point.
    ///
    /// Every report carries the same move of all such statements into `main`,
    /// so one `fix --apply` moves them together and in order.
    fn report_unreachable_top_level_statements(&mut self, program: &Program) {
        let stray: Vec<&Statement> = program
            .body
            .iter()
            .filter(|statement| is_script_body_statement(statement))
            .collect();
        let repair = move_into_main(program, &stray);
        for statement in stray {
            self.report_error_with_help_and_optional_repair(
                DiagnosticCode::TypTopLevelStatementBesideMain,
                "top-level statement will never run: this file declares 'main', so nothing \
                 executes it"
                    .to_string(),
                statement.span,
                "move the statement into 'main', or remove the 'main' declaration so the file \
                 runs as a script."
                    .to_string(),
                repair.clone(),
            );
        }
    }

    /// Miri has no overloading, so a repeated top-level function name is a
    /// redeclaration whichever parameters it takes. The report lands on the
    /// later declaration, which is the one an author removes or renames.
    fn report_duplicate_function_declarations(&mut self, program: &Program) {
        let mut first_seen: HashMap<&str, ()> = HashMap::new();
        for statement in &program.body {
            let Some(declaration) = top_level_function(statement) else {
                continue;
            };
            if first_seen.insert(declaration.name.as_str(), ()).is_none() {
                continue;
            }
            self.report_error_with_help(
                DiagnosticCode::TypFunctionAlreadyDeclared,
                format!(
                    "Function '{}' is already declared in this file",
                    declaration.name
                ),
                // The name, not the whole statement: a declaration's span
                // starts at the file when the parser did not record one, so
                // pointing to the name ensures the diagnostic remains precise.
                declaration.name_span,
                format!(
                    "an earlier declaration of '{}' appears above; rename one of them or remove \
                     this declaration.",
                    declaration.name
                ),
            );
        }
    }

    /// A `use` repeated in one file imports nothing the first one did not, so
    /// the later line is dead text a reader still has to compare against the
    /// first before they can be sure of that.
    ///
    /// This is a warning rather than an error: the program means exactly what
    /// it would have meant with the repeat removed, and refusing to compile it
    /// would turn a tidying note into a failure.
    fn report_duplicate_imports(&mut self, program: &Program) {
        let mut seen: HashSet<String> = HashSet::new();
        for statement in top_level_statements(program) {
            let StatementKind::Use(path, alias) = &statement.node else {
                continue;
            };
            let Some(import) = import_identity(path, alias.as_deref()) else {
                continue;
            };
            if seen.insert(import.key) {
                continue;
            }
            self.report_warning(
                DiagnosticCode::ImpDuplicateImport,
                DiagnosticCode::ImpDuplicateImport.title().to_string(),
                format!(
                    "Duplicate import: '{}' is already imported in this file",
                    import.module
                ),
                statement.span,
                Some(
                    "an earlier 'use' above imports the same thing; remove this line.".to_string(),
                ),
            );
        }
    }
}

/// One `use` statement, reduced to what tells it apart from another.
struct ImportIdentity {
    /// The module path, as the diagnostic names it.
    module: String,
    /// Everything two `use` lines must share to be the same import.
    key: String,
}

/// What a repeated import has to match to count as the same import.
///
/// The module path alone is too coarse — two `use` lines can select different
/// names from one module and both be needed — so the selection and the module
/// alias are part of the key too. The selected names are sorted, because the
/// order they are written in changes nothing about what arrives.
///
/// A path this cannot read is left alone: `check_use` reports it as the invalid
/// import it is, and a second diagnostic about the same line would only repeat
/// that.
fn import_identity(path: &Expression, alias: Option<&Expression>) -> Option<ImportIdentity> {
    let (module, kind) = TypeChecker::extract_import_path_with_kind(path)?;
    let selection = match kind {
        ImportPathKind::Simple => String::new(),
        ImportPathKind::Wildcard => "*".to_string(),
        ImportPathKind::Multi(items) => {
            let mut names: Vec<String> = items
                .iter()
                .map(|(name, item_alias)| match item_alias {
                    Some(item_alias) => {
                        format!("{} as {}", rendered(name), rendered(item_alias))
                    }
                    None => rendered(name),
                })
                .collect();
            names.sort();
            names.join(",")
        }
    };
    let alias_text = alias.map(rendered).unwrap_or_default();
    let key = format!("{} {{{}}} as {}", module, selection, alias_text);
    Some(ImportIdentity { module, key })
}

/// The name an identifier expression carries, or its debug shape when it is not
/// one — enough to tell two selections apart, which is all the identity needs.
fn rendered(expression: &Expression) -> String {
    if let ExpressionKind::Identifier(name, _) = &expression.node {
        return name.clone();
    }
    format!("{:?}", expression.node)
}

/// The statements a file declares at its top level.
///
/// The parser can group consecutive top-level statements under a block, so a
/// pass that reads `program.body` alone would miss whatever landed inside one.
fn top_level_statements(program: &Program) -> impl Iterator<Item = &Statement> {
    program.body.iter().flat_map(|statement| {
        if let StatementKind::Block(statements) = &statement.node {
            statements.iter().collect::<Vec<_>>()
        } else {
            vec![statement]
        }
    })
}

/// The move of `stray` to the start of `main`'s body, when it cannot change
/// what a name refers to: no name a stray statement binds is read anywhere
/// else in the file, and `main` neither takes nor declares one of that name.
/// Inside `main` such a name is read exactly as before, from the binding now
/// made ahead of it.
fn move_into_main(program: &Program, stray: &[&Statement]) -> Option<RepairRequest> {
    let main = program
        .body
        .iter()
        .filter_map(top_level_function)
        .find(|declaration| declaration.name == "main")?;
    let StatementKind::Block(body) = &main.body.as_deref()?.node else {
        return None;
    };
    let body_start = body.first()?.span;
    let statements: Vec<&Statement> = stray.iter().flat_map(|s| grouped(s)).collect();
    if body_start.is_empty() || statements.iter().any(|s| s.span.is_empty()) {
        return None;
    }
    let bound: Vec<&str> = statements.iter().flat_map(|s| bound_names(s)).collect();
    let elsewhere: Vec<Statement> = program
        .body
        .iter()
        .filter(|s| !stray.iter().any(|stray| std::ptr::eq(*stray, *s)))
        .filter(|s| !matches!(top_level_function(s), Some(d) if d.name == "main"))
        .cloned()
        .collect();
    let read_elsewhere = References::of_statements(&elsewhere);
    let main_binds: Vec<&str> = main
        .params
        .iter()
        .map(|parameter| parameter.name.as_str())
        .chain(body.iter().flat_map(bound_names))
        .collect();
    if bound
        .iter()
        .any(|name| read_elsewhere.contains(name) || main_binds.contains(name))
    {
        return None;
    }
    Some(RepairRequest::MoveIntoMain {
        statements: statements.iter().map(|s| s.span.start).collect(),
        body_start: body_start.start,
    })
}

/// The statements `statement` stands for: its children when the parser
/// grouped consecutive top-level statements under one block, else itself.
fn grouped(statement: &Statement) -> Vec<&Statement> {
    if let StatementKind::Block(children) = &statement.node {
        return children.iter().collect();
    }
    vec![statement]
}

/// The names a `let` or `var` statement binds.
fn bound_names(statement: &Statement) -> Vec<&str> {
    if let StatementKind::Variable(declarations, _) = &statement.node {
        return declarations.iter().map(|d| d.name.as_str()).collect();
    }
    Vec::new()
}

/// A function declaration as the entry-point check reads it.
pub(crate) struct EntryPointCandidate<'a> {
    pub name: &'a str,
    pub params: &'a [Parameter],
    pub return_type: Option<&'a Expression>,
    /// Declared as a member of a type.
    pub is_member: bool,
    /// Declared inside another function's body.
    pub is_nested: bool,
}

impl EntryPointCandidate<'_> {
    fn is_entry_point(&self, module: &str) -> bool {
        self.name == "main" && !self.is_member && !self.is_nested && module == PROGRAM_MODULE
    }
}

fn declares_main(program: &Program) -> bool {
    program
        .body
        .iter()
        .filter_map(top_level_function)
        .any(|declaration| declaration.name == "main")
}

fn top_level_function(statement: &Statement) -> Option<&FunctionDeclarationData> {
    match &statement.node {
        StatementKind::FunctionDeclaration(declaration) => Some(declaration),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::Lexer;
    use crate::parser::Parser;

    /// The identity of every `use` statement in `source`, in the order written.
    fn identities(source: &str) -> Vec<String> {
        let mut lexer = Lexer::new(source);
        let mut parser = Parser::new(&mut lexer, source);
        let program = match parser.parse() {
            Ok(program) => program,
            Err(error) => panic!("the fixture should parse: {:?}", error),
        };
        top_level_statements(&program)
            .filter_map(|statement| {
                let StatementKind::Use(path, alias) = &statement.node else {
                    return None;
                };
                import_identity(path, alias.as_deref()).map(|import| import.key)
            })
            .collect()
    }

    #[test]
    fn test_the_same_import_twice_has_one_identity() {
        let identities =
            identities("use system.testing.{assert_eq}\nuse system.testing.{assert_eq}\n");
        assert_eq!(identities.len(), 2);
        assert_eq!(identities[0], identities[1]);
    }

    #[test]
    fn test_selecting_different_names_from_one_module_differs() {
        let identities =
            identities("use system.testing.{assert_eq}\nuse system.testing.{assert_ne}\n");
        assert_eq!(identities.len(), 2);
        assert_ne!(identities[0], identities[1]);
    }

    #[test]
    fn test_the_order_names_are_selected_in_does_not_change_the_identity() {
        let identities =
            identities("use system.testing.{assert_eq, assert_ne}\nuse system.testing.{assert_ne, assert_eq}\n");
        assert_eq!(identities.len(), 2);
        assert_eq!(identities[0], identities[1]);
    }

    #[test]
    fn test_a_whole_module_and_a_selection_from_it_differ() {
        let identities = identities("use system.testing\nuse system.testing.{assert_eq}\n");
        assert_eq!(identities.len(), 2);
        assert_ne!(identities[0], identities[1]);
    }

    #[test]
    fn test_two_modules_differ() {
        let identities = identities("use system.testing\nuse system.math\n");
        assert_eq!(identities.len(), 2);
        assert_ne!(identities[0], identities[1]);
    }

    #[test]
    fn test_an_alias_is_part_of_the_identity() {
        let identities = identities("use system.testing as t\nuse system.testing\n");
        assert_eq!(identities.len(), 2);
        assert_ne!(identities[0], identities[1]);
    }
}
