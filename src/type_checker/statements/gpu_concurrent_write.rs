// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Concurrent-write check for GPU kernel bodies (syntactic baseline).
//!
//! A GPU kernel launches one thread per index in its range. A write `arr[i] = e`
//! to a non-atomic gpu buffer is race-free only when `i` is a unique address
//! per thread. Static race-freedom is undecidable in general, so this pass
//! applies a conservative syntactic rule: the index must be an affine form
//! over the thread-unique coordinates in which some coordinate keeps a
//! coefficient that is not zero ([`thread_indexes`]). An index the same for
//! every thread — a literal, a launch dimension, a local no coordinate feeds,
//! or a form where the coordinate cancels (`i * 0`, `i - i`) — has every
//! thread write one element and is rejected, as is any index that is no
//! affine form: a buffer read used as a subscript (scatter), an integer
//! division/modulo that folds several threads onto one element, a call, or
//! a product of two coordinates.
//!
//! A thread-unique coordinate is a `forall` loop variable (for the `forall`
//! surface) or any `kernel` context access (`kernel.global_idx.x`,
//! `kernel.thread_idx.y`, `kernel.block_idx.x`, `kernel.warp.lane_id`, …) for the
//! explicit-launch `gpu fn` surface. Kernel builtins are scalars, never buffers,
//! so an index built from them is a coordinate/uniform atom and never a scatter
//! source. A nested CPU loop variable is *not* thread-unique — every thread runs
//! the full nested range — so an index that depends on it is rejected.
//!
//! Both surfaces route through the same walk. They differ only in how the set of
//! writable gpu buffers is discovered: the `forall` pass takes the captured
//! bindings; the `gpu fn` pass takes the buffer-typed parameters.
//!
//! Writes are flagged in subscript form (`buf[i] = e`, and a store into a
//! member of the element, `buf[i].x = e`), in method form
//! (`buf.set(i, e)`) and as a place handed to an `out` parameter
//! (`bump(buf[i])`), which the call writes whatever its callee does; which
//! arguments bind an `out` parameter is read off the record the call's own
//! check filled. A call may sit in any expression a statement holds — a
//! condition, a range, an initializer, a returned value — and each is
//! checked, and a store in a `match` arm, a block or a conditional's branch
//! is checked as the statement holding it is. A local handed to an `out`
//! parameter is no longer one per thread: the callee may write any value to
//! it.
//!
//! A local's form follows every path to a use. Where the paths of an `if`,
//! a `match` or a conditional meet, each local a path assigns is joined
//! (`Derivations::join`), and a pattern binding takes the scrutinee's
//! sharing. A loop's body is walked from the state at its head, where every
//! local the body assigns is no affine form, since a later pass reads what an
//! earlier one left; the loop leaves that state behind. A local once made an
//! alias of a buffer stays one, on every path and every later pass.
//!
//! The rule biases toward "noisy but safe" over "permissive but unsound":
//! some provably-disjoint indices the checker cannot see are also rejected.
//!
//! TODO: `kernel.thread_idx`, `kernel.block_idx` and `kernel.warp.lane_id`
//! each tell threads apart only within a block or a warp, yet each counts as
//! a coordinate of its own, so `dst[kernel.thread_idx.x]` launched over more
//! than one block is accepted though two blocks write the same elements. The escape hatch is an atomic element (`Array<Atomic<T>, N>`),
//! whose writes are race-free by construction and exempt from this pass.

mod thread_indexes;

use crate::diagnostics::DiagnosticCode;
use std::collections::HashSet;

use crate::ast::captures::collect_free_identifiers_excluding;
use crate::ast::common::Parameter;
use crate::ast::expression::{
    Expression, ExpressionKind, LeftHandSideExpression, RangeExpressionType,
};
use crate::ast::gpu_writes::{
    visit_buffer_writes, visit_expression_buffer_writes, BufferWrite, OutArgumentQuery,
};
use crate::ast::literal::Literal;
use crate::ast::operator::AssignmentOp;
use crate::ast::pattern::MatchBranch;
use crate::ast::statement::{Statement, StatementKind, VariableDeclaration};
use crate::ast::types::{Type, TypeKind, ATOMIC_TYPE_NAME};
use crate::error::syntax::Span;
use crate::type_checker::context::Context;
use crate::type_checker::escape_analysis::collect_pattern_bindings;
use crate::type_checker::place_reads::{index_spelling, place_spelling};
use crate::type_checker::utils::captured_buffer_element;
use crate::type_checker::TypeChecker;
use thread_indexes::{Choice, Derivations};

/// The index-write collection method (`buf.set(index, value)`), the method-form
/// equivalent of a `buf[index] = value` subscript write.
const INDEX_SET_METHOD: &str = "set";

impl TypeChecker {
    /// Reject every non-injective write to a captured non-atomic gpu buffer in a
    /// `forall` pass over `iterable`. Called once per pass after its body is
    /// type-checked, while the loop variables and captures are still
    /// resolvable in `context`. A pass every range of which is one wide runs
    /// one thread, which no other thread races, so its writes pass.
    pub(crate) fn check_concurrent_writes(
        &mut self,
        (decls, iterable): (&[VariableDeclaration], &Expression),
        body: &Statement,
        context: &Context,
    ) {
        let loop_vars: HashSet<String> = decls.iter().map(|d| d.name.clone()).collect();
        let captured = collect_free_identifiers_excluding(body, &loop_vars);
        let atomics: HashSet<String> = (captured.into_iter())
            .filter(|name| self.is_atomic_buffer(name, context))
            .collect();
        self.refuse_plain_atomic_stores(body, &atomics);
        if runs_one_thread(iterable) {
            return;
        }
        let buffers = self.captured_checkable_buffers(body, &loop_vars, context);
        self.check_kernel_body_writes(body, &buffers, &loop_vars);
    }

    /// Reject every non-injective write to a non-atomic buffer parameter in an
    /// explicit-launch `gpu fn` body. Called once per GPU function after its body
    /// is type-checked, while the parameters are still resolvable in `context`.
    /// Thread uniqueness here is carried by `kernel.global_idx`/`thread_idx`
    /// rather than a `forall` loop variable.
    pub(crate) fn check_kernel_concurrent_writes(
        &mut self,
        params: &[Parameter],
        body: &Statement,
        context: &Context,
    ) {
        let atomics: HashSet<String> = (params.iter())
            .filter(|param| self.is_atomic_buffer(&param.name, context))
            .map(|param| param.name.clone())
            .collect();
        self.refuse_plain_atomic_stores(body, &atomics);
        let buffers = self.parameter_checkable_buffers(params, context);
        self.check_kernel_body_writes(body, &buffers, &HashSet::new());
    }

    /// Walk a kernel body and flag each write to one of `buffers` that is not
    /// one per thread, `coordinates` naming the variables that tell one thread
    /// from another (a `forall` pass's; `kernel` members name their own).
    fn check_kernel_body_writes(
        &mut self,
        body: &Statement,
        buffers: &HashSet<String>,
        coordinates: &HashSet<String>,
    ) {
        if buffers.is_empty() {
            return;
        }
        let mut buffer_derived = Derivations::default();
        buffer_derived.bind_coordinates(coordinates);
        self.walk_writes(body, buffers, &mut buffer_derived);
    }

    /// The set of captured, non-atomic gpu-buffer names whose element writes a
    /// `forall` pass must validate. Atomic buffers are race-free by construction
    /// and excluded; body-local declarations (never free in `body`) are excluded.
    fn captured_checkable_buffers(
        &self,
        body: &Statement,
        loop_vars: &HashSet<String>,
        context: &Context,
    ) -> HashSet<String> {
        let captured = collect_free_identifiers_excluding(body, loop_vars);
        let mut buffers = HashSet::new();
        for name in captured {
            if self.is_non_atomic_buffer(&name, context) {
                buffers.insert(name);
            }
        }
        buffers
    }

    /// The set of non-atomic gpu-buffer parameter names whose element writes a
    /// `gpu fn` pass must validate. Atomic buffers are excluded.
    fn parameter_checkable_buffers(
        &self,
        params: &[Parameter],
        context: &Context,
    ) -> HashSet<String> {
        let mut buffers = HashSet::new();
        for param in params {
            if self.is_non_atomic_buffer(&param.name, context) {
                buffers.insert(param.name.clone());
            }
        }
        buffers
    }

    /// True if `name` resolves to a gpu buffer of `Atomic` elements in
    /// `context`.
    fn is_atomic_buffer(&self, name: &str, context: &Context) -> bool {
        (context.resolve_info(name))
            .and_then(|info| captured_buffer_element(&info.ty.kind))
            .is_some_and(|elem| is_atomic_element(&elem))
    }

    /// Refuse each plain store in `body` — an assignment or a compound
    /// assignment — into an element of one of `atomics`: it reads the element
    /// and writes it back in two steps another thread can come between, so
    /// an atomic element is changed only by an atomic builtin.
    fn refuse_plain_atomic_stores(&mut self, body: &Statement, atomics: &HashSet<String>) {
        if atomics.is_empty() {
            return;
        }
        let mut stores = Vec::new();
        visit_buffer_writes(body, &self.out_arguments, &mut |root, write| {
            let BufferWrite::Store { target } = write else {
                return;
            };
            if let Some((buffer, index)) = buffer_subscript(target) {
                if atomics.contains(root) && buffer == root {
                    stores.push((target, buffer, index));
                }
            }
        });
        for (target, buffer, index) in stores {
            let index = index_spelling(index);
            let place = match &target.node {
                ExpressionKind::Index(..) => format!("{buffer}[{index}]"),
                _ => place_spelling(target).unwrap_or_else(|| format!("{buffer}[{index}]")),
            };
            self.report_error_with_help(
                DiagnosticCode::TarGpuParallelConstruct,
                format!(
                    "plain store into '{place}', an element of the atomic buffer '{buffer}': it \
                     reads the element and writes it back in two steps, and another thread may \
                     write it in between"
                ),
                target.span,
                format!(
                    "change the element with an atomic builtin, which reads and writes it in \
                     one step: 'atomic_add({buffer}, {index}, 1)' to add, \
                     'atomic_exchange({buffer}, {index}, <value>)' to store"
                ),
            );
        }
    }

    /// True if `name` resolves to a non-atomic gpu-buffer binding in `context`.
    fn is_non_atomic_buffer(&self, name: &str, context: &Context) -> bool {
        let Some(info) = context.resolve_info(name) else {
            return false;
        };
        captured_buffer_element(&info.ty.kind).is_some_and(|elem| !is_atomic_element(&elem))
    }

    /// Walk the body, tracking locals whose value derives from a non-injective
    /// source (a buffer read, or a nested-loop variable), and flag each
    /// non-injective buffer write. Also track buffer aliases: locals initialized
    /// to a buffer name become aliases that inherit write-checking obligations.
    fn walk_writes(
        &mut self,
        stmt: &Statement,
        buffers: &HashSet<String>,
        buffer_derived: &mut Derivations,
    ) {
        let mut buffer_aliases: HashSet<String> = HashSet::new();
        self.walk_writes_with_aliases(stmt, buffers, buffer_derived, &mut buffer_aliases);
    }

    /// Inner walk with buffer-alias tracking. Aliases are locals initialized to
    /// a buffer or another alias, so writes through them must be checked.
    /// Every expression a statement holds is checked — a condition, a range,
    /// an initializer, a returned value — since a call in any of them may
    /// hand a buffer element to an `out` parameter.
    fn walk_writes_with_aliases(
        &mut self,
        stmt: &Statement,
        buffers: &HashSet<String>,
        buffer_derived: &mut Derivations,
        buffer_aliases: &mut HashSet<String>,
    ) {
        match &stmt.node {
            StatementKind::Block(stmts) => {
                for inner in stmts {
                    self.walk_writes_with_aliases(inner, buffers, buffer_derived, buffer_aliases);
                }
            }
            StatementKind::Variable(decls, _) => {
                self.walk_declarations(decls, (buffers, buffer_derived, buffer_aliases));
            }
            StatementKind::Expression(expr) => {
                self.check_write_expression(expr, buffers, buffer_derived, buffer_aliases);
            }
            StatementKind::Return(value) => {
                if let Some(value) = value {
                    let walk = (buffers, &mut *buffer_derived, &mut *buffer_aliases);
                    self.check_value_expression(value, walk);
                }
            }
            StatementKind::If(cond, then_branch, else_branch, _) => {
                self.check_held_expression(cond, buffers, buffer_derived, buffer_aliases);
                let choice = choice_by(buffer_derived.is_uniform(cond));
                let mut paths = vec![Path::Statement(then_branch)];
                paths.extend(else_branch.as_deref().map(Path::Statement));
                let walk = (buffers, &mut *buffer_derived, &mut *buffer_aliases);
                self.walk_paths(&paths, else_branch.is_none(), choice, walk);
            }
            StatementKind::While(cond, loop_body, _) => {
                let walk = (buffers, &mut *buffer_derived, &mut *buffer_aliases);
                self.walk_loop(Some(cond), loop_body, walk);
            }
            StatementKind::For(decls, iterable, loop_body)
            | StatementKind::GpuFrame(decls, iterable, loop_body)
            | StatementKind::Forall {
                vars: decls,
                iterable,
                body: loop_body,
                ..
            } => {
                self.check_held_expression(iterable, buffers, buffer_derived, buffer_aliases);
                let walk = (buffers, &mut *buffer_derived, &mut *buffer_aliases);
                self.walk_nested_loop_with_aliases(decls, loop_body, walk);
            }
            StatementKind::GpuFrameBlock(block) => {
                self.walk_writes_with_aliases(block, buffers, buffer_derived, buffer_aliases);
            }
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
            | StatementKind::IntrinsicFunctionDeclaration(_, _, _, _, _) => {}
        }
    }

    /// Check each initializer of `decls`, then record which declared locals
    /// are not one per thread and which alias a buffer.
    fn walk_declarations(
        &mut self,
        decls: &[VariableDeclaration],
        (buffers, buffer_derived, buffer_aliases): WalkState<'_>,
    ) {
        for init in decls.iter().filter_map(|d| d.initializer.as_deref()) {
            self.check_value_expression(
                init,
                (buffers, &mut *buffer_derived, &mut *buffer_aliases),
            );
        }
        self.record_index_derivation_and_aliases(decls, buffer_derived, buffers, buffer_aliases);
    }

    /// Walk a nested CPU loop. Its induction variables are the same across every
    /// `forall`/kernel thread, so writes indexed by them race; taint them as
    /// non-injective for the loop body, then restore the outer scope's taint.
    fn walk_nested_loop_with_aliases(
        &mut self,
        decls: &[VariableDeclaration],
        loop_body: &Statement,
        (buffers, buffer_derived, buffer_aliases): WalkState<'_>,
    ) {
        let tainted: Vec<String> = decls
            .iter()
            .filter(|d| buffer_derived.insert(d.name.clone()))
            .map(|d| d.name.clone())
            .collect();
        self.walk_loop(
            None,
            loop_body,
            (buffers, &mut *buffer_derived, buffer_aliases),
        );
        for name in tainted {
            buffer_derived.remove(&name);
        }
    }

    /// Walk a loop's body, and its `condition`, from the state at its head:
    /// every local the body assigns is no affine form there, since a later
    /// pass reads what an earlier one left. The loop leaves that state
    /// behind, whichever pass it leaves on.
    fn walk_loop(
        &mut self,
        condition: Option<&Expression>,
        body: &Statement,
        (buffers, buffer_derived, buffer_aliases): WalkState<'_>,
    ) {
        self.settle_loop_aliases(body, (buffers, &mut *buffer_derived, &mut *buffer_aliases));
        let mut assigned = Vec::new();
        visit_buffer_writes(body, &self.out_arguments, &mut |root, write| {
            collect_assigned_root(root, write, &mut assigned)
        });
        buffer_derived.extend(assigned);
        if let Some(condition) = condition {
            self.check_held_expression(condition, buffers, buffer_derived, buffer_aliases);
        }
        let head = buffer_derived.clone();
        self.walk_writes_with_aliases(body, buffers, buffer_derived, buffer_aliases);
        *buffer_derived = head;
    }

    /// Grow `aliases` with every local the loop's body makes an alias of a
    /// buffer on any pass, so a write through it on an earlier pass is
    /// checked too. The body is walked without reporting until no pass adds
    /// one; aliases only grow, so this ends.
    fn settle_loop_aliases(
        &mut self,
        body: &Statement,
        (buffers, buffer_derived, buffer_aliases): WalkState<'_>,
    ) {
        let reporting = std::mem::replace(&mut self.suppress_diagnostics, true);
        loop {
            let known = buffer_aliases.len();
            let mut scratch = buffer_derived.clone();
            self.walk_writes_with_aliases(body, buffers, &mut scratch, buffer_aliases);
            if buffer_aliases.len() == known {
                break;
            }
        }
        self.suppress_diagnostics = reporting;
    }

    /// Walk each of `paths` from the state before them, then rebind every
    /// local any of them assigns to the form it has where they meet; with
    /// `falls_through`, control may also pass none of them. The threads
    /// choose among the paths by `choice`.
    fn walk_paths(
        &mut self,
        paths: &[Path<'_>],
        falls_through: bool,
        choice: Choice,
        (buffers, buffer_derived, buffer_aliases): WalkState<'_>,
    ) {
        let mut outcomes = Vec::with_capacity(paths.len() + 1);
        let mut assigned = Vec::new();
        for path in paths {
            let mut outcome = buffer_derived.clone();
            self.walk_path(*path, choice, (buffers, &mut outcome, &mut *buffer_aliases));
            path.collect_assigned(&self.out_arguments, &mut assigned);
            outcomes.push(outcome);
        }
        if falls_through {
            outcomes.push(buffer_derived.clone());
        }
        buffer_derived.join(&outcomes, &assigned, choice);
    }

    /// Walk one path of a branch. A `match` arm binds its pattern's names
    /// first: the same for every thread when every thread takes the same
    /// arm, else no affine form.
    fn walk_path(&mut self, path: Path<'_>, choice: Choice, walk: WalkState<'_>) {
        let (buffers, buffer_derived, buffer_aliases) = walk;
        match path {
            Path::Statement(stmt) => {
                self.walk_writes_with_aliases(stmt, buffers, buffer_derived, buffer_aliases);
            }
            Path::Value(value) => {
                self.check_write_expression(value, buffers, buffer_derived, buffer_aliases);
            }
            Path::Arm(arm) => {
                let mut bound = HashSet::new();
                arm.patterns
                    .iter()
                    .for_each(|pattern| collect_pattern_bindings(pattern, &mut bound));
                for name in bound {
                    match choice {
                        Choice::Shared => buffer_derived.bind_uniform(&name),
                        Choice::PerThread => _ = buffer_derived.insert(name),
                    }
                }
                if let Some(guard) = &arm.guard {
                    self.check_held_expression(guard, buffers, buffer_derived, buffer_aliases);
                }
                self.walk_writes_with_aliases(&arm.body, buffers, buffer_derived, buffer_aliases);
            }
        }
    }

    /// Record any declared local whose initializer is not a provably-injective
    /// index expression; such a local (e.g. bound to a buffer read) taints any
    /// write it later subscripts. Also track buffer aliases: if a local is
    /// initialized to a buffer name (or another alias), it becomes an alias and
    /// must be checked as a buffer write target.
    fn record_index_derivation_and_aliases(
        &self,
        decls: &[VariableDeclaration],
        buffer_derived: &mut Derivations,
        buffers: &HashSet<String>,
        buffer_aliases: &mut HashSet<String>,
    ) {
        for decl in decls {
            if let Some(init) = &decl.initializer {
                if let ExpressionKind::Identifier(source_name, _) = &init.node {
                    if buffers.contains(source_name) || buffer_aliases.contains(source_name) {
                        buffer_aliases.insert(decl.name.clone());
                        continue;
                    }
                }
                buffer_derived.bind(&decl.name, init);
            }
        }
    }

    /// Flag a non-injective buffer write — in subscript (`buf[i] = e`) or method
    /// (`buf.set(i, e)`) form, or through an `out` argument anywhere in the
    /// expression — and propagate index-derivation taint through a
    /// plain identifier reassignment.
    fn check_write_expression(
        &mut self,
        expr: &Expression,
        buffers: &HashSet<String>,
        buffer_derived: &mut Derivations,
        buffer_aliases: &mut HashSet<String>,
    ) {
        if let ExpressionKind::Assignment(lhs, op, rhs) = &expr.node {
            let walk = (buffers, &mut *buffer_derived, &mut *buffer_aliases);
            if self.walk_branching_expression(rhs, walk) {
                let target = lhs.expression();
                self.check_held_expression(target, buffers, buffer_derived, buffer_aliases);
                self.check_store(target, buffers, buffer_derived, buffer_aliases);
            } else {
                self.check_held_expression(expr, buffers, buffer_derived, buffer_aliases);
            }
            let reassigned = (lhs.as_ref(), *op, rhs.as_ref());
            self.propagate_reassignment_taint(reassigned, buffer_derived, buffers, buffer_aliases);
            return;
        }
        let walk = (buffers, &mut *buffer_derived, &mut *buffer_aliases);
        if !self.walk_branching_expression(expr, walk) {
            self.check_held_expression(expr, buffers, buffer_derived, buffer_aliases);
            self.check_method_set_write(expr, buffers, buffer_derived, buffer_aliases);
        }
    }

    /// Check a value a statement holds — an initializer, a returned value —
    /// walking it as its statements are when it holds branches of its own.
    fn check_value_expression(&mut self, value: &Expression, walk: WalkState<'_>) {
        let (buffers, buffer_derived, buffer_aliases) = walk;
        let branching = (buffers, &mut *buffer_derived, &mut *buffer_aliases);
        if !self.walk_branching_expression(value, branching) {
            self.check_held_expression(value, buffers, buffer_derived, buffer_aliases);
        }
    }

    /// Walk an expression that holds statements or branches of its own — a
    /// `match`, a block, a conditional — the way the statements holding them
    /// are walked, so a store in an arm or a branch is checked and a local an
    /// arm declares is tracked. `false` for any other expression.
    fn walk_branching_expression(
        &mut self,
        expr: &Expression,
        (buffers, buffer_derived, buffer_aliases): WalkState<'_>,
    ) -> bool {
        match &expr.node {
            ExpressionKind::Match(scrutinee, arms) => {
                self.check_held_expression(scrutinee, buffers, buffer_derived, buffer_aliases);
                let guards = arms.iter().filter_map(|arm| arm.guard.as_deref());
                let shared = buffer_derived.is_uniform(scrutinee)
                    && guards
                        .into_iter()
                        .all(|guard| buffer_derived.is_uniform(guard));
                let paths: Vec<Path<'_>> = arms.iter().map(Path::Arm).collect();
                let walk = (buffers, buffer_derived, buffer_aliases);
                self.walk_paths(&paths, false, choice_by(shared), walk);
            }
            ExpressionKind::Block(statements, tail) => {
                for statement in statements {
                    self.walk_writes_with_aliases(
                        statement,
                        buffers,
                        buffer_derived,
                        buffer_aliases,
                    );
                }
                self.check_write_expression(tail, buffers, buffer_derived, buffer_aliases);
            }
            ExpressionKind::Conditional(condition, then_value, else_value, _) => {
                self.check_held_expression(condition, buffers, buffer_derived, buffer_aliases);
                let choice = choice_by(buffer_derived.is_uniform(condition));
                let mut paths = vec![Path::Value(then_value)];
                paths.extend(else_value.as_deref().map(Path::Value));
                let walk = (buffers, buffer_derived, buffer_aliases);
                self.walk_paths(&paths, else_value.is_none(), choice, walk);
            }
            _ => return false,
        }
        true
    }

    /// Check an expression a statement holds: each local it hands to an `out`
    /// parameter is no longer one per thread — the callee may write any
    /// value to it — and each buffer element it hands to one is a write.
    fn check_held_expression(
        &mut self,
        expr: &Expression,
        buffers: &HashSet<String>,
        buffer_derived: &mut Derivations,
        buffer_aliases: &HashSet<String>,
    ) {
        let mut written = Vec::new();
        let mut stores = Vec::new();
        visit_expression_buffer_writes(expr, &self.out_arguments, &mut |root, write| {
            if let BufferWrite::Store { target } = write {
                stores.push(target);
            }
            collect_out_root(root, write, &mut written)
        });
        buffer_derived.extend(written);
        self.check_out_argument_writes(expr, buffers, buffer_derived, buffer_aliases);
        for target in stores {
            self.check_store(target, buffers, buffer_derived, buffer_aliases);
        }
    }

    /// Flag each place in `expr` handed to an `out` parameter whose root is a
    /// checkable buffer (or an alias of one) when the subscript taken on the
    /// buffer is not provably unique per thread. A buffer handed out whole,
    /// or through a field, is written by every thread, so it is flagged too.
    fn check_out_argument_writes(
        &mut self,
        expr: &Expression,
        buffers: &HashSet<String>,
        buffer_derived: &Derivations,
        buffer_aliases: &HashSet<String>,
    ) {
        let mut shared: Vec<&str> = Vec::new();
        visit_expression_buffer_writes(expr, &self.out_arguments, &mut |root, write| {
            let index = match write {
                BufferWrite::Out { index } => index,
                BufferWrite::Store { .. } | BufferWrite::Atomic => return,
            };
            let is_checkable = buffers.contains(root) || buffer_aliases.contains(root);
            let is_unique = index.is_some_and(|index| buffer_derived.is_one_per_thread(index));
            if is_checkable && !is_unique {
                shared.push(root);
            }
        });
        for buffer in shared {
            self.report_concurrent_write(buffer, expr.span);
        }
    }

    /// Flag a store into `target` — `buf[index] = e`, or a store into a
    /// member of the element (`buf[index].x = e`) — when `buf` is a checkable
    /// buffer (or an alias of one) and `index` is not provably unique per
    /// thread.
    fn check_store(
        &mut self,
        target: &Expression,
        buffers: &HashSet<String>,
        buffer_derived: &Derivations,
        buffer_aliases: &HashSet<String>,
    ) {
        let Some((buf, index)) = buffer_subscript(target) else {
            return;
        };
        let is_checkable = buffers.contains(buf) || buffer_aliases.contains(buf);
        if is_checkable && !buffer_derived.is_one_per_thread(index) {
            self.report_concurrent_write(buf, target.span);
        }
    }

    /// Flag a method-form write `buf.set(index, value)` when `buf` is a checkable
    /// buffer (or an alias of one) and `index` is not provably unique per thread.
    /// This mirrors the subscript path for the collection index-write method.
    fn check_method_set_write(
        &mut self,
        expr: &Expression,
        buffers: &HashSet<String>,
        buffer_derived: &Derivations,
        buffer_aliases: &HashSet<String>,
    ) {
        let ExpressionKind::Call(callee, args) = &expr.node else {
            return;
        };
        let ExpressionKind::Member(receiver, method) = &callee.node else {
            return;
        };
        if !is_named_method(method, INDEX_SET_METHOD) || args.len() != 2 {
            return;
        }
        if let ExpressionKind::Identifier(buf, _) = &receiver.node {
            let is_checkable = buffers.contains(buf) || buffer_aliases.contains(buf);
            if is_checkable && !buffer_derived.is_one_per_thread(&args[0]) {
                self.report_concurrent_write(buf, expr.span);
            }
        }
    }

    /// Rebind a local an assignment writes (`name = rhs`, `name op= rhs`) to
    /// the form the assignment gives it. A local assigned a buffer or an
    /// alias of one becomes an alias, and stays one (fail-closed).
    fn propagate_reassignment_taint(
        &self,
        (lhs, op, rhs): (&LeftHandSideExpression, AssignmentOp, &Expression),
        buffer_derived: &mut Derivations,
        buffers: &HashSet<String>,
        buffer_aliases: &mut HashSet<String>,
    ) {
        let LeftHandSideExpression::Identifier(name_expr) = lhs else {
            return;
        };
        let ExpressionKind::Identifier(name, _) = &name_expr.node else {
            return;
        };
        if let Some(op) = op.binary_op() {
            buffer_derived.bind_compound(name, op, rhs);
            return;
        }
        if let ExpressionKind::Identifier(source, _) = &rhs.node {
            if buffers.contains(source) || buffer_aliases.contains(source) {
                buffer_aliases.insert(name.clone());
                return;
            }
        }
        buffer_derived.bind(name, rhs);
    }

    /// Emit the concurrent-write diagnostic for a buffer written at a
    /// non-injective index.
    fn report_concurrent_write(&mut self, buffer: &str, span: Span) {
        self.report_error(
            DiagnosticCode::TarGpuParallelConstruct,
            format!(
                "concurrent write to gpu buffer '{buffer}': the index is not provably unique per \
                 thread, so parallel threads may write the same element. Index by the per-thread \
                 coordinate (a 'forall' variable or 'kernel.global_idx', or a linear function of \
                 it), or use an atomic element ('Array<Atomic<T>, N>')."
            ),
            span,
        );
    }
}

/// The state a walk carries into a nested loop: the checkable buffers, the
/// locals that are not one per thread and the aliases of a buffer.
type WalkState<'w> = (
    &'w HashSet<String>,
    &'w mut Derivations,
    &'w mut HashSet<String>,
);

/// One path of a branch: a statement, a value a conditional yields, or a
/// `match` arm.
#[derive(Clone, Copy)]
enum Path<'p> {
    Statement(&'p Statement),
    Value(&'p Expression),
    Arm(&'p MatchBranch),
}

impl Path<'_> {
    /// Adds every local the path assigns, or hands to an `out` parameter,
    /// to `assigned`.
    fn collect_assigned(&self, outs: &dyn OutArgumentQuery, assigned: &mut Vec<String>) {
        let mut sink =
            |root: &str, write: BufferWrite<'_>| collect_assigned_root(root, write, assigned);
        match self {
            Path::Statement(stmt) => visit_buffer_writes(stmt, outs, &mut sink),
            Path::Value(value) => visit_expression_buffer_writes(value, outs, &mut sink),
            Path::Arm(arm) => {
                if let Some(guard) = &arm.guard {
                    visit_expression_buffer_writes(guard, outs, &mut sink);
                }
                visit_buffer_writes(&arm.body, outs, &mut sink);
            }
        }
    }
}

/// How threads choose a path by a decision `is_shared` says is the same for
/// every thread.
fn choice_by(is_shared: bool) -> Choice {
    if is_shared {
        Choice::Shared
    } else {
        Choice::PerThread
    }
}

/// Collects `root` when `write` assigns it or hands it to an `out` parameter.
fn collect_assigned_root(root: &str, write: BufferWrite<'_>, assigned: &mut Vec<String>) {
    match write {
        BufferWrite::Store { .. } | BufferWrite::Out { .. } => assigned.push(root.to_string()),
        BufferWrite::Atomic => {}
    }
}

/// Collects `root`, the binding a place handed to an `out` parameter starts
/// at, which the call writes with a value no thread index bounds.
fn collect_out_root(root: &str, write: BufferWrite<'_>, written: &mut Vec<String>) {
    match write {
        BufferWrite::Out { .. } => written.push(root.to_string()),
        BufferWrite::Store { .. } | BufferWrite::Atomic => {}
    }
}

/// True if `elem` is an `Atomic<T>` element type.
fn is_atomic_element(elem: &Type) -> bool {
    matches!(&elem.kind, TypeKind::Custom(name, _) if name == ATOMIC_TYPE_NAME)
}

/// True if `method` is the identifier `name` (a method selector expression).
fn is_named_method(method: &Expression, name: &str) -> bool {
    matches!(&method.node, ExpressionKind::Identifier(m, _) if m == name)
}

/// The buffer a place written through steps into, with the index taken on
/// it: `buf` and `i` for `buf[i]`, `buf[i].x` and `buf[i][j]`; `None` for a
/// place rooted at no subscript of a named value.
fn buffer_subscript(place: &Expression) -> Option<(&str, &Expression)> {
    match &place.node {
        ExpressionKind::Index(base, index) => match &base.node {
            ExpressionKind::Identifier(name, _) => Some((name, index)),
            _ => buffer_subscript(base),
        },
        ExpressionKind::Member(object, _) => buffer_subscript(object),
        _ => None,
    }
}

/// Whether a `forall` over `iterable` — one range, or a tuple of them —
/// runs exactly one thread: every range's bounds are integer literals one
/// apart (`0..1`, `3..=3`).
fn runs_one_thread(iterable: &Expression) -> bool {
    match &iterable.node {
        ExpressionKind::Tuple(ranges) => !ranges.is_empty() && ranges.iter().all(runs_one_thread),
        ExpressionKind::Range(start, Some(end), kind) => {
            let (Some(start), Some(end)) = (integer_literal(start), integer_literal(end)) else {
                return false;
            };
            let width = match kind {
                RangeExpressionType::Exclusive => end.checked_sub(start),
                RangeExpressionType::Inclusive => {
                    end.checked_sub(start).and_then(|span| span.checked_add(1))
                }
                RangeExpressionType::IterableObject => None,
            };
            width == Some(1)
        }
        _ => false,
    }
}

/// The value of `expr` when it is an integer literal.
fn integer_literal(expr: &Expression) -> Option<i128> {
    match &expr.node {
        ExpressionKind::Literal(Literal::Integer(value)) => Some(value.to_i128()),
        _ => None,
    }
}
