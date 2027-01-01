// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use std::fmt;

/// A local variable in the MIR.
/// This can be a user-defined variable or a temporary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Local(pub usize);

/// The local every body returns its result in, `_0`.
pub const RETURN_LOCAL: Local = Local(0);

impl fmt::Display for Local {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "_{}", self.0)
    }
}

/// A place in memory (e.g., a variable, a field, an array element).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Place {
    pub local: Local,
    pub projection: Vec<PlaceElem>,
}

impl Place {
    pub fn new(local: Local) -> Self {
        Self {
            local,
            projection: Vec::new(),
        }
    }

    /// The place of field `field` of the value this place holds.
    pub fn field(&self, field: usize) -> Self {
        let mut projection = self.projection.clone();
        projection.push(PlaceElem::Field(field));
        Self {
            local: self.local,
            projection,
        }
    }

    /// Every local this place indexes by, outermost first.
    pub fn index_locals(&self) -> impl Iterator<Item = Local> + '_ {
        self.projection.iter().filter_map(|elem| match elem {
            PlaceElem::Index(local, _) => Some(*local),
            PlaceElem::Deref | PlaceElem::Field(_) | PlaceElem::VariantField { .. } => None,
        })
    }

    /// Whether a read or write of `self` may reach the value at `other`: both
    /// start at one local and `self`'s projection is a prefix of `other`'s in
    /// which an index matches any index — two index locals may hold one value —
    /// and a dereference matches anything. A payload field of a variant
    /// matches the same payload position of any variant, and the enum field
    /// numbered past it, since all of them name one column of the enum.
    pub fn covers(&self, other: &Place) -> bool {
        self.local == other.local
            && self.projection.len() <= other.projection.len()
            && self
                .projection
                .iter()
                .zip(&other.projection)
                .all(|(outer, inner)| outer.may_reach(inner))
    }
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.local)?;
        for elem in &self.projection {
            match elem {
                PlaceElem::Deref => write!(f, ".*")?,
                PlaceElem::Field(idx) => write!(f, ".{}", idx)?,
                PlaceElem::Index(local, Bounds::Checked) => write!(f, "[{}]", local)?,
                PlaceElem::Index(local, Bounds::Proven) => write!(f, "[{} in bounds]", local)?,
                PlaceElem::VariantField { variant, field } => write!(f, ".<{variant}>{field}")?,
            }
        }
        Ok(())
    }
}

/// A projection element that modifies a place.
///
/// Projections allow accessing parts of a composite value:
/// fields of structs/tuples, elements of arrays, or dereferencing pointers.
///
/// Two elements are equal when they name the same part of a value: an
/// index's [`Bounds`] says how the access is made, not what it reaches, so
/// it takes no part in equality or hashing.
#[derive(Debug, Clone)]
pub enum PlaceElem {
    /// Dereference a pointer/reference: `*place`
    Deref,
    /// Access a field by index: `place.0`, `place.field`
    Field(usize),
    /// Index into an array/list: `place[index]`
    Index(Local, Bounds),
    /// Payload field `field` of the enum value before it, read as the
    /// variant numbered `variant` (its discriminant, the position of the
    /// variant in the enum's declaration order): `place.<variant>field`.
    ///
    /// The place has the type that variant declares for that payload field,
    /// at the enum's type arguments, so every question asked of it — is it
    /// counted, how wide is it, what does releasing it release — has an
    /// answer. It sits at the column `enum_payload_layout` gives payload
    /// position `field`, the column a `Field(field + 1)` of the enum names;
    /// only the variant the value holds may be reached through it.
    VariantField { variant: usize, field: usize },
}

impl PlaceElem {
    /// An index access by `local` that compares it to the length: every
    /// index starts checked until a pass proves it in bounds.
    pub fn index(local: Local) -> Self {
        PlaceElem::Index(local, Bounds::Checked)
    }

    /// The enum column this element names, by the numbering a `Field` of an
    /// enum uses (the discriminant 0, payload position `k` at `k + 1`);
    /// `None` for an index or a dereference.
    fn column(&self) -> Option<usize> {
        match self {
            PlaceElem::Field(field) => Some(*field),
            PlaceElem::VariantField { field, .. } => Some(field + 1),
            PlaceElem::Deref | PlaceElem::Index(_, _) => None,
        }
    }

    /// Whether this element, as a step of a place, may reach what `inner`
    /// names at the same depth: an index any index, a dereference on either
    /// side anything, and a field the same field. A payload field of a
    /// variant meets a field of the enum in one column, so the two are
    /// compared by column.
    pub(crate) fn may_reach(&self, inner: &PlaceElem) -> bool {
        match (self, inner) {
            (PlaceElem::Deref, _)
            | (_, PlaceElem::Deref)
            | (PlaceElem::Index(_, _), PlaceElem::Index(_, _)) => true,
            (PlaceElem::Field(_) | PlaceElem::VariantField { .. }, _) => {
                self.column().is_some() && self.column() == inner.column()
            }
            (PlaceElem::Index(_, _), PlaceElem::Field(_) | PlaceElem::VariantField { .. }) => false,
        }
    }
}

impl PartialEq for PlaceElem {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (PlaceElem::Deref, PlaceElem::Deref) => true,
            (PlaceElem::Field(a), PlaceElem::Field(b)) => a == b,
            (PlaceElem::Index(a, _), PlaceElem::Index(b, _)) => a == b,
            (
                PlaceElem::VariantField { variant, field },
                PlaceElem::VariantField {
                    variant: other_variant,
                    field: other_field,
                },
            ) => variant == other_variant && field == other_field,
            (
                PlaceElem::Deref
                | PlaceElem::Field(_)
                | PlaceElem::Index(_, _)
                | PlaceElem::VariantField { .. },
                _,
            ) => false,
        }
    }
}

impl Eq for PlaceElem {}

impl std::hash::Hash for PlaceElem {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        std::mem::discriminant(self).hash(state);
        match self {
            PlaceElem::Deref => {}
            PlaceElem::Field(index) => index.hash(state),
            PlaceElem::Index(local, _) => local.hash(state),
            PlaceElem::VariantField { variant, field } => {
                variant.hash(state);
                field.hash(state);
            }
        }
    }
}

/// Whether an index access compares its index to the collection's length.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Bounds {
    /// Code generation compares the index to the length and traps when it
    /// is out of range.
    Checked,
    /// A loop guard proves the index non-negative and below the length, so
    /// the access is emitted without the comparison. Set by
    /// `crate::mir::optimization::in_bounds` and re-proven by
    /// `crate::mir::verify::verify_in_bounds` on the bodies code generation
    /// receives.
    Proven,
}

/// The context in which a place is used.
///
/// This is used by the visitor pattern to distinguish between
/// different kinds of place accesses for analysis passes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaceContext {
    /// The place is read but not modified (e.g., `Copy`, operand use)
    NonMutatingUse,
    /// The place is written to (e.g., assignment destination)
    MutatingUse,
    /// Storage for the local begins (variable comes into scope)
    StorageLive,
    /// Storage for the local ends (variable goes out of scope)
    StorageDead,
}
