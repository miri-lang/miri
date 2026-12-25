// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! What a call to a body handing a parameter to a method of one of its type
//! parameters keeps, at the types the call binds.
//!
//! A body calling `item.stash(x)` on a value of its type parameter `T` runs
//! the `stash` of whichever type a copy binds `T` to, so its escape summary
//! records the hand-off ([`ParameterMethodHandOff`]) rather than a keep. A
//! call to the body binds `T`, and there the hand-off has one answer
//! ([`hand_off_at`]): the parameter is kept when the bound type's method
//! keeps what it is handed at the hand-off's position ([`keeper_at`]); the
//! call hands it on when it binds `T` to a type parameter of the calling
//! body, whose own copies answer; and it is lent otherwise.
//!
//! Every reader of what a call keeps asks here, with the bindings it holds:
//! the escape walk at each call it meets and the consumption check at each
//! call it checks ([`call_bindings`]), the drop-hook check at each copy of a
//! hook, the table of owned parameters at each copy of a body, and lowering
//! at each copy it compiles and each call naming one.

use std::collections::HashMap;

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::type_arguments::argument_type;
use crate::ast::types::{Type, TypeKind};

use super::call_targets::{written_callee, CallResolver};
use super::context::TypeDefinition;
use super::escape_analysis::{
    EscapeNextHop, EscapeSummary, FunctionId, KeepSite, ParameterMethodHandOff,
};

/// The type each type parameter a call or a copy binds is bound to, by the
/// parameter's name.
pub type TypeBindings = HashMap<String, Type>;

/// What a call binding a body's type parameters does with one hand-off of
/// the body.
pub(crate) enum HandOffAt {
    /// The bound type's method keeps the parameter: the body named runs it.
    Kept(FunctionId),
    /// The call binds the receiver's type parameter to the calling body's
    /// own type parameter of this name, so the calling body hands the
    /// parameter on, and each of its copies answers.
    Relayed(String),
    /// The bound type's method only reads the parameter, or the call binds
    /// no type the method can be read on.
    Lent,
}

/// What a call binding the types `bindings` does with `hand_off`.
pub(crate) fn hand_off_at(
    hand_off: &ParameterMethodHandOff,
    bindings: &TypeBindings,
    resolver: &CallResolver<'_>,
    summaries: &HashMap<FunctionId, EscapeSummary>,
) -> HandOffAt {
    let Some(bound) = bindings.get(&hand_off.type_parameter) else {
        return HandOffAt::Lent;
    };
    if let TypeKind::Generic(name, _) = &bound.kind {
        return HandOffAt::Relayed(name.clone());
    }
    let called = (hand_off.method.as_str(), hand_off.operand);
    keeper_at(bound, called, resolver, summaries).map_or(HandOffAt::Lent, HandOffAt::Kept)
}

/// The body a value of the type `bound` runs for `method` that keeps what
/// it is handed at `operand`, read off the bodies the method may run on it
/// ([`CallResolver::method_on`]); `None` when every such body only reads
/// it, or `bound` names no type a method is read on.
pub(crate) fn keeper_at(
    bound: &Type,
    (method, operand): (&str, usize),
    resolver: &CallResolver<'_>,
    summaries: &HashMap<FunctionId, EscapeSummary>,
) -> Option<FunctionId> {
    let TypeKind::Custom(type_name, _) = &bound.kind else {
        return None;
    };
    let targets = resolver.method_on(type_name, method);
    (targets.bodies.into_iter())
        .find(|body| (summaries.get(body)).is_some_and(|summary| summary.directly_escapes(operand)))
}

/// `summary`, of a body a call binding `bindings` runs, with every
/// parameter the call keeps through a hand-off kept directly, at the
/// hand-off's call into the keeping method.
pub(crate) fn summary_at_call(
    mut summary: EscapeSummary,
    bindings: &TypeBindings,
    resolver: &CallResolver<'_>,
    summaries: &HashMap<FunctionId, EscapeSummary>,
) -> EscapeSummary {
    if bindings.is_empty() {
        return summary;
    }
    for hand_off in &summary.parameter_method_hand_offs {
        let HandOffAt::Kept(keeper) = hand_off_at(hand_off, bindings, resolver, summaries) else {
            continue;
        };
        summary.direct_escapes.insert(hand_off.param);
        let site = KeepSite {
            hop: EscapeNextHop::Call {
                callee: keeper,
                param_slot: hand_off.operand,
            },
            span: hand_off.span,
        };
        summary
            .escape_next_hops
            .entry(hand_off.param)
            .or_insert(site);
    }
    summary
}

/// The types a call binds: the type arguments the type checker inferred for
/// the callee's own type parameters (`mappings`), and, for a method call,
/// the arguments its receiver's type gives the class's type parameters
/// ([`receiver_bindings`]).
pub(crate) fn call_bindings(
    call_id: usize,
    receiver: Option<&Expression>,
    (types, type_defs): (&HashMap<usize, Type>, &HashMap<String, TypeDefinition>),
    mappings: &HashMap<usize, Vec<(String, Type)>>,
) -> TypeBindings {
    let mut bindings = (receiver.and_then(|receiver| types.get(&receiver.id)))
        .map(|ty| receiver_bindings(ty, type_defs))
        .unwrap_or_default();
    let inferred = (mappings.get(&call_id).into_iter().flatten()).cloned();
    bindings.extend(inferred);
    bindings
}

/// The receiver a call through `callee` passes first, for a method call.
pub(crate) fn called_receiver(callee: &Expression) -> Option<&Expression> {
    if let ExpressionKind::Member(receiver, _) = &written_callee(callee).node {
        return Some(receiver);
    }
    None
}

/// The type each type parameter of the class `receiver` is a value of is
/// bound to by its arguments. A class named without arguments, as its own
/// body names it, binds each to itself, a type parameter of the body.
pub(crate) fn receiver_bindings(
    receiver: &Type,
    type_defs: &HashMap<String, TypeDefinition>,
) -> TypeBindings {
    let TypeKind::Custom(name, arguments) = &receiver.kind else {
        return TypeBindings::new();
    };
    let Some(generics) = type_defs.get(name).and_then(TypeDefinition::generics) else {
        return TypeBindings::new();
    };
    match arguments {
        Some(arguments) => (generics.iter().zip(arguments))
            .filter_map(|(generic, argument)| {
                Some((generic.name.clone(), argument_type(argument)?.clone()))
            })
            .collect(),
        None => (generics.iter())
            .map(|generic| {
                let open = TypeKind::Generic(generic.name.clone(), generic.bounds.clone());
                (generic.name.clone(), Type::new(open, receiver.span))
            })
            .collect(),
    }
}
