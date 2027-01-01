// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! WGSL compilation and validation helpers for GPU tests.
//! These functions compile Miri source to WGSL and validate with `naga`.

use miri::ast::statement::StatementKind;
use miri::codegen::backend::Backend;
use miri::codegen::wgsl::{WgslBackend, WgslOptions};
use miri::mir::lowering::lower_function;
use miri::mir::lowering::Lowered;
use miri::mir::ExecutionModel;
use miri::pipeline::Pipeline;

/// Compile a Miri source with a `forall` or `gpu fn` to WGSL and return the
/// kernel module text. Routes through the real pipeline (`get_mir_bodies_with_rc`,
/// which runs the GpuDevice helper-clone pass) so the emitted module contains
/// exactly the helper functions a real launch would — no test-only divergence.
pub fn compile_to_wgsl(source: &str) -> String {
    compile_to_wgsl_in(source, false)
}

/// [`compile_to_wgsl`] as a `release` build lowers it, where locals carry no
/// names.
pub fn compile_to_wgsl_in(source: &str, release: bool) -> String {
    kernel_wgsl(&Pipeline::new(), source, release)
}

/// [`compile_to_wgsl`] for the program `main` importing `modules`, each a file
/// name beside it and its text.
pub fn compile_project_to_wgsl(main: &str, modules: &[(&str, &str)]) -> String {
    let directory = tempfile::tempdir().expect("a directory for the modules");
    for (name, text) in modules {
        std::fs::write(directory.path().join(name), text).expect("a module is written");
    }
    let pipeline = Pipeline::new().with_source_dir(directory.path().to_path_buf());
    kernel_wgsl(&pipeline, main, false)
}

/// The WGSL module of the kernel `pipeline` lowers `source` to.
fn kernel_wgsl(pipeline: &Pipeline, source: &str, release: bool) -> String {
    compiled_kernel(pipeline, source, release).expect("WGSL backend should succeed")
}

/// What the WGSL backend makes of the kernel `pipeline` lowers `source` to:
/// the module text, or the backend's error.
fn compiled_kernel(
    pipeline: &Pipeline,
    source: &str,
    release: bool,
) -> Result<String, miri::error::CodegenError> {
    let program = pipeline
        .get_gpu_program_in(source, release)
        .expect("lowering failed");
    let bodies = &program.bodies;

    // Mirror `build_kernel_registry`: every kernel module also carries the
    // GpuDevice helper bodies reachable from the kernel.
    let mut module_bodies: Vec<(&str, &_)> = bodies
        .iter()
        .filter(|(_, b)| b.execution_model == ExecutionModel::GpuDevice)
        .map(|(n, b)| (n.as_str(), b))
        .collect();
    let kernel = bodies
        .iter()
        .find(|(_, b)| b.execution_model == ExecutionModel::GpuKernel)
        .expect("expected a synthesized GpuKernel body");
    module_bodies.push((kernel.0.as_str(), &kernel.1));

    let artifact = WgslBackend.compile(
        &module_bodies,
        &WgslOptions {
            device_helpers: program.device_helpers.clone(),
            ..WgslOptions::default()
        },
    )?;
    Ok(String::from_utf8(artifact.bytes).expect("WGSL output is UTF-8"))
}

/// How many kernels `source` compiles: one for each written `forall` that runs
/// on the device, at each set of types it runs at; none when every loop runs on
/// the host.
pub fn kernel_count(source: &str) -> usize {
    let program = Pipeline::new()
        .get_gpu_program_in(source, false)
        .expect("lowering failed");
    (program.bodies.iter())
        .filter(|(_, body)| body.execution_model == ExecutionModel::GpuKernel)
        .count()
}

/// Compile to WGSL and validate with `naga`. Panics if parse or validate fails.
pub fn assert_gpu_wgsl_valid(source: &str) {
    assert_gpu_wgsl_valid_in(source, false);
}

/// [`assert_gpu_wgsl_valid`] as a `release` build lowers the source.
pub fn assert_gpu_wgsl_valid_in(source: &str, release: bool) {
    let wgsl = compile_to_wgsl_in(source, release);
    let module = naga::front::wgsl::parse_str(&wgsl).unwrap_or_else(|err| {
        panic!(
            "naga parse failed: {}\nWGSL:\n{}",
            err.emit_to_string(&wgsl),
            wgsl
        )
    });
    let mut validator = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    );
    validator
        .validate(&module)
        .unwrap_or_else(|err| panic!("naga validate failed: {:?}\nWGSL:\n{}", err, wgsl));
}

/// Validate the kernel WGSL and return the validated naga module and its
/// module-info. Shared by the SPIR-V (Vulkan) and HLSL (D3D) cross-compilers
/// so the portability checks translate the exact same validated IR.
fn validate_kernel_module(source: &str) -> (String, naga::Module, naga::valid::ModuleInfo) {
    let wgsl = compile_to_wgsl(source);
    let module = naga::front::wgsl::parse_str(&wgsl).unwrap_or_else(|err| {
        panic!(
            "naga parse failed: {}\nWGSL:\n{}",
            err.emit_to_string(&wgsl),
            wgsl
        )
    });
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap_or_else(|err| panic!("naga validate failed: {:?}\nWGSL:\n{}", err, wgsl));
    (wgsl, module, info)
}

/// Cross-compile the kernel to SPIR-V (the Vulkan shader form wgpu emits on the
/// Vulkan backend) and return the word stream. Panics if lowering fails, which
/// is what would surface a uniform-layout portability problem on Vulkan.
pub fn compile_kernel_to_spirv(source: &str) -> Vec<u32> {
    let (wgsl, module, info) = validate_kernel_module(source);
    let options = naga::back::spv::Options::default();
    naga::back::spv::write_vec(&module, &info, &options, None).unwrap_or_else(|err| {
        panic!(
            "naga SPIR-V (Vulkan) lowering failed: {:?}\nWGSL:\n{}",
            err, wgsl
        )
    })
}

/// Cross-compile the kernel to HLSL Shader Model 6.0 (the D3D12 shader form wgpu
/// emits on the DX12 backend) and return the source text. Panics if lowering
/// fails, which is what would surface a uniform-layout portability problem on D3D.
pub fn compile_kernel_to_hlsl(source: &str) -> String {
    let (wgsl, module, info) = validate_kernel_module(source);
    let options = naga::back::hlsl::Options::default();
    let pipeline_options = naga::back::hlsl::PipelineOptions::default();
    let mut hlsl = String::new();
    let mut writer = naga::back::hlsl::Writer::new(&mut hlsl, &options, &pipeline_options);
    writer.write(&module, &info, None).unwrap_or_else(|err| {
        panic!(
            "naga HLSL (D3D) lowering failed: {:?}\nWGSL:\n{}",
            err, wgsl
        )
    });
    hlsl
}

/// Compile a Miri source and extract GPU kernel metadata.
/// Returns a JSON-like value with kernel information (simplified for testing).
pub fn compile_to_manifest(source: &str) -> Result<serde_json::Value, String> {
    let pipeline = Pipeline::new();
    let result = pipeline.frontend(source).map_err(|e| format!("{:?}", e))?;
    let func_stmt = result
        .ast
        .body
        .iter()
        .find(
            |stmt| matches!(&stmt.node, StatementKind::FunctionDeclaration(d) if d.name == "main"),
        )
        .ok_or("source must contain 'fn main'".to_string())?;
    let Lowered { lambdas, .. } = lower_function(func_stmt, &result.type_checker, false, false)
        .map_err(|e| format!("{:?}", e))?;

    // Count frame passes
    let mut frame_passes = Vec::new();
    for lambda in &lambdas {
        if lambda.body.execution_model == ExecutionModel::GpuKernel {
            if let Some(backend_md) = &lambda.body.backend_metadata {
                let miri::mir::BackendMetadata::Gpu(gpu_md) = backend_md;
                if gpu_md.is_frame_step {
                    frame_passes.push(serde_json::json!({}));
                }
            }
        }
    }

    Ok(serde_json::json!({
        "framePasses": frame_passes
    }))
}

/// The smallest `i32`, as a WGSL integer literal.
pub const SMALLEST_I32: &str = "-2147483648";

/// The built-in calls of `wgsl` that take the integer literal
/// [`SMALLEST_I32`] as an argument, other than inside a comparison.
///
/// A shader compiler may write that literal into its target as it reads,
/// where `2147483648` fits no 32-bit `int` and so the literal is a wider
/// type: WebKit writes it into Metal as a `long`, and `select(int, long,
/// bool)`, like any built-in mixing the two, matches no overload. A
/// comparison promotes its operands, so `a == -2147483648` stays valid.
pub fn calls_passing_smallest_i32(wgsl: &str) -> Vec<String> {
    let bytes = wgsl.as_bytes();
    wgsl.match_indices(SMALLEST_I32)
        .filter(|(at, _)| {
            let next = bytes.get(at + SMALLEST_I32.len()).copied();
            !next.is_some_and(|c| {
                c.is_ascii_digit() || matches!(c, b'.' | b'e' | b'f' | b'h' | b'l')
            })
        })
        .filter_map(|(at, _)| enclosing_call(wgsl, at, at + SMALLEST_I32.len()))
        .filter(|(callee, argument)| {
            let compared = ["==", "!=", "<", ">", "&&", "||"]
                .iter()
                .any(|operator| argument.contains(operator));
            !compared && !matches!(*callee, "if" | "while" | "switch" | "for" | "return")
        })
        .map(|(callee, argument)| format!("{callee}(..{}..)", argument.trim()))
        .collect()
}

/// The call whose argument holds bytes `at..end` of `wgsl`, and that
/// argument; a parenthesis that only groups the bytes is looked through.
/// `None` when no named call encloses them.
fn enclosing_call(wgsl: &str, mut at: usize, mut end: usize) -> Option<(&str, &str)> {
    let bytes = wgsl.as_bytes();
    loop {
        let (open, start) = argument_start(bytes, at)?;
        let close = argument_end(bytes, end);
        let callee = callee_before(wgsl, open);
        if !callee.is_empty() {
            return Some((callee, &wgsl[start..close]));
        }
        if wgsl[start..close].trim() != wgsl[at..end].trim() {
            return None;
        }
        (at, end) = (open, close + 1);
    }
}

/// The `(` enclosing byte `at` of `bytes` and the start of the argument
/// holding it: just past that `(` or the `,` before it at the same depth.
fn argument_start(bytes: &[u8], at: usize) -> Option<(usize, usize)> {
    let mut depth = 0usize;
    let mut start = None;
    for index in (0..at).rev() {
        match bytes[index] {
            b')' => depth += 1,
            b'(' if depth == 0 => return Some((index, start.unwrap_or(index + 1))),
            b'(' => depth -= 1,
            b',' if depth == 0 && start.is_none() => start = Some(index + 1),
            _ => {}
        }
    }
    None
}

/// The end of the argument that runs on from byte `from` of `bytes`: the `,`
/// or `)` that closes it at its own depth.
fn argument_end(bytes: &[u8], from: usize) -> usize {
    let mut depth = 0usize;
    for (index, byte) in bytes.iter().enumerate().skip(from) {
        match byte {
            b'(' => depth += 1,
            b')' if depth == 0 => return index,
            b')' => depth -= 1,
            b',' if depth == 0 => return index,
            _ => {}
        }
    }
    bytes.len()
}

/// The name called by the `(` at byte `open` of `wgsl`, with any template
/// list (`vec2<i32>`) skipped; empty for a grouping parenthesis.
fn callee_before(wgsl: &str, open: usize) -> &str {
    let mut end = wgsl[..open].trim_end().len();
    if wgsl[..end].ends_with('>') {
        end = wgsl[..end].rfind('<').unwrap_or(end);
    }
    let start = wgsl[..end]
        .rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .map_or(0, |index| index + 1);
    &wgsl[start..end]
}
