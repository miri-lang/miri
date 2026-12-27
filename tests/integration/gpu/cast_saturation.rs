// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A float cast to an integer gives the same number on the device as on the
//! host.
//!
//! The host converts with Cranelift's saturating conversions: a float rounds
//! toward zero, one past either end of the target's range gives that end, and
//! NaN gives `0`. The device converts through a helper that does the same at
//! the target's own width, so `300.0 as u8` is `255` there too, and `i32` tops
//! out at `2147483647` rather than at the largest `f32` below `2^31`.
//!
//! The device holds `int`, `i64` and `u64` in 32-bit lanes. A float whose
//! saturated value such a lane cannot hold stops the program with the
//! integer-overflow fault; a constant one is refused where it is written.

use super::device::assert_gpu_runs_with_output;
use super::helpers::{assert_gpu_wgsl_valid, compile_to_wgsl};
use crate::integration::utils::{assert_refused_at, assert_runs_with_output, assert_runtime_error};

const OVERFLOW: &str = "integer overflow: the result does not fit its type";

/// i64::MAX as decimal — the host saturation ceiling (`int` is `i64` on host).
const I64_MAX: &str = "9223372036854775807";
/// i64::MIN as decimal — the host saturation floor.
const I64_MIN: &str = "-9223372036854775808";

/// Host: a float far above the integer range saturates to `i64::MAX`
/// (Cranelift `fcvt_to_sint_sat`), never wraps.
#[test]
fn host_cast_large_positive_float_saturates_to_max() {
    assert_runs_with_output(
        "
let x = 1.0e30
let result = x as int
println(f'{result}')
",
        I64_MAX,
    );
}

/// Host: a float far below the integer range saturates to `i64::MIN`.
#[test]
fn host_cast_large_negative_float_saturates_to_min() {
    assert_runs_with_output(
        "
let x = 0.0 - 1.0e30
let result = x as int
println(f'{result}')
",
        I64_MIN,
    );
}

/// NaN, positive infinity and negative infinity, as [`parity_program`]
/// computes them at run time.
const NAN: &str = "quotient(zero, zero)";
const INFINITY: &str = "quotient(1.0, zero)";
const NEG_INFINITY: &str = "quotient(-1.0, zero)";

/// A program casting each of `values` to `target`: in a `forall` body,
/// through a function the body calls, and on the host through the same
/// function. It prints one line for each, the results separated by spaces.
fn parity_program(target: &str, values: &[&str]) -> String {
    program_casting(target, values, true)
}

/// [`parity_program`] without the cast in the `forall` body, for a target
/// device code may not name, `i64` or `u64`, but a function it calls may
/// return. It prints the device's line, then the host's.
fn called_program(target: &str, values: &[&str]) -> String {
    program_casting(target, values, false)
}

fn program_casting(target: &str, values: &[&str], in_body: bool) -> String {
    let count = values.len();
    let spaced = |name: &str| {
        (0..count)
            .map(|k| format!("{{{name}[{k}]}}"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let (body_buffer, body_cast, body_read, body_line) = if in_body {
        (
            format!("\n    gpu var direct = Array<{target}, {count}>()"),
            format!("\n        direct[i] = src[i] as {target}"),
            "\n    let d = direct",
            format!("\n    println(f\"{}\")", spaced("d")),
        )
    } else {
        Default::default()
    };
    let (called, host) = (spaced("c"), spaced("host"));
    format!(
        "
use system.collections.array

fn quotient(a float, b float) float
    a / b

fn pick(x float) {target}
    x as {target}

fn main()
    let zero = 0.0
    let values = [{values}]
    var host = Array<{target}, {count}>()
    for k in 0..{count}
        host[k] = pick(values[k])
    gpu let src = values{body_buffer}
    gpu var called = Array<{target}, {count}>()
    gpu forall i in 0..{count}{body_cast}
        called[i] = pick(src[i]){body_read}
    let c = called{body_line}
    println(f\"{called}\")
    println(f\"{host}\")
",
        values = values.join(", "),
    )
}

/// Asserts that `values`, then NaN and both infinities, cast to `target` give
/// `expected` on the device, in a body and in a called function, and on the
/// host.
fn assert_device_matches_host(target: &str, values: &[&str], expected: &str) {
    let mut values = values.to_vec();
    values.extend([NAN, INFINITY, NEG_INFINITY]);
    let source = parity_program(target, &values);
    assert_gpu_runs_with_output(&source, &format!("{expected}\n{expected}\n{expected}"));
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn gpu_float_cast_to_eight_bits_saturates_as_the_host_does() {
    let values = ["300.0", "-300.0", "7.9", "-7.9", "255.5"];
    assert_device_matches_host("u8", &values, "255 0 7 0 255 0 255 0");
    assert_device_matches_host("i8", &values, "127 -128 7 -7 127 0 127 -128");
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn gpu_float_cast_to_sixteen_bits_saturates_as_the_host_does() {
    let values = ["70000.0", "-70000.0", "7.9", "-7.9", "32767.5"];
    assert_device_matches_host("u16", &values, "65535 0 7 0 32767 0 65535 0");
    assert_device_matches_host("i16", &values, "32767 -32768 7 -7 32767 0 32767 -32768");
}

/// `i32` saturates at its true maximum, which no `f32` holds, and `u32` at
/// its own.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn gpu_float_cast_to_thirty_two_bits_saturates_as_the_host_does() {
    let values = ["3.0e9", "-3.0e9", "7.9", "-7.9", "-2147483648.0"];
    assert_device_matches_host(
        "i32",
        &values,
        "2147483647 -2147483648 7 -7 -2147483648 0 2147483647 -2147483648",
    );
    let values = ["5.0e9", "-5.0e9", "7.9", "-7.9", "4294967040.0"];
    assert_device_matches_host("u32", &values, "4294967295 0 7 0 4294967040 0 4294967295 0");
}

/// A program casting the first element of a two-element `gpu` buffer holding
/// `seed` and `0.0` to `target` through a function a `forall` body calls,
/// printing the result.
fn lane_program(seed: &str, target: &str) -> String {
    format!(
        "
use system.collections.array

fn pick(x float) {target}
    x as {target}

fn main()
    let zero = 0.0
    gpu let src = [{seed}, zero]
    gpu var dst = Array<{target}, 2>()
    gpu forall i in 0..2
        dst[i] = pick(src[i])
    let device = dst
    println(f\"{{device[0]}}\")
"
    )
}

/// A float whose saturated value the 32-bit lane of `int` or `i64` holds is
/// that value on the device; one the lane cannot hold, the host's
/// `3000000000` or `i64::MAX` for infinity, stops the program, from a function
/// a kernel calls and, for `int`, from the kernel's own body.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn gpu_float_cast_to_int_past_its_lane_stops_the_program() {
    let values = ["2147483520.0", "-2147483648.0", "7.9", "-7.9", NAN];
    let expected = "2147483520 -2147483648 7 -7 0";
    let thrice = format!("{expected}\n{expected}\n{expected}");
    assert_gpu_runs_with_output(&parity_program("int", &values), &thrice);
    assert_gpu_runs_with_output(
        &called_program("i64", &values),
        &format!("{expected}\n{expected}"),
    );
    for target in ["int", "i64"] {
        for seed in ["3.0e9", "-3.0e9", "2147483648.0", "1.0e30"] {
            assert_runtime_error(&lane_program(seed, target), OVERFLOW);
        }
    }
    let body_cast = parity_program("int", &["3.0e9"]);
    assert_runtime_error(&body_cast, OVERFLOW);
}

/// A negative float cast to `u64` is `0` on both sides; one past `u32`'s range
/// stops the program.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn gpu_float_cast_to_u64_past_its_lane_stops_the_program() {
    let values = ["4294967040.0", "-5.0e9", "7.9", NAN, NEG_INFINITY];
    let expected = "4294967040 0 7 0 0";
    assert_gpu_runs_with_output(
        &called_program("u64", &values),
        &format!("{expected}\n{expected}"),
    );
    for seed in ["5.0e9", "4294967296.0"] {
        assert_runtime_error(&lane_program(seed, "u64"), OVERFLOW);
    }
}

/// GPU: an in-range float truncates toward zero (same rounding the host uses),
/// so only genuinely out-of-range inputs engage saturation.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn gpu_cast_in_range_float_truncates_toward_zero() {
    let source = "
use system.gpu
use system.collections.array

gpu let src = [2.7, 0.0 - 2.7]
gpu var dst = [0, 0]

gpu forall i in 0..2
    dst[i] = src[i] as int

let h = dst
println(f'{h[0]} {h[1]}')
";
    assert_gpu_runs_with_output(source, "2 -2");
}

/// An `f16`, a type only the device has, converts as every other float
/// does: widened to `f32`, where the bounds of a 32-bit lane can be written,
/// then saturated at the target's width.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn gpu_half_float_cast_saturates_at_the_target_width() {
    let source = "
use system.collections.array

fn main()
    gpu let src = [300.0, -7.5, 65504.0, 40000.0]
    gpu var a = Array<u8, 4>()
    gpu var b = Array<i16, 4>()
    gpu var c = Array<u16, 4>()
    gpu forall i in 0..4
        let x = src[i] as f16
        a[i] = x as u8
        b[i] = x as i16
        c[i] = x as u16
    let ha = a
    let hb = b
    let hc = c
    println(f\"{ha[0]} {ha[1]} {ha[2]} {ha[3]}\")
    println(f\"{hb[0]} {hb[1]} {hb[2]} {hb[3]}\")
    println(f\"{hc[0]} {hc[1]} {hc[2]} {hc[3]}\")
";
    assert_gpu_runs_with_output(
        source,
        "255 0 255 255\n300 -7 32767 32767\n300 0 65504 40000",
    );
}

/// The constant `300.0` cast to `u8` in a kernel is `255`, as on the host.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn gpu_constant_float_cast_to_u8_saturates() {
    assert_gpu_runs_with_output(&constant_program("300.0", "u8"), "255 255");
}

/// A kernel storing the constant `value` cast to `target`, printing it as
/// the host computes it and as the device does.
fn constant_program(value: &str, target: &str) -> String {
    format!(
        "
use system.collections.array

fn main()
    gpu var dst = Array<{target}, 2>()
    gpu forall i in 0..2
        dst[i] = {value} as {target}
    let device = dst
    let host = {value} as {target}
    println(f\"{{host}} {{device[0]}}\")
"
    )
}

/// Each float cast to an integer calls the helper for its source and target,
/// and no low-bit narrowing is applied to its result.
#[test]
fn test_wgsl_float_casts_call_their_helper() {
    for (target, lane) in [
        ("u8", "u32"),
        ("i8", "i32"),
        ("u16", "u32"),
        ("i16", "i32"),
        ("i32", "i32"),
        ("u32", "u32"),
        ("int", "i32"),
        ("i64", "i32"),
        ("u64", "u32"),
    ] {
        let wgsl = compile_to_wgsl(&called_program(target, &["300.0"]));
        let name = format!("_checked_cast__f32_{}", target.replace("int", "i64"));
        assert!(wgsl.contains(&format!("{name}(_")), "{target}: {wgsl}");
        assert!(
            wgsl.contains(&format!("fn {name}(a: f32) -> {lane} {{")),
            "{target}: {wgsl}"
        );
        assert!(
            !wgsl.contains("extractBits(u32(") && !wgsl.contains("extractBits(i32("),
            "{target}: {wgsl}"
        );
    }
}

/// A helper saturating at its target's own width returns the bound past each
/// end and `0` for NaN, which it reads from the bits so a compiler assuming
/// no NaN cannot fold the test away. It raises the value to the lower bound,
/// which the float holds exactly, before converting it.
#[test]
fn test_wgsl_narrow_float_cast_helper_saturates_at_its_width() {
    let wgsl = compile_to_wgsl(&parity_program("u8", &["300.0"]));
    for line in [
        "    let t = trunc(a);\n",
        "    let nan = (bitcast<u32>(a) & 2147483647u) > 2139095040u;\n",
        "    let low = u32(max(t, 0.0));\n",
        "    return select(select(low, 255u, t >= 256.0), 0u, nan);\n",
    ] {
        assert!(wgsl.contains(line), "{line}: {wgsl}");
    }
    let wgsl = compile_to_wgsl(&parity_program("i16", &["300.0"]));
    for line in [
        "    let low = i32(max(t, -32768.0));\n",
        "    return select(select(low, 32767, t >= 32768.0), 0, nan);\n",
    ] {
        assert!(wgsl.contains(line), "{line}: {wgsl}");
    }
    let wgsl = compile_to_wgsl(&parity_program("i32", &["300.0"]));
    for line in [
        "    let low = i32(max(t, -2147483648.0));\n",
        "    return select(select(low, 2147483647, t >= 2147483648.0), 0, nan);\n",
    ] {
        assert!(wgsl.contains(line), "{line}: {wgsl}");
    }
}

/// A cast to a type the device holds in a 32-bit lane records the overflow
/// fault for a float past that lane, and returns the lane's bound.
#[test]
fn test_wgsl_wide_float_cast_helper_faults_past_its_lane() {
    let wgsl = compile_to_wgsl(&parity_program("int", &["300.0"]));
    for line in [
        "    if (!nan && (t < -2147483648.0 || t >= 2147483648.0)) {\n        atomicOr(&miri_fault, 1u);\n    }\n",
        "    return select(select(low, 2147483647, t >= 2147483648.0), 0, nan);\n",
    ] {
        assert!(wgsl.contains(line), "{line}: {wgsl}");
    }
    let wgsl = compile_to_wgsl(&called_program("u64", &["300.0"]));
    assert!(
        wgsl.contains("    if (!nan && (t >= 4294967296.0)) {\n"),
        "{wgsl}"
    );
}

/// The constant cast calls the same helper a value read at run time does.
#[test]
fn test_wgsl_constant_float_cast_calls_its_helper() {
    let wgsl = compile_to_wgsl(&constant_program("300.0", "u8"));
    assert!(wgsl.contains("_checked_cast__f32_u8(300.0)"), "{wgsl}");
}

/// An `f16` source widens to `f32` before its bounds, past `f16`'s range, are
/// compared; an `f64` one compares in `f64`.
#[test]
fn test_wgsl_half_and_double_sources_compare_in_their_working_width() {
    let program = |source: &str| {
        format!(
            "
use system.collections.array

fn main()
    gpu let src = [(1.5) as {source}, (2.5) as {source}]
    gpu var dst = Array<u8, 2>()
    gpu forall i in 0..2
        dst[i] = src[i] as u8
    let device = dst
    println(f\"{{device[0]}}\")
"
        )
    };
    let wgsl = compile_to_wgsl(&program("f16"));
    assert!(
        wgsl.contains("fn _checked_cast__f16_u8(a: f16) -> u32 {"),
        "{wgsl}"
    );
    assert!(wgsl.contains("    let t = trunc(f32(a));\n"), "{wgsl}");
    assert_gpu_wgsl_valid(&program("f16"));
    let wgsl = compile_to_wgsl(&program("f64"));
    assert!(
        wgsl.contains("fn _checked_cast__f64_u8(a: f64) -> u32 {"),
        "{wgsl}"
    );
    assert!(wgsl.contains("    let nan = a != a;\n"), "{wgsl}");
    assert!(wgsl.contains("t >= 256.0lf"), "{wgsl}");
    assert_gpu_wgsl_valid(&program("f64"));
}

#[test]
fn test_wgsl_every_float_cast_helper_validates() {
    for target in ["u8", "i8", "u16", "i16", "i32", "u32", "int"] {
        assert_gpu_wgsl_valid(&parity_program(target, &["300.0"]));
    }
    for target in ["i64", "u64"] {
        assert_gpu_wgsl_valid(&called_program(target, &["300.0"]));
    }
    assert_gpu_wgsl_valid(&constant_program("300.0", "u8"));
}

/// A constant float whose saturated value the 32-bit lane of `int`, `i64` or
/// `u64` cannot hold is refused where it is written, as an integer constant
/// is: in a kernel's body and in a function a kernel calls.
#[test]
fn a_constant_float_cast_past_its_lane_is_refused_where_it_is_written() {
    let diagnostic =
        assert_refused_at(&constant_program("3.0e9", "int"), "MER_TAR_009", "dst[i] =");
    for part in [
        "runs on the device",
        "3000000000",
        "[-2147483648, 2147483647]",
    ] {
        assert!(
            diagnostic.message.contains(part),
            "missing {part}: {}",
            diagnostic.message
        );
    }
    for (value, target, number, range) in [
        ("3.0e9", "int", "3000000000", "[-2147483648, 2147483647]"),
        (
            "1.0e30",
            "i64",
            "9223372036854775807",
            "[-2147483648, 2147483647]",
        ),
        ("5.0e9", "u64", "5000000000", "[0, 4294967295]"),
    ] {
        let source = format!(
            "
use system.collections.array

fn pick(i int) {target}
    {value} as {target}

fn main()
    gpu var dst = Array<{target}, 2>()
    forall i in 0..2
        dst[i] = pick(i)
"
        );
        let diagnostic = assert_refused_at(&source, "MER_TAR_009", &format!("as {target}"));
        for part in ["`pick` runs on the device", number, range] {
            assert!(
                diagnostic.message.contains(part),
                "{value} as {target}: missing {part}: {}",
                diagnostic.message
            );
        }
    }
}

/// A constant float whose value the lane holds is accepted, and converted by
/// the helper as a value read at run time is.
#[test]
fn a_constant_float_cast_the_lane_holds_once_saturated_is_accepted() {
    let wgsl = compile_to_wgsl(
        "
use system.collections.array

fn pick(i int) u64
    4294967040.0 as u64

fn main()
    gpu var dst = Array<u64, 2>()
    forall i in 0..2
        dst[i] = pick(i)
",
    );
    assert!(wgsl.contains("_checked_cast__f32_u64("), "{wgsl}");
}

/// The smallest `i32`, as a WGSL integer literal.
const SMALLEST_I32: &str = "-2147483648";

/// The built-in calls of `wgsl` that take the integer literal
/// [`SMALLEST_I32`] as an argument, other than inside a comparison.
///
/// A shader compiler may write that literal into its target as it reads,
/// where `2147483648` fits no 32-bit `int` and so the literal is a wider
/// type: WebKit writes it into Metal as a `long`, and `select(int, long,
/// bool)`, like any built-in mixing the two, matches no overload. A
/// comparison promotes its operands, so `a == -2147483648` stays valid.
fn calls_passing_smallest_i32(wgsl: &str) -> Vec<String> {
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

/// Every kernel module of the web bundle built from `source`, validated by
/// naga.
fn bundle_kernels(source: &str) -> Vec<String> {
    use miri::codegen::backend::BuildTarget;
    use miri::pipeline::{BuildOptions, Pipeline};

    let dir = tempfile::tempdir().expect("a directory for the bundle");
    let out = dir.path().join("bundle");
    std::fs::create_dir_all(&out).expect("the bundle directory is made");
    let options = BuildOptions {
        target: BuildTarget::WebGpu,
        out_path: Some(out.clone()),
        release: true,
        opt_level: 0,
        preserve_frame_pointers: false,
        cpu_backend: Default::default(),
        emit_native_host: false,
        emit: Vec::new(),
    };
    Pipeline::new()
        .build(source, &options)
        .expect("the web bundle builds");
    let manifest = std::fs::read_to_string(out.join("bundle.json")).expect("the manifest is read");
    let manifest: serde_json::Value = serde_json::from_str(&manifest).expect("the manifest parses");
    let kernels: Vec<String> = ["seed", "framePasses"]
        .iter()
        .filter_map(|list| manifest[list].as_array())
        .flatten()
        .filter_map(|kernel| kernel["wgsl"].as_str().map(str::to_string))
        .collect();
    for wgsl in &kernels {
        let module = naga::front::wgsl::parse_str(wgsl)
            .unwrap_or_else(|err| panic!("{}\n{wgsl}", err.emit_to_string(wgsl)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap_or_else(|err| panic!("{err:?}\n{wgsl}"));
    }
    kernels
}

/// A frame pass converting a float to an `i32`, as a web page writes it.
const FRAME_CAST: &str = "
use system.collections.array

const N = 4
gpu var numbers = Array<i32, N>()
gpu var paint = Array<f32, 16>()

forall x, y in 0..2, 0..2
    paint[(y * 2 + x) * 4 + 3] = 1.0

gpu frame
    forall i in 0..N
        numbers[i] = (frame.time * 10.0) as i32
";

/// A kernel running every checked operation on `i32` values.
const CHECKED_I32_ARITHMETIC: &str = "
use system.collections.array
use system.math

fn main()
    gpu let a = Array<i32, 2>()
    gpu var dst = Array<i32, 2>()
    gpu forall i in 0..2
        let x = a[i]
        dst[i] = (x + 1) - (x * 3) / (x | 1) % (x | 3) + -x + abs(x)
    let device = dst
    println(f\"{device[0]}\")
";

/// No kernel passes the smallest `i32` literal to a built-in: not a float
/// cast's helper at any target, in a frame pass a web page runs or in a
/// kernel's body or a function it calls, and not a checked integer
/// operation, which compares with it only.
#[test]
fn test_wgsl_no_builtin_takes_the_smallest_i32_literal() {
    let mut modules = bundle_kernels(FRAME_CAST);
    assert!(
        modules
            .iter()
            .any(|wgsl| wgsl.contains("_checked_cast__f32_i32(")),
        "{modules:#?}"
    );
    for target in ["u8", "i8", "u16", "i16", "i32", "u32", "int"] {
        modules.push(compile_to_wgsl(&parity_program(target, &["300.0"])));
        modules.push(compile_to_wgsl(&constant_program("300.0", target)));
    }
    for target in ["i64", "u64"] {
        modules.push(compile_to_wgsl(&called_program(target, &["300.0"])));
    }
    let arithmetic = compile_to_wgsl(CHECKED_I32_ARITHMETIC);
    assert!(
        arithmetic.contains(&format!("a == {SMALLEST_I32}")),
        "{arithmetic}"
    );
    assert_gpu_wgsl_valid(CHECKED_I32_ARITHMETIC);
    modules.push(arithmetic);
    for wgsl in &modules {
        let calls = calls_passing_smallest_i32(wgsl);
        assert!(calls.is_empty(), "{calls:?}\n{wgsl}");
    }
}

/// The scan finds the literal as a built-in's argument, and leaves it alone
/// inside a comparison, an `if` condition or a float literal.
#[test]
fn test_wgsl_smallest_i32_scan_finds_a_builtin_argument() {
    let found = calls_passing_smallest_i32(
        "let low = select(i32(t), -2147483648, t < -2147483648.0);\n\
         let m = min(x, (-2147483648));\n\
         if (a == -2147483648 && b == -1) { }\n\
         let k = select(a, b, a == -2147483648);\n\
         let f = max(t, -2147483648.0);\n",
    );
    assert_eq!(
        found,
        ["select(..-2147483648..)", "min(..(-2147483648)..)"],
        "{found:?}"
    );
}
