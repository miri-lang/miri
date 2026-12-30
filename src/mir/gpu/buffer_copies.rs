// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The copies of a device helper compiled for the buffers a call passes it.
//!
//! A kernel reads and writes its buffers in place, through the storage
//! bindings its launch binds, and WGSL passes no pointer to storage across a
//! call. So a call passing a helper one of the kernel's buffers whole calls a
//! copy of the helper compiled for that buffer: the copy is named by the
//! residency segment of its symbol ([`Symbol::with_residency`]), one entry
//! per argument position that passes a buffer, and the parameter at that
//! position is stamped as the kernel binding it reads, as a residency
//! specialization's parameter borrows its caller's buffer. A backend reads
//! that binding by name and passes nothing for the parameter.
//!
//! A buffer is named by the position of the kernel parameter binding it,
//! which the copy's parameter carries as its device handle. A copy that hands
//! its buffer parameter on to another helper reaches that helper's copy for
//! the same binding, so the walk runs over every copy it makes. A helper whose
//! every call now names one of its copies is left out of the program: no
//! kernel calls it.

use std::collections::{HashMap, HashSet, VecDeque};

use crate::ast::gpu_wire::collection_element_kind;
use crate::error::lowering::LoweringError;
use crate::mir::body::{BindingResidency, DeviceHandleId};
use crate::mir::call_graph::CalleeWalk;
use crate::mir::gpu::group_arguments::{
    drop_unread_groups, split_copy, split_group_arguments, GroupSplit,
};
use crate::mir::gpu_names::GpuNames;
use crate::mir::symbol::Symbol;
use crate::mir::{Body, ExecutionModel, Local, Operand, StorageClass, TerminatorKind};

/// The argument positions of a call that pass a buffer whole, each with the
/// kernel binding it reads.
type Buffers = Vec<(usize, DeviceHandleId)>;

/// Retargets every call of a device body among `bodies` that passes one of
/// the kernel's buffers whole to the copy of its helper compiled for that
/// buffer, adding each copy the first time a call names it and claiming its
/// WGSL name in `gpu_names`. Runs after the device helpers are cloned.
pub fn copy_helpers_for_buffers(
    bodies: &mut Vec<(Symbol, Body)>,
    gpu_names: &mut GpuNames,
) -> Result<(), LoweringError> {
    let mut helpers: HashMap<Symbol, usize> = (bodies.iter().enumerate())
        .filter(|(_, (_, body))| body.execution_model == ExecutionModel::GpuDevice)
        .map(|(index, (symbol, _))| (symbol.clone(), index))
        .collect();
    let mut pending: VecDeque<usize> = (bodies.iter().enumerate())
        .filter(|(_, (_, body))| body.execution_model == ExecutionModel::GpuKernel)
        .map(|(index, _)| index)
        .collect();
    let mut copied_from = HashSet::new();
    while let Some(caller) = pending.pop_front() {
        let retargeted = retarget_buffer_calls(&mut bodies[caller].1, &helpers);
        let (symbol, body) = &mut bodies[caller];
        drop_unread_groups(symbol, body)?;
        for (callee, copy, (buffers, splits)) in retargeted {
            copied_from.insert(callee.clone());
            if helpers.contains_key(&copy) {
                continue;
            }
            let Some(&original) = helpers.get(&callee) else {
                continue;
            };
            let body = buffer_copy(&split_copy(&bodies[original].1, &splits), &buffers);
            gpu_names.claim_helper(&copy, body.span)?;
            helpers.insert(copy.clone(), bodies.len());
            pending.push_back(bodies.len());
            bodies.push((copy, body));
        }
    }
    drop_uncalled_helpers(bodies, &copied_from);
    Ok(())
}

/// Points each call of `body` passing a buffer whole to a helper among
/// `helpers` at the copy compiled for the buffers it passes, a struct of
/// buffers handed as its fields first ([`split_group_arguments`]); answers
/// the helper, the copy, and the buffers and the split arguments of each
/// call retargeted.
fn retarget_buffer_calls(
    body: &mut Body,
    helpers: &HashMap<Symbol, usize>,
) -> Vec<(Symbol, Symbol, (Buffers, Vec<GroupSplit>))> {
    let mut retargeted = Vec::new();
    for block in 0..body.basic_blocks.len() {
        let splits = if calls_helper(body, block, helpers) {
            split_group_arguments(body, block)
        } else {
            Vec::new()
        };
        let Some((callee, buffers)) = buffer_call(body, block, helpers) else {
            continue;
        };
        let copy = callee.clone().with_residency(&buffers);
        let terminator = body.basic_blocks[block].terminator.as_mut();
        if let Some(TerminatorKind::Call {
            func: Operand::Function(function),
            ..
        }) = terminator.map(|t| &mut t.kind)
        {
            function.symbol = copy.clone();
        }
        retargeted.push((callee, copy, (buffers, splits)));
    }
    retargeted
}

/// Whether the block `block` of `body` ends in a call of a helper among
/// `helpers`.
fn calls_helper(body: &Body, block: usize, helpers: &HashMap<Symbol, usize>) -> bool {
    let terminator = body
        .basic_blocks
        .get(block)
        .and_then(|b| b.terminator.as_ref());
    let Some(TerminatorKind::Call { func, .. }) = terminator.map(|t| &t.kind) else {
        return false;
    };
    func.called_symbol()
        .is_some_and(|s| helpers.contains_key(s))
}

/// The helper the call ending `block` names, with each argument position
/// passing a buffer of `body` whole and the binding it reads; `None` for a
/// block ending otherwise, a call of no helper among `helpers`, and a call
/// passing no buffer.
fn buffer_call(
    body: &Body,
    block: usize,
    helpers: &HashMap<Symbol, usize>,
) -> Option<(Symbol, Buffers)> {
    let terminator = body.basic_blocks.get(block)?.terminator.as_ref()?;
    let TerminatorKind::Call { func, args, .. } = &terminator.kind else {
        return None;
    };
    let callee = func.called_symbol().filter(|s| helpers.contains_key(*s))?;
    let buffers: Buffers = (args.iter().enumerate())
        .filter_map(|(position, arg)| Some((position, buffer_binding(body, arg.bare_local()?)?)))
        .collect();
    (!buffers.is_empty()).then(|| (callee.clone(), buffers))
}

/// The kernel binding the parameter `local` of the device body `body` reads,
/// named by the kernel parameter's position: a buffer parameter of a kernel,
/// or a parameter of a copy stamped with the binding it reads. `None` for any
/// other local.
pub fn buffer_binding(body: &Body, local: Local) -> Option<DeviceHandleId> {
    let is_parameter = (1..=body.arg_count).contains(&local.0);
    let decl = body.local_decls.get(local.0)?;
    if !is_parameter || collection_element_kind(&decl.ty.kind).is_none() {
        return None;
    }
    let class = decl.storage_class;
    match body.execution_model {
        ExecutionModel::GpuKernel => {
            let is_binding = matches!(class, StorageClass::GpuGlobal | StorageClass::StorageBuffer);
            let position = u64::try_from(local.0).ok()?;
            is_binding.then_some(DeviceHandleId(position))
        }
        ExecutionModel::GpuDevice => decl
            .device_handle
            .filter(|_| class == StorageClass::StorageBuffer),
        ExecutionModel::Cpu | ExecutionModel::Async => None,
    }
}

/// The copy of the device helper `helper` compiled for `buffers`: the
/// parameter at each position listed is stamped as the storage binding it
/// reads, borrowed from the kernel and never released.
fn buffer_copy(helper: &Body, buffers: &Buffers) -> Body {
    let mut body = helper.clone();
    for &(position, binding) in buffers {
        let Some(decl) = body.local_decls.get_mut(position + 1) else {
            continue;
        };
        decl.storage_class = StorageClass::StorageBuffer;
        decl.residency = BindingResidency::Gpu;
        decl.device_handle = Some(binding);
        decl.device_handle_borrowed = true;
    }
    body
}

/// Leaves out of `bodies` each device helper among `copied_from` that no
/// kernel reaches any longer: every call of it names one of its copies, or
/// is made by a helper left out itself.
fn drop_uncalled_helpers(bodies: &mut Vec<(Symbol, Body)>, copied_from: &HashSet<Symbol>) {
    let device_bodies: HashMap<&Symbol, &Body> = (bodies.iter())
        .filter(|(_, body)| body.is_gpu())
        .map(|(symbol, body)| (symbol, body))
        .collect();
    let kernels = (bodies.iter())
        .filter(|(_, body)| body.execution_model == ExecutionModel::GpuKernel)
        .map(|(symbol, _)| symbol);
    let reached: HashSet<Symbol> = CalleeWalk::from(&device_bodies, kernels)
        .filter(|symbol| copied_from.contains(*symbol))
        .cloned()
        .collect();
    bodies.retain(|(symbol, body)| {
        body.execution_model != ExecutionModel::GpuDevice
            || !copied_from.contains(symbol)
            || reached.contains(symbol)
    });
}
