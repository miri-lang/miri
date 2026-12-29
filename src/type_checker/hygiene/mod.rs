// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! What an edit leaves behind.
//!
//! These checks look for code that is not wrong: a binding nothing reads, a
//! parameter no body uses, an import nothing needs, a private declaration
//! nothing calls, a statement written after the one that leaves. Each names
//! something the program would mean exactly the same without, which is why
//! every one of them is a warning and none of them stops a build.
//!
//! They run over the file being compiled and nothing else. An imported module
//! is somebody else's file: its private helpers are called from inside it, and
//! reporting on it would report a program the author did not write.
//!
//! Every check errs the same way. Where a name could be read either as a use or
//! as something else, it counts as a use — a warning that is never raised costs
//! a reader nothing, and a warning about a name the program really uses costs
//! them the trust they had in the rest.

mod bindings;
mod declarations;
mod imports;
pub(crate) mod names;
mod reachability;
mod walk;

use crate::ast::Program;
use crate::type_checker::hygiene::walk::Contents;
use crate::type_checker::TypeChecker;

pub(crate) use walk::exported_names as exported_names_of;

impl TypeChecker {
    /// Reports the residue in `program`: what it declares and never uses, and
    /// what it writes where nothing runs.
    ///
    /// Runs only when nothing else has been reported. A file that does not
    /// type-check has a tree the checks would read as a program, and the
    /// unused halves of a half-finished edit are not news to someone already
    /// holding an error about it.
    pub(crate) fn check_hygiene(&mut self, program: &Program) {
        if !self.diagnostics.is_empty() {
            return;
        }
        let contents = walk::contents(&program.body);
        // Two of the checks ask the same question of the same statements —
        // which names does this file read anywhere — so they are answered once.
        let compared = self.compared_constant_names(&contents);
        let mut file_references = names::References::of_statements(&program.body);
        file_references.add_compared_constants(compared.iter().map(String::as_str));
        let mut import_references = self.references_reached_through_signatures(&file_references);
        if let Some(optional) = self.optional_enum() {
            file_references.name_the_optional(&optional.name);
            import_references.name_the_optional(&optional.name);
        }
        self.report_unused_locals(&contents, &compared);
        self.report_unused_parameters(&contents);
        self.report_unused_imports(program, &import_references);
        self.report_unused_private_declarations(&contents, &file_references);
        self.report_unreachable_statements(&contents);
        self.report_unreachable_arms(&contents);
    }

    /// The constants the arms of every `match` in `contents` compare with.
    fn compared_constant_names(&self, contents: &Contents<'_>) -> Vec<String> {
        (contents.matches.iter())
            .flat_map(|(id, _)| self.compared_constants.names_in(*id))
            .cloned()
            .collect()
    }

    /// `file_references`, plus every type the declarations it names mention.
    ///
    /// An import is used when the file cannot compile without it, and a file
    /// that calls `rows()` and reads a field off an element needs the element's
    /// type in scope while never writing it down. The names a declaration
    /// mentions are read on behalf of whoever refers to that declaration, so
    /// they count as read here too.
    ///
    /// A name is looked up everywhere it could name a callee, and every match
    /// counts. Which method a `.rows()` resolves to is a question the hygiene
    /// pass has no receiver type to answer, and answering it wrong in the
    /// direction of silence costs a warning nobody sees, while answering it
    /// wrong the other way tells a reader to delete something their program
    /// needs.
    fn references_reached_through_signatures(
        &self,
        file_references: &names::References,
    ) -> names::References {
        let mut reached = file_references.clone();
        for name in file_references.names() {
            if let Some(symbol) = self.type_table.global_scope.get(name) {
                reached.add_declared_type(&symbol.ty);
            }
        }
        for definition in self.type_table.global_type_definitions.values() {
            let Some(methods) = definition.methods() else {
                continue;
            };
            for (name, method) in methods {
                if !file_references.contains(name) {
                    continue;
                }
                reached.add_declared_type(&method.return_type);
                for (_, parameter) in &method.params {
                    reached.add_declared_type(parameter);
                }
            }
        }
        reached
    }
}

/// True when a name says outright that it is not meant to be read.
///
/// A leading underscore is the spelling that turns off every report about a
/// binding: it is what to write when a signature is fixed from outside and this
/// body has no use for the value.
pub(crate) fn is_deliberately_unread(name: &str) -> bool {
    name.starts_with('_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_a_leading_underscore_says_the_name_is_not_read() {
        assert!(is_deliberately_unread("_"));
        assert!(is_deliberately_unread("_unused"));
    }

    #[test]
    fn test_an_ordinary_name_says_nothing_of_the_kind() {
        assert!(!is_deliberately_unread("unused"));
        assert!(!is_deliberately_unread("value_"));
    }
}
