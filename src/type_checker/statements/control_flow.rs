// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Statement type checking for the type checker.
//!
//! This module implements type checking for all statement kinds in Miri.
//! The main entry point is [`TypeChecker::check_statement`], which validates
//! statements and registers type information in the context.
//!
//! # Supported Statements
//!
//! ## Declarations
//! - Variable declarations: `let x = 1`, `var y: int = 2`
//! - Function declarations with generics and return type validation
//! - Struct, enum, class, and trait definitions
//! - Type aliases
//!
//! ## Control Flow
//! - If/else statements with condition type checking
//! - While loops (including forever loops)
//! - For loops with iterator type inference
//! - Match statements with exhaustiveness checking
//! - Return statements with type compatibility validation
//!
//! ## Expressions
//! - Expression statements (side effects)
//! - Assignment validation
//!
//! ## Type Definitions
//! - Structs with fields and generic parameters
//! - Enums with variants and associated values
//! - Classes with fields, methods, and inheritance
//! - Traits with method signatures
//!
//! # Return Type Analysis
//!
//! The module includes return status analysis (`check_returns`) to determine:
//! - Whether all code paths return a value
//! - Implicit vs explicit returns
//! - Return type compatibility

use crate::ast::captures::collect_free_identifiers_excluding;
use crate::ast::factory::make_type;
use crate::ast::gpu_writes::{visit_buffer_writes, BufferWrite, OutArgumentQuery};
use crate::ast::place_path::place_operands;
use crate::ast::statement;
use crate::ast::types::{is_range_type_name, is_unresolved, Type, TypeKind, ENTRIES_TRAIT_NAME};
use crate::ast::*;
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::context::{Context, ForVariable, LoopVariable, SymbolInfo};
use crate::type_checker::operators::{
    unsteppable_range_help, unsteppable_range_message, ValueStepping,
};
use crate::type_checker::out_positions::SpelledWritesOnly;
use crate::type_checker::statements::destructuring::first_repeated;
use crate::type_checker::utils::is_residency_gated_buffer;
use crate::type_checker::{IterationPlan, TypeChecker};

/// What to write instead of a loop variable that destructures a value that is
/// not a tuple.
const LOOP_DESTRUCTURING_REPAIR: &str = "a `for` loop binds each element, then its index or \
     its value: `for x, i in xs`; over a map, `for k, v in m`";

impl TypeChecker {
    pub(crate) fn check_block(&mut self, stmts: &[Statement], context: &mut Context) {
        context.enter_scope();
        for s in stmts {
            self.check_statement(s, context);
        }

        // Check for unconsumed linear variables
        let unconsumed = context.get_unconsumed_linear_vars();
        for (name, span) in unconsumed {
            self.report_error(
                DiagnosticCode::OwnLinearVariableNotConsumed,
                format!("Linear variable '{}' must be consumed exactly once", name),
                span,
            );
        }

        context.exit_scope();
    }

    pub(crate) fn check_if(
        &mut self,
        cond: &Expression,
        then_block: &Statement,
        else_block: &Option<Box<Statement>>,
        context: &mut Context,
    ) {
        let cond_type = self.infer_expression_at(cond, None, context);
        self.check_condition("If", cond, &cond_type);

        let start_state = context.snapshot_linear_state();
        let then_state = self.check_if_then_branch(then_block, context);
        context.restore_linear_state(start_state);
        let else_state = self.check_if_else_branch(else_block, context);
        self.validate_and_merge_if_branches(&then_state, &else_state, cond.span, context);
    }

    fn check_if_then_branch(
        &mut self,
        then_block: &Statement,
        context: &mut Context,
    ) -> Vec<Vec<(String, bool)>> {
        context.enter_scope();
        self.check_statement(then_block, context);
        let unconsumed_then = context.get_unconsumed_linear_vars();
        for (name, span) in unconsumed_then {
            self.report_error(
                DiagnosticCode::OwnLinearVariableNotConsumed,
                format!("Linear variable '{}' must be consumed exactly once", name),
                span,
            );
        }
        context.exit_scope();
        context.snapshot_linear_state()
    }

    fn check_if_else_branch(
        &mut self,
        else_block: &Option<Box<Statement>>,
        context: &mut Context,
    ) -> Vec<Vec<(String, bool)>> {
        if let Some(else_stmt) = else_block {
            context.enter_scope();
            self.check_statement(else_stmt, context);
            let unconsumed_else = context.get_unconsumed_linear_vars();
            for (name, span) in unconsumed_else {
                self.report_error(
                    DiagnosticCode::OwnLinearVariableNotConsumed,
                    format!("Linear variable '{}' must be consumed exactly once", name),
                    span,
                );
            }
            context.exit_scope();
        }
        context.snapshot_linear_state()
    }

    fn validate_and_merge_if_branches(
        &mut self,
        then_state: &[Vec<(String, bool)>],
        else_state: &[Vec<(String, bool)>],
        cond_span: Span,
        context: &mut Context,
    ) {
        for (scope_idx, scope) in then_state.iter().enumerate() {
            if scope_idx >= else_state.len() {
                break;
            }
            let else_scope = &else_state[scope_idx];

            for (name, consumed_then) in scope {
                if let Some((_, consumed_else)) = else_scope.iter().find(|(n, _)| n == name) {
                    if *consumed_then != *consumed_else {
                        self.report_error(DiagnosticCode::OwnLinearVariableNotConsumed,
                             format!(
                                 "Linear variable '{}' is consumed in one branch but not the other. Linear variables must be consistently consumed.",
                                 name
                             ),
                             cond_span,
                         );
                    }
                }
            }
        }
        context.restore_linear_state(then_state.to_vec());
    }

    pub(crate) fn check_while(
        &mut self,
        cond: &Expression,
        body: &Statement,
        context: &mut Context,
    ) {
        let cond_type = self.infer_expression(cond, context);
        self.check_condition("While", cond, &cond_type);
        context.enter_scope();
        context.enter_loop();
        self.check_statement(body, context);

        let unconsumed = context.get_unconsumed_linear_vars();
        for (name, span) in unconsumed {
            self.report_error(
                DiagnosticCode::OwnLinearVariableNotConsumed,
                format!("Linear variable '{}' must be consumed exactly once", name),
                span,
            );
        }

        context.exit_loop();
        context.exit_scope();
    }

    pub(crate) fn check_for(
        &mut self,
        statement: usize,
        decls: &[VariableDeclaration],
        iterable: &Expression,
        body: &Statement,
        context: &mut Context,
    ) {
        let iterable_type = self.infer_expression(iterable, context);
        let element_type = self.get_iterable_element_type(&iterable_type, iterable.span);
        self.check_range_steps(iterable, &iterable_type, &element_type, context);
        let plan = self.iteration_plan(&iterable_type);
        if let Some(plan) = &plan {
            let walked = (&iterable_type, iterable.span);
            self.record_iteration_plan(plan, statement, walked, decls.get(1), context);
        }
        if let Some(IterationPlan::Protocol(walk)) = &plan {
            self.refuse_device_protocol_loop(&iterable_type, context, iterable.span);
            self.record_iteration_method_sites(walk, &iterable_type, iterable.span, context);
        }
        let place = self.loop_place(iterable, &iterable_type, plan.as_ref(), context);
        self.loops.places.record(statement, place);

        context.enter_scope();
        context.enter_loop();

        self.refuse_repeated_loop_variable(decls);
        let walked = (&iterable_type, plan.as_ref());
        let span = iterable.span;
        self.bind_loop_variables(decls, &element_type, walked, Some(statement), span, context);

        self.check_statement(body, context);

        let unconsumed = context.get_unconsumed_linear_vars();
        for (name, span) in unconsumed {
            self.report_error(
                DiagnosticCode::OwnLinearVariableNotConsumed,
                format!("Linear variable '{}' must be consumed exactly once", name),
                span,
            );
        }

        context.exit_loop();
        context.exit_scope();
    }

    /// Refuses a loop over a range whose element type cannot be stepped, or
    /// over strings with a bound written as other than one character, and
    /// records the methods a loop stepping through its own `successor` runs on
    /// each pass, so a class used only by the loop is compiled.
    fn check_range_steps(
        &mut self,
        iterable: &Expression,
        iterable_type: &Type,
        element: &Type,
        context: &Context,
    ) {
        let TypeKind::Custom(name, _) = &iterable_type.kind else {
            return;
        };
        if !is_range_type_name(name) || is_unresolved(&element.kind) {
            return;
        }
        match self.range_step(element) {
            Ok(ValueStepping::Machine) => {}
            Ok(ValueStepping::Method | ValueStepping::Deferred) => {
                self.refuse_written_bounds_of_other_than_one_character(iterable, element);
                self.record_stepping_method_sites(element, iterable.span, context);
            }
            Err(why) => {
                let function = context.current_function.as_deref();
                self.report_error_with_help(
                    DiagnosticCode::TypRangeNotSteppable,
                    unsteppable_range_message(element),
                    iterable.span,
                    unsteppable_range_help(element, &why, function),
                );
            }
        }
    }

    /// Holds a range `forall` walks to the stepping rule of `for`, and refuses
    /// one stepped through `successor`: `forall` hands out its passes as
    /// independent integer indices, while such a range reaches each value only
    /// from the one before it.
    fn check_forall_range_steps(
        &mut self,
        iterable: &Expression,
        iterable_type: &Type,
        element: &Type,
        context: &Context,
    ) {
        let TypeKind::Custom(name, _) = &iterable_type.kind else {
            return;
        };
        if !is_range_type_name(name) || is_unresolved(&element.kind) {
            return;
        }
        match self.range_step(element) {
            Ok(ValueStepping::Machine) => {}
            Ok(ValueStepping::Method | ValueStepping::Deferred) => self.report_error_with_help(
                DiagnosticCode::TarGpuParallelConstruct,
                format!(
                    "'forall' needs an integer range, but a range of '{element}' is stepped \
                     through 'successor', one value after another"
                ),
                iterable.span,
                "loop over it in order with `for`, or run `forall` over integer indices"
                    .to_string(),
            ),
            Err(_) => self.check_range_steps(iterable, iterable_type, element, context),
        }
    }

    /// Refuses a string written as a bound of a range of strings that is not
    /// exactly one character: such a range steps by code point, and a string
    /// of none or of several has no code point to start or end at. A bound
    /// computed at run time is asked the same of its `steppable()` before the
    /// loop's first pass.
    ///
    /// This is a deliberate compile-time hoist of `String.steppable()` in the
    /// stdlib's `string.mi`, which answers `self.length() == 1`: the two must
    /// agree on every literal, which `the_literal_rule_and_steppable_agree`
    /// in the stepped-range tests pins. A change to either changes both.
    fn refuse_written_bounds_of_other_than_one_character(
        &mut self,
        iterable: &Expression,
        element: &Type,
    ) {
        if !matches!(element.kind, TypeKind::String) {
            return;
        }
        let ExpressionKind::Range(start, Some(end), _) = &iterable.node else {
            return;
        };
        for bound in [start.as_ref(), end.as_ref()] {
            let ExpressionKind::Literal(Literal::String(text)) = &bound.node else {
                continue;
            };
            let count = text.chars().count();
            if count == 1 {
                continue;
            }
            self.report_error_with_help(
                DiagnosticCode::TypRangeNotSteppable,
                format!(
                    "A range of strings is stepped by code point, so its bound must be exactly \
                     one character; \"{text}\" has {count} characters"
                ),
                bound.span,
                "write one character, such as \"a\"..=\"z\", or loop over the characters of a \
                 string with `for c in text`"
                    .to_string(),
            );
        }
    }

    /// Refuses a loop that gives two of its variables the same name: one name
    /// cannot stand for both the key and the value, or the index and the
    /// element, and nothing says which it would mean.
    /// Refuses a name a `for` loop binds twice, among its variables or the
    /// parts one of them destructures into.
    fn refuse_repeated_loop_variable(&mut self, decls: &[VariableDeclaration]) {
        let names: Vec<(&str, Span)> = decls
            .iter()
            .flat_map(VariableDeclaration::bound_names)
            .collect();
        let Some((name, span)) = first_repeated(&names) else {
            return;
        };
        self.report_error_with_help(
            DiagnosticCode::TypShadowingNotAllowed,
            format!(
                "Loop variable '{name}' is named twice; each variable a `for` loop binds \
                 needs its own name."
            ),
            span,
            format!("rename one of them, e.g. `for {name}, value in ...`"),
        );
    }

    pub(crate) fn check_forall(
        &mut self,
        device: &AcceleratorTarget,
        vars: &[VariableDeclaration],
        iterable: &Expression,
        body: &Statement,
        context: &mut Context,
        stmt_span: Span,
    ) {
        // Before the body is checked, refuse an accumulator the body stores
        // to, so it is the loop's only diagnostic rather than one beside
        // every error the body would report about it. No call in the body is
        // checked yet, so this walk judges only the writes the syntax spells.
        if let Some(accumulator) = detect_reduction(body, vars, context, &SpelledWritesOnly) {
            self.report_loop_carried_accumulator(&accumulator, stmt_span);
            return;
        }
        let target = resolve_forall_device(body, *device, vars, context);

        match target {
            ForallTarget::Gpu => self.check_gpu_for(vars, iterable, body, context, stmt_span),
            ForallTarget::Cpu => self.check_forall_cpu(vars, iterable, body, context),
            ForallTarget::GpuRequiredButAbsent => {
                self.check_gpu_for_captures(vars, body, context);
                self.report_error(DiagnosticCode::TarGpuResidencyViolation,
                    "'gpu forall' requires at least one gpu-resident buffer; none found (annotate data with 'gpu let')"
                        .to_string(),
                    stmt_span,
                );
                // The body is not checked, so no call in it is recorded.
                return;
            }
        }
        // Once the body is checked, every call in it is recorded, and a
        // captured value handed to an `out` parameter is an accumulator too.
        if let Some(accumulator) = detect_reduction(body, vars, context, &self.out_arguments) {
            self.report_loop_carried_accumulator(&accumulator, stmt_span);
        }
    }

    /// Refuses a `forall` whose body writes `accumulator`, a value captured
    /// from outside it, which makes the iterations depend on their order.
    fn report_loop_carried_accumulator(&mut self, accumulator: &str, stmt_span: Span) {
        self.report_error(
            DiagnosticCode::TarGpuParallelConstruct,
            format!(
                "loop-carried accumulator '{}' makes 'forall' iterations order-dependent; \
                'forall' requires independent iterations (reductions are not yet supported)",
                accumulator
            ),
            stmt_span,
        );
    }

    fn check_forall_cpu(
        &mut self,
        decls: &[VariableDeclaration],
        iterable: &Expression,
        body: &Statement,
        context: &mut Context,
    ) {
        match decls.len() {
            1 => self.check_forall_cpu_1d(decls, iterable, body, context),
            2 => self.check_forall_cpu_2d(decls, iterable, body, context),
            3 => self.check_forall_cpu_3d(decls, iterable, body, context),
            _ => self.report_error(
                DiagnosticCode::TarGpuParallelConstruct,
                format!(
                    "forall: expected 1, 2, or 3 loop variables, got {}",
                    decls.len()
                ),
                iterable.span,
            ),
        }
    }

    fn check_forall_cpu_1d(
        &mut self,
        decls: &[VariableDeclaration],
        iterable: &Expression,
        body: &Statement,
        context: &mut Context,
    ) {
        let iterable_type = self.infer_expression(iterable, context);
        // A `forall` splits a written bounded range into independent passes,
        // on every axis count and target alike: a collection or a range held
        // in a binding is walked with `for`.
        if !matches!(iterable.node, ExpressionKind::Range(_, Some(_), _)) {
            self.report_error(
                DiagnosticCode::TarGpuParallelConstruct,
                "forall dimension 0: range must be a bounded numeric range like '0..n'".to_string(),
                iterable.span,
            );
            return;
        }
        let element_type = self.get_iterable_element_type(&iterable_type, iterable.span);
        self.check_forall_range_steps(iterable, &iterable_type, &element_type, context);

        context.enter_scope();
        context.enter_loop();

        let plan = self.iteration_plan(&iterable_type);
        let walked = (&iterable_type, plan.as_ref());
        self.bind_loop_variables(decls, &element_type, walked, None, iterable.span, context);

        self.check_statement(body, context);

        let unconsumed = context.get_unconsumed_linear_vars();
        for (name, span) in unconsumed {
            self.report_error(
                DiagnosticCode::OwnLinearVariableNotConsumed,
                format!("Linear variable '{}' must be consumed exactly once", name),
                span,
            );
        }

        context.exit_loop();
        context.exit_scope();
    }

    fn check_forall_cpu_2d(
        &mut self,
        decls: &[VariableDeclaration],
        iterable: &Expression,
        body: &Statement,
        context: &mut Context,
    ) {
        let ExpressionKind::Tuple(ranges) = &iterable.node else {
            self.report_error(
                DiagnosticCode::TarGpuParallelConstruct,
                "2D forall requires two comma-separated ranges".to_string(),
                iterable.span,
            );
            return;
        };

        if ranges.len() != 2 {
            self.report_error(
                DiagnosticCode::TarGpuParallelConstruct,
                "2D forall requires exactly two ranges".to_string(),
                iterable.span,
            );
            return;
        }

        if !self.validate_cpu_forall_ranges(ranges, iterable.span, context) {
            return;
        }

        context.enter_scope();
        context.enter_loop();
        self.bind_cpu_forall_int_variables(decls, context);
        self.check_statement(body, context);

        let unconsumed = context.get_unconsumed_linear_vars();
        for (name, span) in unconsumed {
            self.report_error(
                DiagnosticCode::OwnLinearVariableNotConsumed,
                format!("Linear variable '{}' must be consumed exactly once", name),
                span,
            );
        }

        context.exit_loop();
        context.exit_scope();
    }

    fn check_forall_cpu_3d(
        &mut self,
        decls: &[VariableDeclaration],
        iterable: &Expression,
        body: &Statement,
        context: &mut Context,
    ) {
        let ExpressionKind::Tuple(ranges) = &iterable.node else {
            self.report_error(
                DiagnosticCode::TarGpuParallelConstruct,
                "3D forall requires three comma-separated ranges".to_string(),
                iterable.span,
            );
            return;
        };

        if ranges.len() != 3 {
            self.report_error(
                DiagnosticCode::TarGpuParallelConstruct,
                "3D forall requires exactly three ranges".to_string(),
                iterable.span,
            );
            return;
        }

        if !self.validate_cpu_forall_ranges(ranges, iterable.span, context) {
            return;
        }

        context.enter_scope();
        context.enter_loop();
        self.bind_cpu_forall_int_variables(decls, context);
        self.check_statement(body, context);

        let unconsumed = context.get_unconsumed_linear_vars();
        for (name, span) in unconsumed {
            self.report_error(
                DiagnosticCode::OwnLinearVariableNotConsumed,
                format!("Linear variable '{}' must be consumed exactly once", name),
                span,
            );
        }

        context.exit_loop();
        context.exit_scope();
    }

    fn validate_cpu_forall_ranges(
        &mut self,
        ranges: &[Expression],
        _span: Span,
        context: &mut Context,
    ) -> bool {
        for (i, range_expr) in ranges.iter().enumerate() {
            let ExpressionKind::Range(start, Some(end), _) = &range_expr.node else {
                self.report_error(
                    DiagnosticCode::TarGpuParallelConstruct,
                    format!(
                        "forall dimension {}: range must be a bounded numeric range like '0..n'",
                        i
                    ),
                    range_expr.span,
                );
                return false;
            };

            let start_type = self.infer_expression(start, context);
            if !matches!(start_type.kind, TypeKind::Int) {
                self.report_error(
                    DiagnosticCode::TarGpuParallelConstruct,
                    format!(
                        "forall dimension {}: range start must be Int, got {}",
                        i, start_type
                    ),
                    start.span,
                );
                return false;
            }

            let end_type = self.infer_expression(end, context);
            if !matches!(end_type.kind, TypeKind::Int) {
                self.report_error(
                    DiagnosticCode::TarGpuParallelConstruct,
                    format!(
                        "forall dimension {}: range end must be Int, got {}",
                        i, end_type
                    ),
                    end.span,
                );
                return false;
            }
        }

        true
    }

    fn bind_cpu_forall_int_variables(
        &mut self,
        decls: &[VariableDeclaration],
        context: &mut Context,
    ) {
        for decl in decls {
            let var_type = Type::new(TypeKind::Int, Span::default());
            let is_mutable = matches!(decl.declaration_type, VariableDeclarationType::Mutable);
            context.define(
                decl.name.clone(),
                SymbolInfo::new(
                    var_type,
                    is_mutable,
                    false,
                    MemberVisibility::Public,
                    self.modules.current_module.clone(),
                    None,
                ),
            );
        }
    }

    fn check_gpu_for_3d(
        &mut self,
        decls: &[VariableDeclaration],
        iterable: &Expression,
        body: &Statement,
        context: &mut Context,
        _stmt_span: Span,
    ) {
        let ExpressionKind::Tuple(ranges) = &iterable.node else {
            self.report_error(
                DiagnosticCode::TarGpuParallelConstruct,
                "3D gpu forall requires three comma-separated ranges".to_string(),
                iterable.span,
            );
            return;
        };

        if ranges.len() != 3 {
            self.report_error(
                DiagnosticCode::TarGpuParallelConstruct,
                "3D gpu forall requires exactly three ranges".to_string(),
                iterable.span,
            );
            return;
        }

        if !self.validate_gpu_for_ranges_nd(ranges, 3, iterable.span, context) {
            return;
        }

        context.enter_scope();
        let outer_in_gpu = context.in_gpu_function;
        context.in_gpu_function = true;
        context.gpu_for_depth += 1;

        self.bind_gpu_for_int_variables(decls, context);
        self.check_statement(body, context);
        self.check_gpu_for_captures(decls, body, context);
        self.check_concurrent_writes((decls, iterable), body, context);

        self.finalize_gpu_for_scope(context, outer_in_gpu);
    }

    /// Type-checks a `forall <ident> in <range>` statement (1D) or
    /// `forall x, y in <range1>, <range2>` statement (2D).
    ///
    /// Restrictions enforced beyond `check_for`:
    /// - The iterable must be a numeric range (`a..b` or `a..=b`).
    /// - For 1D: single loop variable; for 2D: exactly two loop variables.
    /// - The range start and end may each be a runtime Int expression.
    ///   Non-literal bounds are lowered to uniform buffers in the MIR kernel.
    /// - The loop body is checked with `context.in_gpu_function = true`, so
    ///   discarded values and variable types are validated against
    ///   [`is_gpu_compatible`](crate::type_checker::utils::is_gpu_compatible).
    /// - `break` / `continue` in the body's immediate scope are rejected:
    ///   the GPU dispatch is not an iterative loop, so loop-control statements
    ///   have no meaning at the kernel level. Nested CPU `for`/`while` inside
    ///   the body still permit them via their own `enter_loop`.
    pub(crate) fn check_gpu_for(
        &mut self,
        decls: &[VariableDeclaration],
        iterable: &Expression,
        body: &Statement,
        context: &mut Context,
        stmt_span: Span,
    ) {
        self.check_gpu_div_mod_range(body);
        match decls.len() {
            1 => self.check_gpu_for_1d(decls, iterable, body, context, stmt_span),
            2 => self.check_gpu_for_2d(decls, iterable, body, context, stmt_span),
            3 => self.check_gpu_for_3d(decls, iterable, body, context, stmt_span),
            _ => {
                self.report_error(
                    DiagnosticCode::TarGpuParallelConstruct,
                    "gpu forall requires 1, 2, or 3 loop variables".to_string(),
                    stmt_span,
                );
            }
        }
    }

    fn validate_gpu_for_ranges_nd(
        &mut self,
        ranges: &[Expression],
        _dims: usize,
        _iterable_span: Span,
        context: &mut Context,
    ) -> bool {
        let dim_names = ["x", "y", "z"];

        for (i, range_expr) in ranges.iter().enumerate() {
            let ExpressionKind::Range(start, Some(end), range_type) = &range_expr.node else {
                self.report_error(
                    DiagnosticCode::TarGpuParallelConstruct,
                    "'gpu forall' requires a bounded numeric range like 'a..b' or 'a..=b'"
                        .to_string(),
                    range_expr.span,
                );
                return false;
            };
            if !matches!(
                range_type,
                RangeExpressionType::Exclusive | RangeExpressionType::Inclusive
            ) {
                self.report_error(
                    DiagnosticCode::TarGpuParallelConstruct,
                    "'gpu forall' requires a bounded numeric range like 'a..b' or 'a..=b'"
                        .to_string(),
                    range_expr.span,
                );
                return false;
            }
            let start_type = self.infer_loop_bound(start, context);
            if !matches!(start_type.kind, TypeKind::Int) {
                self.report_error(
                    DiagnosticCode::TarGpuParallelConstruct,
                    format!(
                        "'gpu forall' range {} start must be Int, got {}",
                        dim_names[i], start_type.kind
                    ),
                    start.span,
                );
                return false;
            }

            let end_type = self.infer_loop_bound(end, context);
            if !matches!(end_type.kind, TypeKind::Int) {
                self.report_error(
                    DiagnosticCode::TarGpuParallelConstruct,
                    format!(
                        "'gpu forall' range {} end must be Int, got {}",
                        dim_names[i], end_type.kind
                    ),
                    end.span,
                );
                return false;
            }
        }

        true
    }

    fn bind_gpu_for_int_variables(&mut self, decls: &[VariableDeclaration], context: &mut Context) {
        let int_type = make_type(TypeKind::Int);
        for decl in decls {
            let var_type = if let Some(type_expr) = &decl.typ {
                let declared_type = self.resolve_type_expression(type_expr, context);
                if !self.are_compatible(&declared_type, &int_type, context) {
                    self.refuse_loop_variable_type(decl, &declared_type, &int_type, type_expr.span);
                }
                declared_type
            } else {
                int_type.clone()
            };
            let is_mutable = matches!(decl.declaration_type, VariableDeclarationType::Mutable);
            context.define(
                decl.name.clone(),
                SymbolInfo::new(
                    var_type,
                    is_mutable,
                    false,
                    MemberVisibility::Public,
                    self.modules.current_module.clone(),
                    None,
                ),
            );
        }
    }

    fn finalize_gpu_for_scope(&mut self, context: &mut Context, outer_in_gpu: bool) {
        context.gpu_for_depth -= 1;
        context.in_gpu_function = outer_in_gpu;

        let unconsumed = context.get_unconsumed_linear_vars();
        for (name, span) in unconsumed {
            self.report_error(
                DiagnosticCode::OwnLinearVariableNotConsumed,
                format!("Linear variable '{}' must be consumed exactly once", name),
                span,
            );
        }

        context.exit_scope();
    }

    fn check_gpu_for_1d(
        &mut self,
        decls: &[VariableDeclaration],
        iterable: &Expression,
        body: &Statement,
        context: &mut Context,
        _stmt_span: Span,
    ) {
        let ExpressionKind::Range(start, Some(end), range_type) = &iterable.node else {
            self.report_error(
                DiagnosticCode::TarGpuParallelConstruct,
                "'gpu forall' requires a bounded numeric range like 'a..b' or 'a..=b'".to_string(),
                iterable.span,
            );
            return;
        };
        if !matches!(
            range_type,
            RangeExpressionType::Exclusive | RangeExpressionType::Inclusive
        ) {
            self.report_error(
                DiagnosticCode::TarGpuParallelConstruct,
                "'gpu forall' requires a bounded numeric range like 'a..b' or 'a..=b'".to_string(),
                iterable.span,
            );
            return;
        }
        let start_type = self.infer_loop_bound(start, context);
        if !matches!(start_type.kind, TypeKind::Int) {
            self.report_error(
                DiagnosticCode::TarGpuParallelConstruct,
                format!(
                    "'gpu forall' range start must be Int, got {}",
                    start_type.kind
                ),
                start.span,
            );
            return;
        }

        let end_type = self.infer_loop_bound(end, context);
        if !matches!(end_type.kind, TypeKind::Int) {
            self.report_error(
                DiagnosticCode::TarGpuParallelConstruct,
                format!("'gpu forall' range end must be Int, got {}", end_type.kind),
                end.span,
            );
            return;
        }

        context.enter_scope();
        let outer_in_gpu = context.in_gpu_function;
        context.in_gpu_function = true;
        context.gpu_for_depth += 1;

        let iterable_type = self.infer_expression(iterable, context);
        let element_type = self.get_iterable_element_type(&iterable_type, iterable.span);
        let plan = self.iteration_plan(&iterable_type);
        let walked = (&iterable_type, plan.as_ref());
        self.bind_loop_variables(decls, &element_type, walked, None, iterable.span, context);
        self.check_statement(body, context);
        self.check_gpu_for_captures(decls, body, context);
        self.check_concurrent_writes((decls, iterable), body, context);

        self.finalize_gpu_for_scope(context, outer_in_gpu);
    }

    fn check_gpu_for_2d(
        &mut self,
        decls: &[VariableDeclaration],
        iterable: &Expression,
        body: &Statement,
        context: &mut Context,
        _stmt_span: Span,
    ) {
        let ExpressionKind::Tuple(ranges) = &iterable.node else {
            self.report_error(
                DiagnosticCode::TarGpuParallelConstruct,
                "2D forall requires two comma-separated ranges".to_string(),
                iterable.span,
            );
            return;
        };

        if ranges.len() != 2 {
            self.report_error(
                DiagnosticCode::TarGpuParallelConstruct,
                "2D forall requires exactly two ranges".to_string(),
                iterable.span,
            );
            return;
        }

        if !self.validate_gpu_for_ranges_nd(ranges, 2, iterable.span, context) {
            return;
        }

        context.enter_scope();
        let outer_in_gpu = context.in_gpu_function;
        context.in_gpu_function = true;
        context.gpu_for_depth += 1;

        self.bind_gpu_for_int_variables(decls, context);
        self.check_statement(body, context);
        self.check_gpu_for_captures(decls, body, context);
        self.check_concurrent_writes((decls, iterable), body, context);

        self.finalize_gpu_for_scope(context, outer_in_gpu);
    }

    pub(crate) fn check_gpu_frame(
        &mut self,
        decls: &[VariableDeclaration],
        iterable: &Expression,
        body: &Statement,
        context: &mut Context,
        stmt_span: Span,
    ) {
        // `gpu frame` must have exactly 1 loop variable (enforced in parser)
        if decls.len() != 1 {
            self.report_error(
                DiagnosticCode::TarGpuParallelConstruct,
                "gpu frame requires exactly 1 loop variable".to_string(),
                stmt_span,
            );
            return;
        }

        let ExpressionKind::Range(start, Some(end), range_type) = &iterable.node else {
            self.report_error(
                DiagnosticCode::TarGpuParallelConstruct,
                "'gpu frame' requires a bounded numeric range like 'a..b' or 'a..=b'".to_string(),
                iterable.span,
            );
            return;
        };
        if !matches!(
            range_type,
            RangeExpressionType::Exclusive | RangeExpressionType::Inclusive
        ) {
            self.report_error(
                DiagnosticCode::TarGpuParallelConstruct,
                "'gpu frame' requires a bounded numeric range like 'a..b' or 'a..=b'".to_string(),
                iterable.span,
            );
            return;
        }
        if !is_int_literal(start) {
            self.report_error(
                DiagnosticCode::TarGpuParallelConstruct,
                "'gpu frame' requires Int-literal range start".to_string(),
                iterable.span,
            );
            return;
        }

        // End can be a runtime Int expression.
        let end_type = self.infer_loop_bound(end, context);
        if !matches!(end_type.kind, TypeKind::Int) {
            self.report_error(
                DiagnosticCode::TarGpuParallelConstruct,
                format!("'gpu frame' range end must be Int, got {}", end_type.kind),
                end.span,
            );
            return;
        }

        // Enter scope and type-check body
        context.enter_scope();
        let outer_in_gpu = context.in_gpu_function;
        context.in_gpu_function = true;
        context.gpu_for_depth += 1;

        let int_type = make_type(TypeKind::Int);
        let is_mutable = matches!(decls[0].declaration_type, VariableDeclarationType::Mutable);
        context.define(
            decls[0].name.clone(),
            SymbolInfo::new(
                int_type,
                is_mutable,
                false,
                MemberVisibility::Public,
                self.modules.current_module.clone(),
                None,
            ),
        );

        // Bind the per-frame input context, readable only inside this body.
        context.define(
            FRAME_INPUT_IDENT.to_string(),
            SymbolInfo::new(
                make_type(TypeKind::Custom(FRAME_INPUT_TYPE_NAME.to_string(), None)),
                false,
                false,
                MemberVisibility::Public,
                self.modules.current_module.clone(),
                None,
            ),
        );

        // Type-check the body
        self.check_statement(body, context);

        // Validate ping-pong buffers: exactly 1 read-only and 1 read-write gpu capture
        self.check_gpu_frame_buffers(decls, body, context, stmt_span);

        context.gpu_for_depth -= 1;
        context.in_gpu_function = outer_in_gpu;

        let unconsumed = context.get_unconsumed_linear_vars();
        for (name, span) in unconsumed {
            self.report_error(
                DiagnosticCode::OwnLinearVariableNotConsumed,
                format!("Linear variable '{}' must be consumed exactly once", name),
                span,
            );
        }

        context.exit_scope();
    }

    pub(crate) fn check_gpu_frame_block(
        &mut self,
        block: &Statement,
        context: &mut Context,
        stmt_span: Span,
    ) {
        // Extract statements from the block
        let stmts = match &block.node {
            StatementKind::Block(stmts) => stmts,
            _ => {
                self.report_error(
                    DiagnosticCode::TarGpuParallelConstruct,
                    "gpu frame block body must be a block statement".to_string(),
                    block.span,
                );
                return;
            }
        };

        if stmts.is_empty() {
            self.report_error(
                DiagnosticCode::TarGpuParallelConstruct,
                "'gpu frame' block must contain at least one 'gpu forall' pass".to_string(),
                stmt_span,
            );
            return;
        }

        // Flatten the block into its ordered passes, expanding any `for _ in
        // 0..k` repeat whose bounds fold. Malformed children are reported here.
        if !self.infer_frame_repeat_bounds(stmts, context) {
            return;
        }
        let bound_value = |bound: &Expression| self.constant_bound(bound.id);
        let passes = match crate::ast::gpu_frame_passes::flatten_frame_passes(stmts, &bound_value) {
            Ok(passes) => passes,
            Err((msg, sp)) => {
                self.report_error(DiagnosticCode::TarGpuParallelConstruct, msg, sp);
                return;
            }
        };

        // Enter GPU scope
        context.enter_scope();
        let outer_in_gpu = context.in_gpu_function;
        context.in_gpu_function = true;
        context.gpu_for_depth += 1;

        // Bind the per-frame input context, readable in all passes
        context.define(
            FRAME_INPUT_IDENT.to_string(),
            SymbolInfo::new(
                make_type(TypeKind::Custom(FRAME_INPUT_TYPE_NAME.to_string(), None)),
                false,
                false,
                MemberVisibility::Public,
                self.modules.current_module.clone(),
                None,
            ),
        );

        // Type-check each pass and apply per-pass buffer read/write disjointness validation.
        for pass in passes {
            if let StatementKind::Forall {
                device,
                vars: decls,
                iterable,
                body,
            } = &pass.node
            {
                // Route by residency: a bare `forall` whose captured data is
                // host-resident resolves to the CPU and does not belong in a
                // gpu frame. `gpu forall` stays the explicit guard; an explicit
                // pass with no gpu buffer falls through to the buffer check
                // below for its more precise diagnostic.
                if matches!(
                    resolve_forall_device(body, *device, decls, context),
                    ForallTarget::Cpu
                ) {
                    self.report_error(DiagnosticCode::TarGpuParallelConstruct,
                        "'gpu frame' block may only contain 'gpu forall' passes or a literal-count 'for _ in 0..k' repeat around them".to_string(),
                        pass.span,
                    );
                    continue;
                }
                // Type-check the pass, then validate the buffers it reads and
                // writes: a write through an `out` argument is recorded as
                // the pass's calls are checked.
                self.check_gpu_for(decls, iterable, body, context, pass.span);
                self.check_gpu_frame_buffers(decls, body, context, pass.span);
            }
        }

        context.gpu_for_depth -= 1;
        context.in_gpu_function = outer_in_gpu;

        let unconsumed = context.get_unconsumed_linear_vars();
        for (name, span) in unconsumed {
            self.report_error(
                DiagnosticCode::OwnLinearVariableNotConsumed,
                format!("Linear variable '{}' must be consumed exactly once", name),
                span,
            );
        }

        context.exit_scope();
    }

    /// Infers the range bounds of every `for` repeat among a `gpu frame`
    /// block's children, so the names they read resolve, and records the
    /// count each bound folds to. Answers whether every bound has a type: one
    /// that does not was reported as it was inferred, and is not reported
    /// again for having no count.
    fn infer_frame_repeat_bounds(&mut self, stmts: &[Statement], context: &mut Context) -> bool {
        let mut is_typed = true;
        for stmt in stmts {
            let StatementKind::For(_, iterable, _) = &stmt.node else {
                continue;
            };
            let ExpressionKind::Range(start, end, _) = &iterable.node else {
                continue;
            };
            for bound in std::iter::once(start).chain(end) {
                let ty = self.infer_loop_bound(bound, context);
                is_typed &= !matches!(ty.kind, TypeKind::Error);
            }
        }
        is_typed
    }

    /// Infers the type of `bound`, a range bound of a parallel loop or of a
    /// `gpu frame` repeat, and records the integer it folds to from literals
    /// and `const`s, if any, for the stages that need the bound fixed when
    /// the program is built.
    fn infer_loop_bound(&mut self, bound: &Expression, context: &mut Context) -> Type {
        let ty = self.infer_expression(bound, context);
        match Self::try_eval_declared_const_int(bound, context) {
            Some(value) => self.fn_analysis.constant_bounds.insert(bound.id, value),
            None => self.fn_analysis.constant_bounds.remove(&bound.id),
        };
        ty
    }

    fn check_gpu_frame_buffers(
        &mut self,
        loop_decls: &[VariableDeclaration],
        body: &Statement,
        context: &Context,
        stmt_span: Span,
    ) {
        // Buffer-level semantic validation: per-pass read/write disjointness.
        // For a single forall pass: reject iff read_set ∩ write_set ≠ ∅ (race),
        // or write_set is empty. Multiple disjoint writes are now LEGAL.
        let loop_var_name = &loop_decls[0].name;
        let (read_set, write_set) =
            collect_pass_buffer_sets(body, loop_var_name, context, &self.out_arguments);

        if write_set.is_empty() {
            self.report_error(
                DiagnosticCode::TarGpuParallelConstruct,
                "'gpu frame' pass must write at least one gpu buffer".to_string(),
                stmt_span,
            );
            return;
        }

        // Check for data races: buffers in both read_set and write_set.
        let mut race_buffers: Vec<_> = read_set.iter().filter(|b| write_set.contains(*b)).collect();
        if !race_buffers.is_empty() {
            race_buffers.sort();
            self.report_error(DiagnosticCode::TarGpuParallelConstruct,
                format!(
                    "'gpu frame' pass creates a data race: buffer '{}' is both read and written in the same pass (use a separate ping-pong buffer)",
                    race_buffers[0]
                ),
                stmt_span,
            );
        }

        // No check for number of write buffers anymore; disjoint writes are legal.
    }

    /// Binds a loop's variables to `element_type` and, for a second variable,
    /// to what the loop's plan gives it; `walked` is the type of the value the
    /// loop walks and that plan, and `statement` the id of the `for`
    /// statement declaring them, `None` for a pass of `forall` or `gpu frame`.
    pub(crate) fn bind_loop_variables(
        &mut self,
        decls: &[VariableDeclaration],
        element_type: &Type,
        walked: (&Type, Option<&IterationPlan>),
        statement: Option<usize>,
        span: Span,
        context: &mut Context,
    ) {
        match decls.len() {
            1 => {
                let variable = loop_variable(statement, 0);
                self.bind_single_loop_variable(&decls[0], element_type, variable, context)
            }
            2 => self.bind_pair_loop_variables(decls, element_type, walked, statement, context),
            _ => {
                self.report_error(
                    DiagnosticCode::TypArgumentCountMismatch,
                    "Invalid number of loop variables".to_string(),
                    span,
                );
                return;
            }
        }
        self.check_device_loop_variables(decls, context);
    }

    /// Refuses, inside a kernel, a loop variable of a type no device value
    /// has, as a binding of that type is refused there.
    fn check_device_loop_variables(&mut self, decls: &[VariableDeclaration], context: &Context) {
        if !context.in_gpu_function {
            return;
        }
        for decl in decls {
            if let Some(info) = context.resolve_info(&decl.name) {
                self.check_gpu_variable_type(&decl.name, &info.ty, context, decl.name_span);
            }
        }
    }

    /// The symbol a loop binds its variable `variable` to, of type `ty`.
    fn loop_binding_info(&self, ty: Type, is_mutable: bool, variable: LoopVariable) -> SymbolInfo {
        SymbolInfo {
            loop_variable: Some(variable),
            ..SymbolInfo::new(
                ty,
                is_mutable,
                false,
                MemberVisibility::Public,
                self.modules.current_module.clone(),
                None,
            )
        }
    }

    fn bind_single_loop_variable(
        &mut self,
        decl: &VariableDeclaration,
        element_type: &Type,
        variable: LoopVariable,
        context: &mut Context,
    ) {
        let var_type = if let Some(type_expr) = &decl.typ {
            let declared_type = self.resolve_type_expression(type_expr, context);
            if !self.are_compatible(&declared_type, element_type, context) {
                self.refuse_loop_variable_type(decl, &declared_type, element_type, type_expr.span);
            }
            declared_type
        } else {
            element_type.clone()
        };
        let var_type = self.destructured_type(decl, var_type, LOOP_DESTRUCTURING_REPAIR);
        let is_mutable = matches!(decl.declaration_type, VariableDeclarationType::Mutable);
        context.define(
            decl.name.clone(),
            self.loop_binding_info(var_type, is_mutable, variable),
        );
    }

    fn bind_pair_loop_variables(
        &mut self,
        decls: &[VariableDeclaration],
        element_type: &Type,
        (iterable_type, plan): (&Type, Option<&IterationPlan>),
        statement: Option<usize>,
        context: &mut Context,
    ) {
        let second = match plan {
            Some(IterationPlan::Protocol(walk)) => match &walk.entries {
                Some(value) => value.clone(),
                None => {
                    self.refuse_second_loop_variable(&decls[1], iterable_type, &walk.iterator);
                    make_type(TypeKind::Error)
                }
            },
            Some(IterationPlan::Indexed(_)) | None => make_type(TypeKind::Int),
        };
        self.bind_element_and_second(decls, element_type, second, statement, context);
    }

    /// Binds a two-variable loop's element and its second variable: the index
    /// of a sequence read by position, the iterator's `Entries` value of one
    /// walked through its iterator.
    fn bind_element_and_second(
        &mut self,
        decls: &[VariableDeclaration],
        element_type: &Type,
        second_type: Type,
        statement: Option<usize>,
        context: &mut Context,
    ) {
        let types = [element_type.clone(), second_type];
        for (position, (decl, ty)) in decls.iter().zip(types).enumerate() {
            let ty = self.destructured_type(decl, ty, LOOP_DESTRUCTURING_REPAIR);
            let is_mutable = matches!(decl.declaration_type, VariableDeclarationType::Mutable);
            let variable = loop_variable(statement, position);
            let info = self.loop_binding_info(ty, is_mutable, variable);
            context.define(decl.name.clone(), info);
        }
    }

    /// Refuses a second loop variable over a value walked through an iterator
    /// that does not implement `Entries`: the iterator has no value to go with
    /// each element.
    pub(crate) fn refuse_second_loop_variable(
        &mut self,
        second: &VariableDeclaration,
        iterable_type: &Type,
        iterator: &Type,
    ) {
        self.report_error_with_help(
            DiagnosticCode::TypArgumentCountMismatch,
            format!(
                "a loop over '{iterable_type}' walks its iterator '{iterator}', which has no \
                 value to give a second loop variable '{}'",
                second.name
            ),
            second.name_span,
            format!(
                "loop over the elements alone, `for x in ...`; a second variable reads the \
                 `{ENTRIES_TRAIT_NAME}` value of an iterator that implements it, such as a \
                 map's value for its key"
            ),
        );
    }

    pub(crate) fn check_break(&mut self, context: &Context, span: Span) {
        self.check_loop_control("break", "Break statement outside of loop", context, span);
    }

    pub(crate) fn check_continue(&mut self, context: &Context, span: Span) {
        self.check_loop_control(
            "continue",
            "Continue statement outside of loop",
            context,
            span,
        );
    }

    /// Refuses `keyword` (`break` or `continue`) where no loop encloses it.
    /// Inside a `gpu forall` body that is a GPU restriction, since the
    /// dispatch is not a loop; anywhere else it is a misplaced statement,
    /// reported as `outside`.
    fn check_loop_control(&mut self, keyword: &str, outside: &str, context: &Context, span: Span) {
        if context.loop_depth != 0 {
            return;
        }
        if context.gpu_for_depth > 0 {
            self.report_error(
                DiagnosticCode::TarGpuParallelConstruct,
                format!("'{keyword}' is not supported inside a 'gpu forall' body: the GPU dispatch is not an iterative loop, so loop-control statements have no meaning at the kernel level"),
                span,
            );
            return;
        }
        self.report_error(
            DiagnosticCode::TypLoopControlFlow,
            outside.to_string(),
            span,
        );
    }

    /// The type a literal a `return` writes is built at: the declared return
    /// type of the function being checked, `None` while its return type is
    /// inferred from what it returns.
    pub(crate) fn declared_return_literal(&self, context: &Context) -> Option<Type> {
        if let Some(Some(_)) = context.inferred_return_types.last() {
            return None;
        }
        context.return_types.last().cloned()
    }

    pub(crate) fn check_return(
        &mut self,
        expr_opt: &Option<Box<Expression>>,
        context: &mut Context,
        span: Span,
    ) {
        if let Some(expr) = expr_opt {
            // Only a parameter aliases a caller's buffer; a function's own
            // `gpu var` is read back to the host on the return edge.
            if let Some(gpu_param) = self.gpu_resident_identifier(expr, context).filter(|name| {
                context
                    .resolve_info(name)
                    .is_some_and(|info| info.is_parameter)
            }) {
                self.report_error(
                    DiagnosticCode::TarGpuResidencyViolation,
                    format!(
                        "cannot return gpu-resident parameter '{}' (buffer-touching operation)",
                        gpu_param
                    ),
                    expr.span,
                );
            }
        }

        let (actual_return_type, return_span) = if let Some(expr) = expr_opt {
            let declared = self.declared_return_literal(context);
            (self.infer_expression_at(expr, declared, context), expr.span)
        } else {
            (make_type(TypeKind::Void), span)
        };
        self.note_returned_value(&actual_return_type, context);
        if let Some(expr) = expr_opt
            .as_deref()
            .filter(|_| !matches!(actual_return_type.kind, TypeKind::Void))
        {
            self.demand_value(expr);
        }

        // Check if we are inferring return types for the current function
        if let Some(Some(inferred_types)) = context.inferred_return_types.last_mut() {
            inferred_types.push((actual_return_type, return_span));
            return;
        }

        let expected_return_type = context
            .return_types
            .last()
            .unwrap_or(&make_type(TypeKind::Void))
            .clone();
        // The returned value is written into a slot of the declared return
        // type, so a literal there takes that width.
        let actual_return_type = expr_opt
            .as_deref()
            .and_then(|expr| {
                self.narrow_float_literals(
                    expr,
                    &expected_return_type,
                    &actual_return_type,
                    context,
                )
                .or_else(|| {
                    self.widen_int_literals(
                        expr,
                        &expected_return_type,
                        &actual_return_type,
                        context,
                    )
                })
            })
            .unwrap_or(actual_return_type);

        let outer = std::mem::replace(
            &mut self.returning_at_written_self,
            context.returns_written_self,
        );
        let accepted = self.accepts_value_at(
            &expected_return_type,
            &actual_return_type,
            expr_opt.as_deref(),
            context,
        );
        self.returning_at_written_self = outer;
        if !accepted {
            self.refuse_return_type(&expected_return_type, &actual_return_type, return_span);
        }
    }
}

/// The loop variable written `position`th of the `for` statement
/// `statement`, or of a `forall` or `gpu frame` pass when there is none.
fn loop_variable(statement: Option<usize>, position: usize) -> LoopVariable {
    statement.map_or(LoopVariable::Pass, |statement| {
        LoopVariable::For(ForVariable {
            statement,
            position,
            part: None,
        })
    })
}

fn is_int_literal(expr: &Expression) -> bool {
    matches!(
        &expr.node,
        ExpressionKind::Literal(crate::ast::literal::Literal::Integer(_))
    )
}

/// Collects gpu buffer read and write sets for a single pass (forall body).
/// Used for semantic buffer-level disjointness validation.
///
/// Returns (read_set, write_set) where each is a set of gpu buffer names.
/// A buffer in both sets indicates a potential data race.
fn collect_pass_buffer_sets(
    body: &Statement,
    loop_var_name: &str,
    context: &Context,
    outs: &dyn OutArgumentQuery,
) -> (
    std::collections::HashSet<String>,
    std::collections::HashSet<String>,
) {
    use std::collections::HashSet;

    let written = collect_written_names_in_stmt(body, outs);
    // Atomic buffers are read-modify-write race-free by construction, so they
    // are counted as writes only and exempt from the read/write disjointness
    // rule (which exists to make non-atomic ping-pong safe).
    let atomic_written = collect_atomic_written_names_in_stmt(body, outs);
    let mut read_set = HashSet::new();
    let mut write_set = HashSet::new();

    // Collect all captured identifiers, excluding the loop variable.
    let mut bound = HashSet::new();
    bound.insert(loop_var_name.to_string());
    let captured = collect_free_identifiers_excluding(body, &bound);

    for name in captured {
        if name == loop_var_name {
            continue;
        }

        // Check if this variable is visible in the outer context.
        let Some(info) = context.resolve_info(&name) else {
            continue;
        };

        // Only gpu-resident buffers are counted.
        if !is_gpu_buffer_type(&info.ty.kind) {
            continue;
        }

        if atomic_written.contains(&name) {
            // Race-free atomic target: write only, never a conflicting read.
            write_set.insert(name);
            continue;
        }

        let is_written = written.contains(&name);
        let is_read = is_identifier_read_in_stmt(body, &name, loop_var_name);

        if is_written {
            write_set.insert(name.clone());
        }
        if is_read {
            read_set.insert(name);
        }
    }

    (read_set, write_set)
}

/// Collects every name a statement writes, through a store, an atomic
/// builtin or an `out` argument, wherever in the statement the write sits.
fn collect_written_names_in_stmt(
    stmt: &Statement,
    outs: &dyn OutArgumentQuery,
) -> std::collections::HashSet<String> {
    let mut written = std::collections::HashSet::new();
    visit_buffer_writes(stmt, outs, &mut |name, _| {
        written.insert(name.to_string());
    });
    written
}

/// Collects the names of buffers mutated by an atomic builtin in a pass body.
fn collect_atomic_written_names_in_stmt(
    stmt: &Statement,
    outs: &dyn OutArgumentQuery,
) -> std::collections::HashSet<String> {
    let mut names = std::collections::HashSet::new();
    visit_buffer_writes(stmt, outs, &mut |name, kind| {
        if kind == BufferWrite::Atomic {
            names.insert(name.to_string());
        }
    });
    names
}

/// Helper: determines if a type is a gpu-compatible buffer type.
/// This checks for Array types and List/Map/Set (future gpu buffers).
fn is_gpu_buffer_type(kind: &TypeKind) -> bool {
    match kind {
        TypeKind::Array(_, _) => true,
        TypeKind::Custom(name, _) => {
            BuiltinCollectionKind::from_name(name) == Some(BuiltinCollectionKind::Array)
        }
        _ => false,
    }
}

/// Helper: checks if an identifier is read (appears in any expression) in a statement.
/// Excludes the loop variable.
fn is_identifier_read_in_stmt(stmt: &Statement, name: &str, loop_var: &str) -> bool {
    let mut bound = std::collections::HashSet::new();
    bound.insert(loop_var.to_string());
    is_identifier_read_in_stmt_impl(stmt, name, &bound)
}

fn is_identifier_read_in_stmt_impl(
    stmt: &Statement,
    name: &str,
    bound: &std::collections::HashSet<String>,
) -> bool {
    match &stmt.node {
        StatementKind::Block(stmts) => {
            for s in stmts {
                if is_identifier_read_in_stmt_impl(s, name, bound) {
                    return true;
                }
            }
            false
        }
        StatementKind::Expression(expr) => is_identifier_read_in_expr(expr, name, bound),
        StatementKind::Variable(decls, _) => {
            for d in decls {
                if let Some(init) = &d.initializer {
                    if is_identifier_read_in_expr(init, name, bound) {
                        return true;
                    }
                }
            }
            false
        }
        StatementKind::Return(Some(e)) => is_identifier_read_in_expr(e, name, bound),
        StatementKind::Return(None) => false,
        StatementKind::If(cond, then_branch, else_branch, _) => {
            if is_identifier_read_in_expr(cond, name, bound) {
                return true;
            }
            if is_identifier_read_in_stmt_impl(then_branch, name, bound) {
                return true;
            }
            if let Some(eb) = else_branch {
                if is_identifier_read_in_stmt_impl(eb, name, bound) {
                    return true;
                }
            }
            false
        }
        StatementKind::While(cond, body, _) => {
            if is_identifier_read_in_expr(cond, name, bound) {
                return true;
            }
            is_identifier_read_in_stmt_impl(body, name, bound)
        }
        StatementKind::For(inner_decls, iter, body)
        | StatementKind::GpuFrame(inner_decls, iter, body) => {
            if is_identifier_read_in_expr(iter, name, bound) {
                return true;
            }
            let mut new_bound = bound.clone();
            for d in inner_decls {
                new_bound.insert(d.name.clone());
            }
            is_identifier_read_in_stmt_impl(body, name, &new_bound)
        }
        StatementKind::Forall {
            vars: inner_decls,
            iterable: iter,
            body,
            ..
        } => {
            if is_identifier_read_in_expr(iter, name, bound) {
                return true;
            }
            let mut new_bound = bound.clone();
            for d in inner_decls {
                new_bound.insert(d.name.clone());
            }
            is_identifier_read_in_stmt_impl(body, name, &new_bound)
        }
        StatementKind::GpuFrameBlock(block) => is_identifier_read_in_stmt_impl(block, name, bound),
        StatementKind::Empty
        | StatementKind::Break
        | StatementKind::Continue
        | StatementKind::Use(_, _)
        | StatementKind::Type(_, _)
        | StatementKind::FunctionDeclaration(_)
        | StatementKind::Enum(_, _, _, _, _, _)
        | StatementKind::Struct(_, _, _, _, _, _)
        | StatementKind::Class(_)
        | StatementKind::Trait(..)
        | StatementKind::RuntimeFunctionDeclaration(..)
        | StatementKind::IntrinsicFunctionDeclaration(_, _, _, _, _) => false,
    }
}

/// Whether the store `target op rhs` reads `name`. A plain store writes its
/// target without reading it: `a[i] = b[i]` reads `b` alone. Finding the
/// element still reads every index on the way, so `a[b[i]] = 1` reads `b`.
/// `x op= y` is `x = x op y`, which reads `x` too.
fn is_identifier_read_in_store(
    target: &Expression,
    op: &AssignmentOp,
    rhs: &Expression,
    name: &str,
    bound: &std::collections::HashSet<String>,
) -> bool {
    (op.binary_op().is_some() && is_identifier_read_in_expr(target, name, bound))
        || place_operands(target).any(|operand| is_identifier_read_in_expr(operand, name, bound))
        || is_identifier_read_in_expr(rhs, name, bound)
}

fn is_identifier_read_in_expr(
    expr: &Expression,
    name: &str,
    bound: &std::collections::HashSet<String>,
) -> bool {
    match &expr.node {
        ExpressionKind::Identifier(ident, _) => ident == name && !bound.contains(name),
        ExpressionKind::Binary(lhs, _, rhs) | ExpressionKind::Logical(lhs, _, rhs) => {
            is_identifier_read_in_expr(lhs, name, bound)
                || is_identifier_read_in_expr(rhs, name, bound)
        }
        ExpressionKind::Range(lhs, Some(rhs), _) => {
            is_identifier_read_in_expr(lhs, name, bound)
                || is_identifier_read_in_expr(rhs, name, bound)
        }
        ExpressionKind::Range(lhs, None, _) => is_identifier_read_in_expr(lhs, name, bound),
        ExpressionKind::Unary(_, e) => is_identifier_read_in_expr(e, name, bound),
        ExpressionKind::Call(func, args) => {
            if is_identifier_read_in_expr(func, name, bound) {
                return true;
            }
            for arg in args {
                if is_identifier_read_in_expr(arg, name, bound) {
                    return true;
                }
            }
            false
        }
        ExpressionKind::Index(base, index) => {
            is_identifier_read_in_expr(base, name, bound)
                || is_identifier_read_in_expr(index, name, bound)
        }
        ExpressionKind::Member(base, _) => is_identifier_read_in_expr(base, name, bound),
        ExpressionKind::Assignment(target, op, rhs) => {
            is_identifier_read_in_store(target.expression(), op, rhs, name, bound)
        }
        ExpressionKind::Array(exprs, init_expr) => {
            for e in exprs {
                if is_identifier_read_in_expr(e, name, bound) {
                    return true;
                }
            }
            is_identifier_read_in_expr(init_expr, name, bound)
        }
        ExpressionKind::List(exprs) | ExpressionKind::Set(exprs) | ExpressionKind::Tuple(exprs) => {
            for e in exprs {
                if is_identifier_read_in_expr(e, name, bound) {
                    return true;
                }
            }
            false
        }
        ExpressionKind::Map(pairs) => {
            for (k, v) in pairs {
                if is_identifier_read_in_expr(k, name, bound)
                    || is_identifier_read_in_expr(v, name, bound)
                {
                    return true;
                }
            }
            false
        }
        ExpressionKind::Cast(e, _) => is_identifier_read_in_expr(e, name, bound),
        ExpressionKind::Conditional(cond, then_expr, else_expr, _) => {
            if is_identifier_read_in_expr(cond, name, bound) {
                return true;
            }
            if is_identifier_read_in_expr(then_expr, name, bound) {
                return true;
            }
            if let Some(e) = else_expr {
                if is_identifier_read_in_expr(e, name, bound) {
                    return true;
                }
            }
            false
        }
        ExpressionKind::Block(_, e) => is_identifier_read_in_expr(e, name, bound),
        ExpressionKind::Match(e, _) => is_identifier_read_in_expr(e, name, bound),
        ExpressionKind::Guard(_, e) => is_identifier_read_in_expr(e, name, bound),
        ExpressionKind::Lambda(_) => false, // Lambdas have their own scope
        ExpressionKind::Literal(_)
        | ExpressionKind::Type(_, _)
        | ExpressionKind::GenericType(_, _, _)
        | ExpressionKind::TypeDeclaration(_, _, _, _)
        | ExpressionKind::EnumValue(_, _)
        | ExpressionKind::StructMember(_, _)
        | ExpressionKind::ImportPath(_, _)
        | ExpressionKind::FormattedString(..)
        | ExpressionKind::NamedArgument(_, _)
        | ExpressionKind::Super => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ForallTarget {
    Cpu,
    Gpu,
    GpuRequiredButAbsent,
}

fn scan_residencies(
    captured: &std::collections::HashSet<String>,
    context: &Context,
) -> (bool, bool) {
    let mut has_gpu = false;
    let mut has_host = false;

    for name in captured {
        let Some(info) = context.resolve_info(name) else {
            continue;
        };

        if matches!(info.ty.kind, TypeKind::Function(_)) {
            continue;
        }

        match info.residency {
            statement::BindingResidency::Host => {
                if !is_scalar_type(&info.ty.kind) {
                    has_host = true;
                }
            }
            statement::BindingResidency::Gpu => {
                has_gpu = true;
            }
        }
    }

    (has_gpu, has_host)
}

fn resolve_forall_device(
    body: &Statement,
    declared: AcceleratorTarget,
    vars: &[VariableDeclaration],
    context: &Context,
) -> ForallTarget {
    let bound: std::collections::HashSet<String> = vars.iter().map(|d| d.name.clone()).collect();
    let captured = collect_free_identifiers_excluding(body, &bound);

    let (has_gpu, _has_host) = scan_residencies(&captured, context);

    if matches!(declared, AcceleratorTarget::Gpu) {
        if has_gpu {
            ForallTarget::Gpu
        } else {
            ForallTarget::GpuRequiredButAbsent
        }
    } else if has_gpu {
        ForallTarget::Gpu
    } else {
        // Host-only data (or no captured data) runs sequentially on the CPU.
        ForallTarget::Cpu
    }
}

fn detect_reduction(
    body: &Statement,
    vars: &[VariableDeclaration],
    context: &Context,
    outs: &dyn OutArgumentQuery,
) -> Option<String> {
    let written = collect_written_names_in_stmt(body, outs);

    let bound: std::collections::HashSet<String> = vars.iter().map(|d| d.name.clone()).collect();
    let captured = collect_free_identifiers_excluding(body, &bound);

    for name in written.iter() {
        if !captured.contains(name) {
            continue;
        }

        let Some(info) = context.resolve_info(name) else {
            continue;
        };

        if is_residency_gated_buffer(&info.ty.kind) {
            continue;
        }

        if is_scalar_type(&info.ty.kind) {
            return Some(name.clone());
        }
    }

    None
}

fn is_scalar_type(kind: &TypeKind) -> bool {
    matches!(
        kind,
        TypeKind::Int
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
            | TypeKind::Boolean
    )
}
