// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The type a literal written as an argument of a call is built at.
//!
//! A literal is built at the type declared for the place it is stored in, so
//! a bare value or a `None` inside it lifts to an optional declared there. A
//! collection constructor stores each argument as an element of the
//! collection it builds, a variant constructor stores each argument at a
//! payload position whose type the declared value spells, and any other call
//! stores each argument in its parameter, at the type the callee declares for
//! it. Where that type names one of the callee's type parameters, a literal
//! passed for it is inferred after the other arguments, at the type they bind
//! the parameter to: `same(xs, List([None]))` builds the list at `xs`'s type,
//! as `let ys [int?] = List([None])` builds it at the declared one.

use std::collections::HashMap;

use crate::ast::types::{BuiltinCollectionKind, FunctionTypeData, Type, TypeKind};
use crate::ast::{Expression, ExpressionKind};
use crate::error::syntax::Span;
use crate::type_checker::context::Context;
use crate::type_checker::expressions::collections::without_optional_layers;
use crate::type_checker::instantiation_requirements::spells_a_type;
use crate::type_checker::TypeChecker;

use super::CalledFunction;

/// What each argument of one call is declared to be.
pub(super) enum ArgumentLiterals<'t> {
    /// The call reads values built elsewhere; no argument is declared anything.
    Own,
    /// Every argument holds the elements of this collection type.
    Elements(Type),
    /// Each positional argument is stored at the payload type at its position.
    Payloads(Vec<Type>),
    /// Each argument is stored in the parameter it is passed for, named by
    /// its position or its name, at the type declared for it there. The
    /// signature is the callee's when it declares type parameters, which the
    /// call binds from its arguments.
    Parameters(Vec<DeclaredParameter>, Option<&'t FunctionTypeData>),
}

/// One parameter of a callee, with its type resolved as the call resolves it.
pub(super) struct DeclaredParameter {
    name: String,
    declared: Type,
    /// Whether `declared` names a layout a literal can be built at, rather
    /// than a type parameter the call binds or a type it cannot resolve.
    settled: bool,
}

/// Where an argument is written in its call.
#[derive(Clone, Copy)]
pub(super) enum ArgumentSlot<'a> {
    /// The argument at this position among the positional ones.
    Positional(usize),
    /// The argument written `name: value`.
    Named(&'a str),
}

impl ArgumentLiterals<'_> {
    /// The type declared for the argument written at `slot`.
    pub(super) fn at(&self, slot: ArgumentSlot<'_>) -> Option<Type> {
        match (self, slot) {
            (Self::Own, _) | (Self::Payloads(_), ArgumentSlot::Named(_)) => None,
            (Self::Elements(collection), _) => Some(collection.clone()),
            (Self::Payloads(payloads), ArgumentSlot::Positional(position)) => {
                payloads.get(position).cloned()
            }
            (Self::Parameters(..), _) => self
                .parameter_at(slot)
                .filter(|parameter| parameter.settled)
                .map(|parameter| parameter.declared.clone()),
        }
    }

    /// Whether the argument written at `slot` is passed for a parameter whose
    /// type names a type parameter the call binds from its arguments, so a
    /// literal written there waits for the other arguments to bind it.
    pub(super) fn waits_for_binding(&self, slot: ArgumentSlot<'_>) -> bool {
        matches!(self, Self::Parameters(_, Some(_)))
            && self
                .parameter_at(slot)
                .is_some_and(|parameter| !parameter.settled)
    }

    /// The parameter the argument written at `slot` is passed for.
    fn parameter_at(&self, slot: ArgumentSlot<'_>) -> Option<&DeclaredParameter> {
        let Self::Parameters(parameters, _) = self else {
            return None;
        };
        match slot {
            ArgumentSlot::Positional(position) => parameters.get(position),
            ArgumentSlot::Named(name) => parameters.iter().find(|p| p.name == name),
        }
    }
}

impl TypeChecker {
    /// What the arguments of a call to `callee`, typed `callee_type`, are
    /// declared to be, where the call itself is declared `context`'s
    /// declared literal.
    pub(super) fn argument_literals<'t>(
        &mut self,
        callee: CalledFunction<'_>,
        callee_type: &'t Type,
        context: &mut Context,
    ) -> ArgumentLiterals<'t> {
        if let Some(collection) = self.constructed_collection(callee_type, context) {
            return ArgumentLiterals::Elements(collection);
        }
        if let Some(payloads) = self.variant_payload_literals(callee.expression, context) {
            return ArgumentLiterals::Payloads(payloads);
        }
        // TODO: a struct constructor (a `Meta` callee) declares nothing for
        // its arguments, so a literal passed for a field is built at its own
        // type rather than the field's: `Bag(List([None]))` for an `[int?]`
        // field types the list `[void?]` and is refused. Each argument should
        // be built at its field's declared type, waiting, for a field naming a
        // type parameter, until the declaration and the other arguments bind
        // it (`bound_struct_parameters`).
        let TypeKind::Function(signature) = &callee_type.kind else {
            return ArgumentLiterals::Own;
        };
        let generic = signature.generics.is_some().then_some(signature.as_ref());
        let parameters = self.declared_parameters(signature, callee, context);
        ArgumentLiterals::Parameters(parameters, generic)
    }

    /// Each parameter of `signature` with its declared type, resolved as the
    /// call to `callee` resolves it — the callee's own type parameters in
    /// scope, as the call checks its arguments against them, and bound to the
    /// type arguments the call writes out (`second<[int?]>(..)`) — and
    /// whether a literal passed for it can be built at that type: not where
    /// it names a type parameter (the callee's own, which the call binds from
    /// its arguments, or one the call cannot name) or cannot be resolved.
    fn declared_parameters(
        &mut self,
        signature: &FunctionTypeData,
        callee: CalledFunction<'_>,
        context: &mut Context,
    ) -> Vec<DeclaredParameter> {
        let callee_parameters = super::generic_parameter_names(signature).unwrap_or_default();
        let outer = std::mem::replace(&mut self.suppress_diagnostics, true);
        // Written type arguments are resolved in the caller's scope, before
        // the callee's parameters can hide a type the caller names.
        let written = self
            .explicit_type_arguments(signature, callee, callee.expression.span, context)
            .unwrap_or_default();
        if let Some(generics) = &signature.generics {
            context.enter_scope();
            self.reading_declared_signature(callee.expression.span, |checker| {
                checker.define_generics(generics, context)
            });
        }
        let declared = signature
            .params
            .iter()
            .map(|param| {
                let resolved = self.resolve_type_expression(&param.typ, context);
                let declared = self.substitute_type(&resolved, &written);
                let settled = !self.leaves_a_type_open(&declared, &callee_parameters);
                DeclaredParameter {
                    name: param.name.clone(),
                    declared,
                    settled,
                }
            })
            .collect();
        if signature.generics.is_some() {
            context.exit_scope();
        }
        self.suppress_diagnostics = outer;
        declared
    }

    /// What the arguments inferred so far bind of the callee's type
    /// parameters; empty for a callee that declares none. An argument still
    /// `None` waits for this binding and binds nothing itself, and neither
    /// does one whose type leaves part of itself open (`None`, `Result.Err(e)`):
    /// a literal is never built at the `void?` a bare `None` is typed with.
    pub(super) fn bound_by_inferred_arguments(
        &self,
        literals: &ArgumentLiterals<'_>,
        positional: &[(&Expression, Option<Type>)],
        named: &HashMap<String, (&Expression, Option<Type>, Span)>,
        context: &Context,
    ) -> HashMap<String, Type> {
        let mut bound = HashMap::new();
        if let ArgumentLiterals::Parameters(_, Some(signature)) = literals {
            let arguments = super::arguments_by_parameter(signature, positional, named, |ty| {
                ty.as_ref()
                    .filter(|ty| !self.leaves_its_type_open(ty, context))
            });
            self.bind_generics_from_pairs(signature, arguments, &mut bound, context);
        }
        bound
    }

    /// The type a literal written at `slot` is built at once `bound` binds
    /// the callee's type parameters its parameter names; `None` while that
    /// type still names one, or names no layout.
    ///
    /// The type may name the caller's own type parameters: `second(xs,
    /// List([None]))` in a body generic over `T`, with `xs` a `[T?]`, builds
    /// the list at `[T?]`, as `let ys [T?] = List([None])` there does.
    pub(super) fn declared_once_bound(
        &self,
        literals: &ArgumentLiterals<'_>,
        slot: ArgumentSlot<'_>,
        bound: &HashMap<String, Type>,
        context: &Context,
    ) -> Option<Type> {
        let ArgumentLiterals::Parameters(_, Some(signature)) = literals else {
            return None;
        };
        let parameter = literals.parameter_at(slot)?;
        let callee_parameters = super::generic_parameter_names(signature).unwrap_or_default();
        let leaves_unbound = spells_a_type(&parameter.declared.kind, &|kind| {
            matches!(kind, TypeKind::Generic(name, _) | TypeKind::Custom(name, None)
                if callee_parameters.contains(name) && !bound.contains_key(name))
        });
        if leaves_unbound {
            return None;
        }
        let declared = self.substitute_type(&parameter.declared, bound);
        let names_no_error = !spells_a_type(&declared.kind, &|kind| kind == &TypeKind::Error);
        (names_no_error && self.names_only_types_in_scope(&declared, context)).then_some(declared)
    }

    /// Whether `ty` names a type it does not settle: a type parameter, one of
    /// `callee_parameters` however it resolved, a name no declaration takes,
    /// or a type an error stands in for. A literal built at such a type would
    /// be built at a name rather than a layout.
    fn leaves_a_type_open(&self, ty: &Type, callee_parameters: &[String]) -> bool {
        spells_a_type(&ty.kind, &|kind| {
            matches!(kind, TypeKind::Generic(..) | TypeKind::Error)
                || matches!(kind, TypeKind::Custom(name, arguments)
                    if callee_parameters.contains(name)
                        || (arguments.is_none()
                            && !self.type_table.global_type_definitions.contains_key(name.as_str())))
        })
    }

    /// The collection type a literal among the arguments of a call to
    /// `callee_type` is built at: the one a collection constructor names
    /// (`List<int?>(..)`), or, when it names no element type, the one its
    /// binding declares. `None` for any other call.
    fn constructed_collection(&self, callee_type: &Type, context: &Context) -> Option<Type> {
        let built = constructed_collection_type(callee_type)?;
        if leaves_its_elements_to_the_declaration(callee_type) {
            return (context.declared_literal.as_ref())
                .map(|declared| without_optional_layers(declared).clone());
        }
        Some(built.clone())
    }

    /// Whether `value`, passed where the callee declares a type parameter,
    /// waits for the call's other arguments to bind it, because it builds its
    /// value at the type declared for it. A call does only when it constructs
    /// a collection whose element type it leaves to that declaration
    /// (`List([None])`) or a variant whose payloads it stores there
    /// (`Some(None)`); any other call returns a type of its own, so it is
    /// inferred with the arguments that bind the parameter:
    /// `same(absent(), List([None]))` builds the list at what `absent` returns.
    pub(super) fn waits_for_the_other_arguments(
        &self,
        value: &Expression,
        context: &Context,
    ) -> bool {
        let ExpressionKind::Call(callee, _) = &value.node else {
            return crate::type_checker::expressions::builds_the_declared_literal(&value.node);
        };
        if let ExpressionKind::Identifier(name, _) = &callee.node {
            return self.called_name_builds_at_its_declaration(name, context);
        }
        // Otherwise only a variant named through its enum, `E.V(..)`, does.
        self.is_variant_constructor(callee, context)
    }

    /// The payload type at each position of the variant `callee` constructs,
    /// where the call itself is declared `context`'s declared literal.
    fn variant_payload_literals(
        &self,
        callee: &Expression,
        context: &Context,
    ) -> Option<Vec<Type>> {
        let declared = context.declared_literal.as_ref()?;
        self.variant_payloads_at(callee, declared, context)
    }

    /// The payload type at each position of the variant `callee` constructs,
    /// built at `built` — what each argument of the constructor is stored at.
    /// It is read from the constructor's own signature: its type parameters
    /// are bound by matching the value it returns against `built`, and each
    /// parameter is that binding's payload. `Some([None])` where an
    /// `[String?; 1]?` is declared stores its argument at `[String?; 1]`;
    /// `E.R(5, s)` built at `E<String, i128>` stores `5` at `i128`.
    ///
    /// `None` when `callee` constructs no variant or `built` is not a value
    /// this variant builds.
    ///
    /// TODO: a bare number in a payload declared as an optional of a narrower
    /// type is built at its own width: `Result.Ok(5)` where a
    /// `Result<i8?, String>` is returned is refused as a `Result<int, E>`,
    /// though a `Result<int?, String>` accepts it.
    pub(crate) fn variant_payloads_at(
        &self,
        callee: &Expression,
        built: &Type,
        context: &Context,
    ) -> Option<Vec<Type>> {
        if !self.constructs_a_variant(callee, context) {
            return None;
        }
        let TypeKind::Function(signature) = &self.get_type(callee.id)?.kind else {
            return None;
        };
        let returned = self
            .extract_type_from_expression(signature.return_type.as_ref()?)
            .ok()?;
        let (returned, built) = matched_optional_depth(&returned, built);
        let mut bindings = HashMap::new();
        self.infer_generic_types(returned, built, &mut bindings);
        let bound = self.substitute_type(returned, &bindings);
        if !self.binds_every_parameter(returned, &bindings)
            || !self.are_compatible(built, &bound, context)
        {
            return None;
        }
        self.bound_parameters(signature, &bindings)
    }

    /// Whether `bindings` binds every type parameter `returned` spells: one
    /// left open would hand an argument a type still naming it. Matching
    /// `returned` against itself binds each parameter it spells to itself.
    fn binds_every_parameter(&self, returned: &Type, bindings: &HashMap<String, Type>) -> bool {
        let mut spelled = HashMap::new();
        self.infer_generic_types(returned, returned, &mut spelled);
        spelled.keys().all(|name| bindings.contains_key(name))
    }

    /// Each parameter of `signature` with `bindings` substituted, `None` when
    /// one cannot be read as a type.
    fn bound_parameters(
        &self,
        signature: &FunctionTypeData,
        bindings: &HashMap<String, Type>,
    ) -> Option<Vec<Type>> {
        signature
            .params
            .iter()
            .map(|param| {
                let written = self.extract_type_from_expression(&param.typ).ok()?;
                Some(self.substitute_type(&written, bindings))
            })
            .collect()
    }
}

/// `returned` and `declared` with the optional layers only one of them
/// spells taken off, so the two describe the same value. A variant of an
/// enum built where an optional of it is declared is lifted into it
/// (`E.V(..)` where `E<..>?` is), and a constructor of an optional handed the
/// payload of the optional it is lifted into (an element `Some(..)` of a
/// literal whose elements are declared optional) builds that payload's
/// optional.
fn matched_optional_depth<'t>(returned: &'t Type, declared: &'t Type) -> (&'t Type, &'t Type) {
    match (optional_payload(returned), optional_payload(declared)) {
        (Some(payload), None) => matched_optional_depth(payload, declared),
        (None, Some(payload)) => matched_optional_depth(returned, payload),
        (Some(_), Some(_)) | (None, None) => (returned, declared),
    }
}

/// The built-in collection a call to `callee_type` constructs, as written
/// at the call: `List` in `List(..)`, `List<int?>` in `List<int?>(..)`.
fn constructed_collection_type(callee_type: &Type) -> Option<&Type> {
    let TypeKind::Meta(built) = &callee_type.kind else {
        return None;
    };
    let TypeKind::Custom(name, _) = &built.kind else {
        return None;
    };
    BuiltinCollectionKind::from_name(name).map(|_| built.as_ref())
}

/// Whether a call to `callee_type` constructs a built-in collection without
/// naming its element type (`List(..)`), leaving it to the type declared for
/// the value it builds.
pub(in crate::type_checker::expressions) fn leaves_its_elements_to_the_declaration(
    callee_type: &Type,
) -> bool {
    constructed_collection_type(callee_type)
        .is_some_and(|built| matches!(built.kind, TypeKind::Custom(_, None)))
}

/// The payload of `ty` when it is an optional.
fn optional_payload(ty: &Type) -> Option<&Type> {
    if let TypeKind::Option(payload) = &ty.kind {
        Some(payload)
    } else {
        None
    }
}
