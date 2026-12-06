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
//! it, unless that type names a type parameter the call has not yet bound.

use std::collections::HashMap;

use crate::ast::types::{BuiltinCollectionKind, FunctionTypeData, Type, TypeKind};
use crate::ast::Expression;
use crate::type_checker::context::Context;
use crate::type_checker::instantiation_requirements::spells_a_type;
use crate::type_checker::TypeChecker;

/// What each argument of one call is declared to be.
pub(super) enum ArgumentLiterals {
    /// The call reads values built elsewhere; no argument is declared anything.
    Own,
    /// Every argument holds the elements of this collection type.
    Elements(Type),
    /// Each positional argument is stored at the payload type at its position.
    Payloads(Vec<Type>),
    /// Each argument is stored in the parameter it is passed for, named by
    /// its position or its name, at the type declared for it there; `None`
    /// where that type is left to the call to bind.
    Parameters(Vec<(String, Option<Type>)>),
}

/// Where an argument is written in its call.
#[derive(Clone, Copy)]
pub(super) enum ArgumentSlot<'a> {
    /// The argument at this position among the positional ones.
    Positional(usize),
    /// The argument written `name: value`.
    Named(&'a str),
}

impl ArgumentLiterals {
    /// The type declared for the argument written at `slot`.
    pub(super) fn at(&self, slot: ArgumentSlot<'_>) -> Option<Type> {
        match (self, slot) {
            (Self::Own, _) | (Self::Payloads(_), ArgumentSlot::Named(_)) => None,
            (Self::Elements(collection), _) => Some(collection.clone()),
            (Self::Payloads(payloads), ArgumentSlot::Positional(position)) => {
                payloads.get(position).cloned()
            }
            (Self::Parameters(parameters), ArgumentSlot::Positional(position)) => {
                parameters.get(position).and_then(|(_, ty)| ty.clone())
            }
            (Self::Parameters(parameters), ArgumentSlot::Named(name)) => parameters
                .iter()
                .find(|(parameter, _)| parameter == name)
                .and_then(|(_, ty)| ty.clone()),
        }
    }
}

impl TypeChecker {
    /// What the arguments of a call to `callee`, typed `callee_type`, are
    /// declared to be, where the call itself is declared `context`'s
    /// declared literal.
    pub(super) fn argument_literals(
        &mut self,
        callee: &Expression,
        callee_type: &Type,
        context: &Context,
    ) -> ArgumentLiterals {
        if let Some(collection) = self.constructed_collection(callee_type, context) {
            return ArgumentLiterals::Elements(collection);
        }
        if let Some(payloads) = self.variant_payload_literals(callee, context) {
            return ArgumentLiterals::Payloads(payloads);
        }
        let TypeKind::Function(signature) = &callee_type.kind else {
            return ArgumentLiterals::Own;
        };
        ArgumentLiterals::Parameters(self.declared_parameters(signature, context))
    }

    /// Each parameter of `signature` by name, with the type a literal passed
    /// for it is built at: its declared type, resolved as the call resolves
    /// it, or `None` where that type names a type parameter (the callee's
    /// own, which the call binds from its arguments, or one the call cannot
    /// name) or cannot be resolved.
    fn declared_parameters(
        &mut self,
        signature: &FunctionTypeData,
        context: &Context,
    ) -> Vec<(String, Option<Type>)> {
        let callee_parameters = super::generic_parameter_names(signature).unwrap_or_default();
        let outer = std::mem::replace(&mut self.suppress_diagnostics, true);
        let declared = signature
            .params
            .iter()
            .map(|param| {
                let ty = self.resolve_type_expression(&param.typ, context);
                let settled = !self.leaves_a_type_open(&ty, &callee_parameters);
                (param.name.clone(), settled.then_some(ty))
            })
            .collect();
        self.suppress_diagnostics = outer;
        declared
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
        let TypeKind::Meta(built) = &callee_type.kind else {
            return None;
        };
        let TypeKind::Custom(name, arguments) = &built.kind else {
            return None;
        };
        BuiltinCollectionKind::from_name(name)?;
        if arguments.is_none() {
            return context.declared_literal.clone();
        }
        Some(built.as_ref().clone())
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

/// The payload of `ty` when it is an optional.
fn optional_payload(ty: &Type) -> Option<&Type> {
    if let TypeKind::Option(payload) = &ty.kind {
        Some(payload)
    } else {
        None
    }
}
