// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Collections: the runtime's own blocks, built, read and released as the
//! compiled program builds, reads and releases them.
//!
//! - **Built by the runtime.** An array literal is a `miri_rt_array_new` of
//!   its length and slot width, each element stored into its slot, an
//!   element held as its bytes copied there at its layout's size; an empty
//!   map or set literal is the runtime's empty one, its slots as wide as the
//!   declared element type. Every other collection is built by a runtime
//!   entry point the body calls.
//! - **Elements by address.** The interpreter runs the bodies after the
//!   element ABI is spelled (`mir::element_abi`), so an element travels to
//!   the runtime as the address of its bytes and their count, and an element
//!   the runtime writes lands in the caller's place, handed over as its
//!   address, which holds a value once the call returns.
//! - **Reads through the header.** A length is read from the collection's
//!   header (`abi::layout`); an index projection reads the header's data
//!   pointer and length, checks the index against the length and the slot
//!   width against the one the element layout gives, and reaches the slot.
//! - **Released by the runtime.** A collection whose last reference goes is
//!   freed by the runtime entry point its release plan names.
//!
//! What a collection registers with the runtime beyond its slot width (how
//! it releases, copies, orders and matches its elements) is registered where
//! compiled code registers it (`registration.rs`), each callback re-entering
//! the interpreter (`callbacks.rs`).

use super::boundary::RuntimeCall;
use super::frame::{self, Frame, POINTER};
use super::heap::{check_span, offset_into, HeapFault, Misplaced};
use super::integer::Width;
use super::machine::{heap_trap, whole_local, At, Machine, Passed, Trap};
use super::scalar::Value;
use crate::abi::gpu_fault::GpuFault;
use crate::abi::layout as abi;
use crate::ast::formatter::types::type_text;
use crate::ast::type_arguments::{TypeArgKind, TypeArgument};
use crate::ast::types::{BuiltinCollectionKind, Type, TypeKind};
use crate::mir::element_abi::{declared_positions, element_layout};
use crate::mir::instantiation::type_argument;
use crate::mir::type_facts::payload_layout::word_of;
use crate::mir::type_facts::ReleasePlan;
use crate::mir::{AggregateKind, ArgMode, Body, HeaderRead, Local, Operand, Place};
use crate::runtime_effects::RuntimeEffect;
use crate::runtime_fns::rt;

impl Machine<'_> {
    /// Builds the collection literal `kind` of `operands` for a destination
    /// of type `destination`: an array of its elements, or an empty map or
    /// set. A list literal, or a map or set literal with entries, is lowered
    /// to runtime calls before it reaches here.
    pub(super) fn build_collection(
        &mut self,
        body: &Body,
        frame: &Frame,
        (kind, operands): (&AggregateKind, &[Operand]),
        destination: &Type,
        at: &At,
    ) -> Result<Value, Trap> {
        let address = match (kind, operands) {
            (AggregateKind::Array, _) => {
                return self.build_array(body, frame, operands, destination, at)
            }
            (AggregateKind::Map, []) => {
                let types = element_types(&destination.kind);
                let slot = |position: usize| declared_slot(body, types.get(position).copied());
                let (key, value) = (slot(0), slot(1));
                // The last word is the key kind, the runtime's byte default.
                self.runtime_words(rt::MAP_NEW, &[key, value, 0], at)?
            }
            (AggregateKind::Set, []) => {
                let slot = declared_slot(body, element_types(&destination.kind).first().copied());
                self.runtime_words(rt::SET_NEW, &[slot], at)?
            }
            (AggregateKind::List | AggregateKind::Map | AggregateKind::Set, _) => {
                return Err(at.fault(format!(
                    "{} literal of {} elements built in place; lowering fills one through \
                     runtime calls",
                    super::machine::aggregate_name(kind),
                    operands.len()
                )))
            }
            (
                AggregateKind::Tuple(_)
                | AggregateKind::Struct(_)
                | AggregateKind::Class(..)
                | AggregateKind::FormattedString
                | AggregateKind::Enum(..)
                | AggregateKind::Option(_)
                | AggregateKind::Closure(..),
                _,
            ) => {
                return Err(at.fault(format!(
                    "{} built as a collection",
                    super::machine::aggregate_name(kind)
                )))
            }
        };
        (self.heap.allocated(address)).map_err(|fault| heap_trap(fault, at))?;
        self.register_keyed(destination, address, at)?;
        Ok(Value::Addr(address))
    }

    /// Builds the array of `operands` for a destination of type
    /// `destination`: the runtime's array of that many slots, each element
    /// stored into its slot at the slot width the element layout gives.
    fn build_array(
        &mut self,
        body: &Body,
        frame: &Frame,
        operands: &[Operand],
        destination: &Type,
        at: &At,
    ) -> Result<Value, Trap> {
        let element = match element_types(&destination.kind).first() {
            Some(Some(element)) => (*element).clone(),
            Some(None) | None => {
                return Err(at.fault(format!(
                    "an array literal built as a `{}`, which names no element type",
                    destination.kind
                )))
            }
        };
        let slot = slot_width(body, &element.kind);
        let count = operands.len() as u64;
        let address = self.runtime_words(rt::ARRAY_NEW, &[count, slot], at)?;
        (self.heap.allocated(address)).map_err(|fault| heap_trap(fault, at))?;
        // SAFETY: the runtime's array header starts at the payload it handed
        // back, which the shadow checked can be a block's.
        let data = unsafe { header_word(address, abi::ARRAY_DATA) };
        for (position, operand) in operands.iter().enumerate() {
            let address = slot_address(data, (position as u64, slot), at)?;
            match self.argument(body, frame, (operand, Some(&element.kind)), at)? {
                // SAFETY: slot `position` of the `count` slots just allocated,
                // each `slot` bytes wide, holds a value of the element type;
                // it was checked to lie where memory can.
                Passed::Word(value) => unsafe { frame::store(address, &element.kind, value) },
                Passed::Bytes(bytes) => store_element_bytes(&bytes, (address, slot), at)?,
            }
        }
        self.register_array(&element, address, at)?;
        Ok(Value::Addr(address))
    }

    /// What the call of the runtime entry point `func` with `args`, spelled
    /// by the element ABI, hands back: every argument passed `out` (`modes`)
    /// handed over as the address of the caller's slot, which holds what the
    /// entry point wrote there once it returns.
    pub(super) fn call_by_address(
        &mut self,
        body: &Body,
        frame: &mut Frame,
        (func, args, modes, destination): (&Operand, &[Operand], &[ArgMode], &Place),
        at: &At,
    ) -> Result<Passed, Trap> {
        let Operand::Function(function) = func else {
            return Err(at.fault("an element handed to a call of no runtime entry point"));
        };
        let name = (function.symbol.runtime_name())
            .ok_or_else(|| at.fault("an element handed to a call of no runtime entry point"))?;
        let effect = function.symbol.runtime_effect();
        let mut values = Vec::with_capacity(args.len());
        let mut written = Vec::new();
        for (position, arg) in args.iter().enumerate() {
            if modes.get(position) == Some(&ArgMode::Out) {
                let local = (arg.place().and_then(whole_local))
                    .ok_or_else(|| at.fault(format!("`{name}` writes {arg}, no whole local")))?;
                let address = (frame.address(local))
                    .ok_or_else(|| at.fault(format!("`{name}` writes {arg}, no local")))?;
                values.push(Value::pointer(address));
                written.push(local);
                continue;
            }
            match self.argument(body, frame, (arg, None), at)? {
                Passed::Word(value) => values.push(value),
                Passed::Bytes(bytes) => {
                    return Err(at.fault(format!(
                        "a value held as its {} bytes handed to `{name}` past the element ABI",
                        bytes.len()
                    )))
                }
            }
        }
        if let Some(effect) = effect {
            written.extend(written_through(frame, effect, (&values, modes), at)?);
        }
        let call = RuntimeCall::by_address(body, (name, effect), (args, modes), destination)?;
        let value = self.call_runtime(&call, effect, &values, at)?;
        for local in written {
            frame.set_written(local, true);
        }
        Ok(Passed::Word(value))
    }

    /// Calls the runtime entry point `name`, every parameter of which is one
    /// word, and hands back the non-null block address it returns.
    fn runtime_words(&mut self, name: &str, args: &[u64], at: &At) -> Result<u64, Trap> {
        let address = (self.invoke_words(name, args, true, at)?).unwrap_or_default();
        if address == 0 {
            return Err(at.fault(format!("`{name}` handed back no collection")));
        }
        Ok(address)
    }

    /// The length `place` holds: a collection's or a string's from its
    /// header, zero for one that holds no block, and a tuple held as its
    /// bytes its type's field count.
    pub(super) fn length(
        &self,
        body: &Body,
        frame: &Frame,
        place: &Place,
        at: &At,
    ) -> Result<Value, Trap> {
        let held = self.held(body, frame, place, at)?;
        let length = match body.value_layout(&held.ty.kind) {
            Some(layout) => layout.fields.len() as u64,
            None => {
                let word = length_word(&held.ty.kind)
                    .ok_or_else(|| at.fault(format!("a length of a `{}`", held.ty.kind)))?;
                let block = self.read_address_at(&held, at)?;
                match block {
                    0 => 0,
                    // SAFETY: a live block of this type starts with its header.
                    block => unsafe { header_word(block, word) },
                }
            }
        };
        Ok(Value::Int {
            bits: u128::from(length),
            width: Width {
                bits: POINTER * 8,
                signed: true,
            },
        })
    }

    /// Where element `index` of the list, array or tuple `collection`, of type `ty`
    /// and held at `address`, is held, and the element's type: the slot the
    /// header's data pointer and the slot width reach, once the index is
    /// checked against the header's length. The element's type is the one
    /// `ty` names, or, where `ty` is written without its arguments (a
    /// collection method's receiver), `reached`, the type the place types or
    /// the reader give the element, else the value word codegen reads it as.
    pub(super) fn element_address(
        &self,
        body: &Body,
        frame: &Frame,
        (collection, address, ty, reached): (&Place, u64, &Type, Option<Type>),
        index: Local,
        at: &At,
    ) -> Result<(u64, Type), Trap> {
        if let TypeKind::Tuple(elements) = &ty.kind {
            return self.tuple_element_address(body, frame, (address, ty, elements), index, at);
        }
        let element = match (element_types(&ty.kind).first(), reached) {
            (Some(Some(element)), _) => (*element).clone(),
            (Some(None) | None, Some(reached)) => reached,
            (Some(None) | None, None) => Type::new(TypeKind::RawPtr, ty.span),
        };
        let header = self.header_at(address, ty, at)?;
        self.check_header_unchanged(frame, collection, &header, at)?;
        let position = self.index_value(body, frame, index, at)?;
        if position >= header.length {
            return Err(index_out_of_bounds(position, ty, header.length, at));
        }
        let width = slot_width(body, &element.kind);
        if header.slot != width {
            return Err(at.fault(format!(
                "a `{}` whose header holds slots of {} bytes, where the element layout gives \
                 {width}",
                ty.kind, header.slot
            )));
        }
        Ok((slot_address(header.data, (position, width), at)?, element))
    }

    /// Where element `index` of the tuple of type `ty` held at `address`, whose
    /// elements are `elements`, is held, and its type: the field the index
    /// picks, once it is checked against their count.
    fn tuple_element_address(
        &self,
        body: &Body,
        frame: &Frame,
        (address, ty, elements): (u64, &Type, &[TypeArgument]),
        index: Local,
        at: &At,
    ) -> Result<(u64, Type), Trap> {
        let position = self.index_value(body, frame, index, at)?;
        let picked = usize::try_from(position).unwrap_or(usize::MAX);
        let Some(element) = elements.get(picked) else {
            return Err(index_out_of_bounds(position, ty, elements.len() as u64, at));
        };
        let element = type_argument(element)
            .ok_or_else(|| at.fault(format!("element {picked} of a `{}` is no type", ty.kind)))?;
        let held = self.field_address(body, (address, ty), picked, at)?;
        Ok((held, element))
    }

    /// The header of the list or array of type `ty` whose word is held at
    /// `address`: its data pointer, length and slot width, all zero when it
    /// holds no block.
    fn header_at(&self, address: u64, ty: &Type, at: &At) -> Result<Header, Trap> {
        let (data, length, slot) = match ty.kind.as_builtin_collection() {
            Some(BuiltinCollectionKind::List) => {
                (abi::LIST_DATA, abi::LIST_LEN, abi::LIST_SLOT_SIZE)
            }
            Some(BuiltinCollectionKind::Array) => {
                (abi::ARRAY_DATA, abi::ARRAY_LEN, abi::ARRAY_SLOT_SIZE)
            }
            Some(BuiltinCollectionKind::Map | BuiltinCollectionKind::Set) | None => {
                return Err(at.unsupported(&format!("an index into a `{}`", ty.kind)))
            }
        };
        let held = super::places::Held {
            address,
            ty: ty.clone(),
        };
        let block = self.read_address_at(&held, at)?;
        if block == 0 {
            // A collection that holds no block is empty: its header reads as
            // zero, as the header codegen reads ahead of a loop does.
            return Ok(Header {
                data: 0,
                length: 0,
                slot: 0,
            });
        }
        // SAFETY: a live list or array block starts with its header.
        Ok(unsafe {
            Header {
                data: header_word(block, data),
                length: header_word(block, length),
                slot: header_word(block, slot),
            }
        })
    }

    /// Runs `read`: the header of its collection read once, ahead of the
    /// loop that is to leave it unchanged, so every index into it inside the
    /// loop can be checked to find the header as it was read.
    pub(super) fn read_header(
        &self,
        body: &Body,
        frame: &mut Frame,
        read: &HeaderRead,
        at: &At,
    ) -> Result<(), Trap> {
        let held = self.held(body, frame, &read.collection, at)?;
        let header = self.header_at(held.address, &held.ty, at)?;
        frame
            .header_reads
            .retain(|(earlier, _)| earlier.collection != read.collection);
        frame.header_reads.push((read.clone(), header));
        Ok(())
    }

    /// Faults when an index into `collection` inside a loop its header was
    /// read once for finds `header` changed since: the compiled program
    /// would index through the header it read before the loop.
    fn check_header_unchanged(
        &self,
        frame: &Frame,
        collection: &Place,
        header: &Header,
        at: &At,
    ) -> Result<(), Trap> {
        let block = crate::mir::BasicBlock(at.block());
        let read = (frame.header_reads.iter())
            .find(|(read, _)| read.collection == *collection && read.blocks.contains(&block));
        match read {
            Some((read, earlier)) if earlier != header => Err(at.fault(format!(
                "the header of {} changed inside the loop at {}, which reads it once ahead of \
                 the loop: {earlier:?} then {header:?}",
                read.collection, read.header
            ))),
            Some(_) | None => Ok(()),
        }
    }

    /// The index `local` holds, as the unsigned word a bounds check compares.
    fn index_value(&self, body: &Body, frame: &Frame, local: Local, at: &At) -> Result<u64, Trap> {
        match self.read_place(body, frame, &Place::new(local), at)? {
            // A negative index is a huge unsigned one, out of every bound.
            Value::Int { bits, .. } => Ok(bits as u64),
            other => Err(at.fault(format!("an index of {other:?}"))),
        }
    }

    /// The block address the counted word `held` names, checked live.
    fn read_address_at(&self, held: &super::places::Held, at: &At) -> Result<u64, Trap> {
        // SAFETY: `held` names the word of a counted value of its type.
        match unsafe { frame::load(held.address, &held.ty.kind, true) } {
            Value::Addr(0) => Ok(0),
            Value::Addr(block) => {
                (self.heap.check_known_live(block)).map_err(|fault| heap_trap(fault, at))?;
                Ok(block)
            }
            other => Err(at.fault(format!("a `{}` holding {other:?}", held.ty.kind))),
        }
    }

    /// Frees the collection at `address` by `plan`, as codegen's release of
    /// it does: each counted element, or each counted value of a map's
    /// occupied entries, released by its own plan first, then the runtime
    /// entry point that frees the collection, which releases what its
    /// callbacks release. An array's release callback is cleared first, so
    /// the free does not release its elements a second time.
    pub(super) fn release_collection(
        &mut self,
        body: &Body,
        plan: &ReleasePlan,
        address: u64,
        at: &At,
    ) -> Result<(), Trap> {
        let entry = match plan {
            ReleasePlan::Map { counted_value } => {
                if let Some(value) = counted_value {
                    self.release_map_values(body, &value.kind, address, at)?;
                }
                rt::MAP_FREE
            }
            ReleasePlan::Set => rt::SET_FREE,
            ReleasePlan::List { counted_element } => {
                if let Some(element) = counted_element {
                    self.release_elements(body, &element.kind, address, at)?;
                }
                rt::LIST_FREE
            }
            ReleasePlan::Array { counted_element } => {
                if let Some(element) = counted_element {
                    self.release_elements(body, &element.kind, address, at)?;
                    // SAFETY: a live array block's header holds its release
                    // callback word.
                    unsafe { store_header_word(address, abi::ARRAY_DROP, 0) };
                }
                rt::ARRAY_FREE
            }
            ReleasePlan::Tuple { .. }
            | ReleasePlan::Optional { .. }
            | ReleasePlan::String
            | ReleasePlan::Named { .. }
            | ReleasePlan::Closure
            | ReleasePlan::Inline { .. }
            | ReleasePlan::Block => {
                return Err(at.fault(format!("{plan:?} planned for a collection")))
            }
        };
        self.invoke_words(entry, &[address], false, at)?;
        self.heap.freed(address);
        Ok(())
    }

    /// Releases each counted element of the list or array at `address`, of
    /// `kind`, out of its slot, as codegen's release loop does.
    fn release_elements(
        &mut self,
        body: &Body,
        kind: &TypeKind,
        address: u64,
        at: &At,
    ) -> Result<(), Trap> {
        // SAFETY: a live list or array block starts with its data pointer and
        // its length, the two headers sharing those words.
        let (data, length) = unsafe {
            (
                header_word(address, abi::LIST_DATA),
                header_word(address, abi::ELEMENTS_LEN),
            )
        };
        let width = slot_width(body, kind);
        for position in 0..length {
            let address = slot_address(data, (position, width), at)?;
            self.release_member(body, kind, address, at)?;
        }
        Ok(())
    }

    /// Releases the counted value, of `kind`, of each occupied entry of the
    /// map at `address`, as codegen's release loop does.
    fn release_map_values(
        &mut self,
        body: &Body,
        kind: &TypeKind,
        address: u64,
        at: &At,
    ) -> Result<(), Trap> {
        // SAFETY: a live map block starts with its header.
        let (states, values, capacity) = unsafe {
            (
                header_word(address, abi::MAP_STATES),
                header_word(address, abi::MAP_VALUES),
                header_word(address, abi::MAP_CAPACITY),
            )
        };
        let width = slot_width(body, kind);
        for slot in 0..capacity {
            let state = slot_address(states, (slot, 1), at)?;
            // SAFETY: the states array holds one byte per slot of the map,
            // and this one was checked to lie where memory can.
            if unsafe { std::ptr::read(state as *const u8) } & abi::MAP_SLOT_OCCUPIED != 0 {
                let value = slot_address(values, (slot, width), at)?;
                self.release_member(body, kind, value, at)?;
            }
        }
        Ok(())
    }
}

/// A list's or an array's header: its data pointer, length and slot width.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Header {
    data: u64,
    length: u64,
    slot: u64,
}

/// The address of slot `position` of the slots `width` bytes wide starting
/// at `data`, a word the runtime wrote into a header; a fault naming the
/// address when the arithmetic overflows or the slot lies where no memory
/// can.
fn slot_address(data: u64, (position, width): (u64, u64), at: &At) -> Result<u64, Trap> {
    let overflow = HeapFault::NotABlock {
        address: data,
        why: Misplaced::UpperHalf,
    };
    let address = (position.checked_mul(width).ok_or(overflow))
        .and_then(|offset| offset_into(data, offset))
        .map_err(|fault| heap_trap(fault, at))?;
    check_span(address, width).map_err(|fault| heap_trap(fault, at))?;
    Ok(address)
}

/// Whether the call of `func` hands the runtime an element by address, or
/// any argument passed `out` (`modes`): a call of a runtime entry point the
/// element ABI spelled.
pub(super) fn passes_by_address(func: &Operand, modes: &[ArgMode]) -> bool {
    let Operand::Function(function) = func else {
        return false;
    };
    if function.symbol.runtime_name().is_none() {
        return false;
    }
    let Some(effect) = function.symbol.runtime_effect() else {
        return modes.contains(&ArgMode::Out);
    };
    !effect.element_positions().is_empty()
        || effect.returns_element_value()
        || modes.contains(&ArgMode::Out)
}

/// The locals of `frame` whose bytes the call of the entry point doing
/// `effect`, handed `values` under `modes` as the element ABI spelled them,
/// writes through the address of those bytes: an element it overwrites and
/// the storage an element result lands in, each held as its bytes and so
/// handed as its address rather than passed `out`.
fn written_through(
    frame: &Frame,
    effect: &RuntimeEffect,
    (values, modes): (&[Value], &[ArgMode]),
    at: &At,
) -> Result<Vec<Local>, Trap> {
    let declared = declared_positions(effect, values.len());
    let overwritten = (declared.iter().enumerate())
        .filter(|(_, position)| position.is_some_and(|position| effect.overwrites(position)))
        .map(|(index, _)| index);
    let storage = (values.len().checked_sub(2)).filter(|_| effect.returns_element_value());
    (overwritten.chain(storage))
        .filter(|&index| modes.get(index) != Some(&ArgMode::Out))
        .map(|index| {
            let address = values.get(index).map_or(0, |value| value.word());
            frame.local_at(address).ok_or_else(|| {
                at.fault(format!(
                    "the runtime writes an element through argument {index}, which holds no \
                     local's address"
                ))
            })
        })
        .collect()
}

/// The element types a collection type is written with, in order: a list's,
/// an array's or a set's element, a map's key and value. `None` for an
/// argument that names no type or is written optional (`T?`), which is held
/// as an optional.
fn element_types(kind: &TypeKind) -> Vec<Option<&Type>> {
    let arguments: Vec<&TypeArgument> = if let TypeKind::Custom(_, Some(args)) = kind {
        let count = match kind.as_builtin_collection() {
            Some(BuiltinCollectionKind::Map) => 2,
            Some(_) | None => 1,
        };
        args.iter().take(count).collect()
    } else if let TypeKind::List(element) | TypeKind::Set(element) | TypeKind::Array(element, _) =
        kind
    {
        vec![&**element]
    } else if let TypeKind::Map(key, value) = kind {
        vec![&**key, &**value]
    } else {
        Vec::new()
    };
    (arguments.into_iter())
        .map(|argument| match &argument.node {
            TypeArgKind::Type(ty, false) => Some(&**ty),
            TypeArgKind::Type(_, true) | TypeArgKind::Value(_) => None,
        })
        .collect()
}

/// Copies `bytes`, an element held as its bytes, into the slot of `slot`
/// bytes at `address`, as compiled code copies the element's layout into its
/// slot: the layout's size, the rest of the stride left as the runtime
/// allocated it.
fn store_element_bytes(bytes: &[u8], (address, slot): (u64, u64), at: &At) -> Result<(), Trap> {
    let size = u32::try_from(bytes.len())
        .ok()
        .filter(|&size| u64::from(size) <= slot)
        .ok_or_else(|| {
            at.fault(format!(
                "an element of {} bytes stored into a slot of {slot}",
                bytes.len()
            ))
        })?;
    // SAFETY: `address` names a slot of `slot` writable bytes, at least
    // `size`, and `bytes` is `size` bytes long.
    unsafe { frame::copy(bytes.as_ptr() as u64, address, size) };
    Ok(())
}

/// The width of one slot of a list or an array of `kind` elements, as an
/// index reads it: the element layout's stride for a value held as its
/// bytes, else the word the element is held in.
fn slot_width(body: &Body, kind: &TypeKind) -> u64 {
    match body.value_layout(kind) {
        Some(_) => element_layout(kind, body.layout_scope()).stride as u64,
        None => u64::from(word_of(kind).bytes(POINTER)),
    }
}

/// The width of one slot of a map or a set declared with `element`: the
/// element layout's stride, never narrower than a word, and a word where the
/// declaration names no element type.
fn declared_slot(body: &Body, element: Option<Option<&Type>>) -> u64 {
    let stride = (element.flatten()).map_or(0, |element| {
        element_layout(&element.kind, body.layout_scope()).stride
    });
    u64::try_from(stride)
        .unwrap_or_default()
        .max(u64::from(POINTER))
}

/// The header word a value of `kind` keeps its length in.
fn length_word(kind: &TypeKind) -> Option<usize> {
    match kind.as_builtin_collection() {
        Some(BuiltinCollectionKind::Map) => Some(abi::MAP_LEN),
        Some(BuiltinCollectionKind::Set) => Some(abi::SET_LEN),
        Some(BuiltinCollectionKind::List | BuiltinCollectionKind::Array) => Some(abi::ELEMENTS_LEN),
        None if *kind == TypeKind::String => Some(abi::STRING_LEN),
        None => None,
    }
}

/// Writes `word` into word `index` of the header at `block`.
///
/// # Safety
///
/// `block` is the payload of a live block whose header holds word `index`.
unsafe fn store_header_word(block: u64, index: usize, word: u64) {
    // SAFETY: as the caller states.
    unsafe {
        std::ptr::write(
            (block as usize + index * POINTER as usize) as *mut u64,
            word,
        )
    };
}

/// The fault of an index `position` that reaches past the `length` elements of
/// a value of type `ty`.
fn index_out_of_bounds(position: u64, ty: &Type, length: u64, at: &At) -> Trap {
    at.fault(format!(
        "{}: index {} of a `{}` of length {length}",
        GpuFault::IndexOutOfBounds.sentence(),
        position as i64,
        type_text(&ty.kind),
    ))
}

/// Word `index` of the header at `block`.
///
/// # Safety
///
/// `block` is the payload of a live block whose header holds word `index`.
pub(super) unsafe fn header_word(block: u64, index: usize) -> u64 {
    // SAFETY: as the caller states.
    unsafe { std::ptr::read((block as usize + index * POINTER as usize) as *const u64) }
}
