// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

// `forall` scalar capture feature: plain host scalars (int, bool, f32)
// are passed as WGSL uniforms and are read-only inside the kernel.

use super::utils::*;

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn scalar_int_capture_value_is_correct() {
    // Verify that scalar int captures work: the captured scalar k=5
    // is passed to the kernel as a uniform and used in computation.
    // buf[2] = 2 * 5 = 10 after the kernel runs. Reading the value from
    // host requires an explicit readback ('let host = buf').
    assert_runs_with_output(
        "
use system.gpu
use system.collections.array

fn main()
    gpu var buf = [0, 0, 0, 0]
    let k = 5
    gpu forall i in 0..4
        buf[i] = i * k
    let host = buf
    let result = host.element_at(2)
    println(f\"{result}\")
",
        "10",
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn scalar_f32_capture_in_gpu_for() {
    assert_runs_with_output(
        "
use system.gpu
use system.collections.array

fn main()
    gpu var buf = [0.0, 0.0, 0.0, 0.0]
    let s = 2.0
    gpu forall i in 0..4
        buf[i] = s
    let host = buf
    println(f\"{host.element_at(0)}\")
",
        "2.0",
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn scalar_bool_capture_in_gpu_for() {
    assert_runs_with_output(
        "
use system.gpu
use system.collections.array

fn main()
    gpu var buf = [0, 0, 0, 0]
    let flag = true
    gpu forall i in 0..4
        if flag
            buf[i] = 1
        else
            buf[i] = 0
    let host = buf
    println(f\"{host.element_at(0)}\")
",
        "1",
    );
}

#[test]
fn writing_to_captured_scalar_is_rejected() {
    // A captured outer scalar written inside a forall body is a loop-carried
    // accumulator, which is rejected at type-check because forall requires order-independent iterations.
    assert_compiler_error(
        "
use system.gpu
use system.collections.array

fn main()
    gpu var buf = [0, 0, 0, 0]
    var k = 7
    gpu forall i in 0..4
        k = k + 1
        buf[i] = k
",
        "loop-carried accumulator 'k'",
    );
}

#[test]
fn unsupported_scalar_type_string_is_rejected() {
    assert_compiler_error(
        "
use system.gpu
use system.collections.array

fn main()
    gpu var buf = [0, 0, 0, 0]
    let s = \"hello\"
    gpu forall i in 0..4
        println(s)
",
        "unsupported gpu scalar capture type",
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn multiple_scalar_captures_value_check() {
    // Verify that multiple scalar int captures work together
    // in the same kernel. buf[3] = 2 * 3 + 3 = 9 after the kernel runs.
    // Reading the value from host requires an explicit readback.
    assert_runs_with_output(
        "
use system.gpu
use system.collections.array

fn main()
    gpu var buf = [0, 0, 0, 0]
    let a = 2
    let b = 3
    gpu forall i in 0..4
        buf[i] = a * i + b
    let host = buf
    let result = host.element_at(3)
    println(f\"{result}\")
",
        "9",
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn mixed_buffer_and_scalar_captures_value_check() {
    // Verify that both buffer and scalar captures work together:
    // the kernel accesses the gpu-resident data buffer and multiplies
    // by the captured scalar multiplier. result[2] = 3 * 10 = 30.
    // Reading the value from host requires an explicit readback.
    assert_runs_with_output(
        "
use system.gpu
use system.collections.array

fn main()
    gpu var data = [1, 2, 3, 4]
    gpu var result = [0, 0, 0, 0]
    let multiplier = 10
    gpu forall i in 0..4
        result[i] = data[i] * multiplier
    let host = result
    let r = host.element_at(2)
    println(f\"{r}\")
",
        "30",
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn module_const_in_forall_body_computes_on_device() {
    // A module-level `const` referenced inside a `gpu forall` body must carry its
    // real value onto the device (inlined as a literal), not silently read 0.
    // buf[3] = 64 + 3 = 67 proves the constant reached the kernel; a dropped
    // capture would have yielded 3.
    assert_runs_with_output(
        "
use system.gpu
use system.collections.array

const W = 64

fn main()
    gpu var buf = [0, 0, 0, 0, 0, 0, 0, 0]
    gpu forall i in 0..8
        buf[i] = W + i
    let host = buf
    println(f\"{host.element_at(3)}\")
",
        "67",
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn arithmetic_module_const_in_forall_body_computes_on_device() {
    // An arithmetic module const (`64 * 64`) must const-fold and reach the kernel
    // body. buf[5] = 4096 + 5 = 4101 proves the folded value 4096 is present.
    assert_runs_with_output(
        "
use system.gpu
use system.collections.array

const SIZE = 64 * 64

fn main()
    gpu var buf = [0, 0, 0, 0, 0, 0, 0, 0]
    gpu forall i in 0..8
        buf[i] = SIZE + i
    let host = buf
    println(f\"{host.element_at(5)}\")
",
        "4101",
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn local_const_in_forall_body_computes_on_device() {
    // A function-local `const` captured into a `gpu forall` body is uploaded as a
    // uniform. buf[3] = 64 + 3 = 67 proves the uniform carried 64, not 0.
    assert_runs_with_output(
        "
use system.gpu
use system.collections.array

fn main()
    const W = 64
    gpu var buf = [0, 0, 0, 0, 0, 0, 0, 0]
    gpu forall i in 0..8
        buf[i] = W + i
    let host = buf
    println(f\"{host.element_at(3)}\")
",
        "67",
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn module_const_in_bare_forall_body_computes_on_device() {
    // A bare `forall` over a gpu-resident buffer routes to GPU; a module const in
    // its body must still carry its value. buf[3] = 64 + 3 = 67.
    assert_runs_with_output(
        "
use system.gpu
use system.collections.array

const W = 64

fn main()
    gpu var buf = [0, 0, 0, 0, 0, 0, 0, 0]
    forall i in 0..8
        buf[i] = W + i
    let host = buf
    println(f\"{host.element_at(3)}\")
",
        "67",
    );
}

/// A named `const` forall bound and a captured host scalar coexist: the const
/// bound lowers to a runtime loop-bound uniform, and the scalar `2.5` must reach
/// the kernel as its own uniform rather than reading the bound's value. Both
/// buffer slots must read back `2.5`. Regresses the binding-order clash where the
/// scalar `_Inputs` uniform and the loop-bound uniform were assigned mismatched
/// binding indices between the WGSL emitter and the runtime host driver.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn scalar_float_capture_with_const_bound_value_check() {
    assert_runs_with_output(
        "
use system.gpu
use system.collections.array

const N = 2

fn main()
    gpu var dst = [0.0, 0.0]
    let a = 2.5
    gpu forall i in 0..N
        dst[i] = a
    let host = dst
    println(f\"{host.element_at(0)} {host.element_at(1)}\")
",
        "2.5 2.5",
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn scalar_capture_with_variable_bound_value_check() {
    // A runtime (variable) forall bound and a captured scalar share the kernel:
    // the bound `n` lowers to a loop-bound uniform, the scalar `k` to the pooled
    // scalar `_Inputs` uniform. buf[3] = 3 * 4 = 12 proves the scalar carried 4,
    // not the bound value. Guards the WGSL/runtime binding-order agreement for a
    // genuinely runtime bound, not only a const-folded one.
    assert_runs_with_output(
        "
use system.gpu
use system.collections.array

fn main()
    gpu var buf = [0, 0, 0, 0]
    let n = 4
    let k = 4
    gpu forall i in 0..n
        buf[i] = i * k
    let host = buf
    println(f\"{host.element_at(3)}\")
",
        "12",
    );
}

/// A loop that writes its elements binds `k` to the list's own slot, so `k`
/// has no local of its own; a kernel reading it captures the element's value
/// as the launch finds it, the way it captures any scalar binding.
const WRITTEN_LOOP_BINDING_CAPTURE: &str = "
use system.io
use system.gpu
use system.collections.list

fn main()
    var ks = List([1, 2])
    gpu var dst = [0, 0, 0, 0]
    for k in ks
        k += 1
        gpu forall i in 0..4
            dst[i] = dst[i] + k
    let host = dst
    println(f\"{ks[0]} {ks[1]} {host[0]} {host[3]}\")
";

#[test]
fn a_written_loop_binding_read_in_a_kernel_is_captured() {
    assert_builds(WRITTEN_LOOP_BINDING_CAPTURE);
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_kernel_reads_the_value_a_written_loop_binding_holds_at_the_launch() {
    assert_runs_with_output(WRITTEN_LOOP_BINDING_CAPTURE, "2 3 5 5");
}

/// The code a capture written in a `gpu forall` gets when its type has no
/// device form.
const UNSUPPORTED_CAPTURE: &str = "MER_TAR_005";

/// Asserts `source` is refused under [`UNSUPPORTED_CAPTURE`] saying `message`,
/// and that nothing reads as an internal compiler error.
fn assert_capture_refused(source: &str, message: &str) {
    let refusal = assert_refused_at(source, UNSUPPORTED_CAPTURE, "forall i in 0..2");
    assert_eq!(refusal.message, message);
    let output = crate::utils::miri_check(source).output();
    assert!(
        !output.contains("MER_CG_008") && !output.contains("Please report this"),
        "a refusal of the program must not read as an internal error:\n{output}"
    );
}

/// The capture a generic function's loop makes of `x`, which a call passing a
/// gpu-resident buffer sends to the device, instantiated at `argument`.
fn instantiated_capture(imports: &str, declarations: &str, argument: &str) -> String {
    format!(
        "
use system.collections.array
{imports}
{declarations}
fn fill<T>(x T, ys out Array<int, 2>)
    forall i in 0..2
        let y = x
        ys[i] = i

fn main()
    gpu var ys = Array<int, 2>()
    fill({argument}, out ys)
    let r = ys
    println(f\"{{r[0]}}\")
"
    )
}

/// What refuses a capture named `name` of type `ty`, as the type checker words
/// it for a capture written in a `gpu forall`.
fn unsupported_capture(name: &str, ty: &str) -> String {
    format!(
        "'gpu forall' cannot capture scalar '{name}' of type '{ty}': unsupported gpu scalar \
         capture type. A captured scalar travels in a 32-bit lane: the integers i8 through i64 \
         and u8 through u64, int, float, f32, and bool are supported; f16, f64, i128, u128, and \
         non-scalar types are not."
    )
}

/// A generic function's capture that its instantiation makes neither a buffer
/// nor a scalar is refused under the code of a capture of a map written in a
/// `gpu forall`, the type named as a program writes it.
#[test]
fn a_capture_instantiated_at_a_map_is_refused_naming_the_map_as_written() {
    assert_capture_refused(
        &instantiated_capture("use system.collections.map", "", "{1: 2}"),
        &unsupported_capture("x", "{int: int}"),
    );
}

#[test]
fn a_capture_instantiated_at_a_class_instance_is_refused() {
    let declarations = "
class Box
    var v int
    fn init(v int)
        self.v = v
";
    assert_capture_refused(
        &instantiated_capture("", declarations, "Box(1)"),
        &unsupported_capture("x", "Box"),
    );
}

/// A tuple reaches the kernel as its elements, so the element of no device
/// kind is the one refused.
#[test]
fn a_capture_instantiated_at_a_tuple_holding_a_string_is_refused() {
    assert_capture_refused(
        &instantiated_capture("", "", "(1, 'text')"),
        &unsupported_capture("x.1", "String"),
    );
}

/// A list is a buffer, and the kernel's copy of it is refused as a copy of a
/// buffer is.
#[test]
fn a_capture_instantiated_at_a_list_is_refused_as_a_buffer_copy() {
    let source = instantiated_capture("use system.collections.list", "", "List([1, 2])");
    assert_refused_at(&source, "MER_TAR_006", "let y = x");
    let output = crate::utils::miri_check(&source).output();
    assert!(!output.contains("MER_CG_008"), "{output}");
}
