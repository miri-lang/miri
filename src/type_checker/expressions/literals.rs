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

use std::rc::Rc;

use crate::ast::factory as ast_factory;
use crate::ast::factory::make_type;
use crate::ast::type_arguments::TypeArgKind;
use crate::ast::types::{Type, TypeKind};
use crate::ast::*;
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::error::type_error::{TypeError, TypeErrorKind};
use crate::type_checker::context::Context;
use crate::type_checker::diagnostics::spelled;
use crate::type_checker::held_sources::SourceOverride;
use crate::type_checker::int_literals::{integer_fits_width, is_integer_width, literal_fits_width};
use crate::type_checker::TypeChecker;

/// Maximum nesting depth for enum type interpolation checks to prevent
/// stack overflow on deeply-nested acyclic enum chains.
const MAX_ENUM_INTERPOLATE_DEPTH: usize = 64;

// Thread-local tracking of depth and visited enums during enum interpolation checks.
// Both depth and visited set are shared across an entire top-level check to properly
// detect cycles and enforce the depth bound, even when can_interpolate() delegates to
// nested check_enum_can_interpolate() calls.
thread_local! {
    static ENUM_INTERPOLATE_STATE: std::cell::RefCell<EnumInterpolateState> =
        std::cell::RefCell::new(EnumInterpolateState {
            depth: 0,
            visited: std::collections::HashSet::new(),
        });
}

struct EnumInterpolateState {
    depth: usize,
    visited: std::collections::HashSet<String>,
}

/// An integer literal held until the type it was written into is known.
#[derive(Debug)]
pub(crate) struct DeferredIntLiteralRange {
    /// The literal expression, so its finally-recorded type can be looked up.
    pub(crate) expr_id: usize,
    pub(crate) value: i128,
    /// The value of a literal written above `i128::MAX`, whose `value` is only
    /// its bit pattern; `None` for every literal an `i128` holds.
    pub(crate) above_i128: Option<u128>,
    pub(crate) span: Span,
    /// The imported module's source the literal is written in, so it is
    /// reported there once every body is checked; `None` for the program's.
    pub(crate) source: Option<Rc<SourceOverride>>,
}

impl DeferredIntLiteralRange {
    /// The value the source wrote, for the diagnostic.
    fn written(&self) -> String {
        self.above_i128
            .map_or_else(|| self.value.to_string(), |value| value.to_string())
    }
}

/// True when an integer type can hold a literal written above `i128::MAX`,
/// `negated` or not: only a `u128` holds one, and only an `i128` holds the one
/// such magnitude whose negation is in range, that of `i128::MIN`.
fn integer_kind_holds_above_i128(kind: &TypeKind, magnitude: u128, negated: bool) -> bool {
    let literal = IntegerLiteral::U128(magnitude);
    if negated {
        literal
            .negated()
            .is_some_and(|value| integer_fits_width(value, kind))
    } else {
        literal_fits_width(&literal, kind)
    }
}

/// True when an integer type can hold `value`. A non-integer recorded type
/// means the literal is being reported for a different reason elsewhere, so
/// it is judged against the default `int`.
fn integer_kind_holds(kind: &TypeKind, value: i128) -> bool {
    if is_integer_width(kind) {
        integer_fits_width(value, kind)
    } else {
        integer_fits_width(value, &TypeKind::Int)
    }
}

/// True when the integer type a literal was recorded at holds the value the
/// source wrote: `value`, or its negation when the literal sits directly under
/// a unary minus.
///
/// A decimal literal is never negative on its own; a negative `value` not under
/// a minus is a hex, binary or octal bit pattern above `i64::MAX` that the
/// parser read as the 64-bit signed value sharing its bits
/// (`0xFFFF_FFFF_FFFF_FFFF` is `-1`). Every 64-bit and wider integer type holds
/// such a pattern whole — an unsigned one as the value those bits spell — and
/// no narrower type does.
fn literal_holds(kind: &TypeKind, value: i128, negated: bool) -> bool {
    if negated {
        return integer_kind_holds(kind, -value);
    }
    if value < 0 {
        return matches!(
            kind,
            TypeKind::Int | TypeKind::I64 | TypeKind::I128 | TypeKind::U64 | TypeKind::U128
        );
    }
    integer_kind_holds(kind, value)
}

/// True when the integer type `kind` holds the value the literal `literal`
/// writes, by the rule a literal written into a declared binding is judged by.
pub(crate) fn integer_literal_holds(literal: &IntegerLiteral, kind: &TypeKind) -> bool {
    match literal.above_i128() {
        Some(magnitude) => integer_kind_holds_above_i128(kind, magnitude, false),
        None => literal_holds(kind, literal.to_i128(), false),
    }
}

/// The value an integer literal writes, as the range diagnostic names it.
pub(crate) fn written_integer_literal(literal: &IntegerLiteral) -> String {
    literal.above_i128().map_or_else(
        || literal.to_i128().to_string(),
        |magnitude| magnitude.to_string(),
    )
}

/// The range diagnostic's message for the literal written `written`, which
/// the integer type `kind` cannot hold.
pub(crate) fn integer_literal_out_of_range_message(written: &str, kind: &TypeKind) -> String {
    match integer_kind_bound(kind) {
        Some((name, max)) => format!(
            "Integer literal '{}' is out of range for {} (max {})",
            written, name, max
        ),
        None => format!(
            "Integer literal '{}' is out of range for the default int type (i64, max {})",
            written,
            i64::MAX
        ),
    }
}

/// The name and maximum of the integer type a literal was written into, or
/// `None` when nothing typed it and the default `int` is the bound.
///
/// The maximum is rendered rather than compared as a number because `u64::MAX`
/// and `u128::MAX` do not fit the `i128` the literal is carried in.
fn integer_kind_bound(kind: &TypeKind) -> Option<(&'static str, String)> {
    match kind {
        TypeKind::I8 => Some(("i8", i8::MAX.to_string())),
        TypeKind::I16 => Some(("i16", i16::MAX.to_string())),
        TypeKind::I32 => Some(("i32", i32::MAX.to_string())),
        TypeKind::I64 => Some(("i64", i64::MAX.to_string())),
        TypeKind::I128 => Some(("i128", i128::MAX.to_string())),
        TypeKind::U8 => Some(("u8", u8::MAX.to_string())),
        TypeKind::U16 => Some(("u16", u16::MAX.to_string())),
        TypeKind::U32 => Some(("u32", u32::MAX.to_string())),
        TypeKind::U64 => Some(("u64", u64::MAX.to_string())),
        TypeKind::U128 => Some(("u128", u128::MAX.to_string())),
        _ => None,
    }
}

impl TypeChecker {
    /// Holds an integer literal for [`Self::report_deferred_int_literal_ranges`],
    /// which rejects one whose value the integer type it is written into cannot
    /// hold; codegen would otherwise truncate it to a different value silently.
    pub(crate) fn check_integer_literal_range(
        &mut self,
        lit: &Literal,
        expr_id: usize,
        span: Span,
        context: &Context,
    ) {
        let Literal::Integer(int_lit) = lit else {
            return;
        };
        let value = int_lit.to_i128();
        let above_i128 = int_lit.above_i128();
        // Kernel code is bounded by the device's 32-bit lanes, whatever width
        // the source wrote, so this runs before the wide-type exemption below.
        if context.in_gpu_function {
            self.hold_gpu_int_literal_range(expr_id, value, above_i128, span);
            return;
        }
        // The bound cannot be decided here: a literal is inferred before the
        // type it is written into is known — a declaration, argument, field,
        // element, assignment or return may record it at any integer width.
        // Every literal is held and judged against the type finally recorded
        // for it, once the widening pass has had its say.
        self.deferred_int_literal_ranges
            .push(DeferredIntLiteralRange {
                expr_id,
                value,
                above_i128,
                span,
                source: self
                    .held_literal_sources
                    .share(self.modules.current_source_override.as_ref()),
            });
    }

    /// Reports every held integer literal that the type finally recorded for it
    /// cannot hold, naming that type rather than the default `int`.
    ///
    /// Runs once the bodies are checked, so a literal that took a wider type
    /// from the parameter, field, element or annotation it was written into has
    /// already been recorded at that width and is no longer out of range.
    pub(crate) fn report_deferred_int_literal_ranges(&mut self) {
        for held in std::mem::take(&mut self.deferred_int_literal_ranges) {
            let recorded = self
                .type_table
                .types
                .get(&held.expr_id)
                .map(|ty| ty.kind.clone())
                .unwrap_or(TypeKind::Int);
            let negated = self.negated_int_literals.contains(&held.expr_id);
            let holds = match held.above_i128 {
                Some(magnitude) => integer_kind_holds_above_i128(&recorded, magnitude, negated),
                None => literal_holds(&recorded, held.value, negated),
            };
            if holds {
                continue;
            }
            // The type the source asked for is named where there is one, so the
            // bound in the message is the one that actually applies. A literal
            // nothing typed keeps the wording it always had.
            let written = if negated {
                format!("-{}", held.written())
            } else {
                held.written()
            };
            let message = integer_literal_out_of_range_message(&written, &recorded);
            self.report_in_source(held.source.as_deref(), |this| {
                this.report_error(
                    DiagnosticCode::TypIntegerLiteralOutOfRange,
                    message,
                    held.span,
                );
            });
        }
    }

    /// Reports a regex literal or pattern that no class in scope can build or
    /// test: none declares a method marked `attribute`.
    pub(crate) fn report_missing_regex_hook(&mut self, attribute: &str, span: Span) {
        let error = TypeError::new(
            TypeErrorKind::InvalidRegexLiteral {
                reason: format!(
                    "no class in scope declares a `@{attribute}` method; import the module that declares the regex type"
                ),
            },
            span,
        );
        self.report_typed_error(error);
    }

    /// Validates a regex literal by checking flags and compiling the pattern.
    pub(crate) fn check_regex_literal(&mut self, lit: &Literal, span: Span, context: &Context) {
        let Literal::Regex(token) = lit else {
            return;
        };

        if context.in_gpu_function {
            self.report_error(DiagnosticCode::TypFunctionSignature,
                format!(
                    "Regex literals cannot be used inside {}; use Regex.compile() at host level and pass it as a parameter",
                    context.device_code_name()
                ),
                span,
            );
            return;
        }

        if crate::type_checker::literal_hooks::regex_literal(
            &self.type_table.global_type_definitions,
        )
        .is_none()
        {
            self.report_missing_regex_hook(crate::ast::PATTERN_LITERAL_ATTRIBUTE, span);
            return;
        }

        if token.global {
            let error = TypeError::new(
                TypeErrorKind::InvalidRegexLiteral {
                    reason: "Regex literal does not support the 'g' flag; use find_all() for global matching"
                        .to_string(),
                },
                span,
            );
            self.report_typed_error(error);
            return;
        }

        let pattern = build_regex_pattern(
            &token.body,
            token.ignore_case,
            token.multiline,
            token.dot_all,
            token.unicode,
        );

        if let Err(e) = regex::Regex::new(&pattern) {
            let error = TypeError::new(
                TypeErrorKind::InvalidRegexLiteral {
                    reason: format!("{}", e),
                },
                span,
            );
            self.report_typed_error(error);
        }
    }

    /// A float literal is width-less in the source, so — like an integer
    /// literal, which is always `Int` here — it infers as the target's default
    /// float width and takes a narrower one only from a context that declares
    /// it. The `F32` spelling appears only on literals the compiler synthesizes
    /// itself (a reduce identity, a frame uniform), which choose their width
    /// deliberately and keep it.
    pub(crate) fn infer_literal(&self, lit: &Literal, context: &Context) -> Type {
        match lit {
            Literal::Integer(_) => ast_factory::make_type(TypeKind::Int),
            Literal::Float(f) => match f {
                FloatLiteral::F32(_) => ast_factory::make_type(TypeKind::F32),
                FloatLiteral::F64(_) => ast_factory::make_type(
                    crate::type_checker::float_literals::default_float_literal_width(context),
                ),
            },
            Literal::Boolean(_) => ast_factory::make_type(TypeKind::Boolean),
            Literal::String(_) => ast_factory::make_type(TypeKind::String),
            Literal::Identifier(_) => ast_factory::make_type(TypeKind::Identifier),
            Literal::Regex(_) => {
                match crate::type_checker::literal_hooks::regex_literal(
                    &self.type_table.global_type_definitions,
                ) {
                    Some(hook) => ast_factory::make_type(TypeKind::Custom(hook.class, None)),
                    None => Self::error_type(),
                }
            }
            Literal::None => ast_factory::make_type(TypeKind::Option(Box::new(
                ast_factory::make_type(TypeKind::Void),
            ))),
        }
    }

    pub(crate) fn infer_formatted_string(
        &mut self,
        parts: &[Expression],
        context: &mut Context,
    ) -> Type {
        for part in parts {
            let part_type = self.infer_expression(part, context);
            // Literal string segments are always fine; only validate interpolated expressions.
            if !matches!(&part.node, ExpressionKind::Literal(Literal::String(_)))
                && !self.can_interpolate(&part_type.kind)
            {
                self.report_error(
                    DiagnosticCode::TypStringInterpolationType,
                    format!(
                        "Type '{}' cannot be used in string interpolation",
                        spelled(&part_type)
                    ),
                    part.span,
                );
            }
        }
        make_type(TypeKind::String)
    }

    /// Returns `true` if a value of this type can be converted to a string
    /// for use in formatted string interpolation.
    ///
    /// Supports scalars (int, float, bool, string), Option<T>, Result<T, E>,
    /// and user-defined enums. For Option and Result, the payloads must
    /// recursively support interpolation. For user enums, all variant payloads
    /// must recursively support interpolation.
    ///
    /// Returns `false` for collection types (List, Map, Set) and unresolved
    /// generics, which are not formattable.
    pub(crate) fn can_interpolate(&self, kind: &TypeKind) -> bool {
        match kind {
            // Scalar types that have simple to-string conversions
            TypeKind::String
            | TypeKind::Boolean
            | TypeKind::Int
            | TypeKind::I8
            | TypeKind::I16
            | TypeKind::I32
            | TypeKind::I64
            | TypeKind::I128
            | TypeKind::U8
            | TypeKind::U16
            | TypeKind::U32
            | TypeKind::U64
            | TypeKind::U128
            | TypeKind::Float
            | TypeKind::F32
            | TypeKind::F64
            | TypeKind::Error => true,

            // Option<T>: T must be interpolatable
            TypeKind::Option(inner) => self.can_interpolate(&inner.kind),

            // Result<T, E> (parser form): both T and E must be interpolatable
            // This is kept for defensive handling; the type checker normalizes
            // Result to Custom form, but both forms may reach lowering.
            TypeKind::Result(ok_expr, err_expr) => {
                // Recursively check both type arguments' formatability.
                // Each argument's type is read off the argument rather than looked
                // up, so this is safe without circularity.
                let check_expr = |expr: &TypeArgument| -> bool {
                    match &expr.node {
                        TypeArgKind::Type(t, _) => self.can_interpolate(&t.kind),
                        TypeArgKind::Value(_) => false,
                    }
                };
                check_expr(ok_expr) && check_expr(err_expr)
            }

            // Custom type: check if it's an enum and all payloads are interpolatable
            TypeKind::Custom(name, type_args) => {
                self.check_enum_can_interpolate(name, type_args.as_deref())
            }

            // Unresolved generics and type sets cannot be formatted
            TypeKind::Generic(_, _) | TypeKind::OneOf(_) => false,

            // Collections are not formattable
            TypeKind::List(_)
            | TypeKind::Map(_, _)
            | TypeKind::Set(_)
            | TypeKind::Array(_, _)
            | TypeKind::Tuple(_)
            | TypeKind::Identifier
            | TypeKind::Void => false,

            // Future types are not formattable
            TypeKind::Future(_) => false,

            // Meta and Linear are not formattable
            TypeKind::Meta(_)
            | TypeKind::Linear(_)
            | TypeKind::RawPtr
            | TypeKind::F16
            | TypeKind::Function(_) => false,
        }
    }

    /// Check if an enum type can be interpolated.
    ///
    /// An enum can be interpolated if all of its variant payloads
    /// can be interpolated. This method uses a cycle guard to detect
    /// direct and mutual recursion in enum definitions. A self-referential
    /// enum like `enum Wrapper: Wrap(Wrapper)` or mutually-recursive enums
    /// like `enum A: X(B)` and `enum B: Y(A)` cannot be interpolated
    /// because rendering would require infinite recursion.
    ///
    /// Collection types (List, Map, Set, Array) are never formattable,
    /// which also blocks indirect recursion like `enum Json: Value([Json]?)`.
    ///
    /// A depth bound prevents stack overflow on deeply-nested acyclic chains,
    /// where the cycle guard alone cannot help.
    fn check_enum_can_interpolate(&self, name: &str, type_args: Option<&[TypeArgument]>) -> bool {
        ENUM_INTERPOLATE_STATE.with(|state| {
            let mut s = state.borrow_mut();
            let is_top_level = s.depth == 0;

            // At the top level, start fresh. At nested levels, reuse the same
            // state to properly detect cycles across the entire chain.
            if is_top_level {
                s.visited.clear();
            }

            drop(s);
            let result = self.check_enum_can_interpolate_impl(name, type_args);

            // Reset state at the top level.
            if is_top_level {
                let mut s = state.borrow_mut();
                s.visited.clear();
                s.depth = 0;
            }

            result
        })
    }

    fn check_enum_can_interpolate_impl(
        &self,
        name: &str,
        type_args: Option<&[TypeArgument]>,
    ) -> bool {
        let should_return_early = ENUM_INTERPOLATE_STATE.with(|state| {
            let mut s = state.borrow_mut();

            // Check and increment depth.
            if s.depth >= MAX_ENUM_INTERPOLATE_DEPTH {
                return true; // Signal to return false
            }
            s.depth += 1;

            // If already visited, we've detected a cycle.
            if s.visited.contains(name) {
                s.depth -= 1;
                return true; // Signal to return false
            }

            false // Signal to continue
        });

        if should_return_early {
            return false;
        }

        let Some(crate::type_checker::context::TypeDefinition::Enum(enum_def)) =
            self.type_table.global_type_definitions.get(name)
        else {
            ENUM_INTERPOLATE_STATE.with(|state| {
                state.borrow_mut().depth -= 1;
            });
            return false;
        };

        // Mark this enum as visited before checking its payloads.
        ENUM_INTERPOLATE_STATE.with(|state| {
            state.borrow_mut().visited.insert(name.to_string());
        });

        // Check that all variant payloads are formattable.
        let result = enum_def.variants.values().all(|payload_types| {
            payload_types.iter().all(|payload_ty| {
                // Substitute generic type parameters if this is a generic enum.
                let concrete_kind = crate::type_checker::generics::substitute_generic_field_kind(
                    &payload_ty.kind,
                    type_args,
                    enum_def.generics.as_ref(),
                );

                // Recursively check if the concrete type is interpolatable.
                // Depth and visited set are maintained via thread-local state.
                match &concrete_kind {
                    crate::ast::types::TypeKind::Custom(other_name, other_args) => {
                        self.check_enum_can_interpolate_impl(other_name, other_args.as_deref())
                    }
                    _ => self.can_interpolate(&concrete_kind),
                }
            })
        });

        // Remove this enum from visited before returning.
        // This allows it to be visited in different recursive branches.
        ENUM_INTERPOLATE_STATE.with(|state| {
            let mut s = state.borrow_mut();
            s.visited.remove(name);
            s.depth -= 1;
        });

        result
    }
}

/// Builds a regex pattern string from a body and flags.
///
/// Maps regex flags to inline prefixes: `i` → `(?i)`, `m` → `(?m)`, `s` → `(?s)`, `u` → `(?u)`.
/// Combined flags are merged into a single group (e.g., `(?im)` for both ignore_case and multiline).
/// This function is shared by the type checker (to validate patterns) and MIR lowering (to construct Regex values).
pub(crate) fn build_regex_pattern(
    body: &str,
    ignore_case: bool,
    multiline: bool,
    dot_all: bool,
    unicode: bool,
) -> String {
    let mut prefix = String::new();

    if ignore_case {
        prefix.push('i');
    }
    if multiline {
        prefix.push('m');
    }
    if dot_all {
        prefix.push('s');
    }
    if unicode {
        prefix.push('u');
    }

    if prefix.is_empty() {
        body.to_string()
    } else {
        format!("(?{}){}", prefix, body)
    }
}
