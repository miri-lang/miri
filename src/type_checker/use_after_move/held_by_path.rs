// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Resource variables that borrow on some paths and hold a value of their
//! own on others.
//!
//! `var y = l[0]` borrows the element: the list keeps its one holder. An
//! assignment in the block of the declaration that gives `y` a value of its
//! own binds the variable afresh, so the borrow and the value are two
//! bindings ([`super::ConsumedArguments::rebinds_variable`]). An assignment
//! in a nested block cannot be split that way: after the block the name
//! reaches either value. Such a variable is *held by path*: MIR lowering
//! keeps it a borrow on every path and gives the values it holds a slot of
//! their own, released where a store replaces them or where the variable's
//! scope ends, so each value keeps one holder.
//!
//! Each definition of a resource variable — its initializer and every
//! assignment to it — is recorded with whether it binds a borrow
//! ([`super::PlaceFacts::binds_a_borrow`]). When the body ends, a variable
//! with a borrowed definition, a definition of its own, and an assignment
//! no fresh binding splits off is held by path, and its assignments are
//! not split either: every one stores through the slot. An assignment
//! giving a value of its own to a variable that owns one on every path
//! needs no split: it replaces the value of the binding that owns it, the
//! fresh one where an earlier assignment bound the variable afresh.
//!
//! A conditional statement or a match over arms leaves a variable holding
//! a value of its own only when every arm that finishes does; one arm
//! borrowing leaves it borrowing ([`UseAfterMoveChecker::join_branch_exits`]).

use std::collections::{HashMap, HashSet};

use crate::error::syntax::Span;

use super::{Holding, UseAfterMoveChecker};

/// One definition of a resource variable the scope declares.
#[derive(Debug, Clone)]
pub(super) struct Definition {
    /// The span of the name its declaration declares.
    declaration: Span,
    /// The value it binds, by expression.
    value: usize,
    /// Whether the value is a borrow of a place.
    borrows: bool,
    /// The assignment that makes it, or `None` for the initializer.
    assignment: Option<usize>,
    /// Whether it is an assignment of a value of its own to the variable
    /// while it owns one on every path, a store over that value.
    replaces_own: bool,
}

/// The resource variables that borrow a value read out of a place on some
/// paths and hold one of their own on others, at least one assignment of
/// which no fresh binding splits off: MIR lowering keeps each a borrow on
/// every path, reading the values it holds out of a slot of its own.
#[derive(Debug, Default)]
pub(crate) struct HeldByPath {
    /// Their declarations, by the span of the name each declares.
    pub(super) declarations: HashSet<Span>,
    /// The values, by expression, their definitions bind as a borrow of a
    /// place rather than a value of their own.
    pub(super) borrowed_definitions: HashSet<usize>,
}

/// The variables of the body being analysed as their declarations and
/// definitions place them.
#[derive(Debug, Default)]
pub(super) struct PathHoldings {
    /// The span of the name each variable in force is declared by, which
    /// identifies the declaration to MIR lowering.
    pub(super) declarations: HashMap<String, Span>,
    /// Every definition of a resource variable the body declares.
    pub(super) definitions: Vec<Definition>,
    /// What the scope that ended last left each variable it found in force
    /// holding, before its end joined them back: one branch's own exit
    /// ([`UseAfterMoveChecker::branch_exit`]).
    pub(super) scope_exit: HashMap<String, Holding>,
}

/// What each branch of a conditional or each arm of a match left the
/// variables in, with whether control reaches its end.
pub(super) type BranchExit = (HashMap<String, Holding>, bool);

impl UseAfterMoveChecker<'_> {
    /// Records `value`, bound to the variable `name` by the assignment
    /// `assignment` or by its declaration, when the variable is a resource
    /// the scope declares. Called before the variable is bound to `value`,
    /// so its holding is the one the definition replaces.
    pub(super) fn record_definition(
        &mut self,
        name: &str,
        value: &crate::ast::expression::Expression,
        (borrows, assignment): (bool, Option<usize>),
    ) {
        let Some(&declaration) = self.holdings.declarations.get(name) else {
            return;
        };
        if declaration == Span::default() || !self.is_resource_expr(value) {
            return;
        }
        let owns = self.declared_locals.get(name) == Some(&Holding::Owns);
        self.holdings.definitions.push(Definition {
            declaration,
            value: value.id,
            borrows,
            assignment,
            replaces_own: assignment.is_some() && owns && !borrows,
        });
    }

    /// Decides, once a body is analysed, which of the variables whose
    /// `definitions` it recorded are held by path, and records them and
    /// their borrowed definitions for lowering. Their assignments bind no
    /// fresh variable.
    pub(super) fn settle_held_by_path(&mut self, definitions: Vec<Definition>) {
        let mut by_declaration: HashMap<Span, Vec<Definition>> = HashMap::new();
        for definition in definitions {
            (by_declaration.entry(definition.declaration).or_default()).push(definition);
        }
        let arguments = &mut self.consumed_arguments;
        for (declaration, definitions) in by_declaration {
            let borrows = definitions.iter().any(|d| d.borrows);
            let owns = definitions.iter().any(|d| !d.borrows);
            let unsplit = (definitions.iter())
                .filter(|d| !d.replaces_own)
                .filter_map(|d| d.assignment)
                .any(|assignment| !arguments.rebound_variables.contains(&assignment));
            if !(borrows && owns && unsplit) {
                continue;
            }
            (arguments.held_by_path.declarations).insert(declaration);
            for definition in definitions {
                if let Some(assignment) = definition.assignment {
                    arguments.rebound_variables.remove(&assignment);
                }
                if definition.borrows {
                    (arguments.held_by_path.borrowed_definitions).insert(definition.value);
                }
            }
        }
    }

    /// What the branch just checked left each variable of `before` in: the
    /// holdings its own scope ended with when it is a block, and the ones
    /// in force otherwise.
    pub(super) fn branch_exit(&mut self, is_block: bool, finishes: bool) -> BranchExit {
        let holdings = if is_block {
            std::mem::take(&mut self.holdings.scope_exit)
        } else {
            self.declared_locals.clone()
        };
        (holdings, finishes)
    }

    /// Joins what each branch left the variables of `before` in, the
    /// branches covering every path: a variable holds a value of its own
    /// after them when every branch that finishes leaves it holding one,
    /// and borrows when any does. One no branch changed holds what it held.
    pub(super) fn join_branch_exits(
        &mut self,
        before: HashMap<String, Holding>,
        exits: &[BranchExit],
    ) {
        let finishing: Vec<&HashMap<String, Holding>> = (exits.iter())
            .filter(|(_, finishes)| *finishes)
            .map(|(holdings, _)| holdings)
            .collect();
        self.declared_locals = (before.into_iter())
            .map(|(name, held)| {
                let after = |holdings: &&HashMap<String, Holding>| {
                    holdings.get(&name).copied().unwrap_or(held)
                };
                let joined = if finishing.iter().any(|h| after(h) == Holding::Borrows) {
                    Holding::Borrows
                } else if !finishing.is_empty()
                    && finishing.iter().all(|h| after(h) == Holding::Owns)
                {
                    Holding::Owns
                } else {
                    held
                };
                (name, joined)
            })
            .collect();
    }
}
