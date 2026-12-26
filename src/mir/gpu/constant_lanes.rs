// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The number constants device code holds, checked against the lanes the
//! device holds them in.
//!
//! The shader spells a constant as the number it is, so a 64-bit integer the
//! device holds in a 32-bit lane must fit that lane: one outside it is a
//! shader the device refuses to compile. That covers a number written in the
//! body, one read from a `const`, every element of a constant table, and a
//! float written in the body and cast to such an integer, at the number the
//! host's saturating conversion makes of it (`3.0e9 as int`). A
//! `const` array a `forall` body reads, and a `let` it captures, are refused
//! first by the type checker, which names the binding. A number is judged
//! here, where a cast of it is known; and a function is known to run on the
//! device only once the kernels calling it are found, so every device body, a
//! kernel's and each helper's, is checked.
//!
//! The device holds every float but an `f16` in 32 bits, an `f64` a function
//! names included, so a finite float constant past the largest `f32` would be
//! infinity there while the host keeps the number: it is refused the same way,
//! as a scalar and as an element of a table. Infinity itself is a value the
//! device holds, and a float constant cast to a float (`1.0e300 as f32`) is the
//! cast's narrowing, which gives infinity as the host's does.
//!
//! A `match` arm naming a number is a case of a switch, which the shader
//! compares with the number it names: that number must fit the lane the
//! matched value is held in, as a constant it is compared with must.

use crate::ast::gpu_wire::{
    device_scalar, first_element_outside_lane, float_cast_outside_lane, LaneOverflow,
};
use crate::ast::literal::{is_past_f32, IntegerLiteral, Literal};
use crate::ast::types::{integer_sign_and_bits, TypeKind};
use crate::diagnostics::DiagnosticCode;
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::error::SourceId;
use crate::mir::place_type::PlaceTypes;
use crate::mir::symbol::Symbol;
use crate::mir::visitor::Visitor;
use crate::mir::{
    BasicBlock, Body, Constant, ConstantLeaf, ConstantTable, Discriminant, Operand, Rvalue,
    Statement, StatementKind, TerminatorKind,
};

/// Refuses the program when a device body among `bodies` holds an integer
/// constant its device lane cannot hold. The refusal is rendered against the
/// file its body was read from: `module_file` gives the path and text of an
/// imported one, and `None` for the program's own.
pub fn refuse_constants_outside_lanes(
    bodies: &[(Symbol, Body)],
    module_file: impl Fn(SourceId) -> Option<(String, String)>,
) -> Result<(), LoweringError> {
    (bodies.iter())
        .filter(|(_, body)| body.is_gpu())
        .try_for_each(|(symbol, body)| {
            let mut check = LaneCheck {
                symbol,
                refusal: None,
            };
            check.visit_body(body);
            check.check_switch_cases(body);
            check.refusal.map_or(Ok(()), |refusal| {
                Err(refusal.in_source(body.source.and_then(&module_file)))
            })
        })
}

/// The walk over the device body `symbol` names, keeping the refusal of the
/// first constant its lane cannot hold.
struct LaneCheck<'a> {
    symbol: &'a Symbol,
    refusal: Option<LoweringError>,
}

impl Visitor for LaneCheck<'_> {
    /// A statement that assigns is the only kind holding a constant; a table it
    /// reads is refused at the statement, having no span of its own.
    fn visit_statement(&mut self, block: BasicBlock, statement: &Statement) {
        if let StatementKind::Assign(place, rvalue) | StatementKind::Reassign(place, rvalue) =
            &statement.kind
        {
            if let Some((constant, target)) = cast_constant(rvalue) {
                self.check_cast(constant, target);
                return;
            }
            self.visit_assign(block, place, rvalue);
            if let Rvalue::ConstantTable(table) = rvalue {
                self.check_table(table, statement.span);
            }
        }
    }

    fn visit_constant(&mut self, constant: &Constant, _block: BasicBlock) {
        self.check_constant(constant, &constant.ty.kind);
    }
}

impl LaneCheck<'_> {
    /// Refuses `constant` when the lane a 64-bit `kind` is held in cannot hold
    /// it.
    fn check_constant(&mut self, constant: &Constant, kind: &TypeKind) {
        if self.refusal.is_some() {
            return;
        }
        self.refusal = first_element_outside_lane(kind, [&constant.literal])
            .map(|overflow| constant_refusal(self.symbol, overflow, constant.span))
            .or_else(|| {
                first_float_past_f32(kind, [&constant.literal])
                    .map(|(_, value)| float_refusal(self.symbol, value, constant.span))
            });
    }

    /// Checks a constant cast to `target` where it is written.
    ///
    /// The shader writes an integer the target's lane holds straight into it
    /// (`u32(2246822519)`), so the lane of its own type never holds it. Any
    /// other is converted from its own lane, which must hold it, and the
    /// conversion keeps the low 32 bits: what the host computes for a target of
    /// 32 bits or fewer, and a different number for a 64-bit one.
    ///
    /// A float is converted as the host converts it, saturating at the
    /// target's bounds, and the number that gives must fit the target's lane.
    fn check_cast(&mut self, constant: &Constant, target: &TypeKind) {
        if let Literal::Float(float) = &constant.literal {
            if self.refusal.is_none() && !is_held_in_f32(target) {
                self.refusal = float_cast_outside_lane(target, float.value())
                    .map(|overflow| constant_refusal(self.symbol, overflow, constant.span));
            }
            return;
        }
        let written_into_target = device_scalar(target)
            .zip(constant.integer())
            .is_some_and(|(lane, value)| lane.takes_integer(value));
        if !written_into_target {
            self.check_constant(constant, &constant.ty.kind);
            self.check_constant(constant, target);
        }
    }

    /// Checks the cases of every switch in `body` against the lane its
    /// matched value is held in. A case has no span of its own, so it is
    /// refused at its switch.
    fn check_switch_cases(&mut self, body: &Body) {
        let types = PlaceTypes::of(body);
        for terminator in (body.basic_blocks.iter()).filter_map(|data| data.terminator.as_ref()) {
            if self.refusal.is_some() {
                return;
            }
            if let TerminatorKind::SwitchInt { discr, targets, .. } = &terminator.kind {
                if let Some(matched) = types.operand_type(discr) {
                    self.check_cases(&matched.kind, targets, terminator.span);
                }
            }
        }
    }

    /// Refuses a case of a switch on an integer of `kind` that the lane the
    /// integer is held in cannot hold. A case holds its bits at the host
    /// width of `kind`, which is the number the host compares with.
    fn check_cases(&mut self, kind: &TypeKind, targets: &[(Discriminant, BasicBlock)], at: Span) {
        let Some((signed, bits)) = integer_sign_and_bits(kind, false) else {
            return;
        };
        let cases: Vec<Literal> = (targets.iter())
            .map(|(case, _)| Literal::Integer(IntegerLiteral::I128(case.integer(signed, bits))))
            .collect();
        self.refusal = first_element_outside_lane(kind, &cases)
            .map(|overflow| constant_refusal(self.symbol, overflow, at));
    }

    fn check_table(&mut self, table: &ConstantTable, read: Span) {
        if self.refusal.is_some() {
            return;
        }
        self.refusal = element_outside_lane(table)
            .map(|overflow| element_refusal(self.symbol, overflow, read))
            .or_else(|| {
                float_element_past_f32(table)
                    .map(|(index, value)| float_element_refusal(self.symbol, index, value, read))
            });
    }
}

/// The constant `rvalue` casts where it is written, and the type it is cast
/// to.
fn cast_constant(rvalue: &Rvalue) -> Option<(&Constant, &TypeKind)> {
    match rvalue {
        Rvalue::Cast(operand, target) => match operand.as_ref() {
            Operand::Constant(constant) => Some((constant, &target.kind)),
            Operand::Copy(_) | Operand::Move(_) | Operand::Function(_) => None,
        },
        Rvalue::Use(_)
        | Rvalue::Ref(_)
        | Rvalue::Len(_)
        | Rvalue::SameClass(..)
        | Rvalue::BinaryOp(..)
        | Rvalue::UnaryOp(..)
        | Rvalue::GpuIntrinsic(_)
        | Rvalue::MathIntrinsic(..)
        | Rvalue::AtomicOp { .. }
        | Rvalue::Aggregate(..)
        | Rvalue::ConstantTable(_) => None,
    }
}

/// The scalar leaves of `table`. Device code holds no table of strings,
/// tuples or tables, so every leaf of one it reads is a scalar.
fn scalar_leaves(table: &ConstantTable) -> impl Iterator<Item = &Literal> {
    (table.elements.iter()).filter_map(|leaf| match leaf {
        ConstantLeaf::Scalar(literal) => Some(literal),
        ConstantLeaf::String(_) | ConstantLeaf::Table(_) | ConstantLeaf::Tuple(_) => None,
    })
}

/// The first element of `table` its device lane cannot hold.
fn element_outside_lane(table: &ConstantTable) -> Option<LaneOverflow> {
    first_element_outside_lane(table.ty.kind.sequence_element_kind()?, scalar_leaves(table))
}

/// The position and value of the first element of `table` past the largest
/// `f32`, when the device holds its elements in 32 bits.
fn float_element_past_f32(table: &ConstantTable) -> Option<(usize, f64)> {
    first_float_past_f32(table.ty.kind.sequence_element_kind()?, scalar_leaves(table))
}

/// Whether the device holds a float of `kind` in 32 bits: every float but an
/// `f16`. The device has no 64-bit float, so an `f64` a function names is
/// held as an `f32` there, as `float` is.
fn is_held_in_f32(kind: &TypeKind) -> bool {
    matches!(kind, TypeKind::Float | TypeKind::F32 | TypeKind::F64)
}

/// The position and value of the first of `literals`, constants of `kind`,
/// that is a finite float past the largest `f32`, when the device holds
/// `kind` in 32 bits. An infinity is a value it holds.
fn first_float_past_f32<'l>(
    kind: &TypeKind,
    literals: impl IntoIterator<Item = &'l Literal>,
) -> Option<(usize, f64)> {
    if !is_held_in_f32(kind) {
        return None;
    }
    (literals.into_iter().enumerate()).find_map(|(index, literal)| match literal {
        Literal::Float(float) => is_past_f32(float.value()).then_some((index, float.value())),
        Literal::Integer(_)
        | Literal::String(_)
        | Literal::Boolean(_)
        | Literal::Identifier(_)
        | Literal::Regex(_)
        | Literal::None => None,
    })
}

/// The bounds of a finite `f32`, as the refusals spell them.
fn f32_range() -> String {
    format!("[{:e}, {:e}]", f32::MIN, f32::MAX)
}

/// The repair offered for a float constant past the largest `f32`.
fn float_repair() -> String {
    "Keep this value within that range, write `INF` if infinity is meant, or compute with it \
     on the host and pass the kernel the result."
        .to_string()
}

/// The refusal of a float constant past the largest `f32`, written in, or read
/// by, the body of `symbol`.
fn float_refusal(symbol: &Symbol, value: f64, span: Span) -> LoweringError {
    LoweringError::coded(
        DiagnosticCode::TarGpuValueOutOfRange,
        format!(
            "{} runs on the device, which holds every float in 32 bits, where {value:e} \
             exceeds the f32 range {} and would be infinity",
            symbol.written(),
            f32_range()
        ),
        span,
        Some(float_repair()),
    )
}

/// The refusal of a float element past the largest `f32` of a table the body
/// of `symbol` reads.
fn float_element_refusal(symbol: &Symbol, index: usize, value: f64, span: Span) -> LoweringError {
    LoweringError::coded(
        DiagnosticCode::TarGpuValueOutOfRange,
        format!(
            "{} runs on the device, where element {index} of the constant table it reads is \
             {value:e}, which exceeds the f32 range {} the device holds every float in, and \
             would be infinity",
            symbol.written(),
            f32_range()
        ),
        span,
        Some(float_repair()),
    )
}

/// The refusal of a constant written in, or read by, the body of `symbol`.
fn constant_refusal(symbol: &Symbol, overflow: LaneOverflow, span: Span) -> LoweringError {
    let LaneOverflow {
        index: _,
        value,
        lane,
        range: (min, max),
    } = overflow;
    LoweringError::coded(
        DiagnosticCode::TarGpuValueOutOfRange,
        format!(
            "{} runs on the device, where {value} exceeds {} range [{min}, {max}], the 32-bit \
             lane the device holds it in",
            symbol.written(),
            lane.name()
        ),
        span,
        Some(format!(
            "Keep this value within [{min}, {max}], or compute with it on the host and pass the \
             kernel the result."
        )),
    )
}

/// The refusal of an element of a table the body of `symbol` reads.
fn element_refusal(symbol: &Symbol, overflow: LaneOverflow, span: Span) -> LoweringError {
    let LaneOverflow {
        index,
        value,
        lane,
        range: (min, max),
    } = overflow;
    LoweringError::coded(
        DiagnosticCode::TarGpuValueOutOfRange,
        format!(
            "{} runs on the device, where element {index} of the constant table it reads \
             is {value}, which exceeds {} range [{min}, {max}], the 32-bit lane the device \
             holds it in",
            symbol.written(),
            lane.name()
        ),
        span,
        Some(format!(
            "Keep every element of this constant within [{min}, {max}], or read it on the host \
             and pass the kernel the values it needs."
        )),
    )
}
