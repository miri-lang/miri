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
use crate::ast::gpu_frame_passes::{flatten_frame_steps, FrameStep, FRAME_BLOCK_RULE};
use crate::ast::gpu_writes::{visit_buffer_writes, OutArgumentQuery};
use crate::ast::statement;
use crate::ast::types::{is_range_type_name, is_unresolved, Type, TypeKind, ENTRIES_TRAIT_NAME};
use crate::ast::*;
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::context::{Context, ForVariable, LoopVariable, PassBody, SymbolInfo};
use crate::type_checker::diagnostics::{spelled, spelled_kind};
use crate::type_checker::field_bindings::with_field_bindings;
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
        self.exit_block_scope(context);
    }

    /// Ends the scope of a block, refusing each linear variable it declared
    /// and never consumed.
    pub(crate) fn exit_block_scope(&mut self, context: &mut Context) {
        self.refuse_unconsumed_linear_locals(context);
        context.exit_scope();
    }

    /// Refuses each linear variable the innermost scope declared and never
    /// consumed, at its declaration.
    pub(crate) fn refuse_unconsumed_linear_locals(&mut self, context: &Context) {
        for (name, span) in context.get_unconsumed_linear_vars() {
            self.report_error(
                DiagnosticCode::OwnLinearVariableNotConsumed,
                format!("Linear variable '{}' must be consumed exactly once", name),
                span,
            );
        }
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
        self.join_linear_branches(vec![then_state, else_state], cond.span, context);
    }

    fn check_if_then_branch(
        &mut self,
        then_block: &Statement,
        context: &mut Context,
    ) -> Vec<Vec<(String, bool)>> {
        context.enter_scope();
        self.check_statement(then_block, context);
        self.exit_block_scope(context);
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
            self.exit_block_scope(context);
        }
        context.snapshot_linear_state()
    }

    /// Joins the linear state each branch of one decision ended in, every
    /// state taken from the scopes outside the branches: a linear variable
    /// some branches consumed and others did not is refused at `join_span`,
    /// the decision's condition or subject, and checking goes on from the
    /// first branch's state.
    pub(crate) fn join_linear_branches(
        &mut self,
        branch_states: Vec<Vec<Vec<(String, bool)>>>,
        join_span: Span,
        context: &mut Context,
    ) {
        let Some((first, rest)) = branch_states.split_first() else {
            return;
        };
        for (depth, scope) in first.iter().enumerate() {
            for (name, consumed) in scope {
                let consumed_elsewhere = |state: &Vec<Vec<(String, bool)>>| {
                    let scope = state.get(depth)?;
                    scope.iter().find(|(n, _)| n == name).map(|(_, c)| *c)
                };
                if rest
                    .iter()
                    .filter_map(consumed_elsewhere)
                    .any(|c| c != *consumed)
                {
                    self.report_error(
                        DiagnosticCode::OwnLinearVariableNotConsumed,
                        format!(
                            "Linear variable '{}' is consumed in one branch but not the other. Linear variables must be consistently consumed.",
                            name
                        ),
                        join_span,
                    );
                }
            }
        }
        if let Some(first) = branch_states.into_iter().next() {
            context.restore_linear_state(first);
        }
    }

    /// Joins the linear state a loop is entered with, `entry`, against the
    /// state one pass leaves, the context's current state. The passes may
    /// run no times or many, so a linear value from outside that one pass
    /// consumes is consumed on some paths only, or again after a move: it is
    /// refused at `header`, as a value one branch of an `if` consumes is.
    /// Checking goes on from `entry`.
    fn join_loop_passes(
        &mut self,
        entry: Vec<Vec<(String, bool)>>,
        header: Span,
        context: &mut Context,
    ) {
        let pass = context.snapshot_linear_state();
        self.join_linear_branches(vec![entry, pass], header, context);
    }

    /// Checks a `while` loop spanning `stmt_span`, any of its forms: a
    /// `forever` loop and a `while let` carry a condition the parser writes,
    /// with no source text.
    pub(crate) fn check_while(
        &mut self,
        cond: &Expression,
        body: &Statement,
        context: &mut Context,
        stmt_span: Span,
    ) {
        // The condition runs again before every pass, so it is part of the
        // repeated region.
        let entry = context.snapshot_linear_state();
        let cond_type = self.infer_expression(cond, context);
        self.check_condition("While", cond, &cond_type);
        context.enter_scope();
        context.enter_loop();
        self.check_statement(body, context);

        context.exit_loop();
        self.exit_block_scope(context);
        let header = Some(cond.span).filter(|span| !span.is_empty());
        self.join_loop_passes(entry, header.unwrap_or(stmt_span), context);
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

        let entry = context.snapshot_linear_state();
        context.enter_scope();
        context.enter_loop();

        self.refuse_repeated_loop_variable(decls);
        let walked = (&iterable_type, plan.as_ref());
        let span = iterable.span;
        self.bind_loop_variables(decls, &element_type, walked, Some(statement), span, context);

        self.check_statement(body, context);

        context.exit_loop();
        self.exit_block_scope(context);
        self.join_loop_passes(entry, span, context);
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
                    "'forall' needs an integer range, but a range of '{}' is stepped \
                     through 'successor', one value after another",
                    spelled(element)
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

    /// Checks `body`, run once for each index of a `forall` or a `gpu frame`.
    /// A `return` in it ends the pass for its index, as the end of the body
    /// does, so it is judged against the pass rather than the enclosing
    /// function (`check_return`). The passes are independent, in no promised
    /// order, so a `break` or `continue` there is refused
    /// (`check_loop_control`).
    fn check_pass_body(&mut self, pass: PassBody, body: &Statement, context: &mut Context) {
        context.enter_pass_body(pass);
        self.check_statement(body, context);
        context.exit_pass_body();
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

    /// Checks a `forall` the host runs.
    ///
    /// NOTE: a host body may still compute what depends on the order of its
    /// passes: one element every pass writes, an element one pass reads and
    /// another writes, or a captured string, collection or instance each pass
    /// extends. Nothing races, since the host runs the passes one after
    /// another, but the result is that order's, which the language does not
    /// promise. A kernel refuses these as races (`check_concurrent_writes`);
    /// asking the same of a host body is a rule of its own, not this one.
    fn check_forall_cpu(
        &mut self,
        decls: &[VariableDeclaration],
        iterable: &Expression,
        body: &Statement,
        context: &mut Context,
    ) {
        self.refuse_constant_forall_bounds(iterable, context);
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

        let entry = context.snapshot_linear_state();
        context.enter_scope();

        let plan = self.iteration_plan(&iterable_type);
        let walked = (&iterable_type, plan.as_ref());
        self.bind_loop_variables(decls, &element_type, walked, None, iterable.span, context);

        self.check_pass_body(PassBody::Forall, body, context);

        self.exit_block_scope(context);
        self.join_loop_passes(entry, iterable.span, context);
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

        let entry = context.snapshot_linear_state();
        context.enter_scope();
        self.bind_cpu_forall_int_variables(decls, context);
        self.check_pass_body(PassBody::Forall, body, context);

        self.exit_block_scope(context);
        self.join_loop_passes(entry, iterable.span, context);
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

        let entry = context.snapshot_linear_state();
        context.enter_scope();
        self.bind_cpu_forall_int_variables(decls, context);
        self.check_pass_body(PassBody::Forall, body, context);

        self.exit_block_scope(context);
        self.join_loop_passes(entry, iterable.span, context);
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
            if !matches!(start_type.kind, TypeKind::Int | TypeKind::Error) {
                self.report_error(
                    DiagnosticCode::TarGpuParallelConstruct,
                    format!(
                        "forall dimension {}: range start must be Int, got {}",
                        i,
                        spelled(&start_type)
                    ),
                    start.span,
                );
                return false;
            }

            let end_type = self.infer_expression(end, context);
            if !matches!(end_type.kind, TypeKind::Int | TypeKind::Error) {
                self.report_error(
                    DiagnosticCode::TarGpuParallelConstruct,
                    format!(
                        "forall dimension {}: range end must be Int, got {}",
                        i,
                        spelled(&end_type)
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
        self.check_pass_body(PassBody::Forall, body, context);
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
    pub(crate) fn check_gpu_for(
        &mut self,
        decls: &[VariableDeclaration],
        iterable: &Expression,
        body: &Statement,
        context: &mut Context,
        stmt_span: Span,
    ) {
        self.check_gpu_div_mod_range(body);
        self.refuse_constant_forall_bounds(iterable, context);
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
            if !matches!(start_type.kind, TypeKind::Int | TypeKind::Error) {
                self.report_error(
                    DiagnosticCode::TarGpuParallelConstruct,
                    format!(
                        "'gpu forall' range {} start must be Int, got {}",
                        dim_names[i],
                        spelled_kind(&start_type.kind)
                    ),
                    start.span,
                );
                return false;
            }

            let end_type = self.infer_loop_bound(end, context);
            if !matches!(end_type.kind, TypeKind::Int | TypeKind::Error) {
                self.report_error(
                    DiagnosticCode::TarGpuParallelConstruct,
                    format!(
                        "'gpu forall' range {} end must be Int, got {}",
                        dim_names[i],
                        spelled_kind(&end_type.kind)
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

        self.exit_block_scope(context);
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
        if !matches!(start_type.kind, TypeKind::Int | TypeKind::Error) {
            self.report_error(
                DiagnosticCode::TarGpuParallelConstruct,
                format!(
                    "'gpu forall' range start must be Int, got {}",
                    spelled_kind(&start_type.kind)
                ),
                start.span,
            );
            return;
        }

        let end_type = self.infer_loop_bound(end, context);
        if !matches!(end_type.kind, TypeKind::Int | TypeKind::Error) {
            self.report_error(
                DiagnosticCode::TarGpuParallelConstruct,
                format!(
                    "'gpu forall' range end must be Int, got {}",
                    spelled_kind(&end_type.kind)
                ),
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
        self.check_pass_body(PassBody::Forall, body, context);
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
        self.check_pass_body(PassBody::Forall, body, context);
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
        if !matches!(end_type.kind, TypeKind::Int | TypeKind::Error) {
            self.report_error(
                DiagnosticCode::TarGpuParallelConstruct,
                format!(
                    "'gpu frame' range end must be Int, got {}",
                    spelled_kind(&end_type.kind)
                ),
                end.span,
            );
            return;
        }
        self.refuse_constant_forall_bounds(iterable, context);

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
        self.check_pass_body(PassBody::GpuFrame, body, context);

        // A pass writes a gpu buffer, and its threads are judged for races by
        // the rule every launch is.
        self.check_gpu_frame_pass_writes(decls, body, context, stmt_span);
        self.note_unswapped_pairs_of_pass(body, context, stmt_span);
        self.check_concurrent_writes((decls, iterable), body, context);

        context.gpu_for_depth -= 1;
        context.in_gpu_function = outer_in_gpu;

        self.exit_block_scope(context);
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

        // Flatten the block into its ordered steps, expanding any `for _ in
        // 0..k` repeat whose bounds fold. Malformed children are reported here.
        if !self.infer_frame_repeat_bounds(stmts, context) {
            return;
        }
        let bound_value = |bound: &Expression| self.constant_bound(bound.id);
        let steps = match flatten_frame_steps(stmts, &bound_value) {
            Ok(steps) => steps,
            Err((msg, sp)) => {
                self.report_error(DiagnosticCode::TarGpuParallelConstruct, msg, sp);
                return;
            }
        };
        if !(steps.iter()).any(|step| matches!(step, FrameStep::Pass(_))) {
            self.report_error(
                DiagnosticCode::TarGpuParallelConstruct,
                "'gpu frame' block must contain at least one 'gpu forall' pass".to_string(),
                stmt_span,
            );
            return;
        }

        // Bind the per-frame input context, readable in all passes
        context.enter_scope();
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

        for step in &steps {
            match step {
                FrameStep::Pass(pass) => self.check_frame_pass(pass, context),
                FrameStep::Exchange(call) => self.check_frame_exchange(call, context),
            }
        }
        self.note_unswapped_pairs(stmts, &steps, context, stmt_span);

        self.exit_block_scope(context);
    }

    /// Checks `pass`, a `forall` statement of a `gpu frame` block, as device
    /// code, and holds it to writing a gpu buffer it captures.
    fn check_frame_pass(&mut self, pass: &Statement, context: &mut Context) {
        let StatementKind::Forall {
            device,
            vars: decls,
            iterable,
            body,
        } = &pass.node
        else {
            return;
        };
        let outer_in_gpu = context.in_gpu_function;
        context.in_gpu_function = true;
        context.gpu_for_depth += 1;

        self.check_loop_variable_names(decls, context);
        // Route by residency: a bare `forall` whose captured data is
        // host-resident resolves to the CPU and does not belong in a gpu
        // frame. `gpu forall` stays the explicit guard; an explicit pass with
        // no gpu buffer falls through to the buffer check below for its more
        // precise diagnostic.
        if matches!(
            resolve_forall_device(body, *device, decls, context),
            ForallTarget::Cpu
        ) {
            self.report_error(
                DiagnosticCode::TarGpuParallelConstruct,
                FRAME_BLOCK_RULE.to_string(),
                pass.span,
            );
        } else {
            // Type-check the pass, which judges its threads for races as every
            // launch is, then require it to write a gpu buffer: a write
            // through an `out` argument is recorded as the pass's calls are
            // checked.
            self.check_gpu_for(decls, iterable, body, context, pass.span);
            self.check_gpu_frame_pass_writes(decls, body, context, pass.span);
        }

        context.gpu_for_depth -= 1;
        context.in_gpu_function = outer_in_gpu;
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

    /// Refuses a `gpu frame` pass that writes no gpu buffer it captures:
    /// such a pass leaves nothing for the frame to show. Whether its threads
    /// race is judged by the rule every launch is, in `check_concurrent_writes`.
    fn check_gpu_frame_pass_writes(
        &mut self,
        loop_decls: &[VariableDeclaration],
        body: &Statement,
        context: &Context,
        stmt_span: Span,
    ) {
        let buffers = captured_gpu_buffers(body, loop_decls, context);
        self.check_frame_pass_writes(body, buffers, stmt_span);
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

    /// The symbol a loop binds its variable `variable`, declared by `decl`,
    /// to, of type `ty`.
    fn loop_binding_info(
        &self,
        (decl, ty): (&VariableDeclaration, Type),
        is_mutable: bool,
        variable: LoopVariable,
    ) -> SymbolInfo {
        SymbolInfo {
            loop_variable: Some(variable),
            declared_at: Some(decl.name_span).filter(|name| !name.is_empty()),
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
            self.loop_binding_info((decl, var_type), is_mutable, variable),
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
            let info = self.loop_binding_info((decl, ty), is_mutable, variable);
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
                "a loop over '{}' walks its iterator '{}', which has no \
                 value to give a second loop variable '{}'",
                spelled(iterable_type),
                spelled(iterator),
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
    /// A pass body is no loop on any target, and it hides the loops around
    /// it; anywhere else the statement is misplaced, reported as `outside`.
    fn check_loop_control(&mut self, keyword: &str, outside: &str, context: &Context, span: Span) {
        if context.loop_depth != 0 {
            return;
        }
        if let Some(pass) = context.enclosing_pass_body() {
            let construct = pass.keyword();
            self.report_error_with_help(
                DiagnosticCode::TarGpuParallelConstruct,
                format!(
                    "'{keyword}' in a '{construct}' body has no loop to control: \
                     a '{construct}' body is one index's pass, not a loop"
                ),
                span,
                "`return` ends this pass; to stop early, use `for`".to_string(),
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

    /// Checks a `return`: inside a pass body it ends the pass for its index,
    /// anywhere else it leaves the function or closure being checked.
    pub(crate) fn check_return(
        &mut self,
        expr_opt: &Option<Box<Expression>>,
        context: &mut Context,
        span: Span,
    ) {
        match context.enclosing_pass_body() {
            Some(pass) => self.check_pass_return(pass, expr_opt.as_deref(), context),
            None => self.check_function_return(expr_opt, context, span),
        }
    }

    /// Checks a `return` that ends a pass body for its index. The pass
    /// produces no value to hand anyone, so a returned value is refused.
    fn check_pass_return(
        &mut self,
        pass: PassBody,
        value: Option<&Expression>,
        context: &mut Context,
    ) {
        let Some(value) = value else {
            return;
        };
        self.infer_expression(value, context);
        let keyword = pass.keyword();
        self.report_error_with_help(
            DiagnosticCode::TarGpuParallelConstruct,
            format!(
                "'return' in a '{keyword}' body takes no value: it ends this index's pass, \
                 and a '{keyword}' body produces no value"
            ),
            value.span,
            "write `return` alone to end this index's pass, or store the value where \
             the body writes its results, such as `out[i] = value`"
                .to_string(),
        );
    }

    /// Checks a `return` leaving the function or closure being checked
    /// against the type it declares or infers.
    fn check_function_return(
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
                self.build_at_declared(expr, &actual_return_type, &expected_return_type, context)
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

/// The gpu buffers a pass body captures from outside the pass. A captured
/// binding whose type was refused where it is declared counts as one: the
/// pass writes what the program meant as a buffer, and the declaration
/// already says why it is none.
fn captured_gpu_buffers(
    body: &Statement,
    loop_decls: &[VariableDeclaration],
    context: &Context,
) -> std::collections::HashSet<String> {
    let bound: std::collections::HashSet<String> =
        loop_decls.iter().map(|d| d.name.clone()).collect();
    (with_field_bindings(collect_free_identifiers_excluding(body, &bound), context).into_iter())
        .filter(|name| {
            (context.resolve_info(name)).is_some_and(|info| {
                is_gpu_buffer_type(&info.ty.kind) || is_unresolved(&info.ty.kind)
            })
        })
        .collect()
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

/// Helper: determines if a type is a gpu-compatible buffer type.
/// This checks for Array types and List/Map/Set (future gpu buffers).
pub(super) fn is_gpu_buffer_type(kind: &TypeKind) -> bool {
    match kind {
        TypeKind::Array(_, _) => true,
        TypeKind::Custom(name, _) => {
            BuiltinCollectionKind::from_name(name) == Some(BuiltinCollectionKind::Array)
        }
        _ => false,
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
    let captured = with_field_bindings(collect_free_identifiers_excluding(body, &bound), context);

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
