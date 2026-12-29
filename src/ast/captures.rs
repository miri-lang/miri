// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Identifier capture collection for nested scopes.
//!
//! Walks AST to collect all identifiers referenced in a statement that are not
//! bound by local declarations within the statement. Used by type checking (GPU
//! forall validation) and MIR lowering (GPU capture marshaling) to identify
//! which outer-scope variables must be captured, and by the reference-cycle
//! check to learn what a closure captures. `super` is a read of the receiver,
//! so a body reading it names `self` as a body writing `self` does.

use crate::ast::expression::{Expression, ExpressionKind, LambdaData, LeftHandSideExpression};
use crate::ast::pattern::{MatchBranch, Pattern};
use crate::ast::statement::{Statement, StatementKind, RECEIVER_PARAM_NAME};
use std::collections::HashSet;

/// Collects all outer-scope identifiers referenced in a statement.
///
/// Returns the set of names that are read/written in `stmt` but not bound
/// by local declarations within `stmt` itself. Results respect scope shadowing:
/// - Variables bound at the top level of `stmt` shadow outer bindings.
/// - Nested blocks re-snapshot the binding set (Forall/For/While bodies).
/// - A match arm's pattern binds its names for that arm's guard and body.
pub fn collect_free_identifiers(stmt: &Statement) -> HashSet<String> {
    let mut bound: HashSet<String> = HashSet::new();
    let mut captured = HashSet::new();
    collect_identifiers_in_stmt(stmt, &mut bound, &mut captured);
    captured
}

/// Collects identifiers referenced in a statement, excluding a pre-bound set.
///
/// Useful when certain identifiers (e.g., loop variables) should not be treated
/// as captures. `initially_bound` names are never added to `captured`.
pub fn collect_free_identifiers_excluding(
    stmt: &Statement,
    initially_bound: &HashSet<String>,
) -> HashSet<String> {
    let mut bound = initially_bound.clone();
    let mut captured = HashSet::new();
    collect_identifiers_in_stmt(stmt, &mut bound, &mut captured);
    captured
}

/// Collects each read in a statement that [`collect_free_identifiers_excluding`]
/// names, where it is written, with the name it reads.
pub fn collect_free_identifier_reads_excluding<'e>(
    stmt: &'e Statement,
    initially_bound: &HashSet<String>,
) -> Vec<(&'e str, &'e Expression)> {
    let mut bound = initially_bound.clone();
    let mut reads = Vec::new();
    collect_identifiers_in_stmt(stmt, &mut bound, &mut reads);
    reads
}

/// Collects all outer-scope identifiers referenced in an expression.
pub fn collect_free_identifiers_expr(expr: &Expression) -> HashSet<String> {
    let mut bound = HashSet::new();
    let mut captured = HashSet::new();
    collect_identifiers_in_expr(expr, &mut bound, &mut captured);
    captured
}

/// Collects the enclosing-scope identifiers a closure captures: those its body
/// references that neither a parameter nor a local declaration binds.
pub fn collect_lambda_captures(lambda: &LambdaData) -> HashSet<String> {
    let mut bound = HashSet::new();
    let mut captured = HashSet::new();
    collect_identifiers_in_lambda(lambda, &mut bound, &mut captured);
    captured
}

/// Collects each read of an enclosing-scope binding in a closure's body,
/// where it is written, with the name it reads: the reads
/// [`collect_lambda_captures`] names, those in closures nested in the body
/// included. A read of the receiver through `super` reads `self`.
pub fn collect_lambda_capture_reads(lambda: &LambdaData) -> Vec<(&str, &Expression)> {
    let mut bound = HashSet::new();
    let mut reads = Vec::new();
    collect_identifiers_in_lambda(lambda, &mut bound, &mut reads);
    reads
}

/// Collects each read of a name a match arm's patterns bind that names the
/// pattern's binding, where it is written in the arm's guard or body: a
/// read under a binding the arm declares again, spelled alike, is that
/// binding's and left out, and so is every read of a name a function the
/// arm declares is spelled like.
pub fn collect_branch_binding_reads(branch: &MatchBranch) -> Vec<(&str, &Expression)> {
    let mut found = BranchReads::default();
    if let Some(guard) = &branch.guard {
        collect_identifiers_in_expr(guard, &mut HashSet::new(), &mut found);
    }
    collect_identifiers_in_stmt(&branch.body, &mut HashSet::new(), &mut found);
    let mut bound = HashSet::new();
    for pattern in &branch.patterns {
        bind_pattern_names(pattern, &mut bound);
    }
    let BranchReads {
        mut reads,
        functions,
    } = found;
    reads.retain(|(name, _)| bound.contains(*name) && !functions.contains(name));
    reads
}

/// Where a walk records each read it finds free: by name, or as the name
/// and the expression reading it.
trait FreeNames<'e> {
    fn record(&mut self, name: &'e str, read: &'e Expression);

    /// Notes a function declared where the walk is, whose name the walk
    /// does not bind.
    fn declare_function(&mut self, _name: &'e str) {}
}

/// The free reads of a match arm, and the names of the functions it
/// declares ([`collect_branch_binding_reads`]).
#[derive(Default)]
struct BranchReads<'e> {
    reads: Vec<(&'e str, &'e Expression)>,
    functions: HashSet<&'e str>,
}

impl<'e> FreeNames<'e> for BranchReads<'e> {
    fn record(&mut self, name: &'e str, read: &'e Expression) {
        self.reads.push((name, read));
    }

    fn declare_function(&mut self, name: &'e str) {
        self.functions.insert(name);
    }
}

impl<'e> FreeNames<'e> for HashSet<String> {
    fn record(&mut self, name: &'e str, _read: &'e Expression) {
        if !self.contains(name) {
            self.insert(name.to_string());
        }
    }
}

impl<'e> FreeNames<'e> for Vec<(&'e str, &'e Expression)> {
    fn record(&mut self, name: &'e str, read: &'e Expression) {
        self.push((name, read));
    }
}

/// A closure's parameters are bound only inside its body; whatever else the
/// body references is free in the closure, and so in the code around it.
fn collect_identifiers_in_lambda<'e>(
    lambda: &'e LambdaData,
    bound: &mut HashSet<String>,
    captured: &mut impl FreeNames<'e>,
) {
    let scope_snapshot = bound.clone();
    bound.extend(lambda.params.iter().map(|p| p.name.clone()));
    collect_identifiers_in_stmt(&lambda.body, bound, captured);
    *bound = scope_snapshot;
}

fn collect_identifiers_in_stmt<'e>(
    stmt: &'e Statement,
    bound: &mut HashSet<String>,
    captured: &mut impl FreeNames<'e>,
) {
    match &stmt.node {
        StatementKind::Block(stmts) => {
            let scope_snapshot = bound.clone();
            for s in stmts {
                collect_identifiers_in_stmt(s, bound, captured);
            }
            *bound = scope_snapshot;
        }
        StatementKind::Expression(expr) => {
            collect_identifiers_in_expr(expr, bound, captured);
        }
        StatementKind::Variable(decls, _) => {
            for d in decls {
                if let Some(init) = &d.initializer {
                    collect_identifiers_in_expr(init, bound, captured);
                }
                bound.insert(d.name.clone());
            }
        }
        StatementKind::Return(Some(e)) => {
            collect_identifiers_in_expr(e, bound, captured);
        }
        StatementKind::Return(None) => {}
        StatementKind::If(cond, then_branch, else_branch, _) => {
            collect_identifiers_in_expr(cond, bound, captured);
            collect_identifiers_in_stmt(then_branch, bound, captured);
            if let Some(eb) = else_branch {
                collect_identifiers_in_stmt(eb, bound, captured);
            }
        }
        StatementKind::While(cond, body, _) => {
            collect_identifiers_in_expr(cond, bound, captured);
            collect_identifiers_in_stmt(body, bound, captured);
        }
        StatementKind::For(inner_decls, iter, body)
        | StatementKind::GpuFrame(inner_decls, iter, body) => {
            collect_identifiers_in_expr(iter, bound, captured);
            let scope_snapshot = bound.clone();
            for d in inner_decls {
                bound.insert(d.name.clone());
            }
            collect_identifiers_in_stmt(body, bound, captured);
            *bound = scope_snapshot;
        }
        StatementKind::Forall {
            vars: inner_decls,
            iterable: iter,
            body,
            ..
        } => {
            collect_identifiers_in_expr(iter, bound, captured);
            let scope_snapshot = bound.clone();
            for d in inner_decls {
                bound.insert(d.name.clone());
            }
            collect_identifiers_in_stmt(body, bound, captured);
            *bound = scope_snapshot;
        }
        StatementKind::GpuFrameBlock(block) => {
            collect_identifiers_in_stmt(block, bound, captured);
        }
        StatementKind::FunctionDeclaration(decl) => captured.declare_function(&decl.name),
        StatementKind::Empty
        | StatementKind::Break
        | StatementKind::Continue
        | StatementKind::Use(_, _)
        | StatementKind::Type(_, _)
        | StatementKind::Enum(_, _, _, _, _, _)
        | StatementKind::Struct(_, _, _, _, _, _)
        | StatementKind::Class(_)
        | StatementKind::Trait(..)
        | StatementKind::RuntimeFunctionDeclaration(..)
        | StatementKind::IntrinsicFunctionDeclaration(_, _, _, _, _) => {}
    }
}

/// Collects all identifiers referenced in an expression that are not bound locally.
fn collect_identifiers_in_expr<'e>(
    expr: &'e Expression,
    bound: &mut HashSet<String>,
    captured: &mut impl FreeNames<'e>,
) {
    match &expr.node {
        ExpressionKind::Identifier(name, _) => {
            if !bound.contains(name) {
                captured.record(name, expr);
            }
        }
        ExpressionKind::Binary(lhs, _, rhs) | ExpressionKind::Logical(lhs, _, rhs) => {
            collect_identifiers_in_expr(lhs, bound, captured);
            collect_identifiers_in_expr(rhs, bound, captured);
        }
        ExpressionKind::Range(lhs, Some(rhs), _) => {
            collect_identifiers_in_expr(lhs, bound, captured);
            collect_identifiers_in_expr(rhs, bound, captured);
        }
        ExpressionKind::Range(lhs, None, _) => {
            collect_identifiers_in_expr(lhs, bound, captured);
        }
        ExpressionKind::Unary(_, e) => {
            collect_identifiers_in_expr(e, bound, captured);
        }
        ExpressionKind::Call(func, args) => {
            collect_identifiers_in_expr(func, bound, captured);
            for arg in args {
                collect_identifiers_in_expr(arg, bound, captured);
            }
        }
        ExpressionKind::Index(base, index) => {
            collect_identifiers_in_expr(base, bound, captured);
            collect_identifiers_in_expr(index, bound, captured);
        }
        ExpressionKind::Member(base, _) => {
            collect_identifiers_in_expr(base, bound, captured);
        }
        ExpressionKind::Assignment(lhs, _, rhs) => {
            collect_identifiers_in_expr(rhs, bound, captured);
            match lhs.as_ref() {
                LeftHandSideExpression::Identifier(e) => {
                    if let ExpressionKind::Identifier(name, _) = &e.node {
                        if !bound.contains(name) {
                            captured.record(name, e);
                        }
                    }
                }
                LeftHandSideExpression::Index(e) | LeftHandSideExpression::Member(e) => {
                    collect_identifiers_in_expr(e, bound, captured);
                }
            }
        }
        ExpressionKind::Array(exprs, init_expr) => {
            for e in exprs {
                collect_identifiers_in_expr(e, bound, captured);
            }
            collect_identifiers_in_expr(init_expr, bound, captured);
        }
        ExpressionKind::List(exprs) => {
            for e in exprs {
                collect_identifiers_in_expr(e, bound, captured);
            }
        }
        ExpressionKind::Set(exprs) => {
            for e in exprs {
                collect_identifiers_in_expr(e, bound, captured);
            }
        }
        ExpressionKind::Tuple(exprs) => {
            for e in exprs {
                collect_identifiers_in_expr(e, bound, captured);
            }
        }
        ExpressionKind::Map(entries) => {
            for (k, v) in entries {
                collect_identifiers_in_expr(k, bound, captured);
                collect_identifiers_in_expr(v, bound, captured);
            }
        }
        ExpressionKind::Conditional(cond, then_e, else_opt, _) => {
            collect_identifiers_in_expr(cond, bound, captured);
            collect_identifiers_in_expr(then_e, bound, captured);
            if let Some(else_e) = else_opt {
                collect_identifiers_in_expr(else_e, bound, captured);
            }
        }
        ExpressionKind::Block(stmts, final_expr) => {
            let snap = bound.clone();
            for s in stmts {
                collect_identifiers_in_stmt(s, bound, captured);
            }
            collect_identifiers_in_expr(final_expr, bound, captured);
            *bound = snap;
        }
        ExpressionKind::Cast(value_expr, target_type_expr) => {
            collect_identifiers_in_expr(value_expr, bound, captured);
            collect_identifiers_in_expr(target_type_expr, bound, captured);
        }
        ExpressionKind::Match(scrutinee, branches) => {
            collect_identifiers_in_expr(scrutinee, bound, captured);
            for branch in branches {
                collect_identifiers_in_branch(branch, bound, captured);
            }
        }
        ExpressionKind::EnumValue(name_expr, args) => {
            collect_identifiers_in_expr(name_expr, bound, captured);
            for a in args {
                collect_identifiers_in_expr(a, bound, captured);
            }
        }
        ExpressionKind::NamedArgument(_, inner) => {
            collect_identifiers_in_expr(inner, bound, captured);
        }
        ExpressionKind::Guard(_, inner) => {
            collect_identifiers_in_expr(inner, bound, captured);
        }
        ExpressionKind::FormattedString(parts, _) => {
            for p in parts {
                collect_identifiers_in_expr(p, bound, captured);
            }
        }
        ExpressionKind::Lambda(lambda) => {
            collect_identifiers_in_lambda(lambda, bound, captured);
        }
        // `super` is the receiver, read at its base class.
        ExpressionKind::Super => {
            if !bound.contains(RECEIVER_PARAM_NAME) {
                captured.record(RECEIVER_PARAM_NAME, expr);
            }
        }
        ExpressionKind::Literal(_)
        | ExpressionKind::Type(_, _)
        | ExpressionKind::GenericType(_, _, _)
        | ExpressionKind::TypeDeclaration(_, _, _, _)
        | ExpressionKind::ImportPath(_, _)
        | ExpressionKind::StructMember(_, _) => {}
    }
}

/// A match arm's patterns bind their names for the arm's guard and body
/// only: a read of one there is the arm's own, and past the arm the name
/// reads what it read before.
fn collect_identifiers_in_branch<'e>(
    branch: &'e MatchBranch,
    bound: &mut HashSet<String>,
    captured: &mut impl FreeNames<'e>,
) {
    let scope_snapshot = bound.clone();
    for pattern in &branch.patterns {
        bind_pattern_names(pattern, bound);
    }
    if let Some(guard) = &branch.guard {
        collect_identifiers_in_expr(guard, bound, captured);
    }
    collect_identifiers_in_stmt(&branch.body, bound, captured);
    *bound = scope_snapshot;
}

/// Binds every name `pattern` binds, at any depth: a name, a name written
/// `var`, and the names inside a tuple or a variant's payload. A qualified
/// pattern (`Color.Red`) names a variant and binds nothing.
fn bind_pattern_names(pattern: &Pattern, bound: &mut HashSet<String>) {
    match pattern {
        Pattern::Identifier(name) | Pattern::PlaceBinding(name) => {
            bound.insert(name.clone());
        }
        Pattern::Tuple(parts) | Pattern::EnumVariant(_, parts) => {
            for part in parts {
                bind_pattern_names(part, bound);
            }
        }
        Pattern::Member(..) | Pattern::Literal(_) | Pattern::Regex(_) | Pattern::Default => {}
    }
}
