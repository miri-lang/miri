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
        .filter(|(index, decl)| unbound(&decl.ty) && !unsettled.contains(&Local(*index)))
        .map(|(index, decl)| violation(body, Local(index), "is declared at", &decl.ty))
        .collect();
    let statements = body.basic_blocks.iter().flat_map(|block| &block.statements);
    for (dest, rvalue) in statements.filter_map(assignment) {
        found.extend(
            spelled_types(rvalue)
                .into_iter()
                .filter(|ty| unbound(ty))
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
/// unsettled, each declared at a type only those arguments leave unbound: what
/// a match arm binds out of an enum, what a loop binds out of an empty
/// collection, and the iterator such a loop walks.
fn unsettled_bindings(body: &Body, slots: &PlaceTypes) -> HashSet<Local> {
    let flows = value_flows(body);
    let mut reached: HashMap<Local, HashSet<String>> = HashMap::new();
    loop {
        let found = flows.iter().find_map(|flow| {
            let names = flow.unsettled_names(body, slots, &reached);
            let is_new = !names.is_empty() && !reached.contains_key(&flow.dest);
            (is_new && is_bound_given(body, flow.dest, &names, slots)).then_some((flow.dest, names))
        });
        let Some((local, names)) = found else {
            return reached.into_keys().collect();
        };
        reached.insert(local, names);
    }
}

/// How a local takes its value from others.
enum FlowKind {
    /// Read through a projection of the source.
    Part,
    /// The source itself.
    Whole,
    /// Returned by a call given the sources.
    Returned,
}

/// A local taking its value from others.
struct ValueFlow {
    dest: Local,
    sources: Vec<Local>,
    kind: FlowKind,
}

impl ValueFlow {
    /// The names the destination may spell because the sources leave them
    /// unsettled. A whole value brings only the names it came by itself: one
    /// its own type leaves unsettled is bound in that type's position, which
    /// the copy shares. What a call returns is spelled at its arguments' open
    /// arguments (`'K`) only: a parameter's bare name there is one the
    /// callee's own declaration wrote and the call never substituted.
    fn unsettled_names(
        &self,
        body: &Body,
        slots: &PlaceTypes,
        reached: &HashMap<Local, HashSet<String>>,
    ) -> HashSet<String> {
        let own = |local: &Local| {
            let declared = body.local_decls.get(local.0);
            declared
                .filter(|_| !matches!(self.kind, FlowKind::Whole))
                .map_or_else(Vec::new, |decl| slots.unsettled_arguments(&decl.ty.kind))
        };
        let carried = |local: &Local| reached.get(local).into_iter().flatten().cloned();
        (self.sources.iter())
            .flat_map(|local| own(local).into_iter().chain(carried(local)))
            .filter(|name| !matches!(self.kind, FlowKind::Returned) || is_open_argument(name))
            .collect()
    }
}

/// Every [`ValueFlow`] of `body`.
///
/// TODO: an aggregate built from such a value (`(k, 1)` or `[k]` in the body
/// of a loop over `{}`) is not followed, so the tuple or array is reported
/// although its code never runs. Following it also needs the type the
/// aggregate itself spells to be read with the names its operands carry.
fn value_flows(body: &Body) -> Vec<ValueFlow> {
    let statements = body.basic_blocks.iter().flat_map(|block| &block.statements);
    let reads = statements
        .filter_map(assignment)
        .filter_map(|(dest, rvalue)| {
            let Rvalue::Use(Operand::Copy(source) | Operand::Move(source)) = rvalue else {
                return None;
            };
            Some(ValueFlow {
                dest,
                sources: vec![source.local],
                kind: if source.projection.is_empty() {
                    FlowKind::Whole
                } else {
                    FlowKind::Part
                },
            })
        });
    let terminators = (body.basic_blocks.iter()).filter_map(|block| block.terminator.as_ref());
    let calls = terminators.filter_map(|terminator| {
        let (TerminatorKind::Call {
            args, destination, ..
        }
        | TerminatorKind::VirtualCall {
            args, destination, ..
        }) = &terminator.kind
        else {
            return None;
        };
        Some(ValueFlow {
            dest: destination.local,
            sources: args.iter().filter_map(operand_local).collect(),
            kind: FlowKind::Returned,
        })
    });
    reads.chain(calls).collect()
}

/// The local `operand` reads, if it reads one.
fn operand_local(operand: &Operand) -> Option<Local> {
    let (Operand::Copy(place) | Operand::Move(place)) = operand else {
        return None;
    };
    Some(place.local)
}

/// Whether `local`'s declared type binds every name once `names` count as
/// bound.
fn is_bound_given(body: &Body, local: Local, names: &HashSet<String>, slots: &PlaceTypes) -> bool {
    let open: HashSet<String> = slots.open_params.union(names).cloned().collect();
    let widened = PlaceTypes {
        open_params: &open,
        ..PlaceTypes::of(body)
    };
    (body.local_decls.get(local.0)).is_some_and(|decl| widened.binds_every_name(&decl.ty))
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
