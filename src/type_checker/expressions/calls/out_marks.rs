// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Whether a call spells `out` before the arguments its callee writes, and
//! before no others.
//!
//! The callee's declaration says which parameters are `out`, and the call
//! repeats it at each argument, so a reader of either end sees the write. A
//! call that leaves the word out is refused, as is one that writes it for a
//! parameter that is not `out`; each refusal carries the edit that makes the
//! call agree with the declaration.

use super::out_arguments::spelled_argument;
use super::{OutArgument, OutSite};
use crate::ast::call_arguments::CallArguments;
use crate::ast::common::Parameter;
use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::formatter::expression_text;
use crate::ast::types::TypeKind;
use crate::diagnostics::{DiagnosticCode, RepairRequest};
use crate::error::syntax::Span;
use crate::type_checker::body_writes::argument_value;
use crate::type_checker::diagnostics::spelled_out_declaration;
use crate::type_checker::TypeChecker;

impl TypeChecker {
    /// Refuses `argument`, handed to the `out` parameter `param_label`,
    /// when the call at `site` does not spell `out` before it.
    pub(super) fn require_out_mark(
        &mut self,
        param_label: &str,
        argument: OutArgument<'_>,
        site: OutSite<'_>,
    ) {
        // TODO: a named argument is accepted without the mark, since the
        // grammar gives it no spelling for one; refuse it here once it has.
        let Some(position) = argument.written_at else {
            return;
        };
        if site.written.out_mark(position).is_some() {
            return;
        }
        let value = argument.value;
        let place = spelled_argument(value);
        let called = match callee_name(site.callee) {
            Some(name) => format!("'{name}'"),
            None => "the function it calls".to_string(),
        };
        // The text between the callee, or the argument before, and this one.
        let gap_start = match position.checked_sub(1).and_then(|at| site.written.get(at)) {
            Some(previous) => previous.span.end,
            None => site.callee.span.end,
        };
        self.report_error_with_help_and_optional_repair(
            DiagnosticCode::TypOutNotSpelledAtCall,
            format!(
                "this call writes '{place}' and does not say so: {called} declares the parameter {param_label} 'out'"
            ),
            value.span,
            format!("spell 'out' before the argument: 'out {place}'"),
            Some(RepairRequest::SpellOutArgument {
                gap_start,
                start: value.span.start,
                end: value.span.end,
            }),
        );
    }

    /// Refuses each argument of the call `call_id` to `func` that the call
    /// marks `out` and binds to no `out` parameter.
    pub(super) fn refuse_undeclared_out_marks(
        &mut self,
        func: &Expression,
        args: &CallArguments,
        call_id: usize,
    ) {
        for (position, arg) in args.iter().enumerate() {
            let Some(keyword) = args.out_mark(position) else {
                continue;
            };
            let binds_out = self.out_arguments.recorded_binding(call_id, arg.id);
            if binds_out == Some(true) {
                continue;
            }
            let param = match self.get_type(func.id).map(|ty| &ty.kind) {
                // An argument past the last parameter is refused as one.
                Some(TypeKind::Function(data)) if position >= data.params.len() => continue,
                Some(TypeKind::Function(data)) => data.params.get(position).cloned(),
                Some(_) | None => None,
            };
            let place = spelled_argument(argument_value(arg).0);
            let param = param.as_ref().map(|param| (position, param));
            let (what, help) = undeclared_mark(func, param);
            self.report_error_with_help_and_optional_repair(
                DiagnosticCode::TypOutNotDeclaredByCallee,
                format!(
                    "this call marks '{place}' 'out', but {what}, so the call does not write it"
                ),
                Span::new(keyword.start, arg.span.end),
                help,
                Some(RepairRequest::DropOutArgument {
                    keyword_start: keyword.start,
                    argument_start: arg.span.start,
                }),
            );
        }
    }
}

/// What a refusal says of `func`, called with an `out` its declaration does
/// not ask for, and the repair: `param` is the parameter the marked argument
/// binds, with its position, `None` where the callee declares none, as the constructor of a
/// collection or a variant does not.
fn undeclared_mark(func: &Expression, param: Option<(usize, &Parameter)>) -> (String, String) {
    let called = callee_name(func);
    match param {
        Some((position, param)) => {
            let label = parameter_label(&param.name, position);
            let owner = called.map_or_else(String::new, |called| format!(" of '{called}'"));
            let declaration = spelled_out_declaration(param);
            (
                format!("the parameter {label}{owner} is not declared 'out'"),
                format!(
                    "drop 'out' here, or declare the parameter 'out' ('{declaration}') if the function is to write it"
                ),
            )
        }
        None => (
            format!(
                "{} declares no 'out' parameter there",
                called.map_or_else(
                    || "the function it calls".to_string(),
                    |called| format!("'{called}'")
                )
            ),
            "drop 'out' here: an argument is marked 'out' only where the parameter it is handed to is declared 'out'".to_string(),
        ),
    }
}

/// A parameter as a refusal names it: `'n'`, or its place in the list, `#1`,
/// where a function type gives it no name.
pub(super) fn parameter_label(name: &str, position: usize) -> String {
    match name {
        "" => format!("#{}", position + 1),
        name => format!("'{name}'"),
    }
}

/// The callee as a refusal names it, `bump` or `b.up`; `None` for one that is
/// no name and no path of names.
fn callee_name(func: &Expression) -> Option<String> {
    let mut link = func;
    loop {
        link = match &link.node {
            ExpressionKind::Identifier(..) | ExpressionKind::Super => break,
            ExpressionKind::Member(object, _) => object,
            _ => return None,
        };
    }
    Some(expression_text(func))
}
