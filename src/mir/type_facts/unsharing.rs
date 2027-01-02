// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Which values a write copies first when another name still holds them.
//!
//! A struct, a tuple and a `List`, `Map`, `Set` or `Array` are values that a
//! second binding, an argument or a capture shares by reference until either
//! writes; the write first makes the value its own. So are an enum held as a
//! counted block and an optional layer held in a box of its own, made their
//! own by a write through a payload they hold. Lowering asks how each
//! value on a written path is made its own, and the verifier asks which
//! parameters hold such a value, from this one rule.

use crate::ast::types::{BuiltinCollectionKind, Type, TypeKind};
use crate::mir::option_layout::{resolve_alias, OptionalLayers};
use crate::mir::place::PlaceElem;
use crate::mir::{AggregateKind, Body, Operand, Place};
use crate::type_checker::context::TypeDefinition;
use crate::type_checker::utils::ResourceTypes;
use crate::type_checker::value_class::{slot_release, SlotRelease};

/// How a value on a write's path is made its own before the write.
pub enum Unsharing {
    /// A struct held as a reference-counted allocation, with this many
    /// fields: rebuilt from its fields.
    Struct(usize),
    /// A tuple held as a reference-counted allocation, with this many
    /// elements: rebuilt from its elements.
    Tuple(usize),
    /// A built-in collection: cloned by the runtime.
    Collection(BuiltinCollectionKind),
}

/// How a value of type `ty` is made its own before a write, or `None` when a
/// value of that type is never shared or is shared by design.
///
/// A value held as its bytes is copied whenever a binding, a field, an element
/// or a closure takes it, each counted member among the bytes retained, so no
/// second holder of the bytes ever exists. Any other
/// struct is a reference-counted allocation that a copy shares, and a write
/// copies it first.
pub fn unsharing(body: &Body, ty: &Type) -> Option<Unsharing> {
    if let Some(kind) = ty.kind.as_builtin_collection() {
        return Some(Unsharing::Collection(kind));
    }
    if body.value_layout(&ty.kind).is_some() {
        return None;
    }
    if let TypeKind::Tuple(elements) = &ty.kind {
        return Some(Unsharing::Tuple(elements.len()));
    }
    let TypeKind::Custom(name, _) = &ty.kind else {
        return None;
    };
    let Some(TypeDefinition::Struct(definition)) =
        body.rc_classifier.definitions().get(name.as_str())
    else {
        return None;
    };
    Some(Unsharing::Struct(definition.fields.len()))
}

/// The variant numbered `variant` of the enum `ty`, as a write through one
/// of its payload fields makes the enum its own first: the enum's identity,
/// the variant's name and its payload count. `None` when a value of `ty` is
/// never shared: an enum held as its bytes is copied wherever it is bound,
/// and a resource has one owner. An enum held as a counted block is a value
/// a second name shares until either writes, and the writer rebuilds the
/// variant it holds from its payload fields.
pub fn variant_unsharing(body: &Body, ty: &Type, variant: usize) -> Option<VariantUnsharing> {
    let TypeKind::Custom(name, _) = &ty.kind else {
        return None;
    };
    let Some(TypeDefinition::Enum(definition)) =
        body.rc_classifier.definitions().get(name.as_str())
    else {
        return None;
    };
    if body.value_layout(&ty.kind).is_some()
        || !body.is_block(&ty.kind)
        || body.resource_types.holds(&ty.kind)
    {
        return None;
    }
    let (variant_name, payloads) = definition.variants.tagged(variant)?;
    Some(VariantUnsharing {
        enum_name: name.as_str().into(),
        variant_name: variant_name.into(),
        payloads: payloads.len(),
    })
}

/// The optional type a write through the payload of an optional of type
/// `ty` rebuilds it at, when another name holds it: an optional whose outer
/// layer is held in a box of its own, which a copy of the optional shares
/// until either writes, so the writer rebuilds the box around its content
/// (`Some(..)` of what it holds). An alias naming such an optional answers
/// the optional it names. `None` when the outer layer is held as the
/// payload's own pointer or as bytes, which no copy shares, and for a
/// resource, which has one owner.
pub fn boxed_layer_unsharing(body: &Body, ty: &Type) -> Option<Type> {
    let scope = body.layout_scope();
    if OptionalLayers::of(&ty.kind, scope).boxed == 0 || body.resource_types.holds(&ty.kind) {
        return None;
    }
    if matches!(ty.kind, TypeKind::Option(_)) {
        return Some(ty.clone());
    }
    resolve_alias(&ty.kind, body.rc_classifier.definitions())
}

/// The place an aggregate of `kind` built from `operands` rebuilds from
/// copies of its own parts, as a write's unsharing does
/// ([`unsharing`], [`variant_unsharing`]): a struct or a tuple whose
/// operands read every field of one place in order, or a variant whose
/// operands are its tag and then every payload field of that variant of
/// one place, in order. `None` for any other aggregate.
pub fn rebuilt_place(body: &Body, kind: &AggregateKind, operands: &[Operand]) -> Option<Place> {
    let parts = match kind {
        AggregateKind::Struct(_) | AggregateKind::Tuple(_) => operands,
        AggregateKind::Enum(..) => operands.get(1..)?,
        AggregateKind::Array
        | AggregateKind::Class(..)
        | AggregateKind::List
        | AggregateKind::FormattedString
        | AggregateKind::Map
        | AggregateKind::Set
        | AggregateKind::Option(_)
        | AggregateKind::Closure(..) => return None,
    };
    let first = parts.first()?.place()?;
    let (first_step, base) = first.projection.split_last()?;
    let is_variant = matches!(kind, AggregateKind::Enum(..));
    let step_at = |position: usize| match first_step {
        PlaceElem::VariantField { variant, .. } if is_variant => Some(PlaceElem::VariantField {
            variant: *variant,
            field: position,
        }),
        PlaceElem::Field(_) if !is_variant => Some(PlaceElem::Field(position)),
        PlaceElem::Field(_)
        | PlaceElem::VariantField { .. }
        | PlaceElem::Deref
        | PlaceElem::Index(..) => None,
    };
    let reads_part = |(position, part): (usize, &Operand)| {
        let (Some(read), Some(step)) = (part.place(), step_at(position)) else {
            return false;
        };
        read.local == first.local && read.projection.split_last() == Some((&step, base))
    };
    if !parts.iter().enumerate().all(reads_part) {
        return None;
    }
    let place = Place {
        local: first.local,
        projection: base.to_vec(),
    };
    if let (AggregateKind::Enum(enum_name, variant_name), PlaceElem::VariantField { variant, .. }) =
        (kind, first_step)
    {
        let rebuilt = (enum_name.as_ref(), variant_name.as_ref());
        let tag = operands.first()?;
        return builds_variant_of(body, (rebuilt, *variant), (tag, &place)).then_some(place);
    }
    Some(place)
}

/// Whether an aggregate of the variant `variant_name` of `enum_name`, its
/// tag operand `tag`, rebuilds the variant numbered `variant` of the enum
/// `place` holds: the tag is that number, the name is the variant at that
/// number, and `place` holds that enum.
fn builds_variant_of(
    body: &Body,
    ((enum_name, variant_name), variant): ((&str, &str), usize),
    (tag, place): (&Operand, &Place),
) -> bool {
    let is_tag = match tag {
        Operand::Constant(constant) => matches!(
            &constant.literal,
            crate::ast::literal::Literal::Integer(number)
                if number.as_i128() == i128::try_from(variant).ok()
        ),
        Operand::Copy(_) | Operand::Move(_) | Operand::Function(_) => false,
    };
    let Some(TypeDefinition::Enum(definition)) = body.rc_classifier.definitions().get(enum_name)
    else {
        return false;
    };
    let names_variant = definition.variants.tag_of(variant_name) == Some(variant);
    let holds_enum = crate::mir::place_type::PlaceTypes::of(body)
        .declared(place)
        .is_some_and(
            |declared| matches!(&declared.kind, TypeKind::Custom(name, _) if name == enum_name),
        );
    is_tag && names_variant && holds_enum
}

/// How [`variant_unsharing`] rebuilds an enum: as the variant `variant_name`
/// of the enum `enum_name`, from its `payloads` payload fields.
pub struct VariantUnsharing {
    pub enum_name: std::rc::Rc<str>,
    pub variant_name: std::rc::Rc<str>,
    pub payloads: usize,
}

/// Whether a value of type `ty`, held in `body`, is shared between the names
/// holding it until one writes it, and copied by that write.
pub fn is_copied_on_write(body: &Body, ty: &Type) -> bool {
    unsharing(body, ty).is_some()
}

/// Whether what a value of type `ty`, held in `body`, holds belongs to the
/// name holding that value: a second name of the value is a second holder of
/// each value inside it, and no other name writes what this one holds.
///
/// So it is for a value a write copies, whose block the names share until one
/// writes, and for a value with no block of its own, whose members lie in the
/// slot holding it and are each retained when the slot is copied: a value held
/// as its bytes, and an optional held as its payload's own pointer. It is not
/// so for a class instance, which every name of it reaches and writes.
pub fn holds_members_by_name(body: &Body, ty: &Type) -> bool {
    let has_no_block = || {
        let layers = OptionalLayers::of(&ty.kind, body.layout_scope());
        body.value_layout(&ty.kind).is_some() || (layers.is_optional() && layers.boxed == 0)
    };
    is_copied_on_write(body, ty) || has_no_block()
}

/// Whether a body of the program that writes a parameter of type `ty`, held
/// in `body`, writes a copy of it that it binds on entry and owns: a value a
/// write copies, and a value whose bytes hold counted members, since a store
/// over one of those releases a reference the caller still holds.
///
/// A value whose bytes hold no reference needs no such copy of its own: a
/// body writing one is handed a copy of the bytes (`value_arguments`).
pub fn is_copied_on_entry(body: &Body, ty: &Type) -> bool {
    match slot_release(&ty.kind, body.layout_scope()) {
        SlotRelease::Members => true,
        SlotRelease::Word | SlotRelease::Nothing => is_copied_on_write(body, ty),
    }
}

/// Whether a value of type `ty`, held in `body`, is held as its bytes and
/// holds a resource among them. A copy of its bytes names the resource once
/// more, and a resource has one owner, so such a copy either reads the value
/// where it is, holding no reference, or takes the members over by a move.
pub fn is_resource_held_as_bytes(body: &Body, ty: &Type) -> bool {
    match slot_release(&ty.kind, body.layout_scope()) {
        SlotRelease::Members => body.resource_types.holds(&ty.kind),
        SlotRelease::Word | SlotRelease::Nothing => false,
    }
}

/// Whether a value of type `ty`, held in `body`, is a class instance that a
/// second binding shares and that a write through either name changes for
/// both: one that is no resource (`resources` says which types are) and
/// that a write does not copy. A resource has one owner, moved on
/// assignment, and a collection is copied on write, so neither is.
///
/// Class instances are shared on assignment today, so a slot inside one may
/// be reached through another binding while a call writes it.
pub fn is_shared_on_assignment(body: &Body, ty: &Type, resources: &ResourceTypes) -> bool {
    let TypeKind::Custom(name, _) = &ty.kind else {
        return false;
    };
    let definition = body.rc_classifier.definitions().get(name.as_str());
    matches!(definition, Some(TypeDefinition::Class(_)))
        && body.is_block(&ty.kind)
        && !is_copied_on_write(body, ty)
        && !resources.holds(&ty.kind)
}
