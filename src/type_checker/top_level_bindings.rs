// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The bindings a file declares at its top level, each given its type and
//! value after the ones it reads.
//!
//! A file's top-level declarations have no order: a function may read a
//! `const` written below it, and a `const` may be computed from one written
//! below it. So the declaration pass only declares each binding, with no type
//! or value, where its statement is written, which is what the shadowing rules
//! and a `use` beside it need. Once every declaration of the file is known,
//! [`TypeChecker::settle_top_level_bindings`] registers each binding once,
//! after every binding its initializer and its written type name, so no
//! binding is ever computed from one that has no value yet, whatever order the
//! file writes them in. A type alias takes part: `type Row = [int; WIDTH]`
//! reads a constant, and a constant's written type may be that alias.
//!
//! A binding computed from itself, alone or through others, has no value in
//! any order. The cycle is refused once, naming it, and its bindings keep the
//! error type, so what reads one of them is not refused again for it.

use std::collections::{HashMap, HashSet};

use crate::ast::captures::collect_free_identifiers_expr;
use crate::ast::statement::{
    Statement, StatementKind, VariableDeclaration, VariableDeclarationType,
};
use crate::ast::types::{Type, TypeKind};
use crate::ast::{Expression, ExpressionKind, MemberVisibility};
use crate::diagnostics::DiagnosticCode;
use crate::error::diagnostic::RelatedNote;
use crate::error::syntax::Span;
use crate::type_checker::context::{Context, SymbolInfo};
use crate::type_checker::hygiene::names::References;
use crate::type_checker::TypeChecker;

/// The names each file checked so far binds at its top level, by module.
///
/// The body pass reaches each declaration again, and asks this whether it is
/// one the declaration pass already judged for shadowing.
#[derive(Debug, Default)]
pub(crate) struct TopLevelBindings {
    modules: HashMap<String, HashMap<String, Standing>>,
}

/// What is known of a top-level binding's value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Standing {
    Declared,
    /// Its value is computed from itself, which was refused.
    DependsOnItself,
}

impl TopLevelBindings {
    /// Notes that `module` declares `name`, and answers whether this is its
    /// first declaration.
    fn declare(&mut self, module: &str, name: &str) -> bool {
        let names = self.modules.entry(module.to_string()).or_default();
        let is_first = !names.contains_key(name);
        names.entry(name.to_string()).or_insert(Standing::Declared);
        is_first
    }

    /// What is known of `module`'s top-level `name`, when it declares one.
    fn standing(&self, module: &str, name: &str) -> Option<Standing> {
        self.modules.get(module)?.get(name).copied()
    }

    fn mark_dependent_on_itself(&mut self, module: &str, name: &str) {
        let names = self.modules.entry(module.to_string()).or_default();
        names.insert(name.to_string(), Standing::DependsOnItself);
    }
}

/// One declaration of a file's top level that may read, or be read by, a
/// constant.
#[derive(Clone, Copy)]
enum Declaration<'a> {
    Binding(TopLevelBinding<'a>),
    /// A `type` alias, as its [`ExpressionKind::TypeDeclaration`].
    Alias {
        name: &'a str,
        declared: &'a Expression,
    },
}

#[derive(Clone, Copy)]
struct TopLevelBinding<'a> {
    declaration: &'a VariableDeclaration,
    visibility: &'a MemberVisibility,
    /// The statement declaring it.
    statement: Span,
}

impl<'a> Declaration<'a> {
    fn name(&self) -> &'a str {
        match self {
            Self::Binding(binding) => &binding.declaration.name,
            Self::Alias { name, .. } => name,
        }
    }

    fn binding(&self) -> Option<&TopLevelBinding<'a>> {
        match self {
            Self::Binding(binding) => Some(binding),
            Self::Alias { .. } => None,
        }
    }

    /// The names the declaration reads: a binding in its initializer, and
    /// the types and constants its written type is spelled with.
    fn reads(&self) -> Reads {
        let (initializer, written) = match self {
            Self::Binding(binding) => (
                binding.declaration.initializer.as_deref(),
                binding.declaration.typ.as_deref(),
            ),
            Self::Alias { declared, .. } => (None, Some(*declared)),
        };
        let mut reads = Reads {
            bindings: initializer
                .map(collect_free_identifiers_expr)
                .unwrap_or_default(),
            types: HashSet::new(),
        };
        if let Some(written) = written {
            let names = References::of_expression(written);
            (reads.bindings).extend(names.value_arguments().map(str::to_string));
            reads.types.extend(names.names().map(str::to_string));
        }
        reads
    }
}

/// The names a declaration reads. A type and a constant may share a name, so
/// each is looked for among the declarations of its own kind.
struct Reads {
    bindings: HashSet<String>,
    types: HashSet<String>,
}

/// The bindings and aliases `statements` declare, in source order. A name
/// bound twice is refused where it is bound again, and stands for its first
/// declaration.
fn declarations<'a>(statements: impl Iterator<Item = &'a Statement>) -> Vec<Declaration<'a>> {
    let mut bound = HashSet::new();
    let mut found = Vec::new();
    for statement in statements {
        if let StatementKind::Variable(declared, visibility) = &statement.node {
            found.extend(
                (declared.iter())
                    .filter(|declaration| bound.insert(declaration.name.as_str()))
                    .map(|declaration| {
                        Declaration::Binding(TopLevelBinding {
                            declaration,
                            visibility,
                            statement: statement.span,
                        })
                    }),
            );
        } else if let StatementKind::Type(declared, _) = &statement.node {
            found.extend(declared.iter().filter_map(alias));
        }
    }
    found
}

/// The declaration `declared`, one of a `type` statement's, makes.
fn alias(declared: &Expression) -> Option<Declaration<'_>> {
    let ExpressionKind::TypeDeclaration(name, ..) = &declared.node else {
        return None;
    };
    let ExpressionKind::Identifier(name, _) = &name.node else {
        return None;
    };
    Some(Declaration::Alias { name, declared })
}

/// For each of `declarations`, the positions of the ones it reads, in order.
fn read_positions(declarations: &[Declaration<'_>]) -> Vec<Vec<usize>> {
    let mut bindings = HashMap::new();
    let mut aliases = HashMap::new();
    for (position, declaration) in declarations.iter().enumerate() {
        let positions = match declaration {
            Declaration::Binding(_) => &mut bindings,
            Declaration::Alias { .. } => &mut aliases,
        };
        positions.entry(declaration.name()).or_insert(position);
    }
    let found = |names: &HashSet<String>, positions: &HashMap<&str, usize>| -> Vec<usize> {
        (names.iter())
            .filter_map(|name| positions.get(name.as_str()).copied())
            .collect()
    };
    (declarations.iter())
        .map(|declaration| {
            let reads = declaration.reads();
            let mut read = found(&reads.bindings, &bindings);
            read.extend(found(&reads.types, &aliases));
            read.sort_unstable();
            read
        })
        .collect()
}

/// An order in which each node comes after the ones it reads, and the cycles
/// that leave none.
#[derive(Debug, Default, PartialEq, Eq)]
struct ReadOrder {
    order: Vec<usize>,
    /// Each cycle as the nodes on it, each reading the next and the last
    /// reading the first.
    cycles: Vec<Vec<usize>>,
}

/// How far a walk of the reads has come with a node.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Visit {
    Unseen,
    /// Its reads are being walked: a read of it from there closes a cycle.
    Open,
    Done,
}

/// The [`ReadOrder`] of the graph whose node `n` reads `reads[n]`: a
/// depth-first walk, so its cost is the number of reads. It keeps its own
/// stack, so the length of a chain of reads is not bounded by the compiler's.
fn read_order(reads: &[Vec<usize>]) -> ReadOrder {
    let mut found = ReadOrder::default();
    let mut visits = vec![Visit::Unseen; reads.len()];
    for start in 0..reads.len() {
        if visits[start] != Visit::Unseen {
            continue;
        }
        visits[start] = Visit::Open;
        let mut path = vec![(start, reads[start].iter())];
        while let Some((node, rest)) = path.last_mut() {
            let node = *node;
            let Some(&read) = rest.next() else {
                visits[node] = Visit::Done;
                found.order.push(node);
                path.pop();
                continue;
            };
            match visits[read] {
                Visit::Unseen => {
                    visits[read] = Visit::Open;
                    path.push((read, reads[read].iter()));
                }
                Visit::Open => found.cycles.push(
                    (path.iter().map(|(open, _)| *open))
                        .skip_while(|open| *open != read)
                        .collect(),
                ),
                Visit::Done => {}
            }
        }
    }
    found
}

impl TypeChecker {
    /// Whether the module being checked binds `name` at its top level.
    pub(crate) fn is_top_level_binding(&self, name: &str) -> bool {
        let module = &self.modules.current_module;
        self.top_level_bindings.standing(module, name).is_some()
    }

    /// Whether the value the module being checked gives its top-level `name`
    /// is computed from itself.
    pub(crate) fn is_computed_from_itself(&self, name: &str) -> bool {
        let standing = (self.top_level_bindings).standing(&self.modules.current_module, name);
        standing == Some(Standing::DependsOnItself)
    }

    /// Declares each binding of a top-level statement, with no type or value
    /// yet, so the names the file takes are known where they are written.
    ///
    /// The shadowing rules are judged here, in source order, against any
    /// binding declared before: the prelude's, an import's or an earlier one
    /// of the file. A name bound again keeps its first declaration. The body
    /// pass checks each initializer, and reports what is wrong with it.
    pub(crate) fn declare_top_level_bindings(
        &mut self,
        declarations: &[VariableDeclaration],
        visibility: &MemberVisibility,
        context: &mut Context,
        span: Span,
    ) {
        for declaration in declarations {
            let is_mutable = matches!(
                declaration.declaration_type,
                VariableDeclarationType::Mutable | VariableDeclarationType::Unmarked
            );
            let is_constant = declaration.declaration_type == VariableDeclarationType::Constant;
            let module = self.modules.current_module.clone();
            let is_first = (self.top_level_bindings).declare(&module, &declaration.name);
            self.check_declared_name(declaration, (is_mutable, is_constant), context, span);
            if !is_first {
                continue;
            }
            let mut info = SymbolInfo::new(
                Type::new(TypeKind::Error, declaration.name_span),
                is_mutable,
                is_constant,
                visibility.clone(),
                module,
                None,
            );
            info.residency = declaration.residency;
            info.module_scope = true;
            self.type_table
                .global_scope
                .insert(declaration.name.clone(), info.clone());
            context.define(declaration.name.clone(), info);
        }
    }

    /// Gives each binding and alias `statements` declare its type and value,
    /// after the ones it reads.
    ///
    /// Reports nothing but a cycle: the body pass checks each declaration
    /// again, every name it reads known by then. A module settles its
    /// bindings twice, before its imports run, for a module importing it
    /// back, and after them, when the names they bring are known.
    pub(crate) fn settle_top_level_bindings<'a>(
        &mut self,
        statements: impl Iterator<Item = &'a Statement>,
        context: &mut Context,
    ) {
        let declarations = declarations(statements);
        let found = read_order(&read_positions(&declarations));
        for cycle in found.cycles {
            let cycle: Vec<&Declaration<'_>> = cycle.iter().map(|at| &declarations[*at]).collect();
            self.refuse_value_cycle(&cycle);
        }
        for position in found.order {
            match &declarations[position] {
                Declaration::Binding(binding) => self.settle_binding(binding, context),
                Declaration::Alias { declared, .. } => {
                    self.collect_type_aliases(std::slice::from_ref(declared), context);
                }
            }
        }
    }

    /// Registers `binding`, unless a function declared below it took its
    /// name, which then means the function for the bodies above either.
    ///
    /// TODO: a `const` and a function of one name are refused when the
    /// function is written first and accepted when the `const` is; refusing
    /// both orders belongs to the shadowing rules, where the function is
    /// declared.
    fn settle_binding(&mut self, binding: &TopLevelBinding<'_>, context: &mut Context) {
        let name = &binding.declaration.name;
        if !(context.resolve_info(name)).is_some_and(|info| info.module_scope) {
            return;
        }
        let outer = std::mem::replace(&mut self.suppress_diagnostics, true);
        self.register_variable_decl(
            binding.declaration,
            binding.visibility,
            context,
            binding.statement,
            None,
        );
        self.suppress_diagnostics = outer;
    }

    /// Refuses the bindings on `cycle`, each computed from the next and the
    /// last from the first, at the one written first. A cycle meeting one
    /// already refused is left to that refusal: one edit may break both.
    /// Aliases naming only one another are refused where they are checked.
    fn refuse_value_cycle(&mut self, cycle: &[&Declaration<'_>]) {
        let Some(first) = (cycle.iter().enumerate())
            .filter_map(|(at, declaration)| Some((at, declaration.binding()?.statement.start)))
            .min_by_key(|(_, start)| *start)
            .map(|(at, _)| at)
        else {
            return;
        };
        let (before, from_first) = cycle.split_at(first);
        let cycle: Vec<&Declaration<'_>> = from_first.iter().chain(before).copied().collect();

        let bindings = || cycle.iter().filter_map(|declaration| declaration.binding());
        let is_refused = bindings().any(|one| self.is_computed_from_itself(&one.declaration.name));
        let module = self.modules.current_module.clone();
        for binding in bindings() {
            (self.top_level_bindings).mark_dependent_on_itself(&module, &binding.declaration.name);
        }
        let Some(declared) = cycle[0].binding().filter(|_| !is_refused) else {
            return;
        };

        let name = cycle[0].name();
        let chain: Vec<&str> = (cycle.iter().map(|declaration| declaration.name()))
            .chain([name])
            .collect();
        let related = (bindings().skip(1))
            .map(|one| {
                RelatedNote::at(
                    format!("'{}' is declared here", one.declaration.name),
                    one.statement,
                )
            })
            .collect();
        self.report_error_with_related(
            DiagnosticCode::TypConstantWithoutValue,
            format!(
                "the value of '{name}' is computed from itself, so it has none: {}",
                chain.join(" -> ")
            ),
            declared.statement,
            Some(format!(
                "give '{name}' a value that does not read '{name}', directly or through \
                 another constant"
            )),
            related,
            None,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{read_order, ReadOrder};

    #[test]
    fn each_node_follows_the_ones_it_reads() {
        // 0 reads 2, 2 reads 1 and 3.
        let found = read_order(&[vec![2], vec![], vec![1, 3], vec![]]);
        assert_eq!(
            found,
            ReadOrder {
                order: vec![1, 3, 2, 0],
                cycles: vec![],
            }
        );
    }

    #[test]
    fn a_cycle_is_named_by_the_nodes_on_it_alone() {
        // 0 reads the cycle 1 -> 2 -> 3 -> 1 and is not on it.
        let found = read_order(&[vec![1], vec![2], vec![3], vec![1]]);
        assert_eq!(found.cycles, [vec![1, 2, 3]]);
        assert_eq!(found.order, [3, 2, 1, 0]);
    }

    #[test]
    fn a_node_reading_itself_is_a_cycle_of_one() {
        assert_eq!(read_order(&[vec![0]]).cycles, [vec![0]]);
    }

    /// Generated source may chain constants without bound.
    #[test]
    fn a_long_chain_is_walked_without_recursion() {
        let length = 200_000;
        let reads: Vec<Vec<usize>> = (1..=length)
            .map(|next| {
                if next < length {
                    vec![next]
                } else {
                    Vec::new()
                }
            })
            .collect();
        let found = read_order(&reads);
        assert!(found.cycles.is_empty());
        assert_eq!(found.order.first(), Some(&(length - 1)));
        assert_eq!(found.order.len(), length);
    }
}
