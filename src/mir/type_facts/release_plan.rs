// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! What freeing a value of any type does once its count reaches zero.
//!
//! A value is freed by the runtime helper of its shape, after the counted
//! references it holds are released: a list's or array's elements, a map's
//! values, a tuple's slots, a boxed optional's payload. A named type is
//! released through the drop thunk its [`super::DropPlan`] describes. A
//! [`ReleasePlan`] names the shape and every counted member, so a backend
//! emits the release and decides nothing.
//!
//! A value held as its bytes has no count of its own. What a copy of it
//! retains and its end releases is each counted word among its bytes, which
//! [`ReleasePlan::Inline`] lists by offset.

use super::drop_plan::CountedSlot;
use crate::ast::type_arguments::{argument_type_marked, TypeArgKind, TypeArgument};
use crate::ast::types::{BuiltinCollectionKind, Type, TypeKind};
use crate::mir::instantiation::field_types;
use crate::mir::option_layout::{resolve_alias, LayoutScope};
use crate::type_checker::value_class::{
    holding, slot_release, FieldRepr, Holding, LayoutShape, SlotRelease, ValueLayout,
};

/// How a value of one type is freed once its count reaches zero.
#[derive(Debug, Clone, PartialEq)]
pub enum ReleasePlan {
    /// A map: the value of each occupied entry is released when the values
    /// are counted, then the runtime frees the map and its keys.
    Map { counted_value: Option<Type> },
    /// A set: the runtime frees it and its elements.
    Set,
    /// A list: each element is released when the elements are counted, then
    /// the runtime frees the list.
    List { counted_element: Option<Type> },
    /// An array: each element is released when the elements are counted, then
    /// the runtime frees the array.
    Array { counted_element: Option<Type> },
    /// A tuple: each counted slot is released, then the block is freed.
    Tuple { counted: Vec<CountedSlot> },
    /// An optional. Held as its payload's own pointer, it is released as the
    /// payload; boxed, its payload is released when counted, then the box is
    /// freed. Which of the two it is, the optional's layout decides.
    Optional {
        payload: Type,
        payload_counted: bool,
    },
    /// A string: the runtime frees it.
    String,
    /// A struct, class, enum or trait value: released through a drop thunk
    /// (see [`super::DropThunk`] and [`super::Release`]).
    Named {
        name: String,
        args: Option<Vec<TypeArgument>>,
    },
    /// A closure: released through the environment drop thunk its header
    /// names (see [`super::ClosureEnv`]), or freed in place when the header
    /// names none.
    Closure,
    /// A value held as its bytes: each counted member is released in place,
    /// and there is no block to free.
    Inline { members: Vec<InlineMember> },
    /// Anything else: the block is freed.
    Block,
}

/// One counted word among the bytes of a value held as them: what a copy of
/// the value retains and its end releases. The word is null where the member
/// is an absent optional or was moved out, and then neither touches anything.
#[derive(Debug, Clone, PartialEq)]
pub struct InlineMember {
    /// Where the word sits, from the value's first byte.
    pub offset: u32,
    /// Where the presence tag of each optional around the word sits, from the
    /// value's first byte, outermost first. The word is a member only while
    /// every one of them is set: the bytes of an absent optional's payload
    /// are unspecified.
    pub present_when: Vec<u32>,
    /// The type of the block the word names, as whose value it is released.
    pub ty: Type,
}

/// A value whose counted references cannot be found, for the reason given: a
/// type argument it is released with names no type, or a member of its bytes
/// has no type the program declares. Releasing it anyway would leak them.
#[derive(Debug, Clone, PartialEq)]
pub struct UnresolvedArgument(pub String);

/// The plan for freeing a value of `kind`, read in `scope`. An alias is read
/// as the type it stands for.
pub fn release_plan(
    kind: &TypeKind,
    scope: LayoutScope<'_>,
) -> Result<ReleasePlan, UnresolvedArgument> {
    let resolved = resolve_alias(kind, scope.definitions);
    let kind = resolved.as_ref().map_or(kind, |target| &target.kind);
    if let Holding::Inline(layout) = holding(kind, scope) {
        let members = inline_members(kind, &layout, scope)?;
        return Ok(ReleasePlan::Inline { members });
    }
    let counted = |ty: &Type| released_slot(ty, scope).cloned();
    let plan = match kind.as_builtin_collection() {
        Some(BuiltinCollectionKind::Map) => ReleasePlan::Map {
            counted_value: counted(argument_type(kind, 1)?),
        },
        Some(BuiltinCollectionKind::Set) => ReleasePlan::Set,
        Some(BuiltinCollectionKind::List) => ReleasePlan::List {
            counted_element: counted(argument_type(kind, 0)?),
        },
        Some(BuiltinCollectionKind::Array) => ReleasePlan::Array {
            counted_element: counted(argument_type(kind, 0)?),
        },
        None => plan_of_other(kind, scope)?,
    };
    Ok(plan)
}

/// The plan for a value that is no built-in collection.
fn plan_of_other(
    kind: &TypeKind,
    scope: LayoutScope<'_>,
) -> Result<ReleasePlan, UnresolvedArgument> {
    let plan = match kind {
        TypeKind::Tuple(elements) => ReleasePlan::Tuple {
            counted: counted_slots(elements, kind, scope)?,
        },
        TypeKind::Option(payload) => ReleasePlan::Optional {
            payload: (**payload).clone(),
            payload_counted: released_slot(payload, scope).is_some(),
        },
        TypeKind::String => ReleasePlan::String,
        TypeKind::Custom(name, args) => ReleasePlan::Named {
            name: name.clone(),
            args: args.clone(),
        },
        TypeKind::Function(_) => ReleasePlan::Closure,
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
        | TypeKind::Identifier
        | TypeKind::RawPtr
        | TypeKind::List(_)
        | TypeKind::Array(_, _)
        | TypeKind::Map(_, _)
        | TypeKind::Set(_)
        | TypeKind::OneOf(_)
        | TypeKind::Result(_, _)
        | TypeKind::Future(_)
        | TypeKind::Meta(_)
        | TypeKind::Void
        | TypeKind::Error
        | TypeKind::Linear(_)
        | TypeKind::Generic(_, _) => ReleasePlan::Block,
    };
    Ok(plan)
}

/// The counted slots of the tuple `kind` holding `elements`.
fn counted_slots(
    elements: &[TypeArgument],
    kind: &TypeKind,
    scope: LayoutScope<'_>,
) -> Result<Vec<CountedSlot>, UnresolvedArgument> {
    let mut counted = Vec::new();
    for (index, element) in elements.iter().enumerate() {
        let ty = resolved_type(Some(element), kind)?;
        if let Some(ty) = released_slot(ty, scope) {
            counted.push(CountedSlot {
                index,
                ty: ty.clone(),
            });
        }
    }
    Ok(counted)
}

/// `ty` when a slot holding a value of it releases what it holds, one counted
/// word or the counted members of the value's bytes ([`slot_release`]); `None`
/// when the slot releases nothing.
fn released_slot<'t>(ty: &'t Type, scope: LayoutScope<'_>) -> Option<&'t Type> {
    match slot_release(&ty.kind, scope) {
        SlotRelease::Word | SlotRelease::Members => Some(ty),
        SlotRelease::Nothing => None,
    }
}

/// Every counted word among the bytes of a value of `kind`, laid out as
/// `layout`, in the order the bytes hold them.
fn inline_members(
    kind: &TypeKind,
    layout: &ValueLayout,
    scope: LayoutScope<'_>,
) -> Result<Vec<InlineMember>, UnresolvedArgument> {
    let mut members = Vec::new();
    let site = MemberSite {
        offset: 0,
        present_when: Vec::new(),
    };
    collect_inline_members(kind, layout, &site, scope, &mut members)?;
    Ok(members)
}

/// Where a value nested in the one whose members are listed sits.
struct MemberSite {
    offset: u32,
    present_when: Vec<u32>,
}

/// Append the counted words of the value of `kind` at `site`, laid out as
/// `layout`, to `members`.
fn collect_inline_members(
    kind: &TypeKind,
    layout: &ValueLayout,
    site: &MemberSite,
    scope: LayoutScope<'_>,
    members: &mut Vec<InlineMember>,
) -> Result<(), UnresolvedArgument> {
    if !layout.holds_counted() {
        return Ok(());
    }
    let resolved = resolve_alias(kind, scope.definitions);
    let kind = resolved.as_ref().map_or(kind, |target| &target.kind);
    let types = member_types(kind, scope)?;
    let mut present_when = site.present_when.clone();
    let fields = match &layout.shape {
        LayoutShape::Record => layout.fields.as_slice(),
        LayoutShape::Optional => {
            let (tag, payload) = (layout.fields.split_first())
                .ok_or_else(|| unlisted(kind, "its layout holds no presence tag"))?;
            present_when.push(site.offset + tag.offset);
            payload
        }
        LayoutShape::Enum { .. } => {
            return Err(unlisted(
                kind,
                "an enum's counted payloads are not laid out inline",
            ))
        }
    };
    if fields.len() != types.len() {
        return Err(unlisted(kind, "its members and its bytes do not match"));
    }
    for (field, ty) in fields.iter().zip(types) {
        let offset = site.offset + field.offset;
        match &field.repr {
            FieldRepr::Counted => members.push(InlineMember {
                offset,
                present_when: present_when.clone(),
                ty,
            }),
            FieldRepr::Value(inner) => {
                let nested = MemberSite {
                    offset,
                    present_when: present_when.clone(),
                };
                collect_inline_members(&ty.kind, inner, &nested, scope, members)?;
            }
            FieldRepr::Scalar(_) | FieldRepr::OptionTag | FieldRepr::Overlay(_) => {}
        }
    }
    Ok(())
}

/// The type each member of the struct, tuple or optional `kind` holds, in
/// declaration order.
fn member_types(kind: &TypeKind, scope: LayoutScope<'_>) -> Result<Vec<Type>, UnresolvedArgument> {
    let types = if let TypeKind::Option(payload) = kind {
        Some(vec![(**payload).clone()])
    } else if let TypeKind::Tuple(elements) = kind {
        elements.iter().map(argument_type_marked).collect()
    } else if let TypeKind::Custom(name, args) = kind {
        field_types(scope.definitions, name, args.as_deref())
    } else {
        None
    };
    types.ok_or_else(|| unlisted(kind, "its members have no types the program declares"))
}

/// The refusal to list the counted words of a `kind` value, for `reason`.
fn unlisted(kind: &TypeKind, reason: &str) -> UnresolvedArgument {
    UnresolvedArgument(format!(
        "the counted members of a `{kind}` held as its bytes cannot be listed: {reason}"
    ))
}

/// The type argument at `position` of the built-in collection `kind`.
fn argument_type(kind: &TypeKind, position: usize) -> Result<&Type, UnresolvedArgument> {
    let argument = if let TypeKind::List(element)
    | TypeKind::Array(element, _)
    | TypeKind::Set(element) = kind
    {
        (position == 0).then_some(&**element)
    } else if let TypeKind::Map(key, value) = kind {
        [&**key, &**value].get(position).copied()
    } else if let TypeKind::Custom(_, Some(args)) = kind {
        args.get(position)
    } else {
        None
    };
    resolved_type(argument, kind)
}

/// The type `argument` of `kind` spells. Lowering hands a release every type
/// argument substituted; one that is missing or spelled as anything but a
/// type means it did not, and is refused.
fn resolved_type<'k>(
    argument: Option<&'k TypeArgument>,
    kind: &TypeKind,
) -> Result<&'k Type, UnresolvedArgument> {
    match argument.map(|argument| &argument.node) {
        Some(TypeArgKind::Type(ty, _)) => Ok(ty),
        Some(_) | None => Err(UnresolvedArgument(format!(
            "a `{kind}` value is released with an unresolved type argument, so its \
             counted elements cannot be found"
        ))),
    }
}
