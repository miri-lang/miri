// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A lambda or a function declared inside another keeping the resource an
//! `out` parameter of its own holds.
//!
//! The parameter is the caller's place, restored on every exit, so a body
//! that returns the resource or stores it leaves it two holders. A top-level
//! function or a method is refused for it where its owned parameters are
//! decided ([`super::super::kept_parameters`]), from its escape summary. A
//! closure has no summary of its own among the program's, so the walk that
//! reaches its body computes one and makes the same refusal.

use std::collections::HashSet;

use crate::ast::captures::{collect_free_identifiers_excluding, collect_lambda_captures};
use crate::ast::expression::LambdaData;
use crate::ast::statement::FunctionDeclarationData;

use super::super::escape_analysis::{closure_summary, ClosureBody, FunctionId};
use super::super::kept_parameters::{out_place_resource, PlaceResource};
use super::super::open_consumption::OpenRefusal;
use super::super::place_reads::{kept_closure_place_refusal, CallerPlace};
use super::{UseAfterMoveChecker, NO_REPAIRS};

/// What a refusal calls a lambda, which has no name.
const LAMBDA: &str = "the lambda";

impl UseAfterMoveChecker<'_> {
    /// Refuses each place of its caller's the lambda `lambda` keeps.
    pub(super) fn refuse_places_a_lambda_keeps(&mut self, lambda: &LambdaData) {
        let body = ClosureBody {
            params: &lambda.params,
            return_type: lambda.return_type.as_deref(),
            body: &lambda.body,
        };
        self.refuse_places_a_closure_keeps(LAMBDA, body, || collect_lambda_captures(lambda));
    }

    /// Refuses each place of its caller's the function `decl`, declared
    /// inside another, keeps.
    pub(super) fn refuse_places_a_nested_function_keeps(&mut self, decl: &FunctionDeclarationData) {
        let Some(statement) = decl.body.as_deref() else {
            return;
        };
        let body = ClosureBody {
            params: &decl.params,
            return_type: decl.return_type.as_deref(),
            body: statement,
        };
        self.refuse_places_a_closure_keeps(&decl.name, body, || {
            let params = decl.params.iter().map(|param| param.name.clone()).collect();
            collect_free_identifiers_excluding(statement, &params)
        });
    }

    /// Refuses each `out` parameter of `closure`, called `name`, holding a
    /// resource its body keeps: one of a type open in the enclosing body only
    /// at the copies reading it as a resource. `captured` names what the body
    /// reads from the scope creating it, whose function values are ones it
    /// cannot see into.
    fn refuse_places_a_closure_keeps(
        &mut self,
        name: &str,
        closure: ClosureBody<'_>,
        captured: impl FnOnce() -> HashSet<String>,
    ) {
        if self.rechecking {
            return;
        }
        let facts = (self.names, self.type_definitions, self.resources);
        let places: Vec<(CallerPlace<'_>, PlaceResource)> = (closure.params.iter().enumerate())
            .filter(|(_, param)| param.is_out)
            .filter_map(|(slot, param)| {
                let resource = out_place_resource(param, self.open_body.as_ref(), facts)?;
                let name = &param.name;
                Some((CallerPlace::OutParameter { slot, name }, resource))
            })
            .collect();
        if places.is_empty() {
            return;
        }
        let summaries = self.escape_summaries;
        let summary = closure_summary(closure, captured(), &self.facts, summaries);
        let function = FunctionId::free(name);
        let facts_read = (summaries, self.repairs.unwrap_or(&NO_REPAIRS));
        for (place, resource) in places {
            let declared = closure.body.span;
            let refusal =
                kept_closure_place_refusal((&function, &summary), &place, facts_read, declared);
            let Some(error) = refusal else {
                continue;
            };
            match (resource, &self.open_body) {
                (PlaceResource::Always, _) => self.errors.push(error),
                (PlaceResource::AtCopies(parameters), Some(body)) => {
                    self.open_refusals
                        .extend(parameters.into_iter().map(|parameter| OpenRefusal {
                            error: error.clone(),
                            body: body.clone(),
                            parameter,
                            handed_to: None,
                        }));
                }
                (PlaceResource::AtCopies(_), None) => {}
            }
        }
    }
}
