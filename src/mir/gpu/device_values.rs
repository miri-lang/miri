// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The values device code holds, checked against what the device can hold.
//!
//! Device code holds numbers, bools, vectors and fixed-size arrays of those
//! ([`is_device_value`]), a vector only of a device lane type
//! ([`is_device_lane_vector`]), and a call passes numbers, bools and such
//! vectors. The type checker holds a kernel's own body to that; a function is
//! known to run on the device only once the kernels calling it are found, so
//! a tuple, a string or a `Vec2<f64>` in one is refused here. Every device
//! body is checked, a kernel's too, so no value the WGSL backend has no type
//! for reaches it.

use std::collections::{HashMap, HashSet};

use crate::ast::formatter::types::type_text;
use crate::ast::gpu_wire::{
    device_component, is_device_lane_vector, is_device_value, is_fixed_array,
};
use crate::ast::literal::Literal;
use crate::ast::types::{is_gpu_context_type, vec_dim, Type, TypeKind};
use crate::diagnostics::DiagnosticCode;
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::error::SourceId;
use crate::mir::call_graph::{direct_callees, CalleeWalk};
use crate::mir::symbol::Symbol;
use crate::mir::visitor::Visitor;
use crate::mir::{BasicBlock, Body, Constant, ExecutionModel, Local, Terminator, TerminatorKind};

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
/// hold: a variable or an unnamed value, then a constant or a value crossing a
/// call to one of `device_bodies`.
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
        .find(|decl| !is_held(&decl.ty.kind));
    if let Some(decl) = unheld {
        return Some(value_refusal(symbol, &decl.ty, decl.span));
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

/// Whether a device variable can be of type `kind`. A `void` one is the
/// result of a call returning nothing, which device code drops.
fn is_held(kind: &TypeKind) -> bool {
    matches!(kind, TypeKind::Void) || is_device_value(kind)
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
/// `callee`, which takes or returns a value that is no number, `bool` or
/// vector of a device lane type. The allocator the host's calling convention
/// passes is not passed on the device.
fn call_refusal(symbol: &Symbol, callee: &Body, span: Span) -> Option<LoweringError> {
    let taken = (callee.local_decls.iter().enumerate())
        .take(callee.arg_count + 1)
        .skip(1)
        .filter(|(index, _)| callee.signature.allocator != Some(Local(*index)))
        .map(|(_, decl)| &decl.ty);
    let returned = (callee.local_decls.first())
        .map(|decl| &decl.ty)
        .filter(|ty| !matches!(ty.kind, TypeKind::Void));
    let ty = (taken.chain(returned)).find(|ty| !crosses_a_device_call(&ty.kind))?;
    Some(LoweringError::coded(
        DiagnosticCode::TarGpuIncompatibleSignature,
        format!(
            "{} runs on the device, where a function takes and returns numbers, bools and \
             vectors, not a value of type '{}'",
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

/// Whether a device call passes or returns a value of type `kind`: a number,
/// a `bool` or a vector of a device lane type.
fn crosses_a_device_call(kind: &TypeKind) -> bool {
    device_component(kind).is_some() || is_device_lane_vector(kind)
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
    "Device code holds numbers, bools, vectors and fixed-size arrays of those: compute with this \
     value on the host and pass the kernel the numbers it needs."
}

/// Whether `kind` is a `Vec2`, `Vec3` or `Vec4`, of any component.
fn is_vector(kind: &TypeKind) -> bool {
    matches!(kind, TypeKind::Custom(name, Some(_)) if vec_dim(name).is_some())
}
