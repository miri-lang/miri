// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A payload slot of a `match` on a writable place, bound `var`.
//!
//! A pattern binds a copy of what it matches, except a name written `var`
//! in a payload slot: a payload of a variant (`Some(var cur)`,
//! `Shape.Circle(var r)`) and an element of a tuple or a payload of a
//! variant inside it (`Some((var a, b))`), matched against a
//! value held in a writable place: a `var`, an `out` parameter, a method's
//! receiver, the element a `for` loop's binding names, or a field or an
//! element of one. There the name is that slot itself, so an assignment, a
//! store and an `out` argument through it write the matched value, and a
//! recursive insert writes through optionals: `insert(cur.left, v)`.
//!
//! Each such name is checked as a `var` of its own, which every write rule
//! then accepts; that it names the slot rather than a copy is lowering's,
//! which binds it to the slot's address. A slot over a place reached from
//! `self` or from a loop's binding also records that root
//! ([`SlotRoot`]), so a write through the slot counts as a write to the
//! receiver, which makes the method one that writes it, or to the loop's
//! element, which binds the loop to the element slot itself; a slot over a
//! place inside another slot's takes that slot's root. A slot over a place
//! reached from a `var`, an `out` parameter or `self` records the place from
//! that binding to the payload, so a loop over a path from the slot walks
//! that place, and a write replacing the matched value changes it.
//!
//! What is refused here is a `var` pattern with no place under it: over a
//! `let`, a lent parameter, a
//! constant or a value no binding holds a write through it would be lost or
//! would write what this code may not; in a map's entry, which a loop's
//! value binding names, no write lands in place; the receiver itself is
//! written only whole; outside every payload (`var whole`) it names no
//! slot; and in an arm of several alternatives it would name a different
//! slot for each.

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::formatter::{pattern::pattern as render_pattern, sink::Sink};
use crate::ast::pattern::Pattern;
use crate::ast::place_path::{path_links, PathLink};
use crate::ast::types::{Type, TypeKind};
use crate::ast::MemberVisibility;
use crate::diagnostics::{DiagnosticCode, RepairRequest};
use crate::error::syntax::Span;
use crate::type_checker::context::{Context, LoopVariable, SlotRoot, SymbolInfo, TypeDefinition};
use crate::type_checker::diagnostics::spelled;
use crate::type_checker::loop_places::SlotHolding;
use crate::type_checker::place_reads::place_spelling;
use crate::type_checker::reference_sharing::{sharing, Sharing};
use crate::type_checker::utils::has_drop_hook;
use crate::type_checker::value_class::{held_value_layout, value_class, LayoutScope, ValueClass};
use crate::type_checker::writable_places::{
    let_to_var_repair, ImmutableBinding, PlaceRoot, PlaceStep, Refusal,
};
use crate::type_checker::TypeChecker;
use std::collections::HashMap;
use std::rc::Rc;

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
                    "'var {name}' names a place only inside the payload of a variant, as in 'Some(var {name})'"
                ),
                span,
                format!("write '{name}' without 'var' to bind a copy of the value it matches"),
            );
        }
        let Some(name) = first_slot_name(pattern) else {
            return;
        };
        let mut holding = self.place_holding(subject, context);
        let refusal = if alternatives > 1 {
            Some(alternatives_refusal(pattern, name))
        } else if let Some(refusal) =
            self.variant_slot_refusal((subject_type, pattern), &mut holding, context)
        {
            Some(refusal)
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
        let places = &mut self.loops.places;
        // Each arm over one subject records it; a slot under a variant in
        // any of them is one in the place every arm matches.
        holding.under_variant |= places.holding(subject.id).is_some_and(|h| h.under_variant);
        places.record_holding(subject.id, holding);
    }

    /// The refusal of a slot `pattern`, matched against a value of type
    /// `matched` held as `holding` says, where a write through it is not
    /// yet sound: a slot under a variant other than `Some` over a place in a
    /// field of a class instance another binding may hold, or any slot
    /// under an optional held in a box of its own once a variant's payload
    /// slot lies above it. Notes on `holding` whether `pattern` binds a slot
    /// under such a variant, for the places matched through its slots.
    fn variant_slot_refusal(
        &mut self,
        (matched, pattern): (&Type, &Pattern),
        holding: &mut SlotHolding,
        context: &Context,
    ) -> Option<PayloadRefusal> {
        let boxed = "the slot lies under an optional held in a box of its own, which every copy of the enum shares";
        let Some(slot) = self.variant_slot(pattern, matched, false, context) else {
            if !holding.under_variant || !self.crosses_box(pattern, matched, context) {
                return None;
            }
            let slot = VariantSlot {
                name: first_slot_name(pattern)?,
                enum_type: matched.clone(),
                crosses_box: true,
            };
            return Some(variant_slot_refusal(pattern, &slot, boxed));
        };
        holding.under_variant = true;
        let reason = match &holding.shared_field {
            Some(field) => format!(
                "the matched value lies in the field '{field}' of a class instance another binding may hold, and a write through that binding may replace its variant while the slot is written"
            ),
            None if slot.crosses_box => boxed.to_string(),
            None => return None,
        };
        Some(variant_slot_refusal(pattern, &slot, &reason))
    }

    /// What holds the place `subject` names, judged from its whole path:
    /// what holds the place of the slot or the loop element its root names,
    /// with a field of a shared class instance on its own path.
    pub(crate) fn place_holding(&self, subject: &Expression, context: &Context) -> SlotHolding {
        let mut holding = self.root_holding(subject, context).unwrap_or_default();
        if holding.shared_field.is_none() {
            holding.shared_field = self.shared_holder_field(subject, context).map(Rc::from);
        }
        holding
    }

    /// What holds the place the root of `subject` names, when it is a
    /// payload slot or a `for` loop's binding naming a place.
    fn root_holding(&self, subject: &Expression, context: &Context) -> Option<SlotHolding> {
        let ExpressionKind::Identifier(name, _) = &path_links(subject).0.node else {
            return None;
        };
        let info = context.resolve_info(name)?;
        let places = &self.loops.places;
        let key = match (info.slot_root, info.loop_variable) {
            (Some(SlotRoot::Binding(matched) | SlotRoot::Receiver(matched)), _) => matched,
            (Some(SlotRoot::Loop(variable)), _) => variable.part?,
            (None, Some(LoopVariable::For(variable))) => places.walked_root(variable.statement)?,
            (None, Some(LoopVariable::Pass) | None) => return None,
        };
        places.holding(key).cloned()
    }

    /// The name `pattern`, matched against a value of type `matched`, binds
    /// `var` inside the payload of a variant other than `Some`, with that
    /// enum's type and whether the slot lies under a boxed optional layer
    /// (`crosses_box` says one lies above `pattern`): of the elements of a
    /// tuple, the first slot under such a layer, else the first slot;
    /// `None` when it binds none there. Only the payload of `Some`, and the elements of a
    /// tuple, are walked into on the way to such a variant.
    fn variant_slot<'p>(
        &mut self,
        pattern: &'p Pattern,
        matched: &Type,
        crosses_box: bool,
        context: &Context,
    ) -> Option<VariantSlot<'p>> {
        match pattern {
            Pattern::EnumVariant(parent, payloads) => {
                if let TypeKind::Option(inner) = &matched.kind {
                    if self.is_option_some_pattern(parent) {
                        let crosses_box = crosses_box || self.is_boxed_layer(inner, context);
                        return self.variant_slot(payloads.first()?, inner, crosses_box, context);
                    }
                }
                // A subject that failed to check was reported already.
                if matches!(matched.kind, TypeKind::Error) {
                    return None;
                }
                let name = payloads.iter().find_map(first_place_name)?;
                let crosses_box =
                    crosses_box || self.payloads_cross_box((parent, payloads), matched, context);
                Some(VariantSlot {
                    name,
                    enum_type: matched.clone(),
                    crosses_box,
                })
            }
            Pattern::Tuple(parts) => {
                let TypeKind::Tuple(elements) = &matched.kind else {
                    return None;
                };
                let elements = elements.clone();
                let slots: Vec<VariantSlot<'p>> = (parts.iter().zip(&elements))
                    .filter_map(|(part, element)| {
                        let element = self.resolve_type_argument(element, context);
                        self.variant_slot(part, &element, crosses_box, context)
                    })
                    .collect();
                let crossing = slots.iter().position(|slot| slot.crosses_box);
                slots.into_iter().nth(crossing.unwrap_or(0))
            }
            Pattern::Literal(_)
            | Pattern::Identifier(_)
            | Pattern::PlaceBinding(_)
            | Pattern::Regex(_)
            | Pattern::Default
            | Pattern::Member(..) => None,
        }
    }

    /// Whether a name `pattern` binds `var`, matched against a value of
    /// `matched`, lies under a boxed optional layer.
    fn crosses_box(&mut self, pattern: &Pattern, matched: &Type, context: &Context) -> bool {
        match pattern {
            Pattern::EnumVariant(parent, payloads) => {
                if let TypeKind::Option(inner) = &matched.kind {
                    if self.is_option_some_pattern(parent) {
                        return self.is_boxed_layer(inner, context)
                            || payloads
                                .first()
                                .is_some_and(|payload| self.crosses_box(payload, inner, context));
                    }
                }
                self.payloads_cross_box((parent, payloads), matched, context)
            }
            Pattern::Tuple(parts) => {
                let TypeKind::Tuple(elements) = &matched.kind else {
                    return parts.iter().any(binds_place_under_variant);
                };
                let elements = elements.clone();
                parts.iter().zip(&elements).any(|(part, element)| {
                    let element = self.resolve_type_argument(element, context);
                    self.crosses_box(part, &element, context)
                })
            }
            Pattern::Literal(_)
            | Pattern::Identifier(_)
            | Pattern::PlaceBinding(_)
            | Pattern::Regex(_)
            | Pattern::Default
            | Pattern::Member(..) => false,
        }
    }

    /// Whether a name the payloads of the variant `parent` bind `var`, the
    /// variant matched against a value of `matched`, lies under a boxed
    /// optional layer. A variant whose payload types are not known is taken
    /// to box any optional its payloads open.
    fn payloads_cross_box(
        &mut self,
        (parent, payloads): (&Pattern, &[Pattern]),
        matched: &Type,
        context: &Context,
    ) -> bool {
        let Some(types) = self.variant_payload_types(parent, matched, context) else {
            return payloads.iter().any(binds_place_under_variant);
        };
        (payloads.iter().zip(&types))
            .filter(|(payload, _)| first_place_name(payload).is_some())
            .any(|(payload, ty)| self.crosses_box(payload, ty, context))
    }

    /// The payload types of the variant `parent` names, at the type
    /// arguments of `matched`, the enum it is matched against.
    fn variant_payload_types(
        &mut self,
        parent: &Pattern,
        matched: &Type,
        context: &Context,
    ) -> Option<Vec<Type>> {
        let Pattern::Member(_, variant) = parent else {
            return None;
        };
        let TypeKind::Custom(name, args) = &matched.kind else {
            return None;
        };
        let definitions = &self.type_table.global_type_definitions;
        let definition = context
            .resolve_type_definition(name)
            .or_else(|| definitions.get(name));
        let Some(TypeDefinition::Enum(definition)) = definition else {
            return None;
        };
        let declared = definition.variants.get(variant)?.clone();
        let generics = definition.generics.clone().unwrap_or_default();
        let args = args.clone().unwrap_or_default();
        let mapping: HashMap<String, Type> = (generics.iter().zip(&args))
            .map(|(generic, arg)| {
                (
                    generic.name.clone(),
                    self.resolve_type_argument(arg, context),
                )
            })
            .collect();
        Some(
            declared
                .iter()
                .map(|ty| self.substitute_type(ty, &mapping))
                .collect(),
        )
    }

    /// Whether an optional around `payload` is held in a box of its own:
    /// neither held as its bytes nor the payload's own pointer, null when
    /// absent. A payload this cannot lay out yet, an open parameter or an
    /// alias, is taken to be boxed.
    fn is_boxed_layer(&self, payload: &Type, context: &Context) -> bool {
        let definitions = &self.type_table.global_type_definitions;
        let scope = LayoutScope::program(definitions);
        let optional = Type::new(TypeKind::Option(Box::new(payload.clone())), payload.span);
        if held_value_layout(&optional.kind, scope).is_some() {
            return false;
        }
        match &payload.kind {
            TypeKind::Option(_) | TypeKind::Generic(..) => true,
            TypeKind::Custom(name, _) => {
                let definition =
                    (context.resolve_type_definition(name)).or_else(|| definitions.get(name));
                match definition {
                    Some(
                        TypeDefinition::Struct(_)
                        | TypeDefinition::Class(_)
                        | TypeDefinition::Enum(_)
                        | TypeDefinition::Trait(_),
                    ) => !matches!(value_class(&payload.kind, scope), ValueClass::Managed),
                    Some(TypeDefinition::Alias(_) | TypeDefinition::Generic(_)) | None => {
                        payload.kind.as_builtin_collection().is_none()
                    }
                }
            }
            kind => !matches!(value_class(kind, scope), ValueClass::Managed),
        }
    }

    /// The field a class instance another binding may hold holds on the
    /// path `subject` names, as the path spells it: a class that is no
    /// value and has no drop hook of its own, so a second binding may
    /// reach the same instance. A resource has one owner.
    fn shared_holder_field(&self, subject: &Expression, context: &Context) -> Option<String> {
        let definitions = &self.type_table.global_type_definitions;
        let (_, links) = path_links(subject);
        links.iter().find_map(|link| {
            let PathLink::Member(holder, prop, _) = link else {
                return None;
            };
            let TypeKind::Custom(name, _) = &self.get_type(holder.id)?.kind else {
                return None;
            };
            let definition =
                (context.resolve_type_definition(name)).or_else(|| definitions.get(name));
            let is_class = matches!(definition, Some(TypeDefinition::Class(_)));
            let kind = &self.get_type(holder.id)?.kind;
            let is_shared = is_class
                && sharing(kind, definitions) != Sharing::Value
                && !has_drop_hook(name, definitions);
            let ExpressionKind::Identifier(field, _) = &prop.node else {
                return None;
            };
            is_shared.then(|| field.clone())
        })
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
    /// it is no writable place, the receiver itself, or a place in a map's
    /// entry a loop's value binding names.
    fn payload_place_refusal(
        &self,
        subject: &Expression,
        pattern: &Pattern,
        name: &str,
        context: &Context,
    ) -> Option<PayloadRefusal> {
        let matched = spelled_subject(subject);
        let written = spelled_pattern(pattern);
        let copy = spelled_pattern(&copied(pattern));
        let spellings = PatternSpellings {
            written: &written,
            copy: &copy,
            matched: &matched,
            name,
        };
        match self.writable_place(subject, context) {
            Ok(place) => match place.root {
                PlaceRoot::Var(_) | PlaceRoot::OutParameter(_) => None,
                PlaceRoot::Receiver if place.steps.is_empty() => Some(whole_receiver(spellings)),
                PlaceRoot::Receiver => None,
                PlaceRoot::LoopBinding(binding) => {
                    (self.loop_binding_entry(binding, context)).map(|_| entry_refusal(spellings))
                }
            },
            Err(refusal) => Some(refusal_of(refusal, spellings, context)),
        }
    }

    /// Records, on each name `pattern` binds `var` over `subject`, the root
    /// the slot's place lies in ([`SlotRoot`]): a part of the loop variable
    /// whose element holds it, the steps from that element to the payload
    /// recorded against `subject`; else the `var`, the `out` parameter or
    /// the receiver it is reached from, the place from that binding to the
    /// payload recorded against `subject`. A slot over a place reached from
    /// another slot takes that slot's root.
    pub(crate) fn record_slot_roots(
        &mut self,
        subject: &Expression,
        pattern: &Pattern,
        context: &mut Context,
    ) {
        let mut names = Vec::new();
        collect_slot_names(pattern, &mut names);
        if names.is_empty() {
            return;
        }
        let Some(root) = self.slot_root(subject, context) else {
            return;
        };
        let Some(scope) = context.scopes.last_mut() else {
            return;
        };
        for name in names {
            if let Some(info) = scope.get_mut(name) {
                info.slot_root = Some(root);
            }
        }
    }

    /// The root a payload slot over `subject` lies in, when `subject` is a
    /// writable place: none for a place in the element of a loop that binds
    /// a copy of it.
    fn slot_root(&mut self, subject: &Expression, context: &Context) -> Option<SlotRoot> {
        let place = self.writable_place(subject, context).ok()?;
        let binding = match place.root {
            PlaceRoot::Receiver => None,
            PlaceRoot::Var(binding)
            | PlaceRoot::OutParameter(binding)
            | PlaceRoot::LoopBinding(binding) => Some(binding),
        };
        let info = binding.and_then(|binding| context.resolve_info(binding));
        if let Some(of) = info.and_then(SymbolInfo::loop_place_variable) {
            let mut steps = place.steps;
            steps.push(payload_step());
            let part = self.loops.places.record_slot(subject.id, of, steps);
            return Some(SlotRoot::Loop(part));
        }
        let is_receiver_slot = info.is_some_and(SymbolInfo::is_receiver_slot);
        let root = match (place.root, is_receiver_slot) {
            (PlaceRoot::Receiver, _) | (_, true) => SlotRoot::Receiver(subject.id),
            (PlaceRoot::Var(_) | PlaceRoot::OutParameter(_), false) => {
                SlotRoot::Binding(subject.id)
            }
            (PlaceRoot::LoopBinding(_), false) => return None,
        };
        if let Some(mut matched) = self.matched_place(subject, context) {
            matched.steps.push(payload_step());
            self.loops.places.record_slot_place(subject.id, matched);
        }
        Some(root)
    }
}

/// The step from an optional to its payload, as a place a loop walks reads
/// it: field 0, as MIR opens an optional's payload. No field of a struct or
/// a class is named by a number, so it never meets a named field.
fn payload_step() -> PlaceStep {
    PlaceStep::Field("0".into())
}

/// The refusal of a pattern over `self` itself: an enum method's receiver
/// changes only by being assigned whole.
fn whole_receiver(spellings: PatternSpellings<'_>) -> PayloadRefusal {
    let PatternSpellings { written, copy, .. } = spellings;
    PayloadRefusal {
        code: DiagnosticCode::TypPatternMatch,
        message: format!(
            "'{written}' names the payload of the receiver 'self' as a place, but a method changes its receiver itself only by assigning 'self' whole"
        ),
        help: format!("bind a copy with '{copy}' and assign 'self' the new value"),
        repair: None,
    }
}

/// The refusal of a pattern over a place in a map's entry, which a map
/// reaches only through its key.
fn entry_refusal(spellings: PatternSpellings<'_>) -> PayloadRefusal {
    let PatternSpellings {
        written, matched, ..
    } = spellings;
    PayloadRefusal {
        code: DiagnosticCode::TypPatternMatch,
        message: format!(
            "'{written}' names the payload of '{matched}' as a place, but it lies in an entry of a map, which a map reaches only through its key, so no write lands in it in place"
        ),
        help: copy_help(spellings),
        repair: None,
    }
}

/// The help of a refusal of a pattern over a place no write lands in: bind
/// the matched value to a `var`, or bind a copy.
fn copy_help(spellings: PatternSpellings<'_>) -> String {
    let PatternSpellings { copy, matched, .. } = spellings;
    format!(
        "bind the value to a 'var' first ('var value = {matched}') and match 'value', or bind a copy with '{copy}'"
    )
}

/// How a refusal of a pattern binding `var` names spells it: the pattern as
/// written, the same pattern binding copies, the matched value, and the
/// first name it binds `var`.
#[derive(Clone, Copy)]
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
        matched,
        name,
        ..
    } = spellings;
    let named = format!("'{pattern}' names the payload of '{matched}' as a place");
    let no_place = |message: String, help: String| PayloadRefusal {
        code: DiagnosticCode::TypPatternMatch,
        message,
        help,
        repair: None,
    };
    let copy_help = copy_help(spellings);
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
        Refusal::Entry(_) => entry_refusal(spellings),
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

/// A name a pattern binds `var` inside the payload of a variant other than
/// `Some`: the name, the enum whose variant holds it, and whether it lies
/// under a boxed optional layer.
struct VariantSlot<'p> {
    name: &'p str,
    enum_type: Type,
    crosses_box: bool,
}

/// The refusal of `pattern`, binding `slot` `var` inside the payload of a
/// variant other than `Some`, for `reason`.
// TODO: a write through such a slot is unsound in two shapes. Through a
// field of a class instance, another binding to the instance may replace
// the enum's variant while the slot is written, and the write would land in
// the other variant's representation: the ending of a slot binding follows
// the binding names a place is written through, not the instances two
// bindings share. Under a boxed optional layer, a
// copy of the enum shares the box, and no write makes a boxed layer its own
// before it lands. Accept these slots once both are covered.
fn variant_slot_refusal(pattern: &Pattern, slot: &VariantSlot<'_>, reason: &str) -> PayloadRefusal {
    let written = spelled_pattern(pattern);
    let copy = spelled_pattern(&copied(pattern));
    let shown = spelled(&slot.enum_type);
    let name = slot.name;
    PayloadRefusal {
        code: DiagnosticCode::TypPatternMatch,
        message: format!(
            "'{written}' names a payload slot of a variant of '{shown}' with 'var {name}', which is not yet supported: {reason}"
        ),
        help: format!("bind a copy with '{copy}' and write the whole value back"),
        repair: None,
    }
}

/// Whether `pattern` binds a name `var` inside the payload of a variant.
fn binds_place_under_variant(pattern: &Pattern) -> bool {
    first_slot_name(pattern).is_some()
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

/// Every name `pattern` binds `var` inside the payload of a variant, at any
/// depth: the slots it names.
fn collect_slot_names<'p>(pattern: &'p Pattern, out: &mut Vec<&'p str>) {
    match pattern {
        Pattern::EnumVariant(_, payloads) => {
            for payload in payloads {
                collect_place_names(payload, out);
            }
        }
        Pattern::Tuple(parts) => {
            for part in parts {
                collect_slot_names(part, out);
            }
        }
        Pattern::Literal(_)
        | Pattern::Identifier(_)
        | Pattern::PlaceBinding(_)
        | Pattern::Regex(_)
        | Pattern::Default
        | Pattern::Member(..) => {}
    }
}

/// Every name `pattern` binds `var`, at any depth.
fn collect_place_names<'p>(pattern: &'p Pattern, out: &mut Vec<&'p str>) {
    match pattern {
        Pattern::PlaceBinding(name) => out.push(name),
        Pattern::EnumVariant(_, parts) | Pattern::Tuple(parts) => {
            for part in parts {
                collect_place_names(part, out);
            }
        }
        Pattern::Literal(_)
        | Pattern::Identifier(_)
        | Pattern::Regex(_)
        | Pattern::Default
        | Pattern::Member(..) => {}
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
