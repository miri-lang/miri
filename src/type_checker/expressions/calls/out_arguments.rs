// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Whether an argument to an `out` parameter names a place the call may
//! take, and the refusal when it does not.
//!
//! A call writes only a place rooted at a `var`, an `out` parameter or a
//! method's own `self`, reached through fields and elements, and takes each
//! such root once. Every refusal names the place it was handed and the
//! binding it starts at, states that rule, and gives a repair that compiles:
//! the `var` to declare, the parameter to declare `out`, the variable to bind
//! a call's result to, or the copy into a `var` that is passed and stored
//! back, the slower spelling that also works where no place path does.

use std::collections::HashMap;

use super::{OutSite, OutTaker};
use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::place_path::{path_links, path_root, PathLink};
use crate::ast::statement::BindingResidency;
use crate::ast::types::{atomic_buffer_element, vec_dim, Type, TypeKind};
use crate::diagnostics::{DiagnosticCode, RepairRequest};
use crate::error::syntax::Span;
use crate::error::type_error::TypeErrorKind;
use crate::type_checker::body_writes::argument_value;
use crate::type_checker::context::Context;
use crate::type_checker::diagnostics::spelled;
use crate::type_checker::loop_places::LoopEntry;
use crate::type_checker::place_key::{ConstantIndexes, PlaceKey};
use crate::type_checker::place_reads::{index_spelling, place_spelling, steps_below};
use crate::type_checker::utils::{captured_buffer_element, is_gpu_buffer_element};
use crate::type_checker::writable_places::{ImmutableBinding, PlaceRoot, Refusal};
use crate::type_checker::TypeChecker;

/// The rule every refusal of a root states.
const PLACE_RULE: &str =
    "a call writes only a place rooted at a 'var', an 'out' parameter or 'self'";

/// The places one call takes and the values it lends beside them, as its
/// arguments are checked.
#[derive(Default)]
pub(super) struct CallPlaces<'e> {
    /// Each root taken so far, with the place it was taken through, as the
    /// program spells it.
    roots: HashMap<String, String>,
    /// Each place handed to an `out` parameter and accepted, with the
    /// parameter as a refusal names it.
    taken: Vec<(String, &'e Expression)>,
    /// Each argument handed to a parameter that is not `out`.
    lent: Vec<&'e Expression>,
}

impl<'e> CallPlaces<'e> {
    /// Records `arg`, handed to a parameter the callee only reads.
    pub(super) fn lend(&mut self, arg: &'e Expression) {
        self.lent.push(arg);
    }
}

impl TypeChecker {
    /// Validates that the argument `arg` to the `out` parameter `param_label`
    /// is a place the call may take: a `var`, an `out` parameter or a
    /// method's receiver, or a path of fields and elements from one, taken
    /// once per call ([`TypeChecker::writable_place`]). Answers whether the
    /// call still passes `arg` once what was refused, if anything, is
    /// repaired: a repair that declares `arg`'s root writable keeps the
    /// argument, and one that copies it into a `var` passes the copy instead.
    pub(super) fn validate_out_argument_place<'e>(
        &mut self,
        param_label: &str,
        arg: &'e Expression,
        places: &mut CallPlaces<'e>,
        site: OutSite<'_>,
        context: &Context,
    ) -> bool {
        if matches!(&arg.node, ExpressionKind::Identifier(name, _) if name == "self") {
            return !self.refuse_replacing_an_instance(site.span, context);
        }
        let place = match self.writable_place(arg, context) {
            Ok(place) => place,
            Err(refusal) => {
                self.refuse_out_argument(param_label, arg, refusal, site.span, context);
                return keeps_the_argument(refusal);
            }
        };
        let spelled = spelled_argument(arg);
        if let PlaceRoot::LoopBinding(binding) = place.root {
            if let Some(entry) = self.loop_binding_entry(binding, context) {
                self.loops
                    .record_site_refusal(path_root(argument_value(arg).0).id);
                let (code, message, help) =
                    loop_entry_refusal(param_label, (&spelled, binding), &entry);
                self.report_error_with_help(code, message, site.span, help);
                return false;
            }
        }
        if let Some(atomic) = atomic_element_step(arg, |e| self.get_type(e.id)) {
            self.refuse_atomic_element(param_label, &spelled, atomic, site.span);
            return false;
        }
        match (place.steps.is_empty(), site.taker) {
            (true, OutTaker::Lowered | OutTaker::Builtin) => {}
            (false, OutTaker::Builtin) => {
                self.refuse_out_path_to_builtin(param_label, &spelled, site.span);
                return false;
            }
            (false, OutTaker::Lowered)
                if context.is_device_code()
                    && !self.is_device_out_path(arg)
                    && !roots_a_refused_buffer(arg, context) =>
            {
                self.refuse_out_path_in_device_code(param_label, &spelled, site.span);
                return false;
            }
            (false, OutTaker::Lowered) => {}
        }
        let root = place.root_name();
        match places.roots.get(root) {
            Some(first) => self.refuse_root_taken_twice(root, (first, &spelled), site.span),
            None => {
                places.roots.insert(root.to_string(), spelled);
                places.taken.push((param_label.to_string(), arg));
            }
        }
        true
    }

    /// Refuses each place a call takes that a value it lends beside it holds:
    /// another argument, or `receiver`, the value a method call is made on,
    /// naming the place's root or a path toward the place, or the place
    /// itself. Two elements of one collection are proved different only by two
    /// constant indexes, so a path through `v[j]` toward `v[i].conn` holds it.
    /// The callee would read the place through that value while it writes it,
    /// so the call lends a value containing a place it writes, which is
    /// refused.
    pub(super) fn refuse_lent_holders(
        &mut self,
        places: &CallPlaces<'_>,
        receiver: Option<&Expression>,
    ) {
        let lent = || {
            let arguments = places.lent.iter().map(|arg| (*arg, Lent::Argument));
            (receiver
                .map(|receiver| (receiver, Lent::Receiver))
                .into_iter())
            .chain(arguments)
        };
        for (param_label, taken) in &places.taken {
            let constants = &self.fn_analysis.constant_indexes;
            let holder = lent().find_map(|(value, lent_as)| {
                holding(value, taken, constants).map(|holding| (value, lent_as, holding))
            });
            if let Some(holder) = holder {
                self.refuse_lent_holder(param_label, taken, holder);
            }
        }
    }

    /// Refuses the place `taken`, handed to the `out` parameter
    /// `param_label`, beside `holder`, a value holding it the call lends.
    fn refuse_lent_holder(
        &mut self,
        param_label: &str,
        taken: &Expression,
        (holder, lent_as, holding): (&Expression, Lent, Holding),
    ) {
        let place = spelled_argument(taken);
        let holder_spelled = spelled_argument(holder);
        let lends = match lent_as {
            Lent::Argument => format!("the call also lends '{holder_spelled}'"),
            Lent::Receiver => format!("the call is made on '{holder_spelled}'"),
        };
        let (relation, help) = match holding {
            Holding::Encloses => ("a value holding that place", copied_in_and_out_help(&place)),
            Holding::Same => ("the same place", lent_copy_help(&place)),
        };
        let message = format!(
            "'out' parameter {param_label} is handed '{place}', and {lends}, {relation}: a call may not lend a value containing a place it writes"
        );
        self.report_error_with_help(
            DiagnosticCode::TypOutParameterMisuse,
            message,
            taken.span,
            help,
        );
    }

    /// Reports the argument `arg` to the `out` parameter `param_label`, which
    /// names no place a write may land in for the reason `refusal` gives.
    fn refuse_out_argument(
        &mut self,
        param_label: &str,
        arg: &Expression,
        refusal: Refusal<'_>,
        span: Span,
        context: &Context,
    ) {
        let place = spelled_argument(arg);
        if let Refusal::ImmutableRoot(name, binding) = refusal {
            self.loops
                .record_site_refusal(path_root(argument_value(arg).0).id);
            let is_loop_binding = matches!(binding, ImmutableBinding::LoopBinding);
            let refused = is_loop_binding
                && self.refuse_write_through_loop_binding(name, &place, span, context);
            if refused {
                return;
            }
        }
        let rest = steps_below(arg, None);
        let (code, message, help) = match refusal {
            Refusal::NotAPlace => not_a_place(param_label, arg),
            Refusal::ImmutableRoot(name, binding) => (
                DiagnosticCode::TypImmutabilityViolation,
                immutable_root_message(param_label, &place, name, binding),
                self.immutable_root_help((name, binding), (arg, &place, &rest), context),
            ),
            Refusal::ImmutableField(field) => (
                DiagnosticCode::TypImmutabilityViolation,
                format!(
                    "'out' parameter {param_label} is handed '{place}', a path through the field '{field}', which its class declares with 'let'"
                ),
                format!("declare the field '{field}' with 'var' in its class, then pass 'out {place}'"),
            ),
            Refusal::Entry(entry) => {
                let rest = steps_below(arg, Some(entry));
                entry_refusal(param_label, (&place, &rest), entry)
            }
            Refusal::DeviceResident(name) => {
                self.withdraw_root_element_read(arg);
                device_resident_refusal(param_label, (&place, &rest), name)
            }
            Refusal::TupleSlot(tuple) => tuple_slot_refusal(param_label, &place, tuple),
            Refusal::LeadingRead(read) => {
                let Some((what, help)) = self.write_through_leading_read(read, arg) else {
                    return;
                };
                (
                    DiagnosticCode::TypImmutabilityViolation,
                    format!("'out' parameter {param_label} is handed '{place}': {what}"),
                    help,
                )
            }
        };
        let repair = self.refused_out_argument_repair(refusal, context);
        self.report_error_with_help_and_optional_repair(code, message, span, help, repair);
    }

    /// The edit that lets a call write the `out` argument `refusal` refuses,
    /// where one edit of the root's declaration does.
    fn refused_out_argument_repair(
        &self,
        refusal: Refusal<'_>,
        context: &Context,
    ) -> Option<RepairRequest> {
        match refusal {
            Refusal::ImmutableRoot(
                name,
                ImmutableBinding::Let | ImmutableBinding::LentParameter,
            ) => self.immutable_binding_repair(name, context),
            Refusal::ImmutableRoot(
                _,
                ImmutableBinding::Constant | ImmutableBinding::LoopBinding,
            )
            | Refusal::NotAPlace
            | Refusal::ImmutableField(_)
            | Refusal::Entry(_)
            | Refusal::DeviceResident(_)
            | Refusal::TupleSlot(_)
            | Refusal::LeadingRead(_) => None,
        }
    }

    /// Withdraws the refusal to read an element of the gpu-resident root of
    /// `place`, an `out` argument, on the host: the argument is refused as a
    /// place the host call cannot take, whose repair, copying the binding to
    /// the host, is the one that also repairs that read. One defect gets one
    /// diagnostic. The read is the subscript taken on the root itself
    /// (`h[k]` in `h[k].x`), refused at exactly its own span; a read of
    /// another binding inside the index (`g[1]` in `h[g[1]]`) is a defect of
    /// its own and stays.
    fn withdraw_root_element_read(&mut self, place: &Expression) {
        let (_, links) = path_links(place);
        let Some(PathLink::Index(_, _, read)) = links.first() else {
            return;
        };
        let read = read.span;
        self.diagnostics.errors.retain(|error| {
            let is_residency_read = matches!(
                &error.kind,
                TypeErrorKind::Coded {
                    code: DiagnosticCode::TarGpuResidencyViolation,
                    ..
                }
            );
            !(is_residency_read && error.span == read)
        });
    }

    /// Whether the path `arg` is one device code hands to an `out`
    /// parameter, copying it in and storing it back at the call: an element
    /// of a buffer (`dst[i]`), or a component of a vector held in a local
    /// (`v.x`) or in an element of a buffer (`pts[i].x`). A buffer is a list
    /// or an array whose element device memory holds.
    fn is_device_out_path(&self, arg: &Expression) -> bool {
        let is_buffer = |collection: &Expression| {
            (self.get_type(collection.id))
                .and_then(|ty| captured_buffer_element(&ty.kind))
                .is_some_and(|element| is_gpu_buffer_element(&element.kind))
        };
        let is_vector = |holder: &Expression| {
            matches!(
                self.get_type(holder.id).map(|ty| &ty.kind),
                Some(TypeKind::Custom(name, _)) if vec_dim(name).is_some()
            )
        };
        let (_, links) = path_links(arg);
        match links.as_slice() {
            [PathLink::Index(collection, _, _)] => is_buffer(collection),
            [PathLink::Member(holder, _, _)] => is_vector(holder),
            [PathLink::Index(collection, _, _), PathLink::Member(holder, _, _)] => {
                is_buffer(collection) && is_vector(holder)
            }
            [] | [PathLink::Member(..), _] | [_, PathLink::Index(..)] | [_, _, _, ..] => false,
        }
    }

    /// Refuses the field or element `place` handed to the `out` parameter
    /// `param_label` in device code, which is no element of a buffer and no
    /// component of a vector: the places a device call copies in and stores
    /// back.
    fn refuse_out_path_in_device_code(&mut self, param_label: &str, place: &str, span: Span) {
        self.report_error_with_help(
            DiagnosticCode::TypFunctionSignature,
            format!(
                "'out' parameter {param_label} is handed '{place}' in device code, which takes only a whole local, an element of a buffer ('dst[i]') or a component of a vector ('v.x', 'pts[i].x')"
            ),
            span,
            copied_in_and_out_help(place),
        );
    }

    /// Refuses `place`, an element of an atomic buffer, handed to the `out`
    /// parameter `param_label`. A call copies the element in and stores it
    /// back, a read and a write another thread can come between, so an
    /// atomic element is changed only by an atomic builtin, which reads and
    /// writes it in one step.
    fn refuse_atomic_element(
        &mut self,
        param_label: &str,
        place: &str,
        (buffer, index): (String, String),
        span: Span,
    ) {
        self.report_error_with_help(
            DiagnosticCode::TypFunctionSignature,
            format!(
                "'out' parameter {param_label} is handed '{place}', an element of the atomic buffer '{buffer}', which no call takes: the call would read the element and store it back in two steps, and another thread may write it in between"
            ),
            span,
            format!(
                "change the element with an atomic builtin, which reads and writes it in one step: 'atomic_add({buffer}, {index}, 1)', or another 'atomic_' operation"
            ),
        );
    }

    /// Refuses the field or element `place` handed to the `out` parameter
    /// `param_label` of a runtime entry point or a compiler intrinsic, which
    /// takes only a whole variable: no address of a slot reaches it.
    fn refuse_out_path_to_builtin(&mut self, param_label: &str, place: &str, span: Span) {
        self.report_error_with_help(
            DiagnosticCode::TypFunctionSignature,
            format!(
                "'out' parameter {param_label} of a runtime function takes a whole variable, not '{place}': the runtime writes the variable it is handed and reaches no place inside one"
            ),
            span,
            copied_in_and_out_help(place),
        );
    }

    /// Refuses a second `out` argument taking `root`, which the call already
    /// took through `first`; `second` is the place this argument names.
    fn refuse_root_taken_twice(&mut self, root: &str, (first, second): (&str, &str), span: Span) {
        let (message, help) = if first == root && second == root {
            (
                format!("same variable passed twice as 'out': '{root}' appears more than once"),
                "pass a different 'var' to each 'out' parameter".to_string(),
            )
        } else {
            let copied = if second == root { first } else { second };
            (
                format!(
                    "same variable passed twice as 'out': '{first}' and '{second}' are both places in '{root}', and a call takes a variable once"
                ),
                format!(
                    "a call takes each variable once, whichever places in it the arguments name; copy '{copied}' into a 'var' ('var value = {copied}'), pass 'out value', then store it back ('{copied} = value')"
                ),
            )
        };
        self.report_error_with_help(DiagnosticCode::TypOutParameterMisuse, message, span, help);
    }
}

/// Whether the repair of `refusal` still passes the refused argument, with
/// the binding or the field it starts from declared writable, rather than a
/// copy of it.
fn keeps_the_argument(refusal: Refusal<'_>) -> bool {
    match refusal {
        Refusal::ImmutableRoot(_, binding) => match binding {
            ImmutableBinding::Let
            | ImmutableBinding::LentParameter
            | ImmutableBinding::LoopBinding => true,
            ImmutableBinding::Constant => false,
        },
        Refusal::ImmutableField(_) => true,
        Refusal::NotAPlace
        | Refusal::Entry(_)
        | Refusal::DeviceResident(_)
        | Refusal::TupleSlot(_)
        | Refusal::LeadingRead(_) => false,
    }
}

/// How a call lends a value beside the places it takes.
#[derive(Clone, Copy)]
enum Lent {
    /// As an argument to a parameter that is not `out`.
    Argument,
    /// As the value a method call is made on.
    Receiver,
}

/// How a value a call lends holds a place the same call takes.
#[derive(Clone, Copy)]
enum Holding {
    /// The value encloses the place: a binding or a path toward it.
    Encloses,
    /// The value is the place itself, reached by the same fields and no
    /// element (`f(out a, a)`, `f(out p.n, p.n)`).
    Same,
}

/// Whether, and how, the value `lent` names holds the place `taken`: both
/// start at one binding, and `lent` is a path toward `taken`
/// ([`PlaceKey::encloses`]). A path of the same length holds the place only
/// when it is the same place for certain, through fields alone: two elements
/// of one collection (`f(out v[i], v[j])`) are siblings, and the lent one sees
/// the value from before the call.
fn holding(lent: &Expression, taken: &Expression, constants: &ConstantIndexes) -> Option<Holding> {
    let key = |place: &Expression| PlaceKey::of(place, |_| None, constants);
    let (lent, taken) = (key(lent)?, key(taken)?);
    if lent.encloses(&taken) {
        return Some(Holding::Encloses);
    }
    (lent == taken && taken.is_through_fields()).then_some(Holding::Same)
}

/// Whether the value `lent` names is refused beside the `out` argument
/// `taken` where the call's arguments are checked, as holding it.
pub(crate) fn lends_holder_of_taken(
    (lent, taken): (&Expression, &Expression),
    constants: &ConstantIndexes,
) -> bool {
    holding(lent, taken, constants).is_some()
}

/// The atomic buffer the path `arg` takes an element of, and that element's
/// index, as a refusal spells them; `None` when no step of the path indexes
/// an atomic buffer. `type_of` reads the type the checker gave an
/// expression.
fn atomic_element_step<'t>(
    arg: &Expression,
    type_of: impl Fn(&Expression) -> Option<&'t Type>,
) -> Option<(String, String)> {
    let (_, links) = path_links(arg);
    links.iter().find_map(|link| match link {
        PathLink::Index(collection, index, _) => {
            let ty = type_of(collection)?;
            atomic_buffer_element(&ty.kind)?;
            let buffer = place_spelling(collection).unwrap_or_else(|| "buffer".to_string());
            Some((buffer, index_spelling(index)))
        }
        PathLink::Member(..) => None,
    })
}

/// Whether `arg` starts at a buffer a parallel pass binds — a gpu-resident
/// binding or a parameter — whose element is no storage element. The
/// binding is refused for that by its own check, which names the element
/// type, so the path handed out gets no second refusal.
fn roots_a_refused_buffer(arg: &Expression, context: &Context) -> bool {
    let ExpressionKind::Identifier(name, _) = &path_root(arg).node else {
        return false;
    };
    let Some(info) = context.resolve_info(name) else {
        return false;
    };
    let is_bound = info.residency == BindingResidency::Gpu || info.is_parameter;
    is_bound
        && captured_buffer_element(&info.ty.kind)
            .is_some_and(|element| !is_gpu_buffer_element(&element.kind))
}

/// The refusal of `arg`, which is no binding and no path from one, handed to
/// the `out` parameter `param_label`: a call's result, or any other value.
fn not_a_place(param_label: &str, arg: &Expression) -> (DiagnosticCode, String, String) {
    let code = DiagnosticCode::TypFunctionSignature;
    let root = path_root(arg);
    let Some(call) = call_spelling(root) else {
        return (
            code,
            format!("'out' parameter {param_label} is handed a value, which no variable holds: {PLACE_RULE}"),
            "hold the value in a 'var' ('var value = …'), pass 'out value', and read the new value from it after the call"
                .to_string(),
        );
    };
    let steps = steps_below(arg, None);
    let what = if steps.is_empty() {
        "the result of a call"
    } else {
        "a place in the result of a call"
    };
    (
        code,
        format!(
            "'out' parameter {param_label} is handed '{call}{steps}', {what}, which no variable holds: {PLACE_RULE}"
        ),
        format!("bind the result to a 'var' first ('var value = {call}'), then pass 'out value{steps}'"),
    )
}

/// The refusal of `place`, a path into the gpu-resident `name`, handed on
/// the host to the `out` parameter `param_label`.
fn device_resident_refusal(
    param_label: &str,
    (place, rest): (&str, &str),
    name: &str,
) -> (DiagnosticCode, String, String) {
    (
        DiagnosticCode::TypFunctionSignature,
        format!(
            "'out' parameter {param_label} is handed '{place}', a place in the gpu-resident '{name}', which a call on the host cannot take"
        ),
        format!(
            "copy '{name}' to the host ('var host = {name}'), pass 'out host{rest}', then copy it back ('{name} = host')"
        ),
    )
}

/// The refusal of `place`, a path through a slot of the tuple `tuple`,
/// handed to the `out` parameter `param_label`.
fn tuple_slot_refusal(
    param_label: &str,
    place: &str,
    tuple: &Expression,
) -> (DiagnosticCode, String, String) {
    let tuple = spelled_argument(tuple);
    (
        DiagnosticCode::TypFunctionSignature,
        format!(
            "'out' parameter {param_label} is handed '{place}', a slot of the tuple '{tuple}', which is not a place: a tuple's elements are fixed when it is built"
        ),
        format!(
            "copy it into a 'var' and pass that: 'var value = {place}', pass 'out value', then build '{tuple}' again with 'value' in place of '{place}'"
        ),
    )
}

/// The refusal of `place`, a path into the map entry `entry` and on through
/// `rest`, handed to the `out` parameter `param_label`.
fn entry_refusal(
    param_label: &str,
    (place, rest): (&str, &str),
    entry: &Expression,
) -> (DiagnosticCode, String, String) {
    let spelled_entry = spelled_argument(entry);
    let map = if let ExpressionKind::Index(map, _) = &entry.node {
        spelled_argument(map)
    } else {
        "value".to_string()
    };
    let what = if rest.is_empty() {
        format!("an entry of the map '{map}'")
    } else {
        format!("a place in an entry of the map '{map}'")
    };
    (
        DiagnosticCode::TypFunctionSignature,
        format!(
            "'out' parameter {param_label} is handed '{place}', {what}, which is not a place: a map reaches an entry only through its key, so a call cannot write the entry in place"
        ),
        format!(
            "copy the entry into a 'var', pass that and store it back under its key: 'var value = {spelled_entry}', pass 'out value{rest}', then '{spelled_entry} = value'"
        ),
    )
}

/// The refusal of `place`, the value binding `binding` of a loop over the
/// map `map` or a place in it, handed to the `out` parameter `param_label`:
/// the binding is the map's entry under the loop's key, which no call can
/// take, as it cannot take `map[key]`.
fn loop_entry_refusal(
    param_label: &str,
    (place, binding): (&str, &str),
    entry: &LoopEntry,
) -> (DiagnosticCode, String, String) {
    let rest = place.strip_prefix(binding).unwrap_or_default();
    let map = &entry.map;
    let what = if rest.is_empty() && entry.is_whole_entry {
        format!("an entry of the map '{map}'")
    } else {
        format!("a place in an entry of the map '{map}'")
    };
    (
        DiagnosticCode::TypFunctionSignature,
        format!(
            "'out' parameter {param_label} is handed '{place}', {what}, which is not a place: a map reaches an entry only through its key, so a call cannot write the entry in place"
        ),
        format!(
            "copy the value into a 'var', pass that and assign it back through the loop binding: 'var value = {binding}', pass 'out value{rest}', then '{binding} = value'"
        ),
    )
}

/// The refusal of `place`, reached from `name`, a binding of the kind
/// `binding` nothing may write through.
fn immutable_root_message(
    param_label: &str,
    place: &str,
    name: &str,
    binding: ImmutableBinding,
) -> String {
    let what = match binding {
        ImmutableBinding::Let => "it is declared with 'let'",
        ImmutableBinding::LentParameter => "it is a parameter its caller lends",
        ImmutableBinding::Constant => "it is a constant",
        ImmutableBinding::LoopBinding => "it is the binding of a 'for' loop",
    };
    format!(
        "'out' parameter {param_label} is handed '{place}', but '{name}' is immutable: {what}, and {PLACE_RULE}"
    )
}

impl TypeChecker {
    /// The repair for `place`, reached from `name`, a binding of the kind
    /// `binding` nothing may write through.
    fn immutable_root_help(
        &self,
        (name, binding): (&str, ImmutableBinding),
        (argument, place, rest): (&Expression, &str, &str),
        context: &Context,
    ) -> String {
        match binding {
        ImmutableBinding::Let => {
            format!("declare '{name}' with 'var' ('var {name} = …'), then pass 'out {place}'")
        }
        ImmutableBinding::LentParameter => {
            let ty = context.resolve_info(name).map(|info| info.ty.clone());
            let declared = (ty.as_ref())
                .map(|ty| format!(" {}", spelled(ty)))
                .unwrap_or_default();
            let is_copied = ty.is_some_and(|ty| {
                self.var_copies_place(&ty, &[], argument_value(argument).0)
            });
            let copied = if is_copied {
                format!(", or copy it into a 'var' ('var copy = {name}'), pass 'out copy{rest}' and return the copy")
            } else {
                String::new()
            };
            format!(
                "declare the parameter 'out' ('{name} out{declared}') so the call writes its caller's value{copied}"
            )
        }
        ImmutableBinding::Constant => {
            format!("copy it into a 'var' ('var value = {name}') and pass 'out value{rest}'")
        }
        // TODO: a loop over a range or a string still lands here, and its
        // number or character has no collection to index; that case wants
        // its own help, copying the value into a 'var' first.
        ImmutableBinding::LoopBinding => format!(
            "iterate by index and pass the place through the collection: 'for i in 0..xs.length()', then pass 'out xs[i]{rest}'"
        ),
    }
    }
}

/// The repair that copies `place` into a `var`, passes the `var` and stores
/// it back.
fn copied_in_and_out_help(place: &str) -> String {
    format!(
        "copy it into a 'var', pass that and store it back: 'var value = {place}', pass 'out value', then '{place} = value'"
    )
}

/// The repair for a place lent beside itself taken `out`: pass it once, and
/// lend what the call reads from it as a value of its own, made before the
/// call. A copy of a resource cannot be made, so its own spelling reads what
/// is needed rather than copying the whole value.
fn lent_copy_help(place: &str) -> String {
    format!("pass 'out {place}' once, and read what the other argument needs from it before the call: for a value, 'let before = {place}', then pass 'before' where '{place}' is lent")
}

/// `arg` as the program writes it: a binding or a path from one, or a path
/// from a call's result; `value` for anything else.
pub(super) fn spelled_argument(arg: &Expression) -> String {
    if let Some(spelled) = place_spelling(arg) {
        return spelled;
    }
    let root = path_root(arg);
    let root = if let ExpressionKind::Identifier(name, _) = &root.node {
        Some(name.clone())
    } else {
        call_spelling(root)
    };
    match root {
        Some(root) => format!("{root}{}", steps_below(arg, None)),
        None => "value".to_string(),
    }
}

/// A call as a refusal names it: `make()`, or `make(…)` when it is handed
/// arguments. `None` when `expr` is no call.
fn call_spelling(expr: &Expression) -> Option<String> {
    let ExpressionKind::Call(callee, args) = &expr.node else {
        return None;
    };
    let callee = place_spelling(callee).unwrap_or_else(|| "f".to_string());
    let args = if args.is_empty() { "" } else { "…" };
    Some(format!("{callee}({args})"))
}
