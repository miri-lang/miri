// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The ranges a `forall` pass of a `gpu frame` iterates.
//!
//! A frame pass takes every range spelling an ordinary `forall` does: one, two
//! or three ranges, bounded by literals, by `const`s or by values known only at
//! run time. A pass over two or three ranges dispatches a 2-D or 3-D grid, on
//! the host and in a web bundle alike, and a 2-D pass that writes the painted
//! buffer declares the canvas it paints.

use super::bundle_validation::{build_bundle_to_tempdir, read_manifest, validate_wgsl};
use super::device::assert_gpu_runs_with_output;
use super::helpers::{assert_gpu_wgsl_valid, compile_to_wgsl};
use crate::integration::utils::{assert_refused_at, assert_type_checks};

/// A pass over two literal ranges, each thread writing the element of its own
/// pixel.
const TWO_LITERAL_RANGES: &str = r#"use system.io
use system.collections.array

fn main()
    gpu var picture = Array<f32, 64>()

    gpu frame
        forall x, y in 0..8, 0..8
            picture[y * 8 + x] = (x + y * 10) as f32

    let host = picture
    println(f"{host[0]} {host[9]} {host[63]}")
"#;

/// A non-square pass bounded by `const`s.
const TWO_CONST_RANGES: &str = r#"use system.io
use system.collections.array

const W = 40
const H = 20

fn main()
    gpu var picture = Array<f32, 800>()

    gpu frame
        forall x, y in 0..W, 0..H
            picture[y * W + x] = (x + y * 100) as f32

    let host = picture
    println(f"{host[0]} {host[41]} {host[799]}")
"#;

/// A pass over three literal ranges.
const THREE_RANGES: &str = r#"use system.io
use system.collections.array

fn main()
    gpu var cube = Array<f32, 1024>()

    gpu frame
        forall x, y, z in 0..16, 0..8, 0..8
            cube[(z * 8 + y) * 16 + x] = (x + y * 10 + z * 100) as f32

    let host = cube
    println(f"{host[0]} {host[145]} {host[1023]}")
"#;

/// A pass over two ranges whose ends are known only at run time, reading a
/// frame input beside its loop bounds.
const TWO_RUNTIME_RANGES: &str = r#"use system.io
use system.collections.array

fn main()
    let w = 8
    let h = 4

    gpu var picture = Array<f32, 32>()

    gpu frame
        forall x, y in 0..w, 0..h
            picture[y * w + x] = (x + y * 10) as f32 + frame.time

    let host = picture
    println(f"{host[0]} {host[9]} {host[31]}")
"#;

/// A pass whose start is known only at run time, and one over an inclusive
/// literal range.
const RUNTIME_STARTS: &str = r#"use system.io
use system.collections.array

fn main()
    let s = 2

    gpu var picture = Array<f32, 16>()

    gpu frame
        forall x in s..8
            picture[x] = x as f32
        forall x in 8..=15
            picture[x] = (x * 10) as f32

    let host = picture
    println(f"{host[1]} {host[2]} {host[7]} {host[8]} {host[15]}")
"#;

/// A pass whose start is a negative literal: an index is never negative.
const NEGATIVE_START: &str = r#"use system.collections.array

fn main()
    gpu var picture = Array<f32, 16>()

    gpu frame
        forall x in -4..4
            picture[x + 12] = x as f32
"#;

/// A one-range pass whose end is known only at run time, reading a frame
/// input: its loop bound binds ahead of the frame inputs, where the host binds
/// it.
const ONE_RUNTIME_RANGE: &str = r#"use system.io
use system.collections.array

fn main()
    let n = 4
    gpu var b = [0.0, 0.0, 0.0, 0.0]
    gpu frame i in 0..n:
        b[i] = i as f32 + frame.time
    let h = b
    println(f"{h[0]} {h[3]}")
"#;

/// The single frame kernel `source` lowers to, with its GPU metadata.
fn frame_kernel_metadata(source: &str) -> miri::mir::GpuBodyMetadata {
    let bodies = miri::pipeline::Pipeline::new()
        .get_gpu_mir_bodies(source)
        .expect("lowering failed");
    let kernel = bodies
        .iter()
        .find(|(_, b)| b.execution_model == miri::mir::ExecutionModel::GpuKernel)
        .expect("expected a frame kernel");
    let Some(miri::mir::BackendMetadata::Gpu(meta)) = &kernel.1.backend_metadata else {
        panic!("frame kernel carries no GPU metadata");
    };
    assert!(meta.is_frame_step, "the kernel is not a frame step");
    meta.clone()
}

#[test]
fn gpu_frame_pass_over_two_literal_ranges_compiles() {
    assert_type_checks(TWO_LITERAL_RANGES);
    assert_gpu_wgsl_valid(TWO_LITERAL_RANGES);
}

#[test]
fn gpu_frame_pass_over_two_ranges_dispatches_a_2d_grid() {
    let meta = frame_kernel_metadata(TWO_CONST_RANGES);
    assert_eq!(meta.workgroup_size, Some([16, 16, 1]));
    assert_eq!(meta.grid_size, Some([3, 2, 1]));
    assert_eq!(meta.logical_extent, Some([40, 20, 1]));
    assert_gpu_wgsl_valid(TWO_CONST_RANGES);
}

#[test]
fn gpu_frame_pass_over_three_ranges_dispatches_a_3d_grid() {
    let meta = frame_kernel_metadata(THREE_RANGES);
    assert_eq!(meta.workgroup_size, Some([8, 8, 4]));
    assert_eq!(meta.grid_size, Some([2, 1, 2]));
    assert_gpu_wgsl_valid(THREE_RANGES);
}

/// The host binds each loop-bound uniform right after the storage buffers and
/// the pooled scalar inputs last, so a pass that reads a frame input beside
/// runtime bounds must declare its bounds ahead of its inputs.
#[test]
fn gpu_frame_pass_over_runtime_ranges_binds_its_bounds_before_its_inputs() {
    assert_type_checks(TWO_RUNTIME_RANGES);
    assert_eq!(frame_kernel_metadata(TWO_RUNTIME_RANGES).grid_size, None);
    let wgsl = compile_to_wgsl(TWO_RUNTIME_RANGES);
    let binding_of = |name: &str| {
        let line = wgsl
            .lines()
            .find(|line| line.contains("@binding") && line.contains(name))
            .unwrap_or_else(|| panic!("no binding for {name}:\n{wgsl}"));
        let digits: String = line["@binding(".len() + line.find("@binding(").unwrap_or(0)..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        digits
            .parse::<u32>()
            .unwrap_or_else(|_| panic!("binding index in {line}"))
    };
    let inputs = binding_of("_Inputs");
    assert!(
        binding_of("_bound_x") < inputs && binding_of("_bound_y") < inputs,
        "a loop bound binds after the scalar inputs:\n{wgsl}"
    );
    assert_gpu_wgsl_valid(TWO_RUNTIME_RANGES);
}

#[test]
fn gpu_frame_pass_with_runtime_start_compiles() {
    assert_type_checks(RUNTIME_STARTS);
    assert_gpu_wgsl_valid(RUNTIME_STARTS);
}

#[test]
fn gpu_frame_pass_over_a_negative_literal_start_is_refused() {
    let refusal = assert_refused_at(NEGATIVE_START, "MER_TAR_005", "forall x in -4..4");
    assert!(
        refusal.message.contains("holds a negative index -4"),
        "{}",
        refusal.message
    );
}

#[test]
fn web_bundle_frame_pass_over_two_ranges_records_its_grid_and_canvas() {
    let manifest = read_manifest(&build_bundle_to_tempdir(TWO_CONST_RANGES));
    let pass = &manifest["framePasses"][0];
    assert_eq!(
        pass["workgroups"],
        serde_json::json!([3, 2, 1]),
        "{manifest}"
    );
    validate_wgsl(pass["wgsl"].as_str().expect("the pass carries its WGSL"));
    assert_eq!(manifest["canvas"]["width"], 40, "{manifest}");
    assert_eq!(manifest["canvas"]["height"], 20, "{manifest}");
}

#[test]
fn web_bundle_frame_pass_over_three_ranges_records_its_grid() {
    let manifest = read_manifest(&build_bundle_to_tempdir(THREE_RANGES));
    let pass = &manifest["framePasses"][0];
    assert_eq!(
        pass["workgroups"],
        serde_json::json!([2, 1, 2]),
        "{manifest}"
    );
    validate_wgsl(pass["wgsl"].as_str().expect("the pass carries its WGSL"));
}

/// A web bundle dispatches a grid fixed when it is built, so a pass over a
/// range known only at run time is refused at the pass, with the repair.
#[test]
fn web_bundle_refuses_a_frame_pass_over_runtime_ranges() {
    use miri::codegen::backend::BuildTarget;
    use miri::pipeline::BuildOptions;
    let out = tempfile::tempdir().expect("a bundle directory");
    let opts = BuildOptions {
        target: BuildTarget::WebGpu,
        out_path: Some(out.path().join("bundle")),
        release: false,
        opt_level: 0,
        preserve_frame_pointers: false,
        cpu_backend: Default::default(),
        emit_native_host: false,
        emit: Vec::new(),
    };
    let error = miri::pipeline::Pipeline::new()
        .build(TWO_RUNTIME_RANGES, &opts)
        .expect_err("a runtime-bound frame pass has no web bundle");
    let text = format!("{error:?}");
    assert!(
        text.contains("known only at run time") && text.contains("bound the loop with a literal"),
        "{text}"
    );
    let pass_line = TWO_RUNTIME_RANGES
        .lines()
        .position(|line| line.contains("forall x, y"))
        .expect("the pass is in the program");
    let miri::error::CompilerError::Lowering(refusal) = &error else {
        panic!("the refusal is not a lowering refusal: {text}");
    };
    let span = refusal.span;
    let line = TWO_RUNTIME_RANGES[..span.start].matches('\n').count();
    assert_eq!(line, pass_line, "refused away from the pass: {text}");
}

#[test]
fn gpu_frame_pass_over_two_literal_ranges_writes_every_pixel() {
    assert_gpu_runs_with_output(TWO_LITERAL_RANGES, "0.0 11.0 77.0");
}

#[test]
fn gpu_frame_pass_over_two_const_ranges_writes_every_pixel() {
    assert_gpu_runs_with_output(TWO_CONST_RANGES, "0.0 101.0 1939.0");
}

#[test]
fn gpu_frame_pass_over_three_ranges_writes_every_cell() {
    assert_gpu_runs_with_output(THREE_RANGES, "0.0 111.0 785.0");
}

#[test]
fn gpu_frame_pass_over_runtime_ranges_writes_every_pixel() {
    assert_gpu_runs_with_output(TWO_RUNTIME_RANGES, "0.0 11.0 37.0");
}

#[test]
fn gpu_frame_pass_with_runtime_start_writes_from_its_start() {
    assert_gpu_runs_with_output(RUNTIME_STARTS, "0.0 2.0 7.0 80.0 150.0");
}

#[test]
fn gpu_frame_pass_over_a_runtime_range_reads_its_frame_inputs() {
    assert_gpu_runs_with_output(ONE_RUNTIME_RANGE, "0.0 3.0");
}
