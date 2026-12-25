// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A drop hook may not let its receiver escape.
//!
//! While a hook runs, its receiver's count is immortal, so the hook's own
//! retains and releases cannot free the instance under it. Whatever kept the
//! receiver past the hook — a value built of it, a field or an element it is
//! stored in, a closure capturing it, a callee keeping it — would hold an
//! instance freed the moment the hook returns. So the hook body keeping its
//! receiver is refused where the hook keeps it.
//!
//! The answer is the hook's escape summary, the one the kept-parameter
//! decision reads for every other method: the receiver is slot 0, and the
//! first place the body keeps it, with the chain of callees it passes
//! through, is what the refusal shows. Reading the receiver's fields and
//! lending it to a callee that does not keep it are not escapes. A call
//! through a local holding a function value keeps what the body it runs
//! keeps, and what it is handed when the walk cannot tell which body runs.
//!
//! A hook of a generic class is compiled once for each instance the program
//! reaches, and a call it makes on a value of one of the class's type
//! parameters runs the method of the type that instance binds it to. Handing
//! `self` to such a call keeps it at exactly the instances whose method
//! keeps what it is handed, so the hook is refused at the first of those,
//! named in the refusal, and compiles where every such method only reads it.

use std::collections::HashMap;

use crate::ast::statement::{Statement, DROP_HOOK_NAME};
use crate::ast::types::{Type, TypeKind};
use crate::diagnostics::DiagnosticCode;
use crate::error::diagnostic::RelatedNote;
use crate::error::syntax::Span;
use crate::error::type_error::{TypeError, TypeErrorKind};

use super::call_targets::{CallResolver, KnownBodies};
use super::context::TypeDefinition;
use super::diagnostics::shown_type_name;
use super::escape_analysis::{
    EscapeNextHop, EscapeSummary, FunctionId, KeepSite, ParameterMethodHandOff,
};
use super::reached_instantiations::{CopyOwner, ReachedCopy};
use super::use_after_move::{because_note, consumed_because_chain};

/// The position a method's escape summary numbers its receiver at.
const RECEIVER_SLOT: usize = 0;

/// What deciding whether a drop hook keeps its receiver reads: every
/// body's escape summary, the type table a method is looked up in, and each
/// copy of a generic body the program reaches.
pub(crate) struct HookFacts<'a> {
    pub summaries: &'a HashMap<FunctionId, EscapeSummary>,
    pub type_definitions: &'a HashMap<String, TypeDefinition>,
    pub reached: &'a [ReachedCopy],
}

/// The refusal of the drop hook `statement` of `owner` keeping its receiver,
/// at the first place its body keeps it, or, for a generic class's hook, at
/// the first instance the program reaches whose type argument's method keeps
/// it ([`instance_escape_refusal`]); `None` when the hook keeps no receiver.
/// A place outside the program's own file is not one a report can point at,
/// so the refusal points at the hook instead.
pub(crate) fn receiver_escape_refusal(
    owner: &str,
    statement: &Statement,
    facts: &HookFacts<'_>,
) -> Option<TypeError> {
    let hook = FunctionId::method(owner, DROP_HOOK_NAME);
    let summary = facts.summaries.get(&hook)?;
    if !summary.directly_escapes(RECEIVER_SLOT) {
        return instance_escape_refusal((owner, &hook), summary, statement, facts);
    }
    let site = summary.escape_next_hops.get(&RECEIVER_SLOT);
    let span = site.and_then(|site| site.span).unwrap_or(statement.span);
    Some(escape_refusal(
        owner,
        span,
        consumed_because_chain(facts.summaries, &hook, RECEIVER_SLOT),
    ))
}

/// The refusal of the hook `hook` of the generic class `owner`, summarised
/// as `summary`, handing its receiver to a method of a type parameter, at the
/// first instance of the class the program reaches whose type argument runs
/// a body keeping it there ([`first_keeping_instance`]). `None` when every
/// such body only reads it.
fn instance_escape_refusal(
    (owner, hook): (&str, &FunctionId),
    summary: &EscapeSummary,
    statement: &Statement,
    facts: &HookFacts<'_>,
) -> Option<TypeError> {
    let (copy, hand_off, keeper) = first_keeping_instance((owner, summary), facts)?;
    let site = KeepSite {
        hop: EscapeNextHop::Call {
            callee: keeper.clone(),
            param_slot: hand_off.operand,
        },
        span: hand_off.span,
    };
    let mut related = vec![because_note(hook, &site)];
    let chain = consumed_because_chain(facts.summaries, &keeper, hand_off.operand);
    related.extend(chain);
    let mut refusal = escape_refusal(owner, hand_off.span.unwrap_or(statement.span), related);
    if let TypeErrorKind::Coded { message, .. } = &mut refusal.kind {
        message.push_str(&format!(
            "\n  note: the hook is compiled at `{}`, where '{keeper}' keeps 'self'",
            instance_name(copy)
        ));
    }
    Some(refusal)
}

/// The first instance of `owner` the program reaches at which the hook
/// summarised as `summary` keeps its receiver, with the hand-off that keeps
/// it and the body keeping it there; `None` when no instance does. Copies
/// are read in the order the program's reach lists them, so the instance
/// named is the same on every run.
fn first_keeping_instance<'f, 's>(
    (owner, summary): (&str, &'s EscapeSummary),
    facts: &HookFacts<'f>,
) -> Option<(&'f ReachedCopy, &'s ParameterMethodHandOff, FunctionId)> {
    let hand_offs: Vec<&ParameterMethodHandOff> = (summary.parameter_method_hand_offs.iter())
        .filter(|hand_off| hand_off.param == RECEIVER_SLOT)
        .collect();
    if hand_offs.is_empty() {
        return None;
    }
    let (types, callees) = (HashMap::new(), HashMap::new());
    let resolver = CallResolver {
        types: &types,
        type_defs: facts.type_definitions,
        callees: &callees,
        bodies: KnownBodies::Summarized(facts.summaries),
    };
    (facts.reached.iter())
        .filter(|copy| copy.body().0 == owner && copy.body().1 == DROP_HOOK_NAME)
        .find_map(|copy| {
            (hand_offs.iter()).find_map(|&hand_off| {
                let keeper = keeper_at(copy, hand_off, &resolver, facts.summaries)?;
                Some((copy, hand_off, keeper))
            })
        })
}

/// The body the method `hand_off` calls runs at `copy` that keeps what it is
/// handed at the hand-off's position, read off the type `copy` binds the
/// receiver's type parameter to ([`CallResolver::method_on`]); `None` when
/// every body it may run only reads it.
fn keeper_at(
    copy: &ReachedCopy,
    hand_off: &ParameterMethodHandOff,
    resolver: &CallResolver<'_>,
    summaries: &HashMap<FunctionId, EscapeSummary>,
) -> Option<FunctionId> {
    let TypeKind::Custom(type_name, _) = &copy.bound(&hand_off.type_parameter)?.kind else {
        return None;
    };
    let targets = resolver.method_on(type_name, &hand_off.method);
    (targets.bodies.into_iter()).find(|body| {
        (summaries.get(body)).is_some_and(|summary| summary.directly_escapes(hand_off.operand))
    })
}

/// The instance `copy` is compiled for, as the source spells it.
fn instance_name(copy: &ReachedCopy) -> String {
    let CopyOwner::Type { name, arguments } = &copy.owner else {
        return copy.name.clone();
    };
    let name = shown_type_name(name);
    if arguments.is_empty() {
        return name.to_string();
    }
    let arguments: Vec<String> = arguments.iter().map(Type::to_string).collect();
    format!("{name}<{}>", arguments.join(", "))
}

/// The refusal of `owner`'s hook keeping its receiver at `span`, with the
/// chain of `related` notes that shows how.
fn escape_refusal(owner: &str, span: Span, related: Vec<RelatedNote>) -> TypeError {
    let owner = shown_type_name(owner);
    TypeError {
        kind: TypeErrorKind::Coded {
            code: DiagnosticCode::OwnHookReceiverEscapes,
            message: format!(
                "'{owner}.drop' keeps 'self', but the instance is freed when its drop hook \
                 returns, so nothing may hold it after"
            ),
            help: Some(
                "release what self holds explicitly; to keep a value past the hook, copy the \
                 plain data out of self's fields"
                    .to_string(),
            ),
            expected: None,
            actual: None,
        },
        span,
        source_override: None,
        repair: None,
        related,
    }
}
