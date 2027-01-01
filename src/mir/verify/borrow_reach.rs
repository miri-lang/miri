// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! How a borrowed local's source is reached, whether a type is a reference
//! by design, and whether every instance on the way has one owner, worked
//! out for the borrow check on its own.
//!
//! The borrow inference answers these questions too. The check does not ask
//! it: a defect shared by the two would pass both, and these answers decide
//! whether a borrow outlives the value it reads. They are derived here from
//! the type definitions, the runtime's copy-on-write table and the type
//! checker's table of resources alone.

use std::collections::{HashMap, HashSet};

use crate::ast::types::{BuiltinCollectionKind, TypeKind, STRING_TYPE_NAME};
use crate::mir::analysis::constant_locals::ConstantLocals;
use crate::mir::facts::OwnershipFacts;
use crate::mir::place_type::PlaceTypes;
use crate::mir::{Body, Operand, Place, PlaceElem, Rvalue, StatementKind};
use crate::type_checker::context::TypeDefinition;

/// How a place is reached from its root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Reach {
    /// Every step stays inside the root's own value.
    InValue,
    /// A step goes through a field of a class instance, which every holder
    /// of the instance reaches and may replace.
    ThroughField,
}

/// What a value of some type is, as a container a step leaves.
enum Container {
    /// Its fields are part of it: an optional, a tuple, a struct, an enum.
    FieldsByValue,
    /// Its elements are part of it: a list or an array.
    ElementsByValue,
    /// An instance of a class of the program, other than a collection.
    Instance,
    /// Anything else: a step out of it is not followed.
    Opaque,
}

/// How `place` is reached from its root, the root itself being inside its
/// own value; `None` for a place with a step this check does not follow.
pub(super) fn reach_of(body: &Body, place: &Place) -> Option<Reach> {
    let types = PlaceTypes::of(body);
    let definitions = body.rc_classifier.definitions();
    let mut reach = Reach::InValue;
    for depth in 0..place.projection.len() {
        let container = Place {
            local: place.local,
            projection: place.projection[..depth].to_vec(),
        };
        let kind = types.declared(&container)?.kind;
        match (&place.projection[depth], container_of(&kind, definitions)) {
            (PlaceElem::Field(_) | PlaceElem::VariantField { .. }, Container::FieldsByValue)
            | (PlaceElem::Index(_, _), Container::ElementsByValue) => {}
            // A tuple's element picked by a run-time index is one of its
            // fields.
            (PlaceElem::Index(_, _), Container::FieldsByValue)
                if matches!(kind, TypeKind::Tuple(_)) => {}
            (PlaceElem::Field(_), Container::Instance) => reach = Reach::ThroughField,
            (PlaceElem::Field(_) | PlaceElem::Index(_, _) | PlaceElem::VariantField { .. }, _)
            | (PlaceElem::Deref, _) => return None,
        }
    }
    Some(reach)
}

/// Whether `written` and `read`, rooted at one local, part at a field of a
/// value that keeps each field in a slot of its own — a tuple, a struct or an
/// instance of a class — so a write into `written` leaves `read` as it was.
/// An enum's payload fields, and an optional's, may share a slot between
/// variants; a place inside the other, or a step this check cannot type,
/// parts at no field.
pub(super) fn parts_at_own_field(body: &Body, written: &Place, read: &Place) -> bool {
    if written.local != read.local {
        return false;
    }
    let common = (written.projection.iter())
        .zip(&read.projection)
        .position(|(w, r)| w != r);
    let Some(depth) = common else {
        return false;
    };
    let (PlaceElem::Field(_), PlaceElem::Field(_)) =
        (&written.projection[depth], &read.projection[depth])
    else {
        return false;
    };
    let container = Place {
        local: written.local,
        projection: written.projection[..depth].to_vec(),
    };
    let definitions = body.rc_classifier.definitions();
    PlaceTypes::of(body)
        .declared(&container)
        .is_some_and(|ty| keeps_fields_apart(&ty.kind, definitions))
}

/// Whether `written` and `read` are two places for certain: they part at a
/// field of their own ([`parts_at_own_field`]), or only resources lead to
/// `read`, so no second name reaches it, and following both with every two
/// indexes that may be equal taken for one, they part at such a field or at
/// two different constant indexes of a list or an array.
pub(super) fn parts_from(body: &Body, written: &Place, read: &Place) -> bool {
    if parts_at_own_field(body, written, read) {
        return true;
    }
    if written.local != read.local || !steps_only_through_resources(body, read) {
        return false;
    }
    let constants = ConstantLocals::of(body);
    let types = PlaceTypes::of(body);
    let definitions = body.rc_classifier.definitions();
    for (depth, steps) in written.projection.iter().zip(&read.projection).enumerate() {
        let container = Place {
            local: read.local,
            projection: read.projection[..depth].to_vec(),
        };
        let Some(ty) = types.declared(&container) else {
            return false;
        };
        match steps {
            (PlaceElem::Index(one, _), PlaceElem::Index(other, _)) => {
                let is_sequence = matches!(
                    container_of(&ty.kind, definitions),
                    Container::ElementsByValue
                );
                if is_sequence && constants.differ(*one, *other) {
                    return true;
                }
            }
            (PlaceElem::Field(one), PlaceElem::Field(other)) => {
                if one != other {
                    return keeps_fields_apart(&ty.kind, definitions);
                }
            }
            (PlaceElem::VariantField { .. } | PlaceElem::Deref, _)
            | (PlaceElem::Field(_) | PlaceElem::Index(..), _) => {
                if steps.0 != steps.1 {
                    return false;
                }
            }
        }
    }
    false
}

/// `slot` restated from the place its root was copied from, when the root is
/// recorded as borrowing and defined once: the check holds that place
/// unchanged for as long as the borrow is read.
pub(super) fn borrowed_slot(
    body: &Body,
    ownership: &OwnershipFacts,
    slot: &Place,
) -> Option<Place> {
    if !ownership.is_borrowed(slot.local) {
        return None;
    }
    let root = Place::new(slot.local);
    let by_call = (body.basic_blocks.iter())
        .filter_map(|data| data.terminator.as_ref())
        .flat_map(|terminator| terminator.written_places())
        .any(|written| written.local == slot.local);
    let mut definitions = (body.basic_blocks.iter())
        .flat_map(|data| &data.statements)
        .filter(|statement| statement.written_place() == Some(&root));
    let (Some(definition), None, false) = (definitions.next(), definitions.next(), by_call) else {
        return None;
    };
    let StatementKind::Assign(_, Rvalue::Use(Operand::Copy(from))) = &definition.kind else {
        return None;
    };
    let mut restated = from.clone();
    restated.projection.extend(slot.projection.iter().cloned());
    Some(restated)
}

/// Whether one of `slot` and `lent` is, or lies below, the other for all
/// their indexes prove.
pub(super) fn may_meet(slot: &Place, lent: &Place, constants: &ConstantLocals) -> bool {
    slot.local == lent.local
        && (slot.projection.iter().zip(&lent.projection)).all(|(step, toward)| {
            match (step, toward) {
                (PlaceElem::Index(one, _), PlaceElem::Index(other, _)) => {
                    !constants.differ(*one, *other)
                }
                (
                    PlaceElem::Index(..)
                    | PlaceElem::Field(_)
                    | PlaceElem::VariantField { .. }
                    | PlaceElem::Deref,
                    _,
                ) => step.may_reach(toward),
            }
        })
}

/// Whether every step `place` takes through a field of a class instance, on
/// its way from its root, leaves an instance of a type every instance of
/// which is a resource, so no name but the root's chain holds it; a step
/// this check cannot type is not.
pub(super) fn steps_only_through_resources(body: &Body, place: &Place) -> bool {
    let types = PlaceTypes::of(body);
    let definitions = body.rc_classifier.definitions();
    (0..place.projection.len()).all(|depth| {
        let container = Place {
            local: place.local,
            projection: place.projection[..depth].to_vec(),
        };
        let Some(ty) = types.declared(&container) else {
            return false;
        };
        match (
            &place.projection[depth],
            container_of(&ty.kind, definitions),
        ) {
            (PlaceElem::Field(_), Container::Instance) => {
                body.resource_types.holds_at_every_instance(&ty.kind)
            }
            (
                PlaceElem::Field(_) | PlaceElem::Index(_, _) | PlaceElem::VariantField { .. },
                Container::FieldsByValue,
            )
            | (PlaceElem::Index(_, _), Container::ElementsByValue) => true,
            (PlaceElem::Field(_) | PlaceElem::VariantField { .. }, Container::ElementsByValue)
            | (PlaceElem::Index(_, _) | PlaceElem::VariantField { .. }, Container::Instance)
            | (
                PlaceElem::Field(_) | PlaceElem::Index(_, _) | PlaceElem::VariantField { .. },
                Container::Opaque,
            )
            | (PlaceElem::Deref, _) => false,
        }
    })
}

/// The class and the field of every step `place` takes through a class
/// instance, outermost first; `None` when it takes a step this check does not
/// follow.
pub(super) fn instance_fields(body: &Body, place: &Place) -> Option<Vec<(String, usize)>> {
    reach_of(body, place)?;
    let types = PlaceTypes::of(body);
    let definitions = body.rc_classifier.definitions();
    let mut fields = Vec::new();
    for (depth, step) in place.projection.iter().enumerate() {
        let holder = Place {
            local: place.local,
            projection: place.projection[..depth].to_vec(),
        };
        let kind = types.declared(&holder)?.kind;
        if let (PlaceElem::Field(field), Container::Instance, TypeKind::Custom(class, _)) =
            (step, container_of(&kind, definitions), &kind)
        {
            fields.push((class.clone(), *field));
        }
    }
    Some(fields)
}

/// Whether an instance of one of the classes `first` and `second` may be an
/// instance of the other: one is in the other's ancestry.
pub(super) fn may_share_an_instance(body: &Body, first: &str, second: &str) -> bool {
    let definitions = body.rc_classifier.definitions();
    ancestry(first, definitions).contains(&second) || ancestry(second, definitions).contains(&first)
}

/// Whether `place` is a slot of its own holding a value with no count: every
/// step from its root is a field of a value keeping each field apart (a
/// tuple, a struct or a class instance), and what it holds is a number or a
/// boolean, or a value held as its bytes none of which is a reference. A store there
/// releases nothing, runs no hook and stores no reference. An element, a
/// dereference, an enum's or an optional's payload field, or a step this
/// check cannot type is not.
pub(super) fn is_own_word_slot(body: &Body, place: &Place) -> bool {
    let types = PlaceTypes::of(body);
    let definitions = body.rc_classifier.definitions();
    let keeps_apart_at = |depth: usize| {
        let container = Place {
            local: place.local,
            projection: place.projection[..depth].to_vec(),
        };
        (types.declared(&container)).is_some_and(|ty| keeps_fields_apart(&ty.kind, definitions))
    };
    let steps_through_own_fields = (place.projection.iter().enumerate())
        .all(|(depth, step)| matches!(step, PlaceElem::Field(_)) && keeps_apart_at(depth));
    let holds_no_count =
        |kind: &TypeKind| is_number_or_boolean(kind) || body.bitwise_layout(kind).is_some();
    steps_through_own_fields && (types.declared(place)).is_some_and(|ty| holds_no_count(&ty.kind))
}

/// Whether `kind` is a number or a boolean, which no count is kept for.
pub(super) fn is_number_or_boolean(kind: &TypeKind) -> bool {
    matches!(
        kind,
        TypeKind::Int
            | TypeKind::I8
            | TypeKind::I16
            | TypeKind::I32
            | TypeKind::I64
            | TypeKind::I128
            | TypeKind::U8
            | TypeKind::U16
            | TypeKind::U32
            | TypeKind::U64
            | TypeKind::U128
            | TypeKind::Float
            | TypeKind::F16
            | TypeKind::F32
            | TypeKind::F64
            | TypeKind::Boolean
    )
}

/// Whether a value of `kind` keeps each field in a slot of its own.
fn keeps_fields_apart(kind: &TypeKind, definitions: &HashMap<String, TypeDefinition>) -> bool {
    let is_struct =
        |name: &String| matches!(definitions.get(name), Some(TypeDefinition::Struct(_)));
    match container_of(kind, definitions) {
        Container::Instance => true,
        Container::FieldsByValue => {
            matches!(kind, TypeKind::Tuple(_))
                || matches!(kind, TypeKind::Custom(name, _) if is_struct(name))
        }
        Container::ElementsByValue | Container::Opaque => false,
    }
}

fn container_of(kind: &TypeKind, definitions: &HashMap<String, TypeDefinition>) -> Container {
    if let Some(collection) = kind.as_builtin_collection() {
        return match collection {
            BuiltinCollectionKind::List | BuiltinCollectionKind::Array => {
                Container::ElementsByValue
            }
            BuiltinCollectionKind::Map | BuiltinCollectionKind::Set => Container::Opaque,
        };
    }
    if matches!(kind, TypeKind::Option(_) | TypeKind::Tuple(_)) {
        return Container::FieldsByValue;
    }
    let TypeKind::Custom(name, _) = kind else {
        return Container::Opaque;
    };
    match definitions.get(name) {
        Some(TypeDefinition::Struct(_) | TypeDefinition::Enum(_)) => Container::FieldsByValue,
        Some(TypeDefinition::Class(_)) => Container::Instance,
        Some(TypeDefinition::Trait(_) | TypeDefinition::Generic(_) | TypeDefinition::Alias(_))
        | None => Container::Opaque,
    }
}

/// Whether a value of `kind` is a reference by design, never copied on
/// write: an instance of a class no ancestor of which is a collection or a
/// string, or a value of a trait implemented, and only, by such classes.
pub(super) fn is_reference_by_design(
    kind: &TypeKind,
    definitions: &HashMap<String, TypeDefinition>,
) -> bool {
    let TypeKind::Custom(name, _) = kind else {
        return false;
    };
    match definitions.get(name) {
        Some(TypeDefinition::Class(_)) => is_reference_class(name, definitions),
        Some(TypeDefinition::Trait(_)) => {
            let implementers = implementers_of(name, definitions);
            !implementers.is_empty()
                && (implementers.iter()).all(|class| is_reference_class(class, definitions))
        }
        Some(
            TypeDefinition::Struct(_)
            | TypeDefinition::Enum(_)
            | TypeDefinition::Generic(_)
            | TypeDefinition::Alias(_),
        )
        | None => false,
    }
}

/// The class `name` and every class it extends, nearest first, each once.
fn ancestry<'d>(name: &'d str, definitions: &'d HashMap<String, TypeDefinition>) -> Vec<&'d str> {
    let mut chain = vec![name];
    while let Some(Some(TypeDefinition::Class(class))) = chain.last().map(|c| definitions.get(*c)) {
        match class.base_class.as_deref() {
            Some(base) if !chain.contains(&base) => chain.push(base),
            Some(_) | None => break,
        }
    }
    chain
}

/// Whether no class in `name`'s ancestry copies on write.
fn is_reference_class(name: &str, definitions: &HashMap<String, TypeDefinition>) -> bool {
    ancestry(name, definitions).into_iter().all(|class| {
        let collection_copies = BuiltinCollectionKind::from_name(class).is_some();
        !collection_copies && class != STRING_TYPE_NAME
    })
}

/// Every class whose ancestry implements the trait `name` or a trait
/// extending it.
fn implementers_of<'d>(
    name: &str,
    definitions: &'d HashMap<String, TypeDefinition>,
) -> Vec<&'d str> {
    let extends_target = |written: &str| {
        let mut pending = vec![written];
        let mut seen = HashSet::new();
        while let Some(current) = pending.pop() {
            if current == name {
                return true;
            }
            if seen.insert(current) {
                if let Some(TypeDefinition::Trait(definition)) = definitions.get(current) {
                    pending.extend(definition.parent_traits.iter().map(String::as_str));
                }
            }
        }
        false
    };
    let mut classes: Vec<&str> = (definitions.iter())
        .filter(|(_, definition)| matches!(definition, TypeDefinition::Class(_)))
        .map(|(class, _)| class.as_str())
        .filter(|class| {
            ancestry(class, definitions).into_iter().any(|ancestor| {
                matches!(definitions.get(ancestor), Some(TypeDefinition::Class(definition))
                    if definition.traits.iter().any(|t| extends_target(t)))
            })
        })
        .collect();
    classes.sort_unstable();
    classes
}
