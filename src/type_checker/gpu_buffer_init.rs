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
//! The table is keyed by where the declaration's name is written, not by the
//! name: two functions may each declare a `gpu var buf`, and they are two
//! buffers. A declaration whose initializer is not a build-time constant has
//! no entry, which is how the web target knows it cannot bundle it.
//!
//! A gpu binding of a struct or class is a buffer per field
//! (`type_checker::field_bindings`). Built by a constructor call, each field's
//! contents are those of the argument that initializes it
//! ([`field_initializer`]), and the entry is keyed by where that argument is
//! written, the span lowering gives the field's binding.

use std::collections::HashMap;

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::literal::{FloatLiteral, IntegerLiteral, Literal};
use crate::ast::operator::{BinaryOp, UnaryOp};
use crate::ast::place_path::field_binding_name;
use crate::ast::statement::{BindingResidency, Statement, StatementKind, VariableDeclarationType};
use crate::ast::types::{vec_dim, BuiltinCollectionKind, TypeKind};
use crate::ast::Program;
use crate::error::syntax::Span;

use super::context::TypeDefinition;
use super::field_bindings::group_fields;
use super::TypeChecker;

/// Initial data for a GPU buffer from a compile-time constant initializer.
#[derive(Debug, Clone)]
pub struct GpuBufferInit {
    /// The declared binding's source name.
    pub name: String,
    /// Constant element values, one per lane an element holds (a vector's
    /// components, a struct's fields in declaration order, a `bool` as 1 or
    /// 0 and an enum without payloads as its discriminant), element by
    /// element; empty for sized zero-initialized buffers.
    pub values: Vec<f64>,
    /// Explicit length for sized allocations; `None` infers from `values.len()`.
    pub length: Option<usize>,
}

impl TypeChecker {
    /// Records buffer-init metadata for every `gpu` binding whose initializer is
    /// a compile-time constant array/list literal or a sized `Array<T, N>()`
    /// constructor. Called at the end of [`TypeChecker::check`].
    pub(crate) fn collect_gpu_buffer_initializers(&mut self, program: &Program) {
        let consts = collect_const_values(program);
        let scope = Scope {
            consts: &consts,
            definitions: &self.type_table.global_type_definitions,
        };
        for statement in &program.body {
            collect_from_statement(statement, &mut self.gpu_buffer_inits, &scope);
        }
    }
}

/// What a buffer's initializer is read against: the top-level integer
/// `const`s a size may name, and the program's types, whose fields a struct
/// literal element is written in.
struct Scope<'s> {
    consts: &'s HashMap<String, usize>,
    definitions: &'s HashMap<String, TypeDefinition>,
}

/// Resolves every top-level `const NAME = <expr>` whose initializer is a
/// compile-time integer (a literal, integer arithmetic, or another such const)
/// into a concrete value. A sized `Array<T, N>()` may name one of these consts
/// as its length (e.g. `const PAINT = 128 * 128 * 4`), so the size evaluator
/// needs the resolved table to avoid emitting a zero-length buffer.
///
/// Runs a fixpoint over the declarations so a const may reference an earlier or
/// later one regardless of source order; it converges once no new const
/// resolves in a full pass.
fn collect_const_values(program: &Program) -> HashMap<String, usize> {
    let mut consts: HashMap<String, usize> = HashMap::new();
    loop {
        let mut progressed = false;
        for statement in &program.body {
            let StatementKind::Variable(decls, _) = &statement.node else {
                continue;
            };
            for decl in decls {
                if decl.declaration_type != VariableDeclarationType::Constant
                    || consts.contains_key(&decl.name)
                {
                    continue;
                }
                if let Some(init) = &decl.initializer {
                    if let Some(value) = try_eval_const_size(init, &consts) {
                        consts.insert(decl.name.clone(), value);
                        progressed = true;
                    }
                }
            }
        }
        if !progressed {
            return consts;
        }
    }
}

fn collect_from_statement(
    stmt: &Statement,
    inits: &mut HashMap<Span, GpuBufferInit>,
    scope: &Scope<'_>,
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
                if let Some(buffer) = constant_buffer_init(&decl.name, init, scope) {
                    inits.insert(decl.name_span, buffer);
                }
                collect_field_inits(&decl.name, init, inits, scope);
            }
        }
        StatementKind::Block(stmts) => {
            for s in stmts {
                collect_from_statement(s, inits, scope);
            }
        }
        StatementKind::If(_, then_branch, else_branch, _) => {
            collect_from_statement(then_branch, inits, scope);
            if let Some(e) = else_branch {
                collect_from_statement(e, inits, scope);
            }
        }
        StatementKind::While(_, body, _) | StatementKind::For(_, _, body) => {
            collect_from_statement(body, inits, scope);
        }
        StatementKind::Forall { body, .. } => {
            collect_from_statement(body, inits, scope);
        }
        StatementKind::FunctionDeclaration(decl) => {
            if let Some(body) = &decl.body {
                collect_from_statement(body, inits, scope);
            }
        }
        _ => {}
    }
}

/// Records the contents of each field of `name`, a gpu binding of a struct or
/// class built by the constructor call `init`, keyed by where the argument
/// initializing the field is written.
fn collect_field_inits(
    name: &str,
    init: &Expression,
    inits: &mut HashMap<Span, GpuBufferInit>,
    scope: &Scope<'_>,
) {
    let Some(fields) = constructed_fields(init, scope.definitions) else {
        return;
    };
    for (position, field) in fields.iter().enumerate() {
        let Some(argument) = field_initializer(init, field, position) else {
            continue;
        };
        let field_name = field_binding_name(name, field);
        if let Some(buffer) = constant_buffer_init(&field_name, argument, scope) {
            inits.insert(argument.span, buffer);
        }
    }
}

/// The fields, in layout order, of the struct or class whose constructor
/// `init` calls; `None` when `init` is no constructor call.
fn constructed_fields<'d>(
    init: &Expression,
    definitions: &'d HashMap<String, TypeDefinition>,
) -> Option<Vec<&'d str>> {
    let ExpressionKind::Call(callee, _) = &init.node else {
        return None;
    };
    let ExpressionKind::Identifier(type_name, _) = &callee.node else {
        return None;
    };
    let kind = TypeKind::Custom(type_name.clone(), None);
    group_fields(&kind, definitions)
}

/// The argument of the constructor call `init` that initializes `field`,
/// declared at `position`: the one named after it, or the one at its
/// position when the call names none. `None` for anything but a call, and
/// for a field the call leaves to its default.
pub(crate) fn field_initializer<'e>(
    init: &'e Expression,
    field: &str,
    position: usize,
) -> Option<&'e Expression> {
    let ExpressionKind::Call(_, args) = &init.node else {
        return None;
    };
    struct_argument(args, field, position)
}

/// The initial contents of a buffer declared `name = init`, when `init` is a
/// build-time constant: a literal whose elements are numeric literals, or
/// vectors or structs built of them, or a sized constructor whose size
/// resolves. `None` for anything that needs host code to run.
fn constant_buffer_init(name: &str, init: &Expression, scope: &Scope<'_>) -> Option<GpuBufferInit> {
    let values = extract_const_array_values(init, scope.definitions)?;
    let length = extract_array_size(init, scope.consts);
    if is_sized_constructor(init) && length.is_none() {
        return None;
    }
    Some(GpuBufferInit {
        name: name.to_string(),
        values,
        length,
    })
}

fn is_sized_constructor(expr: &Expression) -> bool {
    matches!(&expr.node, ExpressionKind::Call(func_expr, _) if is_array_constructor(func_expr))
}

fn extract_const_array_values(
    expr: &Expression,
    definitions: &HashMap<String, TypeDefinition>,
) -> Option<Vec<f64>> {
    match &expr.node {
        ExpressionKind::Array(elements, _) | ExpressionKind::List(elements) => {
            let mut values = Vec::with_capacity(elements.len());
            for element in elements {
                extend_with_element(&mut values, element, definitions)?;
            }
            Some(values)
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

/// Appends the values the literal element `expr` holds to `values`: a
/// numeric literal itself, a `bool` literal as 1 or 0, a variant of an enum
/// without payloads as its discriminant, a vector constructor's components in
/// order, a struct constructor's fields in declaration order. `None` for any
/// other element, and for a constructor that does not spell every value: a
/// value left out would shift every later one into another's place.
fn extend_with_element(
    values: &mut Vec<f64>,
    expr: &Expression,
    definitions: &HashMap<String, TypeDefinition>,
) -> Option<()> {
    if let Some(value) = extract_numeric_literal(expr).or_else(|| lane_constant(expr, definitions))
    {
        values.push(value);
        return Some(());
    }
    let ExpressionKind::Call(callee, args) = &expr.node else {
        return None;
    };
    if let Some(dim) = vector_constructor_dim(callee) {
        if args.len() != dim {
            return None;
        }
        return args
            .iter()
            .try_for_each(|arg| extend_with_element(values, arg, definitions));
    }
    let ExpressionKind::Identifier(name, _) = &callee.node else {
        return None;
    };
    let Some(TypeDefinition::Struct(definition)) = definitions.get(name) else {
        return None;
    };
    if args.len() != definition.fields.len() {
        return None;
    }
    (definition.fields.iter().enumerate()).try_for_each(|(position, (field, _, _))| {
        let arg = struct_argument(args, field, position)?;
        extend_with_element(values, arg, definitions)
    })
}

/// The lane value of a `bool` literal, 1 or 0, or of a variant of an enum
/// without payloads (`Phase.Flying`), the discriminant the host stores for
/// it; `None` for any other expression.
fn lane_constant(expr: &Expression, definitions: &HashMap<String, TypeDefinition>) -> Option<f64> {
    if let ExpressionKind::Literal(Literal::Boolean(value)) = &expr.node {
        return Some(f64::from(u8::from(*value)));
    }
    let ExpressionKind::Member(base, member) = &expr.node else {
        return None;
    };
    let (ExpressionKind::Identifier(name, _), ExpressionKind::Identifier(variant, _)) =
        (&base.node, &member.node)
    else {
        return None;
    };
    let Some(TypeDefinition::Enum(definition)) = definitions.get(name) else {
        return None;
    };
    if !definition.is_fieldless() {
        return None;
    }
    let discriminant = u32::try_from(definition.discriminant_of(variant)?).ok()?;
    Some(f64::from(discriminant))
}

/// How many components the vector constructor `callee` (`Vec3<f32>`) takes;
/// `None` for any other callee.
fn vector_constructor_dim(callee: &Expression) -> Option<usize> {
    let ExpressionKind::TypeDeclaration(name_expr, Some(_), _, _) = &callee.node else {
        return None;
    };
    let ExpressionKind::Identifier(name, _) = &name_expr.node else {
        return None;
    };
    vec_dim(name).map(usize::from)
}

/// The argument a struct constructor passes for `field`, declared at
/// `position`: the one named after it, or the one at its position when the
/// call names none.
fn struct_argument<'a>(
    args: &'a [Expression],
    field: &str,
    position: usize,
) -> Option<&'a Expression> {
    let is_named = |arg: &Expression| matches!(arg.node, ExpressionKind::NamedArgument(..));
    if !args.iter().any(is_named) {
        return args.get(position);
    }
    args.iter().find_map(|arg| {
        let ExpressionKind::NamedArgument(name, value) = &arg.node else {
            return None;
        };
        (name == field).then_some(value.as_ref())
    })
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

fn extract_array_size(expr: &Expression, consts: &HashMap<String, usize>) -> Option<usize> {
    if let ExpressionKind::Call(func_expr, _) = &expr.node {
        if let ExpressionKind::TypeDeclaration(_, Some(generics), _, _) = &func_expr.node {
            if generics.len() >= 2 {
                // The size is the second generic argument.
                return try_eval_const_size(&generics[1], consts);
            }
        }
    }
    None
}

/// Evaluates a simple constant size expression: a non-negative integer literal,
/// integer arithmetic over such literals, or a named top-level `const` resolved
/// through `consts`. Uses checked arithmetic to detect and prevent overflow,
/// which would otherwise silently wrap to a small value and cause incorrect
/// buffer allocation sizes.
fn try_eval_const_size(expr: &Expression, consts: &HashMap<String, usize>) -> Option<usize> {
    match &expr.node {
        ExpressionKind::Literal(Literal::Integer(int_lit)) => {
            let val = integer_literal_as_i128(int_lit);
            (val >= 0).then_some(val as usize)
        }
        // A named top-level `const` used as the size (e.g. `Array<f32, PAINT>()`
        // where `const PAINT = 128 * 128 * 4`). Unresolved names yield `None`.
        // In a resolved constructor's generic slot the name arrives as a
        // `Custom` type node; in a const's own initializer it is a plain
        // identifier expression. Resolve both against the const table.
        ExpressionKind::Identifier(name, _) => consts.get(name).copied(),
        ExpressionKind::Type(ty, _) => match &ty.kind {
            crate::ast::types::TypeKind::Custom(name, _) => consts.get(name).copied(),
            _ => None,
        },
        ExpressionKind::Binary(left, op, right) => {
            let l = try_eval_const_size(left, consts)?;
            let r = try_eval_const_size(right, consts)?;
            match op {
                BinaryOp::Add => l.checked_add(r),
                BinaryOp::Sub => l.checked_sub(r),
                BinaryOp::Mul => l.checked_mul(r),
                BinaryOp::Div if r > 0 => Some(l / r),
                _ => None,
            }
        }
        _ => None,
    }
}

fn integer_literal_as_i128(int_lit: &IntegerLiteral) -> i128 {
    match int_lit {
        IntegerLiteral::I8(v) => *v as i128,
        IntegerLiteral::I16(v) => *v as i128,
        IntegerLiteral::I32(v) => *v as i128,
        IntegerLiteral::I64(v) => *v as i128,
        IntegerLiteral::I128(v) => *v,
        IntegerLiteral::U8(v) => *v as i128,
        IntegerLiteral::U16(v) => *v as i128,
        IntegerLiteral::U32(v) => *v as i128,
        IntegerLiteral::U64(v) => *v as i128,
        IntegerLiteral::U128(v) => *v as i128,
    }
}
