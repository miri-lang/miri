// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use miri_runtime_gpu::context::GpuError;
use miri_runtime_gpu::launch::*;
use wgpu::Features;

#[test]
fn readback_and_upload_of_a_null_array_copy_nothing() {
    // A null header names no host array, so there is nothing to copy either
    // way, and no device is needed to learn that.
    assert!(unsafe { read_back_resident(1, std::ptr::null()) }.is_ok());
    assert!(unsafe { upload_resident(1, std::ptr::null()) }.is_ok());
}

#[test]
fn scalar_scan_matches_whole_tokens_only() {
    assert!(wgsl_uses_scalar("var<storage> a: array<i64>;", "i64"));
    assert!(wgsl_uses_scalar("let x = f64(1.0);", "f64"));
    assert!(!wgsl_uses_scalar("var v: vec4<f32>;", "f64"));
    // A 64-bit keyword embedded in a longer identifier is not a match.
    assert!(!wgsl_uses_scalar("var xi64y: i32;", "i64"));
    assert!(!wgsl_uses_scalar("var i64x: i32;", "i64"));
}

#[test]
fn i64_kernel_refused_without_shader_int64() {
    let wgsl = "@group(0) @binding(0) var<storage, read_write> a: array<i64>;";
    let err = check_required_shader_features(wgsl, Features::empty())
        .expect_err("i64 kernel must be refused when SHADER_INT64 is absent");
    assert!(matches!(err, GpuError::UnsupportedScalar(_)));
}

#[test]
fn f64_kernel_refused_without_shader_f64() {
    let wgsl = "@group(0) @binding(0) var<storage, read_write> a: array<f64>;";
    let err = check_required_shader_features(wgsl, Features::SHADER_INT64)
        .expect_err("f64 kernel must be refused when SHADER_F64 is absent");
    assert!(matches!(err, GpuError::UnsupportedScalar(_)));
}

#[test]
fn scalar_kernel_passes_when_features_present() {
    let wgsl = "var<storage> a: array<i64>; var<storage> b: array<f64>;";
    let enabled = Features::SHADER_INT64 | Features::SHADER_F64;
    assert!(check_required_shader_features(wgsl, enabled).is_ok());
}

#[test]
fn i32_kernel_needs_no_64bit_feature() {
    let wgsl = "@group(0) @binding(0) var<storage, read_write> a: array<i32>;";
    assert!(check_required_shader_features(wgsl, Features::empty()).is_ok());
}

#[test]
fn readback_of_unbacked_handle_is_a_noop_success() {
    // A handle never captured by a launch has no resident buffer; the
    // host array is already authoritative, so the readback succeeds
    // without touching the device.
    let mut bytes = [0u8; 16];
    let header = MiriArrayHeader {
        data: bytes.as_mut_ptr(),
        elem_count: 4,
        elem_size: 4,
    };
    assert!(unsafe { read_back_resident(u64::MAX, &header) }.is_ok());
    assert_eq!(bytes, [0u8; 16]);
}

#[test]
fn upload_of_unbacked_handle_is_a_noop_success() {
    // A handle with no resident buffer keeps its host array as the
    // authoritative copy: the first launch that captures it uploads it, so
    // the upload needs no device.
    let mut bytes = [1u8; 16];
    let header = MiriArrayHeader {
        data: bytes.as_mut_ptr(),
        elem_count: 4,
        elem_size: 4,
    };
    assert!(unsafe { upload_resident(u64::MAX, &header) }.is_ok());
    assert!(unsafe { upload_resident(0, &header) }.is_ok());
}

/// The `WireConversion` code that rounds a host `f64` into an `f32` lane.
const DEMOTE_F64: u8 = 7;
/// The `WireConversion` code that copies bytes unchanged.
const IDENTITY: u8 = 0;

/// Doubles a read-only `f32` input into a read-write output, one thread per
/// element of a four-element launch.
const DOUBLE_KERNEL: &str = "
@group(0) @binding(0) var<storage, read> input: array<f32>;
@group(0) @binding(1) var<storage, read_write> output: array<f32>;

@compute @workgroup_size(4)
fn double_input(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x;
    if i < 4u {
        output[i] = input[i] * 2.0;
    }
}
";

/// A host-resident capture of one launch: where its bytes are, how many there
/// are, whether the kernel only reads it, and its element conversion code.
struct TransientCapture {
    data: *mut u8,
    byte_len: usize,
    read_only: bool,
    conversion: u8,
}

/// Launches `DOUBLE_KERNEL` over `captures`, every one host-resident, and
/// returns the launch's status (1 on success).
fn launch_double_kernel(captures: &[TransientCapture]) -> u8 {
    let data: Vec<*mut u8> = captures.iter().map(|c| c.data).collect();
    let byte_lens: Vec<usize> = captures.iter().map(|c| c.byte_len).collect();
    let handles = vec![0u64; captures.len()];
    let read_only: Vec<u8> = captures.iter().map(|c| u8::from(c.read_only)).collect();
    let conversions: Vec<u8> = captures.iter().map(|c| c.conversion).collect();
    let entry = "double_input";
    let desc = GpuLaunchDesc {
        wgsl_ptr: DOUBLE_KERNEL.as_ptr(),
        wgsl_len: DOUBLE_KERNEL.len(),
        entry_ptr: entry.as_ptr(),
        entry_len: entry.len(),
        grid_x: 1,
        grid_y: 1,
        grid_z: 1,
        block_x: 4,
        block_y: 1,
        block_z: 1,
        num_bufs: captures.len(),
        buf_data_ptrs: data.as_ptr(),
        buf_byte_lens: byte_lens.as_ptr(),
        buf_handle_ids: handles.as_ptr(),
        buf_read_only: read_only.as_ptr(),
        buf_wire_conversion: conversions.as_ptr(),
        uniform_bound_present: 0,
        uniform_bound_x_value: 0,
        uniform_bound_y_value: 0,
        uniform_bound_z_value: 0,
        scalar_inputs_ptr: std::ptr::null(),
        scalar_inputs_len: 0,
        uniform_start_x_value: 0,
        uniform_start_y_value: 0,
        uniform_start_z_value: 0,
    };
    unsafe { miri_gpu_launch_inline(&desc) }
}

fn output_capture(output: &mut [f32; 4]) -> TransientCapture {
    TransientCapture {
        data: output.as_mut_ptr().cast(),
        byte_len: std::mem::size_of_val(output),
        read_only: false,
        conversion: IDENTITY,
    }
}

fn assert_doubled(output: &[f32; 4], input: [f32; 4]) {
    for (got, x) in output.iter().zip(input) {
        assert!(
            (got - x * 2.0).abs() < 1e-6,
            "{output:?} is not {input:?} doubled"
        );
    }
}

/// A capture the kernel only reads keeps its host bytes: the launch never
/// copies the device lane back over them. An `f64` input travels in an `f32`
/// lane, so a copy back would round every element the kernel never wrote.
#[test]
fn a_read_only_transient_capture_keeps_its_host_bytes() {
    if miri_runtime_gpu::context::miri_gpu_init() == 0 {
        eprintln!("no GPU adapter; skipping a_read_only_transient_capture_keeps_its_host_bytes");
        return;
    }
    let mut input: [f64; 4] = [0.1, 0.2, 0.3, 0.4];
    let mut output = [0.0f32; 4];
    let input_capture = TransientCapture {
        data: input.as_mut_ptr().cast(),
        byte_len: std::mem::size_of_val(&input),
        read_only: true,
        conversion: DEMOTE_F64,
    };
    let status = launch_double_kernel(&[input_capture, output_capture(&mut output)]);
    assert_eq!(status, 1, "the launch failed");
    assert_eq!(
        input,
        [0.1, 0.2, 0.3, 0.4],
        "the read-only input was written back"
    );
    assert_doubled(&output, [0.1, 0.2, 0.3, 0.4]);
}

/// Input that lives in read-only memory, as a constant table does.
static READ_ONLY_INPUT: [f32; 4] = [1.0, 2.0, 3.0, 4.0];

/// A read-only capture whose host bytes are in read-only memory launches
/// safely: nothing writes to them, so the launch cannot fault on a write-back,
/// and the written output is still read back.
#[test]
fn a_read_only_capture_in_read_only_memory_launches() {
    if miri_runtime_gpu::context::miri_gpu_init() == 0 {
        eprintln!("no GPU adapter; skipping a_read_only_capture_in_read_only_memory_launches");
        return;
    }
    let mut output = [0.0f32; 4];
    let input_capture = TransientCapture {
        data: READ_ONLY_INPUT.as_ptr().cast_mut().cast(),
        byte_len: std::mem::size_of_val(&READ_ONLY_INPUT),
        read_only: true,
        conversion: IDENTITY,
    };
    let status = launch_double_kernel(&[input_capture, output_capture(&mut output)]);
    assert_eq!(status, 1, "the launch failed");
    assert_doubled(&output, READ_ONLY_INPUT);
}
