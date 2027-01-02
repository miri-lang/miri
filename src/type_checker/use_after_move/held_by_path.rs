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
//! A loop is judged the same way over its passes ([`super::loop_holdings`]).
//! A site consuming the variable takes the slot, so it is one only where the
//! variable holds a value of its own on every path; where some path leaves it
//! borrowing, a keeper is refused, naming the place it borrows from there.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::error::syntax::Span;
use crate::type_checker::place_reads::{BorrowedPlace, PlaceBindings};

use super::{HeldWhenShadowed, UseAfterMoveChecker};

/// What a variable of the scope's own holds.
#[derive(Debug, Clone)]
pub(super) enum Holding {
    /// A value of its own, which the variable releases.
    Owns,
    /// A value read out of a place, which the place releases: the place a
    /// keeper is refused it by, or `None` for one offering no way to take the
    /// value out.
    Borrows(Option<Rc<BorrowedPlace>>),
}

impl Holding {
    /// The [`Self::strength`] no join raises.
    pub(super) const STRONGEST: u8 = 3;

    pub(super) fn is_borrow(&self) -> bool {
        matches!(self, Holding::Borrows(_))
    }

    /// How much of what a variable may hold a join with this keeps: a value
    /// of its own yields to any borrow, a borrow no keeper is refused to one
    /// refused at some classes running the body, and that to one refused at
    /// every class.
    pub(super) fn strength(&self) -> u8 {
        match self {
            Holding::Owns => 0,
            Holding::Borrows(None) => 1,
            Holding::Borrows(Some(place)) if place.per_copy().is_some() => 2,
            Holding::Borrows(Some(_)) => Self::STRONGEST,
        }
    }

    /// What a variable holds where a path leaving it with this meets one
    /// leaving it with `other`: the borrow, when either is one.
    pub(super) fn or(self, other: &Holding) -> Holding {
        if other.strength() > self.strength() {
            other.clone()
        } else {
            self
        }
    }

    /// Records in `places` that `name` is bound to what this holds.
    pub(super) fn bind(&self, name: &str, places: &mut PlaceBindings) {
        match self {
            Holding::Owns => places.forget(name),
            Holding::Borrows(None) => places.bind_held(name),
            Holding::Borrows(Some(place)) => places.bind_borrowed(name, place.as_ref().clone()),
        }
    }

    /// Whether `places` records `name` bound to what this holds.
    fn is_bound(&self, name: &str, places: &PlaceBindings) -> bool {
        match self {
            Holding::Owns => !places.borrows(name),
            Holding::Borrows(place) => {
                places.borrows(name) && places.place_of(name) == place.as_deref()
            }
        }
    }
}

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
    /// What each variable held where a name last shadowed it, by name and by
    /// the span it is declared by ([`UseAfterMoveChecker::jump_state`]).
    pub(super) shadowed: HashMap<String, HashMap<Span, Holding>>,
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
        let owns = matches!(self.declared_locals.get(name), Some(Holding::Owns));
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
        let joined = (before.into_iter())
            .map(|(name, held)| {
                let after = finishing
                    .iter()
                    .map(|holdings| holdings.get(&name).unwrap_or(&held).clone())
                    .reduce(|joined, holding| joined.or(&holding));
                (name, after.unwrap_or(held))
            })
            .collect();
        self.hold(joined);
    }

    /// Restores the variables `before` records once a scope that may not run
    /// on every path ends: each holds what it held before the scope, unless
    /// the scope gave it a borrowed value, which it may then hold on some
    /// path — read where the scope bound a name shadowing it, if it did
    /// (`held_when_shadowed`). Called with the places the scope bound already
    /// left.
    pub(super) fn join_declared_locals(
        &mut self,
        before: HashMap<String, Holding>,
        held_when_shadowed: &HeldWhenShadowed,
    ) {
        let after = std::mem::take(&mut self.declared_locals);
        let mut exit = HashMap::new();
        let joined = (before.into_iter())
            .map(|(name, held)| {
                let inner = match held_when_shadowed.get(&name) {
                    Some(at_shadow) => at_shadow.as_ref(),
                    None => after.get(&name),
                };
                let Some(inner) = inner else {
                    return (name, held);
                };
                exit.insert(name.clone(), inner.clone());
                (name, held.or(inner))
            })
            .collect();
        self.hold(joined);
        self.holdings.scope_exit = exit;
    }

    /// Whether the variable `name` of the scope's own borrows its value, on
    /// every path or on some.
    pub(super) fn borrows(&self, name: &str) -> bool {
        (self.declared_locals.get(name)).is_some_and(Holding::is_borrow)
    }

    /// Makes the variables of the scope's own hold `holdings`, each bound to
    /// the place it may borrow from: what a variable holds and the place it is
    /// read out of are one fact, so a scope or a path that ends leaves both.
    pub(super) fn hold(&mut self, holdings: HashMap<String, Holding>) {
        self.declared_locals = holdings;
        for (name, holding) in &self.declared_locals {
            if !holding.is_bound(name, &self.places) {
                holding.bind(name, &mut self.places);
            }
        }
    }

    /// Makes each variable `holdings` names hold what it records.
    pub(super) fn hold_also(&mut self, holdings: &HashMap<String, Holding>) {
        let mut held = std::mem::take(&mut self.declared_locals);
        held.extend((holdings.iter()).map(|(name, holding)| (name.clone(), holding.clone())));
        self.hold(held);
    }

    /// Records what the variable `name` holds where a name about to be bound
    /// shadows it.
    pub(super) fn shadow_holding(&mut self, name: &str) {
        let Some(&declaration) = self.holdings.declarations.get(name) else {
            return;
        };
        if let Some(holding) = self.declared_locals.get(name) {
            (self.holdings.shadowed.entry(name.to_string()).or_default())
                .insert(declaration, holding.clone());
        }
    }
}
