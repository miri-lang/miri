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
//!
//! Statements of a block run in order, so a later assignment of constants to
//! a binding the block declares (`spots = [...]`, `bloom = Bloom(...)`,
//! `bloom.spots = [...]`) replaces the contents recorded for it, and the
//! entry lists each such assignment ([`GpuBufferInit::writes`]). A host write
//! the entry does not list is one the web target cannot carry.

use std::collections::HashMap;

use crate::ast::expression::{Expression, ExpressionKind, LeftHandSideExpression};
use crate::ast::literal::{FloatLiteral, IntegerLiteral, Literal};
use crate::ast::operator::{AssignmentOp, BinaryOp, UnaryOp};
use crate::ast::place_path::{field_binding_name, member_names};
use crate::ast::statement::{BindingResidency, Statement, StatementKind, VariableDeclarationType};
use crate::ast::types::{vec_dim, BuiltinCollectionKind, TypeKind};
use crate::ast::Program;
use crate::error::syntax::Span;

use super::context::{SymbolInfo, TypeDefinition};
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
    /// Where each host assignment folded into these contents is written, in
    /// the order they run: the span lowering gives the upload of its value.
    pub writes: Vec<Span>,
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
            symbols: &self.type_table.global_scope,
        };
        collect_from_block(&program.body, &mut self.gpu_buffer_inits, &scope);
    }
}

/// What a buffer's initializer is read against: the top-level integer
/// `const`s a size may name, the program's types, whose fields a struct
/// literal element is written in, and the top-level symbols, whose `const`s
/// an element may name.
struct Scope<'s> {
    consts: &'s HashMap<String, usize>,
    definitions: &'s HashMap<String, TypeDefinition>,
    symbols: &'s HashMap<String, SymbolInfo>,
}

/// The device buffers of a gpu binding a block declares, by the key its
/// contents are recorded under: its own, or one per field of the struct or
/// class its constructor call builds.
enum DeclaredBuffers {
    Whole(Span),
    Fields(Vec<FieldBuffer>),
}

/// A field of a gpu struct or class binding whose constructor argument is
/// written, keyed by where that argument is written.
struct FieldBuffer {
    name: String,
    position: usize,
    key: Span,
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

/// Collects the buffers `stmts` declare, in order, folding each assignment
/// of constants to a binding declared earlier in the same block into its
/// contents. A statement nested in this one is a block of its own, whose
/// writes to these bindings run only on some paths or more than once.
fn collect_from_block(
    stmts: &[Statement],
    inits: &mut HashMap<Span, GpuBufferInit>,
    scope: &Scope<'_>,
) {
    let mut declared = HashMap::new();
    for stmt in stmts {
        collect_from_statement(stmt, &mut declared, inits, scope);
    }
}

fn collect_from_statement(
    stmt: &Statement,
    declared: &mut HashMap<String, DeclaredBuffers>,
    inits: &mut HashMap<Span, GpuBufferInit>,
    scope: &Scope<'_>,
) {
    match &stmt.node {
        StatementKind::Variable(decls, _) => {
            for decl in decls {
                if decl.residency != BindingResidency::Gpu {
                    continue;
                }
                let buffers = match &decl.initializer {
                    Some(init) => collect_declared(&decl.name, decl.name_span, init, inits, scope),
                    None => DeclaredBuffers::Whole(decl.name_span),
                };
                declared.insert(decl.name.clone(), buffers);
            }
        }
        StatementKind::Expression(expr) => fold_assignment(expr, declared, inits, scope),
        StatementKind::Block(stmts) => collect_from_block(stmts, inits, scope),
        StatementKind::If(_, then_branch, else_branch, _) => {
            collect_nested(then_branch, inits, scope);
            if let Some(e) = else_branch {
                collect_nested(e, inits, scope);
            }
        }
        StatementKind::While(_, body, _) | StatementKind::For(_, _, body) => {
            collect_nested(body, inits, scope);
        }
        StatementKind::Forall { body, .. } => {
            collect_nested(body, inits, scope);
        }
        StatementKind::FunctionDeclaration(decl) => {
            if let Some(body) = &decl.body {
                collect_nested(body, inits, scope);
            }
        }
        _ => {}
    }
}

/// Collects a statement nested in another, which declares buffers of its own
/// and folds no write to its parent's.
fn collect_nested(stmt: &Statement, inits: &mut HashMap<Span, GpuBufferInit>, scope: &Scope<'_>) {
    collect_from_statement(stmt, &mut HashMap::new(), inits, scope);
}

/// Records the contents `init` gives the gpu binding `name`, declared at
/// `name_span`, and answers which buffers the binding has: one per field of
/// a struct or class its constructor call builds, else its own.
fn collect_declared(
    name: &str,
    name_span: Span,
    init: &Expression,
    inits: &mut HashMap<Span, GpuBufferInit>,
    scope: &Scope<'_>,
) -> DeclaredBuffers {
    if let Some(buffer) = constant_buffer_init(name, init, scope) {
        inits.insert(name_span, buffer);
    }
    match collect_field_inits(name, init, inits, scope) {
        Some(fields) => DeclaredBuffers::Fields(fields),
        None => DeclaredBuffers::Whole(name_span),
    }
}

/// Records the contents of each field of `name`, a gpu binding of a struct or
/// class built by the constructor call `init`, keyed by where the argument
/// initializing the field is written, and answers those fields; `None` when
/// `init` is no constructor call.
fn collect_field_inits(
    name: &str,
    init: &Expression,
    inits: &mut HashMap<Span, GpuBufferInit>,
    scope: &Scope<'_>,
) -> Option<Vec<FieldBuffer>> {
    let fields = constructed_fields(init, scope.definitions)?;
    let mut buffers = Vec::with_capacity(fields.len());
    for (position, field) in fields.into_iter().enumerate() {
        let Some(argument) = field_initializer(init, field, position) else {
            continue;
        };
        if let Some(buffer) =
            constant_buffer_init(&field_binding_name(name, field), argument, scope)
        {
            inits.insert(argument.span, buffer);
        }
        buffers.push(FieldBuffer {
            name: field.to_string(),
            position,
            key: argument.span,
        });
    }
    Some(buffers)
}

/// Folds `expr`, when it assigns constants to a buffer of a binding the
/// block declared, into the buffer's contents. Any other write is left
/// unrecorded, and the web target refuses it where it is written.
fn fold_assignment(
    expr: &Expression,
    declared: &HashMap<String, DeclaredBuffers>,
    inits: &mut HashMap<Span, GpuBufferInit>,
    scope: &Scope<'_>,
) {
    let ExpressionKind::Assignment(target, AssignmentOp::Assign, value) = &expr.node else {
        return;
    };
    let folded = match target.as_ref() {
        LeftHandSideExpression::Identifier(target) => {
            binding_contents(target, value, declared, scope)
        }
        LeftHandSideExpression::Member(target) => field_contents(target, value, declared, scope),
        // A host store into one element of a gpu buffer is refused on every
        // target, before any buffer is built.
        LeftHandSideExpression::Index(_) => Vec::new(),
    };
    for (key, mut buffer) in folded {
        if let Some(earlier) = inits.remove(&key) {
            buffer.writes = earlier.writes;
        }
        buffer.writes.push(expr.span);
        inits.insert(key, buffer);
    }
}

/// The contents assigning `value` to the binding `target` names gives each
/// of its buffers whose new contents are constants, with each one's key.
fn binding_contents(
    target: &Expression,
    value: &Expression,
    declared: &HashMap<String, DeclaredBuffers>,
    scope: &Scope<'_>,
) -> Vec<(Span, GpuBufferInit)> {
    let ExpressionKind::Identifier(name, None) = &target.node else {
        return Vec::new();
    };
    match declared.get(name) {
        Some(DeclaredBuffers::Whole(key)) => (constant_buffer_init(name, value, scope))
            .map(|buffer| (*key, buffer))
            .into_iter()
            .collect(),
        Some(DeclaredBuffers::Fields(fields)) => {
            if constructed_fields(value, scope.definitions).is_none() {
                return Vec::new();
            }
            (fields.iter())
                .filter_map(|field| {
                    let argument = field_initializer(value, &field.name, field.position)?;
                    let field_name = field_binding_name(name, &field.name);
                    let buffer = constant_buffer_init(&field_name, argument, scope)?;
                    Some((field.key, buffer))
                })
                .collect()
        }
        None => Vec::new(),
    }
}

/// The contents assigning `value` to the field `target` names
/// (`bloom.spots`) gives its buffer, when they are constants.
fn field_contents(
    target: &Expression,
    value: &Expression,
    declared: &HashMap<String, DeclaredBuffers>,
    scope: &Scope<'_>,
) -> Vec<(Span, GpuBufferInit)> {
    let Some((root, field)) = member_names(target) else {
        return Vec::new();
    };
    let Some(DeclaredBuffers::Fields(fields)) = declared.get(root) else {
        return Vec::new();
    };
    let Some(key) = fields.iter().find(|f| f.name == field).map(|f| f.key) else {
        return Vec::new();
    };
    (constant_buffer_init(&field_binding_name(root, field), value, scope))
        .map(|buffer| (key, buffer))
        .into_iter()
        .collect()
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
    let values = extract_const_array_values(init, scope)?;
    let length = extract_array_size(init, scope.consts);
    if is_sized_constructor(init) && length.is_none() {
        return None;
    }
    Some(GpuBufferInit {
        name: name.to_string(),
        values,
        length,
        writes: Vec::new(),
    })
}

fn is_sized_constructor(expr: &Expression) -> bool {
    matches!(&expr.node, ExpressionKind::Call(func_expr, _) if is_array_constructor(func_expr))
}

fn extract_const_array_values(expr: &Expression, scope: &Scope<'_>) -> Option<Vec<f64>> {
    match &expr.node {
        ExpressionKind::Array(elements, _) | ExpressionKind::List(elements) => {
            let mut values = Vec::with_capacity(elements.len());
            for element in elements {
                extend_with_element(&mut values, element, scope)?;
            }
            Some(values)
        }
        // A `const` array is the literal it stands for.
        ExpressionKind::Identifier(name, None) => {
            let literal = constant_symbol(name, scope)?.aggregate_value.as_deref()?;
            extract_const_array_values(literal, scope)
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
/// number or numeric `const` itself, a `bool` literal or `const` as 1 or 0,
/// a variant of an enum without payloads as its discriminant, a vector
/// constructor's components in order, a struct constructor's fields in
/// declaration order.
/// `None` for any other element, and for a constructor that does not spell
/// every value: a value left out would shift every later one into another's
/// place.
fn extend_with_element(values: &mut Vec<f64>, expr: &Expression, scope: &Scope<'_>) -> Option<()> {
    let definitions = scope.definitions;
    if let Some(value) = numeric_lane(expr, scope).or_else(|| lane_constant(expr, scope)) {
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
            .try_for_each(|arg| extend_with_element(values, arg, scope));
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
        extend_with_element(values, arg, scope)
    })
}

/// The lane value of a `bool`, 1 or 0, or of a variant of an enum without
/// payloads (`Phase.Flying`), the discriminant the host stores for it;
/// `None` for any other expression.
fn lane_constant(expr: &Expression, scope: &Scope<'_>) -> Option<f64> {
    if let Some(value) = bool_lane(expr, scope) {
        return Some(value);
    }
    let ExpressionKind::Member(base, member) = &expr.node else {
        return None;
    };
    let (ExpressionKind::Identifier(name, _), ExpressionKind::Identifier(variant, _)) =
        (&base.node, &member.node)
    else {
        return None;
    };
    let Some(TypeDefinition::Enum(definition)) = scope.definitions.get(name) else {
        return None;
    };
    if !definition.is_fieldless() {
        return None;
    }
    let discriminant = u32::try_from(definition.discriminant_of(variant)?).ok()?;
    Some(f64::from(discriminant))
}

/// 1 or 0 for a `bool` literal or a `const` holding one; `None` for any
/// other expression.
fn bool_lane(expr: &Expression, scope: &Scope<'_>) -> Option<f64> {
    let literal = if let ExpressionKind::Identifier(name, None) = &expr.node {
        constant_symbol(name, scope)?.value.as_ref()?
    } else if let ExpressionKind::Literal(literal) = &expr.node {
        literal
    } else {
        return None;
    };
    let Literal::Boolean(value) = literal else {
        return None;
    };
    Some(f64::from(u8::from(*value)))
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

/// The number `expr` is: a numeric literal, a `const` holding a number, or
/// the negation of either.
fn numeric_lane(expr: &Expression, scope: &Scope<'_>) -> Option<f64> {
    match &expr.node {
        ExpressionKind::Literal(literal) => numeric_literal(literal),
        ExpressionKind::Identifier(name, None) => {
            numeric_literal(constant_symbol(name, scope)?.value.as_ref()?)
        }
        ExpressionKind::Unary(UnaryOp::Negate, operand) => {
            numeric_lane(operand, scope).map(|value| -value)
        }
        _ => None,
    }
}

fn numeric_literal(literal: &Literal) -> Option<f64> {
    match literal {
        Literal::Integer(int_lit) => Some(integer_literal_as_f64(int_lit)),
        Literal::Float(FloatLiteral::F32(v)) => Some(f64::from(f32::from_bits(*v))),
        Literal::Float(FloatLiteral::F64(v)) => Some(f64::from_bits(*v)),
        Literal::String(_)
        | Literal::Boolean(_)
        | Literal::Identifier(_)
        | Literal::Regex(_)
        | Literal::None => None,
    }
}

/// The top-level `const` `name` names. A `const` is never shadowed, so the
/// name means it wherever it is read.
fn constant_symbol<'s>(name: &str, scope: &Scope<'s>) -> Option<&'s SymbolInfo> {
    scope.symbols.get(name).filter(|symbol| symbol.is_constant)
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
