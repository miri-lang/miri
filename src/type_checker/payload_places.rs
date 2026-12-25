// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A payload slot of a `match` on a writable place, bound `var`.
//!
//! A pattern binds a copy of what it matches, except a name written `var`
//! in a payload slot: the payload of `Some` (`Some(var cur)`) and an
//! element of a tuple inside it (`Some((var a, b))`), matched against a
//! value held in a writable place: a `var`, an `out` parameter, or a field
//! or an element of one. There the name is that slot itself, so an
//! assignment, a store and an `out` argument through it write the matched
//! value, and a recursive insert writes through optionals:
//! `insert(cur.left, v)`.
//!
//! Each such name is checked as a `var` of its own, which every write rule
//! then accepts; that it names the slot rather than a copy is lowering's,
//! which binds it to the slot's address. What is refused here is a `var`
//! pattern with no place under it: over a `let`, a lent parameter, a
//! constant or a value no binding holds a write through it would be lost or
//! would write what this code may not; outside every payload (`var whole`)
//! it names no slot; in an arm of several alternatives it would name a
//! different slot for each; and in the payload of a user enum's variant
//! (`Shape.Circle(var r)`) it is not supported yet.

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::formatter::{pattern::pattern as render_pattern, sink::Sink};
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
    /// Refuses the `var` names `pattern`, one of `alternatives` patterns of
    /// an arm matching `subject`, binds where they name no slot a write
    /// could reach: outside every payload, in an arm of several
    /// alternatives, or over a subject that is no writable place. Each name
    /// is then bound by [`TypeChecker::check_pattern`], as a `var` of its
    /// slot's type.
    pub(crate) fn check_place_bindings(
        &mut self,
        (subject, subject_type, pattern): (&Expression, &Type, &Pattern),
        alternatives: usize,
        span: Span,
        context: &Context,
    ) {
        let mut misplaced = Vec::new();
        collect_unslotted_names(pattern, &mut misplaced);
        for name in misplaced {
            self.report_error_with_help(
                DiagnosticCode::TypPatternMatch,
                format!(
                    "'var {name}' names a place only inside the payload of 'Some', as in 'Some(var {name})'"
                ),
                span,
                format!("write '{name}' without 'var' to bind a copy of the value it matches"),
            );
        }
        let Some(name) = first_slot_name(pattern) else {
            return;
        };
        let refusal = if alternatives > 1 {
            Some(alternatives_refusal(pattern, name))
        } else if let Some((name, enum_type)) = self.variant_slot(pattern, subject_type, context) {
            Some(variant_slot_refusal(pattern, name, &enum_type))
        } else {
            self.payload_place_refusal(subject, pattern, name, context)
        };
        if let Some(PayloadRefusal {
            code,
            message,
            help,
            repair,
        }) = refusal
        {
            self.report_error_with_help_and_optional_repair(code, message, span, help, repair);
        }
    }

    /// The first name `pattern`, matched against a value of type `matched`,
    /// binds `var` inside the payload of a user enum's variant, with that
    /// enum's type; `None` when it binds none there. Only the payload of
    /// `Some`, and the elements of a tuple, are walked into.
    fn variant_slot<'p>(
        &mut self,
        pattern: &'p Pattern,
        matched: &Type,
        context: &Context,
    ) -> Option<(&'p str, Type)> {
        match pattern {
            Pattern::EnumVariant(parent, payloads) => {
                if let TypeKind::Option(inner) = &matched.kind {
                    if self.is_option_some_pattern(parent) {
                        return self.variant_slot(payloads.first()?, inner, context);
                    }
                }
                // A subject that failed to check was reported already.
                if matches!(matched.kind, TypeKind::Error) {
                    return None;
                }
                let name = payloads.iter().find_map(first_place_name)?;
                Some((name, matched.clone()))
            }
            Pattern::Tuple(parts) => {
                let TypeKind::Tuple(elements) = &matched.kind else {
                    return None;
                };
                let elements = elements.clone();
                parts.iter().zip(&elements).find_map(|(part, element)| {
                    let element = self.resolve_type_argument(element, context);
                    self.variant_slot(part, &element, context)
                })
            }
            Pattern::Literal(_)
            | Pattern::Identifier(_)
            | Pattern::PlaceBinding(_)
            | Pattern::Regex(_)
            | Pattern::Default
            | Pattern::Member(..) => None,
        }
    }

    /// Binds `name`, written `var name` in a payload slot of type
    /// `slot_type`, as a writable binding of that type.
    pub(crate) fn bind_slot_name(&mut self, name: &str, slot_type: &Type, context: &mut Context) {
        let info = SymbolInfo::new(
            slot_type.clone(),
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
        pattern: &Pattern,
        name: &str,
        context: &Context,
    ) -> Option<PayloadRefusal> {
        let matched = spelled_subject(subject);
        let written = spelled_pattern(pattern);
        match self.writable_place(subject, context) {
            Ok(place) => match place.root {
                PlaceRoot::Var(_) | PlaceRoot::OutParameter(_) => None,
                // TODO: a place reached from `self` or from a loop's binding
                // is written through the payload binding only once the
                // receiver's and the loop's write inference count a write
                // through it as a write to that root; until then each is
                // refused with the spelling that already writes it.
                PlaceRoot::Receiver | PlaceRoot::LoopBinding(_) => {
                    Some(unreached_root(&written, &matched, place.root_name()))
                }
            },
            Err(refusal) => {
                let copy = spelled_pattern(&copied(pattern));
                let spellings = PatternSpellings {
                    written: &written,
                    copy: &copy,
                    matched: &matched,
                    name,
                };
                Some(refusal_of(refusal, spellings, context))
            }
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

/// How a refusal of a pattern binding `var` names spells it: the pattern as
/// written, the same pattern binding copies, the matched value, and the
/// first name it binds `var`.
struct PatternSpellings<'s> {
    written: &'s str,
    copy: &'s str,
    matched: &'s str,
    name: &'s str,
}

/// The refusal of a pattern over a matched value, for the reason `refusal`
/// gives that no write lands there.
fn refusal_of(
    refusal: Refusal<'_>,
    spellings: PatternSpellings<'_>,
    context: &Context,
) -> PayloadRefusal {
    let PatternSpellings {
        written: pattern,
        copy,
        matched,
        name,
    } = spellings;
    let named = format!("'{pattern}' names the payload of '{matched}' as a place");
    let no_place = |message: String, help: String| PayloadRefusal {
        code: DiagnosticCode::TypPatternMatch,
        message,
        help,
        repair: None,
    };
    let copy_help = format!(
        "bind the value to a 'var' first ('var value = {matched}') and match 'value', or bind a copy with '{copy}'"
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

/// The refusal of `pattern`, binding `name` `var` inside the payload of a
/// variant of `enum_type`, a user enum.
// TODO: MIR has no typed place for the payload of an enum's variant (a field
// of an enum place names no variant). Reference counting needs one to see
// that a slot holds a counted value, or a store into it releases nothing it
// replaced and a copy of a shared enum retains nothing it copied; code
// generation needs one to know which member of a payload position several
// variants share, with different shapes, an enum held as its bytes writes
// or reads. Accept these slots once a variant's payload is a typed place.
fn variant_slot_refusal(pattern: &Pattern, name: &str, enum_type: &Type) -> PayloadRefusal {
    let written = spelled_pattern(pattern);
    let copy = spelled_pattern(&copied(pattern));
    let shown = spelled(enum_type);
    PayloadRefusal {
        code: DiagnosticCode::TypPatternMatch,
        message: format!(
            "'{written}' names a payload slot of a variant of '{shown}' with 'var {name}', which is not yet supported: 'var' names a slot only in the payload of 'Some' and in the elements of a tuple that payload holds"
        ),
        help: format!("bind a copy with '{copy}' and write the whole value back"),
        repair: None,
    }
}

/// The refusal of `pattern`, binding `name` `var`, in an arm of several
/// alternatives, each of which would name a slot of its own.
fn alternatives_refusal(pattern: &Pattern, name: &str) -> PayloadRefusal {
    let written = spelled_pattern(pattern);
    PayloadRefusal {
        code: DiagnosticCode::TypPatternMatch,
        message: format!(
            "'{written}' names a payload slot with 'var {name}' in an arm of several patterns, where each pattern would name a slot of its own"
        ),
        help: format!("give the pattern '{written}' an arm of its own"),
        repair: None,
    }
}

/// `pattern` as the source writes it.
fn spelled_pattern(pattern: &Pattern) -> String {
    let mut sink = Sink::new();
    render_pattern(&mut sink, pattern);
    sink.finish().0
}

/// `pattern` with every name written `var` bound as a copy instead.
fn copied(pattern: &Pattern) -> Pattern {
    match pattern {
        Pattern::PlaceBinding(name) => Pattern::Identifier(name.clone()),
        Pattern::Tuple(parts) => Pattern::Tuple(parts.iter().map(copied).collect()),
        Pattern::EnumVariant(parent, payloads) => {
            Pattern::EnumVariant(parent.clone(), payloads.iter().map(copied).collect())
        }
        Pattern::Literal(_)
        | Pattern::Identifier(_)
        | Pattern::Regex(_)
        | Pattern::Default
        | Pattern::Member(..) => pattern.clone(),
    }
}

/// The first name `pattern` binds `var` inside the payload of a variant,
/// the slot a refusal names; `None` when it binds none there.
pub(crate) fn first_slot_name(pattern: &Pattern) -> Option<&str> {
    match pattern {
        Pattern::EnumVariant(_, payloads) => payloads.iter().find_map(first_place_name),
        Pattern::Tuple(parts) => parts.iter().find_map(first_slot_name),
        Pattern::Literal(_)
        | Pattern::Identifier(_)
        | Pattern::PlaceBinding(_)
        | Pattern::Regex(_)
        | Pattern::Default
        | Pattern::Member(..) => None,
    }
}

/// The first name `pattern` binds `var`, at any depth.
fn first_place_name(pattern: &Pattern) -> Option<&str> {
    match pattern {
        Pattern::PlaceBinding(name) => Some(name),
        Pattern::EnumVariant(_, parts) | Pattern::Tuple(parts) => {
            parts.iter().find_map(first_place_name)
        }
        Pattern::Literal(_)
        | Pattern::Identifier(_)
        | Pattern::Regex(_)
        | Pattern::Default
        | Pattern::Member(..) => None,
    }
}

/// Every name `pattern` binds `var` outside the payload of any variant,
/// where it names no slot: the whole matched value, or an element of a
/// matched tuple.
fn collect_unslotted_names<'p>(pattern: &'p Pattern, out: &mut Vec<&'p str>) {
    match pattern {
        Pattern::PlaceBinding(name) => out.push(name),
        Pattern::Tuple(parts) => {
            for part in parts {
                collect_unslotted_names(part, out);
            }
        }
        Pattern::EnumVariant(..)
        | Pattern::Literal(_)
        | Pattern::Identifier(_)
        | Pattern::Regex(_)
        | Pattern::Default
        | Pattern::Member(..) => {}
    }
}
