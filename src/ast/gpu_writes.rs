// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The names a parallel-loop body writes.
//!
//! A `forall` or `gpu frame` pass binds each buffer it captures either
//! read-only or read-write, and the type checker refuses a frame pass that
//! writes nothing. Both decisions rest on this one walk, so lowering and the
//! checker cannot disagree about whether a store counts: a store reached
//! through any statement or expression that holds one — a `match` arm, a block
//! expression, a conditional branch, a declaration's initializer — is a write.
//! A lambda body is not walked: it runs only if called, and a GPU kernel
//! cannot call a closure.
//!
//! A place handed to an `out` parameter is written by the call whatever the
//! callee's body does with it. Which arguments bind an `out` parameter is the
//! type checker's to say, once it has resolved each callee; the walk asks it
//! through [`OutArgumentQuery`] and never guesses from a callee's name. A
//! buffer handed whole to a callee that runs an atomic on it is written by
//! the call too, when the query can see into the callee's body.
//!
//! The same walk also reports, on request, each element a body reads through
//! a subscript (`buf[i]` as a value, `buf[i].x`), with the subscript taken on
//! the name: the race check compares those reads with the writes.
//!
//! A field of a gpu-resident struct or class binding is a binding of its own
//! (`bloom.spots`), so a write or read through it is reported under the
//! field's name, with the subscript taken on the field. Which `root.field`
//! places are such fields is the type checker's to say, through
//! [`OutArgumentQuery::names_field_binding`]. It
//! reports each declaration a body makes, too, at any depth: the race check
//! reads the `shared` arrays a kernel declares off them.

use std::borrow::Cow;

use crate::ast::expression::{Expression, ExpressionKind, LeftHandSideExpression};
use crate::ast::place_path::{binding_name, named_place, PathLink};
use crate::ast::statement::{Statement, StatementKind, VariableDeclaration};
use crate::gpu_target::GpuAtomicOp;

/// How a body writes a named value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BufferWrite<'e> {
    /// An assignment whose target is rooted at the name (`buf[i] = v`,
    /// `buf[i].x = v`, `x = v`, `buf[i] += v`); `target` is the place it
    /// writes.
    Store { target: &'e Expression },
    /// The name is the first argument of a call to an atomic builtin
    /// (`atomic_add(buf, i, 1)`).
    Atomic,
    /// The name roots a place handed to an `out` parameter (`bump(out buf[i])`,
    /// `bump(out pts[i].x)`, `bump(out x)`), which the call writes whatever its
    /// callee does. `index` is the subscript taken on the name itself, the
    /// element every thread of a parallel pass writes; `None` when the place
    /// is the whole binding or starts with a field of it.
    Out { index: Option<&'e Expression> },
}

/// What the type checker resolved about the places a body names: which
/// arguments of a call bind an `out` parameter of its callee, and which
/// `root.field` places are bindings of their own.
///
/// The answer is read off the callee's declaration once the call is type
/// checked; a named argument is asked about as the value it names.
pub trait OutArgumentQuery {
    /// Whether `argument`, written in `call`, binds an `out` parameter.
    fn binds_out(&self, call: &Expression, argument: &Expression) -> bool;

    /// Whether `argument`, a name written in `call`, hands the callee a
    /// buffer its body runs an atomic on, so the call writes it. A query
    /// that does not see into callees answers no.
    fn runs_atomic_on(&self, _call: &Expression, _argument: &Expression) -> bool {
        false
    }

    /// Whether `member`, a `root.field` place, names a field of a
    /// gpu-resident struct or class binding, which is a binding of its own.
    /// A query that has not seen the place checked answers no.
    fn names_field_binding(&self, _member: &Expression) -> bool {
        false
    }
}

/// Reports every write in `stmt` to `sink` as `(name, kind)`, in source order.
///
/// The atomic builtins — the callees whose first argument is mutated — are
/// the ones [`GpuAtomicOp::from_builtin_name`] recognizes; the arguments
/// written through an `out` parameter are the ones `outs` names.
pub fn visit_buffer_writes<'e>(
    stmt: &'e Statement,
    outs: &dyn OutArgumentQuery,
    sink: &mut dyn FnMut(&str, BufferWrite<'e>),
) {
    let mut walker = WriteWalker {
        outs,
        sink,
        reads: None,
        nodes: None,
        declarations: None,
    };
    walker.statement(stmt);
}

/// Reports every variable declaration `stmt` makes to `declarations`, at
/// any depth, in source order: in a nested block, a branch, a loop's body or
/// a `match` arm. A lambda's body is not walked.
pub fn visit_declarations<'e>(
    stmt: &'e Statement,
    outs: &dyn OutArgumentQuery,
    declarations: &mut dyn FnMut(&'e VariableDeclaration),
) {
    let mut walker = WriteWalker {
        outs,
        sink: &mut |_, _| {},
        reads: None,
        nodes: None,
        declarations: Some(declarations),
    };
    walker.statement(stmt);
}

/// Reports every write in `expr` to `sink` as `(name, kind)`, in source
/// order, as [`visit_buffer_writes`] does for a statement.
pub fn visit_expression_buffer_writes<'e>(
    expr: &'e Expression,
    outs: &dyn OutArgumentQuery,
    sink: &mut dyn FnMut(&str, BufferWrite<'e>),
) {
    let mut walker = WriteWalker {
        outs,
        sink,
        reads: None,
        nodes: None,
        declarations: None,
    };
    walker.expression(expr);
}

/// Reports every write in `expr` to `sink`, as
/// [`visit_expression_buffer_writes`] does, and every element it reads
/// through a subscript to `reads` as `(name, index, place)`, `index` being
/// the subscript taken on the name and `place` the subscript read; all in
/// source order.
pub fn visit_expression_buffer_accesses<'e>(
    expr: &'e Expression,
    outs: &dyn OutArgumentQuery,
    sink: &mut dyn FnMut(&str, BufferWrite<'e>),
    reads: &mut dyn FnMut(&str, &'e Expression, &'e Expression),
) {
    let mut walker = WriteWalker {
        outs,
        sink,
        reads: Some(reads),
        nodes: None,
        declarations: None,
    };
    walker.expression(expr);
}

/// Reports every expression `expr` holds to `nodes`, itself included, in
/// walk order: each call, each member access, each operand. A lambda's body
/// is not walked, since it runs where it is called.
pub fn visit_expressions<'e>(
    expr: &'e Expression,
    outs: &dyn OutArgumentQuery,
    nodes: &mut dyn FnMut(&'e Expression),
) {
    let mut walker = WriteWalker {
        outs,
        sink: &mut |_, _| {},
        reads: None,
        nodes: Some(nodes),
        declarations: None,
    };
    walker.expression(expr);
}

/// Reports every expression `stmt` holds to `nodes`, as
/// [`visit_expressions`] does for an expression, at any depth: in a nested
/// block, a branch, a loop's or `forall`'s body or a `match` arm. A lambda's
/// body and a nested function's are not walked.
pub fn visit_statement_expressions<'e>(
    stmt: &'e Statement,
    outs: &dyn OutArgumentQuery,
    nodes: &mut dyn FnMut(&'e Expression),
) {
    let mut walker = WriteWalker {
        outs,
        sink: &mut |_, _| {},
        reads: None,
        nodes: Some(nodes),
        declarations: None,
    };
    walker.statement(stmt);
}

/// Where a walk reports each element it reads through a subscript, as
/// `(name, index, place)`.
type ReadSink<'w, 'e> = dyn FnMut(&str, &'e Expression, &'e Expression) + 'w;

/// The walk's state: which arguments are `out`, and where writes, and reads,
/// every expression and every declaration when asked for, are reported.
struct WriteWalker<'w, 'e> {
    outs: &'w dyn OutArgumentQuery,
    sink: &'w mut dyn FnMut(&str, BufferWrite<'e>),
    reads: Option<&'w mut ReadSink<'w, 'e>>,
    nodes: Option<&'w mut dyn FnMut(&'e Expression)>,
    declarations: Option<&'w mut dyn FnMut(&'e VariableDeclaration)>,
}

impl<'e> WriteWalker<'_, 'e> {
    fn statement(&mut self, stmt: &'e Statement) {
        match &stmt.node {
            StatementKind::Block(stmts) => stmts.iter().for_each(|s| self.statement(s)),
            StatementKind::Expression(expr) => self.expression(expr),
            StatementKind::Variable(decls, _) => self.declarations(decls),
            StatementKind::Return(value) => {
                if let Some(value) = value {
                    self.expression(value);
                }
            }
            StatementKind::If(cond, then_branch, else_branch, _) => {
                self.expression(cond);
                self.statement(then_branch);
                if let Some(else_branch) = else_branch {
                    self.statement(else_branch);
                }
            }
            StatementKind::While(cond, body, _) => {
                self.expression(cond);
                self.statement(body);
            }
            StatementKind::For(_, iterable, body) | StatementKind::GpuFrame(_, iterable, body) => {
                self.expression(iterable);
                self.statement(body);
            }
            StatementKind::Forall { iterable, body, .. } => {
                self.expression(iterable);
                self.statement(body);
            }
            StatementKind::GpuFrameBlock(block) => self.statement(block),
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

    /// Reports each of `decls` when declarations are asked for, then walks
    /// each initializer.
    fn declarations(&mut self, decls: &'e [VariableDeclaration]) {
        if let Some(declarations) = self.declarations.as_mut() {
            decls.iter().for_each(declarations);
        }
        decls
            .iter()
            .filter_map(|d| d.initializer.as_deref())
            .for_each(|init| self.expression(init));
    }

    fn expression(&mut self, expr: &'e Expression) {
        if let Some(nodes) = self.nodes.as_mut() {
            nodes(expr);
        }
        match &expr.node {
            ExpressionKind::Assignment(lhs, _, rhs) => {
                self.store(lhs);
                self.expression(rhs);
            }
            ExpressionKind::Call(callee, args) => self.call(expr, callee, args),
            ExpressionKind::Match(scrutinee, branches) => {
                self.expression(scrutinee);
                for branch in branches {
                    if let Some(guard) = &branch.guard {
                        self.expression(guard);
                    }
                    self.statement(&branch.body);
                }
            }
            ExpressionKind::Block(stmts, value) => {
                stmts.iter().for_each(|s| self.statement(s));
                self.expression(value);
            }
            ExpressionKind::Conditional(then_value, cond, else_value, _) => {
                self.expression(then_value);
                self.expression(cond);
                if let Some(else_value) = else_value {
                    self.expression(else_value);
                }
            }
            ExpressionKind::Binary(lhs, _, rhs) | ExpressionKind::Logical(lhs, _, rhs) => {
                self.expression(lhs);
                self.expression(rhs);
            }
            ExpressionKind::Index(base, index) => {
                self.read(expr);
                self.expression(base);
                self.expression(index);
            }
            ExpressionKind::Member(base, _) => self.expression(base),
            ExpressionKind::Range(start, end, _) => {
                self.expression(start);
                if let Some(end) = end {
                    self.expression(end);
                }
            }
            ExpressionKind::Unary(_, inner)
            | ExpressionKind::Guard(_, inner)
            | ExpressionKind::NamedArgument(_, inner)
            | ExpressionKind::Cast(inner, _) => self.expression(inner),
            ExpressionKind::List(items)
            | ExpressionKind::Array(items, _)
            | ExpressionKind::Tuple(items)
            | ExpressionKind::Set(items)
            | ExpressionKind::FormattedString(items, _)
            | ExpressionKind::EnumValue(_, items) => items.iter().for_each(|e| self.expression(e)),
            ExpressionKind::Map(entries) => entries.iter().for_each(|(key, value)| {
                self.expression(key);
                self.expression(value);
            }),
            ExpressionKind::Lambda(_)
            | ExpressionKind::Identifier(_, _)
            | ExpressionKind::Literal(_)
            | ExpressionKind::Super
            | ExpressionKind::Type(_, _)
            | ExpressionKind::GenericType(_, _, _)
            | ExpressionKind::TypeDeclaration(_, _, _, _)
            | ExpressionKind::ImportPath(_, _)
            | ExpressionKind::StructMember(_, _) => {}
        }
    }

    /// Reports the element `place`, a subscript read as a value, reads, when
    /// reads are asked for.
    fn read(&mut self, place: &'e Expression) {
        if self.reads.is_none() {
            return;
        }
        let Some((name, index)) = self.subscripted_binding(place) else {
            return;
        };
        if let Some(reads) = self.reads.as_mut() {
            reads(&name, index, place);
        }
    }

    /// Whether `member` is a field binding, by the query's answer.
    fn is_field_binding(&self, member: &Expression) -> bool {
        self.outs.names_field_binding(member)
    }

    /// The binding the place `place` starts at, by the query's answer.
    fn place_binding(&self, place: &'e Expression) -> Option<(Cow<'e, str>, Vec<PathLink<'e>>)> {
        named_place(place, &|member| self.is_field_binding(member))
    }

    /// The binding `place` starts at with the subscript taken on it: `buf`
    /// and `i` for `buf[i]`, `pts[i].x` and `grid[i][j]`, `bloom.spots` and
    /// `i` for `bloom.spots[i]`; `None` for a binding read whole or a field
    /// of one.
    fn subscripted_binding(&self, place: &'e Expression) -> Option<(Cow<'e, str>, &'e Expression)> {
        let (name, links) = self.place_binding(place)?;
        Some((name, root_subscript(&links)?))
    }

    /// The name of the binding `expr` is, written whole.
    fn whole_binding(&self, expr: &'e Expression) -> Option<Cow<'e, str>> {
        binding_name(expr, &|member| self.is_field_binding(member))
    }

    /// Reports the name an assignment target is rooted at, then walks the
    /// target's own subexpressions (an index may itself hold a write).
    fn store(&mut self, lhs: &'e LeftHandSideExpression) {
        let target = match lhs {
            LeftHandSideExpression::Identifier(e)
            | LeftHandSideExpression::Member(e)
            | LeftHandSideExpression::Index(e) => e,
        };
        if let Some((name, _)) = self.place_binding(target) {
            (self.sink)(&name, BufferWrite::Store { target });
        }
        if let ExpressionKind::Index(base, index) = &target.node {
            self.expression(base);
            self.expression(index);
        }
    }

    /// An atomic builtin writes its first argument, and a call writes each
    /// argument bound to an `out` parameter and each name it hands a callee
    /// that runs an atomic on it; every argument is walked.
    fn call(&mut self, call: &'e Expression, callee: &'e Expression, args: &'e [Expression]) {
        if let ExpressionKind::Identifier(name, _) = &callee.node {
            if GpuAtomicOp::from_builtin_name(name).is_some() {
                if let Some(buffer) = args.first().and_then(|a| self.whole_binding(a)) {
                    (self.sink)(&buffer, BufferWrite::Atomic);
                }
            }
        }
        for value in args.iter().map(named_value) {
            if self.outs.binds_out(call, value) {
                self.out_argument(value);
            } else if let Some(buffer) = self.whole_binding(value) {
                if self.outs.runs_atomic_on(call, value) {
                    (self.sink)(&buffer, BufferWrite::Atomic);
                }
            }
        }
        args.iter().for_each(|arg| self.expression(arg));
    }

    /// Reports the name a place handed to an `out` parameter is rooted at,
    /// with the subscript taken on that name.
    fn out_argument(&mut self, place: &'e Expression) {
        if let Some((name, links)) = self.place_binding(place) {
            let index = root_subscript(&links);
            (self.sink)(&name, BufferWrite::Out { index });
        }
    }
}

/// The value an argument passes: the argument itself, or the value a named
/// argument names.
fn named_value(arg: &Expression) -> &Expression {
    if let ExpressionKind::NamedArgument(_, value) = &arg.node {
        value
    } else {
        arg
    }
}

/// The subscript taken on the binding a place starts at, given the steps
/// taken from that binding: `i` in `dst[i]`, `pts[i].x` and `grid[i][j]`;
/// `None` for the binding itself or a field of it.
fn root_subscript<'e>(links: &[PathLink<'e>]) -> Option<&'e Expression> {
    match links.first()? {
        PathLink::Index(_, index, _) => Some(index),
        PathLink::Member(..) => None,
    }
}
