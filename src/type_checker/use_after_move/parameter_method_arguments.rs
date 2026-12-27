// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! An argument a generic body hands to a method of one of its type
//! parameters, or relays to one through a call, is consumed per copy.
//!
//! `u.stash(x)` on a value `u` of the body's type parameter `U` runs the
//! `stash` of whichever type a copy binds `U` to; `hand(v, x)`, whose body
//! hands its parameter to such a method, relays `x` to the `stash` of the
//! type a copy binds the caller's own type parameter to
//! ([`HandOffAt::Relayed`]), and so does a constructor whose `init` hands a
//! parameter on. The call keeps `x` only at the copies whose type's method
//! keeps it, so `x` is recorded once as an open site handed to that method
//! ([`HandedArgument`]): a later use is refused at a keeping copy the type
//! checker knows, naming it, and MIR lowering moves `x` into the call only
//! at a keeping copy no use follows. At every other copy `x` is lent and
//! stays the body's. An operator on such a value is the call it stands for,
//! `u + v` the call `u.concat(v)`, and hands its operands the same way.
//!
//! An argument that is no plain binding is decided per copy the same way,
//! as the call written at each copy's type decides it: a resource borrowed
//! from a place is refused only at a keeping copy
//! ([`UseAfterMoveChecker::refuses_a_borrowed_argument`]); a payload bound
//! out of a matched value the body owns takes that value with it, at a
//! keeping copy alone; and one binding handed at two positions is refused at
//! a copy keeping either. A conditional, a match or a block hands each value
//! it ends on the same way, on that value's own path
//! (`u.stash(t if c else Shown(n: 8))` hands `t` at the keeping copies
//! alone), and MIR lowering keeps the value a branch builds in a slot beside
//! a binding lent only at the copies lending it
//! ([`super::ConsumedArguments::lends_beside_a_fresh_value`]). A value the
//! argument builds is consumed as any argument is, each copy's call taking it
//! over or lending it by its own convention.

use std::collections::HashSet;

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::operator::BinaryOp;
use crate::ast::types::{Type, TypeKind};
use crate::ast::Parameter;
use crate::error::type_error::TypeError;

use super::super::call_targets::{constructor_init, written_callee};
use super::super::escape_analysis::{init_operand, named_binding, EscapeSummary, FunctionId};
use super::super::generics::generic_parameter_name;
use super::super::hand_off_keeps::{
    call_bindings, constructor_bindings, hand_off_at, HandOffAt, TypeBindings,
};
use super::super::open_consumption::{HandedArgument, OpenHandOff, OpenRefusal};
use super::{
    argument_value, builds_a_value, passed_again_error, passed_bindings, stored_branches, Consumed,
    OperatorReceiver, Sink, UseAfterMoveChecker,
};

/// An operand a call relays to a method of one of the calling body's type
/// parameters: the call's body hands the parameter the operand fills to
/// that method, read on a value of the type the call binds.
pub(super) struct RelayedOperand<'e> {
    value: &'e Expression,
    /// The calling body's type parameter, as the call binds the receiver's.
    receiver: Type,
    method: String,
    /// The position the method is handed the value at, the receiver first.
    operand: usize,
}

/// The escape summary of the body a call runs, and whether it is a
/// method's, whose receiver is its position 0.
pub(super) type CalledSummary<'s> = (Option<&'s EscapeSummary>, bool);

/// An argument handed to a method of one of the body's type parameters: the
/// parameter whose copies decide it, and the hand-off each copy reads.
struct OpenArgument {
    parameter: String,
    hand_off: OpenHandOff,
}

impl UseAfterMoveChecker<'_> {
    /// The receiver and the method of a call through `callee` naming a
    /// method on a value of one of the body's type parameters.
    pub(super) fn parameter_method_call<'e>(
        &self,
        callee: &'e Expression,
    ) -> Option<(&'e Expression, &'e str)> {
        let ExpressionKind::Member(receiver, method) = &written_callee(callee).node else {
            return None;
        };
        let ExpressionKind::Identifier(method, _) = &method.node else {
            return None;
        };
        let ty = self.types.get(&receiver.id)?;
        let TypeKind::Generic(..) = &ty.kind else {
            return None;
        };
        Some((receiver, method))
    }

    /// The receiver and the method of the call `left op right` stands for,
    /// with its argument and the sink naming the method on the type
    /// parameter the receiver is a value of, when that is one of the body's
    /// own ([`super::super::call_targets::CallResolver::parameter_operator`]).
    fn parameter_operator_call<'e>(
        &self,
        written: (&'e Expression, &BinaryOp, &'e Expression),
    ) -> Option<((&'e Expression, &'static str), &'e Expression, Sink)> {
        let ((parameter, method), [receiver, argument]) =
            self.resolver().parameter_operator(written)?;
        let sink = Sink::Function(FunctionId::method(parameter, method));
        Some(((receiver, method), argument, sink))
    }

    /// Hands the operands of `left op right`, when its receiver is a value of
    /// one of the body's type parameters, to the method each copy's type
    /// runs, as the written call `receiver.method(argument)` hands its own
    /// ([`Self::hand_arguments_to_parameter_method`],
    /// [`Self::hand_receiver_to_parameter_method`]), and refuses one binding
    /// handed at both positions at the copies keeping either. A receiver the
    /// call's result replaces, `w` in `w += v`, is handed to no one: a copy
    /// keeping it is handed a copy it funds, as at a known keeper. Handed
    /// again as the argument, `w += w`, it is still refused at the copies
    /// keeping the receiver, which hold it while they are lent it.
    pub(super) fn hand_operands_to_parameter_operator(
        &mut self,
        written: (&Expression, &BinaryOp, &Expression),
        receiver: OperatorReceiver,
        consumed: &mut Consumed,
    ) {
        let Some((called, argument, sink)) = self.parameter_operator_call(written) else {
            return;
        };
        let consumed_before: HashSet<String> = consumed.keys().cloned().collect();
        let args = std::slice::from_ref(argument);
        let handed = self.hand_arguments_to_parameter_method(called, (args, &[]), &sink, consumed);
        match receiver {
            OperatorReceiver::Lent => {
                self.hand_receiver_to_parameter_method(called, (args, &handed), &sink, consumed);
            }
            OperatorReceiver::Replaced => {
                self.refuses_a_receiver_handed_again(called, (args, &handed), &sink);
            }
        }
        let operands = [called.0, argument];
        let fn_name = sink.to_string();
        self.refuse_a_kept_resource_passed_again(operands, &fn_name, &consumed_before, consumed);
    }

    /// Hands each argument of a call of `method` on `receiver`, a value of
    /// one of the body's type parameters, to the method each copy's type
    /// runs ([`Self::hand_open_argument`]); an argument not handed so is
    /// consumed as by any callee the checker cannot see. The whole a
    /// branching argument builds is taken over as any argument's value is,
    /// each copy's call keeping or lending it by its own convention. The
    /// bindings handed so.
    pub(super) fn hand_arguments_to_parameter_method(
        &mut self,
        (receiver, method): (&Expression, &str),
        (args, params): (&[Expression], &[Parameter]),
        sink: &Sink,
        consumed: &mut Consumed,
    ) -> HashSet<String> {
        let types = self.types;
        let receiver = types.get(&receiver.id);
        let mut positional = 0usize;
        let mut in_call = HashSet::new();
        for (position, arg) in args.iter().enumerate() {
            let (is_out, at) = Self::arg_classify(arg, params, &mut positional);
            if is_out {
                continue;
            }
            let handed = receiver.map(|receiver| (receiver, (method, position + 1)));
            let value = argument_value(arg);
            let is_handed = handed.is_some_and(|handed| {
                self.hand_open_argument(value, handed, (sink, &mut in_call), consumed)
            });
            if is_handed && builds_a_value(value) {
                (self.consumed_arguments.handed_temporaries).insert(value.id);
            } else if !is_handed {
                let at = if at == usize::MAX { 0 } else { at };
                self.consume_resource_arg(arg, sink, at, consumed);
            }
        }
        in_call
    }

    /// Hands `receiver`, the value a call of `method` on one of the body's
    /// type parameters is read on, to the method each copy's type runs,
    /// which keeps it only at some copies ([`Self::hand_open_value`]). A
    /// binding an argument of the same call was handed, among `handed`, is
    /// a second position instead ([`Self::refuses_a_receiver_handed_again`]).
    pub(super) fn hand_receiver_to_parameter_method(
        &mut self,
        (receiver, method): (&Expression, &str),
        (args, handed): (&[Expression], &HashSet<String>),
        sink: &Sink,
        consumed: &mut Consumed,
    ) {
        if !self.refuses_a_receiver_handed_again((receiver, method), (args, handed), sink) {
            self.hand_open_value(receiver, (method, 0), consumed);
        }
    }

    /// Refuses `receiver`, the value a call of `method` on one of the body's
    /// type parameters is read on, when it names a binding an argument of
    /// the same call was handed, among `handed`: refused at the copies
    /// keeping the receiver, reported where `args` pass it, as `k.absorb(k)`
    /// written at such a copy's type is; the copies keeping the argument
    /// refuse it as a resource the call keeps passed again. Whether it is
    /// refused so.
    fn refuses_a_receiver_handed_again(
        &mut self,
        (receiver, method): (&Expression, &str),
        (args, handed): (&[Expression], &HashSet<String>),
        sink: &Sink,
    ) -> bool {
        let again = named_binding(receiver).filter(|name| handed.contains(*name));
        let (Some(name), Some(parameter)) = (again, self.open_parameter(receiver)) else {
            return false;
        };
        let passed_at = (args.iter().flat_map(passed_bindings))
            .find(|passed| named_binding(passed) == Some(name))
            .unwrap_or(receiver);
        let error = passed_again_error(name, &sink.to_string(), passed_at.span);
        self.refuse_at_copies_keeping_the_receiver(error, (parameter, method));
        true
    }

    /// Records `error`, which refuses a value of the open type `parameter`
    /// handed again to the `method` it is read on, as refused at the copies
    /// whose type's `method` keeps its receiver: `w += w` on a copy of a
    /// trait default's `self` is refused at the classes keeping `w`, naming
    /// the class, as `a += a` written at that class is.
    pub(super) fn refuse_at_copies_keeping_the_receiver(
        &mut self,
        error: TypeError,
        (parameter, method): (String, &str),
    ) {
        let hand_off = OpenHandOff {
            method: method.to_string(),
            operand: 0,
            argument_of: None,
        };
        let open = OpenArgument {
            parameter,
            hand_off,
        };
        self.refuse_at_keeping_copies(error, &open);
    }

    /// The operands the call `call_id` through `callee` relays to a method
    /// of one of this body's type parameters: each hand-off of `called`, or
    /// of the `init` a constructor call runs, that the call binds to one of
    /// this body's type parameters ([`HandOffAt::Relayed`]), with the
    /// operand at its position. A method's operands are its receiver and
    /// then `args`; an `init`'s position 0 is the instance it builds.
    pub(super) fn relayed_operands<'e>(
        &self,
        (call_id, callee): (usize, &'e Expression),
        args: &'e [Expression],
        (summary, is_method): CalledSummary<'_>,
    ) -> Vec<RelayedOperand<'e>> {
        let facts = (self.types, self.type_definitions);
        if let Some(summary) = summary {
            let bindings = call_bindings(call_id, callee, facts, self.facts.call_mappings);
            let receiver = match &written_callee(callee).node {
                ExpressionKind::Member(receiver, _) if is_method => Some(receiver.as_ref()),
                _ => None,
            };
            let operands: Vec<&Expression> = receiver.into_iter().chain(args).collect();
            return self.relayed_at(summary, &bindings, |at| operands.get(at).copied());
        }
        let Some((init, params)) = constructor_init(callee, self.type_definitions) else {
            return Vec::new();
        };
        let (Some(summary), Some(bindings)) = (
            self.escape_summaries.get(&init),
            constructor_bindings(callee, facts),
        ) else {
            return Vec::new();
        };
        let operand = |at: usize| init_operand(args, params, at.checked_sub(1)?);
        self.relayed_at(summary, &bindings, operand)
    }

    /// Each hand-off of `summary` a call binding `bindings` relays to one of
    /// this body's type parameters, with the operand `operand` gives at its
    /// position.
    fn relayed_at<'e>(
        &self,
        summary: &EscapeSummary,
        bindings: &TypeBindings,
        operand: impl Fn(usize) -> Option<&'e Expression>,
    ) -> Vec<RelayedOperand<'e>> {
        let resolver = self.resolver();
        (summary.parameter_method_hand_offs.iter())
            .filter_map(|hand_off| {
                let at = hand_off_at(hand_off, bindings, &resolver, self.escape_summaries);
                let HandOffAt::Relayed(_) = at else {
                    return None;
                };
                Some(RelayedOperand {
                    value: argument_value(operand(hand_off.param)?),
                    receiver: bindings.get(&hand_off.type_parameter)?.clone(),
                    method: hand_off.method.clone(),
                    operand: hand_off.operand,
                })
            })
            .collect()
    }

    /// Hands each operand of `relayed` to the method each copy's type runs
    /// ([`Self::hand_open_argument`]), consumed by `sink`, the call relaying
    /// it.
    pub(super) fn hand_relayed_operands(
        &mut self,
        relayed: Vec<RelayedOperand<'_>>,
        sink: &Sink,
        consumed: &mut Consumed,
    ) {
        let mut in_call = HashSet::new();
        for relayed in relayed {
            let handed = (
                &relayed.receiver,
                (relayed.method.as_str(), relayed.operand),
            );
            self.hand_open_argument(relayed.value, handed, (sink, &mut in_call), consumed);
        }
    }

    /// Hands `value`, handed to `method` at `operand` on a value of the
    /// open type `receiver`, to the method each copy's type runs, consumed
    /// by `sink` at the copies whose method keeps it ([`HandedArgument`]):
    /// each value it ends on when it branches, on that value's own path, and
    /// otherwise `value` itself ([`Self::hand_open_leaf`]); a binding two
    /// branches name is one hand-off, never a second position. `in_call`
    /// holds the bindings the call handed so already.
    /// Whether the argument is handed so: not when it is a value that is no
    /// resource at any type, or when `receiver` is no type open in the body,
    /// nor when it neither branches, is borrowed nor names a binding, which
    /// is consumed as any argument the call is handed.
    fn hand_open_argument(
        &mut self,
        value: &Expression,
        handed: (&Type, (&str, usize)),
        (sink, in_call): (&Sink, &mut HashSet<String>),
        consumed: &mut Consumed,
    ) -> bool {
        let Some(open) = self.open_argument(value, handed) else {
            return false;
        };
        let mut leaves = Vec::new();
        stored_branches::branch_leaves(value, &mut leaves);
        let mut handed = Vec::new();
        let is_handed = if leaves.is_empty() {
            self.hand_open_leaf(value, (sink, in_call, &open), &mut handed, consumed)
        } else {
            let mut earlier = Vec::new();
            for leaf in leaves {
                if !self.shares_an_earlier_hand_off(leaf, &mut earlier) {
                    self.hand_open_leaf(leaf, (sink, in_call, &open), &mut handed, consumed);
                }
            }
            true
        };
        in_call.extend(handed);
        is_handed
    }

    /// Hands `value`, one value an argument ends on, to the method `open`
    /// names: refused at the copies keeping it when it is borrowed from a
    /// place, and otherwise an open site for the binding it names
    /// ([`Self::hand_open_binding`]), pushed to `handed`, or a second
    /// position refused at the copies keeping it there when `in_call` holds
    /// it. Whether it is handed so: not when it is neither borrowed nor names
    /// a binding.
    fn hand_open_leaf(
        &mut self,
        value: &Expression,
        (sink, in_call, open): (&Sink, &HashSet<String>, &OpenArgument),
        handed: &mut Vec<String>,
        consumed: &mut Consumed,
    ) -> bool {
        if self.refuses_a_borrowed_argument(value, sink, open) {
            return true;
        }
        let Some(name) = named_binding(value) else {
            return false;
        };
        if in_call.contains(name) {
            self.refuse_handed_again(name, value, (sink, open));
            return true;
        }
        if self.hand_open_binding((name, value), (sink, open), consumed) {
            handed.push(name.to_string());
        }
        true
    }

    /// The type parameter of `receiver`, open in the body, and the hand-off
    /// each copy reads `value` by, handed to `method` at `operand` on a value
    /// of it: `None` when `receiver` is no type open in the body, or `value`
    /// is no resource at any type.
    fn open_argument(
        &self,
        value: &Expression,
        (receiver, (method, operand)): (&Type, (&str, usize)),
    ) -> Option<OpenArgument> {
        let parameter = self.open_type(receiver)?;
        let value_type = self.types.get(&value.id)?;
        if self.open_parameter(value).is_none() && !self.is_resource_expr(value) {
            return None;
        }
        let argument_of = HandedArgument {
            receiver: receiver.clone(),
            value: value_type.clone(),
        };
        let hand_off = OpenHandOff {
            method: method.to_string(),
            operand,
            argument_of: Some(argument_of),
        };
        Some(OpenArgument {
            parameter,
            hand_off,
        })
    }

    /// Refuses handing `value` to `sink` when it is borrowed from a place, at
    /// each copy whose method `open` names keeps it, as handing it to that
    /// method written at the copy's type is refused; lent at every other
    /// copy, it stays the place's. Whether it is borrowed so.
    fn refuses_a_borrowed_argument(
        &mut self,
        value: &Expression,
        sink: &Sink,
        open: &OpenArgument,
    ) -> bool {
        let Some(error) = self.handed_out_of_a_place_refusal(value, sink) else {
            return false;
        };
        self.refuse_at_keeping_copies(error, open);
        true
    }

    /// Refuses the binding `name`, which `value` names, handed to the call
    /// at a second position, at each copy whose method `open` names keeps
    /// it there; the copies keeping it at the earlier position refuse it as
    /// a resource the call keeps passed again.
    fn refuse_handed_again(
        &mut self,
        name: &str,
        value: &Expression,
        open: (&Sink, &OpenArgument),
    ) {
        let (sink, open) = open;
        let error = passed_again_error(name, &sink.to_string(), value.span);
        self.refuse_at_keeping_copies(error, open);
    }

    /// Records `error` as refused at each copy of the body whose method
    /// `open` names keeps what it is handed ([`OpenRefusal::handed_to`]).
    fn refuse_at_keeping_copies(&mut self, error: TypeError, open: &OpenArgument) {
        let Some(body) = self.open_body.clone() else {
            return;
        };
        self.open_refusals.push(OpenRefusal {
            error,
            body,
            parameter: open.parameter.clone(),
            handed_to: Some(open.hand_off.clone()),
        });
    }

    /// Consumes the binding `name`, which `value` names, at the copies whose
    /// method `open` names keeps it: an open site, refused after and moved
    /// per copy as any open site is, consumed by `sink`. A payload a pattern
    /// bound out of a matched value the scope owns takes that value with it
    /// at those copies, whether its own type is concrete or open in the body
    /// ([`Self::consume_open_binding`]). A binding a call
    /// consumed earlier on the path, or a capture the closure analysed may
    /// not give away, is not handed again. Whether it was handed.
    fn hand_open_binding(
        &mut self,
        (name, value): (&str, &Expression),
        (sink, open): (&Sink, &OpenArgument),
        consumed: &mut Consumed,
    ) -> bool {
        if consumed.contains_key(name) || self.refuses_an_open_capture(name, value) {
            return false;
        }
        let is_open = self.open_parameter(value).is_some();
        if !is_open && self.gives_away_a_capture(name, (value.id, value.span)) {
            return false;
        }
        (self.consumed_arguments.open_hand_offs).insert(value.id, open.hand_off.clone());
        let site = (sink.to_string(), open.parameter.clone());
        let ends_scrutinee = is_open || self.hands_on_its_reference(value);
        self.consume_open_binding((name, value), site, ends_scrutinee, consumed);
        true
    }

    /// The type parameter `ty` names, when it is one open in the body being
    /// analysed.
    fn open_type(&self, ty: &Type) -> Option<String> {
        let name = generic_parameter_name(&ty.kind)?;
        (self.open_body.as_ref()?.opens(name)).then(|| name.to_string())
    }
}
