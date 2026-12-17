// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Which locals of a body may name a value some other local holds, worked out
//! for the borrow check on its own.
//!
//! A call changes what a borrow reads only through an argument that leads to
//! the borrow's owners. Starting from the owners, this takes in every local an
//! operation names beside one already taken in, until no operation adds one:
//! whatever is left out was never in one operation with anything that leads to
//! an owner. Parameters and captures come in together, since the caller may
//! hand over one value under several of them. The call being judged is left
//! out: what it ties together it was handed, and a callee handed nothing
//! naming an owner's value cannot make anything name it.

use std::cell::OnceCell;
use std::collections::HashSet;

use crate::ast::types::TypeKind;
use crate::mir::place::PlaceContext;
use crate::mir::place_type::PlaceTypes;
use crate::mir::visitor::Visitor;
use crate::mir::{BasicBlock, Body, Local, Place};

use super::borrow_reach::is_number_or_boolean;

/// The operations of one body by the locals each ties together, listed when
/// first asked about.
pub(super) struct OwnerPaths<'b> {
    body: &'b Body,
    /// Each operation's locals, with the block a terminator ends.
    ties: OnceCell<Vec<(Option<BasicBlock>, Vec<Local>)>>,
}

impl<'b> OwnerPaths<'b> {
    pub(super) fn of(body: &'b Body) -> Self {
        OwnerPaths {
            body,
            ties: OnceCell::new(),
        }
    }

    /// Every local that may name a value one of `owners` holds when the call
    /// ending `judged` is made, the owners among them.
    pub(super) fn locals_naming(&self, owners: &[Local], judged: BasicBlock) -> HashSet<Local> {
        let ties = self.ties.get_or_init(|| ties_in(self.body));
        let mut naming: HashSet<Local> = owners.iter().copied().collect();
        loop {
            let before = naming.len();
            for (_, tie) in ties.iter().filter(|(at, _)| *at != Some(judged)) {
                if tie.iter().any(|local| naming.contains(local)) {
                    naming.extend(tie.iter().copied());
                }
            }
            if naming.len() == before {
                return naming;
            }
        }
    }
}

/// Whether `place` holds nothing that could name another value: a number, a
/// boolean, a string or nothing at all. A place this check cannot type could.
pub(super) fn names_nothing(body: &Body, place: &Place) -> bool {
    PlaceTypes::of(body).declared(place).is_some_and(|ty| {
        is_number_or_boolean(&ty.kind) || matches!(ty.kind, TypeKind::String | TypeKind::Void)
    })
}

/// The locals each operation of `body` ties together, with the parameters
/// and captures as one more tie.
fn ties_in(body: &Body) -> Vec<(Option<BasicBlock>, Vec<Local>)> {
    let mut named = Named {
        body,
        ties: Vec::new(),
        current: Vec::new(),
    };
    named.current.extend((1..=body.arg_count).map(Local));
    (named.current).extend(body.captures.env_capture_locals.iter().copied());
    named.close(None);
    for (index, data) in body.basic_blocks.iter().enumerate() {
        for statement in &data.statements {
            named.visit_statement(BasicBlock(index), statement);
            named.close(None);
        }
        if let Some(terminator) = &data.terminator {
            named.visit_terminator(BasicBlock(index), terminator);
            named.close(Some(BasicBlock(index)));
        }
    }
    named.ties
}

/// Collects the locals one operation names after another.
struct Named<'b> {
    body: &'b Body,
    ties: Vec<(Option<BasicBlock>, Vec<Local>)>,
    current: Vec<Local>,
}

impl Named<'_> {
    /// Ends the operation being read, the terminator of block `ending` when
    /// given; one naming a single local ties nothing.
    fn close(&mut self, ending: Option<BasicBlock>) {
        let tie = std::mem::take(&mut self.current);
        if tie.len() > 1 {
            self.ties.push((ending, tie));
        }
    }
}

impl Visitor for Named<'_> {
    fn visit_place(&mut self, place: &Place, _context: PlaceContext, _location: BasicBlock) {
        if !names_nothing(self.body, place) {
            self.current.push(place.local);
        }
    }
}
