// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Infinity in device code, and a float constant the device cannot hold.
//!
//! The device holds every float in 32 bits. Infinity written on purpose,
//! `INF` or an explicit narrowing (`1.0e300 as f32`), is a value it holds,
//! and reads back as the host's infinity. WGSL has no literal for it and
//! refuses a constant expression that gives it, so the shader computes it
//! from its bits. A finite constant past the largest `f32` would round to
//! infinity on the device while the host keeps the number, so device code
//! refuses it where it is written.

use super::device::assert_gpu_runs_with_output;
use super::helpers::{assert_gpu_wgsl_valid, compile_to_wgsl};
use crate::integration::utils::{assert_refused_at, assert_runs_with_output};

/// A program writing `INF`, `-INF` and two explicit narrowings into a device
/// buffer, one in a function the body calls, and printing what the device
/// holds, then what the host computes for the same four.
const INFINITIES: &str = "
use system.collections.array
use system.io
use system.math

fn narrowed(i int) f32
    1.0e300 as f32

fn main()
    gpu var ys = Array<f32, 4>()
    forall i in 0..4
        if i == 0
            ys[i] = INF
        else if i == 1
            ys[i] = -INF
        else if i == 2
            ys[i] = narrowed(i)
        else
            ys[i] = -1.0e300 as f32
    let d = ys
    println(f\"{d[0]} {d[1]} {d[2]} {d[3]}\")
    let n = -1.0e300 as f32
    println(f\"{INF} {-INF} {narrowed(0)} {n}\")
";

/// WGSL has no name for infinity: a shader spelling one would not compile.
fn assert_spells_no_infinity(wgsl: &str) {
    for word in ["inf", "inff", "INFINITY"] {
        let spelled = wgsl
            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .any(|token| token == word);
        assert!(!spelled, "the shader spells `{word}`:\n{wgsl}");
    }
}

#[test]
fn infinity_in_a_kernel_is_a_shader_that_compiles() {
    assert_gpu_wgsl_valid(INFINITIES);
    assert_spells_no_infinity(&compile_to_wgsl(INFINITIES));
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn gpu_infinity_reads_back_as_the_hosts_infinity() {
    assert_gpu_runs_with_output(INFINITIES, "inf -inf inf -inf\ninf -inf inf -inf");
}

/// The usual start of a minimum: the device's least element, and each
/// comparison of a finite value and of infinity itself against `INF` and
/// `-INF`, give what the host gives.
const MINIMUM: &str = "
use system.collections.array
use system.io
use system.math

fn compared(x float) int
    var bits = 0
    if x < INF
        bits += 1
    if INF > x
        bits += 2
    if -INF < x
        bits += 4
    if x == INF
        bits += 8
    if min(x, INF) == x
        bits += 16
    if max(x, -INF) == x
        bits += 32
    bits

fn main()
    let values = [3.5, -2.0, 7.25, INF]
    gpu let src = values
    gpu var lows = Array<float, 4>()
    gpu var bits = Array<int, 4>()
    forall i in 0..4
        var best = INF
        for j in 0..4
            best = min(best, src[j] + i as float)
        lows[i] = best
        bits[i] = compared(src[i])
    let l = lows
    let b = bits
    println(f\"{l[0]} {l[1]} {l[2]} {l[3]} {b[0]} {b[1]} {b[2]} {b[3]}\")
    var host = Array<float, 4>()
    for i in 0..4
        var best = INF
        for j in 0..4
            best = min(best, values[j] + i as float)
        host[i] = best
    let c = [compared(values[0]), compared(values[1]), compared(values[2]), compared(values[3])]
    println(f\"{host[0]} {host[1]} {host[2]} {host[3]} {c[0]} {c[1]} {c[2]} {c[3]}\")
";

#[test]
fn a_minimum_started_from_infinity_is_a_shader_that_compiles() {
    assert_gpu_wgsl_valid(MINIMUM);
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn gpu_minimum_from_infinity_and_comparisons_give_the_hosts_answer() {
    let line = "-2.0 -1.0 0.0 1.0 55 55 55 60";
    assert_gpu_runs_with_output(MINIMUM, &format!("{line}\n{line}"));
}

/// Arithmetic on infinity and a value the kernel reads while it runs: each
/// sum, difference and product, and a `var` started at `INF` and added to,
/// is infinity, as on the host. A shader compiler that assumes no infinity
/// occurs folds such arithmetic to an arbitrary number when it can prove an
/// operand is infinity, so the device must never let it.
const ARITHMETIC: &str = "
use system.collections.array
use system.io
use system.math

fn sum(h float, k float, i int) float
    var best = INF
    if i == 0
        return INF + h
    if i == 1
        return h + INF
    if i == 2
        return INF - k
    if i == 3
        return INF * h
    if i == 4
        return -INF + h
    best = best + h
    best

fn main()
    let halves = [0.5, 0.5, 0.5, 0.5, 0.5, 0.5]
    gpu let hs = halves
    gpu var ys = Array<float, 6>()
    forall i in 0..6
        ys[i] = sum(hs[i], i as float, i)
    let d = ys
    println(f\"{d[0]} {d[1]} {d[2]} {d[3]} {d[4]} {d[5]}\")
    var host = Array<float, 6>()
    for i in 0..6
        host[i] = sum(halves[i], i as float, i)
    println(f\"{host[0]} {host[1]} {host[2]} {host[3]} {host[4]} {host[5]}\")
";

#[test]
fn arithmetic_on_infinity_is_a_shader_that_compiles() {
    assert_gpu_wgsl_valid(ARITHMETIC);
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn gpu_arithmetic_on_infinity_gives_the_hosts_infinity() {
    let line = "inf inf inf inf -inf inf";
    assert_gpu_runs_with_output(ARITHMETIC, &format!("{line}\n{line}"));
}

/// A kernel storing `pick(i)` into a `float` buffer, with `pick` and what it
/// reads declared by `declarations`.
fn pick_kernel(declarations: &str) -> String {
    format!(
        "
use system.collections.array

{declarations}

fn main()
    gpu var ys = Array<float, 3>()
    forall i in 0..3
        ys[i] = pick(i)
"
    )
}

/// Asserts `source` is refused at the line holding `marker` for the float
/// `written`, which the device's 32-bit float cannot hold.
fn assert_past_device_float(source: &str, marker: &str, written: &str) {
    let diagnostic = assert_refused_at(source, "MER_TAR_009", marker);
    for part in [written, "f32", "3.4028235e38"] {
        assert!(
            diagnostic.message.contains(part),
            "missing {part}: {}",
            diagnostic.message
        );
    }
    let help = diagnostic.help.unwrap_or_default();
    assert!(
        help.contains("INF") && help.contains("on the host"),
        "the help offers `INF` and the host: {help}"
    );
}

#[test]
fn a_float_literal_past_f32_in_a_kernel_body_is_refused() {
    for value in ["1.0e300", "-1.0e300"] {
        let source = format!(
            "
use system.collections.array

fn main()
    gpu var ys = Array<float, 3>()
    forall i in 0..3
        ys[i] = {value}
"
        );
        assert_past_device_float(&source, "ys[i] =", "1e300");
    }
}

#[test]
fn a_float_constant_past_f32_in_a_function_a_kernel_calls_is_refused() {
    let source = pick_kernel(
        "fn pick(i int) float
    1.0e300 + i as float",
    );
    let diagnostic = assert_refused_at(&source, "MER_TAR_009", "1.0e300 + i");
    assert!(
        diagnostic.message.contains("`pick` runs on the device"),
        "{}",
        diagnostic.message
    );
    assert_past_device_float(&source, "1.0e300 + i", "1e300");
}

#[test]
fn a_negated_float_constant_past_f32_in_a_called_function_is_refused() {
    assert_past_device_float(
        &pick_kernel(
            "fn pick(i int) float
    -1.0e300 + i as float",
        ),
        "-1.0e300 + i",
        "1e300",
    );
}

#[test]
fn a_const_past_f32_read_by_a_kernel_is_refused_where_it_is_read() {
    assert_past_device_float(
        &pick_kernel(
            "const BIG = 1.0e300

fn pick(i int) float
    BIG + i as float",
        ),
        "BIG + i",
        "1e300",
    );
}

#[test]
fn a_constant_table_element_past_f32_is_refused() {
    let source = pick_kernel(
        "const SCALES = [1.0, 1.0e300, 2.0]

fn pick(i int) float
    SCALES[i]",
    );
    let diagnostic = assert_refused_at(&source, "MER_TAR_009", "SCALES[i]");
    for part in ["element 1", "1e300", "f32"] {
        assert!(
            diagnostic.message.contains(part),
            "missing {part}: {}",
            diagnostic.message
        );
    }
}

/// The default is refused where it is written, which is where the number is.
#[test]
fn a_default_argument_past_f32_is_refused() {
    assert_past_device_float(
        &pick_kernel(
            "fn scaled(i int, by float = 1.0e300) float
    i as float * by

fn pick(i int) float
    scaled(i)",
        ),
        "by float = 1.0e300",
        "1e300",
    );
}

/// The host runs the same function with the number as written; only a
/// kernel calling it makes it device code.
#[test]
fn a_function_holding_a_float_past_f32_runs_on_the_host() {
    assert_runs_with_output(
        "
use system.io

fn pick(i int) float
    1.0e300 + i as float

fn main()
    println(f\"{pick(0) == 1.0e300}\")
",
        "true",
    );
}

/// `INF` read through a `const` and a constant table is infinity written on
/// purpose, and compiles.
#[test]
fn infinity_through_a_const_and_a_constant_table_compiles() {
    let source = pick_kernel(
        "use system.math

const FAR = INF
const LIMITS = [-INF, 0.0, INF]

fn pick(i int) float
    if i == 0: FAR else: LIMITS[i]",
    );
    assert_gpu_wgsl_valid(&source);
    assert_spells_no_infinity(&compile_to_wgsl(&source));
}

/// A kernel picking each element of a 24-entry table — too large to be held
/// as its bytes on the host — whose last two are `INF` and `-INF`, inside a
/// loop, and printing a finite element and both infinities.
fn infinite_table_program() -> String {
    let finite = (0..22)
        .map(|index| format!("{index}.5"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "
use system.collections.array
use system.io
use system.math

const LIMITS = [{finite}, INF, -INF]

fn main()
    gpu var ys = Array<f32, 24>()
    forall i in 0..24
        var picked = LIMITS[0]
        for k in 0..24
            if k == i
                picked = LIMITS[k]
        ys[i] = picked as f32
    let d = ys
    println(f\"{{d[3]}} {{d[22]}} {{d[23]}}\")
"
    )
}

/// A table holding infinity reads it through the infinity helper, which a
/// module-scope constant cannot call, so the table is built where the kernel
/// reads it, as it always was, and no constant declaration holds it.
#[test]
fn a_table_holding_infinity_is_built_where_the_kernel_reads_it() {
    let source = infinite_table_program();
    let wgsl = compile_to_wgsl(&source);
    let built: Vec<&str> = (wgsl.lines())
        .filter(|line| line.contains("array<f32, 24>(0.5, 1.5,"))
        .collect();
    assert!(
        !built.is_empty()
            && built.iter().all(|line| {
                line.starts_with(char::is_whitespace) && line.contains("_float_infinity__f32()")
            }),
        "the table should be built inside the kernel, through the helper:\n{wgsl}"
    );
    assert!(
        !wgsl.lines().any(|line| line.starts_with("const ")),
        "no module-scope constant can hold infinity:\n{wgsl}"
    );
    assert_spells_no_infinity(&wgsl);
    assert_gpu_wgsl_valid(&source);
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_table_holding_infinity_reads_back_the_hosts_infinity() {
    assert_gpu_runs_with_output(&infinite_table_program(), "3.5 inf -inf");
}
