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

use std::borrow::Cow;
use std::collections::HashMap;

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::implicit_methods::INIT_METHOD_NAME;
use crate::ast::type_arguments::{argument_type, type_argument, TypeArgument};
use crate::ast::types::{Type, TypeKind};
use crate::error::syntax::Span;

use super::call_targets::{constructor_init, written_callee, CallResolver, KnownBodies};
use super::context::{resolve_method_source, GenericDefinition, MethodSource, TypeDefinition};
use super::escape_analysis::{
    CallLabel, EscapeNextHop, EscapeSummary, FunctionId, KeepSite, ParameterMethodHandOff,
};
use super::generics::{extract_value_generic, value_generic_marker_type};
use super::substitution::base_class_instantiation;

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

/// Whether a value of the type `bound` runs, for `method`, a body keeping
/// what it is handed at `operand` ([`keeper_at`]), each body's keeping read
/// off `summaries`.
pub(crate) fn keeps_at(
    bound: &Type,
    called: (&str, usize),
    type_defs: &HashMap<String, TypeDefinition>,
    summaries: &HashMap<FunctionId, EscapeSummary>,
) -> bool {
    let (types, callees) = (HashMap::new(), HashMap::new());
    let resolver = CallResolver {
        types: &types,
        type_defs,
        callees: &callees,
        bodies: KnownBodies::Summarized(summaries),
    };
    keeper_at(bound, called, &resolver, summaries).is_some()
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
                callee: CallLabel::body(keeper),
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

/// `summary`, of the `init` a constructor call through `callee` runs, at
/// the types the call binds ([`constructor_bindings`]): a parameter the
/// `init` hands to a method of one of its class's type parameters is kept
/// where the bound type's method keeps it ([`summary_at_call`]).
pub(crate) fn init_summary_at_call<'s>(
    summary: &'s EscapeSummary,
    callee: &Expression,
    (types, type_defs): (&HashMap<usize, Type>, &HashMap<String, TypeDefinition>),
    summaries: &HashMap<FunctionId, EscapeSummary>,
) -> Cow<'s, EscapeSummary> {
    if summary.parameter_method_hand_offs.is_empty() {
        return Cow::Borrowed(summary);
    }
    let bindings = constructor_bindings(callee, (types, type_defs)).unwrap_or_default();
    let callees = HashMap::new();
    let resolver = CallResolver {
        types,
        type_defs,
        callees: &callees,
        bodies: KnownBodies::Summarized(summaries),
    };
    Cow::Owned(summary_at_call(
        summary.clone(),
        &bindings,
        &resolver,
        summaries,
    ))
}

/// The types a call through `callee` binds: the type arguments the type
/// checker inferred for the callee's own type parameters (`mappings`), and,
/// for a method call, the arguments its receiver's type gives the type
/// parameters of the class declaring the body it runs
/// ([`declaring_class_bindings`]), as a constructor call's built class
/// gives them to the class declaring its `init` ([`constructor_bindings`]).
pub(crate) fn call_bindings(
    call_id: usize,
    callee: &Expression,
    (types, type_defs): (&HashMap<usize, Type>, &HashMap<String, TypeDefinition>),
    mappings: &HashMap<usize, Vec<(String, Type)>>,
) -> TypeBindings {
    let mut bindings = (called_method(callee))
        .and_then(|(receiver, method)| {
            let receiver = types.get(&receiver.id)?;
            Some(declaring_class_bindings(receiver, method, type_defs))
        })
        .or_else(|| constructor_bindings(callee, (types, type_defs)))
        .unwrap_or_default();
    let inferred = (mappings.get(&call_id).into_iter().flatten()).cloned();
    bindings.extend(inferred);
    bindings
}

/// The type each type parameter of the class declaring the `init` a
/// constructor call through `callee` runs is bound to, read off the class
/// the call builds, which the callee is typed as: of `class Child<V>
/// extends Base<V>`, `Child<Keeper>(...)` runs the `init` `Base` declares
/// at `Base<Keeper>` ([`declaring_class_bindings`]). `None` for a call
/// running no `init` ([`constructor_init`]).
pub(crate) fn constructor_bindings(
    callee: &Expression,
    (types, type_defs): (&HashMap<usize, Type>, &HashMap<String, TypeDefinition>),
) -> Option<TypeBindings> {
    constructor_init(callee, type_defs)?;
    let TypeKind::Meta(built) = &types.get(&callee.id)?.kind else {
        return None;
    };
    Some(declaring_class_bindings(built, INIT_METHOD_NAME, type_defs))
}

/// The receiver a call through `callee` passes first and the method it
/// names, for a method call.
fn called_method(callee: &Expression) -> Option<(&Expression, &str)> {
    let ExpressionKind::Member(receiver, member) = &written_callee(callee).node else {
        return None;
    };
    let ExpressionKind::Identifier(method, _) = &member.node else {
        return None;
    };
    Some((receiver, method))
}

/// The type each type parameter of the class declaring the body a value of
/// the type `receiver` runs for `method` is bound to, which is what the
/// hand-offs of that body name ([`declaring_class_at`]).
pub(crate) fn declaring_class_bindings(
    receiver: &Type,
    method: &str,
    type_defs: &HashMap<String, TypeDefinition>,
) -> TypeBindings {
    receiver_bindings(&declaring_class_at(receiver, method, type_defs), type_defs)
}

/// `receiver` as the class declaring the body it runs for `method` reaches
/// it: that class at the arguments each `extends` clause on the way up gives
/// its base ([`base_class_at`]). The clauses decide them, not the names the
/// classes give their parameters: of `class Child<V> extends Base<V>`,
/// `Child<Keeper>` reaches a method `Base` declares as `Base<Keeper>`, and
/// so does `KChild` of `class KChild extends Base<Keeper>`, which carries no
/// argument. `receiver` itself when its class declares the method, or when
/// no class on its chain does.
fn declaring_class_at<'t>(
    receiver: &'t Type,
    method: &str,
    type_defs: &HashMap<String, TypeDefinition>,
) -> Cow<'t, Type> {
    let TypeKind::Custom(class_name, _) = &receiver.kind else {
        return Cow::Borrowed(receiver);
    };
    let declaring = match resolve_method_source(type_defs, class_name, method) {
        Some(MethodSource::Declared { class, .. } | MethodSource::AbstractOnly { class, .. }) => {
            class
        }
        Some(MethodSource::Default(_)) | None => return Cow::Borrowed(receiver),
    };
    let mut current = Cow::Borrowed(receiver);
    // A circular `extends` is reported where the class is declared; the
    // bound keeps the walk from hanging before it is.
    for _ in 0..=type_defs.len() {
        if matches!(&current.kind, TypeKind::Custom(name, _) if name == declaring) {
            return current;
        }
        let Some(base) = base_class_at(&current, type_defs) else {
            break;
        };
        current = Cow::Owned(base);
    }
    Cow::Borrowed(receiver)
}

/// The class the class `class` names extends, at the arguments its
/// `extends` clause gives it when the class is reached at `class`'s
/// ([`base_class_instantiation`]): `class Child<V> extends Base<List<V>>`
/// reached as `Child<Keeper>` gives `Base<List<Keeper>>`. Named without
/// arguments, as its own body names it, the class is at its own parameters.
/// A base the clause gives no arguments, or gives arguments the class's own
/// parameters do not account for, is named bare. `None` when the class
/// extends nothing.
fn base_class_at(class: &Type, type_defs: &HashMap<String, TypeDefinition>) -> Option<Type> {
    let TypeKind::Custom(class_name, arguments) = &class.kind else {
        return None;
    };
    let Some(TypeDefinition::Class(definition)) = type_defs.get(class_name) else {
        return None;
    };
    let base = definition.base_class.as_ref()?;
    let arguments: Vec<Type> = match arguments {
        Some(arguments) => arguments.iter().map(argument_as_type).collect(),
        None => (definition.generics.iter().flatten())
            .map(|generic| open_parameter(generic, class.span))
            .collect(),
    };
    let base_arguments = base_class_instantiation(type_defs, class_name, &arguments)
        .map(|(_, base_arguments)| base_arguments.into_iter().map(type_as_argument).collect())
        .filter(|base_arguments: &Vec<TypeArgument>| !base_arguments.is_empty());
    Some(Type::new(
        TypeKind::Custom(base.clone(), base_arguments),
        class.span,
    ))
}

/// `argument` as the type the substitution of an `extends` clause reads: the
/// type it names, its nullable mark dropped as [`receiver_bindings`] drops
/// it, or the value it carries ([`value_generic_marker_type`]).
fn argument_as_type(argument: &TypeArgument) -> Type {
    argument_type(argument).map_or_else(|| value_generic_marker_type(argument.clone()), Type::clone)
}

/// `ty`, an argument [`base_class_instantiation`] gives a base, as the type
/// argument a class names it with: the value a value-generic marker carries,
/// else the type itself.
fn type_as_argument(ty: Type) -> TypeArgument {
    match extract_value_generic(&ty) {
        Some(value) => value.clone(),
        None => type_argument(ty),
    }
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
            .map(|generic| (generic.name.clone(), open_parameter(generic, receiver.span)))
            .collect(),
    }
}

/// The type parameter `generic` declares, as a type its own body names.
fn open_parameter(generic: &GenericDefinition, span: Span) -> Type {
    let open = TypeKind::Generic(generic.name.clone(), generic.bounds.clone());
    Type::new(open, span)
}
