// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Aggregates held in a counted block of their own: built as codegen builds
//! them, released as their type's drop thunk releases them.
//!
//! A block is the runtime's (`miri_rt_block_alloc`), its count set to one
//! and its payload placed past the two-word header, every member stored at
//! the offset the MIR layout gives it: a class's after its vtable word, a
//! tuple's after its element count, an enum's in its columns, an optional's
//! payload at the start of its box. The interpreter builds no vtable, so a
//! class's vtable word is null; it remembers instead the type each block was
//! built as, and a release follows that type, as a release through the
//! vtable follows the instance's own class.
//!
//! Releasing a block runs what the type's drop plan names (`type_facts`):
//! the `fn drop(self)` hook first, then a release of each counted member,
//! then the block's free.
//!
//! Each block is reported to the runtime when it is allocated and before it
//! is freed, as compiled code reports the blocks it lays out. The runtime's
//! heap guard keeps the record of a freed block by its address, so a block
//! placed there unreported would read as the freed one, and its leak check
//! counts the blocks reported.

use super::frame::{self, Frame, POINTER};
use super::heap::{check_span, header_of, offset_into};
use super::integer::Width;
use super::machine::{heap_trap, At, Machine, Passed, Trap};
use super::scalar::Value;
use super::values;
use crate::ast::types::{Type, TypeKind};
use crate::mir::type_facts::payload_layout::{
    aggregate_layout, class_payload_layout, enum_payload_field_kind, enum_payload_layout,
    field_layout, word_of, Member, Word,
};
use crate::mir::type_facts::{
    release_steps, slot_release, DroppedMembers, ReleasePlan, SlotRelease, TypeDefinition,
};
use crate::mir::{AggregateKind, Body, FilledFields, Operand};
use crate::runtime_fns::rt;

/// The bytes of a block's header ahead of its payload: its size word and
/// its count.
const HEADER: u64 = 2 * POINTER as u64;

/// Where each member of a block's payload goes, and the payload's size.
struct Placement {
    members: Vec<(u64, Member)>,
    size: u32,
    /// A word the payload starts with: a tuple's element count.
    count_word: Option<u64>,
}

impl Machine<'_> {
    /// Builds the aggregate `kind` of `operands` into a counted block of its
    /// own, for a destination of type `destination`, and hands back the
    /// block's address.
    pub(super) fn build_block(
        &mut self,
        body: &Body,
        frame: &Frame,
        (kind, operands): (&AggregateKind, &[Operand]),
        destination: &Type,
        at: &At,
    ) -> Result<Value, Trap> {
        if let AggregateKind::Array
        | AggregateKind::List
        | AggregateKind::Set
        | AggregateKind::Map = kind
        {
            return self.build_collection(body, frame, (kind, operands), destination, at);
        }
        if let AggregateKind::Closure(closure, _) = kind {
            return self.build_closure(body, frame, (closure, operands), at);
        }
        if let AggregateKind::FormattedString = kind {
            return Err(at.unsupported(&format!(
                "{} built in a block of its own",
                super::machine::aggregate_name(kind)
            )));
        }
        let is_class = matches!(kind, AggregateKind::Class(..));
        if operands.is_empty() && !is_class {
            return Ok(Value::Addr(0));
        }
        // An optional held as its payload's own pointer has no box: `Some`
        // of a value is that value's word.
        if let (AggregateKind::Option(_), [payload]) = (kind, operands) {
            if crate::mir::option_layout::is_nullable_pointer_optional(
                &destination.kind,
                body.layout_scope(),
            ) {
                return self.operand(body, frame, payload, at);
            }
        }
        let (placement, built) = self.placement(body, frame, kind, operands, destination, at)?;
        let payload = self.allocate(placement.size, at)?;
        if let AggregateKind::Class(_, FilledFields::Only(_)) = kind {
            // SAFETY: the block just allocated holds `size` payload bytes.
            unsafe { std::ptr::write_bytes(payload as *mut u8, 0, placement.size as usize) };
        }
        if let Some(count) = placement.count_word {
            // SAFETY: the payload's first word is inside the block just allocated.
            unsafe {
                frame::store(
                    payload,
                    &TypeKind::Int,
                    Value::Int {
                        bits: u128::from(count),
                        width: word_width(),
                    },
                )
            };
        }
        for ((offset, member), operand) in placement.members.iter().zip(operands) {
            self.store_into(body, frame, (payload + offset, member), operand, at)?;
        }
        self.built.insert(payload, built);
        Ok(Value::Addr(payload))
    }

    /// Where the members of the aggregate `kind` go, and the type it builds.
    fn placement(
        &self,
        body: &Body,
        frame: &Frame,
        kind: &AggregateKind,
        operands: &[Operand],
        destination: &Type,
        at: &At,
    ) -> Result<(Placement, Type), Trap> {
        let scope = body.layout_scope();
        let placed = |fields: Vec<(i32, Member)>, size: u32| Placement {
            members: fields
                .into_iter()
                .map(|(offset, member)| (offset as u64, member))
                .collect(),
            size,
            count_word: None,
        };
        match kind {
            AggregateKind::Class(ty, filled) => {
                let TypeKind::Custom(name, args) = &ty.kind else {
                    return Err(at.fault(format!("a class built as `{}`", ty.kind)));
                };
                let layout = class_payload_layout(name, args.as_deref(), scope, POINTER);
                let fields = (0..operands.len())
                    .map(|operand| layout.fields.get(filled.field(operand)?).cloned())
                    .collect::<Option<Vec<_>>>()
                    .ok_or_else(|| at.fault(format!("`{}` has fewer fields", ty.kind)))?;
                Ok((placed(fields, layout.size), ty.clone()))
            }
            AggregateKind::Struct(ty) | AggregateKind::Tuple(ty) => {
                let layout = (aggregate_layout(&ty.kind, scope, POINTER))
                    .ok_or_else(|| at.fault(format!("`{}` has no payload layout", ty.kind)))?;
                let mut placement = placed(layout.fields, layout.size);
                if matches!(kind, AggregateKind::Tuple(_)) {
                    placement.count_word = Some(operands.len() as u64);
                }
                Ok((placement, ty.clone()))
            }
            AggregateKind::Enum(name, variant) => {
                let placement =
                    self.enum_placement(body, frame, (name, variant), operands, destination, at)?;
                Ok((placement, destination.clone()))
            }
            AggregateKind::Option(ty) => {
                let [operand] = operands else {
                    return Err(at.fault(format!(
                        "a boxed optional built of {} values",
                        operands.len()
                    )));
                };
                let payload = self.operand_type(body, frame, operand, at)?;
                let member = match body.value_layout(&payload.kind) {
                    Some(layout) => Member::Inline(layout),
                    None => Member::Word(word_of(&payload.kind)),
                };
                let size = frame::size_of(body, &payload.kind).max(POINTER);
                Ok((
                    Placement {
                        members: vec![(0, member)],
                        size,
                        count_word: None,
                    },
                    ty.clone(),
                ))
            }
            AggregateKind::Array
            | AggregateKind::List
            | AggregateKind::Set
            | AggregateKind::Map
            | AggregateKind::FormattedString
            | AggregateKind::Closure(..) => Err(at.unsupported(&format!(
                "{} built in a block of its own",
                super::machine::aggregate_name(kind)
            ))),
        }
    }

    /// Where the members of the enum value `name` built of `operands` go:
    /// in the columns of the enum's layout at the destination's arguments.
    fn enum_placement(
        &self,
        body: &Body,
        frame: &Frame,
        (name, variant): (&str, &str),
        operands: &[Operand],
        destination: &Type,
        at: &At,
    ) -> Result<Placement, Trap> {
        let scope = body.layout_scope();
        let Some(TypeDefinition::Enum(enum_def)) = scope.definitions.get(name) else {
            return Err(at.fault(format!("`{name}` is built as an enum but is none")));
        };
        let args = if let TypeKind::Custom(_, args) = &destination.kind {
            args.clone()
        } else {
            None
        };
        let layout = enum_payload_layout(enum_def, args.as_deref(), scope, POINTER);
        let size = (layout.value_size(operands.len()))
            .ok_or_else(|| at.fault(format!("`{name}` is built with {} fields", operands.len())))?;
        let declared = enum_def.variants.get(variant).cloned().unwrap_or_default();
        let members = (layout.columns.iter())
            .zip(operands)
            .enumerate()
            .map(|(position, (column, operand))| {
                // The tag is the operand's own word; a payload is held as
                // the enum declares it at the destination's arguments.
                let member = match position
                    .checked_sub(1)
                    .and_then(|field| declared.get(field))
                {
                    Some(field) => {
                        let kind = enum_payload_field_kind(enum_def, &field.kind, args.as_deref());
                        match body.value_layout(&kind) {
                            Some(layout) => Member::Inline(layout),
                            None => Member::Word(word_of(&kind)),
                        }
                    }
                    None => Member::Word(self.operand_word(body, frame, operand, at)?),
                };
                Ok((column.offset as u64, member))
            })
            .collect::<Result<_, Trap>>()?;
        Ok(Placement {
            members,
            size,
            count_word: None,
        })
    }

    /// The word an operand of an enum column is held in: its own type's.
    fn operand_word(
        &self,
        body: &Body,
        frame: &Frame,
        operand: &Operand,
        at: &At,
    ) -> Result<Word, Trap> {
        Ok(word_of(&self.operand_type(body, frame, operand, at)?.kind))
    }

    /// The type `operand` reads.
    fn operand_type(
        &self,
        body: &Body,
        frame: &Frame,
        operand: &Operand,
        at: &At,
    ) -> Result<Type, Trap> {
        match operand {
            Operand::Copy(place) | Operand::Move(place) => {
                Ok(self.held(body, frame, place, at)?.ty)
            }
            Operand::Constant(constant) => Ok(constant.ty.clone()),
            Operand::Function(function) => Ok(function.ty.clone()),
        }
    }

    /// Stores `operand` into the member held at `address`.
    pub(super) fn store_into(
        &mut self,
        body: &Body,
        frame: &Frame,
        (address, member): (u64, &Member),
        operand: &Operand,
        at: &At,
    ) -> Result<(), Trap> {
        match member {
            Member::Inline(layout) => {
                if values::is_absent(operand) {
                    // SAFETY: the member spans `layout.size` bytes of the block.
                    unsafe { values::clear(address, layout.size) };
                    return Ok(());
                }
                let (Operand::Copy(source) | Operand::Move(source)) = operand else {
                    return Err(at.fault(format!("{operand:?} names no value held as its bytes")));
                };
                let bytes = self.place_bytes(body, frame, source, at)?;
                // SAFETY: the member spans `layout.size` bytes of the block.
                unsafe {
                    frame::copy(
                        bytes.as_ptr() as u64,
                        address,
                        layout.size.min(bytes.len() as u32),
                    )
                };
                Ok(())
            }
            Member::Word(word) => {
                let value = match self.argument(body, frame, (operand, None), at)? {
                    Passed::Word(value) => value,
                    Passed::Bytes(_) => {
                        return Err(at.fault("a value held as its bytes stored into a word"))
                    }
                };
                // SAFETY: the member is a word of the block's payload.
                unsafe { frame::store(address, &word_kind(*word), converted(value, *word)) };
                Ok(())
            }
        }
    }

    /// A new block of `size` payload bytes from the runtime, its count one,
    /// recorded in the shadow: its payload's address.
    pub(super) fn allocate(&mut self, size: u32, at: &At) -> Result<u64, Trap> {
        let runtime = (self.runtime.as_mut()).ok_or_else(|| {
            Trap::Unsupported(format!(
                "`{}`: the run reaches no runtime library",
                rt::BLOCK_ALLOC
            ))
        })?;
        let header = (runtime.call_words(rt::BLOCK_ALLOC, &[u64::from(size) + HEADER], true))
            .map_err(|why| at.fault(why))?
            .ok_or_else(|| at.fault("the block allocation handed back nothing"))?;
        if header == 0 {
            return Err(at.fault("the runtime refused a block of memory"));
        }
        let payload = handed_payload(header, size, at)?;
        (self.heap.allocated_sized(payload, size)).map_err(|fault| heap_trap(fault, at))?;
        self.invoke_words(rt::CLASS_ALLOC_TRACK, &[header], false, at)?;
        // SAFETY: the count word follows the size word in the block just
        // allocated, which was checked to lie where memory can, so the
        // addition cannot overflow.
        unsafe {
            frame::store(
                header + u64::from(POINTER),
                &TypeKind::Int,
                Value::Int {
                    bits: 1,
                    width: word_width(),
                },
            )
        };
        Ok(payload)
    }

    /// Releases the block at `address`, a value of `kind` whose last
    /// reference went, by `plan`.
    pub(super) fn release_block(
        &mut self,
        body: &Body,
        kind: &TypeKind,
        plan: ReleasePlan,
        address: u64,
        at: &At,
    ) -> Result<(), Trap> {
        match plan {
            ReleasePlan::Named { name, args } => {
                let args = instance_arguments(args.as_deref(), body);
                let (name, args) = match self.built.get(&address).map(|ty| ty.kind.clone()) {
                    Some(TypeKind::Custom(built, built_args)) => {
                        (built, instance_arguments(built_args.as_deref(), body))
                    }
                    Some(_) | None => (name, args),
                };
                self.release_named(body, (&name, args.as_deref()), address, at)?;
            }
            ReleasePlan::Tuple { counted } => {
                for slot in counted {
                    let (offset, _) = field_layout(kind, slot.index, body.layout_scope(), POINTER)
                        .map_err(|why| at.fault(why))?;
                    let member = member_address(address, offset, at)?;
                    self.release_member(body, &slot.ty.kind, member, at)?;
                }
            }
            ReleasePlan::Optional {
                payload,
                payload_counted,
            } => {
                // An optional held as its payload's own pointer has no box:
                // the block whose count went is the payload's.
                if crate::mir::option_layout::is_nullable_pointer_optional(
                    kind,
                    body.layout_scope(),
                ) {
                    return self.free(body, &payload.kind, address, at);
                }
                if payload_counted {
                    self.release_member(body, &payload.kind, address, at)?;
                }
            }
            ReleasePlan::Block => {}
            ReleasePlan::String
            | ReleasePlan::Map { .. }
            | ReleasePlan::Set
            | ReleasePlan::List { .. }
            | ReleasePlan::Array { .. }
            | ReleasePlan::Closure
            | ReleasePlan::Inline { .. } => {
                return Err(at.unsupported(&format!("the release of a `{kind}`")))
            }
        }
        self.free_block(address, at)
    }

    /// Runs the drop hook of a `name` value at `args` held at `address`,
    /// then releases its counted members.
    fn release_named(
        &mut self,
        body: &Body,
        (name, args): (&str, Option<&[Type]>),
        address: u64,
        at: &At,
    ) -> Result<(), Trap> {
        let (hook, members) = release_steps(body.layout_scope(), name, args);
        if let Some(hook) = hook {
            (self.heap.hold_for_hook(address)).map_err(|fault| heap_trap(fault, at))?;
            self.run_hook(&hook.link_name(), address)?;
        }
        let owner = TypeKind::Custom(
            name.to_string(),
            args.map(|args| crate::ast::type_arguments::type_arguments(args.iter().cloned())),
        );
        match members {
            DroppedMembers::Fields(fields) => {
                for slot in fields {
                    let (offset, _) =
                        field_layout(&owner, slot.index, body.layout_scope(), POINTER)
                            .map_err(|why| at.fault(why))?;
                    let member = member_address(address, offset, at)?;
                    self.release_member(body, &slot.ty.kind, member, at)?;
                }
            }
            DroppedMembers::Variants(variants) => {
                // SAFETY: an enum's first column is its tag word.
                let tag = unsafe { frame::load(address, &TypeKind::Int, false) };
                let Some(Some(tag)) = tag.integer().map(|tag| usize::try_from(tag).ok()) else {
                    return Err(at.fault(format!("a `{name}` whose tag is no variant")));
                };
                for (discriminant, slots) in variants {
                    if discriminant != tag {
                        continue;
                    }
                    for slot in slots {
                        let (offset, _) =
                            field_layout(&owner, slot.index + 1, body.layout_scope(), POINTER)
                                .map_err(|why| at.fault(why))?;
                        let member = member_address(address, offset, at)?;
                        self.release_member(body, &slot.ty.kind, member, at)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Calls the drop hook `name` on the value at `address`; a hook body
    /// taking an allocator past `self` is handed the default one.
    fn run_hook(&mut self, name: &str, address: u64) -> Result<(), Trap> {
        let arity = self.arity(name).unwrap_or(1);
        let mut args = vec![Passed::Word(Value::Addr(address))];
        args.extend((1..arity).map(|_| {
            Passed::Word(Value::Int {
                bits: 0,
                width: word_width(),
            })
        }));
        self.call_passed(name, args).map(|_| ())
    }

    /// Releases what the counted member of type `kind` held at `address`
    /// holds: the block its word names, or the counted members of the bytes of
    /// a value held as them.
    pub(super) fn release_member(
        &mut self,
        body: &Body,
        kind: &TypeKind,
        address: u64,
        at: &At,
    ) -> Result<(), Trap> {
        match slot_release(kind, body.layout_scope()) {
            SlotRelease::Members => return self.release_members(body, kind, address, at),
            SlotRelease::Word | SlotRelease::Nothing => {}
        }
        // SAFETY: the member is a counted word of a live block's payload.
        let Value::Addr(block) = (unsafe { frame::load(address, kind, true) }) else {
            return Ok(());
        };
        if self
            .heap
            .release(block)
            .map_err(|fault| heap_trap(fault, at))?
        {
            self.free(body, kind, block, at)?;
        }
        Ok(())
    }

    /// Frees the block whose payload is at `address`.
    pub(super) fn free_block(&mut self, address: u64, at: &At) -> Result<(), Trap> {
        let header = header_of(address, HEADER).map_err(|fault| heap_trap(fault, at))?;
        self.invoke_words(rt::CLASS_FREE_TRACK, &[header], false, at)?;
        self.invoke_words(rt::BLOCK_FREE, &[header], false, at)?;
        self.heap.freed(address);
        self.built.remove(&address);
        Ok(())
    }
}

/// The address of the member at `offset`, as the MIR layout gives it, in the
/// block at `block`.
fn member_address(block: u64, offset: i32, at: &At) -> Result<u64, Trap> {
    let offset =
        u64::try_from(offset).map_err(|_| at.fault(format!("a member at offset {offset}")))?;
    offset_into(block, offset).map_err(|fault| heap_trap(fault, at))
}

/// The payload address of the block of `size` payload bytes whose header
/// the runtime handed back at `header`; a fault naming the address when the
/// header and payload do not lie wholly where memory can.
fn handed_payload(header: u64, size: u32, at: &At) -> Result<u64, Trap> {
    check_span(header, HEADER + u64::from(size)).map_err(|fault| heap_trap(fault, at))?;
    offset_into(header, HEADER).map_err(|fault| heap_trap(fault, at))
}

/// The width of a pointer-sized integer word.
fn word_width() -> Width {
    Width {
        bits: POINTER * 8,
        signed: true,
    }
}

/// A type a value of `word` is stored at.
fn word_kind(word: Word) -> TypeKind {
    match word {
        Word::Int(1) => TypeKind::U8,
        Word::Int(2) => TypeKind::U16,
        Word::Int(4) => TypeKind::U32,
        Word::Int(16) => TypeKind::U128,
        Word::Int(_) => TypeKind::U64,
        Word::Float(4) => TypeKind::F32,
        Word::Float(_) => TypeKind::F64,
        Word::Pointer => TypeKind::RawPtr,
    }
}

/// `value` converted to the word it is stored in: a float to the word's
/// width, anything else as its bits.
pub(super) fn converted(value: Value, word: Word) -> Value {
    match (value, word) {
        (Value::F64(x), Word::Float(4)) => Value::F32(x as f32),
        (Value::F32(x), Word::Float(8)) => Value::F64(f64::from(x)),
        (Value::Int { .. }, Word::Int(_) | Word::Pointer) => {
            // Widened by its own sign, or cut, as codegen converts a member.
            value.cast(&word_kind(word)).unwrap_or(value)
        }
        (value, _) => value,
    }
}

/// The arguments a `name<args>` value is released at, read as codegen reads
/// them to choose its drop thunk: a value argument kept as the instantiation's
/// own, so a field spelled in a type parameter is found at its argument.
fn instance_arguments(
    args: Option<&[crate::ast::type_arguments::TypeArgument]>,
    body: &Body,
) -> Option<Vec<Type>> {
    let args = args?;
    let definitions = body.rc_classifier.definitions();
    crate::mir::instantiation::monomorphized_arguments(args, args.len(), definitions)
        .or_else(|| crate::mir::instantiation::type_arguments(args))
}
