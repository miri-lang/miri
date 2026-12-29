// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Whether a `gpu frame` pass writes a gpu buffer it captures.
//!
//! A pass that writes no buffer leaves nothing for the frame to show, and is
//! refused. A write the pass spells (a store, an atomic builtin, a place
//! handed to an `out` parameter) is seen where the pass is checked. A buffer
//! the pass hands whole to a function is written by the call when the
//! function's body runs an atomic on it, itself or through a function it
//! hands the buffer on to. That function may be declared after the pass, and
//! the functions its body calls are known only once it is checked, so a pass
//! whose only writes could be such calls is judged once every function body
//! is checked.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use crate::ast::expression::{bind_arguments_to_parameters, Expression, ExpressionKind};
use crate::ast::gpu_writes::{visit_buffer_writes, BufferWrite, OutArgumentQuery};
use crate::ast::statement::Statement;
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::held_sources::SourceOverride;
use crate::type_checker::out_positions::OutArguments;
use crate::type_checker::{DeclaredFunction, TypeChecker};

/// A frame pass whose only writes to the buffers it captures could be calls
/// handing one to a function, judged once every function body is checked.
#[derive(Debug)]
pub(crate) struct PendingFrameWrites {
    body: Statement,
    buffers: HashSet<String>,
    span: Span,
    /// The file the pass is written in; `None` for the program's own.
    source: Option<Rc<SourceOverride>>,
}

impl TypeChecker {
    /// Refuses the frame pass `body`, written at `span`, when it writes none
    /// of `buffers`, the gpu buffers it captures. A pass that hands one of
    /// them to a function is judged once every function body is checked.
    pub(super) fn check_frame_pass_writes(
        &mut self,
        body: &Statement,
        buffers: HashSet<String>,
        span: Span,
    ) {
        if writes_any(body, &buffers, &self.out_arguments) {
            return;
        }
        let handed = HandedBuffers {
            outs: &self.out_arguments,
            buffers: &buffers,
        };
        if !writes_any(body, &buffers, &handed) {
            self.refuse_frame_pass_writing_nothing(span);
            return;
        }
        let pending = PendingFrameWrites {
            body: body.clone(),
            buffers,
            span,
            source: self.current_source(),
        };
        self.pending_frame_writes.insert(body.id, pending);
    }

    /// Judges every frame pass waiting for the function bodies its calls
    /// reach, refusing each that writes none of its buffers, in the file it
    /// is written in.
    pub(crate) fn judge_pending_frame_writes(&mut self) {
        for (_, pending) in std::mem::take(&mut self.pending_frame_writes) {
            let query = CalleeAtomics {
                checker: self,
                walking: RefCell::new(Vec::new()),
            };
            if writes_any(&pending.body, &pending.buffers, &query) {
                continue;
            }
            let span = pending.span;
            self.report_in_source(pending.source.as_deref(), |this| {
                this.refuse_frame_pass_writing_nothing(span);
            });
        }
    }

    fn refuse_frame_pass_writing_nothing(&mut self, span: Span) {
        self.report_error(
            DiagnosticCode::TarGpuParallelConstruct,
            "'gpu frame' pass must write at least one gpu buffer".to_string(),
            span,
        );
    }
}

/// Whether `body` writes any of `buffers`, by what `query` counts as a write.
fn writes_any(body: &Statement, buffers: &HashSet<String>, query: &dyn OutArgumentQuery) -> bool {
    let mut writes = false;
    visit_buffer_writes(body, query, &mut |name, _| {
        writes |= buffers.contains(name);
    });
    writes
}

/// The answer of a pass checked before the bodies its calls reach: every
/// buffer of `buffers` handed whole to a call might be written by it.
struct HandedBuffers<'a> {
    outs: &'a OutArguments,
    buffers: &'a HashSet<String>,
}

impl OutArgumentQuery for HandedBuffers<'_> {
    fn binds_out(&self, call: &Expression, argument: &Expression) -> bool {
        self.outs.binds_out(call, argument)
    }

    fn runs_atomic_on(&self, _call: &Expression, argument: &Expression) -> bool {
        matches!(&argument.node, ExpressionKind::Identifier(name, _) if self.buffers.contains(name))
    }
}

/// The answer once every function body is checked: a buffer handed whole to
/// a function is written when the function's body runs an atomic on the
/// parameter it binds, itself or through a call handing it on. A function
/// already being walked, which calls itself, writes nothing more.
struct CalleeAtomics<'t> {
    checker: &'t TypeChecker,
    walking: RefCell<Vec<DeclaredFunction>>,
}

impl OutArgumentQuery for CalleeAtomics<'_> {
    fn binds_out(&self, call: &Expression, argument: &Expression) -> bool {
        self.checker.out_arguments.binds_out(call, argument)
    }

    fn runs_atomic_on(&self, call: &Expression, argument: &Expression) -> bool {
        let ExpressionKind::Call(callee, args) = &call.node else {
            return false;
        };
        let checker = self.checker;
        let Some(declared) = checker.declaration_called_by(callee) else {
            return false;
        };
        if self.walking.borrow().contains(declared) {
            return false;
        }
        let Some(body) = checker.fn_analysis.function_bodies.get(declared) else {
            return false;
        };
        let Some(parameters) = checker.parameter_names(callee) else {
            return false;
        };
        let names: Vec<&str> = parameters.iter().map(String::as_str).collect();
        let bound = bind_arguments_to_parameters(args, &names);
        let Some(parameter) = (bound.into_iter())
            .find(|(_, value)| value.id == argument.id)
            .and_then(|(position, _)| names.get(position).copied())
        else {
            return false;
        };
        self.walking.borrow_mut().push(declared.clone());
        let mut runs_atomic = false;
        visit_buffer_writes(body, self, &mut |name, write| {
            runs_atomic |= name == parameter && matches!(write, BufferWrite::Atomic);
        });
        self.walking.borrow_mut().pop();
        runs_atomic
    }
}
