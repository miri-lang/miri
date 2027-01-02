// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! What a kernel launch requires of its block size and its arguments, written
//! or left to their defaults.
//!
//! The type checker refuses a launch that breaks these rules in the same batch
//! as any other type error; lowering applies the same rules to what only an
//! instantiation reveals, through the same functions, so the two can never
//! disagree about the rule or its wording.

use crate::ast::call_arguments::CallArguments;
use crate::ast::common::Parameter;
use crate::ast::expression::{bind_arguments_to_parameters, Expression, ExpressionKind};
use crate::ast::formatter::expression_text;
use crate::ast::gpu_wire::{scalar_capture_wire, WireFormat};
use crate::ast::types::{Type, TypeKind};
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::context::Context;

/// A launch the rules refuse: the code, what to say and where, and the fix.
pub(crate) struct LaunchRefusal {
    pub code: DiagnosticCode,
    pub message: String,
    pub span: Span,
    pub help: String,
}

/// The workgroup size a launch's block argument fixes at compile time.
///
/// It is refused when it is not `Dim3(x, y, z)` of integer literals
/// (MER_TYP_022) or when a dimension is below 1 (MER_TYP_019). `shown`
/// writes an expression as a message quotes it.
pub(crate) fn launch_block_size(
    block: &Expression,
    shown: &dyn Fn(&Expression) -> String,
) -> Result<[u32; 3], LaunchRefusal> {
    let components = match &block.node {
        ExpressionKind::Call(func, args)
            if args.len() == 3
                && matches!(&func.node, ExpressionKind::Identifier(name, _) if name == "Dim3") =>
        {
            args
        }
        _ => {
            return Err(block_size_not_literal(
                block,
                "a `Dim3` of integer literals",
                shown,
            ))
        }
    };
    let mut size = [0u32; 3];
    for (slot, component) in size.iter_mut().zip(components.iter()) {
        let value = integer_literal_value(component)
            .ok_or_else(|| block_size_not_literal(component, "an integer literal", shown))?;
        *slot = u32::try_from(value)
            .ok()
            .filter(|dimension| *dimension > 0)
            .ok_or_else(|| block_dimension_below_one(block, shown))?;
    }
    Ok(size)
}

fn block_size_not_literal(
    found: &Expression,
    expected: &str,
    shown: &dyn Fn(&Expression) -> String,
) -> LaunchRefusal {
    LaunchRefusal {
        code: DiagnosticCode::TypGpuLaunchBlockSizeNotLiteral,
        message: format!(
            "a launch's block size is fixed when its kernel is compiled, \
             but {} is not {expected}",
            shown(found)
        ),
        span: found.span,
        help: "write the block size with integer literals, e.g. `Dim3(16, 16, 1)`".to_string(),
    }
}

fn block_dimension_below_one(
    block: &Expression,
    shown: &dyn Fn(&Expression) -> String,
) -> LaunchRefusal {
    LaunchRefusal {
        code: DiagnosticCode::TypGpuLaunchBlockDimensionsInvalid,
        message: format!(
            "each dimension of a launch's block size must be at least 1, but the block is {}",
            shown(block)
        ),
        span: block.span,
        help: "use 1 for a dimension the kernel does not use, e.g. `Dim3(16, 1, 1)`".to_string(),
    }
}

/// The refusal of a host-resident buffer passed to a `gpu fn`: the kernel
/// reads its buffers from device memory. `name` is the binding passed, or
/// `None` for a value built in the call itself.
pub(crate) fn host_buffer_refusal(name: Option<&str>, span: Span) -> LaunchRefusal {
    let (message, help) = match name {
        Some(name) => (
            format!("a gpu fn reads its buffers from device memory, but `{name}` is host-resident"),
            format!("declare it on the device: `gpu let {name} = ...` (or `gpu var` to write it)"),
        ),
        None => (
            "a gpu fn reads its buffers from device memory, but an array built in the call \
             is host-resident"
                .to_string(),
            "bind it on the device first, e.g. `gpu let buf = [...]`, and pass `buf`".to_string(),
        ),
    };
    LaunchRefusal {
        code: DiagnosticCode::TypGpuFunctionHostBufferMismatch,
        message,
        span,
        help,
    }
}

/// The refusal of a launch that leaves out the buffer parameter `param`,
/// whose default the host builds: a kernel reads its buffers from device
/// memory, where no default can put one.
fn default_buffer_refusal(param: &str, span: Span) -> LaunchRefusal {
    LaunchRefusal {
        code: DiagnosticCode::TypGpuFunctionHostBufferMismatch,
        message: format!(
            "a gpu fn reads its buffers from device memory, but the default of `{param}` is \
             host-resident"
        ),
        span,
        help: format!(
            "bind it on the device first, e.g. `gpu let {param} = [...]`, and pass it as `{param}`"
        ),
    }
}

/// The refusal of the constant `value` handed to a kernel through the 32-bit
/// lane of `wire`, when the lane does not hold it; `subject` says what has
/// that value.
fn lane_refusal(
    subject: String,
    value: i128,
    wire: WireFormat,
    span: Span,
) -> Option<LaunchRefusal> {
    let (min, max) = wire.conversion.checked_range()?;
    (value < min || value > max).then(|| LaunchRefusal {
        code: DiagnosticCode::TarGpuValueOutOfRange,
        message: format!(
            "{subject} has value {value} which exceeds {} range [{min}, {max}], the 32-bit lane \
             it travels in on the device",
            wire.device.name()
        ),
        span,
        help: format!(
            "keep the value within [{min}, {max}], or compute with it on the host and pass the \
             kernel the values it needs"
        ),
    })
}

/// The refusal of `call`, a call of the `gpu fn` `kernel` that host code
/// makes without launching it: a `gpu fn` runs on the device, and the host
/// runs it only through `.launch(grid, block)`.
fn unlaunched_kernel_refusal(kernel: &str, call: &str, span: Span) -> LaunchRefusal {
    LaunchRefusal {
        code: DiagnosticCode::TarGpuResidencyViolation,
        message: format!(
            "`{call}` is not launched: the gpu fn `{kernel}` runs on the device, \
             and host code runs it only through `.launch(grid, block)`"
        ),
        span,
        help: format!(
            "launch it where it is called, with the grid's blocks and then each \
             block's threads: `{call}.launch(Dim3(1, 1, 1), Dim3(1, 1, 1))`"
        ),
    }
}

/// The value of an integer literal, negated ones included; `None` for any
/// other expression, or a literal past the `i128` range.
pub(crate) fn integer_literal_value(expr: &Expression) -> Option<i128> {
    use crate::ast::literal::{IntegerLiteral, Literal};
    use crate::ast::operator::UnaryOp;

    match &expr.node {
        ExpressionKind::Literal(Literal::Integer(literal)) => match *literal {
            IntegerLiteral::I8(v) => Some(v.into()),
            IntegerLiteral::I16(v) => Some(v.into()),
            IntegerLiteral::I32(v) => Some(v.into()),
            IntegerLiteral::I64(v) => Some(v.into()),
            IntegerLiteral::I128(v) => Some(v),
            IntegerLiteral::U8(v) => Some(v.into()),
            IntegerLiteral::U16(v) => Some(v.into()),
            IntegerLiteral::U32(v) => Some(v.into()),
            IntegerLiteral::U64(v) => Some(v.into()),
            IntegerLiteral::U128(v) => i128::try_from(v).ok(),
        },
        ExpressionKind::Unary(UnaryOp::Negate, operand) => {
            integer_literal_value(operand).and_then(i128::checked_neg)
        }
        _ => None,
    }
}

/// `expr` rebuilt from the tree for the forms a launch block holds: a name, a
/// call, an integer literal.
pub(crate) fn rebuilt(expr: &Expression) -> Option<String> {
    match &expr.node {
        ExpressionKind::Identifier(name, _) => Some(name.clone()),
        ExpressionKind::Call(func, args) => {
            let written: Option<Vec<String>> = (args.iter().enumerate())
                .map(|(position, arg)| Some(args.spelled(position, rebuilt(arg)?)))
                .collect();
            Some(format!("{}({})", rebuilt(func)?, written?.join(", ")))
        }
        _ => integer_literal_value(expr).map(|value| value.to_string()),
    }
}

impl crate::type_checker::TypeChecker {
    /// Refuses `kernel.launch(grid, block)` whose block size breaks the launch
    /// rules, or whose kernel is a `gpu fn` call handed a host-resident buffer.
    pub(crate) fn check_launch_call(
        &mut self,
        func: &Expression,
        args: &[Expression],
        context: &crate::type_checker::context::Context,
    ) {
        let ExpressionKind::Member(receiver, property) = &func.node else {
            return;
        };
        let is_launch =
            matches!(&property.node, ExpressionKind::Identifier(name, _) if name == "launch");
        let on_kernel = self
            .get_type(receiver.id)
            .is_some_and(|ty| matches!(&ty.kind, TypeKind::Custom(name, _) if name == "Kernel"));
        let [grid, block] = args else {
            return;
        };
        if !is_launch || !on_kernel {
            return;
        }
        if let ExpressionKind::Call(callee, kernel_args) = &receiver.node {
            self.refuse_host_buffers_for_gpu_fn(callee, kernel_args, context);
            self.refuse_unbindable_arguments(receiver, callee, kernel_args, context);
        }
        match launch_block_size(argument_value(block), &shown) {
            Ok(size) => self.record_gpu_fn_launch(
                receiver,
                (argument_value(grid), argument_value(block)),
                size,
                func.span,
            ),
            Err(refusal) => self.report_launch_refusal(refusal),
        }
    }

    /// Records the launch of the `gpu fn` `receiver` calls over `grid` blocks
    /// of `block_expr` threads, `block` along each axis, for its race proof.
    ///
    /// TODO: a launch through a stored kernel value (`let k = fill(out dst)`
    /// then `k.launch(...)`) names no `gpu fn` here and is not proven; it
    /// passes the type check and ends the build with an internal codegen
    /// error. It should be refused with the repair `fill(out dst).launch(...)`,
    /// or carry its kernel through the binding and be proven like this one.
    fn record_gpu_fn_launch(
        &mut self,
        receiver: &Expression,
        (grid, block_expr): (&Expression, &Expression),
        block: [u32; 3],
        span: Span,
    ) {
        let ExpressionKind::Call(callee, _) = &receiver.node else {
            return;
        };
        let ExpressionKind::Identifier(kernel, _) = &callee.node else {
            return;
        };
        let launch = crate::type_checker::statements::gpu_concurrent_write::KernelLaunch::new(
            kernel,
            (grid, block_expr),
            block,
            span,
        );
        self.record_kernel_launch(launch);
    }

    /// Refuses each buffer handed to the `gpu fn` `func` names that is not
    /// declared on the device, for a call that is launched. A binding whose
    /// residency is not known here is left to lowering.
    fn refuse_host_buffers_for_gpu_fn(
        &mut self,
        func: &Expression,
        args: &[Expression],
        context: &crate::type_checker::context::Context,
    ) {
        if called_kernel(func, context).is_none() {
            return;
        }
        let refusals: Vec<LaunchRefusal> = args
            .iter()
            .map(argument_value)
            .filter(|value| {
                self.get_type(value.id)
                    .is_some_and(|ty| is_device_buffer_kind(&ty.kind))
            })
            .filter_map(|value| match &value.node {
                ExpressionKind::Identifier(name, None) => {
                    let residency = context.resolve_info(name)?.residency;
                    (residency == crate::ast::statement::BindingResidency::Host)
                        .then(|| host_buffer_refusal(Some(name), value.span))
                }
                _ => Some(host_buffer_refusal(None, value.span)),
            })
            .collect();
        for refusal in refusals {
            self.report_launch_refusal(refusal);
        }
    }

    /// Refuses what the launched `call` of `callee` binds by parameter and no
    /// launch can: a constant its parameter's lane does not hold, and the
    /// default of a buffer the call leaves out. An immutable `let` is left to
    /// the check at the launch, which may sit in a branch that tests it first.
    fn refuse_unbindable_arguments(
        &mut self,
        call: &Expression,
        callee: &Expression,
        args: &[Expression],
        context: &Context,
    ) {
        if called_kernel(callee, context).is_none() {
            return;
        }
        let Some(TypeKind::Function(signature)) = self.get_type(callee.id).map(|ty| &ty.kind)
        else {
            return;
        };
        let params = &signature.params;
        let names: Vec<&str> = params.iter().map(|param| param.name.as_str()).collect();
        let bound = bind_arguments_to_parameters(args, &names);
        let constants = (bound.iter()).filter_map(|&(position, value)| {
            let wire = scalar_capture_wire(&self.get_type(value.id)?.kind)?;
            let constant = Self::try_eval_declared_const_int(value, context)?;
            let subject = format!("argument '{}' of the launch", names.get(position)?);
            lane_refusal(subject, constant, wire, value.span)
        });
        let defaults = (params.iter().enumerate())
            .filter(|(position, _)| !bound.iter().any(|(taken, _)| taken == position))
            .filter(|(position, param)| {
                let earlier = params.get(..*position).unwrap_or_default();
                self.defaults_to_host_buffer(param, earlier)
            })
            .map(|(_, param)| default_buffer_refusal(&param.name, call.span));
        let refusals: Vec<LaunchRefusal> = constants.chain(defaults).collect();
        for refusal in refusals {
            self.report_launch_refusal(refusal);
        }
    }

    /// Whether the default of `param` is a buffer a launch cannot bind. Only
    /// the name of a parameter of `earlier` the call lends is one it can: that
    /// parameter's own buffer, bound a second time. Any other default is built
    /// on the host, and so is one naming an `out` parameter, which reads the
    /// value its place holds before the launch.
    fn defaults_to_host_buffer(&self, param: &Parameter, earlier: &[Parameter]) -> bool {
        let Some(default) = param.default_value.as_deref() else {
            return false;
        };
        let is_buffer =
            (self.get_type(default.id)).is_some_and(|ty| is_device_buffer_kind(&ty.kind));
        let is_lent_parameter = matches!(
            &default.node,
            ExpressionKind::Identifier(name, None)
                if earlier.iter().any(|lent| lent.name == *name && !lent.is_out)
        );
        is_buffer && !is_lent_parameter
    }

    /// Refuses the default of the `gpu fn` parameter `param`, of type
    /// `param_type`, when it is a constant the parameter's lane does not hold.
    /// A default is the value a launch leaving it out passes, and no launch
    /// could pass this one.
    pub(crate) fn refuse_kernel_default_outside_lane(
        &mut self,
        param: &Parameter,
        param_type: &Type,
        context: &Context,
    ) {
        let refusal = param.default_value.as_deref().and_then(|default| {
            let wire = scalar_capture_wire(&param_type.kind)?;
            let constant = Self::try_eval_declared_const_int(default, context)?;
            let subject = format!("the default of parameter '{}'", param.name);
            lane_refusal(subject, constant, wire, default.span)
        });
        if let Some(refusal) = refusal {
            self.report_launch_refusal(refusal);
        }
    }

    /// Notes the call a launch is made on, `fill(out dst)` in
    /// `fill(out dst).launch(grid, block)`, before `func`, the launch's callee,
    /// is inferred: that call's kernel is launched where it is built.
    pub(crate) fn note_launched_kernel_call(&mut self, func: &Expression, context: &Context) {
        let ExpressionKind::Member(receiver, property) = &func.node else {
            return;
        };
        if matches!(&property.node, ExpressionKind::Identifier(name, _) if name == "launch") {
            self.note_held_kernel_call(receiver, context);
        }
    }

    /// Notes `init`, a binding's initializer, before it is inferred: a
    /// kernel stored in a binding is launched through it.
    ///
    /// TODO: a launch through the binding is not compiled yet (see
    /// `record_gpu_fn_launch`); once it is refused or carried through the
    /// binding, this note goes with it.
    pub(crate) fn note_stored_kernel_call(&mut self, init: &Expression, context: &Context) {
        self.note_held_kernel_call(init, context);
    }

    /// Notes `expr` as a call whose kernel the expression around it takes,
    /// when it calls a `gpu fn`.
    fn note_held_kernel_call(&mut self, expr: &Expression, context: &Context) {
        if let ExpressionKind::Call(callee, _) = &expr.node {
            if called_kernel(callee, context).is_some() {
                self.held_kernel_calls.insert(expr.id);
            }
        }
    }

    /// Refuses the call `call_id` at `span` of the `gpu fn` `func` names,
    /// made by host code, when nothing launches or stores its kernel: the
    /// host has no body of a `gpu fn` to call.
    pub(crate) fn refuse_unlaunched_kernel_call(
        &mut self,
        func: &Expression,
        args: &CallArguments,
        (call_id, span): (usize, Span),
        context: &Context,
    ) {
        if context.is_device_code() || self.held_kernel_calls.contains(&call_id) {
            return;
        }
        let Some(kernel) = called_kernel(func, context) else {
            return;
        };
        let written: Vec<String> = (args.iter().enumerate())
            .map(|(position, arg)| args.spelled(position, expression_text(arg)))
            .collect();
        let call = format!("{kernel}({})", written.join(", "));
        self.report_launch_refusal(unlaunched_kernel_refusal(kernel, &call, span));
    }

    fn report_launch_refusal(&mut self, refusal: LaunchRefusal) {
        self.report_error_with_help(refusal.code, refusal.message, refusal.span, refusal.help);
    }
}

/// The name of the `gpu fn` the callee `func` names, if it names one.
pub(crate) fn called_kernel<'e>(func: &'e Expression, context: &Context) -> Option<&'e str> {
    let ExpressionKind::Identifier(name, _) = &func.node else {
        return None;
    };
    let info = context.resolve_info(name)?;
    info.is_gpu_fn.then_some(name.as_str())
}

/// The value an argument passes, named or not.
fn argument_value(argument: &Expression) -> &Expression {
    match &argument.node {
        ExpressionKind::NamedArgument(_, inner) => inner,
        _ => argument,
    }
}

/// `expr` as the type checker's messages quote it, rebuilt from the tree.
fn shown(expr: &Expression) -> String {
    rebuilt(expr)
        .map(|text| format!("`{text}`"))
        .unwrap_or_else(|| "this value".to_string())
}

/// Whether a value of `kind` is a buffer a `gpu fn` reads from device memory:
/// an array, a list or another built-in collection.
fn is_device_buffer_kind(kind: &TypeKind) -> bool {
    use crate::ast::types::BuiltinCollectionKind;
    match kind {
        TypeKind::Array(..) | TypeKind::List(..) => true,
        TypeKind::Custom(name, _) => BuiltinCollectionKind::from_name(name).is_some(),
        _ => false,
    }
}
