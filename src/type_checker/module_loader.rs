// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Module loading and visibility tracking for type checking.
//!
//! This module provides the [`ModuleLoader`] struct, which manages the module
//! loading state, circular import detection, module visibility tracking, and
//! module-level metadata for the type checker.

use crate::error::SourceId;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

/// The module name the program's own file is checked under. Every module a
/// `use` loads is named by the path that `use` wrote, whose segments are
/// identifiers, so no loaded module can be named this.
pub(crate) const PROGRAM_MODULE: &str = "<program>";

/// The file one imported module was read from.
#[derive(Debug)]
pub struct ModuleSource {
    /// The source this file is numbered as.
    pub id: SourceId,
    /// The module the file was loaded as.
    pub module: crate::type_checker::ModuleId,
    /// The module's file relative to the root it was found under, as a
    /// listing names it: `system/json.mi` for `system.json`, and
    /// `local:util/strings.mi` for `local.util.strings`.
    pub name: String,
    /// Where the file was read from, as diagnostics name it.
    pub path: String,
    /// The file's text, which the module's spans index.
    pub text: String,
    /// Whether the file was found under a standard-library root rather than
    /// beside the program.
    pub is_library: bool,
}

/// Tracks module loading state, visibility, and metadata.
///
/// This struct encapsulates all module-related fields and operations that were
/// previously directly on [`TypeChecker`], providing better separation of concerns.
///
/// [`TypeChecker`]: super::TypeChecker
#[derive(Debug, Clone)]
pub struct ModuleLoader {
    /// Name of the current module/class being checked.
    pub current_module: String,
    /// Set of modules (by absolute path) that have been fully loaded.
    pub loaded_modules: HashSet<String>,
    /// For each fully-loaded module (keyed by module path), the type names its
    /// load made user-visible — including transitive ones it pulled in. A repeat
    /// `use` of an already-loaded module replays this set so a guarded re-import
    /// exposes the same names a fresh load would have.
    pub module_visibility: HashMap<String, Vec<String>>,
    /// Module paths the implicit prelude preloaded for definitions only (the
    /// collection-literal backings). Because the preload marks them loaded, a
    /// user's later explicit `use` of one is a guarded re-import; replaying its
    /// full visibility (transitive types included) is restricted to this set so
    /// ordinary user re-imports keep their own-types-only visibility.
    pub implicitly_preloaded_modules: HashSet<String>,
    /// Type names a program declared itself instead of taking them from the
    /// shadowable prelude tier, whose module was therefore never loaded.
    /// Importing a module that needs one of these names is a conflict: it was
    /// written against the stdlib type, not the program's.
    pub user_shadowed_types: HashSet<String>,
    /// Whether the regex prelude tier has been loaded, which happens at most
    /// once, for the first file that writes regex syntax.
    pub regex_prelude_loaded: bool,
    /// Stack of modules currently being loaded (used to detect circular imports).
    pub loading_stack: Vec<String>,
    /// For each module, the program included, the module paths its alias
    /// names stand for: `"M"` → `"system.math"` for `use system.math as M`.
    /// An alias is in reach of the module whose `use` line wrote it alone.
    pub module_aliases: HashMap<String, HashMap<String, String>>,
    /// Directory of the source file being compiled, used to resolve `local.*` imports.
    pub source_dir: Option<PathBuf>,
    /// When set, errors are tagged with this (file_path, source_text) so that
    /// the formatter can display the correct source context for imported files.
    pub current_source_override: Option<(String, String)>,
    /// For each module path that has been loaded, the names its top-level
    /// declarations put in reach of a file that imports it. Read by the
    /// unused-import check, which cannot ask what a plain `use module` brought
    /// in without knowing what the module declares.
    pub module_declared_names: HashMap<String, HashSet<String>>,
    /// For each module path that has been loaded, the symbol of every name the
    /// module declares at its top level, as its own check registered it. A
    /// member read through a module alias (`M.f`) resolves here, so it reaches
    /// the module's `f` even where the program or another import owns the
    /// unqualified `f`.
    pub module_symbols: HashMap<String, HashMap<String, crate::type_checker::context::SymbolInfo>>,
    /// Names of classes/traits inserted by the cross-module pre-pass as
    /// partial placeholders so forward references resolve during recursive
    /// module loading. `check_class` / `check_trait` recognize members of
    /// this set as overwritable and remove the name on full registration.
    pub pre_registered_types: HashSet<String>,
    /// The file every function declared in an imported module was read from,
    /// keyed by the declaration's statement id. A span is an offset into the
    /// file that holds it, so a diagnostic raised on an imported body after
    /// checking is rendered against this file.
    pub declaration_sources: HashMap<usize, Arc<ModuleSource>>,
    /// Every imported module's file, in the order loading finished, which is
    /// the order of their [`SourceId`]s.
    pub imported_sources: Vec<Arc<ModuleSource>>,
    /// The statements each imported module contributed to the checker's
    /// imported statements, by index range, beside the module's file: a
    /// pass reading a module's bodies together reads them here.
    pub imported_bodies: Vec<(Arc<ModuleSource>, std::ops::Range<usize>)>,
    /// Every function the program's own file declares, its types' methods
    /// included, by statement id: the declarations whose spans index the
    /// program's file.
    pub program_declarations: HashSet<usize>,
    /// For each imported module, the identity each type it keeps private is
    /// registered under, by the name the module writes it as. A name written
    /// in that module resolves here before anywhere else.
    pub private_type_identities: HashMap<String, HashMap<String, String>>,
    /// The qualified identity each expression naming a type a module keeps
    /// private resolved to — the name its declaration writes, or a written
    /// type — keyed by the expression's id, for the stages that read the
    /// syntax again after checking. An expression naming any other type names
    /// it by its identity already.
    pub qualified_type_names: HashMap<usize, String>,
    /// The ids of the written types that name the optional generically, as
    /// `Option<T>`: each is spelled `T?` for the stages after checking, which
    /// read the optional under that one spelling.
    pub generic_optional_spellings: HashSet<usize>,
    /// Whether a qualified identity, a folded value argument or a generic
    /// optional was recorded since the resolution of the written type
    /// enclosing the current one began: the written type then needs a
    /// spelling of its own.
    pub spelling_recorded: bool,
    /// The value each value argument written in a type resolved to, folded or
    /// with its constants replaced, keyed by the argument's id, when that
    /// differs from what is written.
    pub folded_value_arguments: HashMap<usize, crate::ast::type_arguments::TypeArgument>,
    /// The spelling of each written type the stages after checking cannot
    /// read as written: one naming a type a module keeps private, with those
    /// names spelled as identities, one with a value argument that folds,
    /// spelled with its folded value, or one naming the optional as
    /// `Option<T>`, spelled `T?`. Keyed by the type expression's id.
    pub written_type_spellings: HashMap<usize, crate::ast::types::Type>,
    /// For each module, the program under [`PROGRAM_MODULE`] included, the
    /// identity of every type its declarations registered.
    pub declared_type_identities: HashMap<String, HashSet<String>>,
    /// For each module, the program included, the `use` lines it wrote, in
    /// the order they were checked.
    pub module_uses: HashMap<String, Vec<ModuleUse>>,
    /// The modules the prelude imports into every module.
    pub prelude_modules: Vec<String>,
}

/// One `use` line: the module it imports and, for a selective import
/// (`use m.{a, b}`), the names it selects.
#[derive(Debug, Clone)]
pub struct ModuleUse {
    pub path: String,
    pub selected: Option<HashSet<String>>,
}

impl Default for ModuleLoader {
    fn default() -> Self {
        Self::new()
    }
}

impl ModuleLoader {
    /// Creates a new module loader with default state.
    pub fn new() -> Self {
        Self {
            current_module: PROGRAM_MODULE.to_string(),
            loaded_modules: HashSet::new(),
            module_visibility: HashMap::new(),
            implicitly_preloaded_modules: HashSet::new(),
            user_shadowed_types: HashSet::new(),
            regex_prelude_loaded: false,
            loading_stack: Vec::new(),
            module_aliases: HashMap::new(),
            source_dir: None,
            current_source_override: None,
            module_declared_names: HashMap::new(),
            module_symbols: HashMap::new(),
            pre_registered_types: HashSet::new(),
            declaration_sources: HashMap::new(),
            imported_sources: Vec::new(),
            imported_bodies: Vec::new(),
            program_declarations: HashSet::new(),
            private_type_identities: HashMap::new(),
            qualified_type_names: HashMap::new(),
            generic_optional_spellings: HashSet::new(),
            spelling_recorded: false,
            folded_value_arguments: HashMap::new(),
            written_type_spellings: HashMap::new(),
            declared_type_identities: HashMap::new(),
            module_uses: HashMap::new(),
            prelude_modules: Vec::new(),
        }
    }

    /// The identity the type written as `name` in the module being checked
    /// resolves to: the module's own private type of that name when it keeps
    /// one, otherwise the name itself.
    pub fn type_identity<'a>(&'a self, name: &'a str) -> &'a str {
        self.private_identity(name).unwrap_or(name)
    }

    /// The identity of the type the module being checked keeps private
    /// under `name`, if it keeps one.
    pub fn private_identity(&self, name: &str) -> Option<&str> {
        self.private_type_identities
            .get(&self.current_module)?
            .get(name)
            .map(String::as_str)
    }

    /// Whether some module other than the one being checked keeps a type
    /// private under `name`, which this module therefore cannot see.
    pub fn is_kept_private_elsewhere(&self, name: &str) -> bool {
        self.private_type_identities
            .iter()
            .any(|(module, identities)| {
                *module != self.current_module && identities.contains_key(name)
            })
    }

    /// Whether the module at `module_path` keeps a type private under `name`.
    pub fn keeps_private(&self, module_path: &str, name: &str) -> bool {
        self.private_type_identities
            .get(module_path)
            .is_some_and(|identities| identities.contains_key(name))
    }

    /// Records the type `identity` as declared by the module being checked.
    pub fn record_declared_type(&mut self, identity: &str) {
        self.declared_type_identities
            .entry(self.current_module.clone())
            .or_default()
            .insert(identity.to_string());
    }

    /// Records `module_use` as a `use` line of the module being checked.
    pub fn record_use(&mut self, module_use: ModuleUse) {
        self.module_uses
            .entry(self.current_module.clone())
            .or_default()
            .push(module_use);
    }

    /// Records `alias` as naming the module at `path` in the module being
    /// checked.
    pub fn record_module_alias(&mut self, alias: &str, path: &str) {
        self.module_aliases
            .entry(self.current_module.clone())
            .or_default()
            .insert(alias.to_string(), path.to_string());
    }

    /// The module path `alias` names in the module being checked, when one
    /// of its own `use` lines wrote that alias.
    pub fn aliased_module(&self, alias: &str) -> Option<&str> {
        self.module_aliases
            .get(&self.current_module)?
            .get(alias)
            .map(String::as_str)
    }

    /// Whether some module's `use` line wrote `alias`.
    pub fn is_alias_in_any_module(&self, alias: &str) -> bool {
        self.module_aliases
            .values()
            .any(|aliases| aliases.contains_key(alias))
    }

    /// How many `use` lines the module being checked has recorded.
    pub fn recorded_use_count(&self) -> usize {
        self.module_uses
            .get(&self.current_module)
            .map_or(0, Vec::len)
    }

    /// Forgets every `use` line the module being checked recorded after its
    /// first `count`.
    pub fn forget_uses_after(&mut self, count: usize) {
        if let Some(uses) = self.module_uses.get_mut(&self.current_module) {
            uses.truncate(count);
        }
    }

    /// Whether the module being checked sees the type registered as
    /// `identity`: it declares the type, one of its own `use` lines brings
    /// it in, or the prelude does. A type declared anywhere else is out of
    /// its reach, however many other modules see it.
    pub fn current_module_sees(&self, identity: &str) -> bool {
        let current = self.current_module.as_str();
        self.declares(current, identity)
            || self
                .module_uses
                .get(current)
                .into_iter()
                .flatten()
                .any(|module_use| self.use_brings_in(module_use, identity))
            || self
                .prelude_modules
                .iter()
                .any(|path| self.whole_import_brings_in(path, identity))
    }

    /// Whether `module_use` brings the type `identity` into the module that
    /// wrote it: a selective import only the names it selects.
    fn use_brings_in(&self, module_use: &ModuleUse, identity: &str) -> bool {
        match &module_use.selected {
            Some(selected) => {
                selected.contains(identity) && self.declares(&module_use.path, identity)
            }
            None => self.whole_import_brings_in(&module_use.path, identity),
        }
    }

    /// Whether importing the whole module at `path` brings in the type
    /// `identity`: one the module declares, or, for a module the prelude
    /// preloaded, any type its first load made visible, which a later import
    /// replays.
    fn whole_import_brings_in(&self, path: &str, identity: &str) -> bool {
        self.declares(path, identity)
            || (self.implicitly_preloaded_modules.contains(path)
                && self
                    .module_visibility
                    .get(path)
                    .is_some_and(|names| names.iter().any(|name| name == identity)))
    }

    /// Whether the module `module` declares the type `identity`.
    fn declares(&self, module: &str, identity: &str) -> bool {
        self.declared_type_identities
            .get(module)
            .is_some_and(|identities| identities.contains(identity))
    }

    /// Names the module at `module_path` exposes that the program declared
    /// itself, sorted for a stable diagnostic order. Empty unless the module has
    /// been loaded, which is when its exposed names are known.
    pub fn shadowed_names_exposed_by(&self, module_path: &str) -> Vec<String> {
        let Some(names) = self.module_visibility.get(module_path) else {
            return Vec::new();
        };
        let mut conflicts: Vec<String> = names
            .iter()
            .filter(|name| self.user_shadowed_types.contains(*name))
            .cloned()
            .collect();
        conflicts.sort();
        conflicts
    }
}
