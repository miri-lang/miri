// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! `forall` capture validation.
//!
//! Walks the body of a `forall` looking for free identifiers (references to
//! outer-scope variables) that lower to WGSL storage buffers or uniform
//! scalars, and rejects every capture the device cannot receive intact:
//!
//!   * **Host-resident captures**. A buffer may only be captured into a
//!     kernel when its binding residency is `Gpu`. Capturing a host-resident
//!     binding is a type error with two machine-applicable fix-its (annotate
//!     with `gpu let`, or copy explicitly above the loop). There is no
//!     implicit upload — residency is source-visible.
//!   * **Dynamically sized collections**. Only a fixed-size `Array<T, N>` has
//!     a device layout a kernel can bind as a storage buffer.
//!   * **Non-buffer-eligible element types**. Even a gpu-resident buffer must
//!     hold a WGSL storage-buffer-eligible scalar. Bool is the motivating
//!     rejection: WGSL allows `bool` as a local but forbids it inside
//!     `var<storage>` bindings, so an `Array<Boolean, N>` capture would
//!     round-trip as invalid shader source.
//!   * **Constants a kernel cannot hold**. A `const` is not captured: its
//!     value is known at compile time, and the kernel reads a number or a
//!     `bool` as itself and builds an array from constants where it reads it.
//!     Of the `const`s holding an array or a tuple, only a fixed-size array
//!     of numbers has a device form, so any other such `const` is refused
//!     with that repair, and so is an integer element outside the 32-bit lane
//!     a kernel holds it in. A `const` of a type with no 32-bit lane is
//!     refused like a captured scalar of that type.
//!   * **Scalars without a capture lane**. A captured scalar travels in a
//!     32-bit uniform lane under the GPU wire format; a type with no such lane
//!     is refused, and a constant too large for its lane is refused here
//!     rather than truncated (a run-time value is range-checked at launch).

use crate::diagnostics::DiagnosticCode;
use std::collections::HashSet;

use crate::ast::expression::LeftHandSideExpression;
use crate::ast::gpu_wire::{
    device_aggregate, first_element_outside_lane, scalar_capture_wire, DeviceScalar, LaneOverflow,
    NoDeclaredTypes,
};
use crate::ast::literal::Literal;
use crate::ast::place_path::{field_binding_name, member_names};
use crate::ast::statement::BindingResidency;
use crate::ast::types::{Type, FRAME_INPUT_TYPE_NAME};
use crate::ast::{Expression, ExpressionKind, Statement, StatementKind, VariableDeclaration};
use crate::error::syntax::Span;
use crate::type_checker::context::{Context, SymbolInfo};
use crate::type_checker::diagnostics::spelled;
use crate::type_checker::field_bindings::{group_field_names, group_fields};
use crate::type_checker::utils::{
    captured_buffer_element, is_gpu_buffer_element, is_residency_gated_buffer,
};
use crate::type_checker::TypeChecker;

/// A rejected `forall` capture, paired with the span of the offending
/// reference inside the loop body.
enum CaptureViolation {
    HostResident {
        name: String,
        span: Span,
    },
    NonBufferElement {
        name: String,
        elem_ty: Type,
        span: Span,
    },
    DynamicCollection {
        name: String,
        ty: Type,
        span: Span,
    },
    UnsupportedScalarCapture {
        name: String,
        ty: Type,
        span: Span,
    },
    /// A gpu-resident struct or class binding read whole: the kernel reads
    /// its fields, each a binding of its own, and the struct has no device
    /// form beside them.
    WholeFieldGroup {
        name: String,
        span: Span,
    },
    /// A field of a gpu-resident struct that is a struct or class itself:
    /// a kernel reads the fields of a gpu-resident struct one level deep.
    NestedFieldGroup {
        name: String,
        span: Span,
    },
    UnheldConstant {
        name: String,
        ty: Type,
        span: Span,
    },
    CapturedConstantOutOfRange {
        name: String,
        value: i128,
        lane: DeviceScalar,
        range: (i128, i128),
        span: Span,
    },
    ConstantElementOutOfRange {
        name: String,
        overflow: LaneOverflow,
        span: Span,
    },
}

impl TypeChecker {
    /// Reports a diagnostic for every invalid captured outer-scope buffer: a
    /// host-resident capture (must be gpu-resident), or a gpu-resident buffer
    /// whose element type is not WGSL-storage-eligible.
    ///
    /// Runs after the body's per-expression GPU-compatibility checks; both
    /// checks here are ones those checks cannot perform, since the captured
    /// variable was bound outside the kernel scope where the in-GPU predicate
    /// does not apply.
    pub(crate) fn check_gpu_for_captures(
        &mut self,
        loop_decls: &[VariableDeclaration],
        body: &Statement,
        context: &Context,
    ) {
        let mut bound: HashSet<String> = loop_decls.iter().map(|d| d.name.clone()).collect();
        let mut reported: HashSet<String> = HashSet::new();
        let mut violations: Vec<CaptureViolation> = Vec::new();

        visit_stmt(body, &mut bound, context, &mut reported, &mut violations);
        let mut violations: Vec<CaptureViolation> = (violations.into_iter())
            .map(|violation| self.grouped_capture(violation, context))
            .collect();
        // The walk judges an element by the built-in types alone; a buffer of
        // structs is judged where it is declared, against the program's types.
        violations.retain(|violation| match violation {
            CaptureViolation::NonBufferElement { elem_ty, .. } => {
                !self.is_judged_buffer_struct(&elem_ty.kind)
            }
            CaptureViolation::HostResident { .. }
            | CaptureViolation::WholeFieldGroup { .. }
            | CaptureViolation::NestedFieldGroup { .. }
            | CaptureViolation::DynamicCollection { .. }
            | CaptureViolation::UnsupportedScalarCapture { .. }
            | CaptureViolation::UnheldConstant { .. }
            | CaptureViolation::CapturedConstantOutOfRange { .. }
            | CaptureViolation::ConstantElementOutOfRange { .. } => true,
        });

        for violation in violations {
            self.report_capture_violation(violation);
        }
    }

    fn report_capture_violation(&mut self, violation: CaptureViolation) {
        match violation {
            CaptureViolation::HostResident { name, span } => self.report_error_with_help(DiagnosticCode::TarGpuResidencyViolation,
                format!("'gpu forall' capture '{}' must be gpu-resident.", name),
                span,
                format!(
                    "Annotate the binding with 'gpu let', or copy explicitly: 'gpu let {}_gpu = {}'.",
                    name, name
                ),
            ),
            CaptureViolation::NonBufferElement {
                name,
                elem_ty,
                span,
            } => self.report_error(DiagnosticCode::TarGpuParallelConstruct,
                format!(
                    "'gpu forall' capture '{}' has element type '{}' which is not a valid WGSL storage-buffer element. WGSL storage buffers require a numeric scalar (i32 / u32 / i64 / u64 / f32 / f64); 'bool' must be packed to 'i32' or 'u32'",
                    name, spelled(&elem_ty)
                ),
                span,
            ),
            CaptureViolation::DynamicCollection { name, ty, span } => self.report_error_with_help(
                DiagnosticCode::TarGpuParallelConstruct,
                format!(
                    "'gpu forall' capture '{}' has type '{}', a dynamically sized collection with no fixed device layout, so a kernel cannot bind it as a storage buffer.",
                    name, spelled(&ty)
                ),
                span,
                "Copy the elements into a fixed-size 'Array<T, N>' bound with 'gpu var', and capture that.".to_string(),
            ),
            CaptureViolation::WholeFieldGroup { name, span } => self.report_error_with_help(
                DiagnosticCode::TarGpuParallelConstruct,
                format!(
                    "'gpu forall' reads gpu-resident struct '{name}' whole: a kernel reads the \
                     fields of a gpu-resident struct, each a device buffer or value of its own, \
                     and the struct has no device form beside them"
                ),
                span,
                format!(
                    "name the fields the kernel reads, as '{name}.<field>', or copy '{name}' to \
                     the host first: 'let h = {name}'"
                ),
            ),
            CaptureViolation::NestedFieldGroup { name, span } => self.report_error_with_help(
                DiagnosticCode::TarGpuParallelConstruct,
                format!(
                    "'gpu forall' reads '{name}', a struct field of a gpu-resident struct: a \
                     kernel reads the fields of a gpu-resident struct one level deep"
                ),
                span,
                format!(
                    "declare '{name}' as a gpu binding of its own, or give the outer struct \
                     the fields the kernel reads"
                ),
            ),
            CaptureViolation::UnsupportedScalarCapture { name, ty, span } => self.report_error(
                DiagnosticCode::TarGpuParallelConstruct,
                unsupported_capture_message(&name, &ty),
                span,
            ),
            CaptureViolation::UnheldConstant { name, ty, span } => self.report_error_with_help(
                DiagnosticCode::TarGpuParallelConstruct,
                format!(
                    "'gpu forall' reads constant '{}' of type '{}', which a kernel cannot hold: a kernel reads a constant only as a number, a bool, an array of numbers or a tuple of numbers and bools.",
                    name, spelled(&ty)
                ),
                span,
                format!(
                    "Write '{}' as a fixed-size array of numbers (i32 / u32 / i64 / u64 / f32 / f64) or a tuple of numbers and bools, or read it on the host and pass the values the kernel needs.",
                    name
                ),
            ),
            CaptureViolation::CapturedConstantOutOfRange {
                name,
                value,
                lane,
                range: (min, max),
                span,
            } => self.report_error(
                DiagnosticCode::TarGpuValueOutOfRange,
                format!(
                    "'gpu forall' capture '{}' has value {} which exceeds {} range [{}, {}], \
                     the 32-bit lane it travels in on the device",
                    name,
                    value,
                    lane.name(),
                    min,
                    max
                ),
                span,
            ),
            CaptureViolation::ConstantElementOutOfRange {
                name,
                overflow,
                span,
            } => self.report_constant_element_out_of_range(&name, overflow, span),
        }
    }

    /// `violation`, a capture refused for having no 32-bit lane, refused for
    /// what it is when it names a gpu-resident struct or class whole, or a
    /// field of one that is a struct itself.
    fn grouped_capture(&self, violation: CaptureViolation, context: &Context) -> CaptureViolation {
        let CaptureViolation::UnsupportedScalarCapture { name, ty, span } = violation else {
            return violation;
        };
        let definitions = &self.type_table.global_type_definitions;
        if name.contains('.') && group_fields(&ty.kind, definitions).is_some() {
            return CaptureViolation::NestedFieldGroup { name, span };
        }
        if self.names_field_group(&name, context) {
            return CaptureViolation::WholeFieldGroup { name, span };
        }
        CaptureViolation::UnsupportedScalarCapture { name, ty, span }
    }

    fn report_constant_element_out_of_range(
        &mut self,
        name: &str,
        overflow: LaneOverflow,
        span: Span,
    ) {
        let LaneOverflow {
            index,
            value,
            lane,
            range: (min, max),
        } = overflow;
        self.report_error_with_help(
            DiagnosticCode::TarGpuValueOutOfRange,
            format!(
                "'gpu forall' reads constant '{name}', whose element {index} is {value}, \
                 which exceeds {} range [{min}, {max}], the 32-bit lane a kernel holds it in",
                lane.name()
            ),
            span,
            format!(
                "Keep every element of '{name}' within [{min}, {max}], or read '{name}' on the \
                 host and pass the kernel the values it needs."
            ),
        );
    }
}

/// What refuses the capture `name` of type `ty`, which has no 32-bit lane and
/// no buffer form. Lowering refuses a capture only an instantiation reveals
/// with these words, under the same code, so the two never disagree.
pub(crate) fn unsupported_capture_message(name: &str, ty: &Type) -> String {
    format!(
        "'gpu forall' cannot capture scalar '{name}' of type '{}': unsupported gpu scalar capture type. \
         A captured scalar travels in a 32-bit lane: the integers i8 through i64 and u8 through u64, \
         int, float, f32, and bool are supported; f16, f64, i128, u128, and non-scalar types are not.",
        spelled(ty)
    )
}

fn visit_stmt(
    stmt: &Statement,
    bound: &mut HashSet<String>,
    context: &Context,
    reported: &mut HashSet<String>,
    violations: &mut Vec<CaptureViolation>,
) {
    match &stmt.node {
        StatementKind::Block(stmts) => {
            let scope_snapshot = bound.clone();
            for s in stmts {
                visit_stmt(s, bound, context, reported, violations);
            }
            *bound = scope_snapshot;
        }
        StatementKind::Expression(expr) => visit_expr(expr, bound, context, reported, violations),
        StatementKind::Variable(decls, _) => {
            for d in decls {
                if let Some(init) = &d.initializer {
                    visit_expr(init, bound, context, reported, violations);
                }
                bound.insert(d.name.clone());
            }
        }
        StatementKind::Return(Some(e)) => visit_expr(e, bound, context, reported, violations),
        StatementKind::Return(None) => {}
        StatementKind::If(cond, then_branch, else_branch, _) => {
            visit_expr(cond, bound, context, reported, violations);
            visit_stmt(then_branch, bound, context, reported, violations);
            if let Some(eb) = else_branch {
                visit_stmt(eb, bound, context, reported, violations);
            }
        }
        StatementKind::While(cond, body, _) => {
            visit_expr(cond, bound, context, reported, violations);
            visit_stmt(body, bound, context, reported, violations);
        }
        StatementKind::For(inner_decls, iter, body)
        | StatementKind::GpuFrame(inner_decls, iter, body) => {
            visit_expr(iter, bound, context, reported, violations);
            let scope_snapshot = bound.clone();
            for d in inner_decls {
                bound.insert(d.name.clone());
            }
            visit_stmt(body, bound, context, reported, violations);
            *bound = scope_snapshot;
        }
        StatementKind::Forall {
            vars: inner_decls,
            iterable: iter,
            body,
            ..
        } => {
            visit_expr(iter, bound, context, reported, violations);
            let scope_snapshot = bound.clone();
            for d in inner_decls {
                bound.insert(d.name.clone());
            }
            visit_stmt(body, bound, context, reported, violations);
            *bound = scope_snapshot;
        }
        StatementKind::GpuFrameBlock(block) => {
            visit_stmt(block, bound, context, reported, violations);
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

fn visit_expr(
    expr: &Expression,
    bound: &mut HashSet<String>,
    context: &Context,
    reported: &mut HashSet<String>,
    violations: &mut Vec<CaptureViolation>,
) {
    match &expr.node {
        ExpressionKind::Identifier(name, _) => {
            check_captured_identifier(name, expr.span, bound, context, reported, violations);
        }
        ExpressionKind::Binary(lhs, _, rhs) | ExpressionKind::Logical(lhs, _, rhs) => {
            visit_expr(lhs, bound, context, reported, violations);
            visit_expr(rhs, bound, context, reported, violations);
        }
        ExpressionKind::Unary(_, inner)
        | ExpressionKind::Guard(_, inner)
        | ExpressionKind::NamedArgument(_, inner) => {
            visit_expr(inner, bound, context, reported, violations);
        }
        ExpressionKind::Call(callee, args) => {
            visit_call(callee, args, bound, context, reported, violations);
        }
        ExpressionKind::EnumValue(callee, args) => {
            visit_call(callee, args, bound, context, reported, violations);
        }
        ExpressionKind::Member(left, right) => match field_binding_capture(expr, bound, context) {
            Some(name) => {
                check_captured_identifier(&name, expr.span, bound, context, reported, violations);
            }
            None => {
                visit_expr(left, bound, context, reported, violations);
                visit_expr(right, bound, context, reported, violations);
            }
        },
        ExpressionKind::Index(left, right) => {
            visit_expr(left, bound, context, reported, violations);
            visit_expr(right, bound, context, reported, violations);
        }
        ExpressionKind::Assignment(lhs, _, rhs) => {
            visit_lhs(lhs, bound, context, reported, violations);
            visit_expr(rhs, bound, context, reported, violations);
        }
        ExpressionKind::Conditional(cond, then_e, else_opt, _) => {
            visit_conditional(
                cond,
                then_e,
                else_opt.as_deref(),
                bound,
                context,
                reported,
                violations,
            );
        }
        ExpressionKind::Range(start, end, _) => {
            visit_range(start, end.as_deref(), bound, context, reported, violations);
        }
        ExpressionKind::Array(elems, _)
        | ExpressionKind::List(elems)
        | ExpressionKind::Tuple(elems)
        | ExpressionKind::Set(elems)
        | ExpressionKind::FormattedString(elems, _) => {
            visit_each(elems, bound, context, reported, violations);
        }
        ExpressionKind::Map(entries) => {
            visit_map_entries(entries, bound, context, reported, violations);
        }
        ExpressionKind::Match(scrutinee, branches) => {
            visit_match(scrutinee, branches, bound, context, reported, violations);
        }
        ExpressionKind::Block(stmts, final_expr) => {
            visit_block_expr(stmts, final_expr, bound, context, reported, violations);
        }
        ExpressionKind::Cast(value_expr, _target_type_expr) => {
            visit_expr(value_expr, bound, context, reported, violations);
        }
        ExpressionKind::Literal(_)
        | ExpressionKind::Super
        | ExpressionKind::Type(_, _)
        | ExpressionKind::GenericType(_, _, _)
        | ExpressionKind::TypeDeclaration(_, _, _, _)
        | ExpressionKind::ImportPath(_, _)
        | ExpressionKind::StructMember(_, _)
        | ExpressionKind::Lambda(_) => {}
    }
}

fn visit_call(
    callee: &Expression,
    args: &[Expression],
    bound: &mut HashSet<String>,
    context: &Context,
    reported: &mut HashSet<String>,
    violations: &mut Vec<CaptureViolation>,
) {
    visit_expr(callee, bound, context, reported, violations);
    for a in args {
        // A gpu-resident struct handed whole to a function is handed as its
        // fields, each a binding the kernel captures.
        let fields = argument_group_fields(a, bound, context);
        if fields.is_empty() {
            visit_expr(a, bound, context, reported, violations);
        }
        for field in fields {
            check_captured_identifier(&field, a.span, bound, context, reported, violations);
        }
    }
}

/// The field bindings the call argument `arg` hands a function when it names
/// an outer gpu-resident struct or class binding whole; empty otherwise.
fn argument_group_fields(
    arg: &Expression,
    bound: &HashSet<String>,
    context: &Context,
) -> Vec<String> {
    let ExpressionKind::Identifier(name, None) = &arg.node else {
        return Vec::new();
    };
    if bound.contains(name) {
        return Vec::new();
    }
    group_field_names(name, context)
}

fn visit_conditional(
    cond: &Expression,
    then_e: &Expression,
    else_e: Option<&Expression>,
    bound: &mut HashSet<String>,
    context: &Context,
    reported: &mut HashSet<String>,
    violations: &mut Vec<CaptureViolation>,
) {
    visit_expr(cond, bound, context, reported, violations);
    visit_expr(then_e, bound, context, reported, violations);
    if let Some(else_e) = else_e {
        visit_expr(else_e, bound, context, reported, violations);
    }
}

fn visit_match(
    scrutinee: &Expression,
    branches: &[crate::ast::pattern::MatchBranch],
    bound: &mut HashSet<String>,
    context: &Context,
    reported: &mut HashSet<String>,
    violations: &mut Vec<CaptureViolation>,
) {
    visit_expr(scrutinee, bound, context, reported, violations);
    for b in branches {
        if let Some(guard) = &b.guard {
            visit_expr(guard, bound, context, reported, violations);
        }
        visit_stmt(&b.body, bound, context, reported, violations);
    }
}

fn visit_range(
    start: &Expression,
    end: Option<&Expression>,
    bound: &mut HashSet<String>,
    context: &Context,
    reported: &mut HashSet<String>,
    violations: &mut Vec<CaptureViolation>,
) {
    visit_expr(start, bound, context, reported, violations);
    if let Some(end) = end {
        visit_expr(end, bound, context, reported, violations);
    }
}

fn visit_each(
    elems: &[Expression],
    bound: &mut HashSet<String>,
    context: &Context,
    reported: &mut HashSet<String>,
    violations: &mut Vec<CaptureViolation>,
) {
    for e in elems {
        visit_expr(e, bound, context, reported, violations);
    }
}

fn visit_map_entries(
    entries: &[(Expression, Expression)],
    bound: &mut HashSet<String>,
    context: &Context,
    reported: &mut HashSet<String>,
    violations: &mut Vec<CaptureViolation>,
) {
    for (k, v) in entries {
        visit_expr(k, bound, context, reported, violations);
        visit_expr(v, bound, context, reported, violations);
    }
}

fn visit_block_expr(
    stmts: &[Statement],
    final_expr: &Expression,
    bound: &mut HashSet<String>,
    context: &Context,
    reported: &mut HashSet<String>,
    violations: &mut Vec<CaptureViolation>,
) {
    let snap = bound.clone();
    for s in stmts {
        visit_stmt(s, bound, context, reported, violations);
    }
    visit_expr(final_expr, bound, context, reported, violations);
    *bound = snap;
}

fn visit_lhs(
    lhs: &LeftHandSideExpression,
    bound: &mut HashSet<String>,
    context: &Context,
    reported: &mut HashSet<String>,
    violations: &mut Vec<CaptureViolation>,
) {
    match lhs {
        LeftHandSideExpression::Identifier(expr)
        | LeftHandSideExpression::Member(expr)
        | LeftHandSideExpression::Index(expr) => {
            visit_expr(expr, bound, context, reported, violations);
        }
    }
}

/// The field binding `expr` names, when it is `root.field` with `root` an
/// outer gpu-resident struct or class binding: the kernel captures the field,
/// as it captures a loose binding of the field's type.
fn field_binding_capture(
    expr: &Expression,
    bound: &HashSet<String>,
    context: &Context,
) -> Option<String> {
    let (root, field) = member_names(expr)?;
    let name = field_binding_name(root, field);
    (!bound.contains(root) && context.resolve_info(&name).is_some()).then_some(name)
}

fn check_captured_identifier(
    name: &str,
    span: Span,
    bound: &HashSet<String>,
    context: &Context,
    reported: &mut HashSet<String>,
    violations: &mut Vec<CaptureViolation>,
) {
    if bound.contains(name) || reported.contains(name) {
        return;
    }
    let Some(info) = context.resolve_info(name) else {
        return;
    };

    // A type's name, such as a struct's constructor, is no value the kernel
    // captures: what it builds is checked where the kernel holds it.
    if matches!(info.ty.kind, crate::ast::types::TypeKind::Meta(_)) {
        return;
    }

    // Skip special context types that are implicit in frame bodies.
    // The frame context is injected by the lowering phase, not captured.
    if matches!(
        &info.ty.kind,
        crate::ast::types::TypeKind::Custom(type_name, None)
        if type_name == FRAME_INPUT_TYPE_NAME
    ) {
        return;
    }

    let violation = if info.is_constant && info.aggregate_value.is_some() {
        constant_table_violation(name, span, info)
    } else if info.is_constant && scalar_capture_wire(&info.ty.kind).is_some() {
        // The kernel holds the number itself. One its lane cannot hold is
        // refused once the kernel is lowered, where a cast of it is known, as
        // in any function a kernel calls.
        None
    } else {
        capture_violation(name, span, info, context)
    };
    if let Some(violation) = violation {
        reported.insert(name.to_string());
        violations.push(violation);
    }
}

/// Why the outer binding `name` cannot be captured into the kernel.
fn capture_violation(
    name: &str,
    span: Span,
    info: &SymbolInfo,
    context: &Context,
) -> Option<CaptureViolation> {
    match captured_buffer_element(&info.ty.kind) {
        Some(elem_ty) => buffer_capture_violation(name, span, info, elem_ty),
        // Function values (math intrinsics, user fns) are called, not captured.
        None if matches!(info.ty.kind, crate::ast::types::TypeKind::Function(_)) => None,
        None => scalar_capture_violation(name, span, &info.ty, context),
    }
}

/// Why a `const` holding an array or tuple cannot be read in a kernel: only a
/// fixed-size array whose element is a number, and a tuple of device values,
/// have a device form, and each of an array's elements must fit the lane the
/// device holds it in. Such a constant is not captured; the kernel builds it
/// from constants where it reads it, as a function it calls does, and the
/// lane of each member of a tuple is checked there.
fn constant_table_violation(name: &str, span: Span, info: &SymbolInfo) -> Option<CaptureViolation> {
    // A constant's members are literals, which name no declared type.
    if device_aggregate(&info.ty.kind, &NoDeclaredTypes).is_some() {
        return None;
    }
    let element = (is_residency_gated_buffer(&info.ty.kind))
        .then(|| captured_buffer_element(&info.ty.kind))
        .flatten()
        .filter(|element| is_gpu_buffer_element(&element.kind));
    let Some(element) = element else {
        return Some(CaptureViolation::UnheldConstant {
            name: name.to_string(),
            ty: info.ty.clone(),
            span,
        });
    };
    let overflow = first_element_outside_lane(&element.kind, table_literals(info))?;
    Some(CaptureViolation::ConstantElementOutOfRange {
        name: name.to_string(),
        overflow,
        span,
    })
}

/// The literal each element of the constant array `info` holds is, in order;
/// an element written as anything else is skipped.
fn table_literals(info: &SymbolInfo) -> impl Iterator<Item = &Literal> {
    let items = info.aggregate_value.as_deref().map_or(&[][..], |value| {
        if let ExpressionKind::Array(items, _) | ExpressionKind::List(items) = &value.node {
            items.as_slice()
        } else {
            &[]
        }
    });
    items.iter().filter_map(|item| {
        if let ExpressionKind::Literal(literal) = &item.node {
            Some(literal)
        } else {
            None
        }
    })
}

/// Why a captured buffer cannot be bound: it is host-resident, it is a
/// dynamically sized collection (only a fixed-size `Array<T, N>` has a device
/// layout), or its element has no storage-buffer wire format.
fn buffer_capture_violation(
    name: &str,
    span: Span,
    info: &SymbolInfo,
    elem_ty: Type,
) -> Option<CaptureViolation> {
    if crate::ast::types::is_unresolved(&info.ty.kind) {
        return None;
    }
    if info.residency == BindingResidency::Host && is_residency_gated_buffer(&info.ty.kind) {
        return Some(CaptureViolation::HostResident {
            name: name.to_string(),
            span,
        });
    }
    if !is_residency_gated_buffer(&info.ty.kind) {
        return Some(CaptureViolation::DynamicCollection {
            name: name.to_string(),
            ty: info.ty.clone(),
            span,
        });
    }
    if is_gpu_buffer_element(&elem_ty.kind) {
        return None;
    }
    Some(CaptureViolation::NonBufferElement {
        name: name.to_string(),
        elem_ty,
        span,
    })
}

/// Why a captured scalar cannot be passed to the kernel: its type has no
/// capture lane in the GPU wire format, or it is a constant the lane cannot
/// hold. A value only known at run time is range-checked at the launch.
fn scalar_capture_violation(
    name: &str,
    span: Span,
    ty: &Type,
    context: &Context,
) -> Option<CaptureViolation> {
    // A binding whose type is unresolved was refused where it was declared.
    if crate::ast::types::is_unresolved(&ty.kind) {
        return None;
    }
    let Some(wire) = scalar_capture_wire(&ty.kind) else {
        return Some(CaptureViolation::UnsupportedScalarCapture {
            name: name.to_string(),
            ty: ty.clone(),
            span,
        });
    };
    let range @ (min, max) = wire.conversion.checked_range()?;
    let value = TypeChecker::resolve_const_int(name, Some(context))?;
    (value < min || value > max).then(|| CaptureViolation::CapturedConstantOutOfRange {
        name: name.to_string(),
        value,
        lane: wire.device,
        range,
        span,
    })
}
