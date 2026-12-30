// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Race check for GPU kernel bodies.
//!
//! A kernel launches one thread per point of its domain. A kernel compiles
//! only if no element one thread writes can be read or written by another
//! thread of the launch. The walk records every access to a buffer the
//! kernel may write — each store, each place handed to an `out` parameter,
//! each `buf.set(i, v)` and each subscript read — with its index read as an
//! affine form over the thread coordinates ([`thread_indexes`]). Once the
//! body is walked, every pair of accesses to one buffer where at least one
//! is a write is compared over the launch domain ([`launch_domain`]), each
//! write with itself too: a write is one per thread, two writes reach apart
//! elements, and a read never reaches an element another thread writes. An
//! access whose index is no affine form — a buffer read used as a subscript
//! (scatter), a division or modulo of a coordinate, a call, a product of two
//! coordinates — is compared with nothing and refused beside a write. Static
//! race-freedom is undecidable in general; the check refuses what it cannot
//! prove, never the other way round.
//!
//! A thread coordinate is a `forall` loop variable (for the `forall`
//! surface), running over its range, or, for the explicit-launch `gpu fn`
//! surface, a thread's block and its place in the block
//! (`kernel.block_idx.x`, `kernel.thread_idx.y`), `kernel.global_idx` being
//! the two combined. A `gpu fn` cannot see its launch: an access whose index
//! is no affine form is refused in its body, and every other comparison
//! runs at each launch, over that launch's grid and block ([`launches`]).
//! Kernel builtins are scalars, never buffers. A nested CPU loop variable is
//! *not* a coordinate — every thread runs the full nested range — so an
//! index that depends on it is no affine form.
//!
//! Both surfaces route through the same walk. They differ only in how the set of
//! checked buffers is discovered: the `forall` pass takes the captured
//! bindings; the `gpu fn` pass takes the buffer-typed parameters.
//!
//! A call may sit in any expression a statement holds — a condition, a
//! range, an initializer, a returned value — and each is checked, and an
//! access in a `match` arm, a block or a conditional's branch is checked as
//! the statement holding it is. A local handed to an `out` parameter has no
//! affine form after the call: the callee may write any value to it. A
//! buffer a call is handed whole is accessed where the callee's body
//! accesses it, read with the call's arguments in place of its parameters
//! ([`called_reads`]); a call the walk cannot see through reads it at no
//! index.
//!
//! A local's form follows every path to a use. Where the paths of an `if`,
//! a `match` or a conditional meet, each local a path assigns is joined
//! (`Derivations::join`), and a pattern binding takes the scrutinee's
//! sharing. A loop's body is walked from the state at its head, where every
//! local the body assigns is no affine form, since a later pass reads what an
//! earlier one left; the loop leaves that state behind. A local once made an
//! alias of a buffer stays one, on every path and every later pass, and its
//! accesses are compared with those of every checked buffer.
//!
//! A guard leaves an access to the threads that pass it. Each path of an
//! `if`, an `unless`, a conditional or a `match` is walked with the
//! equalities that hold on it pinned ([`guard_conditions`],
//! [`pinned_threads`]): the `then` of `if i == 0`, the `else` of
//! `if i != 0`, an arm matching the literal `0` on `i`, an arm guard
//! comparing by `==`. Where one path of an `if` always leaves the block
//! (`if i != 0: return`), the rest of the block runs on the other and is
//! walked with its equalities pinned; what follows the block is not. A write
//! every coordinate of whose launch is pinned is made by one thread and
//! races nobody alone, whatever its index, though it is still compared with
//! the kernel's other accesses.
//!
//! The walk also records each effect the accesses do not ([`idle_threads`]):
//! an atomic operation, a write to a name from outside the kernel, and an
//! operation the threads make together. A kernel every effect of which sits
//! under a guard pinning a coordinate launches threads along it that do
//! nothing, and is warned of them with the narrowed launch.
//!
//! A `shared` array a `gpu fn` declares is one per workgroup: the threads of
//! one workgroup reach the same elements, and each workgroup has a copy of
//! its own. Its writes are recorded like a buffer's and each is compared
//! with itself at each launch over the threads of one workgroup, the block
//! a thread runs in being the same for both sides. A copy of it into a
//! local is the thread's own, never an alias.
//!
//! The escape hatch is an atomic element (`Array<Atomic<T>, N>`), whose
//! writes are race-free by construction and exempt from this pass, in a
//! buffer or in a `shared` array alike ([`TypeChecker::atomic_buffers`]).

mod accesses;
mod called_reads;
mod casts;
mod guard_conditions;
mod idle_threads;
mod kernel_reads;
mod launch_domain;
mod launch_narrowing;
mod launches;
mod pending_walks;
mod pinned_threads;
mod poly;
mod thread_indexes;

use crate::diagnostics::DiagnosticCode;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use crate::ast::captures::{collect_free_identifiers_excluding, collect_free_identifiers_expr};
use crate::ast::common::Parameter;
use crate::ast::expression::{
    Expression, ExpressionKind, LeftHandSideExpression, RangeExpressionType,
};
use crate::ast::formatter::expression_text;
use crate::ast::gpu_writes::{
    visit_buffer_writes, visit_declarations, visit_expression_buffer_accesses,
    visit_expression_buffer_writes, visit_expressions, BufferWrite, OutArgumentQuery,
};
use crate::ast::operator::AssignmentOp;
use crate::ast::pattern::MatchBranch;
use crate::ast::place_path::{binding_name, named_place, PathLink};
use crate::ast::statement::{IfStatementType, Statement, StatementKind, VariableDeclaration};
use crate::ast::types::{Type, TypeKind, ATOMIC_TYPE_NAME};
use crate::error::syntax::Span;
use crate::type_checker::context::Context;
use crate::type_checker::escape_analysis::collect_pattern_bindings;
use crate::type_checker::field_bindings::with_field_bindings;
use crate::type_checker::place_reads::{index_spelling, place_spelling};
use crate::type_checker::utils::captured_buffer_element;
use crate::type_checker::{DeclaredFunction, TypeChecker};
use accesses::{Access, AccessKind, AccessOrigin, Guard, MemoryScope};
use casts::CastTarget;
use guard_conditions::{arm_equalities, equalities_where, guard_inside};
use idle_threads::Effects;
use launch_domain::{Coordinate, LaunchDomain};
pub(crate) use launches::{KernelAccesses, KernelLaunch};
pub(crate) use pending_walks::PendingWalk;
use pending_walks::WalkSite;
use poly::Poly;
use thread_indexes::{Choice, Derivations, IndexForm};

/// The index-write collection method (`buf.set(index, value)`), the method-form
/// equivalent of a `buf[index] = value` subscript write.
const INDEX_SET_METHOD: &str = "set";

/// What a kernel's walk carries: the names it sees from outside, what it
/// knows of each local, the locals that alias a buffer, the guards around
/// the statement it is at, every access and effect recorded, and the
/// functions whose bodies it is inside, outermost first, reached through
/// calls handed a buffer ([`called_reads`]).
struct KernelWalk {
    names: KernelNames,
    derived: Derivations,
    aliases: HashSet<String>,
    guard: Guard,
    accesses: Vec<Access>,
    effects: Effects,
    calls: Vec<DeclaredFunction>,
}

/// The names a kernel body sees from outside it: the buffers whose
/// accesses it checks, the buffers of atomic elements, and every name
/// captured or passed in; and the `shared` arrays the body declares, whose
/// accesses it checks over one workgroup.
#[derive(Debug)]
struct KernelNames {
    buffers: HashSet<String>,
    atomics: HashSet<String>,
    outer: HashSet<String>,
    workgroup: HashSet<String>,
}

impl KernelWalk {
    /// Whether `name` is a checked buffer, an alias of one, or a `shared`
    /// array.
    fn is_checked(&self, name: &str) -> bool {
        self.is_aliasable(name) || self.names.workgroup.contains(name)
    }

    /// Whether a local bound to `name` aliases it: `name` is a checked
    /// buffer or an alias of one. A copy of a `shared` array is the
    /// thread's own.
    fn is_aliasable(&self, name: &str) -> bool {
        self.names.buffers.contains(name) || self.aliases.contains(name)
    }

    /// The threads that reach the elements `buffer` holds.
    fn scope_of(&self, buffer: &str) -> MemoryScope {
        if self.names.workgroup.contains(buffer) {
            MemoryScope::Workgroup
        } else {
            MemoryScope::Launch
        }
    }

    /// Records the write to `root` as an effect, when `root` is a name from
    /// outside the kernel the accesses do not record: an atomic buffer, a
    /// scalar.
    fn record_outer_write(&mut self, root: &str) {
        if self.names.outer.contains(root) && !self.is_checked(root) {
            self.effects.record(&self.guard);
        }
    }

    /// Records an access of `kind` to `buffer` at `index` (`None` for the
    /// buffer handed on whole) through `place`, or at `span` when no
    /// subscript spells it.
    fn record(
        &mut self,
        (kind, buffer): (AccessKind, &str),
        index: Option<&Expression>,
        place: Option<&Expression>,
        span: Span,
    ) {
        if !self.is_checked(buffer) {
            return;
        }
        let form = index.and_then(|index| self.derived.form_of(index));
        let spelled = match (place, index) {
            (Some(place), _) => expression_text(place),
            (None, Some(index)) => format!("{buffer}[{}]", expression_text(index)),
            (None, None) => buffer.to_string(),
        };
        let span = place.map_or(span, |place| place.span);
        self.push_access((kind, buffer), (form, spelled), span, AccessOrigin::Place);
    }

    /// Records the read a loop over `buffer`, at `span`, makes of every
    /// element of it.
    fn record_loop_read(&mut self, buffer: &str, span: Span) {
        if !self.is_checked(buffer) {
            return;
        }
        let access = (AccessKind::Read, buffer);
        self.push_access(access, (None, buffer.to_string()), span, AccessOrigin::Loop);
    }

    /// Pushes the access of `kind` to `buffer` at the index `form`, spelled
    /// `place`, under the current guards.
    fn push_access(
        &mut self,
        (kind, buffer): (AccessKind, &str),
        (form, place): (Option<IndexForm>, String),
        span: Span,
        origin: AccessOrigin,
    ) {
        self.accesses.push(Access {
            kind,
            buffer: buffer.to_string(),
            is_alias: self.aliases.contains(buffer),
            scope: self.scope_of(buffer),
            form,
            outgrows_a_cast: false,
            place,
            span,
            guard: self.guard.clone(),
            origin,
        });
    }
}

impl KernelWalk {
    /// Records a write of `buffer` at `index` spelled `place`, reached by
    /// no subscript of its own (`buf.set(i, v)`).
    fn record_spelled(
        &mut self,
        kind: AccessKind,
        buffer: &str,
        index: &Expression,
        place: String,
        span: Span,
    ) {
        if !self.is_checked(buffer) {
            return;
        }
        let form = self.derived.form_of(index);
        self.push_access((kind, buffer), (form, place), span, AccessOrigin::Place);
    }
}

impl TypeChecker {
    /// Refuse every race on a captured non-atomic gpu buffer in a `forall`
    /// pass over `iterable`. Called once per pass after its body is
    /// type-checked, while the loop variables and captures are still
    /// resolvable in `context`; the walk is made once every function body
    /// is checked ([`pending_walks`]).
    pub(crate) fn check_concurrent_writes(
        &mut self,
        (decls, iterable): (&[VariableDeclaration], &Expression),
        body: &Statement,
        context: &Context,
    ) {
        let loop_vars: HashSet<String> = decls.iter().map(|d| d.name.clone()).collect();
        let captured = with_field_bindings(
            collect_free_identifiers_excluding(body, &loop_vars),
            context,
        );
        let atomics = self.atomic_buffers(&captured, body, context);
        self.refuse_plain_atomic_stores(body, &atomics);
        let buffers = self.captured_checkable_buffers(body, &loop_vars, context);
        if buffers.is_empty() && atomics.is_empty() {
            return;
        }
        let mut named = captured.clone();
        named.extend(collect_free_identifiers_expr(iterable));
        let mut derived = Derivations::with_constants(constants_of(&named, context));
        derived.bind_coordinates(&loop_vars);
        let domain = LaunchDomain::new(forall_coordinates(decls, iterable, &derived));
        derived.bound_coordinates(domain.numeric_ranges());
        let names = KernelNames {
            buffers,
            atomics,
            outer: captured,
            workgroup: HashSet::new(),
        };
        let site = WalkSite::Pass {
            decls: decls.to_vec(),
            iterable: iterable.clone(),
            domain,
        };
        self.defer_kernel_walk(body, (names, derived), site);
    }

    /// Refuse every race on a non-atomic buffer parameter in an
    /// explicit-launch `gpu fn` body. Called once per GPU function after its body
    /// is type-checked, while the parameters are still resolvable in `context`;
    /// the walk is made once every function body is checked ([`pending_walks`]).
    /// Thread uniqueness here is carried by `kernel.global_idx`/`thread_idx`
    /// rather than a `forall` loop variable.
    pub(crate) fn check_kernel_concurrent_writes(
        &mut self,
        name: &str,
        params: &[Parameter],
        body: &Statement,
        context: &Context,
    ) {
        let parameters: HashSet<String> = params.iter().map(|p| p.name.clone()).collect();
        let atomics = self.atomic_buffers(&parameters, body, context);
        self.refuse_plain_atomic_stores(body, &atomics);
        let buffers = self.parameter_checkable_buffers(params, context);
        if buffers.is_empty() && atomics.is_empty() {
            return;
        }
        let free = collect_free_identifiers_excluding(body, &parameters);
        let derived = Derivations::with_constants(constants_of(&free, context));
        let names = KernelNames {
            buffers,
            atomics,
            outer: parameters,
            workgroup: HashSet::new(),
        };
        let site = WalkSite::Kernel(name.to_string());
        self.defer_kernel_walk(body, (names, derived), site);
    }

    /// Every access a kernel body makes to one of the buffers `names`
    /// checks, and its other effects.
    fn kernel_accesses_to(
        &mut self,
        body: &Statement,
        names: KernelNames,
        derived: Derivations,
    ) -> (Vec<Access>, Effects) {
        let mut walk = KernelWalk {
            names,
            derived,
            aliases: HashSet::new(),
            guard: Guard::default(),
            accesses: Vec::new(),
            effects: Effects::default(),
            calls: Vec::new(),
        };
        self.walk_statement(body, &mut walk);
        (walk.accesses, walk.effects)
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
        let captured =
            with_field_bindings(collect_free_identifiers_excluding(body, loop_vars), context);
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

    /// The buffers of `Atomic` elements a kernel body reaches: each of
    /// `outer`, the names it sees from outside, that resolves to one in
    /// `context`, and each `shared` array it declares, at any depth, of a type
    /// that is one.
    fn atomic_buffers(
        &mut self,
        outer: &HashSet<String>,
        body: &Statement,
        context: &Context,
    ) -> HashSet<String> {
        let mut atomics: HashSet<String> = (outer.iter())
            .filter(|name| {
                (context.resolve_info(name)).is_some_and(|info| is_atomic_buffer(&info.ty))
            })
            .cloned()
            .collect();
        let mut shared = Vec::new();
        visit_declarations(body, &self.out_arguments, &mut |decl| {
            if let (true, Some(written)) = (decl.is_shared, decl.typ.as_deref()) {
                shared.push((decl.name.as_str(), written));
            }
        });
        for (name, written) in shared {
            if is_atomic_buffer(&self.resolve_type_expression(written, context)) {
                atomics.insert(name.to_string());
            }
        }
        atomics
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
        let outs = &self.out_arguments;
        visit_buffer_writes(body, outs, &mut |root, write| {
            let BufferWrite::Store { target } = write else {
                return;
            };
            if let Some((buffer, index)) = buffer_subscript(target, outs) {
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

    /// Walk a statement of the body. Every expression a statement holds is
    /// checked — a condition, a range, an initializer, a returned value —
    /// since any of them may read a buffer or hand an element to an `out`
    /// parameter.
    fn walk_statement(&mut self, stmt: &Statement, walk: &mut KernelWalk) {
        match &stmt.node {
            StatementKind::Block(stmts) => self.walk_block(stmts, None, walk),
            StatementKind::Variable(decls, _) => self.walk_declarations(decls, walk),
            StatementKind::Expression(expr) => self.walk_expression_statement(expr, walk),
            StatementKind::Return(value) => {
                if let Some(value) = value {
                    self.walk_value(value, walk);
                }
            }
            StatementKind::If(cond, then_branch, else_branch, kind) => {
                self.walk_if(cond, (then_branch, else_branch.as_deref()), kind, walk);
            }
            StatementKind::While(cond, loop_body, _) => {
                self.walk_loop(Some(cond), loop_body, walk);
            }
            StatementKind::For(decls, iterable, loop_body) => {
                self.walk_held(iterable, walk);
                record_iterated_buffer(iterable, &self.out_arguments, walk);
                self.walk_nested_loop(decls, loop_body, walk);
            }
            StatementKind::GpuFrame(decls, iterable, loop_body)
            | StatementKind::Forall {
                vars: decls,
                iterable,
                body: loop_body,
                ..
            } => {
                self.walk_held(iterable, walk);
                self.walk_nested_loop(decls, loop_body, walk);
            }
            StatementKind::GpuFrameBlock(block) => self.walk_statement(block, walk),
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

    /// Walk the statements of a block, then its `tail` value. The code after
    /// an `if` one of whose paths always leaves the block runs under the
    /// guard of the other path, until the block ends.
    fn walk_block(
        &mut self,
        statements: &[Statement],
        tail: Option<&Expression>,
        walk: &mut KernelWalk,
    ) {
        let outer = walk.guard.clone();
        for statement in statements {
            let StatementKind::If(cond, then_branch, else_branch, kind) = &statement.node else {
                self.walk_statement(statement, walk);
                continue;
            };
            let branches = (then_branch.as_ref(), else_branch.as_deref());
            if let Some(rest) = self.walk_if(cond, branches, kind, walk) {
                walk.guard = rest;
            }
        }
        if let Some(tail) = tail {
            self.walk_expression_statement(tail, walk);
        }
        walk.guard = outer;
    }

    /// Walk an `if` or an `unless` on `cond`, each path under the guard the
    /// condition leaves it. When one path always leaves the block, the
    /// guard of the other, which the code after the statement runs under.
    fn walk_if(
        &mut self,
        cond: &Expression,
        (then_branch, else_branch): (&Statement, Option<&Statement>),
        kind: &IfStatementType,
        walk: &mut KernelWalk,
    ) -> Option<Guard> {
        self.walk_held(cond, walk);
        let choice = choice_by(walk.derived.is_uniform(cond));
        let [then_guard, else_guard] = branch_guards(cond, kind, walk);
        let rest = match (
            leaves_block(then_branch),
            else_branch.is_some_and(leaves_block),
        ) {
            (true, false) => Some(else_guard.clone()),
            (false, true) => Some(then_guard.clone()),
            (true, true) | (false, false) => None,
        };
        let mut paths = vec![Path::Statement(then_branch)];
        paths.extend(else_branch.map(Path::Statement));
        let guards = [then_guard, else_guard];
        self.walk_paths(&paths, else_branch.is_none(), (choice, &guards), walk);
        rest
    }

    /// Check each initializer of `decls`, then record what each declared
    /// local is: an alias of a buffer, or the form of its initializer.
    fn walk_declarations(&mut self, decls: &[VariableDeclaration], walk: &mut KernelWalk) {
        for init in decls.iter().filter_map(|d| d.initializer.as_deref()) {
            self.walk_value(init, walk);
        }
        for decl in decls {
            if decl.is_shared && !walk.names.atomics.contains(&decl.name) {
                walk.names.workgroup.insert(decl.name.clone());
            }
            let Some(init) = &decl.initializer else {
                continue;
            };
            let outs = &self.out_arguments;
            if let Some(source) = binding_name(init, &|member| outs.names_field_binding(member)) {
                if walk.is_aliasable(&source) {
                    walk.aliases.insert(decl.name.clone());
                    continue;
                }
            }
            walk.derived.bind(&decl.name, init);
        }
    }

    /// Walk a nested CPU loop. Its induction variables are the same across every
    /// `forall`/kernel thread, so an index that depends on them is no affine
    /// form within the loop body; the outer scope's knowledge is restored after.
    fn walk_nested_loop(
        &mut self,
        decls: &[VariableDeclaration],
        loop_body: &Statement,
        walk: &mut KernelWalk,
    ) {
        let tainted: Vec<String> = decls
            .iter()
            .filter(|d| walk.derived.insert(d.name.clone()))
            .map(|d| d.name.clone())
            .collect();
        self.walk_loop(None, loop_body, walk);
        for name in tainted {
            walk.derived.remove(&name);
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
        walk: &mut KernelWalk,
    ) {
        self.settle_loop_aliases(body, walk);
        let mut assigned = Vec::new();
        visit_buffer_writes(body, &self.out_arguments, &mut |root, write| {
            collect_assigned_root(root, write, &mut assigned)
        });
        walk.derived.extend(assigned);
        if let Some(condition) = condition {
            self.walk_held(condition, walk);
        }
        let head = walk.derived.clone();
        self.walk_statement(body, walk);
        walk.derived = head;
    }

    /// Grow the aliases with every local the loop's body makes an alias of a
    /// buffer on any pass, so an access through it on an earlier pass is
    /// recorded too. The body is walked without recording until no pass
    /// adds one; aliases only grow, so this ends.
    fn settle_loop_aliases(&mut self, body: &Statement, walk: &mut KernelWalk) {
        let recorded = (walk.accesses.len(), walk.effects.len());
        let derived = walk.derived.clone();
        let reporting = std::mem::replace(&mut self.suppress_diagnostics, true);
        loop {
            let known = walk.aliases.len();
            self.walk_statement(body, walk);
            walk.derived = derived.clone();
            if walk.aliases.len() == known {
                break;
            }
        }
        self.suppress_diagnostics = reporting;
        walk.accesses.truncate(recorded.0);
        walk.effects.truncate(recorded.1);
    }

    /// Walk each of `paths` from the state before them, then rebind every
    /// local any of them assigns to the form it has where they meet; with
    /// `falls_through`, control may also pass none of them. The threads
    /// choose among the paths by `choice`, and each path is walked under
    /// the guard of the same position in `guards`, which holds one per path.
    fn walk_paths(
        &mut self,
        paths: &[Path<'_>],
        falls_through: bool,
        (choice, guards): (Choice, &[Guard]),
        walk: &mut KernelWalk,
    ) {
        let before = walk.derived.clone();
        let outer = walk.guard.clone();
        let mut outcomes = Vec::with_capacity(paths.len() + 1);
        let mut assigned = Vec::new();
        for (path, guard) in paths.iter().zip(guards) {
            walk.derived = before.clone();
            walk.guard = guard.clone();
            self.walk_path(*path, choice, walk);
            path.collect_assigned(&self.out_arguments, &mut assigned);
            outcomes.push(std::mem::replace(&mut walk.derived, before.clone()));
        }
        walk.guard = outer;
        if falls_through {
            outcomes.push(before);
        }
        walk.derived.join(&outcomes, &assigned, choice);
    }

    /// Walk one path of a branch. A `match` arm binds its pattern's names
    /// first: a shared value when every thread takes the same arm, else no
    /// affine form; its body runs under the equalities its guard holds
    /// too, read once the pattern's names are bound.
    fn walk_path(&mut self, path: Path<'_>, choice: Choice, walk: &mut KernelWalk) {
        match path {
            Path::Statement(stmt) => self.walk_statement(stmt, walk),
            Path::Value(value) => self.walk_expression_statement(value, walk),
            Path::Arm(arm) => {
                let mut bound = HashSet::new();
                (arm.patterns.iter())
                    .for_each(|pattern| collect_pattern_bindings(pattern, &mut bound));
                for name in bound {
                    match choice {
                        Choice::Shared => walk.derived.bind_uniform(&name),
                        Choice::PerThread => _ = walk.derived.insert(name),
                    }
                }
                if let Some(guard) = &arm.guard {
                    self.walk_held(guard, walk);
                    let equalities = equalities_where(guard, true);
                    walk.guard = guard_inside(&walk.guard, &walk.derived, &equalities);
                }
                self.walk_statement(&arm.body, walk);
            }
        }
    }

    /// Walk an expression a statement is made of: an assignment records its
    /// store and rebinds the local it writes; an expression holding branches
    /// of its own is walked as its statements are.
    fn walk_expression_statement(&mut self, expr: &Expression, walk: &mut KernelWalk) {
        if let ExpressionKind::Assignment(lhs, op, rhs) = &expr.node {
            if self.walk_branching(rhs, walk) {
                let target = lhs.expression();
                self.walk_held(target, walk);
                record_store(target, &self.out_arguments, walk);
            } else {
                self.walk_held(expr, walk);
            }
            rebind_assigned(lhs, *op, rhs, &self.out_arguments, walk);
            return;
        }
        if !self.walk_branching(expr, walk) {
            self.walk_held(expr, walk);
            record_set_call(expr, &self.out_arguments, walk);
        }
    }

    /// Walk a value a statement holds — an initializer, a returned value —
    /// as its statements are when it holds branches of its own.
    fn walk_value(&mut self, value: &Expression, walk: &mut KernelWalk) {
        if !self.walk_branching(value, walk) {
            self.walk_held(value, walk);
        }
    }

    /// Walk an expression that holds statements or branches of its own — a
    /// `match`, a block, a conditional — the way the statements holding them
    /// are walked, so an access in an arm or a branch is recorded and a
    /// local an arm declares is tracked. `false` for any other expression.
    fn walk_branching(&mut self, expr: &Expression, walk: &mut KernelWalk) -> bool {
        match &expr.node {
            ExpressionKind::Match(scrutinee, arms) => {
                self.walk_held(scrutinee, walk);
                let guards = arms.iter().filter_map(|arm| arm.guard.as_deref());
                let shared = walk.derived.is_uniform(scrutinee)
                    && guards
                        .into_iter()
                        .all(|guard| walk.derived.is_uniform(guard));
                let paths: Vec<Path<'_>> = arms.iter().map(Path::Arm).collect();
                let guards: Vec<Guard> = (arms.iter())
                    .map(|arm| {
                        let equalities = arm_equalities(scrutinee, arm);
                        guard_inside(&walk.guard, &walk.derived, &equalities)
                    })
                    .collect();
                self.walk_paths(&paths, false, (choice_by(shared), &guards), walk);
            }
            ExpressionKind::Block(statements, tail) => {
                self.walk_block(statements, Some(tail), walk);
            }
            ExpressionKind::Conditional(then_value, condition, else_value, kind) => {
                self.walk_held(condition, walk);
                let choice = choice_by(walk.derived.is_uniform(condition));
                let mut paths = vec![Path::Value(then_value)];
                paths.extend(else_value.as_deref().map(Path::Value));
                let guards = branch_guards(condition, kind, walk);
                self.walk_paths(&paths, else_value.is_none(), (choice, &guards), walk);
            }
            _ => return false,
        }
        true
    }

    /// Walk an expression a statement holds: record each element it reads,
    /// each store it makes and each place it hands to an `out` parameter (a
    /// write, whatever the callee does); a local it hands to one has no form
    /// after the call. A buffer a call is handed whole is read where the
    /// callee's body reads it ([`called_reads`]).
    fn walk_held(&mut self, expr: &Expression, walk: &mut KernelWalk) {
        let mut written = Vec::new();
        let mut stores = Vec::new();
        let mut outs = Vec::new();
        let mut reads = Vec::new();
        let mut roots = Vec::new();
        visit_expression_buffer_accesses(
            expr,
            &self.out_arguments,
            &mut |root, write| {
                match write {
                    BufferWrite::Store { target } => stores.push(target),
                    BufferWrite::Out { index } => {
                        roots.push(root.to_string());
                        outs.push((root.to_string(), index));
                    }
                    BufferWrite::Atomic => roots.push(root.to_string()),
                }
                collect_out_root(root, write, &mut written)
            },
            &mut |root, index, place| reads.push((root.to_string(), index, place)),
        );
        for root in roots {
            walk.record_outer_write(&root);
        }
        let mut handed = Vec::new();
        visit_expressions(expr, &self.out_arguments, &mut |node| {
            (walk.effects).record_node(node, &walk.guard, &walk.names.atomics);
            if let ExpressionKind::Cast(operand, _) = &node.node {
                if let Some(cast) = self.cast_target(node, operand) {
                    walk.derived.record_cast(node.id, cast);
                }
            }
            handed.extend(names_handed_whole(node, &self.out_arguments));
        });
        for (root, index, place) in reads {
            walk.record(
                (AccessKind::Read, &root),
                Some(index),
                Some(place),
                place.span,
            );
        }
        for (call, (written, root, argument)) in handed {
            let fields = handed_group_fields(&root, walk);
            if fields.is_empty() {
                self.record_handed_buffer((call, written), (&root, argument), walk);
            }
            // A gpu-resident struct handed whole hands each of its fields: the
            // callee's reads through the struct are not walked, so each field
            // is read at no index.
            for field in fields {
                walk.record(
                    (AccessKind::Read, &field),
                    None,
                    Some(argument),
                    argument.span,
                );
            }
        }
        walk.derived.extend(written);
        for (root, index) in outs {
            walk.record((AccessKind::Write, &root), index, None, expr.span);
        }
        for target in stores {
            record_store(target, &self.out_arguments, walk);
        }
    }
}

/// The guards the two paths of an `if` or an `unless` on `condition` run
/// under, inside the current one: the first path where the condition holds
/// for `if` and fails for `unless`, the `else` path the other way round.
fn branch_guards(condition: &Expression, kind: &IfStatementType, walk: &KernelWalk) -> [Guard; 2] {
    let holds_on_first = match kind {
        IfStatementType::If => true,
        IfStatementType::Unless => false,
    };
    [holds_on_first, !holds_on_first].map(|holds| {
        let equalities = equalities_where(condition, holds);
        guard_inside(&walk.guard, &walk.derived, &equalities)
    })
}

/// Whether control never passes `stmt` to the statement after it: a
/// `return`, `break` or `continue`, a block holding one, or an `if` both
/// of whose paths do. A loop or a `match` is never read as one.
fn leaves_block(stmt: &Statement) -> bool {
    match &stmt.node {
        StatementKind::Return(_) | StatementKind::Break | StatementKind::Continue => true,
        StatementKind::Block(stmts) => stmts.iter().any(leaves_block),
        StatementKind::If(_, then_branch, Some(else_branch), _) => {
            leaves_block(then_branch) && leaves_block(else_branch)
        }
        StatementKind::If(_, _, None, _)
        | StatementKind::Variable(..)
        | StatementKind::Expression(_)
        | StatementKind::While(..)
        | StatementKind::For(..)
        | StatementKind::GpuFrame(..)
        | StatementKind::Forall { .. }
        | StatementKind::GpuFrameBlock(_)
        | StatementKind::Empty
        | StatementKind::Use(_, _)
        | StatementKind::Type(_, _)
        | StatementKind::FunctionDeclaration(_)
        | StatementKind::Enum(..)
        | StatementKind::Struct(..)
        | StatementKind::Class(_)
        | StatementKind::Trait(..)
        | StatementKind::RuntimeFunctionDeclaration(..)
        | StatementKind::IntrinsicFunctionDeclaration(..) => false,
    }
}

impl TypeChecker {
    /// What the walk needs of the cast `cast` of `operand`: the types the
    /// type checker recorded for both. `None` when either is missing.
    fn cast_target(&self, cast: &Expression, operand: &Expression) -> Option<CastTarget> {
        let (source, target) = (self.get_type(operand.id)?, self.get_type(cast.id)?);
        Some(CastTarget::new(source, target))
    }
}

/// Records the store into `target` — `buf[index] = e`, or a store into a
/// member of the element (`buf[index].x = e`) — as a write of `buf`, and a
/// store into a name from outside the kernel as an effect.
fn record_store(target: &Expression, outs: &dyn OutArgumentQuery, walk: &mut KernelWalk) {
    if let Some(root) = place_root(target, outs) {
        walk.record_outer_write(&root);
    }
    if let Some((buffer, index)) = buffer_subscript(target, outs) {
        walk.record(
            (AccessKind::Write, &buffer),
            Some(index),
            Some(target),
            target.span,
        );
    }
}

/// Records a method-form write `buf.set(index, value)` as a write of `buf`.
fn record_set_call(expr: &Expression, outs: &dyn OutArgumentQuery, walk: &mut KernelWalk) {
    let ExpressionKind::Call(callee, args) = &expr.node else {
        return;
    };
    let ExpressionKind::Member(receiver, method) = &callee.node else {
        return;
    };
    if !is_named_method(method, INDEX_SET_METHOD) || args.len() != 2 {
        return;
    }
    if let Some(buffer) = binding_name(receiver, &|member| outs.names_field_binding(member)) {
        let place = format!("{buffer}[{}]", expression_text(&args[0]));
        walk.record_spelled(AccessKind::Write, &buffer, &args[0], place, expr.span);
    }
}

/// Rebind a local an assignment writes (`name = rhs`, `name op= rhs`) to
/// the form the assignment gives it. A local assigned a buffer or an
/// alias of one becomes an alias, and stays one (fail-closed).
fn rebind_assigned(
    lhs: &LeftHandSideExpression,
    op: AssignmentOp,
    rhs: &Expression,
    outs: &dyn OutArgumentQuery,
    walk: &mut KernelWalk,
) {
    let LeftHandSideExpression::Identifier(name_expr) = lhs else {
        return;
    };
    let ExpressionKind::Identifier(name, _) = &name_expr.node else {
        return;
    };
    if let Some(op) = op.binary_op() {
        walk.derived.bind_compound(name, op, rhs);
        return;
    }
    if let Some(source) = binding_name(rhs, &|member| outs.names_field_binding(member)) {
        if walk.is_aliasable(&source) {
            walk.aliases.insert(name.clone());
            return;
        }
    }
    walk.derived.bind(name, rhs);
}

/// The coordinates of a `forall` over `iterable`, one per declared variable,
/// each running over its range; a bound that is no shared value the body
/// can name becomes a fresh one.
fn forall_coordinates(
    decls: &[VariableDeclaration],
    iterable: &Expression,
    derived: &Derivations,
) -> Vec<Coordinate> {
    let ranges: Vec<&Expression> = if let ExpressionKind::Tuple(ranges) = &iterable.node {
        ranges.iter().collect()
    } else {
        vec![iterable]
    };
    (decls.iter())
        .zip(ranges)
        .map(|(decl, range)| range_coordinate(&decl.name, range, derived))
        .collect()
}

/// Where the range `range` starts and how many values it holds.
fn range_coordinate(name: &str, range: &Expression, derived: &Derivations) -> Coordinate {
    let bound = |side: &str, value: Option<&Expression>| -> Poly {
        (value.and_then(|value| derived.shared_value(value)))
            .unwrap_or_else(|| derived.fresh_value(&format!("{name}.{side}")))
    };
    let (start, end, inclusive) = if let ExpressionKind::Range(start, end, kind) = &range.node {
        let inclusive = matches!(kind, RangeExpressionType::Inclusive);
        (Some(start.as_ref()), end.as_deref(), inclusive)
    } else {
        (None, None, false)
    };
    let (start, end) = (bound("start", start), bound("end", end));
    let past_end = if inclusive {
        end.plus(&Poly::constant(1), 1)
    } else {
        Some(end)
    };
    let extent = past_end.and_then(|past_end| past_end.plus(&start, -1));
    Coordinate {
        name: name.to_string(),
        extent: extent.unwrap_or_else(|| derived.fresh_value(&format!("{name}.extent"))),
        start,
    }
}

/// The integer constants among `names`, by name: a `const`, or a `let` the
/// host bound to a literal.
fn constants_of(names: &HashSet<String>, context: &Context) -> HashMap<String, i128> {
    (names.iter())
        .filter_map(|name| {
            TypeChecker::resolve_const_int(name, Some(context)).map(|value| (name.clone(), value))
        })
        .collect()
}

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

/// True if `ty` is a buffer of `Atomic<T>` elements.
fn is_atomic_buffer(ty: &Type) -> bool {
    captured_buffer_element(&ty.kind).is_some_and(|elem| is_atomic_element(&elem))
}

/// True if `elem` is an `Atomic<T>` element type.
fn is_atomic_element(elem: &Type) -> bool {
    matches!(&elem.kind, TypeKind::Custom(name, _) if name == ATOMIC_TYPE_NAME)
}

/// True if `method` is the identifier `name` (a method selector expression).
fn is_named_method(method: &Expression, name: &str) -> bool {
    matches!(&method.node, ExpressionKind::Identifier(m, _) if m == name)
}

/// Records the read a loop over `iterable` makes of every element of the
/// buffer it names: the loop reads the buffer in place, element by element.
fn record_iterated_buffer(
    iterable: &Expression,
    outs: &dyn OutArgumentQuery,
    walk: &mut KernelWalk,
) {
    let ExpressionKind::Range(iterated, _, RangeExpressionType::IterableObject) = &iterable.node
    else {
        return;
    };
    if let Some(name) = binding_name(iterated, &|member| outs.names_field_binding(member)) {
        walk.record_loop_read(&name, iterated.span);
    }
}

/// Each name the call `node` is handed whole as an argument binding no
/// `out` parameter, with the call, the position the argument is written at
/// and the expression naming it; none for any other expression.
fn names_handed_whole<'e>(
    node: &'e Expression,
    outs: &dyn OutArgumentQuery,
) -> Vec<HandedWhole<'e>> {
    let ExpressionKind::Call(_, args) = &node.node else {
        return Vec::new();
    };
    (args.iter().enumerate())
        .filter(|(_, arg)| !outs.binds_out(node, arg))
        .filter_map(|(written, arg)| {
            let value = if let ExpressionKind::NamedArgument(_, value) = &arg.node {
                value.as_ref()
            } else {
                arg
            };
            let name = binding_name(value, &|member| outs.names_field_binding(member))?;
            Some((node, (written, name, value)))
        })
        .collect()
}

/// The checked buffers that are fields of `root`, a gpu-resident struct or
/// class binding handed whole (`bloom.spots` for `bloom`); empty for any
/// other name. A field's binding is named after its struct's, and no source
/// name holds a `.`.
fn handed_group_fields(root: &str, walk: &KernelWalk) -> Vec<String> {
    let prefix = format!("{root}.");
    let mut fields: Vec<String> = (walk.names.buffers.iter())
        .filter(|name| name.starts_with(&prefix) && walk.is_checked(name))
        .cloned()
        .collect();
    fields.sort();
    fields
}

/// A name a call is handed whole: the call, and the position the argument
/// is written at, the name and the expression naming it.
type HandedWhole<'e> = (&'e Expression, (usize, Cow<'e, str>, &'e Expression));

/// The name a place starts at: `buf` for `buf[i].x`, the field binding
/// `bloom.spots` for `bloom.spots[i]`.
fn place_root<'e>(place: &'e Expression, outs: &dyn OutArgumentQuery) -> Option<Cow<'e, str>> {
    named_place(place, &|member| outs.names_field_binding(member)).map(|(name, _)| name)
}

/// The buffer a place written through steps into, with the index taken on
/// it: `buf` and `i` for `buf[i]`, `buf[i].x` and `buf[i][j]`, `bloom.spots`
/// and `i` for `bloom.spots[i]`; `None` for a place rooted at no subscript
/// of a named value.
fn buffer_subscript<'e>(
    place: &'e Expression,
    outs: &dyn OutArgumentQuery,
) -> Option<(Cow<'e, str>, &'e Expression)> {
    let (name, links) = named_place(place, &|member| outs.names_field_binding(member))?;
    match links.first()? {
        PathLink::Index(_, index, _) => Some((name, *index)),
        PathLink::Member(..) => None,
    }
}
