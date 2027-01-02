// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Expression type inference for the type checker.
//!
//! This module implements type inference for all expression kinds in Miri.
//! The main entry point is [`TypeChecker::infer_expression`], which dispatches
//! to specialized inference methods based on the expression kind.
//!
//! # Supported Expressions
//!
//! ## Literals
//! - Integer, float, string, boolean, and none literals
//!
//! ## Operators
//! - Binary: arithmetic (`+`, `-`, `*`, `/`, `%`), comparison (`<`, `>`, `==`, etc.)
//! - Logical: `and`, `or`
//! - Unary: `-`, `+`, `not`, `~`, `await`
//!
//! ## Collections
//! - Lists: `[1, 2, 3]` → `List<int>`
//! - Maps: `{"a": 1}` → `Map<string, int>`
//! - Sets: `{1, 2, 3}` → `Set<int>`
//! - Tuples: `(1, "a")` → `(int, string)`
//! - Ranges: `1..10` → `Range<int>`
//!
//! ## Access
//! - Member access: `obj.field`
//! - Index access: `list[0]`, `map["key"]`
//!
//! ## Functions
//! - Function calls with generic type inference
//! - Lambda expressions with type inference
//! - Method calls on objects
//!
//! ## Control Flow
//! - Conditional expressions: `x if cond else y`
//! - Match expressions with pattern matching
//!
//! ## Types
//! - Struct instantiation: `Point { x: 1, y: 2 }`
//! - Enum variant construction: `Ok(value)`, `Err(error)`
//! - Generic type instantiation

use crate::ast::factory as ast_factory;
use crate::ast::place_path::{path_root, path_root_name};
use crate::ast::types::{Type, TypeKind, ORDERING_TRAIT_NAME};
use crate::ast::MemberVisibility;
use crate::ast::*;
use crate::diagnostics::repair::ConcatPart;
use crate::diagnostics::DiagnosticCode;
use crate::diagnostics::RepairRequest;
use crate::error::syntax::Span;
use crate::type_checker::binding_refinement::PlaceUse;
use crate::type_checker::body_writes::constant_copy_help;
use crate::type_checker::call_instantiation::holds_an_inference_slot;
use crate::type_checker::context::{Context, TypeDefinition};
use crate::type_checker::diagnostics::spelled;
use crate::type_checker::instantiation_requirements::WrittenLiterals;
use crate::type_checker::int_literals::{integer_fits_width, is_integer_width, literal_fits_width};
use crate::type_checker::operators::{
    missing_range_ordering_message, RangeMembershipRefusal, Uncomparable,
};
use crate::type_checker::place_reads::{steps_below, value_spelling};
use crate::type_checker::statements::script_bindings::ScriptBindingUse;
use crate::type_checker::type_mismatch::{MismatchExtras, TypeSides};
use crate::type_checker::writable_places::{ImmutableBinding, Refusal};
use crate::type_checker::TypeChecker;

/// True for the numeric arithmetic operators (`+`, `-`, `*`, `/`, `%`) — the
/// operators over which an `f16` operand narrows a bare float literal.
pub(crate) fn is_arithmetic_op(op: &BinaryOp) -> bool {
    matches!(
        op,
        BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod
    )
}

/// True for the operators a generic body admits on a parameter operand and
/// leaves each instantiation to judge at the types it binds: arithmetic and
/// comparison.
fn is_deferred_to_instantiation(op: &BinaryOp) -> bool {
    is_arithmetic_op(op)
        || matches!(op, BinaryOp::Equal | BinaryOp::NotEqual)
        || crate::type_checker::operators::is_ordering_op(op)
}

/// True for a member a caller outside the type can read.
fn is_readable_member(visibility: &MemberVisibility) -> bool {
    match visibility {
        MemberVisibility::Public => true,
        MemberVisibility::Protected | MemberVisibility::Private => false,
    }
}

/// The name an operand is written under, when it is written as a plain name.
fn identifier_name(expr: &Expression) -> Option<&str> {
    let ExpressionKind::Identifier(name, _) = &expr.node else {
        return None;
    };
    Some(name.as_str())
}

impl TypeChecker {
    /// Infers the type of a binary operation.
    ///
    /// Checks compatibility of operands and determines the result type.
    /// The type a literal operand takes beside `other`, the other operand's
    /// type: a whole-number literal next to a 64-bit-or-wider integer takes
    /// that integer's width, so `big == 170141183460469231731687303715884105727`
    /// compares at `i128` rather than refusing the literal for the default
    /// `int`. Anything else keeps the type it was inferred at.
    fn literal_operand_at_width(
        &mut self,
        operand: &Expression,
        inferred: &Type,
        other: &Type,
        context: &Context,
    ) -> Type {
        let takes_integer_width = matches!(
            other.kind,
            TypeKind::I64 | TypeKind::U64 | TypeKind::I128 | TypeKind::U128
        );
        // A negative literal beside an unsigned operand keeps its own type: the
        // comparison is then made between the two numbers (`u64::MAX > -1`),
        // not between the literal wrapped into the unsigned range.
        let negated = matches!(operand.node, ExpressionKind::Unary(UnaryOp::Negate, _));
        let unsigned_other = matches!(other.kind, TypeKind::U64 | TypeKind::U128);
        if takes_integer_width && !(negated && unsigned_other) {
            if let Some(widened) = self.widen_int_literals(operand, other, inferred, context) {
                return widened;
            }
        }
        inferred.clone()
    }

    /// The operand types of a numeric operator, once a number written in the
    /// source on one side has taken the other side's type.
    ///
    /// A literal, or a `const` or `let` bound to one without a type, has no width of its
    /// own, so `small + 1` stays an `i8` and `i < LIMIT` compares at `i`'s type.
    /// Two values of different numeric types are left as they are: the
    /// operator's check computes them at a type that holds both, or refuses
    /// them when none does.
    fn operands_at_one_width(
        &mut self,
        (left, left_ty): (&Expression, Type),
        op: &BinaryOp,
        (right, right_ty): (&Expression, Type),
        context: &Context,
    ) -> (Type, Type) {
        let numeric_op = is_arithmetic_op(op)
            || crate::type_checker::operators::is_ordering_op(op)
            || matches!(
                op,
                BinaryOp::Equal
                    | BinaryOp::NotEqual
                    | BinaryOp::BitwiseAnd
                    | BinaryOp::BitwiseOr
                    | BinaryOp::BitwiseXor
            );
        let both_numbers = crate::ast::types::scalar_width(&left_ty.kind).is_some()
            && crate::ast::types::scalar_width(&right_ty.kind).is_some()
            && !matches!(left_ty.kind, TypeKind::Boolean)
            && !matches!(right_ty.kind, TypeKind::Boolean);
        let same_family = Self::is_float_kind(&left_ty.kind) == Self::is_float_kind(&right_ty.kind);
        if !numeric_op || !both_numbers || !same_family || left_ty.kind == right_ty.kind {
            return (left_ty, right_ty);
        }
        if let Some(adapted) = self.number_at_width(right, &left_ty, &right_ty, context) {
            return (left_ty, adapted);
        }
        if let Some(adapted) = self.number_at_width(left, &right_ty, &left_ty, context) {
            return (adapted, right_ty);
        }
        (left_ty, right_ty)
    }

    /// The operand types once a generic struct built from numbers written in
    /// the source on one side has taken the other side's type
    /// ([`TypeChecker::construction_at_declared`]): with `place` a
    /// `Vec2<f32>`, `place + Vec2(1.0, 2.0)` adds two `Vec2<f32>`, as
    /// `place.x + 1.0` adds two `f32`. Two operands of one type, and any
    /// other pair, are left as they are.
    fn operands_at_one_construction(
        &mut self,
        (left, left_ty): (&Expression, Type),
        (right, right_ty): (&Expression, Type),
        context: &Context,
    ) -> (Type, Type) {
        if left_ty.kind == right_ty.kind {
            return (left_ty, right_ty);
        }
        if let Some(built) = self.construction_at_declared(right, &left_ty, context) {
            return (left_ty, built);
        }
        if let Some(built) = self.construction_at_declared(left, &right_ty, context) {
            return (built, right_ty);
        }
        (left_ty, right_ty)
    }

    /// The operand types of `==` or `!=` once the operand beside an optional
    /// is built at that optional's type, as it would be stored where the
    /// optional is declared ([`TypeChecker::build_at_declared`]): with `x` an
    /// `i8?`, `x == 5` and `x == Some(5)` compare at `i8?`. Any other
    /// operator, and two operands of one type, are left as they are.
    fn operands_at_compared_optional(
        &mut self,
        (left, left_ty): (&Expression, Type),
        op: &BinaryOp,
        (right, right_ty): (&Expression, Type),
        context: &Context,
    ) -> (Type, Type) {
        if !matches!(op, BinaryOp::Equal | BinaryOp::NotEqual) || left_ty.kind == right_ty.kind {
            return (left_ty, right_ty);
        }
        if matches!(left_ty.kind, TypeKind::Option(_)) {
            if let Some(built) = self.build_at_declared(right, &right_ty, &left_ty, context) {
                return (left_ty, built);
            }
        }
        if matches!(right_ty.kind, TypeKind::Option(_)) {
            if let Some(built) = self.build_at_declared(left, &left_ty, &right_ty, context) {
                return (built, right_ty);
            }
        }
        (left_ty, right_ty)
    }

    /// Whether the number literal `operand` is a value of `width`: a negative
    /// literal is no value of an unsigned type, and a whole number no value of
    /// an integer type too narrow for it. A negated whole number is judged by
    /// the value it writes, so `-128` is an `i8`. A literal that is not keeps
    /// its own type, and the operator compares or computes the two by value.
    pub(crate) fn number_literal_fits(&self, operand: &Expression, width: &Type) -> bool {
        match &operand.node {
            ExpressionKind::Literal(crate::ast::literal::Literal::Integer(value)) => {
                literal_fits_width(value, &width.kind)
            }
            ExpressionKind::Unary(UnaryOp::Negate, inner) => {
                if let ExpressionKind::Literal(crate::ast::literal::Literal::Integer(value)) =
                    &inner.node
                {
                    return value
                        .negated()
                        .is_some_and(|negated| integer_fits_width(negated, &width.kind));
                }
                let unsigned = matches!(
                    width.kind,
                    TypeKind::U8 | TypeKind::U16 | TypeKind::U32 | TypeKind::U64 | TypeKind::U128
                );
                !unsigned && self.number_literal_fits(inner, width)
            }
            ExpressionKind::Unary(UnaryOp::Plus, inner) => self.number_literal_fits(inner, width),
            _ => true,
        }
    }

    /// The type `operand` takes at `width` when it is a number written in the
    /// source — a literal, or a `const` or `let` bound to one without a type whose value
    /// fits `width`, or a conditional or match whose every branch is one —
    /// recorded at that width; `None` for any other operand.
    pub(crate) fn number_at_width(
        &mut self,
        operand: &Expression,
        width: &Type,
        inferred: &Type,
        context: &Context,
    ) -> Option<Type> {
        if let Some(adapted) = self.literal_at_width(operand, width, inferred, context) {
            return Some(adapted);
        }
        if let Some(adapted) = self.source_arithmetic_at_width(operand, width, context) {
            return Some(adapted);
        }
        if let Some(adapted) = self.branches_at_width(operand, width, context) {
            return Some(adapted);
        }
        let ExpressionKind::Identifier(name, _) = &operand.node else {
            return None;
        };
        if !self.binding_fits_width(name, &width.kind, context) {
            return None;
        }
        let adapted = Type::new(width.kind.clone(), operand.span);
        self.type_table.types.insert(operand.id, adapted.clone());
        Some(adapted)
    }

    /// The type `operand` takes where its value is stored at `width`: a
    /// number written in the source takes `width` as it does beside an
    /// operand of that type, and an integer literal `width` cannot hold is
    /// recorded at it all the same, as one written in a declaration is, so
    /// the range check refuses it naming `width` (`-1` stored at a `u64`)
    /// rather than a mismatch naming the `int` it was read at. `None` for an
    /// operand that is no such number.
    pub(crate) fn number_stored_at_width(
        &mut self,
        operand: &Expression,
        width: &Type,
        inferred: &Type,
        context: &Context,
    ) -> Option<Type> {
        if let Some(adapted) = self.number_at_width(operand, width, inferred, context) {
            return Some(adapted);
        }
        if !is_integer_width(&width.kind) || !is_number_literal(operand) {
            return None;
        }
        self.widen_int_literals(operand, width, inferred, context)
    }

    /// The type `operand` takes at `width` when it is a bare number literal,
    /// recorded at that width; `None` for any other operand.
    fn literal_at_width(
        &mut self,
        operand: &Expression,
        width: &Type,
        inferred: &Type,
        context: &Context,
    ) -> Option<Type> {
        if !is_number_literal(operand) || !self.number_literal_fits(operand, width) {
            return None;
        }
        self.widen_int_literals(operand, width, inferred, context)
            .or_else(|| self.narrow_float_literals(operand, width, inferred, context))
    }

    /// The type of `operand`, typed `ty`, once an equality has bound the
    /// generic call it is from `other`, the type of the operand it is compared
    /// with: `x == none_of()` with `x` an `int?` builds `none_of` at `int`,
    /// as storing its result where an `int?` is declared would. An operand
    /// that is no open call, or one compared with another open call, keeps
    /// its type.
    fn bound_by_other_operand(
        &mut self,
        operand: &Expression,
        ty: Type,
        other: &Type,
        context: &Context,
    ) -> Type {
        if !self.open_generic_calls.contains(operand.id)
            || crate::type_checker::call_instantiation::holds_an_inference_slot(other)
        {
            return ty;
        }
        self.bind_open_call_from_expected(operand.id, other, context);
        self.get_type(operand.id).cloned().unwrap_or(ty)
    }

    /// Settle an operand whose type leaves an argument open at the type of
    /// the operand it meets, when that one is bound: the fallback of
    /// `opt ?? {}` is read where the optional's payload is, and `m == {}`
    /// compares two maps of one type.
    fn settle_open_operands(
        &mut self,
        (left, left_ty): (&Expression, &Type),
        op: &BinaryOp,
        (right, right_ty): (&Expression, &Type),
        context: &Context,
    ) {
        let met_by_right = match (op, &left_ty.kind) {
            (BinaryOp::NullCoalesce, TypeKind::Option(payload)) => payload.as_ref(),
            (BinaryOp::Equal | BinaryOp::NotEqual, _) => left_ty,
            _ => return,
        };
        if !self.inference_slots_of(right_ty, context).is_empty() {
            self.settle_value_at(right, met_by_right, context);
            return;
        }
        if self.inference_slots_of(left_ty, context).is_empty() {
            return;
        }
        let met_by_left = if matches!(op, BinaryOp::NullCoalesce) {
            ast_factory::type_option(right_ty.clone())
        } else {
            right_ty.clone()
        };
        self.settle_value_at(left, &met_by_left, context);
    }

    /// The type of `right`, the operand `op` evaluates after `left`. `and`,
    /// `or` and `??` run it only when `left` lets them, so the linear state
    /// it leaves is joined at `left` against the state `left` left, as an
    /// `if` with no `else` joins its one branch.
    fn infer_right_operand(
        &mut self,
        left: &Expression,
        op: &BinaryOp,
        right: &Expression,
        context: &mut Context,
    ) -> Type {
        if !matches!(op, BinaryOp::And | BinaryOp::Or | BinaryOp::NullCoalesce) {
            return self.infer_expression(right, context);
        }
        let skipped = context.snapshot_linear_state();
        let right_ty = self.infer_expression(right, context);
        let ran = context.snapshot_linear_state();
        self.join_linear_branches(vec![skipped, ran], left.span, context);
        right_ty
    }

    pub(crate) fn infer_binary(
        &mut self,
        left: &Expression,
        op: &BinaryOp,
        right: &Expression,
        span: Span,
        context: &mut Context,
    ) -> Type {
        let left_ty = self.infer_expression(left, context);
        let right_ty = self.infer_right_operand(left, op, right, context);
        let (left_ty, right_ty) = if matches!(op, BinaryOp::Equal | BinaryOp::NotEqual) {
            let left_bound = self.bound_by_other_operand(left, left_ty.clone(), &right_ty, context);
            let right_bound = self.bound_by_other_operand(right, right_ty, &left_ty, context);
            (left_bound, right_bound)
        } else {
            (left_ty, right_ty)
        };

        if let Some(error) = self.detect_residency_mismatch(left, op, right, context) {
            self.report_error(DiagnosticCode::TarGpuResidencyViolation, error, span);
            return ast_factory::make_type(TypeKind::Error);
        }

        if matches!(op, BinaryOp::Div | BinaryOp::Mod) && is_zero_expression(right) {
            self.report_error(
                DiagnosticCode::TypConstEvalArithmetic,
                "Division by zero".to_string(),
                right.span,
            );
            return ast_factory::make_type(TypeKind::Error);
        }

        // Suppress cascade: if either operand already has an error type, propagate silently
        if matches!(left_ty.kind, TypeKind::Error) || matches!(right_ty.kind, TypeKind::Error) {
            return ast_factory::make_type(TypeKind::Error);
        }

        let (left_ty, right_ty) =
            self.operands_at_compared_optional((left, left_ty), op, (right, right_ty), context);
        let left_ty = self.literal_operand_at_width(left, &left_ty, &right_ty, context);
        let right_ty = self.literal_operand_at_width(right, &right_ty, &left_ty, context);
        let (left_ty, right_ty) =
            self.operands_at_one_width((left, left_ty), op, (right, right_ty), context);
        let (left_ty, right_ty) =
            self.operands_at_one_construction((left, left_ty), (right, right_ty), context);
        if self.default_names_payload((left, &left_ty), op, (right, &right_ty), context) {
            return right_ty;
        }
        let right_ty = match coalesced_payload(&left_ty, op) {
            Some(payload) => self.coalesce_default_type(right, payload, right_ty, context),
            None => right_ty,
        };

        // A bare float literal defaults to `f32`/`f64`, so `f16_elem * 2.0` would
        // otherwise fail as a scalar-width mismatch. Narrow the literal operand to
        // `f16` (retyping it so MIR/WGSL render the `2.0h` suffix) and keep the
        // result `f16`. Narrowing is literal-only — a genuine `f32` value stays a
        // mismatch, since silently narrowing a runtime value would lose precision.
        if is_arithmetic_op(op) {
            if let Some(narrowed) = self.narrow_f16_float_literal(&left_ty, left, &right_ty, right)
            {
                return narrowed;
            }
        }

        if crate::type_checker::operators::is_ordering_op(op) {
            self.record_ordering_requirement(&left_ty, context);
            self.record_ordering_requirement(&right_ty, context);
        }
        if let Some(element) = self.range_membership_element(op, &right_ty, context) {
            return self.infer_range_membership((&left_ty, &right_ty), &element, span, context);
        }

        if self.refuses_operator_on_trait_value((&left_ty, op, &right_ty), span) {
            return ast_factory::make_type(TypeKind::Error);
        }
        if let Some(message) = self.missing_ordering(&left_ty, op, &right_ty, context) {
            let help = self.ordering_help(&left_ty, left, right, op);
            self.report_error_with_help(
                DiagnosticCode::TypOrderingNotSupported,
                message,
                span,
                help,
            );
            return ast_factory::make_type(TypeKind::Error);
        }

        match self.check_binary_op_types(&left_ty, op, &right_ty, context) {
            Ok(result) => {
                if is_deferred_to_instantiation(op) {
                    let literals = WrittenLiterals {
                        left: is_number_literal(left),
                        right: is_number_literal(right),
                    };
                    self.record_binary_requirement(
                        (&left_ty, op, &right_ty),
                        &result,
                        literals,
                        context,
                    );
                }
                self.record_operator_method_sites(&left_ty, op, span, context);
                self.record_membership_sites(op, &right_ty, span, context);
                self.settle_open_operands((left, &left_ty), op, (right, &right_ty), context);
                result
            }
            Err(msg) => {
                // Generate context-specific help messages for common errors
                let remedy = self.binary_op_remedy(&left_ty, op, &right_ty);
                // The repair belongs to the remedy the help names, never
                // alongside a different one: an author told to unwrap an
                // optional must not be handed an edit that interpolates it
                // instead.
                let repair = match remedy {
                    Some(BinaryOpRemedy::InterpolateText) => {
                        formatted_string_repair(left, right, span)
                    }
                    Some(
                        BinaryOpRemedy::UnwrapOptional
                        | BinaryOpRemedy::CompareOtherwise(_)
                        | BinaryOpRemedy::CombineVectors(_),
                    )
                    | None => None,
                };
                let own_code = remedy.as_ref().and_then(BinaryOpRemedy::own_code);
                let payload = coalesced_payload(&left_ty, op);
                let help = match (remedy, payload) {
                    (Some(remedy), _) => remedy.help(),
                    (None, Some(payload)) => self.coalesce_default_help(payload, &right_ty),
                    (None, None) => self.conversion_help(&left_ty, &right_ty),
                };
                let names_payload = |payload: &&Type| !matches!(payload.kind, TypeKind::Void);
                let expected = payload.filter(names_payload).unwrap_or(&left_ty);
                let extras = MismatchExtras {
                    repair,
                    related: Vec::new(),
                };
                self.push_refused_comparison(
                    own_code,
                    msg,
                    span,
                    TypeSides::of(expected, &right_ty),
                    (help, extras),
                );
                ast_factory::make_type(TypeKind::Error)
            }
        }
    }

    /// The type of `value in r`, on the range type `range` whose bounds are
    /// `element`s, reporting a refusal of the test.
    ///
    /// The test stands for `r.start <= value` and `value < r.end`, so it asks
    /// what those comparisons ask, and the `compare` each of them runs is a
    /// method the program uses. A bound already refused is not judged again.
    /// The test is a `bool` whether or not it is refused, so a refusal does
    /// not spread to the expression around it.
    fn infer_range_membership(
        &mut self,
        (value, range): (&Type, &Type),
        element: &Type,
        span: Span,
        context: &Context,
    ) -> Type {
        let tested = ast_factory::make_type(TypeKind::Boolean);
        if crate::ast::types::is_unresolved(&element.kind) {
            return tested;
        }
        self.record_ordering_requirement(value, context);
        self.record_ordering_requirement(element, context);
        match self.range_membership_refusal(value, element, context) {
            Some(refusal) => {
                self.report_range_membership_refusal(refusal, (value, range, element), span)
            }
            None => {
                self.record_operator_method_sites(element, &BinaryOp::LessThanEqual, span, context);
                self.record_operator_method_sites(value, &BinaryOp::LessThan, span, context);
            }
        }
        tested
    }

    /// Report why `value in r`, `r` of the type `range` with `element`
    /// bounds, is refused.
    fn report_range_membership_refusal(
        &mut self,
        refusal: RangeMembershipRefusal,
        (value, range, element): (&Type, &Type, &Type),
        span: Span,
    ) {
        match refusal {
            RangeMembershipRefusal::Mismatch(message) => self.push_type_mismatch(
                DiagnosticCode::TypTypeMismatch,
                message,
                span,
                TypeSides::of(value, range),
                format!(
                    "`x in r` compares `x` with the bounds of `r`, so it needs a value of type \
                     `{}` to test against a `{}`",
                    spelled(element),
                    spelled(range)
                ),
                MismatchExtras {
                    repair: None,
                    related: Vec::new(),
                },
            ),
            RangeMembershipRefusal::Unordered(unordered) => {
                let help = self.range_ordering_help(&unordered);
                self.report_error_with_help(
                    DiagnosticCode::TypOrderingNotSupported,
                    missing_range_ordering_message(&unordered),
                    span,
                    help,
                );
            }
            RangeMembershipRefusal::OffDevice => self.report_error_with_help(
                DiagnosticCode::TarGpuIncompatibleSignature,
                format!(
                    "a kernel cannot test membership in a `{}`: its bounds are not \
                     values a kernel holds",
                    spelled(range)
                ),
                span,
                "inside a kernel, test numbers, booleans and GPU types, or make the test in \
                 host code"
                    .to_string(),
            ),
        }
    }

    /// The help for `x in r` refused because `unordered`, the type of `x` or
    /// of the range's bounds, has no ordering: unwrap an optional, test a
    /// member of a struct or a tuple, or give any other type an ordering.
    fn range_ordering_help(&self, unordered: &Type) -> String {
        let member = self.first_orderable_member(unordered);
        let shown = spelled(unordered);
        let way_out = match (&unordered.kind, member) {
            (TypeKind::Option(_), _) => "unwrap the optional before testing it".to_string(),
            (TypeKind::Tuple(_), _) => "test one of its elements instead".to_string(),
            (_, Some(member)) if self.is_struct_type(unordered) => {
                format!("test a member that orders, such as `{member}`")
            }
            (_, member) => format!(
                "implement {ORDERING_TRAIT_NAME} on '{shown}' with `public fn compare(other \
                 Self) int`{}",
                member.map_or_else(String::new, |member| format!(
                    ", or test a member that orders, such as `{member}`"
                ))
            ),
        };
        format!(
            "`x in r` compares `r.start <= x` and `x < r.end`, and '{shown}' has no \
             ordering: {way_out}."
        )
    }

    /// Whether `ty` names a struct, whose values are data with no methods of
    /// their own.
    fn is_struct_type(&self, ty: &Type) -> bool {
        let TypeKind::Custom(name, _) = &ty.kind else {
            return false;
        };
        matches!(
            self.type_table.global_type_definitions.get(name.as_str()),
            Some(crate::type_checker::context::TypeDefinition::Struct(_))
        )
    }

    /// The way out of an ordering operator applied to a type that has none.
    ///
    /// Where the type has a member that does order, the help spells the
    /// comparison the author most likely meant, using the operands' own names
    /// so the suggestion can be typed as shown. Otherwise it names the method
    /// the type has to define.
    fn ordering_help(
        &self,
        left_ty: &Type,
        left: &Expression,
        right: &Expression,
        op: &BinaryOp,
    ) -> String {
        if let Some(trait_name) = self.trait_value_name(left_ty) {
            let shown = crate::type_checker::diagnostics::shown_type_name(trait_name);
            return format!(
                "A value of the trait '{shown}' says nothing about how it sorts: take the values \
                 at one type parameter whose bounds include Comparable, as in \
                 `fn f<T implements {shown} and Comparable>(a T, b T)`."
            );
        }
        if let TypeKind::Tuple(elements) = &left_ty.kind {
            if let Some(help) = self.tuple_ordering_help(elements, (left, right), op) {
                return help;
            }
        }
        // NOTE: on an enum this suggests implementing `Comparable`, which an enum
        // cannot do; the help should say what an enum can do instead.
        let implement = format!(
            "Implement Comparable on '{}' with `public fn compare(other Self) int` \
             (negative sorts self first, zero ties, positive sorts self last)",
            spelled(left_ty)
        );
        match self.orderable_member_comparison(left_ty, left, right, op) {
            Some(comparison) => format!(
                "{}, or compare a member that does order: `{}`.",
                implement, comparison
            ),
            None => format!("{}.", implement),
        }
    }

    /// The way out of an ordering operator applied to a tuple with `elements`,
    /// one of which has no ordering, or `None` when every element orders.
    ///
    /// A tuple is ordered element by element and has no declaration a trait
    /// could be implemented on, so the help names the element that stops it:
    /// its own type can be given an ordering when it is a class or an enum,
    /// and an element that does order can be compared instead.
    fn tuple_ordering_help(
        &self,
        elements: &[TypeArgument],
        (left, right): (&Expression, &Expression),
        op: &BinaryOp,
    ) -> Option<String> {
        let (index, unordered) = self.first_unordered_element(elements)?;
        let shown = spelled(&unordered);
        let comparison = self
            .first_ordered_element(elements)
            .zip(identifier_name(left).zip(identifier_name(right)))
            .map(|(position, (left_name, right_name))| {
                let op = crate::ast::formatter::helpers::binary_operator(*op);
                format!("`{left_name}.{position} {op} {right_name}.{position}`")
            });
        let implement = (matches!(unordered.kind, TypeKind::Custom(..))
            && !self.is_struct_type(&unordered))
        .then(|| {
            format!(
                "implement {ORDERING_TRAIT_NAME} on '{shown}' with `public fn compare(other \
                 Self) int`"
            )
        });
        let way_out = match (implement, comparison) {
            (Some(implement), Some(comparison)) => {
                format!("{implement}, or compare an element that orders: {comparison}")
            }
            (Some(implement), None) => implement,
            (None, Some(comparison)) => format!("compare an element that orders: {comparison}"),
            (None, None) => "compare the elements that order one by one instead".to_string(),
        };
        Some(format!(
            "A tuple is ordered element by element, and its element {index}, a '{shown}', \
             has no ordering: {way_out}."
        ))
    }

    /// The position of the first element of a tuple with `elements` that
    /// orders.
    fn first_ordered_element(&self, elements: &[TypeArgument]) -> Option<usize> {
        elements
            .iter()
            .filter_map(crate::ast::type_arguments::argument_type_marked)
            .position(|element| self.orders_its_values(&element))
    }

    /// The spelling of the same operation over the first member of `left_ty`
    /// that does order, when both operands are named and such a member exists.
    fn orderable_member_comparison(
        &self,
        left_ty: &Type,
        left: &Expression,
        right: &Expression,
        op: &BinaryOp,
    ) -> Option<String> {
        let (Some(left_name), Some(right_name)) = (identifier_name(left), identifier_name(right))
        else {
            return None;
        };
        let member = self.first_orderable_member(left_ty)?;
        Some(format!(
            "{}.{} {} {}.{}",
            left_name,
            member,
            crate::ast::formatter::helpers::binary_operator(*op),
            right_name,
            member
        ))
    }

    /// The name of the first field of `left_ty` that a caller can read and
    /// whose own type orders, in declaration order.
    ///
    /// A private field is skipped: the help spells a comparison the author is
    /// meant to be able to type, and one that would not compile is worse than
    /// none.
    fn first_orderable_member(&self, left_ty: &Type) -> Option<String> {
        let TypeKind::Custom(name, _) = &left_ty.kind else {
            return None;
        };
        match self.type_table.global_type_definitions.get(name.as_str())? {
            crate::type_checker::context::TypeDefinition::Struct(def) => def
                .fields
                .iter()
                .find(|(_, ty, visibility)| {
                    is_readable_member(visibility) && self.orders_its_values(ty)
                })
                .map(|(field, _, _)| field.clone()),
            crate::type_checker::context::TypeDefinition::Class(def) => def
                .fields
                .iter()
                .find(|(_, info)| {
                    is_readable_member(&info.visibility) && self.orders_its_values(&info.ty)
                })
                .map(|(field, _)| field.clone()),
            crate::type_checker::context::TypeDefinition::Enum(_)
            | crate::type_checker::context::TypeDefinition::Generic(_)
            | crate::type_checker::context::TypeDefinition::Alias(_)
            | crate::type_checker::context::TypeDefinition::Trait(_) => None,
        }
    }

    /// Names the way out of a rejected binary operation, where the operand
    /// types identify one.
    ///
    /// The operand types alone decide this, not the message the operator check
    /// produced, so a rewording there cannot silently drop the help. An optional
    /// operand is answered first: unwrapping it is what the author has to do
    /// whether or not text is also involved.
    fn binary_op_remedy(
        &self,
        left_ty: &Type,
        op: &BinaryOp,
        right_ty: &Type,
    ) -> Option<BinaryOpRemedy> {
        if is_arithmetic_op(op)
            && (matches!(left_ty.kind, TypeKind::Option(_))
                || matches!(right_ty.kind, TypeKind::Option(_)))
        {
            return Some(BinaryOpRemedy::UnwrapOptional);
        }

        if self.mixes_text_with_another_type(left_ty, op, right_ty) {
            return Some(BinaryOpRemedy::InterpolateText);
        }

        if let Some(pairing) = vector_pairing(left_ty, op, right_ty, |ty| self.is_numeric(ty)) {
            return Some(BinaryOpRemedy::CombineVectors(pairing));
        }

        let presence_test = matches!(op, BinaryOp::Equal | BinaryOp::NotEqual)
            && (super::collections::is_bare_none(left_ty)
                || super::collections::is_bare_none(right_ty));
        if matches!(op, BinaryOp::Equal | BinaryOp::NotEqual | BinaryOp::In) && !presence_test {
            if let Err(reason) = self.check_type_structurally_comparable(left_ty) {
                return Some(BinaryOpRemedy::CompareOtherwise(reason));
            }
        }

        None
    }

    /// The type the default of `opt ?? default`, typed `ty`, is held at
    /// beside `payload`, the type the optional holds. The default is stored
    /// where the optional's value is, so a number written there takes the
    /// payload's type, and so does a vector built from such numbers. A
    /// default that never finishes supplies no value, as a branch of an `if`
    /// that never finishes supplies none, so it constrains nothing and the
    /// expression is the payload's type.
    fn coalesce_default_type(
        &mut self,
        default: &Expression,
        payload: &Type,
        ty: Type,
        context: &Context,
    ) -> Type {
        if self.coalesce_default_never_finishes(default) {
            return payload.clone();
        }
        self.number_stored_at_width(default, payload, &ty, context)
            .or_else(|| self.construction_at_declared(default, payload, context))
            .unwrap_or(ty)
    }

    /// Whether `right`, the default of a `??`, names the payload the binding
    /// `left` reads was written without: the body is checked again with the
    /// binding typed so, and the operator answered there.
    fn default_names_payload(
        &mut self,
        (left, left_ty): (&Expression, &Type),
        op: &BinaryOp,
        (right, right_ty): (&Expression, &Type),
        context: &Context,
    ) -> bool {
        let stored = PlaceUse::Stored(Some(right));
        coalesced_payload(left_ty, op).is_some()
            && self.refine_binding_to_hold(left, left_ty, right_ty, stored, context)
    }

    /// Whether `default`, the default of a `??`, never finishes: the one
    /// answer the operand's type and the demand for its value both read.
    pub(crate) fn coalesce_default_never_finishes(&self, default: &Expression) -> bool {
        self.expression_never_ends(default, true)
    }

    /// The help for a default of `??`, typed `found`, that the optional of
    /// `payload` refuses. A default of no value is repaired by a value of the
    /// payload's type or by a call that never returns, never by declaring
    /// the optional's payload `void`.
    fn coalesce_default_help(&self, payload: &Type, found: &Type) -> String {
        if matches!(found.kind, TypeKind::Void) {
            return format!(
                "this default produces no value: use a value of type `{}` here, or a call that \
                 never returns",
                spelled(payload)
            );
        }
        if matches!(payload.kind, TypeKind::Void) {
            return format!(
                "the left side holds only `None`, so the default is always used: write the \
                 default alone, or declare the optional as `{}?` where it is first written",
                spelled(found)
            );
        }
        self.conversion_help(payload, found)
    }

    /// True when `+` joins a string to a value of some other type — the shape a
    /// reader reaches for when they want the value rendered into the text.
    fn mixes_text_with_another_type(&self, left_ty: &Type, op: &BinaryOp, right_ty: &Type) -> bool {
        matches!(op, BinaryOp::Add) && self.is_string_type(left_ty) != self.is_string_type(right_ty)
    }

    /// Narrows a bare float literal operand to `f16` when the other operand is
    /// `f16`, returning the `f16` result type. Only one operand may be `f16` for
    /// narrowing to apply — two `f16` operands need no narrowing, and a genuine
    /// non-`f16` float value (a buffer element, a binding) is left to the normal
    /// compatibility check, which rejects the scalar-width mismatch.
    fn narrow_f16_float_literal(
        &mut self,
        left_ty: &Type,
        left: &Expression,
        right_ty: &Type,
        right: &Expression,
    ) -> Option<Type> {
        let left_f16 = matches!(left_ty.kind, TypeKind::F16);
        let right_f16 = matches!(right_ty.kind, TypeKind::F16);
        if left_f16 && !right_f16 && self.retype_float_literal_to_f16(right) {
            return Some(ast_factory::make_type(TypeKind::F16));
        }
        if right_f16 && !left_f16 && self.retype_float_literal_to_f16(left) {
            return Some(ast_factory::make_type(TypeKind::F16));
        }
        None
    }

    /// Records `expr` as `f16` when it is a bare float literal, optionally wrapped
    /// in a unary `+`/`-`. Retyping the recorded expression type is what makes MIR
    /// lowering emit an `f16` constant (and thus the WGSL `h` suffix). Returns
    /// `true` when `expr` was a float literal and was retyped.
    fn retype_float_literal_to_f16(&mut self, expr: &Expression) -> bool {
        match &expr.node {
            ExpressionKind::Literal(Literal::Float(_)) => {
                self.type_table
                    .types
                    .insert(expr.id, Type::new(TypeKind::F16, expr.span));
                true
            }
            ExpressionKind::Unary(UnaryOp::Negate | UnaryOp::Plus, operand)
                if self.retype_float_literal_to_f16(operand) =>
            {
                self.type_table
                    .types
                    .insert(expr.id, Type::new(TypeKind::F16, expr.span));
                true
            }
            _ => false,
        }
    }

    pub(crate) fn infer_logical(
        &mut self,
        left: &Expression,
        op: &BinaryOp,
        right: &Expression,
        span: Span,
        context: &mut Context,
    ) -> Type {
        self.infer_binary(left, op, right, span, context)
    }

    pub(crate) fn infer_assignment(
        &mut self,
        lhs: &LeftHandSideExpression,
        op: &AssignmentOp,
        rhs: &Expression,
        span: Span,
        context: &mut Context,
    ) -> Type {
        let (lhs_type, rhs_type) = self.infer_assignment_sides(lhs, op, rhs, span, context);
        // A plain assignment writes the right-hand side into the target's
        // slot, so a literal there takes the target's width, as it does in a
        // declaration.
        // A compound one combines through its operator first, where a number
        // written in the source takes the other operand's type as it does in
        // `x = x + 2.25`, as does a vector built from such numbers; the target
        // is the width that operator computes at and the result is stored back
        // into it, so a literal the target cannot hold is refused naming it.
        let rhs_type = if matches!(op, AssignmentOp::Assign) {
            self.build_at_declared(rhs, &rhs_type, &lhs_type, context)
                .unwrap_or(rhs_type)
        } else {
            self.number_stored_at_width(rhs, &lhs_type, &rhs_type, context)
                .or_else(|| self.construction_at_declared(rhs, &lhs_type, context))
                .unwrap_or(rhs_type)
        };

        self.check_division_by_zero_assignment(op, rhs);

        let rhs_is_literal = is_number_literal(rhs);
        let Some(stored_type) =
            self.compound_result_type(&lhs_type, op, (&rhs_type, rhs_is_literal), span, context)
        else {
            return ast_factory::make_type(TypeKind::Error);
        };

        // A plain assignment stores the right-hand value itself, so it is built
        // at the target's type; a compound one stores what its operator yields.
        let stored_expr = matches!(op, AssignmentOp::Assign).then_some(rhs);
        let place = lhs.expression();
        let stored = PlaceUse::Stored(stored_expr);
        if self.refine_binding_to_hold(place, &lhs_type, &stored_type, stored, context) {
            // The body is checked again with the target at the type the store
            // names, and the store judged there.
        } else if !self.accepts_value_at(&lhs_type, &stored_type, stored_expr, context) {
            self.refuse_store(stored_expr, (&lhs_type, &stored_type), rhs.span);
        } else {
            self.refuse_binding_an_inference_slot(
                &lhs_type,
                &stored_type,
                "an assignment target",
                span,
                context,
            );
        }

        if matches!(op, AssignmentOp::Assign) {
            self.check_plain_assignment(lhs, rhs, (&lhs_type, &stored_type), span, context);
        }

        lhs_type
    }

    /// Refuse storing a value of type `stored` into a place of type `expected`,
    /// written at `span`. `value` is the expression stored; a compound
    /// assignment has none, as it stores what its operator yields. Where the
    /// place's binding was written without a type, the use that named it is
    /// shown beside the fix.
    fn refuse_store(
        &mut self,
        value: Option<&Expression>,
        (expected, stored): (&Type, &Type),
        span: Span,
    ) {
        let (help, related) =
            match value.and_then(|value| self.disagreeing_use_help(value, expected)) {
                Some((help, note)) => (help, vec![note]),
                None => (self.conversion_help(expected, stored), Vec::new()),
            };
        let sides = TypeSides::of(expected, stored);
        // A compound assignment stores what its operator yields, not the
        // right-hand value, so only a plain one is converted by a cast.
        let repair = value.and_then(|value| self.cast_repair(expected, stored, value));
        self.push_type_mismatch(
            DiagnosticCode::TypTypeMismatch,
            format!(
                "Type mismatch in assignment: cannot assign {} to {}",
                sides.found, sides.expected
            ),
            span,
            sides,
            help,
            MismatchExtras { repair, related },
        );
    }

    /// The checks a plain assignment of `rhs` to `lhs` answers beyond its
    /// types, `lhs_type` and `stored_type`: it stores the right-hand value
    /// itself, so that value must fit a device integer, must not copy a
    /// kernel's buffer and must not close a reference cycle.
    fn check_plain_assignment(
        &mut self,
        lhs: &LeftHandSideExpression,
        rhs: &Expression,
        (lhs_type, stored_type): (&Type, &Type),
        span: Span,
        context: &mut Context,
    ) {
        self.check_gpu_reassignment_i32_range(lhs, rhs, lhs_type, context);
        self.refuse_buffer_assignment_in_kernel(lhs, rhs, (lhs_type, stored_type), context);
        self.refuse_store_closing_a_cycle(lhs, rhs, span, context);
    }

    /// The types of an assignment's target and its right-hand side. A plain
    /// assignment stores the right-hand value itself in the target, so its
    /// target is checked first and a literal there is built at the target's
    /// type, as one is in a declaration; a compound one stores what its
    /// operator yields, and its right-hand side is checked first, on its own.
    fn infer_assignment_sides(
        &mut self,
        lhs: &LeftHandSideExpression,
        op: &AssignmentOp,
        rhs: &Expression,
        span: Span,
        context: &mut Context,
    ) -> (Type, Type) {
        if !matches!(op, AssignmentOp::Assign) {
            let rhs_type = self.infer_expression(rhs, context);
            let lhs_type = self.infer_assignment_target(lhs, span, context);
            // The target is also the receiver of the operator's method
            // call, which the passes after this one resolve by its type,
            // as they resolve a written operator's left operand.
            (self.type_table.types).insert(lhs.expression().id, lhs_type.clone());
            return (lhs_type, rhs_type);
        }
        let lhs_type = self.infer_assignment_target(lhs, span, context);
        let declared = self.declares_a_stored_literal(&lhs_type);
        let rhs_type = self.infer_expression_at(rhs, declared.then(|| lhs_type.clone()), context);
        (lhs_type, rhs_type)
    }

    /// Whether a literal stored in a place inferred at `ty` may be built at
    /// it: `ty` leaves nothing for the stored value to choose (an argument a
    /// variant left open, an absent optional's `void?`, a slot of an open
    /// call, which a store binds instead) and stands for no earlier error.
    fn declares_a_stored_literal(&self, ty: &Type) -> bool {
        !matches!(ty.kind, TypeKind::Error)
            && !holds_an_inference_slot(ty)
            && !self.leaves_its_type_open(ty)
    }

    /// What `x op= y` actually stores into `x`: the result of `x op y` for a
    /// compound assignment, and the right-hand type itself for a plain one.
    ///
    /// A compound assignment names an operator, so what has to fit the target
    /// is what that operator yields — not the right-hand operand. Checking the
    /// operand instead refuses `s *= 2` on a `String`, which `s * 2` allows,
    /// and accepts `s -= t`, which `s - t` refuses, letting a program with no
    /// such operator reach code generation. `None` means the operator was
    /// reported as inapplicable and the assignment has no type.
    fn compound_result_type(
        &mut self,
        lhs_type: &Type,
        op: &AssignmentOp,
        (rhs_type, rhs_is_literal): (&Type, bool),
        span: Span,
        context: &mut Context,
    ) -> Option<Type> {
        let Some(binary_op) = op.binary_op() else {
            return Some(rhs_type.clone());
        };
        // An operand already reported as wrong says nothing about the operator;
        // reporting again here would name the error type in a second message.
        if matches!(lhs_type.kind, TypeKind::Error) || matches!(rhs_type.kind, TypeKind::Error) {
            return Some(rhs_type.clone());
        }
        if self.refuses_operator_on_trait_value((lhs_type, &binary_op, rhs_type), span) {
            return None;
        }
        match self.check_binary_op_types(lhs_type, &binary_op, rhs_type, context) {
            Ok(result) => {
                // `x op= y` applies `op` as `x = x op y` does, so a generic
                // body states the same requirement on its parameters.
                if is_deferred_to_instantiation(&binary_op) {
                    let literals = WrittenLiterals {
                        left: false,
                        right: rhs_is_literal,
                    };
                    self.record_binary_requirement(
                        (lhs_type, &binary_op, rhs_type),
                        &result,
                        literals,
                        context,
                    );
                }
                Some(result)
            }
            Err(message) => {
                let is_number = |ty: &Type| self.is_numeric(ty);
                let help = match vector_pairing(lhs_type, &binary_op, rhs_type, is_number) {
                    Some(pairing) => pairing.help(),
                    None => self.conversion_help(lhs_type, rhs_type),
                };
                self.report_type_mismatch(
                    DiagnosticCode::TypTypeMismatch,
                    message,
                    span,
                    TypeSides::of(lhs_type, rhs_type),
                    help,
                );
                None
            }
        }
    }

    fn infer_assignment_target(
        &mut self,
        lhs: &LeftHandSideExpression,
        span: Span,
        context: &mut Context,
    ) -> Type {
        match lhs {
            LeftHandSideExpression::Identifier(id_expr) => {
                self.infer_assignment_to_identifier(id_expr, span, context)
            }
            LeftHandSideExpression::Member(member_expr) => {
                self.infer_assignment_to_member(member_expr, span, context)
            }
            LeftHandSideExpression::Index(index_expr) => {
                self.infer_assignment_to_index(index_expr, span, context)
            }
        }
    }

    fn infer_assignment_to_identifier(
        &mut self,
        id_expr: &Expression,
        span: Span,
        context: &mut Context,
    ) -> Type {
        let ExpressionKind::Identifier(name, _) = &id_expr.node else {
            self.report_error(
                DiagnosticCode::TypImmutabilityViolation,
                "Invalid assignment target".to_string(),
                span,
            );
            return ast_factory::make_type(TypeKind::Error);
        };
        let is_immutable = context.resolve_info(name).is_some()
            && !context.is_mutable(name)
            && !self.assigns_loop_element(name, context);
        if name == "self" {
            self.refuse_replacing_an_instance(span, context);
        } else if is_immutable {
            self.loops.record_site_refusal(id_expr.id);
            if self.refuse_write_through_loop_binding(name, name, span, context) {
                return self.infer_identifier(name, id_expr.span, id_expr.id, context);
            }
            let is_constant = context.is_constant(name);
            let msg = if is_constant {
                format!("Cannot assign to constant '{}'", name)
            } else {
                format!("Cannot assign to immutable variable '{}'", name)
            };
            match self.immutable_binding_repair(name, context) {
                Some(repair) => self.report_error_with_repair(
                    DiagnosticCode::TypImmutabilityViolation,
                    msg,
                    span,
                    repair,
                ),
                None => self.report_error(DiagnosticCode::TypImmutabilityViolation, msg, span),
            }
        } else if context.resolve_info(name).is_none()
            && self.note_script_binding_use(
                name,
                id_expr.span,
                ScriptBindingUse::Assignment,
                context,
            )
        {
            return ast_factory::make_type(TypeKind::Error);
        }
        self.infer_identifier(name, id_expr.span, id_expr.id, context)
    }

    /// Refuses `self = ...` in a method of anything but an enum: an instance
    /// of a class holds its state in its fields, and a whole-receiver write
    /// could reach no binding of the caller's. Answers whether it was refused.
    pub(crate) fn refuse_replacing_an_instance(&mut self, span: Span, context: &Context) -> bool {
        let (Some(owner), Some(method)) = (
            context.current_class.as_deref(),
            context.current_function.as_deref(),
        ) else {
            return false;
        };
        let definition = (context.resolve_type_definition(owner))
            .or_else(|| self.type_table.global_type_definitions.get(owner));
        if matches!(definition, Some(TypeDefinition::Enum(_))) {
            return false;
        }
        self.report_error_with_help(
            DiagnosticCode::TypReceiverReplaced,
            format!(
                "'{owner}.{method}' assigns its whole receiver: an instance of '{owner}' keeps its state in its fields, so `self = ...` is refused outside an enum"
            ),
            span,
            "assign the fields instead (self.n = 0)".to_string(),
        );
        true
    }

    fn infer_assignment_to_member(
        &mut self,
        member_expr: &Expression,
        span: Span,
        context: &mut Context,
    ) -> Type {
        let ExpressionKind::Member(obj, prop) = &member_expr.node else {
            return ast_factory::make_type(TypeKind::Error);
        };
        let element = self.infer_member(obj, prop, member_expr.span, context);
        self.note_field_binding(member_expr, &element, context);
        let store = Store {
            target: member_expr,
            holder: obj,
            refusal: "Cannot assign to field of immutable variable",
            span,
        };
        if !self.refuse_store_through_immutable(store, context) {
            self.refuse_element_store_into_fixed_value(obj, span);
        }
        element
    }

    fn infer_assignment_to_index(
        &mut self,
        index_expr: &Expression,
        span: Span,
        context: &mut Context,
    ) -> Type {
        let ExpressionKind::Index(obj, index) = &index_expr.node else {
            return ast_factory::make_type(TypeKind::Error);
        };
        let element = self.infer_index(obj, index, index_expr.span, context);
        let store = Store {
            target: index_expr,
            holder: obj,
            refusal: "Cannot assign to element of immutable variable",
            span,
        };
        if !self.refuse_store_through_immutable(store, context) {
            self.refuse_element_store_into_fixed_value(obj, span);
        }
        element
    }

    /// Refuses the store `store` when no write may land in its target
    /// ([`TypeChecker::writable_place`]): the binding its path starts at is
    /// immutable, or a field on the path is declared with `let`, which only
    /// the declaring class's `init` sets, on its own receiver. A target that
    /// is no path from a binding is refused as an immutable one; a step the
    /// path takes that is no field or list element (a map entry, a tuple
    /// slot, a character, a device buffer's element) is left to the checks
    /// that know it. A store into a constant is refused as such, which says
    /// all there is to say about it: true then, and false otherwise.
    fn refuse_store_through_immutable(&mut self, store: Store<'_>, context: &Context) -> bool {
        let starts_at_a_binding = path_root_name(store.target)
            .is_some_and(|name| name == "self" || context.resolve_info(name).is_some());
        let refusal = self.writable_place(store.target, context);
        if let Err(Refusal::ImmutableRoot(..)) = refusal {
            self.loops.record_site_refusal(path_root(store.target).id);
        }
        match refusal {
            Err(Refusal::ImmutableRoot(name, ImmutableBinding::Constant)) => {
                self.refuse_store_into_constant(name, store);
                return true;
            }
            Err(Refusal::LeadingRead(read)) => {
                self.refuse_store_through_leading_read(read, store);
                return true;
            }
            Ok(_) | Err(Refusal::Entry(_) | Refusal::DeviceResident(_) | Refusal::TupleSlot(_)) => {
            }
            Err(Refusal::ImmutableField(_)) if self.inits_own_field(store.target, context) => {}
            Err(Refusal::ImmutableField(field)) => self.report_error_with_help(
                DiagnosticCode::TypImmutabilityViolation,
                format!("Cannot assign to field '{field}': its class declares it with 'let'"),
                store.span,
                format!("declare the field '{field}' with 'var' in its class"),
            ),
            Err(Refusal::NotAPlace) if starts_at_a_binding => {}
            Err(Refusal::ImmutableRoot(name, ImmutableBinding::LoopBinding)) => {
                let written = format!("{name}{}", steps_below(store.target, None));
                let refused =
                    self.refuse_write_through_loop_binding(name, &written, store.span, context);
                if !refused {
                    self.report_immutable_write_through(
                        store.holder,
                        store.refusal,
                        store.span,
                        context,
                    );
                }
            }
            Err(Refusal::NotAPlace | Refusal::ImmutableRoot(..)) => self
                .report_immutable_write_through(store.holder, store.refusal, store.span, context),
        }
        false
    }

    /// Refuses `store`, a write through `read`, a vector's leading
    /// components read into a new vector no write lands in. The repair
    /// assigns the components, or a new vector whole.
    fn refuse_store_through_leading_read(&mut self, read: &Expression, store: Store<'_>) {
        let Some((what, help)) = self.write_through_leading_read(read, store.target) else {
            return;
        };
        let target = value_spelling(store.target);
        self.report_error_with_help(
            DiagnosticCode::TypImmutabilityViolation,
            format!("Cannot assign to '{target}': {what}"),
            store.span,
            help,
        );
    }

    /// Refuses `store`, a write into the constant `name`: a constant is built
    /// anew wherever it is read, so the write would land in a copy nobody
    /// reads. The repair copies the constant into a `var` and writes that.
    fn refuse_store_into_constant(&mut self, name: &str, store: Store<'_>) {
        let steps = steps_below(store.target, None);
        self.report_error_with_help(
            DiagnosticCode::TypImmutabilityViolation,
            format!(
                "Cannot assign to '{name}{steps}': '{name}' is a constant, built anew wherever it is read, so the write would never be seen"
            ),
            store.span,
            constant_copy_help(name, &format!("{steps} = …")),
        );
    }

    /// Whether `target` is `self.field`, a field the class whose `init` is
    /// being checked declares itself: the one place a `let` field is set.
    fn inits_own_field(&self, target: &Expression, context: &Context) -> bool {
        let ExpressionKind::Member(holder, prop) = &target.node else {
            return false;
        };
        let (ExpressionKind::Identifier(receiver, _), ExpressionKind::Identifier(field, _)) =
            (&holder.node, &prop.node)
        else {
            return false;
        };
        let Some(class_name) = context.current_class.as_deref() else {
            return false;
        };
        let definition = (context.resolve_type_definition(class_name))
            .or_else(|| self.type_table.global_type_definitions.get(class_name));
        receiver == "self"
            && context.current_function.as_deref() == Some("init")
            && matches!(definition, Some(TypeDefinition::Class(class))
                if class.fields.iter().any(|(declared, _)| declared == field))
    }

    /// Refuses a store into one element of `obj` when `obj` is a tuple or a
    /// string, whose elements are fixed when the value is built: the value is
    /// replaced as a whole instead, which a mutable binding allows.
    fn refuse_element_store_into_fixed_value(&mut self, obj: &Expression, span: Span) {
        let Some(kind) = self.get_type(obj.id).map(|ty| ty.kind.clone()) else {
            return;
        };
        let (message, help) = match kind {
            TypeKind::Tuple(_) => TUPLE_ELEMENT_STORE,
            TypeKind::Custom(ref name, _) if name == crate::ast::types::TUPLE_TYPE_NAME => {
                TUPLE_ELEMENT_STORE
            }
            TypeKind::String => STRING_CHARACTER_STORE,
            _ => return,
        };
        self.report_error_with_help(
            DiagnosticCode::TypImmutabilityViolation,
            message.to_string(),
            span,
            help.to_string(),
        );
    }

    /// Reports a field or element written through `target`, which is not
    /// mutable, handing over the `var` that makes it so when the binding it
    /// is reached through is a `let`.
    fn report_immutable_write_through(
        &mut self,
        target: &Expression,
        message: &str,
        span: Span,
        context: &Context,
    ) {
        let repair = path_root_name(target)
            .filter(|name| *name != "self" && !context.is_mutable(name))
            .and_then(|name| self.immutable_binding_repair(name, context));
        match repair {
            Some(repair) => self.report_error_with_repair(
                DiagnosticCode::TypImmutabilityViolation,
                message.to_string(),
                span,
                repair,
            ),
            None => self.report_error(
                DiagnosticCode::TypImmutabilityViolation,
                message.to_string(),
                span,
            ),
        }
    }

    fn check_division_by_zero_assignment(&mut self, op: &AssignmentOp, rhs: &Expression) {
        if !matches!(op, AssignmentOp::AssignDiv | AssignmentOp::AssignMod) {
            return;
        }
        if is_zero_expression(rhs) {
            self.report_error(
                DiagnosticCode::TypConstEvalArithmetic,
                "Division by zero".to_string(),
                rhs.span,
            );
        }
    }

    /// Validates that a gpu-resident identifier's reassignment has array-literal
    /// elements within i32 range. Called only for plain (non-compound) assignments.
    fn check_gpu_reassignment_i32_range(
        &mut self,
        lhs: &LeftHandSideExpression,
        rhs: &Expression,
        lhs_type: &Type,
        context: &mut Context,
    ) {
        if let LeftHandSideExpression::Identifier(id_expr) = lhs {
            if self.gpu_resident_identifier(id_expr, context).is_some() {
                let elem_expr = match &lhs_type.kind {
                    TypeKind::Array(elem_expr, _) => elem_expr.as_ref(),
                    TypeKind::Custom(name, Some(args)) => {
                        use crate::ast::types::BuiltinCollectionKind;
                        if BuiltinCollectionKind::from_name(name)
                            != Some(BuiltinCollectionKind::Array)
                        {
                            return;
                        }
                        if args.is_empty() {
                            return;
                        }
                        &args[0]
                    }
                    _ => return,
                };
                self.check_gpu_i32_range_array_expr(rhs, elem_expr, context);
            }
        }
    }

    /// Returns the mixed-residency diagnostic when exactly one operand of an
    /// arithmetic expression is a gpu-resident identifier and the other is not.
    ///
    /// A gpu-resident scalar (e.g. a `gpu let` reduce result) lives in a device
    /// buffer; combining it with a host value — a literal, a host binding, or
    /// any non-gpu-resident expression — requires an explicit readback first.
    /// When both sides are gpu-resident, or neither is, the operation is
    /// well-formed and `None` is returned. Device code runs on the device, so
    /// every value it combines is already there and nothing is diagnosed.
    fn detect_residency_mismatch(
        &self,
        left: &Expression,
        op: &BinaryOp,
        right: &Expression,
        context: &Context,
    ) -> Option<String> {
        if context.in_gpu_function {
            return None;
        }
        let action = binary_op_action(op)?;
        let left_gpu = self.gpu_resident_identifier(left, context);
        let right_gpu = self.gpu_resident_identifier(right, context);
        // Both gpu-resident or neither: no mismatch to diagnose.
        if left_gpu.is_some() == right_gpu.is_some() {
            return None;
        }
        let (gpu_name, host_operand) = match (left_gpu, right_gpu) {
            (Some(name), None) => (name, right),
            (None, Some(name)) => (name, left),
            // Filtered above: exactly one side is gpu-resident here.
            _ => return None,
        };
        let host_desc = match &host_operand.node {
            ExpressionKind::Identifier(name, None) => format!("host-resident '{name}'"),
            _ => "a host value".to_string(),
        };
        Some(format!(
            "cannot {action} gpu-resident '{gpu_name}' and {host_desc}; \
             bring both to the same residency first."
        ))
    }
}

/// Maps a binary operator to the verb used in the mixed-residency
/// diagnostic. Returns `None` for operators where mixed-residency operands
/// have no meaningful verb (currently only the arithmetic operators are
/// diagnosed).
fn binary_op_action(op: &BinaryOp) -> Option<&'static str> {
    match op {
        BinaryOp::Add => Some("add"),
        BinaryOp::Sub => Some("subtract"),
        BinaryOp::Mul => Some("multiply"),
        BinaryOp::Div => Some("divide"),
        BinaryOp::Mod => Some("take the remainder of"),
        BinaryOp::BitwiseAnd
        | BinaryOp::BitwiseOr
        | BinaryOp::BitwiseXor
        | BinaryOp::Equal
        | BinaryOp::NotEqual
        | BinaryOp::LessThan
        | BinaryOp::LessThanEqual
        | BinaryOp::GreaterThan
        | BinaryOp::GreaterThanEqual
        | BinaryOp::And
        | BinaryOp::Or
        | BinaryOp::In
        | BinaryOp::NullCoalesce
        | BinaryOp::Not
        | BinaryOp::Range => None,
    }
}

/// The repair that rewrites a `+` chain joining text to values as one formatted
/// string.
///
/// Returns `None` when the chain holds a leaf that cannot be written inside a
/// formatted string — a formatted string of its own, or a leaf whose source
/// range the parser did not record. The projection refuses a second time on the
/// text it actually reads, so a leaf carrying a brace or a quote yields no edit
/// either.
fn formatted_string_repair(
    left: &Expression,
    right: &Expression,
    span: Span,
) -> Option<RepairRequest> {
    if span.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    collect_concat_parts(left, &mut parts)?;
    collect_concat_parts(right, &mut parts)?;
    // A chain of values alone is not the mistake this repairs: the diagnostic
    // fires because text was joined to something, and the text is what makes
    // the rewrite a formatted string rather than a bare interpolation.
    parts
        .iter()
        .any(|part| part.is_text)
        .then_some(RepairRequest::ConcatToFormattedString {
            start: span.start,
            end: span.end,
            parts,
        })
}

/// Appends the leaves of `expr`'s `+` chain to `parts`, in source order.
fn collect_concat_parts(expr: &Expression, parts: &mut Vec<ConcatPart>) -> Option<()> {
    if let ExpressionKind::Binary(left, BinaryOp::Add, right) = &expr.node {
        collect_concat_parts(left, parts)?;
        return collect_concat_parts(right, parts);
    }
    // A formatted string cannot nest inside a hole, so a chain containing one
    // has no rewrite of this shape.
    if matches!(expr.node, ExpressionKind::FormattedString(..)) {
        return None;
    }
    if expr.span.is_empty() {
        return None;
    }
    parts.push(ConcatPart {
        start: expr.span.start,
        end: expr.span.end,
        is_text: matches!(expr.node, ExpressionKind::Literal(Literal::String(_))),
    });
    Some(())
}

/// The way out of a rejected binary operation that the operand types name.
///
/// One value carries both the help an author reads and the decision about which
/// repair, if any, belongs on the report — so the two can never name different
/// remedies for the same diagnostic.
#[derive(Clone, PartialEq, Eq)]
enum BinaryOpRemedy {
    /// An optional operand has to be unwrapped before the operator applies.
    UnwrapOptional,
    /// Text was joined to a value, which a formatted string does directly.
    InterpolateText,
    /// `==` cannot compare the operands member by member, for the reason
    /// carried.
    CompareOtherwise(Uncomparable),
    /// A vector stands beside an operand it does not combine with.
    CombineVectors(VectorPairing),
}

/// Why an arithmetic operator refuses a vector operand, which decides what
/// does combine with it.
#[derive(Clone, PartialEq, Eq)]
enum VectorPairing {
    /// Two vectors of different shapes or component types; the operator and
    /// the left vector's type are carried.
    OtherShape(BinaryOp, String),
    /// The vector whose type is carried stands beside a value that is
    /// neither a vector nor a number.
    NotANumber(String),
}

impl VectorPairing {
    /// The line an author reads.
    fn help(&self) -> String {
        match self {
            Self::OtherShape(op, vector) => format!(
                "`{}` combines two vectors component by component, so both must be \
                 `{vector}`: build the other operand as a `{vector}` from its components, \
                 converting each with `as` where its type differs",
                crate::ast::formatter::helpers::binary_operator(*op)
            ),
            Self::NotANumber(vector) => format!(
                "a `{vector}` combines with another `{vector}`, component by component, or \
                 with a number, which applies to every component"
            ),
        }
    }
}

/// Why `left op right`, an arithmetic operator the checker refused, refuses a
/// vector operand; `None` when neither operand is a vector.
fn vector_pairing(
    left: &Type,
    op: &BinaryOp,
    right: &Type,
    is_number: impl Fn(&Type) -> bool,
) -> Option<VectorPairing> {
    use crate::type_checker::operators::vector_shape;
    if !is_arithmetic_op(op) {
        return None;
    }
    match (vector_shape(left), vector_shape(right)) {
        (Some(_), Some(_)) => Some(VectorPairing::OtherShape(*op, spelled(left))),
        (Some(_), None) => (!is_number(right)).then(|| VectorPairing::NotANumber(spelled(left))),
        (None, Some(_)) => (!is_number(left)).then(|| VectorPairing::NotANumber(spelled(right))),
        (None, None) => None,
    }
}

impl BinaryOpRemedy {
    /// The line an author reads.
    fn help(&self) -> String {
        match self {
            Self::UnwrapOptional => "An optional value must be unwrapped before arithmetic: \
                 supply a default with '??' (e.g. `v ?? 0`) or match on it first."
                .to_string(),
            Self::InterpolateText => "'+' does not convert between types — build the text with \
                 an f-string, e.g. f\"n={n}\"."
                .to_string(),
            Self::CompareOtherwise(reason) => reason.help(),
            Self::CombineVectors(pairing) => pairing.help(),
        }
    }

    /// The code the refusal carries when it has one of its own: a type with
    /// no equality. `None` for a mismatch of the operand types.
    fn own_code(&self) -> Option<DiagnosticCode> {
        match self {
            Self::CompareOtherwise(reason) => reason.own_code(),
            Self::UnwrapOptional | Self::InterpolateText | Self::CombineVectors(_) => None,
        }
    }
}

/// The type a refused default of `??` should have been: the payload of the
/// optional `left` it stands in for. `None` for any other operator.
fn coalesced_payload<'t>(left: &'t Type, op: &BinaryOp) -> Option<&'t Type> {
    let TypeKind::Option(payload) = &left.kind else {
        return None;
    };
    matches!(op, BinaryOp::NullCoalesce).then_some(payload.as_ref())
}

/// Returns true if `expr` is a zero literal, or a zero literal wrapped in a unary `+` or `-`.
fn is_zero_expression(expr: &Expression) -> bool {
    match &expr.node {
        ExpressionKind::Literal(lit) => lit.is_zero(),
        ExpressionKind::Unary(UnaryOp::Negate | UnaryOp::Plus, operand) => {
            matches!(&operand.node, ExpressionKind::Literal(lit) if lit.is_zero())
        }
        _ => false,
    }
}

/// Whether `expr` is a number written in the source: a literal, or one under
/// a sign.
pub(crate) fn is_number_literal(expr: &Expression) -> bool {
    match &expr.node {
        ExpressionKind::Literal(crate::ast::literal::Literal::Integer(_))
        | ExpressionKind::Literal(crate::ast::literal::Literal::Float(_)) => true,
        ExpressionKind::Unary(UnaryOp::Negate | UnaryOp::Plus, operand) => {
            is_number_literal(operand)
        }
        _ => false,
    }
}

/// The refusal of a store into one element of a tuple, and its help.
const TUPLE_ELEMENT_STORE: (&str, &str) = (
    "Cannot assign to an element of a tuple: a tuple's elements are fixed when it is built",
    "build a new tuple with the element changed, e.g. 't = (5, t.1)'",
);

/// The refusal of a store into one character of a string, and its help.
const STRING_CHARACTER_STORE: (&str, &str) = (
    "Cannot assign to a character of a string: a string's characters are fixed when it is built",
    "build a new string, e.g. with 'replace' or an f-string, and assign it to the variable",
);

/// A store into a field or an element, as an assignment writes it: the whole
/// target, the value it is taken from, the refusal when that value's binding
/// is immutable, and where the assignment is.
struct Store<'e> {
    target: &'e Expression,
    holder: &'e Expression,
    refusal: &'static str,
    span: Span,
}
