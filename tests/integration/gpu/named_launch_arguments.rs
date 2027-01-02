// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A `gpu fn` launch binds named arguments the way an ordinary call does:
//! each argument goes to the parameter it names, whatever order it is written
//! in, so the kernel's buffers, their read/write flags and its scalar lanes
//! come out as they do for the same call written positionally. A wrong or a
//! repeated name is refused as an ordinary call refuses it.

use miri::mir::{Body, Operand, TerminatorKind};

use super::bundle_validation::{build_bundle_to_tempdir, read_manifest};
use super::device::assert_gpu_runs_with_output;
use crate::integration::utils::assert_compiler_error;
use crate::mir::utils::mir_lower_main;

/// A program launching `scale`, whose `out` parameter is declared second,
/// with the launch's argument list `call`.
fn scale_program(call: &str) -> String {
    format!(
        "
use system.collections.array

gpu fn scale(src Array<f32, 4>, dst out Array<f32, 4>)
    let i = kernel.thread_idx.x
    dst[i] = src[i] * 2.0

fn main()
    gpu let src Array<f32, 4> = [1.0, 2.0, 3.0, 4.0]
    gpu var dst = Array<f32, 4>()
    scale({call}).launch(Dim3(1, 1, 1), Dim3(4, 1, 1))
    let host = dst
    println(f\"{{host[0]}} {{host[1]}} {{host[2]}} {{host[3]}}\")
"
    )
}

/// A program launching `shift`, whose buffer sits between two scalar
/// parameters, with the launch's argument list `call`.
fn shift_program(call: &str) -> String {
    format!(
        "
use system.collections.array

gpu fn shift(factor f32, dst out Array<f32, 4>, offset int)
    let i = kernel.thread_idx.x
    if i < 4
        dst[i] = factor * (i + offset) as f32

fn main()
    gpu var dst = Array<f32, 4>()
    let offset = 10
    shift({call}).launch(Dim3(1, 1, 1), Dim3(4, 1, 1))
    let host = dst
    println(f'{{host[0]}} {{host[3]}}')
"
    )
}

/// What the launch in `body` binds: each buffer as the name of the binding it
/// passes and whether it is bound read-only, in binding order, and the type
/// of each scalar input, in lane order.
pub(super) fn launch_bindings(body: &Body) -> (Vec<(String, bool)>, Vec<String>) {
    let launch = body.basic_blocks.iter().find_map(|block| {
        match block.terminator.as_ref().map(|t| &t.kind) {
            Some(TerminatorKind::GpuLaunch {
                launch_args,
                scalar_args,
                ..
            }) => Some((launch_args, scalar_args)),
            _ => None,
        }
    });
    let (launch_args, scalar_args) = launch.expect("the body must launch a kernel");
    let local_of = |arg: &Operand| match arg {
        Operand::Copy(place) | Operand::Move(place) => &body.local_decls[place.local.0],
        Operand::Constant(_) | Operand::Function(_) => {
            panic!("a launch argument must be a place, found {arg:?}")
        }
    };
    let buffers = launch_args
        .args()
        .iter()
        .zip(launch_args.arg_read_only())
        .map(|(arg, &read_only)| {
            let name = local_of(arg).name.as_deref().unwrap_or_default();
            (name.to_string(), read_only)
        })
        .collect();
    let scalars = scalar_args
        .iter()
        .map(|arg| local_of(arg).ty.to_string())
        .collect();
    (buffers, scalars)
}

/// The bindings of a launch of `scale`, written in any order.
fn scale_bindings() -> (Vec<(String, bool)>, Vec<String>) {
    (
        vec![("src".to_string(), true), ("dst".to_string(), false)],
        Vec::new(),
    )
}

/// The bindings of a launch of `shift`, written in any order.
fn shift_bindings() -> (Vec<(String, bool)>, Vec<String>) {
    (
        vec![("dst".to_string(), false)],
        vec!["f32".to_string(), "int".to_string()],
    )
}

#[test]
fn a_launch_binds_named_arguments_written_out_of_order_by_parameter() {
    let positional = mir_lower_main(&scale_program("src, out dst"));
    let reversed = mir_lower_main(&scale_program("dst: out dst, src: src"));
    assert_eq!(launch_bindings(&positional.body), scale_bindings());
    assert_eq!(launch_bindings(&reversed.body), scale_bindings());
}

#[test]
fn a_launch_binds_named_arguments_in_declared_order_as_positional_ones() {
    let named = mir_lower_main(&scale_program("src: src, dst: out dst"));
    assert_eq!(launch_bindings(&named.body), scale_bindings());
}

#[test]
fn a_launch_binds_a_positional_argument_then_named_ones_by_parameter() {
    let positional = mir_lower_main(&shift_program("2.0, out dst, offset"));
    let mixed = mir_lower_main(&shift_program("2.0, offset: offset, dst: out dst"));
    assert_eq!(launch_bindings(&positional.body), shift_bindings());
    assert_eq!(launch_bindings(&mixed.body), shift_bindings());
}

#[test]
fn a_launch_packs_named_scalar_arguments_in_parameter_order() {
    let reversed = mir_lower_main(&shift_program("offset: offset, dst: out dst, factor: 2.0"));
    assert_eq!(launch_bindings(&reversed.body), shift_bindings());
}

#[test]
fn a_launch_naming_an_unmarked_buffer_the_kernel_writes_is_refused() {
    assert_compiler_error(
        &scale_program("dst: dst, src: src"),
        "spell 'out' after the argument's name: 'dst: out dst'",
    );
}

#[test]
fn a_launch_naming_a_parameter_no_kernel_declares_is_refused_as_a_call_is() {
    assert_compiler_error(
        &scale_program("dts: dst, src: src"),
        "Unknown argument 'dts'",
    );
}

#[test]
fn a_launch_naming_one_parameter_twice_is_refused_as_a_call_is() {
    assert_compiler_error(
        &scale_program("src: src, src: src"),
        "Duplicate argument 'src'",
    );
}

#[test]
fn a_launch_writing_and_reading_one_buffer_by_name_is_refused() {
    assert_compiler_error(
        "
use system.collections.array

gpu fn k(a Array<f32,4>, c out Array<f32,4>)
    let i = kernel.thread_idx.x
    c[i] = a[(i + 1) % 4] * 2.0

fn main()
    gpu var g = [1.0, 2.0, 3.0, 4.0]
    k(c: out g, a: g).launch(Dim3(1, 1, 1), Dim3(4, 1, 1))
",
        "'out' parameter 'c' is handed 'g', and the call also lends 'g', the same place: \
         a call may not lend a value containing a place it writes",
    );
}

/// The web bundle binds each host buffer a launch names at the binding of
/// the parameter it names, with that parameter's access.
#[test]
fn the_web_manifest_binds_named_launch_arguments_by_parameter() {
    let source = "
use system.collections.array

gpu fn scale(src Array<f32, 4>, dst out Array<f32, 4>)
    let i = kernel.thread_idx.x
    dst[i] = src[i] * 2.0

fn main()
    gpu let input Array<f32, 4> = [1.0, 2.0, 3.0, 4.0]
    gpu var output = Array<f32, 4>()
    scale(dst: out output, src: input).launch(Dim3(1, 1, 1), Dim3(4, 1, 1))
    let host = output
    println(f'{host[0]} {host[3]}')
";
    let manifest = read_manifest(&build_bundle_to_tempdir(source));
    let kernel = &manifest["seed"][0];
    let access: Vec<(&str, &str)> = (kernel["bindings"].as_array().into_iter().flatten())
        .filter_map(|binding| Some((binding["name"].as_str()?, binding["access"].as_str()?)))
        .collect();
    assert_eq!(
        access,
        [("input", "read"), ("output", "read_write")],
        "{manifest:#}"
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_launch_with_named_arguments_out_of_order_runs() {
    assert_gpu_runs_with_output(&scale_program("dst: out dst, src: src"), "2.0 4.0 6.0 8.0");
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_launch_with_named_arguments_in_declared_order_runs() {
    assert_gpu_runs_with_output(&scale_program("src: src, dst: out dst"), "2.0 4.0 6.0 8.0");
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_launch_with_a_positional_argument_then_named_ones_runs() {
    assert_gpu_runs_with_output(
        &shift_program("2.0, offset: offset, dst: out dst"),
        "20.0 26.0",
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_launch_with_named_scalar_arguments_out_of_order_keeps_each_lane() {
    let call = "offset: offset, dst: out dst, factor: 2.0";
    assert_gpu_runs_with_output(&shift_program(call), "20.0 26.0");
}
