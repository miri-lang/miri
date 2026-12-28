// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The WGSL types of a program's own values in a shader, each struct
//! declared once at module scope.
//!
//! Device code holds a struct and a tuple of device values by value, as
//! [`device_aggregate`] decides, and a shader declares each as a WGSL struct,
//! constructed, copied, passed and returned like any other value. An enum
//! without payloads is held as its discriminant, an `i32`, so `match` and `==`
//! read the value itself.
//!
//! A struct is known by the members it is declared with, not by the Miri type
//! it holds, the way a constant table is known by its value: two types of the
//! same members are one declaration, which no WGSL expression can tell apart,
//! and which the type checker has already kept apart. Each declaration is
//! numbered in the order a body first holds it (`_struct_0`, `_struct_1`, …).
//! Every name the emitter synthesizes begins with `_`, and no other begins
//! with `_struct_`, so a declaration meets no other module-scope name. A
//! struct's member keeps its field's source name where WGSL allows it
//! ([`source_identifier`]); a tuple's member is its position (`_0`, `_1`, …),
//! and so is a field whose name WGSL would spell as another field's.

use crate::ast::gpu_wire::{device_aggregate, is_fixed_array, DeviceAggregate};
use crate::ast::types::TypeKind;
use crate::codegen::wgsl::emitter::fixed_array_typename;
use crate::codegen::wgsl::identifiers::source_identifier;
use crate::codegen::wgsl::types::value_typename;
use crate::error::CodegenError;
use crate::mir::Body;
use std::collections::HashMap;
use std::fmt::Write;

/// The WGSL type an enum without payloads is held as: its discriminant.
const DISCRIMINANT_TYPENAME: &str = "i32";

/// The structs a module's bodies hold, each declared once.
#[derive(Default)]
pub(super) struct StructDeclarations {
    /// The number of each declaration, by the members it declares, numbered
    /// in the order it is first held.
    numbers: HashMap<String, usize>,
}

impl StructDeclarations {
    /// The name of the struct declaring `members`, declaring it when new.
    fn name_of(&mut self, members: String) -> String {
        let next = self.numbers.len();
        struct_name(*self.numbers.entry(members).or_insert(next))
    }

    /// The module-scope declaration of every struct, in the order each was
    /// first held; empty when the module holds none.
    pub(super) fn section(&self) -> String {
        let mut ordered: Vec<(&usize, &String)> = (self.numbers.iter())
            .map(|(members, number)| (number, members))
            .collect();
        ordered.sort_unstable_by_key(|(number, _)| **number);
        let mut section = String::new();
        for (number, members) in ordered {
            // Writing to a `String` cannot fail.
            let _ = writeln!(section, "struct {} {{\n{members}}}\n", struct_name(*number));
        }
        section
    }
}

fn struct_name(number: usize) -> String {
    format!("_struct_{number}")
}

/// The WGSL type the device holds a value of `kind` in, in `body`: the struct
/// declared for a struct or tuple, an enum's discriminant, a fixed-size
/// array's `array<T, N>`, else the scalar or vector [`value_typename`] names.
pub(super) fn held_typename(
    body: &Body,
    structs: &mut StructDeclarations,
    kind: &TypeKind,
) -> Result<String, CodegenError> {
    match device_aggregate(kind, body.rc_classifier.definitions()) {
        Some(DeviceAggregate::Enum) => Ok(DISCRIMINANT_TYPENAME.to_string()),
        Some(aggregate) => {
            let mut members = String::new();
            for index in 0..member_count(&aggregate) {
                let (Some(name), Some(member)) = (
                    member_name(&aggregate, index),
                    member_kind(&aggregate, index),
                ) else {
                    continue;
                };
                let typename = held_typename(body, structs, member)?;
                // Writing to a `String` cannot fail.
                let _ = writeln!(members, "    {name}: {typename},");
            }
            Ok(structs.name_of(members))
        }
        None if is_fixed_array(kind) => fixed_array_typename(kind),
        None => value_typename(kind),
    }
}

/// How many members `aggregate` declares; none for an enum, whose value is
/// its discriminant.
fn member_count(aggregate: &DeviceAggregate<'_>) -> usize {
    match aggregate {
        DeviceAggregate::Struct(fields) => fields.len(),
        DeviceAggregate::Tuple(elements) => elements.len(),
        DeviceAggregate::Enum => 0,
    }
}

/// The name member `index` of `aggregate` is declared under; `None` for an
/// enum, and for a member it does not have.
pub(super) fn member_name(aggregate: &DeviceAggregate<'_>, index: usize) -> Option<String> {
    match aggregate {
        DeviceAggregate::Struct(fields) => {
            let field = fields.get(index)?.0;
            let spelled = source_identifier(field);
            let is_distinct = (fields.iter().enumerate())
                .all(|(other, (name, _))| other == index || source_identifier(name) != spelled);
            Some(if is_distinct {
                spelled
            } else {
                position_name(index)
            })
        }
        DeviceAggregate::Tuple(elements) => (index < elements.len()).then(|| position_name(index)),
        DeviceAggregate::Enum => None,
    }
}

/// The name of the member at `index` when no source name spells it: a tuple's
/// element, or a field whose source name WGSL spells as another field's.
/// A source name WGSL keeps begins with no `_`, and one it escapes begins
/// with `_src_`, so none meets it.
fn position_name(index: usize) -> String {
    format!("_{index}")
}

/// The type of member `index` of `aggregate`; `None` for an enum, and for a
/// member it does not have.
pub(super) fn member_kind<'d>(
    aggregate: &DeviceAggregate<'d>,
    index: usize,
) -> Option<&'d TypeKind> {
    match aggregate {
        DeviceAggregate::Struct(fields) => fields.get(index).map(|(_, kind)| *kind),
        DeviceAggregate::Tuple(elements) => elements.get(index).copied(),
        DeviceAggregate::Enum => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One member list held twice is one declaration; another is the next.
    #[test]
    fn equal_members_share_a_name_and_new_ones_are_numbered_in_order() {
        let mut structs = StructDeclarations::default();
        let first = structs.name_of("    red: f32,\n".to_string());
        let second = structs.name_of("    _0: i32,\n".to_string());
        assert_eq!(first, "_struct_0");
        assert_eq!(second, "_struct_1");
        assert_eq!(structs.name_of("    red: f32,\n".to_string()), first);
        assert_eq!(
            structs.section(),
            "struct _struct_0 {\n    red: f32,\n}\n\nstruct _struct_1 {\n    _0: i32,\n}\n\n"
        );
    }

    #[test]
    fn a_module_holding_no_struct_declares_none() {
        assert_eq!(StructDeclarations::default().section(), "");
    }
}
