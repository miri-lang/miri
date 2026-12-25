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
//! hand over one value under several of them. Only an operation that may run
//! before the call counts: one in a block the call's block is reached from,
//! around a loop included, or a statement of the call's own block; one that
//! runs only once the call has returned names nothing the call is handed.
//! The call being judged is left out: what it ties together it was handed,
//! and a callee handed nothing naming an owner's value cannot make anything
//! name it.

use std::cell::OnceCell;
use std::collections::HashSet;

use crate::ast::types::TypeKind;
use crate::mir::place::PlaceContext;
use crate::mir::place_type::PlaceTypes;
use crate::mir::visitor::Visitor;
use crate::mir::{BasicBlock, Body, Local, Place};

use super::borrow_reach::is_number_or_boolean;

/// Where an operation that ties locals together runs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Site {
    /// On entry to the body, before any block.
    Entry,
    /// A statement of a block.
    Statement(BasicBlock),
    /// The terminator ending a block.
    Terminator(BasicBlock),
}

/// The operations of one body by the locals each ties together, listed when
/// first asked about.
pub(super) struct OwnerPaths<'b> {
    body: &'b Body,
    /// Each operation's locals, with where it runs.
    ties: OnceCell<Vec<(Site, Vec<Local>)>>,
    /// The blocks with an edge into each block.
    predecessors: OnceCell<Vec<Vec<usize>>>,
}

impl<'b> OwnerPaths<'b> {
    pub(super) fn of(body: &'b Body) -> Self {
        OwnerPaths {
            body,
            ties: OnceCell::new(),
            predecessors: OnceCell::new(),
        }
    }

    /// Every local that may name a value one of `owners` holds when the call
    /// ending `judged` is made, the owners among them.
    pub(super) fn locals_naming(&self, owners: &[Local], judged: BasicBlock) -> HashSet<Local> {
        let ties = self.ties.get_or_init(|| ties_in(self.body));
        let earlier = self.blocks_before(judged);
        let runs_first = |site: &Site| match *site {
            Site::Entry => true,
            Site::Statement(block) => block == judged || earlier[block.0],
            Site::Terminator(block) => block != judged && earlier[block.0],
        };
        let mut naming: HashSet<Local> = owners.iter().copied().collect();
        loop {
            let before = naming.len();
            for (_, tie) in ties.iter().filter(|(site, _)| runs_first(site)) {
                if tie.iter().any(|local| naming.contains(local)) {
                    naming.extend(tie.iter().copied());
                }
            }
            if naming.len() == before {
                return naming;
            }
        }
    }

    /// Whether each block may run before block `judged` does: whether
    /// `judged` is reached from it, itself included only on a loop.
    fn blocks_before(&self, judged: BasicBlock) -> Vec<bool> {
        let predecessors = self.predecessors.get_or_init(|| predecessors_in(self.body));
        let mut earlier = vec![false; predecessors.len()];
        let mut pending = vec![judged.0];
        while let Some(block) = pending.pop() {
            for &predecessor in predecessors.get(block).into_iter().flatten() {
                if !earlier[predecessor] {
                    earlier[predecessor] = true;
                    pending.push(predecessor);
                }
            }
        }
        earlier
    }
}

/// The blocks of `body` with an edge into each block, by block index.
fn predecessors_in(body: &Body) -> Vec<Vec<usize>> {
    let mut predecessors = vec![Vec::new(); body.basic_blocks.len()];
    for (block, data) in body.basic_blocks.iter().enumerate() {
        let successors = (data.terminator.as_ref()).map_or_else(Vec::new, |t| t.successors());
        for successor in successors {
            if let Some(list) = predecessors.get_mut(successor.0) {
                list.push(block);
            }
        }
    }
    predecessors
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
fn ties_in(body: &Body) -> Vec<(Site, Vec<Local>)> {
    let mut named = Named {
        body,
        ties: Vec::new(),
        current: Vec::new(),
    };
    named.current.extend((1..=body.arg_count).map(Local));
    (named.current).extend(body.captures.env_capture_locals.iter().copied());
    named.close(Site::Entry);
    for (index, data) in body.basic_blocks.iter().enumerate() {
        let block = BasicBlock(index);
        for statement in &data.statements {
            named.visit_statement(block, statement);
            named.close(Site::Statement(block));
        }
        if let Some(terminator) = &data.terminator {
            named.visit_terminator(block, terminator);
            named.close(Site::Terminator(block));
        }
    }
    named.ties
}

/// Collects the locals one operation names after another.
struct Named<'b> {
    body: &'b Body,
    ties: Vec<(Site, Vec<Local>)>,
    current: Vec<Local>,
}

impl Named<'_> {
    /// Ends the operation being read, which runs at `site`; one naming a
    /// single local ties nothing.
    fn close(&mut self, site: Site) {
        let tie = std::mem::take(&mut self.current);
        if tie.len() > 1 {
            self.ties.push((site, tie));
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
