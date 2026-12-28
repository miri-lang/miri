// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A tuple a `forall` kernel reads.
//!
//! A device has no tuple, so a kernel reads a tuple through its elements. A
//! body specialized for its gpu-resident arguments hands its `forall` such a
//! tuple when one of its host arguments is one: the type checker checked the
//! body as a host loop, where a tuple is an ordinary value.
//!
//! On the launching side each element is read into a local of its own
//! ([`hold_tuple_elements`]), and that local is the capture the launch passes:
//! a scalar element travels in a uniform lane, and a buffer element is a host
//! buffer the launch uploads a copy of, as it uploads any host buffer. The
//! locals end right after the launch.
//!
//! Inside the kernel the tuple's name is bound to a local that stands in for
//! it while the body lowers ([`bind_tuple_names`]). Every place that reads an
//! element through the stand-in is then redirected to that element's kernel
//! parameter, and the stand-in, read by nothing, is removed from the kernel
//! ([`resolve_tuple_elements`]). A binding the kernel copies the tuple into,
//! `let t = b`, is the same elements, so its reads are redirected too. A
//! tuple read whole any other way, as a call's argument, is built from its
//! elements and kept, and the check of the values device code holds refuses
//! it where it is read, with its repair: there is no device value to hand it.

use std::collections::{BTreeMap, HashMap};

use crate::ast::type_arguments::argument_type_marked;
use crate::ast::types::{Type, TypeKind};
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::place::PlaceContext;
use crate::mir::visitor::{MutVisitor, Visitor};
use crate::mir::{
    AggregateKind, BasicBlock, Body, FlagOf, Local, LocalDecl, Operand, Place, PlaceElem, Rvalue,
    Statement as MirStatement, StatementKind as MirStatementKind,
};

use super::context::{LoweringContext, NameBinding};

/// A tuple a kernel captures: the name the kernel reads it by, its type, and
/// the capture name each element reaches the kernel by, in element order. An
/// element that is itself a tuple is a tuple capture of its own under that
/// name.
#[derive(Debug, Clone)]
pub(super) struct TupleCapture {
    pub(super) name: String,
    pub(super) ty: Type,
    pub(super) elements: Vec<String>,
}

/// One element of a captured tuple, held for the launch: its capture name,
/// the launching body's local holding it, and its type.
pub(super) struct HeldElement {
    pub(super) name: String,
    pub(super) local: Local,
    pub(super) ty: Type,
}

/// The name element `index` of the captured tuple `tuple` reaches the kernel
/// by. A source identifier never holds a `.`, so it names no other binding.
fn element_capture_name(tuple: &str, index: usize) -> String {
    format!("{tuple}.{index}")
}

/// Reads each element of the tuple `name`, held in `local` of type `ty`, into
/// a local of its own in the launching body, and returns the tuple's record
/// with the held elements. `None` when `ty` is not a tuple.
pub(super) fn hold_tuple_elements(
    ctx: &mut LoweringContext,
    name: &str,
    (local, ty): (Local, &Type),
    span: Span,
) -> Option<(TupleCapture, Vec<HeldElement>)> {
    let TypeKind::Tuple(arguments) = &ty.kind else {
        return None;
    };
    let mut held = Vec::with_capacity(arguments.len());
    for (index, argument) in arguments.iter().enumerate() {
        let element_ty = argument_type_marked(argument)?;
        let element = ctx.push_temp(element_ty.clone(), span);
        let mut read = Place::new(local);
        read.projection.push(PlaceElem::Field(index));
        ctx.push_statement(MirStatement {
            kind: MirStatementKind::Assign(Place::new(element), Rvalue::Use(Operand::Copy(read))),
            span,
        });
        held.push(HeldElement {
            name: element_capture_name(name, index),
            local: element,
            ty: element_ty,
        });
    }
    let capture = TupleCapture {
        name: name.to_string(),
        ty: ty.clone(),
        elements: held.iter().map(|element| element.name.clone()).collect(),
    };
    Some((capture, held))
}

/// A captured tuple inside the kernel: the local standing in for it while the
/// body lowers, and the local each of its elements is read from.
pub(super) struct TupleBinding {
    stand_in: Local,
    elements: Vec<Local>,
}

/// Binds the name of each tuple in `tuples` to a stand-in local of the
/// kernel, and finds the local each element is read from: the element's
/// kernel parameter, or the stand-in of an element that is a tuple itself.
///
/// An element's parameter is given no source name, so the backend names it as
/// it names any parameter without one; its capture name would turn into a
/// device identifier a source binding can also turn into.
pub(super) fn bind_tuple_names(
    ctx: &mut LoweringContext,
    tuples: &[TupleCapture],
    span: Span,
) -> Result<Vec<TupleBinding>, LoweringError> {
    let stand_ins: Vec<Local> = tuples
        .iter()
        .map(|tuple| {
            let stand_in = ctx.push_temp(tuple.ty.clone(), span);
            ctx.bind_local_name(tuple.name.clone(), stand_in);
            stand_in
        })
        .collect();
    tuples
        .iter()
        .zip(stand_ins)
        .map(|(tuple, stand_in)| {
            let elements = tuple
                .elements
                .iter()
                .map(|element| element_local(ctx, element, tuples, span))
                .collect::<Result<_, _>>()?;
            Ok(TupleBinding { stand_in, elements })
        })
        .collect()
}

/// The kernel local the element `name` is read from. A leaf element's
/// parameter loses its source name; a tuple element's stand-in keeps it.
fn element_local(
    ctx: &mut LoweringContext,
    name: &str,
    tuples: &[TupleCapture],
    span: Span,
) -> Result<Local, LoweringError> {
    let Some(NameBinding::Local(local)) = ctx.resolve_name(name) else {
        return Err(LoweringError::unsupported_expression(
            format!("forall: the kernel has no parameter for the tuple element '{name}'"),
            span,
        ));
    };
    let local = *local;
    if !tuples.iter().any(|tuple| tuple.name == name) {
        ctx.body.local_decls[local.0].name = None;
    }
    Ok(local)
}

/// A tuple local of the kernel being resolved: a captured tuple's stand-in,
/// or a binding holding a copy of a tuple, with the local each element is
/// read from and where the local is given its value.
struct HeldTuple {
    local: Local,
    elements: Vec<Local>,
    defined_at: Definition,
}

/// Where a tuple local of the kernel is given its value.
enum Definition {
    /// A captured tuple's stand-in, which nothing in the kernel assigns: it
    /// is built from its elements at the kernel's entry if it is read whole.
    KernelEntry,
    /// A binding whose every assignment copies one tuple: the statements, by
    /// block and position, that now build it from that tuple's elements.
    Copies(Vec<(BasicBlock, usize)>),
}

/// Resolves every captured tuple of `kernel` to its elements.
///
/// A binding the kernel copies a tuple into, and assigns nothing else, is
/// that tuple's elements too, so a tuple the kernel binds whole is resolved
/// with it. Every place reading an element of a tuple local is redirected to
/// the element's own local, outer tuples first so an element read through a
/// nested tuple reaches its leaf, and the tuple local, read by nothing, is
/// removed from the kernel.
///
/// A tuple local still read whole, as a call's argument, is built from its
/// elements where it gets its value and kept, its declaration pointing at
/// where it is read whole: the device has no tuple, so the check of the
/// values device code holds refuses it there, with its repair.
pub(super) fn resolve_tuple_elements(kernel: &mut Body, bindings: &[TupleBinding]) {
    let mut pending: Vec<HeldTuple> = (bindings.iter().rev())
        .map(|binding| HeldTuple {
            local: binding.stand_in,
            elements: binding.elements.clone(),
            defined_at: Definition::KernelEntry,
        })
        .collect();
    let mut entry_tuples = Vec::new();
    let mut unread = Vec::new();
    while let Some(tuple) = pending.pop() {
        let copies = take_whole_copies(kernel, &tuple);
        ElementRedirect { tuple: &tuple }.visit_body(kernel);
        match first_whole_read(kernel, tuple.local) {
            Some(read) => {
                kernel.local_decls[tuple.local.0].span = read;
                match tuple.defined_at {
                    Definition::KernelEntry => entry_tuples.push(tuple),
                    Definition::Copies(_) => {}
                }
            }
            None => {
                clear_definitions(kernel, &tuple);
                unread.push(tuple.local);
            }
        }
        pending.extend(copies.into_iter().rev());
    }
    let built = (entry_tuples.iter().rev())
        .map(|tuple| tuple_built(kernel, tuple.local, &tuple.elements))
        .collect::<Vec<_>>();
    if let Some(entry) = kernel.basic_blocks.first_mut() {
        entry.statements.splice(0..0, built);
    }
    unread.sort_unstable_by(|a, b| b.cmp(a));
    for local in unread {
        remove_unread_local(kernel, local);
    }
}

/// The statement building the tuple `local` from the locals of its
/// `elements`.
fn tuple_built(kernel: &Body, local: Local, elements: &[Local]) -> MirStatement {
    MirStatement {
        kind: MirStatementKind::Assign(Place::new(local), tuple_value(kernel, local, elements)),
        span: kernel.local_decls[local.0].span,
    }
}

/// The tuple `local` built from the locals of its `elements`.
fn tuple_value(kernel: &Body, local: Local, elements: &[Local]) -> Rvalue {
    let operands = (elements.iter())
        .map(|element| Operand::Copy(Place::new(*element)))
        .collect();
    let ty = kernel.local_decls[local.0].ty.clone();
    Rvalue::Aggregate(AggregateKind::Tuple(ty), operands)
}

/// The bindings of `kernel` holding a copy of `tuple` and nothing else, each
/// resolved to `tuple`'s elements: every copy now builds the binding from
/// those elements, so it no longer reads `tuple` whole.
fn take_whole_copies(kernel: &mut Body, tuple: &HeldTuple) -> Vec<HeldTuple> {
    let mut copies: BTreeMap<Local, Vec<(BasicBlock, usize)>> = BTreeMap::new();
    for (block, data) in kernel.basic_blocks.iter().enumerate() {
        for (index, statement) in data.statements.iter().enumerate() {
            if let Some(holder) = whole_copy_holder(statement, tuple.local) {
                copies
                    .entry(holder)
                    .or_default()
                    .push((BasicBlock(block), index));
            }
        }
    }
    let mut writes = WriteCount {
        counts: copies.keys().map(|holder| (*holder, 0)).collect(),
    };
    writes.visit_body(kernel);
    let held: Vec<HeldTuple> = (copies.into_iter())
        .filter(|(holder, sites)| writes.counts.get(holder) == Some(&sites.len()))
        .map(|(holder, sites)| HeldTuple {
            local: holder,
            elements: tuple.elements.clone(),
            defined_at: Definition::Copies(sites),
        })
        .collect();
    for copy in &held {
        build_at_copies(kernel, copy);
    }
    held
}

/// The local `statement` copies the tuple `tuple` into whole: the target of
/// `holder = tuple`.
fn whole_copy_holder(statement: &MirStatement, tuple: Local) -> Option<Local> {
    let (MirStatementKind::Assign(target, Rvalue::Use(Operand::Copy(read) | Operand::Move(read)))
    | MirStatementKind::Reassign(
        target,
        Rvalue::Use(Operand::Copy(read) | Operand::Move(read)),
    )) = &statement.kind
    else {
        return None;
    };
    let is_whole_copy = read.local == tuple
        && read.projection.is_empty()
        && target.projection.is_empty()
        && target.local != tuple;
    is_whole_copy.then_some(target.local)
}

/// Rewrites each copy defining `copy` to build it from its elements.
fn build_at_copies(kernel: &mut Body, copy: &HeldTuple) {
    let Definition::Copies(sites) = &copy.defined_at else {
        return;
    };
    for &(block, index) in sites {
        let built = tuple_value(kernel, copy.local, &copy.elements);
        if let MirStatementKind::Assign(_, rvalue) | MirStatementKind::Reassign(_, rvalue) =
            &mut kernel.basic_blocks[block.0].statements[index].kind
        {
            *rvalue = built;
        }
    }
}

/// Turns every statement giving the unread tuple local `tuple` its value or
/// its storage into a no-op.
fn clear_definitions(kernel: &mut Body, tuple: &HeldTuple) {
    if let Definition::Copies(sites) = &tuple.defined_at {
        for &(block, index) in sites {
            kernel.basic_blocks[block.0].statements[index].kind = MirStatementKind::Nop;
        }
    }
    for statement in kernel
        .basic_blocks
        .iter_mut()
        .flat_map(|data| data.statements.iter_mut())
    {
        let marks_storage = match &statement.kind {
            MirStatementKind::StorageLive(place) | MirStatementKind::StorageDead(place, _) => {
                place.local == tuple.local
            }
            MirStatementKind::Assign(..)
            | MirStatementKind::Reassign(..)
            | MirStatementKind::IncRef(_)
            | MirStatementKind::DecRef(_)
            | MirStatementKind::Dealloc(_)
            | MirStatementKind::ReadHeader(_)
            | MirStatementKind::Nop => false,
        };
        if marks_storage {
            statement.kind = MirStatementKind::Nop;
        }
    }
}

/// Where `kernel` first reads `local` whole: the span of the statement or
/// terminator, or `None` when every read of it is through an element.
fn first_whole_read(kernel: &Body, local: Local) -> Option<Span> {
    (kernel.basic_blocks.iter().enumerate()).find_map(|(index, data)| {
        let block = BasicBlock(index);
        let mut read = WholeRead {
            local,
            found: false,
        };
        for statement in &data.statements {
            read.visit_statement(block, statement);
            if read.found {
                return Some(statement.span);
            }
        }
        let terminator = data.terminator.as_ref()?;
        read.visit_terminator(block, terminator);
        read.found.then_some(terminator.span)
    })
}

/// Notes a read of `local` itself, rather than of an element of it.
struct WholeRead {
    local: Local,
    found: bool,
}

impl Visitor for WholeRead {
    fn visit_place(&mut self, place: &Place, context: PlaceContext, _location: BasicBlock) {
        if place.local == self.local && context == PlaceContext::NonMutatingUse {
            self.found = true;
        }
    }
}

/// Counts the writes of each local of `counts`, through any projection.
struct WriteCount {
    counts: HashMap<Local, usize>,
}

impl Visitor for WriteCount {
    fn visit_place(&mut self, place: &Place, context: PlaceContext, _location: BasicBlock) {
        if context != PlaceContext::MutatingUse {
            return;
        }
        if let Some(count) = self.counts.get_mut(&place.local) {
            *count += 1;
        }
    }
}

/// Rewrites `tuple.k rest` to `element_k rest`.
struct ElementRedirect<'t> {
    tuple: &'t HeldTuple,
}

impl MutVisitor for ElementRedirect<'_> {
    fn visit_place(&mut self, place: &mut Place, _context: PlaceContext, _location: BasicBlock) {
        if place.local != self.tuple.local {
            return;
        }
        let element = match place.projection.first() {
            Some(PlaceElem::Field(index)) => self.tuple.elements.get(*index).copied(),
            Some(PlaceElem::Index(..) | PlaceElem::Deref | PlaceElem::VariantField { .. })
            | None => None,
        };
        if let Some(element) = element {
            place.local = element;
            place.projection.remove(0);
        }
    }
}

/// Removes `local`, which nothing in `body` reads, by moving the body's last
/// local into its slot and renaming every mention of the last local.
fn remove_unread_local(body: &mut Body, local: Local) {
    let Some(last) = body.local_decls.len().checked_sub(1).map(Local) else {
        return;
    };
    if last != local {
        LocalRename {
            from: last,
            to: local,
        }
        .visit_body(body);
        body.local_decls.swap(local.0, last.0);
    }
    body.local_decls.pop();
}

/// Renames every mention of `from` to `to`.
struct LocalRename {
    from: Local,
    to: Local,
}

impl LocalRename {
    fn rename(&self, local: &mut Local) {
        if *local == self.from {
            *local = self.to;
        }
    }
}

impl MutVisitor for LocalRename {
    fn visit_local(&mut self, local: &mut Local, _context: PlaceContext, _location: BasicBlock) {
        self.rename(local);
    }

    fn visit_local_decl(&mut self, _local: Local, decl: &mut LocalDecl) {
        if let Some(holder) = decl.holds_for.as_mut() {
            self.rename(holder);
        }
        match decl.flag_of.as_mut() {
            Some(FlagOf::Drop(binding)) => self.rename(binding),
            Some(FlagOf::Stale(_)) | None => {}
        }
    }
}
