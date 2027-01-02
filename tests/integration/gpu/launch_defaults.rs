// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A `gpu fn` launch that leaves a parameter out passes the declared default,
//! as any call does: the kernel's buffers, its scalar lanes and the values in
//! them come out as they do for the same launch with the default written. A
//! default no launch can pass is refused when the program is checked.

use miri::mir::{Body, Operand, Rvalue, StatementKind, TerminatorKind};

use super::bundle_validation::{build_bundle_to_tempdir, read_manifest};
use super::device::{assert_gpu_runs_with_output, decide_value_check, gpu_float_available};
use super::device::{require_gpu_int64, ValueCheck};
use super::named_launch_arguments::launch_bindings;
use crate::integration::utils::{
    assert_compiler_error, assert_project_runs_with_output, assert_refused_at, assert_type_checks,
};
use crate::mir::utils::mir_lower_main;

/// A program launching `shift`, declared with `params` and scaling each
/// element of `dst` by `factor`, with the argument list `call`. `before`
/// declares what the parameters' defaults read.
fn shift_program(before: &str, params: &str, factor: &str, call: &str) -> String {
    format!(
        "
use system.collections.array

{before}

gpu fn shift({params})
    let i = kernel.thread_idx.x
    dst[i] = dst[i] * {factor}

fn main()
    gpu var dst Array<f32, 4> = [1.0, 2.0, 3.0, 4.0]
    shift({call}).launch(Dim3(1, 1, 1), Dim3(4, 1, 1))
    let host = dst
    println(f'{{host[0]}} {{host[3]}}')
"
    )
}

/// `shift` with two scalar parameters, each with a default, so each tells its
/// own value in the output.
fn two_defaults(call: &str) -> String {
    shift_program(
        "",
        "dst out Array<f32, 4>, a f32 = 2.0, b f32 = 3.0",
        "(a * 10.0 + b)",
        call,
    )
}

/// The constant each scalar input of the launch in `body` is given, in lane
/// order; `None` for one the program computes.
fn scalar_constants(body: &Body) -> Vec<Option<String>> {
    let scalars = body.basic_blocks.iter().find_map(|block| {
        match block.terminator.as_ref().map(|t| &t.kind) {
            Some(TerminatorKind::GpuLaunch { scalar_args, .. }) => Some(scalar_args),
            _ => None,
        }
    });
    let constant_of = |scalar: &Operand| {
        let (Operand::Copy(passed) | Operand::Move(passed)) = scalar else {
            return None;
        };
        let statements = body.basic_blocks.iter().flat_map(|block| &block.statements);
        statements
            .filter_map(|statement| match &statement.kind {
                StatementKind::Assign(place, Rvalue::Use(Operand::Constant(constant)))
                    if place == passed =>
                {
                    Some(format!("{:?}", constant.literal))
                }
                _ => None,
            })
            .next()
    };
    let scalars = scalars.expect("the body must launch a kernel");
    scalars.iter().map(constant_of).collect()
}

/// Asserts `omitted`, a program leaving defaults out of its launch, binds and
/// passes what `written`, the same program with them written, does.
fn assert_launches_alike(omitted: &str, written: &str) {
    let omitted = mir_lower_main(omitted).body;
    let written = mir_lower_main(written).body;
    assert_eq!(launch_bindings(&omitted), launch_bindings(&written));
    let constants = scalar_constants(&omitted);
    assert_eq!(constants, scalar_constants(&written));
    assert!(
        !constants.is_empty() && constants.iter().all(Option::is_some),
        "each lane must be given a constant: {constants:?}"
    );
}

#[test]
fn a_launch_leaving_a_default_out_passes_it() {
    assert_launches_alike(&two_defaults("out dst"), &two_defaults("out dst, 2.0, 3.0"));
}

#[test]
fn a_launch_naming_an_argument_past_a_default_passes_the_default_before_it() {
    assert_launches_alike(
        &two_defaults("out dst, b: 1.0"),
        &two_defaults("out dst, 2.0, 1.0"),
    );
}

#[test]
fn a_launch_passes_a_default_declared_before_its_buffer() {
    let program = |call| {
        let params = "factor f32 = 2.0, dst out Array<f32, 4>";
        shift_program("", params, "factor", call)
    };
    assert_launches_alike(&program("dst: out dst"), &program("2.0, out dst"));
}

/// A program launching `copy`, whose `src` parameter has the default
/// `default`, without an argument for it.
fn buffer_default(default: &str) -> String {
    format!(
        "
use system.collections.array

gpu fn copy(dst out Array<f32, 4>, src Array<f32, 4> = {default})
    let i = kernel.thread_idx.x
    dst[i] = src[i]

fn main()
    gpu var dst = Array<f32, 4>()
    copy(out dst).launch(Dim3(1, 1, 1), Dim3(4, 1, 1))
"
    )
}

/// A launch built from a default is refused at the launch, as one handed the
/// same host array is.
#[test]
fn a_launch_leaving_out_a_buffer_whose_default_the_host_builds_is_refused() {
    for default in ["[1.0, 2.0, 3.0, 4.0]", "Array<f32, 4>()"] {
        let refusal = assert_refused_at(&buffer_default(default), "MER_TYP_021", ".launch(");
        assert!(
            refusal.message.contains("the default of `src`"),
            "{}",
            refusal.message
        );
    }
}

/// A default naming an `out` parameter reads the value its place holds before
/// the call, and no device buffer holds a copy of it.
#[test]
fn a_launch_leaving_out_a_buffer_whose_default_is_the_one_it_writes_is_refused() {
    let refusal = assert_refused_at(&buffer_default("dst"), "MER_TYP_021", ".launch(");
    assert!(
        refusal.message.contains("the default of `src`"),
        "{}",
        refusal.message
    );
}

/// The refusal is the launch's: one passing a device buffer is accepted.
#[test]
fn a_launch_passing_a_buffer_in_place_of_a_host_default_is_accepted() {
    let source = buffer_default("[1.0, 2.0, 3.0, 4.0]").replace(
        "    copy(out dst)",
        "    gpu let src Array<f32, 4> = [1.0, 2.0, 3.0, 4.0]\n    copy(out dst, src)",
    );
    assert_type_checks(&source);
}

/// A default is evaluated by the host, which holds no copy of a buffer the
/// launch is handed, so one reading an element would read a stale value.
#[test]
fn a_kernel_default_reading_an_element_of_a_buffer_is_refused_as_any_host_read_is() {
    for params in [
        "dst out Array<f32, 4>, factor f32 = dst[0]",
        "src Array<f32, 4>, dst out Array<f32, 4>, factor f32 = src[0]",
    ] {
        let source = shift_program("", params, "factor", "dst: out dst");
        assert_refused_at(&source, "MER_TAR_006", "gpu fn shift");
    }
    let source = shift_program(
        "fn first(a Array<f32, 4>) f32\n    return a[0]",
        "dst out Array<f32, 4>, factor f32 = first(dst)",
        "factor",
        "out dst",
    );
    assert_refused_at(&source, "MER_TAR_006", "gpu fn shift");
}

#[test]
fn a_kernel_default_outside_its_lane_is_refused_where_it_is_declared() {
    for (before, default) in [
        ("", "5000000000"),
        ("", "-3000000000"),
        ("const BIG = 5000000000", "BIG"),
        ("const BIG = 2000000000", "BIG * 2"),
    ] {
        let params = format!("dst out Array<f32, 4>, n int = {default}");
        let source = shift_program(before, &params, "n as f32", "out dst");
        let refusal = assert_refused_at(&source, "MER_TAR_009", "gpu fn shift");
        assert!(
            refusal.message.contains("the default of parameter 'n'"),
            "{}",
            refusal.message
        );
    }
}

/// A launch passes a written constant as it passes a default, so one its lane
/// does not hold is refused too instead of failing at the launch.
#[test]
fn a_constant_launch_argument_outside_its_lane_is_refused() {
    for call in ["out dst, 5000000000", "n: BIG, dst: out dst"] {
        let params = "dst out Array<f32, 4>, n int = 1";
        let source = shift_program("const BIG = 5000000000", params, "n as f32", call);
        let refusal = assert_refused_at(&source, "MER_TAR_009", ".launch(");
        assert!(
            refusal.message.contains("argument 'n' of the launch"),
            "{}",
            refusal.message
        );
    }
}

/// A default does not admit a type no launch can pass.
#[test]
fn a_default_of_a_type_no_kernel_takes_is_refused_by_its_type() {
    for (parameter, code) in [
        ("s String = 'a'", "MER_TAR_008"),
        ("s [int] = List([1])", "MER_TAR_008"),
        ("s int? = None", "MER_TAR_008"),
        ("s f64 = 1.5", "MER_TAR_008"),
        ("s f16 = 1.5", "MER_TAR_008"),
        ("s i64 = 1", "MER_TAR_002"),
        ("s u64 = 1", "MER_TAR_002"),
    ] {
        let params = format!("dst out Array<f32, 4>, {parameter}");
        let source = shift_program("use system.collections.list", &params, "2.0", "out dst");
        assert_refused_at(&source, code, "gpu fn shift");
    }
}

/// A default is the launching host's to evaluate, so it has no thread to ask
/// about.
#[test]
fn a_kernel_default_reading_the_kernel_context_is_refused() {
    let params = "dst out Array<f32, 4>, n int = kernel.thread_idx.x";
    assert_compiler_error(
        &shift_program("", params, "n as f32", "out dst"),
        "Undefined variable: kernel",
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_launch_runs_with_the_defaults_it_leaves_out() {
    for (call, expected) in [
        ("out dst", "23.0 92.0"),
        ("out dst, 1.0", "13.0 52.0"),
        ("out dst, b: 1.0", "21.0 84.0"),
        ("b: 1.0, dst: out dst", "21.0 84.0"),
        ("dst: out dst, b: 1.0", "21.0 84.0"),
        ("dst: out dst", "23.0 92.0"),
        ("out dst, a: 4.0", "43.0 172.0"),
        ("out dst, 4.0, 1.0", "41.0 164.0"),
    ] {
        assert_gpu_runs_with_output(&two_defaults(call), expected);
    }
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_launch_runs_with_a_default_declared_before_its_buffer() {
    let params = "factor f32 = 2.0, dst out Array<f32, 4>";
    assert_gpu_runs_with_output(
        &shift_program("", params, "factor", "dst: out dst"),
        "2.0 8.0",
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_launch_runs_with_a_default_that_is_a_constant_expression() {
    for (default, expected) in [
        ("TWO", "2.0 8.0"),
        ("TWO * 2.0 + 1.0", "5.0 20.0"),
        ("-TWO", "-2.0 -8.0"),
    ] {
        let params = format!("dst out Array<f32, 4>, factor f32 = {default}");
        let source = shift_program("const TWO f32 = 2.0", &params, "factor", "out dst");
        assert_gpu_runs_with_output(&source, expected);
    }
}

/// Each width reaches its lane as it does when the value is written: sign
/// extended, zero extended, narrowed or rounded.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_launch_runs_with_a_default_of_each_scalar_width() {
    require_gpu_int64();
    for (ty, value, factor, expected) in [
        ("i8", "-3", "n as f32", "-3.0 -12.0"),
        ("i16", "-300", "n as f32", "-300.0 -1200.0"),
        ("i32", "-3", "n as f32", "-3.0 -12.0"),
        ("int", "-3", "n as f32", "-3.0 -12.0"),
        ("u8", "200", "n as f32", "200.0 800.0"),
        ("u16", "40000", "n as f32", "40000.0 160000.0"),
        ("u32", "7", "n as f32", "7.0 28.0"),
        ("f32", "1.5", "n", "1.5 6.0"),
        ("float", "1.5", "n as f32", "1.5 6.0"),
        ("bool", "true", "(2.0 if n else 3.0)", "2.0 8.0"),
    ] {
        let params = format!("dst out Array<f32, 4>, n {ty} = {value}");
        assert_gpu_runs_with_output(&shift_program("", &params, factor, "out dst"), expected);
    }
}

/// A default may read an earlier parameter, given or itself defaulted, and the
/// length of a buffer, which the host knows without reading the device.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_launch_runs_with_a_default_reading_an_earlier_parameter() {
    for (params, factor, call, expected) in [
        ("a f32, b f32 = a * 2.0", "b", "out dst, 4.0", "8.0 32.0"),
        ("a f32 = 3.0, b f32 = a * 2.0", "b", "out dst", "6.0 24.0"),
        ("n int = dst.length()", "n as f32", "out dst", "4.0 16.0"),
    ] {
        let params = format!("dst out Array<f32, 4>, {params}");
        assert_gpu_runs_with_output(&shift_program("", &params, factor, call), expected);
    }
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_launch_runs_with_a_buffer_defaulted_to_an_earlier_one() {
    assert_gpu_runs_with_output(
        "
use system.collections.array

gpu fn add(dst out Array<f32, 4>, a Array<f32, 4>, b Array<f32, 4> = a, n int = a.length())
    let i = kernel.thread_idx.x
    dst[i] = a[i] * 10.0 + b[i] + n as f32

fn main()
    gpu let a Array<f32, 4> = [1.0, 2.0, 3.0, 4.0]
    gpu let b Array<f32, 4> = [5.0, 6.0, 7.0, 8.0]
    gpu var dst = Array<f32, 4>()
    add(out dst, a).launch(Dim3(1, 1, 1), Dim3(4, 1, 1))
    let twice = dst
    add(out dst, a, b).launch(Dim3(1, 1, 1), Dim3(4, 1, 1))
    let own = dst
    println(f'{twice[0]} {twice[3]} {own[0]} {own[3]}')
",
        "15.0 48.0 19.0 52.0",
    );
}

/// A default that calls a function runs it once at each launch that leaves the
/// parameter out, and not at one that passes it, as a host call does.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_launch_evaluates_a_default_once_each_time_it_leaves_it_out() {
    assert_gpu_runs_with_output(
        "
use system.collections.array

fn measured() f32
    println('measured')
    return 2.0

gpu fn shift(dst out Array<f32, 4>, factor f32 = measured())
    let i = kernel.thread_idx.x
    dst[i] = dst[i] * factor

fn main()
    gpu var dst Array<f32, 4> = [1.0, 2.0, 3.0, 4.0]
    for step in 0..2
        shift(out dst).launch(Dim3(1, 1, 1), Dim3(4, 1, 1))
    shift(out dst, 10.0).launch(Dim3(1, 1, 1), Dim3(4, 1, 1))
    let host = dst
    println(f'{host[0]} {host[3]}')
",
        "measured\nmeasured\n40.0 160.0",
    );
}

/// A default is written in the kernel's module and reads that module's names,
/// whatever the launching program calls the same.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_launch_of_an_imported_kernel_passes_its_module_s_default() {
    match decide_value_check(gpu_float_available(), cfg!(feature = "gpu_hardware")) {
        ValueCheck::Assert => {}
        ValueCheck::Skip => return,
        ValueCheck::HarnessBreak => panic!("no GPU adapter under the value suite"),
    }
    assert_project_runs_with_output(
        &[
            (
                "main.mi",
                "
use system.collections.array
use local.kernels.{shift}

const SCALE f32 = 100.0

fn main()
    gpu var dst Array<f32, 4> = [1.0, 2.0, 3.0, 4.0]
    shift(out dst).launch(Dim3(1, 1, 1), Dim3(4, 1, 1))
    let host = dst
    println(f'{SCALE} {host[0]} {host[3]}')
",
            ),
            (
                "kernels.mi",
                "
use system.collections.array

private const SCALE f32 = 3.0

private fn offset() f32
    return SCALE * 2.0

gpu fn shift(dst out Array<f32, 4>, factor f32 = SCALE, more f32 = offset())
    let i = kernel.thread_idx.x
    dst[i] = dst[i] * factor + more
",
            ),
        ],
        "100.0 9.0 18.0",
    );
}

/// A kernel and a frame pass calling a function that leaves a default out
/// pass the default on the device.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_function_device_code_calls_is_passed_its_default() {
    assert_gpu_runs_with_output(
        "
use system.collections.array

fn scaled(x f32, factor f32 = 2.0, more f32 = factor + 1.0) f32
    return x * factor + more

gpu fn kernel_call(dst out Array<f32, 4>)
    let i = kernel.thread_idx.x
    dst[i] = scaled(dst[i])

fn main()
    gpu var dst Array<f32, 4> = [1.0, 2.0, 3.0, 4.0]
    kernel_call(out dst).launch(Dim3(1, 1, 1), Dim3(4, 1, 1))
    gpu forall i in 0..4
        dst[i] = scaled(dst[i], more: 0.0)
    gpu frame
        forall i in 0..4
            dst[i] = scaled(dst[i])
    let host = dst
    println(f'{host[0]} {host[3]}')
",
        "23.0 47.0",
    );
}

/// A frame pass calling a function that leaves a default out needs no scalar
/// input for it: the kernel holds the default itself.
#[test]
fn a_web_frame_pass_calling_a_function_with_a_default_is_bundled() {
    let manifest = read_manifest(&build_bundle_to_tempdir(
        "
use system.collections.array

fn scaled(x f32, factor f32 = 2.5) f32
    return x * factor

fn main()
    gpu var canvas = Array<f32, 4>()
    gpu frame
        forall i in 0..4
            canvas[i] = scaled(i as f32)
",
    ));
    let text = manifest.to_string();
    assert!(text.contains("2.5"), "{manifest:#}");
}

/// The launched call is the receiver of `.launch`, so its arguments and
/// defaults are evaluated before the grid, and each keeps the value it had.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_launch_evaluates_its_arguments_and_defaults_before_its_grid() {
    assert_gpu_runs_with_output(
        "
use system.collections.array

fn said(text String, value int) int
    println(text)
    return value

fn bump(n out int) int
    n = 50
    return 4

gpu fn shift(dst out Array<f32, 4>, a int, b int = said('default', 3))
    let i = kernel.global_idx.x
    dst[i] = dst[i] * (a * 10 + b) as f32

fn main()
    gpu var dst Array<f32, 4> = [1.0, 2.0, 3.0, 4.0]
    var n = 2
    shift(out dst, n).launch(Dim3(said('grid', bump(out n)), 1, 1), Dim3(1, 1, 1))
    let host = dst
    println(f'{host[0]} {host[3]} {n}')
",
        "default\ngrid\n23.0 92.0 50",
    );
}
