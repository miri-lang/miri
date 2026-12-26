// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Collection of GPU buffer-initializer metadata during semantic analysis.
//!
//! A `gpu let`/`gpu var` bound to a compile-time constant array/list literal
//! (or a sized `Array<T, N>()` constructor) carries the buffer's initial host
//! data. The type checker records that metadata as it finishes checking a
//! program so the web-gpu bundle emitter consumes a resolved table instead of
//! re-walking the AST in the pipeline orchestrator.
//!
//! A sized constructor's length is the size argument of the type checking
//! gave the constructor: the value the checker folded the written size to,
//! whichever module or scope declares the constants it reads.
//!
//! The table is keyed by where the declaration's name is written, not by the
//! name: two functions may each declare a `gpu var buf`, and they are two
//! buffers. A declaration whose initializer is not a build-time constant has
//! no entry, which is how the web target knows it cannot bundle it.

use std::collections::HashMap;

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::literal::{FloatLiteral, IntegerLiteral, Literal};
use crate::ast::operator::UnaryOp;
use crate::ast::statement::{BindingResidency, Statement, StatementKind};
use crate::ast::type_arguments::argument_value;
use crate::ast::types::{array_element_and_size, BuiltinCollectionKind};
use crate::ast::Program;
use crate::error::syntax::Span;

use super::TypeChecker;

/// Initial data for a GPU buffer from a compile-time constant initializer.
#[derive(Debug, Clone)]
pub struct GpuBufferInit {
    /// The declared binding's source name.
    pub name: String,
    /// Constant element values; empty for sized zero-initialized buffers.
    pub values: Vec<f64>,
    /// Explicit length for sized allocations; `None` infers from `values.len()`.
    pub length: Option<usize>,
}

impl TypeChecker {
    /// Records buffer-init metadata for every `gpu` binding whose initializer is
    /// a compile-time constant array/list literal or a sized `Array<T, N>()`
    /// constructor. Called at the end of [`TypeChecker::check`].
    pub(crate) fn collect_gpu_buffer_initializers(&mut self, program: &Program) {
        let mut inits = HashMap::new();
        for statement in &program.body {
            collect_from_statement(statement, &mut inits, self);
        }
        self.gpu_buffer_inits.extend(inits);
    }

    /// The length checking resolved the sized constructor `constructor` to:
    /// the size argument of its `Array<T, N>` type, which the checker folded
    /// to an integer. `None` when the size has no value or no `usize` holds it.
    fn resolved_array_length(&self, constructor: &Expression) -> Option<usize> {
        let ty = self.get_type(constructor.id)?;
        let (_, size) = array_element_and_size(&ty.kind)?;
        usize::try_from(argument_value(size)?).ok()
    }
}

fn collect_from_statement(
    stmt: &Statement,
    inits: &mut HashMap<Span, GpuBufferInit>,
    checker: &TypeChecker,
) {
    match &stmt.node {
        StatementKind::Variable(decls, _) => {
            for decl in decls {
                if decl.residency != BindingResidency::Gpu {
                    continue;
                }
                let Some(init) = &decl.initializer else {
                    continue;
                };
                if let Some(buffer) = constant_buffer_init(&decl.name, init, checker) {
                    inits.insert(decl.name_span, buffer);
                }
            }
        }
        StatementKind::Block(stmts) => {
            for s in stmts {
                collect_from_statement(s, inits, checker);
            }
        }
        StatementKind::If(_, then_branch, else_branch, _) => {
            collect_from_statement(then_branch, inits, checker);
            if let Some(e) = else_branch {
                collect_from_statement(e, inits, checker);
            }
        }
        StatementKind::While(_, body, _) | StatementKind::For(_, _, body) => {
            collect_from_statement(body, inits, checker);
        }
        StatementKind::Forall { body, .. } => {
            collect_from_statement(body, inits, checker);
        }
        StatementKind::FunctionDeclaration(decl) => {
            if let Some(body) = &decl.body {
                collect_from_statement(body, inits, checker);
            }
        }
        _ => {}
    }
}

/// The initial contents of a buffer declared `name = init`, when `init` is a
/// build-time constant: a literal of numeric literals, or a sized constructor
/// whose size resolves. `None` for anything that needs host code to run.
fn constant_buffer_init(
    name: &str,
    init: &Expression,
    checker: &TypeChecker,
) -> Option<GpuBufferInit> {
    let values = extract_const_array_values(init)?;
    let length = if is_sized_constructor(init) {
        Some(checker.resolved_array_length(init)?)
    } else {
        None
    };
    Some(GpuBufferInit {
        name: name.to_string(),
        values,
        length,
    })
}

fn is_sized_constructor(expr: &Expression) -> bool {
    matches!(&expr.node, ExpressionKind::Call(func_expr, _) if is_array_constructor(func_expr))
}

fn extract_const_array_values(expr: &Expression) -> Option<Vec<f64>> {
    match &expr.node {
        ExpressionKind::Array(elements, _) | ExpressionKind::List(elements) => {
            elements.iter().map(extract_numeric_literal).collect()
        }
        // A sized `Array<T, N>()` constructor zero-fills: no element values, the
        // length comes from the type generic `N` (see `extract_array_size`).
        ExpressionKind::Call(func_expr, args)
            if args.is_empty() && is_array_constructor(func_expr) =>
        {
            Some(Vec::new())
        }
        _ => None,
    }
}

fn is_array_constructor(expr: &Expression) -> bool {
    if let ExpressionKind::TypeDeclaration(name_expr, Some(generics), _, _) = &expr.node {
        if let ExpressionKind::Identifier(name, _) = &name_expr.node {
            // `Array<T, N>` carries exactly two generic arguments.
            return BuiltinCollectionKind::from_name(name) == Some(BuiltinCollectionKind::Array)
                && generics.len() == 2;
        }
    }
    false
}

fn extract_numeric_literal(expr: &Expression) -> Option<f64> {
    match &expr.node {
        ExpressionKind::Literal(Literal::Integer(int_lit)) => Some(integer_literal_as_f64(int_lit)),
        ExpressionKind::Literal(Literal::Float(float_lit)) => Some(match float_lit {
            FloatLiteral::F32(v) => f32::from_bits(*v) as f64,
            FloatLiteral::F64(v) => f64::from_bits(*v),
        }),
        ExpressionKind::Unary(UnaryOp::Negate, operand) => {
            extract_numeric_literal(operand).map(|value| -value)
        }
        _ => None,
    }
}

fn integer_literal_as_f64(int_lit: &IntegerLiteral) -> f64 {
    match int_lit {
        IntegerLiteral::I8(v) => *v as f64,
        IntegerLiteral::I16(v) => *v as f64,
        IntegerLiteral::I32(v) => *v as f64,
        IntegerLiteral::I64(v) => *v as f64,
        IntegerLiteral::I128(v) => *v as f64,
        IntegerLiteral::U8(v) => *v as f64,
        IntegerLiteral::U16(v) => *v as f64,
        IntegerLiteral::U32(v) => *v as f64,
        IntegerLiteral::U64(v) => *v as f64,
        IntegerLiteral::U128(v) => *v as f64,
    }
}
