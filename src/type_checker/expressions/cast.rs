// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use crate::ast::types::{integer_sign_and_bits, Type, TypeKind};
use crate::ast::Expression;
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::context::{Context, TypeDefinition};
use crate::type_checker::diagnostics::spelled;
use crate::type_checker::int_literals::integer_fits_width;
use crate::type_checker::type_mismatch::TypeSides;
use crate::type_checker::TypeChecker;

/// A cast as written: the value, its type, the type it is cast to, and
/// where the cast is written.
struct CastSides<'a> {
    value: &'a Expression,
    source: &'a Type,
    target: &'a Type,
    span: Span,
}

/// What `as` makes of a cast with an enum on one side.
enum EnumCast {
    /// No enum is on either side: the numeric rules decide.
    Numeric,
    /// An enum without payloads, to the integer of its variant's position.
    ToPosition,
    /// An integer, to the optional of an enum without payloads: the variant
    /// at that position, or `None`.
    FromPosition,
    /// The cast is refused, and was reported.
    Refused,
}

impl TypeChecker {
    /// Infers the type of a cast expression (e.g., `x as float`).
    pub(crate) fn infer_cast(
        &mut self,
        value_expr: &Expression,
        target_type_expr: &Expression,
        span: Span,
        context: &mut Context,
    ) -> Type {
        let source_ty = self.infer_expression(value_expr, context);
        let target_ty = self.resolve_type_expression(target_type_expr, context);

        // The value failed to check, and that is reported where it did.
        if source_ty.kind == TypeKind::Error {
            return source_ty;
        }

        let sides = CastSides {
            value: value_expr,
            source: &source_ty,
            target: &target_ty,
            span,
        };
        match self.judge_enum_cast(&sides) {
            EnumCast::Refused => return Self::error_type(),
            EnumCast::FromPosition => return target_ty,
            EnumCast::ToPosition => {}
            EnumCast::Numeric => {
                if !self.judge_numeric_cast(&sides) {
                    return Self::error_type();
                }
            }
        }

        self.release_cast_float_literal(value_expr);
        if context.in_gpu_function {
            self.reject_device_wide_integer(&target_ty.kind, target_type_expr.span);
            self.release_cast_gpu_literal(value_expr, &target_ty.kind);
        }
        self.record_cast_requirement(&source_ty, &target_ty, context);
        target_ty
    }

    /// Whether `as` between two numeric types is accepted, reporting it
    /// where it is not.
    fn judge_numeric_cast(&mut self, sides: &CastSides) -> bool {
        // A parameter has no type to judge here, the way it has none for
        // arithmetic: the body states that it casts the parameter, and every
        // site that pins it answers for the type it pins it to — see
        // `instantiation_requirements`. The target is judged below either way,
        // because a body writes it as a type name rather than deferring it.
        let source_is_a_parameter = matches!(sides.source.kind, TypeKind::Generic(..));
        if !source_is_a_parameter && !self.casts_from(sides.source) {
            self.refuse_cast_from(sides.source, sides.target, sides.span);
            return false;
        }
        if !self.is_numeric_type(&sides.target.kind) {
            self.refuse_cast_to(sides.source, sides.target, sides.span);
            return false;
        }
        true
    }

    /// Whether a value of `source` can be cast from.
    ///
    /// The one statement of the rule, so that a site answering a cast written
    /// against a generic parameter judges the instantiation by replaying what
    /// the body itself applied rather than by forming a second opinion that
    /// would have to be kept in step with this one by hand.
    pub(crate) fn casts_from(&self, source: &Type) -> bool {
        self.is_numeric_type(&source.kind)
    }

    /// Refuses `as` from `source`, a type that holds no number.
    fn refuse_cast_from(&mut self, source: &Type, target: &Type, span: Span) {
        let help = if spelled(source) == crate::ast::types::STRING_TYPE_NAME {
            "read the number out of the text with `.to_int()` or `.to_float()`, which give \
             `None` when it holds no number"
        } else {
            "`as` converts between numeric types only; convert this value another way"
        };
        self.report_type_mismatch(
            DiagnosticCode::TypInvalidCast,
            format!(
                "cannot cast from non-numeric type `{}` to `{}`",
                spelled(source),
                spelled(target)
            ),
            span,
            TypeSides::wanting("a numeric type", source),
            help.to_string(),
        );
    }

    /// Refuses `as` to `target`, a type that holds no number.
    fn refuse_cast_to(&mut self, source: &Type, target: &Type, span: Span) {
        let help = if spelled(target) == crate::ast::types::STRING_TYPE_NAME {
            "format the value as text with an f-string, e.g. `f\"{x}\"`"
        } else {
            "`as` converts to numeric types only; build the value another way"
        };
        self.report_type_mismatch(
            DiagnosticCode::TypInvalidCast,
            format!(
                "cannot cast from `{}` to non-numeric type `{}`",
                spelled(source),
                spelled(target)
            ),
            span,
            TypeSides {
                expected: "a numeric type".to_string(),
                found: spelled(target),
            },
            help.to_string(),
        );
    }

    /// Judges a cast with an enum on one side: a value of an enum without
    /// payloads converts to its position, and an integer back to the
    /// optional of such an enum.
    fn judge_enum_cast(&mut self, sides: &CastSides) -> EnumCast {
        if let Some(fieldless) = self.enum_fieldlessness(sides.source) {
            return self.judge_cast_to_position(sides, fieldless);
        }
        let (read_back, is_optional) = if let TypeKind::Option(inner) = &sides.target.kind {
            (inner.as_ref(), true)
        } else {
            (sides.target, false)
        };
        match self.enum_fieldlessness(read_back) {
            Some(fieldless) => {
                self.judge_cast_from_position(sides, read_back, fieldless, is_optional)
            }
            None => EnumCast::Numeric,
        }
    }

    /// Whether `ty` is an enum, and if so whether none of its variants
    /// carries a payload; `None` for any other type.
    fn enum_fieldlessness(&self, ty: &Type) -> Option<bool> {
        let TypeKind::Custom(name, _) = &ty.kind else {
            return None;
        };
        if let Some(TypeDefinition::Enum(definition)) =
            self.type_table.global_type_definitions.get(name)
        {
            return Some(definition.is_fieldless());
        }
        None
    }

    /// Judges `as` from a value of an enum, to an integer type.
    fn judge_cast_to_position(&mut self, sides: &CastSides, fieldless: bool) -> EnumCast {
        if !fieldless {
            self.refuse_payload_cast(sides, sides.source);
            return EnumCast::Refused;
        }
        if !self.is_integer(sides.target) {
            self.report_type_mismatch(
                DiagnosticCode::TypInvalidCast,
                format!(
                    "cannot cast `{}` to `{}`: an enum converts to its position, an integer",
                    spelled(sides.source),
                    spelled(sides.target)
                ),
                sides.span,
                TypeSides {
                    expected: "an integer type".to_string(),
                    found: spelled(sides.target),
                },
                format!(
                    "cast to an integer type and convert that: `({} as int) as {}`",
                    written_value(sides.value),
                    spelled(sides.target)
                ),
            );
            return EnumCast::Refused;
        }
        if !self.holds_every_position(sides) {
            return EnumCast::Refused;
        }
        EnumCast::ToPosition
    }

    /// Whether the integer type a cast targets holds the last position of the
    /// enum it casts, reporting the cast where it does not: a narrower type
    /// would wrap the positions past it into the ones below.
    fn holds_every_position(&mut self, sides: &CastSides) -> bool {
        let TypeKind::Custom(name, _) = &sides.source.kind else {
            return true;
        };
        let Some(TypeDefinition::Enum(definition)) =
            self.type_table.global_type_definitions.get(name)
        else {
            return true;
        };
        let count = definition.declared_order.len();
        let last = count.saturating_sub(1) as i128;
        if integer_fits_width(last, &sides.target.kind) {
            return true;
        }
        let target = spelled(sides.target);
        let wider = narrowest_holding(last, &sides.target.kind);
        self.report_type_mismatch(
            DiagnosticCode::TypInvalidCast,
            format!(
                "`{}` has {count} variants; position {last} does not fit in `{target}`",
                spelled(sides.source)
            ),
            sides.span,
            TypeSides {
                expected: format!("an integer type holding {last}"),
                found: target,
            },
            match wider {
                Some(wider) => format!("cast to a wider integer such as `{wider}` or `int`"),
                None => "cast to a wider integer such as `int`".to_string(),
            },
        );
        false
    }

    /// Judges `as` from a number to the enum `read_back`, written as its
    /// optional when `is_optional`.
    fn judge_cast_from_position(
        &mut self,
        sides: &CastSides,
        read_back: &Type,
        fieldless: bool,
        is_optional: bool,
    ) -> EnumCast {
        if !fieldless {
            self.refuse_payload_cast(sides, read_back);
            return EnumCast::Refused;
        }
        if !self.is_integer(sides.source) {
            self.report_type_mismatch(
                DiagnosticCode::TypInvalidCast,
                format!(
                    "cannot cast `{}` to `{}`: an enum is read back from its position, an integer",
                    spelled(sides.source),
                    spelled(sides.target)
                ),
                sides.span,
                TypeSides::wanting("an integer type", sides.source),
                "convert the value to an integer first".to_string(),
            );
            return EnumCast::Refused;
        }
        if !is_optional {
            self.refuse_plain_enum_target(sides);
            return EnumCast::Refused;
        }
        EnumCast::FromPosition
    }

    /// Refuses `n as Kind`: not every number is the position of a variant,
    /// so the cast that reads one back gives an optional.
    fn refuse_plain_enum_target(&mut self, sides: &CastSides) {
        let target = spelled(sides.target);
        self.report_type_mismatch(
            DiagnosticCode::TypInvalidCast,
            format!(
                "cannot cast `{}` to `{target}`: not every `{}` is a `{target}`",
                spelled(sides.source),
                spelled(sides.source)
            ),
            sides.span,
            TypeSides {
                expected: format!("{target}?"),
                found: target.clone(),
            },
            format!(
                "write `{} as {target}?`, which is `None` when the number is the position of no \
                 variant, and match the `None` case",
                written_value(sides.value)
            ),
        );
    }

    /// Refuses `as` to or from `enumeration`, an enum whose variants carry
    /// payloads: a value of it is more than a position.
    fn refuse_payload_cast(&mut self, sides: &CastSides, enumeration: &Type) {
        self.report_type_mismatch(
            DiagnosticCode::TypInvalidCast,
            format!(
                "cannot cast `{}` to `{}`: the variants of `{}` carry payloads, so a value of it \
                 is more than a position",
                spelled(sides.source),
                spelled(sides.target),
                spelled(enumeration)
            ),
            sides.span,
            TypeSides::wanting("an enum without payloads", enumeration),
            "`as` converts only an enum whose variants carry no payload; match the value and \
             give each variant its number"
                .to_string(),
        );
    }
}

/// The narrowest integer type of the signedness of `target` that holds
/// `value`, named as a repair writes it; `None` when only a 64-bit type or
/// wider does, which the repair names as `int`.
fn narrowest_holding(value: i128, target: &TypeKind) -> Option<&'static str> {
    let signed = integer_sign_and_bits(target, false).is_some_and(|(signed, _)| signed);
    let widths: [(TypeKind, &'static str); 2] = if signed {
        [(TypeKind::I16, "i16"), (TypeKind::I32, "i32")]
    } else {
        [(TypeKind::U16, "u16"), (TypeKind::U32, "u32")]
    };
    (widths.into_iter())
        .find(|(width, _)| integer_fits_width(value, width))
        .map(|(_, name)| name)
}

/// The value of a cast as a repair writes it: a literal or a place as the
/// program spells it, `n` for any other expression.
fn written_value(value: &Expression) -> String {
    if let crate::ast::expression::ExpressionKind::Literal(literal) = &value.node {
        return literal.to_string();
    }
    crate::type_checker::place_reads::place_spelling(value).unwrap_or_else(|| "n".to_string())
}
