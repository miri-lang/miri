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
use crate::type_checker::expressions::constant_guards::AlternativeTest;

/// Whether `pattern` is tested by a comparison the switch cannot make: a
/// string or float literal compared by value, or a regex.
fn is_predicate_pattern(pattern: &Pattern) -> bool {
    matches!(
        pattern,
        Pattern::Literal(
            crate::ast::literal::Literal::String(_) | crate::ast::literal::Literal::Float(_)
        ) | Pattern::Regex(_)
    )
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
            let subject_op = Operand::Copy(Place::new(subject_local));
            // The arm compares at the subject's width, which the checker
            // settled, so the constant has the subject's type: device code
            // has no wider float to compare at.
            let subject_kind = ctx.body.local_decls[subject_local.0].ty.kind.clone();
            let float_const = Operand::Constant(Box::new(crate::mir::Constant {
                span: *pattern_span,
                ty: Type::new(subject_kind, *pattern_span),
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

/// Lower an arm's guard, and leave the arm for `fallthrough` when it does not
/// hold.
fn emit_guard_and_branch(
    ctx: &mut LoweringContext,
    guard: &Expression,
    fallthrough: Fallthrough,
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
        block: fallthrough.block(ctx, guard.span),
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
    /// The block of the later arm that takes the value, or of the switch
    /// that picks it among the later arms.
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

    /// The way to `target`, the block a route leads to, or none.
    fn to(target: Option<crate::mir::BasicBlock>) -> Fallthrough {
        target.map_or(Fallthrough::Unmatched, Fallthrough::Arm)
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

/// Whether an arm with `patterns`, each passing its test among `tests`, can
/// turn a value down after the switch sent it there: a pattern nested in a
/// payload is a further test, a pattern's own test is one, and so is telling
/// apart alternatives that test a nested pattern or bind a name.
fn patterns_can_refuse(patterns: &[Pattern], tests: &[Option<AlternativeTest>]) -> bool {
    tests.iter().any(Option::is_some)
        || match patterns {
            [pattern] => super::match_nested::has_refutable_payload(pattern),
            alternatives => super::match_nested::alternatives_need_tests(alternatives),
        }
}

/// Bind an arm's patterns, each passing its test among `tests`. A pattern
/// nested in a payload is a further test, which leaves for the arm's
/// fallthrough when it does not match. An arm of several alternatives that
/// tests a nested pattern, binds a name or has a test of its own finds out
/// which alternative matched before binding anything.
pub(super) fn bind_arm_patterns(
    ctx: &mut LoweringContext,
    (branch, tests): (
        &crate::ast::pattern::MatchBranch,
        &[Option<AlternativeTest>],
    ),
    subject_local: crate::mir::Local,
    span: crate::error::syntax::Span,
    fallthrough: Fallthrough,
) -> Result<(), LoweringError> {
    if !patterns_can_refuse(&branch.patterns, tests) {
        // Alternatives that bind nothing and test nothing nested bind nothing.
        let [pattern] = branch.patterns.as_slice() else {
            return Ok(());
        };
        return bind_pattern(ctx, pattern, subject_local, &span);
    }
    let fallthrough = fallthrough.block(ctx, span);
    match branch.patterns.as_slice() {
        [pattern] if tests.iter().all(Option::is_none) => {
            let exit = super::match_nested::ArmExit {
                block: fallthrough,
                scope: ctx.scope_depth(),
            };
            super::match_nested::bind_testing_payloads(ctx, pattern, subject_local, span, exit)
        }
        alternatives => super::match_nested::bind_matching_alternative(
            ctx,
            (alternatives, tests),
            subject_local,
            span,
            fallthrough,
        ),
    }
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

/// What a pattern written at the top of an arm decides by the value the
/// match switches on (an integer, a `bool`, a variant's discriminant, or
/// whether an optional is `None`), before a pattern nested in it or the arm's
/// guard is tested.
#[derive(Clone, Debug, PartialEq, Eq)]
enum ArmHead {
    /// Takes exactly these switch values: a literal's, a variant's, `None`'s.
    Values(Vec<u128>),
    /// Takes every switch value but these: a binding, `_` or a tuple takes
    /// every one, a `Some` arm every one but `None`'s.
    AllBut(Vec<u128>),
    /// Tested by a comparison the switch cannot make (a string, a float, a
    /// regex), so only testing the value tells whether the arm takes it.
    Predicate,
}

impl ArmHead {
    /// The head of an arm whose alternatives have the heads `heads`. An
    /// alternative taking every value but some leaves out only those no other
    /// alternative names; otherwise a predicate leaves the arm to its test.
    fn of_alternatives(heads: impl IntoIterator<Item = ArmHead>) -> ArmHead {
        let mut values = Vec::new();
        let mut excluded: Option<Vec<u128>> = None;
        let mut has_predicate = false;
        for head in heads {
            match head {
                ArmHead::Values(named) => values.extend(named),
                ArmHead::AllBut(left_out) => {
                    excluded = Some(match excluded {
                        None => left_out,
                        Some(before) => before
                            .into_iter()
                            .filter(|value| left_out.contains(value))
                            .collect(),
                    });
                }
                ArmHead::Predicate => has_predicate = true,
            }
        }
        match excluded {
            Some(left_out) => ArmHead::AllBut(
                left_out
                    .into_iter()
                    .filter(|value| !values.contains(value))
                    .collect(),
            ),
            None if has_predicate => ArmHead::Predicate,
            None => ArmHead::Values(values),
        }
    }

    /// Whether the head takes a value of `class`; `None` when only testing
    /// the value can tell.
    fn takes(&self, class: SwitchClass) -> Option<bool> {
        match (self, class) {
            (ArmHead::Predicate, _) => None,
            (ArmHead::Values(named), SwitchClass::Value(value)) => Some(named.contains(&value)),
            (ArmHead::Values(_), SwitchClass::Unnamed) => Some(false),
            (ArmHead::AllBut(left_out), SwitchClass::Value(value)) => {
                Some(!left_out.contains(&value))
            }
            (ArmHead::AllBut(_), SwitchClass::Unnamed) => Some(true),
        }
    }

    /// The switch values the head names, taken or left out.
    fn named_values(&self) -> &[u128] {
        match self {
            ArmHead::Values(named) | ArmHead::AllBut(named) => named,
            ArmHead::Predicate => &[],
        }
    }
}

/// A set of values a match's switch tells apart: one value an arm names, or
/// every value no arm names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SwitchClass {
    Value(u128),
    Unnamed,
}

/// The head of `pattern`, written at the top of an arm of a match on a value
/// of type `subject_ty`. A literal or a variant the switch cannot place takes
/// no value.
fn pattern_head(ctx: &LoweringContext, pattern: &Pattern, subject_ty: &Type) -> ArmHead {
    if let Some(head) = optional_pattern_head(ctx, pattern, subject_ty) {
        return head;
    }
    match pattern {
        Pattern::Literal(
            crate::ast::literal::Literal::String(_) | crate::ast::literal::Literal::Float(_),
        )
        | Pattern::Regex(_) => ArmHead::Predicate,
        Pattern::Literal(lit) => ArmHead::Values(literal_to_u128(lit).into_iter().collect()),
        Pattern::Default
        | Pattern::Identifier(_)
        | Pattern::PlaceBinding(_)
        | Pattern::Tuple(_) => ArmHead::AllBut(Vec::new()),
        Pattern::Member(type_pattern, variant_name) => {
            variant_head(ctx, type_pattern, variant_name, subject_ty)
        }
        Pattern::EnumVariant(parent, _) => {
            let Pattern::Member(type_pattern, variant_name) = parent.as_ref() else {
                return ArmHead::Values(Vec::new());
            };
            variant_head(ctx, type_pattern, variant_name, subject_ty)
        }
    }
}

/// The head of a variant pattern naming `variant_name` through
/// `type_pattern`: the variant's discriminant in the subject's enum.
fn variant_head(
    ctx: &LoweringContext,
    type_pattern: &Pattern,
    variant_name: &str,
    subject_ty: &Type,
) -> ArmHead {
    let index = matches!(type_pattern, Pattern::Identifier(_))
        .then(|| subject_variant_index(ctx, subject_ty, variant_name))
        .flatten();
    ArmHead::Values(index.into_iter().collect())
}

/// The head of `pattern` over an optional, when it names `None` or `Some`:
/// `None` is the switch value 0, and a `Some` arm takes every other one.
fn optional_pattern_head(
    ctx: &LoweringContext,
    pattern: &Pattern,
    subject_ty: &Type,
) -> Option<ArmHead> {
    use crate::mir::lowering::helpers::{is_option_none_pattern, is_option_some_pattern};
    if !matches!(subject_ty.kind, TypeKind::Option(_)) {
        return None;
    }
    let names_none = match pattern {
        Pattern::Literal(crate::ast::literal::Literal::None) => true,
        Pattern::Member(..) => is_option_none_pattern(ctx.type_checker, subject_ty, pattern),
        Pattern::EnumVariant(parent, _) => {
            return is_option_some_pattern(ctx.type_checker, subject_ty, parent)
                .then(|| ArmHead::AllBut(vec![0]));
        }
        Pattern::Literal(_)
        | Pattern::Identifier(_)
        | Pattern::PlaceBinding(_)
        | Pattern::Tuple(_)
        | Pattern::Regex(_)
        | Pattern::Default => false,
    };
    names_none.then(|| ArmHead::Values(vec![0]))
}

/// An arm as the match's dispatch sees it.
struct PlannedArm<'a> {
    /// The block binding the arm's patterns, then running its guard and body.
    block: crate::mir::BasicBlock,
    branch: &'a crate::ast::pattern::MatchBranch,
    /// The test each of the branch's patterns must pass besides its shape;
    /// empty when none has one.
    tests: &'a [Option<AlternativeTest>],
    head: ArmHead,
    /// Where a value the arm may take enters it: the block testing the arm's
    /// predicates for a predicate arm, else `block`.
    entry: crate::mir::BasicBlock,
}

/// How a match sends its subject to the first arm that takes it, in the
/// order the arms are written: a value goes to an arm only when every arm
/// before it refuses it, by its pattern or by its guard. The switch on the
/// subject sends each value straight to the first arm whose pattern can take
/// it; an arm that turns the value down after it was sent there (a guard that
/// fails, a nested pattern that does not match) passes it on to the first
/// later arm that can take it, through a further switch when that depends on
/// the value.
struct DispatchPlan<'a> {
    arms: Vec<PlannedArm<'a>>,
    /// Every value an arm names, in the order the arms first name them, then
    /// the values none names.
    classes: Vec<SwitchClass>,
}

impl<'a> DispatchPlan<'a> {
    /// The plan for the `match` `match_id` with `branches` on a value of
    /// type `subject_ty`, a new block made for each arm and then one for each
    /// predicate arm's test.
    fn new<'tc: 'a>(
        ctx: &mut LoweringContext<'tc>,
        (match_id, branches): (usize, &'a [crate::ast::pattern::MatchBranch]),
        subject_ty: &Type,
    ) -> Self {
        let checker: &'a crate::type_checker::TypeChecker = ctx.type_checker;
        let mut arms: Vec<PlannedArm<'a>> = (branches.iter().enumerate())
            .map(|(index, branch)| {
                let heads = branch
                    .patterns
                    .iter()
                    .map(|p| pattern_head(ctx, p, subject_ty));
                let head = ArmHead::of_alternatives(heads);
                let block = ctx.new_basic_block();
                PlannedArm {
                    block,
                    branch,
                    tests: (checker.compared_constants).alternative_tests(match_id, index),
                    head,
                    entry: block,
                }
            })
            .collect();
        for arm in arms.iter_mut().filter(|arm| arm.head == ArmHead::Predicate) {
            arm.entry = ctx.new_basic_block();
        }
        let mut seen = std::collections::HashSet::new();
        let classes = (arms.iter().flat_map(|arm| arm.head.named_values()))
            .filter(|value| seen.insert(**value))
            .map(|value| SwitchClass::Value(*value))
            .chain(std::iter::once(SwitchClass::Unnamed))
            .collect();
        DispatchPlan { arms, classes }
    }

    /// Whether an arm is tested by a predicate.
    fn has_predicate_arms(&self) -> bool {
        self.arms.iter().any(|arm| arm.head == ArmHead::Predicate)
    }

    /// Where each of `classes`, refused by every arm before `from`, goes: the
    /// entry of the first arm from there that takes it or must test it, or
    /// none when no arm can take it.
    fn routes(
        &self,
        from: usize,
        classes: &[SwitchClass],
    ) -> Vec<(SwitchClass, Option<crate::mir::BasicBlock>)> {
        let first_taker = |class: SwitchClass| {
            (self.arms.iter().skip(from))
                .find(|arm| arm.head.takes(class) != Some(false))
                .map(|arm| arm.entry)
        };
        classes
            .iter()
            .map(|&class| (class, first_taker(class)))
            .collect()
    }

    /// Where a value of one of `classes` goes once every arm before `from`
    /// refused it: straight to the arm taking it when every class goes to the
    /// same one, else through a new block switching on `discr`, the subject's
    /// switch value.
    fn dispatch(
        &self,
        ctx: &mut LoweringContext,
        from: usize,
        classes: &[SwitchClass],
        discr: &Operand,
        span: crate::error::syntax::Span,
    ) -> Fallthrough {
        let routes = self.routes(from, classes);
        let Some(&(_, first)) = routes.first() else {
            return Fallthrough::Unmatched;
        };
        if routes.iter().all(|&(_, target)| target == first) {
            return Fallthrough::to(first);
        }
        let current = ctx.current_block;
        let block = ctx.new_basic_block();
        ctx.set_current_block(block);
        let switch = route_switch(ctx, discr.clone(), &routes, span);
        ctx.set_terminator(Terminator::new(switch, span));
        ctx.set_current_block(current);
        Fallthrough::Arm(block)
    }

    /// Where arm `index` passes on a value it turns down after the switch
    /// sent it there: to the later arm taking it, out of the values the arm's
    /// pattern can take.
    fn fallthrough(
        &self,
        ctx: &mut LoweringContext,
        index: usize,
        discr: &Operand,
        span: crate::error::syntax::Span,
    ) -> Fallthrough {
        let Some(arm) = self.arms.get(index) else {
            return Fallthrough::Unmatched;
        };
        let entered: Vec<SwitchClass> = (self.classes.iter().copied())
            .filter(|&class| arm.head.takes(class) != Some(false))
            .collect();
        self.dispatch(ctx, index + 1, &entered, discr, span)
    }
}

/// The switch on `discr` sending each class in `routes` where its route
/// leads, a value no arm takes to an unreachable block. The route of the
/// values no arm names, or the last route when those are not among them, is
/// the switch's `otherwise`, and no value going there is listed. When every
/// value goes there nothing is tested: a tuple, whose elements its arms test
/// one by one, has no switch value to read.
fn route_switch(
    ctx: &mut LoweringContext,
    discr: Operand,
    routes: &[(SwitchClass, Option<crate::mir::BasicBlock>)],
    span: crate::error::syntax::Span,
) -> TerminatorKind {
    let default = (routes.iter())
        .find(|(class, _)| *class == SwitchClass::Unnamed)
        .or_else(|| routes.last())
        .and_then(|&(_, target)| target);
    let targets: Vec<_> = (routes.iter())
        .filter(|&&(_, target)| target != default)
        .filter_map(|&(class, target)| match class {
            SwitchClass::Value(value) => Some((value, target)),
            SwitchClass::Unnamed => None,
        })
        .map(|(value, target)| {
            let block = Fallthrough::to(target).block(ctx, span);
            (Discriminant::from(value), block)
        })
        .collect();
    let otherwise = Fallthrough::to(default).block(ctx, span);
    if targets.is_empty() {
        return TerminatorKind::Goto { target: otherwise };
    }
    TerminatorKind::SwitchInt {
        discr,
        targets,
        otherwise,
    }
}

/// Emit the test of every predicate arm in `plan`: a value its patterns take
/// enters the arm, and one they refuse goes on to the later arm taking it.
fn emit_predicate_tests(
    ctx: &mut LoweringContext,
    plan: &DispatchPlan,
    subject_local: crate::mir::Local,
    discr: &Operand,
    span: crate::error::syntax::Span,
) -> Result<(), LoweringError> {
    for (index, arm) in plan.arms.iter().enumerate() {
        if arm.head != ArmHead::Predicate {
            continue;
        }
        let refused = plan
            .dispatch(ctx, index + 1, &plan.classes, discr, span)
            .block(ctx, span);
        ctx.set_current_block(arm.entry);
        emit_arm_predicate_tests(ctx, arm, subject_local, span, refused)?;
    }
    Ok(())
}

/// Emit the chain testing the predicate patterns of `arm` in order: the
/// first that matches enters the arm, and when none does the value goes to
/// `refused`.
fn emit_arm_predicate_tests(
    ctx: &mut LoweringContext,
    arm: &PlannedArm,
    subject_local: crate::mir::Local,
    span: crate::error::syntax::Span,
    refused: crate::mir::BasicBlock,
) -> Result<(), LoweringError> {
    let predicate_patterns: Vec<&Pattern> = (arm.branch.patterns.iter())
        .filter(|p| is_predicate_pattern(p))
        .collect();
    for (pattern_idx, pattern) in predicate_patterns.iter().enumerate() {
        let is_last = pattern_idx + 1 == predicate_patterns.len();
        let pattern_fail_target = if is_last {
            refused
        } else {
            ctx.new_basic_block()
        };
        if matches!(pattern, Pattern::Regex(_)) {
            emit_regex_predicate_test(
                ctx,
                pattern,
                subject_local,
                &span,
                arm.block,
                pattern_fail_target,
            )?;
        } else {
            let bool_ty = Type::new(TypeKind::Boolean, span);
            let test_result = ctx.push_temp(bool_ty, span);
            emit_simple_predicate_test(ctx, pattern, subject_local, &span, test_result)?;
            ctx.emit_temp_drop(test_result, 0, span);
            ctx.set_terminator(Terminator::new(
                TerminatorKind::SwitchInt {
                    discr: Operand::Copy(Place::new(test_result)),
                    targets: vec![(Discriminant::bool_true(), arm.block)],
                    otherwise: pattern_fail_target,
                },
                span,
            ));
        }
        if !is_last {
            ctx.set_current_block(pattern_fail_target);
        }
    }
    Ok(())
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

/// Lower each match branch body, binding patterns, evaluating guards, and
/// jumping to the join block; arm `i` passes a value it turns down on to
/// `fallthroughs[i]`.
#[allow(clippy::too_many_arguments)]
fn lower_match_branch_bodies(
    ctx: &mut LoweringContext,
    plan: &DispatchPlan,
    fallthroughs: &[Fallthrough],
    subject: &ArmSubject,
    subject_span: crate::error::syntax::Span,
    result_local: crate::mir::Local,
    result_ty: &Type,
    join_bb: crate::mir::BasicBlock,
    expr_span: crate::error::syntax::Span,
) -> Result<(), LoweringError> {
    for (arm, &fallthrough) in plan.arms.iter().zip(fallthroughs) {
        let branch = arm.branch;
        ctx.set_current_block(arm.block);
        ctx.push_scope();

        match subject {
            ArmSubject::Held(local) => {
                bind_arm_patterns(ctx, (branch, arm.tests), *local, subject_span, fallthrough)?
            }
            ArmSubject::Place(path) => super::match_places::bind_place_arm(
                ctx,
                (branch, arm.tests),
                path,
                subject_span,
                fallthrough,
            )?,
        }

        if let Some(guard) = &branch.guard {
            emit_guard_and_branch(ctx, guard, fallthrough)?;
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

    let plan = DispatchPlan::new(ctx, (expr.id, branches), subject_ty);
    let switch_discr = arm_subject.discriminant(ctx, subject_ty, subject.span);
    let routes = plan.routes(0, &plan.classes);
    let switch = route_switch(ctx, switch_discr.clone(), &routes, expr.span);
    ctx.set_terminator(Terminator::new(switch, expr.span));

    if let Some(subject_local) =
        arm_subject.predicate_subject(plan.has_predicate_arms(), expr.span)?
    {
        emit_predicate_tests(ctx, &plan, subject_local, &switch_discr, expr.span)?;
    }

    let fallthroughs: Vec<Fallthrough> = (plan.arms.iter().enumerate())
        .map(|(index, arm)| {
            let can_refuse =
                arm.branch.guard.is_some() || patterns_can_refuse(&arm.branch.patterns, arm.tests);
            if can_refuse {
                plan.fallthrough(ctx, index, &switch_discr, expr.span)
            } else {
                Fallthrough::Unmatched
            }
        })
        .collect();
    lower_match_branch_bodies(
        ctx,
        &plan,
        &fallthroughs,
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

    /// The temp the predicate arms test their predicates on, if any arm is
    /// one (`has_predicate_arms`). An optional matched as a place is tested
    /// by its variant alone, since a string, float or regex pattern never
    /// matches an optional, so a predicate arm over one is an internal error.
    fn predicate_subject(
        &self,
        has_predicate_arms: bool,
        span: crate::error::syntax::Span,
    ) -> Result<Option<crate::mir::Local>, LoweringError> {
        match self {
            ArmSubject::Held(local) => Ok(Some(*local)),
            ArmSubject::Place(_) if !has_predicate_arms => Ok(None),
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
