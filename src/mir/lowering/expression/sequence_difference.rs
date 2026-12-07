// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Names where two sequences the language indexes itself, two lists or two
//! arrays of one type, first differ, for an assertion failure message.
//!
//! The note reads `first difference at index 1500: expected 1500, got -1`
//! when both sides hold an element there, and `first difference at index
//! 2000: expected length 2001, got length 2000` when one side is a prefix of
//! the other. Together with the elided rendering in `sequence_to_string`, it
//! keeps a failure over a long sequence short and still says where to look.
//!
//! The walk compares element by element with the structural equality `==`
//! lowers to, the comparison the sequence's own `equals` makes of each pair,
//! and renders each element with the caller's renderer, so an element reads
//! here as it does inside the rendered sequences. Like those renderings, this one is reachable only from
//! the assertion lowering.

use super::aggregate_to_string::emit_string_literal;
use super::field_append::append_in_place;
use super::sequence_to_string::{
    assign, branch, goto, int_constant, int_temp, language_indexed_sequence, whole_value,
};
use super::structural_equality::emit_structural_equality;
use super::ValueRenderer;
use crate::ast::types::{Type, TypeKind};
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::lowering::context::LoweringContext;
use crate::mir::place::Local;
use crate::mir::{BinOp, Operand, Place, PlaceElem, Rvalue};

/// Render where `expected` and `actual`, two values of type `kind`, first
/// differ, returning the String local; it stays empty when the walk finds no
/// difference.
///
/// Returns `None` when `kind` is not a sequence the language indexes itself.
pub(super) fn emit_sequence_difference(
    ctx: &mut LoweringContext,
    (expected, actual): (&Operand, &Operand),
    kind: &TypeKind,
    span: Span,
    render_element: ValueRenderer,
) -> Option<Result<Local, LoweringError>> {
    let (_, element_ty) = language_indexed_sequence(ctx, kind)?;
    let ty = Type::new(kind.clone(), span);
    let watermark = ctx.body.local_decls.len();
    let (expected, expected_copy) = whole_value(ctx, expected, &ty, span);
    let (actual, actual_copy) = whole_value(ctx, actual, &ty, span);
    let walk = JointWalk {
        expected_length: int_temp(ctx, Rvalue::Len(expected.clone()), span),
        actual_length: int_temp(ctx, Rvalue::Len(actual.clone()), span),
        index: int_temp(ctx, Rvalue::Use(int_constant(0, span)), span),
        note: emit_string_literal(ctx, "", span),
        expected,
        actual,
        element_ty,
        watermark,
        render_element,
    };
    let result = walk.emit(ctx, span);
    for copy in [expected_copy, actual_copy].into_iter().flatten() {
        ctx.emit_temp_drop(copy, watermark, span);
    }
    Some(result)
}

/// The two sequences walked side by side and the locals the walk reads and
/// writes.
struct JointWalk {
    expected: Place,
    actual: Place,
    expected_length: Local,
    actual_length: Local,
    index: Local,
    note: Local,
    element_ty: Type,
    watermark: usize,
    render_element: ValueRenderer,
}

impl JointWalk {
    /// Walk both sequences while each has an element at the index; stop at
    /// the first pair that differs and name it, or, past the shorter side,
    /// name both lengths when they differ.
    fn emit(self, ctx: &mut LoweringContext, span: Span) -> Result<Local, LoweringError> {
        let header = ctx.new_basic_block();
        let actual_check = ctx.new_basic_block();
        let compare_pair = ctx.new_basic_block();
        let step = ctx.new_basic_block();
        let found = ctx.new_basic_block();
        let past_shorter = ctx.new_basic_block();
        let lengths_differ = ctx.new_basic_block();
        let exit = ctx.new_basic_block();
        goto(ctx, header, span);

        ctx.set_current_block(header);
        let more = self.index_below(ctx, self.expected_length, span);
        branch(ctx, more, (actual_check, past_shorter), span);

        ctx.set_current_block(actual_check);
        let more = self.index_below(ctx, self.actual_length, span);
        branch(ctx, more, (compare_pair, past_shorter), span);

        ctx.set_current_block(compare_pair);
        let equal = self.pair_is_equal(ctx, span)?;
        branch(ctx, equal, (step, found), span);

        ctx.set_current_block(step);
        self.advance(ctx, span);
        goto(ctx, header, span);

        ctx.set_current_block(found);
        self.name_differing_pair(ctx, span)?;
        goto(ctx, exit, span);

        ctx.set_current_block(past_shorter);
        let same_length = self.lengths_equal(ctx, span);
        branch(ctx, same_length, (exit, lengths_differ), span);

        ctx.set_current_block(lengths_differ);
        self.name_lengths(ctx, span)?;
        goto(ctx, exit, span);

        ctx.set_current_block(exit);
        Ok(self.note)
    }

    /// Compare the elements both sides hold at the index where they lie, as
    /// `expected[i] == actual[i]` compares them.
    fn pair_is_equal(&self, ctx: &mut LoweringContext, span: Span) -> Result<Local, LoweringError> {
        emit_structural_equality(
            ctx,
            span,
            &self.element_ty.kind,
            Operand::Copy(self.slot(&self.expected)),
            Operand::Copy(self.slot(&self.actual)),
            true,
        )
    }

    /// Append `first difference at index <i>: expected <e>, got <a>`.
    fn name_differing_pair(
        &self,
        ctx: &mut LoweringContext,
        span: Span,
    ) -> Result<(), LoweringError> {
        self.append_index_heading(ctx, span)?;
        self.append_text(ctx, ": expected ", span);
        self.append_element(ctx, &self.expected, span)?;
        self.append_text(ctx, ", got ", span);
        self.append_element(ctx, &self.actual, span)
    }

    /// Append `first difference at index <i>: expected length <n>, got
    /// length <m>`.
    fn name_lengths(&self, ctx: &mut LoweringContext, span: Span) -> Result<(), LoweringError> {
        self.append_index_heading(ctx, span)?;
        self.append_text(ctx, ": expected length ", span);
        self.append_int(ctx, self.expected_length, span)?;
        self.append_text(ctx, ", got length ", span);
        self.append_int(ctx, self.actual_length, span)
    }

    fn append_index_heading(
        &self,
        ctx: &mut LoweringContext,
        span: Span,
    ) -> Result<(), LoweringError> {
        self.append_text(ctx, "first difference at index ", span);
        self.append_int(ctx, self.index, span)
    }

    /// The place of the element `sequence` holds at the index.
    fn slot(&self, sequence: &Place) -> Place {
        let mut slot = sequence.clone();
        slot.projection.push(PlaceElem::index(self.index));
        slot
    }

    /// Read the element `sequence` holds at the index into a temp of the
    /// element type, the caller releasing it.
    fn read_element(&self, ctx: &mut LoweringContext, sequence: &Place, span: Span) -> Local {
        let element = ctx.push_temp(self.element_ty.clone(), span);
        assign(
            ctx,
            element,
            Rvalue::Use(Operand::Copy(self.slot(sequence))),
            span,
        );
        element
    }

    /// Render the element `sequence` holds at the index and append it.
    fn append_element(
        &self,
        ctx: &mut LoweringContext,
        sequence: &Place,
        span: Span,
    ) -> Result<(), LoweringError> {
        let element = self.read_element(ctx, sequence, span);
        let kind = self.element_ty.kind.clone();
        self.append_rendered(ctx, &kind, Operand::Copy(Place::new(element)), span)?;
        ctx.emit_temp_drop(element, self.watermark, span);
        Ok(())
    }

    fn append_int(
        &self,
        ctx: &mut LoweringContext,
        value: Local,
        span: Span,
    ) -> Result<(), LoweringError> {
        self.append_rendered(ctx, &TypeKind::Int, Operand::Copy(Place::new(value)), span)
    }

    fn append_rendered(
        &self,
        ctx: &mut LoweringContext,
        kind: &TypeKind,
        value: Operand,
        span: Span,
    ) -> Result<(), LoweringError> {
        let rendered = (self.render_element)(ctx, kind, value, span)?;
        append_in_place(ctx, self.note, rendered, span);
        ctx.emit_temp_drop(rendered, self.watermark, span);
        Ok(())
    }

    fn append_text(&self, ctx: &mut LoweringContext, text: &str, span: Span) {
        let piece = emit_string_literal(ctx, text, span);
        append_in_place(ctx, self.note, piece, span);
        ctx.emit_temp_drop(piece, self.watermark, span);
    }

    /// A boolean temp holding `index < length`.
    fn index_below(&self, ctx: &mut LoweringContext, length: Local, span: Span) -> Local {
        self.boolean(ctx, BinOp::Lt, self.index, length, span)
    }

    /// A boolean temp holding whether both sides have the same length.
    fn lengths_equal(&self, ctx: &mut LoweringContext, span: Span) -> Local {
        self.boolean(
            ctx,
            BinOp::Eq,
            self.expected_length,
            self.actual_length,
            span,
        )
    }

    fn boolean(
        &self,
        ctx: &mut LoweringContext,
        op: BinOp,
        left: Local,
        right: Local,
        span: Span,
    ) -> Local {
        let result = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);
        let test = Rvalue::BinaryOp(
            op,
            Box::new(Operand::Copy(Place::new(left))),
            Box::new(Operand::Copy(Place::new(right))),
        );
        assign(ctx, result, test, span);
        result
    }

    fn advance(&self, ctx: &mut LoweringContext, span: Span) {
        let next = Rvalue::BinaryOp(
            BinOp::Add,
            Box::new(Operand::Copy(Place::new(self.index))),
            Box::new(int_constant(1, span)),
        );
        assign(ctx, self.index, next, span);
    }
}
