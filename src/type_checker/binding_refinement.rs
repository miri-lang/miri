// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A local binding written without a type takes the type of its initializer,
//! and a value may leave part of its type open: a payload-less variant every
//! argument (`var s = Slot.Empty` is a `Slot<T>`), a variant constructor each
//! argument its payload does not name (`var e = E.L(s)` is an `E<String, B>`), an
//! empty literal its element, key and value, and a bare `None` its payload.
//! These are the type's open slots ([`super::open_slots`]), and the binding's
//! uses name them: a store into it (`s = Slot.Full(3)`, `xs.push(make())`), or
//! a read that hands it where the slot is bound (`show(e)` for a parameter
//! typed `E<String, i128>`, a `return`, a join with another branch). The
//! binding has to hold what they name from its declaration on: a value laid
//! out and released without `B` is not the one a later store puts there.
//!
//! No use is the first to decide. A slot takes the type, among those its uses
//! name, that every one of them can be held at: the base class beside its
//! subclass, the wider of two number widths, the width another store names
//! beside a number written in the source. So the order the stores are written
//! in never decides whether a program is accepted. Where no type holds them
//! all, the slot takes the first one named, and the use that disagrees is
//! refused at that type, pointing at the use that named it.
//!
//! Types are settled in one forward pass, so a use is reached after the
//! declaration was recorded. Rather than patching what that pass recorded, the
//! use records the binding's refined type and the function body is checked
//! again, with the declaration taking the refined type as if it were written
//! there. Every expression the body records — the initializer, each read of the
//! binding, each value built from one — is then recorded at the refined type
//! by the same rules a written type gets.
//!
//! A binding at module scope is read by every function, so no body's check
//! settles it; a store into one is still refused, as is one that a body fails to
//! settle within [`MAX_BODY_PASSES`]. A slot no use names stays open: the value
//! holds nothing there, and is laid out and released without it.

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::literal::Literal;
use crate::ast::place_path::path_root_name;
use crate::ast::types::{Type, TypeKind};
use crate::error::diagnostic::RelatedNote;
use crate::error::syntax::Span;
use crate::type_checker::call_instantiation::holds_an_inference_slot;
use crate::type_checker::context::{Context, SymbolInfo};
use crate::type_checker::diagnostics::{spelled, DiagnosticCollector};
use crate::type_checker::expressions::collections::{
    fill_open_arguments, fill_open_nones, literal_values,
};
use crate::type_checker::int_literals::{is_integer_width, literal_fits_width};
use crate::type_checker::open_slots::{NamedSlot, OpenSlots, ReachedSlots};
use crate::type_checker::TypeChecker;
use std::collections::{BTreeSet, HashMap, HashSet};

/// How many times one function body is checked at most: once as written, and
/// once more for each round of refinements its uses ask for. Each round names
/// at least one slot nothing named before, so a body settles in a few: one
/// round for each binding in the longest chain of them each named by the next.
/// The last pass refuses what is still left open rather than checking again.
const MAX_BODY_PASSES: usize = 8;

/// The refined types of local bindings, and the bodies being checked that may
/// still be checked again to settle them.
#[derive(Debug, Default)]
pub(crate) struct BindingRefinements {
    /// Each refined binding, keyed by the id of the initializer its type was
    /// inferred from.
    refined: HashMap<usize, RefinedBinding>,
    /// The function bodies being checked, the outermost first.
    passes: Vec<BodyPass>,
}

/// One pass over a function body.
#[derive(Debug)]
struct BodyPass {
    /// The position among the context's scopes of the function's own scope,
    /// which its parameters and its body's statements share.
    scope: usize,
    /// The bindings of the body a use in this pass named a slot of: with any,
    /// the body must be checked again before what it recorded can be read.
    named: BTreeSet<usize>,
    /// Whether a use may refine a binding of the body: the body can still be
    /// checked again.
    open: bool,
}

/// What the uses of one binding name.
#[derive(Debug)]
struct RefinedBinding {
    name: String,
    /// The type the binding had when the uses were gathered.
    inferred: Type,
    /// The uses naming a slot of `inferred`, in the order they were met, and
    /// where each stands, so one met again replaces what it named before.
    uses: Vec<NamingUse>,
    met: HashMap<usize, usize>,
    /// The expression of every use that named a slot in any pass.
    seen: HashSet<usize>,
    /// The type the binding takes: `inferred`, its slots filled.
    ty: Type,
    /// The first use that named the type a slot took.
    named_at: Option<Span>,
}

impl RefinedBinding {
    fn new(name: &str, inferred: Type) -> Self {
        Self {
            name: name.to_string(),
            ty: inferred.clone(),
            inferred,
            uses: Vec::new(),
            met: HashMap::new(),
            seen: HashSet::new(),
            named_at: None,
        }
    }

    /// Record `naming`, met while the binding was typed `inferred`.
    fn record(&mut self, inferred: Type, naming: NamingUse) {
        if self.inferred != inferred {
            self.inferred = inferred;
            self.uses.clear();
            self.met.clear();
        }
        self.seen.insert(naming.id);
        if let Some(&position) = self.met.get(&naming.id) {
            self.uses[position] = naming;
            return;
        }
        self.met.insert(naming.id, self.uses.len());
        self.uses.push(naming);
    }
}

/// How a use meets the place it reads or writes.
#[derive(Debug, Clone, Copy)]
pub(crate) enum PlaceUse<'e> {
    /// A value is stored there: the one this expression yields, or the result
    /// of an operator where there is none.
    Stored(Option<&'e Expression>),
    /// The place is read where a type is expected.
    Read,
}

/// One use naming slots of a binding.
#[derive(Debug)]
struct NamingUse {
    /// The expression the use is written as: the value stored, or the place.
    id: usize,
    span: Span,
    /// The value stored, where the use stores one an expression yields.
    value: Option<Expression>,
    is_read: bool,
    /// The type of the value stored, or the one the place is read at.
    source: Type,
    slots: ReachedSlots,
    named: Vec<NamedSlot>,
}

impl NamingUse {
    /// The types this use names for `slot` of the binding.
    fn names_for(&self, slot: usize) -> impl Iterator<Item = &Type> {
        (self.named.iter())
            .filter(move |named| self.slots.binding_slots(named.slot).contains(&slot))
            .map(|named| &named.ty)
    }

    /// The type of the place this use reads or writes, with `slot` of the
    /// binding taken as `ty` and every other slot as this use names it.
    fn place_at(&self, checker: &TypeChecker, slot: usize, ty: &Type) -> Type {
        self.slots.target.filled(checker, |position| {
            if self.slots.binding_slots(position).contains(&slot) {
                return Some(ty.clone());
            }
            self.name_for(position)
        })
    }

    /// The type of the place this use reads or writes, each slot as the use
    /// names it.
    fn place_as_named(&self, checker: &TypeChecker) -> Type {
        (self.slots.target).filled(checker, |position| self.name_for(position))
    }

    /// What this use names for `position`, a slot of the place's own type.
    fn name_for(&self, position: usize) -> Option<Type> {
        (self.named.iter())
            .find(|named| named.slot == position)
            .map(|named| named.ty.clone())
    }
}

/// What a pass over a function body may change that the next pass must find as
/// it was: the diagnostics, and the function's own scope (a parameter a pass
/// moves is marked consumed there).
struct BodyCheckSnapshot {
    errors: usize,
    warnings: usize,
    reported: HashSet<super::diagnostics::ReportKey>,
    function_scope: Option<HashMap<String, SymbolInfo>>,
    inferred_return: Option<Option<Vec<(Type, crate::error::syntax::Span)>>>,
}

impl BodyCheckSnapshot {
    fn take(diagnostics: &DiagnosticCollector, context: &Context) -> Self {
        BodyCheckSnapshot {
            errors: diagnostics.errors.len(),
            warnings: diagnostics.warnings.len(),
            reported: diagnostics.reported_errors.clone(),
            function_scope: context.scopes.last().cloned(),
            inferred_return: context.inferred_return_types.last().cloned(),
        }
    }

    fn restore(&self, diagnostics: &mut DiagnosticCollector, context: &mut Context) {
        diagnostics.errors.truncate(self.errors);
        diagnostics.warnings.truncate(self.warnings);
        diagnostics.reported_errors = self.reported.clone();
        if let (Some(scope), Some(saved)) = (context.scopes.last_mut(), &self.function_scope) {
            *scope = saved.clone();
        }
        if let (Some(inferred), Some(saved)) = (
            context.inferred_return_types.last_mut(),
            &self.inferred_return,
        ) {
            *inferred = saved.clone();
        }
    }
}

impl TypeChecker {
    /// Check a function body with `check`, again for as long as a pass refines
    /// a binding the body declares, and return what the last pass returned.
    pub(crate) fn check_body_refining_bindings<R>(
        &mut self,
        context: &mut Context,
        mut check: impl FnMut(&mut TypeChecker, &mut Context) -> R,
    ) -> R {
        let scope = context.scopes.len().saturating_sub(1);
        let snapshot = BodyCheckSnapshot::take(&self.diagnostics, context);
        let mut open = true;
        let mut passes = 1;
        loop {
            self.binding_refinements.passes.push(BodyPass {
                scope,
                named: BTreeSet::new(),
                open,
            });
            let result = check(self, context);
            let pass = self.binding_refinements.passes.pop();
            let named = pass.map(|pass| pass.named).unwrap_or_default();
            if named.is_empty() {
                return result;
            }
            let mut changed = false;
            for init in named {
                changed |= self.settle_named_slots(init, context);
            }
            snapshot.restore(&mut self.diagnostics, context);
            passes += 1;
            open = changed && passes < MAX_BODY_PASSES;
        }
    }

    /// The type a local binding written without a type takes, when a use of
    /// it named a slot its initializer `init` left open.
    pub(crate) fn refined_binding_type(&self, init: &Expression) -> Option<Type> {
        (self.binding_refinements.refined.get(&init.id)).map(|refined| refined.ty.clone())
    }

    /// The fix for the use `value` of a binding written without a type,
    /// refused where a value of type `expected` belongs, and a note at the use
    /// that named the binding's type first. `None` for a use that named
    /// nothing, and for the one the type was taken from.
    pub(crate) fn disagreeing_use_help(
        &self,
        value: &Expression,
        expected: &Type,
    ) -> Option<(String, RelatedNote)> {
        let refined = (self.binding_refinements.refined.values())
            .find(|refined| refined.seen.contains(&value.id))?;
        let named_at = refined
            .named_at
            .filter(|named_at| *named_at != value.span)?;
        let (name, expected) = (&refined.name, spelled(expected));
        let note = format!("`{name}` was written without a type, and takes it from here");
        Some((
            format!(
                "use a value of type `{expected}` here, or declare the type where `{name}` is \
                 first written"
            ),
            RelatedNote::at(note, named_at),
        ))
    }

    /// Refine the local binding `place` starts at so that it holds what
    /// `source` names for the open slots of `target`, the type `place` is
    /// read at: `source` is the type of the value `used` stores there, or the
    /// type a read of `place` is used at. Returns whether it was refined, in
    /// which case the body is checked again and the use needs no refusal.
    pub(crate) fn refine_binding_to_hold(
        &mut self,
        place: &Expression,
        target: &Type,
        source: &Type,
        used: PlaceUse<'_>,
        context: &Context,
    ) -> bool {
        let Some((pass, init, name, inferred)) = self.refinable_binding(place, context) else {
            return false;
        };
        let slots = OpenSlots::of(&inferred, context);
        let reached = ReachedSlots::new(self, &slots, place, target, context);
        let named: Vec<NamedSlot> = (reached.target.named_by(source, context).into_iter())
            .filter(|named| {
                // A call still being settled names nothing yet.
                !reached.binding_slots(named.slot).is_empty() && !holds_an_inference_slot(&named.ty)
            })
            .collect();
        if named.is_empty() {
            return false;
        }
        let value = match used {
            PlaceUse::Stored(value) => value.cloned(),
            PlaceUse::Read => None,
        };
        let written = value.as_ref().unwrap_or(place);
        let naming = NamingUse {
            id: written.id,
            span: written.span,
            is_read: matches!(used, PlaceUse::Read),
            source: source.clone(),
            slots: reached,
            named,
            value,
        };
        // A use the place would refuse even at what it names disagrees with
        // the part of the type the binding was written with.
        if !self.use_is_held_in(&naming, &naming.place_as_named(self), context) {
            return false;
        }
        let refinements = &mut self.binding_refinements;
        if let Some(pass) = refinements.passes.get_mut(pass) {
            pass.named.insert(init);
        }
        (refinements.refined.entry(init))
            .or_insert_with(|| RefinedBinding::new(name, inferred.clone()))
            .record(inferred, naming);
        true
    }

    /// The pass over the body declaring the local binding `place` starts at,
    /// when that body may still be checked again, with the binding's
    /// initializer, name and type; `None` for any other binding, and for one
    /// whose type is written.
    fn refinable_binding<'e>(
        &self,
        place: &'e Expression,
        context: &Context,
    ) -> Option<(usize, usize, &'e str, Type)> {
        let name = path_root_name(place)?;
        let scope = (context.scopes.iter()).rposition(|scope| scope.contains_key(name))?;
        let info = context.scopes.get(scope)?.get(name)?;
        let init = info.inferred_from?;
        let passes = &self.binding_refinements.passes;
        let declaring = passes.iter().rposition(|pass| pass.scope <= scope)?;
        (passes.get(declaring)?.open).then(|| (declaring, init, name, info.ty.clone()))
    }

    /// Type the binding initialized by `init` at what its uses name for its
    /// slots. Returns whether its type changed.
    fn settle_named_slots(&mut self, init: usize, context: &Context) -> bool {
        let Some(refined) = self.binding_refinements.refined.get(&init) else {
            return false;
        };
        let slots = OpenSlots::of(&refined.inferred, context);
        let mut named_at = None;
        let taken: Vec<Option<Type>> = (0..slots.len())
            .map(|slot| {
                let (ty, span) = self.slot_type(slot, &refined.uses, context)?;
                named_at.get_or_insert(span);
                Some(ty)
            })
            .collect();
        let ty = slots.filled(self, |slot| taken.get(slot).cloned().flatten());
        let Some(refined) = self.binding_refinements.refined.get_mut(&init) else {
            return false;
        };
        let is_changed = refined.ty != ty;
        refined.ty = ty;
        refined.named_at = refined.named_at.or(named_at);
        is_changed
    }

    /// The type `slot` of a binding takes from `uses`, and the use that named
    /// it: of the types they name, one every use can be held at, one a value
    /// with a type of its own names before the width a number written in the
    /// source is read at, and a store's before a read's. Where none holds them
    /// all, the first named. `None` when no use names the slot.
    fn slot_type(
        &self,
        slot: usize,
        uses: &[NamingUse],
        context: &Context,
    ) -> Option<(Type, Span)> {
        let naming: Vec<&NamingUse> = (uses.iter())
            .filter(|naming| naming.names_for(slot).next().is_some())
            .collect();
        let candidates = slot_candidates(slot, &naming);
        let preference = |naming: &NamingUse| {
            let is_written = (naming.value.as_ref())
                .is_some_and(|value| self.is_built_from_written_numbers(value, context));
            (naming.is_read, is_written)
        };
        let mut ranked: Vec<usize> = (0..candidates.len()).collect();
        if candidates.len() > 1 {
            ranked.sort_by_key(|position| preference(candidates[*position].1));
        }
        let held = ranked.into_iter().find(|position| {
            let ty = &candidates[*position].0;
            (naming.iter()).all(|naming| {
                self.use_is_held_in(naming, &naming.place_at(self, slot, ty), context)
            })
        });
        let (ty, naming) = candidates.into_iter().nth(held.unwrap_or(0))?;
        Some((ty, naming.span))
    }

    /// Whether the use `naming` can be held where its place is typed `place`:
    /// a value is stored there as it is anywhere that type is declared, and a
    /// place is read where the type it is read at holds it.
    fn use_is_held_in(&self, naming: &NamingUse, place: &Type, context: &Context) -> bool {
        if naming.is_read {
            return self.are_compatible(&naming.source, place, context);
        }
        let value = naming.value.as_ref();
        if self.holds_part_at(value, &naming.source, place, context) {
            return true;
        }
        value.is_some_and(|value| {
            self.part_fits_declared(value, &naming.source, place, context)
                && self.written_numbers_fit(value, place)
        })
    }

    /// Whether `value` takes its width from where it is stored: a number
    /// written in the source, or a value built from one in place.
    fn is_built_from_written_numbers(&self, value: &Expression, context: &Context) -> bool {
        let own = self.get_type(value.id);
        if own.is_some_and(|own| self.is_written_number_at(value, &own.kind, context)) {
            return true;
        }
        if let ExpressionKind::Call(callee, arguments) = &value.node {
            return self.constructs_a_variant(callee, context)
                && (arguments.iter())
                    .any(|argument| self.is_built_from_written_numbers(argument, context));
        }
        literal_parts(value)
            .iter()
            .any(|part| self.is_built_from_written_numbers(part, context))
    }

    /// Whether each whole number written in `value` is one the type `ty` the
    /// value would be built at holds: `Some(300)` is no `i8?`.
    fn written_numbers_fit(&self, value: &Expression, ty: &Type) -> bool {
        if let TypeKind::Option(payload) = &ty.kind {
            let wrapped = if let ExpressionKind::Call(_, arguments) = &value.node {
                arguments.first()
            } else {
                None
            };
            return self.written_numbers_fit(wrapped.unwrap_or(value), payload);
        }
        if let ExpressionKind::Literal(Literal::Integer(number)) = &value.node {
            return !is_integer_width(&ty.kind) || literal_fits_width(number, &ty.kind);
        }
        true
    }
}

/// The distinct types `naming` name for `slot`, each with the first use that
/// names it. What one leaves open inside itself another may name.
fn slot_candidates<'u>(slot: usize, naming: &[&'u NamingUse]) -> Vec<(Type, &'u NamingUse)> {
    let mut candidates: Vec<(Type, &NamingUse)> = Vec::new();
    for naming in naming {
        for ty in naming.names_for(slot) {
            if !candidates.iter().any(|(known, _)| known.kind == ty.kind) {
                candidates.push((ty.clone(), naming));
            }
        }
    }
    let named: Vec<Type> = candidates.iter().map(|(ty, _)| ty.clone()).collect();
    for (ty, _) in &mut candidates {
        for other in &named {
            *ty = fill_open_nones(&fill_open_arguments(ty, other), other);
        }
    }
    candidates
}

/// The values the tuple or collection literal `value` is made of.
fn literal_parts(value: &Expression) -> Vec<&Expression> {
    if let ExpressionKind::Tuple(parts) = &value.node {
        return parts.iter().collect();
    }
    literal_values(value)
        .map(|(_, values)| values.into_iter().map(|(value, _)| value).collect())
        .unwrap_or_default()
}
