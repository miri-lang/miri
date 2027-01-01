// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! An array type a kernel reaches, sized by a named constant.
//!
//! A size written as a constant, or as arithmetic over one, is the value it
//! folds to wherever the type is written: a parameter of a function a kernel
//! calls, a `gpu fn` parameter, a local's annotation, an alias, or a constant
//! another module declares. The device code declares the same extent a
//! literal size would.

use super::bundle_validation::{build_bundle_to_tempdir, read_manifest, validate_wgsl};
use super::helpers::{assert_gpu_wgsl_valid, compile_project_to_wgsl, compile_to_wgsl};
use crate::integration::utils::{assert_compiler_error, assert_runs_with_output};

/// How a parameter of `total` is sized: the size the buffers are declared
/// at, the parameter's type, and the declarations that type needs.
struct Spelling {
    size: &'static str,
    parameter: &'static str,
    preamble: &'static str,
}

/// The parameter sized by the constant itself, in either array spelling, by
/// an alias sized by it, and by arithmetic over it.
const SPELLINGS: [Spelling; 4] = [
    Spelling {
        size: "N",
        parameter: "Array<f32, N>",
        preamble: "",
    },
    Spelling {
        size: "N",
        parameter: "[f32; N]",
        preamble: "",
    },
    Spelling {
        size: "N",
        parameter: "Men",
        preamble: "type Men is Array<f32, N>",
    },
    Spelling {
        size: "N * 2",
        parameter: "Array<f32, N * 2>",
        preamble: "",
    },
];

/// The declarations of a program whose kernel reads `men` through `total`,
/// the parameter of `total` spelled as `spelling` says.
fn declarations(spelling: &Spelling) -> String {
    let Spelling {
        parameter,
        preamble,
        ..
    } = spelling;
    format!(
        "use system.collections.array

const N = 32
{preamble}

fn total(field {parameter}, at int) f32
    field[at] + 1.0
"
    )
}

/// `spelling` read by a `gpu forall` kernel `main` launches.
fn in_forall(spelling: &Spelling) -> String {
    let size = spelling.size;
    format!(
        "{}
fn main()
    gpu var men = Array<f32, {size}>()
    gpu var paint = Array<f32, {size}>()
    gpu forall i in 0..N
        paint[i] = total(men, i)
    let host = paint
    println(f\"{{host[0]}} {{host[1]}}\")
",
        declarations(spelling)
    )
}

/// `spelling` read by a pass of a `gpu frame`.
fn in_frame(spelling: &Spelling) -> String {
    let size = spelling.size;
    format!(
        "{}
gpu var men = Array<f32, {size}>()
gpu var paint = Array<f32, {size}>()

gpu frame
    forall i in 0..N
        paint[i] = total(men, i)

let host = paint
println(f\"{{host[0]}} {{host[1]}}\")
",
        declarations(spelling)
    )
}

/// A `gpu fn` whose buffer parameters are sized by a constant.
const LAUNCHED: &str = "
use system.collections.array

const N = 4

gpu fn bump(src Array<f32, N>, dst out Array<f32, N>)
    dst[kernel.global_idx.x] = src[kernel.global_idx.x] + 1.0

fn main()
    gpu let src Array<f32, N> = [1.0, 2.0, 3.0, 4.0]
    gpu var dst = Array<f32, N>()
    bump(src, out dst).launch(Dim3(4, 1, 1), Dim3(1, 1, 1))
    let host = dst
    println(f'{host[0]} {host[3]}')
";

/// A function a kernel calls holding a scratch array whose annotation is
/// sized by a constant.
const ANNOTATED_LOCAL: &str = "
use system.collections.array

const N = 4

fn total(at int) f32
    var scratch Array<f32, N> = Array<f32, N>()
    scratch[at] = 2.0
    scratch[at]

fn main()
    gpu var paint = Array<f32, N>()
    gpu forall i in 0..N
        paint[i] = total(i)
    let host = paint
    println(f'{host[0]} {host[3]}')
";

/// A struct a function a kernel calls builds, whose field is sized by a
/// constant.
const STRUCT_FIELD: &str = "
use system.collections.array

const N = 4

struct Cell
    vals Array<f32, N>

fn total(at int) f32
    let cell = Cell(vals: Array<f32, N>())
    cell.vals[at] + 1.0

fn main()
    gpu var paint = Array<f32, N>()
    gpu forall i in 0..N
        paint[i] = total(i)
    let host = paint
    println(f'{host[0]} {host[3]}')
";

/// The kernel's call reaches the copy of `total` for the buffer, and the
/// module validates: the constant is a compile-time size.
#[test]
fn a_function_a_kernel_calls_with_a_parameter_sized_by_a_constant_is_valid_wgsl() {
    let source = in_forall(&SPELLINGS[0]);
    let wgsl = compile_to_wgsl(&source);
    assert!(wgsl.contains("fn total__gpu_p0h"), "{wgsl}");
    assert_gpu_wgsl_valid(&source);
}

#[test]
fn a_parameter_written_in_brackets_sized_by_a_constant_is_valid_wgsl() {
    assert_gpu_wgsl_valid(&in_forall(&SPELLINGS[1]));
}

#[test]
fn a_parameter_named_by_an_alias_sized_by_a_constant_is_valid_wgsl() {
    assert_gpu_wgsl_valid(&in_forall(&SPELLINGS[2]));
}

#[test]
fn a_parameter_sized_by_arithmetic_over_a_constant_is_valid_wgsl() {
    assert_gpu_wgsl_valid(&in_forall(&SPELLINGS[3]));
}

#[test]
fn a_gpu_fn_with_parameters_sized_by_a_constant_is_valid_wgsl() {
    assert_gpu_wgsl_valid(LAUNCHED);
}

/// The scratch array is declared at the extent the constant names.
#[test]
fn a_local_annotated_with_a_size_a_constant_names_declares_that_extent() {
    let wgsl = compile_to_wgsl(ANNOTATED_LOCAL);
    assert!(wgsl.contains("array<f32, 4>"), "{wgsl}");
    assert_gpu_wgsl_valid(ANNOTATED_LOCAL);
}

/// The field is declared at the extent the constant names.
#[test]
fn a_struct_field_sized_by_a_constant_declares_that_extent() {
    let wgsl = compile_to_wgsl(STRUCT_FIELD);
    assert!(wgsl.contains("array<f32, 4>"), "{wgsl}");
    assert_gpu_wgsl_valid(STRUCT_FIELD);
}

/// A constant another module declares sizes the parameter as one this
/// module declares would.
#[test]
fn a_parameter_sized_by_an_imported_constant_is_valid_wgsl() {
    let main = "use system.collections.array
use local.sizes.{N}

fn total(field Array<f32, N>, at int) f32
    field[at] + 1.0

fn main()
    gpu let seen Array<f32, N> = [1.0, 2.0, 3.0, 4.0]
    gpu var dst = Array<f32, N>()
    gpu forall i in 0..N
        dst[i] = total(seen, i)
    let host = dst
    println(f'{host[0]}')
";
    let wgsl = compile_project_to_wgsl(main, &[("sizes.mi", "public const N = 4\n")]);
    validate_wgsl(&wgsl);
}

/// The web build of each spelling holds valid WGSL in every module that
/// calls the copy of `total`.
#[test]
fn a_frame_calling_a_function_with_a_constant_sized_parameter_builds_for_the_web() {
    for spelling in &SPELLINGS {
        let bundle = build_bundle_to_tempdir(&in_frame(spelling));
        let manifest = read_manifest(&bundle);
        let seeds = manifest["seed"].as_array().into_iter().flatten();
        let frames = manifest["framePasses"].as_array().into_iter().flatten();
        let calling: Vec<&str> = (seeds.chain(frames))
            .filter_map(|kernel| kernel["wgsl"].as_str())
            .filter(|wgsl| wgsl.contains("total__gpu_p0h"))
            .collect();
        assert!(!calling.is_empty(), "a module calls the copy: {manifest:#}");
        for wgsl in calling {
            validate_wgsl(wgsl);
        }
    }
}

/// A size bound by `var` can change after it is declared, so it is no
/// compile-time size: the parameter's type is refused where it is written.
#[test]
fn a_parameter_sized_by_a_var_is_refused() {
    let source = "
use system.collections.array

var n = 4
gpu var seen = Array<f32, 4>()
gpu var dst = Array<f32, 4>()

fn total(field Array<f32, n>, at int) f32
    field[at] + 1.0

gpu forall i in 0..4
    dst[i] = total(seen, i)
let host = dst
println(f'{host[0]}')
";
    assert_compiler_error(
        source,
        "`n` is not a compile-time constant, so the value argument of `Array` names no instantiation",
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_kernel_reads_a_buffer_through_a_constant_sized_parameter_with_the_host_values() {
    for spelling in &SPELLINGS {
        assert_runs_with_output(&in_frame(spelling), "1.0 1.0");
        assert_runs_with_output(&in_forall(spelling), "1.0 1.0");
    }
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_gpu_fn_with_constant_sized_parameters_computes_the_host_values() {
    assert_runs_with_output(LAUNCHED, "2.0 5.0");
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_constant_sized_scratch_local_computes_the_host_values() {
    assert_runs_with_output(ANNOTATED_LOCAL, "2.0 2.0");
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_constant_sized_struct_field_computes_the_host_values() {
    assert_runs_with_output(STRUCT_FIELD, "1.0 1.0");
}
