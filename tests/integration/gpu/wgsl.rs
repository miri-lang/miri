// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! WGSL backend shader-validity tests.
//!
//! Each test exercises a small `forall` kernel through the WGSL backend and
//! `naga`'s validator to confirm the shader source is syntactically and
//! type-correctly generated. These tests require no GPU hardware.
//!
//! Value-correctness testing (i.e., comparing computed values against
//! expected results) is owned by `super::launch` via the compiler-driven
//! native dispatch path.

use super::helpers::{assert_gpu_wgsl_valid, compile_to_wgsl};

#[test]
fn vector_add_emits_naga_valid_wgsl() {
    assert_gpu_wgsl_valid(
        "
use system.gpu
use system.collections.array

fn main()
    gpu let a = [1, 2, 3, 4]
    gpu let b = [10, 20, 30, 40]
    gpu var dst = [0, 0, 0, 0]
    gpu forall i in 0..4
        dst[i] = a[i] + b[i]
",
    );
}

#[test]
fn float_kernel_emits_naga_valid_wgsl() {
    // F32 arithmetic in a `forall` body. Naga rejects type or alignment
    // mistakes in float storage bindings, so this exercises the F32
    // half of the scalar mapping independently of the integer paths.
    // Float literals that round-trip in f32 are typed as `Array<f32, N>`
    // by the parser (see project memory: "Float layout in collections"),
    // so the unannotated literal binds the kernel buffers as f32 storage.
    assert_gpu_wgsl_valid(
        "
use system.gpu
use system.collections.array

fn main()
    gpu let a = [1.0, 2.0, 3.0, 4.0]
    gpu let b = [0.5, 1.5, 2.5, 3.5]
    gpu var dst = [0.0, 0.0, 0.0, 0.0]
    gpu forall i in 0..4
        dst[i] = a[i] + b[i]
",
    );
}

/// A `gpu fn` reading `kernel.global_idx` lowers through the real pipeline to
/// the `global_invocation_id` builtin and emits naga-valid WGSL.
#[test]
fn kernel_global_idx_emits_global_invocation_id() {
    let source = "
use system.gpu
use system.collections.array

gpu fn my_kernel(src Array<i32, 4>)
    let i = kernel.global_idx.x
    let v = src[i]
";
    let wgsl = super::helpers::compile_to_wgsl(source);
    // The u32 builtin is coerced to the i32 destination local so naga accepts
    // the assignment into the kernel's `Int`-typed index variable.
    assert!(
        wgsl.contains("i32(_global_id.x)"),
        "expected global_invocation_id coerced to i32, got:\n{}",
        wgsl
    );
    assert_gpu_wgsl_valid(source);
}

/// Per-(scalar, op-kind) coverage grid for the WGSL backend.
///
/// For every Miri primitive that today round-trips into a WGSL storage buffer
/// element width, there is at least one `forall` kernel exercising the
/// scalar against a representative arithmetic op. For every primitive the
/// backend cannot represent today (bool buffers, heap-only types), there is
/// an `assert_compiler_error` proving the diagnostic fires before MIR
/// lowering — not as a naga validation failure on emitted shader source.
mod types {
    use super::super::utils::assert_compiler_error;
    use super::assert_gpu_wgsl_valid;

    /// An `f16` storage buffer emits an `enable f16;` directive (required before
    /// any other WGSL global declaration) and binds the buffer as `array<f16>`.
    /// `f16` is GPU-only and has no literal syntax, so the buffer is built with
    /// the sized `Array<f16, N>()` constructor.
    #[test]
    fn f16_kernel_emits_enable_directive_and_storage_type() {
        let wgsl = super::super::helpers::compile_to_wgsl(
            "
use system.gpu
use system.collections.array

fn main()
    gpu let a = Array<f16, 4>()
    gpu let b = Array<f16, 4>()
    gpu var dst = Array<f16, 4>()
    gpu forall i in 0..4
        dst[i] = a[i] + b[i]
",
        );
        assert!(
            wgsl.starts_with("enable f16;"),
            "f16 kernel must begin with the `enable f16;` directive, got:\n{}",
            wgsl
        );
        assert!(
            wgsl.contains("array<f16>"),
            "f16 buffer must bind as `array<f16>`, got:\n{}",
            wgsl
        );
    }

    /// `f16` carries no literal syntax, so a cast is the only way to turn a
    /// number into one. Casting in and back out must be admitted and must emit
    /// the `enable f16;` directive the narrowed value requires.
    #[test]
    fn casting_through_f16_emits_naga_valid_wgsl() {
        let source = "
use system.gpu
use system.collections.array

fn main()
    gpu let src = [1.5, 2.5, 3.5, 4.5]
    gpu var dst = Array<f16, 4>()
    gpu forall i in 0..4
        dst[i] = src[i] as f16
";
        assert_gpu_wgsl_valid(source);
        let wgsl = super::super::helpers::compile_to_wgsl(source);
        assert!(
            wgsl.starts_with("enable f16;"),
            "a kernel casting to f16 must begin with the `enable f16;` directive, got:\n{}",
            wgsl
        );
    }

    /// The reverse direction: an `f16` buffer read back out through a cast to a
    /// wider float.
    #[test]
    fn casting_out_of_f16_emits_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array

fn main()
    gpu let src = Array<f16, 4>()
    gpu var dst = [0.0, 0.0, 0.0, 0.0]
    gpu forall i in 0..4
        dst[i] = src[i] as f32
",
        );
    }

    #[test]
    fn f16_buffer_add_emits_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array

fn main()
    gpu let a = Array<f16, 4>()
    gpu let b = Array<f16, 4>()
    gpu var dst = Array<f16, 4>()
    gpu forall i in 0..4
        dst[i] = a[i] + b[i]
",
        );
    }

    #[test]
    fn f16_buffer_mul_emits_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array

fn main()
    gpu let a = Array<f16, 4>()
    gpu let b = Array<f16, 4>()
    gpu var dst = Array<f16, 4>()
    gpu forall i in 0..4
        dst[i] = a[i] * b[i]
",
        );
    }

    /// Fused multiply-add over three `f16` buffers — exercises a two-operator
    /// `f16` expression tree, the densest arithmetic shape in the per-op grid.
    #[test]
    fn f16_buffer_madd_emits_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array

fn main()
    gpu let a = Array<f16, 4>()
    gpu let b = Array<f16, 4>()
    gpu let c = Array<f16, 4>()
    gpu var dst = Array<f16, 4>()
    gpu forall i in 0..4
        dst[i] = a[i] * b[i] + c[i]
",
        );
    }

    /// A bare float literal defaults to `f32`, but multiplying an `f16` buffer
    /// element by one narrows the literal to `f16` so the kernel stays within a
    /// single scalar width. The emitted shader must be naga-valid.
    #[test]
    fn f16_buffer_scaled_by_float_literal_emits_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array

fn main()
    gpu let a = Array<f16, 4>()
    gpu var dst = Array<f16, 4>()
    gpu forall i in 0..4
        dst[i] = a[i] * 2.0
",
        );
    }

    /// The narrowed literal renders with the WGSL `f16` suffix (`2.0h`), not a
    /// bare `f32` literal — otherwise naga would reject the `f16 * f32` mix.
    #[test]
    fn f16_float_literal_renders_with_f16_suffix() {
        let wgsl = super::super::helpers::compile_to_wgsl(
            "
use system.gpu
use system.collections.array

fn main()
    gpu let a = Array<f16, 4>()
    gpu var dst = Array<f16, 4>()
    gpu forall i in 0..4
        dst[i] = a[i] * 2.0
",
        );
        assert!(
            wgsl.contains("2.0h"),
            "f16 * float-literal must emit an f16-suffixed literal, got:\n{}",
            wgsl
        );
    }

    /// Narrowing is symmetric: the literal narrows whether it is the left or the
    /// right operand (`2.0 * a[i]` as well as `a[i] * 2.0`).
    #[test]
    fn f16_float_literal_on_left_narrows() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array

fn main()
    gpu let a = Array<f16, 4>()
    gpu var dst = Array<f16, 4>()
    gpu forall i in 0..4
        dst[i] = 2.0 * a[i]
",
        );
    }

    /// A unary-negated float literal (`-2.0`) still narrows to `f16` through the
    /// unary wrapper, rendering the `f16` suffix on the literal.
    #[test]
    fn f16_negated_float_literal_narrows() {
        let wgsl = super::super::helpers::compile_to_wgsl(
            "
use system.gpu
use system.collections.array

fn main()
    gpu let a = Array<f16, 4>()
    gpu var dst = Array<f16, 4>()
    gpu forall i in 0..4
        dst[i] = a[i] * -2.0
",
        );
        assert!(
            wgsl.contains("2.0h"),
            "negated f16 float-literal must emit an f16-suffixed literal, got:\n{}",
            wgsl
        );
    }

    /// The narrowing is literal-only: a genuine `f32` buffer element against an
    /// `f16` element is a scalar-width mismatch and must be rejected, not
    /// silently narrowed (which would lose precision on a runtime value).
    #[test]
    fn f16_times_f32_buffer_is_rejected() {
        assert_compiler_error(
            "
use system.gpu
use system.collections.array

fn main()
    gpu let a = Array<f16, 4>()
    gpu let b = Array<f32, 4>()
    gpu var dst = Array<f16, 4>()
    gpu forall i in 0..4
        dst[i] = a[i] * b[i]
",
            "cannot assign f32 to f16",
        );
    }

    /// `f16` has no host (Cranelift) representation, so a plain host `let`
    /// carrying it — here a host `Array<f16, 4>` — is rejected at the type
    /// checker rather than reaching CPU codegen.
    #[test]
    fn f16_on_host_path_is_rejected() {
        assert_compiler_error(
            "
use system.collections.array

fn main()
    let a = Array<f16, 4>()
    let _ = a
",
            "GPU-only type",
        );
    }

    #[test]
    fn int_buffer_mul_emits_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array

fn main()
    gpu let src = [1, 2, 3, 4]
    gpu var dst = [0, 0, 0, 0]
    gpu forall i in 0..4
        dst[i] = src[i] * 7
",
        );
    }

    #[test]
    fn int_buffer_sub_emits_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array

fn main()
    gpu let a = [100, 200, 300, 400]
    gpu let b = [1, 2, 3, 4]
    gpu var dst = [0, 0, 0, 0]
    gpu forall i in 0..4
        dst[i] = a[i] - b[i]
",
        );
    }

    /// i64 div/mod: operands are narrowed to i32 for the op then widened back.
    /// This works around naga MSL's "select is ambiguous" error on Metal.
    #[test]
    fn int_buffer_div_emits_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array

fn main()
    gpu let a = [0, 1, 2, 3, 4]
    gpu var dst = [0, 0, 0, 0, 0]
    gpu forall i in 0..5
        dst[i] = a[i] / 2
",
        );
    }

    #[test]
    fn int_buffer_rem_emits_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array

fn main()
    gpu let a = [0, 1, 2, 3, 4]
    gpu var dst = [0, 0, 0, 0, 0]
    gpu forall i in 0..5
        dst[i] = a[i] % 3
",
        );
    }

    #[test]
    fn f32_buffer_mul_emits_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array

fn main()
    gpu let a = [1.0, 2.0, 3.0, 4.0]
    gpu var dst = [0.0, 0.0, 0.0, 0.0]
    gpu forall i in 0..4
        dst[i] = a[i] * 2.5
",
        );
    }

    /// f64 literals (don't round-trip in f32) bind storage buffers as
    /// `array<f64>`. WGSL has no `enable` extension for 64-bit scalars —
    /// naga gates `f64` through validator `Capabilities::FLOAT64` and the
    /// device gates it through `Features::SHADER_F64`, so the shader source
    /// carries no directive. naga still rejects the kernel if the storage
    /// elements disagree on width.
    #[test]
    fn f64_buffer_add_emits_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array

fn main()
    gpu let a = [3.141592653589793, 2.718281828459045, 1.4142135623730951, 0.5772156649015329]
    gpu let b = [3.141592653589793, 2.718281828459045, 1.4142135623730951, 0.5772156649015329]
    gpu var dst = [3.141592653589793, 2.718281828459045, 1.4142135623730951, 0.5772156649015329]
    gpu forall i in 0..4
        dst[i] = a[i] + b[i]
",
        );
    }

    /// A kernel calling a helper computes in `f32`, and an `f64` buffer it
    /// binds keeps the element type the host lays it out at.
    #[test]
    fn a_kernel_calling_a_helper_keeps_its_f64_buffer() {
        let source = "
use system.gpu
use system.collections.array

fn twice(x f32) f32
    x * 2.0

fn main()
    gpu let a [f64; 4] = [1.5, 2.5, 3.5, 4.5]
    gpu var dst = Array<f32, 4>()
    gpu forall i in 0..4
        dst[i] = twice(a[i] as f32)
";
        let wgsl = super::compile_to_wgsl(source);
        assert!(wgsl.contains("array<f64>"), "{wgsl}");
        assert_gpu_wgsl_valid(source);
    }

    /// WGSL forbids `bool` in `var<storage>` bindings, so a captured
    /// `[true, false, ...]` array is rejected with a single source-cited
    /// diagnostic before MIR lowering.
    #[test]
    fn bool_storage_buffer_is_rejected_before_mir() {
        assert_compiler_error(
            "
use system.gpu
use system.collections.array

gpu var flags = [true, false, true, false]
gpu forall i in 0..4
    flags[i] = not flags[i]
",
            "not a valid WGSL storage-buffer element",
        );
    }

    /// String buffers have no storage layout on the device. Rejection
    /// reaches the user as the same buffer-element diagnostic class so
    /// the failure surface is uniform across non-mappable scalars.
    #[test]
    fn string_storage_buffer_is_rejected_before_mir() {
        assert_compiler_error(
            "
use system.gpu
use system.collections.array

gpu var labels = [\"a\", \"b\", \"c\", \"d\"]
gpu forall i in 0..4
    let _ = labels[i]
",
            "not a valid WGSL storage-buffer element",
        );
    }
}

mod loops {
    use super::assert_gpu_wgsl_valid;

    /// A counted inner for-loop inside the kernel body. The kernel accumulates
    /// a partial sum over a small region (4 elements) of a larger array using
    /// an inner loop. This exercises loop structurization and tests that the
    /// inner loop's induction variable (j) is correctly cast when indexing.
    #[test]
    fn inner_for_loop_reduction_emits_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array

fn main()
    gpu let a = [1, 2, 3, 4, 5, 6, 7, 8]
    gpu var dst = [0, 0]
    gpu forall i in 0..2
        var s = 0
        for j in 0..4
            s = s + a[i * 4 + j]
        dst[i] = s
",
        );
    }

    /// A while loop inside the kernel body. Tests that while-loop structurization
    /// emits naga-valid WGSL.
    #[test]
    fn while_loop_inside_kernel_emits_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array

fn main()
    gpu let a = [1, 2, 3, 4, 5, 6, 7, 8]
    gpu var dst = [0, 0, 0, 0]
    gpu forall i in 0..4
        var j = 0
        while j < 2
            dst[i] = dst[i] + a[i * 2 + j]
            j = j + 1
",
        );
    }

    /// A break statement inside an inner loop. Tests that break inside a
    /// counted loop correctly maps to WGSL break.
    #[test]
    fn inner_loop_with_break_emits_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array

fn main()
    gpu let a = [1, 2, 3, 4]
    gpu var dst = [0, 0, 0, 0]
    gpu forall i in 0..4
        var j = 0
        for j in 0..4
            dst[i] = a[i]
            break
",
        );
    }

    /// A continue statement inside an inner for loop. Tests that continue
    /// inside a counted loop correctly skips to the increment.
    #[test]
    fn inner_for_loop_with_continue_emits_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array

fn main()
    gpu let a = [1, 2, 3, 4, 5, 6, 7, 8]
    gpu var dst = [0, 0]
    gpu forall i in 0..2
        var s = 0
        for j in 0..4
            if j == 1
                continue
            s = s + a[i * 4 + j]
        dst[i] = s
",
        );
    }

    /// A nested loop: loop inside a loop. Tests that break/continue are
    /// correctly scoped to the innermost loop.
    #[test]
    fn nested_loops_inside_kernel_emit_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array

fn main()
    gpu let a = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]
    gpu var dst = [0, 0]
    gpu forall i in 0..2
        var s = 0
        for j in 0..2
            for k in 0..3
                s = s + a[i * 6 + j * 3 + k]
        dst[i] = s
",
        );
    }

    /// An if statement inside a loop inside the kernel body. Tests that if
    /// and loop control flow composes correctly.
    #[test]
    fn if_inside_loop_inside_kernel_emits_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array

fn main()
    gpu let a = [1, 2, 3, 4]
    gpu var dst = [0, 0, 0, 0]
    gpu forall i in 0..4
        var s = 0
        for j in 0..2
            if j == 0
                s = s + a[i]
        dst[i] = s
",
        );
    }

    /// An early return statement inside a loop inside the kernel body.
    /// Tests that return inside a loop terminates the entry point correctly.
    #[test]
    fn return_inside_loop_emits_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array

fn main()
    gpu let a = [1, 2, 3, 4]
    gpu var dst = [0, 0, 0, 0]
    gpu forall i in 0..4
        for j in 0..2
            dst[i] = a[i]
            return
",
        );
    }
}

mod math_intrinsics {
    use super::super::device::assert_gpu_runs_with_output;
    use super::super::utils::assert_compiler_error;
    use super::assert_gpu_wgsl_valid;

    /// GPU math-intrinsic scalar width.
    /// A math intrinsic (sqrt) inside an f32 kernel must produce an f32 result,
    /// not an f64 result that gets width-cast before storing into the f32 buffer.
    /// This test checks both WGSL validity (no f64/f32 mismatch) and value correctness.
    #[test]
    #[cfg_attr(
        not(feature = "gpu_hardware"),
        ignore = "requires a real GPU; runs on the macos-14 hardware job"
    )]
    fn sqrt_f32_buffer_width_correct() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array
use system.math

fn main()
    gpu let a = [1.0, 4.0, 9.0, 16.0]
    gpu var dst = [0.0, 0.0, 0.0, 0.0]
    gpu forall i in 0..4
        dst[i] = sqrt(a[i])
",
        );
        // Value correctness: sqrt of perfect squares.
        assert_gpu_runs_with_output(
            "
use system.gpu
use system.collections.array
use system.math

fn main()
    gpu let a = [1.0, 4.0, 9.0, 16.0]
    gpu var dst = [0.0, 0.0, 0.0, 0.0]
    gpu forall i in 0..4
        dst[i] = sqrt(a[i])
    let result = dst
    println(f'{result[0]} {result[1]} {result[2]} {result[3]}')
",
            "1.0 2.0 3.0 4.0",
        );
    }

    /// Math intrinsic with f64 buffers (high-precision floats that don't
    /// round-trip in f32).
    #[test]
    fn sqrt_f64_buffer_width_correct() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array
use system.math

fn main()
    gpu let a = [1.4142135623730951, 3.7416573867739413, 5.744562646538029, 7.745966692414834]
    gpu var dst = [1.4142135623730951, 3.7416573867739413, 5.744562646538029, 7.745966692414834]
    gpu forall i in 0..4
        dst[i] = sqrt(a[i])
",
        );
    }

    /// Another math intrinsic: sin(x) on f32 buffers.
    #[test]
    fn sin_f32_buffer_width_correct() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array
use system.math

fn main()
    gpu let a = [0.0, 1.0, 2.0, 3.0]
    gpu var dst = [0.0, 0.0, 0.0, 0.0]
    gpu forall i in 0..4
        dst[i] = sin(a[i])
",
        );
    }

    /// Unary: tanh(x) on f32 buffers.
    #[test]
    fn tanh_f32_emits_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array
use system.math

fn main()
    gpu let a = [0.0, 1.0, 2.0, 3.0]
    gpu var dst = [0.0, 0.0, 0.0, 0.0]
    gpu forall i in 0..4
        dst[i] = tanh(a[i])
",
        );
    }

    #[test]
    #[cfg_attr(
        not(feature = "gpu_hardware"),
        ignore = "requires a real GPU; runs on the macos-14 hardware job"
    )]
    fn tanh_f32_value_correct() {
        assert_gpu_runs_with_output(
            "
use system.gpu
use system.collections.array
use system.math

fn main()
    gpu let a = [0.0]
    gpu var dst = [0.0]
    gpu forall i in 0..1
        dst[i] = tanh(a[i])
    let result = dst
    println(f'{result[0]}')
",
            "0.0",
        );
    }

    /// Unary: exp2(x) on f32 buffers.
    #[test]
    fn exp2_f32_emits_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array
use system.math

fn main()
    gpu let a = [0.0, 1.0, 2.0, 3.0]
    gpu var dst = [0.0, 0.0, 0.0, 0.0]
    gpu forall i in 0..4
        dst[i] = exp2(a[i])
",
        );
    }

    #[test]
    #[cfg_attr(
        not(feature = "gpu_hardware"),
        ignore = "requires a real GPU; runs on the macos-14 hardware job"
    )]
    fn exp2_f32_value_correct() {
        assert_gpu_runs_with_output(
            "
use system.gpu
use system.collections.array
use system.math

fn main()
    gpu let a = [3.0]
    gpu var dst = [0.0]
    gpu forall i in 0..1
        dst[i] = exp2(a[i])
    let result = dst
    println(f'{result[0]}')
",
            "8.0",
        );
    }

    /// Unary: log2(x) on f32 buffers.
    #[test]
    fn log2_f32_emits_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array
use system.math

fn main()
    gpu let a = [1.0, 2.0, 4.0, 8.0]
    gpu var dst = [0.0, 0.0, 0.0, 0.0]
    gpu forall i in 0..4
        dst[i] = log2(a[i])
",
        );
    }

    #[test]
    #[cfg_attr(
        not(feature = "gpu_hardware"),
        ignore = "requires a real GPU; runs on the macos-14 hardware job"
    )]
    fn log2_f32_value_correct() {
        assert_gpu_runs_with_output(
            "
use system.gpu
use system.collections.array
use system.math

fn main()
    gpu let a = [8.0]
    gpu var dst = [0.0]
    gpu forall i in 0..1
        dst[i] = log2(a[i])
    let result = dst
    println(f'{result[0]}')
",
            "3.0",
        );
    }

    /// Nested unary intrinsic: `log2(log2(x))` on an f32 buffer. The inner
    /// call's result type must narrow to f32 inside the kernel so the outer
    /// call sees an f32 argument; otherwise the outer result stays f64 and the
    /// store into the f32 `dst` is a width mismatch naga rejects.
    #[test]
    fn nested_log2_f32_stays_f32() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array
use system.math

fn main()
    gpu let a = [2.0, 4.0, 16.0]
    gpu var dst = [0.0, 0.0, 0.0]
    gpu forall i in 0..3
        dst[i] = log2(log2(a[i]))
",
        );
    }

    #[test]
    #[cfg_attr(
        not(feature = "gpu_hardware"),
        ignore = "requires a real GPU; runs on the macos-14 hardware job"
    )]
    fn nested_log2_f32_value_correct() {
        assert_gpu_runs_with_output(
            "
use system.gpu
use system.collections.array
use system.math

fn main()
    gpu let a = [16.0]
    gpu var dst = [0.0]
    gpu forall i in 0..1
        dst[i] = log2(log2(a[i]))
    let result = dst
    println(f'{result[0]}')
",
            "2.0",
        );
    }

    /// Composed intrinsic: `clamp(sqrt(x), 0.0, 1.0)` on an f32 buffer. The
    /// inner `sqrt` must narrow to f32 so the outer `clamp` carries an f32
    /// witness and its result stays f32.
    #[test]
    fn clamp_of_sqrt_f32_stays_f32() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array
use system.math

fn main()
    gpu let a = [0.25, 4.0, 16.0]
    gpu var dst = [0.0, 0.0, 0.0]
    gpu forall i in 0..3
        dst[i] = clamp(sqrt(a[i]), 0.0, 1.0)
",
        );
    }

    /// Unary: fract(x) on f32 buffers.
    #[test]
    fn fract_f32_emits_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array
use system.math

fn main()
    gpu let a = [0.0, 1.5, 2.25, 3.75]
    gpu var dst = [0.0, 0.0, 0.0, 0.0]
    gpu forall i in 0..4
        dst[i] = fract(a[i])
",
        );
    }

    #[test]
    #[cfg_attr(
        not(feature = "gpu_hardware"),
        ignore = "requires a real GPU; runs on the macos-14 hardware job"
    )]
    fn fract_f32_value_correct() {
        assert_gpu_runs_with_output(
            "
use system.gpu
use system.collections.array
use system.math

fn main()
    gpu let a = [2.25]
    gpu var dst = [0.0]
    gpu forall i in 0..1
        dst[i] = fract(a[i])
    let result = dst
    println(f'{result[0]}')
",
            "0.25",
        );
    }

    /// Unary: sign(x) on f32 buffers.
    #[test]
    fn sign_f32_emits_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array
use system.math

fn main()
    gpu let a = [-3.0, 0.0, 2.0]
    gpu var dst = [0.0, 0.0, 0.0]
    gpu forall i in 0..3
        dst[i] = sign(a[i])
",
        );
    }

    #[test]
    #[cfg_attr(
        not(feature = "gpu_hardware"),
        ignore = "requires a real GPU; runs on the macos-14 hardware job"
    )]
    fn sign_f32_value_correct() {
        assert_gpu_runs_with_output(
            "
use system.gpu
use system.collections.array
use system.math

fn main()
    gpu let a = [-3.0, 0.0, 2.0]
    gpu var dst = [0.0, 0.0, 0.0]
    gpu forall i in 0..3
        dst[i] = sign(a[i])
    let result = dst
    println(f'{result[0]} {result[1]} {result[2]}')
",
            "-1.0 0.0 1.0",
        );
    }

    /// Binary: atan2(y, x) on f32 buffers.
    #[test]
    fn atan2_f32_emits_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array
use system.math

fn main()
    gpu let a = [1.0, 0.0, 1.0]
    gpu let b = [1.0, 1.0, 0.0]
    gpu var dst = [0.0, 0.0, 0.0]
    gpu forall i in 0..3
        dst[i] = atan2(a[i], b[i])
",
        );
    }

    #[test]
    #[cfg_attr(
        not(feature = "gpu_hardware"),
        ignore = "requires a real GPU; runs on the macos-14 hardware job"
    )]
    fn atan2_f32_value_correct() {
        assert_gpu_runs_with_output(
            "
use system.gpu
use system.collections.array
use system.math

fn main()
    gpu let a = [1.0]
    gpu let b = [1.0]
    gpu var dst = [0.0]
    gpu forall i in 0..1
        dst[i] = atan2(a[i], b[i])
    let result = dst
    println(f'{result[0]}')
",
            "0.7853981",
        );
    }

    /// Binary: step(edge, x) on f32 buffers.
    #[test]
    fn step_f32_emits_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array
use system.math

fn main()
    gpu let a = [0.5, 0.5]
    gpu let b = [0.3, 0.7]
    gpu var dst = [0.0, 0.0]
    gpu forall i in 0..2
        dst[i] = step(a[i], b[i])
",
        );
    }

    #[test]
    #[cfg_attr(
        not(feature = "gpu_hardware"),
        ignore = "requires a real GPU; runs on the macos-14 hardware job"
    )]
    fn step_f32_value_correct() {
        assert_gpu_runs_with_output(
            "
use system.gpu
use system.collections.array
use system.math

fn main()
    gpu let edge = [0.5]
    gpu let x = [0.3, 0.7]
    gpu var dst = [0.0, 0.0]
    gpu forall i in 0..2
        dst[i] = step(edge[0], x[i])
    let result = dst
    println(f'{result[0]} {result[1]}')
",
            "0.0 1.0",
        );
    }

    /// Ternary: clamp(x, lo, hi) on f32 buffers.
    #[test]
    fn clamp_f32_emits_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array
use system.math

fn main()
    gpu let a = [-1.0, 0.5, 5.0]
    gpu var dst = [0.0, 0.0, 0.0]
    gpu forall i in 0..3
        dst[i] = clamp(a[i], 0.0, 1.0)
",
        );
    }

    #[test]
    #[cfg_attr(
        not(feature = "gpu_hardware"),
        ignore = "requires a real GPU; runs on the macos-14 hardware job"
    )]
    fn clamp_f32_value_correct() {
        assert_gpu_runs_with_output(
            "
use system.gpu
use system.collections.array
use system.math

fn main()
    gpu let a = [-1.0, 0.5, 5.0]
    gpu var dst = [0.0, 0.0, 0.0]
    gpu forall i in 0..3
        dst[i] = clamp(a[i], 0.0, 1.0)
    let result = dst
    println(f'{result[0]} {result[1]} {result[2]}')
",
            "0.0 0.5 1.0",
        );
    }

    /// Ternary: mix(a, b, t) on f32 buffers.
    #[test]
    fn mix_f32_emits_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array
use system.math

fn main()
    gpu let a = [0.0, 0.0, 10.0]
    gpu let b = [10.0, 10.0, 20.0]
    gpu let t = [0.25, 0.5, 0.75]
    gpu var dst = [0.0, 0.0, 0.0]
    gpu forall i in 0..3
        dst[i] = mix(a[i], b[i], t[i])
",
        );
    }

    #[test]
    #[cfg_attr(
        not(feature = "gpu_hardware"),
        ignore = "requires a real GPU; runs on the macos-14 hardware job"
    )]
    fn mix_f32_value_correct() {
        assert_gpu_runs_with_output(
            "
use system.gpu
use system.collections.array
use system.math

fn main()
    gpu let a = [0.0]
    gpu let b = [10.0]
    gpu var dst = [0.0]
    gpu forall i in 0..1
        dst[i] = mix(a[i], b[i], 0.25)
    let result = dst
    println(f'{result[0]}')
",
            "2.5",
        );
    }

    /// Ternary: smoothstep(low, high, x) on f32 buffers.
    #[test]
    fn smoothstep_f32_emits_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array
use system.math

fn main()
    gpu let a = [0.2, 0.5, 0.8]
    gpu var dst = [0.0, 0.0, 0.0]
    gpu forall i in 0..3
        dst[i] = smoothstep(0.0, 1.0, a[i])
",
        );
    }

    #[test]
    #[cfg_attr(
        not(feature = "gpu_hardware"),
        ignore = "requires a real GPU; runs on the macos-14 hardware job"
    )]
    fn smoothstep_f32_value_correct() {
        assert_gpu_runs_with_output(
            "
use system.gpu
use system.collections.array
use system.math

fn main()
    gpu let a = [0.5]
    gpu var dst = [0.0]
    gpu forall i in 0..1
        dst[i] = smoothstep(0.0, 1.0, a[i])
    let result = dst
    println(f'{result[0]}')
",
            "0.5",
        );
    }

    /// Generalized width-narrowing: ternary clamp into f32 buffer.
    #[test]
    fn clamp_f32_width_generalized() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array
use system.math

fn main()
    gpu let src = [0.0, 0.5, 1.0]
    gpu var dst = [0.0, 0.0, 0.0]
    gpu forall i in 0..3
        dst[i] = clamp(src[i], 0.0, 1.0)
",
        );
    }

    /// Error: clamp with wrong arity (2 args instead of 3).
    #[test]
    fn clamp_wrong_arity_compile_error() {
        assert_compiler_error(
            "
use system.gpu
use system.collections.array
use system.math

fn main()
    gpu let a = [0.5]
    gpu var dst = [0.0]
    gpu forall i in 0..1
        dst[i] = clamp(a[i], 0.5)
",
            "argument",
        );
    }
}

mod multi_if {
    use super::super::helpers::compile_to_wgsl;
    use super::assert_gpu_wgsl_valid;

    /// Sequential if chains with scope handling.
    /// Tests that the structurizer properly handles local variable declarations
    /// across sequential if statements. This exercises the case where multiple
    /// sequential ifs need to see the same function-scope vars.
    #[test]
    fn sequential_ifs_with_local_accumulation_emit_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array

fn main()
    gpu let a = [1, 2, 3, 4]
    gpu let b = [10, 20, 30, 40]
    gpu var dst = [0, 0, 0, 0]
    gpu forall i in 0..4
        var sum = 0
        if a[i] > 0
            sum = sum + a[i]
        if b[i] > 15
            sum = sum + b[i]
        dst[i] = sum
",
        );
    }

    /// Nested if statements with local vars. This ensures the structurizer
    /// does not try to redeclare locals inside nested if bodies.
    #[test]
    fn nested_ifs_with_local_vars_emit_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array

fn main()
    gpu let a = [1, 2, 3, 4]
    gpu let b = [10, 20, 30, 40]
    gpu var dst = [0, 0, 0, 0]
    gpu forall i in 0..4
        var sum = 0
        var count = 0
        if a[i] > 1
            sum = sum + a[i]
            count = count + 1
            if b[i] < 30
                sum = sum + b[i]
                count = count + 1
        dst[i] = sum
",
        );
    }

    /// If-else statement inside a kernel body. Tests that the structurizer
    /// properly emits the else clause when needed.
    #[test]
    fn if_else_with_accumulation_emit_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array

fn main()
    gpu let a = [1, 2, 3, 4]
    gpu var dst = [0, 0, 0, 0]
    gpu forall i in 0..4
        var result = 0
        if a[i] > 2
            result = 1
        else
            result = 0
        dst[i] = result
",
        );
    }

    /// Plain if (no else) with trailing code. The trailing code must NOT
    /// be nested inside the if block. This is the core bug test: it proves
    /// the bug exists by checking WGSL structure.
    #[test]
    fn plain_if_with_trailing_code_emits_naga_valid_wgsl() {
        let wgsl = compile_to_wgsl(
            "
use system.gpu
use system.collections.array

fn main()
    gpu let a = [1, 2, 3, 4]
    gpu var dst = [0, 0, 0, 0]
    gpu forall i in 0..4
        var sum = 0
        if a[i] > 2
            sum = sum + 100
        dst[i] = sum + a[i]
",
        );

        // First: naga must validate (smoke test).
        let module = naga::front::wgsl::parse_str(&wgsl).unwrap_or_else(|err| {
            panic!(
                "naga parse failed: {}\nWGSL:\n{}",
                err.emit_to_string(&wgsl),
                wgsl
            )
        });
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        );
        validator
            .validate(&module)
            .unwrap_or_else(|err| panic!("naga validate failed: {:?}\nWGSL:\n{}", err, wgsl));

        // CORE: the trailing `dst[i] = ...` store must land AFTER the inner
        // if's closing brace, i.e. at function scope, not nested inside the if.
        // Find the SECOND if statement (the inner data-conditional, skipping the outer
        // bounds-check if), find its matching closing brace, then assert the trailing
        // store appears after that brace at the SAME indentation level (i.e. right after
        // the else clause closes).
        let mut if_positions = vec![];
        let mut search_start = 0;
        while let Some(pos) = wgsl[search_start..].find("if (") {
            if_positions.push(search_start + pos);
            search_start = search_start + pos + 1;
        }
        let if_start = if_positions
            .get(1)
            .copied()
            .expect("should have at least two if statements (bounds-check and inner condition)");

        // Balance braces starting from the opening brace after "if ("
        let mut brace_depth = 0;
        let mut if_end = if_start;
        let mut found_open = false;
        for (i, ch) in wgsl[if_start..].char_indices() {
            if ch == '{' {
                found_open = true;
                brace_depth += 1;
            } else if ch == '}' {
                brace_depth -= 1;
                if found_open && brace_depth == 0 {
                    if_end = if_start + i;
                    break;
                }
            }
        }

        // Find the dst assignment position (could be multiple; we want the one after
        // the inner if closes).
        let dst_assign = wgsl[if_end..]
            .find("dst[")
            .expect("should have dst[...] assignment after inner if");
        let dst_assign = if_end + dst_assign;

        assert!(
            dst_assign > if_end,
            "WGSL structure bug: dst[i32] assignment at pos {} should be AFTER the inner if block's closing brace at pos {} (not nested inside). WGSL:\n{}",
            dst_assign, if_end, wgsl
        );
    }

    /// Sequential ifs with trailing code. Both ifs should close before
    /// the final store. This is a smoke test verifying naga accepts the
    /// complex control flow structure.
    #[test]
    fn sequential_ifs_with_trailing_code_emits_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array

fn main()
    gpu let a = [1, 2, 3, 4]
    gpu var dst = [0, 0, 0, 0]
    gpu forall i in 0..4
        var sum = 0
        if a[i] > 2
            sum = sum + 10
        if a[i] < 3
            sum = sum + 20
        dst[i] = sum
",
        );
    }

    /// Nested ifs with trailing code. This verifies that naga accepts
    /// the nested control flow.
    #[test]
    fn nested_ifs_with_trailing_code_emits_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array

fn main()
    gpu let a = [1, 2, 3, 4]
    gpu let b = [10, 20, 30, 40]
    gpu var dst = [0, 0, 0, 0]
    gpu forall i in 0..4
        var sum = 0
        if a[i] > 1
            sum = sum + a[i]
            if b[i] > 15
                sum = sum + 100
        dst[i] = sum
",
        );
    }

    /// If-else with trailing code. This verifies the if-else path
    /// alongside plain-if path.
    #[test]
    fn if_else_with_trailing_code_emits_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array

fn main()
    gpu let a = [1, 2, 3, 4]
    gpu var dst = [0, 0, 0, 0]
    gpu forall i in 0..4
        var sum = 0
        if a[i] > 2
            sum = sum + 10
        else
            sum = sum + 5
        dst[i] = sum + 1
",
        );
    }
}

/// Short-circuit `or` in a kernel body. The `or` operator lowers to a
/// `SwitchInt` whose single target carries the `false` discriminant (jump to
/// the rhs when the lhs is false); the structurizer must accept that shape by
/// negating the condition, mirroring the `true`-target `and` path.
mod short_circuit_or {
    use super::assert_gpu_wgsl_valid;

    /// `or` as a plain `if` condition. Either operand true → the body runs.
    #[test]
    fn or_in_if_condition_emits_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array

fn main()
    gpu let a = [1, 2, 3, 4]
    gpu let b = [10, 20, 30, 40]
    gpu var dst = [0, 0, 0, 0]
    gpu forall i in 0..4
        var sum = 0
        if a[i] > 2 or b[i] > 15
            sum = sum + 100
        dst[i] = sum
",
        );
    }

    /// `or` inside a ternary condition.
    #[test]
    fn or_in_ternary_condition_emits_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array

fn main()
    gpu let a = [1, 2, 3, 4]
    gpu let b = [10, 20, 30, 40]
    gpu var dst = [0, 0, 0, 0]
    gpu forall i in 0..4
        dst[i] = 1 if a[i] > 2 or b[i] > 15 else 0
",
        );
    }

    /// Chained `or` (three operands) must also structurize.
    #[test]
    fn chained_or_emits_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array

fn main()
    gpu let a = [1, 2, 3, 4]
    gpu var dst = [0, 0, 0, 0]
    gpu forall i in 0..4
        var sum = 0
        if a[i] == 1 or a[i] == 2 or a[i] == 4
            sum = sum + 100
        dst[i] = sum
",
        );
    }
}

mod gpu_for_2d {
    use super::super::utils::assert_compiler_error;
    use super::assert_gpu_wgsl_valid;

    /// Basic 2D gpu forall with literal bounds (4x3 grid).
    /// Emits WGSL with @workgroup_size(16, 16, 1), uses _local_id.y and _workgroup_id.y,
    /// and has the 2D bounds guard.
    #[test]
    fn gpu_for_2d_literal_bounds_emits_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array

fn main()
    gpu var dst = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
    gpu forall x, y in 0..4, 0..3
        dst[y * 4 + x] = x + y
",
        );
    }

    /// 2D gpu forall with larger bounds (32x32 grid).
    #[test]
    fn gpu_for_2d_large_bounds_emits_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array

fn main()
    gpu var dst = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
    gpu forall x, y in 0..32, 0..32
        dst[y * 32 + x] = x + y
",
        );
    }

    /// 2D gpu forall with runtime bounds compiles and emits valid WGSL.
    #[test]
    fn gpu_for_2d_runtime_bounds_emits_naga_valid_wgsl() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array

fn main()
    let w = 4
    let h = 3
    gpu var dst = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
    gpu forall x, y in 0..w, 0..h
        dst[y * 4 + x] = x + y
",
        );
    }

    /// Reject >2 loop variables.
    #[test]
    fn gpu_for_4d_is_rejected() {
        assert_compiler_error(
            "
use system.gpu
use system.collections.array

fn main()
    gpu var dst = [0]
    gpu forall x, y, z, w in (0..2, 0..2, 0..2, 0..2)
        dst[0] = 0
",
            "Expected at most 3 loop variables, but found 4 variables",
        );
    }

    /// Reject 2 vars with a single range.
    #[test]
    fn gpu_for_2d_missing_second_range_is_rejected() {
        assert_compiler_error(
            "
use system.gpu
use system.collections.array

fn main()
    gpu var dst = [0, 0, 0, 0]
    gpu forall x, y in 0..4
        dst[0] = 0
",
            "2D forall requires 2 comma-separated ranges",
        );
    }
}

/// Browser-portability tests: ensure no i64 literals or i64 array types
/// in WGSL output, only i32 (WebGPU/Tint has no 64-bit int support).
mod browser_portability {
    use super::super::helpers::compile_to_wgsl;

    #[test]
    fn int_buffer_emits_i32_not_i64_in_wgsl() {
        // int buffers must compile to array<i32>, not array<i64>.
        let source = "
use system.gpu
use system.collections.array

fn main()
    gpu let a = [1, 2, 3, 4]
    gpu var dst = [0, 0, 0, 0]
    gpu forall i in 0..4
        dst[i] = a[i] * 2
";
        let wgsl = compile_to_wgsl(source);

        // Verify no i64 array declarations
        assert!(
            !wgsl.contains("array<i64>"),
            "WGSL should use array<i32> for int buffers, not array<i64>. Found in:\n{}",
            wgsl
        );

        // Verify no i64 type name
        assert!(
            !wgsl.contains("i64"),
            "WGSL should contain NO i64 type keyword. Found in:\n{}",
            wgsl
        );

        // Verify no li suffix (i64 literal marker in WGSL)
        assert!(
            !wgsl.contains("li"),
            "WGSL should contain NO 'li' suffix (i64 literal). Found in:\n{}",
            wgsl
        );

        // Verify i32 is present (for array and operations)
        assert!(
            wgsl.contains("array<i32>"),
            "WGSL should contain array<i32> for int buffers. Full WGSL:\n{}",
            wgsl
        );
    }

    #[test]
    fn int_buffer_div_emits_i32_operations_in_wgsl() {
        // Div/mod on int should operate on i32 (not i64) in WGSL.
        let source = "
use system.gpu
use system.collections.array

fn main()
    gpu let a = [10, 20, 30, 40]
    gpu var dst = [0, 0, 0, 0]
    gpu forall i in 0..4
        dst[i] = a[i] / 2
";
        let wgsl = compile_to_wgsl(source);

        // No i64 anywhere
        assert!(
            !wgsl.contains("i64"),
            "Div on int buffer should not emit i64. Found in:\n{}",
            wgsl
        );

        // Array uses i32
        assert!(
            wgsl.contains("array<i32>"),
            "Div kernel should use array<i32>. Found in:\n{}",
            wgsl
        );
    }

    #[test]
    fn float_buffer_still_uses_f32_in_wgsl() {
        // f32 buffers (from floating-point literals) remain f32, unchanged.
        let source = "
use system.gpu
use system.collections.array

fn main()
    gpu let a = [1.0, 2.0, 3.0, 4.0]
    gpu var dst = [0.0, 0.0, 0.0, 0.0]
    gpu forall i in 0..4
        dst[i] = a[i] + 1.0
";
        let wgsl = compile_to_wgsl(source);

        // Should use f32, not f64
        assert!(
            wgsl.contains("array<f32>"),
            "f32 buffer should use array<f32>. Found in:\n{}",
            wgsl
        );

        assert!(
            !wgsl.contains("array<f64>"),
            "f32 buffer should NOT use array<f64>. Found in:\n{}",
            wgsl
        );
    }
}

/// Value-correctness after browser portability: int buffers round-trip
/// through device with i32 WGSL and host-side marshalling.
mod int_marshalling {
    use super::super::device::assert_gpu_runs_with_output;

    #[test]
    #[cfg_attr(
        not(feature = "gpu_hardware"),
        ignore = "requires a real GPU; runs on the macos-14 hardware job"
    )]
    fn small_int_values_round_trip_with_marshalling() {
        // Small values (< i32::MAX) should round-trip correctly.
        let source = "
use system.gpu
use system.collections.array

gpu let vals = [0, 1, 100, 1000, 10000, 100000]
gpu var result = [0, 0, 0, 0, 0, 0]
gpu forall i in 0..6
    result[i] = vals[i]
let host = result
println(f'{host[0]} {host[1]} {host[2]} {host[3]} {host[4]} {host[5]}')
";
        assert_gpu_runs_with_output(source, "0 1 100 1000 10000 100000");
    }

    #[test]
    #[cfg_attr(
        not(feature = "gpu_hardware"),
        ignore = "requires a real GPU; runs on the macos-14 hardware job"
    )]
    fn int_arithmetic_after_marshalling_is_correct() {
        // Arithmetic on marshalled values should be correct.
        let source = "
use system.gpu
use system.collections.array

gpu let a = [10, 20, 30, 40]
gpu let b = [5, 6, 7, 8]
gpu var result = [0, 0, 0, 0]
gpu forall i in 0..4
    result[i] = a[i] + b[i]
let host = result
println(f'{host[0]} {host[1]} {host[2]} {host[3]}')
";
        assert_gpu_runs_with_output(source, "15 26 37 48");
    }
}

/// `var<workgroup>` shared memory and `kernel.barrier()` — the cooperative
/// substrate. A `shared` array declares per-workgroup storage; `kernel.barrier()`
/// synchronizes the workgroup. Both lower through the real pipeline to naga-valid
/// WGSL, and a barrier under thread-divergent control flow is rejected at
/// compile time (the divergent-barrier deadlock guard).
mod shared_memory {
    use super::super::helpers::compile_to_wgsl;
    use super::super::utils::assert_compiler_error;
    use super::assert_gpu_wgsl_valid;

    /// A `shared` array becomes a module-scope `var<workgroup>` declaration with
    /// its source name and fixed extent — not a function-local `var`.
    #[test]
    fn shared_array_emits_module_scope_workgroup_var() {
        let source = "
use system.gpu
use system.collections.array

gpu fn stage(input Array<f32, 8>, dst out Array<f32, 8>)
    shared tile Array<f32, 8>
    let tx = kernel.thread_idx.x
    tile[tx] = input[tx]
    dst[tx] = tile[tx]
";
        let wgsl = compile_to_wgsl(source);
        assert!(
            wgsl.contains("var<workgroup> tile: array<f32, 8>;"),
            "expected module-scope workgroup array, got:\n{}",
            wgsl
        );
        assert!(
            !wgsl.contains("var tile:"),
            "shared array must not be a function-local var, got:\n{}",
            wgsl
        );
        assert_gpu_wgsl_valid(source);
    }

    /// `kernel.barrier()` emits the WGSL `workgroupBarrier()` synchronization
    /// statement, with no assignment into a throwaway temp.
    #[test]
    fn kernel_barrier_emits_workgroup_barrier() {
        let source = "
use system.gpu
use system.collections.array

gpu fn stage(input Array<f32, 8>, dst out Array<f32, 8>)
    shared tile Array<f32, 8>
    let tx = kernel.thread_idx.x
    tile[tx] = input[tx]
    kernel.barrier()
    dst[tx] = tile[tx]
";
        let wgsl = compile_to_wgsl(source);
        assert!(
            wgsl.contains("workgroupBarrier();"),
            "expected a workgroupBarrier() statement, got:\n{}",
            wgsl
        );
        assert_gpu_wgsl_valid(source);
    }

    /// An integer shared array (`array<i32, N>`) and a barrier round-trip into a
    /// reduction-shaped kernel that stays naga-valid.
    #[test]
    fn shared_int_array_with_barrier_is_naga_valid() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array

gpu fn reduce_stage(input Array<i32, 16>, dst out Array<i32, 16>)
    shared scratch Array<i32, 16>
    let tx = kernel.thread_idx.x
    scratch[tx] = input[tx]
    kernel.barrier()
    dst[tx] = scratch[tx] + scratch[tx]
",
        );
    }

    /// A `shared` declaration outside a `gpu fn` is a compile error — workgroup
    /// memory has no meaning on the host.
    #[test]
    fn shared_outside_gpu_fn_is_error() {
        assert_compiler_error(
            "
use system.collections.array

fn main()
    shared tile Array<f32, 8>
",
            "Shared variables can only be declared inside 'gpu' functions",
        );
    }

    /// A `shared` binding must be an array — a scalar shared variable is rejected.
    #[test]
    fn shared_scalar_is_error() {
        assert_compiler_error(
            "
use system.gpu

gpu fn stage(input Array<f32, 8>, dst out Array<f32, 8>)
    shared bad f32
",
            "must be an array",
        );
    }

    /// A barrier at the top level of the kernel body (uniform control flow)
    /// compiles — every thread reaches it unconditionally.
    #[test]
    fn barrier_at_top_level_compiles() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array

gpu fn stage(input Array<f32, 8>, dst out Array<f32, 8>)
    let tx = kernel.thread_idx.x
    kernel.barrier()
    dst[tx] = input[tx]
",
        );
    }

    /// A barrier inside a `block_idx`-guarded `if` compiles: `block_idx` is
    /// uniform across the workgroup, so every thread takes the same branch.
    #[test]
    fn barrier_under_uniform_guard_compiles() {
        assert_gpu_wgsl_valid(
            "
use system.gpu
use system.collections.array

gpu fn stage(input Array<f32, 8>, dst out Array<f32, 8>)
    let tx = kernel.thread_idx.x
    if kernel.block_idx.x < 4
        kernel.barrier()
    dst[tx] = input[tx]
",
        );
    }

    /// A barrier inside a `thread_idx`-dependent `if` is a compile error: the
    /// branch is taken by some threads and not others, so a barrier there
    /// deadlocks the workgroup on real hardware.
    #[test]
    fn barrier_under_thread_dependent_if_is_error() {
        assert_compiler_error(
            "
use system.gpu
use system.collections.array

gpu fn stage(input Array<f32, 8>, dst out Array<f32, 8>)
    let tx = kernel.thread_idx.x
    if tx < 4
        kernel.barrier()
    dst[tx] = input[tx]
",
            "barrier",
        );
    }

    /// A local a compound assignment adds `thread_idx` to differs across
    /// threads, as it does when the addition is spelled out, so a barrier under
    /// a guard on it is a compile error.
    #[test]
    fn barrier_under_guard_on_compound_updated_local_is_error() {
        assert_compiler_error(
            "
use system.gpu
use system.collections.array

gpu fn stage(input Array<f32, 8>, dst out Array<f32, 8>)
    let tx = kernel.thread_idx.x
    var offset = 0
    offset += tx
    if offset < 4
        kernel.barrier()
    dst[tx] = input[tx]
",
            "barrier",
        );
    }

    /// The divergence guard also fires when the barrier sits under a
    /// `global_idx`-dependent loop bound.
    #[test]
    fn barrier_under_thread_dependent_loop_is_error() {
        assert_compiler_error(
            "
use system.gpu
use system.collections.array

gpu fn stage(input Array<f32, 8>, dst out Array<f32, 8>)
    let g = kernel.global_idx.x
    var i = 0
    while i < g
        kernel.barrier()
        i = i + 1
    dst[g] = input[g]
",
            "barrier",
        );
    }

    /// Thread-varying-ness propagates transitively through intermediate locals:
    /// `b` derives from `a` derives from `thread_idx`, so a `b`-guarded barrier
    /// is still rejected. This proves the guard tracks data flow, not just a
    /// direct `kernel.thread_idx` reference in the guard.
    #[test]
    fn barrier_under_transitively_thread_dependent_if_is_error() {
        assert_compiler_error(
            "
use system.gpu
use system.collections.array

gpu fn stage(input Array<f32, 8>, dst out Array<f32, 8>)
    let a = kernel.thread_idx.x
    let b = a + 1
    if b < 4
        kernel.barrier()
    dst[a] = input[a]
",
            "barrier",
        );
    }
}

mod reduce {
    use super::super::utils::assert_build_error;
    use super::assert_gpu_wgsl_valid;

    /// A `.reduce()` on a gpu-resident Array with a simple binary fold operator
    /// (addition) lowers to a GPU tree-reduction kernel that emits naga-valid WGSL
    /// with workgroup-shared storage, barriers, and reduction loops.
    #[test]
    fn simple_gpu_array_reduce_addition_emits_naga_valid_wgsl() {
        use super::super::helpers::compile_to_wgsl;

        let source = "
use system.gpu
use system.collections.array

fn main()
    gpu let a = [1, 2, 3, 4, 5, 6, 7, 8]
    let sum = a.reduce(0, fn(acc int, x int) int: acc + x)
";
        assert_gpu_wgsl_valid(source);

        // Strengthen the test to prevent greenwashing: validate actual kernel contents.
        let wgsl = compile_to_wgsl(source);

        // BUG FIX 1: Shared array must be sized to workgroup size (256), not input length.
        assert!(
            wgsl.contains("array<i32, 256>"),
            "expected shared array sized to 256, got:\n{}",
            wgsl
        );

        // BUG FIX 2: Must store accumulator to sdata[local_id] after grid-stride loop.
        assert!(
            wgsl.contains("_sdata[") && wgsl.contains("] = "),
            "expected sdata[idx] assignment after grid-stride loop, got:\n{}",
            wgsl
        );

        // BUG FIX: Two workgroup barriers (one before, one during tree reduction).
        let barrier_count = wgsl.matches("workgroupBarrier").count();
        assert_eq!(
            barrier_count, 2,
            "expected 2 workgroupBarrier() calls, got {}, WGSL:\n{}",
            barrier_count, wgsl
        );

        // BUG FIX 3+4: Output buffer must exist and be written.
        assert!(
            wgsl.contains("var<storage, read_write> output"),
            "expected output storage buffer, got:\n{}",
            wgsl
        );
        assert!(
            wgsl.contains("output[") && wgsl.contains("] = "),
            "expected output[idx] write to store result, got:\n{}",
            wgsl
        );
    }

    /// Reduce fold operands must be the two closure parameters, not arbitrary expressions.
    /// `fn(a,b): a + 1` should be rejected because the right operand is a constant, not `b`.
    #[test]
    fn reduce_fold_operand_not_parameter_is_rejected() {
        assert_build_error(
            "
use system.gpu
use system.collections.array

fn main()
    gpu let a = [1, 2, 3, 4]
    let sum = a.reduce(0, fn(acc int, x int) int: acc + 1)
",
            "reduce fold operands must be the two fold parameters",
        );
    }

    /// Reduce fold body must be a binary operation, not a block or function call.
    #[test]
    fn reduce_fold_non_binop_body_is_rejected() {
        assert_build_error(
            "
use system.gpu
use system.collections.array

fn main()
    gpu let a = [1, 2, 3, 4]
    let sum = a.reduce(0, fn(acc int, x int) int: acc)
",
            "reduce fold body must be a single binary operation",
        );
    }

    /// Reduce fold operator must be associative and commutative (+ or *).
    /// Subtraction is not supported because (a - b) - c ≠ a - (b - c).
    #[test]
    fn reduce_fold_non_associative_operator_is_rejected() {
        assert_build_error(
            "
use system.gpu
use system.collections.array

fn main()
    gpu let a = [1, 2, 3, 4]
    let sum = a.reduce(0, fn(acc int, x int) int: acc - x)
",
            "reduce fold must use an associative binary operator (+ or *)",
        );
    }
}

/// A fixed-size `Array<T, N>` declared as a local inside a `gpu forall` body is
/// emitted as a per-invocation `var<function> ...: array<...>;` — never as a
/// synthesized storage buffer — and reads/writes lower to index projections.
#[test]
fn local_array_emits_function_scope_array() {
    let source = "
use system.gpu
use system.collections.array

fn main()
    gpu var out = Array<f32, 4>()
    gpu forall t in 0..1
        var h = Array<f32, 4>()
        var k = 0
        while k < 4
            h[k] = (k as f32) * 2.0
            k = k + 1
        out[0] = (h[0] + h[1] + h[2] + h[3]) as f32
";
    let wgsl = super::helpers::compile_to_wgsl(source);
    // The scratch array is a function-scope `var<function>` of WGSL array type,
    // with no `miri_rt_array_new` allocation call and no extra storage binding.
    assert!(
        wgsl.contains("var<function>") && wgsl.contains("array<f32, 4>"),
        "expected a var<function> array<f32, 4> scratch local, got:\n{}",
        wgsl
    );
    assert!(
        !wgsl.contains("miri_rt_array_new"),
        "constructor call must not survive into WGSL, got:\n{}",
        wgsl
    );
    // Only the `out` storage buffer is bound; the scratch local synthesizes none.
    assert_eq!(
        wgsl.matches("@group(0) @binding").count(),
        1,
        "scratch array must not synthesize a storage binding, got:\n{}",
        wgsl
    );
    assert_gpu_wgsl_valid(source);
}

/// A local scratch array used inside a device function (a plain `fn` lowered as
/// a GPU-callable helper) compiles and validates: the `var<function>` array
/// lives in the helper body, addressed by index projections.
#[test]
fn device_fn_local_array_emits_naga_valid_wgsl() {
    let source = "
use system.gpu
use system.collections.array

fn scratch_sum(base float) float
    var h = Array<f32, 4>()
    var k = 0
    while k < 4
        h[k] = (base * (k as f32)) as f32
        k = k + 1
    return h[0] + h[1] + h[2] + h[3]

fn main()
    gpu var dst = Array<f32, 1>()
    gpu forall i in 0..1
        dst[i] = scratch_sum(2.0) as f32
";
    let wgsl = super::helpers::compile_to_wgsl(source);
    assert!(
        wgsl.contains("var<function>") && wgsl.contains("array<f32, 4>"),
        "expected a var<function> array local in the device fn body, got:\n{}",
        wgsl
    );
    assert_gpu_wgsl_valid(source);
}

/// Body of the innermost `loop { ... }` block in `wgsl`, or `None` when the
/// shader has no loop. Scans forward from the first `loop {` and tracks brace
/// depth, so the slice ends at that block's own closing brace rather than at
/// the first `}` of a nested `if` or `continuing` block.
fn innermost_loop_body(wgsl: &str) -> Option<&str> {
    let start = wgsl.find("loop {")? + "loop {".len();
    let mut depth = 1usize;
    for (offset, ch) in wgsl[start..].char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&wgsl[start..start + offset]);
                }
            }
            _ => {}
        }
    }
    None
}

/// An array declared inside a loop is re-zeroed within the loop body.
///
/// A WGSL `var<function>` is zero-initialized once at function entry, and every
/// local is hoisted to function scope, so without an explicit assignment at the
/// declaration point the array would carry the previous iteration's values.
/// The assignment has to sit inside the loop body, not merely somewhere in the
/// kernel, which is why this asserts on the extracted body rather than on the
/// whole shader.
#[test]
fn loop_scoped_array_is_rezeroed_inside_the_loop_body() {
    let source = "
use system.gpu
use system.collections.array

fn main()
    gpu var out = [0.0, 0.0, 0.0, 0.0]
    gpu forall i in 0..4
        var e = 0
        while e < 3
            var g = Array<f32, 4>()
            g[i] = g[i] + 1.0
            out[i] = g[i]
            e = e + 1
";
    let wgsl = compile_to_wgsl(source);
    let body = innermost_loop_body(&wgsl)
        .unwrap_or_else(|| panic!("expected a loop in the emitted kernel:\n{}", wgsl));
    assert!(
        body.contains("= array<f32, 4>()"),
        "expected the loop body to re-zero the loop-scoped array, got body:\n{}",
        body
    );
    assert_gpu_wgsl_valid(source);
}

/// An array declared outside any loop is left to the zero-initialization that
/// its `var<function>` declaration already performs at function entry. Emitting
/// an assignment here would repeat an N-element store on every invocation for
/// no benefit.
#[test]
fn array_declared_outside_a_loop_is_not_rezeroed() {
    let source = "
use system.gpu
use system.collections.array

fn main()
    gpu var out = [0.0, 0.0, 0.0, 0.0]
    gpu forall i in 0..4
        var g = Array<f32, 4>()
        g[i] = g[i] + 1.0
        out[i] = g[i]
";
    let wgsl = compile_to_wgsl(source);
    assert!(
        !wgsl.contains("= array<f32, 4>()"),
        "expected no re-zeroing assignment for an array declared outside a loop, got:\n{}",
        wgsl
    );
    assert_gpu_wgsl_valid(source);
}

#[test]
fn test_literal_lets_stored_into_narrower_buffers_convert_in_the_kernel() {
    // WGSL converts no number implicitly: `n` is an `i32` local and `dst` a
    // `u32` buffer, so the store must spell the conversion out or the shader
    // does not validate.
    let source = r#"
use system.gpu
use system.collections.array

fn main()
    gpu var dst = Array<u32, 2>()
    gpu var f = Array<f32, 2>()
    gpu forall i in 0..2
        let n = 7
        let e = 0.25
        dst[i] = n
        f[i] = f[i] + e
"#;
    assert!(compile_to_wgsl(source).contains("u32(_"));
    assert_gpu_wgsl_valid(source);
}

/// `i in 2..5` written in a kernel compares `i` against the two bounds and
/// builds no range value, which a kernel has no layout for.
#[test]
fn written_range_membership_in_a_kernel_emits_naga_valid_wgsl() {
    let source = "
use system.gpu
use system.collections.array

fn main()
    gpu var dst = Array<int, 8>()
    gpu forall i in 0..8
        if i in 2..5: dst[i] = 1
        if i in 6..=7: dst[i] = 2
";
    assert_gpu_wgsl_valid(source);
    let wgsl = compile_to_wgsl(source);
    assert!(
        !wgsl.contains("struct Range"),
        "a kernel testing a written range must not build one:\n{wgsl}"
    );
}

/// A float tested against a range of float literals in a kernel lowers to
/// naga-valid WGSL, as the two comparisons it stands for do.
#[test]
fn float_range_membership_in_a_kernel_emits_naga_valid_wgsl() {
    assert_gpu_wgsl_valid(
        "
use system.gpu
use system.collections.array

fn main()
    gpu var dst = Array<int, 8>()
    gpu forall i in 0..8
        let x = (i as float) * 0.25 - 1.0
        if x in -0.5..=0.5: dst[i] = 1
",
    );
}

/// A kernel orders booleans, and tests one against a range of booleans,
/// without an ordering WGSL lacks on `bool`.
#[test]
fn boolean_ordering_in_a_kernel_emits_naga_valid_wgsl() {
    assert_gpu_wgsl_valid(
        "
use system.collections.array

fn main()
    gpu var dst = Array<int, 8>()
    gpu forall i in 0..8
        let t = i > 3
        var v = 0
        if t < true: v = v + 1
        if t >= false: v = v + 10
        if t in false..=true: v = v + 100
        dst[i] = v
",
    );
}

/// An integer's `successor()` in a kernel is the checked `+ 1` the host
/// computes, and its `steppable()` is `true`.
#[test]
fn integer_successor_in_a_kernel_emits_naga_valid_wgsl() {
    assert_gpu_wgsl_valid(
        "
use system.collections.array

fn main()
    gpu var dst = Array<int, 8>()
    gpu forall i in 0..8
        var v = i.successor()
        if i.steppable(): v = v + 10
        dst[i] = v
",
    );
}
