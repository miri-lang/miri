// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Value semantics for a write that reaches through a path.
//!
//! A struct and a `List`, `Map`, `Set` or `Array` are values: `var c = b` gives
//! `c` a value of its own, and writing `c.count` must leave `b` alone. Each is
//! still stored as a pointer to a reference-counted block, so binding a second
//! name, passing one to a function or capturing it in a closure shares the
//! block and retains it. Sharing stays invisible until something writes, so a
//! write first makes every value on its path its own: each block someone else
//! also holds is replaced by a copy, outermost first, and the write then goes
//! into the copy.
//!
//! A class instance is a reference by design and is never copied, but a value
//! reached through one of its fields is. A struct or tuple held as its bytes is
//! copied every time it is bound, wherever it is held — a frame, a field, a
//! collection — so no second name ever holds it and it is never unshared.
//!
//! A parameter's value is its caller's, and the caller may hold it under more
//! than one name, so a write never starts at a parameter: a body that writes
//! one, or through a path starting at one, binds a copy of it on entry
//! (`lowering::written_parameters`) and every write goes into the copy. Only a
//! method's receiver, which the caller made the body's own before calling a
//! writer, and an `out` parameter, which is the caller's binding itself, are
//! written in place; reaching any other parameter here is a broken invariant,
//! reported rather than lowered into a write the caller would see.
//!
//! A path may also start at a value no binding holds — a call's result, a
//! conditional's. That value is held in a temp owning one reference for the
//! duration of the write, made its own like any binding's value, and released
//! once the write is done: a write into it is not seen by anyone else, because
//! a collection is a value.

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::place_path::{path_links, PathLink};
use crate::ast::types::{BuiltinCollectionKind, Type, TypeKind};
use crate::diagnostics::DiagnosticCode;
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::compiler_intrinsics as intrinsics;
use crate::mir::lowering::context::{LoweringContext, NameBinding};
use crate::mir::lowering::expression::lower_expression;
use crate::mir::place::PlaceElem;
use crate::mir::symbol::RuntimeCallee;
use crate::mir::terminator::Discriminant;
use crate::mir::type_facts::unsharing::{
    boxed_layer_unsharing, is_copied_on_write, unsharing, variant_unsharing, Unsharing,
};
use crate::mir::{
    AggregateKind, BasicBlock, Local, Operand, Place, Rvalue, Statement, StatementKind, Terminator,
    TerminatorKind,
};
use crate::runtime_fns::rt;
use std::rc::Rc;

/// One step of the path a write reaches through, read off the expression
/// before any code for it is emitted.
enum Step<'e> {
    /// The binding the path starts at.
    Root(Local, Type),
    /// A method's own receiver, which its caller made the body's own, as the
    /// root of a place the body hands to an `out` parameter.
    Receiver(Local, Type),
    /// The value the path starts at when no binding holds it: anything but a
    /// binding, a field, an element or `super`.
    Temporary(&'e Expression, Type),
    /// A field of the value before it, by its index in that value's layout.
    Field(usize, Type),
    /// An element of the `List` or `Array` before it.
    Element(&'e Expression, Type),
    /// The entry of the `Map` before it under a key, with the map's type.
    Entry(&'e Expression, Type, Type),
    /// The element slot a written loop's binding names, standing for the
    /// whole path to it, already lowered.
    ElementSlot(ElementPath),
}

impl Step<'_> {
    fn ty(&self) -> &Type {
        match self {
            Step::Root(_, ty)
            | Step::Receiver(_, ty)
            | Step::Temporary(_, ty)
            | Step::Field(_, ty)
            | Step::Element(_, ty)
            | Step::Entry(_, _, ty) => ty,
            Step::ElementSlot(slot) => &slot.ty,
        }
    }
}

/// The temp a written path starts at when no binding holds the value, with
/// the mark taken before that value was lowered.
///
/// It holds one reference of its own for the duration of the write and gives
/// it back once the write is done; a temp an enclosing scope owns, or one that
/// borrows what it holds, is left to its owner.
#[must_use]
pub(crate) struct TemporaryRoot {
    local: Local,
    watermark: usize,
}

impl TemporaryRoot {
    /// The temp `local`, lowered after `watermark`, that a receiver lowered
    /// outside a written path landed in.
    pub(crate) fn new(local: Local, watermark: usize) -> Self {
        Self { local, watermark }
    }

    pub(crate) fn local(&self) -> Local {
        self.local
    }

    /// Gives back the reference the temp `temporary` holds, if there is one,
    /// the write into it being done.
    pub(crate) fn release(temporary: Option<Self>, ctx: &mut LoweringContext, span: Span) {
        if let Some(temporary) = temporary {
            ctx.emit_temp_drop(temporary.local, temporary.watermark, span);
        }
    }
}

/// A map entry whose value the lookup lent as its bytes, or as the one word it
/// is, so that what a write leaves there reaches the map only once it is put
/// back under the same key.
///
/// The references among the bytes stay the entry's own while they are away
/// from it: a store over one of them releases it, and putting the bytes back
/// takes and releases none.
#[must_use]
pub(crate) struct EntryWriteBack {
    map: Place,
    key: EntryKey,
    value: Place,
}

impl EntryWriteBack {
    /// Puts the entry's value back into its map under its key, then releases
    /// the key.
    pub(crate) fn store(self, ctx: &mut LoweringContext, span: Span) {
        let args = [&self.map, &self.key.place, &self.value]
            .map(|place| Operand::Copy(place.clone()))
            .to_vec();
        let unit = ctx.push_temp(Type::new(TypeKind::Void, span), span);
        let put_back = Operand::runtime(intrinsics::MAP_PUT_BACK.callee(), span);
        crate::mir::lowering::dispatch::emit_call_terminator(
            ctx,
            put_back,
            args,
            Vec::new(),
            Vec::new(),
            Place::new(unit),
            span,
        );
        ctx.emit_temp_drop(self.key.place.local, self.key.watermark, self.key.span);
    }
}

/// The place a write goes into, the map's entry that has to be put back
/// afterwards when the place lies in a value the map lent, and the temp the
/// path starts at when no binding holds its value.
#[must_use]
pub(crate) struct WrittenPlace {
    pub place: Place,
    write_back: Option<EntryWriteBack>,
    temporary: Option<TemporaryRoot>,
}

impl WrittenPlace {
    /// Completes the write into the place, at `span`, once it is done: puts
    /// the map's entry it lies in back, then releases the temp the path
    /// starts at.
    pub(crate) fn finish(self, ctx: &mut LoweringContext, span: Span) {
        if let Some(write_back) = self.write_back {
            write_back.store(ctx, span);
        }
        TemporaryRoot::release(self.temporary, ctx, span);
    }

    /// The place, for a write into the block it refers to: the collection or
    /// the instance there is the write's own already and stays at the same
    /// address, so the map's entry it lies in is put back now, before the
    /// write.
    fn into_referring(self, ctx: &mut LoweringContext, span: Span) -> Place {
        let place = self.place.clone();
        self.finish(ctx, span);
        place
    }

    /// The place, with the map's entry the caller puts back after the write.
    pub(crate) fn into_parts(self) -> (Place, Option<EntryWriteBack>) {
        (self.place, self.write_back)
    }
}

/// Lowers `obj`, the value a write goes into, as a place every value on whose
/// path is the program's own ([`lower_written_path`], then
/// [`LoweredPath::make_own`]), reporting the entry to put back after the
/// write when the place lies in a value a map lent.
///
/// Returns `None` when `obj` is not a path of fields, collection elements and
/// map entries starting at a binding a write may replace or at a value no
/// binding holds, leaving the caller to lower it as before. Nothing is emitted
/// in that case: the path is read in full before any of it is lowered, so an
/// index or key expression is never evaluated twice.
pub(crate) fn lower_written_entry_place(
    ctx: &mut LoweringContext,
    obj: &Expression,
) -> Result<Option<WrittenPlace>, LoweringError> {
    let Some(path) = lower_written_path(ctx, obj)? else {
        return Ok(None);
    };
    path.make_own(ctx, obj, WriteInto::Value).map(Some)
}

/// What a write does to the value its path reaches.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum WriteInto {
    /// Writes a part of it.
    Value,
    /// May put another value in its place, as a method assigning its own
    /// receiver does: an entry the path ends at is put back even when what
    /// the map lent is the address of a block.
    Slot,
}

/// One step of a written path once the code computing it has run: its index
/// local or its key lowered, nothing yet checked.
#[derive(Clone, Debug)]
enum LoweredStep {
    /// The value the path starts at.
    Root(Type),
    /// A method's own receiver the path starts at, which is the body's own
    /// already and is never copied.
    Receiver(Type),
    Field(usize, Type),
    /// Payload field `.1` of the variant numbered `.0` of the enum before
    /// it, which a match arm has proven that enum holds.
    VariantField((usize, usize), Type),
    Element(Local, Type),
    /// The entry of a map under a key already lowered.
    Entry(EntryKey, Type),
}

impl LoweredStep {
    /// The type of the value the step reaches.
    fn ty(&self) -> &Type {
        match self {
            LoweredStep::Root(ty)
            | LoweredStep::Receiver(ty)
            | LoweredStep::Field(_, ty)
            | LoweredStep::VariantField(_, ty)
            | LoweredStep::Element(_, ty)
            | LoweredStep::Entry(_, ty) => ty,
        }
    }
}

/// A written path whose every index and key has been computed, and whose
/// values are not yet made the program's own.
///
/// A write lowers its path first, then every other operand it needs, and
/// makes the path its own ([`LoweredPath::make_own`]) only after that, right
/// before the write: an operand computed between the check and the write
/// could hand another name the value the check found unshared, and the write
/// would then land in a value that name also holds.
#[must_use]
pub(crate) struct LoweredPath {
    root: Place,
    steps: Vec<LoweredStep>,
    temporary: Option<TemporaryRoot>,
}

impl LoweredPath {
    /// The temp the path starts at when no binding holds its value, for the
    /// caller to release once the write is done.
    pub(crate) fn take_temporary(&mut self) -> Option<TemporaryRoot> {
        self.temporary.take()
    }

    /// The place the path names now, for a read: nothing on it is checked or
    /// copied, and an entry on it is looked up as it stands.
    pub(crate) fn read_place(&self, ctx: &mut LoweringContext, obj: &Expression) -> Place {
        read_steps(ctx, self.root.clone(), &self.steps, obj.span)
    }

    /// Makes every value on the path the program's own, outermost first, and
    /// answers the place the write goes into.
    pub(crate) fn make_own(
        self,
        ctx: &mut LoweringContext,
        obj: &Expression,
        into: WriteInto,
    ) -> Result<WrittenPlace, LoweringError> {
        let (place, write_back) = own_steps(ctx, self.root, &self.steps, (obj, into))?;
        Ok(WrittenPlace {
            place,
            write_back,
            temporary: self.temporary,
        })
    }

    /// [`Self::make_own`] for a write into the collection or the instance the
    /// path ends at, whose address no write changes
    /// ([`WrittenPlace::into_referring`]).
    pub(crate) fn make_own_referring(
        self,
        ctx: &mut LoweringContext,
        obj: &Expression,
    ) -> Result<Place, LoweringError> {
        let written = self.make_own(ctx, obj, WriteInto::Value)?;
        Ok(written.into_referring(ctx, obj.span))
    }

    /// The path as a call takes it `out`: a field or an element of a
    /// binding. A path through a map's entry, or one starting at a value no
    /// binding holds, is a broken invariant, reported rather than lowered
    /// into a write nobody reads.
    fn into_taken(self, span: Span) -> Result<TakenPath, LoweringError> {
        if self.temporary.is_some() {
            return Err(untaken_place(span, "starts at a value no binding holds"));
        }
        let taken = |elem, ty| TakenStep {
            elem,
            ty,
            is_own_already: false,
        };
        let steps = (self.steps.into_iter())
            .map(|step| match step {
                LoweredStep::Root(ty) => Ok(taken(None, ty)),
                LoweredStep::Receiver(ty) => Ok(TakenStep {
                    elem: None,
                    ty,
                    is_own_already: true,
                }),
                LoweredStep::Field(idx, ty) => Ok(taken(Some(PlaceElem::Field(idx)), ty)),
                LoweredStep::VariantField((variant, field), ty) => {
                    Ok(taken(Some(PlaceElem::VariantField { variant, field }), ty))
                }
                LoweredStep::Element(index, ty) => Ok(taken(Some(PlaceElem::index(index)), ty)),
                LoweredStep::Entry(..) => Err(untaken_place(span, "reaches an entry of a map")),
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(TakenPath {
            root: self.root,
            steps,
        })
    }

    /// Copies each index the path is reached through that a binding the
    /// body declared before the path, `watermark`, holds into a fresh temp, so
    /// a call writing that binding through another `out` argument does not
    /// move the place it takes.
    fn hold_indexes(&mut self, ctx: &mut LoweringContext, watermark: usize, span: Span) {
        for step in &mut self.steps {
            let LoweredStep::Element(index, _) = step else {
                continue;
            };
            if index.0 >= watermark {
                continue;
            }
            let ty = ctx.body.local_decls[index.0].ty.clone();
            let held = ctx.push_temp(ty, span);
            ctx.push_statement(Statement {
                kind: StatementKind::Assign(
                    Place::new(held),
                    Rvalue::Use(Operand::Copy(Place::new(*index))),
                ),
                span,
            });
            *index = held;
        }
    }
}

/// The place the path from `place` through `steps` names now, for a read:
/// nothing on it is checked or copied, and an entry on it is looked up as it
/// stands, the lookup handing back a borrow of what the map holds.
fn read_steps(
    ctx: &mut LoweringContext,
    mut place: Place,
    steps: &[LoweredStep],
    span: Span,
) -> Place {
    use super::assignment_expr::emit_map_get_checked_call;
    for step in steps {
        match step {
            LoweredStep::Root(_) | LoweredStep::Receiver(_) => {}
            LoweredStep::Field(idx, _) => place.projection.push(PlaceElem::Field(*idx)),
            LoweredStep::VariantField((variant, field), _) => {
                place.projection.push(PlaceElem::VariantField {
                    variant: *variant,
                    field: *field,
                })
            }
            LoweredStep::Element(index, _) => place.projection.push(PlaceElem::index(*index)),
            LoweredStep::Entry(key, value_ty) => {
                let map_op = Operand::Copy(place);
                let key_op = Operand::Copy(key.place.clone());
                let entry = emit_map_get_checked_call(ctx, map_op, key_op, value_ty, span);
                place = crate::mir::lowering::helpers::ensure_place(ctx, entry, span);
            }
        }
    }
    place
}

/// Makes every value on the path from `root` through `steps` the program's
/// own, outermost first, and answers the place the write goes into, with
/// the map's entry to put back once the write is done when the place lies in
/// a value a map lent.
///
/// A collection held in such a value is a block the value refers to: once it
/// is the program's own nothing below it changes the value, so the entry is
/// put back before the path goes on into the collection, and at most one
/// entry is away from its map at a time.
fn own_steps(
    ctx: &mut LoweringContext,
    mut place: Place,
    steps: &[LoweredStep],
    (obj, into): (&Expression, WriteInto),
) -> Result<(Place, Option<EntryWriteBack>), LoweringError> {
    let mut write_back: Option<EntryWriteBack> = None;
    let mut holder: Option<&Type> = None;
    for (position, step) in steps.iter().enumerate() {
        if matches!(step, LoweredStep::Element(..) | LoweredStep::Entry(..)) {
            if let Some(reached) = write_back.take() {
                reached.store(ctx, obj.span);
            }
        }
        let ty = match step {
            LoweredStep::Root(ty) => ty,
            LoweredStep::Receiver(ty) => {
                holder = Some(ty);
                continue;
            }
            LoweredStep::Field(idx, ty) => {
                let elem = PlaceElem::Field(*idx);
                unshare_holder(ctx, &place, (holder, Some(&elem)), obj.span)?;
                place.projection.push(elem);
                ty
            }
            LoweredStep::VariantField((variant, field), ty) => {
                let elem = PlaceElem::VariantField {
                    variant: *variant,
                    field: *field,
                };
                unshare_holder(ctx, &place, (holder, Some(&elem)), obj.span)?;
                place.projection.push(elem);
                ty
            }
            LoweredStep::Element(index, ty) => {
                place.projection.push(PlaceElem::index(*index));
                ty
            }
            LoweredStep::Entry(key, value_ty) => {
                let is_replaced = into == WriteInto::Slot && position + 1 == steps.len();
                let entry = (key.clone(), value_ty, is_replaced);
                (place, write_back) = own_entry_place(ctx, &place, entry, obj)?;
                holder = Some(value_ty);
                continue;
            }
        };
        if let Some(unsharing) = unsharing(&ctx.body, ty) {
            emit_unshare(ctx, &place, ty, unsharing, obj.span)?;
        }
        holder = Some(ty);
    }
    Ok((place, write_back))
}

/// The path from a binding to the collection a written loop walks, or to
/// the element slot its binding names, every index on it held in a local
/// the loop keeps: nothing on it is evaluated again while the loop runs.
///
/// A mention of the binding reads the slot as it stands, and a write through
/// it makes every value on the path the program's own, outermost first, the
/// way a write spelled as the indexed path would.
///
/// The steps are shared, so every mention of a loop's binding holds the
/// slot for the price of a count.
#[derive(Clone, Debug)]
pub(crate) struct ElementPath {
    root: Place,
    steps: Rc<[LoweredStep]>,
    /// The type of the value the path reaches.
    ty: Type,
}

impl ElementPath {
    /// The place the path names now, for a read: a field or an element is a
    /// projection of the place before it, and a map's entry is looked up as
    /// it stands, the lookup handing back a borrow of what the map holds.
    pub(crate) fn read_place(&self, ctx: &mut LoweringContext, span: Span) -> Place {
        read_steps(ctx, self.root.clone(), &self.steps, span)
    }

    /// The type of the value the path reaches.
    pub(crate) fn ty(&self) -> &Type {
        &self.ty
    }

    /// Reads the element the path names, as it stands, into a temp the
    /// innermost scope releases, for code that holds the binding's value
    /// rather than the slot: a closure capturing it, a kernel launched with it.
    pub(crate) fn hold_value(&self, ctx: &mut LoweringContext, span: Span) -> Local {
        let read = self.read_place(ctx, span);
        let holder = ctx.push_temp(self.ty.clone(), span);
        ctx.push_statement(Statement {
            kind: StatementKind::Assign(Place::new(holder), Rvalue::Use(Operand::Copy(read))),
            span,
        });
        ctx.register_scope_temp(holder);
        holder
    }

    /// The collection whose element slot this path names, with the local
    /// holding the slot's index; `None` when the path ends at no element.
    pub(crate) fn split_element(&self) -> Option<(ElementPath, Local)> {
        let (last, collection) = self.split_last()?;
        let LoweredStep::Element(index, _) = last else {
            return None;
        };
        Some((collection, *index))
    }

    /// The map whose entry this path names, with the place holding the
    /// entry's key; `None` when the path ends at no entry.
    pub(crate) fn split_entry(&self) -> Option<(ElementPath, Place)> {
        let (last, map) = self.split_last()?;
        let LoweredStep::Entry(key, _) = last else {
            return None;
        };
        Some((map, key.place.clone()))
    }

    /// The value whose part this path names — a part of a tuple a
    /// destructured loop variable binds, an optional's payload, a payload
    /// field of a variant — with the projection reaching the part; `None`
    /// when the path ends at no field.
    pub(crate) fn split_part(&self) -> Option<(ElementPath, PlaceElem)> {
        let (last, holder) = self.split_last()?;
        let elem = match last {
            LoweredStep::Field(index, _) => PlaceElem::Field(*index),
            LoweredStep::VariantField((variant, field), _) => PlaceElem::VariantField {
                variant: *variant,
                field: *field,
            },
            LoweredStep::Root(_)
            | LoweredStep::Receiver(_)
            | LoweredStep::Element(..)
            | LoweredStep::Entry(..) => return None,
        };
        Some((holder, elem))
    }

    /// The last step of the path, and the path to the value it is a step
    /// into; `None` for a path of no step past its root.
    fn split_last(&self) -> Option<(&LoweredStep, ElementPath)> {
        let (last, above) = self.steps.split_last()?;
        let enclosing = ElementPath {
            ty: above.last()?.ty().clone(),
            steps: Rc::from(above),
            root: self.root.clone(),
        };
        Some((last, enclosing))
    }

    /// Makes every value on the path the program's own, outermost first,
    /// and answers the place it names, for a write into the collection there
    /// ([`WrittenPlace::into_referring`]).
    pub(crate) fn make_own(
        self,
        ctx: &mut LoweringContext,
        obj: &Expression,
    ) -> Result<Place, LoweringError> {
        let written = self.make_own_written(ctx, obj)?;
        Ok(written.into_referring(ctx, obj.span))
    }

    /// [`Self::make_own_written`] for the value holding a part `elem`
    /// reaches, before a write into that part: a payload field of a variant
    /// is part of the enum's own block, and the payload of an optional layer
    /// held in a box of its own is part of that box, so an enum or a box
    /// another name shares is rebuilt first ([`unshare_holder`]).
    pub(crate) fn make_own_holder(
        self,
        ctx: &mut LoweringContext,
        elem: &PlaceElem,
        obj: &Expression,
    ) -> Result<WrittenPlace, LoweringError> {
        let holder = self.ty.clone();
        let written = self.make_own_written(ctx, obj)?;
        unshare_holder(ctx, &written.place, (Some(&holder), Some(elem)), obj.span)?;
        Ok(written)
    }

    /// Makes every value on the path the program's own, outermost first,
    /// and answers the place it names with the map's entry to put back once
    /// the write is done ([`WrittenPlace::finish`]).
    pub(crate) fn make_own_written(
        self,
        ctx: &mut LoweringContext,
        obj: &Expression,
    ) -> Result<WrittenPlace, LoweringError> {
        let into = (obj, WriteInto::Value);
        let (place, write_back) = own_steps(ctx, self.root, &self.steps, into)?;
        Ok(WrittenPlace {
            place,
            write_back,
            temporary: None,
        })
    }

    /// The part at `index`, of type `ty`, of the tuple this path reaches.
    pub(crate) fn part(&self, index: usize, ty: Type) -> ElementPath {
        self.extended(LoweredStep::Field(index, ty))
    }

    /// The payload, of type `ty`, of the optional this path reaches: its
    /// field 0, as MIR opens an optional's payload.
    pub(crate) fn payload(&self, ty: Type) -> ElementPath {
        self.extended(LoweredStep::Field(0, ty))
    }

    /// Payload field `field`, of type `ty`, of the variant numbered
    /// `variant` of the enum this path reaches, which the arm binding it has
    /// proven the enum holds.
    pub(crate) fn variant_field(&self, (variant, field): (usize, usize), ty: Type) -> ElementPath {
        self.extended(LoweredStep::VariantField((variant, field), ty))
    }

    /// The slot of the element at `index`, of type `ty`, of the collection
    /// this path reaches.
    pub(crate) fn element(&self, index: Local, ty: Type) -> ElementPath {
        self.extended(LoweredStep::Element(index, ty))
    }

    /// The entry, of type `ty`, the map this path reaches holds under the key
    /// in `key`, a binding that outlives every mention of the entry: the
    /// path never releases it.
    pub(crate) fn entry(&self, key: Local, ty: Type, span: Span) -> ElementPath {
        let key = EntryKey {
            place: Place::new(key),
            watermark: key.0 + 1,
            span,
        };
        self.extended(LoweredStep::Entry(key, ty))
    }

    /// This path with `step` appended.
    fn extended(&self, step: LoweredStep) -> ElementPath {
        let ty = step.ty().clone();
        let steps = (self.steps.iter().cloned())
            .chain(std::iter::once(step))
            .collect();
        ElementPath {
            root: self.root.clone(),
            steps,
            ty,
        }
    }
}

/// Lowers `iterable`, the collection a written loop walks, as the path from
/// the binding it starts at, each index a binding holds copied into a temp
/// so the path names the same collection on every pass.
///
/// The type checker places such a loop only over a path of fields,
/// elements and map entries from a binding, and records the iterable's
/// type; anything else is a broken invariant, reported before anything is
/// emitted rather than walked. An entry on the path is looked up again
/// wherever the path is read, as `m[k][i]` spelled out is.
pub(crate) fn lower_iterated_path(
    ctx: &mut LoweringContext,
    iterable: &Expression,
) -> Result<ElementPath, LoweringError> {
    lower_held_path(ctx, iterable, "a written loop walks")
}

/// Lowers `subject`, the optional a `match` binds the payload of as a
/// place (`Some(var cur)`), as the path from the binding it starts at, each
/// index a binding holds copied into a temp so the path names the same
/// optional in every arm, whatever the arm writes.
///
/// The type checker accepts such a pattern only over a path of fields and
/// elements from a `var` or an `out` parameter; anything else is a broken
/// invariant, reported before anything is emitted.
pub(crate) fn lower_matched_path(
    ctx: &mut LoweringContext,
    subject: &Expression,
) -> Result<ElementPath, LoweringError> {
    lower_held_path(ctx, subject, "a payload binding names the payload of")
}

/// Lowers `expr` as the path from the binding it starts at, each index a
/// binding holds copied into a temp; `user` says, in a broken invariant's
/// report, what holds the path.
fn lower_held_path(
    ctx: &mut LoweringContext,
    expr: &Expression,
    user: &str,
) -> Result<ElementPath, LoweringError> {
    let broken = |what: &str| {
        LoweringError::internal(
            DiagnosticCode::MirValidationFailed,
            format!("{user} {what}, which the type checker never places"),
            expr.span,
        )
    };
    let ty = (ctx.recorded_type(expr.id)).ok_or_else(|| broken("a value of no recorded type"))?;
    let watermark = ctx.body.local_decls.len();
    let mut path = lower_path(ctx, expr, Roots::Written)?
        .ok_or_else(|| broken("no path of fields and elements from a binding"))?;
    if path.temporary.is_some() {
        return Err(broken("a value no binding holds"));
    }
    path.hold_indexes(ctx, watermark, expr.span);
    Ok(ElementPath {
        root: path.root,
        steps: path.steps.into(),
        ty,
    })
}

/// A field or an element a call takes `out`, every index of its path
/// computed: the binding it starts at and each step down to the slot, the
/// root first. Made the caller's own right before the call, and again
/// before the value the call left is stored back when it was copied in.
#[derive(Clone)]
pub(crate) struct TakenPath {
    root: Place,
    steps: Vec<TakenStep>,
}

/// One step of a [`TakenPath`]: the projection it takes (none for the
/// root), the type of the value it reaches, and whether that value is the
/// body's own already, as a method's receiver its caller made own is.
#[derive(Clone)]
struct TakenStep {
    elem: Option<PlaceElem>,
    ty: Type,
    is_own_already: bool,
}

impl TakenPath {
    /// The type of each value the path passes through above its slot, the
    /// binding it starts at first.
    pub(crate) fn enclosing_types(&self) -> impl Iterator<Item = &Type> {
        let above = self.steps.split_last().map(|(_, above)| above);
        above.unwrap_or_default().iter().map(|step| &step.ty)
    }

    /// The slot the path names and the type of the value it holds, read as
    /// it is: nothing above it is made the program's own, for a read of the
    /// value the slot holds before the call takes it.
    pub(crate) fn slot(&self) -> Option<(Place, &Type)> {
        let (slot, _) = self.steps.split_last()?;
        let mut place = self.root.clone();
        place
            .projection
            .extend(self.steps.iter().filter_map(|step| step.elem.clone()));
        Some((place, &slot.ty))
    }

    /// Makes every value on the path above its slot the program's own,
    /// outermost first, and answers the slot with its type. The value in the
    /// slot is left as it is, for the callee to write or replace.
    pub(crate) fn make_own_enclosing(
        &self,
        ctx: &mut LoweringContext,
        span: Span,
    ) -> Result<(Place, Type), LoweringError> {
        let Some((slot, above)) = self.steps.split_last() else {
            return Err(untaken_place(span, "names no step"));
        };
        let mut place = self.root.clone();
        // Device code holds no counts, so no block above the slot is shared.
        let is_device_code = ctx.body.is_gpu();
        let mut holder: Option<&Type> = None;
        for step in above {
            unshare_holder(ctx, &place, (holder, step.elem.as_ref()), span)?;
            holder = Some(&step.ty);
            place.projection.extend(step.elem.clone());
            let unshared =
                unsharing(&ctx.body, &step.ty).filter(|_| !step.is_own_already && !is_device_code);
            if let Some(unsharing) = unshared {
                emit_unshare(ctx, &place, &step.ty, unsharing, span)?;
            }
        }
        unshare_holder(ctx, &place, (holder, slot.elem.as_ref()), span)?;
        place.projection.extend(slot.elem.clone());
        Ok((place, slot.ty.clone()))
    }
}

/// Makes the value of type `holder` at `place` its own before `elem`, the
/// next step of a written or taken path, reaches into it: an enum before a
/// payload field of the variant it holds ([`emit_variant_unshare`]), an
/// optional layer held in a box of its own before its payload
/// ([`emit_layer_unshare`]); nothing for any other step.
fn unshare_holder(
    ctx: &mut LoweringContext,
    place: &Place,
    (holder, elem): (Option<&Type>, Option<&PlaceElem>),
    span: Span,
) -> Result<(), LoweringError> {
    let (Some(holder), Some(elem)) = (holder, elem) else {
        return Ok(());
    };
    match elem {
        PlaceElem::VariantField { variant, .. } => {
            emit_variant_unshare(ctx, place, holder, *variant, span)
        }
        PlaceElem::Field(0) => emit_layer_unshare(ctx, place, holder, span),
        PlaceElem::Field(_) | PlaceElem::Deref | PlaceElem::Index(..) => Ok(()),
    }
}

/// The internal error for an `out` argument at `span`, whose path `problem`
/// says why no call can take it.
fn untaken_place(span: Span, problem: &str) -> LoweringError {
    LoweringError::internal(
        DiagnosticCode::MirValidationFailed,
        format!("an `out` argument's path {problem}, which the type checker refuses"),
        span,
    )
}

/// Lowers the code `obj`, the value a write goes into, computes before the
/// write — the value its path starts at when no binding holds it, every index
/// and every key — and checks nothing; `None` when `obj` is not a path a write
/// is routed through here.
pub(crate) fn lower_written_path(
    ctx: &mut LoweringContext,
    obj: &Expression,
) -> Result<Option<LoweredPath>, LoweringError> {
    lower_path(ctx, obj, Roots::Written)
}

/// Lowers the code `obj`, a field or an element a call takes `out`,
/// computes before the call — every index, each one a binding holds copied
/// into a fresh temp — and checks nothing; `None` when `obj` is not a path
/// from a binding. The path may start at the method's own receiver, which
/// the caller made the body's own and which is never copied
/// ([`TakenPath::make_own_enclosing`]).
pub(crate) fn lower_taken_path(
    ctx: &mut LoweringContext,
    obj: &Expression,
) -> Result<Option<TakenPath>, LoweringError> {
    let watermark = ctx.body.local_decls.len();
    let Some(mut path) = lower_path(ctx, obj, Roots::Taken)? else {
        return Ok(None);
    };
    path.hold_indexes(ctx, watermark, obj.span);
    path.into_taken(obj.span).map(Some)
}

/// Which bindings a path may start at.
#[derive(Clone, Copy)]
enum Roots {
    /// A binding a write may replace: never a method's copied-on-write
    /// receiver, which a write checks unique instead.
    Written,
    /// A binding a call takes a field or an element of: a method's own
    /// receiver included.
    Taken,
}

fn lower_path(
    ctx: &mut LoweringContext,
    obj: &Expression,
    roots: Roots,
) -> Result<Option<LoweredPath>, LoweringError> {
    // Reference counts exist on the host only: a GPU body writes in place,
    // and lowers a path only for a call to take `out`, which copies the
    // slot's value in and stores it back.
    let is_written_in_place = match roots {
        Roots::Written => ctx.body.is_gpu(),
        Roots::Taken => false,
    };
    if is_written_in_place {
        return Ok(None);
    }
    let mut steps = Vec::new();
    if !collect_steps(ctx, obj, roots, &mut steps)? {
        return Ok(None);
    }
    let Some((root, temporary)) = lower_path_root(ctx, &steps)? else {
        return Ok(None);
    };
    let mut lowered = Vec::with_capacity(steps.len());
    for step in steps {
        let step = match step {
            Step::ElementSlot(slot) => {
                lowered.extend(slot.steps.iter().cloned());
                continue;
            }
            Step::Root(_, ty) | Step::Temporary(_, ty) => LoweredStep::Root(ty),
            Step::Receiver(_, ty) => LoweredStep::Receiver(ty),
            Step::Field(idx, ty) => LoweredStep::Field(idx, ty),
            Step::Element(index, ty) => LoweredStep::Element(lower_index_local(ctx, index)?, ty),
            Step::Entry(key, map_ty, value_ty) => lower_entry_key(ctx, key, map_ty, value_ty)?,
        };
        lowered.push(step);
    }
    Ok(Some(LoweredPath {
        root,
        steps: lowered,
        temporary,
    }))
}

/// The key a written path looks a map's entry up under, lowered into a
/// place of its own.
fn lower_entry_key(
    ctx: &mut LoweringContext,
    key: &Expression,
    map_ty: Type,
    value_ty: Type,
) -> Result<LoweredStep, LoweringError> {
    let key_watermark = ctx.body.local_decls.len();
    let (key_op, _) = crate::mir::lowering::dispatch::lower_stored_value(
        ctx,
        key,
        &map_ty,
        crate::mir::lowering::dispatch::ELEMENT_SLOT,
    )?;
    let place = crate::mir::lowering::helpers::ensure_place(ctx, key_op, key.span);
    let key = EntryKey {
        place,
        watermark: key_watermark,
        span: key.span,
    };
    Ok(LoweredStep::Entry(key, value_ty))
}

/// The key of a map entry on a written path, already lowered.
#[derive(Clone, Debug)]
struct EntryKey {
    place: Place,
    watermark: usize,
    span: Span,
}

/// The place the path `steps` starts at — a binding, or a temp holding the
/// value no binding holds, returned beside it — or `None` when the path starts
/// at neither.
fn lower_path_root(
    ctx: &mut LoweringContext,
    steps: &[Step],
) -> Result<Option<(Place, Option<TemporaryRoot>)>, LoweringError> {
    Ok(match steps.first() {
        Some(Step::Root(root, _) | Step::Receiver(root, _)) => Some((Place::new(*root), None)),
        Some(Step::ElementSlot(slot)) => Some((slot.root.clone(), None)),
        Some(Step::Temporary(root, ty)) => {
            let temporary = lower_temporary_root(ctx, root, ty)?;
            Some((Place::new(temporary.local), Some(temporary)))
        }
        Some(Step::Field(..) | Step::Element(..) | Step::Entry(..)) | None => None,
    })
}

/// Lowers `root`, the value of type `ty` a written path starts at when no
/// binding holds it, into a temp holding one reference of its own.
///
/// A value lowering leaves in a fresh temp that owns it — a call's result, a
/// conditional's — is used as it is. Anything else is copied into a temp of
/// its own, and what it was read from released at once: while both held it,
/// the check before the write would find every such value shared and copy it.
fn lower_temporary_root(
    ctx: &mut LoweringContext,
    root: &Expression,
    ty: &Type,
) -> Result<TemporaryRoot, LoweringError> {
    let watermark = ctx.body.local_decls.len();
    let operand = lower_expression(ctx, root, None)?;
    let source = match &operand {
        Operand::Copy(place) | Operand::Move(place) => Some(place),
        Operand::Constant(_) | Operand::Function(_) => None,
    };
    if let Some(place) = source {
        if place.projection.is_empty() && ctx.is_expression_temp(place.local, watermark) {
            return Ok(TemporaryRoot::new(place.local, watermark));
        }
    }
    let source = source.map(|place| place.local);
    let local = ctx.push_temp(ty.clone(), root.span);
    ctx.push_statement(Statement {
        kind: StatementKind::Assign(Place::new(local), Rvalue::Use(operand)),
        span: root.span,
    });
    if let Some(source) = source {
        ctx.emit_temp_drop(source, watermark, root.span);
    }
    Ok(TemporaryRoot::new(local, watermark))
}

/// Reads the path `expr` names into `steps`, outermost first. False when any
/// part of it is something a write cannot be routed through here: a binding
/// a write may not replace, a member that is not a field, an element of a
/// `Set`, or `super`. A path starting at a value no binding holds starts at a
/// [`Step::Temporary`].
fn collect_steps<'e>(
    ctx: &LoweringContext,
    expr: &'e Expression,
    roots: Roots,
    steps: &mut Vec<Step<'e>>,
) -> Result<bool, LoweringError> {
    let (root, links) = path_links(expr);
    let Some(root) = root_of_path(ctx, root, roots)? else {
        return Ok(false);
    };
    steps.push(root);
    for link in links {
        let step = match link {
            PathLink::Member(_, prop, member) => field_step(ctx, steps, prop, member),
            PathLink::Index(collection, index, element) => {
                indexed_step(ctx, collection, index, element)
            }
        };
        let Some(step) = step else {
            return Ok(false);
        };
        steps.push(step);
    }
    Ok(true)
}

/// The step a written path starting at `root` starts with: the binding it
/// names, the element slot a written loop's binding names, or the value no
/// binding holds; `None` for `super`.
fn root_of_path<'e>(
    ctx: &LoweringContext,
    root: &'e Expression,
    roots: Roots,
) -> Result<Option<Step<'e>>, LoweringError> {
    if let ExpressionKind::Identifier(name, _) = &root.node {
        return match ctx.resolve_name(name) {
            Some(NameBinding::ElementSlot(slot)) => Ok(Some(Step::ElementSlot(slot.clone()))),
            Some(NameBinding::Local(local)) => root_step(ctx, (name, *local), roots, root.span),
            None => Ok(None),
        };
    }
    if matches!(root.node, ExpressionKind::Super) {
        return Ok(None);
    }
    Ok(ctx
        .recorded_type(root.id)
        .map(|ty| Step::Temporary(root, ty)))
}

/// The step for `collection[index]`: an element slot of a `List` or `Array`,
/// or an entry of a `Map`. A `Set` has no slot an index reaches.
fn indexed_step<'e>(
    ctx: &LoweringContext,
    collection: &Expression,
    index: &'e Expression,
    expr: &Expression,
) -> Option<Step<'e>> {
    let collection_ty = ctx.recorded_type(collection.id)?;
    let ty = ctx.recorded_type(expr.id)?;
    match collection_ty.kind.as_builtin_collection()? {
        BuiltinCollectionKind::List | BuiltinCollectionKind::Array => {
            Some(Step::Element(index, ty))
        }
        BuiltinCollectionKind::Map => Some(Step::Entry(index, collection_ty, ty)),
        BuiltinCollectionKind::Set => None,
    }
}

/// The step for the binding `name`, held in `local`, when a write may
/// replace its value.
///
/// A GPU-resident binding, whose host block mirrors a device buffer, is never
/// replaced by a copy here, and neither is a method's receiver, which its
/// caller made the body's own. An `out` parameter is the caller's binding
/// itself, so its count is the caller's own and the path is unshared from it
/// like from any binding. Any other parameter holding a value a write copies
/// is a value the caller still holds: the body writes it only through the
/// copy it binds on entry, so reaching one here is a write that entry missed.
fn root_step<'e>(
    ctx: &LoweringContext,
    (name, local): (&str, Local),
    roots: Roots,
    span: Span,
) -> Result<Option<Step<'e>>, LoweringError> {
    let decl = &ctx.body.local_decls[local.0];
    if decl.device_handle.is_some() {
        return Ok(None);
    }
    // Device code holds no copy-on-write block a parameter could share with
    // its caller.
    let is_parameter = (1..=ctx.body.arg_count).contains(&local.0) && !ctx.body.is_gpu();
    if is_parameter && is_copied_on_write(&ctx.body, &decl.ty) {
        if ctx.body.signature.receiver == Some(local) {
            return Ok(match roots {
                Roots::Written => None,
                Roots::Taken => Some(Step::Receiver(local, decl.ty.clone())),
            });
        }
        if ctx.body.is_lent_param(local) {
            return Err(lent_parameter_write(name, span));
        }
    }
    Ok(Some(Step::Root(local, decl.ty.clone())))
}

/// The internal error for a write reaching the parameter `name`, whose value
/// its caller still holds, rather than the copy the body binds on entry.
pub(crate) fn lent_parameter_write(name: &str, span: Span) -> LoweringError {
    LoweringError::internal(
        DiagnosticCode::MirValidationFailed,
        format!(
            "a write reached the parameter `{name}` itself, whose value its caller still \
             holds, instead of the copy of it the body binds on entry"
        ),
        span,
    )
}

/// The step for field `prop` of the value the last step reached: a field of a
/// struct or class by its name, or an element of a tuple by its position.
fn field_step<'e>(
    ctx: &LoweringContext,
    steps: &[Step<'e>],
    prop: &Expression,
    expr: &Expression,
) -> Option<Step<'e>> {
    let idx = super::assignment_expr::field_index(ctx, steps.last()?.ty(), prop)?;
    Some(Step::Field(idx, ctx.recorded_type(expr.id)?))
}

/// Lowers the entry the map at `map` holds under `key` as a place whose value
/// only the map holds.
///
/// A map reaches its entries only through the runtime, so there is no slot to
/// write into. A lookup lends what the entry holds: the bytes of a value held
/// as its bytes, which the write changes where they were read to and the
/// caller then puts back ([`EntryWriteBack`]), or the address of a block. A
/// block anything else also holds is copied and the copy stored back under
/// the same key — the map releasing the original — before the entry is looked
/// up again. Any other block is written where it is, and an entry a write may
/// put another such block in (`is_replaced`) is put back like the bytes.
fn own_entry_place(
    ctx: &mut LoweringContext,
    map: &Place,
    (key, value_ty, is_replaced): (EntryKey, &Type, bool),
    obj: &Expression,
) -> Result<(Place, Option<EntryWriteBack>), LoweringError> {
    use super::assignment_expr::emit_map_get_checked_call;
    let lookup = |ctx: &mut LoweringContext| {
        let map_op = Operand::Copy(map.clone());
        let key_op = Operand::Copy(key.place.clone());
        let entry = emit_map_get_checked_call(ctx, map_op, key_op, value_ty, obj.span);
        crate::mir::lowering::helpers::ensure_place(ctx, entry, obj.span)
    };
    let entry = lookup(ctx);
    let unsharing = unsharing(&ctx.body, value_ty);
    let is_held_as_bytes = ctx.body.value_layout(&value_ty.kind).is_some();
    if is_held_as_bytes || (is_replaced && unsharing.is_none()) {
        let write_back = EntryWriteBack {
            map: map.clone(),
            key,
            value: entry.clone(),
        };
        return Ok((entry, Some(write_back)));
    }
    let Some(unsharing) = unsharing else {
        ctx.emit_temp_drop(key.place.local, key.watermark, key.span);
        return Ok((entry, None));
    };
    let join_bb = branch_when_shared(ctx, &entry, obj.span);
    let copy = ctx.push_temp(value_ty.clone(), obj.span);
    emit_copy(ctx, &entry, value_ty, unsharing, copy, obj.span)?;
    // The map keeps the key and the copy, and the call funds a reference to
    // each; the copy's temp gives its own back once the map holds it, and the
    // key's once the entry is looked up again.
    let copy_op = Operand::Copy(Place::new(copy));
    super::assignment_expr::emit_map_set_call(
        ctx,
        Operand::Copy(map.clone()),
        Operand::Copy(key.place.clone()),
        copy_op,
        obj,
    )?;
    ctx.emit_temp_drop(copy, copy.0, obj.span);
    ctx.set_terminator(Terminator::new(
        TerminatorKind::Goto { target: join_bb },
        obj.span,
    ));
    ctx.set_current_block(join_bb);
    let entry = lookup(ctx);
    ctx.emit_temp_drop(key.place.local, key.watermark, key.span);
    Ok((entry, None))
}

/// The index of an element step, lowered into a local: read on the spot when
/// a later index of the same path may write the binding it reads, so the step
/// names the slot the index held when it ran.
fn lower_index_local(
    ctx: &mut LoweringContext,
    index: &Expression,
) -> Result<Local, LoweringError> {
    let operand = crate::mir::lowering::sequencing::lower_operand(ctx, index)?;
    let operand = crate::mir::lowering::helpers::index_at_int(ctx, operand, index);
    Ok(super::index_expr::ensure_index_local(ctx, index, operand))
}

/// Replaces the value at `place` with a copy of it when anything else holds it.
///
/// The copy is written back with `Reassign`, which releases the reference the
/// place held on the shared original; the original stays alive in whoever else
/// holds it, so the release never frees it.
fn emit_unshare(
    ctx: &mut LoweringContext,
    place: &Place,
    ty: &Type,
    unsharing: Unsharing,
    span: Span,
) -> Result<(), LoweringError> {
    emit_unshare_by(ctx, (place, ty), span, |ctx, copy| {
        emit_copy(ctx, place, ty, unsharing, copy, span)
    })
}

/// Makes the enum of type `ty` at `place`, which a match arm has proven
/// holds the variant numbered `variant`, the program's own before a write
/// through one of its payload fields: an enum held as a counted block that
/// another name shares is rebuilt as that variant from its payload fields,
/// the rebuild retaining each counted one, and written back
/// ([`variant_unsharing`]). An enum never shared, and device code, which
/// holds no counts, are left as they are.
fn emit_variant_unshare(
    ctx: &mut LoweringContext,
    place: &Place,
    ty: &Type,
    variant: usize,
    span: Span,
) -> Result<(), LoweringError> {
    let Some(rebuilt) = variant_unsharing(&ctx.body, ty, variant) else {
        return Ok(());
    };
    if ctx.body.is_gpu() {
        return Ok(());
    }
    emit_unshare_by(ctx, (place, ty), span, |ctx, copy| {
        emit_copy_count(ctx, span);
        let tag = super::enumvalue_expr::enum_discriminant_operand(variant, span);
        let payloads = (0..rebuilt.payloads).map(|field| {
            let mut payload = place.clone();
            payload
                .projection
                .push(PlaceElem::VariantField { variant, field });
            Operand::Copy(payload)
        });
        let operands = std::iter::once(tag).chain(payloads).collect();
        let kind = AggregateKind::Enum(rebuilt.enum_name, rebuilt.variant_name);
        ctx.push_statement(Statement {
            kind: StatementKind::Assign(Place::new(copy), Rvalue::Aggregate(kind, operands)),
            span,
        });
        Ok(())
    })
}

/// Makes the optional of type `ty` at `place` the program's own before a
/// write through its payload: an outer layer held in a box of its own that
/// another name shares is rebuilt around what it holds, the rebuild
/// retaining it, and written back ([`boxed_layer_unsharing`]). A box
/// nobody else holds, an absent optional, whose null box no one shares, any
/// other layer, and device code, which holds no counts, are left as they
/// are.
fn emit_layer_unshare(
    ctx: &mut LoweringContext,
    place: &Place,
    ty: &Type,
    span: Span,
) -> Result<(), LoweringError> {
    let Some(optional) = boxed_layer_unsharing(&ctx.body, ty) else {
        return Ok(());
    };
    if ctx.body.is_gpu() {
        return Ok(());
    }
    emit_unshare_by(ctx, (place, ty), span, |ctx, copy| {
        emit_copy_count(ctx, span);
        let mut content = place.clone();
        content.projection.push(PlaceElem::Field(0));
        let rebuilt = Rvalue::Aggregate(
            AggregateKind::Option(optional),
            vec![Operand::Copy(content)],
        );
        ctx.push_statement(Statement {
            kind: StatementKind::Assign(Place::new(copy), rebuilt),
            span,
        });
        Ok(())
    })
}

/// Replaces the value of type `ty` at `place`, when another name shares it,
/// with the copy `build` makes into the temp it is handed, and continues
/// where both paths join.
fn emit_unshare_by(
    ctx: &mut LoweringContext,
    (place, ty): (&Place, &Type),
    span: Span,
    build: impl FnOnce(&mut LoweringContext, Local) -> Result<(), LoweringError>,
) -> Result<(), LoweringError> {
    let join_bb = branch_when_shared(ctx, place, span);
    // The copy's reference passes to `place`, so the temp holding it on the
    // way is released on its own only where the store retains it.
    let copy = ctx.push_temp(ty.clone(), span);
    build(ctx, copy)?;
    let write_back = Rvalue::Use(Operand::Move(Place::new(copy)));
    crate::mir::lowering::helpers::push_place_store(ctx, place.clone(), write_back, true, span);
    ctx.set_terminator(Terminator::new(
        TerminatorKind::Goto { target: join_bb },
        span,
    ));
    ctx.set_current_block(join_bb);
    Ok(())
}

/// Asks whether the value at `place` is shared and continues, in a new
/// current block, only when it is. Returns the block both paths join at; the
/// caller ends the shared path with a jump there.
///
/// Code generation answers the question inline from the count word, and calls
/// the runtime only while the heap is being tracked. Every write asks again;
/// `optimization::unshare_elision` later removes each check an earlier answer
/// or a freshly built value has already settled, so the shape emitted here —
/// the call, then a block doing nothing but branching on its answer — is what
/// that pass recognizes.
fn branch_when_shared(ctx: &mut LoweringContext, place: &Place, span: Span) -> BasicBlock {
    let copy_bb = ctx.new_basic_block();
    let join_bb = ctx.new_basic_block();
    let is_shared = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);
    let check_bb = ctx.new_basic_block();
    let is_shared_fn = intrinsics::RC_IS_SHARED.callee();
    emit_runtime_call(ctx, is_shared_fn, place, is_shared, check_bb, span);
    ctx.set_current_block(check_bb);
    ctx.set_terminator(Terminator::new(
        TerminatorKind::SwitchInt {
            discr: Operand::Copy(Place::new(is_shared)),
            targets: vec![(Discriminant::from(0), join_bb)],
            otherwise: copy_bb,
        },
        span,
    ));
    ctx.set_current_block(copy_bb);
    join_bb
}

/// Builds into `copy` a value of type `ty` equal to the one at `place` and
/// owning references of its own to everything it holds.
///
/// The copy is counted first, so a struct or tuple copy is the last
/// statement of its block and its caller's write-back follows it directly:
/// the borrow inference and its verifier recognize a copy written straight
/// back as leaving every field value where it was.
fn emit_copy(
    ctx: &mut LoweringContext,
    place: &Place,
    ty: &Type,
    unsharing: Unsharing,
    copy: Local,
    span: Span,
) -> Result<(), LoweringError> {
    emit_copy_count(ctx, span);
    match unsharing {
        Unsharing::Struct(field_count) => {
            let kind = AggregateKind::Struct(ty.clone());
            emit_aggregate_copy(ctx, place, kind, field_count, copy, span);
        }
        Unsharing::Tuple(element_count) => {
            let kind = AggregateKind::Tuple(ty.clone());
            emit_aggregate_copy(ctx, place, kind, element_count, copy, span);
        }
        Unsharing::Collection(kind) => {
            let clone_fn = ctx.declared_runtime(collection_clone_fn(kind), span)?;
            let written_bb = ctx.new_basic_block();
            let flags = crate::mir::CallFlags {
                unshares: true,
                ..Default::default()
            };
            emit_flagged_runtime_call(ctx, (clone_fn, flags), place, copy, written_bb, span);
            ctx.set_current_block(written_bb);
        }
    }
    Ok(())
}

/// Reports the copy about to be made to the runtime's copy counter
/// (`MIRI_RC_STATS`); code generation emits the call only while the runtime
/// is tracking.
fn emit_copy_count(ctx: &mut LoweringContext, span: Span) {
    let counted_bb = ctx.new_basic_block();
    let unit = ctx.push_temp(Type::new(TypeKind::Void, span), span);
    ctx.set_terminator(Terminator::new(
        TerminatorKind::Call {
            func: Operand::runtime(intrinsics::RC_STATS_COW_COPY.callee(), span),
            args: Vec::new(),
            arg_modes: Vec::new(),
            arg_handles: Vec::new(),
            flags: crate::mir::CallFlags::default(),
            destination: Place::new(unit),
            target: Some(counted_bb),
        },
        span,
    ));
    ctx.set_current_block(counted_bb);
}

/// Builds into `copy` an aggregate of `kind` — a struct or a tuple — with the
/// `field_count` fields of the one at `place`.
///
/// Each managed field is retained by the aggregate, so the copy and the
/// original each own what they hold; a value held as its bytes is copied as
/// those bytes.
fn emit_aggregate_copy(
    ctx: &mut LoweringContext,
    place: &Place,
    kind: AggregateKind,
    field_count: usize,
    copy: Local,
    span: Span,
) {
    let operands = (0..field_count)
        .map(|idx| {
            let mut field_place = place.clone();
            field_place.projection.push(PlaceElem::Field(idx));
            Operand::Copy(field_place)
        })
        .collect();
    ctx.push_statement(Statement {
        kind: StatementKind::Assign(Place::new(copy), Rvalue::Aggregate(kind, operands)),
        span,
    });
}

/// The runtime copy a shared collection is replaced with before a write.
///
/// Note: When a collection parameter is borrowed rather than taken over, entry binding
/// retains a reference that increases reference counts, causing subsequent mutation paths
/// to copy the collection before modifying it.
fn collection_clone_fn(kind: BuiltinCollectionKind) -> &'static str {
    match kind {
        BuiltinCollectionKind::List => rt::LIST_CLONE,
        BuiltinCollectionKind::Map => rt::MAP_CLONE,
        BuiltinCollectionKind::Set => rt::SET_CLONE,
        BuiltinCollectionKind::Array => rt::ARRAY_CLONE,
    }
}

/// Calls runtime function `callee` on the value at `place`, which it borrows,
/// writing the result into `destination` and continuing at `target`.
fn emit_runtime_call(
    ctx: &mut LoweringContext,
    callee: RuntimeCallee,
    place: &Place,
    destination: Local,
    target: BasicBlock,
    span: Span,
) {
    let flags = crate::mir::CallFlags::default();
    emit_flagged_runtime_call(ctx, (callee, flags), place, destination, target, span);
}

/// [`emit_runtime_call`], the call carrying `flags`.
fn emit_flagged_runtime_call(
    ctx: &mut LoweringContext,
    (callee, flags): (RuntimeCallee, crate::mir::CallFlags),
    place: &Place,
    destination: Local,
    target: BasicBlock,
    span: Span,
) {
    let func = Operand::runtime(callee, span);
    ctx.set_terminator(Terminator::new(
        TerminatorKind::Call {
            func,
            args: vec![Operand::Copy(place.clone())],
            arg_modes: Vec::new(),
            arg_handles: Vec::new(),
            flags,
            destination: Place::new(destination),
            target: Some(target),
        },
        span,
    ));
}
