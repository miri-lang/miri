// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Values of a program's own types in device code: a struct, a tuple and an
//! enum without payloads.
//!
//! A struct whose every field is a value device code holds (a 32-bit number,
//! a `bool`, a vector of a device lane type, a fixed-size array of those, a
//! tuple or enum such as these, or another such struct) is a device value
//! itself, and so is a tuple of them: a kernel and every function it calls
//! binds one, passes it, returns it and writes its fields, and WGSL declares
//! it as a struct passed by value. An enum none of whose variants carries a
//! payload is held as its discriminant, which a `match` reads. Each
//! position is checked three ways: the kernel module validates, the host
//! computes the values the device is held to, and the device computes them.
//! A struct holding a field device code cannot hold stays a host value and is
//! refused where device code writes it.

use super::bundle_validation::{build_bundle_to_tempdir, read_manifest, validate_wgsl};
use super::device::assert_gpu_runs_with_output;
use super::helpers::{assert_gpu_wgsl_valid, compile_to_wgsl};
use super::utils::*;

/// A struct result: `lit(x)` builds and returns a `Light`.
const RESULT: &str = "
use system.gpu
use system.collections.array

struct Light
    red f32
    green f32

fn lit(amount f32) Light
    Light(red: amount, green: amount * 0.5)

fn main()
    gpu var seen = Array<f32, 4>()
    gpu forall i in 0..4
        let light = lit(i as f32)
        seen[i] = light.red + light.green
    let h = seen
    println(f'{h[0]} {h[1]} {h[2]} {h[3]}')
";

/// A struct holding a struct, a vector, a `bool` and an integer, built in the
/// kernel and read through more than one field.
const NESTED: &str = "
use system.gpu
use system.gpu.vector
use system.collections.array

struct Light
    red f32
    green f32

struct Beam
    light Light
    at Vec2<f32>
    lit bool
    count i32

fn beam(x f32) Beam
    Beam(light: Light(red: x, green: 1.0), at: Vec2<f32>(x, 2.0), lit: x > 1.0, count: 3)

fn main()
    gpu var seen = Array<f32, 4>()
    gpu forall i in 0..4
        let b = beam(i as f32)
        let extra f32 = 10.0 if b.lit else 0.0
        seen[i] = b.light.red + b.light.green + b.at.y + (b.count as f32) + extra
    let h = seen
    println(f'{h[0]} {h[1]} {h[2]} {h[3]}')
";

/// A struct parameter, handed on from one function a kernel calls to another.
const PARAMETER: &str = "
use system.gpu
use system.collections.array

struct Light
    red f32
    green f32

fn weigh(l Light) f32
    l.red * 10.0 + l.green

fn relay(l Light) f32
    weigh(l) + 1.0

fn main()
    gpu var seen = Array<f32, 4>()
    gpu forall i in 0..4
        seen[i] = relay(Light(red: i as f32, green: 2.0))
    let h = seen
    println(f'{h[0]} {h[1]} {h[2]} {h[3]}')
";

/// A struct in a `var`, written field by field, a nested field included, and
/// handed to a function that writes it through `out`.
const FIELD_WRITES: &str = "
use system.gpu
use system.collections.array

struct Light
    red f32
    green f32

struct Beam
    light Light
    width f32

fn widen(b out Beam)
    b.width = b.width * 2.0

fn main()
    gpu var seen = Array<f32, 4>()
    gpu forall i in 0..4
        var b = Beam(light: Light(red: 0.0, green: 0.0), width: 1.0)
        b.light.red = i as f32
        b.light.green = b.light.red * 2.0
        widen(out b)
        seen[i] = b.light.red + b.light.green + b.width
    let h = seen
    println(f'{h[0]} {h[1]} {h[2]} {h[3]}')
";

/// A tuple result, destructured into two bindings.
const TUPLE: &str = "
use system.gpu
use system.collections.array

fn place(i int) (f32, f32)
    (i as f32, 2.0)

fn main()
    gpu var seen = Array<f32, 4>()
    gpu forall i in 0..4
        let (x, y) = place(i)
        seen[i] = x * 10.0 + y
    let h = seen
    println(f'{h[0]} {h[1]} {h[2]} {h[3]}')
";

/// An enum local chosen by a condition, and returned by a function a kernel
/// calls, read by a `match` and compared with `==` and `!=`, in the kernel
/// and in a function it calls.
const ENUM: &str = "
use system.gpu
use system.collections.array

enum Phase
    Waiting
    Flying
    Landed

fn phase_of(i int) Phase
    Phase.Landed if i == 3 else Phase.Waiting

fn is_grounded(p Phase) bool
    p != Phase.Flying

fn main()
    gpu var seen = Array<i32, 4>()
    gpu forall i in 0..4
        let phase = Phase.Flying if i == 1 else phase_of(i)
        var code i32 = 0
        match phase
            Phase.Waiting: code = 1
            Phase.Flying: code = 2
            Phase.Landed: code = 30
        let grounded i32 = 100 if is_grounded(phase) else 0
        let landed i32 = 1000 if phase == Phase.Landed else 0
        seen[i] = code + grounded + landed
    let h = seen
    println(f'{h[0]} {h[1]} {h[2]} {h[3]}')
";

/// A struct holding a fixed-size array, an `i8` and a `bool`, its array read
/// at a computed index, beside a tuple built in the kernel and two structs
/// and two tuples compared with `==`, which compares their fields as on the
/// host.
const MEMBERS: &str = "
use system.gpu
use system.collections.array

struct Cell
    vals Array<f32, 3>
    small i8
    on bool

struct Spot
    x f32
    on bool

fn main()
    gpu var seen = Array<f32, 4>()
    gpu forall i in 0..4
        var c = Cell(vals: [1.0, 2.0, 3.0], small: 120, on: true)
        c.small = c.small + (i as i8)
        let p = (1, i)
        let q = (1, i)
        let pairs f32 = 1.0 if p == q else 0.0
        let spot = Spot(x: 1.0, on: i > 1)
        let spots f32 = 10.0 if spot == Spot(x: 1.0, on: c.on) else 0.0
        let k = i % 3
        seen[i] = c.vals[k] + (c.small as f32) + (p.1 as f32) + pairs + spots
    let h = seen
    println(f'{h[0]} {h[1]} {h[2]} {h[3]}')
";

/// Constant tuples of device values, read in the kernel's own body and in a
/// function it calls: each member is the number or `bool` it is written as.
const CONSTANT: &str = "
use system.gpu
use system.collections.array

const PAIR = (1, 20)
const MIX = (1.5, true, (3, 4))

fn shifted(i int) int
    PAIR.1 + MIX.2.0 + i

fn main()
    gpu var seen = Array<int, 4>()
    gpu forall i in 0..4
        let on = 1 if MIX.1 else 0
        seen[i] = PAIR.0 + shifted(i) * 10 + on + MIX.2.1 + (MIX.0 * 2.0) as int
    let h = seen
    println(f'{h[0]} {h[1]} {h[2]} {h[3]}')
";

/// An `i8` field computed past its range: the device stops the program as
/// the host does, the field read at its own width.
const MEMBER_OVERFLOW: &str = "
use system.gpu
use system.collections.array

struct Cell
    small i8

fn main()
    gpu var seen = Array<int, 4>()
    gpu forall i in 0..4
        var c = Cell(small: 125)
        c.small = c.small + (i as i8)
        seen[i] = c.small as int
    let h = seen
    println(f'{h[0]} {h[1]} {h[2]} {h[3]}')
";

#[test]
fn a_struct_result_emits_valid_wgsl() {
    assert_gpu_wgsl_valid(RESULT);
}

/// The struct is declared once, as a WGSL struct passed by value.
#[test]
fn a_struct_is_declared_as_a_wgsl_struct() {
    let wgsl = compile_to_wgsl(RESULT);
    assert_eq!(wgsl.matches("struct ").count(), 1, "{wgsl}");
    assert!(wgsl.contains("red: f32"), "{wgsl}");
}

/// The web bundle's kernel modules declare the struct and validate.
#[test]
fn a_struct_result_builds_for_the_web() {
    let manifest = read_manifest(&build_bundle_to_tempdir(RESULT));
    let seeds = manifest["seed"].as_array().expect("seed is an array");
    assert!(!seeds.is_empty(), "the bundle has a seed kernel");
    for kernel in seeds {
        let wgsl = kernel["wgsl"].as_str().expect("wgsl is a string");
        assert!(wgsl.contains("fn lit("), "{wgsl}");
        assert!(wgsl.contains("struct "), "{wgsl}");
        validate_wgsl(wgsl);
    }
}

#[test]
fn a_struct_result_computes_the_values_on_the_host() {
    assert_runs_with_output(&host_twin(RESULT), "0.0 1.5 3.0 4.5");
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_struct_result_computes_the_values() {
    assert_gpu_runs_with_output(RESULT, "0.0 1.5 3.0 4.5");
}

#[test]
fn a_nested_struct_emits_valid_wgsl() {
    assert_gpu_wgsl_valid(NESTED);
}

#[test]
fn a_nested_struct_computes_the_values_on_the_host() {
    assert_runs_with_output(&host_twin(NESTED), "6.0 7.0 18.0 19.0");
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_nested_struct_computes_the_values() {
    assert_gpu_runs_with_output(NESTED, "6.0 7.0 18.0 19.0");
}

#[test]
fn a_struct_parameter_emits_valid_wgsl() {
    assert_gpu_wgsl_valid(PARAMETER);
}

#[test]
fn a_struct_parameter_computes_the_values_on_the_host() {
    assert_runs_with_output(&host_twin(PARAMETER), "3.0 13.0 23.0 33.0");
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_struct_parameter_computes_the_values() {
    assert_gpu_runs_with_output(PARAMETER, "3.0 13.0 23.0 33.0");
}

#[test]
fn a_struct_written_field_by_field_emits_valid_wgsl() {
    assert_gpu_wgsl_valid(FIELD_WRITES);
}

#[test]
fn a_struct_written_field_by_field_computes_the_values_on_the_host() {
    assert_runs_with_output(&host_twin(FIELD_WRITES), "2.0 5.0 8.0 11.0");
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_struct_written_field_by_field_computes_the_values() {
    assert_gpu_runs_with_output(FIELD_WRITES, "2.0 5.0 8.0 11.0");
}

#[test]
fn a_tuple_result_emits_valid_wgsl() {
    assert_gpu_wgsl_valid(TUPLE);
}

#[test]
fn a_tuple_result_computes_the_values_on_the_host() {
    assert_runs_with_output(&host_twin(TUPLE), "2.0 12.0 22.0 32.0");
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_tuple_result_computes_the_values() {
    assert_gpu_runs_with_output(TUPLE, "2.0 12.0 22.0 32.0");
}

#[test]
fn an_enum_local_emits_valid_wgsl() {
    assert_gpu_wgsl_valid(ENUM);
}

#[test]
fn an_enum_local_computes_the_values_on_the_host() {
    assert_runs_with_output(&host_twin(ENUM), "101 2 101 1130");
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn an_enum_local_computes_the_values() {
    assert_gpu_runs_with_output(ENUM, "101 2 101 1130");
}

#[test]
fn a_constant_tuple_emits_valid_wgsl() {
    assert_gpu_wgsl_valid(CONSTANT);
}

#[test]
fn a_constant_tuple_computes_the_values_on_the_host() {
    assert_runs_with_output(&host_twin(CONSTANT), "239 249 259 269");
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_constant_tuple_computes_the_values() {
    assert_gpu_runs_with_output(CONSTANT, "239 249 259 269");
}

#[test]
fn struct_members_of_every_device_kind_emit_valid_wgsl() {
    assert_gpu_wgsl_valid(MEMBERS);
}

#[test]
fn struct_members_of_every_device_kind_compute_the_values_on_the_host() {
    assert_runs_with_output(&host_twin(MEMBERS), "122.0 125.0 138.0 138.0");
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn struct_members_of_every_device_kind_compute_the_values() {
    assert_gpu_runs_with_output(MEMBERS, "122.0 125.0 138.0 138.0");
}

#[test]
fn an_overflowing_struct_member_stops_the_program_on_the_host() {
    assert_runtime_error(&host_twin(MEMBER_OVERFLOW), "integer overflow");
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn an_overflowing_struct_member_stops_the_program() {
    assert_runtime_error(MEMBER_OVERFLOW, "a GPU kernel faulted: integer overflow");
}

/// `source` with every kernel run on the host: `gpu var` a plain `var` and
/// `gpu forall` a plain `for`, so the host computes what the device must.
fn host_twin(source: &str) -> String {
    source
        .replace("gpu var", "var")
        .replace("gpu forall", "for")
}

/// A kernel storing `stored` into `seen`, with `declarations` at the top of
/// the file and `bound` bound to `held` in the kernel's own body.
fn kernel_binding(declarations: &str, bound: &str) -> String {
    format!(
        "
use system.gpu
use system.collections.array

{declarations}

fn main()
    gpu var seen = Array<int, 2>()
    gpu forall i in 0..2
        let held = {bound}
        seen[i] = i
"
    )
}

/// Values device code cannot hold, each with the declarations it needs and the
/// type it is: a struct with an `f64`, an `f16` or a `String` field, and an
/// enum whose variant carries a payload.
const UNHELD: [(&str, &str, &str); 4] = [
    ("struct Wide\n    x f64\n", "Wide(x: 1.0)", "Wide"),
    ("struct Half\n    x f16\n", "Half(x: 1.0)", "Half"),
    (
        "struct Label\n    name String\n",
        "Label(name: \"a\")",
        "Label",
    ),
    (
        "enum Shape\n    Circle(f32)\n    Dot\n",
        "Shape.Circle(1.0)",
        "Shape",
    ),
];

/// A struct holding a field device code cannot hold stays a host value: a
/// kernel binding one is refused where it binds it. `check` reports it, as a
/// type error, before anything is built, launched or validated.
#[test]
fn a_value_the_device_cannot_hold_is_refused_in_a_kernel() {
    let others = [
        (
            "struct Label\n    x f32\n    name String\n",
            "Label(x: 1.0, name: \"a\")",
        ),
        (
            "class Boxed\n    var n int\n\nstruct Holder\n    b Boxed\n",
            "Holder(b: Boxed(n: 1))",
        ),
        (
            "struct Inner\n    x f64\n\nstruct Outer\n    inner Inner\n",
            "Outer(inner: Inner(x: 1.0))",
        ),
    ];
    let unheld = UNHELD.map(|(declarations, bound, _)| (declarations, bound));
    for (declarations, bound) in unheld.into_iter().chain(others) {
        let source = kernel_binding(declarations, bound);
        assert_refused_at(&source, "MER_TAR_008", "let held");
    }
}

/// The same value in a function a kernel calls is refused in that function,
/// where it is bound, naming its type. `check` reports it.
#[test]
fn a_value_the_device_cannot_hold_is_refused_in_a_called_function() {
    for (declarations, bound, type_name) in UNHELD {
        let source = format!(
            "
use system.gpu
use system.collections.array

{declarations}

fn pick(i int) int
    let held = {bound}
    i

fn main()
    gpu var seen = Array<int, 2>()
    gpu forall i in 0..2
        seen[i] = pick(i)
"
        );
        let diagnostic = assert_refused_at(&source, "MER_TAR_008", "let held");
        assert!(
            diagnostic.message.contains(&format!("'{type_name}'")),
            "{}",
            diagnostic.message
        );
    }
}

/// A function a kernel calls taking such a value is refused at the kernel's
/// call, which hands it over. `check` reports it.
#[test]
fn a_value_the_device_cannot_hold_is_refused_as_an_argument() {
    for (declarations, bound, type_name) in UNHELD {
        let source = format!(
            "
use system.gpu
use system.collections.array

{declarations}

fn pick(held {type_name}) int
    1

fn main()
    gpu var seen = Array<int, 2>()
    gpu forall i in 0..2
        seen[i] = pick({bound})
"
        );
        assert_refused_at(&source, "MER_TAR_008", "seen[i] = pick(");
    }
}

/// A constant tuple a kernel reads holds each member in the lane the device
/// holds its type in, so a member that lane cannot hold is refused where the
/// kernel reads it, as in a function it calls.
#[test]
fn a_constant_tuple_member_outside_its_lane_is_refused_in_a_kernel() {
    let source = "
use system.gpu
use system.collections.array

const BIG = (3000000000, 1)

fn main()
    gpu var seen = Array<int, 2>()
    gpu forall i in 0..2
        seen[i] = BIG.1 + i
";
    let diagnostic = assert_refused_at(source, "MER_TAR_009", "seen[i] = BIG.1");
    assert!(
        diagnostic.message.contains("3000000000"),
        "{}",
        diagnostic.message
    );
}

/// A function returning such a struct is refused at the kernel's call.
#[test]
fn a_function_returning_a_struct_the_device_cannot_hold_is_refused_at_the_call() {
    let source = "
use system.gpu
use system.collections.array

struct Label
    name String

fn label(i int) Label
    Label(name: \"a\")

fn main()
    gpu var seen = Array<int, 2>()
    gpu forall i in 0..2
        let l = label(i)
        seen[i] = i
";
    assert_refused_at(source, "MER_TAR_008", "let l = label(i)");
}

/// A kernel reading a struct the host built is still refused: a kernel
/// captures numbers and bools alone.
#[test]
fn a_host_struct_captured_by_a_kernel_is_refused() {
    let source = "
use system.gpu
use system.collections.array

struct Light
    red f32
    green f32

fn main()
    let light = Light(red: 1.0, green: 2.0)
    gpu var seen = Array<f32, 2>()
    gpu forall i in 0..2
        seen[i] = light.red
";
    let diagnostic = assert_refused_at(source, "MER_TAR_005", "seen[i] = light.red");
    assert!(
        diagnostic.message.contains("'light'"),
        "{}",
        diagnostic.message
    );
}
