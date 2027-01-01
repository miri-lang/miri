// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The machine's side of a runtime call: what it checks before the call,
//! how the shadow follows what the entry point is declared to do, and how a
//! block whose last reference goes is freed.
//!
//! An entry point's record ([`RuntimeEffect`]) is the one statement of what
//! it does to its arguments, so the shadow reads it rather than guessing
//! from the entry point's name. A block the entry point takes over (an
//! append's or a copy-on-write's receiver) is checked after the call against
//! what the record allows: handed back as the result, freed when it was the
//! only reference, or left with one reference fewer when it was shared.

use super::machine::{heap_trap, At, Machine, Trap};
use super::scalar::Value;
use crate::ast::types::{Type, TypeKind};
use crate::mir::place_type::PlaceTypes;
use crate::mir::type_facts::{release_plan, ReleasePlan};
use crate::mir::{ArgMode, Body, Operand, Place};
use crate::runtime_effects::RuntimeEffect;
use crate::runtime_fns::rt;

/// How many releases may nest inside one another before a further one is
/// deferred to the outermost release's queue.
const RELEASE_DEPTH: usize = 64;

/// A call of a runtime entry point, with the MIR type of every argument and
/// of the place the result lands in: what the call's signature is built
/// from, as codegen builds it at the call site.
pub(super) struct RuntimeCall<'c> {
    name: &'c str,
    args: Vec<Type>,
    result: Type,
    /// Whether the result is a counted block's address.
    result_counted: bool,
    /// The position each argument has in the entry point's record: its own,
    /// or the one it had before the element ABI was spelled; `None` for an
    /// argument the spelling added.
    declared: Vec<Option<usize>>,
}

impl<'c> RuntimeCall<'c> {
    /// The call of `name` with `args` into `destination`, typed by `body`.
    pub(super) fn typed(
        body: &Body,
        name: &'c str,
        args: &[Operand],
        destination: &Place,
    ) -> Result<Self, Trap> {
        let types = PlaceTypes::of(body);
        let untyped = |what: String| Trap::Unsupported(format!("`{name}`: {what} has no type"));
        let args = (args.iter())
            .map(|arg| (types.operand_type(arg)).ok_or_else(|| untyped(format!("{arg:?}"))))
            .collect::<Result<Vec<_>, _>>()?;
        let result = (types.declared(destination))
            .ok_or_else(|| untyped(format!("the destination {destination}")))?;
        let result_counted = body.is_block(&result.kind);
        let declared = (0..args.len()).map(Some).collect();
        Ok(RuntimeCall {
            name,
            args,
            result,
            result_counted,
            declared,
        })
    }

    /// The call of `name` with `args`, spelled by the element ABI, into
    /// `destination`, typed by `body`: an argument passed `out` (`modes`) is
    /// the address of the caller's slot, and each argument is followed back
    /// to its position in `effect`'s record.
    pub(super) fn by_address(
        body: &Body,
        (name, effect): (&'c str, Option<&RuntimeEffect>),
        (args, modes): (&[Operand], &[ArgMode]),
        destination: &Place,
    ) -> Result<Self, Trap> {
        let mut call = Self::typed(body, name, args, destination)?;
        for (ty, mode) in call.args.iter_mut().zip(modes) {
            if *mode == ArgMode::Out {
                *ty = Type::new(TypeKind::RawPtr, ty.span);
            }
        }
        if let Some(effect) = effect {
            call.declared = crate::mir::element_abi::declared_positions(effect, args.len());
        }
        Ok(call)
    }
}

/// A block an entry point takes over, and its count going in; `None` for
/// an immortal block, which the entry point copies and leaves alone.
struct Taken {
    address: u64,
    count: Option<isize>,
}

impl Machine<'_> {
    /// Makes `call` with `values`: every address it is handed checked live
    /// first, a block it hands back recorded after it, as a fresh
    /// allocation unless the record says it lends one, and then the blocks
    /// `effect` says it takes over settled.
    pub(super) fn call_runtime(
        &mut self,
        call: &RuntimeCall,
        effect: Option<&RuntimeEffect>,
        values: &[Value],
        at: &At,
    ) -> Result<Value, Trap> {
        for value in values {
            if let Value::Addr(address) = value {
                (self.heap.check_live(*address)).map_err(|fault| heap_trap(fault, at))?;
            }
        }
        let taken = self.taken_blocks(effect, (values, &call.declared), at)?;
        let word = self.make_call(call, values, at)?;
        let handed_back = word.filter(|_| call.result_counted);
        let value = word.map(|word| Value::of_word(word, &call.result.kind, handed_back.is_some()));
        if let Some(Value::Addr(address)) = value {
            self.record_result(effect, &taken, address, at)?;
        }
        // The result is recorded first, so a block the call freed is never
        // taken for one the block it handed back may have reused.
        self.settle_taken(call.name, &taken, handed_back, at)?;
        Ok(value.unwrap_or(Value::Unit))
    }

    /// The call itself, through the runtime the machine reaches. A call the
    /// runtime cannot be asked to make (an entry point of a library the
    /// interpreter does not load) is the interpreter's limit, not the
    /// program's fault.
    fn make_call(
        &mut self,
        call: &RuntimeCall,
        values: &[Value],
        at: &At,
    ) -> Result<Option<u64>, Trap> {
        let args: Vec<(u64, &Type)> = (values.iter().map(|value| value.word()))
            .zip(&call.args)
            .collect();
        self.invoke_typed(call.name, &args, &call.result, at)
    }

    /// The blocks `effect` says the call takes over, each with its count.
    fn taken_blocks(
        &mut self,
        effect: Option<&RuntimeEffect>,
        (values, declared): (&[Value], &[Option<usize>]),
        at: &At,
    ) -> Result<Vec<Taken>, Trap> {
        let Some(effect) = effect else {
            return Ok(Vec::new());
        };
        let mut taken = Vec::new();
        for (value, position) in values.iter().zip(declared) {
            let Value::Addr(address) = *value else {
                continue;
            };
            if address == 0 || !position.is_some_and(|position| effect.takes_over(position)) {
                continue;
            }
            let count = (self.heap.count_of(address)).map_err(|fault| heap_trap(fault, at))?;
            taken.push(Taken { address, count });
        }
        Ok(taken)
    }

    /// Follows each block the call took over: the result itself; freed,
    /// when it was the only reference; else left with one reference fewer,
    /// which its header must show.
    fn settle_taken(
        &mut self,
        name: &str,
        taken: &[Taken],
        handed_back: Option<u64>,
        at: &At,
    ) -> Result<(), Trap> {
        for block in taken {
            let Some(before) = block.count else {
                continue;
            };
            if handed_back == Some(block.address) {
                continue;
            }
            if before == 1 {
                self.heap.freed(block.address);
                continue;
            }
            let after =
                (self.heap.count_of(block.address)).map_err(|fault| heap_trap(fault, at))?;
            if after != Some(before - 1) {
                let allocation = self.heap.allocation(block.address).unwrap_or_default();
                return Err(at.fault(format!(
                    "`{name}` left allocation #{allocation} at count {after:?}, where taking over \
                     one of its {before} references leaves {}",
                    before - 1
                )));
            }
        }
        Ok(())
    }

    /// Records the block at `address` the call handed back.
    fn record_result(
        &mut self,
        effect: Option<&RuntimeEffect>,
        taken: &[Taken],
        address: u64,
        at: &At,
    ) -> Result<(), Trap> {
        if effect.is_some_and(RuntimeEffect::hands_back_a_borrow) {
            (self.heap.check_live(address)).map_err(|fault| heap_trap(fault, at))?;
            self.heap.remember(address, false);
        } else if !taken.iter().any(|block| block.address == address) {
            (self.heap.handed_back(address)).map_err(|fault| heap_trap(fault, at))?;
        }
        Ok(())
    }

    /// Frees the block at `address`, a value of `kind` whose last reference
    /// went.
    ///
    /// A release nested past [`RELEASE_DEPTH`] releases inside one another
    /// is deferred to a queue the outermost release drains, so a chain the
    /// data makes as long as it likes is released without exhausting the
    /// interpreter's own stack, while an ordinary value is released in the
    /// order codegen's drop thunks release it.
    pub(super) fn free(
        &mut self,
        body: &Body,
        kind: &TypeKind,
        address: u64,
        at: &At,
    ) -> Result<(), Trap> {
        if self.release_depth >= RELEASE_DEPTH {
            self.deferred.push((kind.clone(), address));
            return Ok(());
        }
        self.release_depth += 1;
        let mut result = self.free_now(body, kind, address, at);
        if self.release_depth == 1 {
            while let (Ok(()), Some((kind, address))) = (&result, self.deferred.pop()) {
                result = self.free_now(body, &kind, address, at);
            }
        }
        self.release_depth -= 1;
        result
    }

    /// Frees the block at `address` by the release plan of `kind`: the
    /// runtime call codegen makes for that plan, or the plan's steps.
    fn free_now(
        &mut self,
        body: &Body,
        kind: &TypeKind,
        address: u64,
        at: &At,
    ) -> Result<(), Trap> {
        if address == 0 {
            return Ok(());
        }
        (self.heap.check_live(address)).map_err(|fault| heap_trap(fault, at))?;
        let plan = release_plan(kind, body.layout_scope())
            .map_err(|_| at.fault(format!("no release plan for `{kind}`")))?;
        let entry = match plan {
            ReleasePlan::String => rt::STRING_FREE,
            ReleasePlan::Named { .. }
            | ReleasePlan::Tuple { .. }
            | ReleasePlan::Optional { .. }
            | ReleasePlan::Block => return self.release_block(body, kind, plan, address, at),
            ReleasePlan::Map { .. }
            | ReleasePlan::Set
            | ReleasePlan::List { .. }
            | ReleasePlan::Array { .. } => {
                return self.release_collection(body, &plan, address, at)
            }
            ReleasePlan::Closure => return self.release_closure(address, at),
            ReleasePlan::Inline { .. } => {
                return Err(at.fault(format!(
                    "a `{kind}` is held as its bytes, which no block to free holds"
                )))
            }
        };
        self.invoke_words(entry, &[address], false, at)?;
        self.heap.freed(address);
        Ok(())
    }
}
