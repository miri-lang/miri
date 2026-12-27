// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The names an imported module is checked under.
//!
//! The checker keeps one table of the names in reach: the functions and
//! bindings of the global scope, and the visible type names. An imported
//! module is checked while its importer is part-way through its own check,
//! so that table holds the importer's names: what it declares and what its
//! earlier `use` lines brought in. Checked against that, a module that
//! forgets an import compiles for an importer that happens to import the
//! name and fails for the first one that does not, in a file that importer
//! did not write.
//!
//! So a module is checked against the names every module starts with,
//! those of the prelude and the built-in types, and gains the rest from its
//! own declarations and `use` lines. When it is done, the importer's names
//! come back with what the module's load added; how many of those the
//! import keeps is the import's to decide.

use crate::type_checker::context::{Context, SymbolInfo};
use crate::type_checker::TypeChecker;
use std::collections::{HashMap, HashSet};

/// The names an importer had in reach, set aside while a module it imports
/// is checked under its own.
pub(crate) struct ImporterScope {
    global_scope: HashMap<String, SymbolInfo>,
    context_scope: HashMap<String, SymbolInfo>,
    visible_type_names: HashSet<String>,
}

impl TypeChecker {
    /// Sets the importer's names aside and puts in reach the names every
    /// module starts with, for the module about to be checked.
    pub(crate) fn enter_module_scope(&mut self, context: &mut Context) -> ImporterScope {
        let prelude_symbols = self.prelude_symbols();
        let prelude_types = self.prelude_type_names();
        let context_scope = context
            .scopes
            .last_mut()
            .map(|scope| std::mem::replace(scope, prelude_symbols.clone()))
            .unwrap_or_default();
        ImporterScope {
            global_scope: std::mem::replace(&mut self.type_table.global_scope, prelude_symbols),
            context_scope,
            visible_type_names: std::mem::replace(
                &mut self.type_table.visible_type_names,
                prelude_types,
            ),
        }
    }

    /// Gives the importer its names back, with the symbols the module at
    /// `module` declares added over them, as a first load of the module adds
    /// them, and the types the module's load left visible.
    pub(crate) fn leave_module_scope(
        &mut self,
        importer: ImporterScope,
        module: &str,
        context: &mut Context,
    ) {
        let module_scope =
            std::mem::replace(&mut self.type_table.global_scope, importer.global_scope);
        self.type_table
            .global_scope
            .extend(declared_symbols(module_scope, module));
        if let Some(scope) = context.scopes.last_mut() {
            let module_scope = std::mem::replace(scope, importer.context_scope);
            scope.extend(declared_symbols(module_scope, module));
        }
        // TODO: a type only an imported module imports is still in reach of
        // its importer, which SPEC's "importing a type is what lets a file
        // write its name" does not allow. Every type the module's load left
        // visible comes back with the importer's names, and the import's
        // filter hides only the definitions that load created; closing it
        // refuses programs that name `Array` after only `use system.gpu`.
        let module_types = std::mem::replace(
            &mut self.type_table.visible_type_names,
            importer.visible_type_names,
        );
        self.type_table.visible_type_names.extend(module_types);
    }

    /// The symbols the prelude puts in reach of every module: everything a
    /// module the prelude imports declares, as the first load of each left
    /// it in the program's scope.
    fn prelude_symbols(&self) -> HashMap<String, SymbolInfo> {
        let modules = &self.modules;
        modules
            .prelude_modules
            .iter()
            .filter_map(|path| modules.module_symbols.get(path))
            .flatten()
            .map(|(name, info)| (name.clone(), info.clone()))
            .collect()
    }

    /// The type names in reach of every module: the built-in types, and
    /// every type a module the prelude imports declares.
    fn prelude_type_names(&self) -> HashSet<String> {
        let modules = &self.modules;
        let prelude_types = modules
            .prelude_modules
            .iter()
            .filter_map(|path| modules.declared_type_identities.get(path))
            .flatten();
        (self.type_table.builtin_type_names.iter())
            .chain(prelude_types)
            .cloned()
            .collect()
    }
}

/// The entries of `scope` the module at `module` declares.
fn declared_symbols(
    scope: HashMap<String, SymbolInfo>,
    module: &str,
) -> impl Iterator<Item = (String, SymbolInfo)> + '_ {
    scope
        .into_iter()
        .filter(move |(_, info)| info.module == module)
}
