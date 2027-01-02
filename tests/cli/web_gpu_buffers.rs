// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! How `miri build --target web-gpu` decides which buffer each kernel binds and
//! what that buffer holds.
//!
//! The browser runs the kernels and nothing else: no host statement executes,
//! so every buffer's contents must be known when the bundle is built, and two
//! bindings are the same buffer only when they are the same device buffer —
//! never because two declarations happen to share a name.

use crate::utils::miri_cmd;
use serde_json::Value;
use std::io::Write;
use std::path::Path;
use tempfile::{NamedTempFile, TempDir};

/// A finished `web-gpu` build: the bundle directory's owner plus the command's
/// outcome.
struct WebBuild {
    _out_dir: TempDir,
    bundle_dir: std::path::PathBuf,
    output: std::process::Output,
}

impl WebBuild {
    fn stderr(&self) -> String {
        String::from_utf8_lossy(&self.output.stderr).into_owned()
    }

    fn manifest(&self) -> Value {
        assert!(
            self.output.status.success(),
            "web-gpu build failed:\n{}",
            self.stderr()
        );
        let text = std::fs::read_to_string(self.bundle_dir.join("bundle.json"))
            .unwrap_or_else(|err| panic!("read manifest: {err}"));
        serde_json::from_str(&text).unwrap_or_else(|err| panic!("parse manifest: {err}"))
    }
}

fn build_web(source: &str, extra_args: &[&str]) -> WebBuild {
    let mut file = NamedTempFile::new().unwrap_or_else(|err| panic!("temp source: {err}"));
    write!(file, "{source}").unwrap_or_else(|err| panic!("write source: {err}"));
    let out_dir = tempfile::tempdir().unwrap_or_else(|err| panic!("temp dir: {err}"));
    let bundle_dir = out_dir.path().join("bundle");
    let output = miri_cmd()
        .arg("build")
        .arg(file.path())
        .args(["--target", "web-gpu", "--out"])
        .arg(&bundle_dir)
        .args(extra_args)
        .output()
        .unwrap_or_else(|err| panic!("spawn miri: {err}"));
    WebBuild {
        _out_dir: out_dir,
        bundle_dir,
        output,
    }
}

fn assert_refused(build: &WebBuild, needles: &[&str]) {
    assert!(
        !build.output.status.success(),
        "web-gpu build must be refused; bundle dir exists: {}",
        Path::new(&build.bundle_dir).exists()
    );
    let stderr = build.stderr();
    for needle in needles {
        assert!(
            stderr.contains(needle),
            "stderr must contain {needle:?}; got:\n{stderr}"
        );
    }
}

fn buffers(manifest: &Value) -> &Vec<Value> {
    manifest["buffers"]
        .as_array()
        .unwrap_or_else(|| panic!("manifest.buffers must be an array: {manifest}"))
}

fn buffer<'m>(manifest: &'m Value, name: &str) -> &'m Value {
    buffers(manifest)
        .iter()
        .find(|b| b["name"] == name)
        .unwrap_or_else(|| panic!("no buffer {name:?} in {manifest}"))
}

/// The buffer names a kernel's bindings resolve to, in binding order.
fn kernel_binding_names(manifest: &Value, entry_index: usize) -> Vec<String> {
    manifest["seed"][entry_index]["bindings"]
        .as_array()
        .unwrap_or_else(|| panic!("seed[{entry_index}].bindings: {manifest}"))
        .iter()
        .map(|b| b["name"].as_str().unwrap_or_default().to_string())
        .collect()
}

const HOST_COMPUTED_INITIALIZER: &str = r#"const N = 4

fn make(k f32) [f32; 4]
    return [k, k + 1.0, k + 2.0, k + 3.0]

gpu let a = make(10.0)
gpu var dst = [0.0, 0.0, 0.0, 0.0]

forall i in 0..N
    dst[i] = a[i] * 2.0

let host = dst
println(f'{host[0]}')
"#;

#[test]
fn web_gpu_refuses_a_buffer_whose_initializer_runs_host_code() {
    let build = build_web(HOST_COMPUTED_INITIALIZER, &[]);
    assert_refused(
        &build,
        &[
            "MER_TAR_010",
            "'a'",
            "cannot be evaluated when the bundle is built",
        ],
    );
}

const SAME_NAME_IN_TWO_FUNCTIONS: &str = r#"fn a()
    gpu var buf = [1.0, 1.0, 1.0, 1.0]
    forall i in 0..4
        buf[i] = buf[i] * 2.0

fn b()
    gpu var buf = [5.0, 6.0, 7.0, 8.0, 9.0, 10.0]
    forall i in 0..6
        buf[i] = buf[i] * 3.0

a()
b()
"#;

#[test]
fn web_gpu_keeps_same_named_buffers_of_different_functions_apart() {
    let manifest = build_web(SAME_NAME_IN_TWO_FUNCTIONS, &[]).manifest();
    assert_eq!(
        buffers(&manifest).len(),
        2,
        "two device buffers: {manifest}"
    );

    let first = kernel_binding_names(&manifest, 0);
    let second = kernel_binding_names(&manifest, 1);
    assert_eq!(first.len(), 1);
    assert_eq!(second.len(), 1);
    assert_ne!(first, second, "each kernel binds its own buffer");

    let lengths: Vec<u64> = [&first[0], &second[0]]
        .iter()
        .map(|name| buffer(&manifest, name)["length"].as_u64().unwrap_or(0))
        .collect();
    let mut sorted = lengths.clone();
    sorted.sort_unstable();
    assert_eq!(sorted, vec![4, 6], "buffer lengths: {manifest}");

    for name in [&first[0], &second[0]] {
        let spec = buffer(&manifest, name);
        let data: Vec<f64> = spec["initialData"]
            .as_array()
            .unwrap_or_else(|| panic!("{name} must carry initialData: {manifest}"))
            .iter()
            .filter_map(Value::as_f64)
            .collect();
        let expected = if spec["length"] == 4 {
            vec![1.0; 4]
        } else {
            vec![5.0, 6.0, 7.0, 8.0, 9.0, 10.0]
        };
        assert_eq!(data, expected, "{name}: {manifest}");
    }
}

const RUNTIME_BOUND: &str = r#"use system.collections.array

fn count() int
    return 1000

fn main()
    let n = count()
    gpu var buf = Array<f32, 1000>()
    gpu forall i in 0..n
        buf[i] = 2.0
"#;

#[test]
fn web_gpu_refuses_a_forall_bound_known_only_at_run_time() {
    let build = build_web(RUNTIME_BOUND, &[]);
    assert_refused(&build, &["MER_TAR_010", "bound of this parallel loop"]);
}

const THREE_BUFFERS: &str = r#"use system.gpu

gpu let a = [1, 2, 3, 4]
gpu let b = [10, 20, 30, 40]
gpu var dst = [0, 0, 0, 0]
gpu forall i in 0..4
    dst[i] = a[i] + b[i]
"#;

#[test]
fn web_gpu_release_bundle_names_buffers_after_their_declarations() {
    let manifest = build_web(THREE_BUFFERS, &["--release"]).manifest();
    for (name, data) in [("a", [1, 2, 3, 4]), ("b", [10, 20, 30, 40])] {
        let spec = buffer(&manifest, name);
        assert_eq!(spec["length"], 4, "{name}: {manifest}");
        let expected: Vec<Value> = data.iter().map(|v| Value::from(*v)).collect();
        assert_eq!(spec["initialData"], Value::from(expected), "{name}");
    }
    assert_eq!(buffer(&manifest, "dst")["length"], 4);
    let mut bound = kernel_binding_names(&manifest, 0);
    bound.sort();
    assert_eq!(bound, ["a", "b", "dst"]);
}

const WIDE_INTEGER_BUFFER: &str = r#"use system.gpu
use system.collections.array

gpu var wide = Array<i64, 4>()
gpu forall i in 0..4
    wide[i] = 7
"#;

#[test]
fn web_gpu_manifest_element_type_is_the_kernel_element_type() {
    let build = build_web(WIDE_INTEGER_BUFFER, &[]);
    let manifest = build.manifest();
    let spec = buffer(&manifest, "wide");
    assert_eq!(
        spec["elemType"], "i32",
        "i64 travels in an i32 lane: {manifest}"
    );
    let wgsl = manifest["seed"][0]["wgsl"].as_str().unwrap_or_default();
    assert!(
        wgsl.contains("array<i32>"),
        "the kernel declares the same element type:\n{wgsl}"
    );
}

const F64_BUFFER: &str = r#"use system.gpu
use system.collections.array

gpu var wide = Array<f64, 4>()
gpu forall i in 0..4
    wide[i] = 1.5
"#;

#[test]
fn web_gpu_refuses_an_element_type_the_browser_cannot_hold() {
    let build = build_web(F64_BUFFER, &[]);
    assert_refused(&build, &["MER_TAR_010", "'wide'", "f64"]);
}

const KERNEL_ON_TWO_BUFFER_SETS: &str = r#"use system.gpu
use system.collections.array

gpu fn fill(dst out Array<int, 4>)
    dst[kernel.global_idx.x] = kernel.global_idx.x + 1

fn main()
    gpu var first = Array<int, 4>()
    gpu var second = Array<int, 4>()
    fill(out first).launch(Dim3(4, 1, 1), Dim3(1, 1, 1))
    fill(out second).launch(Dim3(4, 1, 1), Dim3(1, 1, 1))
"#;

#[test]
fn web_gpu_refuses_a_kernel_launched_on_two_sets_of_buffers() {
    let build = build_web(KERNEL_ON_TWO_BUFFER_SETS, &[]);
    assert_refused(&build, &["MER_TAR_010", "different buffers"]);
}

const KERNEL_ON_ONE_BUFFER_SET: &str = r#"use system.gpu
use system.collections.array

gpu fn fill(dst out Array<int, 4>)
    dst[kernel.global_idx.x] = kernel.global_idx.x + 1

fn main()
    gpu var only = Array<int, 4>()
    fill(out only).launch(Dim3(4, 1, 1), Dim3(1, 1, 1))
"#;

#[test]
fn web_gpu_dispatches_the_literal_grid_of_a_gpu_fn_launch() {
    let manifest = build_web(KERNEL_ON_ONE_BUFFER_SET, &[]).manifest();
    assert_eq!(kernel_binding_names(&manifest, 0), ["only"]);
    assert_eq!(buffer(&manifest, "only")["length"], 4);
    assert_eq!(
        manifest["seed"][0]["workgroups"],
        Value::from(vec![4, 1, 1]),
        "the launch asked for four workgroups: {manifest}"
    );
}

const GPU_FN_RUNTIME_GRID: &str = r#"use system.gpu
use system.collections.array

gpu fn fill(dst out Array<int, 4>)
    dst[kernel.global_idx.x] = kernel.global_idx.x + 1

fn groups() int
    return 4

fn main()
    gpu var only = Array<int, 4>()
    fill(out only).launch(Dim3(groups(), 1, 1), Dim3(1, 1, 1))
"#;

#[test]
fn web_gpu_refuses_a_gpu_fn_launch_whose_grid_is_computed_at_run_time() {
    let build = build_web(GPU_FN_RUNTIME_GRID, &[]);
    assert_refused(&build, &["MER_TAR_010", "the grid of this launch"]);
}

const KERNEL_NEVER_LAUNCHED: &str = r#"use system.gpu
use system.collections.array

gpu fn fill(dst out Array<int, 4>)
    dst[kernel.global_idx.x] = kernel.global_idx.x + 1

fn main()
    gpu var only = Array<int, 4>()
"#;

#[test]
fn web_gpu_refuses_a_kernel_that_is_never_launched() {
    let build = build_web(KERNEL_NEVER_LAUNCHED, &[]);
    assert_refused(&build, &["MER_TAR_010", "never launched"]);
}

const GPU_FN_WITH_SCALAR_ARG: &str = r#"use system.gpu
use system.collections.array

gpu fn fill(dst out Array<f32, 4>, scale f32)
    dst[kernel.global_idx.x] = scale

fn main()
    gpu var dst = Array<f32, 4>()
    fill(out dst, 2.0).launch(Dim3(4, 1, 1), Dim3(1, 1, 1))
"#;

/// The browser runtime binds a scalar-input uniform only for a frame pass, so
/// a launched kernel that reads a scalar argument would fail pipeline creation
/// in the browser.
#[test]
fn web_gpu_refuses_a_gpu_fn_launch_with_a_scalar_argument() {
    let build = build_web(GPU_FN_WITH_SCALAR_ARG, &[]);
    assert_refused(&build, &["MER_TAR_010", "scalar input"]);
}

/// A launch leaving a scalar parameter to its default passes it in the same
/// uniform, so it is refused as the launch writing the value is.
#[test]
fn web_gpu_refuses_a_gpu_fn_launch_leaving_a_scalar_to_its_default() {
    let source = (GPU_FN_WITH_SCALAR_ARG.replace("scale f32)", "scale f32 = 2.0)"))
        .replace("fill(out dst, 2.0)", "fill(out dst)");
    assert_ne!(source, GPU_FN_WITH_SCALAR_ARG);
    let build = build_web(&source, &[]);
    assert_refused(&build, &["MER_TAR_010", "scalar input"]);
}

const FORALL_CAPTURING_A_SCALAR: &str = r#"use system.collections.array

fn main()
    let scale f32 = 2.0
    gpu var buf = Array<f32, 4>()
    gpu forall i in 0..4
        buf[i] = scale
"#;

/// A `forall` outside a frame pass passes a captured scalar in the same
/// scalar-input uniform, which the browser does not bind for it.
#[test]
fn web_gpu_refuses_a_forall_capturing_a_scalar() {
    let build = build_web(FORALL_CAPTURING_A_SCALAR, &[]);
    assert_refused(&build, &["MER_TAR_010", "scalar input"]);
}

/// A one-pass frame program in `main` that captures `let s = 5.0` from the
/// host; the pass body is `body`.
fn frame_capturing_a_scalar(body: &str) -> String {
    format!(
        "use system.gpu\nuse system.collections.array\n\n\
         fn main()\n    let s = 5.0\n    gpu var canvas = Array<f32, 4>()\n    \
         gpu frame\n        forall i in 0..4\n            {body}\n"
    )
}

/// The refusal belongs to the web bundle, which runs no host code: the same
/// program passes `check` and builds for the native target, where the host
/// writes the captured scalar.
#[test]
fn a_frame_pass_capturing_a_scalar_checks_and_builds_for_the_native_target() {
    let source = frame_capturing_a_scalar("canvas[i] = frame.time * 0.0 + s");
    let mut file = NamedTempFile::new().unwrap_or_else(|err| panic!("temp source: {err}"));
    write!(file, "{source}").unwrap_or_else(|err| panic!("write source: {err}"));
    let check = miri_cmd()
        .arg("check")
        .arg(file.path())
        .output()
        .unwrap_or_else(|err| panic!("spawn miri: {err}"));
    assert!(
        check.status.success(),
        "check must accept the program:\n{}",
        String::from_utf8_lossy(&check.stderr)
    );
    let out_dir = tempfile::tempdir().unwrap_or_else(|err| panic!("temp dir: {err}"));
    let build = miri_cmd()
        .arg("build")
        .arg(file.path())
        .arg("--out")
        .arg(out_dir.path().join("native"))
        .output()
        .unwrap_or_else(|err| panic!("spawn miri: {err}"));
    assert!(
        build.status.success(),
        "a native build must accept the program:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
}

/// The browser runs no host code, so the driver writes a frame pass's
/// uniform from the frame's own inputs alone. A captured scalar pooled after
/// them would read zero every frame.
#[test]
fn web_gpu_refuses_a_frame_pass_capturing_a_scalar() {
    let source = frame_capturing_a_scalar("canvas[i] = frame.time * 0.0 + s");
    let build = build_web(&source, &[]);
    assert_refused(
        &build,
        &[
            "MER_TAR_010",
            "scalar input",
            "fold the value into a literal or a `const`",
        ],
    );
}

/// A pass that reads no frame input carries no frame fields, so its captured
/// scalar would sit where the driver writes `frame.time`.
#[test]
fn web_gpu_refuses_a_frame_pass_capturing_a_scalar_and_reading_no_frame_input() {
    let build = build_web(&frame_capturing_a_scalar("canvas[i] = s"), &[]);
    assert_refused(&build, &["MER_TAR_010", "scalar input"]);
}

const FRAME_BLOCK_WITH_A_CAPTURING_PASS: &str = r#"use system.collections.array

fn main()
    let s = 5.0
    gpu var a = Array<f32, 4>()
    gpu var b = Array<f32, 4>()
    gpu frame
        forall i in 0..4
            a[i] = frame.time
        forall i in 0..4
            b[i] = a[i] + s
"#;

/// Every pass of a frame block is held to the rule, not only the first.
#[test]
fn web_gpu_refuses_a_later_pass_of_a_frame_block_capturing_a_scalar() {
    let build = build_web(FRAME_BLOCK_WITH_A_CAPTURING_PASS, &[]);
    assert_refused(&build, &["MER_TAR_010", "scalar input"]);
}

/// As many captured scalars as the frame has inputs, in a pass that reads no
/// frame input: the count alone cannot tell them from the frame's fields.
#[test]
fn web_gpu_refuses_a_frame_pass_capturing_as_many_scalars_as_the_frame_has_inputs() {
    let names: Vec<String> = (0..14).map(|n| format!("c{n}")).collect();
    let lets: String = names
        .iter()
        .map(|name| format!("    let {name} = 1.0\n"))
        .collect();
    let source = format!(
        "use system.collections.array\n\nfn main()\n{lets}    gpu var canvas = Array<f32, 4>()\n    \
         gpu frame\n        forall i in 0..4\n            canvas[i] = {}\n",
        names.join(" + ")
    );
    let build = build_web(&source, &[]);
    assert_refused(&build, &["MER_TAR_010", "scalar input"]);
}

const FRAME_PASS_READING_A_CONST: &str = r#"use system.collections.array

const S = 5.0

fn main()
    gpu var canvas = Array<f32, 4>()
    gpu frame
        forall i in 0..4
            canvas[i] = frame.time * 0.0 + S
"#;

/// The repair: a `const` is read as the value it stands for, so the pass
/// captures nothing and its uniform holds the frame's inputs alone.
#[test]
fn web_gpu_bundles_a_frame_pass_reading_a_const() {
    let manifest = build_web(FRAME_PASS_READING_A_CONST, &[]).manifest();
    let pass = &manifest["framePasses"][0];
    let inputs = pass["inputs"].as_array().map_or(0, Vec::len);
    let wgsl = pass["wgsl"].as_str().unwrap_or_default();
    let struct_fields = wgsl
        .split("struct _Inputs {")
        .nth(1)
        .and_then(|rest| rest.split('}').next())
        .map_or(0, |fields| fields.matches(':').count());
    assert_eq!(
        struct_fields, inputs,
        "the pass's uniform holds exactly the inputs the driver writes:\n{wgsl}"
    );
}

/// The numbers a buffer's `initialData` holds.
fn initial_data(manifest: &Value, name: &str) -> Vec<f64> {
    buffer(manifest, name)["initialData"]
        .as_array()
        .unwrap_or_else(|| panic!("{name} must carry initialData: {manifest}"))
        .iter()
        .filter_map(Value::as_f64)
        .collect()
}

/// A program that declares `spots`, runs `writes` at the top level, then
/// doubles `spots` in a frame pass.
fn loose_buffer_written(writes: &str) -> String {
    format!(
        "gpu var spots = [1.0, 2.0, 3.0, 4.0]
{writes}
gpu frame
    forall i in 0..4
        spots[i] = spots[i] * 2.0
"
    )
}

/// The browser runs no host code, so the bundle starts a buffer with what
/// the host holds in it when the first kernel runs: the value of the
/// top-level assignment, not the declaration's.
#[test]
fn web_gpu_bundles_the_value_a_top_level_assignment_gives_a_buffer() {
    let source = loose_buffer_written("spots = [10.0, 20.0, 30.0, 40.0]");
    let manifest = build_web(&source, &[]).manifest();
    assert_eq!(initial_data(&manifest, "spots"), [10.0, 20.0, 30.0, 40.0]);
}

/// Top-level assignments run in order: the bundle holds the last.
#[test]
fn web_gpu_bundles_the_value_of_the_last_of_two_top_level_assignments() {
    let source = loose_buffer_written(
        "spots = [10.0, 20.0, 30.0, 40.0]
spots = [5.0, 6.0, 7.0, 8.0]",
    );
    let manifest = build_web(&source, &[]).manifest();
    assert_eq!(initial_data(&manifest, "spots"), [5.0, 6.0, 7.0, 8.0]);
}

/// A `const` is the value it stands for, also one computed from others and
/// one negated where it is read.
#[test]
fn web_gpu_bundles_an_assignment_of_constants() {
    let source = format!(
        "const K = 3.5 * 2.0\n{}",
        loose_buffer_written("spots = [K, -K, 3.0, 4.0]")
    );
    let manifest = build_web(&source, &[]).manifest();
    assert_eq!(initial_data(&manifest, "spots"), [7.0, -7.0, 3.0, 4.0]);
}

/// A `const` array is the literal it stands for.
#[test]
fn web_gpu_bundles_an_assignment_of_a_const_array() {
    let source = format!(
        "const INIT [f32; 4] = [10.0, 20.0, 30.0, 40.0]\n{}",
        loose_buffer_written("spots = INIT")
    );
    let manifest = build_web(&source, &[]).manifest();
    assert_eq!(initial_data(&manifest, "spots"), [10.0, 20.0, 30.0, 40.0]);
}

/// A value computed while the program runs cannot be bundled, and the write
/// is refused where it is written, naming the buffer.
#[test]
fn web_gpu_refuses_a_top_level_assignment_computed_at_run_time() {
    let source = format!(
        "fn make(k f32) [f32; 4]
    return [k, k + 1.0, k + 2.0, k + 3.0]

{}",
        loose_buffer_written("spots = make(10.0)")
    );
    let build = build_web(&source, &[]);
    assert_refused(
        &build,
        &["MER_TAR_010", "'spots'", "spots = make(10.0)", "a literal"],
    );
}

/// A write after a kernel has run on the buffer cannot be carried: the
/// bundle gives a buffer one set of contents, before its first kernel.
#[test]
fn web_gpu_refuses_a_top_level_assignment_after_a_kernel_on_the_buffer() {
    let source = "gpu var spots = [1.0, 2.0, 3.0, 4.0]
gpu forall i in 0..4
    spots[i] = spots[i] * 2.0
spots = [10.0, 20.0, 30.0, 40.0]
gpu frame
    forall i in 0..4
        spots[i] = spots[i] + 1.0
";
    let build = build_web(source, &[]);
    assert_refused(
        &build,
        &[
            "MER_TAR_010",
            "'spots'",
            "after a kernel",
            "before its first kernel",
        ],
    );
}

/// A write that runs only on some paths has no one value to bundle.
#[test]
fn web_gpu_refuses_an_assignment_under_a_condition() {
    let source = loose_buffer_written(
        "const ON = true
if ON
    spots = [10.0, 20.0, 30.0, 40.0]",
    );
    let build = build_web(&source, &[]);
    assert_refused(&build, &["MER_TAR_010", "'spots'"]);
}

/// A program whose struct `bloom` keeps each Array field in a device buffer
/// of its own, runs `writes` at the top level, then adds `spots` into
/// `rows` in a frame pass.
fn field_group_written(writes: &str) -> String {
    format!(
        "use system.collections.array

struct Bloom
    spots Array<f32, 4>
    rows Array<f32, 4>

gpu var bloom = Bloom(spots: [1.0, 2.0, 3.0, 4.0], rows: [0.0, 0.0, 0.0, 0.0])
{writes}
gpu frame
    forall i in 0..4
        bloom.rows[i] = bloom.rows[i] + bloom.spots[i]
"
    )
}

/// Assigning a gpu struct a constructor of constants gives each field's
/// buffer the argument that initializes it.
#[test]
fn web_gpu_bundles_the_fields_a_top_level_assignment_gives_a_struct() {
    let source = field_group_written(
        "bloom = Bloom(spots: [10.0, 20.0, 30.0, 40.0], rows: [5.0, 5.0, 5.0, 5.0])",
    );
    let manifest = build_web(&source, &[]).manifest();
    assert_eq!(
        initial_data(&manifest, "bloom.spots"),
        [10.0, 20.0, 30.0, 40.0]
    );
    assert_eq!(initial_data(&manifest, "bloom.rows"), [5.0; 4]);
}

/// A whole-struct assignment, then one to a field: each field holds the
/// last value written to it.
#[test]
fn web_gpu_bundles_the_last_value_written_to_each_field() {
    let source = field_group_written(
        "bloom = Bloom(spots: [10.0, 20.0, 30.0, 40.0], rows: [5.0, 5.0, 5.0, 5.0])
bloom.spots = [7.0, 8.0, 9.0, 10.0]",
    );
    let manifest = build_web(&source, &[]).manifest();
    assert_eq!(
        initial_data(&manifest, "bloom.spots"),
        [7.0, 8.0, 9.0, 10.0]
    );
    assert_eq!(initial_data(&manifest, "bloom.rows"), [5.0; 4]);
}

/// A field assigned a value computed at run time is refused, naming it.
#[test]
fn web_gpu_refuses_a_field_assignment_computed_at_run_time() {
    let source = format!(
        "fn make(k f32) Array<f32, 4>
    return [k, k, k, k]

{}",
        field_group_written("bloom.spots = make(2.0)")
    );
    let build = build_web(&source, &[]);
    assert_refused(&build, &["MER_TAR_010", "'bloom.spots'"]);
}

/// A program whose `ships` buffer holds structs with a `bool` field, two
/// `bool` constants beside it, `writes` run at the top level, then a frame
/// pass that fuels the ships alive.
fn ships_written(element: &str, writes: &str) -> String {
    format!(
        "struct Ship
    alive bool
    fuel f32

const ON = true
const OFF = not ON

gpu var ships = [{element}, Ship(OFF, 2.5)]
{writes}
gpu frame
    forall i in 0..2
        if ships[i].alive
            ships[i].fuel = ships[i].fuel + 1.0
"
    )
}

/// A `bool` constant is the value it stands for, as a literal is: 1 or 0,
/// named or passed by position, also one computed from another.
#[test]
fn web_gpu_bundles_a_bool_const_in_a_struct_element() {
    let source = ships_written("Ship(alive: ON, fuel: 1.5)", "");
    let manifest = build_web(&source, &[]).manifest();
    assert_eq!(initial_data(&manifest, "ships"), [1.0, 1.5, 0.0, 2.5]);
}

/// A top-level assignment of `bool` constants gives the buffer its value.
#[test]
fn web_gpu_bundles_a_top_level_assignment_of_bool_consts() {
    let source = ships_written(
        "Ship(alive: true, fuel: 1.5)",
        "ships = [Ship(alive: OFF, fuel: 3.0), Ship(ON, 4.0)]",
    );
    let manifest = build_web(&source, &[]).manifest();
    assert_eq!(initial_data(&manifest, "ships"), [0.0, 3.0, 1.0, 4.0]);
}

/// A `bool` computed while the program runs cannot be bundled.
#[test]
fn web_gpu_refuses_a_bool_field_computed_at_run_time() {
    let source = format!(
        "fn alive() bool
    return true

{}",
        ships_written("Ship(alive: alive(), fuel: 1.5)", "")
    );
    let build = build_web(&source, &[]);
    assert_refused(&build, &["MER_TAR_010", "'ships'"]);
}
