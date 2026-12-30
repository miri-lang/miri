// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Functions that have no host copy.
//!
//! A function that runs an atomic on one of its parameters runs on the
//! buffer its caller passes. When its `forall` runs the atomic, a call
//! handing it a gpu-resident buffer runs a copy of it specialized to that
//! residency, whose loop launches on the device; when a kernel calls it, it
//! runs on the kernel's buffer as device code, lowered as device code since
//! there is no host copy to clone. Its plain copy would run the atomic on the
//! host, where an atomic cannot run, so that copy is not compiled. What host
//! code would call it is refused instead, where the program writes the call;
//! a program that never calls it from the host compiles without it.
//!
//! A function whose host copy hands one of its own parameters, or a field of
//! one, on to such a function, at the parameter that function runs its
//! atomic on, runs the atomic on its own parameter too, so it has no host
//! copy either. That holds through a chain of such functions of any length.

use super::*;
use crate::ast::expression::{bind_arguments_to_parameters, Expression, ExpressionKind};
use crate::ast::gpu_writes::visit_statement_expressions;
use crate::ast::place_path::path_root_name;
use crate::error::lowering::AtomicOnHost;
use crate::mir::visitor::Visitor;
use crate::mir::BasicBlock;
use crate::mir::FunctionConstant;
use crate::type_checker::out_positions::SpelledWritesOnly;

/// A function whose host copy was not compiled, and the atomic that keeps it
/// from running on the host.
pub(super) struct DeviceOnlyFunction {
    symbol: Symbol,
    name: String,
    atomic: AtomicOnHost,
    /// The function whose own body runs the atomic, when it is not this one:
    /// this one hands its parameter on to it, directly or through others.
    owner: Option<String>,
    /// The names of the function's parameters, in declaration order.
    parameters: Vec<String>,
    /// The id of the statement declaring the function, which its device
    /// copy is lowered from.
    declaration: usize,
}

impl DeviceOnlyFunction {
    /// The function `name`, declared by `stmt`, as a host copy refused for
    /// `error` would leave it: device-only when `error` refuses an atomic on
    /// one of the parameters `stmt` declares, and `None` for any other
    /// refusal.
    pub(super) fn refused_for(
        result: &PipelineResult,
        stmt: &Statement,
        name: &str,
        error: &CompilerError,
    ) -> Result<Option<Self>, CompilerError> {
        let CompilerError::Lowering(error) = error else {
            return Ok(None);
        };
        let Some(atomic) = error.host_atomic_on_parameter() else {
            return Ok(None);
        };
        // A function or closure declared inside this one lowers with it, and
        // its parameters are not this function's.
        let StatementKind::FunctionDeclaration(decl) = &stmt.node else {
            return Ok(None);
        };
        let buffer = atomic.buffer.as_deref();
        if !decl
            .params
            .iter()
            .any(|param| Some(param.name.as_str()) == buffer)
        {
            return Ok(None);
        }
        let module = lowering::declaring_module(result, stmt, name)?;
        Ok(Some(Self {
            symbol: Symbol::declared_function(module, name),
            name: name.to_string(),
            atomic: atomic.clone(),
            owner: None,
            parameters: parameter_names(decl),
            declaration: stmt.id,
        }))
    }

    /// The function `host` declares, device-only because it hands its own
    /// parameter `parameter` on to this function's atomic.
    fn handed_on_by(&self, host: &HostCopy, parameter: &str) -> Self {
        Self {
            symbol: host.symbol.clone(),
            name: host.decl.name.clone(),
            atomic: AtomicOnHost {
                builtin: self.atomic.builtin.clone(),
                buffer: Some(parameter.to_string()),
                is_parameter: true,
            },
            owner: Some(self.owner.clone().unwrap_or_else(|| self.name.clone())),
            parameters: parameter_names(host.decl),
            declaration: host.stmt.id,
        }
    }

    /// The parameter of `host` a call of this function with `args` hands on
    /// at the parameter this function runs its atomic on, whole or as the
    /// root of a field path (`t.hits` of the parameter `t`).
    fn parameter_handed_by<'h>(&self, host: &HostCopy<'h>, args: &[Expression]) -> Option<&'h str> {
        let buffer = self.atomic.buffer.as_deref()?;
        let names: Vec<&str> = self.parameters.iter().map(String::as_str).collect();
        let position = names.iter().position(|name| *name == buffer)?;
        let (_, value) = (bind_arguments_to_parameters(args, &names).into_iter())
            .find(|(bound, _)| *bound == position)?;
        let root = path_root_name(value)?;
        (host.decl.params.iter())
            .map(|param| param.name.as_str())
            .find(|name| *name == root)
    }

    /// The statement declaring this function.
    fn declaring_statement<'r>(
        &self,
        result: &'r PipelineResult,
    ) -> Result<&'r Statement, CompilerError> {
        (lowering::statements_with_sites(result).map(|(_, stmt)| stmt))
            .find(|stmt| stmt.id == self.declaration)
            .ok_or_else(|| {
                CompilerError::Internal(format!(
                    "the declaration of the device-only function `{}` is not among the \
                     program's statements",
                    self.name
                ))
            })
    }

    /// The refusal of a host reference to this function at `span`.
    fn host_reference_refusal(&self, span: Span) -> LoweringError {
        let Self {
            name,
            atomic,
            owner,
            ..
        } = self;
        let builtin = &atomic.builtin;
        let buffer = atomic.buffer.as_deref().unwrap_or_default();
        let runs = match owner {
            None => format!("runs `{builtin}` on its parameter `{buffer}`"),
            Some(owner) => format!(
                "hands its parameter `{buffer}` on to `{owner}`, which runs `{builtin}` on it"
            ),
        };
        LoweringError::coded(
            DiagnosticCode::TarGpuResidencyViolation,
            format!(
                "`{name}` {runs}, and atomics run on the GPU only, so `{name}` cannot run on a \
                 host buffer"
            ),
            span,
            Some(format!(
                "declare the buffer passed as `{buffer}` with `gpu var`, so `{name}` runs on the GPU"
            )),
        )
    }
}

/// The names of the parameters `decl` declares, in declaration order.
fn parameter_names(decl: &FunctionDeclarationData) -> Vec<String> {
    decl.params.iter().map(|param| param.name.clone()).collect()
}

/// A top-level function whose host copy is compiled, which may hand a
/// parameter on to a device-only function.
struct HostCopy<'r> {
    stmt: &'r Statement,
    decl: &'r FunctionDeclarationData,
    symbol: Symbol,
}

impl HostCopy<'_> {
    /// The device-only function this host copy's body hands one of its
    /// parameters on to, at the parameter it runs its atomic on, and that
    /// parameter. A call in a `forall` counts: the host copy runs the loop
    /// on the host.
    fn hand_off<'d>(
        &self,
        result: &PipelineResult,
        device_only: &HashMap<&Symbol, &'d DeviceOnlyFunction>,
    ) -> Option<(&'d DeviceOnlyFunction, &str)> {
        let body = self.decl.body.as_deref()?;
        let mut found = None;
        visit_statement_expressions(body, &SpelledWritesOnly, &mut |expr| {
            let ExpressionKind::Call(callee, args) = &expr.node else {
                return;
            };
            if found.is_some() {
                return;
            }
            let declared = result.type_checker.declaration_called_by(callee);
            let Some(function) = declared.and_then(|d| device_only.get(&Symbol::declared(d)))
            else {
                return;
            };
            found = (function.parameter_handed_by(self, args)).map(|param| (*function, param));
        });
        found
    }
}

/// Every top-level function of the program and its imports whose host copy
/// is among `bodies`.
fn host_copies<'r>(
    result: &'r PipelineResult,
    bodies: &[LoweredBody],
) -> Result<Vec<HostCopy<'r>>, CompilerError> {
    let lowered: HashSet<&Symbol> = (bodies.iter())
        .filter(|lowered| !lowered.body.is_gpu())
        .map(|lowered| &lowered.symbol)
        .collect();
    let mut copies = Vec::new();
    for (_, stmt) in lowering::statements_with_sites(result) {
        let StatementKind::FunctionDeclaration(decl) = &stmt.node else {
            continue;
        };
        if decl.generics.is_some() || decl.params.is_empty() {
            continue;
        }
        let module = lowering::declaring_module(result, stmt, &decl.name)?;
        let symbol = Symbol::declared_function(module, &decl.name);
        if lowered.contains(&symbol) {
            copies.push(HostCopy { stmt, decl, symbol });
        }
    }
    Ok(copies)
}

/// Adds to `device_only` each function whose host copy among `bodies` hands
/// one of its parameters on to a device-only function's atomic, until no
/// further host copy does, and drops those copies from `bodies`: a chain of
/// such functions is device-only to its first link, however long.
pub(super) fn spread_device_only(
    result: &PipelineResult,
    bodies: &mut Vec<LoweredBody>,
    device_only: &mut Vec<DeviceOnlyFunction>,
) -> Result<(), CompilerError> {
    if device_only.is_empty() {
        return Ok(());
    }
    let mut hosts = host_copies(result, bodies)?;
    let mut dropped = HashSet::new();
    loop {
        let spread: Vec<DeviceOnlyFunction> = {
            let by_symbol = by_symbol(device_only);
            (hosts.iter())
                .filter_map(|host| {
                    let (function, parameter) = host.hand_off(result, &by_symbol)?;
                    Some(function.handed_on_by(host, parameter))
                })
                .collect()
        };
        if spread.is_empty() {
            break;
        }
        hosts.retain(|host| spread.iter().all(|function| function.symbol != host.symbol));
        dropped.extend(spread.iter().map(|function| function.symbol.clone()));
        device_only.extend(spread);
    }
    bodies.retain(|lowered| lowered.body.is_gpu() || !dropped.contains(&lowered.symbol));
    Ok(())
}

/// Lowers the device copy of each function of `device_only` that device code
/// among `bodies` calls, and of each one those copies call in turn, each
/// once, as the code a kernel calling it runs. A copy already among `bodies`
/// is not lowered again, so this runs again once later bodies, a residency
/// specialization's kernels among them, may call more.
pub(super) fn lower_device_copies(
    result: &PipelineResult,
    is_release: bool,
    (bodies, symbols): (&mut Vec<LoweredBody>, &mut SymbolTable),
    device_only: &[DeviceOnlyFunction],
    compilation_ids: &mir::lowering::SharedCompilationIds,
) -> Result<(), CompilerError> {
    if device_only.is_empty() {
        return Ok(());
    }
    let by_symbol = by_symbol(device_only);
    let mut lowered: HashSet<&Symbol> = (bodies.iter())
        .filter(|lowered| lowered.body.is_gpu())
        .filter_map(|lowered| Some(&by_symbol.get(&lowered.symbol)?.symbol))
        .collect();
    let mut scanned = 0;
    while scanned < bodies.len() {
        let called = called_from_device(&bodies[scanned..], &by_symbol);
        scanned = bodies.len();
        for function in called {
            if !lowered.insert(&function.symbol) {
                continue;
            }
            let body = mir::lowering::lower_device_function_with_compilation_ids(
                function.declaring_statement(result)?,
                &result.type_checker,
                is_release,
                compilation_ids.clone(),
            )
            .map_err(|e| lowering::monomorphized_lowering_failure(&function.symbol, e))?;
            Pipeline::push_lowered_body(bodies, symbols, function.symbol.clone(), body)?;
        }
    }
    Ok(())
}

/// The functions of `device_only` that device code among `bodies` names, in
/// the order the bodies name them.
fn called_from_device<'f>(
    bodies: &[LoweredBody],
    device_only: &HashMap<&Symbol, &'f DeviceOnlyFunction>,
) -> Vec<&'f DeviceOnlyFunction> {
    let mut references = FunctionReferences::default();
    for lowered in bodies.iter().filter(|lowered| lowered.body.is_gpu()) {
        references.visit_body(&lowered.body);
    }
    (references.found.iter())
        .filter_map(|(symbol, _)| device_only.get(symbol).copied())
        .collect()
}

/// Each function of `device_only` by its symbol.
fn by_symbol(device_only: &[DeviceOnlyFunction]) -> HashMap<&Symbol, &DeviceOnlyFunction> {
    (device_only.iter())
        .map(|function| (&function.symbol, function))
        .collect()
}

/// Refuses the first reference a host body among `bodies` makes to a
/// function of `device_only`, whose host copy does not exist, rendered
/// against the file the body was read from. Device code naming one runs its
/// device copy, and is refused only where that copy was not lowered.
pub(super) fn refuse_host_references(
    result: &PipelineResult,
    bodies: &[LoweredBody],
    device_only: &[DeviceOnlyFunction],
) -> Result<(), CompilerError> {
    if device_only.is_empty() {
        return Ok(());
    }
    let by_symbol = by_symbol(device_only);
    let device_copies: HashSet<&Symbol> = (bodies.iter())
        .filter(|lowered| lowered.body.is_gpu())
        .map(|lowered| &lowered.symbol)
        .collect();
    for lowered in bodies {
        let mut references = FunctionReferences::default();
        references.visit_body(&lowered.body);
        let runs_device_copy =
            |symbol: &Symbol| lowered.body.is_gpu() && device_copies.contains(symbol);
        let refused = (references.found.into_iter())
            .filter(|(symbol, _)| !runs_device_copy(symbol))
            .find_map(|(symbol, span)| Some((*by_symbol.get(&symbol)?, span)));
        if let Some((function, span)) = refused {
            let source = lowered.body.source.and_then(|file| {
                (result.type_checker.imported_sources())
                    .find(|source| source.id == file)
                    .map(|source| (source.path.clone(), source.text.clone()))
            });
            let refusal = function.host_reference_refusal(span).in_source(source);
            return Err(CompilerError::Lowering(refusal));
        }
    }
    Ok(())
}

/// Every function a body names, called or taken as a value, in the order the
/// body names them, with the span of each mention.
#[derive(Default)]
struct FunctionReferences {
    found: Vec<(Symbol, Span)>,
}

impl Visitor for FunctionReferences {
    fn visit_function(&mut self, function: &FunctionConstant, _location: BasicBlock) {
        self.found.push((function.symbol.clone(), function.span));
    }
}
