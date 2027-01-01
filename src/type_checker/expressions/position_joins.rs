// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The type values with no declared type join at when no one value's type
//! holds the others: their types joined position by position.
//!
//! A bare value and an optional of its type join at that optional, at any
//! depth and at any tuple position, so `[(7, 1), (Some(2), 1)]` holds
//! `(int?, int)` values whichever element comes first, and
//! `[(Some(1), 2), (3, Some(4))]` holds `(int?, int?)` ones. Two classes
//! neither of which holds the other join at the nearest base class both
//! extend, so `[Some(b), c]` with `B` and `C` extending `A` holds `A?`
//! values. A literal is
//! built at the joined type, as it would be were that type declared; a value
//! read from elsewhere keeps the layout it was built at, so it is accepted
//! only where the joined type holds it as it is.
//!
//! Where that join cannot hold a value read from elsewhere as it is, a tuple or
//! collection literal or a generic struct construction built from numbers
//! written in the source is built at the type of the sibling that holds
//! every value: with `t` an `(f32, f32)` and `place` a `Vec2<f32>`,
//! `[t, (1.0, 2.0)]` holds `(f32, f32)` values and `place if k else
//! Vec2(7.0, 8.0)` is a `Vec2<f32>`, as each literal would be where that
//! type is declared. A bare number is no such literal: beside an `f32` it
//! is a `float`, joined at the wider width.

use crate::ast::factory::make_type;
use crate::ast::type_arguments::{TypeArgKind, TypeArgument};
use crate::ast::types::{BuiltinCollectionKind, Type, TypeKind};
use crate::ast::{Expression, ExpressionKind};
use crate::type_checker::context::Context;
use crate::type_checker::expressions::collections::{
    holder_candidates, is_bare_none, literal_built_at, literal_values,
};
use crate::type_checker::TypeChecker;

/// One value joined with its siblings: the expression it is typed by, or
/// `None` for a branch ending on an `if` statement, and its type.
pub(crate) type JoinedPart<'e> = (Option<&'e Expression>, &'e Type);

impl TypeChecker {
    /// The type `parts` join at position by position, else the one
    /// sibling's type every part is held at ([`Self::sibling_holding_all`]),
    /// with each part recorded at it; `None`, recording nothing, when
    /// neither holds every part.
    pub(crate) fn hold_at_position_join(
        &mut self,
        parts: &[JoinedPart<'_>],
        context: &mut Context,
    ) -> Option<Type> {
        let position_joined = self
            .position_join(parts.iter().map(|(_, ty)| *ty), context)
            .filter(|joined| self.holds_every_part(parts, joined, context));
        let joined = position_joined.or_else(|| self.sibling_holding_all(parts, context))?;
        self.record_parts_at(parts, &joined, context);
        Some(joined)
    }

    /// The type of the one part among `parts` at which every other part may
    /// be held, a literal built from numbers written in the source built
    /// there: `(f32, f32)` for `[t, (1.0, 2.0)]` with `t` an `(f32, f32)`.
    /// `None` when no part's type holds them all, or when two do, so the
    /// order the parts are written in never decides.
    fn sibling_holding_all(&self, parts: &[JoinedPart<'_>], context: &Context) -> Option<Type> {
        let mut holding = (holder_candidates(parts.iter().map(|(_, ty)| *ty)).into_iter())
            .map(|holder| parts[holder].1)
            .filter(|holder| self.holds_every_part(parts, holder, context));
        let holder = holding.next()?;
        holding.next().is_none().then(|| holder.clone())
    }

    /// Whether every one of `parts` may be held at `target`, judged without
    /// recording anything.
    fn holds_every_part(&self, parts: &[JoinedPart<'_>], target: &Type, context: &Context) -> bool {
        (parts.iter()).all(|(value, ty)| self.holds_part_at(*value, ty, target, context))
    }

    /// Whether every one of `parts` may be held at `target`, each recorded
    /// at it when they all may; nothing is recorded when one may not.
    pub(crate) fn hold_parts_at(
        &mut self,
        parts: &[JoinedPart<'_>],
        target: &Type,
        context: &mut Context,
    ) -> bool {
        let every_held = self.holds_every_part(parts, target, context);
        if every_held {
            self.record_parts_at(parts, target, context);
        }
        every_held
    }

    /// Records each of `parts`, every one of which may be held at `target`,
    /// at the type it is built at there.
    fn record_parts_at(&mut self, parts: &[JoinedPart<'_>], target: &Type, context: &mut Context) {
        for (value, ty) in parts {
            self.part_is_held_at(*value, ty, target, context);
        }
    }

    /// The type `types` join at position by position, or `None` where two of
    /// them have none.
    fn position_join<'t>(
        &self,
        types: impl IntoIterator<Item = &'t Type>,
        context: &Context,
    ) -> Option<Type> {
        let mut types = types.into_iter();
        let first = types.next()?.clone();
        types.try_fold(first, |joined, ty| self.joined_pair(&joined, ty, context))
    }

    /// The type `known` and `next` join at: an optional and a bare value of
    /// its payload at the optional, two tuples of one length position by
    /// position, two built-in collections of one kind element type by
    /// element type, and any other pair at whichever of the two holds the
    /// other (a base class beside its subclass, the wider of two number
    /// widths), else at the nearest base class both extend. A bare `None`
    /// names no payload, so it joins only with an optional.
    fn joined_pair(&self, known: &Type, next: &Type, context: &Context) -> Option<Type> {
        if known.kind == next.kind {
            return Some(known.clone());
        }
        if is_bare_none(next) {
            return matches!(known.kind, TypeKind::Option(_)).then(|| known.clone());
        }
        if is_bare_none(known) {
            return matches!(next.kind, TypeKind::Option(_)).then(|| next.clone());
        }
        let known_payload = optional_payload(known);
        let next_payload = optional_payload(next);
        if known_payload.is_some() || next_payload.is_some() {
            let joined = self.joined_pair(
                known_payload.unwrap_or(known),
                next_payload.unwrap_or(next),
                context,
            )?;
            return Some(make_type(TypeKind::Option(Box::new(joined))));
        }
        if let (TypeKind::Tuple(known_parts), TypeKind::Tuple(next_parts)) =
            (&known.kind, &next.kind)
        {
            return self.joined_tuple(known_parts, next_parts, context);
        }
        if let Some(joined) = self.joined_collection(known, next, context) {
            return Some(joined);
        }
        if self.are_compatible(known, next, context) {
            return Some(known.clone());
        }
        if self.are_compatible(next, known, context) {
            return Some(next.clone());
        }
        self.nearest_common_base(known, next, context)
    }

    /// The nearest class `known` extends that holds `next`: the base class
    /// two classes neither of which holds the other join at. `None` where
    /// `known` is no class or no class it extends holds `next`.
    fn nearest_common_base(&self, known: &Type, next: &Type, context: &Context) -> Option<Type> {
        (self.base_classes_of(known).into_iter())
            .find(|base| self.are_compatible(base, next, context))
    }

    /// The tuple two tuples of one length join at, each position joined with
    /// [`Self::joined_pair`]; `None` for tuples of two lengths.
    fn joined_tuple(
        &self,
        known_parts: &[TypeArgument],
        next_parts: &[TypeArgument],
        context: &Context,
    ) -> Option<Type> {
        if known_parts.len() != next_parts.len() {
            return None;
        }
        let joined = (known_parts.iter().zip(next_parts))
            .map(|(known_part, next_part)| {
                let known_part = self.extract_type_from_argument(known_part).ok()?;
                let next_part = self.extract_type_from_argument(next_part).ok()?;
                let part = self.joined_pair(&known_part, &next_part, context)?;
                Some(self.create_type_argument(part))
            })
            .collect::<Option<Vec<_>>>()?;
        Some(make_type(TypeKind::Tuple(joined)))
    }

    /// The collection two built-in collections of one kind join at, each
    /// type argument joined with [`Self::joined_pair`] and any other argument
    /// (an array's size) taken from `known`: a literal of another size is
    /// then refused where it is held. `None` for any other pair.
    fn joined_collection(&self, known: &Type, next: &Type, context: &Context) -> Option<Type> {
        let (
            TypeKind::Custom(name, Some(known_args)),
            TypeKind::Custom(next_name, Some(next_args)),
        ) = (&known.kind, &next.kind)
        else {
            return None;
        };
        if name != next_name
            || known_args.len() != next_args.len()
            || BuiltinCollectionKind::from_name(name).is_none()
        {
            return None;
        }
        let joined = (known_args.iter().zip(next_args))
            .map(|(known_arg, next_arg)| {
                let (TypeArgKind::Type(..), TypeArgKind::Type(..)) =
                    (&known_arg.node, &next_arg.node)
                else {
                    return Some(known_arg.clone());
                };
                let known_arg = self.extract_type_from_argument(known_arg).ok()?;
                let next_arg = self.extract_type_from_argument(next_arg).ok()?;
                let arg = self.joined_pair(&known_arg, &next_arg, context)?;
                Some(self.create_type_argument(arg))
            })
            .collect::<Option<Vec<_>>>()?;
        Some(make_type(TypeKind::Custom(name.clone(), Some(joined))))
    }

    /// Whether `value`, typed `ty`, may be held where `joined` is: a bare
    /// value where an optional of it is, as that optional's `Some`, and a
    /// tuple or collection literal each of whose elements may be held at its
    /// position.
    pub(crate) fn holds_part_at(
        &self,
        value: Option<&Expression>,
        ty: &Type,
        joined: &Type,
        context: &Context,
    ) -> bool {
        let holder = Self::lifted_part_holder(ty, joined);
        self.literal_holds_at(value, ty, holder, context)
    }

    /// Whether `value`, typed `ty`, may be stored where `target` is, building
    /// a tuple or collection literal at `target`'s element types and a
    /// generic struct construction from written numbers at its type
    /// arguments: the check [`Self::accepts_value_at`] runs, made without
    /// recording anything.
    fn literal_holds_at(
        &self,
        value: Option<&Expression>,
        ty: &Type,
        target: &Type,
        context: &Context,
    ) -> bool {
        if self.are_compatible(target, ty, context) {
            return true;
        }
        let Some(value) = value else {
            return false;
        };
        if self.construction_takes(value, target, context) {
            return true;
        }
        let (ExpressionKind::Tuple(elements), TypeKind::Tuple(targets)) =
            (&value.node, &target.kind)
        else {
            return self.collection_literal_holds_at(value, ty, target, context);
        };
        elements.len() == targets.len()
            && elements.iter().zip(targets).all(|(element, target)| {
                let (Some(element_type), Ok(target)) = (
                    self.get_type(element.id),
                    self.extract_type_from_argument(target),
                ) else {
                    return false;
                };
                self.element_holds_at(element, element_type, &target, context)
            })
    }

    /// Whether `element`, typed `ty` and written inside a tuple or
    /// collection literal, may be built where `target` is: as any value may
    /// ([`Self::literal_holds_at`]), or as a number written in the source
    /// that takes `target`'s width there.
    fn element_holds_at(
        &self,
        element: &Expression,
        ty: &Type,
        target: &Type,
        context: &Context,
    ) -> bool {
        self.literal_holds_at(Some(element), ty, target, context)
            || self.written_number_takes_width(element, ty, target, context)
    }

    /// Whether the collection literal `value`, typed `ty`, may be built at
    /// `target`, a built-in collection of its shape: each element built in
    /// place may be held at the element type, and each read from elsewhere
    /// is held by a layer of it (`element_holder_of`). The check `literal_fits` runs, made without recording
    /// anything.
    fn collection_literal_holds_at(
        &self,
        value: &Expression,
        ty: &Type,
        target: &Type,
        context: &Context,
    ) -> bool {
        let Some((element_count, elements)) = literal_values(value) else {
            return false;
        };
        let (TypeKind::Custom(target_name, Some(target_args)), TypeKind::Custom(name, Some(args))) =
            (&target.kind, &ty.kind)
        else {
            return false;
        };
        if BuiltinCollectionKind::from_name(target_name).is_none() {
            return false;
        }
        let built = literal_built_at(name, args, target_args, element_count);
        self.are_compatible(target, &built, context)
            && elements.iter().all(|(element, position)| {
                let element_target = target_args
                    .get(*position)
                    .map(|arg| self.extract_type_from_argument(arg));
                let (Some(element_type), Some(Ok(element_target))) =
                    (self.get_type(element.id), element_target)
                else {
                    return false;
                };
                if self.builds_in_place(element, context) {
                    self.element_holds_at(element, element_type, &element_target, context)
                } else {
                    (self.element_holder_of(&element_target, element_type, context)).is_some()
                }
            })
    }
}

/// The payload of `ty` where it is an optional.
fn optional_payload(ty: &Type) -> Option<&Type> {
    if let TypeKind::Option(payload) = &ty.kind {
        Some(payload)
    } else {
        None
    }
}
