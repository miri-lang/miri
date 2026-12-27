// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Checks that every type a body spells names only what is bound in it.
//!
//! A body is lowered at its instantiation's arguments, so every type it
//! declares a local at, builds an aggregate at, casts to or writes a constant
//! at names a type the program defines, a built-in collection, or a
//! parameter the body leaves open — a shared generic body leaves its own
//! parameters open, and is checked against them. A name that is none of these
//! is a parameter of some other declaration that missed its substitution:
//! `U?` inside `main`, from a base class's field read at the child's
//! parameters. Such a type has no layout anyone can agree on, so it is refused
//! here rather than laid out by guess.
//!
//! One spelling is not a missed substitution: an enum argument inference never
//! settled. `Result.Ok(1.5)` with nothing fixing the error type is written
//! `Result<float, E>`, the argument left at the enum's own parameter name in
//! its own position; no value of that variant exists. That position is bound
//! where it is written (see [`PlaceTypes::binds_every_name`]), and so is the
//! local a match arm binds out of such a value at bare `E` — that arm never
//! runs. The name is bound nowhere else.
//!
//! An empty collection literal nothing gives a type to is the same spelling at
//! a built-in collection: `{}` is a `Map<K, V>` left at the map's own
//! parameters, holding no entry, and a loop over it binds a local at bare `K`
//! in a body that never runs, through an iterator the map's own `iterator()`
//! returns at the same arguments.
//!
//! A set or map literal is built empty and filled by the runtime entry point
//! that stores each element, so the collection holds what those calls store
//! into it, as an aggregate holds its members: `{e}` built from such an arm
//! binding is a `Set(E)` bound at `E`.

use super::{local_display_name, VerificationViolation};
use crate::ast::types::{is_open_argument, Type};
use crate::mir::place_type::PlaceTypes;
use crate::mir::rvalue::{AggregateKind, Rvalue};
use crate::mir::statement::{Statement, StatementKind};
use crate::mir::terminator::TerminatorKind;
use crate::mir::{Body, Local, Operand};
use std::collections::{HashMap, HashSet};

/// Every type `body` spells that names a parameter the body neither leaves
/// open nor the program defines.
pub fn verify_bound_names(body: &Body) -> Vec<VerificationViolation> {
    if body.is_gpu() {
        return Vec::new();
    }
    let slots = PlaceTypes::of(body);
    let unsettled = unsettled_bindings(body, &slots);
    let unbound = |ty: &Type| !slots.binds_every_name(ty);
    let mut found: Vec<VerificationViolation> = body
        .local_decls
        .iter()
        .enumerate()
        .filter(|(index, decl)| unbound(&decl.ty) && !unsettled.contains_key(&Local(*index)))
        .map(|(index, decl)| violation(body, Local(index), "is declared at", &decl.ty))
        .collect();
    let statements = body.basic_blocks.iter().flat_map(|block| &block.statements);
    for (dest, rvalue) in statements.filter_map(assignment) {
        let carried = carried_names(body, &slots, (dest, rvalue), &unsettled);
        found.extend(
            spelled_types(rvalue)
                .into_iter()
                .filter(|ty| !binds_given(body, ty, &carried, &slots))
                .map(|ty| violation(body, dest, "is written from a value spelled", ty)),
        );
    }
    found
}

/// The local `statement` writes and the value it writes, if it assigns one.
fn assignment(statement: &Statement) -> Option<(Local, &Rvalue)> {
    let (StatementKind::Assign(dest, rvalue) | StatementKind::Reassign(dest, rvalue)) =
        &statement.kind
    else {
        return None;
    };
    Some((dest.local, rvalue))
}

/// The locals holding what came out of a value whose arguments inference left
/// unsettled, each declared at a type only those arguments leave unbound, with
/// the names it carries: what a match arm binds out of an enum, what a loop
/// binds out of an empty collection, the iterator such a loop walks, and an
/// aggregate built from any of these or a collection they are stored into.
fn unsettled_bindings(body: &Body, slots: &PlaceTypes) -> HashMap<Local, HashSet<String>> {
    let flows = value_flows(body);
    let mut reached: HashMap<Local, HashSet<String>> = HashMap::new();
    loop {
        let found = flows.iter().find_map(|flow| {
            let names = flow.unsettled_names(body, slots, &reached);
            let is_new = !names.is_empty() && !reached.contains_key(&flow.dest);
            let declared = body.local_decls.get(flow.dest.0);
            let is_bound = declared.is_some_and(|decl| binds_given(body, &decl.ty, &names, slots));
            (is_new && is_bound).then_some((flow.dest, names))
        });
        let Some((local, names)) = found else {
            return reached;
        };
        reached.insert(local, names);
    }
}

/// How a local takes its value from others.
enum FlowKind {
    /// Holds each source, whole or a part of it: a copy, a read through a
    /// projection, an aggregate with the sources among its members, the
    /// address of one, or a collection a runtime call stores the sources
    /// into.
    Held,
    /// Returned by a call given the sources.
    Returned,
}

/// A local a flow reads, and whether it reads the local itself rather than
/// a part of it.
struct FlowSource {
    local: Local,
    whole: bool,
}

/// A local taking its value from others.
struct ValueFlow {
    dest: Local,
    sources: Vec<FlowSource>,
    kind: FlowKind,
}

impl ValueFlow {
    /// The names the destination may spell because the sources leave them
    /// unsettled. A value held whole brings only the names it came by itself:
    /// one its own type leaves unsettled is bound in that type's position,
    /// which a copy and an aggregate holding it as a member share. What a
    /// call returns is spelled at its arguments' open arguments (`'K`) only:
    /// a parameter's bare name there is one the callee's own declaration
    /// wrote and the call never substituted.
    fn unsettled_names(
        &self,
        body: &Body,
        slots: &PlaceTypes,
        reached: &HashMap<Local, HashSet<String>>,
    ) -> HashSet<String> {
        let is_returned = matches!(self.kind, FlowKind::Returned);
        let own = |source: &FlowSource| {
            let declared = body.local_decls.get(source.local.0);
            declared
                .filter(|_| is_returned || !source.whole)
                .map_or_else(Vec::new, |decl| slots.unsettled_arguments(&decl.ty.kind))
        };
        let carried =
            |source: &FlowSource| reached.get(&source.local).into_iter().flatten().cloned();
        (self.sources.iter())
            .flat_map(|source| own(source).into_iter().chain(carried(source)))
            .filter(|name| !is_returned || is_open_argument(name))
            .collect()
    }
}

/// Every [`ValueFlow`] of `body`.
fn value_flows(body: &Body) -> Vec<ValueFlow> {
    let statements = body.basic_blocks.iter().flat_map(|block| &block.statements);
    let reads = statements.filter_map(assignment).filter_map(read_flow);
    let terminators = (body.basic_blocks.iter()).filter_map(|block| block.terminator.as_ref());
    let calls = terminators.flat_map(|terminator| call_flows(&terminator.kind));
    reads.chain(calls).collect()
}

/// The flows a call makes: its destination takes what it returns, and the
/// collection a runtime entry point stores elements into holds them.
fn call_flows(kind: &TerminatorKind) -> Vec<ValueFlow> {
    let (args, destination, stored) = match kind {
        TerminatorKind::Call {
            func,
            args,
            destination,
            ..
        } => (args, destination, stored_flow(func, args)),
        TerminatorKind::VirtualCall {
            args, destination, ..
        } => (args, destination, None),
        TerminatorKind::GpuLaunch { .. }
        | TerminatorKind::Goto { .. }
        | TerminatorKind::SwitchInt { .. }
        | TerminatorKind::Return
        | TerminatorKind::Unreachable => return Vec::new(),
    };
    let returned = ValueFlow {
        dest: destination.local,
        sources: args.iter().filter_map(operand_source).collect(),
        kind: FlowKind::Returned,
    };
    std::iter::once(returned).chain(stored).collect()
}

/// How the collection a runtime entry point is handed first holds the
/// elements, keys and values the entry point stores into it: a set or map
/// literal is built empty and filled this way, so its elements reach it
/// only through these calls. `None` where the call stores nothing, or the
/// collection is a part of a local rather than the local itself.
fn stored_flow(func: &Operand, args: &[Operand]) -> Option<ValueFlow> {
    let Operand::Function(function) = func else {
        return None;
    };
    let runtime = function.symbol.runtime_effect()?;
    let collection = args.first().and_then(operand_source)?;
    let sources: Vec<FlowSource> = (runtime.stored_positions().into_iter())
        .filter_map(|position| args.get(position).and_then(operand_source))
        .collect();
    (collection.whole && !sources.is_empty()).then_some(ValueFlow {
        dest: collection.local,
        sources,
        kind: FlowKind::Held,
    })
}

/// How `dest` takes its value from the locals `rvalue` reads, if it holds
/// what it reads: a copy of one, a part of one, an aggregate of several, or
/// the address of one, which an element stored by address travels as.
fn read_flow((dest, rvalue): (Local, &Rvalue)) -> Option<ValueFlow> {
    let sources = match rvalue {
        Rvalue::Use(operand) => operand_source(operand).into_iter().collect(),
        Rvalue::Aggregate(_, operands) => operands.iter().filter_map(operand_source).collect(),
        Rvalue::Ref(place) => vec![FlowSource {
            local: place.local,
            whole: place.projection.is_empty(),
        }],
        Rvalue::Cast(..)
        | Rvalue::BinaryOp(..)
        | Rvalue::UnaryOp(..)
        | Rvalue::ConstantTable(_)
        | Rvalue::Len(_)
        | Rvalue::SameClass(..)
        | Rvalue::GpuIntrinsic(_)
        | Rvalue::MathIntrinsic(..)
        | Rvalue::AtomicOp { .. } => return None,
    };
    Some(ValueFlow {
        dest,
        sources,
        kind: FlowKind::Held,
    })
}

/// The local `operand` reads, if it reads one.
fn operand_source(operand: &Operand) -> Option<FlowSource> {
    let (Operand::Copy(place) | Operand::Move(place)) = operand else {
        return None;
    };
    Some(FlowSource {
        local: place.local,
        whole: place.projection.is_empty(),
    })
}

/// The names the aggregate `rvalue` may spell because its operands carry
/// them unsettled, as its destination does: a tuple built from what a match
/// arm bound out of `Result.Ok(5)` holds that binding, at the name it was
/// bound at. Nothing for any other value, whose spelling no operand lends a
/// name to.
fn carried_names(
    body: &Body,
    slots: &PlaceTypes,
    (dest, rvalue): (Local, &Rvalue),
    unsettled: &HashMap<Local, HashSet<String>>,
) -> HashSet<String> {
    if !matches!(rvalue, Rvalue::Aggregate(..)) {
        return HashSet::new();
    }
    read_flow((dest, rvalue))
        .map(|flow| flow.unsettled_names(body, slots, unsettled))
        .unwrap_or_default()
}

/// Whether `ty` binds every name once `names` count as bound.
fn binds_given(body: &Body, ty: &Type, names: &HashSet<String>, slots: &PlaceTypes) -> bool {
    if names.is_empty() {
        return slots.binds_every_name(ty);
    }
    let open: HashSet<String> = slots.open_params.union(names).cloned().collect();
    let widened = PlaceTypes {
        open_params: &open,
        ..PlaceTypes::of(body)
    };
    widened.binds_every_name(ty)
}

/// The types `rvalue` spells itself: an aggregate's, a cast's target, a
/// constant's.
fn spelled_types(rvalue: &Rvalue) -> Vec<&Type> {
    let mut types = Vec::new();
    match rvalue {
        Rvalue::Aggregate(kind, operands) => {
            match kind {
                AggregateKind::Option(ty)
                | AggregateKind::Tuple(ty)
                | AggregateKind::Struct(ty)
                | AggregateKind::Class(ty, _)
                | AggregateKind::Closure(_, ty) => types.push(ty),
                AggregateKind::Enum(_, _)
                | AggregateKind::Array
                | AggregateKind::List
                | AggregateKind::Set
                | AggregateKind::Map
                | AggregateKind::FormattedString => {}
            }
            types.extend(operands.iter().filter_map(constant_type));
        }
        Rvalue::Cast(operand, ty) => {
            types.push(ty);
            types.extend(constant_type(operand));
        }
        Rvalue::Use(operand) => types.extend(constant_type(operand)),
        Rvalue::BinaryOp(_, lhs, rhs) => {
            types.extend(constant_type(lhs));
            types.extend(constant_type(rhs));
        }
        Rvalue::UnaryOp(_, operand) => types.extend(constant_type(operand)),
        Rvalue::ConstantTable(table) => types.push(&table.ty),
        Rvalue::Ref(_)
        | Rvalue::Len(_)
        | Rvalue::SameClass(..)
        | Rvalue::GpuIntrinsic(_)
        | Rvalue::MathIntrinsic(..)
        | Rvalue::AtomicOp { .. } => {}
    }
    types
}

/// The type a constant operand is written at.
fn constant_type(operand: &Operand) -> Option<&Type> {
    match operand {
        Operand::Constant(constant) => Some(&constant.ty),
        Operand::Copy(_) | Operand::Move(_) | Operand::Function(_) => None,
    }
}

fn violation(body: &Body, local: Local, how: &str, ty: &Type) -> VerificationViolation {
    VerificationViolation {
        local,
        local_name: local_display_name(body, local),
        message: format!(
            "`{local}` {how} `{}`, which names a parameter this body neither leaves open nor \
             the program defines",
            ty.kind
        ),
    }
}
