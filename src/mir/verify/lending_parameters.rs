// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Checks the convention of a function-typed parameter whose calls lend.
//!
//! A body records on its signature each function-typed parameter every call
//! through which lends some of its arguments
//! ([`crate::mir::Signature::lent_value_params`]). The rule holds when:
//!
//! - the body only ever calls the parameter, or hands it on as an argument
//!   to a lending parameter of the callee that lends exactly the same
//!   positions: no statement or terminator reads it otherwise, so no call
//!   through it reaches a place that does not lend;
//! - every call through it lends those positions (checked with the other
//!   calls through a value, [`super::value_calls`]);
//! - every call reaching the body, directly or through a vtable slot whose
//!   bodies all record the same, hands such a parameter either a function
//!   owning none of the lent positions by its type, a closure it creates
//!   on every path to the call, whose body then owns none of them, or a
//!   lending parameter of its own lending exactly those positions.
//!
//! A closure body owning a lent position would release an argument its
//! caller still holds; one handed a position the call owns would leak it.
//! The rule reads the bodies, their signatures and which bodies fill each
//! vtable slot, sharing no analysis with the lowering it checks.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::{local_display_name, VerificationViolation};
use crate::ast::types::TypeKind;
use crate::mir::place::PlaceContext;
use crate::mir::place_type::PlaceTypes;
use crate::mir::symbol::Symbol;
use crate::mir::visitor::Visitor;
use crate::mir::{BasicBlock, Body, Local, Operand, Place, TerminatorKind};

/// The bodies each vtable slot is filled with, by the slot's number, each by
/// its link name.
pub type SlotBodies = HashMap<usize, Vec<String>>;

/// The lending parameters of one body: each parameter's local, with the
/// argument positions every call through it lends.
type Lending = BTreeMap<Local, BTreeSet<usize>>;

/// What the program says about lending parameters: the bodies by link name,
/// and which bodies fill each slot.
#[derive(Clone, Copy)]
pub(super) struct Program<'p> {
    pub by_name: &'p HashMap<&'p str, &'p Body>,
    pub slot_bodies: &'p SlotBodies,
}

/// Every lending parameter of `body` it reads other than as a call's
/// callee or an argument handed on to a parameter lending the same
/// positions.
pub(super) fn escape_violations(body: &Body, program: Program<'_>) -> Vec<VerificationViolation> {
    (body.signature.lent_value_params.iter())
        .filter(|&(&param, lent)| !is_only_called(body, (param, lent), program))
        .map(|(&param, _)| VerificationViolation {
            local: param,
            local_name: local_display_name(body, param),
            message: "is a function-typed parameter whose calls lend, yet the body reads it \
                      other than as a call's callee or an argument lent the same positions"
                .to_string(),
        })
        .collect()
}

/// Whether every mention of `param`, lending `lent`, in `body`, storage
/// markers aside, is the callee of a call or an argument handed on to a
/// parameter of the call's callee lending exactly `lent`.
fn is_only_called(
    body: &Body,
    (param, lent): (Local, &BTreeSet<usize>),
    program: Program<'_>,
) -> bool {
    let mut mentions = Mentions { param, count: 0 };
    mentions.visit_body(body);
    let terminators = (body.basic_blocks.iter()).filter_map(|data| data.terminator.as_ref());
    let used = terminators
        .map(|terminator| {
            let is_callee = matches!(&terminator.kind, TerminatorKind::Call { func: Operand::Copy(place) | Operand::Move(place), .. }
                if *place == Place::new(param));
            usize::from(is_callee) + handed_on_count(&terminator.kind, (param, lent), program)
        })
        .sum::<usize>();
    mentions.count == used
}

/// How many arguments of the call `kind` are `param`, lending `lent`,
/// handed to a parameter of the callee lending exactly `lent`.
fn handed_on_count(
    kind: &TerminatorKind,
    (param, lent): (Local, &BTreeSet<usize>),
    program: Program<'_>,
) -> usize {
    let Ok(Some((lending, args))) = callee_lending(kind, program) else {
        return 0;
    };
    (lending.iter())
        .filter(|&(_, positions)| positions == lent)
        .filter_map(|(callee_param, _)| args.get(callee_param.0.checked_sub(1)?))
        .filter(|arg| arg.place() == Some(&Place::new(param)))
        .count()
}

/// Whether `place` is a lending parameter of `body` lending exactly
/// `positions`: the function its caller handed for it owns none of them.
fn is_lent_on(body: &Body, place: &Place, positions: &BTreeSet<usize>) -> bool {
    place.projection.is_empty()
        && body.signature.lent_value_params.get(&place.local) == Some(positions)
}

/// Counts the mentions of one local outside storage markers.
struct Mentions {
    param: Local,
    count: usize,
}

impl Visitor for Mentions {
    fn visit_local(&mut self, local: Local, context: PlaceContext, _: BasicBlock) {
        let is_storage = matches!(
            context,
            PlaceContext::StorageLive | PlaceContext::StorageDead
        );
        if local == self.param && !is_storage {
            self.count += 1;
        }
    }
}

/// Records in `lent` each closure `body` hands a lending parameter, with
/// the positions it is lent, and answers each hand-over breaking the rule:
/// a closure owning a lent position that is no closure the call's own
/// creation reaches, one handed two different lendings, and a virtual call
/// whose slot's bodies disagree on what they lend.
pub(super) fn handed_closure_violations(
    body: &Body,
    program: Program<'_>,
    owns: impl Fn(&TypeKind) -> Option<Vec<bool>>,
    lent: &mut HashMap<Symbol, BTreeSet<usize>>,
) -> Vec<VerificationViolation> {
    let types = PlaceTypes::of(body);
    let mut violations = Vec::new();
    for (block, data) in body.basic_blocks.iter().enumerate() {
        let Some(terminator) = &data.terminator else {
            continue;
        };
        let (lending, args) = match callee_lending(&terminator.kind, program) {
            Ok(Some(found)) => found,
            Ok(None) => continue,
            Err(message) => {
                violations.push(call_violation(body, block, message));
                continue;
            }
        };
        for (param, positions) in &lending {
            let Some(place) = (param.0.checked_sub(1)).and_then(|at| args.get(at)?.place()) else {
                continue;
            };
            if is_lent_on(body, place, positions) {
                continue;
            }
            let Some(convention) = types.declared(place).and_then(|ty| owns(&ty.kind)) else {
                continue;
            };
            if !positions
                .iter()
                .any(|&at| convention.get(at) == Some(&true))
            {
                continue;
            }
            let created = super::value_calls::created_closure(body, BasicBlock(block), place);
            let Some(symbol) = created else {
                let message = format!(
                    "hands argument {} a closure owning a position its lending parameter lends, \
                     created nowhere on every path to the call",
                    param.0 - 1
                );
                violations.push(call_violation(body, block, message));
                continue;
            };
            let previous = lent.insert(symbol.clone(), positions.clone());
            if previous.is_some_and(|previous| previous != *positions) {
                let message = "hands one closure to two parameters lending different positions";
                violations.push(call_violation(body, block, message.to_string()));
            }
        }
    }
    violations
}

/// The lending parameters of what the call `kind` reaches, with its
/// arguments: the callee's, or the one set every body filling a virtual
/// call's slot records. `None` for a call reaching no lending parameter.
fn callee_lending<'k>(
    kind: &'k TerminatorKind,
    program: Program<'_>,
) -> Result<Option<(Lending, &'k [Operand])>, String> {
    let (lending, args) = match kind {
        TerminatorKind::Call { func, args, .. } => {
            let Some(symbol) = func.called_symbol() else {
                return Ok(None);
            };
            let Some(callee) = program.by_name.get(symbol.link_name().as_str()) else {
                return Ok(None);
            };
            (callee.signature.lent_value_params.clone(), args.as_slice())
        }
        TerminatorKind::VirtualCall {
            vtable_slot, args, ..
        } => (slot_lending(*vtable_slot, program)?, args.as_slice()),
        TerminatorKind::GpuLaunch { .. }
        | TerminatorKind::Goto { .. }
        | TerminatorKind::SwitchInt { .. }
        | TerminatorKind::Return
        | TerminatorKind::Unreachable => return Ok(None),
    };
    Ok((!lending.is_empty()).then_some((lending, args)))
}

/// The lending parameters every body filling `slot` records; an error when
/// two of them disagree.
fn slot_lending(slot: usize, program: Program<'_>) -> Result<Lending, String> {
    let mut lendings = (program.slot_bodies.get(&slot).into_iter().flatten())
        .filter_map(|name| program.by_name.get(name.as_str()))
        .map(|body| &body.signature.lent_value_params);
    let Some(first) = lendings.next() else {
        return Ok(Lending::new());
    };
    match lendings.all(|other| other == first) {
        true => Ok(first.clone()),
        false => Err(format!(
            "reaches slot {slot}, whose bodies lend different positions through a \
             function-typed parameter"
        )),
    }
}

fn call_violation(body: &Body, block: usize, message: String) -> VerificationViolation {
    VerificationViolation {
        local: Local(0),
        local_name: local_display_name(body, Local(0)),
        message: format!("the call ending bb{block} {message}"),
    }
}
