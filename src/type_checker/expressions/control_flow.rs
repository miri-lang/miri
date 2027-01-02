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

use crate::ast::factory::make_type;
use crate::ast::types::{Type, TypeKind};
use crate::ast::*;
use crate::diagnostics::repair::{RepairRequest, VariantPatternSite};
use crate::diagnostics::DiagnosticCode;
use crate::error::diagnostic::RelatedNote;
use crate::error::syntax::Span;
use crate::error::type_error::{TypeError, TypeErrorKind};
use crate::type_checker::context::{Context, EnumDefinition, SymbolInfo, TypeDefinition};
use crate::type_checker::diagnostics::spelled;
use crate::type_checker::expressions::branch_values::BranchValue;
use crate::type_checker::expressions::constant_patterns::{Arms, ResolvedArms};
use crate::type_checker::expressions::literals::{
    integer_literal_holds, integer_literal_out_of_range_message, written_integer_literal,
};
use crate::type_checker::float_literals::is_float_width;
use crate::type_checker::pattern_coverage::{row_of, Constructor, Coverage, CoverageRow};
use crate::type_checker::TypeChecker;
use std::collections::{HashMap, HashSet};

/// The rows the unguarded arms of a match contribute to its coverage: one per
/// pattern, alternatives included. A guard can fail, so a guarded arm covers
/// nothing, and neither does a pattern with a test of its own.
fn coverage_rows<'a>(arms: &Arms<'a>) -> Vec<CoverageRow<'a>> {
    arms.iter()
        .filter(|arm| arm.guard.is_none())
        .flat_map(|arm| arm.untested_patterns().map(row_of))
        .collect()
}

/// The id of the construct an arm `body` ends on when that construct yields
/// the arm's value through branches of its own: a `match`, or an `if` with an
/// `else`. When the arm's value is not read, neither is that construct's.
fn unread_tail_id(body: &Statement) -> Option<usize> {
    match &body.node {
        StatementKind::Block(stmts) => stmts.last().and_then(unread_tail_id),
        StatementKind::Expression(expr) if matches!(expr.node, ExpressionKind::Match(..)) => {
            Some(expr.id)
        }
        StatementKind::If(_, _, Some(_), _) => Some(body.id),
        StatementKind::Expression(_)
        | StatementKind::If(_, _, None, _)
        | StatementKind::Variable(..)
        | StatementKind::While(..)
        | StatementKind::For(..)
        | StatementKind::Forall { .. }
        | StatementKind::GpuFrame(..)
        | StatementKind::GpuFrameBlock(_)
        | StatementKind::Return(_)
        | StatementKind::Break
        | StatementKind::Continue
        | StatementKind::FunctionDeclaration(_)
        | StatementKind::Struct(..)
        | StatementKind::Enum(..)
        | StatementKind::Class(_)
        | StatementKind::Trait(..)
        | StatementKind::Type(..)
        | StatementKind::RuntimeFunctionDeclaration(..)
        | StatementKind::IntrinsicFunctionDeclaration(..)
        | StatementKind::Use(..)
        | StatementKind::Empty => None,
    }
}

/// Whether one of `rows` matches any value.
fn has_catch_all(rows: &[CoverageRow]) -> bool {
    rows.iter()
        .any(|row| row.first().is_some_and(Option::is_none))
}

/// The help of a match that leaves `missing` without an arm, each case
/// spelled as an arm would write it.
fn missing_arm_help(missing: &str) -> String {
    format!("add an arm for '{missing}'; a guarded arm covers nothing, because its guard can fail.")
}

/// The enum facts an exhaustiveness check consults, detached from the definition.
struct EnumMatchFacts {
    remaining_variants: HashSet<String>,
    module: String,
    non_exhaustive: bool,
}

/// Whether the integer literal pattern `literal` matched against `subject`
/// is judged at the subject's width: an integer type of at most 64 bits, and
/// a literal that writes no negative bit pattern.
///
/// TODO: a hex, binary or octal pattern above `i64::MAX` (read as a negative
/// value) and a 128-bit subject keep the general compatibility check. Lowering
/// takes a pattern's value at the literal's own width rather than the
/// subject's, so `0xFFFF_FFFF_FFFF_FFFF` against a `u64` would compare
/// against 255, and code generation cannot yet compare a 128-bit subject with
/// a constant; widening the rule to them waits for both comparisons to be
/// made at the subject's width.
fn is_compared_at_subject_width(literal: &IntegerLiteral, subject: &TypeKind) -> bool {
    let at_most_64_bits = crate::ast::types::integer_sign_and_bits(subject, false)
        .is_some_and(|(_, bits)| bits <= 64);
    at_most_64_bits && (literal.above_i128().is_some() || literal.to_i128() >= 0)
}

impl TypeChecker {
    /// Returns `true` if the given expression is an assignment of any form.
    ///
    /// Detects all assignment operators: `=`, `+=`, `-=`, `*=`, `/=`, `%=`.
    fn is_assignment_expression(&self, expr: &Expression) -> bool {
        matches!(expr.node, ExpressionKind::Assignment(_, _, _))
    }

    /// Returns `true` if the given arm body produces a value of its own.
    ///
    /// An assignment performs a side effect; it does not produce a value the
    /// surrounding construct can hand back. Such an arm therefore constrains
    /// nothing about what the other arms produce.
    ///
    /// A block arm is judged by the expression it yields, its last statement,
    /// as the same arm written on one line would be.
    fn arm_produces_value(&self, body: &Statement) -> bool {
        super::types::yielded_expression(body)
            .is_none_or(|expr| !self.is_assignment_expression(expr))
    }

    pub(crate) fn infer_match(
        &mut self,
        subject: &Expression,
        branches: &[MatchBranch],
        (match_id, span): (usize, Span),
        context: &mut Context,
    ) -> Type {
        let (subject_type, resolved) =
            self.check_match_subject(subject, (match_id, branches), span, context);
        if branches.is_empty() {
            return make_type(TypeKind::Void);
        }
        let arms = Arms::new(branches, resolved.compared());
        let ty = self.infer_match_body_type((subject, &subject_type), &arms, span, context);
        self.record_constant_patterns(match_id, resolved);
        ty
    }

    /// Types a match whose value nobody reads as a statement, of type Void:
    /// each arm discards its own value, so the arms need not agree, and a
    /// match or `if` ending an arm is read by nobody either. An arm is
    /// refused for discarding a value a statement could not discard: one
    /// whose type must be used, or one device code cannot produce.
    pub(crate) fn infer_unread_match(
        &mut self,
        subject: &Expression,
        branches: &[MatchBranch],
        (match_id, span): (usize, Span),
        context: &mut Context,
    ) -> Type {
        let (subject_type, resolved) =
            self.check_match_subject(subject, (match_id, branches), span, context);
        let tails = branches
            .iter()
            .filter_map(|branch| unread_tail_id(&branch.body));
        context.unread_values.extend(tails);
        let arms = Arms::new(branches, resolved.compared());
        let (arm_types, _) = self.infer_arm_types((subject, &subject_type), &arms, span, context);
        self.record_constant_patterns(match_id, resolved);
        for (branch, (arm_type, arm_span)) in branches.iter().zip(&arm_types) {
            if self.arm_produces_value(&branch.body) {
                let value = super::types::yielded_expression(&branch.body);
                self.refuse_discarded_value(value, arm_type, context, *arm_span);
            }
        }
        make_type(TypeKind::Void)
    }

    /// Types the subject of a match, resolves each name in the arms'
    /// patterns that names a constant, and checks that the patterns cover the
    /// subject, returning the subject's type and the arms as resolved.
    fn check_match_subject(
        &mut self,
        subject: &Expression,
        (match_id, branches): (usize, &[MatchBranch]),
        match_span: Span,
        context: &mut Context,
    ) -> (Type, ResolvedArms) {
        // The subject is matched, not built at the type the match is declared
        // to produce: only the arms are.
        let declared = context.declared_literal.take();
        let subject_type = self.infer_expression(subject, context);
        context.declared_literal = declared;
        let resolved = self.resolve_constant_patterns(
            (match_id, branches),
            (match_span, &subject_type),
            context,
        );
        let arms = Arms::new(branches, resolved.compared());
        if resolved.compared().is_some() {
            self.refuse_repeated_arms(&arms, match_span);
        }

        // A pattern that named a constructor without its enum never resolved,
        // so the match covers no variant at all. Reporting it non-exhaustive on
        // top of that would tell the author to add an arm they already wrote,
        // and every name those patterns bind would be reported undefined in the
        // arm bodies. One report for one mistake: the prefix is missing.
        let unresolved = unresolved_variant_patterns(&subject_type, branches);
        if unresolved.is_empty() {
            // Exhaustiveness is a property of the subject's variant set, so the
            // report points at the subject rather than at the `match` keyword:
            // that is the expression whose type the author has to cover.
            self.check_exhaustiveness_enum(&subject_type, &arms, subject.span, context);
            self.check_exhaustiveness_option(&subject_type, &arms, subject.span, context);
            self.check_exhaustiveness_values(&subject_type, &arms, subject.span, context);
        } else {
            self.report_unresolved_variant_patterns(&subject_type, &unresolved);
        }
        (subject_type, resolved)
    }

    /// Reports every pattern that named a variant constructor without its enum
    /// as one diagnostic.
    ///
    /// The first is the primary; the rest hang off it as related notes carrying
    /// their own location, because they are the same mistake repeated and one
    /// repair covers them all.
    fn report_unresolved_variant_patterns(
        &mut self,
        subject_type: &Type,
        unresolved: &[UnresolvedVariantPattern],
    ) {
        let Some((primary, echoes)) = unresolved.split_first() else {
            return;
        };
        let qualified = |pattern: &UnresolvedVariantPattern| {
            unqualified_variant_message(
                subject_enum_name(subject_type).unwrap_or("EnumName"),
                &pattern.variant,
            )
        };
        let related = echoes
            .iter()
            .map(|echo| RelatedNote::at(qualified(echo), echo.span))
            .collect();
        let help = subject_enum_name(subject_type)
            .map(|enum_name| unqualified_variant_help(enum_name, &primary.variant));
        let repair =
            subject_enum_name(subject_type).map(|enum_name| RepairRequest::QualifyVariantPattern {
                enum_name: enum_name.to_string(),
                sites: unresolved
                    .iter()
                    .map(|pattern| VariantPatternSite {
                        start: pattern.span.start,
                        variant: pattern.variant.clone(),
                    })
                    .collect(),
            });
        self.report_error_with_related(
            DiagnosticCode::TypEnumVariant,
            qualified(primary),
            primary.span,
            help,
            related,
            repair,
        );
    }

    /// Refuses `variant`, a variant of `enum_name` a pattern spanning `span`
    /// names bare where it would bind a new name, with the enum's prefix as
    /// the repair: an upper-case name is never a binding, and this one names
    /// the variant the author meant.
    pub(crate) fn refuse_unqualified_variant(
        &mut self,
        enum_name: &str,
        variant: &str,
        span: Span,
    ) {
        let repair = RepairRequest::QualifyVariantPattern {
            enum_name: enum_name.to_string(),
            sites: vec![VariantPatternSite {
                start: span.start,
                variant: variant.to_string(),
            }],
        };
        self.report_error_with_related(
            DiagnosticCode::TypEnumVariant,
            unqualified_variant_message(enum_name, variant),
            span,
            Some(unqualified_variant_help(enum_name, variant)),
            Vec::new(),
            Some(repair),
        );
    }

    /// The enum `subject_type` names when `name` is one of its variants.
    pub(crate) fn variant_enum_of<'s>(
        &self,
        name: &str,
        subject_type: &'s Type,
        context: &Context,
    ) -> Option<&'s str> {
        let enum_name = subject_enum_name(subject_type)?;
        let definition = self.find_enum_definition(enum_name, context)?;
        definition.variants.contains_key(name).then_some(enum_name)
    }

    /// Checks exhaustiveness for enum types in match expressions.
    fn check_exhaustiveness_enum(
        &mut self,
        subject_type: &Type,
        arms: &Arms<'_>,
        span: Span,
        context: &mut Context,
    ) {
        let TypeKind::Custom(name, _) = &subject_type.kind else {
            return;
        };
        let Some(EnumMatchFacts {
            mut remaining_variants,
            module,
            non_exhaustive,
        }) = self.find_enum_match_facts(name, context)
        else {
            return;
        };

        let has_catch_all =
            self.extract_covered_enum_variants(name, arms, &mut remaining_variants, context);

        // An open variant set makes listing today's variants insufficient: only a
        // catch-all keeps the match compiling when a variant is added later. Inside
        // the defining module the full set is enforced, so its own matches are
        // updated alongside the new variant.
        //
        // `module` is stamped once where the enum is declared and never rewritten,
        // so re-exporting or transitively importing the enum still compares against
        // the module that owns the variants.
        if non_exhaustive && module != self.modules.current_module {
            if !has_catch_all {
                self.report_typed_error(TypeError::new(
                    TypeErrorKind::NonExhaustiveEnumNeedsCatchAll {
                        enum_name: name.clone(),
                        module,
                    },
                    span,
                ));
            }
            return;
        }

        if !has_catch_all && !remaining_variants.is_empty() {
            let mut missing: Vec<_> = remaining_variants.into_iter().collect();
            missing.sort();
            let shown = crate::type_checker::diagnostics::shown_type_name(name);
            // A bare variant name in an arm binds a variable, so the help
            // names each variant the way its pattern is written.
            let arms: Vec<String> = missing.iter().map(|v| format!("{shown}.{v}")).collect();
            self.report_error_with_help(
                DiagnosticCode::TypEnumVariant,
                format!(
                    "Non-exhaustive match on Enum '{shown}'. Missing variants: {}",
                    missing.join(", ")
                ),
                span,
                missing_arm_help(&arms.join(", ")),
            );
        }
    }

    /// The enum `name` resolves to here, innermost scope first.
    fn find_enum_definition<'d>(
        &'d self,
        name: &str,
        context: &'d Context,
    ) -> Option<&'d EnumDefinition> {
        let name = self.written_type_identity(name);
        context
            .type_definitions
            .iter()
            .rev()
            .find_map(|scope| match scope.get(name) {
                Some(TypeDefinition::Enum(def)) => Some(def),
                _ => None,
            })
            .or_else(|| match self.type_table.global_type_definitions.get(name) {
                Some(TypeDefinition::Enum(def)) => Some(def),
                _ => None,
            })
    }

    /// Everything exhaustiveness checking needs from an enum definition, owned so
    /// the borrow of the definition ends before diagnostics are reported. Only the
    /// variant names are copied; the generics and method tables are left untouched.
    fn find_enum_match_facts(&self, name: &str, context: &Context) -> Option<EnumMatchFacts> {
        let definition = self.find_enum_definition(name, context)?;
        Some(EnumMatchFacts {
            remaining_variants: definition.variants.keys().cloned().collect(),
            module: definition.module.clone(),
            non_exhaustive: definition.non_exhaustive,
        })
    }

    /// Remove from `remaining_variants` every variant of `enum_name` the
    /// unguarded arms cover, payloads included, and report whether one of
    /// them matches any value.
    fn extract_covered_enum_variants(
        &self,
        enum_name: &str,
        arms: &Arms<'_>,
        remaining_variants: &mut HashSet<String>,
        context: &Context,
    ) -> bool {
        let rows = coverage_rows(arms);
        let arities: HashMap<String, usize> = self
            .find_enum_definition(enum_name, context)
            .map(|definition| {
                definition
                    .variants
                    .iter()
                    .map(|(variant, payloads)| (variant.clone(), payloads.len()))
                    .collect()
            })
            .unwrap_or_default();
        let lookup = |name: &str| self.listed_enum_variants(name, context);
        let coverage = Coverage {
            variants: &lookup,
            optional: self.optional_enum(),
        };
        remaining_variants.retain(|variant| {
            // A pattern names the enum as its module writes it.
            let constructor = Constructor::Variant {
                enum_name: crate::ast::type_identity::source_name(enum_name).to_string(),
                variant: variant.clone(),
            };
            let arity = arities.get(variant).copied().unwrap_or(0);
            !coverage.covers(&rows, &constructor, arity)
        });
        has_catch_all(&rows)
    }

    /// Each variant the enum `name` declares, with its payload count, when
    /// every variant is known here: an enum another module marks as open to
    /// new variants is not.
    fn listed_enum_variants(&self, name: &str, context: &Context) -> Option<Vec<(String, usize)>> {
        let definition = self.find_enum_definition(name, context)?;
        if definition.non_exhaustive && definition.module != self.modules.current_module {
            return None;
        }
        let variants = definition
            .variants
            .iter()
            .map(|(variant, payloads)| (variant.clone(), payloads.len()))
            .collect();
        Some(variants)
    }

    /// Checks exhaustiveness for Option types in match expressions.
    fn check_exhaustiveness_option(
        &mut self,
        subject_type: &Type,
        arms: &Arms<'_>,
        span: Span,
        context: &Context,
    ) {
        if !matches!(subject_type.kind, TypeKind::Option(_)) {
            return;
        }

        let (has_some, has_none, is_exhaustive) = self.extract_option_coverage(arms, context);

        if !(is_exhaustive || has_some && has_none) {
            let Some(optional) = self.optional_enum() else {
                return;
            };
            let mut missing = Vec::new();
            if !has_some {
                missing.push(optional.present_variant.as_str());
            }
            if !has_none {
                missing.push(optional.absent_variant.as_str());
            }
            let missing = missing.join(", ");
            let message = format!(
                "Non-exhaustive match on {}. Missing variants: {missing}",
                optional.name,
            );
            let help = missing_arm_help(&missing);
            self.report_error_with_help(DiagnosticCode::TypEnumVariant, message, span, help);
        }
    }

    /// Whether the unguarded arms cover `Some` (payloads included) and
    /// `None`, and whether one of them matches any value.
    fn extract_option_coverage(&self, arms: &Arms<'_>, context: &Context) -> (bool, bool, bool) {
        let rows = coverage_rows(arms);
        let lookup = |name: &str| self.listed_enum_variants(name, context);
        let coverage = Coverage {
            variants: &lookup,
            optional: self.optional_enum(),
        };
        (
            coverage.covers(&rows, &Constructor::Some, 1),
            coverage.covers(&rows, &Constructor::None, 0),
            has_catch_all(&rows),
        )
    }

    /// Checks exhaustiveness for a subject that is neither an enum nor an
    /// option. A value no arm takes has nothing to yield, so the match must
    /// give it an arm.
    fn check_exhaustiveness_values(
        &mut self,
        subject_type: &Type,
        arms: &Arms<'_>,
        span: Span,
        context: &Context,
    ) {
        if self.is_checked_by_variants(subject_type, context) {
            return;
        }
        let Some((missing, help)) = self.missing_match_values(subject_type, arms, context) else {
            return;
        };
        self.report_error_with_help(
            DiagnosticCode::TypEnumVariant,
            format!(
                "Non-exhaustive match on {}. {missing}",
                spelled(subject_type)
            ),
            span,
            help,
        );
    }

    /// Whether a subject of this type has its own variant check, or is
    /// already reported, so the value check has nothing to add.
    fn is_checked_by_variants(&self, subject_type: &Type, context: &Context) -> bool {
        if let TypeKind::Custom(name, _) = &subject_type.kind {
            return self.find_enum_definition(name, context).is_some();
        }
        matches!(subject_type.kind, TypeKind::Option(_) | TypeKind::Error)
    }

    /// What the unguarded arms leave out of `subject_type`, and how to supply
    /// it; `None` when every value has an arm.
    fn missing_match_values(
        &self,
        subject_type: &Type,
        arms: &Arms<'_>,
        context: &Context,
    ) -> Option<(String, String)> {
        let rows = coverage_rows(arms);
        let lookup = |name: &str| self.listed_enum_variants(name, context);
        let coverage = Coverage {
            variants: &lookup,
            optional: self.optional_enum(),
        };
        if coverage.is_exhaustive(&rows) {
            return None;
        }
        if !matches!(subject_type.kind, TypeKind::Boolean) {
            return Some((
                "Missing a catch-all arm".to_string(),
                "add a '_' arm for the values the other arms leave out; a guarded arm covers \
                 nothing, because its guard can fail."
                    .to_string(),
            ));
        }
        let missing: Vec<&str> = [(true, "true"), (false, "false")]
            .into_iter()
            .filter(|(value, _)| !coverage.covers(&rows, &Constructor::Bool(*value), 0))
            .map(|(_, spelling)| spelling)
            .collect();
        let missing = missing.join(", ");
        Some((
            format!("Missing values: {missing}"),
            missing_arm_help(&missing),
        ))
    }

    /// Infers the result type from match branches, checking type compatibility.
    ///
    /// Only when all arms are assignments or void does the match type as Void
    /// (no agreement check). When at least one arm produces a genuine value,
    /// agreement is enforced across all non-void arms (including assignments),
    /// because assignment arms materialize their value into the shared result slot.
    fn infer_match_body_type(
        &mut self,
        subject: (&Expression, &Type),
        arms: &Arms<'_>,
        span: Span,
        context: &mut Context,
    ) -> Type {
        let branches = arms.branches;
        let (mut arm_types, has_genuine_value) = self.infer_arm_types(subject, arms, span, context);
        if !has_genuine_value {
            return make_type(TypeKind::Void);
        }
        self.adapt_written_number_arms(branches, &mut arm_types, context);

        let arms = (branches.iter().zip(arm_types))
            .map(|(branch, (ty, _))| BranchValue::of_statement(&branch.body, ty))
            .collect();
        self.join_branches(
            arms,
            |expected, actual| {
                format!(
                    "Match branch types mismatch: expected {}, got {}",
                    expected, actual
                )
            },
            context,
        )
    }

    /// Checks each arm's patterns and guard against the subject and types its
    /// body, returning each arm's type with where it yields its value, and
    /// whether some arm produces a value of its own rather than an assignment's
    /// or nothing. Each arm starts from the linear state before the match, as
    /// each branch of an `if` does, and the arms are joined at the subject.
    fn infer_arm_types(
        &mut self,
        subject: (&Expression, &Type),
        arms: &Arms<'_>,
        span: Span,
        context: &mut Context,
    ) -> (Vec<(Type, Span)>, bool) {
        let mut arm_types = Vec::new();
        let mut has_genuine_value = false;
        let start_state = context.snapshot_linear_state();
        let mut arm_states = Vec::with_capacity(arms.branches.len());

        for arm in arms.iter() {
            let branch = arm.branch;
            context.restore_linear_state(start_state.clone());
            context.enter_scope();
            self.check_arm_patterns(arm, subject, span, context);
            if let Some(guard) = arm.guard {
                self.check_match_guard(guard, context);
            }

            let body_type = self.infer_statement_type(&branch.body, context);
            let arm_span = self.get_body_expression_span(&branch.body);
            self.exit_block_scope(context);
            arm_states.push(context.snapshot_linear_state());

            has_genuine_value |=
                self.arm_produces_value(&branch.body) && !matches!(body_type.kind, TypeKind::Void);
            arm_types.push((body_type, arm_span));
        }
        self.join_linear_branches(arm_states, subject.0.span, context);
        (arm_types, has_genuine_value)
    }

    /// Checks an arm's guard as a condition, in the scope its patterns bound:
    /// every operand and call in it is typed and resolved like any other
    /// expression, and it must yield a `bool`.
    pub(super) fn check_match_guard(&mut self, guard: &Expression, context: &mut Context) {
        let guard_type = self.infer_expression_at(guard, None, context);
        self.check_condition("Match guard", guard, &guard_type);
    }

    /// Give each arm whose value is a number written in the source (`0.0`,
    /// `-1`, `2 * 3`) the type the first other arm settles, as a literal takes
    /// the type of the other operand: `None: 0.0` beside `Some(v): v / 2.0`
    /// with `v f32` is an `f32`, whichever arm comes first. An arm whose value
    /// already has a width keeps it, so a `float` value beside an `f32` one is
    /// still refused.
    fn adapt_written_number_arms(
        &mut self,
        branches: &[MatchBranch],
        arm_types: &mut [(Type, Span)],
        context: &Context,
    ) {
        let yielded: Vec<Option<&Expression>> = branches
            .iter()
            .map(|branch| super::types::yielded_expression(&branch.body))
            .collect();
        let settled = yielded
            .iter()
            .zip(arm_types.iter())
            .find_map(|(expr, (ty, _))| {
                let written = expr.is_some_and(is_written_number);
                (!written && !matches!(ty.kind, TypeKind::Void | TypeKind::Error))
                    .then(|| ty.clone())
            });
        let Some(settled) = settled else {
            return;
        };
        for (expr, (ty, _)) in yielded.iter().zip(arm_types.iter_mut()) {
            let Some(expr) = expr.filter(|expr| is_written_number(expr)) else {
                continue;
            };
            if let Some(adapted) = self.number_at_width(expr, &settled, ty, context) {
                *ty = adapted;
            }
        }
    }

    /// Returns the span of the value a statement body yields: the expression
    /// itself, or a block's last expression, which is where an arm's type
    /// comes from. A body that yields no expression is spanned by the last
    /// statement it ends on.
    fn get_body_expression_span(&self, body: &Statement) -> Span {
        super::types::yielded_span(body)
    }

    /// Types `then if cond else else_`, whose value `read` says is read. One
    /// nobody reads is a statement of type Void: each branch discards its
    /// own value, so the branches need not agree.
    pub(crate) fn infer_conditional(
        &mut self,
        (then_expr, cond_expr, else_expr_opt): (&Expression, &Expression, &Option<Box<Expression>>),
        read: bool,
        span: Span,
        context: &mut Context,
    ) -> Type {
        let cond_type = self.infer_expression_at(cond_expr, None, context);
        self.check_condition("Conditional", cond_expr, &cond_type);

        let branches = (then_expr, else_expr_opt.as_deref());
        let (then_type, else_type) = self.infer_branch_types(branches, cond_expr.span, context);

        if let (Some(else_expr), Some(else_type)) = (else_expr_opt, else_type) {
            let then_is_assignment = self.is_assignment_expression(then_expr);
            let else_is_assignment = self.is_assignment_expression(else_expr);
            let then_is_void = matches!(then_type.kind, TypeKind::Void);
            let else_is_void = matches!(else_type.kind, TypeKind::Void);

            let has_genuine_value =
                (!then_is_assignment && !then_is_void) || (!else_is_assignment && !else_is_void);

            // Nobody reads it: an assignment branch discards nothing, and the
            // other branch's value is discarded where it is produced.
            if !read && (then_is_assignment || else_is_assignment) {
                self.refuse_discarded_branches(
                    [(then_expr, &then_type), (else_expr, &else_type)],
                    context,
                );
                return make_type(TypeKind::Void);
            }
            if !has_genuine_value {
                return make_type(TypeKind::Void);
            }

            self.join_branches(
                vec![
                    BranchValue::of_expression(then_expr, then_type),
                    BranchValue::of_expression(else_expr, else_type),
                ],
                |expected, actual| {
                    format!(
                        "Conditional branches must have the same type: expected {}, got {}",
                        expected, actual
                    )
                },
                context,
            )
        } else {
            if !self.are_compatible(&then_type, &make_type(TypeKind::Void), context) {
                self.report_error(
                    DiagnosticCode::TypPatternMatch,
                    format!(
                        "Conditional expression without else branch must return Void, got {}",
                        spelled(&then_type)
                    ),
                    span,
                );
            }
            make_type(TypeKind::Void)
        }
    }

    /// The types of a conditional's branches, each inferred from the linear
    /// variables' state before the conditional, as an `if` statement checks
    /// its branches: a linear variable consumed on one path only is refused
    /// at the condition, spanning `cond_span`. A missing `else` consumes
    /// nothing.
    fn infer_branch_types(
        &mut self,
        (then_expr, else_expr): (&Expression, Option<&Expression>),
        cond_span: Span,
        context: &mut Context,
    ) -> (Type, Option<Type>) {
        let start_state = context.snapshot_linear_state();
        let then_type = self.infer_expression(then_expr, context);
        let then_state = context.snapshot_linear_state();
        context.restore_linear_state(start_state);
        let else_type = else_expr.map(|e| self.infer_expression(e, context));
        let else_state = context.snapshot_linear_state();
        self.join_linear_branches(vec![then_state, else_state], cond_span, context);
        (then_type, else_type)
    }

    /// Refuses each of `branches` of a conditional nobody reads that discards
    /// a value a statement could not discard; an assignment discards none.
    fn refuse_discarded_branches(
        &mut self,
        branches: [(&Expression, &Type); 2],
        context: &Context,
    ) {
        for (branch, ty) in branches {
            if !self.is_assignment_expression(branch) {
                self.refuse_discarded_value(Some(branch), ty, context, branch.span);
            }
        }
    }

    /// Validates a match pattern against the expected subject type.
    ///
    /// Binds pattern variables in the current scope and validates:
    /// - Literal patterns against subject type
    /// - Tuple destructuring with element count
    /// - Enum variant patterns with binding count and generic substitution
    /// - Regex patterns against string subjects
    pub(crate) fn check_pattern(
        &mut self,
        pattern: &Pattern,
        subject_type: &Type,
        context: &mut Context,
        span: Span,
        is_mutable: bool,
    ) {
        // A subject that failed to check was already reported. Nothing a
        // pattern says can be checked against it, so the pattern is not
        // checked; its names are bound at the error type so their uses stay
        // silent instead of being reported as undefined.
        if matches!(subject_type.kind, TypeKind::Error) {
            self.bind_unresolved_pattern_names(std::slice::from_ref(pattern), is_mutable, context);
            return;
        }
        match pattern {
            Pattern::Literal(lit) => {
                self.check_pattern_literal(lit, subject_type, span, context);
            }
            // A binding takes the type of what it binds, which a type another
            // module keeps private never becomes outside that module.
            Pattern::Identifier(name) if self.refuses_hidden_private_type(subject_type, span) => {
                let refused = make_type(TypeKind::Error);
                self.check_pattern_identifier((name, span), &refused, is_mutable, context);
            }
            Pattern::Identifier(name) => {
                self.check_pattern_identifier((name, span), subject_type, is_mutable, context);
            }
            Pattern::PlaceBinding(name) if self.refuses_hidden_private_type(subject_type, span) => {
                self.check_pattern_binding_name(name, subject_type, span, context);
                self.bind_slot_name(name, &make_type(TypeKind::Error), context);
            }
            Pattern::PlaceBinding(name) => {
                self.check_pattern_binding_name(name, subject_type, span, context);
                self.bind_slot_name(name, subject_type, context)
            }
            Pattern::Tuple(patterns) => {
                self.check_pattern_tuple(patterns, subject_type, span, is_mutable, context);
            }
            Pattern::Member(parent, member) => {
                self.check_pattern_member(parent, member, subject_type, span, context);
            }
            Pattern::Regex(_) => {
                self.check_pattern_regex(subject_type, span);
            }
            Pattern::Default => {}
            Pattern::EnumVariant(parent_pattern, bindings) => {
                self.check_pattern_enum_variant(
                    parent_pattern,
                    bindings,
                    subject_type,
                    span,
                    is_mutable,
                    context,
                );
            }
        }
    }

    /// Validates a literal pattern against the subject type.
    fn check_pattern_literal(
        &mut self,
        lit: &crate::ast::literal::Literal,
        subject_type: &Type,
        span: Span,
        context: &mut Context,
    ) {
        if matches!(lit, crate::ast::literal::Literal::None)
            && matches!(subject_type.kind, TypeKind::Option(_))
        {
            return;
        }
        // A number written as a pattern is compared at the subject's width, so
        // it takes that width the way a literal written into a declared
        // binding does, and is refused as that binding's would be when the
        // width cannot hold it.
        if let crate::ast::literal::Literal::Integer(value) = lit {
            if is_compared_at_subject_width(value, &subject_type.kind) {
                self.check_integer_pattern_range(value, &subject_type.kind, span);
                return;
            }
        }
        // A float is too, and a constant declared with a width of its own was
        // judged at it where its name was resolved.
        // TODO: a number over a type parameter (`0.5:` over an `x Real`) is
        // refused, where `x == 0.5` takes the type of each instantiation.
        if let crate::ast::literal::Literal::Float(value) = lit {
            if is_float_width(&subject_type.kind) {
                let on_device = context.is_device_code();
                self.refuse_float_past_width(value.value(), &subject_type.kind, on_device, span);
                return;
            }
        }
        let lit_type = self.infer_literal(lit, context);
        if !self.are_compatible(subject_type, &lit_type, context) {
            self.refuse_pattern_type(subject_type, &lit_type, span);
        }
    }

    /// Refuses a pattern spanning `span` that compares a value of type
    /// `written` at a place holding an `expected`.
    pub(super) fn refuse_pattern_type(&mut self, expected: &Type, written: &Type, span: Span) {
        self.report_error(
            DiagnosticCode::TypPatternMatch,
            format!(
                "Pattern type mismatch: expected {}, got {}",
                spelled(expected),
                spelled(written)
            ),
            span,
        );
    }

    /// Reports the integer literal pattern `literal` when the integer type
    /// `width` it is matched against cannot hold the value it writes.
    fn check_integer_pattern_range(
        &mut self,
        literal: &IntegerLiteral,
        width: &TypeKind,
        span: Span,
    ) {
        if integer_literal_holds(literal, width) {
            return;
        }
        let written = written_integer_literal(literal);
        self.report_error(
            DiagnosticCode::TypIntegerLiteralOutOfRange,
            integer_literal_out_of_range_message(&written, width),
            span,
        );
    }

    /// Validates and binds an identifier pattern, declared in the pattern
    /// spanning `pattern_span`.
    fn check_pattern_identifier(
        &mut self,
        (name, pattern_span): (&str, Span),
        subject_type: &Type,
        is_mutable: bool,
        context: &mut Context,
    ) {
        self.check_pattern_binding_name(name, subject_type, pattern_span, context);
        let info = SymbolInfo::new(
            subject_type.clone(),
            is_mutable,
            false,
            MemberVisibility::Public,
            self.modules.current_module.clone(),
            None,
        );
        let declared_at = Some(pattern_span).filter(|span| !span.is_empty());
        context.define(
            name.to_string(),
            SymbolInfo {
                declared_at,
                ..info
            },
        );
    }

    /// Validates a tuple pattern with element count and type checking.
    fn check_pattern_tuple(
        &mut self,
        patterns: &[Pattern],
        subject_type: &Type,
        span: Span,
        is_mutable: bool,
        context: &mut Context,
    ) {
        if let TypeKind::Tuple(elem_types) = &subject_type.kind {
            if patterns.len() != elem_types.len() {
                self.report_error(
                    DiagnosticCode::TypPatternMatch,
                    format!(
                        "Tuple pattern length mismatch: expected {}, got {}",
                        elem_types.len(),
                        patterns.len()
                    ),
                    span,
                );
                return;
            }

            let elem_types_cloned = elem_types.clone();
            for (i, pat) in patterns.iter().enumerate() {
                let elem_type = self.resolve_type_argument(&elem_types_cloned[i], context);
                self.check_pattern(pat, &elem_type, context, span, is_mutable);
            }
        } else {
            self.report_error(
                DiagnosticCode::TypPatternMatch,
                format!(
                    "Expected tuple type for tuple pattern, got {}",
                    spelled(subject_type)
                ),
                span,
            );
        }
    }

    /// Validates a member pattern (e.g., `Option.None`).
    fn check_pattern_member(
        &mut self,
        parent: &Pattern,
        member: &str,
        subject_type: &Type,
        span: Span,
        context: &mut Context,
    ) {
        if let Pattern::Identifier(parent_name) = parent {
            let is_absent_variant = self.optional_enum().is_some_and(|optional| {
                *parent_name == optional.name && member == optional.absent_variant
            });
            if is_absent_variant && matches!(subject_type.kind, TypeKind::Option(_)) {
                return;
            }

            let enum_def_opt = self.resolve_visible_type(parent_name, context).cloned();
            if let Some(TypeDefinition::Enum(enum_def)) = enum_def_opt {
                if !enum_def.variants.contains_key(member) {
                    self.report_error(
                        DiagnosticCode::TypEnumVariant,
                        format!(
                            "Enum '{}' has no variant '{}'",
                            crate::type_checker::diagnostics::shown_type_name(parent_name),
                            member
                        ),
                        span,
                    );
                }
                let expected_type = self.build_enum_member_type(parent_name, subject_type);
                if !self.are_compatible(subject_type, &expected_type, context) {
                    self.report_error(
                        DiagnosticCode::TypPatternMatch,
                        format!(
                            "Pattern type mismatch: expected {}, got {}",
                            spelled(subject_type),
                            spelled(&expected_type)
                        ),
                        span,
                    );
                }
            } else {
                self.report_error(
                    DiagnosticCode::TypEnumDefinition,
                    format!(
                        "'{}' is not an Enum",
                        crate::type_checker::diagnostics::shown_type_name(parent_name)
                    ),
                    span,
                );
            }
        } else {
            self.report_error(
                DiagnosticCode::TypPatternMatch,
                "Complex member patterns are not supported".to_string(),
                span,
            );
        }
    }

    /// Builds the expected enum type for a member pattern.
    fn build_enum_member_type(&self, enum_name: &str, subject_type: &Type) -> Type {
        let enum_name = self.written_type_identity(enum_name);
        if let TypeKind::Custom(sub_name, sub_args) = &subject_type.kind {
            if sub_name == enum_name {
                return make_type(TypeKind::Custom(enum_name.to_string(), sub_args.clone()));
            }
        }
        make_type(TypeKind::Custom(enum_name.to_string(), None))
    }

    /// Validates a regex pattern requires string subject.
    fn check_pattern_regex(&mut self, subject_type: &Type, span: Span) {
        if !matches!(subject_type.kind, TypeKind::String) {
            self.report_error(
                DiagnosticCode::TypPatternMatch,
                format!(
                    "Regex pattern requires string subject, got {}",
                    spelled(subject_type)
                ),
                span,
            );
        }
        let hook = crate::type_checker::literal_hooks::regex_literal(
            &self.type_table.global_type_definitions,
        );
        if hook.and_then(|hook| hook.matcher).is_none() {
            self.report_missing_regex_hook(crate::ast::PATTERN_MATCH_ATTRIBUTE, span);
        }
    }

    /// Validates an enum variant pattern with bindings.
    fn check_pattern_enum_variant(
        &mut self,
        parent_pattern: &Pattern,
        bindings: &[Pattern],
        subject_type: &Type,
        span: Span,
        is_mutable: bool,
        context: &mut Context,
    ) {
        if matches!(subject_type.kind, TypeKind::Option(_))
            && self.is_option_some_pattern(parent_pattern)
        {
            self.check_pattern_option_some(bindings, subject_type, span, is_mutable, context);
            return;
        }

        let (enum_name, variant_name) = match self.extract_enum_variant_name(parent_pattern, span) {
            Some((e, v)) => (e, v),
            None => {
                // A subject that names no enum is not covered by the
                // whole-match pass, so the report is raised here instead.
                if subject_enum_name(subject_type).is_none() {
                    self.report_error(
                        DiagnosticCode::TypEnumVariant,
                        format!(
                            "Expected an enum variant pattern, but the subject has type {}",
                            spelled(subject_type)
                        ),
                        span,
                    );
                }
                // The pattern named no enum, so nothing can be resolved from
                // it. Its bindings are still defined, at the error type, so the
                // arm body is not reported against the enclosing scope for
                // names the author did write.
                self.bind_unresolved_pattern_names(bindings, is_mutable, context);
                return;
            }
        };

        self.check_enum_variant_bindings(
            &enum_name,
            &variant_name,
            bindings,
            subject_type,
            span,
            is_mutable,
            context,
        );
    }

    /// Checks if a pattern is an `Option.Some` variant.
    pub(crate) fn is_option_some_pattern(&self, parent_pattern: &Pattern) -> bool {
        let Some(optional) = self.optional_enum() else {
            return false;
        };
        match parent_pattern {
            Pattern::Identifier(name) => *name == optional.present_variant,
            Pattern::Member(enum_pat, variant) => {
                matches!(&**enum_pat, Pattern::Identifier(name) if *name == optional.name)
                    && *variant == optional.present_variant
            }
            Pattern::Literal(_)
            | Pattern::PlaceBinding(_)
            | Pattern::EnumVariant(..)
            | Pattern::Tuple(_)
            | Pattern::Regex(_)
            | Pattern::Default => false,
        }
    }

    /// Checks the bindings for an `Option.Some(x)` pattern.
    fn check_pattern_option_some(
        &mut self,
        bindings: &[Pattern],
        subject_type: &Type,
        span: Span,
        is_mutable: bool,
        context: &mut Context,
    ) {
        if bindings.len() != 1 {
            self.report_error(
                DiagnosticCode::TypPatternMatch,
                format!("Some pattern expects 1 binding, got {}", bindings.len()),
                span,
            );
            return;
        }
        if let TypeKind::Option(inner) = &subject_type.kind {
            let inner_type = inner.as_ref().clone();
            self.check_pattern(&bindings[0], &inner_type, context, span, is_mutable);
        }
    }

    /// Defines the names `bindings` introduces at the error type.
    ///
    /// A pattern that failed to resolve, or one matched against a subject that
    /// failed to check, binds nothing, and an arm body that
    /// then mentions those names reports each as an undefined variable — a
    /// cascade of the one mistake, complete with a `Did you mean` line drawn
    /// from a scope the pattern never reached. Binding them here keeps the
    /// report to the pattern itself; the error type suppresses what follows.
    pub(super) fn bind_unresolved_pattern_names(
        &mut self,
        bindings: &[Pattern],
        is_mutable: bool,
        context: &mut Context,
    ) {
        for binding in bindings {
            match binding {
                Pattern::Identifier(name) => {
                    let unplaced = (name.as_str(), Span::default());
                    let error = make_type(TypeKind::Error);
                    self.check_pattern_identifier(unplaced, &error, is_mutable, context);
                }
                Pattern::PlaceBinding(name) => {
                    let unplaced = (name.as_str(), Span::default());
                    let error = make_type(TypeKind::Error);
                    self.check_pattern_identifier(unplaced, &error, true, context);
                }
                Pattern::EnumVariant(_, nested) | Pattern::Tuple(nested) => {
                    self.bind_unresolved_pattern_names(nested, is_mutable, context);
                }
                Pattern::Literal(_) | Pattern::Member(_, _) | Pattern::Regex(_) => {}
                Pattern::Default => {}
            }
        }
    }

    /// Extracts enum and variant names from a parent pattern.
    fn extract_enum_variant_name(
        &mut self,
        parent_pattern: &Pattern,
        span: Span,
    ) -> Option<(String, String)> {
        match parent_pattern {
            Pattern::Member(enum_pat, variant) => {
                if let Pattern::Identifier(name) = &**enum_pat {
                    Some((name.clone(), variant.clone()))
                } else {
                    self.report_error(
                        DiagnosticCode::TypPatternMatch,
                        "Complex member patterns are not supported".to_string(),
                        span,
                    );
                    None
                }
            }
            // A bare constructor name over an enum subject is reported once for
            // the whole match, by `report_unresolved_variant_patterns`, so that
            // repeating the mistake on several arms stays one diagnostic.
            Pattern::Identifier(_) => None,
            _ => {
                self.report_error(
                    DiagnosticCode::TypEnumVariant,
                    "Invalid enum variant pattern".to_string(),
                    span,
                );
                None
            }
        }
    }

    /// Validates enum variant bindings and checks type compatibility.
    #[allow(clippy::too_many_arguments)]
    fn check_enum_variant_bindings(
        &mut self,
        enum_name: &str,
        variant_name: &str,
        bindings: &[Pattern],
        subject_type: &Type,
        span: Span,
        is_mutable: bool,
        context: &mut Context,
    ) {
        let enum_def_opt = self.resolve_visible_type(enum_name, context).cloned();
        if let Some(TypeDefinition::Enum(enum_def)) = enum_def_opt {
            if enum_def.has_unresolved_payload(variant_name) {
                self.bind_unresolved_pattern_names(bindings, is_mutable, context);
                return;
            }
            if let Some(variant_types) = enum_def.variants.get(variant_name) {
                if bindings.len() != variant_types.len() {
                    self.report_error(
                        DiagnosticCode::TypEnumVariant,
                        format!(
                            "Enum variant '{}' expects {} bindings, got {}",
                            variant_name,
                            variant_types.len(),
                            bindings.len()
                        ),
                        span,
                    );
                    return;
                }

                let variant_types_cloned = variant_types.clone();
                let generic_mapping =
                    self.build_generic_mapping(enum_name, subject_type, &enum_def);

                for (binding, var_type) in bindings.iter().zip(variant_types_cloned.iter()) {
                    let resolved_type = if generic_mapping.is_empty() {
                        var_type.clone()
                    } else {
                        self.substitute_type(var_type, &generic_mapping)
                    };
                    self.check_pattern(binding, &resolved_type, context, span, is_mutable);
                }

                let expected_type = self.build_enum_variant_type(enum_name, subject_type);
                if !self.are_compatible(subject_type, &expected_type, context) {
                    self.report_error(
                        DiagnosticCode::TypPatternMatch,
                        format!(
                            "Pattern type mismatch: expected {}, got {}",
                            spelled(subject_type),
                            spelled(&expected_type)
                        ),
                        span,
                    );
                }
            } else {
                self.report_error(
                    DiagnosticCode::TypEnumVariant,
                    format!(
                        "Enum '{}' has no variant '{}'",
                        crate::type_checker::diagnostics::shown_type_name(enum_name),
                        variant_name
                    ),
                    span,
                );
            }
        } else {
            self.report_error(
                DiagnosticCode::TypEnumDefinition,
                format!(
                    "'{}' is not an Enum",
                    crate::type_checker::diagnostics::shown_type_name(enum_name)
                ),
                span,
            );
        }
    }

    /// Builds a generic type mapping from subject type and enum definition.
    pub(super) fn build_generic_mapping(
        &self,
        _enum_name: &str,
        subject_type: &Type,
        enum_def: &crate::type_checker::context::EnumDefinition,
    ) -> HashMap<String, Type> {
        if let TypeKind::Custom(_, Some(ref args)) = &subject_type.kind {
            if let Some(ref generics) = enum_def.generics {
                return generics
                    .iter()
                    .zip(args.iter())
                    .filter_map(|(g, arg_expr)| {
                        self.extract_type_from_argument(arg_expr)
                            .ok()
                            .map(|ty| (g.name.clone(), ty))
                    })
                    .collect();
            }
        }
        HashMap::new()
    }

    /// Builds the expected enum type for a variant pattern.
    fn build_enum_variant_type(&self, enum_name: &str, subject_type: &Type) -> Type {
        let enum_name = self.written_type_identity(enum_name);
        let generic_args = if let TypeKind::Custom(sub_name, ref sub_args) = &subject_type.kind {
            if sub_name == enum_name {
                sub_args.clone()
            } else {
                None
            }
        } else {
            None
        };
        make_type(TypeKind::Custom(enum_name.to_string(), generic_args))
    }
}

/// A pattern that named a variant constructor without the enum that owns it,
/// such as `Ok(n)` where `Result.Ok(n)` is required.
struct UnresolvedVariantPattern {
    variant: String,
    span: Span,
}

/// What a pattern naming `variant` without its enum is told.
fn unqualified_variant_message(enum_name: &str, variant: &str) -> String {
    format!("Expected enum variant pattern like {enum_name}.{variant}")
}

/// The help for a pattern naming `variant` without its enum.
fn unqualified_variant_help(enum_name: &str, variant: &str) -> String {
    format!(
        "write '{enum_name}.{variant}' so the pattern names the variant it matches; a bare \
         name binds a new variable instead."
    )
}

/// The enum a match subject names, when it names one.
fn subject_enum_name(subject_type: &Type) -> Option<&str> {
    let TypeKind::Custom(name, _) = &subject_type.kind else {
        return None;
    };
    Some(name)
}

/// Every pattern across `branches` that carries bindings but names its variant
/// without an enum.
///
/// `Some(v)` and `None` over a `T?` subject are spelled bare on purpose, so a
/// match on an optional yields nothing here.
fn unresolved_variant_patterns(
    subject_type: &Type,
    branches: &[MatchBranch],
) -> Vec<UnresolvedVariantPattern> {
    // An optional subject is `T?` however it was written, and names no enum
    // here, so its bare constructors are never reported.
    if subject_enum_name(subject_type).is_none() {
        return Vec::new();
    }
    let mut unresolved = Vec::new();
    for branch in branches {
        for (index, pattern) in branch.patterns.iter().enumerate() {
            let Pattern::EnumVariant(parent, _) = pattern else {
                continue;
            };
            let Pattern::Identifier(variant) = &**parent else {
                continue;
            };
            let Some(span) = branch.pattern_span(index) else {
                continue;
            };
            unresolved.push(UnresolvedVariantPattern {
                variant: variant.clone(),
                span,
            });
        }
    }
    unresolved
}

/// Whether `expr` is a number written in the source: a literal, a negated
/// one, arithmetic built only from such numbers, or a conditional or match
/// whose every branch is one.
fn is_written_number(expr: &Expression) -> bool {
    if let Some(values) = crate::type_checker::written_branches::branch_values(expr) {
        return !values.is_empty() && values.into_iter().all(is_written_number);
    }
    match &expr.node {
        ExpressionKind::Binary(left, op, right) => {
            super::binary::is_arithmetic_op(op)
                && is_written_number(left)
                && is_written_number(right)
        }
        _ => super::binary::is_number_literal(expr),
    }
}
