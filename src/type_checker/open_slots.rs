// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The open slots of a type: the positions a value left for a later use of it
//! to name.
//!
//! A value written with a type argument nobody named leaves that position
//! open: the `'T` of a payload-less variant (`Slot.Empty` is a `Slot<'T>`), the
//! argument a variant's payload does not name (`'B` in an `E<String, 'B>`), the
//! element, key or value of an empty literal, and the payload of a bare `None`,
//! which is typed `void?`. All are one thing, and this module is where they
//! are found, told apart and filled.
//!
//! Two positions may be spelled alike (`Pair<Slot<'T>, Slot<'T>>`) and still be
//! filled by different types, so a slot is its position in the type, counted
//! in the order the type is written. [`OpenSlots`] spells a type with each of
//! its slots marked by that number, and the mark survives every substitution
//! the type goes through on the way from a binding to a field of it.

use crate::ast::bounds::Bounds;
use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::literal::Literal;
use crate::ast::type_arguments::{
    argument_type_at, argument_type_marked, type_argument, TypeArgument,
};
use crate::ast::types::{open_argument_name, BuiltinCollectionKind, Type, TypeKind};
use crate::type_checker::context::{Context, TypeDefinition};
use crate::type_checker::generics::{argument_pairs, declares_parameter};
use crate::type_checker::TypeChecker;
use std::collections::HashMap;

/// A type with each of its open slots marked by its position.
#[derive(Debug, Clone)]
pub(crate) struct OpenSlots {
    /// The type, every slot spelled as its mark.
    marked: Type,
    /// What each slot was spelled as before it was marked, by position.
    spelled: Vec<Type>,
}

/// What one use of a value names for one of its slots.
#[derive(Debug, Clone)]
pub(crate) struct NamedSlot {
    /// The slot, by its position in the type the use reads the value at.
    pub(crate) slot: usize,
    /// The type the use names for it.
    pub(crate) ty: Type,
}

impl OpenSlots {
    /// The open slots of `ty`, read where `context` declares the parameters a
    /// body may spell.
    pub(crate) fn of(ty: &Type, context: &Context) -> Self {
        let mut spelled = Vec::new();
        let marked = mark(ty, context, &mut spelled);
        Self { marked, spelled }
    }

    /// How many slots the type leaves open.
    pub(crate) fn len(&self) -> usize {
        self.spelled.len()
    }

    /// The type with each slot `fill` names taken from it, and every other
    /// slot left open as it was spelled.
    pub(crate) fn filled(
        &self,
        checker: &TypeChecker,
        fill: impl Fn(usize) -> Option<Type>,
    ) -> Type {
        let filled: HashMap<String, Type> = (self.spelled.iter().enumerate())
            .map(|(slot, spelled)| {
                (
                    slot_mark(slot),
                    fill(slot).unwrap_or_else(|| spelled.clone()),
                )
            })
            .collect();
        checker.substitute_type(&self.marked, &filled)
    }

    /// The slots of this type each slot of `target` stands for, where `target`
    /// is the type `place`, a path starting at a value of this type, is read
    /// or written at.
    ///
    /// The slots are followed through the path where it can be read off the
    /// types. Where it cannot (the parameter of a method, a field inherited at
    /// a clause's arguments) a slot is known by its spelling, and stands for
    /// every one the value spells alike.
    fn reached_from(
        &self,
        checker: &TypeChecker,
        place: &Expression,
        target: &OpenSlots,
        context: &Context,
    ) -> Vec<Vec<usize>> {
        let holder = checker.marked_place(place, &self.marked, context);
        let held = holder.as_ref().unwrap_or(&self.marked);
        let mut reached = Vec::new();
        collect_marks(held, &mut reached);
        if holder.is_some() && reached.len() == target.spelled.len() {
            let spelling = |slot: usize| self.spelled.get(slot).cloned();
            let unmarked = self.unmarked(checker, held, &spelling);
            let read_at = target.filled(checker, |_| None);
            if unmarked.kind == read_at.kind {
                return reached.into_iter().map(|slot| vec![slot]).collect();
            }
        }
        (target.spelled.iter())
            .map(|wanted| {
                (reached.iter().copied())
                    .filter(|slot| {
                        (self.spelled.get(*slot)).is_some_and(|spelled| spelled.kind == wanted.kind)
                    })
                    .collect()
            })
            .collect()
    }

    /// `part`, spelled with this type's marks, with each replaced by what
    /// `spelling` gives it.
    fn unmarked(
        &self,
        checker: &TypeChecker,
        part: &Type,
        spelling: &dyn Fn(usize) -> Option<Type>,
    ) -> Type {
        let spelled: HashMap<String, Type> = (0..self.spelled.len())
            .filter_map(|slot| Some((slot_mark(slot), spelling(slot)?)))
            .collect();
        checker.substitute_type(part, &spelled)
    }

    /// Whether `source` names one of this type's slots ([`Self::named_by`]).
    pub(crate) fn is_named_by(&self, source: &Type, context: &Context) -> bool {
        !self.spelled.is_empty() && !self.named_by(source, context).is_empty()
    }

    /// What `source` names for the slots of this type, the type a place is
    /// read at: `source` is the type of a value stored there, or the one a
    /// read of the place is used at.
    ///
    /// A slot `source` leaves open itself is named by nothing. A parameter the
    /// enclosing body declares names one: every value there shares it.
    pub(crate) fn named_by(&self, source: &Type, context: &Context) -> Vec<NamedSlot> {
        let mut named = Vec::new();
        collect_named(&self.marked, source, true, context, &mut named);
        named
    }
}

/// How a use reaches the slots of the binding its place starts at.
#[derive(Debug, Clone)]
pub(crate) struct ReachedSlots {
    /// The type the use reads the place at.
    pub(crate) target: OpenSlots,
    /// The binding's slots each slot of `target` stands for.
    reached: Vec<Vec<usize>>,
}

impl ReachedSlots {
    /// How `place`, read or written at `target`, reaches the slots `binding`
    /// of the binding it starts at.
    pub(crate) fn new(
        checker: &TypeChecker,
        binding: &OpenSlots,
        place: &Expression,
        target: &Type,
        context: &Context,
    ) -> Self {
        let target = OpenSlots::of(target, context);
        let reached = binding.reached_from(checker, place, &target, context);
        Self { target, reached }
    }

    /// The binding's slots that `slot` of the place's type stands for.
    pub(crate) fn binding_slots(&self, slot: usize) -> &[usize] {
        self.reached.get(slot).map_or(&[], Vec::as_slice)
    }
}

impl TypeChecker {
    /// The type `place` has when the binding it starts at is typed `binding`,
    /// for a path of fields, tuple positions and elements of built-in
    /// collections; `None` where a step is none of those.
    fn marked_place(&self, place: &Expression, binding: &Type, context: &Context) -> Option<Type> {
        if let ExpressionKind::Member(object, member) = &place.node {
            let object = self.marked_place(object, binding, context)?;
            return self.marked_member(&object, member, context);
        }
        if let ExpressionKind::Index(collection, _) = &place.node {
            let collection = self.marked_place(collection, binding, context)?;
            return indexed_element(&collection);
        }
        matches!(place.node, ExpressionKind::Identifier(..)).then(|| binding.clone())
    }

    /// The type of the field or tuple position `member` names on a value of
    /// type `object`; `None` for one `object` does not declare itself.
    fn marked_member(&self, object: &Type, member: &Expression, context: &Context) -> Option<Type> {
        if let (TypeKind::Tuple(parts), ExpressionKind::Literal(Literal::Integer(position))) =
            (&object.kind, &member.node)
        {
            return parts
                .get(position.to_usize())
                .and_then(argument_type_marked);
        }
        let (TypeKind::Custom(name, Some(arguments)), ExpressionKind::Identifier(field, _)) =
            (&object.kind, &member.node)
        else {
            return None;
        };
        let definition = (context.resolve_type_definition(name))
            .or_else(|| self.type_table.global_type_definitions.get(name))?;
        let declared = match definition {
            TypeDefinition::Struct(def) => {
                let declares = |(name, _, _): &&(String, Type, _)| name == field;
                def.fields.iter().find(declares).map(|(_, ty, _)| ty)
            }
            TypeDefinition::Class(def) => (def.fields.iter())
                .find(|(name, _)| name == field)
                .map(|(_, info)| &info.ty),
            TypeDefinition::Enum(_)
            | TypeDefinition::Generic(_)
            | TypeDefinition::Alias(_)
            | TypeDefinition::Trait(_) => None,
        }?;
        let bound: HashMap<String, Type> = (definition.generics()?.iter().zip(arguments))
            .filter_map(|(generic, argument)| {
                Some((generic.name.clone(), argument_type_marked(argument)?))
            })
            .collect();
        Some(self.substitute_type(declared, &bound))
    }
}

/// The element an index reads off a built-in collection of type `collection`:
/// a map's value, the element of a list or an array.
fn indexed_element(collection: &Type) -> Option<Type> {
    let TypeKind::Custom(name, Some(arguments)) = &collection.kind else {
        return None;
    };
    let position = match BuiltinCollectionKind::from_name(name)? {
        BuiltinCollectionKind::Array | BuiltinCollectionKind::List => 0,
        BuiltinCollectionKind::Map => 1,
        BuiltinCollectionKind::Set => return None,
    };
    argument_type_at(arguments, position).cloned()
}

/// The spelling a slot is marked with: an open argument no program and no
/// constructor writes.
fn slot_mark(slot: usize) -> String {
    open_argument_name(&format!("#{slot}"))
}

/// The slot `name` marks, if it is a mark.
fn marked_slot(name: &str) -> Option<usize> {
    name.strip_prefix(open_argument_name("#").as_str())?
        .parse()
        .ok()
}

/// `ty` with each of its open slots replaced by its mark, and what it was
/// spelled as pushed to `spelled`.
fn mark(ty: &Type, context: &Context, spelled: &mut Vec<Type>) -> Type {
    if matches!(ty.kind, TypeKind::Generic(..)) {
        return if declares_parameter(&ty.kind, context) {
            ty.clone()
        } else {
            take_slot(ty, spelled)
        };
    }
    if let TypeKind::Option(payload) = &ty.kind {
        let payload = if matches!(payload.kind, TypeKind::Void) {
            take_slot(payload, spelled)
        } else {
            mark(payload, context, spelled)
        };
        return Type::new(TypeKind::Option(Box::new(payload)), ty.span);
    }
    Type::new(mark_arguments(&ty.kind, context, spelled), ty.span)
}

/// The mark of the next slot, which is spelled `slot`.
fn take_slot(slot: &Type, spelled: &mut Vec<Type>) -> Type {
    let name = slot_mark(spelled.len());
    spelled.push(slot.clone());
    Type::new(TypeKind::Generic(name, Bounds::none()), slot.span)
}

/// `kind` with the slots of each of its type arguments marked. A type that
/// names no argument a value could have left open is kept, and so is a
/// function type, whose parameters are fixed where it is written.
fn mark_arguments(kind: &TypeKind, context: &Context, spelled: &mut Vec<Type>) -> TypeKind {
    let mut argument = |argument: &TypeArgument| match argument_type_marked(argument) {
        Some(ty) => type_argument(mark(&ty, context, spelled)),
        None => argument.clone(),
    };
    if let TypeKind::Custom(name, Some(arguments)) = kind {
        let arguments = arguments.iter().map(argument).collect();
        TypeKind::Custom(name.clone(), Some(arguments))
    } else if let TypeKind::Tuple(parts) = kind {
        TypeKind::Tuple(parts.iter().map(argument).collect())
    } else if let TypeKind::List(element) = kind {
        TypeKind::List(Box::new(argument(element)))
    } else if let TypeKind::Set(element) = kind {
        TypeKind::Set(Box::new(argument(element)))
    } else if let TypeKind::Map(key, value) = kind {
        TypeKind::Map(Box::new(argument(key)), Box::new(argument(value)))
    } else if let TypeKind::Result(ok, err) = kind {
        TypeKind::Result(Box::new(argument(ok)), Box::new(argument(err)))
    } else {
        kind.clone()
    }
}

/// The slots `part`, spelled with marks, holds, in the order it is written.
fn collect_marks(part: &Type, marks: &mut Vec<usize>) {
    if let TypeKind::Generic(name, _) = &part.kind {
        marks.extend(marked_slot(name));
    } else if let TypeKind::Option(payload) = &part.kind {
        collect_marks(payload, marks);
    } else {
        for (argument, _) in argument_pairs(part, part) {
            if let Some(ty) = argument_type_marked(argument) {
                collect_marks(&ty, marks);
            }
        }
    }
}

/// What `source` names for the marks of `target`, pushed to `named`.
/// `is_value` says whether a value of `source` is converted where it is
/// stored, so a bare value beside an optional is its payload; a type argument
/// is not.
fn collect_named(
    target: &Type,
    source: &Type,
    is_value: bool,
    context: &Context,
    named: &mut Vec<NamedSlot>,
) {
    // A type already reported as wrong names nothing, nor does a value that
    // does not exist.
    if matches!(source.kind, TypeKind::Error | TypeKind::Void) {
        return;
    }
    if let TypeKind::Generic(name, _) = &target.kind {
        let source_is_open = matches!(source.kind, TypeKind::Generic(..))
            && !declares_parameter(&source.kind, context);
        if let Some(slot) = marked_slot(name).filter(|_| !source_is_open) {
            let ty = source.clone();
            named.push(NamedSlot { slot, ty });
        }
        return;
    }
    if let TypeKind::Option(payload) = &target.kind {
        if let TypeKind::Option(other) = &source.kind {
            collect_named(payload, other, is_value, context, named);
        } else if is_value {
            collect_named(payload, source, is_value, context, named);
        }
        return;
    }
    for (target, source) in argument_pairs(target, source) {
        if let (Some(target), Some(source)) =
            (argument_type_marked(target), argument_type_marked(source))
        {
            collect_named(&target, &source, false, context, named);
        }
    }
}
