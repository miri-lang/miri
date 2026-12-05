// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The type a literal written as an argument of a call is built at.
//!
//! A literal is built at the type declared for the place it is stored in, so
//! a bare value or a `None` inside it lifts to an optional declared there. A
//! call's arguments are its own unless the call builds the value its
//! location declares: a collection constructor stores each argument as an
//! element of the collection it builds, and a variant constructor stores
//! each argument at a payload position whose type the declared value spells.

use std::collections::HashMap;

use crate::ast::types::{BuiltinCollectionKind, FunctionTypeData, Type, TypeKind};
use crate::ast::Expression;
use crate::type_checker::context::Context;
use crate::type_checker::TypeChecker;

/// What each argument of one call is declared to be.
pub(super) enum ArgumentLiterals {
    /// The call reads values built elsewhere; no argument is declared anything.
    Own,
    /// Every argument holds the elements of this collection type.
    Elements(Type),
    /// Each positional argument is stored at the payload type at its position.
    Payloads(Vec<Type>),
}

impl ArgumentLiterals {
    /// The type declared for the positional argument at `position`, or for a
    /// named argument when `position` is `None`.
    pub(super) fn at(&self, position: Option<usize>) -> Option<Type> {
        match (self, position) {
            (Self::Own, _) | (Self::Payloads(_), None) => None,
            (Self::Elements(collection), _) => Some(collection.clone()),
            (Self::Payloads(payloads), Some(position)) => payloads.get(position).cloned(),
        }
    }
}

impl TypeChecker {
    /// What the arguments of a call to `callee`, typed `callee_type`, are
    /// declared to be, where the call itself is declared `context`'s
    /// declared literal.
    pub(super) fn argument_literals(
        &self,
        callee: &Expression,
        callee_type: &Type,
        context: &Context,
    ) -> ArgumentLiterals {
        if let Some(collection) = self.constructed_collection(callee_type, context) {
            return ArgumentLiterals::Elements(collection);
        }
        self.variant_payload_literals(callee, context)
            .map_or(ArgumentLiterals::Own, ArgumentLiterals::Payloads)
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
