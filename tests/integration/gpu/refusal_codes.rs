// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A GPU program the compiler refuses is told so under the refusal's own code,
//! with what it found, what belongs there and how to fix it — never as an
//! internal compiler error asking the author to report their own mistake.

use crate::integration::utils::{assert_compiler_error, assert_only_refusal, assert_refused_at};
use crate::utils::miri_check;

const INTERNAL_ERROR: &str = "MER_CG_008";

/// Checks `source` and returns everything the check printed, asserting it
/// refused the program under `code` and did not call it an internal error.
fn refusal_of(source: &str, code: &str) -> String {
    assert_compiler_error(source, &format!("[{code}]"));
    let output = miri_check(source).output();
    assert!(
        !output.contains(INTERNAL_ERROR) && !output.contains("Please report this"),
        "a refusal of the program must not read as an internal error:\n{output}"
    );
    output
}

fn assert_mentions(output: &str, fragments: &[&str]) {
    for fragment in fragments {
        assert!(
            output.contains(fragment),
            "expected `{fragment}` in:\n{output}"
        );
    }
}

#[test]
fn atomic_on_a_float_buffer_names_the_buffer_type_and_the_atomic_one() {
    let output = refusal_of(
        "
use system.collections.array
use system.gpu.atomic

fn main()
    gpu var hist = Array<f32, 4>()
    gpu forall i in 0..4
        atomic_add(hist, i, 1.0)
",
        "MER_TYP_029",
    );
    assert_mentions(
        &output,
        &[
            "`atomic_add` needs a buffer of `[Atomic<i32>; N]` or `[Atomic<u32>; N]`",
            "`hist` is `[f32; 4]`",
            "declare `hist` as `[Atomic<i32>; 4]`",
        ],
    );
}

#[test]
fn atomic_on_a_plain_u32_buffer_suggests_the_u32_atomic() {
    let output = refusal_of(
        "
use system.gpu
use system.gpu.atomic

fn main()
    gpu var plain_buf = Array<u32, 4>()
    gpu forall i in 0..4
        atomic_add(plain_buf, i, 1 as u32)
",
        "MER_TYP_029",
    );
    assert_mentions(
        &output,
        &[
            "`plain_buf` is `[u32; 4]`",
            "declare `plain_buf` as `[Atomic<u32>; 4]`",
        ],
    );
}

#[test]
fn launch_block_size_from_a_variable_names_the_variable() {
    let output = refusal_of(
        "
use system.gpu

gpu fn my_kernel()
    let x = 1

fn main()
    var block_size = 16
    my_kernel().launch(Dim3(1, 1, 1), Dim3(block_size, 16, 1))
",
        "MER_TYP_022",
    );
    assert_mentions(
        &output,
        &[
            "`block_size` is not an integer literal",
            "e.g. `Dim3(16, 16, 1)`",
        ],
    );
}

#[test]
fn launch_block_dimension_of_zero_names_the_dimension() {
    let output = refusal_of(
        "
use system.gpu

gpu fn my_kernel()
    let x = 1

fn main()
    my_kernel().launch(Dim3(1, 1, 1), Dim3(16, 0, 1))
",
        "MER_TYP_019",
    );
    assert_mentions(&output, &["`Dim3(16, 0, 1)`", "at least 1"]);
}

#[test]
fn launch_block_dimension_below_zero_is_not_called_a_non_literal() {
    let output = refusal_of(
        "
use system.gpu

gpu fn my_kernel()
    let x = 1

fn main()
    my_kernel().launch(Dim3(1, 1, 1), Dim3(16, -2, 1))
",
        "MER_TYP_019",
    );
    assert_mentions(&output, &["at least 1"]);
}

#[test]
fn host_array_passed_to_a_gpu_fn_names_the_binding_and_the_fix() {
    let output = refusal_of(
        "
use system.collections.array

gpu fn my_kernel(a Array<f32,4>)
    let x = 1

fn main()
    let a Array<f32,4> = [1.0, 2.0, 3.0, 4.0]
    my_kernel(a).launch(Dim3(1, 1, 1), Dim3(1, 1, 1))
",
        "MER_TYP_021",
    );
    assert_mentions(&output, &["`a` is host-resident", "`gpu let a = ...`"]);
}

#[test]
fn array_built_in_place_for_a_gpu_fn_is_told_to_bind_it_first() {
    let output = refusal_of(
        "
use system.collections.array

gpu fn my_kernel(a Array<f32,4>)
    let x = 1

fn main()
    my_kernel([1.0, 2.0, 3.0, 4.0]).launch(Dim3(1, 1, 1), Dim3(1, 1, 1))
",
        "MER_TYP_021",
    );
    assert_mentions(&output, &["host-resident", "gpu let"]);
}

/// A launch mistake is reported by the type checker, in the same batch as an
/// ordinary type error elsewhere in the program, not only once that is fixed.
#[test]
fn a_launch_block_mistake_is_reported_beside_a_type_error() {
    let output = miri_check(
        "
use system.gpu

gpu fn my_kernel()
    let x = 1

fn main()
    let wrong int = \"text\"
    var block_size = 16
    my_kernel().launch(Dim3(1, 1, 1), Dim3(block_size, 16, 1))
",
    )
    .output();
    assert_mentions(&output, &["MER_TYP_002", "MER_TYP_022"]);
}

#[test]
fn a_host_buffer_mistake_is_reported_beside_a_type_error() {
    let output = miri_check(
        "
use system.collections.array

gpu fn my_kernel(a Array<f32,4>)
    let x = 1

fn main()
    let wrong int = \"text\"
    let a Array<f32,4> = [1.0, 2.0, 3.0, 4.0]
    my_kernel(a).launch(Dim3(1, 1, 1), Dim3(1, 1, 1))
",
    )
    .output();
    assert_mentions(
        &output,
        &["MER_TYP_002", "MER_TYP_021", "`a` is host-resident"],
    );
}

/// A device buffer passed to a `gpu fn` is accepted.
#[test]
fn a_device_buffer_passed_to_a_gpu_fn_is_accepted() {
    let result = miri_check(
        "
use system.gpu
use system.collections.array

gpu fn my_kernel(a Array<f32,4>)
    let x = 1

fn main()
    gpu let a Array<f32,4> = [1.0, 2.0, 3.0, 4.0]
    my_kernel(a).launch(Dim3(1, 1, 1), Dim3(1, 1, 1))
",
    );
    assert!(result.success, "{}", result.output());
}

/// A range value has no device layout: binding one inside a kernel, taking one
/// as a `gpu fn` parameter, placing one on the device or iterating one with
/// `forall` is refused under the GPU code that names the restriction.
#[test]
fn a_range_bound_inside_a_kernel_is_refused() {
    refusal_of(
        "
use system.gpu
use system.collections.array

fn main()
    gpu var dst = Array<int, 4>()
    gpu forall i in 0..4
        let r = 0..4
        dst[i] = i
",
        "MER_TAR_008",
    );
}

#[test]
fn a_range_parameter_of_a_gpu_fn_is_refused() {
    refusal_of(
        "
use system.gpu

gpu fn total(r Range<int>)
    let x = 1

fn main()
    let a = 1
",
        "MER_TAR_008",
    );
}

#[test]
fn a_device_resident_range_is_refused() {
    refusal_of(
        "
use system.gpu

fn main()
    gpu let r = 0..10
",
        "MER_TAR_007",
    );
}

#[test]
fn a_forall_over_a_range_value_is_refused() {
    refusal_of(
        "
use system.gpu
use system.collections.array

fn main()
    let r = 0..4
    gpu var dst = Array<int, 4>()
    gpu forall i in r
        dst[i] = i
",
        "MER_TAR_005",
    );
}

/// A kernel's loop variable is a device value like any binding, so a loop over
/// a range of strings inside a kernel is refused as a binding of one would be.
#[test]
fn a_loop_over_a_range_of_strings_inside_a_kernel_is_refused() {
    let output = refusal_of(
        "
use system.collections.array

fn main()
    gpu var dst = Array<int, 4>()
    gpu forall i in 0..4
        var n = 0
        for c in 'a'..'e'
            n = n + 1
        dst[i] = n
",
        "MER_TAR_008",
    );
    assert_mentions(&output, &["Variable 'c' has type 'String'"]);
}

/// A kernel holds no string or class value, so a membership test over a
/// range of either inside one is refused rather than handed to the device
/// code generator.
#[test]
fn membership_in_a_range_of_strings_inside_a_kernel_is_refused() {
    let output = refusal_of(
        "
use system.collections.array

fn main()
    gpu var dst = Array<int, 4>()
    gpu forall i in 0..4
        if 'b' in 'a'..'e': dst[i] = 1
",
        "MER_TAR_008",
    );
    assert_mentions(&output, &["`Range<String>`"]);
}

#[test]
fn membership_in_a_range_of_class_values_inside_a_kernel_is_refused_once() {
    let output = refusal_of(
        "
use system.collections.array

class V implements Comparable
    var n int
    fn init(n int)
        self.n = n
    public fn compare(other V) int
        return self.n - other.n

fn main()
    gpu var dst = Array<int, 4>()
    gpu forall i in 0..4
        if V(2) in V(1)..V(3): dst[i] = 1
",
        "MER_TAR_008",
    );
    assert_mentions(&output, &["`Range<V>`"]);
    assert!(
        !output.contains("MER_TYP_002") && !output.contains("If condition"),
        "the refusal must not spread to the condition around it:\n{output}"
    );
}

/// A kernel steps through a range of integers only: a float has no next
/// value, so a loop over a float range inside a kernel is refused as one on
/// the host is.
#[test]
fn a_loop_over_a_float_range_inside_a_kernel_is_refused() {
    let output = refusal_of(
        "
use system.collections.array

fn main()
    gpu var dst = Array<float, 4>()
    gpu forall i in 0..4
        var total = 0.0
        for x in 0.5..2.0
            total = total + x
        dst[i] = total
",
        "MER_TYP_086",
    );
    assert_mentions(&output, &["for i in 0..n"]);
}

/// `bool` has no successor on the device either.
#[test]
fn a_loop_over_a_bool_range_inside_a_kernel_is_refused() {
    let output = refusal_of(
        "
use system.collections.array

fn main()
    gpu var dst = Array<int, 4>()
    gpu forall i in 0..4
        var n = 0
        for b in false..true
            n = n + 1
        dst[i] = n
",
        "MER_TYP_086",
    );
    assert_mentions(&output, &["[false, true]"]);
}

/// Asserts `source` is refused with `MER_TAR_008` at the line holding
/// `marker`, saying `message` in both the pretty and the JSON report.
fn assert_device_code_refusal(source: &str, marker: &str, message: &str) {
    assert_refusal_message(source, "MER_TAR_008", marker, message);
}

/// Asserts `source` is refused with `code` at the line holding `marker`,
/// saying `message` in both the pretty and the JSON report.
fn assert_refusal_message(source: &str, code: &str, marker: &str, message: &str) {
    let output = refusal_of(source, code);
    assert_mentions(&output, &[message]);
    let diagnostic = assert_refused_at(source, code, marker);
    assert_eq!(diagnostic.message, message);
}

/// A value a `forall` body holds is refused naming the body it is in, not a
/// `gpu fn` the program does not have.
#[test]
fn a_string_held_in_a_forall_body_names_the_forall_body() {
    assert_device_code_refusal(
        "
use system.collections.array

fn main()
    gpu var out = Array<int, 4>()
    forall i in 0..4
        let label = f\"thread {i}\"
        out[i] = i
",
        "let label",
        "Variable 'label' has type 'String' which is not GPU-compatible: only numbers, \
         booleans, vectors, GPU types and the structs, tuples and payload-free enums made of \
         them may be used inside a 'gpu forall' body",
    );
}

#[test]
fn a_string_held_in_a_gpu_fn_names_the_gpu_fn() {
    assert_device_code_refusal(
        "
use system.gpu

gpu fn label_each()
    let label = \"thread\"

fn main()
    let a = 1
",
        "let label",
        "Variable 'label' has type 'String' which is not GPU-compatible: only numbers, \
         booleans, vectors, GPU types and the structs, tuples and payload-free enums made of \
         them may be used inside a 'gpu fn'",
    );
}

#[test]
fn a_string_discarded_in_a_forall_body_names_the_forall_body() {
    assert_device_code_refusal(
        "
use system.collections.array

fn main()
    gpu var out = Array<int, 4>()
    forall i in 0..4
        \"thread\"
        out[i] = i
",
        "\"thread\"",
        "Discarded value of type 'String' is not GPU-compatible: only numbers, booleans, \
         vectors, GPU types and the structs, tuples and payload-free enums made of them may \
         be produced inside a 'gpu forall' body",
    );
}

#[test]
fn a_string_discarded_in_a_gpu_fn_names_the_gpu_fn() {
    assert_device_code_refusal(
        "
use system.gpu

gpu fn label_each()
    \"thread\"

fn main()
    let a = 1
",
        "\"thread\"",
        "Discarded value of type 'String' is not GPU-compatible: only numbers, booleans, \
         vectors, GPU types and the structs, tuples and payload-free enums made of them may \
         be produced inside a 'gpu fn'",
    );
}

#[test]
fn a_string_passed_to_a_call_in_a_forall_body_names_the_forall_body() {
    assert_device_code_refusal(
        "
use system.collections.array

fn width(s String) int
    return 1

fn main()
    gpu var out = Array<int, 4>()
    forall i in 0..4
        out[i] = width(\"thread\")
",
        "width(\"thread\")",
        "Type 'String' is not GPU-compatible: only numbers, booleans, vectors, GPU types and \
         the structs, tuples and payload-free enums made of them may cross a call boundary inside a 'gpu forall' body",
    );
}

#[test]
fn a_string_passed_to_a_call_in_a_gpu_fn_names_the_gpu_fn() {
    assert_device_code_refusal(
        "
use system.gpu

fn width(s String) int
    return 1

gpu fn label_each()
    let n = width(\"thread\")

fn main()
    let a = 1
",
        "width(\"thread\")",
        "Type 'String' is not GPU-compatible: only numbers, booleans, vectors, GPU types and \
         the structs, tuples and payload-free enums made of them may cross a call boundary inside a 'gpu fn'",
    );
}

#[test]
fn a_string_receiver_in_a_forall_body_names_the_forall_body() {
    assert_device_code_refusal(
        "
use system.collections.array

fn main()
    gpu var out = Array<int, 4>()
    forall i in 0..4
        let n = \"abc\".length()
        out[i] = n
",
        "let n",
        "Receiver of type 'String' is not GPU-compatible: only numbers, booleans, vectors, \
         GPU types and the structs, tuples and payload-free enums made of them may appear as \
         a member-access receiver inside a 'gpu forall' body",
    );
}

#[test]
fn a_string_receiver_in_a_gpu_fn_names_the_gpu_fn() {
    assert_device_code_refusal(
        "
use system.gpu

gpu fn label_each()
    let n = \"abc\".length()

fn main()
    let a = 1
",
        "let n",
        "Receiver of type 'String' is not GPU-compatible: only numbers, booleans, vectors, \
         GPU types and the structs, tuples and payload-free enums made of them may appear as \
         a member-access receiver inside a 'gpu fn'",
    );
}

#[test]
fn a_regex_literal_in_a_forall_body_names_the_forall_body() {
    assert_refusal_message(
        "
use system.collections.array

fn main()
    gpu var out = Array<int, 4>()
    forall i in 0..4
        let r = re\"^a$\"
        out[i] = i
",
        "MER_TYP_054",
        "let r",
        "Regex literals cannot be used inside a 'gpu forall' body; use Regex.compile() at \
         host level and pass it as a parameter",
    );
}

#[test]
fn a_regex_literal_in_a_gpu_fn_names_the_gpu_fn() {
    assert_refusal_message(
        "
use system.gpu

gpu fn match_each()
    let r = re\"^a$\"

fn main()
    let a = 1
",
        "MER_TYP_054",
        "let r",
        "Regex literals cannot be used inside a 'gpu fn'; use Regex.compile() at host level \
         and pass it as a parameter",
    );
}

/// The refusal an `await` meets: nothing a program writes produces a value
/// that can be awaited, and a launch needs none.
const NOTHING_TO_AWAIT: &str =
    "'await' has nothing to wait for: no expression produces a value that can be awaited";
const DROP_THE_AWAIT: &str = "remove `await`: the copy that brings a launch's buffer to the \
     host already waits for the launch, and a call returns its value directly";

/// An `async fn main` launching `fill` over four threads, where the line
/// `launch` holds the launch, then reading the buffer back.
fn launching_main(launch: &str) -> String {
    format!(
        "
use system.collections.array

gpu fn fill(dst out Array<i32, 4>)
    dst[kernel.thread_idx.x] = 7

async fn main()
    gpu var out = Array<i32, 4>()
{launch}
    let host = out
    println(f'{{host[0]}} {{host[3]}}')
"
    )
}

/// An awaited launch is refused where it is checked, with the edit that makes
/// it build, rather than passing the check and failing in code generation.
#[test]
fn an_awaited_kernel_launch_is_refused_with_the_await_dropped() {
    let source = launching_main("    await fill(out out).launch(Dim3(1, 1, 1), Dim3(4, 1, 1))");
    let output = refusal_of(&source, "MER_TYP_060");
    assert_mentions(&output, &[NOTHING_TO_AWAIT]);
    let diagnostic = assert_only_refusal("MER_TYP_060", &source, "await fill", NOTHING_TO_AWAIT);
    assert_eq!(diagnostic.help.as_deref(), Some(DROP_THE_AWAIT));
}

/// A launch held in a binding and awaited later is the same refusal.
#[test]
fn an_awaited_launch_held_in_a_binding_is_refused() {
    let source = launching_main(
        "    let launched = fill(out out).launch(Dim3(1, 1, 1), Dim3(4, 1, 1))\n    await launched",
    );
    assert_refusal_message(&source, "MER_TYP_060", "await launched", NOTHING_TO_AWAIT);
}

/// The repaired program reads back what the launch wrote: the copy to the host
/// is ordered after the launch without an `await`.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_launch_in_an_async_main_without_await_reads_back_its_values() {
    let source = launching_main("    fill(out out).launch(Dim3(1, 1, 1), Dim3(4, 1, 1))");
    super::device::assert_gpu_runs_with_output(&source, "7 7");
}
