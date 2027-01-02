// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The place each `for` loop's bindings name.
//!
//! A loop by position over a list or an array held in a place binds its
//! element binding to the element slot the loop is at: in `for e in es`,
//! `e` is `es[i]`. A loop over a map held in a place binds its value binding
//! to the entry under the key it is at: in `for k, v in m`, `v` is `m[k]`.
//! A key, a set element, a slot of a tuple, the position a loop counts, and
//! whatever a loop over a value that is no place hands out — a call's
//! result, an `Indexed` class's `element_at`, an iterator's `next` — are
//! values of their own, which no write reaches back from.
//!
//! The place a loop walks is read off its iterable as `writable_place` reads
//! a written path, without reporting anything: the binding it starts at, of
//! whatever kind, and the field and element steps taken from it. When that
//! binding is itself a loop's binding, the place nests in the outer loop's:
//! in `for row in grid: for cell in row`, `cell` is `grid[i][j]`
//! ([`LoopPlaces::resolve`]). Each loop's place is recorded against the
//! `for` statement, decided once as the statement is checked.
//!
//! A name a destructured loop variable binds is the part of the element it
//! takes apart: in `for (a, b) in pairs`, `a` is `pairs[i].0`. Each part is
//! recorded against the expression it reads its element through, with the
//! variable, or the part, it takes apart ([`LoopPlaces::record_part`]).
//! A payload slot a `match` binds over a place inside a loop's element
//! (`cur` in `match e.next: Some(var cur)`) is a part too, recorded against
//! the matched expression with the steps to the payload
//! ([`LoopPlaces::record_slot`]), so a write through it writes the element.

use std::collections::HashMap;
use std::rc::Rc;

use crate::ast::destructure::destructured_part;
use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::place_path::path_links;
use crate::ast::statement::{BindingResidency, VariableDeclaration, RECEIVER_PARAM_NAME};
use crate::ast::types::{BuiltinCollectionKind, Type};
use crate::diagnostics::{DiagnosticCode, RepairRequest};
use crate::error::syntax::Span;
use crate::type_checker::context::{Context, ForVariable, LoopVariable, SymbolInfo};
use crate::type_checker::diagnostics::spelled;
use crate::type_checker::held_sources::{HeldSources, SourceOverride};
use crate::type_checker::iteration_plan::{IterationPlan, PositionalAccess};
use crate::type_checker::use_after_move::walked_value;
use crate::type_checker::writable_places::{
    binding_writability, let_to_var_repair, ImmutableBinding, PlaceStep, Refusal, WritableBinding,
};
use crate::type_checker::TypeChecker;

/// The place every `for` statement of a program walks, by statement id.
#[derive(Debug, Default)]
pub struct LoopPlaces {
    places: HashMap<usize, LoopPlace>,
    /// The part of a loop variable each name a destructured variable binds
    /// is, by the id of the expression it reads its element through, and
    /// each payload slot, by the id of the matched expression.
    parts: HashMap<usize, LoopPart>,
    /// The place each payload slot over a place reached from a `var`, an
    /// `out` parameter or the receiver names, from that binding to the
    /// payload, by the id of the matched expression.
    slots: HashMap<usize, IteratedPlace>,
    /// The matched expression each mention of such a slot names the
    /// payload of, by the id of the mentioning expression.
    slot_mentions: HashMap<usize, usize>,
    /// The source each loop was checked in, by the id of its iterable.
    sources: HashMap<usize, Option<Rc<SourceOverride>>>,
    /// The sources recorded, shared by the loops of one module.
    held: HeldSources,
    /// What holds each place a payload slot is bound over, by the id of the
    /// matched expression, and each place a loop walks, by the id of the
    /// identifier it starts at.
    holdings: HashMap<usize, SlotHolding>,
}

/// What a place a payload slot is bound over lies in, judged from its whole
/// path: through the slot or the loop element its root names, back to the
/// binding that path starts at.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SlotHolding {
    /// The field of a class instance another binding may hold that the
    /// place lies in.
    pub(crate) shared_field: Option<Rc<str>>,
}

/// A part of a loop variable: the variable or the part it lies in, and the
/// steps from that place to it — one tuple position for a name a
/// destructured variable binds, the path to an optional's payload for a
/// payload slot.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LoopPart {
    of: ForVariable,
    steps: Vec<PlaceStep>,
}

/// What the bindings of one `for` loop name.
#[derive(Debug, Clone, PartialEq)]
pub enum LoopPlace {
    /// A loop by position over the list or array this place names: the
    /// element binding is the element slot the loop is at.
    Addressable(IteratedPlace),
    /// A loop over the map this place names: the value binding is the entry
    /// under the key the loop is at.
    MapValue(IteratedPlace),
    /// No binding of the loop is a place, for this reason.
    NotAddressable(NotAddressable),
}

/// The place a loop walks: the binding it starts at and the steps taken
/// from it, the step nearest the root first.
#[derive(Debug, Clone, PartialEq)]
pub struct IteratedPlace {
    pub root: IteratedRoot,
    pub steps: Vec<PlaceStep>,
}

/// The binding a place a loop walks starts at.
#[derive(Debug, Clone, PartialEq)]
pub struct IteratedRoot {
    /// The binding's name, `self` for a method's receiver.
    pub name: String,
    pub kind: RootKind,
    /// The id of the identifier expression naming the binding.
    pub expression: usize,
}

/// What kind of binding a place a loop walks starts at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootKind {
    /// A `var` the scope owns.
    Var,
    /// An `out` parameter.
    OutParameter,
    /// A method's own receiver.
    Receiver,
    /// A binding declared with `let`, or bound by a pattern.
    Let,
    /// A parameter the caller lends.
    LentParameter,
    /// A constant.
    Constant,
    /// A binding an enclosing loop declares, whose own place this one
    /// nests in.
    LoopVariable(ForVariable),
}

/// Why a loop's binding names no place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotAddressable {
    /// The loop walks values computed as it goes, held in no binding and
    /// no path of fields and elements from one: a literal, a call's
    /// result, an entry of a map.
    Expression,
    /// The loop walks values its iterable computes as it goes, the numbers
    /// of a range or the characters of a string, which no binding holds as
    /// places, so binding the iterable to a `var` names none either.
    Computed,
    /// The loop walks an `Indexed` class, which hands out each element
    /// through `element_at`.
    IndexedClass,
    /// The loop walks the iterator its value hands out.
    Iterator,
    /// The loop walks a set, whose elements are never written in place.
    SetElement,
    /// The binding is a map loop's key, which is never written in place.
    MapKey,
    /// The loop walks a tuple, whose slots are fixed when it is built.
    TupleSlot,
    /// The binding is the position a loop by position counts.
    Position,
    /// The loop runs in device code, or walks a binding held in device
    /// memory from the host.
    Device,
}

/// The loop variable a place a loop binding would name stops at, and why it
/// names none: the binding itself, or that of an enclosing loop whose place
/// it would nest in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unplaced {
    pub variable: ForVariable,
    pub reason: NotAddressable,
}

/// The place a loop binding names, followed through every enclosing loop
/// over a loop binding to the binding the outermost loop walks.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedPlace {
    /// The binding the place starts at; never a loop's binding.
    pub root: IteratedRoot,
    /// Every step from the root, an element or entry step for each loop.
    pub steps: Vec<PlaceStep>,
    /// The loop variables the place goes through, outermost first.
    pub loops: Vec<ForVariable>,
}

impl ResolvedPlace {
    /// The map whose entry the place is or lies in, as a program spells it:
    /// the place up to its first entry step, and whether the place is that
    /// entry itself. `None` for a place that reaches no map's entry.
    pub fn entry_map(&self) -> Option<LoopEntry> {
        let at = (self.steps.iter()).position(|step| *step == PlaceStep::Entry)?;
        Some(LoopEntry {
            map: spelled_place(&self.root.name, &self.steps[..at]),
            is_whole_entry: at + 1 == self.steps.len(),
        })
    }
}

/// The map entry a loop binding's place reaches.
#[derive(Debug, Clone, PartialEq)]
pub struct LoopEntry {
    /// The map, spelled from its root, an index or a key written `[…]`.
    pub map: String,
    /// Whether the binding is the entry itself rather than a place in it.
    pub is_whole_entry: bool,
}

/// The place `root` and its `steps` spell, an index or a key written `[…]`.
fn spelled_place(root: &str, steps: &[PlaceStep]) -> String {
    let steps: String = (steps.iter())
        .map(|step| match step {
            PlaceStep::Field(field) => format!(".{field}"),
            PlaceStep::Element(_) | PlaceStep::Entry => "[…]".to_string(),
        })
        .collect();
    format!("{root}{steps}")
}

impl LoopPlaces {
    /// Records the place the `for` statement `statement` walks.
    pub(crate) fn record(&mut self, statement: usize, place: LoopPlace) {
        self.places.insert(statement, place);
    }

    /// Records the name bound by reading its element through the expression
    /// `part`, the `index`th part of the tuple the loop variable or part `of`
    /// names, as a part of that variable; answers the loop variable it is.
    pub(crate) fn record_part(
        &mut self,
        part: usize,
        of: ForVariable,
        index: usize,
    ) -> ForVariable {
        let steps = vec![PlaceStep::Field(index.to_string().into())];
        self.record_steps(part, of, steps)
    }

    /// Records the payload slot a `match` on the expression `subject` binds
    /// as a part of the loop variable or part `of`, `steps` from the place
    /// `of` names to the payload; answers the loop variable it is.
    pub(crate) fn record_slot(
        &mut self,
        subject: usize,
        of: ForVariable,
        steps: Vec<PlaceStep>,
    ) -> ForVariable {
        self.record_steps(subject, of, steps)
    }

    /// Records `place`, from a `var`, an `out` parameter or the receiver to
    /// the payload, as the place each slot a `match` on the expression
    /// `subject` binds names.
    pub(crate) fn record_slot_place(&mut self, subject: usize, place: IteratedPlace) {
        self.slots.insert(subject, place);
    }

    /// Records the expression `mention` as a mention of a slot naming the
    /// payload of the expression `subject`.
    pub(crate) fn record_slot_mention(&mut self, mention: usize, subject: usize) {
        self.slot_mentions.insert(mention, subject);
    }

    /// Records what holds the place the expression, or the walked place's
    /// root identifier, with id `id` names.
    pub(crate) fn record_holding(&mut self, id: usize, holding: SlotHolding) {
        self.holdings.insert(id, holding);
    }

    /// What holds the place recorded against `id` ([`Self::record_holding`]).
    pub(crate) fn holding(&self, id: usize) -> Option<&SlotHolding> {
        self.holdings.get(&id)
    }

    /// The id of the identifier the place the `for` statement `statement`
    /// walks starts at; `None` when its bindings name no place.
    pub(crate) fn walked_root(&self, statement: usize) -> Option<usize> {
        match self.place(statement)? {
            LoopPlace::Addressable(place) | LoopPlace::MapValue(place) => {
                Some(place.root.expression)
            }
            LoopPlace::NotAddressable(_) => None,
        }
    }

    /// The place the slot bound over the expression `subject` names
    /// ([`Self::record_slot_place`]).
    pub(crate) fn slot_place(&self, subject: usize) -> Option<&IteratedPlace> {
        self.slots.get(&subject)
    }

    /// The place the slot the expression `mention` mentions names, when it
    /// is a slot over a place reached from a `var`, an `out` parameter or
    /// the receiver.
    pub(crate) fn mentioned_slot_place(&self, mention: usize) -> Option<&IteratedPlace> {
        self.slot_place(*self.slot_mentions.get(&mention)?)
    }

    /// Records the part keyed by the expression `part`, `steps` from the
    /// place `of` names.
    fn record_steps(&mut self, part: usize, of: ForVariable, steps: Vec<PlaceStep>) -> ForVariable {
        self.parts.insert(part, LoopPart { of, steps });
        ForVariable {
            part: Some(part),
            ..of
        }
    }

    /// Whether the name bound by reading its element through the expression
    /// `expression` is a part of a loop variable ([`Self::record_part`]).
    pub fn is_part(&self, expression: usize) -> bool {
        self.parts.contains_key(&expression)
    }

    /// The place the `for` statement `statement` walks.
    pub fn place(&self, statement: usize) -> Option<&LoopPlace> {
        self.places.get(&statement)
    }

    /// The variable of the `for` statement `statement` that names its
    /// element: the element of a list or an array, the value under a map's
    /// key; `None` when no binding of the loop is a place.
    pub fn element_variable(&self, statement: usize) -> Option<ForVariable> {
        let position = match self.place(statement)? {
            LoopPlace::Addressable(_) => 0,
            LoopPlace::MapValue(_) => 1,
            LoopPlace::NotAddressable(_) => return None,
        };
        Some(ForVariable {
            statement,
            position,
            part: None,
        })
    }

    /// The place the loop variable `variable` is, or the variable a part
    /// takes apart, with the step from the walked place to it, or why it is
    /// none.
    pub fn binding(
        &self,
        variable: ForVariable,
    ) -> Result<(&IteratedPlace, PlaceStep), NotAddressable> {
        let Some(place) = self.place(variable.statement) else {
            return Err(NotAddressable::Expression);
        };
        let is_element = self.element_variable(variable.statement) == Some(whole(variable));
        match place {
            LoopPlace::Addressable(walked) if is_element => Ok((walked, PlaceStep::Element(None))),
            LoopPlace::Addressable(_) => Err(NotAddressable::Position),
            LoopPlace::MapValue(walked) if is_element => Ok((walked, PlaceStep::Entry)),
            LoopPlace::MapValue(_) => Err(NotAddressable::MapKey),
            LoopPlace::NotAddressable(reason) => Err(*reason),
        }
    }

    /// The kind of binding the place the loop variable `variable` names
    /// starts at, followed through every enclosing loop, or the loop
    /// variable, it or an enclosing one, that names no place.
    pub fn root_kind(&self, variable: ForVariable) -> Result<RootKind, Unplaced> {
        let (walked, _) =
            (self.binding(variable)).map_err(|reason| Unplaced { variable, reason })?;
        match walked.root.kind {
            RootKind::LoopVariable(outer) => self.root_kind(outer),
            kind @ (RootKind::Var
            | RootKind::OutParameter
            | RootKind::Receiver
            | RootKind::Let
            | RootKind::LentParameter
            | RootKind::Constant) => Ok(kind),
        }
    }

    /// The place the loop variable `variable` is, nested in the place of
    /// each enclosing loop whose binding the walked place starts at, or the
    /// loop variable, it or an enclosing one, that names no place.
    ///
    /// A part's place is that of the variable it lies in, followed by the
    /// part's own steps — one into the tuple for each part taken, the path to
    /// the payload for a payload slot — and goes through the same loops.
    pub fn resolve(&self, variable: ForVariable) -> Result<ResolvedPlace, Unplaced> {
        if let Some(part) = variable.part {
            let reason = NotAddressable::Expression;
            let LoopPart { of, steps } =
                (self.parts.get(&part)).ok_or(Unplaced { variable, reason })?;
            let mut resolved = self.resolve(*of)?;
            resolved.steps.extend_from_slice(steps);
            return Ok(resolved);
        }
        let (walked, step) =
            (self.binding(variable)).map_err(|reason| Unplaced { variable, reason })?;
        let mut resolved = match walked.root.kind {
            RootKind::LoopVariable(outer) => {
                let mut resolved = self.resolve(outer)?;
                resolved.steps.extend_from_slice(&walked.steps);
                resolved
            }
            RootKind::Var
            | RootKind::OutParameter
            | RootKind::Receiver
            | RootKind::Let
            | RootKind::LentParameter
            | RootKind::Constant => ResolvedPlace {
                root: walked.root.clone(),
                steps: walked.steps.clone(),
                loops: Vec::new(),
            },
        };
        resolved.steps.push(step);
        resolved.loops.push(variable);
        Ok(resolved)
    }

    /// Whether an assignment through the loop variable `variable` lands in
    /// the place it names: the place starts at a binding a write may go
    /// through — a `var`, an `out` parameter, a method's receiver — and it
    /// is the element of a list or an array or the value under a map's key,
    /// reached through fields, elements and entries.
    pub fn is_assignable(&self, variable: ForVariable) -> bool {
        matches!(
            self.root_kind(variable),
            Ok(RootKind::Var | RootKind::OutParameter | RootKind::Receiver)
        )
    }

    /// Whether the loop variable `variable` is the element slot of a list
    /// or an array its loop walks, or the entry under the key of a map it
    /// walks, reached from a binding a write lands in: no constant, which is
    /// built anew wherever it is read.
    pub fn names_a_slot(&self, variable: ForVariable) -> bool {
        let is_element = self.element_variable(variable.statement) == Some(whole(variable))
            && matches!(
                self.place(variable.statement),
                Some(LoopPlace::Addressable(_) | LoopPlace::MapValue(_))
            );
        is_element && (self.root_kind(variable)).is_ok_and(|kind| kind != RootKind::Constant)
    }

    /// Whether a write through the loop variable `variable` lands in a copy
    /// nobody reads: its loop, or one it nests in, walks a value that is no
    /// place. Such a write is refused as lost once every body is checked.
    pub(crate) fn loses_writes(&self, variable: ForVariable) -> bool {
        let Err(unplaced) = self.root_kind(variable) else {
            return false;
        };
        match unplaced.reason {
            NotAddressable::Expression
            | NotAddressable::IndexedClass
            | NotAddressable::Iterator
            | NotAddressable::TupleSlot => true,
            NotAddressable::SetElement
            | NotAddressable::MapKey
            | NotAddressable::Computed
            | NotAddressable::Position
            | NotAddressable::Device => false,
        }
    }

    /// The source the loop over the iterable `iterable` was checked in.
    pub(crate) fn source(&self, iterable: usize) -> Option<Rc<SourceOverride>> {
        self.sources.get(&iterable).cloned().flatten()
    }
}

impl TypeChecker {
    /// The place the bindings of a `for` loop over `iterable`, of type
    /// `iterable_type` and walked by `plan`, name, decided without reporting
    /// anything; the source the loop is checked in is noted against
    /// `iterable`, for a refusal made once every body is checked, and what
    /// holds the walked place against the identifier it starts at
    /// ([`LoopPlaces::record_holding`]).
    pub(crate) fn loop_place(
        &mut self,
        iterable: &Expression,
        iterable_type: &Type,
        plan: Option<&IterationPlan>,
        context: &Context,
    ) -> LoopPlace {
        let walked = walked_value(iterable);
        let holding = self.place_holding(walked, context);
        let places = &mut self.loops.places;
        places.record_holding(path_links(walked).0.id, holding);
        let source = places
            .held
            .share(self.modules.current_source_override.as_ref());
        places.sources.insert(iterable.id, source);
        self.classified_loop(iterable, iterable_type, plan, context)
    }

    /// The place the bindings of a `for` loop over `iterable` name, as
    /// [`Self::loop_place`] decides it.
    fn classified_loop(
        &self,
        iterable: &Expression,
        iterable_type: &Type,
        plan: Option<&IterationPlan>,
        context: &Context,
    ) -> LoopPlace {
        if context.is_device_code() {
            return LoopPlace::NotAddressable(NotAddressable::Device);
        }
        let place = |kind: fn(IteratedPlace) -> LoopPlace| {
            (self.iterated_place(iterable, context)).map_or_else(LoopPlace::NotAddressable, kind)
        };
        if iterable_type.kind.is_tuple() {
            return LoopPlace::NotAddressable(NotAddressable::TupleSlot);
        }
        match (iterable_type.kind.as_builtin_collection(), plan) {
            (Some(BuiltinCollectionKind::List | BuiltinCollectionKind::Array), _) => {
                place(LoopPlace::Addressable)
            }
            (Some(BuiltinCollectionKind::Map), _) => place(LoopPlace::MapValue),
            (Some(BuiltinCollectionKind::Set), _) => {
                LoopPlace::NotAddressable(NotAddressable::SetElement)
            }
            (None, Some(IterationPlan::Indexed(PositionalAccess::Methods { .. }))) => {
                LoopPlace::NotAddressable(NotAddressable::IndexedClass)
            }
            (None, Some(IterationPlan::Protocol(_))) => {
                LoopPlace::NotAddressable(NotAddressable::Iterator)
            }
            (None, Some(IterationPlan::Indexed(PositionalAccess::Language)) | None) => {
                LoopPlace::NotAddressable(NotAddressable::Computed)
            }
        }
    }

    /// The place `iterable` names, whatever binding it starts at, or why it
    /// names none.
    fn iterated_place(
        &self,
        iterable: &Expression,
        context: &Context,
    ) -> Result<IteratedPlace, NotAddressable> {
        let (root, links) = path_links(walked_value(iterable));
        let root = iterated_root(root, context)?;
        let steps = (links.iter())
            .map(|link| self.place_step(link, context).or_else(refused_step))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(IteratedPlace { root, steps })
    }

    /// The place `subject`, matched by a pattern binding a payload slot,
    /// names, from the binding it starts at, or `None` when it names none: a
    /// path from another such slot starts where that slot's place starts
    /// ([`LoopPlaces::slot_place`]).
    pub(crate) fn matched_place(
        &self,
        subject: &Expression,
        context: &Context,
    ) -> Option<IteratedPlace> {
        let IteratedPlace { root, steps } = self.iterated_place(subject, context).ok()?;
        let outer = (context.resolve_info(&root.name)).and_then(SymbolInfo::slot_subject);
        let Some(outer) = outer else {
            return Some(IteratedPlace { root, steps });
        };
        let mut place = self.loops.places.slot_place(outer)?.clone();
        place.steps.extend(steps);
        Some(place)
    }
}

/// How a write through a loop binding is refused because of the place the
/// binding names.
pub(crate) struct LoopWriteRefusal {
    pub(crate) message: String,
    pub(crate) help: String,
    pub(crate) repair: Option<RepairRequest>,
}

impl TypeChecker {
    /// Whether the name `binding` is a `for` loop's binding an assignment
    /// through which lands in the element it names
    /// ([`LoopPlaces::is_assignable`]).
    pub(crate) fn assigns_loop_element(&self, binding: &str, context: &Context) -> bool {
        for_variable(binding, context)
            .is_some_and(|variable| self.loops.places.is_assignable(variable))
    }

    /// The loop variable the immutable binding `declaration` is, when it is
    /// a part of a `for` loop's destructured variable, or of a part of one,
    /// that is itself immutable: `a` in `for (a, b) in pairs`, recorded as
    /// the part of the element it takes apart. `None` for any other binding,
    /// `let (q, r) = t`'s parts included, which are copies.
    pub(crate) fn destructured_loop_part(
        &mut self,
        declaration: &VariableDeclaration,
        context: &Context,
    ) -> Option<LoopVariable> {
        let (whole, index) = destructured_part(declaration)?;
        let info = context.resolve_info(whole)?;
        let (Some(LoopVariable::For(of)), false) = (info.loop_variable, info.mutable) else {
            return None;
        };
        let part = declaration.initializer.as_deref()?.id;
        let variable = self.loops.places.record_part(part, of, index);
        Some(LoopVariable::For(variable))
    }

    /// The map entry the place of the loop binding `binding` is or lies in,
    /// when it reaches one ([`ResolvedPlace::entry_map`]).
    pub(crate) fn loop_binding_entry(&self, binding: &str, context: &Context) -> Option<LoopEntry> {
        let variable = for_variable(binding, context)?;
        self.loops.places.resolve(variable).ok()?.entry_map()
    }

    /// Refuses `written`, an assignment or `out` argument through the loop
    /// binding `binding`, at `span`, when the place the binding names says
    /// why no write lands there: it is a map's key or a set's element, which
    /// is found by its hash, or the element of a place whose root is a `let`
    /// or a parameter the caller lends, named with that root's repair. A
    /// write through a binding whose loop walks a value that is no place is
    /// refused as lost once every body is checked. True when refused, here
    /// or there; false leaves the write to the refusal of an immutable
    /// binding.
    pub(crate) fn refuse_write_through_loop_binding(
        &mut self,
        binding: &str,
        written: &str,
        span: Span,
        context: &Context,
    ) -> bool {
        let Some(variable) = for_variable(binding, context) else {
            return false;
        };
        if self.loops.places.loses_writes(variable) {
            return true;
        }
        let Some(refusal) = self.loop_write_refusal(variable, (binding, written), context) else {
            return false;
        };
        self.report_error_with_help_and_optional_repair(
            DiagnosticCode::TypImmutabilityViolation,
            refusal.message,
            span,
            refusal.help,
            refusal.repair,
        );
        true
    }

    /// Why a write of `written` through `binding`, the loop variable
    /// `variable`, lands nowhere, when the place the binding names says so.
    fn loop_write_refusal(
        &self,
        variable: ForVariable,
        (binding, written): (&str, &str),
        context: &Context,
    ) -> Option<LoopWriteRefusal> {
        let step = match self.loops.places.binding(variable) {
            Ok((_, step)) => step,
            Err(reason) => return hashed_write_refusal(reason, binding, written),
        };
        let place = self.loops.places.resolve(variable).ok()?;
        let root = place.root.name.as_str();
        let what = match (step, variable.part) {
            (PlaceStep::Entry, None) => "an entry",
            (PlaceStep::Element(_) | PlaceStep::Field(_), None) => "an element",
            (PlaceStep::Entry, Some(_)) => "a part of an entry",
            (PlaceStep::Element(_) | PlaceStep::Field(_), Some(_)) => "a part of an element",
        };
        let head = || {
            format!("Cannot write '{written}': the loop binding '{binding}' is {what} of '{root}'")
        };
        match place.root.kind {
            RootKind::Let => Some(LoopWriteRefusal {
                message: format!("{}, which is declared with 'let'", head()),
                help: format!("declare '{root}' with 'var' ('var {root} = …') so the loop writes its elements"),
                repair: let_to_var_repair(root, context),
            }),
            RootKind::LentParameter => {
                let declared = (context.resolve_info(root))
                    .map(|info| format!(" {}", spelled(&info.ty)))
                    .unwrap_or_default();
                Some(LoopWriteRefusal {
                    message: format!("{}, a parameter its caller lends", head()),
                    help: format!("declare the parameter 'out' ('{root} out{declared}') so the loop writes its caller's value"),
                    repair: self.declare_out_repair(root, context),
                })
            }
            RootKind::Var
            | RootKind::OutParameter
            | RootKind::Receiver
            | RootKind::Constant
            | RootKind::LoopVariable(_) => None,
        }
    }
}

/// The refusal of `written`, a write through the loop binding `binding`,
/// when the binding is a map's key or a set's element, which the map or the
/// set finds by its hash and so never holds in a place a write could reach.
pub(crate) fn hashed_write_refusal(
    reason: NotAddressable,
    binding: &str,
    written: &str,
) -> Option<LoopWriteRefusal> {
    let head = format!("Cannot write '{written}': the loop binding '{binding}' is");
    match reason {
        NotAddressable::MapKey => Some(LoopWriteRefusal {
            message: format!("{head} a key of the map the loop walks, and a map finds each entry by the hash of its key, so a key is never written in place"),
            help: "collect the new keys in a list, then remove each old entry and insert it under its new key after the loop".to_string(),
            repair: None,
        }),
        NotAddressable::SetElement => Some(LoopWriteRefusal {
            message: format!("{head} an element of the set the loop walks, and a set finds each element by its hash, so an element is never written in place"),
            help: "collect the new elements in a list, then remove the old ones and add the new ones after the loop".to_string(),
            repair: None,
        }),
        NotAddressable::Expression
        | NotAddressable::Computed
        | NotAddressable::IndexedClass
        | NotAddressable::Iterator
        | NotAddressable::TupleSlot
        | NotAddressable::Position
        | NotAddressable::Device => None,
    }
}

/// The loop variable `variable` is a part of, or `variable` itself when it
/// is no part.
fn whole(variable: ForVariable) -> ForVariable {
    ForVariable {
        part: None,
        ..variable
    }
}

/// The loop variable the name `binding` resolves to, when it is a `for`
/// loop's.
fn for_variable(binding: &str, context: &Context) -> Option<ForVariable> {
    match context.resolve_info(binding)?.loop_variable? {
        LoopVariable::For(variable) => Some(variable),
        LoopVariable::Pass => None,
    }
}

/// The step a write refused at `refusal` still takes as part of a place a
/// loop walks: a field its class declares with `let` is a field of the place
/// all the same, while an entry, a tuple slot and what is no place end it.
fn refused_step(refusal: Refusal<'_>) -> Result<PlaceStep, NotAddressable> {
    match refusal {
        Refusal::ImmutableField(field) => Ok(PlaceStep::Field(field.into())),
        Refusal::TupleSlot(_) => Err(NotAddressable::TupleSlot),
        Refusal::DeviceResident(_) => Err(NotAddressable::Device),
        Refusal::NotAPlace
        | Refusal::Entry(_)
        | Refusal::ImmutableRoot(..)
        | Refusal::LeadingRead(_) => Err(NotAddressable::Expression),
    }
}

/// The binding the place starting at `root` starts at, of whatever kind.
fn iterated_root(root: &Expression, context: &Context) -> Result<IteratedRoot, NotAddressable> {
    let ExpressionKind::Identifier(name, _) = &root.node else {
        return Err(NotAddressable::Expression);
    };
    let kind = if name == RECEIVER_PARAM_NAME {
        RootKind::Receiver
    } else {
        let info = context
            .resolve_info(name)
            .ok_or(NotAddressable::Expression)?;
        if matches!(info.residency, BindingResidency::Gpu) {
            return Err(NotAddressable::Device);
        }
        root_kind(info)
    };
    Ok(IteratedRoot {
        name: name.clone(),
        kind,
        expression: root.id,
    })
}

/// What kind of binding `info` describes, as the root of a place a loop
/// walks: an enclosing `for` loop's immutable binding, or a payload slot
/// over a place inside its element; a payload slot over a place reached from
/// the receiver; else the kind [`binding_writability`] gives it.
fn root_kind(info: &SymbolInfo) -> RootKind {
    if let Some(variable) = info.loop_place_variable() {
        return RootKind::LoopVariable(variable);
    }
    if info.is_receiver_slot() {
        return RootKind::Receiver;
    }
    match binding_writability(info) {
        Ok(WritableBinding::Var) => RootKind::Var,
        Ok(WritableBinding::OutParameter) => RootKind::OutParameter,
        Err(ImmutableBinding::Constant) => RootKind::Constant,
        Err(ImmutableBinding::LentParameter) => RootKind::LentParameter,
        Err(ImmutableBinding::Let | ImmutableBinding::LoopBinding) => RootKind::Let,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    //! The place each loop of a small program walks, decided by the type
    //! checker against the standard library.

    use super::*;
    use crate::ast::statement::{Statement, StatementKind};
    use crate::pipeline::{Pipeline, PipelineResult};

    pub(crate) fn checked(source: &str) -> PipelineResult {
        match Pipeline::new().frontend(source) {
            Ok(result) => result,
            Err(error) => panic!("the fixture should type-check: {error:?}"),
        }
    }

    /// The id of every `for` statement `statements` declare, at any depth
    /// of functions, methods, blocks and loops, in source order.
    pub(crate) fn for_statements(statements: &[Statement], found: &mut Vec<usize>) {
        for statement in statements {
            let nested: &[Statement] = match &statement.node {
                StatementKind::For(_, _, body) => {
                    found.push(statement.id);
                    std::slice::from_ref(&**body)
                }
                StatementKind::FunctionDeclaration(declaration) => {
                    (declaration.body.as_deref()).map_or(&[], std::slice::from_ref)
                }
                StatementKind::Block(statements) => statements,
                StatementKind::Class(class) => &class.body,
                StatementKind::Expression(_)
                | StatementKind::Variable(..)
                | StatementKind::If(..)
                | StatementKind::While(..)
                | StatementKind::Forall { .. }
                | StatementKind::GpuFrame(..)
                | StatementKind::GpuFrameBlock(_)
                | StatementKind::Return(_)
                | StatementKind::Empty
                | StatementKind::Break
                | StatementKind::Continue
                | StatementKind::Use(..)
                | StatementKind::Type(..)
                | StatementKind::Struct(..)
                | StatementKind::Enum(..)
                | StatementKind::Trait(..)
                | StatementKind::RuntimeFunctionDeclaration(..)
                | StatementKind::IntrinsicFunctionDeclaration(..) => &[],
            };
            for_statements(nested, found);
        }
    }

    /// The root of `place` and its steps, as a short phrase.
    fn spelled(place: &IteratedPlace) -> String {
        let steps: String = (place.steps.iter())
            .map(|step| match step {
                PlaceStep::Field(_) => ".f",
                PlaceStep::Element(_) => "[i]",
                PlaceStep::Entry => "[k]",
            })
            .collect();
        format!("{:?} {}{steps}", place.root.kind, place.root.name)
    }

    /// What each loop of `source` walks, as a short phrase, in source order.
    fn loop_places(source: &str) -> Vec<String> {
        let result = checked(source);
        let mut statements = Vec::new();
        for_statements(&result.ast.body, &mut statements);
        let places = &result.type_checker.loops.places;
        (statements.into_iter())
            .map(|statement| match places.place(statement) {
                Some(LoopPlace::Addressable(place)) => format!("element of {}", spelled(place)),
                Some(LoopPlace::MapValue(place)) => format!("value of {}", spelled(place)),
                Some(LoopPlace::NotAddressable(reason)) => format!("{reason:?}"),
                None => "unrecorded".to_string(),
            })
            .collect()
    }

    #[test]
    fn a_loop_over_a_list_held_in_a_binding_walks_its_elements_whatever_the_binding() {
        let source = r#"
use system.collections.list

const C = [[1]]

class Holder
    var rows [[int]]
    fn walk() int
        var n = 0
        for row in self.rows
            n += row.length()
        return n

fn walk(lent [[int]], written out [[int]]) int
    var n = 0
    var mine = List([List([1])])
    let fixed = List([List([1])])
    for a in mine
        n += a.length()
    for b in fixed
        n += b.length()
    for c in C
        n += c.length()
    for d in lent
        n += d.length()
    for e in written
        n += e.length()
    for f in mine[0]
        n += f
    return n

fn main()
    var w = List([List([1])])
    walk(List([List([1])]), out w)
    Holder(rows: List([List([1])])).walk()
"#;
        assert_eq!(
            loop_places(source),
            [
                "element of Receiver self.f",
                "element of Var mine",
                "element of Let fixed",
                "element of Constant C",
                "element of LentParameter lent",
                "element of OutParameter written",
                "element of Var mine[i]",
            ]
        );
    }

    #[test]
    fn a_nested_loop_walks_a_place_inside_the_outer_loops_binding() {
        let source = r#"
use system.collections.list

fn main()
    var grid = List([List([1, 2])])
    var n = 0
    for row in grid
        for cell in row
            n += cell
    println(f"{n}")
"#;
        let result = checked(source);
        let mut statements = Vec::new();
        for_statements(&result.ast.body, &mut statements);
        let places = &result.type_checker.loops.places;
        let [outer, inner] = statements[..] else {
            panic!("the fixture has two loops: {statements:?}");
        };
        let outer_variable = ForVariable {
            statement: outer,
            position: 0,
            part: None,
        };
        let Some(LoopPlace::Addressable(walked)) = places.place(inner) else {
            panic!("the inner loop walks a place");
        };
        assert_eq!(walked.root.kind, RootKind::LoopVariable(outer_variable));
        let inner_variable = ForVariable {
            statement: inner,
            position: 0,
            part: None,
        };
        let Ok(resolved) = places.resolve(inner_variable) else {
            panic!("the inner binding resolves to the grid");
        };
        assert_eq!(resolved.root.name, "grid");
        assert_eq!(resolved.root.kind, RootKind::Var);
        assert_eq!(
            resolved.steps,
            [PlaceStep::Element(None), PlaceStep::Element(None)]
        );
        assert_eq!(resolved.loops, [outer_variable, inner_variable]);
    }

    #[test]
    fn a_map_loop_walks_its_entries_and_nothing_else_is_a_place() {
        let source = r#"
use system.collections.list
use system.collections.queryable

class Box implements Indexed<int>
    fn length() int
        return 1
    fn element_at(index int) int
        return index

class Source implements Iterable<int>
    public fn iterator() Iterator<int>
        return Once()

class Once implements Iterator<int>
    public fn next() int?
        return None

fn make() [[int]]
    return List([List([1])])

fn main()
    var n = 0
    var m = {"a": List([1])}
    for k, v in m
        n += v.length()
    let s = {1, 2}
    for x in s
        n += x
    let t = (1, 2)
    for y in t
        n += y
    for z in make()
        n += z.length()
    for w in Box()
        n += w
    let r = 0..2
    for q in r
        n += q
    let source = Source()
    for p in source
        n += p
    println(f"{n}")
"#;
        assert_eq!(
            loop_places(source),
            [
                "value of Var m",
                "SetElement",
                "TupleSlot",
                "Expression",
                "IndexedClass",
                "Computed",
                "Iterator",
            ]
        );
    }

    #[test]
    fn a_destructured_part_is_its_tuple_slot_of_the_element() {
        let source = r#"
use system.collections.list

fn main()
    var ranges = List([(1, (List([0]), 5))])
    for (n, (lo, hi)) in ranges
        lo.push(n)
        hi += n
    println(f"{ranges[0].1.1}")
"#;
        let result = checked(source);
        let places = &result.type_checker.loops.places;
        let mut resolved: Vec<Vec<PlaceStep>> = (places.parts.keys())
            .map(|&part| {
                let variable = ForVariable {
                    part: Some(part),
                    ..places.parts[&part].of
                };
                let Ok(place) = places.resolve(variable) else {
                    panic!("every part resolves to the ranges");
                };
                assert_eq!(place.root.name, "ranges");
                assert_eq!(place.loops.len(), 1, "a part goes through its loop alone");
                assert_eq!(place.loops[0].part, None);
                place.steps
            })
            .collect();
        resolved.sort_by_key(|steps| (steps.len(), format!("{steps:?}")));
        let field = |name: &str| PlaceStep::Field(name.into());
        assert_eq!(
            resolved,
            [
                vec![PlaceStep::Element(None), field("0")],
                vec![PlaceStep::Element(None), field("1")],
                vec![PlaceStep::Element(None), field("1"), field("0")],
                vec![PlaceStep::Element(None), field("1"), field("1")],
            ]
        );
    }

    #[test]
    fn a_map_loops_key_and_a_loops_position_name_no_place() {
        let source = r#"
use system.collections.list

fn main()
    var n = 0
    var m = {"a": 1}
    for k, v in m
        n += v
    var xs = List([1])
    for x, i in xs
        n += x + i
    println(f"{n}")
"#;
        let result = checked(source);
        let mut statements = Vec::new();
        for_statements(&result.ast.body, &mut statements);
        let places = &result.type_checker.loops.places;
        let binding = |statement, position| {
            (places.binding(ForVariable {
                statement,
                position,
                part: None,
            }))
            .map(|(_, step)| step)
        };
        assert_eq!(binding(statements[0], 0), Err(NotAddressable::MapKey));
        assert_eq!(binding(statements[0], 1), Ok(PlaceStep::Entry));
        assert_eq!(binding(statements[1], 0), Ok(PlaceStep::Element(None)));
        assert_eq!(binding(statements[1], 1), Err(NotAddressable::Position));
    }
}
