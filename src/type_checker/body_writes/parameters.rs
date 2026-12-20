// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Which parameters a body writes, read off the body's mentions of them.
//!
//! A collection, a struct or a tuple passed to a function is a value: a write
//! to it inside the function is not seen by the caller, so lowering binds a
//! copy of each parameter the body writes on entry
//! (`mir::lowering::written_parameters`). It reads the verdict from here, made
//! once every body is checked and before any is lowered, so a read lowered
//! before the write, a loop header, reads the copy as well.
//!
//! A body writes a parameter when a mention of it in the body itself, outside
//! any closure or nested function, is
//! - the target of an assignment, at any depth of fields and elements,
//! - the receiver of a call of a method that writes a built-in collection
//!   receiver, or that assigns its receiver whole, as
//!   [`super::ReceiverWrites`] reads it off the method's body,
//! - an `out` argument, or
//! - an argument a runtime entry point writes in place, as its declaration
//!   states. A cast hands the runtime a value of its own and is not followed.
//!
//! A mention of a `for` loop's binding whose place starts at a parameter
//! writes that parameter when it writes the binding, as
//! [`super::loop_writes`] decides: the loop's binding is the parameter's
//! element itself.
//!
//! Every function, method, nested function and closure is analysed, each
//! against its own body. A parameter is known by the id of its type
//! expression, which lowering reads off the same declaration.
//! Over-approximating costs one copy; missing a write is caught where the
//! write is lowered (`expression::unshare`).

use std::collections::HashSet;

use super::loop_writes::written_parameter_roots;
use super::{BodyWrites, Mention, Role};
use crate::ast::common::Parameter;
use crate::ast::expression::{bind_arguments_to_parameters, Expression, ExpressionKind};
use crate::ast::types::{FunctionTypeData, Type, TypeKind};
use crate::type_checker::{CalleeKind, TypeChecker};

/// The parameters every body of a program writes.
#[derive(Debug, Default)]
pub struct ParameterWrites {
    /// The id of each written parameter's type expression.
    written: HashSet<usize>,
}

impl ParameterWrites {
    /// Whether the body that declares `parameter` writes it.
    pub fn writes(&self, parameter: &Parameter) -> bool {
        self.written.contains(&parameter.typ.id)
    }

    /// Records the parameters each function and closure the body `writes`
    /// walked declares, at any depth, writes in its own body.
    pub(super) fn record(&mut self, writes: &BodyWrites, checker: &TypeChecker) {
        let through_loops = written_parameter_roots(writes, checker);
        let mut written: HashSet<(usize, &str)> = (writes.mentions.iter())
            .filter(|mention| is_written(checker, mention))
            .map(|mention| (mention.owner, mention.name()))
            .collect();
        written.extend((through_loops.iter()).map(|(owner, name)| (*owner, name.as_str())));
        for function in &writes.functions {
            for param in function.params {
                if written.contains(&(function.body.id, param.name.as_str())) {
                    self.written.insert(param.typ.id);
                }
            }
        }
    }
}

/// Which receivers a call of a method counts as written when the method may
/// write its receiver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Receivers {
    /// A built-in collection, or a receiver the method replaces whole: the
    /// receivers whose write a parameter's copy on entry must hold.
    Values,
    /// Any receiver the method may write. A type parameter's, and one of a
    /// type whose methods the receiver analysis never looked at (a trait's),
    /// count as written: a binding that names an element itself is right
    /// for a body that only reads it, while one that names a copy loses a
    /// write.
    Every,
    /// Any receiver its method is shown to write
    /// ([`super::ReceiverWrites::proves_write`]): what a refusal counts, so
    /// that it never refuses a program over a write nothing shows.
    Proven,
}

/// Whether `mention` of a binding writes it, or writes through a path
/// starting at it: as an assignment's target, a writing method's receiver,
/// an `out` argument, or an argument a runtime entry point writes in place.
pub(super) fn is_written(checker: &TypeChecker, mention: &Mention) -> bool {
    writes_through(checker, mention, Receivers::Values)
}

/// Whether `mention` of a binding writes it, as [`is_written`] decides, with
/// a method call's receiver counted written among `receivers`.
pub(super) fn writes_through(
    checker: &TypeChecker,
    mention: &Mention,
    receivers: Receivers,
) -> bool {
    match mention.role {
        Some(Role::Assigned { .. }) => true,
        Some(Role::Receiver { object, method, .. }) => {
            writes_receiver(checker, object, method, receivers)
        }
        Some(Role::Argument {
            callee,
            arguments,
            index,
            through_cast,
            ..
        }) => writes_argument(checker, callee, arguments, index, through_cast),
        None => false,
    }
}

/// Whether a call of `callee` on `arguments` writes the one written
/// `index`th: an `out` argument, or one a runtime entry point writes in place
/// unless a cast, which hands the runtime a value of its own, stands between.
pub(super) fn writes_argument(
    checker: &TypeChecker,
    callee: &Expression,
    arguments: &[Expression],
    index: usize,
    through_cast: bool,
) -> bool {
    binds_out_parameter(checker, callee, arguments, index)
        || !through_cast && runtime_writes_argument(checker, callee, arguments, index)
}

/// Whether calling `method` on `object` assigns `object` whole, or writes
/// it while it is one of `receivers`.
pub(super) fn writes_receiver(
    checker: &TypeChecker,
    object: &Expression,
    method: &Expression,
    receivers: Receivers,
) -> bool {
    let is_every = receivers == Receivers::Every;
    let ExpressionKind::Identifier(method, _) = &method.node else {
        return is_every;
    };
    let Some(ty) = checker.get_type(object.id) else {
        return is_every;
    };
    if checker.restores_receiver(ty, method) {
        return true;
    }
    let writes = &checker.receiver_writes;
    match receivers {
        Receivers::Values => (ty.kind.as_builtin_collection())
            .and_then(|_| checker.method_owner(ty))
            .is_some_and(|owner| writes.writes_receiver(&owner, method)),
        Receivers::Every if matches!(ty.kind, TypeKind::Generic(..)) => true,
        Receivers::Every => (checker.method_owner(ty)).is_some_and(|owner| {
            writes.writes_receiver(&owner, method) || writes.proves_write(&owner, method)
        }),
        Receivers::Proven => proves_receiver_write(checker, ty, method),
    }
}

/// Whether calling `method` on a value of `ty` is shown to write the
/// receiver ([`super::ReceiverWrites::proves_write`]): a type parameter's
/// call is answered by each trait bounding it, since every type the
/// parameter stands for implements one.
fn proves_receiver_write(checker: &TypeChecker, ty: &Type, method: &str) -> bool {
    if let TypeKind::Generic(_, bounds) = &ty.kind {
        return (bounds.iter()).any(|bound| proves_receiver_write(checker, &bound.ty, method));
    }
    (checker.method_owner(ty))
        .is_some_and(|owner| checker.receiver_writes.proves_write(&owner, method))
}

/// Whether the runtime entry point `callee` names, called on `arguments`,
/// writes the one written `index`th in place, as its declaration states;
/// false when `callee` names no runtime entry point.
///
/// Only a plain name is read: a runtime declaration is never public, so a
/// body never reaches one through a module alias.
fn runtime_writes_argument(
    checker: &TypeChecker,
    callee: &Expression,
    arguments: &[Expression],
    index: usize,
) -> bool {
    let ExpressionKind::Identifier(name, _) = &callee.node else {
        return false;
    };
    if checker.callee_kind(callee.id) != CalleeKind::Runtime {
        return false;
    }
    let Some(effect) = checker.runtime_effects.get(name.as_str()) else {
        return false;
    };
    bound_parameter(checker, callee, arguments, index)
        .is_some_and(|(position, _)| effect.writes_in_place(position))
}

/// Whether the argument written `index`th of a call of `callee` on
/// `arguments` binds an `out` parameter, which the callee writes through.
pub fn binds_out_parameter(
    checker: &TypeChecker,
    callee: &Expression,
    arguments: &[Expression],
    index: usize,
) -> bool {
    bound_parameter(checker, callee, arguments, index)
        .and_then(|(position, signature)| signature.params.get(position))
        .is_some_and(|param| param.is_out)
}

/// The position of the parameter the argument written `index`th of a call
/// of `callee` on `arguments` binds, with the signature `callee` was checked
/// at; `None` when `callee` is no function.
fn bound_parameter<'c>(
    checker: &'c TypeChecker,
    callee: &Expression,
    arguments: &[Expression],
    index: usize,
) -> Option<(usize, &'c FunctionTypeData)> {
    let TypeKind::Function(signature) = &checker.get_type(callee.id)?.kind else {
        return None;
    };
    let parameters: Vec<&str> = signature.params.iter().map(|p| p.name.as_str()).collect();
    let &(position, _) = bind_arguments_to_parameters(arguments, &parameters).get(index)?;
    Some((position, signature))
}

#[cfg(test)]
mod tests;
