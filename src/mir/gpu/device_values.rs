// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The values device code holds, checked against what the device can hold.
//!
//! Device code holds numbers, bools, vectors of a device lane type, fixed-size
//! arrays of those, and the structs, tuples and payload-free enums made of
//! such values ([`is_device_value_in`]); a call passes all of these but the
//! arrays ([`crosses_device_call`]), and a buffer the kernel binds to the copy
//! of the callee compiled for it ([`buffer_binding`]). The type checker holds a kernel's own body
//! to that; a function is known to run on the device only once the kernels
//! calling it are found, so a string, a struct holding one or a `Vec2<f64>`
//! in one is refused here. Every device
//! body is checked, a kernel's too, so no value the WGSL backend has no type
//! for reaches it.

use std::collections::{HashMap, HashSet};

use crate::ast::formatter::types::type_text;
use crate::ast::gpu_wire::{
    collection_element_kind, crosses_device_call, is_device_value_in, is_fixed_array,
};
use crate::ast::literal::Literal;
use crate::ast::types::{is_gpu_context_type, vec_dim, Type, TypeKind};
use crate::diagnostics::DiagnosticCode;
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::error::SourceId;
use crate::mir::call_graph::{direct_callees, CalleeWalk};
use crate::mir::gpu::buffer_copies::buffer_binding;
use crate::mir::symbol::Symbol;
use crate::mir::visitor::Visitor;
use crate::mir::{
    AggregateKind, BasicBlock, Body, Constant, ExecutionModel, Local, Operand, Place, Rvalue,
    StatementKind, Terminator, TerminatorKind,
};
use crate::type_checker::statements::variables::{buffer_copy_refusal, BufferCopyForm};

/// Refuses the program when a device body among `bodies` holds a value the
/// device cannot, or hands one to a call. Bodies are read from the kernels
/// outwards, so a value is refused where the program writes it rather than in
/// a library function it is handed to. The refusal is rendered against the
/// file its body was read from: `module_file` gives the path and text of an
/// imported one, and `None` for the program's own.
pub fn refuse_values_outside_device(
    bodies: &[(Symbol, Body)],
    module_file: impl Fn(SourceId) -> Option<(String, String)>,
) -> Result<(), LoweringError> {
    let device_bodies: HashMap<&Symbol, &Body> = (bodies.iter())
        .filter(|(_, body)| body.is_gpu())
        .map(|(symbol, body)| (symbol, body))
        .collect();
    let kernels: Vec<&Symbol> = (bodies.iter())
        .filter(|(_, body)| body.execution_model == ExecutionModel::GpuKernel)
        .map(|(symbol, _)| symbol)
        .collect();
    let mut calls = CallChains::from(&kernels);
    for symbol in CalleeWalk::from(&device_bodies, kernels.iter().copied()) {
        let Some(body) = device_bodies.get(symbol) else {
            continue;
        };
        if let Some(refusal) = first_refusal(symbol, body, &device_bodies) {
            let refusal = match calls.chain_to(symbol) {
                Some(chain) => refusal.with_note(chain),
                None => refusal,
            };
            return Err(refusal.in_source(body.source.and_then(&module_file)));
        }
        calls.record(symbol, body);
    }
    Ok(())
}

/// How the kernels reach each function read so far: the first body found
/// calling it.
struct CallChains<'b> {
    kernels: HashSet<&'b Symbol>,
    caller_of: HashMap<&'b Symbol, &'b Symbol>,
}

impl<'b> CallChains<'b> {
    fn from(kernels: &[&'b Symbol]) -> Self {
        Self {
            kernels: kernels.iter().copied().collect(),
            caller_of: HashMap::new(),
        }
    }

    /// Records `caller` as the caller of each function `body` calls that no
    /// body read earlier calls. A kernel is where a chain starts, whatever
    /// calls it.
    fn record(&mut self, caller: &'b Symbol, body: &'b Body) {
        for callee in direct_callees(body) {
            if !self.kernels.contains(callee) {
                self.caller_of.entry(callee).or_insert(caller);
            }
        }
    }

    /// The calls leading from a kernel to `symbol`, in order: "a `forall`
    /// kernel calls `outer`, which calls `inner`". `None` for a kernel.
    fn chain_to(&self, symbol: &'b Symbol) -> Option<String> {
        let mut called = Vec::new();
        let mut current = symbol;
        while let Some(caller) = self.caller_of.get(current) {
            called.push(format!("calls {}", current.written()));
            current = caller;
        }
        called.reverse();
        (!called.is_empty()).then(|| format!("{} {}", current.written(), called.join(", which ")))
    }
}

/// The refusal of the first value `body`, the device body of `symbol`, cannot
/// hold: a variable or an unnamed value, a struct or tuple holding a buffer,
/// then a constant or a value crossing a call to one of `device_bodies`.
///
/// A kernel's parameters are the buffers and values its launch binds, and a
/// function's are judged at the calls passing them.
fn first_refusal(
    symbol: &Symbol,
    body: &Body,
    device_bodies: &HashMap<&Symbol, &Body>,
) -> Option<LoweringError> {
    let unheld = (body.local_decls.iter())
        .skip(body.arg_count + 1)
        .find(|decl| !is_held(&decl.ty.kind, body));
    if let Some(decl) = unheld {
        return Some(value_refusal(symbol, &decl.ty, decl.span));
    }
    if let Some(refusal) = buffer_member_refusal(body) {
        return Some(refusal);
    }
    (body.basic_blocks.iter().enumerate()).find_map(|(index, data)| {
        let mut constants = ConstantCheck {
            symbol,
            refusal: None,
        };
        constants.visit_basic_block(BasicBlock(index), data);
        constants.refusal.or_else(|| {
            let terminator = data.terminator.as_ref()?;
            let callee = device_bodies.get(called_symbol(terminator)?)?;
            call_refusal(symbol, callee, terminator.span)
        })
    })
}

/// The refusal of the first struct or tuple the kernel `body` builds with one
/// of its buffers as a member: a buffer lives in device storage, and a kernel
/// reads and writes it in place, so no value of the kernel's own holds a copy
/// of it. `None` for a body that builds none, and for a function a kernel
/// calls, which no buffer is passed to.
fn buffer_member_refusal(body: &Body) -> Option<LoweringError> {
    if body.execution_model != ExecutionModel::GpuKernel {
        return None;
    }
    let statements = body.basic_blocks.iter().flat_map(|data| &data.statements);
    statements.into_iter().find_map(|statement| {
        let (into, members) = aggregate_store(&statement.kind)?;
        let buffer = members
            .iter()
            .find_map(|member| bound_buffer(body, member))?;
        let name = |local: Local| body.local_decls.get(local.0)?.name.clone();
        let (message, help) = match name(buffer) {
            Some(buffer) => buffer_copy_refusal(
                &buffer,
                name(into.local).as_deref(),
                BufferCopyForm::Binding,
            ),
            None => unnamed_buffer_member_refusal(),
        };
        Some(LoweringError::coded(
            DiagnosticCode::TarGpuResidencyViolation,
            message,
            statement.span,
            Some(help),
        ))
    })
}

/// The message and the repair refusing a struct or tuple that holds a buffer
/// the source gives no name of its own, such as an array a kernel binds out
/// of a tuple it is handed.
fn unnamed_buffer_member_refusal() -> (String, String) {
    (
        "a kernel cannot copy a buffer it binds into a value of its own: a buffer lives in \
         device storage, and a kernel reads and writes it in place"
            .to_string(),
        "read the elements you need from the buffer, e.g. `t.0[i]`, and pass or store those \
         instead of the value holding it"
            .to_string(),
    )
}

/// The place a statement builds a struct or tuple into, and its members;
/// `None` for any other statement.
fn aggregate_store(kind: &StatementKind) -> Option<(&Place, &[Operand])> {
    let (StatementKind::Assign(into, value) | StatementKind::Reassign(into, value)) = kind else {
        return None;
    };
    match value {
        Rvalue::Aggregate(AggregateKind::Struct(_) | AggregateKind::Tuple(_), members) => {
            Some((into, members))
        }
        Rvalue::Aggregate(..)
        | Rvalue::Use(_)
        | Rvalue::BinaryOp(..)
        | Rvalue::UnaryOp(..)
        | Rvalue::Cast(..)
        | Rvalue::Ref(_)
        | Rvalue::Len(_)
        | Rvalue::GpuIntrinsic(_)
        | Rvalue::MathIntrinsic(..)
        | Rvalue::AtomicOp { .. }
        | Rvalue::ConstantTable(_)
        | Rvalue::SameClass(..) => None,
    }
}

/// The parameter of the kernel `body` that `member` reads whole when that
/// parameter binds a buffer: an array or list the launch binds.
fn bound_buffer(body: &Body, member: &Operand) -> Option<Local> {
    let place = match member {
        Operand::Copy(place) | Operand::Move(place) => place,
        Operand::Constant(_) | Operand::Function(_) => return None,
    };
    let is_parameter = (1..=body.arg_count).contains(&place.local.0);
    let decl = body.local_decls.get(place.local.0)?;
    let is_buffer = collection_element_kind(&decl.ty.kind).is_some();
    (place.projection.is_empty() && is_parameter && is_buffer).then_some(place.local)
}

/// Whether a device variable of `body` can be of type `kind`, the program's
/// own types read from the table the body carries. A `void` one is the result
/// of a call returning nothing, which device code drops.
fn is_held(kind: &TypeKind, body: &Body) -> bool {
    matches!(kind, TypeKind::Void) || is_device_value_in(kind, body.rc_classifier.definitions())
}

/// The walk over the constants of the device body `symbol` names, keeping the
/// refusal of the first that is no number or `bool`.
struct ConstantCheck<'a> {
    symbol: &'a Symbol,
    refusal: Option<LoweringError>,
}

impl Visitor for ConstantCheck<'_> {
    fn visit_constant(&mut self, constant: &Constant, _block: BasicBlock) {
        let is_held = match &constant.literal {
            Literal::Integer(_) | Literal::Float(_) | Literal::Boolean(_) => true,
            Literal::String(_) | Literal::Identifier(_) | Literal::Regex(_) | Literal::None => {
                false
            }
        };
        if !is_held && self.refusal.is_none() {
            self.refusal = Some(value_refusal(self.symbol, &constant.ty, constant.span));
        }
    }
}

/// The function `terminator` calls by name.
fn called_symbol(terminator: &Terminator) -> Option<&Symbol> {
    match &terminator.kind {
        TerminatorKind::Call { func, .. } => func.called_symbol(),
        TerminatorKind::VirtualCall { .. }
        | TerminatorKind::Goto { .. }
        | TerminatorKind::SwitchInt { .. }
        | TerminatorKind::Return
        | TerminatorKind::Unreachable
        | TerminatorKind::GpuLaunch { .. } => None,
    }
}

/// The refusal of a call at `span` in the body of `symbol` to the device body
/// `callee`, which takes or returns a value that is no number, `bool`, vector
/// of a device lane type, or struct, tuple or enum device code holds. The allocator the host's calling convention
/// passes is not passed on the device, and neither is a buffer the callee, a
/// copy compiled for it, reads by its binding.
fn call_refusal(symbol: &Symbol, callee: &Body, span: Span) -> Option<LoweringError> {
    let taken = (callee.local_decls.iter().enumerate())
        .take(callee.arg_count + 1)
        .skip(1)
        .filter(|(index, _)| callee.signature.allocator != Some(Local(*index)))
        .filter(|(index, _)| buffer_binding(callee, Local(*index)).is_none())
        .map(|(_, decl)| &decl.ty);
    let returned = (callee.local_decls.first())
        .map(|decl| &decl.ty)
        .filter(|ty| !matches!(ty.kind, TypeKind::Void));
    let definitions = callee.rc_classifier.definitions();
    let ty = (taken.chain(returned)).find(|ty| !crosses_device_call(&ty.kind, definitions))?;
    Some(LoweringError::coded(
        DiagnosticCode::TarGpuIncompatibleSignature,
        format!(
            "{} runs on the device, where a function takes and returns numbers, bools, \
             vectors and the structs, tuples and enums made of them, not a value of type '{}'",
            symbol.written(),
            type_text(&ty.kind)
        ),
        span,
        Some(
            "Pass or return each number on its own, or write what the function does where it is \
             called."
                .to_string(),
        ),
    ))
}

/// The refusal of a value of type `ty` the body of `symbol` holds at `span`.
fn value_refusal(symbol: &Symbol, ty: &Type, span: Span) -> LoweringError {
    LoweringError::coded(
        DiagnosticCode::TarGpuIncompatibleSignature,
        format!(
            "{} runs on the device, which cannot hold this value of type '{}'",
            symbol.written(),
            type_text(&ty.kind)
        ),
        span,
        Some(repair(&ty.kind).to_string()),
    )
}

/// What to write instead of a value of type `kind`.
fn repair(kind: &TypeKind) -> &'static str {
    if matches!(kind, TypeKind::Tuple(_)) {
        return "Bind each element to a variable of its own, or build the tuple on the host and \
                pass the kernel the numbers it needs.";
    }
    if kind.sequence_element_kind().is_some_and(is_fixed_array) {
        return "Device code holds an array of numbers, bools or vectors: write nested rows as \
                one array read at 'row * width + column', or read the value on the host and \
                pass the kernel the numbers it needs.";
    }
    if is_gpu_context_type(kind) {
        return "Read the field you need where you need it, such as 'kernel.thread_idx.x', and \
                bind that number instead.";
    }
    if is_vector(kind) || kind.sequence_element_kind().is_some_and(is_vector) {
        return "A device vector holds 'f32', 'i32' or 'u32' components, and the 'float' and \
                'int' the device holds in those: write it as such a vector, for instance \
                'Vec2<f32>', or compute with it on the host and pass the kernel the numbers it \
                needs.";
    }
    "Device code holds numbers, bools, vectors and fixed-size arrays of those, and structs, \
     tuples and payload-free enums made of 32-bit numbers, bools, such vectors and arrays: \
     compute with this value on the host and pass the kernel the numbers it needs."
}

/// Whether `kind` is a `Vec2`, `Vec3` or `Vec4`, of any component.
fn is_vector(kind: &TypeKind) -> bool {
    matches!(kind, TypeKind::Custom(name, Some(_)) if vec_dim(name).is_some())
}
