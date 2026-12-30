// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A storage buffer of structs holding a `bool` or an enum without payloads,
//! read and written through a view of the buffer as 32-bit words.
//!
//! WGSL holds no `bool` in a storage buffer and no integer narrower than 32
//! bits, while the host keeps a `bool` in one byte and an enum in its tag's
//! eight ([`buffer_element_layout`](crate::ast::gpu_buffer_layout::buffer_element_layout)),
//! and the upload and the readback copy the element's bytes as they are. So
//! the buffer is declared as an array of words, and a kernel reaches a value
//! of an element through an accessor function the module declares once per
//! buffer and path: a read takes each lane out of its word (a `bool` by
//! shift and mask, a number by bitcast, an enum's tag from its low word), and
//! a write puts each lane back into its word, leaving the word's other bytes
//! as they were.
//!
//! The race check proves that no element one thread writes is reached by
//! another thread of the launch. Where elements are spaced by a multiple of
//! four bytes, every word belongs to one element, so a thread's read-modify-
//! write of a word reaches nobody else's bytes and is a plain one. Where they
//! are not, neighbouring elements share a word, and a buffer the kernel
//! writes is declared of atomic words: a `bool` is written by clearing its
//! byte with `atomicAnd` and setting it with `atomicOr`, each of which leaves
//! every other byte of the word to the thread writing it. Such an element
//! holds nothing but `bool`s, since any wider lane aligns the element to four
//! bytes.

use crate::ast::gpu_buffer_layout::{
    BufferElementLayout, BufferLane, LaneValue, COMPONENT_NAMES, WORD_VIEW_BYTES,
};
use crate::ast::gpu_wire::{device_aggregate, device_vector, DeviceAggregate, DeviceScalar};
use crate::ast::type_arguments::argument_type_at;
use crate::ast::types::{vec_dim, TypeKind};
use crate::codegen::wgsl::aggregates::{held_typename, member_name, StructDeclarations};
use crate::error::CodegenError;
use crate::mir::{Body, PlaceElem};
use std::collections::HashMap;
use std::fmt::Write;
use std::rc::Rc;

/// How a kernel views one storage buffer of structs as words.
#[derive(Debug, Clone)]
pub(super) struct WordView {
    /// The layout of the buffer's element, as the host lays it out.
    layout: Rc<BufferElementLayout>,
    /// Whether the buffer is declared of atomic words: its elements share
    /// words and the kernel writes it.
    is_atomic: bool,
}

impl WordView {
    /// The view of a buffer whose element is laid out as `layout`, bound
    /// read-write when `read_write`; `None` when the element needs no word
    /// view.
    pub(super) fn of(layout: BufferElementLayout, read_write: bool) -> Option<Self> {
        layout.needs_word_view().then(|| WordView {
            is_atomic: read_write && layout.shares_words(),
            layout: Rc::new(layout),
        })
    }

    /// The element type the buffer is declared as an array of.
    pub(super) fn element_typename(&self) -> &'static str {
        if self.is_atomic {
            "atomic<u32>"
        } else {
            "u32"
        }
    }

    /// The bytes between consecutive elements.
    pub(super) fn stride(&self) -> u32 {
        self.layout.stride()
    }

    /// The lane `path` reaches in the element.
    fn lane(&self, path: &str) -> Result<&BufferLane, CodegenError> {
        (self.layout.lanes.iter())
            .find(|lane| lane.path == path)
            .ok_or_else(|| {
                CodegenError::Internal(format!(
                    "WGSL backend: no lane of a word-viewed buffer element is reached by '{path}'"
                ))
            })
    }

    /// The word holding the byte at `offset` in the element the accessor's
    /// `_element` index names, and the shift of that byte in the word, each
    /// an expression a shift or an index takes as it is: WGSL takes only a
    /// parenthesized expression to the right of a shift.
    fn word_of(&self, offset: u32) -> (String, String) {
        let stride = self.stride();
        if self.layout.shares_words() {
            let byte = format!("(_element * {stride}u + {offset}u)");
            return (format!("{byte} / 4u"), format!("(({byte} % 4u) * 8u)"));
        }
        let words = stride / WORD_VIEW_BYTES;
        let word = offset / WORD_VIEW_BYTES;
        let shift = (offset % WORD_VIEW_BYTES) * 8;
        (
            format!("_element * {words}u + {word}u"),
            format!("{shift}u"),
        )
    }
}

/// A value of an element of a word-viewed buffer: the buffer's binding, its
/// view, the fields and components reaching the value from the element,
/// joined by `.`, and the value's type.
pub(super) struct WordPlace<'v> {
    pub buffer: &'v str,
    pub view: &'v WordView,
    pub path: String,
    pub kind: TypeKind,
}

/// The fields and components `projection` reaches from an element of type
/// `element`, joined by `.`, and the type of the value it reaches. A field of
/// an enum without payloads is its discriminant, which is the value itself.
pub(super) fn element_path(
    body: &Body,
    element: TypeKind,
    projection: &[PlaceElem],
) -> Result<(String, TypeKind), CodegenError> {
    let mut path = String::new();
    let mut kind = element;
    for elem in projection {
        let PlaceElem::Field(index) = elem else {
            return Err(CodegenError::Internal(format!(
                "WGSL backend: the projection {elem:?} reaches into no value of a word-viewed \
                 buffer element"
            )));
        };
        let (name, member) = member_of(body, &kind, *index)?;
        if let Some(name) = name {
            if !path.is_empty() {
                path.push('.');
            }
            path.push_str(&name);
        }
        kind = member;
    }
    Ok((path, kind))
}

/// The name field `index` of a value of `kind` is reached by, and its type: a
/// vector's component, a struct's field, or, unnamed, an enum's
/// discriminant.
fn member_of(
    body: &Body,
    kind: &TypeKind,
    index: usize,
) -> Result<(Option<String>, TypeKind), CodegenError> {
    let refused = || {
        CodegenError::Internal(format!(
            "WGSL backend: field {index} of {kind} is no value of a word-viewed buffer element"
        ))
    };
    if let TypeKind::Custom(name, Some(args)) = kind {
        if vec_dim(name).is_some() {
            let component = argument_type_at(args, 0).ok_or_else(refused)?;
            let name = COMPONENT_NAMES.get(index).ok_or_else(refused)?;
            return Ok((Some((*name).to_string()), component.kind.clone()));
        }
    }
    match device_aggregate(kind, body.rc_classifier.definitions()) {
        Some(DeviceAggregate::Struct(fields)) => {
            let (name, member) = fields.get(index).ok_or_else(refused)?;
            Ok((Some((*name).to_string()), (*member).clone()))
        }
        Some(DeviceAggregate::Enum) => Ok((None, kind.clone())),
        Some(DeviceAggregate::Tuple(_)) | None => Err(refused()),
    }
}

/// The accessor functions a module's bodies read and write word-viewed
/// buffers through, each declared once.
#[derive(Default)]
pub(super) struct WordAccessors {
    /// The name of each accessor, by the buffer, path and direction it was
    /// declared for.
    names: HashMap<String, String>,
    /// The declarations, in the order they were first asked for.
    section: String,
}

impl WordAccessors {
    /// The module-scope declaration of every accessor; empty when the
    /// module reads no word-viewed buffer.
    pub(super) fn section(&self) -> &str {
        &self.section
    }

    /// The name of the function reading `place` out of the element its one
    /// `u32` argument indexes, declaring it when new.
    pub(super) fn load(
        &mut self,
        place: &WordPlace<'_>,
        body: &Body,
        structs: &mut StructDeclarations,
    ) -> Result<String, CodegenError> {
        let key = format!("load {} {}", place.buffer, place.path);
        if let Some(name) = self.names.get(&key) {
            return Ok(name.clone());
        }
        let name = format!("_word_load_{}", self.names.len());
        let builder = Builder { place, body };
        let value = builder.read(structs, &place.kind, &place.path)?;
        let typename = held_typename(body, structs, &place.kind)?;
        // Writing to a `String` cannot fail.
        let _ = writeln!(
            self.section,
            "fn {name}(_element: u32) -> {typename} {{\n    return {value};\n}}\n"
        );
        self.names.insert(key, name.clone());
        Ok(name)
    }

    /// The name of the function writing its second argument to `place` in
    /// the element its first, a `u32`, indexes, declaring it when new.
    pub(super) fn store(
        &mut self,
        place: &WordPlace<'_>,
        body: &Body,
        structs: &mut StructDeclarations,
    ) -> Result<String, CodegenError> {
        let key = format!("store {} {}", place.buffer, place.path);
        if let Some(name) = self.names.get(&key) {
            return Ok(name.clone());
        }
        let name = format!("_word_store_{}", self.names.len());
        let builder = Builder { place, body };
        let mut statements = String::new();
        builder.write(&mut statements, &place.kind, &place.path, "_value")?;
        let typename = held_typename(body, structs, &place.kind)?;
        // Writing to a `String` cannot fail.
        let _ = writeln!(
            self.section,
            "fn {name}(_element: u32, _value: {typename}) {{\n{statements}}}\n"
        );
        self.names.insert(key, name.clone());
        Ok(name)
    }
}

/// What an accessor of one word-viewed place is written from.
struct Builder<'b, 'v> {
    place: &'b WordPlace<'v>,
    body: &'b Body,
}

impl Builder<'_, '_> {
    /// The expression reading the value of type `kind` at `path`: a struct
    /// built of its fields, a vector of its components, or one lane.
    fn read(
        &self,
        structs: &mut StructDeclarations,
        kind: &TypeKind,
        path: &str,
    ) -> Result<String, CodegenError> {
        let parts = match self.parts_of(kind)? {
            Parts::Lane => return self.read_lane(self.place.view.lane(path)?),
            Parts::Members(members) => members,
        };
        let typename = held_typename(self.body, structs, kind)?;
        let mut values = Vec::with_capacity(parts.len());
        for part in &parts {
            values.push(self.read(structs, &part.kind, &joined(path, &part.name))?);
        }
        Ok(format!("{typename}({})", values.join(", ")))
    }

    /// Appends to `out` the statements writing `value`, of type `kind`, to
    /// `path`: each member of a struct or vector in turn, or one lane.
    fn write(
        &self,
        out: &mut String,
        kind: &TypeKind,
        path: &str,
        value: &str,
    ) -> Result<(), CodegenError> {
        let parts = match self.parts_of(kind)? {
            Parts::Lane => return self.write_lane(out, self.place.view.lane(path)?, value),
            Parts::Members(members) => members,
        };
        for part in &parts {
            let member = format!("{value}.{}", part.member);
            self.write(out, &part.kind, &joined(path, &part.name), &member)?;
        }
        Ok(())
    }

    /// What a value of `kind` is made of: the members of a struct or vector,
    /// each with its source name, its WGSL member name and its type, or, for
    /// a number, a `bool` or an enum, one lane.
    fn parts_of(&self, kind: &TypeKind) -> Result<Parts, CodegenError> {
        if let Some((dim, _)) = device_vector(kind) {
            let TypeKind::Custom(_, Some(args)) = kind else {
                return Err(no_component(kind));
            };
            let component = argument_type_at(args, 0).ok_or_else(|| no_component(kind))?;
            let members = (COMPONENT_NAMES.iter().take(usize::from(dim)))
                .map(|name| Part {
                    name: (*name).to_string(),
                    member: (*name).to_string(),
                    kind: component.kind.clone(),
                })
                .collect();
            return Ok(Parts::Members(members));
        }
        match device_aggregate(kind, self.body.rc_classifier.definitions()) {
            Some(aggregate @ DeviceAggregate::Struct(_)) => struct_parts(&aggregate),
            Some(DeviceAggregate::Enum) | None => Ok(Parts::Lane),
            Some(DeviceAggregate::Tuple(_)) => Err(CodegenError::Internal(format!(
                "WGSL backend: a word-viewed buffer element holds no tuple {kind}"
            ))),
        }
    }

    /// The expression reading `lane` out of its word.
    fn read_lane(&self, lane: &BufferLane) -> Result<String, CodegenError> {
        let view = self.place.view;
        let (word, shift) = view.word_of(lane.offset);
        let word = if view.is_atomic {
            format!("atomicLoad(&{}[{word}])", self.place.buffer)
        } else {
            format!("{}[{word}]", self.place.buffer)
        };
        Ok(match lane.value {
            LaneValue::Number(DeviceScalar::U32) => word,
            LaneValue::Number(DeviceScalar::I32) | LaneValue::EnumTag => {
                format!("bitcast<i32>({word})")
            }
            LaneValue::Number(DeviceScalar::F32) => format!("bitcast<f32>({word})"),
            LaneValue::Number(scalar @ (DeviceScalar::F16 | DeviceScalar::F64)) => {
                return Err(wide_lane(scalar));
            }
            LaneValue::Bool => format!("(({word} >> {shift}) & 0xffu) != 0u"),
        })
    }

    /// Appends to `out` the statements writing `value` to `lane`: a whole
    /// word for a number, both words of an enum's tag, the high one zero, and
    /// a `bool`'s byte by clearing and setting it in its word.
    fn write_lane(
        &self,
        out: &mut String,
        lane: &BufferLane,
        value: &str,
    ) -> Result<(), CodegenError> {
        let view = self.place.view;
        let buffer = self.place.buffer;
        let (word, shift) = view.word_of(lane.offset);
        let stored = match lane.value {
            LaneValue::Number(scalar @ (DeviceScalar::F16 | DeviceScalar::F64)) => {
                return Err(wide_lane(scalar));
            }
            LaneValue::Number(DeviceScalar::I32 | DeviceScalar::U32 | DeviceScalar::F32)
            | LaneValue::EnumTag => format!("bitcast<u32>({value})"),
            LaneValue::Bool => {
                let byte = format!("(select(0u, 1u, {value}) << {shift})");
                let cleared = format!("~(0xffu << {shift})");
                if view.is_atomic {
                    let _ = writeln!(out, "    atomicAnd(&{buffer}[{word}], {cleared});");
                    let _ = writeln!(out, "    atomicOr(&{buffer}[{word}], {byte});");
                } else {
                    let _ = writeln!(
                        out,
                        "    {buffer}[{word}] = ({buffer}[{word}] & {cleared}) | {byte};"
                    );
                }
                return Ok(());
            }
        };
        self.store_word(out, &word, &stored);
        if lane.value == LaneValue::EnumTag {
            let (high, _) = view.word_of(lane.offset + WORD_VIEW_BYTES);
            self.store_word(out, &high, "0u");
        }
        Ok(())
    }

    /// Appends to `out` the store of the whole word `word` as `value`.
    fn store_word(&self, out: &mut String, word: &str, value: &str) {
        let buffer = self.place.buffer;
        // Writing to a `String` cannot fail.
        let _ = if self.place.view.is_atomic {
            writeln!(out, "    atomicStore(&{buffer}[{word}], {value});")
        } else {
            writeln!(out, "    {buffer}[{word}] = {value};")
        };
    }
}

/// What a value of an element is made of.
enum Parts {
    /// One lane of the element.
    Lane,
    /// The members of a struct or vector, in order.
    Members(Vec<Part>),
}

/// One member of a struct or vector: the name a lane's path spells it with,
/// the name WGSL reads it by, and its type.
struct Part {
    name: String,
    member: String,
    kind: TypeKind,
}

/// The members of the struct `aggregate`.
fn struct_parts(aggregate: &DeviceAggregate<'_>) -> Result<Parts, CodegenError> {
    let DeviceAggregate::Struct(fields) = aggregate else {
        return Ok(Parts::Lane);
    };
    let mut members = Vec::with_capacity(fields.len());
    for (index, (name, kind)) in fields.iter().enumerate() {
        let member = member_name(aggregate, index).ok_or_else(|| {
            CodegenError::Internal(format!(
                "WGSL backend: the struct field '{name}' has no member"
            ))
        })?;
        members.push(Part {
            name: (*name).to_string(),
            member,
            kind: (*kind).clone(),
        });
    }
    Ok(Parts::Members(members))
}

/// The error for a lane wider or narrower than a word, which no word-viewed
/// element holds: the buffer layout admits only 32-bit numbers.
fn wide_lane(scalar: DeviceScalar) -> CodegenError {
    CodegenError::Internal(format!(
        "WGSL backend: a word-viewed buffer element holds an {} lane, which is no 32-bit word",
        scalar.name()
    ))
}

fn joined(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{prefix}.{name}")
    }
}

/// The error for a vector type spelled without its component.
fn no_component(kind: &TypeKind) -> CodegenError {
    CodegenError::Internal(format!("WGSL backend: the vector {kind} has no component"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::gpu_buffer_layout::BufferLane;

    fn lane(path: &str, value: LaneValue, offset: u32) -> BufferLane {
        BufferLane {
            path: path.to_string(),
            value,
            offset,
        }
    }

    fn view(lanes: Vec<BufferLane>, size: u32, align: u32, read_write: bool) -> WordView {
        let layout = BufferElementLayout { size, align, lanes };
        WordView::of(layout, read_write).unwrap_or_else(|| panic!("a word view"))
    }

    /// Elements a multiple of four bytes apart own their words: a lane's word
    /// and shift are constants past the element's first word.
    #[test]
    fn an_element_owning_its_words_reads_a_lane_at_a_constant_shift() {
        let view = view(
            vec![
                lane("held", LaneValue::Bool, 0),
                lane("presses", LaneValue::Number(DeviceScalar::I32), 4),
            ],
            8,
            4,
            true,
        );
        assert_eq!(view.element_typename(), "u32");
        assert_eq!(
            view.word_of(4),
            ("_element * 2u + 1u".to_string(), "0u".to_string())
        );
    }

    /// Elements one byte apart share words: a written buffer is declared of
    /// atomic words, and a lane's word and shift follow the element's byte.
    #[test]
    fn elements_sharing_words_are_atomic_where_written() {
        let lanes = || vec![lane("on", LaneValue::Bool, 0)];
        assert_eq!(view(lanes(), 1, 1, true).element_typename(), "atomic<u32>");
        assert_eq!(view(lanes(), 1, 1, false).element_typename(), "u32");
        assert_eq!(
            view(lanes(), 1, 1, true).word_of(0),
            (
                "(_element * 1u + 0u) / 4u".to_string(),
                "(((_element * 1u + 0u) % 4u) * 8u)".to_string()
            )
        );
    }

    #[test]
    fn an_element_of_numbers_needs_no_word_view() {
        let layout = BufferElementLayout {
            size: 4,
            align: 4,
            lanes: vec![lane("x", LaneValue::Number(DeviceScalar::F32), 0)],
        };
        assert!(WordView::of(layout, true).is_none());
    }
}
