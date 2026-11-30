// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The check that every body reads back from its text form.
//!
//! Under `--verify-mir`, each body is printed, the text parsed, and the
//! result compared with the body, spans cleared. A body the form cannot
//! write, a text that does not parse, and a body that reads back different
//! are each a finding. A field the printer leaves out shows here, on the
//! first program that sets it.

use std::rc::Rc;

use crate::mir::Body;

use super::bodies::{body_without_spans, parse_body, print_body, ProgramTables};
use super::RuntimeLookup;

/// A line for each of `bodies` that does not read back from its text form,
/// naming the body; runtime entry points are answered by `runtime`.
pub fn round_trip_failures(bodies: &[(String, Body)], runtime: RuntimeLookup<'_>) -> Vec<String> {
    (bodies.iter())
        .filter_map(|(name, body)| round_trip_failure(name, body, runtime))
        .collect()
}

/// Why `body` does not read back from its text form; `None` when it does.
fn round_trip_failure(name: &str, body: &Body, runtime: RuntimeLookup<'_>) -> Option<String> {
    let text = match print_body(name, body) {
        Ok(text) => text,
        Err(why) => return Some(format!("fn {name}: has no text form: {}", why.0)),
    };
    let tables = ProgramTables {
        rc_classifier: body.rc_classifier.clone(),
        resource_types: Rc::clone(&body.resource_types),
    };
    let parsed = match parse_body(&text, runtime, &tables) {
        Ok((_, parsed)) => parsed,
        Err(error) => return Some(format!("fn {name}: its text form does not parse: {error}")),
    };
    if parsed == body_without_spans(body) {
        return None;
    }
    let reprinted = print_body(name, &parsed).unwrap_or_default();
    let differing = (text.lines().zip(reprinted.lines()))
        .enumerate()
        .find(|(_, (a, b))| a != b)
        .map(|(line, (a, _))| format!("first at line {}: `{}`", line + 1, a.trim()));
    let detail = differing.unwrap_or_else(|| "in a field the text form does not write".to_string());
    Some(format!(
        "fn {name}: reads back differently from its text form, {detail}"
    ))
}
