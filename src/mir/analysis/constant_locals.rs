// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The locals of a body holding one integer constant for as long as they
//! hold anything.
//!
//! Lowering reads an index into a local of its own, so `v[0]` and `v[1]`
//! reach the element through two locals, each defined once from a constant.
//! Two such locals of different values pick two different elements; any other
//! two indexes may be equal. This is the lowered form of the rule the type
//! checker proves two elements apart by
//! ([`crate::type_checker::place_key::KeyStep::may_be`]).

use std::collections::HashMap;

use crate::mir::analysis::non_negative::non_negative_constant;
use crate::mir::analysis::traversal::address_taken;
use crate::mir::{Body, Local, Operand, Place, Rvalue, StatementKind};

/// The integer locals of one body defined once, from a constant or from
/// another such local.
#[derive(Debug, Default)]
pub struct ConstantLocals {
    values: HashMap<Local, u64>,
}

impl ConstantLocals {
    pub fn of(body: &Body) -> Self {
        let mut definitions = Definitions::new();
        for data in &body.basic_blocks {
            for statement in &data.statements {
                if let StatementKind::Assign(dest, rvalue) | StatementKind::Reassign(dest, rvalue) =
                    &statement.kind
                {
                    define(&mut definitions, dest.local, whole_use(dest, rvalue));
                }
            }
            for place in (data.terminator.iter()).flat_map(|t| t.written_places()) {
                define(&mut definitions, place.local, None);
            }
        }
        let handed_in = (1..=body.arg_count).map(Local);
        let captured = body.captures.env_capture_locals.iter().copied();
        for local in handed_in.chain(captured).chain(address_taken(body)) {
            definitions.insert(local, None);
        }
        let mut constants = ConstantLocals::default();
        loop {
            let before = constants.values.len();
            for (local, operand) in &definitions {
                let value = operand.and_then(|operand| match operand.bare_local() {
                    Some(source) => constants.value(source),
                    None => non_negative_constant(operand),
                });
                constants.values.extend(value.map(|value| (*local, value)));
            }
            if constants.values.len() == before {
                return constants;
            }
        }
    }

    /// The constant `local` holds, when it holds only one.
    pub fn value(&self, local: Local) -> Option<u64> {
        self.values.get(&local).copied()
    }

    /// Whether `one` and `other` hold two different constants, so as indexes
    /// they pick two different elements.
    pub fn differ(&self, one: Local, other: Local) -> bool {
        (self.value(one).zip(self.value(other))).is_some_and(|(one, other)| one != other)
    }
}

/// What each local a body defines is defined from: the operand its one
/// definition reads whole, or nothing for any other local.
type Definitions<'b> = HashMap<Local, Option<&'b Operand>>;

/// Records that `local` is defined from `operand`; a second definition leaves
/// it defined from nothing one constant could give.
fn define<'b>(definitions: &mut Definitions<'b>, local: Local, operand: Option<&'b Operand>) {
    (definitions.entry(local))
        .and_modify(|known| *known = None)
        .or_insert(operand);
}

/// The operand storing `rvalue` into `dest` copies there whole, when it does
/// nothing else.
fn whole_use<'b>(dest: &Place, rvalue: &'b Rvalue) -> Option<&'b Operand> {
    let Rvalue::Use(operand) = rvalue else {
        return None;
    };
    dest.projection.is_empty().then_some(operand)
}
