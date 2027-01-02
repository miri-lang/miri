// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Which device buffer each kernel binding is, and what it holds when a web
//! bundle starts.
//!
//! A web bundle runs the kernels and nothing else: no host statement executes
//! in the browser. Two rules follow.
//!
//! - A binding is identified by the persistent device buffer the host launch
//!   passes for it (its [`DeviceHandleId`]), exactly as the native runtime
//!   binds it — never by a name. Two functions may each declare `gpu var buf`,
//!   and those are two buffers; a release build keeps no local names at all.
//! - A buffer's contents must be known when the bundle is built. A declaration
//!   whose initializer needs host code to run is refused, not bundled empty,
//!   and so is every host write into the buffer (an upload) other than the
//!   assignments of constants the type checker folded into its contents, and
//!   any write a kernel on the buffer may run before.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::ast::gpu_buffer_layout::{buffer_element_layout, BufferElementLayout};
use crate::ast::gpu_wire::{collection_element_kind, DeclaredTypes};
use crate::ast::types::vec_type_dim;
use crate::codegen::wgsl::types::{buffer_element, buffer_element_typename, WgslScalar};
use crate::diagnostics::DiagnosticCode;
use crate::error::compiler::CompilerError;
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::analysis::heap_effects::call_flags;
use crate::mir::analysis::traversal::{reverse_postorder, successors_of};
use crate::mir::backend::GpuBufferInit;
use crate::mir::body::DeviceHandleId;
use crate::mir::residency::{device_effect, DeviceEffect};
use crate::mir::symbol::Symbol;
use crate::mir::{Body, ExecutionModel, LocalDecl, StorageClass, TerminatorKind};

/// Where the host launches one kernel: the device buffer passed for each of
/// the kernel's storage bindings, in binding order.
#[derive(Debug, Clone, Copy)]
pub(super) struct LaunchSite<'a> {
    pub handles: &'a [Option<DeviceHandleId>],
    pub span: Span,
}

/// A host write into a device buffer: where it is written, and whether a
/// launch on the buffer may run before it.
#[derive(Debug, Clone, Copy)]
struct HostUpload {
    span: Span,
    follows_launch: bool,
}

/// One step the host runs, in the order it runs them.
#[derive(Debug, Clone)]
pub(super) enum HostStep {
    /// The launch of the kernel of this entry point.
    Launch(String),
    /// The exchange of two device buffers between two passes of a frame.
    Exchange(DeviceHandleId, DeviceHandleId),
}

/// What the host side of the program says about device buffers: every launch
/// site, the literal grids those launches were written with, the local
/// that declared each device buffer, every host write into one, and the
/// launches and exchanges each body makes, in order.
pub(super) struct HostProgram<'a> {
    launches: HashMap<String, Vec<LaunchSite<'a>>>,
    grids: HashMap<String, Vec<[u32; 3]>>,
    owners: HashMap<u64, Vec<&'a LocalDecl>>,
    uploads: HashMap<u64, Vec<HostUpload>>,
    steps: Vec<Vec<HostStep>>,
}

impl<'a> HostProgram<'a> {
    pub(super) fn scan(mir_bodies: &'a [(String, Body)]) -> Result<Self, CompilerError> {
        let mut program = Self {
            launches: HashMap::new(),
            grids: HashMap::new(),
            owners: HashMap::new(),
            uploads: HashMap::new(),
            steps: Vec::new(),
        };
        for (_, body) in mir_bodies {
            if runs_on_host(body) {
                program.record_owners(body);
                program.record_launches(body)?;
                program.record_uploads(body);
                program.record_steps(body)?;
            }
        }
        Ok(program)
    }

    /// A local that owns a device buffer declared it; a residency-specialized
    /// parameter only borrows its caller's.
    fn record_owners(&mut self, body: &'a Body) {
        for decl in &body.local_decls {
            if let (Some(handle), false) = (decl.device_handle, decl.device_handle_borrowed) {
                self.owners.entry(handle.0).or_default().push(decl);
            }
        }
    }

    /// Record every upload `body` makes into a device buffer, and whether a
    /// launch on that buffer may run before it.
    fn record_uploads(&mut self, body: &Body) {
        let mut after_launches: HashMap<u64, Vec<bool>> = HashMap::new();
        for (block, data) in body.basic_blocks.iter().enumerate() {
            let Some(terminator) = &data.terminator else {
                continue;
            };
            let DeviceEffect::Uploads(handle) = device_effect(&terminator.kind) else {
                continue;
            };
            let reached = (after_launches.entry(handle))
                .or_insert_with(|| blocks_after_launches_on(body, handle));
            self.uploads.entry(handle).or_default().push(HostUpload {
                span: terminator.span,
                follows_launch: reached.get(block).copied().unwrap_or(false),
            });
        }
    }

    /// Record every launch `body` makes. A launch whose kernel is not named
    /// by the kernel's symbol names nothing a bundle can bind, and is an
    /// internal error rather than a launch left out of the bundle.
    fn record_launches(&mut self, body: &'a Body) -> Result<(), CompilerError> {
        let terminators = body
            .basic_blocks
            .iter()
            .filter_map(|block| block.terminator.as_ref());
        for terminator in terminators {
            let TerminatorKind::GpuLaunch {
                kernel,
                launch_args,
                literal_grid,
                ..
            } = &terminator.kind
            else {
                continue;
            };
            let Some(name) = kernel.called_symbol().map(Symbol::wgsl_name) else {
                return Err(CompilerError::Codegen(format!(
                    "a launch names its kernel by {kernel}, not by the kernel's symbol"
                )));
            };
            if let Some(grid) = literal_grid {
                self.grids.entry(name.clone()).or_default().push(*grid);
            }
            self.launches.entry(name).or_default().push(LaunchSite {
                handles: launch_args.arg_handles(),
                span: terminator.span,
            });
        }
        Ok(())
    }

    /// Record the launches and exchanges `body` makes, in the order it makes
    /// them. Only the exchanges of a `gpu frame` are steps of a bundle; one
    /// written outside a frame is host code no browser runs, and is refused:
    /// every kernel after it would bind the buffers the other way round.
    fn record_steps(&mut self, body: &Body) -> Result<(), CompilerError> {
        let mut order = reverse_postorder(body);
        let reached: HashSet<usize> = order.iter().copied().collect();
        order.extend((0..body.basic_blocks.len()).filter(|block| !reached.contains(block)));
        let mut steps = Vec::new();
        let terminators = (order.into_iter())
            .filter_map(|block| body.basic_blocks.get(block)?.terminator.as_ref());
        for terminator in terminators {
            if let TerminatorKind::GpuLaunch { kernel, .. } = &terminator.kind {
                steps.extend((kernel.called_symbol()).map(|k| HostStep::Launch(k.wgsl_name())));
                continue;
            }
            let DeviceEffect::Exchanges(first, second) = device_effect(&terminator.kind) else {
                continue;
            };
            if !call_flags(terminator).frame_step {
                return Err(refusal(
                    "this exchange of two gpu buffers is host code, which a web bundle does not \
                     run: a bundle exchanges buffers only between the passes of a `gpu frame`"
                        .to_string(),
                    terminator.span,
                    "move the `swap` into the `gpu frame`, after the pass that writes the new \
                     values",
                ));
            }
            steps.push(HostStep::Exchange(
                DeviceHandleId(first),
                DeviceHandleId(second),
            ));
        }
        if !steps.is_empty() {
            self.steps.push(steps);
        }
        Ok(())
    }

    /// The steps each host body makes, one list per body that makes any.
    pub(super) fn steps(&self) -> &[Vec<HostStep>] {
        &self.steps
    }

    /// Each device buffer a frame exchanges and the local that declared it,
    /// so a buffer no kernel binds is carried by the bundle as well.
    pub(super) fn exchanged_buffers(
        &self,
    ) -> impl Iterator<Item = (DeviceHandleId, &'a LocalDecl)> + '_ {
        let handles = self.steps.iter().flatten().flat_map(|step| match step {
            HostStep::Launch(_) => Vec::new(),
            HostStep::Exchange(first, second) => vec![*first, *second],
        });
        handles.filter_map(|handle| Some((handle, *self.owners_of(handle).first()?)))
    }

    /// The one launch site of `kernel`. A bundle binds each kernel to a single
    /// set of buffers, so a kernel never launched, or launched with different
    /// buffers at two sites, cannot be bundled.
    pub(super) fn launch_of(
        &self,
        kernel: &str,
        body: &Body,
    ) -> Result<LaunchSite<'a>, CompilerError> {
        let sites = self.launches.get(kernel).map_or(&[][..], Vec::as_slice);
        let Some((first, rest)) = sites.split_first() else {
            return Err(refusal(
                format!(
                    "kernel {} is never launched, so a web bundle cannot tell which buffers it binds",
                    kernel
                ),
                body.span,
                "call the kernel from the program, or remove it",
            ));
        };
        if let Some(other) = rest.iter().find(|site| site.handles != first.handles) {
            return Err(refusal(
                format!(
                    "this launch passes kernel {} different buffers than an earlier one; \
                     a web bundle binds each kernel to one set of buffers",
                    kernel
                ),
                other.span,
                "launch the kernel on one set of gpu buffers, or give each launch its own kernel",
            ));
        }
        Ok(*first)
    }

    /// The grid every launch of `kernel` was written with, when each launch
    /// spelled the same literal grid.
    fn literal_grid(&self, kernel: &str) -> Option<[u32; 3]> {
        let grids = self.grids.get(kernel)?;
        let launch_count = self.launches.get(kernel).map_or(0, Vec::len);
        let (first, rest) = grids.split_first()?;
        (grids.len() == launch_count && rest.iter().all(|grid| grid == first)).then_some(*first)
    }

    fn owners_of(&self, handle: DeviceHandleId) -> &[&'a LocalDecl] {
        self.owners.get(&handle.0).map_or(&[][..], Vec::as_slice)
    }

    fn uploads_into(&self, handle: DeviceHandleId) -> &[HostUpload] {
        self.uploads.get(&handle.0).map_or(&[][..], Vec::as_slice)
    }
}

/// Which blocks of `body` a launch on the device buffer `handle`, or an
/// exchange of it, may run before, by block index.
fn blocks_after_launches_on(body: &Body, handle: u64) -> Vec<bool> {
    let launches_on_handle = |block: &usize| {
        (body.basic_blocks[*block].terminator.as_ref()).is_some_and(
            |terminator| match device_effect(&terminator.kind) {
                DeviceEffect::Launches(handles) => handles.contains(&Some(DeviceHandleId(handle))),
                DeviceEffect::Exchanges(first, second) => handle == first || handle == second,
                DeviceEffect::Activates(_)
                | DeviceEffect::ReadsBack(..)
                | DeviceEffect::Uploads(_)
                | DeviceEffect::Transfers { .. }
                | DeviceEffect::Nothing => false,
            },
        )
    };
    let mut reached = vec![false; body.basic_blocks.len()];
    let mut pending: Vec<usize> = (0..body.basic_blocks.len())
        .filter(launches_on_handle)
        .flat_map(|block| successors_of(body, block))
        .collect();
    while let Some(block) = pending.pop() {
        if let Some(seen) = reached.get_mut(block).filter(|seen| !**seen) {
            *seen = true;
            pending.extend(successors_of(body, block));
        }
    }
    reached
}

fn runs_on_host(body: &Body) -> bool {
    match body.execution_model {
        ExecutionModel::Cpu | ExecutionModel::Async => true,
        ExecutionModel::GpuKernel | ExecutionModel::GpuDevice => false,
    }
}

/// The storage-buffer parameters of a kernel with their local indices, in
/// binding order.
pub(super) fn storage_params(body: &Body) -> impl Iterator<Item = (usize, &LocalDecl)> {
    body.local_decls
        .iter()
        .enumerate()
        .skip(1)
        .take(body.arg_count)
        .filter(|(_, decl)| {
            matches!(
                decl.storage_class,
                StorageClass::GpuGlobal | StorageClass::StorageBuffer
            )
        })
}

/// The grid a kernel dispatches — the one lowering recorded for a `forall`, or
/// the literal grid a `gpu fn` launch was written with — refusing one known
/// only at run time. The browser dispatches the grid recorded in the bundle
/// and binds no loop-bound uniform, so such a kernel would silently cover the
/// wrong range.
pub(super) fn fixed_grid(
    kernel: &str,
    body: &Body,
    grid_size: Option<[u32; 3]>,
    host: &HostProgram,
    site: &LaunchSite,
) -> Result<[u32; 3], CompilerError> {
    let has_runtime_extent = body
        .local_decls
        .iter()
        .skip(1)
        .take(body.arg_count)
        .any(|decl| decl.launch_uniform.is_some());
    if has_runtime_extent {
        return Err(refusal(
            "the bound of this parallel loop is known only at run time; a web bundle \
             dispatches a grid fixed when the bundle is built"
                .to_string(),
            site.span,
            "bound the loop with a literal or a `const`",
        ));
    }
    grid_size
        .or_else(|| host.literal_grid(kernel))
        .ok_or_else(|| {
            refusal(
                "the grid of this launch is not known when the bundle is built; a web bundle \
             dispatches a grid fixed when the bundle is built"
                    .to_string(),
                site.span,
                "express the launch as a `forall` over a literal or `const` range",
            )
        })
}

/// Refuses a kernel that reads a scalar input the browser never writes — a
/// `gpu fn` scalar argument or a scalar a `forall` or a frame pass captures.
/// Every scalar input is pooled into the kernel's one scalar-input uniform,
/// and the browser runs no host code, so it writes that uniform from the
/// frame's own inputs alone: the first `frame_inputs` scalars of a frame pass
/// that reads `frame`, none of any other kernel. A scalar past them would read
/// zero, or a frame input the driver writes in its place.
pub(super) fn refuse_scalar_inputs(
    body: &Body,
    frame_inputs: usize,
    site: &LaunchSite,
) -> Result<(), CompilerError> {
    let scalar_inputs = body
        .local_decls
        .iter()
        .skip(1)
        .take(body.arg_count)
        .filter(|decl| {
            decl.storage_class == StorageClass::UniformBuffer && decl.launch_uniform.is_none()
        })
        .count();
    if scalar_inputs <= frame_inputs {
        return Ok(());
    }
    Err(refusal(
        "this kernel reads a scalar input (a scalar argument or captured scalar); a web \
         bundle runs no host code, so the only scalar inputs it writes are a frame pass's \
         frame inputs"
            .to_string(),
        site.span,
        "fold the value into a literal or a `const`, or pass it in a device buffer",
    ))
}

/// One device buffer of the bundle.
#[derive(Debug, Clone)]
pub(super) struct WebBuffer {
    pub name: String,
    pub element_type: String,
    /// The std430 layout of a vector or struct element, which the browser
    /// runtime writes and reads number by number; `None` for a buffer of
    /// numbers.
    pub layout: Option<BufferElementLayout>,
    pub length: usize,
    pub initial_data: Vec<f64>,
    /// A sized constructor (`Array<T, N>()`): the browser zero-fills it.
    pub is_zero_filled: bool,
}

/// Every device buffer a bundle's kernels bind, under a manifest name unique
/// to its device buffer.
pub(super) struct BufferTable {
    by_name: BTreeMap<String, WebBuffer>,
    names: HashMap<u64, String>,
}

impl BufferTable {
    /// Resolves each device buffer in `bindings` (a device buffer and the
    /// kernel parameter it binds as) to its declaration and build-time
    /// contents.
    pub(super) fn build<'b>(
        bindings: impl Iterator<Item = (DeviceHandleId, &'b LocalDecl)>,
        host: &HostProgram,
        inits: &HashMap<Span, GpuBufferInit>,
        declared: &dyn DeclaredTypes,
        source: Option<&str>,
    ) -> Result<Self, CompilerError> {
        let mut params: BTreeMap<u64, &LocalDecl> = BTreeMap::new();
        for (handle, param) in bindings {
            params.entry(handle.0).or_insert(param);
        }
        let mut resolved = Vec::with_capacity(params.len());
        for (&handle, param) in &params {
            let (owner, init) = declared_contents(host, DeviceHandleId(handle), inits, source)?;
            refuse_unbundled_writes(host, DeviceHandleId(handle), init)?;
            let element = web_element(param, &init.name, owner, declared)?;
            let length = element_count(&element, init, owner, source)?;
            resolved.push(ResolvedBuffer {
                handle,
                element,
                length,
                init,
            });
        }
        Ok(Self::name_buffers(resolved))
    }

    /// Gives each device buffer its source name, suffixing a later buffer that
    /// shares a name with an earlier one so no two collide.
    fn name_buffers(resolved: Vec<ResolvedBuffer<'_>>) -> Self {
        let declared: HashSet<&str> = resolved
            .iter()
            .map(|buffer| buffer.init.name.as_str())
            .collect();
        let mut table = Self {
            by_name: BTreeMap::new(),
            names: HashMap::with_capacity(resolved.len()),
        };
        for buffer in resolved {
            let init = buffer.init;
            let name = unique_name(&init.name, &declared, &table.by_name);
            table.names.insert(buffer.handle, name.clone());
            table.by_name.insert(
                name.clone(),
                WebBuffer {
                    name,
                    element_type: buffer.element.typename,
                    layout: buffer.element.layout,
                    length: buffer.length,
                    initial_data: init.values.clone(),
                    is_zero_filled: init.length.is_some(),
                },
            );
        }
        table
    }

    /// The bundle entry of a device buffer; `None` for one no kernel binds.
    pub(super) fn buffer_of(&self, handle: DeviceHandleId) -> Option<&WebBuffer> {
        self.names
            .get(&handle.0)
            .and_then(|name| self.by_name.get(name))
    }

    pub(super) fn get(&self, name: &str) -> Option<&WebBuffer> {
        self.by_name.get(name)
    }

    /// Every buffer, ordered by manifest name so identical source produces a
    /// byte-identical bundle.
    pub(super) fn iter(&self) -> impl Iterator<Item = &WebBuffer> {
        self.by_name.values()
    }
}

/// A device buffer resolved to its element and its build-time contents.
struct ResolvedBuffer<'i> {
    handle: u64,
    element: WebElement,
    length: usize,
    init: &'i GpuBufferInit,
}

/// What the browser runtime stores each element of a buffer as: the
/// manifest's spelling of it, and the layout of a vector or struct element.
struct WebElement {
    typename: String,
    layout: Option<BufferElementLayout>,
}

/// How many elements `init` gives a buffer of `element`: the size of a sized
/// constructor, else the literal's numbers over the numbers each element
/// holds. A literal whose numbers do not fill whole elements cannot be read
/// lane by lane and is refused.
fn element_count(
    element: &WebElement,
    init: &GpuBufferInit,
    owner: &LocalDecl,
    source: Option<&str>,
) -> Result<usize, CompilerError> {
    if let Some(length) = init.length {
        return Ok(length);
    }
    let per_element = element
        .layout
        .as_ref()
        .map_or(1, |layout| layout.lanes.len());
    if per_element > 0 && init.values.len().is_multiple_of(per_element) {
        return Ok(init.values.len() / per_element);
    }
    Err(refusal(
        format!(
            "gpu buffer '{}' cannot be evaluated when the bundle is built: its literal does not \
             spell every number of each element",
            declared_name(owner, source)
        ),
        declaration_span(owner),
        "write each element's every field and component as a numeric literal",
    ))
}

fn unique_name(
    base: &str,
    declared: &HashSet<&str>,
    taken: &BTreeMap<String, WebBuffer>,
) -> String {
    if !taken.contains_key(base) {
        return base.to_string();
    }
    (2..)
        .map(|n| format!("{base}_{n}"))
        .find(|candidate| !taken.contains_key(candidate) && !declared.contains(candidate.as_str()))
        .unwrap_or_else(|| base.to_string())
}

/// The declaration behind a device buffer and its build-time contents. A
/// buffer moved into another binding (`gpu var b = a`) has several owners; the
/// one that declared the contents is the one that counts.
fn declared_contents<'h, 'i>(
    host: &HostProgram<'h>,
    handle: DeviceHandleId,
    inits: &'i HashMap<Span, GpuBufferInit>,
    source: Option<&str>,
) -> Result<(&'h LocalDecl, &'i GpuBufferInit), CompilerError> {
    let owners = host.owners_of(handle);
    // A field of a gpu struct binding is keyed by where its value is written.
    let contents = |owner: &LocalDecl| {
        inits
            .get(&owner.name_span)
            .or_else(|| inits.get(&owner.span))
    };
    if let Some(found) = owners
        .iter()
        .find_map(|owner| contents(owner).map(|init| (*owner, init)))
    {
        return Ok(found);
    }
    let (name, span) = match owners.first() {
        Some(owner) => (declared_name(owner, source), declaration_span(owner)),
        None => ("temporary".to_string(), Span::default()),
    };
    Err(refusal(
        format!(
            "gpu buffer '{}' cannot be evaluated when the bundle is built; \
             a web bundle runs no host code, so its contents must be a literal or a sized constructor",
            name
        ),
        span,
        "initialize it with a literal of constants or `Array<T, N>()` and fill it from a kernel",
    ))
}

/// Refuses a host write into the device buffer `handle` that the bundle
/// cannot carry: one whose value was not folded into `init`, its build-time
/// contents, or one a kernel on the buffer may run before. The bundle gives
/// a buffer one set of contents, before its first kernel.
fn refuse_unbundled_writes(
    host: &HostProgram,
    handle: DeviceHandleId,
    init: &GpuBufferInit,
) -> Result<(), CompilerError> {
    let name = &init.name;
    for upload in host.uploads_into(handle) {
        if !init.writes.contains(&upload.span) {
            return Err(refusal(
                format!(
                    "gpu buffer '{name}' is assigned here a value the bundle cannot carry; a \
                     web bundle runs no host code, so it carries only what assignments of \
                     constants written in the block that declares the buffer give it"
                ),
                upload.span,
                &format!(
                    "assign '{name}' a literal of constants in the block that declares it, or \
                     compute the value in a kernel"
                ),
            ));
        }
        if upload.follows_launch {
            return Err(refusal(
                format!(
                    "gpu buffer '{name}' is assigned here after a kernel has run on it; a web \
                     bundle runs no host code, so it gives a buffer one set of contents"
                ),
                upload.span,
                &format!(
                    "assign '{name}' before its first kernel, or write the new contents from a \
                     kernel"
                ),
            ));
        }
    }
    Ok(())
}

/// The element the browser runtime stores the buffer as — the same element
/// the kernel declares. The runtime holds `i32`, `u32` and `f32` numbers, one
/// after another or as the numbers of a vector or struct element laid out at
/// their std430 offsets.
fn web_element(
    param: &LocalDecl,
    name: &str,
    owner: &LocalDecl,
    declared: &dyn DeclaredTypes,
) -> Result<WebElement, CompilerError> {
    let element = collection_element_kind(&param.ty.kind);
    let layout = (element.as_ref()).and_then(|element| buffer_element_layout(element, declared));
    let (Some(element), Some(layout)) = (element, layout) else {
        return Ok(WebElement {
            typename: web_element_type(param, name, owner)?.to_string(),
            layout: None,
        });
    };
    // A buffer element layout holds only `i32`, `u32` and `f32` numbers, the
    // ones the browser runtime stores.
    let typename = match vec_type_dim(&element) {
        Some(_) => buffer_element_typename(&param.ty.kind)?,
        None => STRUCT_TYPENAME.to_string(),
    };
    Ok(WebElement {
        typename,
        layout: Some(layout),
    })
}

/// The manifest's `elemType` for a buffer of structs; a buffer of vectors is
/// spelled as WGSL spells its element (`vec3<f32>`).
const STRUCT_TYPENAME: &str = "struct";

/// The scalar element type the browser runtime stores a buffer of numbers
/// as. The runtime holds `i32`, `u32` and `f32` only.
fn web_element_type(
    param: &LocalDecl,
    name: &str,
    owner: &LocalDecl,
) -> Result<&'static str, CompilerError> {
    let spelling = buffer_element_typename(&param.ty.kind)?;
    let scalar = buffer_element(&param.ty.kind)?;
    let is_browser_scalar = match scalar {
        WgslScalar::I32 | WgslScalar::U32 | WgslScalar::F32 => spelling == scalar.name(),
        WgslScalar::F16 | WgslScalar::F64 | WgslScalar::Bool => false,
    };
    if is_browser_scalar {
        return Ok(scalar.name());
    }
    Err(refusal(
        format!(
            "gpu buffer '{}' holds {} elements, which a web bundle cannot carry; \
             the browser runtime stores i32, u32 and f32 elements only",
            name, spelling
        ),
        declaration_span(owner),
        "declare the buffer with an i32, u32 or f32 element type",
    ))
}

fn declared_name(decl: &LocalDecl, source: Option<&str>) -> String {
    if let Some(name) = &decl.name {
        return name.to_string();
    }
    source
        .and_then(|src| src.get(decl.name_span.start..decl.name_span.end))
        .filter(|name| !name.is_empty())
        .unwrap_or("temporary")
        .to_string()
}

fn declaration_span(decl: &LocalDecl) -> Span {
    if decl.name_span.is_empty() {
        decl.span
    } else {
        decl.name_span
    }
}

/// A program the web target cannot bundle, reported where it is written.
fn refusal(message: String, span: Span, help: &str) -> CompilerError {
    CompilerError::Lowering(LoweringError::coded(
        DiagnosticCode::TarWebGpuUnsupported,
        message,
        span,
        Some(help.to_string()),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::literal::{IntegerLiteral, Literal};
    use crate::ast::types::{Type, TypeKind};
    use crate::mir::{
        BasicBlock, BasicBlockData, Constant, GpuLaunchArgs, Operand, Place, Terminator,
    };

    fn constant(literal: Literal, kind: TypeKind) -> Operand {
        Operand::Constant(Box::new(Constant {
            span: Span::default(),
            ty: Type::new(kind, Span::default()),
            literal,
        }))
    }

    /// A host body whose one launch names its kernel by `kernel`.
    fn host_launching(kernel: Operand) -> Body {
        let mut body = Body::new(0, Span::default(), ExecutionModel::Cpu);
        body.new_local(LocalDecl::new(
            Type::new(TypeKind::Void, Span::default()),
            Span::default(),
        ));
        let one = || constant(Literal::Integer(IntegerLiteral::I64(1)), TypeKind::Int);
        let Ok(launch_args) = GpuLaunchArgs::new(Vec::new(), Vec::new(), Vec::new(), Vec::new())
        else {
            panic!("a launch without captures has consistent metadata");
        };
        let mut block = BasicBlockData::new(None);
        block.terminator = Some(Terminator::new(
            TerminatorKind::GpuLaunch {
                kernel,
                grid: one(),
                block: one(),
                launch_args,
                scalar_args: Vec::new(),
                uniform_bound_x: None,
                uniform_bound_y: None,
                uniform_bound_z: None,
                uniform_start_x: None,
                uniform_start_y: None,
                uniform_start_z: None,
                literal_grid: None,
                destination: Place::new(crate::mir::Local(0)),
                target: Some(BasicBlock(0)),
            },
            Span::default(),
        ));
        body.basic_blocks.push(block);
        body
    }

    /// A launch whose kernel is not named by the kernel's symbol binds nothing
    /// a bundle can name, and is refused rather than left out of the bundle.
    #[test]
    fn a_launch_naming_its_kernel_by_a_constant_is_an_internal_error() {
        let kernel = constant(
            Literal::Identifier("kernel_0".to_string()),
            TypeKind::Identifier,
        );
        let bodies = [("main".to_string(), host_launching(kernel))];
        let Err(error) = HostProgram::scan(&bodies) else {
            panic!("the launch must be refused");
        };
        assert!(
            error.to_string().contains("not by the kernel's symbol"),
            "{error}"
        );
    }

    /// A launch naming its kernel by the kernel's symbol is recorded under the
    /// kernel's entry point.
    #[test]
    fn a_launch_naming_its_kernel_by_its_symbol_is_recorded() {
        let kernel = Symbol::gpu_kernel(crate::mir::symbol::GpuKernelKind::Forall, 0);
        let entry_point = kernel.wgsl_name();
        let bodies = [(
            "main".to_string(),
            host_launching(Operand::function(kernel, Span::default())),
        )];
        let Ok(program) = HostProgram::scan(&bodies) else {
            panic!("the launch must be recorded");
        };
        assert_eq!(program.launches.get(&entry_point).map(Vec::len), Some(1));
    }
}
