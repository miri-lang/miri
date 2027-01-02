// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Tests for kernel-callable user functions.
//!
//! A plain Miri `fn` may be called inside a `gpu fn`/`forall` kernel body
//! if its parameters, `out` ones included, and its return type, if it has
//! one, are GPU-compatible scalars (no managed types, no arrays, no
//! recursion).
//!
//! The WGSL backend emits callable functions as module-level helpers (not
//! entry points), allowing the kernel entry to invoke them. An `out`
//! parameter is a `ptr<function, T>` the helper reads and writes as `(*_k)`;
//! the call copies the place it names (a whole local, a buffer element, a
//! vector component) into a function variable, hands over `&_t` and stores
//! the temp back after the call, so no pointer ever reaches storage or a
//! sub-object. A helper returning nothing declares no result and is called
//! as a statement. The same helper gives the same values on the host.

use super::device::assert_gpu_runs_with_output;
use super::helpers::{
    assert_gpu_wgsl_valid, assert_gpu_wgsl_valid_in, compile_kernel_to_hlsl,
    compile_kernel_to_spirv, compile_to_wgsl,
};
use super::utils::*;
use crate::utils::{miri_check_json, miri_run};

/// Simplest case: kernel calls a trivial user function.
/// The function doubles its input.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn kernel_calls_trivial_scalar_function() {
    let source = "
use system.gpu
use system.collections.array

fn dbl(x float) float: x * 2.0

fn main()
    gpu let src = [1.0, 2.0, 3.0]
    gpu var dst = [0.0, 0.0, 0.0]
    gpu forall i in 0..3
        dst[i] = dbl(src[i]) as f32
    let host = dst
    println(f'{host[0]} {host[1]} {host[2]}')
";
    assert_gpu_runs_with_output(source, "2.0 4.0 6.0");
}

/// WGSL backend emits a helper function with the correct signature.
#[test]
fn kernel_calls_function_emits_valid_wgsl() {
    assert_gpu_wgsl_valid(
        "
use system.gpu
use system.collections.array

fn dbl(x int) int: x * 2

fn main()
    gpu let src = [1, 2, 3]
    gpu var dst = [0, 0, 0]
    gpu forall i in 0..3
        dst[i] = dbl(src[i])
",
    );
}

/// User function with two scalar parameters.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn kernel_calls_function_with_two_params() {
    let source = "
use system.gpu
use system.collections.array

fn madd(x float, y float) float: x * y + 1.0

fn main()
    gpu let a = [1.0, 2.0, 3.0]
    gpu let b = [10.0, 20.0, 30.0]
    gpu var dst = [0.0, 0.0, 0.0]
    gpu forall i in 0..3
        dst[i] = madd(a[i], b[i]) as f32
    let host = dst
    println(f'{host[0]} {host[1]} {host[2]}')
";
    // madd(1.0, 10.0) = 1.0*10.0 + 1.0 = 11.0
    // madd(2.0, 20.0) = 2.0*20.0 + 1.0 = 41.0
    // madd(3.0, 30.0) = 3.0*30.0 + 1.0 = 91.0
    assert_gpu_runs_with_output(source, "11.0 41.0 91.0");
}

/// Transitive call chain: kernel → fn_a → fn_b.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn kernel_calls_function_that_calls_another_function() {
    let source = "
use system.gpu
use system.collections.array

fn add_one(x float) float: x + 1.0
fn double_then_add_one(x float) float: add_one(x * 2.0)

fn main()
    gpu let src = [1.0, 2.0, 3.0]
    gpu var dst = [0.0, 0.0, 0.0]
    gpu forall i in 0..3
        dst[i] = double_then_add_one(src[i]) as f32
    let host = dst
    println(f'{host[0]} {host[1]} {host[2]}')
";
    // double_then_add_one(1.0) = add_one(2.0) = 3.0
    // double_then_add_one(2.0) = add_one(4.0) = 5.0
    // double_then_add_one(3.0) = add_one(6.0) = 7.0
    assert_gpu_runs_with_output(source, "3.0 5.0 7.0");
}

/// A helper calling another helper is declared, and called, under its WGSL
/// name in the kernel module: the chain validates without a device.
#[test]
fn kernel_calls_function_that_calls_another_function_emits_valid_wgsl() {
    assert_gpu_wgsl_valid(
        "
use system.gpu
use system.collections.array

fn add_one(x float) float: x + 1.0
fn double_then_add_one(x float) float: add_one(x * 2.0)

fn main()
    gpu let src = [1.0, 2.0, 3.0]
    gpu var dst = [0.0, 0.0, 0.0]
    gpu forall i in 0..3
        dst[i] = double_then_add_one(src[i]) as f32
",
    );
}

/// User function calls a Part-1 math intrinsic.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn kernel_calls_function_that_uses_math_intrinsic() {
    let source = "
use system.gpu
use system.collections.array
use system.math

fn clamp_tanh(x float) float: tanh(x)

fn main()
    gpu let src = [0.0, 1.0, -1.0]
    gpu var dst = [0.0, 0.0, 0.0]
    gpu forall i in 0..3
        dst[i] = clamp_tanh(src[i]) as f32
    let host = dst
    println(f'{host[0]}')
";
    // tanh(0.0) = 0.0 exactly, deterministic value to assert
    assert_gpu_runs_with_output(source, "0.0");
}

/// Integer-typed helper function (not just float).
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn kernel_calls_integer_function() {
    let source = "
use system.gpu
use system.collections.array

fn square(x int) int: x * x

fn main()
    gpu let src = [1, 2, 3]
    gpu var dst = [0, 0, 0]
    gpu forall i in 0..3
        dst[i] = square(src[i])
    let host = dst
    println(f'{host[0]} {host[1]} {host[2]}')
";
    assert_gpu_runs_with_output(source, "1 4 9");
}

// ─────────────────────────────────────────────────────────
// NEGATIVE TESTS: Type-checker rejection paths
// ─────────────────────────────────────────────────────────

/// NEGATIVE: function returns a non-scalar (String) → rejected by type-checker.
#[test]
fn kernel_cannot_call_function_returning_string() {
    assert_compiler_error(
        "
use system.gpu
use system.collections.array

fn bad() String
    \"hello\"

fn main()
    gpu let arr = [1]
    gpu forall i in 0..1
        let x = arr[i]
        let _ = bad()
",
        "not GPU-compatible",
    );
}

/// NEGATIVE: function parameter is a List (managed type) → rejected.
#[test]
fn kernel_cannot_call_function_with_list_param() {
    assert_compiler_error(
        "
use system.gpu
use system.collections.list

fn process(lst [int]) int
    0

fn main()
    gpu let arr = [1, 2, 3]
    gpu forall i in 0..3
        let _ = process(arr)
",
        "not GPU-compatible",
    );
}

/// NEGATIVE: function parameter is an Array → rejected (arrays not allowed as params).
#[test]
fn kernel_cannot_call_function_with_array_param() {
    assert_compiler_error(
        "
use system.gpu
use system.collections.array

fn sum_array(arr [float; 3]) float
    0.0

fn main()
    gpu let src = [1.0, 2.0, 3.0]
    gpu forall i in 0..3
        let x = src[i]
        let _ = sum_array([0.0, 0.0, 0.0])
",
        "not GPU-compatible",
    );
}

/// NEGATIVE: function attempts to call with non-scalar param via dispatch (indirect test).
/// For now, we'll test with a host-only scenario that forces the GPU path to reject.
/// TODO: Once we can test out-param syntax properly, add explicit out-param test.
#[test]
fn kernel_cannot_call_function_taking_string() {
    assert_compiler_error(
        "
use system.gpu
use system.collections.array

fn process_str(s String) float: 1.0

fn main()
    gpu let arr = [1.0]
    gpu forall i in 0..1
        let x = arr[i]
        let _ = process_str(\"hello\")
",
        "not GPU-compatible",
    );
}

/// NEGATIVE: direct recursion → rejected with clear message.
#[test]
fn kernel_cannot_call_directly_recursive_function() {
    assert_compiler_error(
        "
use system.gpu
use system.collections.array

fn fact(n int) int
    if n <= 1
        1
    else
        n * fact(n - 1)

fn main()
    gpu let arr = [1]
    gpu forall i in 0..1
        let x = arr[i]
        let _ = fact(5)
",
        "recursion is not allowed",
    );
}

/// NEGATIVE: indirect recursion (a → b → a) → rejected.
#[test]
fn kernel_cannot_call_indirectly_recursive_functions() {
    assert_compiler_error(
        "
use system.gpu
use system.collections.array

fn foo(n int) int
    if n <= 0
        0
    else
        bar(n - 1)

fn bar(n int) int
    if n <= 0
        0
    else
        foo(n - 1)

fn main()
    gpu let arr = [1]
    gpu forall i in 0..1
        let x = arr[i]
        let _ = foo(5)
",
        "recursion is not allowed",
    );
}

/// NEGATIVE: function calls a host-only intrinsic (println) → rejected.
#[test]
fn kernel_cannot_call_function_that_calls_host_intrinsic() {
    assert_compiler_error(
        "
use system.gpu
use system.collections.array

fn bad_fn(x float) float
    println(\"x\")
    x

fn main()
    gpu let arr = [1.0]
    gpu forall i in 0..1
        let x = arr[i]
        let _ = bad_fn(1.0)
",
        "not GPU-compatible",
    );
}

/// A generic helper is instantiated at the type each kernel call passes, and
/// that instantiation is declared in the kernel's module like any helper.
#[test]
fn kernel_calls_a_generic_function() {
    assert_gpu_runs_with_output(
        r#"
use system.io
use system.gpu
use system.collections.array

fn dbl<T>(x T) T: x + x

fn main()
    gpu let src = [1, 2, 3]
    gpu var dst = [0, 0, 0]
    gpu forall i in 0..3
        dst[i] = dbl(src[i])
    let host = dst
    println(f'{host[0]} {host[1]} {host[2]}')
"#,
        "2 4 6",
    );
}

/// Two instantiations of one generic helper reached from one kernel are two
/// helpers, each at its own type.
#[test]
fn kernel_calls_a_generic_function_at_two_types_emits_valid_wgsl() {
    assert_gpu_wgsl_valid(
        r#"
use system.gpu
use system.collections.array

fn dbl<T>(x T) T: x + x

fn main()
    gpu var ints = [1, 2, 3]
    gpu var floats [f32; 3] = [0.5, 1.5, 2.5]
    gpu forall i in 0..3
        ints[i] = dbl(ints[i])
        floats[i] = dbl(floats[i])
"#,
    );
}

/// A generic helper instantiated at a type GPU code cannot hold is refused
/// naming that type, not the parameter it was written as.
#[test]
fn kernel_call_to_a_generic_function_at_a_host_type_is_refused() {
    assert_compiler_error(
        r#"
use system.gpu
use system.collections.array

fn first<T>(x T, _y int) T: x

fn main()
    gpu var dst = [0, 0, 0]
    gpu forall i in 0..3
        let s = first("a", i)
        dst[i] = i
"#,
        "Type 'String' is not GPU-compatible",
    );
}

/// A static method is a helper like a free function: its WGSL signature drops
/// the allocator every Miri function carries on the CPU, as its call does.
#[test]
fn kernel_calls_static_method_emits_valid_wgsl() {
    assert_gpu_wgsl_valid(
        r#"
use system.collections.array

class P
    static fn norm(x int) int
        return x * 3

fn main()
    gpu var a = [1, 2, 3, 4]
    forall i in 0..a.length()
        a[i] = P.norm(a[i])
"#,
    );
}

/// The static method's result reaches every element.
#[test]
fn kernel_calls_static_method() {
    assert_gpu_runs_with_output(
        r#"
use system.collections.array

class P
    static fn norm(x int) int
        return x * 3

fn main()
    gpu var a = [1, 2, 3, 4]
    forall i in 0..a.length()
        a[i] = P.norm(a[i])
    let h = a
    println(f"{h[0]} {h[3]}")
"#,
        "3 12",
    );
}

/// A release build names no locals, so the allocator is told apart by where
/// the body keeps it, not by its name: a helper calling a helper stays valid.
#[test]
fn kernel_helpers_emit_valid_wgsl_in_a_release_build() {
    assert_gpu_wgsl_valid_in(
        r#"
use system.collections.array

class P
    static fn norm(x int) int
        return x * 3

fn add_one(x int) int: x + 1
fn norm_then_add_one(x int) int: add_one(P.norm(x))

fn main()
    gpu var a = [1, 2, 3, 4]
    forall i in 0..a.length()
        a[i] = norm_then_add_one(a[i])
"#,
        true,
    );
}

/// `A.b_c` and `A_b.c` differ only in where the underscore falls between
/// owner and method; both are called from one kernel and each gives its own
/// result.
#[test]
fn kernel_calls_methods_differing_only_in_underscore_placement() {
    assert_gpu_runs_with_output(
        r#"
use system.collections.array

class A
    static fn b_c(x int) int
        return x + 1

class A_b
    static fn c(x int) int
        return x + 100

fn main()
    gpu var a = [1, 2, 3, 4]
    forall i in 0..a.length()
        a[i] = A.b_c(a[i]) + A_b.c(a[i])
    let h = a
    println(f"{h[0]} {h[3]}")
"#,
        "103 109",
    );
}

/// WGSL reserves identifiers beginning `__`; a method of a class so named is
/// still declared under a name the module may use.
#[test]
fn kernel_calls_method_of_a_class_named_with_the_reserved_prefix_emits_valid_wgsl() {
    assert_gpu_wgsl_valid(
        r#"
use system.collections.array

class __X
    static fn m(x int) int
        return x * 2

fn main()
    gpu var a = [1, 2, 3, 4]
    forall i in 0..a.length()
        a[i] = __X.m(a[i])
"#,
    );
}

/// NEGATIVE: a host function keeping a resource parameter, called from a
/// `gpu forall` body, is refused where the kernel calls it as a type error:
/// a resource is no GPU type, so the call never reaches lowering, which
/// binds a parameter the function keeps on the host only.
#[test]
fn kernel_cannot_call_function_keeping_a_resource_param() {
    assert_compiler_error(
        "
use system.gpu
use system.collections.array

class Handle
    var id int

    fn drop(self)
        println(f'released {self.id}')

fn keep(h Handle) int
    var held = h
    held.id

fn main()
    gpu var dst = [0, 0, 0]
    gpu forall i in 0..3
        dst[i] = keep(Handle(i))
",
        "Function 'keep' parameter 'h' has type 'Handle' which is not GPU-compatible",
    );
}

/// The helpers the `out` tests call: one `bump` for every target.
const OUT_HELPERS: &str = "
use system.gpu
use system.gpu.vector
use system.collections.array

fn bump(x out int)
    x = x + 1

fn bumpf(x out f32)
    x = x + 1.0
";

/// A kernel module calling `bump` on a whole local: the helper takes a
/// pointer to a function variable and the call hands it the temp's address.
const BUMP_A_LOCAL: &str = "
fn main()
    gpu var dst = [0, 1, 2, 3]
    gpu forall i in 0..4
        var k = dst[i]
        bump(out k)
        dst[i] = k
    let host = dst
    println(f'{host[0]} {host[1]} {host[2]} {host[3]}')
";

/// An `out` parameter is a pointer to a function variable, read and written
/// through `(*p)`, and the call hands over a temp's address: a void helper
/// declares no result.
#[test]
fn kernel_out_helper_takes_a_function_pointer() {
    let wgsl = compile_to_wgsl(&format!("{OUT_HELPERS}{BUMP_A_LOCAL}"));
    assert!(wgsl.contains(": ptr<function, i32>) {"), "{wgsl}");
    assert!(wgsl.contains("(*_1)"), "{wgsl}");
    assert!(wgsl.contains("(&_"), "{wgsl}");
    assert!(!wgsl.contains("ptr<storage"), "{wgsl}");
}

#[test]
fn kernel_out_helper_emits_valid_wgsl() {
    assert_gpu_wgsl_valid(&format!("{OUT_HELPERS}{BUMP_A_LOCAL}"));
}

/// The pointer parameter cross-compiles to the Vulkan and D3D shader forms.
#[test]
fn kernel_out_helper_cross_compiles_to_spirv_and_hlsl() {
    let source = format!("{OUT_HELPERS}{BUMP_A_LOCAL}");
    assert!(!compile_kernel_to_spirv(&source).is_empty());
    assert!(!compile_kernel_to_hlsl(&source).is_empty());
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn kernel_out_on_a_whole_local() {
    assert_gpu_runs_with_output(&format!("{OUT_HELPERS}{BUMP_A_LOCAL}"), "1 2 3 4");
}

/// A buffer element is copied into a temp, the temp handed over and stored
/// back into the element.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn kernel_out_on_a_buffer_element() {
    assert_gpu_runs_with_output(
        &format!(
            "{OUT_HELPERS}
fn main()
    gpu var dst = [10, 20, 30, 40]
    gpu forall i in 0..4
        bump(out dst[i])
    let host = dst
    println(f'{{host[0]}} {{host[1]}} {{host[2]}} {{host[3]}}')
"
        ),
        "11 21 31 41",
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn kernel_out_on_a_component_of_a_local_vector() {
    assert_gpu_runs_with_output(
        &format!(
            "{OUT_HELPERS}
fn main()
    gpu var dst [f32; 4] = [1.0, 2.0, 3.0, 4.0]
    gpu forall i in 0..4
        var v = Vec2<f32>(dst[i], 0.0)
        bumpf(out v.x)
        dst[i] = v.x + v.y
    let host = dst
    println(f'{{host[0]}} {{host[1]}} {{host[2]}} {{host[3]}}')
"
        ),
        "2.0 3.0 4.0 5.0",
    );
}

/// Only the named component changes; its sibling keeps its value.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn kernel_out_on_a_component_of_a_buffer_vector() {
    assert_gpu_runs_with_output(
        &format!(
            "{OUT_HELPERS}
fn main()
    gpu var pts = [Vec2<f32>(1.0, 2.0), Vec2<f32>(3.0, 4.0)]
    gpu forall i in 0..2
        bumpf(out pts[i].x)
    let host = pts
    println(f'{{host[0].x}} {{host[0].y}} {{host[1].x}} {{host[1].y}}')
"
        ),
        "2.0 2.0 4.0 4.0",
    );
}

/// A helper returning nothing hands its result back only through `out`.
const VOID_HELPER: &str = "
use system.gpu
use system.collections.array

fn twice(x int, r out int)
    r = x * 2

fn main()
    gpu let src = [1, 2, 3, 4]
    gpu var dst = [0, 0, 0, 0]
    gpu forall i in 0..4
        twice(src[i], out dst[i])
    let host = dst
    println(f'{host[0]} {host[1]} {host[2]} {host[3]}')
";

#[test]
fn kernel_void_helper_emits_valid_wgsl() {
    assert_gpu_wgsl_valid(VOID_HELPER);
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn kernel_void_helper_writes_through_out() {
    assert_gpu_runs_with_output(VOID_HELPER, "2 4 6 8");
}

/// A helper leaving early still has its writes stored back: the lanes that
/// return keep the first increment, the others take both.
const EARLY_RETURN_HELPER: &str = "
use system.gpu
use system.collections.array

fn grow(x out int)
    x = x + 1
    if x > 25
        return
    x = x + 100

fn main()
    gpu var dst = [10, 20, 30, 40]
    gpu forall i in 0..4
        grow(out dst[i])
    let host = dst
    println(f'{host[0]} {host[1]} {host[2]} {host[3]}')
";

#[test]
fn kernel_out_helper_with_an_early_return_emits_valid_wgsl() {
    assert_gpu_wgsl_valid(EARLY_RETURN_HELPER);
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn kernel_out_helper_with_an_early_return_stores_back() {
    assert_gpu_runs_with_output(EARLY_RETURN_HELPER, "111 121 31 41");
}

/// One `bump` runs on the host and on the device, and gives each the same
/// elements.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn kernel_out_helper_matches_the_host() {
    assert_gpu_runs_with_output(
        &format!(
            "{OUT_HELPERS}
fn main()
    gpu var dst = [10, 20, 30, 40]
    gpu forall i in 0..4
        bump(out dst[i])
    var cpu = [10, 20, 30, 40]
    for j in 0..4
        bump(out cpu[j])
    let host = dst
    println(f'{{host[0]}} {{host[1]}} {{host[2]}} {{host[3]}}')
    println(f'{{cpu[0]}} {{cpu[1]}} {{cpu[2]}} {{cpu[3]}}')
"
        ),
        "11 21 31 41\n11 21 31 41",
    );
}

/// A `bool` and a `u32` local each pass through `out` at their own width:
/// the flag flips on every lane and the counter steps from 7 to 8.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn kernel_out_on_a_bool_and_a_u32_local() {
    assert_gpu_runs_with_output(
        "
use system.gpu
use system.collections.array

fn flip(b out bool)
    b = not b

fn step(x out u32)
    x = x + 1

fn main()
    gpu var dst = [0, 1, 2, 3]
    gpu forall i in 0..4
        var b = i > 1
        flip(out b)
        var u u32 = 7
        step(out u)
        if b
            dst[i] = 100
        else
            dst[i] = 200
        if u == 8
            dst[i] = dst[i] + 1
    let host = dst
    println(f'{host[0]} {host[1]} {host[2]} {host[3]}')
",
        "101 101 201 201",
    );
}

/// One call takes two elements of two buffers, and stores each back.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn kernel_out_on_two_elements_in_one_call() {
    assert_gpu_runs_with_output(
        "
use system.gpu
use system.collections.array

fn two(a out int, b out int)
    a = a + 1
    b = b + 10

fn main()
    gpu var dst = [0, 1, 2, 3]
    gpu var aux = [100, 200, 300, 400]
    gpu forall i in 0..4
        two(out dst[i], out aux[i])
    let host = dst
    let other = aux
    println(f'{host[0]} {host[1]} {host[2]} {host[3]}')
    println(f'{other[0]} {other[1]} {other[2]} {other[3]}')
",
        "1 2 3 4\n110 210 310 410",
    );
}

/// A helper hands its own `out` parameter on to another helper, twice when
/// the first step leaves it above 2.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn kernel_out_parameter_handed_on_by_a_nested_helper() {
    assert_gpu_runs_with_output(
        "
use system.gpu
use system.collections.array

fn bump(x out int)
    x = x + 1

fn outer(x out int)
    bump(out x)
    if x > 2
        bump(out x)

fn main()
    gpu var dst = [0, 1, 2, 3]
    gpu forall i in 0..4
        outer(out dst[i])
    let host = dst
    println(f'{host[0]} {host[1]} {host[2]} {host[3]}')
",
        "1 2 4 5",
    );
}

/// An `out` call under an `if` and in a `while` of the kernel, on the lane's
/// own element: lane `i` takes one step past 1 and `i` steps in the loop.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn kernel_out_call_under_if_and_while() {
    assert_gpu_runs_with_output(
        &format!(
            "{OUT_HELPERS}
fn main()
    gpu var dst = [0, 1, 2, 3]
    gpu forall i in 0..4
        if i > 1
            bump(out dst[i])
        var n = 0
        while n < i
            bump(out dst[i])
            n = n + 1
    let host = dst
    println(f'{{host[0]}} {{host[1]}} {{host[2]}} {{host[3]}}')
"
        ),
        "0 2 5 7",
    );
}

/// Sub-word buffer elements pass through `out` at their declared widths,
/// and an element no lane hands over keeps its value.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn kernel_out_on_u8_and_i16_elements() {
    assert_gpu_runs_with_output(
        "
use system.gpu
use system.collections.array

fn bump8(x out u8)
    x = x + 1

fn bump16(x out i16)
    x = x + 1

fn main()
    gpu var a [u8; 4] = [1, 2, 3, 255]
    gpu var b [i16; 4] = [1, 2, 3, 4]
    gpu forall i in 0..4
        if i < 3
            bump8(out a[i])
        bump16(out b[i])
    let h = a
    let g = b
    println(f'{h[0]} {h[1]} {h[2]} {h[3]}')
    println(f'{g[0]} {g[1]} {g[2]} {g[3]}')
",
        "2 3 4 255\n2 3 4 5",
    );
}

/// A helper overflowing the `u8` it was handed through `out` stops the
/// program with the host's overflow trap.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn kernel_out_helper_overflow_stops_the_program() {
    assert_runtime_error(
        "
use system.gpu
use system.collections.array

fn bump8(x out u8)
    x = x + 1

fn main()
    gpu var a [u8; 4] = [1, 2, 3, 255]
    gpu forall i in 0..4
        bump8(out a[i])
    let h = a
    println(f'{h[0]} {h[3]}')
",
        "MER_RT_003",
    );
}

/// The same value-sensitive helper on the device and on the host, each
/// handed one element as both its lent and its `out` argument: the sibling
/// operand reads the element's value before the call on both, so the two
/// lines agree, and both differ from the input.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn kernel_out_helper_reading_its_lent_argument_matches_the_host() {
    let result = miri_run(
        "
use system.gpu
use system.collections.array

fn add(v int, x out int)
    x = x + v

fn main()
    gpu var dst = [1, 2, 3, 4]
    gpu forall i in 0..4
        add(dst[i], out dst[i])
    let h = dst
    println(f'{h[0]} {h[1]} {h[2]} {h[3]}')
    var c = [1, 2, 3, 4]
    for i in 0..4
        add(c[i], out c[i])
    println(f'{c[0]} {c[1]} {c[2]} {c[3]}')
",
    );
    assert!(result.success, "{}", result.output());
    let lines: Vec<&str> = result.stdout.lines().collect();
    let [device, host] = lines.as_slice() else {
        panic!("a device line and a host line:\n{}", result.output());
    };
    assert_eq!(device, host, "the device agrees with the host");
    assert_ne!(*device, "1 2 3 4", "the helper wrote the element");
}

/// NEGATIVE: a recursive function declared after the function holding the
/// kernel is validated as device code: refused at the call.
#[test]
fn kernel_cannot_call_recursive_function_declared_after_it() {
    let source = "
use system.collections.array

fn main()
    gpu var dst Array<f32, 4> = [0.0, 0.0, 0.0, 0.0]
    gpu forall i in 0..4
        dst[i] = down(i)
    let host = dst
    println(f'{host[0]}')

fn down(at int) f32
    if at <= 0
        return 0.0
    return down(at - 1)
";
    let diagnostic = assert_refused_at(source, "MER_TAR_002", "dst[i] = down(i)");
    assert!(
        diagnostic.message.contains("recursion is not allowed"),
        "{}",
        diagnostic.message
    );
}

/// NEGATIVE: a function declared after the function holding the kernel that
/// prints is refused at the call, as one declared before it is.
#[test]
fn kernel_cannot_call_printing_function_declared_after_it() {
    let source = "
use system.collections.array

fn main()
    gpu var dst Array<f32, 4> = [0.0, 0.0, 0.0, 0.0]
    gpu forall i in 0..4
        dst[i] = noisy(i)
    let host = dst
    println(f'{host[0]}')

fn noisy(at int) f32
    println(f'{at}')
    return 1.0
";
    let diagnostic = assert_refused_at(source, "MER_TAR_008", "dst[i] = noisy(i)");
    assert!(
        diagnostic.message.contains("host-only intrinsic"),
        "{}",
        diagnostic.message
    );
}

/// NEGATIVE: a recursive function a module declares after the function
/// holding the module's kernel is refused at the call, in the module.
#[test]
fn kernel_in_a_module_cannot_call_recursive_function_the_module_declares_later() {
    let main = "use local.helpers.{run}

fn main()
    run()
";
    let helpers = "use system.collections.array

public fn run()
    gpu var dst Array<f32, 4> = [0.0, 0.0, 0.0, 0.0]
    gpu forall i in 0..4
        dst[i] = down(i)
    let host = dst
    println(f'{host[0]}')

fn down(at int) f32
    if at <= 0
        return 0.0
    return down(at - 1)
";
    let report = check_project_report(&[("main.mi", main), ("helpers.mi", helpers)]);
    assert!(
        report.contains("MER_TAR_002")
            && report.contains("recursion is not allowed")
            && report.contains("helpers.mi:6:"),
        "{report}"
    );
}

/// A free function `down` and a class method `down` that prints, in either
/// order: `method_first` puts the class before the function.
fn free_down_beside_a_printing_method(method_first: bool) -> String {
    let function = "fn down(at int) f32
    return 1.0
";
    let class = "class Util
    fn down(self, _at int) f32
        println(\"host only\")
        return 2.0
";
    let (first, second) = if method_first {
        (class, function)
    } else {
        (function, class)
    };
    format!(
        "
use system.collections.array

{first}
{second}
fn main()
    gpu var out = Array<f32, 4>()
    forall i in 0..4
        out[i] = down(i)
    let h = out
    println(f'{{h[0]}} {{h[3]}}')
"
    )
}

/// A kernel calling a free function is judged by that function's body, not
/// by the body of a method of the same name declared after it.
#[test]
fn kernel_calls_a_free_function_beside_a_printing_method_declared_after_it() {
    assert_gpu_wgsl_valid(&free_down_beside_a_printing_method(false));
}

/// The same with the method declared first.
#[test]
fn kernel_calls_a_free_function_beside_a_printing_method_declared_before_it() {
    assert_gpu_wgsl_valid(&free_down_beside_a_printing_method(true));
}

/// The kernel runs the free function, not the method.
#[test]
fn kernel_beside_a_method_of_its_callees_name_runs_the_free_function() {
    assert_gpu_runs_with_output(&free_down_beside_a_printing_method(false), "1.0 1.0");
}

/// A free function `down` whose body `free` is beside a class method `down`
/// that device code may call, in either order.
fn free_down_beside_a_clean_method(free: &str, method_first: bool) -> String {
    let function = format!("fn down(at int) f32\n{free}");
    let class = "class Util
    fn down(self, _at int) f32
        return 2.0
";
    let (first, second) = if method_first {
        (class.to_string(), function)
    } else {
        (function, class.to_string())
    };
    format!(
        "
use system.collections.array

{first}
{second}
fn main()
    gpu var out = Array<f32, 4>()
    forall i in 0..4
        out[i] = down(i)
    let h = out
    println(f'{{h[0]}}')
"
    )
}

const PRINTING_DOWN: &str = "    println(f'{at}')
    return 1.0
";

const RECURSIVE_DOWN: &str = "    if at <= 0
        return 0.0
    return down(at - 1)
";

/// NEGATIVE: a printing free function beside a clean method of its name is
/// refused at the kernel's call, whichever is declared first.
#[test]
fn kernel_cannot_call_a_printing_function_beside_a_clean_method_of_its_name() {
    for method_first in [false, true] {
        let source = free_down_beside_a_clean_method(PRINTING_DOWN, method_first);
        let diagnostic = assert_refused_at(&source, "MER_TAR_008", "out[i] = down(i)");
        assert!(
            diagnostic.message.contains("host-only intrinsic"),
            "method first: {method_first}: {}",
            diagnostic.message
        );
    }
}

/// NEGATIVE: a recursive free function beside a clean method of its name is
/// refused at the kernel's call, whichever is declared first, rather than
/// failing when the device compiles the kernel.
#[test]
fn kernel_cannot_call_a_recursive_function_beside_a_clean_method_of_its_name() {
    for method_first in [false, true] {
        let source = free_down_beside_a_clean_method(RECURSIVE_DOWN, method_first);
        let diagnostic = assert_refused_at(&source, "MER_TAR_002", "out[i] = down(i)");
        assert!(
            diagnostic.message.contains("recursion is not allowed"),
            "method first: {method_first}: {}",
            diagnostic.message
        );
    }
}

/// Two classes each declaring a method of the free function's name, one of
/// them printing, leave the kernel judged by the free function alone.
#[test]
fn kernel_calls_a_free_function_beside_two_classes_with_a_method_of_its_name() {
    assert_gpu_wgsl_valid(
        "
use system.collections.array

class Quiet
    fn down(self, _at int) f32
        return 3.0

fn down(at int) f32
    return 1.0

class Loud
    fn down(self, _at int) f32
        println(\"host only\")
        return 2.0

fn main()
    gpu var out = Array<f32, 4>()
    forall i in 0..4
        out[i] = down(i)
",
    );
}

/// NEGATIVE: the same two classes beside a recursive free function: the
/// kernel's call is refused.
#[test]
fn kernel_cannot_call_a_recursive_function_beside_two_classes_with_a_method_of_its_name() {
    let source = "
use system.collections.array

class Loud
    fn down(self, _at int) f32
        println(\"host only\")
        return 2.0

fn down(at int) f32
    if at <= 0
        return 0.0
    return down(at - 1)

class Quiet
    fn down(self, _at int) f32
        return 3.0

fn main()
    gpu var out = Array<f32, 4>()
    forall i in 0..4
        out[i] = down(i)
";
    assert_refused_at(source, "MER_TAR_002", "out[i] = down(i)");
}

/// A module's class with a printing method `down` beside the program's free
/// function `down`: the kernel calling the function compiles.
#[test]
fn kernel_calls_a_free_function_beside_a_module_method_of_its_name() {
    let main = "use system.collections.array
use local.helpers.{Util}

fn down(at int) f32
    return 1.0

fn main()
    let u = Util()
    gpu var out = Array<f32, 4>()
    forall i in 0..4
        out[i] = down(i)
    println(f'{u.down(0)}')
";
    let helpers = "public class Util
    public fn down(self, _at int) f32
        println(\"host only\")
        return 2.0
";
    check_project(&[("main.mi", main), ("helpers.mi", helpers)]);
}

/// NEGATIVE: a module's recursive function called by the program's kernel,
/// beside the program's class with a clean method of its name, is refused.
#[test]
fn kernel_cannot_call_a_module_recursive_function_beside_a_method_of_its_name() {
    let main = "use system.collections.array
use local.helpers.{down}

class Util
    fn down(self, _at int) f32
        return 2.0

fn main()
    gpu var out = Array<f32, 4>()
    forall i in 0..4
        out[i] = down(i)
    println(f'{Util().down(0)}')
";
    let helpers = "public fn down(at int) f32
    if at <= 0
        return 0.0
    return down(at - 1)
";
    let report = check_project_report(&[("main.mi", main), ("helpers.mi", helpers)]);
    assert!(
        report.contains("MER_TAR_002") && report.contains("recursion is not allowed"),
        "{report}"
    );
}

/// A free function `down` whose body is `free` beside a function `helper`
/// declaring a function `down` of its own whose body is `nested`, in either
/// order: `nested_first` puts `helper` before the free function.
fn free_down_beside_a_nested_down(free: &str, nested: &str, nested_first: bool) -> String {
    let function = format!("fn down(at int) f32\n{free}");
    let nested = nested
        .lines()
        .map(|line| format!("    {line}\n"))
        .collect::<String>();
    let helper = format!(
        "fn helper() int
    fn down(at int) f32
{nested}    let v = down(1)
    return 3
"
    );
    let (first, second) = if nested_first {
        (helper, function)
    } else {
        (function, helper)
    };
    format!(
        "
use system.collections.array

{first}
{second}
fn main()
    gpu var out = Array<f32, 4>()
    forall i in 0..4
        out[i] = down(i)
    let h = out
    println(f'{{h[0]}} {{h[3]}} {{helper()}}')
"
    )
}

const CLEAN_DOWN: &str = "    return 2.0
";

const HALF_DOWN: &str = "    return (at as f32) * 0.5
";

/// NEGATIVE: a recursive free function beside a clean function of its name
/// declared inside another function's body is refused at the kernel's call,
/// whichever is declared first, rather than failing when the device
/// compiles the kernel.
#[test]
fn kernel_cannot_call_a_recursive_function_beside_a_clean_nested_function_of_its_name() {
    for nested_first in [false, true] {
        let source = free_down_beside_a_nested_down(RECURSIVE_DOWN, CLEAN_DOWN, nested_first);
        let diagnostic = assert_refused_at(&source, "MER_TAR_002", "out[i] = down(i)");
        assert!(
            diagnostic.message.contains("recursion is not allowed"),
            "nested first: {nested_first}: {}",
            diagnostic.message
        );
    }
}

/// NEGATIVE: a printing free function beside a clean nested function of its
/// name is refused at the kernel's call, whichever is declared first.
#[test]
fn kernel_cannot_call_a_printing_function_beside_a_clean_nested_function_of_its_name() {
    for nested_first in [false, true] {
        let source = free_down_beside_a_nested_down(PRINTING_DOWN, CLEAN_DOWN, nested_first);
        let diagnostic = assert_refused_at(&source, "MER_TAR_008", "out[i] = down(i)");
        assert!(
            diagnostic.message.contains("host-only intrinsic"),
            "nested first: {nested_first}: {}",
            diagnostic.message
        );
    }
}

/// A clean free function beside a printing nested function of its name: the
/// kernel calling the free function compiles, whichever is declared first.
#[test]
fn kernel_calls_a_free_function_beside_a_printing_nested_function_of_its_name() {
    for nested_first in [false, true] {
        assert_gpu_wgsl_valid(&free_down_beside_a_nested_down(
            HALF_DOWN,
            PRINTING_DOWN,
            nested_first,
        ));
    }
}

/// The kernel runs the free function, and the host call inside `helper` the
/// nested one.
#[test]
fn kernel_beside_a_nested_function_of_its_callees_name_runs_the_free_function() {
    let source = free_down_beside_a_nested_down(HALF_DOWN, PRINTING_DOWN, false);
    assert_gpu_runs_with_output(&source, "0.0 1.5 3");
}

/// A function `main` declaring `down` with the body `nested` whose kernel
/// calls it, beside a free function `down` whose body is `free`.
fn kernel_calling_a_nested_down(free: &str, nested: &str) -> String {
    let nested = nested
        .lines()
        .map(|line| format!("    {line}\n"))
        .collect::<String>();
    format!(
        "
use system.collections.array

fn down(at int) f32
{free}
fn main()
    fn down(at int) f32
{nested}    gpu var out = Array<f32, 4>()
    forall i in 0..4
        out[i] = down(i)
"
    )
}

/// NEGATIVE: a kernel calling a printing nested function is judged by its
/// body, not by the clean free function of its name.
#[test]
fn kernel_cannot_call_a_printing_nested_function_beside_a_clean_free_function() {
    let source = kernel_calling_a_nested_down(HALF_DOWN, PRINTING_DOWN);
    assert_refused_at(&source, "MER_TAR_008", "out[i] = down(i)");
}

/// NEGATIVE: a kernel calling a nested function that calls itself is refused
/// at the call, whatever the free function of its name does.
#[test]
fn kernel_cannot_call_a_recursive_nested_function_beside_a_clean_free_function() {
    let source = kernel_calling_a_nested_down(HALF_DOWN, RECURSIVE_DOWN);
    let diagnostic = assert_refused_at(&source, "MER_TAR_002", "out[i] = down(i)");
    assert!(
        diagnostic.message.contains("recursion is not allowed"),
        "{}",
        diagnostic.message
    );
}

/// NEGATIVE: a kernel calling a nested function is refused for its own
/// recursion even when the free function of its name is clean and declared
/// after it, and another function declares a clean `down` of its own later
/// still.
#[test]
fn kernel_cannot_call_a_recursive_nested_function_beside_two_clean_functions_of_its_name() {
    let source = "
use system.collections.array

fn main()
    fn down(at int) f32
        if at <= 0
            return 0.0
        return down(at - 1)
    gpu var out = Array<f32, 4>()
    forall i in 0..4
        out[i] = down(i)

fn down(at int) f32
    return 1.0

fn later() f32
    fn down(at int) f32
        return 2.0
    return down(0)
";
    assert_refused_at(source, "MER_TAR_002", "out[i] = down(i)");
}

/// Two functions each declaring a `down` of their own, one printing: the
/// kernel calling the program's clean free `down` is judged by it alone.
#[test]
fn kernel_calls_a_free_function_beside_two_nested_functions_of_its_name() {
    assert_gpu_wgsl_valid(
        "
use system.collections.array

fn quiet() f32
    fn down(at int) f32
        return 3.0
    return down(0)

fn down(at int) f32
    return 1.0

fn loud() f32
    fn down(at int) f32
        println(\"host only\")
        return 2.0
    return down(0)

fn main()
    gpu var out = Array<f32, 4>()
    forall i in 0..4
        out[i] = down(i)
",
    );
}

/// A module function declaring a clean `down` of its own beside the module's
/// recursive free `down`: the program's kernel calling the free one is
/// refused.
#[test]
fn kernel_cannot_call_a_module_recursive_function_beside_a_nested_function_of_its_name() {
    let main = "use system.collections.array
use local.helpers.{down, helper}

fn main()
    gpu var out = Array<f32, 4>()
    forall i in 0..4
        out[i] = down(i)
    println(f'{helper()}')
";
    let helpers = "public fn down(at int) f32
    if at <= 0
        return 0.0
    return down(at - 1)

public fn helper() f32
    fn down(at int) f32
        return 2.0
    return down(0)
";
    let report = check_project_report(&[("main.mi", main), ("helpers.mi", helpers)]);
    assert!(
        report.contains("MER_TAR_002") && report.contains("recursion is not allowed"),
        "{report}"
    );
}

/// A nested function shadowing an imported one of its name, the kernel
/// calling the imported one: judged by the imported body.
#[test]
fn kernel_cannot_call_an_imported_recursive_function_a_nested_function_shadows_elsewhere() {
    let main = "use system.collections.array
use local.helpers.{down}

fn helper() f32
    fn down(at int) f32
        return 2.0
    return down(0)

fn main()
    gpu var out = Array<f32, 4>()
    forall i in 0..4
        out[i] = down(i)
    println(f'{helper()}')
";
    let helpers = "public fn down(at int) f32
    if at <= 0
        return 0.0
    return down(at - 1)
";
    let report = check_project_report(&[("main.mi", main), ("helpers.mi", helpers)]);
    assert!(
        report.contains("MER_TAR_002") && report.contains("recursion is not allowed"),
        "{report}"
    );
}

/// On the host, a function declared in a body and the free function of its
/// name each run their own body.
#[test]
fn host_calls_reach_a_nested_function_and_the_free_function_of_its_name() {
    assert_runs_with_output(
        "
fn down(at int) int
    if at <= 0
        return 0
    return 10 + down(at - 1)

fn helper() int
    fn down(at int) int
        return at + 1
    return down(5)

fn main()
    println(f'{down(2)} {helper()}')
",
        "20 6",
    );
}

/// A function `main` declaring `half` with the body `nested`, whose kernel
/// calls it, after the top-level declarations `top_level`.
fn kernel_calling_a_nested_half(top_level: &str, nested: &str) -> String {
    let nested = nested
        .lines()
        .map(|line| format!("    {line}\n"))
        .collect::<String>();
    format!(
        "
use system.collections.array
{top_level}
fn main()
    fn half(at int) f32
{nested}    gpu var out = Array<f32, 4>()
    forall i in 0..4
        out[i] = half(i)
    let h = out
    println(f'{{h[0]}} {{h[1]}} {{h[3]}}')
"
    )
}

const TOP_LEVEL_HALF: &str = "
fn half(at int) f32
    return (at as f32) * 0.5
";

const PRINTING_TOP_LEVEL_HALF: &str = "
fn half(at int) f32
    println(f'{at}')
    return 1.0
";

const NESTED_TWO: &str = "    return 2.0
";

/// The kernel runs the nested function its call names, not the top-level
/// function of its name.
#[test]
fn kernel_runs_a_nested_function_beside_a_top_level_function_of_its_name() {
    let source = kernel_calling_a_nested_half(TOP_LEVEL_HALF, NESTED_TWO);
    assert_gpu_runs_with_output(&source, "2.0 2.0 2.0");
}

/// A nested function no top-level function shares the name of compiles to a
/// device helper and runs.
#[test]
fn kernel_runs_a_nested_function_no_top_level_function_is_named_after() {
    let source = kernel_calling_a_nested_half("", NESTED_TWO);
    assert_gpu_wgsl_valid(&source);
    assert_gpu_runs_with_output(&source, "2.0 2.0 2.0");
}

/// A clean nested function beside a printing top-level function of its name:
/// the kernel is judged by, and runs, the nested body.
#[test]
fn kernel_runs_a_clean_nested_function_beside_a_printing_function_of_its_name() {
    let source = kernel_calling_a_nested_half(PRINTING_TOP_LEVEL_HALF, NESTED_TWO);
    assert_gpu_wgsl_valid(&source);
    assert_gpu_runs_with_output(&source, "2.0 2.0 2.0");
}

/// The web bundle's kernel defines the nested function's helper, not the
/// top-level function of its name, and validates.
#[test]
fn web_bundle_kernel_defines_the_nested_function_it_calls() {
    let source = kernel_calling_a_nested_half(TOP_LEVEL_HALF, NESTED_TWO);
    let bundle = super::bundle_validation::build_bundle_to_tempdir(&source);
    let manifest = super::bundle_validation::read_manifest(&bundle);
    let kernels = manifest["seed"].as_array().expect("seed is an array");
    assert!(!kernels.is_empty(), "the bundle seeds the kernel");
    for kernel in kernels {
        let wgsl = kernel["wgsl"].as_str().expect("wgsl is a string");
        assert!(
            !wgsl.contains("fn half("),
            "the kernel calls the nested `half`, not the top-level one:\n{wgsl}"
        );
        super::bundle_validation::validate_wgsl(wgsl);
    }
}

/// A kernel in one function calling the top-level `half` and one in `main`
/// calling a nested `half`: each runs its own body, under device names that
/// do not clash.
#[test]
fn kernels_call_a_nested_function_and_the_top_level_function_of_its_name() {
    let source = "
use system.collections.array

fn half(at int) f32
    return (at as f32) * 0.5

fn halves() f32
    gpu var out = Array<f32, 4>()
    forall i in 0..4
        out[i] = half(i)
    let h = out
    return h[3]

fn main()
    fn half(at int) f32
        return 2.0
    gpu var out = Array<f32, 4>()
    forall i in 0..4
        out[i] = half(i)
    let h = out
    println(f'{h[3]} {halves()}')
";
    assert_gpu_wgsl_valid(source);
    assert_gpu_runs_with_output(source, "2.0 1.5");
}

/// NEGATIVE: a kernel calling a nested function that reads a local of the
/// body declaring it is refused at the call, with the repair of passing the
/// value as a parameter.
#[test]
fn kernel_cannot_call_a_nested_function_capturing_a_local() {
    let source = "
use system.collections.array

fn main()
    let scale = 3.0
    fn half(at int) f32
        return (at as f32) * scale
    gpu var out = Array<f32, 4>()
    forall i in 0..4
        out[i] = half(i)
    let h = out
    println(f'{h[3]}')
";
    let diagnostic = assert_refused_at(source, "MER_TAR_002", "out[i] = half(i)");
    assert!(
        diagnostic.message.contains("scale"),
        "the refusal names the captured local: {}",
        diagnostic.message
    );
    let help = diagnostic.help.as_deref().unwrap_or_default();
    assert!(
        help.contains("parameter"),
        "the repair passes the value as a parameter: {help}"
    );
}

/// A kernel calling `twice`, a nested function that calls `two`, another
/// function the same body declares, after the top-level declarations
/// `top_level`.
fn kernel_calling_a_nested_function_calling_a_sibling(top_level: &str) -> String {
    format!(
        "
use system.collections.array
{top_level}
fn main()
    fn two() int
        return 2
    fn twice(at int) int
        return at * two()
    gpu var out = Array<int, 4>()
    forall i in 0..4
        out[i] = twice(i)
    let h = out
    println(f'{{h[0]}} {{h[1]}} {{h[2]}} {{h[3]}}')
"
    )
}

const TOP_LEVEL_TWO_AND_TWICE: &str = "
fn two() int
    return 7

fn twice(at int) int
    return at + 100
";

/// A nested function calling a sibling nested function captures nothing a
/// kernel cannot reach: the kernel compiles both as device helpers.
#[test]
fn kernel_runs_a_nested_function_calling_a_sibling_nested_function() {
    let source = kernel_calling_a_nested_function_calling_a_sibling("");
    assert_gpu_wgsl_valid(&source);
    assert_gpu_runs_with_output(&source, "0 2 4 6");
}

/// Beside top-level functions of the same names, the kernel runs the nested
/// pair, and the nested call reaches the nested sibling, not the top-level
/// `two`.
#[test]
fn kernel_runs_a_nested_pair_beside_top_level_functions_of_their_names() {
    let source = kernel_calling_a_nested_function_calling_a_sibling(TOP_LEVEL_TWO_AND_TWICE);
    assert_gpu_wgsl_valid(&source);
    assert_gpu_runs_with_output(&source, "0 2 4 6");
}

/// The host runs the same nested pair, with no kernel, to the same values.
#[test]
fn host_runs_a_nested_function_calling_a_sibling_nested_function() {
    let source = "
fn main()
    fn two() int
        return 2
    fn twice(at int) int
        return at * two()
    println(f'{twice(0)} {twice(3)}')
";
    assert_runs_with_output(source, "0 6");
}

/// The web bundle's kernel defines the nested pair's helpers, not the
/// top-level functions of their names, and validates.
#[test]
fn web_bundle_kernel_defines_a_nested_function_and_the_sibling_it_calls() {
    let source = kernel_calling_a_nested_function_calling_a_sibling(TOP_LEVEL_TWO_AND_TWICE);
    let bundle = super::bundle_validation::build_bundle_to_tempdir(&source);
    let manifest = super::bundle_validation::read_manifest(&bundle);
    let kernels = manifest["seed"].as_array().expect("seed is an array");
    assert!(!kernels.is_empty(), "the bundle seeds the kernel");
    for kernel in kernels {
        let wgsl = kernel["wgsl"].as_str().expect("wgsl is a string");
        assert!(
            !wgsl.contains("fn two(") && !wgsl.contains("fn twice("),
            "the kernel calls the nested pair, not the top-level functions:\n{wgsl}"
        );
        super::bundle_validation::validate_wgsl(wgsl);
    }
}

/// A chain of three nested functions, each calling the one declared before
/// it, compiles as three device helpers.
#[test]
fn kernel_runs_a_chain_of_three_nested_functions() {
    let source = "
use system.collections.array

fn one() int
    return 50

fn main()
    fn one() int
        return 1
    fn two() int
        return one() + one()
    fn twice(at int) int
        return at * two()
    gpu var out = Array<int, 4>()
    forall i in 0..4
        out[i] = twice(i)
    let h = out
    println(f'{h[0]} {h[1]} {h[2]} {h[3]}')
";
    assert_gpu_wgsl_valid(source);
    assert_gpu_runs_with_output(source, "0 2 4 6");
}

/// NEGATIVE: a kernel calling a nested function whose sibling reads a local
/// of the body declaring them is refused at the call, naming the sibling and
/// the local it reads.
#[test]
fn kernel_cannot_call_a_nested_function_whose_sibling_captures_a_local() {
    let source = "
use system.collections.array

fn main()
    let scale = 3
    fn scaled() int
        return scale
    fn twice(at int) int
        return at * scaled()
    gpu var out = Array<int, 4>()
    forall i in 0..4
        out[i] = twice(i)
    let h = out
    println(f'{h[3]}')
";
    let diagnostic = assert_refused_at(source, "MER_TAR_002", "out[i] = twice(i)");
    assert!(
        diagnostic.message.contains("'scaled'") && diagnostic.message.contains("'scale'"),
        "the refusal names the capturing sibling and the local it reads: {}",
        diagnostic.message
    );
    let help = diagnostic.help.as_deref().unwrap_or_default();
    assert!(
        help.contains("'scale'") && help.contains("'scaled'") && help.contains("parameter"),
        "the repair passes the local to the sibling as a parameter: {help}"
    );
}

/// NEGATIVE: a nested function calling itself through a kernel's call is
/// refused by the device recursion check, at compile time.
#[test]
fn kernel_cannot_call_a_recursive_nested_function_group() {
    let source = "
use system.collections.array

fn main()
    fn down(n int) int
        if n <= 0
            return 0
        return down(n - 1)
    fn twice(at int) int
        return at * 2 + down(at)
    gpu var out = Array<int, 4>()
    forall i in 0..4
        out[i] = twice(i)
    let h = out
    println(f'{h[3]}')
";
    let diagnostic = assert_refused_at(source, "MER_TAR_002", "out[i] = twice(i)");
    assert!(
        diagnostic.message.contains("recursion is not allowed"),
        "the device recursion check refuses the group: {}",
        diagnostic.message
    );
}

/// NEGATIVE: a kernel in a method calling a function the method declares
/// that reads `self` is refused at the call.
#[test]
fn kernel_cannot_call_a_nested_function_capturing_the_receiver() {
    let source = "
use system.collections.array

class Scale
    var factor f32

    fn init(factor f32)
        self.factor = factor

    fn fill() f32
        fn scaled(at int) f32
            return (at as f32) * self.factor
        gpu var out = Array<f32, 4>()
        forall i in 0..4
            out[i] = scaled(i)
        let h = out
        return h[3]

fn main()
    let s = Scale(2.0)
    println(f'{s.fill()}')
";
    let diagnostic = assert_refused_at(source, "MER_TAR_002", "out[i] = scaled(i)");
    assert!(
        diagnostic.message.contains("'self'"),
        "the refusal names the receiver: {}",
        diagnostic.message
    );
}

/// A kernel calling `outer`, a nested function declaring and calling a
/// nested helper `inner` of its own, after the top-level declarations
/// `top_level`.
fn kernel_calling_a_nested_function_with_a_helper(top_level: &str) -> String {
    format!(
        "
use system.collections.array
{top_level}
fn main()
    fn outer(at int) int
        fn inner(x int) int
            return x * 2
        return inner(at) + 1
    gpu var out = Array<int, 4>()
    forall i in 0..4
        out[i] = outer(i)
    let h = out
    println(f'{{h[0]}} {{h[1]}} {{h[2]}} {{h[3]}} {{outer(10)}}')
"
    )
}

const TOP_LEVEL_INNER_AND_OUTER: &str = "
fn inner(x int) int
    return x + 100

fn outer(at int) int
    return at + 200
";

/// A nested function declaring and calling a helper of its own: the kernel
/// compiles both as device helpers, and the host runs the same pair.
#[test]
fn kernel_runs_a_nested_function_calling_its_own_nested_helper() {
    let source = kernel_calling_a_nested_function_with_a_helper("");
    assert_gpu_wgsl_valid(&source);
    assert_gpu_runs_with_output(&source, "1 3 5 7 21");
}

/// Beside top-level functions of the same names, the kernel runs the nested
/// pair, and the call in `outer` reaches its own `inner`.
#[test]
fn kernel_runs_a_nested_helper_beside_top_level_functions_of_their_names() {
    let source = kernel_calling_a_nested_function_with_a_helper(TOP_LEVEL_INNER_AND_OUTER);
    assert_gpu_wgsl_valid(&source);
    assert_gpu_runs_with_output(&source, "1 3 5 7 21");
}

/// The web bundle's kernel defines the nested function and its own helper,
/// not the top-level functions of their names, and validates.
#[test]
fn web_bundle_kernel_defines_a_nested_function_and_its_own_helper() {
    let source = kernel_calling_a_nested_function_with_a_helper(TOP_LEVEL_INNER_AND_OUTER);
    let bundle = super::bundle_validation::build_bundle_to_tempdir(&source);
    let manifest = super::bundle_validation::read_manifest(&bundle);
    let kernels = manifest["seed"].as_array().expect("seed is an array");
    assert!(!kernels.is_empty(), "the bundle seeds the kernel");
    for kernel in kernels {
        let wgsl = kernel["wgsl"].as_str().expect("wgsl is a string");
        assert!(
            !wgsl.contains("fn inner(") && !wgsl.contains("fn outer("),
            "the kernel calls the nested pair, not the top-level functions:\n{wgsl}"
        );
        super::bundle_validation::validate_wgsl(wgsl);
    }
}

/// Three depths of nested functions, each calling the one it declares,
/// compile as three device helpers.
#[test]
fn kernel_runs_three_depths_of_nested_helpers() {
    let source = "
use system.collections.array

fn main()
    fn outer(at int) int
        fn middle(x int) int
            fn inner(y int) int
                return y * 3
            return inner(x) + 1
        return middle(at) * 2
    gpu var out = Array<int, 4>()
    forall i in 0..4
        out[i] = outer(i)
    let h = out
    println(f'{h[0]} {h[1]} {h[2]} {h[3]} {outer(5)}')
";
    assert_gpu_wgsl_valid(source);
    assert_gpu_runs_with_output(source, "2 8 14 20 32");
}

/// A nested helper calling a sibling of the function declaring it reaches
/// that sibling without capturing it: the kernel compiles all three.
#[test]
fn kernel_runs_a_nested_helper_calling_a_sibling_of_its_parent() {
    let source = "
use system.collections.array

fn two() int
    return 7

fn main()
    fn two() int
        return 2
    fn outer(at int) int
        fn inner(x int) int
            return x * two()
        return inner(at) + 1
    gpu var out = Array<int, 4>()
    forall i in 0..4
        out[i] = outer(i)
    let h = out
    println(f'{h[0]} {h[1]} {h[2]} {h[3]}')
";
    assert_gpu_wgsl_valid(source);
    assert_gpu_runs_with_output(source, "1 3 5 7");
}

/// A nested helper declared in a block of the function declaring it, and
/// called there, compiles as a device helper beside it.
#[test]
fn kernel_runs_a_nested_helper_declared_in_a_block() {
    let source = "
use system.collections.array

fn main()
    fn outer(at int) int
        if at > 1
            fn inner(x int) int
                return x * 10
            return inner(at)
        return at
    gpu var out = Array<int, 4>()
    forall i in 0..4
        out[i] = outer(i)
    let h = out
    println(f'{h[0]} {h[1]} {h[2]} {h[3]}')
";
    assert_gpu_wgsl_valid(source);
    assert_gpu_runs_with_output(source, "0 1 20 30");
}

/// A nested helper its parent declares and never reads is not on the device:
/// what it reads of the parent refuses nothing.
#[test]
fn kernel_calls_a_nested_function_declaring_a_capturing_helper_it_never_calls() {
    let source = "
use system.collections.array

fn main()
    fn outer(at int) int
        fn unused() int
            return at
        return at + 1
    gpu var out = Array<int, 4>()
    forall i in 0..4
        out[i] = outer(i)
    let h = out
    println(f'{h[0]} {h[3]}')
";
    assert_gpu_wgsl_valid(source);
    assert_gpu_runs_with_output(source, "1 4");
}

/// NEGATIVE: a kernel calling a nested function whose own helper reads a
/// parameter of it is refused at the kernel's call, naming the helper and
/// the parameter it reads.
#[test]
fn kernel_cannot_call_a_nested_function_whose_helper_captures_its_parameter() {
    let source = "
use system.collections.array

fn main()
    fn outer(at int) int
        fn inner() int
            return at * 2
        return inner() + 1
    gpu var out = Array<int, 4>()
    forall i in 0..4
        out[i] = outer(i)
    let h = out
    println(f'{h[3]}')
";
    let diagnostic = assert_refused_at(source, "MER_TAR_002", "out[i] = outer(i)");
    assert!(
        diagnostic.message.contains("'outer' uses 'inner'") && diagnostic.message.contains("'at'"),
        "the refusal names the capturing helper and the parameter it reads: {}",
        diagnostic.message
    );
    let help = diagnostic.help.as_deref().unwrap_or_default();
    assert!(
        help.contains("'at'") && help.contains("'inner'") && help.contains("parameter"),
        "the repair passes the parameter to the helper as a parameter: {help}"
    );
}

/// NEGATIVE: a helper two depths down reading a local of the outermost body
/// refuses the kernel's call, naming that helper and the local.
#[test]
fn kernel_cannot_call_a_nested_function_whose_deeper_helper_captures_a_local() {
    let source = "
use system.collections.array

fn main()
    let scale = 3
    fn outer(at int) int
        fn middle(x int) int
            fn inner(y int) int
                return y * scale
            return inner(x)
        return middle(at)
    gpu var out = Array<int, 4>()
    forall i in 0..4
        out[i] = outer(i)
    let h = out
    println(f'{h[3]}')
";
    let diagnostic = assert_refused_at(source, "MER_TAR_002", "out[i] = outer(i)");
    assert!(
        diagnostic.message.contains("'outer' uses 'inner'")
            && diagnostic.message.contains("'scale'"),
        "the refusal names the capturing helper and the local it reads: {}",
        diagnostic.message
    );
}

/// NEGATIVE: a nested helper calling itself through a kernel's call is
/// refused by the device recursion check, at compile time.
#[test]
fn kernel_cannot_call_a_nested_function_whose_helper_recurses() {
    let source = "
use system.collections.array

fn main()
    fn outer(at int) int
        fn down(n int) int
            if n <= 0
                return 0
            return down(n - 1)
        return at + down(at)
    gpu var out = Array<int, 4>()
    forall i in 0..4
        out[i] = outer(i)
    let h = out
    println(f'{h[3]}')
";
    let diagnostic = assert_refused_at(source, "MER_TAR_002", "out[i] = outer(i)");
    assert!(
        diagnostic.message.contains("recursion is not allowed"),
        "the device recursion check refuses the helper: {}",
        diagnostic.message
    );
}

/// NEGATIVE: a nested helper calling the function declaring it closes a
/// cycle through a kernel's call, which the device recursion check refuses.
#[test]
fn kernel_cannot_call_a_nested_function_whose_helper_calls_it_back() {
    let source = "
use system.collections.array

fn main()
    fn outer(at int) int
        fn inner(x int) int
            if x <= 0
                return 0
            return outer(x - 1)
        return inner(at)
    gpu var out = Array<int, 4>()
    forall i in 0..4
        out[i] = outer(i)
    let h = out
    println(f'{h[3]}')
";
    let diagnostic = assert_refused_at(source, "MER_TAR_002", "out[i] = outer(i)");
    assert!(
        diagnostic.message.contains("recursion is not allowed"),
        "the device recursion check refuses the cycle: {}",
        diagnostic.message
    );
}

/// A kernel calling `outer`, a top-level function declaring and calling a
/// nested helper `inner` of its own, with `outer` declared `before` or after
/// `main`, beside the top-level declarations `top_level`.
fn kernel_calling_a_top_level_function_with_a_helper(before: bool, top_level: &str) -> String {
    let outer = "
fn outer(at int) int
    fn inner(x int) int
        return x * 2
    return inner(at) + 1
";
    let main = "
fn main()
    gpu var out = Array<int, 4>()
    gpu forall i in 0..4
        out[i] = outer(i)
    let h = out
    println(f'{h[0]} {h[1]} {h[2]} {h[3]} {outer(10)}')
";
    let (first, second) = if before { (outer, main) } else { (main, outer) };
    format!("\nuse system.collections.array\n{top_level}{first}{second}")
}

const TOP_LEVEL_INNER: &str = "
fn inner(x int) int
    return x + 100
";

/// A top-level function declaring and calling a helper of its own: the
/// kernel compiles both as device helpers, and the host call of the same
/// function gives the same value.
#[test]
fn kernel_runs_a_top_level_function_calling_its_own_nested_helper() {
    let source = kernel_calling_a_top_level_function_with_a_helper(true, "");
    assert_gpu_wgsl_valid(&source);
    assert_gpu_runs_with_output(&source, "1 3 5 7 21");
}

/// Declared after the function whose kernel calls it, the top-level function
/// still brings its helper onto the device.
#[test]
fn kernel_runs_a_later_top_level_function_calling_its_own_nested_helper() {
    let source = kernel_calling_a_top_level_function_with_a_helper(false, "");
    assert_gpu_wgsl_valid(&source);
    assert_gpu_runs_with_output(&source, "1 3 5 7 21");
}

/// The web bundle's kernel defines the top-level function and its own
/// helper, not the top-level function the helper's name shadows, and
/// validates.
#[test]
fn web_bundle_kernel_defines_a_top_level_function_and_its_own_helper() {
    let source = kernel_calling_a_top_level_function_with_a_helper(true, TOP_LEVEL_INNER);
    let bundle = super::bundle_validation::build_bundle_to_tempdir(&source);
    let manifest = super::bundle_validation::read_manifest(&bundle);
    let kernels = manifest["seed"].as_array().expect("seed is an array");
    assert!(!kernels.is_empty(), "the bundle seeds the kernel");
    for kernel in kernels {
        let wgsl = kernel["wgsl"].as_str().expect("wgsl is a string");
        assert!(
            !wgsl.contains("fn inner("),
            "the kernel calls the nested helper, not the top-level function:\n{wgsl}"
        );
        super::bundle_validation::validate_wgsl(wgsl);
    }
}

/// Beside a top-level function of the helper's name, the host and the
/// kernel both reach the helper `outer` declares.
#[test]
fn kernel_runs_a_top_level_function_helper_beside_a_top_level_function_of_its_name() {
    let source = kernel_calling_a_top_level_function_with_a_helper(true, TOP_LEVEL_INNER);
    assert_gpu_wgsl_valid(&source);
    assert_gpu_runs_with_output(&source, "1 3 5 7 21");
}

/// Three depths below a top-level function, each calling the one it
/// declares, compile as device helpers.
#[test]
fn kernel_runs_three_depths_of_helpers_below_a_top_level_function() {
    let source = "
use system.collections.array

fn outer(at int) int
    fn middle(x int) int
        fn inner(y int) int
            return y * 3
        return inner(x) + 1
    return middle(at) * 2

fn main()
    gpu var out = Array<int, 4>()
    gpu forall i in 0..4
        out[i] = outer(i)
    let h = out
    println(f'{h[0]} {h[1]} {h[2]} {h[3]} {outer(5)}')
";
    assert_gpu_wgsl_valid(source);
    assert_gpu_runs_with_output(source, "2 8 14 20 32");
}

/// A helper of a top-level function calling a sibling helper reaches it
/// without capturing it, not the top-level function of the sibling's name.
#[test]
fn kernel_runs_a_top_level_function_helper_calling_its_sibling() {
    let source = "
use system.collections.array

fn two() int
    return 7

fn outer(at int) int
    fn two() int
        return 2
    fn inner(x int) int
        return x * two()
    return inner(at) + 1

fn main()
    gpu var out = Array<int, 4>()
    gpu forall i in 0..4
        out[i] = outer(i)
    let h = out
    println(f'{h[0]} {h[1]} {h[2]} {h[3]} {outer(10)}')
";
    assert_gpu_wgsl_valid(source);
    assert_gpu_runs_with_output(source, "1 3 5 7 21");
}

/// A helper declared in a block of a top-level function, and called there,
/// compiles as a device helper beside it.
#[test]
fn kernel_runs_a_top_level_function_helper_declared_in_a_block() {
    let source = "
use system.collections.array

fn outer(at int) int
    if at > 1
        fn inner(x int) int
            return x * 10
        return inner(at)
    return at

fn main()
    gpu var out = Array<int, 4>()
    gpu forall i in 0..4
        out[i] = outer(i)
    let h = out
    println(f'{h[0]} {h[1]} {h[2]} {h[3]} {outer(5)}')
";
    assert_gpu_wgsl_valid(source);
    assert_gpu_runs_with_output(source, "0 1 20 30 50");
}

/// A kernel reaching a top-level function through another top-level
/// function compiles the helper the second one declares.
#[test]
fn kernel_runs_a_helper_of_a_top_level_function_it_reaches_through_another() {
    let source = "
use system.collections.array

fn outer(at int) int
    return twice(at) + 1

fn twice(x int) int
    fn inner(y int) int
        return y * 2
    return inner(x)

fn main()
    gpu var out = Array<int, 4>()
    gpu forall i in 0..4
        out[i] = outer(i)
    let h = out
    println(f'{h[0]} {h[1]} {h[2]} {h[3]} {outer(10)}')
";
    assert_gpu_wgsl_valid(source);
    assert_gpu_runs_with_output(source, "1 3 5 7 21");
}

/// A top-level function no kernel calls keeps a helper capturing its
/// parameter, beside a kernel calling something else.
#[test]
fn top_level_function_no_kernel_calls_keeps_its_capturing_helper() {
    let source = "
use system.collections.array

fn scaled(at int) int
    fn inner(x int) int
        return x * at
    return inner(3)

fn main()
    gpu var out = Array<int, 4>()
    gpu forall i in 0..4
        out[i] = i * 2
    let h = out
    println(f'{h[3]} {scaled(4)}')
";
    assert_gpu_wgsl_valid(source);
    assert_gpu_runs_with_output(source, "6 12");
}

/// NEGATIVE: a kernel calling a top-level function whose helper reads a
/// parameter of it is refused at the kernel's call, naming the helper and
/// the parameter it reads.
#[test]
fn kernel_cannot_call_a_top_level_function_whose_helper_captures_its_parameter() {
    let source = "
use system.collections.array

fn outer(at int) int
    fn inner() int
        return at * 2
    return inner() + 1

fn main()
    gpu var out = Array<int, 4>()
    gpu forall i in 0..4
        out[i] = outer(i)
    let h = out
    println(f'{h[3]}')
";
    let diagnostic = assert_refused_at(source, "MER_TAR_002", "out[i] = outer(i)");
    assert!(
        diagnostic.message.contains("'outer' uses 'inner'") && diagnostic.message.contains("'at'"),
        "the refusal names the capturing helper and the parameter it reads: {}",
        diagnostic.message
    );
    let help = diagnostic.help.as_deref().unwrap_or_default();
    assert!(
        help.contains("'at'") && help.contains("'inner'") && help.contains("parameter"),
        "the repair passes the parameter to the helper as a parameter: {help}"
    );
}

/// NEGATIVE: a helper of a top-level function calling itself through a
/// kernel's call is refused by the device recursion check, at compile time.
#[test]
fn kernel_cannot_call_a_top_level_function_whose_helper_recurses() {
    let source = "
use system.collections.array

fn outer(at int) int
    fn down(n int) int
        if n <= 0
            return 0
        return down(n - 1)
    return at + down(at)

fn main()
    gpu var out = Array<int, 4>()
    gpu forall i in 0..4
        out[i] = outer(i)
    let h = out
    println(f'{h[3]}')
";
    let diagnostic = assert_refused_at(source, "MER_TAR_002", "out[i] = outer(i)");
    assert!(
        diagnostic.message.contains("recursion is not allowed"),
        "the device recursion check refuses the helper: {}",
        diagnostic.message
    );
}

/// A kernel calling `down`, which `binding` binds to a function value in the
/// body launching it, beside a free function `down` whose body is `free`.
fn kernel_calling_a_bound_down(free: &str, binding: &str) -> String {
    format!(
        "
use system.collections.array

fn down(at int) f32
{free}
fn main()
    {binding}
    gpu var out = Array<f32, 4>()
    forall i in 0..4
        out[i] = down(i)
"
    )
}

/// NEGATIVE: a kernel calling a function value a binding holds is refused for
/// that, whatever the free function its name shadows does: it neither runs
/// the free function nor is judged by it.
#[test]
fn kernel_cannot_call_a_function_value_named_like_a_free_function() {
    for free in [HALF_DOWN, PRINTING_DOWN, RECURSIVE_DOWN] {
        let source = kernel_calling_a_bound_down(free, "var down = fn(at int) f32: 2.0");
        let refusal = assert_refused_at(&source, "MER_TAR_002", "out[i] = down(i)");
        assert_eq!(
            refusal.message,
            "a kernel cannot call through 'var down': the function it calls must be known at \
             compile time"
        );
        assert_eq!(
            refusal.help.as_deref(),
            Some("declare 'down' with `let`, or as a function")
        );
    }
}

/// A lambda bound by `let` is the function a kernel calls, whatever the free
/// function its name shadows does.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn kernel_runs_a_let_bound_lambda_beside_a_free_function_of_its_name() {
    for free in [HALF_DOWN, PRINTING_DOWN, RECURSIVE_DOWN] {
        let source = format!(
            "{}    let h = out\n    println(f'{{h[0]}} {{h[3]}}')\n",
            kernel_calling_a_bound_down(free, "let down = fn(_at int) f32: 2.0")
        );
        assert_gpu_runs_with_output(&source, "2.0 2.0");
    }
}

/// A launch in `main` of a kernel calling `pick`, which the lines `before` the
/// launch bind, after the top-level declarations `top_level`.
fn kernel_calling_pick(top_level: &str, before: &str) -> String {
    let before = before
        .lines()
        .map(|line| format!("    {line}\n"))
        .collect::<String>();
    format!(
        "
use system.collections.array

{top_level}
fn main()
{before}    gpu var out = Array<int, 4>()
    forall i in 0..4
        out[i] = pick(i)
    let h = out
    println(f'{{h[0]}} {{h[3]}}')
"
    )
}

/// NEGATIVE: the function a kernel calls must be known at compile time. Each
/// binding that may hold another one is refused, naming how it is declared
/// and what to write instead.
#[test]
fn kernel_cannot_call_through_a_binding_that_may_hold_another_function() {
    let twice = "fn twice(at int) int: at * 2";
    let make = "fn make() fn(at int) int\n    return fn(at int) int: at * 2";
    let as_let = "bind 'pick' to a lambda written in the `let` itself, or declare it as a function";
    for (top_level, before, spelled, help) in [
        (
            "",
            "var pick = fn(at int) int: at * 2",
            "'var pick'",
            "declare 'pick' with `let`, or as a function",
        ),
        (twice, "let pick = twice", "'let pick'", as_let),
        (make, "let pick = make()", "'let pick'", as_let),
        (
            twice,
            "let pick = twice if h0 else fn(at int) int: at",
            "'let pick'",
            as_let,
        ),
    ] {
        let before = before.replace("h0", "twice(1) == 2");
        let source = kernel_calling_pick(top_level, &before);
        let refusal = assert_refused_at(&source, "MER_TAR_002", "out[i] = pick(i)");
        assert_eq!(
            refusal.message,
            format!(
                "a kernel cannot call through {spelled}: the function it calls must be known at \
                 compile time"
            )
        );
        assert_eq!(refusal.help.as_deref(), Some(help));
    }
}

/// NEGATIVE: a parameter of function type is refused under the same rule, in
/// a `forall` and in a loop over several functions.
#[test]
fn kernel_cannot_call_through_a_function_typed_parameter() {
    let source = "
use system.collections.array

fn run(twice fn(at int) f32)
    gpu var out = Array<f32, 4>()
    forall i in 0..4
        out[i] = twice(i)

fn main()
    run(fn(at int) f32: 2.0)
";
    let refusal = assert_refused_at(source, "MER_TAR_002", "out[i] = twice(i)");
    assert_eq!(
        refusal.message,
        "a kernel cannot call through the parameter 'twice': the function it calls must be known \
         at compile time"
    );
    let looped = "
use system.collections.array

fn main()
    for pick in [fn(at int) int: at]
        gpu var out = Array<int, 4>()
        forall i in 0..4
            out[i] = pick(i)
";
    let refusal = assert_refused_at(looped, "MER_TAR_002", "out[i] = pick(i)");
    assert!(
        refusal.message.contains("through 'pick'"),
        "{}",
        refusal.message
    );
}

/// NEGATIVE: a lambda reached any other way, a call's result, a struct's
/// field, an element or one written at the call, is refused at the call.
#[test]
fn kernel_cannot_call_a_lambda_no_let_binds() {
    for (top_level, before, callee, code) in [
        (
            "fn make() fn(at int) int\n    return fn(at int) int: at * 2\n",
            "",
            "make()(i)",
            "MER_TAR_008",
        ),
        (
            "struct Held\n    f fn(at int) int\n",
            "let held = Held(f: fn(at int) int: at * 2)",
            "held.f(i)",
            "MER_TAR_008",
        ),
        (
            "",
            "let all = [fn(at int) int: at * 2]",
            "all[0](i)",
            "MER_TAR_006",
        ),
        ("", "", "(fn(at int) int: at * 2)(i)", "MER_TAR_008"),
    ] {
        let source = kernel_calling_pick(top_level, before).replace("pick(i)", callee);
        assert_refused_at(&source, code, &format!("out[i] = {callee}"));
    }
}

/// A lambda bound by `let` that captures nothing runs in a kernel: one
/// declaring its return type or leaving it to its body, one with a block
/// body, one at a written function type, one reading a `const`, and one
/// declared in the kernel itself.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn kernel_runs_a_let_bound_lambda() {
    for (top_level, before) in [
        ("", "let pick = fn(at int) int: at * 2"),
        ("", "let pick = fn(at int): at * 2"),
        ("", "let pick fn(at int) int = fn(at int) int: at * 2"),
        (
            "",
            "let pick = fn(at int) int\n    if at > 2\n        return 6\n    return at * 2",
        ),
        ("", "const BY = 2\nlet pick = fn(at int) int: at * BY"),
        ("const BY = 2", "let pick = fn(at int) int: at * BY"),
        (
            "fn twice(x int) int: x * 2",
            "let pick = fn(at int) int: twice(at)",
        ),
        (
            "",
            "let twice = fn(x int) int: x * 2\nlet pick = fn(at int) int: twice(at)",
        ),
        (
            "",
            "fn twice(x int) int\n    return x * 2\nlet pick = fn(at int) int: twice(at)",
        ),
        (
            "",
            "let twice = fn(x int) int: x * 2\nfn pick(at int) int\n    return twice(at)",
        ),
        (
            "",
            "let pick = fn(at int) int\n    let twice = fn(x int) int: x * 2\n    return twice(at)",
        ),
        (
            "",
            "fn pick(at int) int\n    let twice = fn(x int) int: x * 2\n    return twice(at)",
        ),
    ] {
        let source = kernel_calling_pick(top_level, before);
        assert_gpu_wgsl_valid(&source);
        assert_gpu_runs_with_output(&source, "0 6");
    }
}

/// A function or a lambda declared in the kernel's own body runs as one
/// declared around it does, and one the kernel never calls adds nothing to it.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn kernel_runs_a_function_its_own_body_declares() {
    for declared in [
        "fn pick(at int) int\n            return at * 2",
        "let pick = fn(at int) int: at * 2",
        "let pick = fn(at int) int: at * 2\n        let _unused = fn(at int) int: at + i",
        "fn twice(x int) int\n            return x * 2\n        let pick = fn(at int) int: twice(at)",
    ] {
        let source = format!(
            "
use system.collections.array

fn main()
    gpu var out = Array<int, 4>()
    forall i in 0..4
        {declared}
        out[i] = pick(i)
    let h = out
    println(f'{{h[0]}} {{h[3]}}')
"
        );
        assert_gpu_wgsl_valid(&source);
        assert_gpu_runs_with_output(&source, "0 6");
    }
}

/// NEGATIVE: a lambda a kernel declares that reads the kernel's own binding
/// captures it.
#[test]
fn kernel_cannot_call_a_lambda_capturing_its_loop_variable() {
    let source = "
use system.collections.array

fn main()
    gpu var out = Array<int, 4>()
    forall i in 0..4
        let pick = fn(at int) int: at + i
        out[i] = pick(1)
";
    let refusal = assert_refused_at(source, "MER_TAR_002", "out[i] = pick(1)");
    assert!(
        refusal.message.contains("'pick' reads 'i'"),
        "{}",
        refusal.message
    );
}

/// A `gpu fn` calls a lambda its own body binds.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn gpu_fn_runs_a_lambda_its_body_binds() {
    let source = "
use system.gpu
use system.collections.array

gpu fn doubled(src Array<f32, 4>, dst out Array<f32, 4>)
    let twice = fn(x f32) f32: x * 2.0
    let i = kernel.global_idx.x
    dst[i] = twice(src[i])

fn main()
    gpu let a = [1.0, 2.0, 3.0, 4.0]
    gpu var b = Array<f32, 4>()
    doubled(a, out b).launch(Dim3(4, 1, 1), Dim3(1, 1, 1))
    let h = b
    println(f'{h[0]} {h[3]}')
";
    assert_gpu_wgsl_valid(source);
    assert_gpu_runs_with_output(source, "2.0 8.0");
}

/// One lambda called from two kernels, from host code, and handed on as a
/// value gives one answer everywhere; so does one a script's top-level code
/// binds.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn kernels_and_the_host_run_one_lambda() {
    let body = "let twice = fn(x int) int: x * 2
gpu var first = Array<int, 4>()
forall i in 0..4
    first[i] = twice(i)
gpu var second = Array<int, 4>()
forall i in 0..4
    second[i] = twice(i + 1)
let a = first
let b = second
println(f'{a[3]} {b[3]} {twice(5)} {apply(twice, 7)}')";
    let apply = "fn apply(f fn(x int) int, x int) int\n    return f(x)\n";
    let in_main = body
        .lines()
        .map(|line| format!("    {line}\n"))
        .collect::<String>();
    let program = format!("use system.collections.array\n\n{apply}\nfn main()\n{in_main}");
    let script = format!("use system.collections.array\n\n{apply}\n{body}\n");
    assert_gpu_wgsl_valid(&program);
    for source in [program, script] {
        assert_gpu_runs_with_output(&source, "6 8 10 14");
    }
}

/// The host runs a lambda a kernel also calls, and the lambdas its body
/// binds, as it runs any other.
#[test]
fn host_runs_a_lambda_a_kernel_also_calls() {
    let source = "
use system.collections.array

fn launch(go bool)
    let twice = fn(x int) int
        let add = fn(a int, b int) int: a + b
        return add(x, x)
    if go
        gpu var out = Array<int, 4>()
        forall i in 0..4
            out[i] = twice(i)
    var total = 0
    for i in 0..4
        total += twice(i)
    println(f'{total} {twice(total)}')

fn main()
    launch(false)
";
    assert_runs_with_output(source, "12 24");
}

/// A lambda writing an `out` parameter, one returning nothing, one reading a
/// buffer the kernel hands it whole, and one named in its call's arguments.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn kernel_runs_a_lambda_with_out_buffer_and_named_arguments() {
    let source = "
use system.collections.array

fn main()
    let bump = fn(x out int, by int)
        x = x + by
    let left = fn(xs Array<int, 4>, at int) int: xs[at] * 2
    let less = fn(a int, b int) int: a - b
    gpu let src = [1, 2, 3, 4]
    gpu var dst = Array<int, 4>()
    forall i in 0..4
        var k = left(src, i)
        bump(out k, 10)
        dst[i] = less(b: 1, a: k)
    let h = dst
    println(f'{h[0]} {h[3]}')
";
    assert_gpu_wgsl_valid(source);
    assert_gpu_runs_with_output(source, "11 17");
}

/// NEGATIVE: the reads a lambda makes of a buffer the kernel also writes are
/// held to the race rule as a named function's are.
#[test]
fn kernel_reads_through_a_lambda_are_held_to_the_race_rule() {
    let source = "
use system.collections.array

fn main()
    let left = fn(xs Array<int, 4>, at int) int: xs[at - 1]
    gpu var xs = [1, 2, 3, 4]
    forall i in 1..4
        xs[i] = left(xs, i)
";
    let named = source
        .replace(
            "    let left = fn(xs Array<int, 4>, at int) int: xs[at - 1]\n",
            "",
        )
        .replace(
            "fn main()",
            "fn left(xs Array<int, 4>, at int) int: xs[at - 1]\n\nfn main()",
        );
    let refusal = |source: &str| {
        let refused = miri_check_json(source).diagnostics;
        refused
            .into_iter()
            .map(|d| (d.code, d.message))
            .collect::<Vec<_>>()
    };
    assert_eq!(refusal(source), refusal(&named));
    assert!(!refusal(source).is_empty(), "the race is refused");
}

/// NEGATIVE: a lambda reading a local of the body binding it is refused at
/// the kernel's call, with the repair of passing the value as a parameter;
/// so is one calling another that does, and one calling a `var`.
#[test]
fn kernel_cannot_call_a_lambda_capturing_a_local() {
    for (before, reads, help) in [
        (
            "let by = 2\nlet pick = fn(at int) int: at * by",
            "'pick' reads 'by'",
            "pass 'by' to 'pick' as a parameter, and hand it the value at the call",
        ),
        (
            "let by = 2\nlet grow = fn(x int) int: x * by\nlet pick = fn(at int) int: grow(at)",
            "'pick' uses 'grow', which reads 'by'",
            "pass 'by' to 'grow' as a parameter, and hand it the value at the call",
        ),
        (
            "var grow = fn(x int) int: x * 2\nlet pick = fn(at int) int: grow(at)",
            "'pick' reads 'grow'",
            "declare 'grow' with `let`, or as a function",
        ),
    ] {
        let source = kernel_calling_pick("", before);
        let refusal = assert_refused_at(&source, "MER_TAR_002", "out[i] = pick(i)");
        assert!(refusal.message.contains(reads), "{}", refusal.message);
        assert_eq!(refusal.help.as_deref(), Some(help));
    }
}

/// NEGATIVE: what a lambda's body does is judged as a named function's body
/// is: one that prints, and one whose types no device holds.
#[test]
fn kernel_cannot_call_a_lambda_doing_what_no_kernel_can() {
    let printing = kernel_calling_pick(
        "",
        "let pick = fn(at int) int\n    println('at')\n    return at",
    );
    assert_refused_at(&printing, "MER_TAR_008", "out[i] = pick(i)");
    let text = kernel_calling_pick("", "let pick = fn(at int) String: 'a'");
    assert_refused_at(&text, "MER_TAR_008", "out[i] = pick(i)");
}

/// A function a body declares reads a `const` of the body around it as the
/// value it stands for, which captures nothing.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn kernel_runs_a_nested_function_reading_a_const_of_the_body_around_it() {
    let source = kernel_calling_pick(
        "",
        "const BY = 2\nconst ADDED = [0, 1, 2, 3]\nfn pick(at int) int\n    return ADDED[at] + at * BY",
    );
    assert_gpu_wgsl_valid(&source);
    assert_gpu_runs_with_output(&source, "0 9");
}

/// A function and a lambda declared in a body compiled once per instantiation
/// each run at the value and the type that copy is compiled at, on the device
/// and on the host.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn kernel_runs_a_function_of_a_generic_body_at_each_instantiation() {
    for declared in [
        "let add = fn(at int) int: at + Size",
        "fn add(at int) int\n            return at + Size",
    ] {
        let source = format!(
            "
use system.collections.array

class Shift<Size>
    fn go() int
        {declared}
        gpu var out = Array<int, 4>()
        forall i in 0..4
            out[i] = add(i)
        let h = out
        return h[1] * 100 + add(1)

fn main()
    let a = Shift<3>()
    let b = Shift<7>()
    println(f'{{a.go()}} {{b.go()}}')
"
        );
        assert_gpu_runs_with_output(&source, "404 808");
    }
}

/// The web bundle's kernel defines the lambda's helper, under a name of its
/// own, beside the top-level function of its name, and validates.
#[test]
fn web_bundle_kernel_defines_the_lambda_it_calls() {
    let source = kernel_calling_pick(
        "fn pick(at int) int: at",
        "let pick = fn(at int) int: at * 2",
    );
    let bundle = super::bundle_validation::build_bundle_to_tempdir(&source);
    let manifest = super::bundle_validation::read_manifest(&bundle);
    let kernels = manifest["seed"].as_array().expect("seed is an array");
    assert!(!kernels.is_empty(), "the bundle seeds the kernel");
    for kernel in kernels {
        let wgsl = kernel["wgsl"].as_str().expect("wgsl is a string");
        assert!(wgsl.contains("_pick("), "{wgsl}");
        assert!(!wgsl.contains("fn pick("), "{wgsl}");
        super::bundle_validation::validate_wgsl(wgsl);
    }
}

/// A function whose `forall` runs on the host becomes a kernel once it is
/// handed device buffers, and the functions and lambdas its body declares run
/// in that kernel. `declared` binds `pick`, which the loop calls.
fn launched_over_device_buffers(declared: &str, residency: &str) -> String {
    format!(
        "
use system.collections.array

fn run(src Array<int, 4>, dst out Array<int, 4>)
    {declared}
    forall i in 0..4
        dst[i] = pick(src[i])

fn main()
    {residency}let a = [1, 2, 3, 4]
    {residency}var b = Array<int, 4>()
    run(a, out b)
    let h = b
    println(f'{{h[0]}} {{h[3]}}')
"
    )
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_loop_handed_device_buffers_runs_the_functions_its_body_declares() {
    for declared in [
        "let pick = fn(x int) int: x * 2",
        "fn pick(x int) int\n        return x * 2",
    ] {
        assert_gpu_runs_with_output(&launched_over_device_buffers(declared, "gpu "), "2 8");
    }
}

/// A loop over host arrays may call any function value, and the same loop
/// handed device buffers is refused as a kernel written so is.
#[test]
fn a_loop_handed_device_buffers_is_refused_what_no_kernel_can_call() {
    for (declared, output, message) in [
        (
            "let by = 2\n    let pick = fn(x int) int: x * by",
            "2 8",
            "'pick' reads 'by' from the body declaring it",
        ),
        (
            "var pick = fn(x int) int: x * 2",
            "2 8",
            "a kernel cannot call through 'var pick'",
        ),
        (
            "fn pick(x int) int\n        if x < 2\n            return x\n        return pick(x - 1) + 1",
            "1 4",
            "recursion is not allowed in GPU code",
        ),
    ] {
        let on_host = launched_over_device_buffers(declared, "");
        assert_runs_with_output(&on_host, output);
        let on_device = launched_over_device_buffers(declared, "gpu ");
        assert_build_error(&on_device, message);
    }
}

/// NEGATIVE: a nested function calling a function value around it captures
/// it, also where the value's name is a free function's.
#[test]
fn kernel_cannot_call_a_nested_function_capturing_a_function_value() {
    for free in ["", "fn down(at int) f32\n    return 1.0\n"] {
        let source = format!(
            "
use system.collections.array

{free}
fn main()
    var down = fn(at int) f32: 2.0
    fn helper(at int) f32
        return down(at)
    gpu var out = Array<f32, 4>()
    forall i in 0..4
        out[i] = helper(i)
"
        );
        let refusal = assert_refused_at(&source, "MER_TAR_002", "out[i] = helper(i)");
        assert!(
            refusal.message.contains("'helper' reads 'down'"),
            "{}",
            refusal.message
        );
    }
}
