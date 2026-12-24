// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The payload of a `match` on a writable place, bound `Some(var cur)`.
//!
//! A pattern binds a copy of what it matches, except a name written `var`
//! as the payload of `Some` matched against an optional held in a writable
//! place: a `var`, an `out` parameter, or a field or an element of one.
//! There `cur` is that optional's payload itself, so an assignment, a store
//! and an `out` argument through it write the matched place, and a
//! recursive insert writes through optionals: `insert(cur.left, v)`.
//!
//! The binding is checked as a `var` of its own, which every write rule
//! then accepts; that it names the place rather than a copy is lowering's,
//! which binds it to the payload's address. What is refused here is a
//! `var` pattern with no place under it: over a `let`, a lent parameter, a
//! constant or a value no binding holds a write through it would be lost or
//! would write what this code may not, and anywhere but the payload of
//! `Some` at the top of an arm it names nothing a write could reach.

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::pattern::Pattern;
use crate::ast::types::{Type, TypeKind};
use crate::ast::MemberVisibility;
use crate::diagnostics::{DiagnosticCode, RepairRequest};
use crate::error::syntax::Span;
use crate::type_checker::context::{Context, SymbolInfo};
use crate::type_checker::diagnostics::spelled;
use crate::type_checker::place_reads::place_spelling;
use crate::type_checker::writable_places::{
    let_to_var_repair, ImmutableBinding, PlaceRoot, Refusal,
};
use crate::type_checker::TypeChecker;

/// The rule every refusal of an immutable root states.
const PLACE_RULE: &str =
    "a write lands only in a place rooted at a 'var', an 'out' parameter or 'self'";

/// A refusal of a payload binding: its code, message, help and repair.
struct PayloadRefusal {
    code: DiagnosticCode,
    message: String,
    help: String,
    repair: Option<RepairRequest>,
}

impl TypeChecker {
    /// The name `pattern` binds as the payload place of the optional it is
    /// matched against, of type `subject_type`: `cur` in `Some(var cur)`.
    /// `None` for any other pattern.
    pub(crate) fn payload_place_name<'p>(
        &self,
        pattern: &'p Pattern,
        subject_type: &Type,
    ) -> Option<&'p str> {
        let Pattern::EnumVariant(parent, payloads) = pattern else {
            return None;
        };
        let [Pattern::PlaceBinding(name)] = payloads.as_slice() else {
            return None;
        };
        let is_some =
            matches!(subject_type.kind, TypeKind::Option(_)) && self.is_option_some_pattern(parent);
        is_some.then_some(name.as_str())
    }

    /// Binds `name`, the payload of the optional `subject` of type
    /// `subject_type` matched by `Some(var name)` at `span`, as a writable
    /// binding of the payload's type, after refusing a subject that is no
    /// place a write may land in.
    pub(crate) fn bind_payload_place(
        &mut self,
        (subject, subject_type): (&Expression, &Type),
        name: &str,
        span: Span,
        context: &mut Context,
    ) {
        if let Some(refusal) = self.payload_place_refusal(subject, name, context) {
            let PayloadRefusal {
                code,
                message,
                help,
                repair,
            } = refusal;
            self.report_error_with_help_and_optional_repair(code, message, span, help, repair);
        }
        let payload_type = if let TypeKind::Option(inner) = &subject_type.kind {
            inner.as_ref().clone()
        } else {
            Type::new(TypeKind::Error, span)
        };
        let info = SymbolInfo::new(
            payload_type,
            true,
            false,
            MemberVisibility::Public,
            self.modules.current_module.clone(),
            None,
        );
        context.define(name.to_string(), info);
    }

    /// Refuses `var name` written anywhere but as the payload of `Some`
    /// matched against an optional at the top of an arm, and binds it as a
    /// copy so its uses say nothing further.
    pub(crate) fn refuse_misplaced_place_binding(
        &mut self,
        name: &str,
        subject_type: &Type,
        span: Span,
        context: &mut Context,
    ) {
        self.report_error_with_help(
            DiagnosticCode::TypPatternMatch,
            format!(
                "'var {name}' names a place only as the payload of 'Some' matched against an optional"
            ),
            span,
            format!("write '{name}' without 'var' to bind a copy of the value it matches"),
        );
        let info = SymbolInfo::new(
            subject_type.clone(),
            true,
            false,
            MemberVisibility::Public,
            self.modules.current_module.clone(),
            None,
        );
        context.define(name.to_string(), info);
    }

    /// Why `subject` has no payload `Some(var name)` may name as a place:
    /// it is no writable place, or one this binding does not reach yet.
    fn payload_place_refusal(
        &self,
        subject: &Expression,
        name: &str,
        context: &Context,
    ) -> Option<PayloadRefusal> {
        let matched = spelled_subject(subject);
        let pattern = format!("Some(var {name})");
        match self.writable_place(subject, context) {
            Ok(place) => match place.root {
                PlaceRoot::Var(_) | PlaceRoot::OutParameter(_) => None,
                // TODO: a place reached from `self` or from a loop's binding
                // is written through the payload binding only once the
                // receiver's and the loop's write inference count a write
                // through it as a write to that root; until then each is
                // refused with the spelling that already writes it.
                PlaceRoot::Receiver | PlaceRoot::LoopBinding(_) => {
                    Some(unreached_root(&pattern, &matched, place.root_name()))
                }
            },
            Err(refusal) => Some(refusal_of(refusal, (&pattern, &matched, name), context)),
        }
    }
}

/// The refusal of `pattern` over `matched`, a place reached from `root`,
/// `self` or a loop's binding, whose writes this binding does not reach.
fn unreached_root(pattern: &str, matched: &str, root: &str) -> PayloadRefusal {
    PayloadRefusal {
        code: DiagnosticCode::TypPatternMatch,
        message: format!(
            "'{pattern}' names the payload of '{matched}' as a place, but a payload binding writes only through a place rooted at a 'var' or an 'out' parameter, and '{matched}' is reached from '{root}'"
        ),
        help: format!(
            "hand '{matched}' to a function that takes it 'out' and match the parameter there: 'fn insert(slot out …)', then 'insert({matched})'"
        ),
        repair: None,
    }
}

/// The refusal of `pattern`, binding `name`, over `matched`, for the reason
/// `refusal` gives that no write lands there.
fn refusal_of(
    refusal: Refusal<'_>,
    (pattern, matched, name): (&str, &str, &str),
    context: &Context,
) -> PayloadRefusal {
    let named = format!("'{pattern}' names the payload of '{matched}' as a place");
    let no_place = |message: String, help: String| PayloadRefusal {
        code: DiagnosticCode::TypPatternMatch,
        message,
        help,
        repair: None,
    };
    let copy_help = format!(
        "bind the value to a 'var' first ('var value = {matched}') and match 'value', or bind a copy with 'Some({name})'"
    );
    match refusal {
        Refusal::ImmutableRoot(root, binding) => PayloadRefusal {
            code: DiagnosticCode::TypImmutabilityViolation,
            message: format!(
                "{named}, but '{root}' is immutable: {}, and {PLACE_RULE}",
                immutable_what(binding)
            ),
            help: immutable_help(root, binding, matched, context),
            repair: match binding {
                ImmutableBinding::Let => let_to_var_repair(root, context),
                ImmutableBinding::LentParameter
                | ImmutableBinding::Constant
                | ImmutableBinding::LoopBinding => None,
            },
        },
        Refusal::ImmutableField(field) => PayloadRefusal {
            code: DiagnosticCode::TypImmutabilityViolation,
            message: format!(
                "{named}, a path through the field '{field}', which its class declares with 'let'"
            ),
            help: format!("declare the field '{field}' with 'var' in its class"),
            repair: None,
        },
        Refusal::NotAPlace => no_place(
            format!(
                "'{pattern}' names the payload of the value '{matched}' as a place, but no binding holds that value, so a write through '{name}' would be lost"
            ),
            copy_help,
        ),
        Refusal::Entry(_) => no_place(
            format!(
                "{named}, but it lies in an entry of a map, which a map reaches only through its key, so no write lands in it in place"
            ),
            copy_help,
        ),
        Refusal::TupleSlot(_) => no_place(
            format!("{named}, but it lies in a slot of a tuple, whose elements are fixed when it is built"),
            copy_help,
        ),
        Refusal::DeviceResident(root) => no_place(
            format!("{named}, but it lies in the gpu-resident '{root}', which the host writes only whole"),
            copy_help,
        ),
    }
}

/// What kind of binding nothing may write through `binding` is, as a
/// refusal says it.
fn immutable_what(binding: ImmutableBinding) -> &'static str {
    match binding {
        ImmutableBinding::Let => "it is declared with 'let'",
        ImmutableBinding::LentParameter => "it is a parameter its caller lends",
        ImmutableBinding::Constant => "it is a constant",
        ImmutableBinding::LoopBinding => "it is the binding of a 'for' loop over no writable place",
    }
}

/// The repair for a payload binding over `matched`, reached from `root`, a
/// binding of the kind `binding` nothing may write through.
fn immutable_help(
    root: &str,
    binding: ImmutableBinding,
    matched: &str,
    context: &Context,
) -> String {
    match binding {
        ImmutableBinding::Let => {
            format!("declare '{root}' with 'var' ('var {root} = …'), then match '{matched}'")
        }
        ImmutableBinding::LentParameter => {
            let declared = (context.resolve_info(root))
                .map(|info| format!(" {}", spelled(&info.ty)))
                .unwrap_or_default();
            format!(
                "declare the parameter '{root}' 'out' ('{root} out{declared}') to write the caller's value"
            )
        }
        ImmutableBinding::Constant | ImmutableBinding::LoopBinding => {
            format!("copy it into a 'var' ('var value = {matched}') and match 'value'")
        }
    }
}

/// `subject` as a refusal names it: a binding or a path from one, a call
/// as `make()`, anything else as `value`.
fn spelled_subject(subject: &Expression) -> String {
    if let Some(spelled) = place_spelling(subject) {
        return spelled;
    }
    let ExpressionKind::Call(callee, args) = &subject.node else {
        return "value".to_string();
    };
    let callee = place_spelling(callee).unwrap_or_else(|| "f".to_string());
    let args = if args.is_empty() { "" } else { "…" };
    format!("{callee}({args})")
}
