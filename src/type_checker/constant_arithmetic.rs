// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Integer arithmetic on values known at compile time, judged at the type
//! each operation computes at.
//!
//! The program computes `(A + B) / 2` one operation at a time, each at the
//! type the checker gave it, and stops at the first result that type cannot
//! hold. When every operand of an operation (`+`, `-`, `*`, `/`, `%`, or a
//! negation) is a compile-time value the
//! compiler knows that result, so an overflow is refused where it is written
//! instead of stopping the run. A fold gives the value the program computes
//! or none: an operation whose result leaves its type has no value, so the
//! arithmetic around it does not fold either, and `(A + B) / 2` is never the
//! 3500000000 the mathematical values would give at `u32`.
//!
//! An operation is judged once the bodies are checked, against the type
//! finally recorded for it: arithmetic written only from literals takes the
//! width of the place it is used, which is known only then. In kernel code
//! `int` is the device's 32-bit lane.

use std::rc::Rc;

use crate::ast::formatter::helpers::binary_operator;
use crate::ast::operator::{BinaryOp, UnaryOp};
use crate::ast::types::{integer_sign_and_bits, TypeKind};
use crate::ast::{Expression, ExpressionKind};
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::context::Context;
use crate::type_checker::expressions::binary::is_arithmetic_op;
use crate::type_checker::held_sources::SourceOverride;
use crate::type_checker::utils::checked_integer_arithmetic;
use crate::type_checker::TypeChecker;

/// An integer operation applied to compile-time values.
#[derive(Debug, Clone, Copy)]
enum ConstantOperation {
    Binary(BinaryOp, i128, i128),
    Negation(i128),
}

/// An integer operation whose operands are all compile-time values, held
/// until the type finally recorded for it is known.
#[derive(Debug)]
pub(crate) struct HeldConstantArithmetic {
    /// The operation, so its finally-recorded type can be looked up.
    expr_id: usize,
    operation: ConstantOperation,
    span: Span,
    /// Whether the operation is in kernel code, where `int` is 32 bits.
    on_device: bool,
    /// The imported module's source the operation is written in; `None` for
    /// the program's.
    source: Option<Rc<SourceOverride>>,
}

impl TypeChecker {
    /// Holds the integer operation `left op right` at `expr_id` for
    /// [`Self::report_constant_overflows`] when both operands are values
    /// known at compile time.
    pub(crate) fn hold_constant_arithmetic(
        &mut self,
        expr_id: usize,
        (left, op, right): (&Expression, &BinaryOp, &Expression),
        span: Span,
        context: &Context,
    ) {
        if !is_arithmetic_op(op) {
            return;
        }
        let on_device = context.is_device_code();
        let Some(left_value) = self.integer_within_types(left, on_device, context) else {
            return;
        };
        let Some(right_value) = self.integer_within_types(right, on_device, context) else {
            return;
        };
        let operation = ConstantOperation::Binary(*op, left_value, right_value);
        self.hold_constant_operation(expr_id, operation, span, on_device);
    }

    /// Holds the negation `-operand` at `expr_id` for
    /// [`Self::report_constant_overflows`] when `operand` is a value known at
    /// compile time. A negated literal is a number written with its sign, and
    /// its range is the literal's to judge.
    pub(crate) fn hold_constant_negation(
        &mut self,
        expr_id: usize,
        operand: &Expression,
        span: Span,
        context: &Context,
    ) {
        if matches!(operand.node, ExpressionKind::Literal(_)) {
            return;
        }
        let on_device = context.is_device_code();
        let Some(value) = self.integer_within_types(operand, on_device, context) else {
            return;
        };
        let operation = ConstantOperation::Negation(value);
        self.hold_constant_operation(expr_id, operation, span, on_device);
    }

    fn hold_constant_operation(
        &mut self,
        expr_id: usize,
        operation: ConstantOperation,
        span: Span,
        on_device: bool,
    ) {
        let source =
            (self.held_literal_sources).share(self.modules.current_source_override.as_ref());
        self.held_constant_arithmetic.push(HeldConstantArithmetic {
            expr_id,
            operation,
            span,
            on_device,
            source,
        });
    }

    /// Reports every held operation whose result the type finally recorded
    /// for it cannot hold.
    pub(crate) fn report_constant_overflows(&mut self) {
        for held in std::mem::take(&mut self.held_constant_arithmetic) {
            let Some((value, width)) = self.overflow_of(&held) else {
                continue;
            };
            let (message, help) = overflow_refusal(&held, value, &width);
            self.report_in_source(held.source.as_deref(), |this| {
                this.report_error_with_help(
                    DiagnosticCode::TypConstEvalArithmetic,
                    message,
                    held.span,
                    help,
                );
            });
        }
    }

    /// The value that leaves the width `held` computes at (its result, or the
    /// quotient a remainder is computed by; `None` past `i128`) and that
    /// width; `None` when the operation stays inside it, or is not this
    /// refusal's to judge.
    fn overflow_of(
        &self,
        held: &HeldConstantArithmetic,
    ) -> Option<(Option<i128>, ArithmeticWidth)> {
        let kind = &self.type_table.types.get(&held.expr_id)?.kind;
        let width = ArithmeticWidth::of(kind, held.on_device)?;
        let leaving = match held.operation {
            ConstantOperation::Binary(op, l, r) => binary_overflow(op, l, r, &width)?,
            ConstantOperation::Negation(value) => negation_overflow(value, &width)?,
        };
        Some((leaving, width))
    }

    /// The value the integer `expr` folds to when every operation in it is
    /// computed at the type the checker recorded for it, as the program
    /// computes it; `None` when some operation's result leaves its type, or
    /// when `expr` has no compile-time value.
    pub(crate) fn integer_within_types(
        &self,
        expr: &Expression,
        on_device: bool,
        context: &Context,
    ) -> Option<i128> {
        if let ExpressionKind::Binary(left, op, right) = &expr.node {
            if is_arithmetic_op(op) {
                let left = self.integer_within_types(left, on_device, context)?;
                let right = self.integer_within_types(right, on_device, context)?;
                return result_within(*op, left, right, |v| {
                    self.holds_at_recorded_type(expr.id, v, on_device)
                });
            }
        }
        let value = if let ExpressionKind::Unary(UnaryOp::Negate, operand) = &expr.node {
            // A negated literal is folded from the literal itself, which is
            // how the least `i128` is written.
            if matches!(operand.node, ExpressionKind::Literal(_)) {
                return Self::try_eval_const_int_with_context(expr, context);
            }
            (self.integer_within_types(operand, on_device, context)?).checked_neg()?
        } else if let ExpressionKind::Unary(UnaryOp::Plus, operand) = &expr.node {
            self.integer_within_types(operand, on_device, context)?
        } else if let ExpressionKind::Cast(operand, _) = &expr.node {
            // A cast to an integer type that keeps its operand's value folds;
            // one that would truncate or wrap is the program's to compute.
            if !self.has_integer_type(expr.id) {
                return None;
            }
            self.integer_within_types(operand, on_device, context)?
        } else {
            return Self::try_eval_const_int_with_context(expr, context);
        };
        self.holds_at_recorded_type(expr.id, value, on_device)
            .then_some(value)
    }

    /// Whether `expr` is an operation [`Self::report_constant_overflows`]
    /// refuses: one held because every operand is a compile-time value
    /// inside its type, whose result leaves the type it computes at. A zero
    /// divisor is not this refusal's to judge.
    pub(crate) fn refused_as_overflow(&self, expr: &Expression, context: &Context) -> bool {
        let on_device = context.is_device_code();
        let within = |operand: &Expression| self.integer_within_types(operand, on_device, context);
        let held = if let ExpressionKind::Binary(left, op, right) = &expr.node {
            is_arithmetic_op(op)
                && within(left).is_some()
                && within(right).is_some_and(|divisor| {
                    divisor != 0 || !matches!(op, BinaryOp::Div | BinaryOp::Mod)
                })
        } else if let ExpressionKind::Unary(UnaryOp::Negate, operand) = &expr.node {
            !matches!(operand.node, ExpressionKind::Literal(_)) && within(operand).is_some()
        } else {
            false
        };
        held && within(expr).is_none()
    }

    fn has_integer_type(&self, expr_id: usize) -> bool {
        (self.type_table.types.get(&expr_id))
            .is_some_and(|ty| ArithmeticWidth::of(&ty.kind, false).is_some())
    }

    /// Whether the type recorded for `expr_id` holds `value`. An expression
    /// with no recorded integer type bounds nothing.
    fn holds_at_recorded_type(&self, expr_id: usize, value: i128, on_device: bool) -> bool {
        (self.type_table.types.get(&expr_id))
            .and_then(|ty| ArithmeticWidth::of(&ty.kind, on_device))
            .is_none_or(|width| width.holds(value))
    }
}

/// The integer type an operation computes at, with its range.
struct ArithmeticWidth {
    name: String,
    bits: u32,
    min: i128,
    /// `None` for `u128`, whose maximum an `i128` cannot hold.
    max: Option<i128>,
    /// Whether the operation is in kernel code, where `int` is 32 bits and
    /// no integer is wider.
    on_device: bool,
}

impl ArithmeticWidth {
    /// The width `kind` computes at, in kernel code when `on_device`; `None`
    /// for a type that is not an integer.
    fn of(kind: &TypeKind, on_device: bool) -> Option<Self> {
        let (signed, bits) = integer_sign_and_bits(kind, on_device)?;
        let positive = i128::MAX >> (128 - bits);
        let (min, max) = if signed {
            (!positive, Some(positive))
        } else {
            (0, (bits < 128).then_some((positive << 1) | 1))
        };
        Some(Self {
            name: crate::type_checker::diagnostics::spelled_kind(kind),
            bits,
            min,
            max,
            on_device,
        })
    }

    fn holds(&self, value: i128) -> bool {
        value >= self.min && self.max.is_none_or(|max| value <= max)
    }

    /// The range as the refusal states it, naming the device's 32 bits where
    /// they are what bounds `int`.
    fn range(&self) -> String {
        let max = self
            .max
            .map_or_else(|| u128::MAX.to_string(), |max| max.to_string());
        let lane = if self.on_device && self.name == "int" {
            ", 32 bits on a GPU"
        } else {
            ""
        };
        format!("{} to {max}{lane}", self.min)
    }

    /// A type wider than this one that holds `value`, to compute at: `int`,
    /// else `i128`. `None` when there is none: past 128 bits, or past 32 on a
    /// GPU, which has no wider integer.
    fn wider_holding(&self, value: Option<i128>) -> Option<&'static str> {
        let int_bits = if self.on_device { 32 } else { 64 };
        let int_holds = value.is_some_and(|value| {
            if self.on_device {
                i32::try_from(value).is_ok()
            } else {
                i64::try_from(value).is_ok()
            }
        });
        if self.bits < int_bits && int_holds {
            Some("int")
        } else if !self.on_device && self.bits < 128 && value.is_some() {
            Some("i128")
        } else {
            None
        }
    }
}

/// The value of `l op r` that leaves `width` (`None` past `i128`), or `None`
/// when the operation stays inside it or is not this refusal's to judge: an
/// operand `width` cannot hold is refused where it is written (a literal out
/// of range, or an operation that already overflowed), and a zero divisor
/// has its own refusal.
fn binary_overflow(
    op: BinaryOp,
    l: i128,
    r: i128,
    width: &ArithmeticWidth,
) -> Option<Option<i128>> {
    let by_zero = matches!(op, BinaryOp::Div | BinaryOp::Mod) && r == 0;
    if by_zero || !width.holds(l) || !width.holds(r) {
        return None;
    }
    if result_within(op, l, r, |v| width.holds(v)).is_some() {
        return None;
    }
    Some(if op == BinaryOp::Mod {
        l.checked_div(r)
    } else {
        checked_integer_arithmetic(op, l, r)
    })
}

/// The value of `-value` that leaves `width`, or `None` when it stays inside
/// it or `value` is itself outside it, refused where it is written.
fn negation_overflow(value: i128, width: &ArithmeticWidth) -> Option<Option<i128>> {
    if !width.holds(value) {
        return None;
    }
    let negated = value.checked_neg();
    (!negated.is_some_and(|v| width.holds(v))).then_some(negated)
}

/// `l op r` for an integer arithmetic `op`, when `holds` accepts it; `None`
/// when it does not, or when the operation has no value. A remainder is
/// computed by the division, so it overflows where the quotient does, as
/// `MIN % -1` does at run time.
fn result_within(op: BinaryOp, l: i128, r: i128, holds: impl Fn(i128) -> bool) -> Option<i128> {
    let value = checked_integer_arithmetic(op, l, r)?;
    let quotient_holds = op != BinaryOp::Mod || l.checked_div(r).is_some_and(&holds);
    (quotient_holds && holds(value)).then_some(value)
}

/// The message and help refusing `held`, where `value` is what leaves
/// `width`: its result, or for a remainder the quotient (`None` past
/// `i128`).
fn overflow_refusal(
    held: &HeldConstantArithmetic,
    value: Option<i128>,
    width: &ArithmeticWidth,
) -> (String, String) {
    let computed = match (held.operation, value) {
        (ConstantOperation::Binary(BinaryOp::Mod, l, r), Some(q)) => {
            format!("{l} % {r} divides {l} by {r}, and the quotient {q} is")
        }
        (ConstantOperation::Binary(BinaryOp::Mod, l, r), None) => {
            format!("{l} % {r} divides {l} by {r}, and the quotient is")
        }
        (ConstantOperation::Binary(op, l, r), Some(v)) => {
            format!("{l} {} {r} is {v},", binary_operator(op))
        }
        (ConstantOperation::Binary(op, l, r), None) => {
            format!("{l} {} {r} is", binary_operator(op))
        }
        (ConstantOperation::Negation(operand), Some(v)) => format!("-({operand}) is {v},"),
        (ConstantOperation::Negation(operand), None) => format!("-({operand}) is"),
    };
    let message = format!(
        "integer overflow: {computed} outside {} ({})",
        width.name,
        width.range()
    );
    let stay_inside = format!(
        "change the arithmetic so every step stays inside {}",
        width.name
    );
    let help = match width.wider_holding(value) {
        Some(wider) => format!(
            "every operand is known at compile time, so the program would stop here; \
             compute at a wider type by converting each operand with `as {wider}`, or {stay_inside}"
        ),
        None => format!(
            "every operand is known at compile time, so the program would stop here; \
             {stay_inside}"
        ),
    };
    (message, help)
}
