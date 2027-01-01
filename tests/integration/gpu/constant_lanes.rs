// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! An integer constant in a function a kernel calls, or in a `gpu fn`.
//!
//! The device holds every integer in a 32-bit lane, so a constant outside its
//! lane is a shader the device refuses to compile. A function is known to run
//! there only through the kernels calling it: the host runs the same function
//! with the constant as it is written.

use super::device::assert_gpu_runs_with_output;
use super::helpers::{assert_gpu_wgsl_valid, compile_to_wgsl};
use crate::integration::utils::{assert_refused_at, assert_runs_with_output, check_project_report};

/// A kernel calling `pick(i)`, which `declarations` declares.
fn pick_kernel(declarations: &str) -> String {
    format!(
        "
use system.collections.array

{declarations}

fn main()
    gpu var ys = Array<int, 3>()
    forall i in 0..3
        ys[i] = pick(i)
"
    )
}

/// Asserts the kernel calling the `pick` of `declarations` is refused at the
/// line holding `marker`, for a constant of `value` outside `range`.
fn assert_constant_refused(declarations: &str, marker: &str, value: &str, range: &str) {
    let source = pick_kernel(declarations);
    let diagnostic = assert_refused_at(&source, "MER_TAR_009", marker);
    for part in ["`pick` runs on the device", value, range] {
        assert!(
            diagnostic.message.contains(part),
            "missing {part}: {}",
            diagnostic.message
        );
    }
    let help = diagnostic.help.unwrap_or_default();
    assert!(
        help.contains(range) && help.contains("on the host"),
        "{help}"
    );
}

const SIGNED: &str = "[-2147483648, 2147483647]";
const UNSIGNED: &str = "[0, 4294967295]";

#[test]
fn a_literal_past_its_lane_in_a_called_function_is_refused_where_it_is_written() {
    assert_constant_refused(
        "fn pick(i int) int
    let wide i64 = 9000000000
    (wide - i as i64) as int",
        "let wide",
        "9000000000",
        SIGNED,
    );
}

#[test]
fn a_scalar_const_past_its_lane_is_refused_where_it_is_read() {
    assert_constant_refused(
        "const BIG i64 = 9000000000

fn pick(i int) int
    let base = i as i64
    (BIG - base) as int",
        "(BIG - base)",
        "9000000000",
        SIGNED,
    );
}

/// `int` is 64 bits on the host and the same 32-bit lane on the device.
#[test]
fn an_int_literal_past_its_lane_is_refused() {
    assert_constant_refused(
        "fn pick(i int) int
    if i > 2147483648: 1 else: i",
        "if i >",
        "2147483648",
        SIGNED,
    );
}

/// A comparison with a number and a `match` arm naming it are refused alike.
#[test]
fn an_int_literal_past_its_lane_is_refused_in_a_comparison_and_a_match_arm() {
    for (declarations, marker, value) in [
        (
            "fn pick(i int) int
    if i == 3000000000: 1 else: i",
            "if i ==",
            "3000000000",
        ),
        (
            "fn pick(i int) int
    match i
        3000000000: 1
        _: i",
            "match i",
            "3000000000",
        ),
        (
            "fn pick(i int) int
    match i
        1: 5
        3000000000: 1
        _: i",
            "match i",
            "3000000000",
        ),
    ] {
        assert_constant_refused(declarations, marker, value, SIGNED);
    }
}

/// A `forall` body matching on a number past its lane is refused as a
/// function it calls is.
#[test]
fn a_match_arm_past_its_lane_in_a_forall_is_refused() {
    let source = "
use system.collections.array

fn main()
    gpu var ys = Array<int, 3>()
    forall i in 0..3
        ys[i] = match i
            3000000000: 1
            _: i
";
    let diagnostic = assert_refused_at(source, "MER_TAR_009", "ys[i] = match i");
    assert!(
        diagnostic.message.contains("3000000000") && diagnostic.message.contains(SIGNED),
        "{}",
        diagnostic.message
    );
}

/// A case at the top of the lane its number is held in compiles.
#[test]
fn a_match_arm_at_the_top_of_its_lane_compiles() {
    assert_gpu_wgsl_valid(&pick_kernel(
        "fn pick(i int) int
    match i
        2147483647: 1
        _: i",
    ));
}

#[test]
fn a_negated_literal_one_below_its_lane_is_refused() {
    assert_constant_refused(
        "fn pick(i int) int
    if i > -2147483649: i else: 0",
        "if i >",
        "-2147483649",
        SIGNED,
    );
}

#[test]
fn a_u64_literal_past_the_unsigned_lane_is_refused() {
    assert_constant_refused(
        "fn pick(i int) int
    let mask u64 = 4294967296
    if mask > 5: i else: 0",
        "let mask",
        "4294967296",
        UNSIGNED,
    );
}

/// A constant is checked wherever it is written, not only where a local is
/// bound to it.
#[test]
fn a_constant_past_its_lane_is_refused_as_an_element_a_bound_and_an_argument() {
    for (declarations, marker) in [
        (
            "fn pick(i int) int
    let held [i64; 2] = [1, 9000000000]
    if held[i % 2] > 1: i else: 0",
            "let held",
        ),
        (
            "fn pick(i int) int
    var steps = 0
    for k in 0..9000000000
        steps += 1
    steps + i",
            "for k",
        ),
        (
            "fn least(a int, b int) int
    if a < b: a else: b

fn pick(i int) int
    least(i, 9000000000)",
            "least(i, 9",
        ),
    ] {
        assert_constant_refused(declarations, marker, "9000000000", SIGNED);
    }
}

/// A function reached only through another one the kernel calls runs on the
/// device as well.
#[test]
fn a_constant_past_its_lane_is_refused_through_a_second_call() {
    let source = pick_kernel(
        "fn offset(i int) int
    if i > 9000000000: 1 else: i

fn pick(i int) int
    offset(i)",
    );
    let diagnostic = assert_refused_at(&source, "MER_TAR_009", "if i >");
    assert!(
        diagnostic.message.contains("`offset` runs on the device"),
        "{}",
        diagnostic.message
    );
}

#[test]
fn a_gpu_fn_reading_a_scalar_const_past_its_lane_is_refused() {
    let source = "
use system.collections.array

const BIG = 9000000000

gpu fn spread(ys out Array<int, 3>)
    let i = kernel.thread_idx.x
    ys[i] = i + BIG

fn main()
    gpu var ys = Array<int, 3>()
    spread(out ys).launch(Dim3(1, 1, 1), Dim3(3, 1, 1))
";
    let diagnostic = assert_refused_at(source, "MER_TAR_009", "ys[i] = i + BIG");
    assert!(
        diagnostic.message.contains("`spread` runs on the device")
            && diagnostic.message.contains("9000000000"),
        "{}",
        diagnostic.message
    );
}

/// The refusal names the file the function is written in, not the program's.
#[test]
fn a_constant_past_its_lane_in_an_imported_function_is_refused_in_its_module() {
    let main = "use system.collections.array
use local.helpers.{pick}

fn main()
    gpu var ys = Array<int, 3>()
    forall i in 0..3
        ys[i] = pick(i)
";
    let helpers = "private const BIG = 9000000000

public fn pick(i int) int
    if i > BIG: 1 else: i
";
    let report = check_project_report(&[("main.mi", main), ("helpers.mi", helpers)]);
    assert!(
        report.contains("MER_TAR_009") && report.contains("helpers.mi:4:"),
        "{report}"
    );
}

/// A number cast where it is written is held only in the lane it is cast to,
/// so it is that lane it must fit; a float takes any integer, rounded.
#[test]
fn a_constant_cast_into_a_lane_holding_it_compiles() {
    for cast in [
        "2246822519 as u32",
        "4294967295 as u64",
        "3000000000 as u8",
        "9000000000 as f32",
        "(-9000000000) as f32",
    ] {
        assert_gpu_wgsl_valid(&pick_kernel(&format!(
            "fn pick(i int) int
    let held = {cast}
    if held as int > 5: i else: 0"
        )));
    }
}

/// A `forall` and a `gpu fn`, each binding `held` to `value` in its own body.
fn kernels_holding(value: &str) -> [String; 2] {
    [
        format!(
            "
use system.collections.array

fn main()
    gpu var ys = Array<int, 3>()
    forall i in 0..3
        let held = {value}
        ys[i] = i if held as int > 5 else 0
"
        ),
        format!(
            "
use system.collections.array

gpu fn fill(ys out Array<int, 3>)
    let i = kernel.thread_idx.x
    let held = {value}
    ys[i] = i if held as int > 5 else 0

fn main()
    gpu var ys = Array<int, 3>()
    fill(out ys).launch(Dim3(1, 1, 1), Dim3(3, 1, 1))
"
        ),
    ]
}

/// A kernel's own body takes the casts a function it calls takes.
#[test]
fn a_literal_cast_in_a_kernel_body_into_a_lane_holding_it_compiles() {
    for cast in [
        "2246822519 as u32",
        "4294967295 as u32",
        "3000000000 as u8",
        "3000000000 as u16",
        "9000000000 as f32",
        "(-9000000000) as f32",
    ] {
        for source in kernels_holding(cast) {
            assert_gpu_wgsl_valid(&source);
        }
    }
}

#[test]
fn a_literal_cast_in_a_kernel_body_into_a_lane_too_narrow_for_it_is_refused() {
    for (value, target) in [
        ("9000000000", "u32"),
        ("3000000000", "i32"),
        ("3000000000", "i8"),
        ("3000000000", "int"),
        ("-3000000000", "u32"),
    ] {
        for source in kernels_holding(&format!("({value}) as {target}")) {
            let diagnostic = assert_refused_at(&source, "MER_TAR_009", "let held");
            let magnitude = value.trim_start_matches('-');
            assert!(
                diagnostic.message.contains(magnitude) && diagnostic.message.contains("i32 range"),
                "{}",
                diagnostic.message
            );
        }
    }
}

/// Only the literal the cast reads is written into the target: one computed
/// with first, or chosen by a condition, is held in its own lane.
#[test]
fn a_literal_a_kernel_computes_with_before_the_cast_is_judged_by_its_own_lane() {
    for value in [
        "(2246822519 + i) as u32",
        "(2246822519 if i > 1 else 7) as u32",
    ] {
        let source = format!(
            "
use system.collections.array

fn main()
    gpu var ys = Array<int, 3>()
    forall i in 0..3
        let held = {value}
        ys[i] = i if held > 5 else 0
"
        );
        assert_refused_at(&source, "MER_TAR_009", "let held");
    }
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_literal_cast_in_a_kernel_body_has_the_host_value_on_the_device() {
    for (cast, ty, value) in [
        ("2246822519 as u32", "u32", "2246822519"),
        ("3000000000 as u8", "u8", "0"),
        ("3000000001 as u16", "u16", "24065"),
        ("8589934592 as f32", "f32", "8589934592.0"),
        ("(-8589934592) as f32", "f32", "-8589934592.0"),
    ] {
        assert_gpu_runs_with_output(
            &format!(
                "
use system.collections.array
use system.io

gpu var ys = Array<{ty}, 2>()

forall i in 0..2
    ys[i] = {cast}

let device = ys
println(f\"{{{cast}}} {{device[1]}}\")
"
            ),
            &format!("{value} {value}"),
        );
    }
}

/// A `forall` binding `held` to `value`, under `declaration` (a `const`)
/// written at the top of the program, then in the function launching it.
fn foralls_reading_const(declaration: &str, value: &str) -> [String; 2] {
    let program = |module: &str, local: &str| {
        format!(
            "
use system.collections.array

{module}

fn main()
    {local}
    gpu var ys = Array<int, 3>()
    forall i in 0..3
        let held = {value}
        ys[i] = i if held as int > 5 else 0
"
        )
    };
    [program(declaration, ""), program("", declaration)]
}

/// A kernel reads a `const` as the number it stands for, wherever the `const`
/// is declared, so a cast of it is judged as a cast of that number.
#[test]
fn a_const_cast_in_a_forall_into_a_lane_holding_it_compiles() {
    for (declaration, value) in [
        ("const SEED = 2246822519", "SEED as u32"),
        ("const SEED = 9000000000", "SEED as f32"),
        ("const SEED u32 = 4294967295", "SEED as i32"),
        ("const SEED = 1.5", "SEED as int"),
    ] {
        for source in foralls_reading_const(declaration, value) {
            assert_gpu_wgsl_valid(&source);
        }
    }
}

#[test]
fn a_const_past_its_lane_in_a_forall_is_refused_with_a_repair() {
    for (declaration, value, number) in [
        ("const SEED = 2246822519", "SEED", "2246822519"),
        ("const SEED = 2246822519", "SEED as i32", "2246822519"),
        ("const SEED = 9000000000", "SEED as u32", "9000000000"),
        ("const SEED = -3000000000", "SEED as u32", "-3000000000"),
        ("const SEED u32 = 4294967295", "SEED as int", "4294967295"),
    ] {
        for source in foralls_reading_const(declaration, value) {
            let diagnostic = assert_refused_at(&source, "MER_TAR_009", "let held");
            assert!(
                diagnostic.message.contains(number) && diagnostic.message.contains(SIGNED),
                "{}",
                diagnostic.message
            );
            let help = diagnostic.help.unwrap_or_default();
            assert!(help.contains("on the host"), "{help}");
        }
    }
}

/// A type with no device form has none as a `const` either.
#[test]
fn a_const_a_kernel_has_no_number_for_is_refused_in_a_forall() {
    for declaration in ["const SEED i128 = 5", "const SEED f64 = 1.5"] {
        for source in foralls_reading_const(declaration, "SEED as int") {
            assert_refused_at(&source, "MER_TAR_005", "let held");
        }
    }
}

/// A `let` is a value of the host's, passed to the kernel in its own lane.
#[test]
fn a_let_cast_in_a_forall_is_still_judged_by_the_lane_it_travels_in() {
    let source = "
use system.collections.array

fn main()
    let seed = 2246822519
    gpu var ys = Array<int, 3>()
    forall i in 0..3
        let held = seed as u32
        ys[i] = i if held > 5 else 0
";
    let diagnostic = assert_refused_at(source, "MER_TAR_009", "let held");
    assert!(
        diagnostic.message.contains("capture 'seed'"),
        "{}",
        diagnostic.message
    );
}

/// A `const` declared in the function is written into the shader as the number
/// it stands for, with no uniform passing it.
#[test]
fn a_const_of_the_launching_function_is_written_into_the_shader() {
    let source = "
use system.collections.array

fn main()
    const STEP = 41
    gpu var ys = Array<int, 3>()
    forall i in 0..3
        ys[i] = i + STEP
";
    let wgsl = compile_to_wgsl(source);
    assert!(
        wgsl.contains("41") && !wgsl.contains("var<uniform>"),
        "{wgsl}"
    );
    assert_gpu_wgsl_valid(source);
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_const_read_in_a_forall_has_the_host_value_on_the_device() {
    assert_gpu_runs_with_output(
        "
use system.collections.array
use system.io

const SEED = 2246822519

fn main()
    const STEP = 3000000000
    const TABLE = [10, 20, 30]
    const ON = true
    gpu var ys = Array<u32, 3>()
    forall i in 0..3
        ys[i] = SEED as u32 if i == 0 else STEP as u32
    gpu var zs = Array<int, 3>()
    forall i in 0..3
        zs[i] = TABLE[i] if ON else 0
    let y = ys
    let z = zs
    println(f\"{SEED as u32} {y[0]} {STEP as u32} {y[1]} {z[0]} {z[2]}\")
",
        "2246822519 2246822519 3000000000 3000000000 10 30",
    );
}

#[test]
fn a_constant_cast_into_a_lane_too_narrow_for_it_is_refused() {
    for (value, target) in [
        ("9000000000", "u32"),
        ("3000000000", "i32"),
        ("3000000000", "i8"),
        ("-3000000000", "u32"),
    ] {
        assert_constant_refused(
            &format!(
                "fn pick(i int) int
    let held = ({value}) as {target}
    if held > 5: i else: 0"
            ),
            "let held",
            value,
            SIGNED,
        );
    }
}

/// A cast between the two signs keeps the bits, as it does on the host, so the
/// shader must convert the number from the lane it has, not spell it in one
/// that cannot hold it.
const SIGN_CASTS: [(&str, &str); 6] = [
    ("(-5) as u32", "4294967291"),
    ("(-5) as u16", "65531"),
    ("(-5) as u8", "251"),
    ("(-2147483648) as u32", "2147483648"),
    ("BELOW as u32", "4294967293"),
    ("TOP as i32", "-1"),
];

const SIGN_CAST_CONSTS: &str = "const BELOW i8 = -3
const TOP u32 = 4294967295";

#[test]
fn a_constant_cast_to_the_other_sign_compiles() {
    for (cast, _) in SIGN_CASTS {
        assert_gpu_wgsl_valid(&pick_kernel(&format!(
            "{SIGN_CAST_CONSTS}

fn pick(i int) int
    let held = {cast}
    if held > 7: i else: 0"
        )));
        assert_gpu_wgsl_valid(&format!(
            "
use system.collections.array

{SIGN_CAST_CONSTS}

fn main()
    gpu var ys = Array<int, 3>()
    forall i in 0..3
        let held = {cast}
        ys[i] = i if held > 7 else 0
"
        ));
    }
}

/// The host prints each value beside the one a called function, then a
/// `forall` body, computed.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_constant_cast_to_the_other_sign_has_the_host_value_on_the_device() {
    for (cast, value) in SIGN_CASTS {
        let ty = cast.rsplit(' ').next().unwrap_or_default();
        assert_gpu_runs_with_output(
            &format!(
                "
use system.collections.array
use system.io

{SIGN_CAST_CONSTS}

fn pick() {ty}
    {cast}

gpu var ys = Array<{ty}, 2>()

forall i in 0..2
    ys[i] = pick() if i == 0 else {cast}

let device = ys
println(f\"{{pick()}} {{device[0]}} {{device[1]}}\")
"
            ),
            &format!("{value} {value} {value}"),
        );
    }
}

/// A 64-bit type holds more on the host than its device lane does, so a cast
/// whose result needs those bits has no device value.
#[test]
fn a_constant_cast_to_a_64_bit_type_its_lane_cannot_hold_is_refused() {
    for (cast, value, range) in [
        ("(-5) as u64", "-5", UNSIGNED),
        ("BELOW as u64", "-3", UNSIGNED),
        ("TOP as int", "4294967295", SIGNED),
        ("TOP as i64", "4294967295", SIGNED),
    ] {
        assert_constant_refused(
            &format!(
                "{SIGN_CAST_CONSTS}

fn pick(i int) int
    let held = {cast}
    if held > 7: i else: 0"
            ),
            "let held",
            value,
            range,
        );
    }
}

/// Each end of both lanes is a value the lane holds.
#[test]
fn a_constant_at_either_end_of_its_lane_compiles() {
    for (ty, value) in [
        ("i64", "-2147483648"),
        ("int", "-2147483648"),
        ("i64", "2147483647"),
        ("u64", "4294967295"),
        ("u64", "0"),
    ] {
        let source = pick_kernel(&format!(
            "fn pick(i int) int
    let edge {ty} = {value}
    if edge > 5: i + 1 else: i"
        ));
        let wgsl = compile_to_wgsl(&source);
        assert!(wgsl.contains(value), "{value} is in the shader:\n{wgsl}");
        assert_gpu_wgsl_valid(&source);
    }
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_constant_at_the_bottom_of_its_lane_computes_on_the_device() {
    assert_gpu_runs_with_output(
        "
use system.collections.array
use system.io

const LOWEST i64 = -2147483648

fn pick(i int) int
    (LOWEST + i as i64) as int

gpu var ys = Array<int, 3>()

forall i in 0..3
    ys[i] = pick(i)

let host = ys
println(f\"{host[0]} {host[1]} {host[2]}\")
",
        "-2147483648 -2147483647 -2147483646",
    );
}

/// Nothing is refused in a function no kernel calls, in a program that has
/// kernels too.
#[test]
fn a_function_only_the_host_calls_keeps_its_64_bit_constants() {
    assert_runs_with_output(
        "
use system.io

const BIG i64 = 9000000000

fn pick(i int) i64
    let wide i64 = 1000000000000
    BIG + wide + i as i64

println(f\"{pick(2)}\")
",
        "1009000000002",
    );
    crate::integration::utils::assert_builds(&format!(
        "{}    println(f\"{{wide(1)}}\")\n",
        pick_kernel(
            "use system.io

fn wide(i int) int
    i + 9000000000

fn pick(i int) int
    i + 1"
        )
    ));
}

/// A default is written in the file declaring the function and runs at the
/// call leaving it out, so the refusal points at that call: in the kernel, or
/// in a function the kernel calls.
#[test]
fn a_default_of_an_imported_function_past_its_lane_is_refused_at_the_call() {
    let padding = "// a line that moves the declaration down\n".repeat(14);
    let helpers = format!(
        "{padding}public fn pick(i int, above int = 9000000000) int
    if i > above: 1 else: i
"
    );
    for (reads, call) in [("pick(i)", "main.mi:10:17"), ("near(i)", "main.mi:5:5")] {
        let main = format!(
            "use system.collections.array
use local.helpers.{{pick}}

fn near(i int) int
    pick(i)

fn main()
    gpu var ys = Array<int, 3>()
    forall i in 0..3
        ys[i] = {reads}
"
        );
        let report = check_project_report(&[("main.mi", &main), ("helpers.mi", &helpers)]);
        assert!(
            report.contains("MER_TAR_009")
                && report.contains(call)
                && report.contains("where 9000000000 exceeds i32 range"),
            "expected {call}:\n{report}"
        );
    }
}
