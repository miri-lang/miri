// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Consuming a value of an open type, decided per copy of the body.
//!
//! A trait's default is compiled once for each class inheriting it, and a
//! method of a generic class once for each instantiation. Inside the one body
//! the type checker reads, a default's `self` is `Self` and a value of the
//! class's type parameter `T` is a `T`: neither is a resource there, yet a
//! copy may read it at one. Whether keeping such a value consumes it is
//! therefore decided per copy, from one record the consumption check
//! ([`super::use_after_move`]) makes once on the shared body:
//!
//! - each site that would consume the value were it a resource, a store
//!   ([`super::use_after_move::ConsumedArguments::consumes_if_handed_on`])
//!   or a kept closure's capture
//!   ([`super::use_after_move::ConsumedArguments::captured_by`]), which MIR
//!   lowering moves at a copy whose type hands the reference on
//!   ([`hands_on_at_copy`]) and copies, funded, at any other;
//! - each use after such a site ([`OpenRefusal`]), refused for the program
//!   when some copy the type checker knows reads the value at a resource
//!   ([`ResourceTypes::holds`]), as the same body written at that type is
//!   ([`refusals_at_copies`]), and accepted otherwise.
//!
//! The copies the type checker knows are the classes inheriting a default,
//! each instantiation of a generic class's method the program reaches, and
//! each set of types the program reaches a function or a method declaring
//! type parameters of its own at
//! ([`super::reached_instantiations::ReachedCopy`]): a library collection's
//! method is judged only where the program calls it. A site some path
//! reaches a use from still never moves at a copy the type checker does not
//! know: such a copy keeps a funded copy rather than reading a value it
//! moved.

use std::collections::{HashMap, HashSet};

use super::context::{resolve_method_source, MethodSource, TypeDefinition};
use super::diagnostics::spelled;
use super::escape_analysis::{EscapeSummary, FunctionId};
use super::generics::generic_parameter_name;
use super::hand_off_keeps;
use super::instantiation_requirements::{free_function_owner, GenericBodyId};
use super::reached_instantiations::{declared_parameter_name, ReachedCopy};
use super::utils::{hands_on_a_reference, runs_drop_hook, ResourceTypes};
use crate::ast::statement::FunctionDeclarationData;
use crate::ast::types::{Type, TypeKind, SELF_TYPE_NAME};
use crate::error::syntax::Span;
use crate::error::type_error::{TypeError, TypeErrorKind};

/// A body compiled once per copy, whose values of an open type the
/// consumption check decides per copy.
#[derive(Debug, Clone)]
pub enum OpenBody {
    /// The default `method` of the trait `trait_name`, whose `self` is
    /// `Self`.
    Default { trait_name: String, method: String },
    /// The method `method` of the generic class `class`, whose own type
    /// parameters are `parameters`, in declaration order.
    GenericClassMethod {
        class: String,
        method: String,
        parameters: Vec<String>,
    },
    /// A function or a method declaring type parameters of its own,
    /// `parameters` in declaration order, compiled once per set of types
    /// the program reaches `body` at. A method's `owner` is the body its
    /// type's parameters, or a default's `Self`, are open in.
    OwnParameters {
        body: GenericBodyId,
        parameters: Vec<String>,
        owner: Option<Box<OpenBody>>,
    },
}

impl OpenBody {
    /// The body the method `method` of the type `owner` is, when the type
    /// declares type parameters: compiled once per instantiation.
    pub(crate) fn of_generic_owner(
        (owner, method): (&str, &str),
        type_definitions: &HashMap<String, TypeDefinition>,
    ) -> Option<Self> {
        let parameters: Vec<String> = (type_definitions.get(owner)?.generics()?.iter())
            .map(|generic| generic.name.clone())
            .collect();
        (!parameters.is_empty()).then(|| OpenBody::GenericClassMethod {
            class: owner.to_string(),
            method: method.to_string(),
            parameters,
        })
    }

    /// The body `decl`, declared as `function`, is: one declaring type
    /// parameters of its own is compiled once per set of types the program
    /// reaches it at, its owner's parameters open as `owner` says; any other
    /// is `owner`.
    pub(crate) fn of_declaration(
        function: &FunctionId,
        decl: &FunctionDeclarationData,
        owner: Option<Self>,
    ) -> Option<Self> {
        let parameters: Vec<String> = (decl.generics.iter().flatten())
            .filter_map(declared_parameter_name)
            .map(str::to_string)
            .collect();
        if parameters.is_empty() {
            return owner;
        }
        let body = match function {
            FunctionId::Declared(declared) => {
                (free_function_owner(&declared.module), declared.name.clone())
            }
            FunctionId::Method { owner, method } => (owner.clone(), method.clone()),
            FunctionId::Free(_) => return owner,
        };
        Some(OpenBody::OwnParameters {
            body,
            parameters,
            owner: owner.map(Box::new),
        })
    }

    /// The open parameter a value of `kind` is in this body: `Self` in a
    /// default, a type parameter of the class in a generic class's method,
    /// one of the body's own. `None` for any other type, and for a
    /// parameter every copy reads as a resource, a bound running a hook,
    /// which is consumed as any resource.
    pub(crate) fn parameter_of(
        &self,
        kind: &TypeKind,
        type_definitions: &HashMap<String, TypeDefinition>,
    ) -> Option<String> {
        let name = generic_parameter_name(kind)?;
        (self.opens(name) && !runs_drop_hook(kind, type_definitions)).then(|| name.to_string())
    }

    /// The type parameters open in this body, its owner's first: what a
    /// copy of it binds.
    fn parameters(&self) -> Vec<&str> {
        match self {
            OpenBody::Default { .. } => vec![SELF_TYPE_NAME],
            OpenBody::GenericClassMethod { parameters, .. } => {
                parameters.iter().map(String::as_str).collect()
            }
            OpenBody::OwnParameters {
                parameters, owner, ..
            } => {
                let mut open = owner.as_deref().map(Self::parameters).unwrap_or_default();
                open.extend(parameters.iter().map(String::as_str));
                open
            }
        }
    }

    /// Whether the type named `name` is open in this body.
    pub(crate) fn opens(&self, name: &str) -> bool {
        match self {
            OpenBody::Default { .. } => name == SELF_TYPE_NAME,
            OpenBody::GenericClassMethod { parameters, .. } => {
                parameters.iter().any(|parameter| parameter == name)
            }
            OpenBody::OwnParameters {
                parameters, owner, ..
            } => {
                parameters.iter().any(|parameter| parameter == name)
                    || owner.as_deref().is_some_and(|owner| owner.opens(name))
            }
        }
    }
}

/// A use, after a site consuming a value of an open type, that is refused at
/// every copy reading the value at a type handing its reference on.
#[derive(Debug)]
pub struct OpenRefusal {
    pub error: TypeError,
    pub body: OpenBody,
    /// The open parameter whose copies decide the refusal: the consumed
    /// value's type, or, for a value handed to a method as an argument, the
    /// type the method is read on ([`HandedArgument::receiver`]).
    pub parameter: String,
    /// The method of that type the site hands the value to, when it
    /// consumes it only at the copies whose type's method keeps it.
    pub handed_to: Option<OpenHandOff>,
}

/// The method of an open type a site hands a value to, and the position it
/// hands it at, the receiver first: the site consumes the value only at the
/// copies whose type's method keeps what it is handed there
/// ([`hand_off_keeps::keeps_at`]), as `start.successor()` does for the start
/// of a range a loop steps through. The method is read on the value's own
/// type, unless the value is handed as an argument ([`HandedArgument`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenHandOff {
    pub method: String,
    pub operand: usize,
    pub argument_of: Option<HandedArgument>,
}

/// A value a site hands to a method of an open type as an argument rather
/// than as the receiver: `x` in `u.stash(x)` on a value `u` of the body's
/// type parameter `U`, or in `hand(v, x)`, which relays it to `stash` on a
/// value of the type `hand`'s caller binds. Each copy reads the method at
/// the type it binds the receiver's type to, and consumes the value only
/// where that method keeps it and the value is a resource.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandedArgument {
    /// The receiver's type, open in the body: `U` above.
    pub receiver: Type,
    /// The value's type, as the body reads it.
    pub value: Type,
}

/// Whether consuming a value a copy reads at `kind` hands its reference on
/// there ([`hands_on_a_reference`]): the one predicate MIR lowering moves a
/// consumed read by. Whether a later use is refused is the resource rule's
/// ([`refusals_at_copies`]).
///
/// `shared_default_of` names the trait when the copy is that trait's shared
/// default body ([`shared_default_of`]), which reads `Self` at the trait for
/// every class reaching it, some of which may run no hook: a value read at
/// that trait is never consumed there. Every other copy reading a value at
/// a trait, a type parameter instantiated at it, consumes it where the trait
/// is a resource, as the same body written at the trait does.
pub fn hands_on_at_copy(
    kind: &TypeKind,
    type_definitions: &HashMap<String, TypeDefinition>,
    resources: &ResourceTypes,
    shared_default_of: Option<&str>,
) -> bool {
    let reads_shared_self = matches!((kind, shared_default_of),
        (TypeKind::Custom(name, _), Some(trait_name)) if name == trait_name);
    !reads_shared_self && hands_on_a_reference(kind, type_definitions, resources)
}

/// The trait whose shared default a body lowered for `lowered_for` is: the
/// type the body is lowered for, when it names a trait rather than a class.
/// `None` for every other body, a class's copy of a default among them.
pub(crate) fn shared_default_of<'t>(
    lowered_for: Option<&'t Type>,
    type_definitions: &HashMap<String, TypeDefinition>,
) -> Option<&'t str> {
    let TypeKind::Custom(name, _) = &lowered_for?.kind else {
        return None;
    };
    matches!(type_definitions.get(name), Some(TypeDefinition::Trait(_))).then_some(name.as_str())
}

/// What deciding the refusals at the copies reads.
pub(crate) struct Copies<'a> {
    pub type_definitions: &'a HashMap<String, TypeDefinition>,
    pub resources: &'a ResourceTypes,
    /// Every body the program reaches, at each set of types it is reached
    /// at.
    pub reached: &'a [ReachedCopy],
    /// The escape summary of each body, which says whether the method a
    /// site hands a value to keeps it ([`OpenRefusal::handed_to`]).
    pub summaries: &'a HashMap<FunctionId, EscapeSummary>,
}

/// Each refusal of `refusals` some known copy reads the consumed value at a
/// resource, once per place, naming that copy. A site handing the value to
/// a method of an open type is refused only at a copy whose type's method
/// keeps it.
pub(crate) fn refusals_at_copies(
    refusals: Vec<OpenRefusal>,
    copies: &Copies<'_>,
) -> Vec<TypeError> {
    let mut reported = HashSet::new();
    refusals
        .into_iter()
        .filter_map(|refusal| {
            let copy = (copy_types(&refusal.body, &refusal.parameter, copies).into_iter())
                .find(|known| is_refused_at(&refusal, known, copies))?
                .ty;
            reported
                .insert(refusal.error.span)
                .then(|| naming_the_copy(refusal.error, &spelled(&copy)))
        })
        .collect()
}

/// Whether `refusal` is refused at the copy `known`, which binds the
/// refusal's open parameter to `known.ty`: the consumed value is a resource
/// there and, handed to a method of an open type, that method keeps it.
fn is_refused_at(refusal: &OpenRefusal, known: &KnownCopy<'_>, copies: &Copies<'_>) -> bool {
    let Some(hand_off) = &refusal.handed_to else {
        return copies.resources.holds(&known.ty.kind);
    };
    let is_resource = match &hand_off.argument_of {
        Some(argument) => is_resource_argument_at(&argument.value, (refusal, known), copies),
        None => copies.resources.holds(&known.ty.kind),
    };
    is_resource && keeps_at_copy(&known.ty, hand_off, copies)
}

/// Whether a value the body reads at `value`, handed as an argument by the
/// site `refusal` refuses a use after, is a resource at the copy `known`
/// ([`ResourceTypes::holds`]): a value of a type open in the body at the
/// type the copy binds, as at any open site, and a value of any other type
/// as a resource argument is consumed in a body compiled once. A parameter
/// `known` does not bind, one of a generic method's owner, is read at each
/// copy of the owner.
fn is_resource_argument_at(
    value: &Type,
    (refusal, known): (&OpenRefusal, &KnownCopy<'_>),
    copies: &Copies<'_>,
) -> bool {
    let holds = |ty: &Type| copies.resources.holds(&ty.kind);
    let open = generic_parameter_name(&value.kind).filter(|name| refusal.body.opens(name));
    let Some(parameter) = open else {
        return holds(value);
    };
    if parameter == refusal.parameter {
        return holds(&known.ty);
    }
    match known.reached.and_then(|copy| copy.bound(parameter)) {
        Some(bound) => holds(bound),
        None => (copy_types(&refusal.body, parameter, copies).iter()).any(|other| holds(&other.ty)),
    }
}

/// Whether the method `hand_off` names keeps what it is handed at a copy
/// binding the type the method is read on to `ty`
/// ([`hand_off_keeps::keeps_at`]).
fn keeps_at_copy(ty: &Type, hand_off: &OpenHandOff, copies: &Copies<'_>) -> bool {
    let called = (hand_off.method.as_str(), hand_off.operand);
    hand_off_keeps::keeps_at(ty, called, copies.type_definitions, copies.summaries)
}

/// One copy of a body the type checker knows, and the type it reads an open
/// parameter at.
pub(crate) struct KnownCopy<'a> {
    pub ty: Type,
    /// The copy the program reaches, for a body compiled once per set of
    /// types it is reached at; `None` for a class inheriting a default.
    pub reached: Option<&'a ReachedCopy>,
}

/// The copies of `body` the type checker knows, each with the type it reads
/// the open parameter `parameter` at: each class inheriting the default, or
/// each copy of a generic class's method, or of a body declaring the
/// parameter, the program reaches, at the type it binds the parameter to.
pub(crate) fn copy_types<'a>(
    body: &OpenBody,
    parameter: &str,
    copies: &Copies<'a>,
) -> Vec<KnownCopy<'a>> {
    if let OpenBody::OwnParameters {
        parameters,
        owner: Some(owner),
        ..
    } = body
    {
        if !parameters.iter().any(|p| p == parameter) {
            return copy_types(owner, parameter, copies);
        }
    }
    (copy_bindings(body, copies).into_iter())
        .filter_map(|copy| {
            let ty = copy.bound(parameter)?.clone();
            let reached = match copy {
                CopyBinding::Reached(reached) => Some(reached),
                CopyBinding::Inheriting(_) => None,
            };
            Some(KnownCopy { ty, reached })
        })
        .collect()
}

/// One copy of a body compiled once per copy, as the types it binds the
/// body's open parameters to.
enum CopyBinding<'a> {
    /// A copy the program reaches, at the types it is reached at.
    Reached(&'a ReachedCopy),
    /// The copy of a default a class inheriting it runs, `Self` bound to
    /// that class.
    Inheriting(Type),
}

impl CopyBinding<'_> {
    /// The type this copy binds the open parameter `parameter` to.
    fn bound(&self, parameter: &str) -> Option<&Type> {
        match self {
            CopyBinding::Reached(copy) => copy.bound(parameter),
            CopyBinding::Inheriting(class) => (parameter == SELF_TYPE_NAME).then_some(class),
        }
    }
}

/// The copies of `body` the type checker knows: each class inheriting the
/// default, or each copy of a generic class's method, or of a body
/// declaring type parameters of its own, the program reaches.
fn copy_bindings<'a>(body: &OpenBody, copies: &Copies<'a>) -> Vec<CopyBinding<'a>> {
    let definitions = copies.type_definitions;
    let reached_at = |is_copy: &dyn Fn(&ReachedCopy) -> bool| {
        (copies.reached.iter())
            .filter(|copy| is_copy(copy))
            .map(CopyBinding::Reached)
            .collect()
    };
    match body {
        OpenBody::Default { trait_name, method } => (definitions.iter())
            .filter(|(_, definition)| matches!(definition, TypeDefinition::Class(_)))
            .filter(|(class, _)| {
                matches!(resolve_method_source(definitions, class, method),
                    Some(MethodSource::Default(default)) if default.trait_name == trait_name)
            })
            .map(|(class, _)| {
                let class = TypeKind::Custom(class.clone(), None);
                CopyBinding::Inheriting(crate::ast::factory::make_type(class))
            })
            .collect(),
        OpenBody::GenericClassMethod { class, method, .. } => {
            reached_at(&|copy| copy.body().0 == *class && copy.body().1 == *method)
        }
        OpenBody::OwnParameters { body, .. } => reached_at(&|copy| copy.body() == body),
    }
}

/// A value a body compiled once per copy owns, whose type names a type
/// parameter open in the body, live across a call that may end the process
/// ([`super::live_across_exit`]): refused at a copy binding the parameters
/// so that releasing the value runs a hook ([`ResourceTypes::holds_given`]),
/// accepted at every other.
#[derive(Debug)]
pub(crate) struct OpenResource {
    pub error: TypeError,
    pub body: OpenBody,
    /// The value's type, as the body reads it.
    pub ty: Type,
    /// Where the value is bound: what identifies it.
    pub bound_at: Span,
}

/// Each refusal of `refusals` at the first copy of its body the type checker
/// knows that reads the value's type as a resource, once per place and
/// value, naming that copy by the types it binds the body's parameters to.
pub(crate) fn resource_refusals_at_copies(
    refusals: Vec<OpenResource>,
    copies: &Copies<'_>,
) -> Vec<TypeError> {
    let mut reported = HashSet::new();
    (refusals.into_iter())
        .filter_map(|refusal| {
            let OpenResource {
                error,
                body,
                ty,
                bound_at,
            } = refusal;
            let copy = resource_copy(&body, &ty, copies)?;
            let shown: Vec<String> = (body.parameters().into_iter())
                .filter_map(|name| copy.bound(name).map(spelled))
                .collect();
            reported
                .insert((error.span, bound_at))
                .then(|| naming_the_copy(error, &shown.join(", ")))
        })
        .collect()
}

/// Whether some copy of `body` the type checker knows binds the body's type
/// parameters so that a value of `ty`, as the body reads it, holds a
/// resource ([`ResourceTypes::holds_given`]).
pub(crate) fn holds_at_a_known_copy(body: &OpenBody, ty: &Type, copies: &Copies<'_>) -> bool {
    resource_copy(body, ty, copies).is_some()
}

/// The first copy of `body` the type checker knows at which a value of
/// `ty`, as the body reads it, holds a resource.
fn resource_copy<'a>(body: &OpenBody, ty: &Type, copies: &Copies<'a>) -> Option<CopyBinding<'a>> {
    (copy_bindings(body, copies).into_iter()).find(|copy| {
        let parameter = |name: &str| {
            let bound = body.opens(name).then(|| copy.bound(name)).flatten()?;
            Some(copies.resources.holds(&bound.kind))
        };
        copies.resources.holds_given(&ty.kind, &parameter)
    })
}

/// `error` with the copy it is refused at named after its message.
fn naming_the_copy(mut error: TypeError, copy: &dyn std::fmt::Display) -> TypeError {
    if let TypeErrorKind::Coded { message, .. } = &mut error.kind {
        message.push_str(&copy_note(copy));
    }
    error
}

/// The note a refusal of one copy of a body ends its message with, naming
/// the types the copy is compiled at.
pub(crate) fn copy_note(copy: &dyn std::fmt::Display) -> String {
    format!("\n  note: the body is compiled at `{copy}`, where the value is a resource")
}

/// The first copy of the body `body` the program reaches at which a value of
/// `ty`, as the body reads it, is a resource ([`ResourceTypes::holds_given`]).
pub(crate) fn reached_resource_copy<'a>(
    body: &GenericBodyId,
    ty: &Type,
    (reached, resources): (&'a [ReachedCopy], &ResourceTypes),
) -> Option<&'a ReachedCopy> {
    (reached.iter())
        .filter(|copy| copy.body() == body)
        .find(|copy| {
            let parameter = |name: &str| Some(resources.holds(&copy.bound(name)?.kind));
            resources.holds_given(&ty.kind, &parameter)
        })
}
