// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Which locals of a body may lead to one another's values.
//!
//! A call reaches only what it is handed: the program has no variable outside
//! its functions. So a value a local holds is out of a call's reach when no
//! argument leads to it — a second name read out of the same owner, an
//! instance holding it, a closure that captured it. Any such argument got
//! there through some statement or call naming both, directly or through
//! other locals; two locals no chain of operations connects share nothing.
//!
//! Only an operation that may run before the call can tie what the call is
//! handed: one in a block from which the call's block is reached, around a
//! loop included, or before the call in its own block. An operation that
//! runs only once the call has returned (`f(Conn(e.id))`, where the fresh
//! connection meets `f` after its constructor returns) ties nothing for it.
//! Among the operations that may run first, the answer ignores their order
//! and which way a value flows, so it never misses a name. The call being
//! judged is left out: it ties together only what it is handed, so before
//! it runs those are linked only by other operations, and a callee handed
//! nothing that leads to a value leaves nothing leading there, however often
//! it runs. A number, a boolean and a string lead nowhere and link nothing:
//! `f(box.count)` ties its result to no box. The parameters and captures of
//! a body are one group, since its caller may have read one out of another.

use crate::ast::types::TypeKind;
use crate::mir::analysis::loops::predecessors;
use crate::mir::place::PlaceContext;
use crate::mir::place_type::PlaceTypes;
use crate::mir::visitor::Visitor;
use crate::mir::{BasicBlock, Body, Local, Place};

/// The locals of a body in groups no operation connects.
pub(super) struct LinkedLocals {
    /// Each local's group, named by one of its members.
    groups: Vec<usize>,
}

impl LinkedLocals {
    /// The groups every operation of `body` that may run before the call
    /// ending block `judged` makes.
    pub(super) fn of(body: &Body, types: &PlaceTypes, judged: BasicBlock) -> Self {
        let mut links = Links {
            parents: (0..body.local_decls.len()).collect(),
        };
        let handed_in: Vec<Local> = (1..=body.arg_count)
            .map(Local)
            .chain(body.captures.env_capture_locals.iter().copied())
            .collect();
        links.join(&handed_in);
        let runs_first = blocks_reaching(body, judged);
        for (index, data) in body.basic_blocks.iter().enumerate() {
            if index != judged.0 && !runs_first[index] {
                continue;
            }
            for statement in &data.statements {
                links.join(&roots_leading_on(types, |roots| {
                    roots.visit_statement(BasicBlock(0), statement);
                }));
            }
            if let Some(terminator) = data.terminator.as_ref().filter(|_| index != judged.0) {
                links.join(&roots_leading_on(types, |roots| {
                    roots.visit_terminator(BasicBlock(0), terminator);
                }));
            }
        }
        LinkedLocals {
            groups: (0..links.parents.len())
                .map(|local| links.group_of(local))
                .collect(),
        }
    }

    /// Whether `place` may lead to a value one of `locals` holds.
    pub(super) fn leads_to_any(&self, place: &Place, locals: &[Local], types: &PlaceTypes) -> bool {
        leads_on(place, types)
            && (locals.iter()).any(|local| self.groups[local.0] == self.groups[place.local.0])
    }
}

/// Whether each block of `body` may run before block `judged` does: whether
/// `judged` is reached from it, itself included only on a loop.
fn blocks_reaching(body: &Body, judged: BasicBlock) -> Vec<bool> {
    let predecessors = predecessors(body);
    let mut reaches = vec![false; predecessors.len()];
    let mut pending = vec![judged.0];
    while let Some(block) = pending.pop() {
        for &predecessor in predecessors.get(block).into_iter().flatten() {
            if !reaches[predecessor] {
                reaches[predecessor] = true;
                pending.push(predecessor);
            }
        }
    }
    reaches
}

/// Groups of locals while they are being joined, each local pointing toward
/// the one naming its group.
struct Links {
    parents: Vec<usize>,
}

impl Links {
    fn group_of(&mut self, local: usize) -> usize {
        let mut current = local;
        while self.parents[current] != current {
            self.parents[current] = self.parents[self.parents[current]];
            current = self.parents[current];
        }
        current
    }

    /// Make one group of the groups `locals` are in.
    fn join(&mut self, locals: &[Local]) {
        for pair in locals.windows(2) {
            let (left, right) = (self.group_of(pair[0].0), self.group_of(pair[1].0));
            self.parents[left] = right;
        }
    }
}

/// The roots of the places an operation names that lead on to other values.
struct Roots<'t> {
    types: &'t PlaceTypes<'t>,
    found: Vec<Local>,
}

fn roots_leading_on(types: &PlaceTypes, visit: impl FnOnce(&mut Roots)) -> Vec<Local> {
    let mut roots = Roots {
        types,
        found: Vec::new(),
    };
    visit(&mut roots);
    roots.found
}

impl Visitor for Roots<'_> {
    fn visit_place(&mut self, place: &Place, _context: PlaceContext, _location: BasicBlock) {
        if leads_on(place, self.types) {
            self.found.push(place.local);
        }
    }
}

/// Whether the value at `place` may lead to another: anything but a number,
/// a boolean or a string. A place whose type cannot be read may.
fn leads_on(place: &Place, types: &PlaceTypes) -> bool {
    !types.declared(place).is_some_and(|ty| {
        matches!(
            ty.kind,
            TypeKind::Int
                | TypeKind::I8
                | TypeKind::I16
                | TypeKind::I32
                | TypeKind::I64
                | TypeKind::I128
                | TypeKind::U8
                | TypeKind::U16
                | TypeKind::U32
                | TypeKind::U64
                | TypeKind::U128
                | TypeKind::Float
                | TypeKind::F16
                | TypeKind::F32
                | TypeKind::F64
                | TypeKind::Boolean
                | TypeKind::String
                | TypeKind::Void
        )
    })
}
