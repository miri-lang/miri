// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! MIR → WGSL text emitter.

use crate::ast::gpu_buffer_layout::buffer_element_layout;
use crate::ast::gpu_wire::{
    collection_element_kind, device_aggregate, device_scalar, device_vector, is_fixed_array,
    scalar_capture_wire, sub_lane_bits, DeviceAggregate, DeviceComponent, DeviceScalar,
};
use crate::ast::literal::{FloatLiteral, IntegerLiteral, Literal};
use crate::ast::types::{atomic_inner_kind, integer_sign_and_bits, TypeKind};
use crate::codegen::wgsl::aggregates::{
    held_typename, member_kind, member_name, StructDeclarations,
};
use crate::codegen::wgsl::checked::{
    checked_section, fault_report, may_fault, narrow_expr, CheckedArith, CheckedHelper, FloatLane,
    IntLane, ShuffleValue,
};
use crate::codegen::wgsl::identifiers::{source_identifier, SUBGROUP_INVOCATION_ID, SUBGROUP_SIZE};
use crate::codegen::wgsl::tables::{table_holders, TableDeclarations};
use crate::codegen::wgsl::types::{
    buffer_element, buffer_element_typename, declared_element_typename, is_atomic_element_buffer,
    scalar, value_typename, vector_swizzle, vector_type, WgslScalar,
};
use crate::codegen::wgsl::word_view::{element_path, WordAccessors, WordPlace, WordView};
use crate::codegen::wgsl::WgslSourceSpan;
use crate::error::syntax::Span;
use crate::error::CodegenError;
use crate::mir::backend::BackendMetadata;
use crate::mir::gpu_names::spelled_name;
use crate::mir::symbol::Symbol;
use crate::mir::{
    arg_mode, ArgMode, BasicBlock, BinOp, Body, Bounds, Constant, ConstantLeaf, ConstantTable,
    Dimension, Discriminant, ExecutionModel, GpuIndexNarrowing, GpuIntrinsic, Local, LocalDecl,
    MathIntrinsic, Operand, Place, PlaceElem, Rvalue, StatementKind, StorageClass, TerminatorKind,
    UnOp,
};
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::fmt::Write;
use std::rc::Rc;

pub(super) struct Emitter<'o> {
    output: String,
    /// WGSL-line → Miri-offset spans accumulated while emitting bodies.
    source_map: Vec<WgslSourceSpan>,
    /// The bodies the module declares as device helpers.
    device_helpers: &'o HashSet<Symbol>,
    /// The overflow-checked arithmetic helpers the emitted bodies call.
    checked_helpers: BTreeSet<CheckedHelper>,
    /// The constant tables the emitted bodies read, each declared once.
    tables: TableDeclarations,
    /// The structs the emitted bodies hold, each declared once.
    structs: StructDeclarations,
    /// The accessors the emitted bodies reach word-viewed buffers through.
    words: WordAccessors,
    /// Each way out of an emitted entry point, in the order written.
    fault_exits: Vec<FaultExit>,
}

/// A way out of an entry point: the start of the line it leaves on (a
/// `return;`, or the closing brace) and that line's indent. When the module
/// may fault, the fault report is written there. The output is only ever
/// appended to, so the offsets grow in the order the exits are recorded.
#[derive(Debug, Clone, Copy)]
struct FaultExit {
    offset: usize,
    indent: usize,
}

/// Lines the `enable f16;` preamble prepends to the module (`enable f16;` plus a
/// blank separator line). Source-map WGSL lines shift down by this when present.
const F16_PREAMBLE_LINES: u32 = 2;

impl<'o> Emitter<'o> {
    pub(super) fn new(device_helpers: &'o HashSet<Symbol>) -> Self {
        Self {
            output: String::new(),
            source_map: Vec::new(),
            device_helpers,
            checked_helpers: BTreeSet::new(),
            tables: TableDeclarations::default(),
            structs: StructDeclarations::default(),
            words: WordAccessors::default(),
            fault_exits: Vec::new(),
        }
    }

    /// WGSL requires `enable f16;` before any other global declaration when the
    /// module names the `f16` type. Only a whole `f16` token counts, so a name
    /// that merely contains it (`coef16`) does not; a source name spelled
    /// exactly `f16` is escaped on emission, so the token is always the type.
    fn needs_f16_preamble(&self) -> bool {
        self.output
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .any(|token| token == "f16")
    }

    pub(super) fn finish(self) -> String {
        self.finish_with_map().0
    }

    /// Like [`finish`], but also returns the source map. The `enable f16;`
    /// preamble shifts every mapped WGSL line down, so entries are rebased when
    /// it is prepended. The structs, the constant tables and the checked
    /// arithmetic helpers follow the kernel code, so they move no mapped line.
    pub(super) fn finish_with_map(mut self) -> (String, Vec<WgslSourceSpan>) {
        if may_fault(&self.checked_helpers) {
            self.report_faults_at_exits();
        }
        self.output.push_str(&self.structs.section());
        self.output.push_str(self.words.section());
        self.output.push_str(&self.tables.section());
        self.output
            .push_str(&checked_section(&self.checked_helpers));
        if self.needs_f16_preamble() {
            let map = self
                .source_map
                .into_iter()
                .map(|s| WgslSourceSpan {
                    wgsl_line: s.wgsl_line + F16_PREAMBLE_LINES,
                    miri_offset: s.miri_offset,
                })
                .collect();
            (format!("enable f16;\n\n{}", self.output), map)
        } else {
            (self.output, self.source_map)
        }
    }

    /// Writes the fault report on its own line at each way out of every
    /// entry point, and moves each mapped line at or below an inserted one
    /// down with it, so the map still names the line it recorded.
    fn report_faults_at_exits(&mut self) {
        let report = fault_report();
        let mut reported =
            String::with_capacity(self.output.len() + self.fault_exits.len() * (report.len() + 8));
        let mut exit_lines = Vec::with_capacity(self.fault_exits.len());
        let (mut copied, mut line) = (0, 1u32);
        for exit in &self.fault_exits {
            let before = &self.output[copied..exit.offset];
            line += before.bytes().filter(|&b| b == b'\n').count() as u32;
            exit_lines.push(line);
            reported.push_str(before);
            for _ in 0..exit.indent {
                reported.push_str("    ");
            }
            reported.push_str(&report);
            reported.push('\n');
            copied = exit.offset;
        }
        reported.push_str(&self.output[copied..]);
        self.output = reported;
        for span in &mut self.source_map {
            span.wgsl_line += exit_lines.partition_point(|&line| line <= span.wgsl_line) as u32;
        }
    }

    /// Emits the helper `body` under `name` into the module of `kernel`. A
    /// copy compiled for buffers reads each by the binding `kernel` declares
    /// for it, and is left out of a module whose kernel declares none such.
    pub(super) fn emit_helper(
        &mut self,
        name: &str,
        body: &Body,
        kernel: Option<&Body>,
    ) -> Result<(), CodegenError> {
        match helper_bindings(body, kernel, &mut self.structs)? {
            Some(bindings) => self.emit_helper_fn(name, body, &bindings),
            None => Ok(()),
        }
    }

    pub(super) fn emit_kernel(
        &mut self,
        name: &str,
        body: &Body,
        default_workgroup_size: [u32; 3],
    ) -> Result<(), CodegenError> {
        let mut bindings = collect_buffer_bindings(body, &mut self.structs)?;

        // A buffer of Atomic<T> elements, declared of `atomic<T>`, is bound
        // read-write even where the kernel only reads it.
        for binding in &mut bindings {
            if is_atomic_buffer_element(body, binding.param_local) {
                binding.read_write = true;
            }
        }

        self.emit_bindings(&bindings)?;
        self.emit_shared_declarations(body)?;
        let workgroup_size = resolve_workgroup_size(body, default_workgroup_size);
        self.emit_entry_point(name, body, &bindings, workgroup_size)
    }

    fn emit_bindings(&mut self, bindings: &[BufferBinding]) -> Result<(), CodegenError> {
        let scalar_bindings: Vec<_> = bindings
            .iter()
            .filter(|b| b.scalar_field.is_some())
            .collect();

        if !scalar_bindings.is_empty() {
            writeln!(self.output, "struct _Inputs {{").map_err(emit_err)?;
            for binding in &scalar_bindings {
                if let Some(field) = &binding.scalar_field {
                    // Bools are encoded as u32 in the struct (WGSL doesn't support bool literals in structs)
                    let wire_type =
                        if binding.element_type == crate::codegen::wgsl::types::WgslScalar::Bool {
                            "u32"
                        } else {
                            binding.element_type.name()
                        };
                    writeln!(self.output, "  {}: {},", field, wire_type).map_err(emit_err)?;
                }
            }
            writeln!(self.output, "}}").map_err(emit_err)?;
            writeln!(self.output).map_err(emit_err)?;
        }

        for binding in bindings {
            if binding.is_uniform {
                if binding.scalar_field.is_some() {
                    continue;
                }
                writeln!(
                    self.output,
                    "@group({}) @binding({}) var<uniform> {}: {};",
                    binding.group,
                    binding.index,
                    binding.var_name,
                    binding.element_type.name(),
                )
                .map_err(emit_err)?;
            } else {
                let access = if binding.read_write {
                    "storage, read_write"
                } else {
                    "storage, read"
                };
                writeln!(
                    self.output,
                    "@group({}) @binding({}) var<{}> {}: array<{}>;",
                    binding.group,
                    binding.index,
                    access,
                    binding.var_name,
                    binding
                        .element_typename
                        .as_deref()
                        .unwrap_or_else(|| binding.element_type.name()),
                )
                .map_err(emit_err)?;
            }
        }

        if !scalar_bindings.is_empty() {
            let index = scalar_bindings[0].index;
            writeln!(
                self.output,
                "@group(0) @binding({}) var<uniform> _inputs: _Inputs;",
                index
            )
            .map_err(emit_err)?;
        }

        if !bindings.is_empty() {
            writeln!(self.output).map_err(emit_err)?;
        }
        Ok(())
    }

    /// Emit module-scope `var<workgroup>` declarations for the kernel's `shared`
    /// arrays. WGSL requires workgroup variables at module scope (not inside the
    /// entry function) and forbids an initializer, so each shared array local is
    /// declared here and referenced by its source name inside the body.
    fn emit_shared_declarations(&mut self, body: &Body) -> Result<(), CodegenError> {
        let mut emitted_any = false;
        for (i, decl) in body.local_decls.iter().enumerate() {
            if decl.storage_class != StorageClass::GpuShared {
                continue;
            }
            let var_name = shared_local_name(decl, Local(i));
            let element = declared_element_typename(&decl.ty.kind)?;
            let extent = fixed_array_extent(&decl.ty.kind)?;
            writeln!(
                self.output,
                "var<workgroup> {}: array<{}, {}>;",
                var_name, element, extent
            )
            .map_err(emit_err)?;
            emitted_any = true;
        }
        if emitted_any {
            writeln!(self.output).map_err(emit_err)?;
        }
        Ok(())
    }

    fn emit_entry_point(
        &mut self,
        name: &str,
        body: &Body,
        bindings: &[BufferBinding],
        workgroup_size: [u32; 3],
    ) -> Result<(), CodegenError> {
        writeln!(
            self.output,
            "@compute @workgroup_size({}, {}, {})",
            workgroup_size[0], workgroup_size[1], workgroup_size[2]
        )
        .map_err(emit_err)?;

        // Check if the kernel body uses warp intrinsics
        let (uses_warp_size, uses_lane_id) = scan_for_warp_intrinsics(body);

        // Build the function signature with warp builtins if needed
        let mut entry_sig = format!(
            "fn {}(@builtin(global_invocation_id) {}: vec3<u32>, @builtin(local_invocation_id) {}: vec3<u32>, @builtin(workgroup_id) {}: vec3<u32>, @builtin(num_workgroups) {}: vec3<u32>",
            name,
            GLOBAL_ID,
            LOCAL_ID,
            WORKGROUP_ID,
            NUM_WORKGROUPS,
        );

        if uses_warp_size {
            write!(entry_sig, ", @builtin(subgroup_size) {SUBGROUP_SIZE}: u32")
                .map_err(emit_err)?;
        }
        if uses_lane_id {
            write!(
                entry_sig,
                ", @builtin(subgroup_invocation_id) {SUBGROUP_INVOCATION_ID}: u32"
            )
            .map_err(emit_err)?;
        }

        entry_sig.push_str(") {");
        writeln!(self.output, "{}", entry_sig).map_err(emit_err)?;

        let mut ctx = BodyEmitter::new(
            body,
            bindings,
            workgroup_size,
            &mut self.output,
            &mut self.source_map,
            &mut self.tables,
            &mut self.structs,
        )?;
        ctx.device_helpers = Some(self.device_helpers);
        ctx.fault_exits = Some(&mut self.fault_exits);
        ctx.words = Some(&mut self.words);
        emit_body_absorbing_checked(ctx, &mut self.checked_helpers)?;

        writeln!(self.output, "}}").map_err(emit_err)?;
        writeln!(self.output).map_err(emit_err)
    }

    fn emit_helper_fn(
        &mut self,
        name: &str,
        body: &Body,
        bindings: &[BufferBinding],
    ) -> Result<(), CodegenError> {
        let return_kind = &body
            .local_decls
            .first()
            .ok_or_else(|| {
                CodegenError::Internal(
                    "Helper function must have at least a return local".to_string(),
                )
            })?
            .ty
            .kind;
        let returns_value = !matches!(return_kind, TypeKind::Void);
        let parameters = helper_parameters(body, &mut self.structs)?;
        if returns_value {
            let return_type = held_typename(body, &mut self.structs, return_kind)?;
            writeln!(
                self.output,
                "fn {}({}) -> {} {{",
                name, parameters, return_type
            )
            .map_err(emit_err)?;
        } else {
            writeln!(self.output, "fn {}({}) {{", name, parameters).map_err(emit_err)?;
        }

        // Helpers carry no `@workgroup_size`; the value is unused for non-entry bodies.
        let mut ctx = BodyEmitter::new(
            body,
            bindings,
            [1, 1, 1],
            &mut self.output,
            &mut self.source_map,
            &mut self.tables,
            &mut self.structs,
        )?;
        // A helper returning nothing ends with a bare `return;`, so it has no
        // result slot to return.
        ctx.return_local = returns_value.then_some(Local(0));
        ctx.out_pointers = out_pointer_params(body);
        ctx.device_helpers = Some(self.device_helpers);
        ctx.words = Some(&mut self.words);
        emit_body_absorbing_checked(ctx, &mut self.checked_helpers)?;

        writeln!(self.output, "}}").map_err(emit_err)?;
        writeln!(self.output).map_err(emit_err)
    }
}

/// The storage bindings of `kernel` the helper `body` reads its buffer
/// parameters as, each bound to the parameter's local: a parameter stamped
/// as a buffer names the kernel parameter binding it by position. Empty for a
/// helper with no buffer parameter; `None` when `kernel` declares no binding
/// of the element type at a position the helper reads, so the helper belongs
/// to another kernel's module.
fn helper_bindings(
    body: &Body,
    kernel: Option<&Body>,
    structs: &mut StructDeclarations,
) -> Result<Option<Vec<BufferBinding>>, CodegenError> {
    let buffers: Vec<(Local, &LocalDecl)> = (1..=body.arg_count)
        .filter_map(|index| Some((Local(index), body.local_decls.get(index)?)))
        .filter(|(_, decl)| is_buffer_parameter(decl))
        .collect();
    if buffers.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let Some(kernel) = kernel else {
        return Ok(None);
    };
    let kernel_bindings = collect_buffer_bindings(kernel, structs)?;
    let mut bindings = Vec::with_capacity(buffers.len());
    for (local, decl) in buffers {
        let read_only = storage_element_typename(body, structs, &decl.ty.kind, false)?;
        let read_write = storage_element_typename(body, structs, &decl.ty.kind, true)?;
        let read = (kernel_bindings.iter()).find(|binding| {
            let element = if binding.read_write {
                &read_write
            } else {
                &read_only
            };
            decl.device_handle
                .is_some_and(|h| usize::try_from(h.0) == Ok(binding.param_local.0))
                && binding.is_storage()
                && binding.element_typename.as_deref() == Some(element.as_str())
        });
        let Some(read) = read else {
            return Ok(None);
        };
        bindings.push(BufferBinding {
            param_local: local,
            ..read.clone()
        });
    }
    Ok(Some(bindings))
}

/// Whether the helper parameter `decl` is a buffer the helper reads by the
/// kernel's binding: a copy compiled for the buffer stamps it as storage.
fn is_buffer_parameter(decl: &LocalDecl) -> bool {
    decl.storage_class == StorageClass::StorageBuffer && decl.device_handle.is_some()
}

/// The WGSL parameter list of the helper `body`. Parameters are locals
/// 1..=arg_count, named to match how the body references them (`_1`, `_2`,
/// ...). The body's allocator belongs to the CPU reference-counting ABI and
/// has no GPU counterpart, so it is skipped — GPU call sites never pass it.
/// A buffer parameter is read by the kernel's binding, so it is skipped too,
/// and no call passes it.
/// An `out` parameter is a pointer to the caller's function variable, which
/// the caller copied the place it names into and stores back after the call.
fn helper_parameters(
    body: &Body,
    structs: &mut StructDeclarations,
) -> Result<String, CodegenError> {
    let out_pointers = out_pointer_params(body);
    let mut parameters = Vec::with_capacity(body.arg_count);
    for i in 1..=body.arg_count {
        let local_decl = body.local_decls.get(i).ok_or_else(|| {
            CodegenError::Internal(format!(
                "WGSL backend: helper function missing param local {}",
                i
            ))
        })?;
        if body.signature.allocator == Some(Local(i)) || is_buffer_parameter(local_decl) {
            continue;
        }
        let param_type = held_typename(body, structs, &local_decl.ty.kind)?;
        let name = local_name(Local(i));
        parameters.push(if out_pointers.contains(&Local(i)) {
            format!("{}: ptr<function, {}>", name, param_type)
        } else {
            format!("{}: {}", name, param_type)
        });
    }
    Ok(parameters.join(", "))
}

/// The parameters of the helper `body` declared `out`, each a WGSL pointer
/// the body reads and writes through.
fn out_pointer_params(body: &Body) -> HashSet<Local> {
    body.signature
        .out_params
        .iter()
        .enumerate()
        .filter(|(_, is_out)| **is_out)
        .map(|(position, _)| Local(position + 1))
        .collect()
}

/// Emits the declarations and blocks of the body `ctx` writes, then adds the
/// checked helpers it called to the module's `checked_helpers`.
fn emit_body_absorbing_checked(
    mut ctx: BodyEmitter<'_>,
    checked_helpers: &mut BTreeSet<CheckedHelper>,
) -> Result<(), CodegenError> {
    ctx.resolve_table_locals()?;
    ctx.emit_local_declarations()?;
    ctx.emit_blocks()?;
    checked_helpers.append(&mut ctx.checked_helpers);
    Ok(())
}

/// How a field projection reads the value it projects.
enum Field {
    /// A component of a vector.
    Swizzle(char),
    /// A member of a struct or tuple the device holds, by its declared name
    /// and type.
    Member(String, TypeKind),
    /// The discriminant of an enum without payloads, which is the value.
    Discriminant,
    /// A field of no type the emitter declares, spelled by its position.
    Positional,
}

/// A read of a constant table, as the WGSL value it is spelled as.
enum TableRead {
    /// The name of the module-scope constant declaring the table.
    Declared(String),
    /// The array built where it is read, for a table calling a helper.
    Built(String),
}

impl TableRead {
    fn into_value(self) -> String {
        match self {
            TableRead::Declared(value) | TableRead::Built(value) => value,
        }
    }
}

/// An overflow-checked operation: the helper it calls and the operands it
/// passes, in order.
struct CheckedCall<'r> {
    helper: CheckedHelper,
    operands: Vec<&'r Operand>,
}

/// The error for a body reaching a word-viewed buffer while emitted outside
/// a module, which declares no accessor for it.
fn no_word_accessors() -> CodegenError {
    CodegenError::Internal(
        "WGSL backend: a buffer viewed as words is reached outside a module".to_string(),
    )
}

fn emit_err(err: std::fmt::Error) -> CodegenError {
    CodegenError::Emit(err.to_string())
}

/// The most target blocks a switch tests one after another in an `if`
/// chain. A switch of more halves its cases first
/// ([`BodyEmitter::emit_switch_tree`]), so no chain nests deeper than this.
/// Likewise the most tests, each reached when the one before fails, that
/// nest in each other's `else`; a longer run follows one another
/// ([`BodyEmitter::emit_test_chain`]).
const CHAIN_ARMS: usize = 8;

/// Where the arms of one switch go on: what is emitted before it, and the
/// block they meet at.
struct ChainJoin<'f> {
    /// The block a value no case names goes to.
    default: BasicBlock,
    /// What the default arm emits.
    default_arm: DefaultArm<'f>,
    /// The block the arms meet at ([`BodyEmitter::branch_merge`]), where
    /// the walk goes on after the switch.
    merge: Option<BasicBlock>,
    /// Where each arm's walk stops: the meeting point, else the enclosing
    /// walk's stop.
    arm_stop: Option<BasicBlock>,
    /// The blocks emitted on the path to the switch; each arm walks from a
    /// copy of its own.
    entry: HashSet<BasicBlock>,
}

/// What the default arm of a switch emits.
#[derive(Clone, Copy)]
enum DefaultArm<'f> {
    /// The walk from the default block.
    Walk,
    /// Sets the named flag, which a flattened test chain reads to go on to
    /// the next test after the switch ([`BodyEmitter::emit_test_chain`]).
    Flag(&'f str),
}

/// A switch terminator: the operand it tests, the block each case leads
/// to, and the block every other value goes to.
#[derive(Clone, Copy)]
struct Switch<'s> {
    discr: &'s Operand,
    targets: &'s [(Discriminant, BasicBlock)],
    otherwise: BasicBlock,
}

/// Tests each reached when the one before fails, whose arms all go on to
/// one block: the arms of a `match` that carry guards, or an `else if`
/// chain. Emitted in each other's `else`, they nest one level per test.
struct TestChain {
    /// The block the arms of every test meet at; `None` when they meet
    /// nowhere, each running to the walk's stop or leaving it.
    merge: Option<BasicBlock>,
    /// The tests after the first, in order.
    links: Vec<ChainLink>,
    /// The default of the last test, which runs when every test fails.
    default: BasicBlock,
}

/// A test of a chain after its first.
struct ChainLink {
    /// The block the walk to the test starts at: the default of the test
    /// before.
    entry: BasicBlock,
    /// The block ending in the test's switch.
    test: BasicBlock,
}

const GLOBAL_ID: &str = "_global_id";
const LOCAL_ID: &str = "_local_id";
const WORKGROUP_ID: &str = "_workgroup_id";
const NUM_WORKGROUPS: &str = "_num_workgroups";

fn resolve_workgroup_size(body: &Body, fallback: [u32; 3]) -> [u32; 3] {
    match &body.backend_metadata {
        Some(BackendMetadata::Gpu(meta)) => meta.workgroup_size.unwrap_or(fallback),
        None => fallback,
    }
}

#[derive(Debug, Clone)]
struct BufferBinding {
    /// 1-based parameter local that this binding represents.
    param_local: Local,
    group: u32,
    index: u32,
    /// WGSL identifier used inside the entry point.
    var_name: String,
    element_type: WgslScalar,
    /// Full WGSL element-type spelling for the `array<...>` declaration when the
    /// element is not a plain scalar (e.g. `vec3<f32>`). `None` falls back to
    /// `element_type.name()`.
    element_typename: Option<String>,
    read_write: bool,
    is_uniform: bool,
    /// For scalar captures: the struct field name (e.g., "f0", "f1").
    /// None for storage buffers and loop bound uniforms.
    scalar_field: Option<String>,
    /// For a storage buffer of structs holding a `bool` or an enum: how the
    /// kernel views it as words. `None` for every other binding.
    word_view: Option<WordView>,
}

impl BufferBinding {
    /// Whether this binding is a storage buffer, not a uniform.
    fn is_storage(&self) -> bool {
        !self.is_uniform && self.scalar_field.is_none()
    }
}

/// The `_Inputs` field type of a captured scalar: the device lane the GPU wire
/// format assigns the capture ([`scalar_capture_wire`]). The type checker
/// refuses every capture without one, so reaching the error means an earlier
/// stage let an unsupported capture through.
fn scalar_type_to_wgsl(ty: &TypeKind) -> Result<WgslScalar, CodegenError> {
    scalar_capture_wire(ty)
        .map(|format| WgslScalar::from(format.device))
        .ok_or_else(|| {
            CodegenError::Internal(format!(
                "unsupported scalar capture type in WGSL backend: {:?}",
                ty
            ))
        })
}

fn collect_buffer_bindings(
    body: &Body,
    structs: &mut StructDeclarations,
) -> Result<Vec<BufferBinding>, CodegenError> {
    let params = kernel_params(body)?;
    let mut bindings = Vec::new();
    let mut next_index = 0u32;
    collect_storage_bindings(body, structs, &params, &mut bindings, &mut next_index)?;
    collect_uniform_bindings(&params, &mut bindings, &mut next_index)?;
    Ok(bindings)
}

/// The kernel's parameter locals `1..=arg_count` with their declarations,
/// rejecting any whose storage class a WGSL kernel cannot bind.
fn kernel_params(body: &Body) -> Result<Vec<(usize, &LocalDecl)>, CodegenError> {
    (1..=body.arg_count)
        .map(|param_idx| {
            let decl = body.local_decls.get(param_idx).ok_or_else(|| {
                CodegenError::Internal(format!(
                    "WGSL backend: local_decls length {} <= param_idx {}",
                    body.local_decls.len(),
                    param_idx
                ))
            })?;
            match decl.storage_class {
                StorageClass::GpuGlobal
                | StorageClass::StorageBuffer
                | StorageClass::UniformBuffer => Ok((param_idx, decl)),
                StorageClass::Stack
                | StorageClass::GpuShared
                | StorageClass::GpuConstant
                | StorageClass::GpuPrivate => Err(CodegenError::Internal(format!(
                    "WGSL backend: kernel parameter _{} has unsupported storage class {:?}; \
                     expected GpuGlobal/StorageBuffer/UniformBuffer",
                    param_idx, decl.storage_class
                ))),
            }
        })
        .collect()
}

/// Binds every storage-buffer parameter, in parameter order, from `next_index`.
fn collect_storage_bindings(
    body: &Body,
    structs: &mut StructDeclarations,
    params: &[(usize, &LocalDecl)],
    bindings: &mut Vec<BufferBinding>,
    next_index: &mut u32,
) -> Result<(), CodegenError> {
    let storage = params.iter().filter(|(_, decl)| {
        matches!(
            decl.storage_class,
            StorageClass::GpuGlobal | StorageClass::StorageBuffer
        )
    });
    for &(param_idx, decl) in storage {
        let read_write = body
            .signature
            .storage_read_write
            .get(param_idx - 1)
            .copied()
            .ok_or_else(|| {
                CodegenError::Internal(format!(
                    "WGSL backend: storage_read_write length {} < arg_count {}",
                    body.signature.storage_read_write.len(),
                    body.arg_count
                ))
            })?;
        let var_name = decl
            .name
            .as_deref()
            .map_or_else(|| format!("_buf{}", param_idx), source_identifier);
        bindings.push(BufferBinding {
            param_local: Local(param_idx),
            group: 0,
            index: *next_index,
            var_name,
            element_type: storage_element_scalar(body, &decl.ty.kind)?,
            element_typename: Some(storage_element_typename(
                body,
                structs,
                &decl.ty.kind,
                read_write,
            )?),
            read_write,
            is_uniform: false,
            scalar_field: None,
            word_view: word_view(body, &decl.ty.kind, read_write),
        });
        *next_index += 1;
    }
    Ok(())
}

/// The struct element of the storage buffer `buffer` holds, when its element
/// is a struct device code holds by value; `None` for a buffer of numbers or
/// vectors.
fn struct_element(body: &Body, buffer: &TypeKind) -> Option<TypeKind> {
    let element = collection_element_kind(buffer)?;
    let is_struct = matches!(
        device_aggregate(&element, body.rc_classifier.definitions()),
        Some(DeviceAggregate::Struct(_))
    );
    is_struct.then_some(element)
}

/// The element spelling the storage buffer `buffer`, bound read-write when
/// `read_write`, is declared with: the word of its word view for a struct
/// element holding a `bool` or an enum ([`word_view`]), the struct declared
/// for any other struct element, laid out by the storage rules as the host
/// lays it out, else [`declared_element_typename`].
fn storage_element_typename(
    body: &Body,
    structs: &mut StructDeclarations,
    buffer: &TypeKind,
    read_write: bool,
) -> Result<String, CodegenError> {
    if let Some(view) = word_view(body, buffer, read_write) {
        return Ok(view.element_typename().to_string());
    }
    match struct_element(body, buffer) {
        Some(element) => held_typename(body, structs, &element),
        None => declared_element_typename(buffer),
    }
}

/// How a kernel views the storage buffer `buffer`, bound read-write when
/// `read_write`, as words: `Some` for a buffer of structs holding a `bool` or
/// an enum, which no storage type declares.
fn word_view(body: &Body, buffer: &TypeKind, read_write: bool) -> Option<WordView> {
    let element = struct_element(body, buffer)?;
    let layout = buffer_element_layout(&element, body.rc_classifier.definitions())?;
    WordView::of(layout, read_write)
}

/// The scalar a storage buffer's binding records: its element's own scalar,
/// or the component of a vector element. A struct element mixes scalars and
/// is declared by its typename alone, so it records the 32-bit storage word.
fn storage_element_scalar(body: &Body, buffer: &TypeKind) -> Result<WgslScalar, CodegenError> {
    match struct_element(body, buffer) {
        Some(_) => Ok(WgslScalar::U32),
        None => buffer_element(buffer),
    }
}

/// Binds the uniform parameters after the storage buffers. A launch uniform
/// (loop bound, runtime range start), recognised by the marker lowering sets,
/// binds as its own signed `i32` uniform; every other uniform parameter is a captured
/// scalar, pooled as a field of the one `_Inputs` uniform, whose binding index
/// is reserved when the first such field is seen.
fn collect_uniform_bindings(
    params: &[(usize, &LocalDecl)],
    bindings: &mut Vec<BufferBinding>,
    next_index: &mut u32,
) -> Result<(), CodegenError> {
    let mut inputs_binding: Option<u32> = None;
    let mut scalar_field_index = 0u32;
    let uniforms = params
        .iter()
        .filter(|(_, decl)| decl.storage_class == StorageClass::UniformBuffer);
    for &(param_idx, decl) in uniforms {
        if decl.launch_uniform.is_some() {
            bindings.push(launch_uniform_binding(param_idx, decl, *next_index));
            *next_index += 1;
            continue;
        }
        let index = *inputs_binding.get_or_insert_with(|| {
            let idx = *next_index;
            *next_index += 1;
            idx
        });
        let field = format!("f{}", scalar_field_index);
        scalar_field_index += 1;
        bindings.push(scalar_capture_binding(param_idx, decl, index, field)?);
    }
    Ok(())
}

/// A launch uniform bound on its own at `index`. It is the device's signed
/// `int`, so a negative range start or end keeps its sign; the host refuses a
/// value outside `i32` rather than reinterpreting it. Its name is
/// compiler-authored and already a synthesized (`_`-prefixed) WGSL
/// identifier, so it is kept.
fn launch_uniform_binding(param_idx: usize, decl: &LocalDecl, index: u32) -> BufferBinding {
    BufferBinding {
        param_local: Local(param_idx),
        group: 0,
        index,
        var_name: decl
            .name
            .as_deref()
            .map_or_else(|| format!("_uniform{}", param_idx), str::to_owned),
        element_type: WgslScalar::I32,
        element_typename: None,
        read_write: false,
        is_uniform: true,
        scalar_field: None,
        word_view: None,
    }
}

/// A captured scalar, read as `field` of the `_Inputs` uniform bound at `index`.
fn scalar_capture_binding(
    param_idx: usize,
    decl: &LocalDecl,
    index: u32,
    field: String,
) -> Result<BufferBinding, CodegenError> {
    Ok(BufferBinding {
        param_local: Local(param_idx),
        group: 0,
        index,
        var_name: decl
            .name
            .as_deref()
            .map_or_else(|| format!("_uniform{}", param_idx), source_identifier),
        element_type: scalar_type_to_wgsl(&decl.ty.kind)?,
        element_typename: None,
        read_write: false,
        is_uniform: true,
        scalar_field: Some(field),
        word_view: None,
    })
}

/// Check if a kernel parameter is an Array of Atomic elements.
fn is_atomic_buffer_element(body: &Body, param_local: crate::mir::Local) -> bool {
    body.local_decls
        .get(param_local.0)
        .is_some_and(|decl| is_atomic_element_buffer(&decl.ty.kind))
}

/// Info about a loop header: exit block, body entry, and continue target.
#[derive(Debug, Clone)]
struct LoopInfo {
    /// The block jumped to when the loop condition is false (loop exit).
    exit: BasicBlock,
    /// The block where the loop body begins (after the header's SwitchInt).
    body_entry: BasicBlock,
    /// For for-loops: the continuing block (single latch != body_entry).
    /// For while-loops: None (header is the continue target).
    continuing: Option<BasicBlock>,
    /// The block to jump to on `continue` (either continuing block or header).
    continue_target: BasicBlock,
    /// The one block whose edge back to the header closes the loop. Every
    /// other edge into the header enters the loop from outside it.
    latch: BasicBlock,
    /// The block whose `SwitchInt` decides whether the loop runs again. It is
    /// the header itself, unless the condition short-circuits (`a and b`): then
    /// the header only tests `a`, and the test is the block the condition's
    /// branches meet at, where the combined value is tested.
    test: BasicBlock,
}

/// A frame on the loop stack, tracking where break/continue should jump.
#[derive(Debug, Clone)]
struct LoopFrame {
    exit: BasicBlock,
    continue_target: BasicBlock,
}

/// The classification of a back-edge target block.
enum HeaderClass {
    /// A single-latch `SwitchInt` header that maps to a WGSL structured loop.
    Loop(LoopInfo),
    /// A valid `SwitchInt` header reached by more than one back-edge. WGSL's
    /// single continuing block cannot represent this without a `continue`
    /// skipping the loop increment, so it is rejected with a diagnostic.
    MultiLatch,
    /// A back-edge target that is not a `SwitchInt` boolean loop header at all.
    Invalid,
}

struct BodyEmitter<'a> {
    body: &'a Body,
    bindings: &'a [BufferBinding],
    workgroup_size: [u32; 3],
    output: &'a mut String,
    /// Accumulates WGSL-line → Miri-offset spans for the emitted body.
    source_map: &'a mut Vec<WgslSourceSpan>,
    /// Byte offset in `output` up to which newlines have already been counted,
    /// and the 1-based line of the next byte to be written. Together they let
    /// `current_line` advance in O(bytes-written) instead of rescanning.
    map_scan_pos: usize,
    map_line: u32,
    indent: usize,
    /// Blocks that are loop headers (targets of back-edges).
    loop_headers: HashSet<BasicBlock>,
    /// Per-block forward reachability, precomputed once. `reachability[b.0]` is
    /// the set of blocks reachable from `b` by forward edges, never following a
    /// loop's back-edge (its header is then an endpoint). This turns the
    /// loop-test `forward_reachable`/`find_merge` queries from O(blocks²) BFS
    /// into O(1) set lookups. Indexed by `BasicBlock.0`; empty for the
    /// render-place unit tests that never emit control flow.
    reachability: Vec<HashSet<BasicBlock>>,
    /// Per-header loop info (exit, body_entry, continuing, continue_target).
    loop_info: HashMap<BasicBlock, LoopInfo>,
    /// Stack of active loop frames for break/continue resolution.
    loop_stack: Vec<LoopFrame>,
    /// For a value-returning helper function, the local holding the return
    /// value (`_0`). `None` for `@compute` kernel entry points, which return
    /// `void` and read/write storage buffers instead.
    return_local: Option<Local>,
    /// For a helper, its `out` parameters: each a `ptr<function, T>` the body
    /// reads and writes as `(*_k)`. Empty for a kernel, whose buffers bind as
    /// storage.
    out_pointers: HashSet<Local>,
    /// The bodies the module declares as device helpers, which a call names
    /// by their WGSL names; `None` where the module declares none.
    device_helpers: Option<&'a HashSet<Symbol>>,
    /// The overflow-checked arithmetic helpers this body calls.
    checked_helpers: BTreeSet<CheckedHelper>,
    /// For an entry point, the module's record of each way out of one, which
    /// this body's `return`s add to; `None` for a helper.
    fault_exits: Option<&'a mut Vec<FaultExit>>,
    /// The module's constant tables, which this body's reads declare.
    tables: &'a mut TableDeclarations,
    /// The module's structs, which this body's values of a program's own
    /// types declare.
    structs: &'a mut StructDeclarations,
    /// Each local holding nothing but one declared table, with the name of
    /// the declaration: it is declared nowhere, and a read of it reads the
    /// declaration ([`resolve_table_locals`](Self::resolve_table_locals)).
    table_locals: HashMap<Local, String>,
    /// The module's accessors of word-viewed buffers, which this body's
    /// reads and writes of their elements declare; `None` where the body is
    /// emitted outside a module.
    words: Option<&'a mut WordAccessors>,
    /// How many flags of flattened test chains this body has declared
    /// ([`Self::emit_test_chain`]), which numbers the next.
    chain_flags: usize,
}

impl<'a> BodyEmitter<'a> {
    fn new(
        body: &'a Body,
        bindings: &'a [BufferBinding],
        workgroup_size: [u32; 3],
        output: &'a mut String,
        source_map: &'a mut Vec<WgslSourceSpan>,
        tables: &'a mut TableDeclarations,
        structs: &'a mut StructDeclarations,
    ) -> Result<Self, CodegenError> {
        let (loop_headers, loop_info, invalid_headers, multi_latch_headers) =
            Self::detect_loops_and_build_info(body);

        // Reject if there are back-edges to non-SwitchInt blocks (invalid loop structure).
        if !invalid_headers.is_empty() {
            if let Some(bb) = invalid_headers.iter().min_by_key(|b| b.0) {
                return Err(CodegenError::Internal(format!(
                    "WGSL backend: back-edge to block bb{} without loop condition (SwitchInt); \
                     WGSL only supports a structured loop whose header tests an exit condition \
                     (lowered to `loop {{ if (!cond) {{ break; }} ... }}`), so a condition-less \
                     or irreducible back-edge cannot be compiled to WGSL",
                    bb.0
                )));
            }
        }

        // Reject multi-latch loops: a header reached by more than one back-edge
        // cannot map to WGSL's single-`continuing`-block loop, since a `continue`
        // would then skip a for-loop's increment. Report the lowest header.
        if let Some(bb) = multi_latch_headers.iter().min_by_key(|b| b.0) {
            return Err(CodegenError::Internal(format!(
                "WGSL backend: loop header bb{} has multiple latches (back-edges); \
                 WGSL's single continuing block cannot represent this without a \
                 `continue` skipping the loop increment, so it cannot be compiled to WGSL",
                bb.0
            )));
        }

        let reachability = Self::compute_reachability(body, &loop_info);

        let mut emitter = Self {
            body,
            bindings,
            workgroup_size,
            output,
            source_map,
            map_scan_pos: 0,
            map_line: 1,
            indent: 1,
            loop_headers,
            reachability,
            loop_info,
            loop_stack: Vec::new(),
            return_local: None,
            out_pointers: HashSet::new(),
            device_helpers: None,
            checked_helpers: BTreeSet::new(),
            fault_exits: None,
            tables,
            structs,
            table_locals: HashMap::new(),
            words: None,
            chain_flags: 0,
        };
        emitter.resolve_loop_tests();
        emitter.refuse_unresolved_loop_exits()?;
        Ok(emitter)
    }

    /// Moves each loop's test past a short-circuit condition.
    ///
    /// A `while a and b` header tests only `a`. Its false branch records the
    /// condition as false and joins `b`'s branch at the block that tests the
    /// combined value, so it can still reach the header again: it is inside
    /// the condition, not out of the loop. While the recorded exit can reach
    /// the header, the test moves to the block the two branches meet at, and
    /// the body and exit become that block's targets.
    fn resolve_loop_tests(&mut self) {
        let headers: Vec<BasicBlock> = self.loop_info.keys().copied().collect();
        for header in headers {
            let Some(mut info) = self.loop_info.get(&header).cloned() else {
                continue;
            };
            while self.forward_reachable(info.exit, header) {
                let Some(join) = self.find_merge(info.body_entry, info.exit) else {
                    break;
                };
                let Some((body_entry, exit)) = self.true_test_targets(join) else {
                    break;
                };
                if join == header {
                    break;
                }
                info.test = join;
                info.body_entry = body_entry;
                info.exit = exit;
            }
            self.loop_info.insert(header, info);
        }
    }

    /// Refuses a loop whose exit still leads back into the loop once its test
    /// is resolved: the branch taken for the test is then a branch inside the
    /// body, and emitting it as the loop's exit would silently run the wrong
    /// iterations.
    fn refuse_unresolved_loop_exits(&self) -> Result<(), CodegenError> {
        let mut headers: Vec<&BasicBlock> = self.loop_info.keys().collect();
        headers.sort_by_key(|header| header.0);
        for header in headers {
            let exit = self.loop_info[header].exit;
            if self.forward_reachable(exit, *header) {
                return Err(CodegenError::Internal(format!(
                    "WGSL backend: the exit of the loop at bb{} leads back into the loop, so its \
                     test cannot be told from a branch in its body; the loop is refused rather \
                     than compiled with the wrong exit",
                    header.0
                )));
            }
        }
        Ok(())
    }

    /// The (true, false) targets of a block ending in a boolean `SwitchInt` on
    /// `true`, the shape a loop test has.
    fn true_test_targets(&self, block: BasicBlock) -> Option<(BasicBlock, BasicBlock)> {
        let term = self.body.basic_blocks.get(block.0)?.terminator.as_ref()?;
        match &term.kind {
            TerminatorKind::SwitchInt {
                targets, otherwise, ..
            } if targets.len() == 1 && targets[0].0 == crate::mir::Discriminant::bool_true() => {
                Some((targets[0].1, *otherwise))
            }
            _ => None,
        }
    }

    /// Precompute, for every block, the set of blocks forward-reachable from it:
    /// follow terminator successors, but never a loop's back-edge, whose header
    /// is then an endpoint. Runs one BFS per block (O(blocks·(blocks+edges))
    /// once) so each later loop-test query is an O(1) set lookup instead of an
    /// O(blocks²) walk.
    fn compute_reachability(
        body: &Body,
        loop_info: &HashMap<BasicBlock, LoopInfo>,
    ) -> Vec<HashSet<BasicBlock>> {
        (0..body.basic_blocks.len())
            .map(|i| Self::reachable_from(body, loop_info, BasicBlock(i)))
            .collect()
    }

    /// Whether the edge `from → to` is the back-edge of the loop headed by
    /// `to`. A forward walk stops there, so a branch inside a loop body never
    /// reaches the code after the loop through the header. Any other edge into
    /// a header enters a loop from outside it, and the walk goes on through the
    /// loop: a loop that sits wholly inside one branch of an `if` still reaches
    /// the block after the `if`.
    fn is_back_edge(
        loop_info: &HashMap<BasicBlock, LoopInfo>,
        from: BasicBlock,
        to: BasicBlock,
    ) -> bool {
        loop_info.get(&to).is_some_and(|info| info.latch == from)
    }

    /// The forward-reachability set of a single `source`: `source` itself and
    /// every successor of a block reached from it, never following a back-edge
    /// ([`Self::is_back_edge`]).
    fn reachable_from(
        body: &Body,
        loop_info: &HashMap<BasicBlock, LoopInfo>,
        source: BasicBlock,
    ) -> HashSet<BasicBlock> {
        let mut reachable = HashSet::new();
        reachable.insert(source);

        let mut visited = HashSet::new();
        let mut queue = VecDeque::new();
        queue.push_back(source);
        visited.insert(source);

        while let Some(bb) = queue.pop_front() {
            if let Some(block) = body.basic_blocks.get(bb.0) {
                if let Some(term) = &block.terminator {
                    for succ in Self::terminator_successors(&term.kind) {
                        reachable.insert(succ);
                        if !Self::is_back_edge(loop_info, bb, succ) && visited.insert(succ) {
                            queue.push_back(succ);
                        }
                    }
                }
            }
        }
        reachable
    }

    /// The 1-based WGSL line the next byte written to `output` will land on.
    /// Advances the newline scan only over bytes appended since the last call.
    fn current_line(&mut self) -> u32 {
        let added = self.output[self.map_scan_pos..]
            .bytes()
            .filter(|&b| b == b'\n')
            .count() as u32;
        self.map_line += added;
        self.map_scan_pos = self.output.len();
        self.map_line
    }

    /// Record that the construct about to be emitted on the current WGSL line
    /// originates at `span` in the Miri source. Synthetic spans (default, no
    /// source) are skipped. Because emission may add nothing, a later construct
    /// landing on the same line overwrites the entry — so only the construct
    /// that actually starts a line survives.
    fn record(&mut self, span: Span) {
        if span == Span::default() {
            return;
        }
        let wgsl_line = self.current_line();
        match self.source_map.last_mut() {
            Some(last) if last.wgsl_line == wgsl_line => last.miri_offset = span.start,
            _ => self.source_map.push(WgslSourceSpan {
                wgsl_line,
                miri_offset: span.start,
            }),
        }
    }

    /// Emit a statement, recording its source span first so the map ties the
    /// resulting WGSL line back to the Miri source.
    fn emit_statement_mapped(&mut self, stmt: &crate::mir::Statement) -> Result<(), CodegenError> {
        self.record(stmt.span);
        self.emit_statement(&stmt.kind)
    }

    /// Detect loop headers and build per-header LoopInfo.
    /// Returns (valid_headers, loop_info, invalid_headers, multi_latch_headers).
    /// Invalid headers are back-edges to blocks that are not proper SwitchInt
    /// loop headers. Multi-latch headers are valid SwitchInt loop headers reached
    /// by more than one back-edge — unstructurable for WGSL (see below).
    fn detect_loops_and_build_info(
        body: &Body,
    ) -> (
        HashSet<BasicBlock>,
        HashMap<BasicBlock, LoopInfo>,
        HashSet<BasicBlock>,
        HashSet<BasicBlock>,
    ) {
        let mut headers = HashSet::new();
        let mut latches: HashMap<BasicBlock, HashSet<BasicBlock>> = HashMap::new();
        let mut visited = HashSet::new();
        let mut on_stack = HashSet::new();

        Self::dfs_find_back_edges(
            BasicBlock(0),
            body,
            &mut visited,
            &mut on_stack,
            &mut headers,
            &mut latches,
        );

        // Classify each back-edge target as a structured loop, an unstructurable
        // multi-latch loop, or an invalid (non-SwitchInt) header.
        let mut loop_info = HashMap::new();
        let mut multi_latch_headers = HashSet::new();
        let mut invalid_headers = HashSet::new();
        for header in &headers {
            let latch_set = latches.get(header).cloned().unwrap_or_default();
            match Self::classify_loop_header(*header, body, &latch_set) {
                HeaderClass::Loop(info) => {
                    loop_info.insert(*header, info);
                }
                HeaderClass::MultiLatch => {
                    multi_latch_headers.insert(*header);
                }
                HeaderClass::Invalid => {
                    invalid_headers.insert(*header);
                }
            }
        }

        // Keep only compilable loop headers; invalid and multi-latch headers are
        // reported separately and are not treated as loops.
        headers.retain(|h| loop_info.contains_key(h));

        (headers, loop_info, invalid_headers, multi_latch_headers)
    }

    /// Classify a back-edge target block. A header is a structured loop only if
    /// its terminator is a `SwitchInt` with a single `bool_true` target (the body
    /// entry) and it has at most one latch. A header with more than one latch is
    /// unstructurable for WGSL: its single continuing block cannot carry a
    /// for-loop's increment for more than one back-edge, so a `continue` would
    /// skip that increment. (Miri's current lowering never emits this — a
    /// `continue` routes through the one increment latch — so the multi-latch arm
    /// is a defensive guard against a future lowering change.)
    fn classify_loop_header(
        header: BasicBlock,
        body: &Body,
        latch_set: &HashSet<BasicBlock>,
    ) -> HeaderClass {
        let Some(header_block) = body.basic_blocks.get(header.0) else {
            return HeaderClass::Invalid;
        };
        let Some(term) = &header_block.terminator else {
            return HeaderClass::Invalid;
        };
        let TerminatorKind::SwitchInt {
            targets, otherwise, ..
        } = &term.kind
        else {
            return HeaderClass::Invalid;
        };
        if targets.len() != 1 || targets[0].0 != crate::mir::Discriminant::bool_true() {
            return HeaderClass::Invalid;
        }

        let body_entry = targets[0].1;
        // For a short-circuit condition this is provisional: the header's
        // `otherwise` is then still inside the condition, and
        // `resolve_loop_tests` moves the exit to the condition's real test.
        let exit = *otherwise;
        if latch_set.len() > 1 {
            return HeaderClass::MultiLatch;
        }

        // A header is a back-edge target, so it has a latch. A latch distinct
        // from the body entry is a for-loop's increment (the continuing block);
        // a latch that is the body entry makes the loop while-style, continuing
        // at the header itself.
        let Some(&latch) = latch_set.iter().next() else {
            return HeaderClass::Invalid;
        };
        let (continuing, continue_target) = if latch == body_entry {
            (None, header)
        } else {
            (Some(latch), latch)
        };

        HeaderClass::Loop(LoopInfo {
            exit,
            body_entry,
            continuing,
            continue_target,
            latch,
            test: header,
        })
    }

    /// Depth-first search for loop back-edges using an explicit worklist rather
    /// than recursion, so a pathologically deep CFG (long block chains) cannot
    /// overflow the call stack. A back-edge is an edge whose target is an
    /// ancestor still on the active DFS path (`on_stack`): its target is
    /// recorded as a loop header and its source as a latch of that header.
    ///
    /// Each `stack` frame carries a block, its ordered successors, and the index
    /// of the next successor to visit. Advancing a frame's index mirrors one
    /// iteration of the recursive successor loop; popping a frame mirrors the
    /// recursive return that clears the block from `on_stack`. Successors are
    /// taken from [`Terminator::successors`], preserving the exact
    /// Goto/SwitchInt(targets…, otherwise)/Call visit order the recursion used.
    fn dfs_find_back_edges(
        root: BasicBlock,
        body: &Body,
        visited: &mut HashSet<BasicBlock>,
        on_stack: &mut HashSet<BasicBlock>,
        headers: &mut HashSet<BasicBlock>,
        latches: &mut HashMap<BasicBlock, HashSet<BasicBlock>>,
    ) {
        if visited.contains(&root) {
            return;
        }

        let successors_of = |bb: BasicBlock| -> Vec<BasicBlock> {
            body.basic_blocks
                .get(bb.0)
                .and_then(|block| block.terminator.as_ref())
                .map(|term| term.successors())
                .unwrap_or_default()
        };

        visited.insert(root);
        on_stack.insert(root);
        let mut stack: Vec<(BasicBlock, Vec<BasicBlock>, usize)> =
            vec![(root, successors_of(root), 0)];

        while let Some(&(bb, _, _)) = stack.last() {
            let top = stack.len() - 1;
            let next = stack[top].2;
            if next < stack[top].1.len() {
                let target = stack[top].1[next];
                stack[top].2 += 1;
                if on_stack.contains(&target) {
                    // Back-edge: `target` is an active ancestor => loop header.
                    headers.insert(target);
                    latches.entry(target).or_default().insert(bb);
                } else if !visited.contains(&target) {
                    // Tree-edge: descend into `target` next (LIFO), so its whole
                    // subtree is explored and popped before `bb`'s remaining
                    // successors — identical to the recursive traversal.
                    visited.insert(target);
                    on_stack.insert(target);
                    let succs = successors_of(target);
                    stack.push((target, succs, 0));
                }
            } else {
                on_stack.remove(&bb);
                stack.pop();
            }
        }
    }

    /// Records the line about to be written as a way out of the entry point
    /// this body is, if it is one: the line of its `return;`, or, for the
    /// `return` at the end of the body that writes none, the closing brace.
    fn record_fault_exit(&mut self) {
        let (offset, indent) = (self.output.len(), self.indent);
        if let Some(exits) = self.fault_exits.as_deref_mut() {
            exits.push(FaultExit { offset, indent });
        }
    }

    fn write_indent(&mut self) -> Result<(), CodegenError> {
        for _ in 0..self.indent {
            self.output.push_str("    ");
        }
        Ok(())
    }

    fn emit_local_declarations(&mut self) -> Result<(), CodegenError> {
        // A value-returning helper accumulates its result in `_0`; declare it
        // up front so the body can assign to it before `return _0;`.
        if let Some(rl) = self.return_local {
            if let Some(decl) = self.body.local_decls.get(rl.0) {
                if !matches!(decl.ty.kind, TypeKind::Void) {
                    let (ty_name, zero_val) = self.declaration_of(&decl.ty.kind)?;
                    self.write_indent()?;
                    writeln!(
                        self.output,
                        "var {}: {} = {};",
                        local_name(rl),
                        ty_name,
                        zero_val
                    )
                    .map_err(emit_err)?;
                }
            }
        }
        let skip_until = self.body.arg_count + 1;
        for (i, decl) in self.body.local_decls.iter().enumerate() {
            if i == 0 || i < skip_until {
                continue;
            }
            if matches!(decl.ty.kind, TypeKind::Void) {
                continue;
            }
            // `shared` arrays are declared at module scope as `var<workgroup>`,
            // never as a function-local `var`.
            if decl.storage_class == StorageClass::GpuShared {
                continue;
            }
            // A local holding nothing but a declared table is read as the
            // declaration itself.
            if self.table_locals.contains_key(&Local(i)) {
                continue;
            }
            // A fixed-size `Array<T, N>` local is per-invocation scratch: declare
            // it as WGSL `var<function> _N: array<T, N>;` (zero-initialized by
            // default) and let index projections address its elements. Its
            // `Array<T, N>()` constructor call carries no allocation on the GPU —
            // `emit_call` drops it (the declaration is the storage).
            if is_fixed_array(&decl.ty.kind) {
                let array_ty = fixed_array_typename(&decl.ty.kind)?;
                self.write_indent()?;
                writeln!(
                    self.output,
                    "var<function> {}: {};",
                    local_name(Local(i)),
                    array_ty
                )
                .map_err(emit_err)?;
                continue;
            }
            let (ty_name, zero_val) = self.declaration_of(&decl.ty.kind)?;
            self.write_indent()?;
            writeln!(
                self.output,
                "var {}: {} = {};",
                local_name(Local(i)),
                ty_name,
                zero_val
            )
            .map_err(emit_err)?;
        }
        Ok(())
    }

    /// The WGSL type a local of `kind` is declared with, and the value it
    /// starts at: a value of a program's own type starts at its type's zero
    /// value, `T()`.
    fn declaration_of(&mut self, kind: &TypeKind) -> Result<(String, String), CodegenError> {
        if self.aggregate_of(kind).is_some() {
            let typename = held_typename(self.body, self.structs, kind)?;
            let zero = format!("{typename}()");
            return Ok((typename, zero));
        }
        Ok((value_typename(kind)?, self.zero_init_value(kind)?))
    }

    /// The members of `kind` when device code holds it as a value of the
    /// program's own type ([`device_aggregate`]); `None` for any other type.
    fn aggregate_of<'k>(&self, kind: &'k TypeKind) -> Option<DeviceAggregate<'k>>
    where
        'a: 'k,
    {
        device_aggregate(kind, self.body.rc_classifier.definitions())
    }

    fn binding_name(&self, local: Local) -> Option<&str> {
        self.bindings
            .iter()
            .find(|b| b.param_local == local)
            .map(|b| b.var_name.as_str())
    }

    /// The module-scope `var<workgroup>` name for a `shared` array local, or
    /// `None` if the local is not shared. Matches the name emitted by
    /// [`Emitter::emit_shared_declarations`].
    fn shared_local_name(&self, local: Local) -> Option<String> {
        let decl = self.body.local_decls.get(local.0)?;
        if decl.storage_class != StorageClass::GpuShared {
            return None;
        }
        Some(shared_local_name(decl, local))
    }

    /// Whether `local` is a storage buffer the kernel views as words.
    fn is_word_viewed(&self, local: Local) -> bool {
        (self.bindings.iter()).any(|b| b.param_local == local && b.word_view.is_some())
    }

    /// The value `place` reaches in an element of a buffer viewed as words,
    /// with the element's index rendered; `None` for a place of any other
    /// local. A word-viewed buffer is only ever reached element by element.
    fn word_place(
        &mut self,
        place: &Place,
    ) -> Result<Option<(WordPlace<'a>, String)>, CodegenError> {
        let (bindings, body) = (self.bindings, self.body);
        let Some((binding, view)) = (bindings.iter())
            .find(|b| b.param_local == place.local)
            .and_then(|b| Some((b, b.word_view.as_ref()?)))
        else {
            return Ok(None);
        };
        let unreachable = || {
            CodegenError::Internal(format!(
                "WGSL backend: {place} reaches the buffer {} viewed as words other than by \
                 one of its elements",
                binding.var_name
            ))
        };
        let [PlaceElem::Index(index, bounds), rest @ ..] = place.projection.as_slice() else {
            return Err(unreachable());
        };
        let buffer = &body
            .local_decls
            .get(place.local.0)
            .ok_or_else(unreachable)?
            .ty
            .kind;
        let element = collection_element_kind(buffer).ok_or_else(unreachable)?;
        let collection = Indexed {
            rendered: &binding.var_name,
            kind: Some(buffer),
            is_binding: true,
            word_stride: Some(view.stride()),
        };
        let index = self.render_index(*index, *bounds, &collection)?;
        let (path, kind) = element_path(body, element, rest)?;
        let word = WordPlace {
            buffer: &binding.var_name,
            view,
            path,
            kind,
        };
        Ok(Some((word, index)))
    }

    /// The read of `word` out of the element at `index`.
    fn render_word_load(
        &mut self,
        word: &WordPlace<'_>,
        index: &str,
    ) -> Result<String, CodegenError> {
        let words = self.words.as_deref_mut().ok_or_else(no_word_accessors)?;
        let name = words.load(word, self.body, self.structs)?;
        Ok(format!("{name}(u32({index}))"))
    }

    /// The write of `value` to `word` in the element at `index`.
    fn render_word_store(
        &mut self,
        word: &WordPlace<'_>,
        index: &str,
        value: &str,
    ) -> Result<String, CodegenError> {
        let words = self.words.as_deref_mut().ok_or_else(no_word_accessors)?;
        let name = words.store(word, self.body, self.structs)?;
        Ok(format!("{name}(u32({index}), {value})"))
    }

    fn get_scalar_field(&self, local: Local) -> Option<&str> {
        self.bindings
            .iter()
            .find(|b| b.param_local == local)
            .and_then(|b| b.scalar_field.as_deref())
    }

    fn emit_blocks(&mut self) -> Result<(), CodegenError> {
        let mut visited = HashSet::new();
        self.emit_from(BasicBlock(0), None, &mut visited)
    }

    /// Emits MIR basic blocks starting at `start`, following `Goto` chains
    /// linearly, structurizing a `SwitchInt` terminator into a WGSL `if`
    /// statement or `if` chain ([`Self::emit_switch`]), and structurizing
    /// loops.
    /// Stops when reaching `stop` (if any) or a `Return`. The branches of an
    /// `if`/`else` that meet nowhere also run only to `stop`: at most one of
    /// them falls through, and the code there follows the enclosing construct,
    /// which the caller emits once, outside this `if`.
    fn emit_from(
        &mut self,
        start: BasicBlock,
        stop: Option<BasicBlock>,
        visited: &mut HashSet<BasicBlock>,
    ) -> Result<(), CodegenError> {
        self.emit_walk(start, stop, None, visited)
    }

    /// [`Self::emit_from`], returning as well on reaching `pause`, before
    /// emitting it. Unlike `stop`, `pause` does not bound where the branches
    /// on the way meet: the walk emits them as the walk to `stop` would.
    fn emit_walk(
        &mut self,
        start: BasicBlock,
        stop: Option<BasicBlock>,
        pause: Option<BasicBlock>,
        visited: &mut HashSet<BasicBlock>,
    ) -> Result<(), CodegenError> {
        let mut cur = start;
        loop {
            if Some(cur) == stop || Some(cur) == pause {
                return Ok(());
            }
            // Arriving at the innermost loop's continue target or exit any way
            // other than as the stop block (as the merge point of a branch
            // nested in the body) leaves the iteration exactly as a `Goto` to
            // it does; following the block would re-enter the loop's header.
            if let Some(jump) = self.loop_jump_to(cur) {
                self.write_indent()?;
                writeln!(self.output, "{jump}").map_err(emit_err)?;
                return Ok(());
            }

            // A block already emitted on this path, a loop header included,
            // means a merge was misjudged: its own loop's back-edge ends at
            // the walk's stop or continue target above, never here.
            if !visited.insert(cur) {
                return Err(Self::emitted_block_reached(start, cur));
            }
            // If this is a loop header encountered via forward edge, emit it as a loop.
            if self.loop_headers.contains(&cur) {
                self.emit_loop(cur, visited)?;
                // After the loop, set cur to the exit and continue.
                cur = self.loop_info_or_err(cur)?.exit;
                continue;
            }

            let block = self.body.basic_blocks.get(cur.0).ok_or_else(|| {
                CodegenError::Internal(format!("WGSL backend: block bb{} out of bounds", cur.0))
            })?;
            for stmt in &block.statements {
                self.emit_statement_mapped(stmt)?;
            }
            let term = block.terminator.as_ref().ok_or_else(|| {
                CodegenError::Internal(format!("WGSL backend: block bb{} has no terminator", cur.0))
            })?;
            // Map the control-flow line (an `if`, `return`, `break`/`continue`,
            // or call) back to the terminator's Miri source span.
            self.record(term.span);
            match &term.kind {
                TerminatorKind::Return => {
                    self.record_fault_exit();
                    if let Some(rl) = self.return_local {
                        // A value-returning helper always returns its `_0` slot.
                        self.write_indent()?;
                        writeln!(self.output, "return {};", local_name(rl)).map_err(emit_err)?;
                    } else if !self.loop_stack.is_empty() || self.indent > 1 {
                        // Early return inside a loop/if requires explicit `return;`.
                        self.write_indent()?;
                        writeln!(self.output, "return;").map_err(emit_err)?;
                    }
                    return Ok(());
                }
                TerminatorKind::Unreachable => {
                    self.write_indent()?;
                    writeln!(self.output, "// unreachable").map_err(emit_err)?;
                    return Ok(());
                }
                TerminatorKind::Goto { target } => {
                    // A jump to the stop block ends this stretch; the top of
                    // the walk turns a jump to the innermost loop's exit or
                    // continue target into `break` or `continue`.
                    if Some(*target) == stop {
                        return Ok(());
                    }
                    cur = *target;
                }
                TerminatorKind::SwitchInt { .. } => match self.emit_switch(cur, stop, visited)? {
                    Some(next) => cur = next,
                    // No block the arms all fall through to: each ran to
                    // `stop` or left, and the walk ends here.
                    None => return Ok(()),
                },
                TerminatorKind::Call {
                    func,
                    args,
                    arg_modes,
                    destination,
                    target,
                    ..
                } => {
                    self.emit_call(func, args, arg_modes, destination)?;
                    if let Some(target) = target {
                        cur = *target;
                    } else {
                        return Ok(());
                    }
                }
                TerminatorKind::GpuLaunch { .. } | TerminatorKind::VirtualCall { .. } => {
                    return Err(CodegenError::Internal(format!(
                        "WGSL backend: terminator {:?} not yet supported",
                        term.kind
                    )));
                }
            }
        }
    }

    /// The error for a walk from `start` that arrives at `block`, already
    /// emitted, which is neither where the walk stops nor a jump out of the
    /// innermost loop. Every branch of an `if` runs to the merge block its
    /// caller stops at, so the arrival means the merge was misjudged, and
    /// returning there would silently drop the statements after the `if` from
    /// this branch.
    fn emitted_block_reached(start: BasicBlock, block: BasicBlock) -> CodegenError {
        CodegenError::Internal(format!(
            "WGSL backend: the walk from bb{} reached bb{}, which is already emitted and is \
             neither the block it stops at nor a loop's exit or continue target; the branch \
             holding it would skip the code after its `if`",
            start.0, block.0
        ))
    }

    /// Emits the switch ending `block`, which the walk has emitted up to its
    /// terminator, and returns the block the walk goes on at: `None` when no
    /// block follows the arms.
    ///
    /// A switch heading a chain of more than [`CHAIN_ARMS`] tests, each
    /// reached when the one before fails, emits the tests one after another
    /// ([`Self::emit_test_chain`]); any other emits its cases
    /// ([`Self::emit_cases`]).
    fn emit_switch(
        &mut self,
        block: BasicBlock,
        stop: Option<BasicBlock>,
        visited: &mut HashSet<BasicBlock>,
    ) -> Result<Option<BasicBlock>, CodegenError> {
        let switch = self.switch_of(block).ok_or_else(|| {
            CodegenError::Internal(format!(
                "WGSL backend: block bb{} ends in no switch",
                block.0
            ))
        })?;
        match self.test_chain(block, stop, visited) {
            Some(chain) if chain.links.len() >= CHAIN_ARMS => {
                self.emit_test_chain(switch, &chain, stop, visited)
            }
            Some(_) | None => self.emit_cases(switch, stop, visited, DefaultArm::Walk),
        }
    }

    /// Emits `switch`, which jumps to the block of the case its operand
    /// equals among its targets, else to its `otherwise`, and returns the
    /// block the walk goes on at: `None` when no block follows the arms.
    ///
    /// The switch becomes an `if` chain, one condition per target block, not
    /// a WGSL `switch`: a `break` in a `switch` case would leave the case
    /// rather than the enclosing loop the structurizer means it to leave,
    /// and a `switch` takes neither a `bool` nor a 64-bit selector. A switch
    /// with no target is a jump to `otherwise`. The default is the arm
    /// [`Self::switch_arms`] names, and emits what `default_arm` says. A
    /// switch of more than [`CHAIN_ARMS`] target blocks halves its cases
    /// instead ([`Self::emit_switch_tree`]).
    fn emit_cases(
        &mut self,
        switch: Switch<'_>,
        stop: Option<BasicBlock>,
        visited: &mut HashSet<BasicBlock>,
        default_arm: DefaultArm<'_>,
    ) -> Result<Option<BasicBlock>, CodegenError> {
        let (arms, default) = self.switch_arms(switch);
        let discr = switch.discr;
        if arms.len() > CHAIN_ARMS {
            return self.emit_switch_tree(discr, &arms, default, stop, visited, default_arm);
        }
        let arms = self.arm_conditions(discr, &arms)?;
        match arms.as_slice() {
            [] => Ok(Some(default)),
            [(cond, then_bb)] => {
                self.emit_branch(cond, *then_bb, default, stop, visited, default_arm)
            }
            _ => self.emit_if_chain(&arms, default, stop, visited, default_arm),
        }
    }

    /// The arms of `switch` as they are emitted, each a block and the cases
    /// leading to it, and its default: `otherwise`, unless that is a bare
    /// `unreachable` block (the targets cover every value, as `true:` and
    /// `false:` do), when the last arm takes its place.
    fn switch_arms(
        &self,
        switch: Switch<'_>,
    ) -> (Vec<(BasicBlock, Vec<Discriminant>)>, BasicBlock) {
        let otherwise = switch.otherwise;
        let mut arms = case_arms(
            switch
                .targets
                .iter()
                .copied()
                .filter(|(_, target)| *target != otherwise),
        );
        let mut default = otherwise;
        if self.is_bare_unreachable(default) {
            if let Some((last, _)) = arms.pop() {
                default = last;
            }
        }
        (arms, default)
    }

    /// The switch ending `block`, if one does.
    fn switch_of(&self, block: BasicBlock) -> Option<Switch<'a>> {
        let body: &'a Body = self.body;
        let term = body.basic_blocks.get(block.0)?.terminator.as_ref()?;
        match &term.kind {
            TerminatorKind::SwitchInt {
                discr,
                targets,
                otherwise,
            } => Some(Switch {
                discr,
                targets,
                otherwise: *otherwise,
            }),
            TerminatorKind::Goto { .. }
            | TerminatorKind::Return
            | TerminatorKind::Unreachable
            | TerminatorKind::Call { .. }
            | TerminatorKind::GpuLaunch { .. }
            | TerminatorKind::VirtualCall { .. } => None,
        }
    }

    /// The chain of tests the switch ending `first` heads ([`TestChain`]),
    /// in a walk stopping at `stop` that has emitted `visited`; `None` when
    /// the switch cannot fail into a further test ([`Self::chained_test`]).
    fn test_chain(
        &self,
        first: BasicBlock,
        stop: Option<BasicBlock>,
        visited: &HashSet<BasicBlock>,
    ) -> Option<TestChain> {
        let (merge, mut default) = self.chained_test(first, stop)?;
        let walk_stop = merge.or(stop);
        let mut passed = HashSet::new();
        let mut links = Vec::new();
        while let Some((test, next)) =
            self.next_chain_test(default, merge, walk_stop, visited, &mut passed)
        {
            links.push(ChainLink {
                entry: default,
                test,
            });
            default = next;
        }
        Some(TestChain {
            merge,
            links,
            default,
        })
    }

    /// Where the arms of the switch ending `block` meet, in a walk stopping
    /// at `stop`, and its default, when the switch can fail into a further
    /// test: it has an arm, its default is its `otherwise` (no arm stands in
    /// for an `unreachable` one), and the arms do not meet at the default.
    fn chained_test(
        &self,
        block: BasicBlock,
        stop: Option<BasicBlock>,
    ) -> Option<(Option<BasicBlock>, BasicBlock)> {
        let switch = self.switch_of(block)?;
        let (arms, default) = self.switch_arms(switch);
        if arms.is_empty() || default != switch.otherwise {
            return None;
        }
        let merge = self.branch_merge(&switch_blocks(&arms, default), stop);
        (merge != Some(default)).then_some((merge, default))
    }

    /// The next test of a chain whose arms meet at `merge`, and its default:
    /// the first block ending in a switch whose arms go on to `merge` too
    /// ([`Self::chain_test_default`]) on the walk from `entry`, the default
    /// of the test before, to `stop`. The walk to it goes on through a jump,
    /// a call and a branch whose arms meet before the chain's (the `and` of
    /// a guard), as [`Self::emit_from`] does, passing no block it may not
    /// ([`Self::ends_chain_scan`]) and none the scan passed before
    /// (`passed`); `None` once it cannot.
    fn next_chain_test(
        &self,
        entry: BasicBlock,
        merge: Option<BasicBlock>,
        stop: Option<BasicBlock>,
        visited: &HashSet<BasicBlock>,
        passed: &mut HashSet<BasicBlock>,
    ) -> Option<(BasicBlock, BasicBlock)> {
        let mut cur = entry;
        loop {
            if self.ends_chain_scan(cur, stop, visited) || !passed.insert(cur) {
                return None;
            }
            let term = self.body.basic_blocks.get(cur.0)?.terminator.as_ref()?;
            cur = match &term.kind {
                TerminatorKind::Goto { target }
                | TerminatorKind::Call {
                    target: Some(target),
                    ..
                } => *target,
                TerminatorKind::SwitchInt { .. } => {
                    if let Some(default) = self.chain_test_default(cur, merge, stop) {
                        return Some((cur, default));
                    }
                    self.switch_continuation(cur, merge, stop)?
                }
                TerminatorKind::Call { target: None, .. }
                | TerminatorKind::Return
                | TerminatorKind::Unreachable
                | TerminatorKind::GpuLaunch { .. }
                | TerminatorKind::VirtualCall { .. } => return None,
            };
        }
    }

    /// Whether the scan for a chain's next test stops at `block`: the walk's
    /// `stop`, the innermost loop's exit or continue target (where the walk
    /// leaves the iteration), a loop header, or a block already emitted.
    fn ends_chain_scan(
        &self,
        block: BasicBlock,
        stop: Option<BasicBlock>,
        visited: &HashSet<BasicBlock>,
    ) -> bool {
        Some(block) == stop
            || self.loop_jump_to(block).is_some()
            || self.loop_headers.contains(&block)
            || visited.contains(&block)
    }

    /// The default of the switch ending `block`, when it is a test of the
    /// chain whose arms meet at `merge`: it can fail into a further test
    /// ([`Self::chained_test`]) and its arms go on to `merge`
    /// ([`Self::goes_on_to`]).
    fn chain_test_default(
        &self,
        block: BasicBlock,
        merge: Option<BasicBlock>,
        stop: Option<BasicBlock>,
    ) -> Option<BasicBlock> {
        let (test_merge, default) = self.chained_test(block, stop)?;
        self.goes_on_to(test_merge, merge).then_some(default)
    }

    /// Whether arms meeting at `inner` go on to `merge` with nothing on the
    /// way: `inner` is `merge`, or reaches it through blocks holding nothing
    /// but a jump, as the end of an `if` written in an `else` reaches the
    /// end of the outer `if`. Neither is `None` unless both are.
    fn goes_on_to(&self, inner: Option<BasicBlock>, merge: Option<BasicBlock>) -> bool {
        let (Some(mut cur), Some(merge)) = (inner, merge) else {
            return inner == merge;
        };
        let mut seen = HashSet::new();
        while cur != merge {
            if self.loop_jump_to(cur).is_some()
                || self.loop_headers.contains(&cur)
                || !seen.insert(cur)
            {
                return false;
            }
            let Some(block) = self.body.basic_blocks.get(cur.0) else {
                return false;
            };
            let Some(TerminatorKind::Goto { target }) = block.terminator.as_ref().map(|t| &t.kind)
            else {
                return false;
            };
            if !block.statements.is_empty() {
                return false;
            }
            cur = *target;
        }
        true
    }

    /// The block a walk stopping at `stop` goes on at after the switch
    /// ending `block`, when that is neither nowhere nor the chain's `merge`:
    /// its default for a switch with no arm, else the block its arms meet
    /// at.
    fn switch_continuation(
        &self,
        block: BasicBlock,
        merge: Option<BasicBlock>,
        stop: Option<BasicBlock>,
    ) -> Option<BasicBlock> {
        let (arms, default) = self.switch_arms(self.switch_of(block)?);
        if arms.is_empty() {
            return Some(default);
        }
        self.branch_merge(&switch_blocks(&arms, default), stop)
            .filter(|&inner| Some(inner) != merge)
    }

    /// Emits `chain`, headed by `head`, the switch whose block the walk has
    /// emitted up to its terminator, as tests that follow one another, and
    /// returns the block the arms meet at.
    ///
    /// Each test sits in the `else` of the one before when the walk emits
    /// them as they come, one level deeper per test, and a device compiler
    /// bounds how deep a shader nests (naga refuses one past 127 levels,
    /// Metal past 256). Here each test's default sets a flag instead of
    /// running the next test, and the next test, with the walk to it, runs
    /// after the switch under `if (flag)`, which clears the flag first:
    ///
    /// ```text
    /// var _chain0: bool = false;
    /// if (c0) { A0 } else { _chain0 = true; }
    /// if (_chain0) { _chain0 = false; …; if (c1) { A1 } else { _chain0 = true; } }
    /// if (_chain0) { D }
    /// ```
    ///
    /// The flag is set exactly when every test so far has failed, so each
    /// test and its walk run exactly when they would in the `else`, and the
    /// last default when every test fails. An arm that leaves (`break`,
    /// `continue`, `return`) leaves as it would nested, since no WGSL
    /// construct is added that a `break` or `continue` could bind to, and
    /// an arm that falls through to the meeting point (or to `stop`, where
    /// the arms meet nowhere) skips every later `if` with the flag clear; a
    /// test whose arms meet at a block of their own goes on from there to
    /// the chain's meeting point through empty blocks alone, which emit
    /// nothing.
    /// Each arm walks from what was emitted on the path to its test, as in
    /// the `else`. Where the arms meet nowhere and the walk has no stop, no
    /// arm falls through, so the last default runs unguarded, and a helper
    /// returning a value still ends in a `return`.
    fn emit_test_chain(
        &mut self,
        head: Switch<'_>,
        chain: &TestChain,
        stop: Option<BasicBlock>,
        visited: &mut HashSet<BasicBlock>,
    ) -> Result<Option<BasicBlock>, CodegenError> {
        let flag = format!("_chain{}", self.chain_flags);
        self.chain_flags += 1;
        self.write_indent()?;
        writeln!(self.output, "var {flag}: bool = false;").map_err(emit_err)?;
        let mut path = visited.clone();
        self.emit_chain_cases(head, stop, &flag, &path, visited)?;
        let walk_stop = chain.merge.or(stop);
        for link in &chain.links {
            self.open_flagged(&flag, true)?;
            self.emit_walk(link.entry, walk_stop, Some(link.test), &mut path)?;
            let switch = self.emit_test_block(link.test, &mut path)?;
            self.emit_chain_cases(switch, walk_stop, &flag, &path, visited)?;
            self.close_block()?;
        }
        if walk_stop.is_some() {
            self.open_flagged(&flag, false)?;
        }
        self.emit_from(chain.default, walk_stop, &mut path)?;
        if walk_stop.is_some() {
            self.close_block()?;
        }
        visited.extend(path);
        Ok(chain.merge)
    }

    /// Emits the cases of `switch`, a test of the chain flagged by `flag`,
    /// in a walk stopping at `stop`: each arm walks from a copy of `path`,
    /// what was emitted on the way to the test, and what the arms emit
    /// joins `visited`.
    fn emit_chain_cases(
        &mut self,
        switch: Switch<'_>,
        stop: Option<BasicBlock>,
        flag: &str,
        path: &HashSet<BasicBlock>,
        visited: &mut HashSet<BasicBlock>,
    ) -> Result<(), CodegenError> {
        let mut arms_visited = path.clone();
        self.emit_cases(switch, stop, &mut arms_visited, DefaultArm::Flag(flag))?;
        visited.extend(arms_visited);
        Ok(())
    }

    /// Opens `if (flag) {`, the block running the rest of a test chain,
    /// clearing the flag first when `clears` is set.
    fn open_flagged(&mut self, flag: &str, clears: bool) -> Result<(), CodegenError> {
        self.write_indent()?;
        writeln!(self.output, "if ({flag}) {{").map_err(emit_err)?;
        self.indent += 1;
        if clears {
            self.write_indent()?;
            writeln!(self.output, "{flag} = false;").map_err(emit_err)?;
        }
        Ok(())
    }

    /// Closes the block [`Self::open_flagged`] opened.
    fn close_block(&mut self) -> Result<(), CodegenError> {
        self.indent -= 1;
        self.write_indent()?;
        writeln!(self.output, "}}").map_err(emit_err)
    }

    /// Emits the statements of `test`, a block of a test chain, which joins
    /// `path`, and returns the switch ending it.
    fn emit_test_block(
        &mut self,
        test: BasicBlock,
        path: &mut HashSet<BasicBlock>,
    ) -> Result<Switch<'a>, CodegenError> {
        if !path.insert(test) {
            return Err(Self::emitted_block_reached(test, test));
        }
        let body: &'a Body = self.body;
        let block = body.basic_blocks.get(test.0).ok_or_else(|| {
            CodegenError::Internal(format!("WGSL backend: block bb{} out of bounds", test.0))
        })?;
        for stmt in &block.statements {
            self.emit_statement_mapped(stmt)?;
        }
        if let Some(term) = &block.terminator {
            self.record(term.span);
        }
        self.switch_of(test).ok_or_else(|| {
            CodegenError::Internal(format!(
                "WGSL backend: the test chain's block bb{} ends in no switch",
                test.0
            ))
        })
    }

    /// The condition and block of each of `arms`, a block and the cases
    /// leading to it. The cases of one block (the literals of `1 | 2:`) are
    /// one condition, any of them.
    fn arm_conditions(
        &mut self,
        discr: &Operand,
        arms: &[(BasicBlock, Vec<Discriminant>)],
    ) -> Result<Vec<(String, BasicBlock)>, CodegenError> {
        arms.iter()
            .map(|(block, cases)| {
                let conditions = cases
                    .iter()
                    .map(|&case| self.case_condition(discr, case))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok((any_condition(conditions), *block))
            })
            .collect()
    }

    /// Emits the switch on `discr` over `arms` (each a block and the cases
    /// leading to it, none `default`'s) as a tree of `if`s halving the cases
    /// in the order of their values, and returns the block the arms meet at
    /// ([`Self::branch_merge`]).
    ///
    /// An `if` chain nests one block per arm, as a device compiler reads an
    /// `else if`, and Metal refuses a shader nested past 256 levels, so a
    /// chain of a few hundred arms builds and then fails when its pipeline is
    /// created. Halving nests as deep as the logarithm of the case count,
    /// plus one chain of at most [`CHAIN_ARMS`] arms where the halves end.
    /// The cases are distinct values, so exactly the arm whose case equals
    /// `discr` runs, or `default` when none does, as in the chain.
    fn emit_switch_tree(
        &mut self,
        discr: &Operand,
        arms: &[(BasicBlock, Vec<Discriminant>)],
        default: BasicBlock,
        stop: Option<BasicBlock>,
        visited: &mut HashSet<BasicBlock>,
        default_arm: DefaultArm<'_>,
    ) -> Result<Option<BasicBlock>, CodegenError> {
        let mut cases = Vec::new();
        for (block, block_cases) in arms {
            for &case in block_cases {
                cases.push((self.case_integer(discr, case)?.0, case, *block));
            }
        }
        cases.sort_by_key(|&(value, ..)| value);
        let blocks = switch_blocks(arms, default);
        let join = self.chain_join(&blocks, (default, default_arm), stop, visited);
        self.emit_case_range(discr, &cases, &join, visited)?;
        Ok(join.merge)
    }

    /// Emits the arms of `cases`, a stretch of a switch's cases in the order
    /// of their values, each with its value and block. A stretch leading to
    /// at most [`CHAIN_ARMS`] blocks is an `if` chain; a longer one tests
    /// whether `discr` is below the value its second half starts at and
    /// emits each half on its side.
    fn emit_case_range(
        &mut self,
        discr: &Operand,
        cases: &[(i128, Discriminant, BasicBlock)],
        join: &ChainJoin<'_>,
        visited: &mut HashSet<BasicBlock>,
    ) -> Result<(), CodegenError> {
        let arms = case_arms(cases.iter().map(|&(_, case, block)| (case, block)));
        if arms.len() <= CHAIN_ARMS {
            let arms = self.arm_conditions(discr, &arms)?;
            return self.emit_chain_arms(&arms, join, visited);
        }
        // More blocks than `CHAIN_ARMS` means more cases than one, so both
        // halves hold a case.
        let (lower, upper) = cases.split_at(cases.len() / 2);
        let Some(&(_, pivot, _)) = upper.first() else {
            return Err(CodegenError::Internal(
                "WGSL backend: a switch stretch of several blocks has no case".to_string(),
            ));
        };
        let test = format!(
            "{} < {}",
            self.render_operand(discr)?,
            self.case_literal(discr, pivot)?
        );
        self.write_indent()?;
        writeln!(self.output, "if ({test}) {{").map_err(emit_err)?;
        self.indent += 1;
        self.emit_case_range(discr, lower, join, visited)?;
        self.indent -= 1;
        self.write_indent()?;
        writeln!(self.output, "}} else {{").map_err(emit_err)?;
        self.indent += 1;
        self.emit_case_range(discr, upper, join, visited)?;
        self.indent -= 1;
        self.write_indent()?;
        writeln!(self.output, "}}").map_err(emit_err)?;
        Ok(())
    }

    /// Whether `block` holds nothing but an `unreachable` terminator.
    fn is_bare_unreachable(&self, block: BasicBlock) -> bool {
        self.body.basic_blocks.get(block.0).is_some_and(|data| {
            data.statements.is_empty()
                && matches!(
                    data.terminator.as_ref().map(|term| &term.kind),
                    Some(TerminatorKind::Unreachable)
                )
        })
    }

    /// Emits `if (c1) { … } else if (c2) { … } else { … }` over `arms`, each
    /// a condition and the block it leads to, with `default` taking what no
    /// condition holds for, and returns the block the arms meet at
    /// ([`Self::branch_merge`]). Each arm runs to the meeting point, or to
    /// `stop` when there is none, with its own record of what the path to it
    /// has emitted, so a block several arms reach (the next arm a failing
    /// guard goes on to) is emitted in each. The `else` is left out when
    /// `default` is the meeting point and walked there.
    fn emit_if_chain(
        &mut self,
        arms: &[(String, BasicBlock)],
        default: BasicBlock,
        stop: Option<BasicBlock>,
        visited: &mut HashSet<BasicBlock>,
        default_arm: DefaultArm<'_>,
    ) -> Result<Option<BasicBlock>, CodegenError> {
        let blocks: Vec<BasicBlock> = arms
            .iter()
            .map(|(_, block)| *block)
            .chain([default])
            .collect();
        let join = self.chain_join(&blocks, (default, default_arm), stop, visited);
        self.emit_chain_arms(arms, &join, visited)?;
        Ok(join.merge)
    }

    /// Where the arms of a switch over `blocks` (its default last) meet
    /// and stop, inside a walk that stops at `stop` and has emitted
    /// `visited` before the switch; `default` is the default block and what
    /// its arm emits.
    fn chain_join<'f>(
        &self,
        blocks: &[BasicBlock],
        (default, default_arm): (BasicBlock, DefaultArm<'f>),
        stop: Option<BasicBlock>,
        visited: &HashSet<BasicBlock>,
    ) -> ChainJoin<'f> {
        let merge = self.branch_merge(blocks, stop);
        ChainJoin {
            default,
            default_arm,
            merge,
            arm_stop: merge.or(stop),
            entry: visited.clone(),
        }
    }

    /// Emits `if (c1) { … } else if (c2) { … } else { … }` over `arms`, each
    /// a condition and the block it leads to, with `join.default` taking what
    /// no condition holds for; the `else` is left out when the default is
    /// where the arms meet and walked there.
    fn emit_chain_arms(
        &mut self,
        arms: &[(String, BasicBlock)],
        join: &ChainJoin<'_>,
        visited: &mut HashSet<BasicBlock>,
    ) -> Result<(), CodegenError> {
        let mut opener = "if";
        for (cond, block) in arms {
            self.write_indent()?;
            writeln!(self.output, "{opener} ({cond}) {{").map_err(emit_err)?;
            opener = "} else if";
            self.emit_arm(*block, join.arm_stop, &join.entry, visited)?;
        }
        match join.default_arm {
            DefaultArm::Walk if join.merge == Some(join.default) => {}
            DefaultArm::Walk => {
                self.write_indent()?;
                writeln!(self.output, "}} else {{").map_err(emit_err)?;
                self.emit_arm(join.default, join.arm_stop, &join.entry, visited)?;
            }
            DefaultArm::Flag(flag) => self.emit_flag_else(flag)?,
        }
        self.write_indent()?;
        writeln!(self.output, "}}").map_err(emit_err)?;
        Ok(())
    }

    /// Emits one arm of an `if` chain, one level in: the walk from `block`
    /// to `stop`, starting from `entry`, what was emitted before the chain.
    /// What the arm emits joins `visited`.
    fn emit_arm(
        &mut self,
        block: BasicBlock,
        stop: Option<BasicBlock>,
        entry: &HashSet<BasicBlock>,
        visited: &mut HashSet<BasicBlock>,
    ) -> Result<(), CodegenError> {
        self.indent += 1;
        let mut arm_visited = entry.clone();
        self.emit_from(block, stop, &mut arm_visited)?;
        visited.extend(arm_visited);
        self.indent -= 1;
        Ok(())
    }

    /// Emits a two-way branch on `cond` as a WGSL `if`, and returns the block
    /// its arms meet at ([`Self::branch_merge`]), where the walk goes on.
    ///
    /// When the `otherwise` block is that meeting point the branch is a plain
    /// `if`. Otherwise each arm runs to the meeting point, or to `stop` when
    /// there is none. A block both arms reach before the meeting point (the
    /// arm a failing `match` guard goes on to, which the switch reaches too)
    /// is emitted in each arm that reaches it: each arm walks with its own
    /// record of what the path to it has emitted. A `default_arm` setting a
    /// flag replaces the walk of the `otherwise` block.
    fn emit_branch(
        &mut self,
        cond: &str,
        then_bb: BasicBlock,
        otherwise_bb: BasicBlock,
        stop: Option<BasicBlock>,
        visited: &mut HashSet<BasicBlock>,
        default_arm: DefaultArm<'_>,
    ) -> Result<Option<BasicBlock>, CodegenError> {
        let merge = self.branch_merge(&[then_bb, otherwise_bb], stop);
        let branch_stop = merge.or(stop);
        self.write_indent()?;
        writeln!(self.output, "if ({cond}) {{").map_err(emit_err)?;
        self.indent += 1;
        match default_arm {
            DefaultArm::Walk if merge == Some(otherwise_bb) => {
                self.emit_from(then_bb, merge, visited)?;
            }
            DefaultArm::Walk => {
                let mut otherwise_visited = visited.clone();
                self.emit_from(then_bb, branch_stop, visited)?;
                self.indent -= 1;
                self.write_indent()?;
                writeln!(self.output, "}} else {{").map_err(emit_err)?;
                self.indent += 1;
                self.emit_from(otherwise_bb, branch_stop, &mut otherwise_visited)?;
                visited.extend(otherwise_visited);
            }
            DefaultArm::Flag(flag) => {
                self.emit_from(then_bb, branch_stop, visited)?;
                self.indent -= 1;
                self.emit_flag_else(flag)?;
                self.indent += 1;
            }
        }
        self.indent -= 1;
        self.write_indent()?;
        writeln!(self.output, "}}").map_err(emit_err)?;
        Ok(merge)
    }

    /// Emits the `else` of an `if` chain as setting `flag`, at the chain's
    /// own level: what no condition of the chain holds for goes on to the
    /// test after it ([`Self::emit_test_chain`]).
    fn emit_flag_else(&mut self, flag: &str) -> Result<(), CodegenError> {
        self.write_indent()?;
        writeln!(self.output, "}} else {{").map_err(emit_err)?;
        self.indent += 1;
        self.write_indent()?;
        writeln!(self.output, "{flag} = true;").map_err(emit_err)?;
        self.indent -= 1;
        Ok(())
    }

    /// The block the branch's `arms` (its `then` first, its `else` last)
    /// meet at: the nearest block, breadth-first from the first arm, that
    /// every arm reaches and that every path from any arm into the code after
    /// it passes through ([`Self::is_meeting_point`]). Being reachable from
    /// each is not enough: when a `match` guard's false path joins the next
    /// arm, the literal test's `then` reaches its `otherwise` on some paths
    /// only, and the arms meet at the end of the `match`. `None` when the
    /// arms share no block in the region, each running to `stop` or leaving
    /// it.
    fn branch_merge(&self, arms: &[BasicBlock], stop: Option<BasicBlock>) -> Option<BasicBlock> {
        let (first, rest) = arms.split_first()?;
        let from_rest: Vec<HashSet<BasicBlock>> = rest
            .iter()
            .map(|&arm| self.region_blocks(arm, None, stop).into_iter().collect())
            .collect();
        self.region_blocks(*first, None, stop)
            .into_iter()
            .filter(|block| from_rest.iter().all(|region| region.contains(block)))
            .find(|&block| self.is_meeting_point(block, arms, stop))
    }

    /// Whether no path from any of `arms` reaches a block after `merge`
    /// without passing through `merge`: what follows it is then emitted once,
    /// after the `if`, and runs for every thread that falls out of any arm.
    fn is_meeting_point(
        &self,
        merge: BasicBlock,
        arms: &[BasicBlock],
        stop: Option<BasicBlock>,
    ) -> bool {
        let after: HashSet<BasicBlock> = self
            .region_blocks(merge, None, stop)
            .into_iter()
            .filter(|&block| block != merge)
            .collect();
        arms.iter().all(|&arm| {
            self.region_blocks(arm, Some(merge), stop)
                .iter()
                .all(|block| !after.contains(block))
        })
    }

    /// The blocks reachable from `start` inside the region being emitted, in
    /// breadth-first order: never along a loop's back-edge, never past `stop`
    /// (which is listed) or `avoid` (which is not), and never into the
    /// innermost loop's exit or continue target, where a walk leaves the
    /// iteration ([`Self::loop_jump_to`]) instead of emitting the block.
    fn region_blocks(
        &self,
        start: BasicBlock,
        avoid: Option<BasicBlock>,
        stop: Option<BasicBlock>,
    ) -> Vec<BasicBlock> {
        let mut seen = HashSet::from([start]);
        let mut queue = VecDeque::from([start]);
        let mut order = Vec::new();
        while let Some(block) = queue.pop_front() {
            if Some(block) == avoid || self.loop_jump_to(block).is_some() {
                continue;
            }
            order.push(block);
            if Some(block) == stop {
                continue;
            }
            let Some(term) = self
                .body
                .basic_blocks
                .get(block.0)
                .and_then(|data| data.terminator.as_ref())
            else {
                continue;
            };
            for succ in Self::terminator_successors(&term.kind) {
                if !Self::is_back_edge(&self.loop_info, block, succ) && seen.insert(succ) {
                    queue.push_back(succ);
                }
            }
        }
        order
    }

    /// The statement that leaves the current iteration of the innermost loop
    /// when emission reaches `block`: `break;` at its exit, `continue;` at its
    /// continue target, `None` anywhere else.
    fn loop_jump_to(&self, block: BasicBlock) -> Option<&'static str> {
        let frame = self.loop_stack.last()?;
        if block == frame.exit {
            Some("break;")
        } else if block == frame.continue_target {
            Some("continue;")
        } else {
            None
        }
    }

    /// Check if `target` is forward-reachable from `source` without following a loop's back-edge.
    /// Returns true if a path exists from source to target following only forward edges.
    /// Backed by the reachability sets precomputed in [`Self::compute_reachability`];
    /// a `source` outside the block range (no precomputed set) is reachable only to itself.
    fn forward_reachable(&self, source: BasicBlock, target: BasicBlock) -> bool {
        match self.reachability.get(source.0) {
            Some(set) => set.contains(&target),
            None => source == target,
        }
    }

    /// Find the nearest block reachable from BOTH `a` and `b` by forward edges,
    /// never following a loop's back-edge.
    /// Returns None if no common reachable block exists (both paths diverge/return).
    fn find_merge(&self, a: BasicBlock, b: BasicBlock) -> Option<BasicBlock> {
        let mut visited_a = HashSet::new();
        let mut queue_a = VecDeque::new();
        queue_a.push_back(a);
        visited_a.insert(a);

        while let Some(bb) = queue_a.pop_front() {
            if self.forward_reachable(b, bb) {
                return Some(bb);
            }
            if let Some(block) = self.body.basic_blocks.get(bb.0) {
                if let Some(term) = &block.terminator {
                    let successors = Self::terminator_successors(&term.kind);
                    for succ in successors {
                        if !Self::is_back_edge(&self.loop_info, bb, succ) && visited_a.insert(succ)
                        {
                            queue_a.push_back(succ);
                        }
                    }
                }
            }
        }
        None
    }

    /// Extract successor blocks from a terminator.
    fn terminator_successors(term: &TerminatorKind) -> Vec<BasicBlock> {
        match term {
            TerminatorKind::Return => vec![],
            TerminatorKind::Unreachable => vec![],
            TerminatorKind::Goto { target } => vec![*target],
            TerminatorKind::SwitchInt {
                targets, otherwise, ..
            } => {
                let mut succs = targets.iter().map(|(_, bb)| *bb).collect::<Vec<_>>();
                succs.push(*otherwise);
                succs
            }
            TerminatorKind::Call { target, .. }
            | TerminatorKind::GpuLaunch { target, .. }
            | TerminatorKind::VirtualCall { target, .. } => target.iter().copied().collect(),
        }
    }

    /// Look up the [`LoopInfo`] recorded for a loop `header`, erroring if none
    /// exists. Every block retained in `loop_headers` has a matching entry (both
    /// are populated together in `detect_loops_and_build_info`), so a miss can
    /// only mean an internal invariant break — reported with the header named.
    fn loop_info_or_err(&self, header: BasicBlock) -> Result<&LoopInfo, CodegenError> {
        self.loop_info.get(&header).ok_or_else(|| {
            CodegenError::Internal(format!(
                "WGSL backend: loop header bb{} missing LoopInfo",
                header.0
            ))
        })
    }

    /// Emit a loop starting at `header`.
    fn emit_loop(
        &mut self,
        header: BasicBlock,
        visited: &mut HashSet<BasicBlock>,
    ) -> Result<(), CodegenError> {
        let loop_info = self.loop_info_or_err(header)?.clone();

        self.write_indent()?;
        writeln!(self.output, "loop {{").map_err(emit_err)?;
        self.indent += 1;

        // Push the loop frame.
        self.loop_stack.push(LoopFrame {
            exit: loop_info.exit,
            continue_target: loop_info.continue_target,
        });

        // Emit the condition check at the header.
        let header_block = self.body.basic_blocks.get(header.0).ok_or_else(|| {
            CodegenError::Internal(format!("WGSL backend: block bb{} out of bounds", header.0))
        })?;

        // Emit header block statements (compute the loop condition).
        for stmt in &header_block.statements {
            self.emit_statement_mapped(stmt)?;
        }

        if loop_info.test != header {
            self.emit_short_circuit_test(header, loop_info.test, visited)?;
        } else if let Some(term) = &header_block.terminator {
            if let TerminatorKind::SwitchInt {
                discr,
                targets,
                otherwise: _,
            } = &term.kind
            {
                if targets.len() == 1 && targets[0].0 == crate::mir::Discriminant::bool_true() {
                    let cond_str = self.render_operand(discr)?;
                    self.record(term.span);
                    self.write_indent()?;
                    writeln!(self.output, "if (!(bool({}))) {{ break; }}", cond_str)
                        .map_err(emit_err)?;
                } else {
                    return Err(CodegenError::Internal(format!(
                        "WGSL backend: loop header bb{} has unexpected terminator shape",
                        header.0
                    )));
                }
            } else {
                return Err(CodegenError::Internal(format!(
                    "WGSL backend: loop header bb{} is not a SwitchInt",
                    header.0
                )));
            }
        }

        // Emit the body. For a for-loop, stop at the continuing block (latch).
        // For a while-loop, stop at the header (back-edge).
        let body_stop = loop_info.continuing.or(Some(header));
        self.emit_from(loop_info.body_entry, body_stop, visited)?;

        // If this is a for-loop, emit the continuing block.
        if let Some(continuing) = loop_info.continuing {
            self.write_indent()?;
            writeln!(self.output, "continuing {{").map_err(emit_err)?;
            self.indent += 1;

            // Emit statements only from the continuing block, not the terminator (which is Goto header).
            if let Some(cont_block) = self.body.basic_blocks.get(continuing.0) {
                for stmt in &cont_block.statements {
                    self.emit_statement_mapped(stmt)?;
                }
            }

            self.indent -= 1;
            self.write_indent()?;
            writeln!(self.output, "}}").map_err(emit_err)?;
        }

        self.loop_stack.pop();

        self.indent -= 1;
        self.write_indent()?;
        writeln!(self.output, "}}").map_err(emit_err)?;

        Ok(())
    }

    /// Emit a short-circuit loop condition: the header's branch as an `if` whose
    /// arms run to the block testing the combined value, that block's
    /// statements, and a `break` when its test is false.
    fn emit_short_circuit_test(
        &mut self,
        header: BasicBlock,
        test: BasicBlock,
        visited: &mut HashSet<BasicBlock>,
    ) -> Result<(), CodegenError> {
        let header_term = self
            .body
            .basic_blocks
            .get(header.0)
            .and_then(|block| block.terminator.as_ref())
            .ok_or_else(|| {
                CodegenError::Internal(format!(
                    "WGSL backend: loop header bb{} has no terminator",
                    header.0
                ))
            })?;
        let TerminatorKind::SwitchInt {
            discr,
            targets,
            otherwise,
        } = &header_term.kind
        else {
            return Err(CodegenError::Internal(format!(
                "WGSL backend: loop header bb{} is not a SwitchInt",
                header.0
            )));
        };
        let (then_bb, else_bb) = (targets[0].1, *otherwise);
        let cond = self.render_operand(discr)?;
        self.record(header_term.span);
        self.write_indent()?;
        writeln!(self.output, "if (bool({})) {{", cond).map_err(emit_err)?;
        self.indent += 1;
        self.emit_from(then_bb, Some(test), visited)?;
        self.indent -= 1;
        self.write_indent()?;
        writeln!(self.output, "}} else {{").map_err(emit_err)?;
        self.indent += 1;
        self.emit_from(else_bb, Some(test), visited)?;
        self.indent -= 1;
        self.write_indent()?;
        writeln!(self.output, "}}").map_err(emit_err)?;

        visited.insert(test);
        let test_block = self.body.basic_blocks.get(test.0).ok_or_else(|| {
            CodegenError::Internal(format!("WGSL backend: block bb{} out of bounds", test.0))
        })?;
        for stmt in &test_block.statements {
            self.emit_statement_mapped(stmt)?;
        }
        let Some(term) = &test_block.terminator else {
            return Err(CodegenError::Internal(format!(
                "WGSL backend: loop test bb{} has no terminator",
                test.0
            )));
        };
        let TerminatorKind::SwitchInt { discr, .. } = &term.kind else {
            return Err(CodegenError::Internal(format!(
                "WGSL backend: loop test bb{} is not a SwitchInt",
                test.0
            )));
        };
        let cond = self.render_operand(discr)?;
        self.record(term.span);
        self.write_indent()?;
        writeln!(self.output, "if (!(bool({}))) {{ break; }}", cond).map_err(emit_err)?;
        Ok(())
    }

    /// Emit a function call: `_dest = func_name(args);`, or the bare call
    /// when the callee returns nothing.
    fn emit_call(
        &mut self,
        func: &Operand,
        args: &[Operand],
        arg_modes: &[ArgMode],
        destination: &Place,
    ) -> Result<(), CodegenError> {
        // An `Array<T, N>()` constructor targeting a function-scope array local
        // has no WGSL form of its own: there is no `miri_rt_array_new(...)` to
        // call, and the hoisted `var<function>` declaration already supplies
        // zero-initialized storage. That declaration is initialized once at
        // function entry, though, so a constructor reached on more than one pass
        // must re-zero the storage itself. Emit an explicit `_dest = array<T,
        // N>()` at the statement position, which places it inside the loop body
        // and runs it every iteration. Outside a loop the entry initialization
        // already holds and the assignment would be a redundant N-element store
        // on every invocation, so the call is dropped as before.
        if self.is_local_array_construction(destination) {
            if self.loop_stack.is_empty() {
                return Ok(());
            }
            let decl = self.body.local_decls.get(destination.local.0).ok_or_else(|| {
                CodegenError::Internal(format!(
                    "WGSL backend: array constructor destination {} has no local declaration in body",
                    destination.local
                ))
            })?;
            let array_ty = fixed_array_typename(&decl.ty.kind)?;
            self.write_indent()?;
            let dest_str = self.render_place(destination)?;
            writeln!(self.output, "{} = {}();", dest_str, array_ty).map_err(emit_err)?;
            return Ok(());
        }

        let func_name = match func {
            Operand::Function(function) => self.callee_name(&function.symbol),
            Operand::Constant(_) => {
                return Err(CodegenError::Internal(
                    "WGSL backend: a call's callee is a constant, not a function".to_string(),
                ));
            }
            Operand::Copy(_) | Operand::Move(_) => {
                return Err(CodegenError::Internal(
                    "WGSL backend: call with non-constant func".to_string(),
                ));
            }
        };

        // The implicit CPU reference-counting `allocator` argument has no GPU counterpart,
        // and a buffer is read by its binding in the copy compiled for it; the helper
        // signature drops the matching param, so drop the argument too.
        let mut arg_strs = Vec::with_capacity(args.len());
        for (position, arg) in args.iter().enumerate() {
            if self.is_allocator_operand(arg) || self.is_storage_binding_operand(arg) {
                continue;
            }
            arg_strs.push(match arg_mode(arg_modes, position) {
                ArgMode::Out => self.render_out_argument(arg)?,
                ArgMode::Borrowed | ArgMode::Owned | ArgMode::Donated => {
                    self.render_operand(arg)?
                }
            });
        }
        let args_str = arg_strs.join(", ");

        self.write_indent()?;
        if self.is_void_place(destination) {
            writeln!(self.output, "{}({});", func_name, args_str).map_err(emit_err)
        } else if let Some((word, index)) = self.word_place(destination)? {
            let call = format!("{func_name}({args_str})");
            let store = self.render_word_store(&word, &index, &call)?;
            writeln!(self.output, "{store};").map_err(emit_err)
        } else {
            let dest_str = self.render_place(destination)?;
            writeln!(self.output, "{} = {}({});", dest_str, func_name, args_str).map_err(emit_err)
        }
    }

    /// The address a call hands an `out` parameter: always a whole
    /// function-variable temp, which lowering copied the named place into
    /// before the call and stores back after it. A WGSL pointer parameter
    /// reaches only a function variable, so any other operand is a lowering
    /// defect.
    fn render_out_argument(&self, arg: &Operand) -> Result<String, CodegenError> {
        let temp = match arg {
            Operand::Copy(place) | Operand::Move(place) => place,
            Operand::Constant(_) | Operand::Function(_) => {
                return Err(CodegenError::Internal(format!(
                    "WGSL backend: an `out` argument is not a place: {arg:?}"
                )));
            }
        };
        if !temp.projection.is_empty() || !self.is_function_variable(temp.local) {
            return Err(CodegenError::Internal(format!(
                "WGSL backend: the `out` argument {temp} is not a whole function variable; \
                 device code copies the place into a temp and hands over the temp"
            )));
        }
        Ok(format!("&{}", local_name(temp.local)))
    }

    /// Whether `local` is a variable of the function's own: no parameter, no
    /// buffer binding and no `shared` array.
    fn is_function_variable(&self, local: Local) -> bool {
        self.binding_name(local).is_none()
            && self.shared_local_name(local).is_none()
            && !self.out_pointers.contains(&local)
            && local.0 > self.body.arg_count
    }

    /// Whether `place` is a `void`-typed local: the throwaway destination of
    /// a call returning nothing, which WGSL has no value for.
    fn is_void_place(&self, place: &Place) -> bool {
        place.projection.is_empty()
            && self
                .body
                .local_decls
                .get(place.local.0)
                .is_some_and(|d| matches!(d.ty.kind, TypeKind::Void))
    }

    /// The name a call to `symbol` is spelled with: the name the device body
    /// it runs as is declared under.
    fn callee_name(&self, symbol: &Symbol) -> String {
        let no_helpers = HashSet::new();
        spelled_name(
            self.device_helpers.unwrap_or(&no_helpers),
            symbol,
            ExecutionModel::GpuDevice,
        )
    }

    /// True when `dest` names a whole function-scope fixed-size array local —
    /// the destination of an `Array<T, N>()` constructor. Such a local is
    /// declared as `var<function> ...: array<T, N>;`, so its allocating call is
    /// dropped. Excludes storage-buffer bindings and `shared` workgroup arrays,
    /// whose element writes flow through index projections instead.
    fn is_local_array_construction(&self, dest: &Place) -> bool {
        if !dest.projection.is_empty() {
            return false;
        }
        if self.binding_name(dest.local).is_some() || self.shared_local_name(dest.local).is_some() {
            return false;
        }
        self.body
            .local_decls
            .get(dest.local.0)
            .is_some_and(|decl| is_fixed_array(&decl.ty.kind))
    }

    /// True when the operand reads a storage binding whole: a buffer, which
    /// no WGSL call passes.
    fn is_storage_binding_operand(&self, op: &Operand) -> bool {
        op.bare_local().is_some_and(|local| {
            (self.bindings.iter())
                .any(|binding| binding.param_local == local && binding.is_storage())
        })
    }

    /// True when the operand reads the body's allocator, which is part of the
    /// CPU ABI and must not appear in a GPU call.
    fn is_allocator_operand(&self, op: &Operand) -> bool {
        match op {
            Operand::Copy(place) | Operand::Move(place) => {
                place.projection.is_empty() && self.body.signature.allocator == Some(place.local)
            }
            Operand::Constant(_) | Operand::Function(_) => false,
        }
    }

    /// Emit a statement.
    fn emit_statement(&mut self, kind: &StatementKind) -> Result<(), CodegenError> {
        match kind {
            StatementKind::Assign(place, rvalue) | StatementKind::Reassign(place, rvalue) => {
                // A workgroup barrier is a void side-effecting intrinsic: emit the
                // bare statement form, never an assignment into its throwaway temp.
                if matches!(rvalue, Rvalue::GpuIntrinsic(GpuIntrinsic::SyncThreads)) {
                    self.write_indent()?;
                    return writeln!(self.output, "workgroupBarrier();").map_err(emit_err);
                }
                // A `void`-typed destination is a discarded statement result (e.g.
                // the temp an expression-statement materializes a void call into).
                // WGSL has no void values, so the assignment has nothing to emit.
                if self
                    .body
                    .local_decls
                    .get(place.local.0)
                    .is_some_and(|d| matches!(d.ty.kind, TypeKind::Void))
                {
                    return Ok(());
                }
                // A local holding nothing but a declared table is the
                // declaration, so reading the table into it does nothing.
                if place.projection.is_empty() && self.table_locals.contains_key(&place.local) {
                    return Ok(());
                }
                self.write_indent()?;
                let rhs = self.render_assigned_value(place, rvalue)?;
                if let Some((word, index)) = self.word_place(place)? {
                    let store = self.render_word_store(&word, &index, &rhs)?;
                    writeln!(self.output, "{store};").map_err(emit_err)
                } else if self.is_atomic_buffer_element_write(place) {
                    // Wrap bare writes to atomic buffer elements with atomicStore
                    let rendered = self.render_place(place)?;
                    writeln!(self.output, "atomicStore(&{}, {});", rendered, rhs).map_err(emit_err)
                } else {
                    let lhs = self.render_place(place)?;
                    writeln!(self.output, "{} = {};", lhs, rhs).map_err(emit_err)
                }
            }
            StatementKind::StorageLive(_)
            | StatementKind::StorageDead(_, _)
            | StatementKind::IncRef(_)
            | StatementKind::DecRef(_)
            | StatementKind::Dealloc(_)
            | StatementKind::Nop
            | StatementKind::ReadHeader(_) => Ok(()),
        }
    }

    /// The WGSL value `rvalue` assigns to `place`: a call to its checked
    /// helper for integer arithmetic that can overflow the stored type,
    /// otherwise the plain rendering at the stored width.
    fn render_assigned_value(
        &mut self,
        place: &Place,
        rvalue: &Rvalue,
    ) -> Result<String, CodegenError> {
        if let Some(call) = self.checked_call(place, rvalue) {
            return self.render_checked(call);
        }
        if let Rvalue::Aggregate(crate::mir::AggregateKind::Array, elements) = rvalue {
            return self.render_array(place, elements);
        }
        if let Rvalue::ConstantTable(table) = rvalue {
            return self.read_table(place, table).map(TableRead::into_value);
        }
        let rhs = self.render_rvalue(rvalue)?;
        let rhs = self.coerce_intrinsic_to_dest(place, rvalue, rhs);
        Ok(self.wrap_to_stored_width(place, rvalue, rhs))
    }

    /// The fixed-size array `place` holds, built from `elements` and spelled
    /// with its WGSL type, so a table of constants is a constant expression.
    fn render_array(
        &mut self,
        place: &Place,
        elements: &[Operand],
    ) -> Result<String, CodegenError> {
        let kind = self.array_local_kind(place)?;
        let rendered = (elements.iter())
            .map(|element| self.render_operand(element))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(format!(
            "{}({})",
            fixed_array_typename(&kind)?,
            rendered.join(", ")
        ))
    }

    /// A read of the constant table `table` into `place`: the name of the
    /// module-scope constant declaring it, or, when the table calls a helper,
    /// which no constant expression may, the array built where it is read.
    fn read_table(
        &mut self,
        place: &Place,
        table: &ConstantTable,
    ) -> Result<TableRead, CodegenError> {
        let mut called = BTreeSet::new();
        let built = self.render_table(place, table, &mut called)?;
        if called.is_empty() {
            return Ok(TableRead::Declared(self.tables.name_of(built)));
        }
        self.checked_helpers.append(&mut called);
        Ok(TableRead::Built(built))
    }

    /// The constant table `table` read into `place`, spelled as the array
    /// built from its leaves: each scalar rendered at the element type of the
    /// local it is read into, which the narrowing pass keeps in agreement with
    /// the table's type. A helper a leaf calls is recorded in `called`.
    fn render_table(
        &self,
        place: &Place,
        table: &ConstantTable,
        called: &mut BTreeSet<CheckedHelper>,
    ) -> Result<String, CodegenError> {
        let kind = self.array_local_kind(place)?;
        let element = kind.sequence_element_kind().ok_or_else(|| {
            CodegenError::Internal(format!(
                "WGSL backend: a constant table is read into `{kind}`, which holds no elements"
            ))
        })?;
        let rendered = (table.elements.iter())
            .map(|leaf| render_table_leaf(leaf, element, called))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(format!(
            "{}({})",
            fixed_array_typename(&kind)?,
            rendered.join(", ")
        ))
    }

    /// Finds each local of the body holding nothing but one declared table
    /// ([`table_holders`]), so it is read as that declaration. A local the
    /// body receives, binds or shares is never one, and neither is a local
    /// read two different tables or a table built where it is read.
    fn resolve_table_locals(&mut self) -> Result<(), CodegenError> {
        for (local, tables) in table_holders(self.body) {
            if !self.is_function_variable(local) {
                continue;
            }
            if let Some(name) = self.sole_declaration(local, &tables)? {
                self.table_locals.insert(local, name);
            }
        }
        Ok(())
    }

    /// The one declaration every table of `tables`, each read into `local`,
    /// is; `None` when they are two, or one is built where it is read.
    fn sole_declaration(
        &mut self,
        local: Local,
        tables: &[Rc<ConstantTable>],
    ) -> Result<Option<String>, CodegenError> {
        let place = Place::new(local);
        let mut sole: Option<String> = None;
        for table in tables {
            let TableRead::Declared(name) = self.read_table(&place, table)? else {
                return Ok(None);
            };
            if sole.as_ref().is_some_and(|seen| *seen != name) {
                return Ok(None);
            }
            sole = Some(name);
        }
        Ok(sole)
    }

    /// The type of the array local `place` is, as stored.
    fn array_local_kind(&self, place: &Place) -> Result<TypeKind, CodegenError> {
        self.stored_kind(place).map(Cow::into_owned).ok_or_else(|| {
            CodegenError::Internal(
                "WGSL backend: an array value is built only into an array local".to_string(),
            )
        })
    }

    /// The checked helper call `rvalue` computes through when it is integer
    /// arithmetic that can overflow the type it is computed at. Compiler-
    /// generated device math is spelled with the wrapping intrinsics instead,
    /// so every operator reaching here is the program's.
    fn checked_call<'r>(&self, place: &Place, rvalue: &'r Rvalue) -> Option<CheckedCall<'r>> {
        let (arith, operands) = match rvalue {
            Rvalue::BinaryOp(op, lhs, rhs) => {
                let arith = CheckedArith::of_binop(*op)?;
                if arith.always_fits_with_divisor(rhs) {
                    return None;
                }
                (arith, vec![&**lhs, &**rhs])
            }
            Rvalue::UnaryOp(UnOp::Neg, value) => (CheckedArith::Neg, vec![&**value]),
            Rvalue::MathIntrinsic(MathIntrinsic::Abs, args) if args.len() == 1 => {
                (CheckedArith::Abs, vec![&args[0]])
            }
            Rvalue::Cast(value, target) => return self.checked_cast(place, value, &target.kind),
            Rvalue::UnaryOp(UnOp::Not | UnOp::BitwiseNot | UnOp::Await, _)
            | Rvalue::Use(_)
            | Rvalue::Ref(_)
            | Rvalue::Len(_)
            | Rvalue::SameClass(..)
            | Rvalue::GpuIntrinsic(_)
            | Rvalue::MathIntrinsic(..)
            | Rvalue::AtomicOp { .. }
            | Rvalue::Aggregate(..)
            | Rvalue::ConstantTable(_) => return None,
        };
        let helper = CheckedHelper::new(arith, self.computed_lane(place, &operands)?)?;
        Some(CheckedCall { helper, operands })
    }

    /// The checked helper call a cast of `value` to `target`, assigned to
    /// `dest`, converts through: every float converted to an integer
    /// ([`CheckedHelper::float_cast`]), and an integer whose result may not
    /// fit the lane the device holds `target` in
    /// ([`CheckedHelper::wide_cast`]). An integer constant is judged where it
    /// is written, so only an integer read while the kernel runs is checked,
    /// and lowering's own widening of a term of the thread index, which the
    /// loop judges elsewhere
    /// ([`crate::mir::LocalDecl::is_thread_index_widening`]), is not.
    fn checked_cast<'r>(
        &self,
        dest: &Place,
        value: &'r Operand,
        target: &TypeKind,
    ) -> Option<CheckedCall<'r>> {
        if let Some(from) = self.held_float(value) {
            return Some(CheckedCall {
                helper: CheckedHelper::float_cast(from, target)?,
                operands: vec![value],
            });
        }
        let (Operand::Copy(place) | Operand::Move(place)) = value else {
            return None;
        };
        let is_thread_index_widening = dest.projection.is_empty()
            && (self.body.local_decls.get(dest.local.0))
                .is_some_and(|decl| decl.is_thread_index_widening);
        if is_thread_index_widening {
            return None;
        }
        let helper = CheckedHelper::wide_cast(self.held_lane(place)?, target)?;
        Some(CheckedCall {
            helper,
            operands: vec![value],
        })
    }

    /// The integer lane the value at `place` is held in: that of its stored
    /// type (an `Atomic<T>` element's `T`), or of its vector's components for
    /// a component of a vector.
    fn held_lane(&self, place: &Place) -> Option<IntLane> {
        if let Some(kind) = self.stored_kind(place) {
            return IntLane::of(atomic_inner_kind(&kind).unwrap_or(&kind));
        }
        IntLane::of_component(self.vector_component(place)?)
    }

    /// The float lane `value` is held in: that of a constant's type, of the
    /// stored type of the place it reads, or of its vector's components for a
    /// component of a vector. `None` for a value that is no float.
    fn held_float(&self, value: &Operand) -> Option<FloatLane> {
        let place = match value {
            Operand::Constant(constant) => return FloatLane::of(device_scalar(&constant.ty.kind)?),
            Operand::Copy(place) | Operand::Move(place) => place,
            Operand::Function(_) => return None,
        };
        let scalar = match self.stored_kind(place) {
            Some(kind) => device_scalar(&kind)?,
            None => match self.vector_component(place)? {
                DeviceComponent::Number(scalar) => scalar,
                DeviceComponent::Bool => return None,
            },
        };
        FloatLane::of(scalar)
    }

    /// The component a field of a vector at `place` is, or `None` when
    /// `place` is no field of a vector.
    fn vector_component(&self, place: &Place) -> Option<DeviceComponent> {
        let (PlaceElem::Field(_), base) = place.projection.split_last()? else {
            return None;
        };
        let vector = Place {
            local: place.local,
            projection: base.to_vec(),
        };
        let (_, component) = device_vector(&*self.stored_kind(&vector)?)?;
        Some(component)
    }

    /// The integer lane `operands` are computed in: the type of the first
    /// operand stored in a local or buffer element, else of a constant
    /// operand, else of the destination `place`. `None` for a non-integer.
    fn computed_lane(&self, place: &Place, operands: &[&Operand]) -> Option<IntLane> {
        let stored = operands.iter().find_map(|operand| match operand {
            Operand::Copy(stored) | Operand::Move(stored) => self.stored_kind(stored),
            Operand::Constant(_) | Operand::Function(_) => None,
        });
        if let Some(kind) = stored {
            return IntLane::of(&kind);
        }
        let constant = operands.iter().find_map(|operand| match operand {
            Operand::Constant(constant) => Some(&constant.ty.kind),
            Operand::Copy(_) | Operand::Move(_) | Operand::Function(_) => None,
        });
        match constant {
            Some(kind) => IntLane::of(kind),
            None => IntLane::of(&*self.stored_kind(place)?),
        }
    }

    /// The call to `call`'s helper over its operands, recording that the
    /// module must define the helper.
    fn render_checked(&mut self, call: CheckedCall<'_>) -> Result<String, CodegenError> {
        let rendered = call
            .operands
            .into_iter()
            .map(|operand| self.render_operand(operand))
            .collect::<Result<Vec<_>, _>>()?;
        self.checked_helpers.insert(call.helper);
        Ok(format!("{}({})", call.helper.name(), rendered.join(", ")))
    }

    /// Coerces a kernel dimension-intrinsic read to the destination scalar
    /// width. The WGSL thread/block builtins are `vec3<u32>`, but their MIR
    /// destination local is `Int` (i32), so a bare assignment is a width
    /// mismatch naga rejects. When the rvalue is a value-producing dim read and
    /// the destination is a non-projected `Int` local, wrap it in `i32(...)`.
    fn coerce_intrinsic_to_dest(&self, place: &Place, rvalue: &Rvalue, rhs: String) -> String {
        let is_dim_read = matches!(
            rvalue,
            Rvalue::GpuIntrinsic(
                GpuIntrinsic::ThreadIdx(_)
                    | GpuIntrinsic::BlockIdx(_)
                    | GpuIntrinsic::BlockDim(_)
                    | GpuIntrinsic::GridDim(_)
                    | GpuIntrinsic::GlobalIdx(_)
                    | GpuIntrinsic::WarpSize
                    | GpuIntrinsic::LaneId,
            )
        );
        if !is_dim_read || !place.projection.is_empty() {
            return rhs;
        }
        let dest_is_int = self
            .body
            .local_decls
            .get(place.local.0)
            .is_some_and(|decl| matches!(decl.ty.kind, TypeKind::Int));
        if dest_is_int {
            format!("i32({})", rhs)
        } else {
            rhs
        }
    }

    /// Brings a freshly computed 8- or 16-bit integer back to its own width.
    ///
    /// The device computes it in a full 32-bit lane, so a wrapping operation
    /// or a narrowing cast would otherwise carry bits past the width into a
    /// later division or comparison.
    /// `extractBits` keeps the low bits and sign-extends them for a signed
    /// lane (zero-extends for an unsigned one), and — unlike a shift pair —
    /// cannot overflow when naga folds it over a constant. A float converted
    /// to an integer never reaches here: its helper saturates at the width
    /// ([`Self::checked_cast`]).
    fn wrap_to_stored_width(&self, place: &Place, rvalue: &Rvalue, rhs: String) -> String {
        if !computes_new_value(rvalue) {
            return rhs;
        }
        match self.stored_sub_lane_bits(place) {
            Some(bits) => narrow_expr(&rhs, bits),
            None => rhs,
        }
    }

    /// The sub-lane width of the integer stored at `place` — a scalar local or
    /// a buffer element — or `None` when it fills its lane.
    fn stored_sub_lane_bits(&self, place: &Place) -> Option<u32> {
        sub_lane_bits(&*self.stored_kind(place)?)
    }

    /// The type of the value stored at `place` — a local, an element of a
    /// buffer or array, or a member of a struct or tuple the device holds,
    /// reached through any chain of those — or `None` for a vector's
    /// component, an enum's discriminant and any other projection.
    fn stored_kind(&self, place: &Place) -> Option<Cow<'_, TypeKind>> {
        let declared = &self.body.local_decls.get(place.local.0)?.ty.kind;
        let mut reached = Cow::Borrowed(declared);
        for elem in &place.projection {
            reached = Cow::Owned(match elem {
                PlaceElem::Index(_, _) => collection_element_kind(&reached)?,
                PlaceElem::Field(index) => match self.field_of(&reached, *index) {
                    Field::Member(_, member) => member,
                    Field::Swizzle(_) | Field::Discriminant | Field::Positional => return None,
                },
                PlaceElem::Deref | PlaceElem::VariantField { .. } => return None,
            });
        }
        Some(reached)
    }

    fn render_place(&mut self, place: &Place) -> Result<String, CodegenError> {
        let mut rendered = if let Some(field) = self.get_scalar_field(place.local) {
            let base = format!("_inputs.{}", field);
            // Wrap bool scalar field reads with bool(...) to coerce u32 → bool
            if place.projection.is_empty() {
                if let Some(decl) = self.body.local_decls.get(place.local.0) {
                    if matches!(decl.ty.kind, TypeKind::Boolean) {
                        format!("bool({})", base)
                    } else {
                        base
                    }
                } else {
                    base
                }
            } else {
                base
            }
        } else if let Some(name) = self.binding_name(place.local) {
            if self.is_word_viewed(place.local) {
                return Err(CodegenError::Internal(format!(
                    "WGSL backend: the buffer {name} is viewed as words, so {place} is read and \
                     written through its accessors, never named as a place"
                )));
            }
            name.to_string()
        } else if let Some(name) = self.shared_local_name(place.local) {
            name
        } else if self.out_pointers.contains(&place.local) {
            format!("(*{})", local_name(place.local))
        } else if let Some(name) = self.table_locals.get(&place.local) {
            name.clone()
        } else {
            local_name(place.local)
        };
        // The type the projection has reached so far: a field is named by the
        // type it is read off, so `v[i].x` asks the element's vector type, not
        // the buffer's.
        let mut reached = self
            .body
            .local_decls
            .get(place.local.0)
            .map(|decl| decl.ty.kind.clone());
        for (position, elem) in place.projection.iter().enumerate() {
            match elem {
                PlaceElem::Field(idx) => {
                    let field = reached.as_ref().map(|kind| self.field_of(kind, *idx));
                    reached = None;
                    match field {
                        Some(Field::Swizzle(swizzle)) => {
                            write!(rendered, ".{}", swizzle).map_err(emit_err)?;
                        }
                        Some(Field::Member(name, member)) => {
                            write!(rendered, ".{}", name).map_err(emit_err)?;
                            reached = Some(member);
                        }
                        Some(Field::Discriminant) => {}
                        Some(Field::Positional) | None => {
                            write!(rendered, ".{}", idx).map_err(emit_err)?;
                        }
                    }
                }
                PlaceElem::Index(local, bounds) => {
                    let collection = Indexed {
                        rendered: &rendered,
                        kind: reached.as_ref(),
                        is_binding: position == 0 && self.binding_name(place.local).is_some(),
                        word_stride: None,
                    };
                    let index = self.render_index(*local, *bounds, &collection)?;
                    write!(rendered, "[{}]", index).map_err(emit_err)?;
                    reached = reached.as_ref().and_then(collection_element_kind);
                }
                PlaceElem::Deref | PlaceElem::VariantField { .. } => {
                    return Err(CodegenError::Internal(format!(
                        "WGSL backend: the projection {elem:?} is not supported"
                    )));
                }
            }
        }
        Ok(rendered)
    }

    /// How field `index` of a value of `kind` is read: a vector's component,
    /// a member of a struct or tuple the device holds, with its type, or an
    /// enum's discriminant, which is the value itself.
    fn field_of(&self, kind: &TypeKind, index: usize) -> Field {
        if let Some(swizzle) = vector_swizzle(kind, index) {
            return Field::Swizzle(swizzle);
        }
        match self.aggregate_of(kind) {
            Some(DeviceAggregate::Enum) => Field::Discriminant,
            Some(aggregate) => match (
                member_name(&aggregate, index),
                member_kind(&aggregate, index),
            ) {
                (Some(name), Some(member)) => Field::Member(name, member.clone()),
                (None, _) | (_, None) => Field::Positional,
            },
            None => Field::Positional,
        }
    }

    /// The WGSL index expression for `index` into `collection`: narrowed to
    /// the device's 32-bit index lane, and, unless `bounds` proves it in
    /// range, passed through the check that records an index outside the
    /// collection's length in the fault word.
    fn render_index(
        &mut self,
        index: Local,
        bounds: Bounds,
        collection: &Indexed<'_>,
    ) -> Result<String, CodegenError> {
        let index_kind = self.body.local_decls.get(index.0).map(|decl| &decl.ty.kind);
        let name = local_name(index);
        let narrowed = match index_kind.map(GpuIndexNarrowing::from_index_kind) {
            Some(GpuIndexNarrowing::Identity) => format!("i32({})", name),
            Some(GpuIndexNarrowing::None) | None => name,
        };
        match bounds {
            Bounds::Proven => Ok(narrowed),
            Bounds::Checked => {
                let lane = index_kind.and_then(IntLane::of).ok_or_else(|| {
                    CodegenError::Internal(format!(
                        "WGSL backend: the index {} of {} is not an integer",
                        local_name(index),
                        collection.rendered
                    ))
                })?;
                let length = collection.length()?;
                let helper = CheckedHelper::index(lane);
                self.checked_helpers.insert(helper);
                Ok(format!("{}({}, {})", helper.name(), narrowed, length))
            }
        }
    }

    fn render_operand(&mut self, op: &Operand) -> Result<String, CodegenError> {
        match op {
            Operand::Move(place) | Operand::Copy(place) => {
                if let Some((word, index)) = self.word_place(place)? {
                    return self.render_word_load(&word, &index);
                }
                let rendered = self.render_place(place)?;
                // Wrap bare reads of atomic buffer elements with atomicLoad
                if self.is_atomic_buffer_element_read(place) {
                    Ok(format!("atomicLoad(&{})", rendered))
                } else {
                    Ok(rendered)
                }
            }
            Operand::Constant(c) => render_constant(c, &mut self.checked_helpers),
            Operand::Function(function) => Err(CodegenError::Internal(format!(
                "WGSL backend: the function {} cannot be used as a value",
                function.symbol
            ))),
        }
    }

    /// The condition under which a switch on `discr` takes the target of its
    /// one `case`. A `bool` is tested as itself, negated for a `false` case
    /// (a short-circuit `or` jumps to its target when the value is false);
    /// any other value is compared with the case, so a `match` on a number
    /// whose literal arm is `1` takes it for that number only.
    fn case_condition(
        &mut self,
        discr: &Operand,
        case: Discriminant,
    ) -> Result<String, CodegenError> {
        let rendered = self.render_operand(discr)?;
        if !self.is_bool_operand(discr) {
            return Ok(format!("{rendered} == {}", self.case_literal(discr, case)?));
        }
        match case.value() {
            0 => Ok(format!("!bool({rendered})")),
            1 => Ok(format!("bool({rendered})")),
            other => Err(CodegenError::Internal(format!(
                "WGSL backend: a switch on the bool {rendered} has the case {other}"
            ))),
        }
    }

    /// The `case` of a switch on the integer `discr`, spelled as a literal of
    /// the lane `discr` is held in on the device. The case holds its bits at
    /// the host width of `discr`'s type, the bits the host's comparison sees.
    fn case_literal(&self, discr: &Operand, case: Discriminant) -> Result<String, CodegenError> {
        let (value, kind) = self.case_integer(discr, case)?;
        Ok(render_integer(&IntegerLiteral::I128(value), &kind))
    }

    /// The number the `case` of a switch on the integer `discr` names, read
    /// at the host width of `discr`'s type, and that type; the number fits
    /// the lane the device holds `discr` in, so the device orders cases as
    /// their numbers do.
    fn case_integer<'k>(
        &'k self,
        discr: &'k Operand,
        case: Discriminant,
    ) -> Result<(i128, Cow<'k, TypeKind>), CodegenError> {
        let kind = match discr {
            Operand::Copy(place) | Operand::Move(place) => self.stored_kind(place),
            Operand::Constant(constant) => Some(Cow::Borrowed(&constant.ty.kind)),
            Operand::Function(_) => None,
        };
        let refused = |reason: &str| {
            CodegenError::Internal(format!(
                "WGSL backend: a switch on {discr:?} against {} {reason}",
                case.value()
            ))
        };
        let kind = kind.ok_or_else(|| refused("has no type the device holds"))?;
        let (Some((signed, host_bits)), Some((_, device_bits))) = (
            integer_sign_and_bits(&kind, false),
            integer_sign_and_bits(&kind, true),
        ) else {
            return Err(refused("is not on an integer"));
        };
        let value = case.integer(signed, host_bits);
        if !fits_bits(value, signed, device_bits) {
            return Err(refused(&format!(
                "names a value outside the {device_bits}-bit lane the device holds it in"
            )));
        }
        Ok((value, kind))
    }

    /// Whether `operand` holds a `bool`.
    fn is_bool_operand(&self, operand: &Operand) -> bool {
        matches!(
            operand.ty_projected(self.body),
            Some(crate::mir::types::MirType::Boolean)
        )
    }

    /// Check if a place refers to an indexed element of an atomic buffer.
    fn is_atomic_buffer_element(&self, place: &Place) -> bool {
        // Only apply to indexed buffer accesses
        if !place
            .projection
            .iter()
            .any(|e| matches!(e, PlaceElem::Index(_, _)))
        {
            return false;
        }

        is_atomic_buffer_element(self.body, place.local)
    }

    fn is_atomic_buffer_element_read(&self, place: &Place) -> bool {
        self.is_atomic_buffer_element(place)
    }

    fn is_atomic_buffer_element_write(&self, place: &Place) -> bool {
        self.is_atomic_buffer_element(place)
    }

    fn render_rvalue(&mut self, rvalue: &Rvalue) -> Result<String, CodegenError> {
        match rvalue {
            Rvalue::Use(op) => self.render_operand(op),
            Rvalue::BinaryOp(op, lhs, rhs) => {
                let lhs_str = self.render_operand(lhs)?;
                let rhs_str = self.render_operand(rhs)?;
                let sym = binop_symbol(*op)?;
                if is_ordering_binop(*op) && self.is_bool_operand(lhs) {
                    return Ok(format!("(u32({}) {} u32({}))", lhs_str, sym, rhs_str));
                }

                // Browser-portability: `Int` is now i32 in WGSL, so div/mod on int no longer
                // requires the i64 narrowing workaround. The workaround was needed only for
                // naga's MSL backend's i64 select ambiguity on Metal. Since `Int` → `i32`,
                // plain i32 div/mod is valid WGSL and naga handles it correctly.

                Ok(format!("({} {} {})", lhs_str, sym, rhs_str))
            }
            Rvalue::UnaryOp(op, val) => Ok(format!(
                "{}{}",
                unop_symbol(*op)?,
                self.render_operand(val)?
            )),
            Rvalue::Cast(op, ty) => self.render_cast(op, &ty.kind),
            Rvalue::GpuIntrinsic(intrinsic) => self.render_gpu_intrinsic(intrinsic.clone()),
            Rvalue::MathIntrinsic(intrinsic, args) => self.render_math_intrinsic(*intrinsic, args),
            Rvalue::Aggregate(kind, operands) => self.render_aggregate(kind, operands),
            Rvalue::AtomicOp {
                op,
                element,
                value,
                compare_expected,
            } => self.render_atomic_op(*op, element, value, compare_expected.as_deref()),
            Rvalue::Len(place) => self.render_length(place),
            Rvalue::Ref(_) => Err(CodegenError::Internal(format!(
                "WGSL backend: rvalue {:?} not yet supported",
                rvalue
            ))),
            Rvalue::ConstantTable(_) => Err(CodegenError::Internal(
                "WGSL backend: a constant table is built only into an array local".to_string(),
            )),
            Rvalue::SameClass(..) => Err(CodegenError::Internal(format!(
                "WGSL backend: {rvalue} reads a class word, and device code holds no class instance"
            ))),
        }
    }

    /// `intrinsic` applied to `args`: a call to its built-in, or WGSL's own
    /// wrapping operator.
    fn render_math_intrinsic(
        &mut self,
        intrinsic: MathIntrinsic,
        args: &[Operand],
    ) -> Result<String, CodegenError> {
        match math_intrinsic_form(intrinsic) {
            MathForm::Call(name) => Ok(format!("{name}({})", self.render_builtin_arguments(args)?)),
            MathForm::Infix(operator) => match args {
                [lhs, rhs] => Ok(format!(
                    "({} {operator} {})",
                    self.render_operand(lhs)?,
                    self.render_operand(rhs)?
                )),
                _ => Err(CodegenError::Internal(format!(
                    "WGSL backend: {intrinsic:?} takes two operands"
                ))),
            },
        }
    }

    /// `args` as the comma-separated arguments of a WGSL built-in function,
    /// each rendered by [`Self::render_builtin_argument`].
    fn render_builtin_arguments(&mut self, args: &[Operand]) -> Result<String, CodegenError> {
        let rendered = args
            .iter()
            .map(|arg| self.render_builtin_argument(arg))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rendered.join(", "))
    }

    /// `operand` as an argument of a WGSL built-in function. The smallest
    /// `i32` is a call to its helper there, never the literal `-2147483648`:
    /// that negates `2147483648`, which fits no 32-bit `int`, so a shader
    /// compiler may write it into its target as a wider type, and a built-in
    /// given an `int` and a wider integer matches no overload. Elsewhere, in
    /// a comparison or an assignment, the literal is converted to the other
    /// operand's type, and stays.
    fn render_builtin_argument(&mut self, operand: &Operand) -> Result<String, CodegenError> {
        if !is_smallest_i32(operand) {
            return self.render_operand(operand);
        }
        self.checked_helpers.insert(CheckedHelper::SmallestI32);
        Ok(format!("{}()", CheckedHelper::SmallestI32.name()))
    }

    /// The length of the array at `place`: the extent its type declares, as
    /// the `int` a length is. Device code holds an array only at a fixed
    /// size, a buffer a kernel binds included, so the shader reads no buffer
    /// for it. A buffer's `arrayLength` is not used: it counts the slots
    /// bound, and an empty buffer is bound with one.
    fn render_length(&self, place: &Place) -> Result<String, CodegenError> {
        let kind = (self.stored_kind(place))
            .filter(|kind| is_fixed_array(kind))
            .ok_or_else(|| {
                CodegenError::Internal(format!(
                    "WGSL backend: the length of {place} is read off no fixed-size array"
                ))
            })?;
        Ok(fixed_array_extent(&kind)?.to_string())
    }

    /// The conversion of `operand` to the scalar `target` is held in.
    ///
    /// A signed constant is spelled without a type, so the shader reads it
    /// straight into the target, and refuses a negative one read as a `u32`.
    /// Written as the `i32` it is first, it keeps its bits, as the host's cast
    /// does. A cast whose result may not fit its device lane is not rendered
    /// here: it calls the helper [`Self::checked_cast`] names.
    fn render_cast(
        &mut self,
        operand: &Operand,
        target: &TypeKind,
    ) -> Result<String, CodegenError> {
        let scalar = scalar(target)?;
        let rendered = self.render_operand(operand)?;
        let is_negative = matches!(
            operand,
            Operand::Constant(constant) if constant.integer().is_some_and(|value| value < 0)
        );
        Ok(if scalar == WgslScalar::U32 && is_negative {
            format!("u32(i32({rendered}))")
        } else {
            format!("{}({rendered})", scalar.name())
        })
    }

    fn render_aggregate(
        &mut self,
        kind: &crate::mir::AggregateKind,
        operands: &[Operand],
    ) -> Result<String, CodegenError> {
        match kind {
            crate::mir::AggregateKind::Struct(ty) => {
                if let Some(vec_ty_name) = vector_type(&ty.kind) {
                    let rendered = self.render_builtin_arguments(operands)?;
                    Ok(format!("{vec_ty_name}({rendered})"))
                } else {
                    self.render_held_aggregate(&ty.kind, operands)
                }
            }
            crate::mir::AggregateKind::Tuple(ty) => self.render_held_aggregate(&ty.kind, operands),
            crate::mir::AggregateKind::Enum(_, _) => match operands {
                [discriminant] => self.render_operand(discriminant),
                [] | [_, _, ..] => Err(CodegenError::Internal(format!(
                    "WGSL backend: the enum variant {kind:?} carries a payload, which device \
                     code does not hold"
                ))),
            },
            crate::mir::AggregateKind::Array
            | crate::mir::AggregateKind::Class(..)
            | crate::mir::AggregateKind::List
            | crate::mir::AggregateKind::FormattedString
            | crate::mir::AggregateKind::Set
            | crate::mir::AggregateKind::Map
            | crate::mir::AggregateKind::Option(_)
            | crate::mir::AggregateKind::Closure(_, _) => Err(CodegenError::Internal(format!(
                "WGSL backend: rvalue aggregate kind {:?} not yet supported",
                kind
            ))),
        }
    }

    /// A struct or tuple of `kind` the device holds, built from `operands`
    /// with its declared struct's constructor.
    fn render_held_aggregate(
        &mut self,
        kind: &TypeKind,
        operands: &[Operand],
    ) -> Result<String, CodegenError> {
        if self.aggregate_of(kind).is_none() {
            return Err(CodegenError::Internal(format!(
                "WGSL backend: device code holds no value of type {kind}"
            )));
        }
        let typename = held_typename(self.body, self.structs, kind)?;
        let rendered = (operands.iter())
            .map(|operand| self.render_operand(operand))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(format!("{typename}({})", rendered.join(", ")))
    }

    fn render_atomic_op(
        &mut self,
        op: crate::mir::backend::gpu::GpuAtomicOp,
        element: &Place,
        value: &Operand,
        compare_expected: Option<&Operand>,
    ) -> Result<String, CodegenError> {
        // The element renders as any indexed place does, so an index not
        // proven in range is checked against the buffer's length.
        let addr = format!("&{}", self.render_place(element)?);
        let value_str = self.render_builtin_argument(value)?;

        let op_name = match op {
            crate::mir::backend::gpu::GpuAtomicOp::Add => "atomicAdd",
            crate::mir::backend::gpu::GpuAtomicOp::Sub => "atomicSub",
            crate::mir::backend::gpu::GpuAtomicOp::And => "atomicAnd",
            crate::mir::backend::gpu::GpuAtomicOp::Or => "atomicOr",
            crate::mir::backend::gpu::GpuAtomicOp::Xor => "atomicXor",
            crate::mir::backend::gpu::GpuAtomicOp::Min => "atomicMin",
            crate::mir::backend::gpu::GpuAtomicOp::Max => "atomicMax",
            crate::mir::backend::gpu::GpuAtomicOp::Exchange => "atomicExchange",
            crate::mir::backend::gpu::GpuAtomicOp::CompareExchange => {
                let expected_str = compare_expected
                    .ok_or_else(|| {
                        CodegenError::Internal(
                            "compare_exchange requires an expected value".to_string(),
                        )
                    })
                    .and_then(|e| self.render_builtin_argument(e))?;
                return Ok(format!(
                    "atomicCompareExchangeWeak({}, {}, {}).old_value",
                    addr, expected_str, value_str
                ));
            }
        };

        Ok(format!("{}({}, {})", op_name, addr, value_str))
    }

    fn zero_init_value(&self, kind: &TypeKind) -> Result<String, CodegenError> {
        if let Some(vec_ty_name) = vector_type(kind) {
            let vec_name = if let TypeKind::Custom(name, _) = kind {
                name.as_str()
            } else {
                return Err(CodegenError::Internal(
                    "vector_type matched but failed to extract vector name".to_string(),
                ));
            };

            let dim = crate::ast::types::vec_dim(vec_name).ok_or_else(|| {
                CodegenError::Internal(format!(
                    "vector_type matched '{}' but vec_dim returned None",
                    vec_name
                ))
            })?;

            let args = if let TypeKind::Custom(_, Some(args)) = kind {
                args
            } else {
                return Err(CodegenError::Internal(
                    "vector_type matched but vector has no type arguments".to_string(),
                ));
            };

            let first_arg = args.first().ok_or_else(|| {
                CodegenError::Internal("vector type has empty type arguments".to_string())
            })?;

            let elem_ty =
                crate::ast::type_arguments::argument_type(first_arg).ok_or_else(|| {
                    CodegenError::Internal(
                        "vector type argument is not a type expression".to_string(),
                    )
                })?;

            let elem_scalar = scalar(&elem_ty.kind)?;
            let zero_literal = match elem_scalar {
                crate::codegen::wgsl::types::WgslScalar::I32 => "0",
                crate::codegen::wgsl::types::WgslScalar::U32 => "0u",
                crate::codegen::wgsl::types::WgslScalar::F16
                | crate::codegen::wgsl::types::WgslScalar::F32
                | crate::codegen::wgsl::types::WgslScalar::F64 => "0.0",
                crate::codegen::wgsl::types::WgslScalar::Bool => "false",
            };

            let zero_list = vec![zero_literal; dim as usize].join(", ");
            Ok(format!("{}({})", vec_ty_name, zero_list))
        } else {
            let wgsl_scalar = scalar(kind)?;
            match wgsl_scalar {
                crate::codegen::wgsl::types::WgslScalar::I32 => Ok("0".to_string()),
                crate::codegen::wgsl::types::WgslScalar::U32 => Ok("0u".to_string()),
                crate::codegen::wgsl::types::WgslScalar::F16
                | crate::codegen::wgsl::types::WgslScalar::F32
                | crate::codegen::wgsl::types::WgslScalar::F64 => Ok("0.0".to_string()),
                crate::codegen::wgsl::types::WgslScalar::Bool => Ok("false".to_string()),
            }
        }
    }
}

/// The blocks `cases` (each a case and its target) lead to, each with its
/// cases, in the order the cases first name them.
fn case_arms(
    cases: impl Iterator<Item = (Discriminant, BasicBlock)>,
) -> Vec<(BasicBlock, Vec<Discriminant>)> {
    let mut arms: Vec<(BasicBlock, Vec<Discriminant>)> = Vec::new();
    let mut arm_of: HashMap<BasicBlock, usize> = HashMap::new();
    for (case, target) in cases {
        let index = *arm_of.entry(target).or_insert_with(|| {
            arms.push((target, Vec::new()));
            arms.len() - 1
        });
        if let Some((_, arm_cases)) = arms.get_mut(index) {
            arm_cases.push(case);
        }
    }
    arms
}

/// The blocks a switch over `arms` (each a block and its cases) and
/// `default` goes to, the default last: the arms [`BodyEmitter::branch_merge`]
/// finds the meeting point of.
fn switch_blocks(arms: &[(BasicBlock, Vec<Discriminant>)], default: BasicBlock) -> Vec<BasicBlock> {
    arms.iter()
        .map(|(block, _)| *block)
        .chain([default])
        .collect()
}

/// The condition that holds where any of `conditions` does: the one itself,
/// or each parenthesized and joined by `||`.
fn any_condition(mut conditions: Vec<String>) -> String {
    if conditions.len() == 1 {
        if let Some(only) = conditions.pop() {
            return only;
        }
    }
    conditions
        .iter()
        .map(|condition| format!("({condition})"))
        .collect::<Vec<_>>()
        .join(" || ")
}

/// Whether `rvalue` computes a value rather than moving an existing one, so
/// an integer result may exceed the width of the type it is stored at.
fn computes_new_value(rvalue: &Rvalue) -> bool {
    match rvalue {
        Rvalue::BinaryOp(..)
        | Rvalue::UnaryOp(..)
        | Rvalue::Cast(..)
        | Rvalue::MathIntrinsic(..) => true,
        Rvalue::Use(_)
        | Rvalue::Ref(_)
        | Rvalue::Len(_)
        | Rvalue::SameClass(..)
        | Rvalue::GpuIntrinsic(_)
        | Rvalue::AtomicOp { .. }
        | Rvalue::Aggregate(..)
        | Rvalue::ConstantTable(_) => false,
    }
}

fn local_name(local: Local) -> String {
    format!("_{}", local.0)
}

/// WGSL identifier for a `shared` (workgroup) array local: its source name as
/// spelled by [`source_identifier`], falling back to a synthetic `_shared{n}` when the declaration is
/// anonymous. The same name is used at the module-scope declaration and at every
/// reference inside the kernel body.
fn shared_local_name(decl: &LocalDecl, local: Local) -> String {
    decl.name
        .as_deref()
        .map(source_identifier)
        .unwrap_or_else(|| format!("_shared{}", local.0))
}

/// Const-evaluate the fixed extent `N` of an `Array<T, N>` type. Both `shared`
/// workgroup arrays and function-scope scratch arrays must be fixed-size, so a
/// non-constant extent is a backend error (the type checker requires a
/// compile-time size for these array locals).
fn fixed_array_extent(kind: &TypeKind) -> Result<i128, CodegenError> {
    use crate::ast::types::BuiltinCollectionKind;
    let size_expr = match kind {
        TypeKind::Array(_, size) => size.as_ref(),
        TypeKind::Custom(name, Some(args))
            if BuiltinCollectionKind::from_name(name) == Some(BuiltinCollectionKind::Array)
                && args.len() == 2 =>
        {
            &args[1]
        }
        _ => {
            return Err(CodegenError::Internal(format!(
                "WGSL backend: variable type {:?} is not a fixed-size array",
                kind
            )))
        }
    };
    crate::mir::backend::fixed_array_extent(size_expr).ok_or_else(|| {
        CodegenError::Internal(
            "WGSL backend: array size must be a compile-time constant".to_string(),
        )
    })
}

/// The collection an index is applied to, as far as checking the index
/// needs it.
struct Indexed<'r> {
    /// The WGSL expression naming the collection.
    rendered: &'r str,
    /// The collection's type, when the projection still knows it.
    kind: Option<&'r TypeKind>,
    /// Whether the collection is a storage buffer binding itself, whose
    /// element count WGSL's `arrayLength` reads.
    is_binding: bool,
    /// For a binding viewed as words, the bytes between its elements, which
    /// its element count is its words' bytes over.
    word_stride: Option<u32>,
}

impl Indexed<'_> {
    /// The collection's length as a WGSL `u32` expression: the extent a
    /// fixed-size array's type declares, else the element count of the
    /// storage buffer a binding names.
    fn length(&self) -> Result<String, CodegenError> {
        if let Some(kind) = self.kind.filter(|kind| is_fixed_array(kind)) {
            return Ok(format!("{}u", fixed_array_extent(kind)?));
        }
        if let (true, Some(stride)) = (self.is_binding, self.word_stride) {
            // Elements sharing words leave up to three bytes of padding past
            // the last one, which `arrayLength` counts; only a fixed size
            // bounds them exactly, and a capture of no fixed size is refused
            // before a kernel binds it.
            if !stride.is_multiple_of(4) {
                return Err(CodegenError::Internal(format!(
                    "WGSL backend: the buffer {} spaces its elements {stride} bytes apart and \
                     has no fixed size, so an index into it cannot be checked exactly",
                    self.rendered
                )));
            }
            return Ok(format!(
                "(arrayLength(&{}) * 4u / {stride}u)",
                self.rendered
            ));
        }
        if self.is_binding {
            return Ok(format!("arrayLength(&{})", self.rendered));
        }
        Err(CodegenError::Internal(format!(
            "WGSL backend: the length of {} cannot be read to check an index into it",
            self.rendered
        )))
    }
}

/// WGSL `array<elem, N>` type spelling for a fixed-size `Array<T, N>` kind.
/// Backs both `var<workgroup>` shared arrays and `var<function>` per-invocation
/// scratch arrays. Errors if `kind` is not a fixed-size array or its element /
/// extent cannot be resolved.
pub(super) fn fixed_array_typename(kind: &TypeKind) -> Result<String, CodegenError> {
    let element = buffer_element_typename(kind)?;
    let extent = fixed_array_extent(kind)?;
    Ok(format!("array<{}, {}>", element, extent))
}

/// Whether `op` asks which of its operands sorts first.
///
/// WGSL orders no `bool`, so an ordering of two booleans is emitted over
/// their `u32` values, where `false` (0) sorts before `true` (1) as it does
/// on the host.
fn is_ordering_binop(op: BinOp) -> bool {
    matches!(op, BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge)
}

fn binop_symbol(op: BinOp) -> Result<&'static str, CodegenError> {
    Ok(match op {
        BinOp::Add => "+",
        BinOp::Sub => "-",
        BinOp::Mul => "*",
        BinOp::Div => "/",
        BinOp::Rem => "%",
        BinOp::BitXor => "^",
        BinOp::BitAnd => "&",
        BinOp::BitOr => "|",
        BinOp::Shl => "<<",
        BinOp::Shr => ">>",
        BinOp::Eq => "==",
        BinOp::Lt => "<",
        BinOp::Le => "<=",
        BinOp::Ne => "!=",
        BinOp::Ge => ">=",
        BinOp::Gt => ">",
        BinOp::Offset => {
            return Err(CodegenError::Internal(
                "WGSL backend: pointer offset is not representable".into(),
            ));
        }
    })
}

fn unop_symbol(op: UnOp) -> Result<&'static str, CodegenError> {
    match op {
        UnOp::Not => Ok("!"),
        UnOp::BitwiseNot => Ok("~"),
        UnOp::Neg => Ok("-"),
        UnOp::Await => Err(CodegenError::Internal(
            "WGSL backend: await is not valid inside a GPU kernel".into(),
        )),
    }
}

/// How a math intrinsic is spelled in WGSL: a builtin function, or an infix
/// operator for the wrapping arithmetic, which is WGSL's own integer `+`, `-`
/// and `*` — those wrap at the type's width on the device — and for the
/// checked arithmetic the body proves fits, which on those operands cannot
/// wrap.
enum MathForm {
    Call(&'static str),
    Infix(&'static str),
}

fn math_intrinsic_form(intrinsic: MathIntrinsic) -> MathForm {
    match intrinsic {
        MathIntrinsic::WrappingAdd => MathForm::Infix("+"),
        MathIntrinsic::WrappingSub => MathForm::Infix("-"),
        MathIntrinsic::WrappingMul => MathForm::Infix("*"),
        MathIntrinsic::FittingAdd => MathForm::Infix("+"),
        MathIntrinsic::FittingSub => MathForm::Infix("-"),
        MathIntrinsic::FittingMul => MathForm::Infix("*"),
        other => MathForm::Call(math_intrinsic_name(other)),
    }
}

fn math_intrinsic_name(intrinsic: MathIntrinsic) -> &'static str {
    match intrinsic {
        // WGSL `abs` of the most-negative signed integer (e.g. `i32::MIN`) wraps
        // back to that same value, matching the CPU bit-twiddle in the Cranelift
        // backend's `emit_math_abs` — both are correct-by-semantics two's-complement
        // wrap, not by mathematics (|MIN| is not representable). CPU and GPU agree.
        MathIntrinsic::Abs => "abs",
        MathIntrinsic::Min => "min",
        MathIntrinsic::Max => "max",
        MathIntrinsic::Pow => "pow",
        MathIntrinsic::Sqrt => "sqrt",
        MathIntrinsic::Floor => "floor",
        MathIntrinsic::Ceil => "ceil",
        MathIntrinsic::Round => "round",
        MathIntrinsic::Sin => "sin",
        MathIntrinsic::Cos => "cos",
        MathIntrinsic::Tan => "tan",
        MathIntrinsic::Ln => "log",
        MathIntrinsic::Exp => "exp",
        MathIntrinsic::Tanh => "tanh",
        MathIntrinsic::Exp2 => "exp2",
        MathIntrinsic::Log2 => "log2",
        MathIntrinsic::Atan2 => "atan2",
        MathIntrinsic::Fract => "fract",
        MathIntrinsic::Clamp => "clamp",
        MathIntrinsic::Mix => "mix",
        MathIntrinsic::Smoothstep => "smoothstep",
        MathIntrinsic::Step => "step",
        MathIntrinsic::Sign => "sign",
        MathIntrinsic::VecDot => "dot",
        MathIntrinsic::VecLength => "length",
        MathIntrinsic::VecNormalize => "normalize",
        MathIntrinsic::VecCross => "cross",
        MathIntrinsic::VecReflect => "reflect",
        MathIntrinsic::VecMix => "mix",
        MathIntrinsic::VecFloor => "floor",
        MathIntrinsic::VecCeil => "ceil",
        MathIntrinsic::VecFract => "fract",
        MathIntrinsic::VecSqrt => "sqrt",
        MathIntrinsic::VecAbs => "abs",
        MathIntrinsic::VecMin => "min",
        MathIntrinsic::VecMax => "max",
        MathIntrinsic::VecClamp => "clamp",
        MathIntrinsic::WrappingAdd => "wrapping_add",
        MathIntrinsic::WrappingSub => "wrapping_sub",
        MathIntrinsic::WrappingMul => "wrapping_mul",
        MathIntrinsic::FittingAdd => "fitting_add",
        MathIntrinsic::FittingSub => "fitting_sub",
        MathIntrinsic::FittingMul => "fitting_mul",
    }
}

impl BodyEmitter<'_> {
    fn render_gpu_intrinsic(&mut self, intrinsic: GpuIntrinsic) -> Result<String, CodegenError> {
        match intrinsic {
            GpuIntrinsic::ThreadIdx(dim) => Ok(format!("{}.{}", LOCAL_ID, dimension_field(dim))),
            GpuIntrinsic::BlockIdx(dim) => Ok(format!("{}.{}", WORKGROUP_ID, dimension_field(dim))),
            GpuIntrinsic::BlockDim(dim) => {
                // WGSL has no shader-visible `workgroup_size_*` builtin; the
                // `@workgroup_size` attribute is compile-time only. Substitute
                // the literal so the value is observable from the kernel body.
                Ok(format!("{}u", self.workgroup_size[dim as usize]))
            }
            GpuIntrinsic::GridDim(dim) => {
                Ok(format!("{}.{}", NUM_WORKGROUPS, dimension_field(dim)))
            }
            GpuIntrinsic::GlobalIdx(dim) => Ok(format!("{}.{}", GLOBAL_ID, dimension_field(dim))),
            GpuIntrinsic::SyncThreads => Ok("workgroupBarrier()".into()),
            GpuIntrinsic::WarpSize => Ok(SUBGROUP_SIZE.into()),
            GpuIntrinsic::LaneId => Ok(SUBGROUP_INVOCATION_ID.into()),
            GpuIntrinsic::ShuffleDown(value_op, offset) => {
                let helper = CheckedHelper::Shuffle(self.shuffled_value(value_op.as_ref())?);
                let value = self.render_operand(value_op.as_ref())?;
                self.checked_helpers.insert(helper);
                Ok(format!(
                    "{}({value}, {offset}u, {SUBGROUP_INVOCATION_ID})",
                    helper.name()
                ))
            }
        }
    }
}

impl BodyEmitter<'_> {
    /// The value a shuffle of `operand` moves between lanes.
    fn shuffled_value(&self, operand: &Operand) -> Result<ShuffleValue, CodegenError> {
        let kind = match operand {
            Operand::Copy(place) | Operand::Move(place) => self.stored_kind(place),
            Operand::Constant(constant) => Some(Cow::Borrowed(&constant.ty.kind)),
            Operand::Function(_) => None,
        };
        kind.and_then(|kind| ShuffleValue::of(&kind))
            .ok_or_else(|| {
                CodegenError::Internal(format!(
                    "a warp shuffle of {operand:?} moves no device scalar or vector"
                ))
            })
    }
}

fn dimension_field(dim: Dimension) -> &'static str {
    match dim {
        Dimension::X => "x",
        Dimension::Y => "y",
        Dimension::Z => "z",
    }
}

/// A scalar leaf of a constant table, rendered at `element`, the element
/// type of the local the table is read into. A leaf no WGSL array
/// constructor of scalars holds — a string, a tuple, a nested table — is
/// refused, so no kernel is emitted in part.
fn render_table_leaf(
    leaf: &ConstantLeaf,
    element: &TypeKind,
    helpers: &mut BTreeSet<CheckedHelper>,
) -> Result<String, CodegenError> {
    let refused = |what: &str| {
        Err(CodegenError::Internal(format!(
            "WGSL backend: a constant table leaf holding {what} has no WGSL constant"
        )))
    };
    match leaf {
        ConstantLeaf::Scalar(Literal::Integer(i)) => Ok(render_integer(i, element)),
        ConstantLeaf::Scalar(Literal::Float(f)) => Ok(render_float(f, element, helpers)),
        ConstantLeaf::Scalar(Literal::Boolean(b)) => Ok(b.to_string()),
        ConstantLeaf::Scalar(
            Literal::String(_) | Literal::Identifier(_) | Literal::Regex(_) | Literal::None,
        ) => refused("a literal that is no number or boolean"),
        ConstantLeaf::String(_) => refused("a string"),
        ConstantLeaf::Tuple(_) => refused("a tuple"),
        ConstantLeaf::Table(_) => refused("a nested table"),
    }
}

/// `c` as the shader spells it; a helper it calls is recorded in `helpers`.
fn render_constant(
    c: &Constant,
    helpers: &mut BTreeSet<CheckedHelper>,
) -> Result<String, CodegenError> {
    match &c.literal {
        Literal::Integer(i) => Ok(render_integer(i, &c.ty.kind)),
        Literal::Float(f) => Ok(render_float(f, &c.ty.kind, helpers)),
        Literal::Boolean(b) => Ok(b.to_string()),
        Literal::None | Literal::String(_) | Literal::Identifier(_) | Literal::Regex(_) => {
            Err(CodegenError::Internal(format!(
                "WGSL backend: cannot embed literal {:?}",
                c.literal
            )))
        }
    }
}

/// Whether `operand` is the constant smallest `i32`, in the type of any
/// integer the device holds in an `i32` lane.
fn is_smallest_i32(operand: &Operand) -> bool {
    matches!(
        operand,
        Operand::Constant(constant)
            if constant.integer() == Some(i128::from(i32::MIN))
                && device_scalar(&constant.ty.kind) == Some(DeviceScalar::I32)
    )
}

/// Whether `value` is a number of a `bits`-wide integer, signed when `signed`.
fn fits_bits(value: i128, signed: bool, bits: u32) -> bool {
    if bits >= 128 {
        return true;
    }
    let (min, end) = if signed {
        (-(1i128 << (bits - 1)), 1i128 << (bits - 1))
    } else {
        (0, 1i128 << bits)
    };
    (min..end).contains(&value)
}

/// WGSL integer-literal suffixes encode signedness — `u` for u32, bare for
/// i32 — so the parser cannot mistype a literal feeding a storage element. The
/// lane comes from the GPU wire format, so an `i64` or `u64` literal renders
/// at the 32-bit width its binding holds on the device.
fn render_integer(i: &IntegerLiteral, ty: &TypeKind) -> String {
    let value = i.to_i128();
    match device_scalar(ty) {
        Some(DeviceScalar::U32) => format!("{}u", value),
        Some(DeviceScalar::I32 | DeviceScalar::F16 | DeviceScalar::F32 | DeviceScalar::F64)
        | None => value.to_string(),
    }
}

/// WGSL float-literal suffixes: bare → AbstractFloat (unifies to f32 unless
/// a context demands otherwise), `f` → f32, `lf` → f64. We tag based on the
/// resolved Miri type so a literal feeding an `f64` storage element keeps
/// its width through naga's type checker.
fn render_float(f: &FloatLiteral, ty: &TypeKind, helpers: &mut BTreeSet<CheckedHelper>) -> String {
    let value = f.value();
    // Each arm renders the digits at the width the literal resolved to, not the
    // width it was stored at: a source literal always arrives as f64, so
    // printing its f64 digits under an `f32` type would hand naga more
    // precision than the constant actually has. `Float` is the host default,
    // which marshals to f32 on the device — the same rule `wgsl_scalar_name`
    // applies to a captured scalar, so a literal and the binding it feeds
    // cannot disagree on width.
    //
    // A constant infinite at that width has no literal and calls the infinity
    // helper. A finite one past the `f32` range is refused before a kernel is
    // emitted (`mir::gpu::constant_lanes`), except where a cast narrows it,
    // which gives infinity as the host's conversion does.
    let single = value as f32;
    match ty {
        TypeKind::F16 if single.is_infinite() => format!("f16({})", infinity(single, helpers)),
        // `h` suffix → f16 literal (needs `enable f16;`)
        TypeKind::F16 => format!("{single:?}h"),
        TypeKind::F32 | TypeKind::Float if single.is_infinite() => infinity(single, helpers),
        TypeKind::F32 | TypeKind::Float => format!("{single:?}"),
        TypeKind::F64 => format!("{:?}lf", value),
        TypeKind::Int
        | TypeKind::I8
        | TypeKind::I16
        | TypeKind::I32
        | TypeKind::I64
        | TypeKind::I128
        | TypeKind::U8
        | TypeKind::U16
        | TypeKind::U32
        | TypeKind::U64
        | TypeKind::U128
        | TypeKind::Boolean
        | TypeKind::Void
        | TypeKind::Error
        | TypeKind::Identifier
        | TypeKind::RawPtr
        | TypeKind::String
        | TypeKind::List(_)
        | TypeKind::Array(_, _)
        | TypeKind::Map(_, _)
        | TypeKind::Tuple(_)
        | TypeKind::Set(_)
        | TypeKind::Result(_, _)
        | TypeKind::Future(_)
        | TypeKind::Function(_)
        | TypeKind::Generic(_, _)
        | TypeKind::OneOf(_)
        | TypeKind::Custom(_, _)
        | TypeKind::Meta(_)
        | TypeKind::Option(_)
        // A float constant recorded under a non-float type has no width to
        // render at, so it keeps its own digits and takes no suffix.
        | TypeKind::Linear(_) => format!("{:?}", value),
    }
}

/// The infinity of `signed`'s sign, which WGSL has no literal for: a call to
/// the infinity helper, recorded in `helpers`.
fn infinity(signed: f32, helpers: &mut BTreeSet<CheckedHelper>) -> String {
    helpers.insert(CheckedHelper::Infinity);
    let call = format!("{}()", CheckedHelper::Infinity.name());
    if signed.is_sign_negative() {
        format!("(-{call})")
    } else {
        call
    }
}

/// Scan the kernel body for uses of WarpSize and LaneId intrinsics.
/// Returns (uses_warp_size, uses_lane_id).
fn scan_for_warp_intrinsics(body: &Body) -> (bool, bool) {
    let mut uses_warp_size = false;
    let mut uses_lane_id = false;

    for block in &body.basic_blocks {
        for statement in &block.statements {
            if let StatementKind::Assign(_, rvalue) | StatementKind::Reassign(_, rvalue) =
                &statement.kind
            {
                if let Rvalue::GpuIntrinsic(intrinsic) = rvalue {
                    match intrinsic {
                        GpuIntrinsic::WarpSize => uses_warp_size = true,
                        // A shuffle checks the lane it reads from against the
                        // calling lane's index.
                        GpuIntrinsic::LaneId | GpuIntrinsic::ShuffleDown(_, _) => {
                            uses_lane_id = true
                        }
                        GpuIntrinsic::ThreadIdx(_)
                        | GpuIntrinsic::BlockIdx(_)
                        | GpuIntrinsic::BlockDim(_)
                        | GpuIntrinsic::GridDim(_)
                        | GpuIntrinsic::GlobalIdx(_)
                        | GpuIntrinsic::SyncThreads => {
                            // These intrinsics don't use warp size or lane ID
                        }
                    }
                }
            }
        }
    }

    (uses_warp_size, uses_lane_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::types::Type;
    use crate::error::syntax::Span;
    use crate::mir::{LocalDecl, Terminator};

    /// A switch case is read at the host width of the matched type: the bits
    /// of `-1` at that width read back as `-1`, and a value the device's
    /// 32-bit lane cannot hold is told apart from one it can.
    #[test]
    fn test_switch_case_reads_its_bits_at_the_host_width() {
        let case = Discriminant::new;
        assert_eq!(case(1).integer(true, 64), 1);
        assert_eq!(case(u128::from(u64::MAX)).integer(true, 64), -1);
        assert_eq!(case(0xFF).integer(true, 8), -1);
        assert_eq!(case(0xFF).integer(false, 8), 255);
        assert_eq!(case(u128::MAX).integer(true, 128), -1);
        assert!(fits_bits(-1, true, 32));
        assert!(!fits_bits(3_000_000_000, true, 32));
        assert!(fits_bits(3_000_000_000, false, 32));
        assert!(!fits_bits(-1, false, 32));
    }

    /// A proven `I64` index is cast to the device's 32-bit index type and
    /// never clamped: a negative one would otherwise silently name the first
    /// element.
    #[test]
    fn test_render_place_i64_index_is_cast_not_clamped() {
        let rendered =
            render_indexed_place(TypeKind::I64, Bounds::Proven).expect("render_place failed");
        assert!(rendered.contains("[i32("), "{rendered}");
        assert!(!rendered.contains("clamp("), "{rendered}");
    }

    /// A checked index into a value whose length cannot be read is refused
    /// rather than emitted unchecked.
    #[test]
    fn test_render_place_checked_index_without_a_length_is_an_error() {
        let rendered = render_indexed_place(TypeKind::Int, Bounds::Checked);
        assert!(
            matches!(&rendered, Err(CodegenError::Internal(message)) if message.contains("cannot be read")),
            "{rendered:?}"
        );
    }

    /// Renders `_target[_index]` in a kernel body, the index of `index_kind`
    /// marked `bounds` and the target an `int` local.
    fn render_indexed_place(index_kind: TypeKind, bounds: Bounds) -> Result<String, CodegenError> {
        render_in_kernel(index_kind, bounds, |emitter, place| {
            emitter.render_place(&place)
        })
    }

    /// Renders `atomicAdd(&_target[_index], 1)` in a kernel body, the index an
    /// `int` marked `bounds`.
    fn render_atomic_add(bounds: Bounds) -> Result<String, CodegenError> {
        render_in_kernel(TypeKind::Int, bounds, |emitter, element| {
            emitter.render_atomic_op(
                crate::mir::backend::gpu::GpuAtomicOp::Add,
                &element,
                &Operand::Constant(Box::new(crate::mir::Constant {
                    span: Span::default(),
                    ty: Type::new(TypeKind::Int, Span::default()),
                    literal: crate::ast::literal::Literal::Integer(
                        crate::ast::literal::IntegerLiteral::I32(1),
                    ),
                })),
                None,
            )
        })
    }

    /// An atomic on an element whose index is proven in range addresses the
    /// element directly, without the index check.
    #[test]
    fn test_render_atomic_on_a_proven_index_is_unchecked() {
        let rendered = render_atomic_add(Bounds::Proven);
        assert!(
            matches!(&rendered, Ok(text) if text.starts_with("atomicAdd(&_")
                && text.contains("[i32(")
                && !text.contains("_checked_index")),
            "{rendered:?}"
        );
    }

    /// Runs `render` on a kernel body's emitter with the place
    /// `_target[_index]`, the index of `index_kind` marked `bounds` and the
    /// target an `int` local.
    fn render_in_kernel(
        index_kind: TypeKind,
        bounds: Bounds,
        render: impl FnOnce(&mut BodyEmitter<'_>, Place) -> Result<String, CodegenError>,
    ) -> Result<String, CodegenError> {
        let mut body = Body::new(0, Span::default(), crate::mir::ExecutionModel::GpuKernel);
        let index = body.new_local(LocalDecl::new(
            Type::new(index_kind, Span::default()),
            Span::default(),
        ));
        let target = body.new_local(LocalDecl::new(
            Type::new(TypeKind::Int, Span::default()),
            Span::default(),
        ));
        let place = Place {
            local: target,
            projection: vec![PlaceElem::Index(index, bounds)],
        };
        let mut output = String::new();
        let mut source_map = Vec::new();
        let mut tables = TableDeclarations::default();
        let mut structs = StructDeclarations::default();
        let mut emitter = BodyEmitter {
            body: &body,
            bindings: &[],
            workgroup_size: [256, 1, 1],
            output: &mut output,
            source_map: &mut source_map,
            map_scan_pos: 0,
            map_line: 1,
            indent: 0,
            loop_headers: HashSet::new(),
            reachability: Vec::new(),
            loop_info: HashMap::new(),
            loop_stack: Vec::new(),
            return_local: None,
            out_pointers: HashSet::new(),
            device_helpers: None,
            checked_helpers: BTreeSet::new(),
            fault_exits: None,
            tables: &mut tables,
            structs: &mut structs,
            table_locals: HashMap::new(),
            words: None,
            chain_flags: 0,
        };
        render(&mut emitter, place)
    }

    /// A proven `int` index is cast to the 32-bit index type, unchecked.
    #[test]
    fn test_render_place_proven_int_index_is_cast_and_unchecked() {
        let rendered =
            render_indexed_place(TypeKind::Int, Bounds::Proven).expect("render_place failed");
        assert!(rendered.contains("[i32("), "{rendered}");
        assert!(!rendered.contains("_checked_index"), "{rendered}");
    }

    /// An index of any other scalar type is rendered bare.
    #[test]
    fn test_render_place_other_index_renders_bare() {
        let rendered =
            render_indexed_place(TypeKind::F32, Bounds::Proven).expect("render_place failed");
        assert!(!rendered.contains("i32("), "{rendered}");
        assert!(rendered.contains("["), "{rendered}");
    }

    /// Build a block with a `Goto` terminator to `target`.
    fn goto_block(target: BasicBlock) -> crate::mir::BasicBlockData {
        crate::mir::BasicBlockData::new(Some(Terminator::new(
            crate::mir::TerminatorKind::Goto { target },
            Span::default(),
        )))
    }

    /// Build a block whose terminator returns.
    fn return_block() -> crate::mir::BasicBlockData {
        crate::mir::BasicBlockData::new(Some(Terminator::new(
            crate::mir::TerminatorKind::Return,
            Span::default(),
        )))
    }

    /// A canonical for-loop header: `SwitchInt` on a dummy operand with a single
    /// `bool_true` target (the body entry) and `otherwise` as the loop exit.
    fn loop_header_block(body_entry: BasicBlock, exit: BasicBlock) -> crate::mir::BasicBlockData {
        crate::mir::BasicBlockData::new(Some(Terminator::new(
            crate::mir::TerminatorKind::SwitchInt {
                discr: Operand::Copy(Place::new(crate::mir::Local(0))),
                targets: vec![(crate::mir::Discriminant::bool_true(), body_entry)],
                otherwise: exit,
            },
            Span::default(),
        )))
    }

    /// A deep acyclic `Goto` chain must not overflow the call stack and must
    /// report no loop headers (a straight-line CFG has no back-edges). With the
    /// recursive detector this depth blew the thread stack; the explicit-worklist
    /// version handles it iteratively.
    #[test]
    fn test_back_edges_deep_chain_no_overflow() {
        let mut body = Body::new(0, Span::default(), crate::mir::ExecutionModel::GpuKernel);
        let depth = 100_000usize;
        for i in 0..depth {
            body.basic_blocks.push(goto_block(BasicBlock(i + 1)));
        }
        body.basic_blocks.push(return_block());

        let (headers, loop_info, invalid, multi_latch) =
            BodyEmitter::detect_loops_and_build_info(&body);

        assert!(
            headers.is_empty(),
            "acyclic chain must have no loop headers"
        );
        assert!(loop_info.is_empty(), "acyclic chain must have no LoopInfo");
        assert!(
            invalid.is_empty(),
            "acyclic chain must have no invalid headers"
        );
        assert!(
            multi_latch.is_empty(),
            "acyclic chain must have no multi-latch headers"
        );
    }

    /// A canonical single-latch for-loop is classified with the header, exit,
    /// body entry, and the increment block as the continuing/continue target.
    /// Pins that the iterative detector preserves the recursive one's semantics.
    #[test]
    fn test_back_edges_for_loop_classified() {
        // bb0: header  SwitchInt(true -> bb1, otherwise -> bb3)
        // bb1: body    Goto -> bb2
        // bb2: latch   Goto -> bb0   (back-edge)
        // bb3: exit     Return
        let mut body = Body::new(0, Span::default(), crate::mir::ExecutionModel::GpuKernel);
        body.basic_blocks
            .push(loop_header_block(BasicBlock(1), BasicBlock(3)));
        body.basic_blocks.push(goto_block(BasicBlock(2)));
        body.basic_blocks.push(goto_block(BasicBlock(0)));
        body.basic_blocks.push(return_block());

        let (headers, loop_info, invalid, multi_latch) =
            BodyEmitter::detect_loops_and_build_info(&body);

        assert_eq!(headers.len(), 1, "one loop header expected");
        assert!(headers.contains(&BasicBlock(0)));
        assert!(invalid.is_empty(), "header is a valid SwitchInt loop");
        assert!(
            multi_latch.is_empty(),
            "single-latch loop is not multi-latch"
        );

        let info = loop_info
            .get(&BasicBlock(0))
            .expect("LoopInfo for header bb0");
        assert_eq!(info.body_entry, BasicBlock(1));
        assert_eq!(info.exit, BasicBlock(3));
        assert_eq!(info.continuing, Some(BasicBlock(2)));
        assert_eq!(info.continue_target, BasicBlock(2));
    }

    /// A back-edge whose target is not a `SwitchInt` loop header (here a `Goto`
    /// self-loop) is reported as an invalid header, not a real loop.
    #[test]
    fn test_back_edges_invalid_header_rejected() {
        // bb0: Goto -> bb1
        // bb1: Goto -> bb1  (self back-edge to a non-SwitchInt block)
        let mut body = Body::new(0, Span::default(), crate::mir::ExecutionModel::GpuKernel);
        body.basic_blocks.push(goto_block(BasicBlock(1)));
        body.basic_blocks.push(goto_block(BasicBlock(1)));

        let (headers, loop_info, invalid, multi_latch) =
            BodyEmitter::detect_loops_and_build_info(&body);

        assert!(
            headers.is_empty(),
            "invalid header must be removed from headers"
        );
        assert!(
            loop_info.is_empty(),
            "no LoopInfo for a non-SwitchInt header"
        );
        assert!(
            invalid.contains(&BasicBlock(1)),
            "self back-edge to a Goto block is an invalid header"
        );
        assert!(
            multi_latch.is_empty(),
            "a single self back-edge is not multi-latch"
        );
    }

    /// A `SwitchInt` header reached by two distinct back-edges (two latches)
    /// cannot be structured for WGSL: only one latch can be the `continuing`
    /// block, so a `continue` would skip a for-loop's increment. It is reported
    /// as a multi-latch header — not a valid loop, not an invalid header.
    #[test]
    fn test_back_edges_multi_latch_reported() {
        // bb0: header  SwitchInt(true -> bb1, otherwise -> bb4)
        // bb1: inner   SwitchInt(true -> bb2, otherwise -> bb3)
        // bb2: latch A Goto -> bb0   (back-edge)
        // bb3: latch B Goto -> bb0   (back-edge)
        // bb4: exit    Return
        let mut body = Body::new(0, Span::default(), crate::mir::ExecutionModel::GpuKernel);
        body.basic_blocks
            .push(loop_header_block(BasicBlock(1), BasicBlock(4)));
        body.basic_blocks
            .push(loop_header_block(BasicBlock(2), BasicBlock(3)));
        body.basic_blocks.push(goto_block(BasicBlock(0)));
        body.basic_blocks.push(goto_block(BasicBlock(0)));
        body.basic_blocks.push(return_block());

        let (headers, loop_info, invalid, multi_latch) =
            BodyEmitter::detect_loops_and_build_info(&body);

        assert!(
            multi_latch.contains(&BasicBlock(0)),
            "header with two latches must be reported as multi-latch"
        );
        assert!(
            !headers.contains(&BasicBlock(0)),
            "a multi-latch header is not a compilable loop header"
        );
        assert!(
            !loop_info.contains_key(&BasicBlock(0)),
            "no LoopInfo is built for a multi-latch header"
        );
        assert!(
            !invalid.contains(&BasicBlock(0)),
            "a multi-latch header is distinct from an invalid (non-SwitchInt) header"
        );
    }

    /// A canonical single-latch while-loop — the latch jumps straight back to
    /// the header (latch == body entry has no separate increment block) — is
    /// classified with `continuing == None` and the header itself as the
    /// continue target. Pins the while-style arm of `classify_loop_header`.
    #[test]
    fn test_back_edges_while_loop_classified() {
        // bb0: header  SwitchInt(true -> bb1, otherwise -> bb2)
        // bb1: body    Goto -> bb0   (back-edge straight to header = while latch)
        // bb2: exit    Return
        let mut body = Body::new(0, Span::default(), crate::mir::ExecutionModel::GpuKernel);
        body.basic_blocks
            .push(loop_header_block(BasicBlock(1), BasicBlock(2)));
        body.basic_blocks.push(goto_block(BasicBlock(0)));
        body.basic_blocks.push(return_block());

        let (headers, loop_info, invalid, multi_latch) =
            BodyEmitter::detect_loops_and_build_info(&body);

        assert_eq!(headers.len(), 1, "one while-loop header expected");
        assert!(invalid.is_empty(), "while header is a valid SwitchInt loop");
        assert!(
            multi_latch.is_empty(),
            "single-latch loop is not multi-latch"
        );

        let info = loop_info
            .get(&BasicBlock(0))
            .expect("LoopInfo for while header bb0");
        assert_eq!(info.body_entry, BasicBlock(1));
        assert_eq!(info.exit, BasicBlock(2));
        assert_eq!(
            info.continuing, None,
            "a while-loop has no separate continuing block"
        );
        assert_eq!(
            info.continue_target,
            BasicBlock(0),
            "a while-loop's continue jumps back to the header"
        );
    }

    /// A back-edge target whose branch is a test inside the loop body, not the
    /// loop's exit test (a loop whose body opens with `if … break` and has no
    /// header of its own), is refused: taking the branch's other arm as the
    /// loop exit would run the wrong iterations.
    #[test]
    fn test_branch_inside_the_body_is_not_taken_for_the_loop_test() {
        // bb0: Goto -> bb1
        // bb1: SwitchInt(true -> bb2, otherwise -> bb3)   the body's `if … break`
        // bb2: Goto -> bb5                                 break
        // bb3: Goto -> bb4                                 rest of the body
        // bb4: Goto -> bb1                                 latch
        // bb5: Return
        let mut body = Body::new(0, Span::default(), crate::mir::ExecutionModel::GpuKernel);
        body.basic_blocks.push(goto_block(BasicBlock(1)));
        body.basic_blocks
            .push(loop_header_block(BasicBlock(2), BasicBlock(3)));
        body.basic_blocks.push(goto_block(BasicBlock(5)));
        body.basic_blocks.push(goto_block(BasicBlock(4)));
        body.basic_blocks.push(goto_block(BasicBlock(1)));
        body.basic_blocks.push(return_block());

        let mut output = String::new();
        let mut source_map = Vec::new();
        let mut tables = TableDeclarations::default();
        let mut structs = StructDeclarations::default();
        let result = BodyEmitter::new(
            &body,
            &[],
            [256, 1, 1],
            &mut output,
            &mut source_map,
            &mut tables,
            &mut structs,
        );
        let Err(error) = result else {
            panic!("a loop whose exit leads back into it must be refused");
        };
        assert!(
            error.to_string().contains("leads back into the loop"),
            "the refusal names why: {error}"
        );
    }

    /// Constructing a `BodyEmitter` over an irreducible / condition-less
    /// back-edge (a header whose terminator is a `Goto`, not a `SwitchInt`)
    /// fails with a diagnostic that names the header and explains WGSL's
    /// structured-loop requirement, rather than a bare "invalid" rejection.
    #[test]
    fn test_irreducible_back_edge_rejected_with_structured_loop_diagnostic() {
        // bb0: Goto -> bb1
        // bb1: Goto -> bb1  (condition-less self back-edge)
        let mut body = Body::new(0, Span::default(), crate::mir::ExecutionModel::GpuKernel);
        body.basic_blocks.push(goto_block(BasicBlock(1)));
        body.basic_blocks.push(goto_block(BasicBlock(1)));

        let mut output = String::new();
        let mut source_map = Vec::new();
        let mut tables = TableDeclarations::default();
        let mut structs = StructDeclarations::default();
        let result = BodyEmitter::new(
            &body,
            &[],
            [256, 1, 1],
            &mut output,
            &mut source_map,
            &mut tables,
            &mut structs,
        );

        let msg = match result {
            Ok(_) => panic!("condition-less back-edge must be rejected"),
            Err(e) => format!("{e:?}"),
        };
        assert!(
            msg.contains("bb1"),
            "diagnostic must name the offending header, got: {msg}"
        );
        assert!(
            msg.contains("structured loop"),
            "diagnostic must explain WGSL's structured-loop requirement, got: {msg}"
        );
    }

    /// Constructing a `BodyEmitter` over a multi-latch loop fails with an
    /// actionable diagnostic naming the offending header, rather than silently
    /// misclassifying the loop as while-style (which would drop the increment).
    #[test]
    fn test_multi_latch_loop_rejected_by_new() {
        let mut body = Body::new(0, Span::default(), crate::mir::ExecutionModel::GpuKernel);
        body.basic_blocks
            .push(loop_header_block(BasicBlock(1), BasicBlock(4)));
        body.basic_blocks
            .push(loop_header_block(BasicBlock(2), BasicBlock(3)));
        body.basic_blocks.push(goto_block(BasicBlock(0)));
        body.basic_blocks.push(goto_block(BasicBlock(0)));
        body.basic_blocks.push(return_block());

        let mut output = String::new();
        let mut source_map = Vec::new();
        let mut tables = TableDeclarations::default();
        let mut structs = StructDeclarations::default();
        let result = BodyEmitter::new(
            &body,
            &[],
            [256, 1, 1],
            &mut output,
            &mut source_map,
            &mut tables,
            &mut structs,
        );

        let msg = match result {
            Ok(_) => panic!("multi-latch loop must be rejected"),
            Err(e) => format!("{e:?}"),
        };
        assert!(
            msg.contains("multiple latches") && msg.contains("bb0"),
            "diagnostic must name the multi-latch header, got: {msg}"
        );
    }

    /// A plain-if shape: the then-block falls through to the otherwise-block, so
    /// `then` is forward-reachable to `otherwise` (the emitter picks a plain
    /// `if`, no `else`). Pins the precomputed reachability against the old BFS.
    #[test]
    fn test_forward_reachable_then_reaches_otherwise() {
        // bb0: SwitchInt(true -> bb1, otherwise -> bb2)
        // bb1: Goto -> bb2   (then falls through to the merge)
        // bb2: Return
        let mut body = Body::new(0, Span::default(), crate::mir::ExecutionModel::GpuKernel);
        body.basic_blocks
            .push(loop_header_block(BasicBlock(1), BasicBlock(2)));
        body.basic_blocks.push(goto_block(BasicBlock(2)));
        body.basic_blocks.push(return_block());

        let mut out = String::new();
        let mut map = Vec::new();
        let mut tables = TableDeclarations::default();
        let mut structs = StructDeclarations::default();
        let em = BodyEmitter::new(
            &body,
            &[],
            [256, 1, 1],
            &mut out,
            &mut map,
            &mut tables,
            &mut structs,
        )
        .expect("acyclic body must build");

        assert!(em.forward_reachable(BasicBlock(1), BasicBlock(2)));
        assert!(em.forward_reachable(BasicBlock(2), BasicBlock(2)));
        assert!(!em.forward_reachable(BasicBlock(2), BasicBlock(1)));
    }

    /// An if-else diamond: neither branch reaches the other, and both converge on
    /// a shared merge block — `find_merge` must return that block.
    #[test]
    fn test_find_merge_diamond() {
        // bb0: SwitchInt(true -> bb1, otherwise -> bb2)
        // bb1: Goto -> bb3 ; bb2: Goto -> bb3 ; bb3: Return
        let mut body = Body::new(0, Span::default(), crate::mir::ExecutionModel::GpuKernel);
        body.basic_blocks
            .push(loop_header_block(BasicBlock(1), BasicBlock(2)));
        body.basic_blocks.push(goto_block(BasicBlock(3)));
        body.basic_blocks.push(goto_block(BasicBlock(3)));
        body.basic_blocks.push(return_block());

        let mut out = String::new();
        let mut map = Vec::new();
        let mut tables = TableDeclarations::default();
        let mut structs = StructDeclarations::default();
        let em = BodyEmitter::new(
            &body,
            &[],
            [256, 1, 1],
            &mut out,
            &mut map,
            &mut tables,
            &mut structs,
        )
        .expect("acyclic body must build");

        assert!(!em.forward_reachable(BasicBlock(1), BasicBlock(2)));
        assert_eq!(
            em.find_merge(BasicBlock(1), BasicBlock(2)),
            Some(BasicBlock(3))
        );
    }

    /// Diverging branches that both `Return` share no forward-reachable block, so
    /// `find_merge` returns `None` (the emitter ends the region there).
    #[test]
    fn test_find_merge_diverging_returns_none() {
        // bb0: SwitchInt(true -> bb1, otherwise -> bb2) ; bb1: Return ; bb2: Return
        let mut body = Body::new(0, Span::default(), crate::mir::ExecutionModel::GpuKernel);
        body.basic_blocks
            .push(loop_header_block(BasicBlock(1), BasicBlock(2)));
        body.basic_blocks.push(return_block());
        body.basic_blocks.push(return_block());

        let mut out = String::new();
        let mut map = Vec::new();
        let mut tables = TableDeclarations::default();
        let mut structs = StructDeclarations::default();
        let em = BodyEmitter::new(
            &body,
            &[],
            [256, 1, 1],
            &mut out,
            &mut map,
            &mut tables,
            &mut structs,
        )
        .expect("acyclic body must build");

        assert_eq!(em.find_merge(BasicBlock(1), BasicBlock(2)), None);
    }

    /// Reachability never follows a loop's back-edge, but the header it reaches
    /// is a valid endpoint. From the latch, the header (bb0) is reachable as an
    /// endpoint, yet the post-loop exit (bb2) behind it is not.
    #[test]
    fn test_forward_reachable_stops_at_loop_header() {
        // bb0: header SwitchInt(true -> bb1, otherwise -> bb2)
        // bb1: latch  Goto -> bb0   (back-edge)
        // bb2: Return
        let mut body = Body::new(0, Span::default(), crate::mir::ExecutionModel::GpuKernel);
        body.basic_blocks
            .push(loop_header_block(BasicBlock(1), BasicBlock(2)));
        body.basic_blocks.push(goto_block(BasicBlock(0)));
        body.basic_blocks.push(return_block());

        let mut out = String::new();
        let mut map = Vec::new();
        let mut tables = TableDeclarations::default();
        let mut structs = StructDeclarations::default();
        let em = BodyEmitter::new(
            &body,
            &[],
            [256, 1, 1],
            &mut out,
            &mut map,
            &mut tables,
            &mut structs,
        )
        .expect("single-latch loop must build");

        // bb0 is a direct successor of the latch → reachable endpoint.
        assert!(em.forward_reachable(BasicBlock(1), BasicBlock(0)));
        // But traversal does not continue through the header to the loop exit.
        assert!(!em.forward_reachable(BasicBlock(1), BasicBlock(2)));
    }

    /// An `if` whose `else` holds a whole loop: bb0 branches, bb1 is the
    /// `then` arm, bb2 enters the loop at bb3, bb4 is its latch, and bb5 is
    /// the block after the `if`.
    fn loop_in_else_branch() -> Body {
        let mut body = Body::new(0, Span::default(), crate::mir::ExecutionModel::GpuKernel);
        body.basic_blocks
            .push(loop_header_block(BasicBlock(1), BasicBlock(2)));
        body.basic_blocks.push(goto_block(BasicBlock(5)));
        body.basic_blocks.push(goto_block(BasicBlock(3)));
        body.basic_blocks
            .push(loop_header_block(BasicBlock(4), BasicBlock(5)));
        body.basic_blocks.push(goto_block(BasicBlock(3)));
        body.basic_blocks.push(return_block());
        body
    }

    /// An edge entering a loop from outside it is walked on through the loop,
    /// so the branch holding the loop reaches the block after the `if` and the
    /// two branches merge there. The loop's own back-edge still stops a walk.
    #[test]
    fn test_a_loop_inside_a_branch_reaches_the_block_after_the_if() {
        let body = loop_in_else_branch();
        let mut out = String::new();
        let mut map = Vec::new();
        let mut tables = TableDeclarations::default();
        let mut structs = StructDeclarations::default();
        let Ok(em) = BodyEmitter::new(
            &body,
            &[],
            [256, 1, 1],
            &mut out,
            &mut map,
            &mut tables,
            &mut structs,
        ) else {
            panic!("a loop inside a branch must build");
        };

        assert!(em.forward_reachable(BasicBlock(2), BasicBlock(5)));
        assert!(!em.forward_reachable(BasicBlock(4), BasicBlock(5)));
        assert_eq!(
            em.find_merge(BasicBlock(1), BasicBlock(2)),
            Some(BasicBlock(5))
        );
    }

    /// A walk that arrives at a block already emitted, which is neither the
    /// block it stops at nor a loop jump, is an internal error rather than a
    /// silent end of the branch.
    #[test]
    fn test_a_walk_reaching_an_emitted_block_is_an_internal_error() {
        let body = loop_in_else_branch();
        let mut out = String::new();
        let mut map = Vec::new();
        let mut tables = TableDeclarations::default();
        let mut structs = StructDeclarations::default();
        let Ok(mut em) = BodyEmitter::new(
            &body,
            &[],
            [256, 1, 1],
            &mut out,
            &mut map,
            &mut tables,
            &mut structs,
        ) else {
            panic!("a loop inside a branch must build");
        };
        let mut visited = HashSet::from([BasicBlock(5)]);

        let Err(error) = em.emit_from(BasicBlock(1), None, &mut visited) else {
            panic!("reaching an emitted block must be refused");
        };
        let message = error.to_string();
        assert!(
            message.contains("bb1")
                && message.contains("bb5")
                && message.contains("already emitted"),
            "the error names the walk and the block: {message}"
        );
    }
}
