// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The intrinsics that compare and hash a class instance field by field.
//!
//! A class implementing `Equatable` without writing `equals` runs the trait's
//! default, whose body calls one of these; so does `Hashable`'s default
//! `hash`. Each is a declaration made `intrinsic` and carrying one of the
//! names below; the declaration decides, not the module holding it. Lowering
//! expands a call at the class the default is compiled for, over every field
//! that class lays out, and the type checker reads it to know which classes'
//! `equals` and `hash` are the generated ones.

/// An intrinsic that reads every field of a class instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldIntrinsic {
    /// `fields_equal(a, b)`: every field of `a` equals the same field of `b`.
    FieldsEqual,
    /// `fields_hash(a)`: the hashes of every field of `a`, combined in order.
    FieldsHash,
}

impl FieldIntrinsic {
    /// Every field intrinsic.
    const ALL: [FieldIntrinsic; 2] = [FieldIntrinsic::FieldsEqual, FieldIntrinsic::FieldsHash];

    /// The name the intrinsic's declaration carries.
    pub fn name(self) -> &'static str {
        match self {
            FieldIntrinsic::FieldsEqual => "fields_equal",
            FieldIntrinsic::FieldsHash => "fields_hash",
        }
    }

    /// The intrinsic a declaration named `name` stands for.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|intrinsic| intrinsic.name() == name)
    }
}
