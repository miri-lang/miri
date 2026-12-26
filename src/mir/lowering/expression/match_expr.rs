// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Expression lowering - converts AST expressions to MIR.

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::pattern::Pattern;
use crate::ast::types::{Type, TypeKind};
use crate::error::lowering::LoweringError;
use crate::mir::{
    Discriminant, Operand, Place, PlaceElem, Rvalue, StatementKind as MirStatementKind, Terminator,
    TerminatorKind,
};

use crate::mir::lowering::context::LoweringContext;
use crate::mir::lowering::expression::binary_expr::{
    try_lower_operator_trait_call, OperatorOperands,
};
use crate::mir::lowering::expression::lower_expression;
use crate::mir::lowering::helpers::{
    bind_pattern, literal_to_u128, lower_to_local, pattern_enum_identity, resolve_type,
};

/// Classify a pattern into switch-able, predicate-based, or catch-all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PatternKind {
    Switch,
    Predicate,
    CatchAll,
}

fn classify_pattern(pattern: &Pattern) -> PatternKind {
    match pattern {
        Pattern::Literal(lit) => match lit {
            crate::ast::literal::Literal::String(_) => PatternKind::Predicate,
            crate::ast::literal::Literal::Float(_) => PatternKind::Predicate,
            _ => {
                if literal_to_u128(lit).is_some() {
                    PatternKind::Switch
                } else {
                    PatternKind::CatchAll
                }
            }
        },
        Pattern::Regex(_) => PatternKind::Predicate,
        Pattern::Default
        | Pattern::Identifier(_)
        | Pattern::PlaceBinding(_)
        | Pattern::Tuple(_) => PatternKind::CatchAll,
        Pattern::Member(..) | Pattern::EnumVariant(..) => PatternKind::Switch,
    }
}

fn arm_has_only_predicate_patterns(branch: &crate::ast::pattern::MatchBranch) -> bool {
    branch
        .patterns
        .iter()
        .any(|p| classify_pattern(p) == PatternKind::Predicate)
}

/// Test a simple predicate pattern (String or Float) and assign the boolean result.
pub(super) fn emit_simple_predicate_test(
    ctx: &mut LoweringContext,
    pattern: &Pattern,
    subject_local: crate::mir::Local,
    pattern_span: &crate::error::syntax::Span,
    result_local: crate::mir::Local,
) -> Result<(), LoweringError> {
    match pattern {
        Pattern::Literal(crate::ast::literal::Literal::String(s)) => {
            emit_string_equality_test(ctx, s, subject_local, *pattern_span, result_local)?;
        }
        Pattern::Literal(crate::ast::literal::Literal::Float(float_lit)) => {
            use crate::ast::literal::FloatLiteral;
            let subject_op = Operand::Copy(Place::new(subject_local));
            let float_ty = match float_lit {
                FloatLiteral::F32(_) => Type::new(TypeKind::F32, *pattern_span),
                FloatLiteral::F64(_) => Type::new(TypeKind::F64, *pattern_span),
            };
            let float_const = Operand::Constant(Box::new(crate::mir::Constant {
                span: *pattern_span,
                ty: float_ty,
                literal: crate::ast::literal::Literal::Float(float_lit.clone()),
            }));

            ctx.push_statement(crate::mir::Statement {
                kind: MirStatementKind::Assign(
                    Place::new(result_local),
                    Rvalue::BinaryOp(
                        crate::mir::BinOp::Eq,
                        Box::new(subject_op),
                        Box::new(float_const),
                    ),
                ),
                span: *pattern_span,
            });
        }
        _ => {
            unreachable!("Only String and Float patterns should reach here")
        }
    }

    Ok(())
}

/// Assign to `result_local` whether the string in `subject_local` equals the
/// literal `text`, compared by the `String` type's own equality the way `==`
/// in a body compares them. Comparing the two operands directly compares their
/// addresses, which only agree when both happen to be the same pooled literal.
fn emit_string_equality_test(
    ctx: &mut LoweringContext,
    text: &str,
    subject_local: crate::mir::Local,
    span: crate::error::syntax::Span,
    result_local: crate::mir::Local,
) -> Result<(), LoweringError> {
    let string_ty = Type::new(TypeKind::String, span);
    let operands = OperatorOperands {
        lhs_op: Operand::Copy(Place::new(subject_local)),
        rhs_op: Operand::Constant(Box::new(crate::mir::Constant {
            span,
            ty: string_ty.clone(),
            literal: crate::ast::literal::Literal::String(text.to_string()),
        })),
        written: None,
    };
    let arg_watermark = ctx.body.local_decls.len();
    let lowered = try_lower_operator_trait_call(
        ctx,
        &string_ty,
        &crate::ast::operator::BinaryOp::Equal,
        operands,
        span,
        Some(Place::new(result_local)),
        arg_watermark,
    )?;
    match lowered {
        Some(_) => Ok(()),
        None => Err(LoweringError::unsupported_expression(
            "a string pattern needs the String type's equality, which is not in scope",
            span,
        )),
    }
}

/// Test a regex predicate pattern and branch to appropriate targets: the
/// pattern is built as a regex literal is, and the subject tested by calling
/// the method its class marks `@regex_match`, like any method call.
pub(super) fn emit_regex_predicate_test(
    ctx: &mut LoweringContext,
    pattern: &Pattern,
    subject_local: crate::mir::Local,
    pattern_span: &crate::error::syntax::Span,
    match_bb: crate::mir::BasicBlock,
    fail_bb: crate::mir::BasicBlock,
) -> Result<(), LoweringError> {
    let Pattern::Regex(regex_token) = pattern else {
        unreachable!()
    };

    use crate::mir::lowering::dispatch_symbols::method_symbol;
    use crate::mir::lowering::expression::literal_expr::{
        lower_regex_from_token, regex_literal_hook,
    };

    let hook = regex_literal_hook(ctx, *pattern_span)?;
    let Some(matcher) = hook.matcher else {
        return Err(LoweringError::unsupported_expression(
            format!("`{}` declares no `@regex_match` method", hook.class),
            *pattern_span,
        ));
    };
    let regex_ty = Type::new(TypeKind::Custom(hook.class.clone(), None), *pattern_span);
    let regex_temp = ctx.push_temp(regex_ty, *pattern_span);
    let regex_dest = Place::new(regex_temp);
    lower_regex_from_token(ctx, regex_token, *pattern_span, 0, Some(regex_dest.clone()))?;

    let symbol = method_symbol(ctx.type_checker.type_definitions(), &hook.class, &matcher);
    let func_op = Operand::function(symbol, *pattern_span);
    let mut args = vec![
        Operand::Copy(regex_dest),
        Operand::Copy(Place::new(subject_local)),
    ];
    // A class method body, which takes the implicit allocator.
    if let Some(allocator) = ctx.allocator_local() {
        args.push(Operand::Copy(Place::new(allocator)));
    }

    let bool_ty = Type::new(TypeKind::Boolean, *pattern_span);
    let result_temp = ctx.push_temp(bool_ty, *pattern_span);
    let continuation_bb = ctx.new_basic_block();

    ctx.set_terminator(Terminator::new(
        TerminatorKind::Call {
            func: func_op,
            args,
            arg_modes: vec![],
            arg_handles: vec![],
            flags: crate::mir::CallFlags::default(),
            destination: Place::new(result_temp),
            target: Some(continuation_bb),
        },
        *pattern_span,
    ));

    ctx.set_current_block(continuation_bb);

    // Emit drop for the regex_temp after the call completes but before we branch.
    // regex_temp is a managed Regex object and must be DecRef'd.
    // Note: result_temp (bool) is a scalar and will be read in the SwitchInt terminator,
    // so we don't drop it here; MIR allows unused scalars to be implicitly dropped.
    ctx.emit_temp_drop(regex_temp, 0, *pattern_span);

    ctx.set_terminator(Terminator::new(
        TerminatorKind::SwitchInt {
            discr: Operand::Copy(Place::new(result_temp)),
            targets: vec![(Discriminant::bool_true(), match_bb)],
            otherwise: fail_bb,
        },
        *pattern_span,
    ));

    Ok(())
}

/// Lower guard condition and emit branching to appropriate successor or fallback.
fn emit_guard_and_branch(
    ctx: &mut LoweringContext,
    guard: &Expression,
    arm_idx: usize,
    branch_blocks: &[(
        crate::mir::BasicBlock,
        &crate::ast::pattern::MatchBranch,
        Vec<u128>,
    )],
    this_discrs: &[u128],
) -> Result<(), LoweringError> {
    let guard_op = lower_expression(ctx, guard, None)?;
    let guard_true_bb = ctx.new_basic_block();
    let guard_fail_bb = ctx.new_basic_block();

    ctx.set_terminator(Terminator::new(
        TerminatorKind::SwitchInt {
            discr: guard_op,
            targets: vec![(Discriminant::bool_true(), guard_true_bb)],
            otherwise: guard_fail_bb,
        },
        guard.span,
    ));

    // A failing guard leaves an arm whose patterns are already bound, so the
    // arm's bindings are released on the way out, as a failing nested pattern
    // releases them.
    let exit = super::match_nested::ArmExit {
        block: arm_fallthrough_target(arm_idx, branch_blocks, this_discrs).block(ctx, guard.span),
        scope: ctx.scope_depth(),
    };
    super::match_nested::leave_arm(ctx, guard_fail_bb, exit, guard.span);
    ctx.set_current_block(guard_true_bb);
    Ok(())
}

/// Where a match sends a value that an arm, or the switch itself, does not
/// take.
#[derive(Clone, Copy)]
pub(super) enum Fallthrough {
    /// A later arm that can still take the value.
    Arm(crate::mir::BasicBlock),
    /// No arm: the type checker refuses a match whose unguarded arms leave a
    /// value without one, so no value comes this way.
    Unmatched,
}

impl Fallthrough {
    /// The block an edge taking this way leads to. Unmatched, it is a fresh
    /// block ending as unreachable, never the match's join: the join reads
    /// the value the arm wrote, and on this edge no arm wrote one.
    pub(super) fn block(
        self,
        ctx: &mut LoweringContext,
        span: crate::error::syntax::Span,
    ) -> crate::mir::BasicBlock {
        match self {
            Fallthrough::Arm(block) => block,
            Fallthrough::Unmatched => unreachable_block(ctx, span),
        }
    }
}

/// A new block that ends as unreachable, the current block left as it was.
fn unreachable_block(
    ctx: &mut LoweringContext,
    span: crate::error::syntax::Span,
) -> crate::mir::BasicBlock {
    let current = ctx.current_block;
    let block = ctx.new_basic_block();
    ctx.set_current_block(block);
    ctx.set_terminator(Terminator::new(TerminatorKind::Unreachable, span));
    ctx.set_current_block(current);
    block
}

/// Where a value goes when arm `arm_idx` was dispatched to but turned out not
/// to match — its guard failed, or a pattern nested in its payload did not
/// match: the next arm that could still match the same discriminant, or a
/// catch-all arm, or no arm when no later arm can.
fn arm_fallthrough_target(
    arm_idx: usize,
    branch_blocks: &[(
        crate::mir::BasicBlock,
        &crate::ast::pattern::MatchBranch,
        Vec<u128>,
    )],
    this_discrs: &[u128],
) -> Fallthrough {
    let this_is_catchall = this_discrs.is_empty();
    branch_blocks
        .iter()
        .skip(arm_idx + 1)
        .find(|(_, _, next_discrs)| {
            next_discrs.is_empty()
                || (!this_is_catchall && this_discrs.iter().any(|d| next_discrs.contains(d)))
        })
        .map_or(Fallthrough::Unmatched, |(next_bb, _, _)| {
            Fallthrough::Arm(*next_bb)
        })
}

/// Bind an arm's patterns. A pattern nested in a payload is a further test,
/// which leaves for the arm's fallthrough when it does not match. An arm of
/// several alternatives that tests a nested pattern or binds a name finds out
/// which alternative matched before binding anything.
pub(super) fn bind_arm_patterns(
    ctx: &mut LoweringContext,
    branch: &crate::ast::pattern::MatchBranch,
    subject_local: crate::mir::Local,
    span: crate::error::syntax::Span,
    fallthrough: Fallthrough,
) -> Result<(), LoweringError> {
    let [pattern] = branch.patterns.as_slice() else {
        if super::match_nested::alternatives_need_tests(&branch.patterns) {
            let fallthrough = fallthrough.block(ctx, span);
            return super::match_nested::bind_matching_alternative(
                ctx,
                &branch.patterns,
                subject_local,
                span,
                fallthrough,
            );
        }
        return Ok(());
    };
    if !super::match_nested::has_refutable_payload(pattern) {
        return bind_pattern(ctx, pattern, subject_local, &span);
    }
    let exit = super::match_nested::ArmExit {
        block: fallthrough.block(ctx, span),
        scope: ctx.scope_depth(),
    };
    super::match_nested::bind_testing_payloads(ctx, pattern, subject_local, span, exit)
}

/// The discriminant of `variant_name` in the enum the match subject, of type
/// `subject_ty`, is: the enum a variant pattern on it names.
fn subject_variant_index(
    ctx: &LoweringContext,
    subject_ty: &Type,
    variant_name: &str,
) -> Option<u128> {
    let enum_name = pattern_enum_identity(&subject_ty.kind)?;
    let Some(crate::type_checker::context::TypeDefinition::Enum(enum_def)) =
        ctx.type_checker.type_definitions().get(enum_name)
    else {
        return None;
    };
    let index = enum_def
        .variants
        .keys()
        .position(|name| name == variant_name)?;
    u128::try_from(index).ok()
}

/// Compute discriminant values and switch targets for a pattern in match arms.
fn compute_pattern_discriminants(
    ctx: &LoweringContext,
    pattern: &Pattern,
    subject_ty: &Type,
    branch_bb: crate::mir::BasicBlock,
    seen_discrs: &mut std::collections::HashSet<u128>,
    switch_targets: &mut Vec<(Discriminant, crate::mir::BasicBlock)>,
    otherwise_bb: &mut Option<crate::mir::BasicBlock>,
) -> Vec<u128> {
    let mut arm_discrs: Vec<u128> = Vec::new();

    if matches!(subject_ty.kind, TypeKind::Option(_)) {
        match pattern {
            Pattern::Literal(crate::ast::literal::Literal::None) => {
                arm_discrs.push(0);
                if seen_discrs.insert(0) {
                    switch_targets.push((Discriminant::from(0u128), branch_bb));
                }
                return arm_discrs;
            }
            Pattern::Member(..)
                if crate::mir::lowering::helpers::is_option_none_pattern(
                    ctx.type_checker,
                    subject_ty,
                    pattern,
                ) =>
            {
                arm_discrs.push(0);
                if seen_discrs.insert(0) {
                    switch_targets.push((Discriminant::from(0u128), branch_bb));
                }
                return arm_discrs;
            }
            Pattern::EnumVariant(parent, _) => {
                let is_some = crate::mir::lowering::helpers::is_option_some_pattern(
                    ctx.type_checker,
                    subject_ty,
                    parent,
                );
                if is_some {
                    if otherwise_bb.is_none() {
                        *otherwise_bb = Some(branch_bb);
                    }
                    return arm_discrs;
                }
            }
            _ => {}
        }
    }

    match pattern {
        Pattern::Literal(lit) => {
            if let Some(val) = literal_to_u128(lit) {
                arm_discrs.push(val);
                if seen_discrs.insert(val) {
                    switch_targets.push((Discriminant::from(val), branch_bb));
                }
            }
        }
        // An earlier arm that already claims `otherwise` (a `Some` arm, a
        // tuple, a binding) keeps every value it matches; a value it refuses
        // falls through to the next arm, so this one must not take them all.
        Pattern::Default => {
            if otherwise_bb.is_none() {
                *otherwise_bb = Some(branch_bb);
            }
        }
        Pattern::Identifier(_) | Pattern::PlaceBinding(_) => {
            if otherwise_bb.is_none() {
                *otherwise_bb = Some(branch_bb);
            }
        }
        Pattern::Member(type_pattern, variant_name) => {
            if let Pattern::Identifier(_) = type_pattern.as_ref() {
                if let Some(idx) = subject_variant_index(ctx, subject_ty, variant_name) {
                    arm_discrs.push(idx);
                    if seen_discrs.insert(idx) {
                        switch_targets.push((Discriminant::from(idx), branch_bb));
                    }
                }
            }
        }
        Pattern::EnumVariant(parent_pattern, _bindings) => {
            if let Pattern::Member(type_pattern, variant_name) = parent_pattern.as_ref() {
                if let Pattern::Identifier(_) = type_pattern.as_ref() {
                    if let Some(idx) = subject_variant_index(ctx, subject_ty, variant_name) {
                        arm_discrs.push(idx);
                        if seen_discrs.insert(idx) {
                            switch_targets.push((Discriminant::from(idx), branch_bb));
                        }
                    }
                }
            }
        }
        Pattern::Tuple(_) => {
            if otherwise_bb.is_none() {
                *otherwise_bb = Some(branch_bb);
            }
        }
        Pattern::Regex(_) => {}
    }

    arm_discrs
}

/// Emit all predicate test blocks that form a chain for pattern alternatives.
/// Each predicate arm's patterns are tested in order; if a pattern matches,
/// the branch is entered. If it fails, the next pattern (if any) is tested,
/// and only the last pattern's failure leaves the arm entirely.
#[allow(clippy::too_many_arguments)]
fn emit_predicate_test_chain(
    ctx: &mut LoweringContext,
    subject_local: crate::mir::Local,
    expr_span: &crate::error::syntax::Span,
    predicate_arm_indices: &[usize],
    predicate_test_blocks: &[crate::mir::BasicBlock],
    branch_blocks: &[(
        crate::mir::BasicBlock,
        &crate::ast::pattern::MatchBranch,
        Vec<u128>,
    )],
    otherwise_bb: Option<crate::mir::BasicBlock>,
) -> Result<(), crate::error::lowering::LoweringError> {
    for (test_idx, arm_idx) in predicate_arm_indices.iter().enumerate() {
        let test_bb = predicate_test_blocks[test_idx];
        let (branch_bb, branch, _) = &branch_blocks[*arm_idx];

        ctx.set_current_block(test_bb);

        let next_target = if test_idx + 1 < predicate_test_blocks.len() {
            predicate_test_blocks[test_idx + 1]
        } else {
            no_arm_target(ctx, otherwise_bb, *expr_span)
        };

        // Collect all predicate patterns in this arm to chain them together.
        let predicate_patterns: Vec<_> = branch
            .patterns
            .iter()
            .filter(|p| classify_pattern(p) == PatternKind::Predicate)
            .collect();

        for (pattern_idx, pattern) in predicate_patterns.iter().enumerate() {
            let pattern_fail_target = if pattern_idx + 1 < predicate_patterns.len() {
                ctx.new_basic_block()
            } else {
                next_target
            };

            if matches!(pattern, Pattern::Regex(_)) {
                emit_regex_predicate_test(
                    ctx,
                    pattern,
                    subject_local,
                    expr_span,
                    *branch_bb,
                    pattern_fail_target,
                )?;
            } else {
                let bool_ty = Type::new(TypeKind::Boolean, *expr_span);
                let test_result = ctx.push_temp(bool_ty, *expr_span);
                emit_simple_predicate_test(ctx, pattern, subject_local, expr_span, test_result)?;
                ctx.emit_temp_drop(test_result, 0, *expr_span);

                ctx.set_terminator(Terminator::new(
                    TerminatorKind::SwitchInt {
                        discr: Operand::Copy(Place::new(test_result)),
                        targets: vec![(Discriminant::bool_true(), *branch_bb)],
                        otherwise: pattern_fail_target,
                    },
                    *expr_span,
                ));
            }

            if pattern_idx + 1 < predicate_patterns.len() {
                ctx.set_current_block(pattern_fail_target);
            }
        }
    }

    Ok(())
}

/// Contains the layout and targets computed when setting up match dispatch.
struct MatchDispatchTable<'a> {
    switch_targets: Vec<(Discriminant, crate::mir::block::BasicBlock)>,
    otherwise_bb: Option<crate::mir::BasicBlock>,
    branch_blocks: Vec<(
        crate::mir::block::BasicBlock,
        &'a crate::ast::pattern::MatchBranch,
        Vec<u128>,
    )>,
    predicate_arm_indices: Vec<usize>,
    predicate_test_blocks: Vec<crate::mir::BasicBlock>,
    otherwise_target: crate::mir::BasicBlock,
}

/// Analyze branches to build branch blocks, switch targets, and predicate test chains.
fn setup_match_dispatch_table<'a>(
    ctx: &mut LoweringContext,
    branches: &'a [crate::ast::pattern::MatchBranch],
    subject_ty: &Type,
    span: crate::error::syntax::Span,
) -> MatchDispatchTable<'a> {
    let mut switch_targets: Vec<(Discriminant, crate::mir::block::BasicBlock)> = Vec::new();
    let mut seen_discrs: std::collections::HashSet<u128> = std::collections::HashSet::new();
    let mut otherwise_bb = None;
    let mut branch_blocks = Vec::new();

    for branch in branches {
        let branch_bb = ctx.new_basic_block();
        let mut arm_discrs: Vec<u128> = Vec::new();

        for pattern in &branch.patterns {
            let discrs = compute_pattern_discriminants(
                ctx,
                pattern,
                subject_ty,
                branch_bb,
                &mut seen_discrs,
                &mut switch_targets,
                &mut otherwise_bb,
            );
            arm_discrs.extend(discrs);
        }

        branch_blocks.push((branch_bb, branch, arm_discrs));
    }

    route_unnamed_none(
        subject_ty,
        &branch_blocks,
        &seen_discrs,
        &mut switch_targets,
    );

    let mut predicate_arm_indices: Vec<usize> = Vec::new();
    let mut predicate_test_blocks: Vec<crate::mir::BasicBlock> = Vec::new();
    for (idx, (_bb, branch, _discrs)) in branch_blocks.iter().enumerate() {
        if arm_has_only_predicate_patterns(branch) {
            predicate_arm_indices.push(idx);
            predicate_test_blocks.push(ctx.new_basic_block());
        }
    }

    let otherwise_target = match predicate_test_blocks.first() {
        Some(first_test) => *first_test,
        None => no_arm_target(ctx, otherwise_bb, span),
    };

    MatchDispatchTable {
        switch_targets,
        otherwise_bb,
        branch_blocks,
        predicate_arm_indices,
        predicate_test_blocks,
        otherwise_target,
    }
}

/// Where the switch sends a value none of its listed targets and no
/// predicate test takes: the arm claiming every such value, or, when the
/// listed targets are every value there is, nowhere.
fn no_arm_target(
    ctx: &mut LoweringContext,
    otherwise_bb: Option<crate::mir::BasicBlock>,
    span: crate::error::syntax::Span,
) -> crate::mir::BasicBlock {
    otherwise_bb
        .map_or(Fallthrough::Unmatched, Fallthrough::Arm)
        .block(ctx, span)
}

/// Send `None` to the first catch-all arm when no arm names it.
///
/// A `Some` arm takes no discriminant of its own: it claims the switch's
/// `otherwise`, which every non-`None` value reaches. Unless `None` has a
/// target too, it reaches that same `otherwise` and the `Some` arm binds a
/// payload `None` does not have.
fn route_unnamed_none(
    subject_ty: &Type,
    branch_blocks: &[(
        crate::mir::BasicBlock,
        &crate::ast::pattern::MatchBranch,
        Vec<u128>,
    )],
    seen_discrs: &std::collections::HashSet<u128>,
    switch_targets: &mut Vec<(Discriminant, crate::mir::BasicBlock)>,
) {
    if !matches!(subject_ty.kind, TypeKind::Option(_)) || seen_discrs.contains(&0) {
        return;
    }
    let catch_all = branch_blocks.iter().find(|(_, branch, _)| {
        branch.patterns.iter().any(|pattern| {
            matches!(
                pattern,
                Pattern::Default | Pattern::Identifier(_) | Pattern::PlaceBinding(_)
            )
        })
    });
    if let Some((catch_all_bb, _, _)) = catch_all {
        switch_targets.push((Discriminant::from(0u128), *catch_all_bb));
    }
}

/// Compute or extract the switch discriminant operand for enums or scalar values.
fn extract_switch_discriminant(
    ctx: &mut LoweringContext,
    subject_ty: &Type,
    subject: Place,
    subject_span: crate::error::syntax::Span,
) -> Operand {
    if let TypeKind::Custom(type_name, _) = &subject_ty.kind {
        if ctx
            .type_checker
            .type_table
            .global_type_definitions
            .get(type_name)
            .is_some_and(|td| matches!(td, crate::type_checker::context::TypeDefinition::Enum(_)))
        {
            let discr_ty = Type::new(TypeKind::Int, subject_span);
            let discr_local = ctx.push_temp(discr_ty, subject_span);

            let mut discr_place = subject;
            discr_place.projection.push(PlaceElem::Field(0));

            ctx.push_statement(crate::mir::Statement {
                kind: MirStatementKind::Assign(
                    Place::new(discr_local),
                    Rvalue::Use(Operand::Copy(discr_place)),
                ),
                span: subject_span,
            });

            Operand::Copy(Place::new(discr_local))
        } else {
            Operand::Copy(subject)
        }
    } else {
        Operand::Copy(subject)
    }
}

/// Lower each match branch body, binding patterns, evaluating guards, and jumping to join block.
#[allow(clippy::too_many_arguments)]
fn lower_match_branch_bodies(
    ctx: &mut LoweringContext,
    branch_blocks: &[(
        crate::mir::BasicBlock,
        &crate::ast::pattern::MatchBranch,
        Vec<u128>,
    )],
    subject: &ArmSubject,
    subject_span: crate::error::syntax::Span,
    result_local: crate::mir::Local,
    result_ty: &Type,
    join_bb: crate::mir::BasicBlock,
    expr_span: crate::error::syntax::Span,
) -> Result<(), LoweringError> {
    for (arm_idx, (branch_bb, branch, this_discrs)) in branch_blocks.iter().enumerate() {
        ctx.set_current_block(*branch_bb);
        ctx.push_scope();

        let fallthrough = arm_fallthrough_target(arm_idx, branch_blocks, this_discrs);
        match subject {
            ArmSubject::Held(local) => {
                bind_arm_patterns(ctx, branch, *local, subject_span, fallthrough)?
            }
            ArmSubject::Place(path) => {
                super::match_places::bind_place_arm(ctx, branch, path, subject_span, fallthrough)?
            }
        }

        if let Some(guard) = &branch.guard {
            emit_guard_and_branch(ctx, guard, arm_idx, branch_blocks, this_discrs)?;
        }

        lower_to_local(ctx, &branch.body, result_local, result_ty)?;

        let arm_terminated = ctx.body.basic_blocks[ctx.current_block.0]
            .terminator
            .is_some();
        ctx.pop_scope(expr_span);
        if !arm_terminated {
            ctx.set_terminator(Terminator::new(
                TerminatorKind::Goto { target: join_bb },
                expr_span,
            ));
        }
    }
    Ok(())
}

pub(crate) fn lower_match_expr(
    ctx: &mut LoweringContext,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let ExpressionKind::Match(subject, branches) = &expr.node else {
        unreachable!()
    };
    let around = ctx.scope_depth();
    let (arm_subject, ref subject_ty) = lower_arm_subject(ctx, subject, branches)?;

    let result_ty = resolve_type(ctx.type_checker, expr);
    let result_local = if let Some(ref dest_place) = dest {
        dest_place.local
    } else {
        let ty = ctx.instantiated_type(&result_ty);
        crate::mir::lowering::fresh_value_slots::branch_value_holder(ctx, ty, expr)
    };

    let opens_value_scope = ctx.open_value_scope(result_local, around);

    let join_bb = ctx.new_basic_block();

    let MatchDispatchTable {
        switch_targets,
        otherwise_bb,
        branch_blocks,
        predicate_arm_indices,
        predicate_test_blocks,
        otherwise_target,
    } = setup_match_dispatch_table(ctx, branches, subject_ty, expr.span);

    let switch_discr = arm_subject.discriminant(ctx, subject_ty, subject.span);

    ctx.set_terminator(Terminator::new(
        TerminatorKind::SwitchInt {
            discr: switch_discr,
            targets: switch_targets,
            otherwise: otherwise_target,
        },
        expr.span,
    ));

    if let Some(subject_local) = arm_subject.predicate_subject(&predicate_arm_indices, expr.span)? {
        emit_predicate_test_chain(
            ctx,
            subject_local,
            &expr.span,
            &predicate_arm_indices,
            &predicate_test_blocks,
            &branch_blocks,
            otherwise_bb,
        )?;
    }

    lower_match_branch_bodies(
        ctx,
        &branch_blocks,
        &arm_subject,
        subject.span,
        result_local,
        &result_ty,
        join_bb,
        expr.span,
    )?;

    if opens_value_scope {
        ctx.close_value_scope(result_local);
    }
    ctx.set_current_block(join_bb);
    ctx.pop_scope(subject.span);
    Ok(Operand::Copy(Place::new(result_local)))
}

/// What the arms of a match read its subject through.
enum ArmSubject {
    /// The temp holding the subject, or the binding the subject names.
    Held(crate::mir::Local),
    /// The place the subject names, whose payload an arm binds as a place
    /// (`Some(var cur)`); see [`super::match_places`].
    Place(super::unshare::ElementPath),
}

impl ArmSubject {
    /// The value the match's switch reads: the subject's discriminant, read
    /// where the subject stands when it is matched as a place.
    fn discriminant(
        &self,
        ctx: &mut LoweringContext,
        ty: &Type,
        span: crate::error::syntax::Span,
    ) -> Operand {
        let subject = match self {
            ArmSubject::Held(local) => Place::new(*local),
            ArmSubject::Place(path) => path.read_place(ctx, span),
        };
        extract_switch_discriminant(ctx, ty, subject, span)
    }

    /// The temp the arms at `predicate_arms` test their predicates on, if
    /// any arm has one. An optional matched as a place is tested by its
    /// variant alone, since a string, float or regex pattern never matches
    /// an optional, so a predicate arm over one is an internal error.
    fn predicate_subject(
        &self,
        predicate_arms: &[usize],
        span: crate::error::syntax::Span,
    ) -> Result<Option<crate::mir::Local>, LoweringError> {
        match self {
            ArmSubject::Held(local) => Ok(Some(*local)),
            ArmSubject::Place(_) if predicate_arms.is_empty() => Ok(None),
            ArmSubject::Place(_) => Err(LoweringError::internal(
                crate::diagnostics::DiagnosticCode::MirValidationFailed,
                "a match binding its subject's payload as a place has an arm tested by a predicate",
                span,
            )),
        }
    }
}

/// Lowers `subject`, the value a match with `branches` dispatches on, in a
/// scope of the match's own opened here: held in a temp the scope releases,
/// or, when an arm binds a slot of it as a place, as the path to the subject.
/// Answers what the arms read it through and its type.
fn lower_arm_subject(
    ctx: &mut LoweringContext,
    subject: &Expression,
    branches: &[crate::ast::pattern::MatchBranch],
) -> Result<(ArmSubject, Type), LoweringError> {
    if super::match_places::binds_payload_place(branches) {
        let path = super::unshare::lower_matched_path(ctx, subject)?;
        ctx.push_scope();
        let ty = path.ty().clone();
        return Ok((ArmSubject::Place(path), ty));
    }
    let subject_info = lower_match_subject(ctx, subject)?;
    ctx.push_scope();
    let releases_source = register_subject_temps(ctx, &subject_info);
    record_scrutinee_holders(ctx, subject, &subject_info, releases_source);
    Ok((ArmSubject::Held(subject_info.local), subject_info.ty))
}

/// The temp a match dispatches on, plus what is needed to release it again.
struct MatchSubject {
    /// Temp holding the subject value, readable once per arm.
    local: crate::mir::Local,
    /// The subject's resolved type.
    ty: Type,
    /// Local backing the operand that was assigned into `local`, if the subject
    /// lowered to a place rather than a constant.
    source_local: Option<crate::mir::Local>,
    /// Local count before the subject was lowered, separating locals the
    /// subject allocated here from ones that already existed.
    watermark: usize,
    /// Whether `local` is the body's own binding the subject names, which a
    /// keeper taking a payload ends and its scope releases otherwise.
    names_binding: bool,
}

/// Lower a match subject into a temp so every arm can read it.
fn lower_match_subject(
    ctx: &mut LoweringContext,
    subject: &Expression,
) -> Result<MatchSubject, LoweringError> {
    let watermark = ctx.body.local_decls.len();
    // `release_subject_temps` releases the temp *and* the local that backed it,
    // which balances because reading the subject retains it.
    let subject_op = lower_expression(ctx, subject, None)?;
    let source_local = match &subject_op {
        Operand::Copy(place) | Operand::Move(place) => Some(place.local),
        Operand::Constant(_) | Operand::Function(_) => None,
    };
    let ty = resolve_type(ctx.type_checker, subject);
    // A temporary the subject itself made and nothing else reads — a call's
    // result — is the subject: copying it would give a resource it holds a
    // second holder for the whole match.
    let made_here = match &subject_op {
        Operand::Copy(place) | Operand::Move(place) => (place.projection.is_empty()
            && ctx.is_released_by_expression(place.local, watermark))
        .then_some(place.local),
        Operand::Constant(_) | Operand::Function(_) => None,
    };
    // A binding of the body's own whose payload a keeper takes is the
    // subject too: the keeper is handed the payload's one reference and the
    // binding ends there, so a copy would be a second holder. A keeper
    // called on only some paths of an arm leaves the binding to its drop
    // flag on the others (`kept_parameters::hand_over_matched_payloads`).
    let ended_binding = match &subject_op {
        Operand::Copy(place) | Operand::Move(place) => (place.projection.is_empty()
            && matches!(subject.node, ExpressionKind::Identifier(..))
            && crate::mir::lowering::variable::is_own_binding(ctx, place.local)
            && ctx.type_checker.is_ended_scrutinee(subject))
        .then_some(place.local),
        Operand::Constant(_) | Operand::Function(_) => None,
    };
    let local = match made_here.or(ended_binding) {
        Some(local) => local,
        None => {
            let local = ctx.push_temp(ctx.instantiated_type(&ty), subject.span);
            ctx.push_statement(crate::mir::Statement {
                kind: MirStatementKind::Assign(Place::new(local), Rvalue::Use(subject_op)),
                span: subject.span,
            });
            local
        }
    };
    Ok(MatchSubject {
        local,
        ty,
        source_local,
        watermark,
        names_binding: ended_binding.is_some() && made_here.is_none(),
    })
}

/// Hand the match's scope what it has to release once every arm is done with
/// it: the subject temp, which was reference-counted when the subject operand
/// was assigned into it, and then the operand's own local if the subject
/// expression allocated it here. Without the second one, matching directly on
/// an expression that allocates — `match make_result()` — never releases what
/// it returned, so an enum's payload outlives the match. A source local from
/// before the subject was lowered is a binding with a scope of its own and is
/// left to it, and so is a temp the subject expression already gave to a scope
/// or only borrows: a field read off a call result (`match make().item`)
/// registers the returned object itself, so taking it here as well would
/// release it twice.
///
/// The scope releases these in reverse, so the subject temp goes first. A
/// subject that is a binding of the body's own is left to its scope.
/// Whether it took the operand's own local.
fn register_subject_temps(ctx: &mut LoweringContext, subject: &MatchSubject) -> bool {
    if subject.names_binding {
        return false;
    }
    let releases_source = subject.source_local.is_some_and(|source_local| {
        source_local != subject.local
            && ctx.is_released_by_expression(source_local, subject.watermark)
    });
    if let (true, Some(source_local)) = (releases_source, subject.source_local) {
        ctx.register_scope_temp(source_local);
    }
    ctx.register_scope_temp(subject.local);
    releases_source
}

/// Records the locals the match holds its scrutinee `subject` in, which a
/// keeper taking a payload of a scrutinee the scope owns ends: the subject
/// temp, the temporary the subject was lowered into when the match releases
/// it, and the binding a whole-binding subject names when it is the body's
/// own rather than its caller's.
fn record_scrutinee_holders(
    ctx: &mut LoweringContext,
    subject: &Expression,
    subject_info: &MatchSubject,
    releases_source: bool,
) {
    let source = subject_info
        .source_local
        .filter(|&source| source != subject_info.local);
    let is_own_binding = |source| {
        matches!(
            subject.node,
            ExpressionKind::Identifier(..) | ExpressionKind::Super
        ) && crate::mir::lowering::variable::is_own_binding(ctx, source)
    };
    let held_source = source.filter(|&source| releases_source || is_own_binding(source));
    let holders = std::iter::once(subject_info.local)
        .chain(held_source)
        .collect();
    ctx.matched_scrutinees.insert(subject.id, holders);
}
