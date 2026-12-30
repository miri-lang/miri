// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A gpu-resident struct handed whole to a function a kernel calls.
//!
//! A gpu-resident struct or class whose fields are buffers holds each field
//! as a binding of its own, and the kernel binds each field it reads as a
//! buffer or a value of its own. Handed whole to a function, the struct is
//! built from those bindings, and no device value can hold a buffer. So the
//! call hands the function the fields instead, one argument each, and calls
//! a copy of the function whose parameter is split the same way: each place
//! the copy reads through the parameter's field reads that field's parameter.
//! The copy is then compiled for the buffers its call passes as any helper
//! is ([`super::buffer_copies`]).
//!
//! A struct is recognised by its shape alone: a local built once from bare
//! locals, at least one of them a buffer the kernel binds. Inside a split
//! copy the parameter is built from its field parameters on entry, so a copy
//! handing it whole on to another function splits that call too; once every
//! call has taken the fields, a struct nothing reads is removed. A struct
//! still read whole then (copied, returned, compared) is refused: it has no
//! device form beside its fields.

use std::collections::HashMap;

use crate::ast::types::Type;
use crate::diagnostics::DiagnosticCode;
use crate::error::lowering::LoweringError;
use crate::mir::gpu::buffer_copies::buffer_binding;
use crate::mir::place::PlaceContext;
use crate::mir::symbol::Symbol;
use crate::mir::visitor::{MutVisitor, Visitor};
use crate::mir::{
    AggregateKind, BasicBlock, Body, FlagOf, Local, LocalDecl, Operand, Place, PlaceElem, Rvalue,
    Statement, StatementKind, TerminatorKind,
};

/// One argument a call hands as the fields of a struct: its position in the
/// call as written, how the struct is built, and the type of each field's
/// argument, in field order.
#[derive(Debug, Clone)]
pub(super) struct GroupSplit {
    position: usize,
    kind: AggregateKind,
    fields: Vec<Type>,
}

/// Hands each struct the call ending `block` passes whole as its fields, one
/// argument each; answers the arguments split, in position order. A struct
/// is split when it is built once from bare locals, one of them a buffer of
/// `body`.
pub(super) fn split_group_arguments(body: &mut Body, block: usize) -> Vec<GroupSplit> {
    let groups = built_groups(body);
    let Some(TerminatorKind::Call { args, .. }) =
        (body.basic_blocks[block].terminator.as_ref()).map(|t| &t.kind)
    else {
        return Vec::new();
    };
    let found: Vec<(usize, AggregateKind, Vec<Local>)> = (args.iter().enumerate())
        .filter_map(|(position, arg)| {
            let (kind, fields) = groups.get(&arg.bare_local()?)?;
            Some((position, kind.clone(), fields.clone()))
        })
        .collect();
    let mut splits = Vec::with_capacity(found.len());
    for (position, kind, fields) in found.into_iter().rev() {
        let types = (fields.iter())
            .map(|field| body.local_decls[field.0].ty.clone())
            .collect();
        expand_argument(body, block, position, &fields);
        splits.push(GroupSplit {
            position,
            kind,
            fields: types,
        });
    }
    splits.reverse();
    splits
}

/// Each local of `body` built once, whole, from bare locals one of which is
/// a buffer of `body`, and written nowhere else, with how it is built and
/// those locals in field order.
fn built_groups(body: &Body) -> HashMap<Local, (AggregateKind, Vec<Local>)> {
    let mut built = HashMap::new();
    for statement in body.basic_blocks.iter().flat_map(|b| &b.statements) {
        let StatementKind::Assign(place, rvalue) = &statement.kind else {
            continue;
        };
        if let Some(group) = group_built_by(body, rvalue).filter(|_| place.projection.is_empty()) {
            built.insert(place.local, group);
        }
    }
    let mut writes = WriteCount {
        counts: built.keys().map(|local| (*local, 0)).collect(),
    };
    writes.visit_body(body);
    built.retain(|local, _| writes.counts.get(local) == Some(&1));
    built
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

/// How `rvalue` builds a struct of buffers: a struct or class built from
/// bare locals, at least one a buffer of `body`; `None` for anything else.
fn group_built_by(body: &Body, rvalue: &Rvalue) -> Option<(AggregateKind, Vec<Local>)> {
    let Rvalue::Aggregate(kind, operands) = rvalue else {
        return None;
    };
    let is_record = matches!(kind, AggregateKind::Struct(_) | AggregateKind::Class(..));
    let fields: Vec<Local> = operands
        .iter()
        .map(Operand::bare_local)
        .collect::<Option<_>>()?;
    let holds_a_buffer = (fields.iter()).any(|field| buffer_binding(body, *field).is_some());
    (is_record && holds_a_buffer).then(|| (kind.clone(), fields))
}

/// Puts `fields` in place of the argument at `position` of the call ending
/// `block`, each passed the way the argument was.
fn expand_argument(body: &mut Body, block: usize, position: usize, fields: &[Local]) {
    let Some(TerminatorKind::Call {
        args,
        arg_modes,
        arg_handles,
        ..
    }) = (body.basic_blocks[block].terminator.as_mut()).map(|t| &mut t.kind)
    else {
        return;
    };
    let operands = fields.iter().map(|field| Operand::Copy(Place::new(*field)));
    args.splice(position..=position, operands);
    if let Some(mode) = arg_modes.get(position).copied() {
        arg_modes.splice(position..=position, fields.iter().map(|_| mode));
    }
    if let Some(handle) = arg_handles.get(position).copied() {
        arg_handles.splice(position..=position, fields.iter().map(|_| handle));
    }
}

/// Removes from `body`, the body of `symbol`, each struct of buffers nothing
/// reads any longer: its build, and the start and end of its storage. Runs
/// once every call of `body` handing a struct has taken its fields, so a
/// struct still read is read whole, and is refused.
pub(super) fn drop_unread_groups(symbol: &Symbol, body: &mut Body) -> Result<(), LoweringError> {
    let groups: Vec<Local> = built_groups(body).into_keys().collect();
    let mut reads = ReadCount {
        counts: groups.iter().map(|local| (*local, 0)).collect(),
    };
    reads.visit_body(body);
    let first_read = (reads.counts.iter())
        .filter_map(|(group, count)| (*count > 0).then_some(*group))
        .min();
    if let Some(group) = first_read {
        return Err(whole_read(symbol, body, group));
    }
    let unread: Vec<Local> = reads.counts.into_keys().collect();
    for statement in body.basic_blocks.iter_mut().flat_map(|b| &mut b.statements) {
        let local = match &statement.kind {
            StatementKind::Assign(place, _)
            | StatementKind::StorageLive(place)
            | StatementKind::StorageDead(place, _) => place.local,
            StatementKind::Reassign(..)
            | StatementKind::Nop
            | StatementKind::ReadHeader(_)
            | StatementKind::IncRef(_)
            | StatementKind::DecRef(_)
            | StatementKind::Dealloc(_) => continue,
        };
        if unread.contains(&local) {
            statement.kind = StatementKind::Nop;
        }
    }
    // Device code declares every local it holds, and no device value holds a
    // buffer, so the struct's local goes too.
    let kept: Vec<Local> = (0..body.local_decls.len())
        .map(Local)
        .filter(|local| local.0 <= body.arg_count || !unread.contains(local))
        .collect();
    if kept.len() < body.local_decls.len() {
        reorder_locals(body, &kept);
    }
    Ok(())
}

/// The refusal of the first statement of `body`, the body of `symbol`, that
/// reads the struct of buffers `group` whole.
fn whole_read(symbol: &Symbol, body: &Body, group: Local) -> LoweringError {
    let mut reads = ReadCount {
        counts: HashMap::from([(group, 0)]),
    };
    let statements = (body.basic_blocks.iter().enumerate())
        .flat_map(|(block, data)| data.statements.iter().map(move |s| (BasicBlock(block), s)));
    let span = statements
        .into_iter()
        .find(|(block, statement)| {
            reads.visit_statement(*block, statement);
            reads.counts.get(&group) != Some(&0)
        })
        .map_or(body.local_decls[group.0].span, |(_, statement)| {
            statement.span
        });
    let name = body.local_decls[group.0]
        .name
        .as_deref()
        .unwrap_or("the struct");
    LoweringError::coded(
        DiagnosticCode::TarGpuParallelConstruct,
        format!(
            "{} reads gpu-resident struct '{name}' whole: a kernel hands a function the fields \
             of a gpu-resident struct, each a device buffer or value of its own, and the struct \
             has no device form beside them",
            symbol.written()
        ),
        span,
        Some(format!(
            "read the fields the function needs, as '{name}.<field>', and return what it \
             computes from them"
        )),
    )
}

/// Counts the reads of each local of `counts`, through any projection.
struct ReadCount {
    counts: HashMap<Local, usize>,
}

impl Visitor for ReadCount {
    fn visit_place(&mut self, place: &Place, context: PlaceContext, _location: BasicBlock) {
        if context != PlaceContext::NonMutatingUse {
            return;
        }
        if let Some(count) = self.counts.get_mut(&place.local) {
            *count += 1;
        }
    }
}

/// The copy of the device helper `helper` whose parameters `splits` names
/// are split into one parameter per field: each place reading through a
/// field reads that field's parameter, and the struct is built from them on
/// entry for any read of it whole.
pub(super) fn split_copy(helper: &Body, splits: &[GroupSplit]) -> Body {
    let mut body = helper.clone();
    for split in splits.iter().rev() {
        split_parameter(&mut body, split);
    }
    body
}

/// Splits the parameter at `split`'s position of `body` into one parameter
/// per field, in its place.
fn split_parameter(body: &mut Body, split: &GroupSplit) {
    let parameter = Local(split.position + 1);
    let span = body.local_decls[parameter.0].span;
    let first = body.local_decls.len();
    for ty in &split.fields {
        body.local_decls.push(LocalDecl::new(ty.clone(), span));
    }
    let fields: Vec<Local> = (first..body.local_decls.len()).map(Local).collect();
    FieldRedirect {
        parameter,
        fields: &fields,
    }
    .visit_body(body);
    let operands = fields
        .iter()
        .map(|f| Operand::Copy(Place::new(*f)))
        .collect();
    let build = Statement {
        kind: StatementKind::Assign(
            Place::new(parameter),
            Rvalue::Aggregate(split.kind.clone(), operands),
        ),
        span,
    };
    if let Some(entry) = body.basic_blocks.first_mut() {
        entry.statements.insert(0, build);
    }
    move_fields_into_parameters(body, parameter, &fields);
    splice_signature(body, split.position, fields.len());
    body.cfg_changed();
}

/// Rewrites `parameter.k rest` to `field_k rest`.
struct FieldRedirect<'f> {
    parameter: Local,
    fields: &'f [Local],
}

impl MutVisitor for FieldRedirect<'_> {
    fn visit_place(&mut self, place: &mut Place, _context: PlaceContext, _location: BasicBlock) {
        if place.local != self.parameter {
            return;
        }
        let field = match place.projection.first() {
            Some(PlaceElem::Field(index)) => self.fields.get(*index).copied(),
            Some(PlaceElem::Index(..) | PlaceElem::Deref | PlaceElem::VariantField { .. })
            | None => None,
        };
        if let Some(field) = field {
            place.local = field;
            place.projection.remove(0);
        }
    }
}

/// Renumbers the locals of `body` so `fields`, the last locals, take the
/// parameter slot of `parameter`, the parameters after it follow them, and
/// `parameter` becomes the first local after the parameters.
fn move_fields_into_parameters(body: &mut Body, parameter: Local, fields: &[Local]) {
    let count = body.local_decls.len();
    let mut order: Vec<Local> = (0..parameter.0).map(Local).collect();
    order.extend_from_slice(fields);
    order.extend((parameter.0 + 1..=body.arg_count).map(Local));
    order.push(parameter);
    order.extend((body.arg_count + 1..count - fields.len()).map(Local));
    reorder_locals(body, &order);
    body.arg_count += fields.len() - 1;
}

/// Renumbers the locals of `body` to the order `order` lists them in; a
/// local `order` leaves out is dropped, and nothing may mention it.
fn reorder_locals(body: &mut Body, order: &[Local]) {
    let mut renamed = vec![Local(0); body.local_decls.len()];
    for (new, old) in order.iter().enumerate() {
        renamed[old.0] = Local(new);
    }
    LocalRenumber { renamed: &renamed }.visit_body(body);
    let mut decls: Vec<Option<LocalDecl>> = body.local_decls.drain(..).map(Some).collect();
    body.local_decls = (order.iter())
        .filter_map(|old| decls.get_mut(old.0).and_then(Option::take))
        .collect();
    let signature = &mut body.signature;
    for local in [&mut signature.receiver, &mut signature.allocator]
        .into_iter()
        .flatten()
    {
        *local = renamed[local.0];
    }
    signature.lent_value_params = std::mem::take(&mut signature.lent_value_params)
        .into_iter()
        .map(|(local, lent)| (renamed[local.0], lent))
        .collect();
    for local in &mut body.captures.env_capture_locals {
        *local = renamed[local.0];
    }
}

/// Repeats the entry of each per-parameter list of `body`'s signature for
/// the parameter at `position` once for each of its `fields`.
fn splice_signature(body: &mut Body, position: usize, fields: usize) {
    let signature = &mut body.signature;
    for list in [
        &mut signature.out_params,
        &mut signature.storage_read_write,
        &mut signature.kept_params,
        &mut signature.param_written,
    ] {
        if let Some(entry) = list.get(position).copied() {
            list.splice(position..=position, std::iter::repeat_n(entry, fields));
        }
    }
}

/// Renames every local of a body by `renamed`, indexed by the old local.
struct LocalRenumber<'r> {
    renamed: &'r [Local],
}

impl LocalRenumber<'_> {
    fn rename(&self, local: &mut Local) {
        if let Some(new) = self.renamed.get(local.0) {
            *local = *new;
        }
    }
}

impl MutVisitor for LocalRenumber<'_> {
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
