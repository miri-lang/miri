// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The exchanges of a `gpu frame`, and the frame that is missing one.
//!
//! A frame exchanges two of its buffers where it says so, with a call of the
//! function marked `@exchanges` between its passes. Such a call is host code:
//! it is checked as one, and it is the only call a frame may make.
//!
//! No pair of buffers is found by its names. The web driver used to exchange
//! `x_a` and `x_b` after each frame, so a frame written for it and holding no
//! exchange would now compute every frame from the same values, silently. It
//! is reported, with the `swap` to add: the frame reads what its last run left
//! in one of the two and leaves the new values in the other. The names are
//! read for that report alone.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::extent::source_extent;
use crate::ast::gpu_frame_passes::{FrameStep, FRAME_BLOCK_RULE};
use crate::ast::gpu_writes::{visit_buffer_writes, visit_statement_expressions, OutArgumentQuery};
use crate::ast::operator::AssignmentOp;
use crate::ast::place_path::{binding_name, named_place};
use crate::ast::statement::{BindingResidency, Statement, StatementKind};
use crate::ast::types::TypeKind;
use crate::diagnostics::{DiagnosticCode, RepairRequest};
use crate::error::syntax::Span;
use crate::type_checker::body_writes::argument_value;
use crate::type_checker::context::Context;
use crate::type_checker::held_sources::SourceOverride;
use crate::type_checker::{DeclaredFunction, TypeChecker};

/// What ends each buffer name of a pair the web driver used to exchange.
const RETIRED_SUFFIXES: [&str; 2] = ["_a", "_b"];

/// A frame naming buffers as the web driver used to pair them and exchanging
/// none of them, judged once every function body is checked: a pass may write
/// a buffer through a function it hands it to.
#[derive(Debug)]
pub(crate) struct PendingFramePairs {
    /// Each distinct pass of the frame.
    passes: Vec<Rc<Statement>>,
    /// The passes in the order the frame runs them, as indexes into `passes`.
    order: Vec<usize>,
    /// The buffers named as pairs, `x_a` first.
    pairs: Vec<[String; 2]>,
    span: Span,
    /// Where the exchange goes; `None` for a frame with no block to put it in.
    insertion: Option<SwapInsertion>,
    /// The file the frame is written in; `None` for the program's own.
    source: Option<Rc<SourceOverride>>,
}

/// Where a missing exchange is written.
#[derive(Debug, Clone, Copy)]
struct SwapInsertion {
    /// First byte of the frame's last step, whose indentation the exchange
    /// takes.
    step_start: usize,
    /// One past the last byte of that step.
    step_end: usize,
    swap: SwapName,
}

/// What the name `swap` means where a frame is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SwapName {
    /// The function that exchanges its arguments.
    Exchange,
    /// Nothing, so the exchange has to be imported.
    Undeclared,
    /// Something else of the program's, which an import would not replace.
    Another,
}

/// What one pass does to one buffer.
#[derive(Debug, Clone, Copy, Default)]
struct PassUse {
    reads: bool,
    writes: bool,
}

impl TypeChecker {
    /// Checks `call`, a call between two passes of a `gpu frame`: it must
    /// exchange two device buffers, and is checked as the host code it is.
    pub(super) fn check_frame_exchange(&mut self, call: &Statement, context: &mut Context) {
        let StatementKind::Expression(expression) = &call.node else {
            return;
        };
        let ExpressionKind::Call(callee, args) = &expression.node else {
            return;
        };
        let is_known = self.resolve_frame_callee(callee, context);
        if !is_known {
            return;
        }
        if !self.exchanges_its_arguments(callee) {
            self.report_error(
                DiagnosticCode::TarGpuParallelConstruct,
                FRAME_BLOCK_RULE.to_string(),
                call.span,
            );
            return;
        }
        let on_host = args.iter().map(|arg| argument_value(arg).0);
        let on_host: Vec<&Expression> = on_host
            .filter(|value| self.gpu_resident_identifier(value, context).is_none())
            .collect();
        if let (Some(value), true) = (on_host.first(), on_host.len() == args.len()) {
            self.report_error_with_help(
                DiagnosticCode::TarGpuParallelConstruct,
                "a 'gpu frame' exchanges device buffers only, and neither value exchanged here is a `gpu var`".to_string(),
                value.span,
                "exchange two `gpu var` buffers the frame's passes bind, or exchange host values outside the frame"
                    .to_string(),
            );
            return;
        }
        self.check_statement(call, context);
    }

    /// Resolves the function `callee` names, answering whether it names one:
    /// an undefined name is reported as it is anywhere else. A member is
    /// resolved quietly, since what it is a member of is not read here.
    fn resolve_frame_callee(&mut self, callee: &Expression, context: &mut Context) -> bool {
        let (named, is_member) = match &callee.node {
            ExpressionKind::Member(_, property) => (property.id, true),
            _ => (callee.id, false),
        };
        let outer_callee = self.callee_expr_id.replace(named);
        let suppressed = self.suppress_diagnostics;
        self.suppress_diagnostics |= is_member;
        let ty = self.infer_expression(callee, context);
        self.suppress_diagnostics = suppressed;
        self.callee_expr_id = outer_callee;
        is_member || !matches!(ty.kind, TypeKind::Error)
    }

    /// Notes the buffers `steps` names as the web driver used to pair them,
    /// for a frame that exchanges neither of the two.
    pub(super) fn note_unswapped_pairs(
        &mut self,
        block: &[Statement],
        steps: &[FrameStep<'_>],
        context: &Context,
        span: Span,
    ) {
        let (mut passes, mut exchanged) = (Vec::new(), HashSet::new());
        for step in steps {
            match step {
                FrameStep::Pass(pass) => passes.push(*pass),
                FrameStep::Exchange(call) => exchanged.extend(self.exchanged_names(call)),
            }
        }
        let insertion = block
            .last()
            .and_then(source_extent)
            .map(|last| SwapInsertion {
                step_start: last.start,
                step_end: last.end,
                swap: self.meaning_of_swap(context),
            });
        self.note_pairs_of(&passes, &exchanged, insertion, context, span);
    }

    /// Notes the same for a `gpu frame` of one pass, `body`, which has no block
    /// to write an exchange in.
    pub(super) fn note_unswapped_pairs_of_pass(
        &mut self,
        body: &Statement,
        context: &Context,
        span: Span,
    ) {
        self.note_pairs_of(&[body], &HashSet::new(), None, context, span);
    }

    fn note_pairs_of(
        &mut self,
        passes: &[&Statement],
        exchanged: &HashSet<String>,
        insertion: Option<SwapInsertion>,
        context: &Context,
        span: Span,
    ) {
        let mut pairs = self.retired_pairs(passes, context);
        pairs.retain(|pair| !pair.iter().any(|name| exchanged.contains(name)));
        if pairs.is_empty() {
            return;
        }
        let mut positions: HashMap<usize, usize> = HashMap::new();
        let mut distinct: Vec<Rc<Statement>> = Vec::new();
        let mut order = Vec::with_capacity(passes.len());
        for pass in passes {
            let position = *positions.entry(pass.id).or_insert_with(|| {
                distinct.push(Rc::new((*pass).clone()));
                distinct.len() - 1
            });
            order.push(position);
        }
        let pending = PendingFramePairs {
            passes: distinct,
            order,
            pairs,
            span,
            insertion,
            source: self.current_source(),
        };
        if let Some(first) = passes.first() {
            self.pending_frame_pairs.insert(first.id, pending);
        }
    }

    fn meaning_of_swap(&self, context: &Context) -> SwapName {
        let info = match context.resolve_info("swap") {
            Some(info) => Some(info),
            None => self.type_table.global_scope.get("swap"),
        };
        let Some(info) = info else {
            return SwapName::Undeclared;
        };
        let exchanges = DeclaredFunction::resolved("swap", info)
            .is_some_and(|declared| self.fn_analysis.exchanging_functions.contains(&declared));
        if exchanges {
            SwapName::Exchange
        } else {
            SwapName::Another
        }
    }

    /// The names of the values `call` is handed.
    fn exchanged_names(&self, call: &Statement) -> Vec<String> {
        let StatementKind::Expression(expression) = &call.node else {
            return Vec::new();
        };
        let ExpressionKind::Call(_, args) = &expression.node else {
            return Vec::new();
        };
        args.iter()
            .filter_map(|arg| {
                binding_name(argument_value(arg).0, &|member| {
                    self.out_arguments.names_field_binding(member)
                })
            })
            .map(|name| name.into_owned())
            .collect()
    }

    /// Each pair of `gpu var` buffers `passes` names `x_a` and `x_b`, of one
    /// type and size, in the order of their names.
    fn retired_pairs(&self, passes: &[&Statement], context: &Context) -> Vec<[String; 2]> {
        let mut firsts: Vec<String> = Vec::new();
        for pass in passes {
            visit_statement_expressions(pass, &self.out_arguments, &mut |expression| {
                let ExpressionKind::Identifier(name, None) = &expression.node else {
                    return;
                };
                let base = (RETIRED_SUFFIXES.iter()).find_map(|suffix| name.strip_suffix(suffix));
                if let Some(base) = base {
                    firsts.push(base.to_string());
                }
            });
            visit_buffer_writes(pass, &self.out_arguments, &mut |name, _| {
                let base = (RETIRED_SUFFIXES.iter()).find_map(|suffix| name.strip_suffix(suffix));
                if let Some(base) = base {
                    firsts.push(base.to_string());
                }
            });
        }
        firsts.sort_unstable();
        firsts.dedup();
        (firsts.iter())
            .map(|base| RETIRED_SUFFIXES.map(|suffix| format!("{base}{suffix}")))
            .filter(|[first, second]| self.are_like_buffers(first, second, context))
            .collect()
    }

    /// Whether both names are `gpu var` arrays of one type and size, so the
    /// two can be exchanged.
    fn are_like_buffers(&self, first: &str, second: &str, context: &Context) -> bool {
        let buffer = |name: &str| {
            context.resolve_info(name).filter(|info| {
                info.mutable
                    && info.residency == BindingResidency::Gpu
                    && super::control_flow::is_gpu_buffer_type(&info.ty.kind)
            })
        };
        let (Some(first), Some(second)) = (buffer(first), buffer(second)) else {
            return false;
        };
        self.out_types_agree(&first.ty, &second.ty, context)
    }

    /// Reports every noted frame that reads what its last run left in one
    /// buffer of a pair and leaves the new values in the other, in the file it
    /// is written in.
    pub(crate) fn judge_pending_frame_pairs(&mut self) {
        for (_, pending) in std::mem::take(&mut self.pending_frame_pairs) {
            let stale: Vec<[String; 2]> = (pending.pairs.iter())
                .filter(|pair| self.leaves_stale(&pending, pair))
                .cloned()
                .collect();
            if stale.is_empty() {
                continue;
            }
            self.report_in_source(pending.source.as_deref(), |this| {
                this.warn_of_unswapped_pairs(stale, pending.insertion, pending.span);
            });
        }
    }

    /// Whether the frame reads one buffer of `pair` before writing it, so it
    /// reads what the last frame left there, and writes the other one last.
    fn leaves_stale(&self, frame: &PendingFramePairs, pair: &[String; 2]) -> bool {
        let uses: Vec<[PassUse; 2]> = (frame.passes.iter())
            .map(|pass| [0, 1].map(|side| self.pass_use(pass, &pair[side])))
            .collect();
        let (mut written, mut carried, mut last) = ([false; 2], [false; 2], None);
        for &pass in &frame.order {
            let [first, second] = uses[pass];
            carried[0] |= first.reads && !written[0];
            carried[1] |= second.reads && !written[1];
            written[0] |= first.writes;
            written[1] |= second.writes;
            last = match (first.writes, second.writes) {
                (true, true) => None,
                (true, false) => Some(0),
                (false, true) => Some(1),
                (false, false) => last,
            };
        }
        last.is_some_and(|side: usize| carried[1 - side])
    }

    /// What `pass` does to the buffer `name`: an element it reads, a compound
    /// assignment or an atomic operation on one, and the buffer handed to a
    /// function that does not take it `out` each read it.
    fn pass_use(&self, pass: &Statement, name: &str) -> PassUse {
        let query = self.callee_atomics();
        let mut found = PassUse::default();
        visit_buffer_writes(pass, &query, &mut |written, _| {
            found.writes |= written == name;
        });
        let is_field = |member: &Expression| query.names_field_binding(member);
        let starts_at = |place: &Expression| {
            named_place(place, &is_field).is_some_and(|(root, _)| root == name)
        };
        visit_statement_expressions(pass, &query, &mut |expression| {
            if matches!(&expression.node, ExpressionKind::Index(..)) {
                found.reads |= starts_at(expression);
            } else if let ExpressionKind::Assignment(target, op, _) = &expression.node {
                let keeps_old_value = *op != AssignmentOp::Assign;
                found.reads |= keeps_old_value && starts_at(target.expression());
            } else if let ExpressionKind::Call(_, args) = &expression.node {
                found.reads |= (args.iter().map(|arg| argument_value(arg).0)).any(|value| {
                    !query.binds_out(expression, value)
                        && binding_name(value, &is_field).is_some_and(|handed| handed == name)
                });
            }
        });
        found
    }

    fn warn_of_unswapped_pairs(
        &mut self,
        pairs: Vec<[String; 2]>,
        insertion: Option<SwapInsertion>,
        span: Span,
    ) {
        let named: Vec<String> = (pairs.iter())
            .map(|[first, second]| format!("'{first}' and '{second}'"))
            .collect();
        let swaps: Vec<String> = (pairs.iter())
            .map(|[first, second]| format!("`swap(out {first}, out {second})`"))
            .collect();
        let message = format!(
            "this frame reads what the last one left in one buffer and writes the new values to the other, and never exchanges the two: {}; the names '_a' and '_b' exchange nothing, so the next frame does not read what this one wrote",
            named.join(", ")
        );
        let help = match insertion {
            Some(_) => format!(
                "end the frame with {}, from `system.memory`; rename a buffer that is no half of a pair",
                swaps.join(" and ")
            ),
            None => format!(
                "write the frame as a `gpu frame` block holding the pass as a `forall`, and end it with {}, from `system.memory`; rename a buffer that is no half of a pair",
                swaps.join(" and ")
            ),
        };
        let writable = insertion.filter(|at| at.swap != SwapName::Another);
        let repair = writable.map(|at| RepairRequest::SwapFrameBuffers {
            step_start: at.step_start,
            step_end: at.step_end,
            add_import: at.swap == SwapName::Undeclared,
            pairs,
        });
        self.report_warning_with_repair(
            DiagnosticCode::TarUnswappedFrameBuffers,
            "Unswapped Frame Buffers".to_string(),
            message,
            span,
            Some(help),
            repair,
        );
    }
}
