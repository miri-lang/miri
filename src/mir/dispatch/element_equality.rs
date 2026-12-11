// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Which set elements and map keys are matched through an equality the
//! compiler synthesizes, and the symbol that equality is compiled under.
//!
//! A struct's or a tuple's `==` walks its members and an enum's compares its
//! variant and payload, or calls the `equals` it declares, so their bytes — an
//! address, a bare discriminant, or members with padding between them — say
//! nothing about whether two of them are equal. A set or map of them is
//! matched through a body lowered from that same `==`, one per instantiation,
//! which the container calls as it calls a class's `equals`. A tuple has no
//! declaration to name that body after, so it is named by the structure of
//! the tuple ([`Symbol::structural_thunk_of`]).

use crate::ast::type_arguments::TypeArgument;
use crate::ast::types::{BuiltinCollectionKind, Type, TypeKind};
use crate::mir::instantiation::monomorphized_arguments;
use crate::mir::option_layout::LayoutScope;
use crate::mir::symbol::{Symbol, ThunkKind};
use crate::type_checker::context::TypeDefinition;
use std::collections::HashMap;

/// The symbol of the synthesized equality a set of `ty` elements, or a map of
/// `ty` keys, matches through; `None` when `ty` is matched some other way, or
/// is written at arguments no instantiation spells.
pub fn synthesized_equality_symbol(
    ty: &TypeKind,
    type_defs: &HashMap<String, TypeDefinition>,
) -> Option<Symbol> {
    if let TypeKind::Tuple(_) = ty {
        return tuple_thunk_symbol(ThunkKind::Equals, ty, type_defs);
    }
    let TypeKind::Custom(name, arg_exprs) = ty else {
        return None;
    };
    let generics = match type_defs.get(name.as_str()) {
        Some(TypeDefinition::Struct(definition)) => &definition.generics,
        Some(TypeDefinition::Enum(definition)) => &definition.generics,
        Some(
            TypeDefinition::Class(_)
            | TypeDefinition::Trait(_)
            | TypeDefinition::Generic(_)
            | TypeDefinition::Alias(_),
        )
        | None => return None,
    };
    let arity = generics.as_ref().map_or(0, Vec::len);
    let args = match arg_exprs.as_deref() {
        Some(exprs) if arity > 0 => monomorphized_arguments(exprs, arity, type_defs)?,
        _ if arity > 0 => return None,
        _ => Vec::new(),
    };
    Some(Symbol::type_thunk(ThunkKind::Equals, name, &args))
}

/// The symbol of the hash a set of `ty` elements, or a map of `ty` keys,
/// places them by; `None` when `ty` is not matched through an `equals`
/// callback, and so is placed by the hash of its bytes, string or number.
///
/// Every type matched through a callback gets one, consistent with it: a
/// struct, tuple or enum hashes the parts its synthesized equality compares,
/// and a class or a built-in collection calls the `hash` it declares beside
/// its `equals`.
pub fn element_hash_symbol(
    ty: &TypeKind,
    type_defs: &HashMap<String, TypeDefinition>,
) -> Option<Symbol> {
    let (name, args): (&str, Option<Vec<TypeArgument>>) = match ty {
        TypeKind::Tuple(_) => return tuple_thunk_symbol(ThunkKind::Hash, ty, type_defs),
        TypeKind::Custom(name, args) => (name.as_str(), args.clone()),
        TypeKind::List(element) => (
            BuiltinCollectionKind::List.name(),
            Some(vec![element.as_ref().clone()]),
        ),
        TypeKind::Array(element, size) => (
            BuiltinCollectionKind::Array.name(),
            Some(vec![element.as_ref().clone(), size.as_ref().clone()]),
        ),
        TypeKind::Set(element) => (
            BuiltinCollectionKind::Set.name(),
            Some(vec![element.as_ref().clone()]),
        ),
        TypeKind::Map(key, value) => (
            BuiltinCollectionKind::Map.name(),
            Some(vec![key.as_ref().clone(), value.as_ref().clone()]),
        ),
        _ => return None,
    };
    let generics = match type_defs.get(name) {
        Some(TypeDefinition::Struct(definition)) => &definition.generics,
        Some(TypeDefinition::Enum(definition)) => &definition.generics,
        Some(TypeDefinition::Class(definition))
            if crate::type_checker::thunk_methods::is_asked_of(
                name,
                crate::type_checker::thunk_methods::ThunkQuestion::Hash,
                type_defs,
            ) =>
        {
            &definition.generics
        }
        Some(
            TypeDefinition::Class(_)
            | TypeDefinition::Trait(_)
            | TypeDefinition::Generic(_)
            | TypeDefinition::Alias(_),
        )
        | None => return None,
    };
    let arity = generics.as_ref().map_or(0, Vec::len);
    let args = match args.as_deref() {
        Some(exprs) if arity > 0 => monomorphized_arguments(exprs, arity, type_defs)?,
        _ if arity > 0 => return None,
        _ => Vec::new(),
    };
    Some(Symbol::type_thunk(ThunkKind::Hash, name, &args))
}

/// The `kind` body a set or map matches the tuple `ty` through, named by the
/// tuple's structure; `None` when a member is written at a type no
/// instantiation spells — a parameter a shared generic body leaves open —
/// the rule a struct's type arguments meet, or when the tuple is held as
/// bytes that are its value, which every container already matches by.
fn tuple_thunk_symbol(
    kind: ThunkKind,
    ty: &TypeKind,
    type_defs: &HashMap<String, TypeDefinition>,
) -> Option<Symbol> {
    let TypeKind::Tuple(members) = ty else {
        return None;
    };
    monomorphized_arguments(members, members.len(), type_defs)?;
    let held = crate::mir::type_facts::held_value_layout(ty, LayoutScope::program(type_defs));
    if held.is_some_and(|layout| layout.is_compared_by_bytes()) {
        return None;
    }
    Symbol::structural_thunk_of(kind, ty)
}

/// The symbol of the comparator a list or array of the tuple `ty` sorts
/// through, lowered from the tuple's element-by-element order; `None` when
/// `ty` is not a tuple, or is written at arguments no instantiation spells.
///
/// Unlike its equality, a tuple's order is never read from its bytes, which
/// would order it by its first word alone, so every ordered tuple sorts
/// through one.
pub fn tuple_compare_symbol(
    ty: &TypeKind,
    type_defs: &HashMap<String, TypeDefinition>,
) -> Option<Symbol> {
    let TypeKind::Tuple(members) = ty else {
        return None;
    };
    monomorphized_arguments(members, members.len(), type_defs)?;
    Symbol::structural_thunk_of(ThunkKind::Compare, ty)
}

/// The element and key types of every set and map `ty` spells, at any depth,
/// with the optionals around each opened: the types a container of them
/// matches.
pub fn matched_element_types(ty: &Type, found: &mut Vec<Type>) {
    let keyed = [BuiltinCollectionKind::Set, BuiltinCollectionKind::Map];
    element_types_of(ty, &keyed, found);
}

/// The element types of every list and array `ty` spells, at any depth, with
/// the optionals around each opened: the types a `sort()` of them orders.
pub fn ordered_element_types(ty: &Type, found: &mut Vec<Type>) {
    let sequences = [BuiltinCollectionKind::List, BuiltinCollectionKind::Array];
    element_types_of(ty, &sequences, found);
}

/// The element (or key) types of every container of one of the `containers`
/// kinds `ty` spells, at any depth, with the optionals around each opened.
fn element_types_of(ty: &Type, containers: &[BuiltinCollectionKind], found: &mut Vec<Type>) {
    match &ty.kind {
        TypeKind::Custom(name, Some(args)) => {
            let arg_types: Vec<&Type> = args
                .iter()
                .filter_map(|expr| match &expr.node {
                    crate::ast::type_arguments::TypeArgKind::Type(arg, _) => Some(arg.as_ref()),
                    _ => None,
                })
                .collect();
            let held = BuiltinCollectionKind::from_name(name)
                .filter(|kind| containers.contains(kind))
                .and_then(|_| arg_types.first().copied());
            if let Some(element) = held {
                found.push(without_optionals(element).clone());
            }
            for arg in arg_types {
                element_types_of(arg, containers, found);
            }
        }
        TypeKind::Option(inner) | TypeKind::Linear(inner) => {
            element_types_of(inner, containers, found)
        }
        TypeKind::Tuple(elements) => {
            for element in elements {
                if let crate::ast::type_arguments::TypeArgKind::Type(inner, _) = &element.node {
                    element_types_of(inner, containers, found);
                }
            }
        }
        _ => {}
    }
}

/// `ty` with every optional around it opened.
fn without_optionals(mut ty: &Type) -> &Type {
    while let TypeKind::Option(inner) = &ty.kind {
        ty = inner;
    }
    ty
}
