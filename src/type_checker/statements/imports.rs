// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Statement type checking for the type checker.
//!
//! This module implements type checking for all statement kinds in Miri.
//! The main entry point is [`TypeChecker::check_statement`], which validates
//! statements and registers type information in the context.
//!
//! # Supported Statements
//!
//! ## Declarations
//! - Variable declarations: `let x = 1`, `var y: int = 2`
//! - Function declarations with generics and return type validation
//! - Struct, enum, class, and trait definitions
//! - Type aliases
//!
//! ## Control Flow
//! - If/else statements with condition type checking
//! - While loops (including forever loops)
//! - For loops with iterator type inference
//! - Match statements with exhaustiveness checking
//! - Return statements with type compatibility validation
//!
//! ## Expressions
//! - Expression statements (side effects)
//! - Assignment validation
//!
//! ## Type Definitions
//! - Structs with fields and generic parameters
//! - Enums with variants and associated values
//! - Classes with fields, methods, and inheritance
//! - Traits with method signatures
//!
//! # Return Type Analysis
//!
//! The module includes return status analysis (`check_returns`) to determine:
//! - Whether all code paths return a value
//! - Implicit vs explicit returns
//! - Return type compatibility

use crate::ast::analysis::program_uses_regex;
use crate::ast::*;
use crate::diagnostics::{DiagnosticCode, RepairRequest};
use crate::error::syntax::Span;
use crate::error::SourceId;
use crate::lexer::Lexer;
use crate::parser::Parser;
use crate::type_checker::context::{Context, SymbolInfo, TypeDefinition};
use crate::type_checker::module_loader::{ModuleSource, ModuleUse};
use crate::type_checker::{top_level_statements, TypeChecker};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

impl TypeChecker {
    pub(crate) fn check_use(
        &mut self,
        path: &Expression,
        alias: &Option<Box<Expression>>,
        context: &mut Context,
    ) {
        // Extract and validate path
        let (path_str, import_kind) = match Self::extract_import_path_with_kind(path) {
            Some(result) => result,
            None => {
                self.report_error(
                    DiagnosticCode::NamImportPathError,
                    "Invalid import path".to_string(),
                    path.span,
                );
                return;
            }
        };

        if path_str.contains("..") || path_str.contains('/') || path_str.contains('\\') {
            self.report_error(
                DiagnosticCode::NamImportPathError,
                "Invalid characters in import path".to_string(),
                path.span,
            );
            return;
        }
        self.modules.record_use(ModuleUse {
            path: path_str.clone(),
            selected: Self::extract_selected_names(&import_kind),
        });

        // Resolve file path
        let file_path = match self.resolve_module_path(&path_str, path.span) {
            Some(p) => p,
            None => return,
        };

        // Cycle check
        let abs_path_str = if let Ok(canon) = file_path.canonicalize() {
            canon.to_string_lossy().to_string()
        } else {
            file_path.to_string_lossy().to_string()
        };

        if self.modules.loaded_modules.contains(&abs_path_str) {
            let shadowed = self.modules.shadowed_names_exposed_by(&path_str);
            self.report_shadowed_type_conflicts(&shadowed, &path_str, path.span);
            self.restore_visibility_for_module(&path_str, &import_kind);
            self.replay_module_visibility(&path_str, &import_kind);
            self.restore_module_symbols(&path_str, &import_kind, context);
            // A module loaded once is imported again without its aliases
            // being lost: the names it binds are bound on every import.
            self.register_item_aliases(&path_str, &import_kind);
            self.register_module_alias(&path_str, alias);
            // The selection is checked against the module however it came to
            // be loaded — by the prelude, an implicit import, or an earlier
            // `use` — as it is on a first load.
            let selected = Self::selected_import_names(&import_kind);
            self.validate_reimported_selection(&selected, &path_str);
            return;
        }

        if self.modules.loading_stack.contains(&abs_path_str) {
            if path_str.starts_with("local.") {
                self.report_circular_import_error(&path_str, &abs_path_str, path.span);
            }
            self.restore_visibility_for_module(&path_str, &import_kind);
            self.replay_module_visibility(&path_str, &import_kind);
            self.restore_module_symbols(&path_str, &import_kind, context);
            // A module loaded once is imported again without its aliases
            // being lost: the names it binds are bound on every import.
            self.register_item_aliases(&path_str, &import_kind);
            self.register_module_alias(&path_str, alias);
            return;
        }

        self.modules.loading_stack.push(abs_path_str.clone());

        // Load and parse module
        let (source, mut module_ast) =
            match self.load_and_parse_module(&file_path, &path_str, path.span) {
                Some(result) => result,
                None => {
                    self.modules.loading_stack.retain(|m| m != &abs_path_str);
                    return;
                }
            };

        self.desugar_type_set_parameters(&mut module_ast);
        if self.report_shadowed_module_conflicts(&module_ast, &path_str, path.span) {
            self.modules.loading_stack.retain(|m| m != &abs_path_str);
            return;
        }
        self.load_regex_prelude_for(&module_ast.body, context);

        let visible_before_load: HashSet<String> = self.type_table.visible_type_names.clone();
        self.process_loaded_module(
            &path_str,
            &file_path,
            &source,
            &module_ast,
            alias,
            context,
            &abs_path_str,
            &import_kind,
            path.span,
        );
        self.record_module_visibility(&path_str, &module_ast, &visible_before_load);

        self.modules.loading_stack.retain(|m| m != &abs_path_str);
        self.modules.loaded_modules.insert(abs_path_str);
    }

    /// Reports each name that user code both declared and imported, returning
    /// whether any conflict was found.
    ///
    /// A program that declares a shadowable prelude type keeps its own, so the
    /// module that would have provided it was never loaded. Importing a module
    /// that needs that name is therefore contradictory: it was written against
    /// the stdlib type. Naming the conflict at the import — before the module is
    /// checked — keeps it to one actionable diagnostic in the program's own file
    /// instead of a cascade of failures inside library source.
    ///
    /// A module conflicts when it declares a shadowed name itself or depends on a
    /// module that provides one.
    fn report_shadowed_module_conflicts(
        &mut self,
        module_ast: &Program,
        path_str: &str,
        span: Span,
    ) -> bool {
        if self.modules.user_shadowed_types.is_empty() {
            return false;
        }

        let mut conflicts: Vec<String> = Vec::new();
        for statement in &module_ast.body {
            match &statement.node {
                StatementKind::Use(dep_path, _) => {
                    conflicts.extend(self.shadowed_names_needed_by(dep_path));
                }
                StatementKind::Class(_)
                | StatementKind::Struct(..)
                | StatementKind::Enum(..)
                | StatementKind::Trait(..) => {
                    if let Some(name) = self.declared_type_name(statement) {
                        if self.modules.user_shadowed_types.contains(&name) {
                            conflicts.push(name);
                        }
                    }
                }
                _ => {}
            }
        }
        conflicts.sort();
        conflicts.dedup();
        self.report_shadowed_type_conflicts(&conflicts, path_str, span)
    }

    /// Shadowed names a dependency brings in: those an already-loaded dependency
    /// exposes (which include the ones its own dependencies contributed) and
    /// those a not-yet-loaded dependency declares itself.
    fn shadowed_names_needed_by(&mut self, dep_path: &Expression) -> Vec<String> {
        let Some((dep_path_str, _)) = Self::extract_import_path_with_kind(dep_path) else {
            return Vec::new();
        };
        let mut names = self.modules.shadowed_names_exposed_by(&dep_path_str);
        if !self.modules.module_visibility.contains_key(&dep_path_str) {
            names.extend(
                self.declared_type_names_of_module(dep_path)
                    .into_iter()
                    .filter(|name| self.modules.user_shadowed_types.contains(name)),
            );
        }
        names
    }

    /// Reports `names` as declared-and-imported conflicts of the module at
    /// `path_str`, returning whether there were any.
    fn report_shadowed_type_conflicts(
        &mut self,
        names: &[String],
        path_str: &str,
        span: Span,
    ) -> bool {
        for name in names {
            self.report_error(
                DiagnosticCode::ImpNameConflict,
                format!(
                    "Type '{}' is declared in this program and also provided by '{}'. \
                     Rename the declaration.",
                    name, path_str
                ),
                span,
            );
        }
        !names.is_empty()
    }

    /// The type name a top-level declaration introduces, if the statement is one.
    pub(crate) fn declared_type_name(&self, statement: &Statement) -> Option<String> {
        let name_expr = match &statement.node {
            StatementKind::Class(class_data) => &class_data.name,
            StatementKind::Struct(name_expr, ..)
            | StatementKind::Enum(name_expr, ..)
            | StatementKind::Trait(name_expr, ..) => name_expr,
            _ => return None,
        };
        self.extract_type_name(name_expr).ok().map(String::from)
    }

    /// Records the full set of type names a module's load exposes, so a later
    /// guarded re-import can replay it (see [`replay_module_visibility`]).
    ///
    /// The set is the names this load *newly* made visible, unioned with the
    /// recorded contributions of every module it directly imports. The union is
    /// essential: a transitive dependency loaded earlier by a sibling import is
    /// not "new" for this module, so a plain visibility diff would miss it (e.g.
    /// `system.ops`'s `Iterable` is loaded before `system.collections.list` during
    /// the implicit-prelude preload, yet must replay when the user imports `list`).
    fn record_module_visibility(
        &mut self,
        path_str: &str,
        module_ast: &Program,
        visible_before_load: &HashSet<String>,
    ) {
        let mut names: HashSet<String> = self
            .type_table
            .visible_type_names
            .difference(visible_before_load)
            .cloned()
            .collect();
        for stmt in &module_ast.body {
            if let StatementKind::Use(dep_path, _) = &stmt.node {
                if let Some((dep_path_str, _)) = Self::extract_import_path_with_kind(dep_path) {
                    if let Some(dep_names) = self.modules.module_visibility.get(&dep_path_str) {
                        names.extend(dep_names.iter().cloned());
                    }
                }
            }
        }
        self.modules
            .module_visibility
            .insert(path_str.to_string(), names.into_iter().collect());
    }

    /// Re-exposes the type names a module's original load made visible when that
    /// module is imported again after being loaded already (e.g. preloaded by the
    /// implicit prelude). Without this, a guarded re-import would restore only the
    /// module's own types and silently drop the transitive ones a fresh load
    /// surfaced. Skipped for selective imports, whose visibility is governed
    /// name-by-name by [`restore_visibility_for_module`].
    fn replay_module_visibility(&mut self, path_str: &str, import_kind: &ImportPathKind) {
        if matches!(import_kind, ImportPathKind::Multi(_)) {
            return;
        }
        if !self.modules.implicitly_preloaded_modules.contains(path_str) {
            return;
        }
        if let Some(names) = self.modules.module_visibility.get(path_str) {
            for name in names {
                self.type_table.visible_type_names.insert(name.clone());
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn process_loaded_module(
        &mut self,
        path_str: &str,
        file_path: &Path,
        source: &str,
        module_ast: &Program,
        alias: &Option<Box<Expression>>,
        context: &mut Context,
        _abs_path_str: &str,
        import_kind: &ImportPathKind,
        span: Span,
    ) {
        let pre_import_scope: HashMap<String, SymbolInfo> = self.type_table.global_scope.clone();
        let pre_import_globals: HashMap<String, String> = pre_import_scope
            .iter()
            .map(|(k, v)| (k.clone(), v.module.clone()))
            .collect();
        let pre_import_global_types: HashSet<String> = self
            .type_table
            .global_type_definitions
            .keys()
            .cloned()
            .collect();

        self.type_check_module(path_str, file_path, source, module_ast, alias, context);

        // A module imported under an alias is reached through it, so a name it
        // shares with something already in scope is no conflict.
        if alias.is_none() {
            self.detect_namespace_collisions(
                &Self::unaliased_selected_names(import_kind),
                path_str,
                &pre_import_globals,
                span,
            );
        }
        self.restrict_visibility(
            path_str,
            import_kind,
            &pre_import_globals,
            &pre_import_global_types,
            span,
            context,
        );
        self.restore_names_the_module_does_not_take(
            path_str,
            &pre_import_scope,
            alias.is_some(),
            context,
        );
    }

    /// Gives back the unqualified names a module's load overwrote but does not
    /// take over: those it declares private, which are not exported at all,
    /// and — when it is imported under an alias — every name something else
    /// already owned, which the alias reaches instead (`M.helper`).
    fn restore_names_the_module_does_not_take(
        &mut self,
        path_str: &str,
        pre_import_scope: &HashMap<String, SymbolInfo>,
        aliased: bool,
        context: &mut Context,
    ) {
        for (name, previous) in pre_import_scope {
            let overwritten = self
                .type_table
                .global_scope
                .get(name)
                .is_some_and(|info| info.module == path_str && previous.module != path_str);
            let Some(module_info) = self.type_table.global_scope.get(name) else {
                continue;
            };
            let not_taken = aliased || matches!(module_info.visibility, MemberVisibility::Private);
            if !(overwritten && not_taken) {
                continue;
            }
            self.type_table
                .global_scope
                .insert(name.clone(), previous.clone());
            if let Some(scope) = context.scopes.last_mut() {
                if scope.get(name).is_some_and(|info| info.module == path_str) {
                    scope.insert(name.clone(), previous.clone());
                }
            }
        }
    }

    fn load_and_parse_module(
        &mut self,
        file_path: &Path,
        path_str: &str,
        span: Span,
    ) -> Option<(String, Program)> {
        let source = match fs::read_to_string(file_path) {
            Ok(s) => s,
            Err(e) => {
                self.report_error(
                    DiagnosticCode::NamModuleNotFound,
                    format!("Failed to read module '{}': {}", path_str, e),
                    span,
                );
                return None;
            }
        };

        let mut lexer = Lexer::new(&source);
        let mut parser = Parser::new(&mut lexer, &source);
        match parser.parse() {
            Ok(mut ast) => {
                crate::ast::normalize::normalize(&mut ast);
                Some((source, ast))
            }
            Err(e) => {
                let old_source_override = self.modules.current_source_override.take();
                self.modules.current_source_override =
                    Some((file_path.to_string_lossy().to_string(), source.clone()));
                self.report_syntax_error(&e);
                self.modules.current_source_override = old_source_override;
                None
            }
        }
    }

    fn resolve_module_path(&mut self, path_str: &str, span: Span) -> Option<PathBuf> {
        let source_dir = self.modules.source_dir.clone();
        let possible_locations = module_search_locations(path_str, source_dir.as_deref());
        if let Some(found) = first_contained_location(&possible_locations) {
            return Some(found);
        }

        // Generate help text listing all searched roots
        let help = generate_module_search_help(&possible_locations);
        self.report_error_with_help(
            DiagnosticCode::NamModuleNotFound,
            format!("Module '{}' not found", path_str),
            span,
            help,
        );
        None
    }

    fn report_circular_import_error(&mut self, path_str: &str, abs_path_str: &str, span: Span) {
        let cycle_start = self
            .modules
            .loading_stack
            .iter()
            .position(|m| m == abs_path_str)
            .unwrap_or(0);
        let chain: Vec<&str> = self.modules.loading_stack[cycle_start..]
            .iter()
            .map(|s| s.as_str())
            .collect();
        self.report_error(
            DiagnosticCode::ImpCircularImport,
            format!(
                "Circular import detected: '{}' is already being loaded. Import chain: {} -> {}",
                path_str,
                chain.join(" -> "),
                abs_path_str
            ),
            span,
        );
    }

    fn type_check_module(
        &mut self,
        path_str: &str,
        file_path: &Path,
        source: &str,
        module_ast: &Program,
        alias: &Option<Box<Expression>>,
        context: &mut Context,
    ) {
        let old_module = std::mem::replace(&mut self.modules.current_module, path_str.to_string());
        let old_source_override = self
            .modules
            .current_source_override
            .replace((file_path.to_string_lossy().to_string(), source.to_string()));
        let importer = self.enter_module_scope(context);

        // Declarations are collected before the module's own `use` lines run,
        // because a module that imports this one back needs them. Its classes
        // are only defined after the uses, so their signatures can name what
        // the module imports, and a constant computed from an imported one or
        // an alias of an imported type is settled in between.
        self.module_collect_shells(module_ast);
        self.module_collect_type_aliases(module_ast, context);
        self.module_collect_decls(module_ast, context);
        self.settle_top_level_bindings(top_level_statements(module_ast), context);
        // A module this one imports may import it back, and is checked under
        // its own names: it reaches the declarations collected so far here.
        self.record_module_symbols(path_str);
        self.module_process_uses(module_ast, context);
        self.settle_top_level_bindings(top_level_statements(module_ast), context);
        let defined = self.define_types(module_ast.body.iter(), context);
        self.check_iterator_bodies(module_ast.body.iter(), &defined, context);
        for stmt in &module_ast.body {
            self.check_statement_after_definitions(stmt, &defined, context);
        }
        self.check_class_fields_are_set(module_ast.body.iter(), &defined);

        self.modules.current_source_override = old_source_override;
        let file = self.record_declaration_sources(path_str, file_path, source, module_ast);
        self.record_module_symbols(path_str);
        self.record_module_declared_names(path_str, module_ast);
        self.leave_module_scope(importer, path_str, context);
        self.modules.current_module = old_module;
        self.register_module_alias(path_str, alias);
        self.record_declaring_modules(
            crate::type_checker::ModuleId::imported(path_str),
            module_ast,
        );
        let start = self.imported_statements.len();
        self.imported_statements.extend(module_ast.body.clone());
        let statements = start..self.imported_statements.len();
        self.modules.imported_bodies.push((file, statements));
    }

    /// Remembers `file_path` as the file of every function the module declares,
    /// its types' methods included, so a lowering diagnostic raised on one of
    /// their bodies is rendered against the file its span indexes. Returns
    /// the module's file.
    fn record_declaration_sources(
        &mut self,
        path_str: &str,
        file_path: &Path,
        source: &str,
        module_ast: &Program,
    ) -> std::sync::Arc<ModuleSource> {
        let is_library = (stdlib_roots().iter()).any(|root| file_path.starts_with(root));
        let file = std::sync::Arc::new(ModuleSource {
            id: SourceId::new(self.modules.imported_sources.len() + 1),
            module: crate::type_checker::ModuleId::imported(path_str),
            name: module_listing_name(path_str),
            path: file_path.to_string_lossy().to_string(),
            text: source.to_string(),
            is_library,
        });
        self.modules
            .imported_sources
            .push(std::sync::Arc::clone(&file));
        let mut ids = Vec::new();
        collect_function_declarations(&module_ast.body, &mut ids);
        for id in ids {
            self.modules
                .declaration_sources
                .insert(id, std::sync::Arc::clone(&file));
        }
        file
    }

    /// Remembers every function the program's own file declares, its types'
    /// methods included, as a declaration whose spans index that file.
    pub(crate) fn record_program_declarations(&mut self, program: &Program) {
        let mut ids = Vec::new();
        collect_function_declarations(&program.body, &mut ids);
        self.modules.program_declarations.extend(ids);
    }

    /// Records `module` as the module each top-level function of
    /// `module_ast` is declared in, which the symbol its body is compiled
    /// under carries.
    pub(crate) fn record_declaring_modules(
        &mut self,
        module: crate::type_checker::ModuleId,
        module_ast: &Program,
    ) {
        let declarations = module_ast.body.iter().flat_map(|stmt| {
            if let StatementKind::Block(stmts) = &stmt.node {
                stmts.as_slice()
            } else {
                std::slice::from_ref(stmt)
            }
        });
        for stmt in declarations {
            if matches!(stmt.node, StatementKind::FunctionDeclaration(_)) {
                self.fn_analysis
                    .declaring_modules
                    .insert(stmt.id, module.clone());
            }
        }
    }

    /// Remembers what this module puts in reach of a file that imports it.
    ///
    /// A `use module` line binds no name of its own, so the only way to ask
    /// whether it is used is to ask whether any of these names is. Private
    /// declarations are left out: an import cannot reach them.
    /// Records the symbol of every top-level name the module at `path_str`
    /// declared, while the global scope still holds the module's own entries.
    fn record_module_symbols(&mut self, path_str: &str) {
        let symbols = self
            .type_table
            .global_scope
            .iter()
            .filter(|(_, info)| info.module == path_str)
            .map(|(name, info)| (name.clone(), info.clone()))
            .collect();
        self.modules
            .module_symbols
            .insert(path_str.to_string(), symbols);
    }

    /// Brings back into scope the names an import of the already-loaded
    /// module at `path_str` selects, or all it exports for a whole-module
    /// import. A module first loaded as another module's dependency has its
    /// names taken out of scope again when that module's load ends, so a
    /// later import of it has to put them back, as a first load would.
    ///
    /// A name something else holds in scope keeps its holder, which is what a
    /// first load leaves it to as well.
    fn restore_module_symbols(
        &mut self,
        path_str: &str,
        import_kind: &ImportPathKind,
        context: &mut Context,
    ) {
        let Some(symbols) = self.modules.module_symbols.get(path_str) else {
            return;
        };
        let selected = Self::extract_selected_names(import_kind);
        let restored: Vec<(String, SymbolInfo)> = symbols
            .iter()
            .filter(|(_, info)| !matches!(info.visibility, MemberVisibility::Private))
            .filter(|(name, _)| selected.as_ref().is_none_or(|names| names.contains(*name)))
            .filter(|(name, _)| !self.type_table.global_scope.contains_key(*name))
            .map(|(name, info)| (name.clone(), info.clone()))
            .collect();
        for (name, info) in restored {
            if let Some(scope) = context.scopes.last_mut() {
                scope.entry(name.clone()).or_insert_with(|| info.clone());
            }
            self.type_table.global_scope.insert(name, info);
        }
    }

    fn record_module_declared_names(&mut self, path_str: &str, module_ast: &Program) {
        let mut names: HashSet<String> =
            crate::type_checker::hygiene::exported_names_of(&module_ast.body);
        if let Some(last_segment) = path_str.rsplit('.').next() {
            names.insert(last_segment.to_string());
        }
        self.modules
            .module_declared_names
            .insert(path_str.to_string(), names);
    }

    fn module_collect_shells(&mut self, module_ast: &Program) {
        self.collect_type_shells(top_level_statements(module_ast));
    }

    fn module_collect_type_aliases(&mut self, module_ast: &Program, context: &mut Context) {
        for stmt in &module_ast.body {
            self.collect_type_aliases_in(stmt, context);
        }
    }

    fn module_collect_decls(&mut self, module_ast: &Program, context: &mut Context) {
        for stmt in &module_ast.body {
            match &stmt.node {
                StatementKind::Use(..) => {}
                StatementKind::Block(stmts) => {
                    for s in stmts {
                        if !matches!(s.node, StatementKind::Use(..)) {
                            self.collect_declaration(s, context);
                        }
                    }
                }
                _ => self.collect_declaration(stmt, context),
            }
        }
    }

    fn module_process_uses(&mut self, module_ast: &Program, context: &mut Context) {
        for stmt in &module_ast.body {
            match &stmt.node {
                StatementKind::Use(..) => self.collect_declaration(stmt, context),
                StatementKind::Block(stmts) => {
                    for s in stmts {
                        if matches!(s.node, StatementKind::Use(..)) {
                            self.collect_declaration(s, context);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn register_module_alias(&mut self, path_str: &str, alias: &Option<Box<Expression>>) {
        if let Some(alias_box) = alias {
            if let ExpressionKind::Identifier(alias_name, _) = &alias_box.node {
                // `M.f` reads the alias first, so a type of the same name
                // would never be reached through it: refused rather than
                // silently shadowed.
                if self.type_table.visible_type_names.contains(alias_name) {
                    self.report_error(
                        DiagnosticCode::TypTypeAlreadyDefined,
                        format!(
                            "Module alias '{alias_name}' for '{path_str}' has the name of the type '{alias_name}'; rename the alias or the type"
                        ),
                        alias_box.span,
                    );
                }
                self.modules.record_module_alias(alias_name, path_str);
            }
        }
    }

    fn restrict_visibility(
        &mut self,
        path_str: &str,
        import_kind: &ImportPathKind,
        pre_import_globals: &HashMap<String, String>,
        pre_import_global_types: &HashSet<String>,
        span: Span,
        context: &mut Context,
    ) {
        let selected_names = Self::selected_import_names(import_kind);
        let module_name = path_str;

        let should_be_visible = |name: &str, def_module: Option<&str>| -> bool {
            let is_from_this_module = def_module.is_none_or(|m| m == module_name);
            if !is_from_this_module {
                return false;
            }
            if let Some(ref selected) = selected_names {
                return selected.contains_key(name);
            }
            true
        };

        self.filter_scope_symbols(pre_import_globals, &should_be_visible, context);
        self.filter_type_definitions(pre_import_global_types, &should_be_visible);
        self.register_item_aliases(path_str, import_kind);
        self.validate_selected_exports(&selected_names, module_name, span);
    }

    /// The names a selective import (`use m.{a, b}`) selects, each where it is
    /// written; `None` for an import of the whole module.
    fn selected_import_names(import_kind: &ImportPathKind) -> Option<HashMap<String, Span>> {
        let ImportPathKind::Multi(items) = import_kind else {
            return None;
        };
        Some(
            items
                .iter()
                .filter_map(|(expr, _alias)| match &expr.node {
                    ExpressionKind::Identifier(name, _) => Some((name.clone(), expr.span)),
                    _ => None,
                })
                .collect(),
        )
    }

    /// The names a selective import brings in under their own name; an item
    /// imported `as` another name is reached by that name only, so it
    /// collides with nothing. `None` for an import of the whole module.
    fn unaliased_selected_names(import_kind: &ImportPathKind) -> Option<HashMap<String, Span>> {
        let ImportPathKind::Multi(items) = import_kind else {
            return None;
        };
        Some(
            items
                .iter()
                .filter(|(_, alias)| alias.is_none())
                .filter_map(|(expr, _)| match &expr.node {
                    ExpressionKind::Identifier(name, _) => Some((name.clone(), expr.span)),
                    _ => None,
                })
                .collect(),
        )
    }

    fn detect_namespace_collisions(
        &mut self,
        selected_names: &Option<HashMap<String, Span>>,
        module_name: &str,
        pre_import_globals: &HashMap<String, String>,
        span: Span,
    ) {
        if let Some(ref selected) = selected_names {
            for sel_name in selected.keys() {
                if let Some(old_module) = pre_import_globals.get(sel_name) {
                    if let Some(info) = self.type_table.global_scope.get(sel_name) {
                        if info.module == module_name {
                            self.report_error(
                                DiagnosticCode::ImpNameConflict,
                                format!(
                                    "Name '{}' conflicts with an existing definition from \
                                     module '{}'. Use selective imports with an alias to \
                                     disambiguate, e.g. `use {}.{{... as ...}}`.",
                                    sel_name, old_module, module_name
                                ),
                                span,
                            );
                        }
                    }
                }
            }
        } else {
            let mut collisions: Vec<(String, String)> = Vec::new();
            for (name, info) in &self.type_table.global_scope {
                let exported = !matches!(info.visibility, MemberVisibility::Private);
                if info.module == module_name && exported {
                    if let Some(old_module) = pre_import_globals.get(name) {
                        if old_module != module_name {
                            collisions.push((name.clone(), old_module.clone()));
                        }
                    }
                }
            }
            collisions.sort_by(|a, b| a.0.cmp(&b.0));
            for (name, old_module) in collisions {
                self.report_error(
                    DiagnosticCode::ImpNameConflict,
                    format!(
                        "Name '{}' conflicts with an existing definition from module \
                         '{}'. Use selective imports to avoid ambiguity, e.g. \
                         `use {}.{{...}}`.",
                        name, old_module, module_name
                    ),
                    span,
                );
            }
        }
    }

    fn filter_scope_symbols(
        &mut self,
        pre_import_globals: &HashMap<String, String>,
        should_be_visible: &dyn Fn(&str, Option<&str>) -> bool,
        context: &mut Context,
    ) {
        self.type_table.global_scope.retain(|name, info| {
            if !pre_import_globals.contains_key(name) {
                return should_be_visible(name, Some(info.module.as_str()));
            }
            true
        });

        if let Some(scope) = context.scopes.last_mut() {
            scope.retain(|name, info| {
                if !pre_import_globals.contains_key(name) {
                    return should_be_visible(name, Some(info.module.as_str()));
                }
                true
            });
        }
    }

    /// Drops the names an import did not select from user-facing visibility,
    /// while keeping every definition the load produced.
    ///
    /// The definition has to survive: a selectively imported symbol's own
    /// signature may name a sibling type the caller did not select, and reading
    /// that signature resolves the name from the definitions rather than from
    /// what this scope may write. Hiding the name is what keeps the selection
    /// meaningful — the caller still cannot name the type itself.
    fn filter_type_definitions(
        &mut self,
        pre_import_global_types: &HashSet<String>,
        should_be_visible: &dyn Fn(&str, Option<&str>) -> bool,
    ) {
        let hidden: Vec<String> = self
            .type_table
            .global_type_definitions
            .iter()
            .filter(|(name, _)| !pre_import_global_types.contains(*name))
            .filter(|(name, def)| !should_be_visible(name, module_of(def)))
            .map(|(name, _)| name.clone())
            .collect();
        for name in hidden {
            self.type_table.visible_type_names.remove(&name);
        }
    }

    /// Bind each `name as alias` a selective import of `module_path` writes to
    /// the module's own `name` — read from the symbols its load recorded, so
    /// a same-named declaration another import made global is not the one
    /// bound — or, for a module reached under another path, to the global one.
    fn register_item_aliases(&mut self, module_path: &str, import_kind: &ImportPathKind) {
        if let ImportPathKind::Multi(ref items) = import_kind {
            for (name_expr, item_alias_opt) in items {
                if let ExpressionKind::Identifier(orig_name, _) = &name_expr.node {
                    if let Some(alias_box) = item_alias_opt {
                        if let ExpressionKind::Identifier(alias_name, _) = &alias_box.node {
                            let declared = self
                                .modules
                                .module_symbols
                                .get(module_path)
                                .and_then(|symbols| symbols.get(orig_name))
                                .cloned();
                            if let Some(info) = declared
                                .or_else(|| self.type_table.global_scope.get(orig_name).cloned())
                            {
                                let mut aliased = info;
                                aliased.original_name = Some(orig_name.clone());
                                self.type_table
                                    .global_scope
                                    .insert(alias_name.clone(), aliased);
                            }
                        }
                    }
                }
            }
        }
    }

    fn validate_selected_exports(
        &mut self,
        selected_names: &Option<HashMap<String, Span>>,
        module_name: &str,
        _span: Span,
    ) {
        if let Some(ref selected) = selected_names {
            for (sel_name, sel_span) in selected {
                // A type the module keeps private is found, and refused as
                // not visible where the importer names it.
                let in_scope = self
                    .type_table
                    .global_scope
                    .get(sel_name.as_str())
                    .is_some_and(|info| info.module == module_name)
                    || self.modules.keeps_private(module_name, sel_name);

                let in_types = self
                    .type_table
                    .global_type_definitions
                    .get(sel_name.as_str())
                    .is_some_and(|def| {
                        let def_module = match def {
                            TypeDefinition::Class(cd) => Some(cd.module.as_str()),
                            TypeDefinition::Trait(td) => Some(td.module.as_str()),
                            TypeDefinition::Struct(sd) => Some(sd.module.as_str()),
                            TypeDefinition::Enum(ed) => Some(ed.module.as_str()),
                            _ => None,
                        };
                        def_module == Some(module_name)
                    })
                    && self
                        .type_table
                        .visible_type_names
                        .contains(sel_name.as_str());

                // An alias records no declaring module, so it is found among
                // the names the module itself declares.
                let in_aliases = matches!(
                    self.type_table
                        .global_type_definitions
                        .get(sel_name.as_str()),
                    Some(TypeDefinition::Alias(_))
                ) && self
                    .modules
                    .module_declared_names
                    .get(module_name)
                    .is_some_and(|names| names.contains(sel_name.as_str()));

                if !in_scope && !in_types && !in_aliases {
                    self.report_name_not_in_module(sel_name, module_name, *sel_span);
                }
            }
        }
    }

    /// Refuses each name a selective import of an already-loaded `module`
    /// selects that the module does not declare.
    ///
    /// The program's scope cannot answer this for a module loaded earlier:
    /// two modules may declare the same name, and the scope holds one of
    /// them. The module's own record of what it declares can. A module not
    /// recorded under this path — the same file reached through another one —
    /// has nothing to check against, and is left to resolve as before.
    fn validate_reimported_selection(
        &mut self,
        selected: &Option<HashMap<String, Span>>,
        module: &str,
    ) {
        let Some(selected) = selected else {
            return;
        };
        let declared = self.modules.module_declared_names.get(module);
        let symbols = self.modules.module_symbols.get(module);
        if declared.is_none() && symbols.is_none() {
            return;
        }
        let mut missing: Vec<(String, Span)> = selected
            .iter()
            .filter(|(name, _)| {
                !declared.is_some_and(|names| names.contains(name.as_str()))
                    && !symbols.is_some_and(|names| names.contains_key(name.as_str()))
                    && !self.modules.keeps_private(module, name)
            })
            .map(|(name, span)| (name.clone(), *span))
            .collect();
        missing.sort_by_key(|(_, span)| span.start);
        for (name, span) in missing {
            self.report_name_not_in_module(&name, module, span);
        }
    }

    /// Reports `name` as not declared by `module`, naming the one the module
    /// does declare when a single name is close to it.
    fn report_name_not_in_module(&mut self, name: &str, module: &str, span: Span) {
        let message = format!("Name '{}' not found in module '{}'", name, module);
        let declared: Vec<&str> = self
            .modules
            .module_declared_names
            .get(module)
            .map(|names| names.iter().map(String::as_str).collect())
            .unwrap_or_default();
        match crate::error::format::find_best_match(name, &declared) {
            Some(suggestion) => self.report_error_with_help_and_optional_repair(
                DiagnosticCode::ImpNameNotFoundInModule,
                message,
                span,
                format!("Did you mean '{}'?", suggestion),
                crate::diagnostics::RepairRequest::rename(span.start, span.end, name, &suggestion),
            ),
            None => self.report_error(DiagnosticCode::ImpNameNotFoundInModule, message, span),
        }
    }

    /// Restores visibility for types defined in an already-loaded module.
    ///
    /// When a module M is first loaded by module A, M's types become visible.
    /// A's post-import filter may then hide them (they're transitive to A).
    /// If module B later imports M directly, this method makes M's types
    /// visible again without re-parsing or re-type-checking M.
    fn restore_visibility_for_module(&mut self, module_path: &str, import_kind: &ImportPathKind) {
        let selected_names = Self::extract_selected_names(import_kind);
        for (name, def) in &self.type_table.global_type_definitions {
            if self.should_restore_visibility(name, def, module_path, &selected_names) {
                self.type_table.visible_type_names.insert(name.clone());
            }
        }
    }

    fn extract_selected_names(import_kind: &ImportPathKind) -> Option<HashSet<String>> {
        if let ImportPathKind::Multi(ref items) = import_kind {
            Some(
                items
                    .iter()
                    .filter_map(|(expr, _alias)| {
                        if let ExpressionKind::Identifier(name, _) = &expr.node {
                            Some(name.clone())
                        } else {
                            None
                        }
                    })
                    .collect(),
            )
        } else {
            None
        }
    }

    fn should_restore_visibility(
        &self,
        name: &str,
        def: &TypeDefinition,
        module_path: &str,
        selected_names: &Option<HashSet<String>>,
    ) -> bool {
        let def_module = match def {
            TypeDefinition::Class(cd) => Some(cd.module.as_str()),
            TypeDefinition::Trait(td) => Some(td.module.as_str()),
            TypeDefinition::Struct(sd) => Some(sd.module.as_str()),
            TypeDefinition::Enum(ed) => Some(ed.module.as_str()),
            _ => None,
        };
        if def_module != Some(module_path) {
            return false;
        }
        if let Some(ref selected) = selected_names {
            selected.contains(name)
        } else {
            true
        }
    }

    /// Extracts the module path string and import kind from a use-statement expression.
    ///
    /// For `use system.io.{println}`, returns `("system.io", Multi([...]))`.
    /// For `use system.io`, returns `("system.io", Simple)`.
    pub(crate) fn extract_import_path_with_kind(
        expr: &Expression,
    ) -> Option<(String, ImportPathKind)> {
        match &expr.node {
            ExpressionKind::ImportPath(segments, kind) => {
                let parts: Vec<String> = segments
                    .iter()
                    .filter_map(|s| {
                        if let ExpressionKind::Identifier(n, _) = &s.node {
                            Some(n.clone())
                        } else {
                            None
                        }
                    })
                    .collect();
                Some((parts.join("."), kind.clone()))
            }
            ExpressionKind::Identifier(name, _) => Some((name.clone(), ImportPathKind::Simple)),
            ExpressionKind::Member(obj, member) => {
                let (parent, kind) = Self::extract_import_path_with_kind(obj)?;
                let member_name = if let ExpressionKind::Identifier(n, _) = &member.node {
                    n
                } else {
                    return None;
                };
                Some((format!("{}.{}", parent, member_name), kind))
            }
            _ => None,
        }
    }

    /// Loads the implicit prelude before the user's code is type-checked.
    ///
    /// There are three tiers, all sourced from stdlib so the compiler hardcodes
    /// no stdlib type or module names:
    ///
    /// - `system/prelude.mi` — re-exported by name: its modules' symbols (e.g.
    ///   `println`, `String`) are available unqualified, mirroring Rust's
    ///   `std::prelude`.
    /// - `system/prelude_internal.mi` — loaded for definitions only: backing
    ///   classes for collection and tuple literals (`Array`/`List`/`Map`/`Set`/
    ///   `Tuple`) are needed so a `[1, 2, 3]` literal can resolve methods and be
    ///   gpu-resident, but the user has not named them, so writing
    ///   `Array<…>(…)` must still require an explicit
    ///   `use system.collections.array`. Their names are dropped from
    ///   `visible_type_names` after loading; only the definitions remain.
    /// - `system/prelude_shadowable.mi` — re-exported by name like the first
    ///   tier, but skipped for any module whose types the program declares
    ///   itself. Loaded separately by [`load_shadowable_prelude`] after the
    ///   program's own type names are known.
    /// - `system/prelude_regex.mi` — loaded for definitions only, like the
    ///   internal tier, but only for a file that writes regex syntax: the class
    ///   a regex literal is built through and a regex pattern is tested with.
    ///   Loaded by [`load_regex_prelude_for`], so a program without regex never
    ///   loads that module or the `Result` it is written against.
    ///
    /// Loading happens at clean type-checker state (before any user expression),
    /// which is required: the collection modules pull a trait web whose default
    /// methods only resolve correctly outside an in-progress inference.
    ///
    /// Missing files are a silent no-op so isolated tests without stdlib still
    /// compile. The already-loaded guard in [`check_use`] keeps an explicit
    /// `use system.string` in user code a no-op.
    pub(crate) fn load_prelude(&mut self, context: &mut Context) {
        // Each module is in the prelude from the moment its load ends, so the
        // modules after it are checked with its names in reach.
        for (path_expr, alias_expr) in Self::prelude_file_imports("prelude.mi").unwrap_or_default()
        {
            self.check_use(&path_expr, &alias_expr, context);
            if let Some((path_str, _)) = Self::extract_import_path_with_kind(&path_expr) {
                self.modules.prelude_modules.push(path_str);
            }
        }
        self.load_definitions_only("prelude_internal.mi", context);
    }

    /// Loads the regex prelude tier when `statements` write a regex literal or
    /// a regex match pattern, once per program.
    ///
    /// Runs for the program after its own type names are known, and for each
    /// imported file before it is checked, so a regex written only in an
    /// imported file is served too. A program that declares its own `Result`
    /// and writes regex syntax is told of the conflict at the regex module's
    /// import of `system.result`, as any import of a module written against a
    /// shadowed name is.
    pub(crate) fn load_regex_prelude_for(
        &mut self,
        statements: &[Statement],
        context: &mut Context,
    ) {
        if self.modules.regex_prelude_loaded || !program_uses_regex(statements) {
            return;
        }
        self.modules.regex_prelude_loaded = true;
        self.load_definitions_only("prelude_regex.mi", context);
    }

    /// Loads the modules the prelude file `file_name` lists for their
    /// definitions alone: none of their type names becomes visible to the
    /// program.
    fn load_definitions_only(&mut self, file_name: &str, context: &mut Context) {
        let visible_before = self.type_table.visible_type_names.clone();
        let modules_before: HashSet<String> =
            self.modules.module_visibility.keys().cloned().collect();
        let uses_before = self.modules.recorded_use_count();
        self.load_prelude_file(file_name, context);
        self.type_table.visible_type_names = visible_before;
        self.modules.forget_uses_after(uses_before);

        // Every module loaded while processing the file — the listed modules
        // AND their transitive deps (queryable, ops, …) — is marked preloaded,
        // so a later explicit `use` of any of them replays its full visibility
        // (an explicit `use system.collections.queryable` must still expose the
        // transitive `Iterable` it would on a fresh load).
        let newly_loaded: Vec<String> = self
            .modules
            .module_visibility
            .keys()
            .filter(|module| !modules_before.contains(*module))
            .cloned()
            .collect();
        self.modules
            .implicitly_preloaded_modules
            .extend(newly_loaded);
    }

    /// Loads the shadowable prelude tier, skipping any module whose types the
    /// program declares itself.
    ///
    /// Runs after the type-shell pass, so `global_type_definitions` already holds
    /// the program's own declarations and a collision is visible before the module
    /// is loaded. Skipping rather than replacing is what makes the tier safe: a
    /// loaded module's methods are compiled against the definitions it was checked
    /// with, so replacing one of its types afterwards would leave that code
    /// building values of a layout that no longer exists.
    ///
    /// A skipped name is recorded in `user_shadowed_types` so that importing a
    /// module which needs it — the module the program shadowed, or any module
    /// written against it — reports the conflict instead of failing inside
    /// library source.
    pub(crate) fn load_shadowable_prelude(&mut self, context: &mut Context) {
        let Some(imports) = Self::prelude_file_imports("prelude_shadowable.mi") else {
            return;
        };

        for (path_expr, _) in imports {
            let declared = self.declared_type_names_of_module(&path_expr);
            let shadowed: Vec<String> = declared
                .into_iter()
                .filter(|name| self.type_table.global_type_definitions.contains_key(name))
                .collect();

            if shadowed.is_empty() {
                self.check_use(&path_expr, &None, context);
                if let Some((path_str, _)) = Self::extract_import_path_with_kind(&path_expr) {
                    self.modules.prelude_modules.push(path_str);
                }
            } else {
                self.modules.user_shadowed_types.extend(shadowed);
            }
        }
    }

    /// The type names a module declares at its top level, without type-checking
    /// it. Parsing alone is enough to see the names, and it must stay that way:
    /// the module is not loaded when the program shadows one of them.
    fn declared_type_names_of_module(&mut self, path_expr: &Expression) -> Vec<String> {
        let Some((path_str, _)) = Self::extract_import_path_with_kind(path_expr) else {
            return Vec::new();
        };
        let Some(file_path) = self.resolve_module_path(&path_str, path_expr.span) else {
            return Vec::new();
        };
        let Some((_, module_ast)) =
            self.load_and_parse_module(&file_path, &path_str, path_expr.span)
        else {
            return Vec::new();
        };
        module_ast
            .body
            .iter()
            .filter_map(|statement| self.declared_type_name(statement))
            .collect()
    }

    /// Parses one stdlib prelude file under `system/` and runs each of its
    /// top-level `use` statements as a normal import. Loading them at top level
    /// (rather than nested under a single synthetic import) keeps each module's
    /// own symbols past the visibility filter.
    fn load_prelude_file(&mut self, file_name: &str, context: &mut Context) {
        for (path_expr, alias_expr) in Self::prelude_file_imports(file_name).unwrap_or_default() {
            self.check_use(&path_expr, &alias_expr, context);
        }
    }

    /// The imports a prelude file lists, or `None` when the file is absent or
    /// unparseable — a silent no-op that keeps isolated tests without a stdlib
    /// tree compiling.
    #[allow(clippy::type_complexity)]
    fn prelude_file_imports(
        file_name: &str,
    ) -> Option<Vec<(Box<Expression>, Option<Box<Expression>>)>> {
        let stdlib_roots = stdlib_roots();

        // Try each stdlib root until we find the prelude file
        for stdlib_base in stdlib_roots {
            let file_path = stdlib_base.join("system").join(file_name);
            if let Ok(source) = fs::read_to_string(file_path) {
                let mut lexer = Lexer::new(&source);
                let mut parser = Parser::new(&mut lexer, &source);
                if let Ok(ast) = parser.parse() {
                    return Some(
                        ast.body
                            .iter()
                            .filter_map(|stmt| match &stmt.node {
                                StatementKind::Use(path_expr, alias_expr) => {
                                    Some((path_expr.clone(), alias_expr.clone()))
                                }
                                _ => None,
                            })
                            .collect(),
                    );
                }
            }
        }
        None
    }

    /// Returns the stdlib module path that defines `type_name`, or `None` if
    /// the type is not found in the stdlib directory.
    ///
    /// This is used to generate actionable import hints in error messages (e.g.
    /// "Consider importing 'system.collections.array'") without hard-coding any
    /// stdlib module paths in the compiler source.  The scan is intentionally
    /// lazy — it runs only on error paths — so its cost is not felt in the
    /// normal (success) compilation path.
    /// Emits a unified "unknown type, consider importing" diagnostic when
    /// `type_name` names a stdlib type that exists but is not imported into the
    /// current scope. If the type is declared by exactly one module, emits a
    /// repair with help text; otherwise emits help only (since the choice is the
    /// author's). Returns `true` if any diagnostic was emitted, signalling the
    /// caller to suppress its own fallback error so the two "named hidden type"
    /// paths (the bare collection identifier and the sized-array constructor)
    /// surface the same actionable message.
    pub(crate) fn report_hidden_type_import_hint(&mut self, type_name: &str, span: Span) -> bool {
        let modules = Self::modules_declaring_type(type_name);
        if modules.is_empty() {
            return false;
        }
        let message = format!("Unknown type: {}", type_name);
        if let [single_module] = modules.as_slice() {
            self.report_error_with_help_and_repair(
                DiagnosticCode::TypTypeNotFound,
                message,
                span,
                format!("Consider importing '{}'", single_module),
                RepairRequest::AddImport {
                    module: single_module.clone(),
                    name: type_name.to_string(),
                },
            );
        } else {
            self.report_error_with_help(
                DiagnosticCode::TypTypeNotFound,
                message,
                span,
                format!("Consider importing '{}'", modules[0]),
            );
        }
        true
    }

    /// Every stdlib module declaring `name` as a top-level function, sorted.
    pub(crate) fn modules_declaring_function(name: &str) -> Vec<String> {
        modules_declaring(name, declares_function)
    }

    /// Every stdlib module declaring `name` as a top-level type, sorted.
    pub(crate) fn modules_declaring_type(name: &str) -> Vec<String> {
        modules_declaring(name, declares_type)
    }
}

/// Every stdlib module there is, sorted.
pub(crate) fn stdlib_module_names() -> Vec<String> {
    modules_declaring("", |_, _| true)
}

/// Every stdlib module whose source satisfies `declares`, sorted.
///
/// The result is sorted so it does not depend on directory iteration order,
/// which no filesystem guarantees. A caller that acts on the answer needs the
/// same answer every run.
///
/// No module or symbol name is written here: the search reads whatever the
/// stdlib tree actually declares.
fn modules_declaring(name: &str, declares: fn(&str, &str) -> bool) -> Vec<String> {
    let mut found = Vec::new();
    for root in stdlib_roots() {
        if root.is_dir() {
            collect_modules_declaring(&root, name, &root, declares, &mut found);
        }
        // The first existing root wins, matching how a module path resolves.
        if !found.is_empty() {
            break;
        }
    }
    found.sort();
    found.dedup();
    found
}

/// Recursively collects module paths under `dir` whose source satisfies
/// `declares` for `name`.
fn collect_modules_declaring(
    dir: &Path,
    name: &str,
    base: &Path,
    declares: fn(&str, &str) -> bool,
    found: &mut Vec<String>,
) {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    for entry in read_dir.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_modules_declaring(&path, name, base, declares, found);
        } else if path.extension().and_then(|e| e.to_str()) == Some("mi") {
            if let Ok(content) = fs::read_to_string(&path) {
                if declares(&content, name) {
                    if let Some(module) = module_path_of(&path, base) {
                        found.push(module);
                    }
                }
            }
        }
    }
}

/// Whether `source` declares `name` as a top-level type.
///
/// Recognises every form the language uses to introduce a type name, with
/// generic parameters stripped, so a type is found however it is declared.
fn declares_type(source: &str, name: &str) -> bool {
    const TYPE_KEYWORDS: [&str; 5] = ["class", "enum", "struct", "trait", "type"];
    source.lines().any(|line| {
        let trimmed = line.trim();
        if trimmed.starts_with("//") || is_indented_line(line) {
            return false;
        }
        let mut words = trimmed.split_whitespace();
        while let Some(word) = words.next() {
            if !TYPE_KEYWORDS.contains(&word) {
                continue;
            }
            let declared = words.next().and_then(|next| next.split('<').next());
            if declared == Some(name) {
                return true;
            }
        }
        false
    })
}

/// The candidate locations a module path could occupy, in the order the
/// compiler tries them, as `(search root, candidate file)` pairs.
///
/// `source_dir` is the directory of the file being compiled, when there is one.
/// A `local.` path resolves only there, which is what keeps a program's own
/// modules from being shadowed by anything the search roots hold.
///
/// This is the single description of where a module lives. A caller that wants
/// to read a module the way the compiler would — the `view` command, say — asks
/// here rather than rebuilding the order, so the two can never disagree about
/// which file a name refers to.
pub fn module_search_locations(
    path_str: &str,
    source_dir: Option<&Path>,
) -> Vec<(PathBuf, PathBuf)> {
    let current_dir = std::env::current_dir().unwrap_or_default();
    let project_root = source_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(|| current_dir.clone());

    let relative_path = module_file_name(path_str);
    if path_str.starts_with("local.") {
        return vec![(project_root.clone(), project_root.join(&relative_path))];
    }

    let mut locations: Vec<(PathBuf, PathBuf)> = stdlib_roots()
        .into_iter()
        .map(|base| {
            let loc = base.join(&relative_path);
            (base, loc)
        })
        .collect();
    // The entry file's directory, then the working directory, so a program's
    // own modules resolve after the library's.
    locations.push((project_root.clone(), project_root.join(&relative_path)));
    locations.push((current_dir.clone(), current_dir.join(&relative_path)));
    locations
}

/// The file a module path names, relative to the root it is searched under:
/// `system/json.mi` for `system.json`, `util/strings.mi` for
/// `local.util.strings`.
pub fn module_file_name(path_str: &str) -> String {
    let relative = path_str.strip_prefix("local.").unwrap_or(path_str);
    relative.replace('.', "/") + ".mi"
}

/// The name a listing gives the file of the module a path names: its file
/// under the root it is searched in, `system/json.mi`, marked `local:` for a
/// module of the program's own, `local:util/strings.mi`, so a program module
/// is never read as the library module of the same path.
pub fn module_listing_name(path_str: &str) -> String {
    let file = module_file_name(path_str);
    if path_str.starts_with("local.") {
        format!("local:{file}")
    } else {
        file
    }
}

/// The first candidate that exists and lies inside the root that proposed it.
///
/// The containment check is what stops a path escaping its root with `..` from
/// resolving to a file the root was never meant to offer.
fn first_contained_location(locations: &[(PathBuf, PathBuf)]) -> Option<PathBuf> {
    locations.iter().find_map(|(base, loc)| {
        if !loc.exists() {
            return None;
        }
        let canon_loc = loc.canonicalize().ok()?;
        let canon_base = base.canonicalize().ok()?;
        canon_loc.starts_with(&canon_base).then(|| loc.clone())
    })
}

/// The file a module path names, or `None` when no search root holds it.
pub fn locate_module(path_str: &str, source_dir: Option<&Path>) -> Option<PathBuf> {
    first_contained_location(&module_search_locations(path_str, source_dir))
}

/// Ordered stdlib search roots, highest priority first, so the compiler
/// locates `system.*` modules whether it runs from the repo root during
/// development or as an installed binary invoked from an arbitrary directory.
///
/// The first existing root that contains the requested module wins:
/// 1. `MIRI_STDLIB_PATH` override, when set.
/// 2. Roots derived from the compiler binary's own location, covering both a
///    binary shipped with a sibling `stdlib/` directory and the common
///    `<prefix>/bin/miri` + `<prefix>/{lib,share}/miri/stdlib` install layouts.
/// 3. `src/stdlib` relative to `CARGO_MANIFEST_DIR` (the repo root at build time),
///    as a compile-time fallback for development and agent-in-the-loop workflows.
///    It is left out when one of the binary-derived roots exists: a binary that
///    ships its own stdlib is installed, and the tree it was built in is neither
///    its stdlib nor a path it should print.
///
/// Deriving from the binary location (rather than the current directory) is
/// what lets an installed `miri` resolve the stdlib from any working directory.
/// The manifest-dir fallback ensures the stdlib is found even in long-lived
/// processes like `miri agent` that may run from arbitrary working directories.
///
/// **Why this order**: an installed binary's shipped stdlib must win over a
/// build-machine path that may not exist on this machine or may be stale. The
/// cost is that a dev build stats ~3 missing paths (exe dir, lib/miri, share/miri)
/// before reaching the manifest root, which is a few `stat` calls per compilation.
///
/// The consequence to know about: because the exe directory is searched first, a
/// `stdlib/` directory sitting next to the binary — say a stray `target/debug/stdlib/`
/// — outranks the repo's own `src/stdlib`. That is correct for an installed layout
/// and a hazard only for a build tree that grows one by accident.
///
/// The current directory is deliberately not a stdlib root at all. It was one once,
/// and it made resolution depend on where the user happened to be standing: the same
/// program compiled from two directories found two different standard libraries.
/// Reordering these roots, or reintroducing a CWD-relative one, reopens that.
fn stdlib_search_roots(env_override: Option<PathBuf>, exe_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(base) = env_override {
        roots.push(base);
    }
    let mut ships_stdlib = false;
    if let Some(dir) = exe_dir {
        let mut shipped = vec![dir.join("stdlib")];
        if let Some(prefix) = dir.parent() {
            shipped.push(prefix.join("lib").join("miri").join("stdlib"));
            shipped.push(prefix.join("share").join("miri").join("stdlib"));
        }
        ships_stdlib = shipped.iter().any(|root| root.is_dir());
        roots.extend(shipped);
    }
    // Compile-time fallback: src/stdlib relative to the repo root (CARGO_MANIFEST_DIR).
    // A binary that ships its own stdlib is installed, not a build tree: it must
    // neither fall back to nor name the machine it was built on.
    if !ships_stdlib {
        roots.push(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("src")
                .join("stdlib"),
        );
    }
    roots
}

/// Computes the stdlib search roots by reading environment variables and binary metadata.
///
/// This helper encapsulates the pattern used throughout the type checker: reading
/// `MIRI_STDLIB_PATH` and the executable's directory, then computing the search
/// roots from those. Used by multiple modules to keep the lookup logic consistent.
pub fn stdlib_roots() -> Vec<PathBuf> {
    let env_override = std::env::var_os("MIRI_STDLIB_PATH").map(PathBuf::from);
    // A binary reached through a symlink keeps its stdlib beside the file the
    // link points at, not beside the link.
    let exe_dir = std::env::current_exe()
        .ok()
        .map(|exe| std::fs::canonicalize(&exe).unwrap_or(exe))
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    stdlib_search_roots(env_override, exe_dir.as_deref())
}

/// Generates help text listing the module search roots.
///
/// Takes a slice of `(base, location)` pairs (as returned by `resolve_module_path`)
/// and extracts the unique bases, formatting them as a user-friendly list suitable
/// for inclusion in an error message.
fn generate_module_search_help(locations: &[(PathBuf, PathBuf)]) -> String {
    let mut seen = HashSet::new();
    let roots: Vec<_> = locations
        .iter()
        .filter_map(|(base, _)| {
            let base_str = base.to_string_lossy().into_owned();
            seen.insert(base_str.clone()).then_some(base_str)
        })
        .collect();

    let roots_list = roots
        .into_iter()
        .map(|r| format!("  - {}", r))
        .collect::<Vec<_>>()
        .join("\n");

    format!(
        "Module was not found in any of these search roots:\n{}\n\nYou can override the stdlib search path by setting the MIRI_STDLIB_PATH environment variable.",
        roots_list
    )
}

#[cfg(test)]
mod stdlib_search_root_tests {
    use super::stdlib_search_roots;
    use std::path::{Path, PathBuf};

    #[test]
    fn manifest_dir_fallback_present_without_env_or_exe() {
        let roots = stdlib_search_roots(None, None);
        let manifest_stdlib = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join("stdlib");
        assert_eq!(roots, vec![manifest_stdlib]);
    }

    #[test]
    fn env_override_takes_priority() {
        let roots = stdlib_search_roots(Some(PathBuf::from("/custom/stdlib")), None);
        assert_eq!(roots.first(), Some(&PathBuf::from("/custom/stdlib")));
        // The manifest-dir fallback is still appended after the override.
        let manifest_stdlib = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join("stdlib");
        assert!(roots.contains(&manifest_stdlib));
    }

    #[test]
    fn exe_dir_yields_sibling_and_install_prefix_roots() {
        let roots = stdlib_search_roots(None, Some(Path::new("/opt/miri/bin")));
        assert!(roots.contains(&PathBuf::from("/opt/miri/bin/stdlib")));
        assert!(roots.contains(&PathBuf::from("/opt/miri/lib/miri/stdlib")));
        assert!(roots.contains(&PathBuf::from("/opt/miri/share/miri/stdlib")));
        // Manifest-dir fallback is always present
        let manifest_stdlib = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join("stdlib");
        assert!(roots.contains(&manifest_stdlib));
    }

    #[test]
    fn priority_order_env_then_exe_then_manifest() {
        let manifest_stdlib = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join("stdlib");
        let roots = stdlib_search_roots(
            Some(PathBuf::from("/env/stdlib")),
            Some(Path::new("/opt/miri/bin")),
        );
        assert_eq!(
            roots,
            vec![
                PathBuf::from("/env/stdlib"),
                PathBuf::from("/opt/miri/bin/stdlib"),
                PathBuf::from("/opt/miri/lib/miri/stdlib"),
                PathBuf::from("/opt/miri/share/miri/stdlib"),
                manifest_stdlib,
            ]
        );
    }

    #[test]
    fn a_binary_that_ships_its_stdlib_never_reaches_the_build_tree() {
        let install = tempfile::tempdir().expect("temp dir");
        std::fs::create_dir_all(install.path().join("lib").join("miri").join("stdlib"))
            .expect("cannot lay out an install prefix");
        let bin = install.path().join("bin");
        let roots = stdlib_search_roots(None, Some(&bin));
        let manifest_stdlib = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join("stdlib");
        assert!(
            !roots.contains(&manifest_stdlib),
            "an installed binary still searches the tree it was built in: {:?}",
            roots
        );
        assert!(roots.contains(&install.path().join("lib").join("miri").join("stdlib")));
    }

    #[test]
    fn exe_dir_at_filesystem_root_has_no_prefix_roots() {
        // A binary directly at `/` has no parent prefix; only the sibling
        // `stdlib` root is derivable, never a panic.
        let roots = stdlib_search_roots(None, Some(Path::new("/")));
        assert!(roots.contains(&PathBuf::from("/stdlib")));
        assert!(!roots.iter().any(|r| r.ends_with("lib/miri/stdlib")));
    }
}

/// The module a type definition came from, where it records one.
///
/// A generic parameter and an alias are scoped rather than owned by a module,
/// so neither carries one.
fn module_of(definition: &TypeDefinition) -> Option<&str> {
    match definition {
        TypeDefinition::Class(def) => Some(def.module.as_str()),
        TypeDefinition::Trait(def) => Some(def.module.as_str()),
        TypeDefinition::Struct(def) => Some(def.module.as_str()),
        TypeDefinition::Enum(def) => Some(def.module.as_str()),
        TypeDefinition::Generic(_) | TypeDefinition::Alias(_) => None,
    }
}

/// Whether a line is indented, which makes it a method or a nested item rather
/// than a top-level importable declaration.
fn is_indented_line(line: &str) -> bool {
    line.starts_with(char::is_whitespace)
}

/// Whether `source` declares `name` as a top-level function.
///
/// Reads the declaration form the language actually uses rather than any
/// particular library's contents: an optional visibility modifier, `fn`, then
/// the name, with generic parameters stripped.
fn declares_function(source: &str, name: &str) -> bool {
    source.lines().any(|line| {
        let trimmed = line.trim();
        if trimmed.starts_with("//") {
            return false;
        }
        if is_indented_line(line) {
            return false;
        }
        let mut words = trimmed.split_whitespace();
        while let Some(word) = words.next() {
            if word != "fn" {
                continue;
            }
            let declared = words.next().and_then(|next| next.split(['<', '(']).next());
            if declared == Some(name) {
                return true;
            }
        }
        false
    })
}

/// The dot-separated module path for `path` relative to `base`.
fn module_path_of(path: &Path, base: &Path) -> Option<String> {
    let relative = path.strip_prefix(base).ok()?;
    let mut parts: Vec<String> = relative
        .components()
        .filter_map(|c| c.as_os_str().to_str().map(str::to_string))
        .collect();
    let last = parts.pop()?;
    parts.push(last.trim_end_matches(".mi").to_string());
    Some(parts.join("."))
}

/// The statement ids of every function declared in `stmts`: top-level ones and
/// the methods of the classes, structs, enums and traits declared there.
fn collect_function_declarations(stmts: &[Statement], ids: &mut Vec<usize>) {
    for stmt in stmts {
        match &stmt.node {
            StatementKind::FunctionDeclaration(_) => ids.push(stmt.id),
            StatementKind::Block(members) => collect_function_declarations(members, ids),
            StatementKind::Class(class_data) => {
                collect_function_declarations(&class_data.body, ids)
            }
            StatementKind::Struct(_, _, _, methods, _, _)
            | StatementKind::Enum(_, _, _, methods, _, _)
            | StatementKind::Trait(_, _, _, methods, _, _) => {
                collect_function_declarations(methods, ids)
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod module_name_tests {
    use super::{module_file_name, module_listing_name};

    #[test]
    fn a_library_path_names_its_file_under_the_library_root() {
        assert_eq!(module_file_name("system.json"), "system/json.mi");
        assert_eq!(
            module_file_name("system.collections.list"),
            "system/collections/list.mi"
        );
    }

    #[test]
    fn a_local_path_names_its_file_under_the_program_directory() {
        assert_eq!(module_file_name("local.util.strings"), "util/strings.mi");
    }

    #[test]
    fn a_listing_marks_a_local_module_apart_from_a_library_one() {
        assert_eq!(module_listing_name("system.json"), "system/json.mi");
        assert_eq!(
            module_listing_name("local.system.json"),
            "local:system/json.mi"
        );
        assert_eq!(
            module_listing_name("local.util.strings"),
            "local:util/strings.mi"
        );
    }
}
