// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Checks that every call agrees with its callee on who funds its result.
//!
//! A method body returning a borrow of its receiver funds no reference for
//! its result ([`crate::mir::Signature::lends_result`]), and a call of it
//! must read the result as a borrow, stamped [`CallFlags::lends_result`] on
//! the call. A call stamped where the callee funds its result leaks the
//! reference; a call of a lending body left unstamped releases one it never
//! got. Each body is checked alone, so the two halves are only ever compared
//! here, over the whole program: every direct call naming a body of the
//! program carries the stamp exactly when that body lends, and only a body
//! called on a receiver lends.
//!
//! [`CallFlags::lends_result`]: crate::mir::CallFlags::lends_result

use std::collections::HashMap;

use super::VerificationViolation;
use crate::mir::{Body, Local, TerminatorKind};

/// Every call among `bodies` whose stamp disagrees with the body it calls,
/// and every lending body that is no method, each named by the body holding
/// it.
pub fn verify_lent_results(bodies: &[(String, Body)]) -> Vec<(String, VerificationViolation)> {
    let lends: HashMap<&str, bool> = (bodies.iter())
        .map(|(name, body)| (name.as_str(), body.signature.lends_result))
        .collect();
    let mut found: Vec<(String, VerificationViolation)> = (bodies.iter())
        .filter(|(_, body)| body.signature.lends_result && body.signature.receiver.is_none())
        .map(|(name, _)| {
            let message = "the body lends its result but is called on no receiver".to_string();
            (name.clone(), violation(Local(0), message))
        })
        .collect();
    for (name, body) in bodies {
        found.extend(disagreeing_calls(body, &lends).map(|violation| (name.clone(), violation)));
    }
    found
}

/// Each call in `body` stamped otherwise than the callee `lends` says.
fn disagreeing_calls<'b>(
    body: &'b Body,
    lends: &'b HashMap<&str, bool>,
) -> impl Iterator<Item = VerificationViolation> + 'b {
    (body.basic_blocks.iter())
        .filter_map(|data| data.terminator.as_ref())
        .filter_map(move |terminator| {
            let TerminatorKind::Call {
                func,
                flags,
                destination,
                ..
            } = &terminator.kind
            else {
                return None;
            };
            let callee = func.called_symbol()?.link_name();
            let callee_lends = lends.get(callee.as_str()).copied().unwrap_or(false);
            if callee_lends == flags.lends_result {
                return None;
            }
            let message = if callee_lends {
                format!("the call of `{callee}`, which lends its result, reads it as its own")
            } else {
                format!("the call of `{callee}` is stamped as lending a result its callee funds")
            };
            Some(violation(destination.local, message))
        })
}

fn violation(local: Local, message: String) -> VerificationViolation {
    VerificationViolation {
        local,
        local_name: local.to_string(),
        message,
    }
}
