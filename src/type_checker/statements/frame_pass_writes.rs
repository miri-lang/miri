// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Whether a `gpu frame` pass writes a gpu buffer it captures.
//!
//! A pass that writes no buffer leaves nothing for the frame to show, and is
//! refused. A write the pass spells (a store, an atomic builtin, a place
//! handed to an `out` parameter) is seen where the pass is checked. A buffer
//! the pass hands whole to a function is written by the call when the
//! function's body runs an atomic on it, itself or through a function it
//! hands the buffer on to. A gpu struct or class whose fields are buffers of
//! their own is handed whole the same way, and the call writes it when the
//! function runs an atomic on a field of the parameter it binds. That
//! function may be declared after the pass, and the functions its body calls
//! are known only once it is checked, so a pass whose only writes could be
//! such calls is judged once every function body is checked.
//!
//! Lowering asks the same question of a host call
//! ([`TypeChecker::hands_to_atomic_parameter`]): an atomic is a write, so a
//! caller makes a buffer it hands to such a function its own first.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use crate::ast::expression::{bind_arguments_to_parameters, Expression, ExpressionKind};
use crate::ast::gpu_writes::{visit_buffer_writes, BufferWrite, OutArgumentQuery};
use crate::ast::place_path::{binding_name, member_names};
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
            let query = self.callee_atomics();
            if writes_any(&pending.body, &pending.buffers, &query) {
                continue;
            }
            let span = pending.span;
            self.report_in_source(pending.source.as_deref(), |this| {
                this.refuse_frame_pass_writing_nothing(span);
            });
        }
    }

    /// Whether a call of `callee` with `args` hands `argument` to a
    /// parameter the callee's body runs an atomic on, or on a field of, itself
    /// or through a function it hands the parameter on to: the answer a frame
    /// pass's calls are judged by. Meaningful once every function body is
    /// checked.
    pub fn hands_to_atomic_parameter(
        &self,
        callee: &Expression,
        args: &[Expression],
        argument: &Expression,
    ) -> bool {
        (self.callee_atomics()).runs_atomic_through(callee, args, argument)
    }

    /// The answer to what each call of a pass writes, read off the bodies of
    /// the functions it reaches. Meaningful once every function body is
    /// checked.
    pub(super) fn callee_atomics(&self) -> CalleeAtomics<'_> {
        CalleeAtomics {
            checker: self,
            walking: RefCell::new(Vec::new()),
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
        writes |= holds_buffer(buffers, name);
    });
    writes
}

/// Whether `name` is one of `buffers`, or a gpu struct or class binding
/// whose fields are among them (`bloom` for `bloom.spots`).
fn holds_buffer(buffers: &HashSet<String>, name: &str) -> bool {
    buffers.contains(name) || buffers.iter().any(|buffer| is_field_of(buffer, name))
}

/// Whether `place`, a name or a `root.field` binding, is `root` itself or one
/// of its fields.
fn is_field_of(place: &str, root: &str) -> bool {
    place
        .strip_prefix(root)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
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
        binding_name(argument, &|member| self.outs.names_field_binding(member))
            .is_some_and(|name| holds_buffer(self.buffers, &name))
    }

    fn names_field_binding(&self, member: &Expression) -> bool {
        self.outs.names_field_binding(member)
    }
}

/// The answer once every function body is checked: a buffer handed whole to
/// a function is written when the function's body runs an atomic on the
/// parameter it binds or on a field of it, itself or through a call handing
/// it on. A function already being walked, which calls itself, writes
/// nothing more.
pub(super) struct CalleeAtomics<'t> {
    checker: &'t TypeChecker,
    walking: RefCell<Vec<DeclaredFunction>>,
}

impl OutArgumentQuery for CalleeAtomics<'_> {
    fn binds_out(&self, call: &Expression, argument: &Expression) -> bool {
        self.checker.out_arguments.binds_out(call, argument)
    }

    fn names_field_binding(&self, member: &Expression) -> bool {
        self.checker.out_arguments.names_field_binding(member)
    }

    fn runs_atomic_on(&self, call: &Expression, argument: &Expression) -> bool {
        let ExpressionKind::Call(callee, args) = &call.node else {
            return false;
        };
        self.runs_atomic_through(callee, args, argument)
    }
}

impl CalleeAtomics<'_> {
    /// Whether a call of `callee` with `args` hands `argument` to a
    /// parameter the callee's body runs an atomic on, or on a field of.
    fn runs_atomic_through(
        &self,
        callee: &Expression,
        args: &[Expression],
        argument: &Expression,
    ) -> bool {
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
        let walk = ParameterFields {
            atomics: self,
            parameter,
        };
        let mut runs_atomic = false;
        visit_buffer_writes(body, &walk, &mut |name, write| {
            runs_atomic |= is_field_of(name, parameter) && matches!(write, BufferWrite::Atomic);
        });
        self.walking.borrow_mut().pop();
        runs_atomic
    }
}

/// The answer inside a callee's body: a field of `parameter` is a place of
/// its own, so an atomic on `b.hits`, or `b.hits` handed on to a function
/// running one, writes the field of the struct bound to `b`.
struct ParameterFields<'q, 't> {
    atomics: &'q CalleeAtomics<'t>,
    parameter: &'q str,
}

impl OutArgumentQuery for ParameterFields<'_, '_> {
    fn binds_out(&self, call: &Expression, argument: &Expression) -> bool {
        self.atomics.binds_out(call, argument)
    }

    fn names_field_binding(&self, member: &Expression) -> bool {
        member_names(member).is_some_and(|(root, _)| root == self.parameter)
            || self.atomics.names_field_binding(member)
    }

    fn runs_atomic_on(&self, call: &Expression, argument: &Expression) -> bool {
        self.atomics.runs_atomic_on(call, argument)
    }
}
