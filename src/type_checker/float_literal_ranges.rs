// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A float literal must fit the float width it is finally stored at.
//!
//! A finite number past the largest `f32` rounds to infinity where it is
//! stored as an `f32`. A number written in the source never asks for that, so
//! the literal is refused, as an integer literal past its type is. Infinity
//! written on purpose is a value: `INF` is infinite already, and a literal a
//! cast reads (`1.0e300 as f32`) is the cast's to convert, which gives
//! infinity as the host's conversion does.
//!
//! The width is known only once the place the literal is written into has
//! recorded it, so a literal is held and judged once the bodies are checked.
//! Device code holds every float in 32 bits, whatever the source names, so a
//! literal there is judged against `f32` and refused naming the device.

use std::rc::Rc;

use crate::ast::gpu_wire::{device_scalar, DeviceScalar};
use crate::ast::literal::{is_past_f32, Literal};
use crate::ast::types::TypeKind;
use crate::ast::{Expression, ExpressionKind, UnaryOp};
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::context::Context;
use crate::type_checker::held_sources::SourceOverride;
use crate::type_checker::TypeChecker;

/// A float literal past the largest `f32`, held until its width is final.
#[derive(Debug)]
pub(crate) struct HeldFloatLiteral {
    expr_id: usize,
    value: f64,
    span: Span,
    /// Whether the literal is written in device code, where every float is
    /// held in 32 bits.
    on_device: bool,
    /// The imported module's source the literal is written in; `None` for the
    /// program's.
    source: Option<Rc<SourceOverride>>,
}

/// Whether a float of width `kind` holds `value` without rounding it to
/// infinity. Only an `f32` can fail to: `float` and `f64` hold every finite
/// `f64`, and an infinity is held by every float width.
pub(crate) fn float_width_holds(kind: &TypeKind, value: f64) -> bool {
    !(matches!(kind, TypeKind::F32) && is_past_f32(value))
}

/// The largest finite `f32`, as the diagnostics spell it.
fn largest_f32() -> String {
    format!("{:e}", f32::MAX)
}

impl TypeChecker {
    /// Holds a float literal past the largest `f32` until the width it is
    /// written into is recorded. Every other literal fits every float width.
    pub(crate) fn hold_float_literal_range(
        &mut self,
        lit: &Literal,
        expr_id: usize,
        span: Span,
        context: &Context,
    ) {
        let Literal::Float(float) = lit else {
            return;
        };
        let value = float.value();
        if !is_past_f32(value) {
            return;
        }
        let source =
            (self.held_literal_sources).share(self.modules.current_source_override.as_ref());
        self.held_float_literals.push(HeldFloatLiteral {
            expr_id,
            value,
            span,
            on_device: context.is_device_code(),
            source,
        });
    }

    /// Releases the literal a cast reads, held by
    /// [`Self::hold_float_literal_range`]: converting it is the cast's
    /// business, and an explicit narrowing to infinity is written on purpose.
    pub(crate) fn release_cast_float_literal(&mut self, value: &Expression) {
        let literal =
            if let ExpressionKind::Unary(UnaryOp::Negate | UnaryOp::Plus, operand) = &value.node {
                operand.as_ref()
            } else {
                value
            };
        let is_held =
            (self.held_float_literals.last()).is_some_and(|held| held.expr_id == literal.id);
        if is_held {
            self.held_float_literals.pop();
        }
    }

    /// Reports every held float literal whose finally recorded width is
    /// `f32`, or that device code holds in 32 bits.
    pub(crate) fn report_float_literal_ranges(&mut self) {
        for held in std::mem::take(&mut self.held_float_literals) {
            let recorded = (self.type_table.types.get(&held.expr_id))
                .map_or(TypeKind::Float, |ty| ty.kind.clone());
            self.report_in_source(held.source.as_deref(), |this| {
                this.refuse_float_past_width(held.value, &recorded, held.on_device, held.span);
            });
        }
    }

    /// Reports the float `value` the source writes at `span` when the width
    /// `stored` it takes there rounds it to infinity: an `f32`, or any float
    /// `on_device` code holds in 32 bits.
    pub(crate) fn refuse_float_past_width(
        &mut self,
        value: f64,
        stored: &TypeKind,
        on_device: bool,
        span: Span,
    ) {
        if !is_past_f32(value) {
            return;
        }
        if on_device {
            if device_scalar(stored) == Some(DeviceScalar::F32) {
                self.refuse_device_float(value, span);
            }
        } else if matches!(stored, TypeKind::F32) {
            self.refuse_f32_literal(value, span);
        }
    }

    fn refuse_f32_literal(&mut self, value: f64, span: Span) {
        let max = largest_f32();
        self.report_error_with_help(
            DiagnosticCode::TypFloatLiteralOutOfRange,
            format!(
                "Float literal {:e} is out of range for f32 (largest {max}): stored as an f32 \
                 it would be infinity",
                value.abs()
            ),
            span,
            "declare the value `float`, which holds it; if infinity is meant, write `INF` or \
             narrow it explicitly with `as f32`"
                .to_string(),
        );
    }

    fn refuse_device_float(&mut self, value: f64, span: Span) {
        let max = largest_f32();
        self.report_error_with_help(
            DiagnosticCode::TarGpuValueOutOfRange,
            format!(
                "device code holds every float in 32 bits, where {:e} exceeds the f32 range \
                 [-{max}, {max}] and would be infinity",
                value.abs()
            ),
            span,
            "Keep this value within that range, write `INF` if infinity is meant, or compute \
             with it on the host and pass the kernel the result."
                .to_string(),
        );
    }
}
