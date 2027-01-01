// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Tests for GPU atomic operations in forall kernels.

use super::helpers::assert_gpu_wgsl_valid;

/// atomic_add on an Atomic<u32> buffer emits valid WGSL.
#[test]
fn atomic_add_u32_emits_naga_valid_wgsl() {
    assert_gpu_wgsl_valid(
        "
use system.gpu
use system.gpu.atomic

fn main()
    gpu var hist = Array<Atomic<u32>, 4>()
    gpu forall i in 0..4
        atomic_add(hist, i, 1 as u32)
",
    );
}

/// atomic_add on an Atomic<i32> buffer emits valid WGSL.
#[test]
fn atomic_add_i32_emits_naga_valid_wgsl() {
    assert_gpu_wgsl_valid(
        "
use system.gpu
use system.gpu.atomic

fn main()
    gpu var hist = Array<Atomic<i32>, 4>()
    gpu forall i in 0..4
        atomic_add(hist, i, 1 as i32)
",
    );
}

/// atomic_sub on an Atomic<i32> buffer emits valid WGSL.
#[test]
fn atomic_sub_i32_emits_naga_valid_wgsl() {
    assert_gpu_wgsl_valid(
        "
use system.gpu
use system.gpu.atomic

fn main()
    gpu var counter = Array<Atomic<i32>, 1>()
    gpu forall i in 0..1
        atomic_sub(counter, 0, 1 as i32)
",
    );
}

/// atomic_max on an Atomic<i32> buffer emits valid WGSL.
#[test]
fn atomic_max_i32_emits_naga_valid_wgsl() {
    assert_gpu_wgsl_valid(
        "
use system.gpu
use system.gpu.atomic

fn main()
    gpu var max_val = Array<Atomic<i32>, 1>()
    gpu forall i in 0..4
        atomic_max(max_val, 0, i as i32)
",
    );
}

/// atomic_min on an Atomic<i32> buffer emits valid WGSL.
#[test]
fn atomic_min_i32_emits_naga_valid_wgsl() {
    assert_gpu_wgsl_valid(
        "
use system.gpu
use system.gpu.atomic

fn main()
    gpu var min_val = Array<Atomic<i32>, 1>()
    gpu forall i in 0..4
        atomic_min(min_val, 0, i as i32)
",
    );
}

/// atomic_and on an Atomic<i32> buffer emits valid WGSL.
#[test]
fn atomic_and_i32_emits_naga_valid_wgsl() {
    assert_gpu_wgsl_valid(
        "
use system.gpu
use system.gpu.atomic

fn main()
    gpu var mask = Array<Atomic<i32>, 1>()
    gpu forall i in 0..4
        atomic_and(mask, 0, -3 as i32)
",
    );
}

/// atomic_or on an Atomic<i32> buffer emits valid WGSL.
#[test]
fn atomic_or_i32_emits_naga_valid_wgsl() {
    assert_gpu_wgsl_valid(
        "
use system.gpu
use system.gpu.atomic

fn main()
    gpu var flags = Array<Atomic<i32>, 1>()
    gpu forall i in 0..4
        atomic_or(flags, 0, 1 as i32)
",
    );
}

/// atomic_xor on an Atomic<i32> buffer emits valid WGSL.
#[test]
fn atomic_xor_i32_emits_naga_valid_wgsl() {
    assert_gpu_wgsl_valid(
        "
use system.gpu
use system.gpu.atomic

fn main()
    gpu var state = Array<Atomic<i32>, 1>()
    gpu forall i in 0..4
        atomic_xor(state, 0, 1 as i32)
",
    );
}

/// atomic_exchange on an Atomic<i32> buffer emits valid WGSL.
#[test]
fn atomic_exchange_i32_emits_naga_valid_wgsl() {
    assert_gpu_wgsl_valid(
        "
use system.gpu
use system.gpu.atomic

fn main()
    gpu var value = Array<Atomic<i32>, 1>()
    gpu forall i in 0..4
        atomic_exchange(value, 0, 42 as i32)
",
    );
}

/// atomic_compare_exchange on an Atomic<i32> buffer emits valid WGSL.
#[test]
fn atomic_compare_exchange_i32_emits_naga_valid_wgsl() {
    assert_gpu_wgsl_valid(
        "
use system.gpu
use system.gpu.atomic

fn main()
    gpu var value = Array<Atomic<i32>, 1>()
    gpu forall i in 0..4
        atomic_compare_exchange(value, 0, 0 as i32, 1 as i32)
",
    );
}

/// `atomic_compare_exchange(buf, i, expected, new)` compares the element
/// with `expected` and writes `new`, in WGSL's order: the value compared
/// before the value written.
#[test]
fn atomic_compare_exchange_compares_with_its_third_argument_and_writes_its_fourth() {
    let source = "
use system.gpu
use system.gpu.atomic

fn main()
    gpu var value = Array<Atomic<i32>, 1>()
    gpu forall i in 0..1
        atomic_compare_exchange(value, 0, 11 as i32, 22 as i32)
";
    let wgsl = super::helpers::compile_to_wgsl(source);
    let call = (wgsl.lines())
        .find(|line| line.contains("atomicCompareExchangeWeak("))
        .unwrap_or_else(|| panic!("no compare-exchange in:\n{wgsl}"));
    let operands: Vec<&str> = (call.split("], ").nth(1))
        .and_then(|rest| rest.split(')').next())
        .map(|rest| rest.split(", ").collect())
        .unwrap_or_default();
    let assigned = |name: &str| {
        let prefix = format!("{name} = ");
        (wgsl.lines()).find_map(|line| line.trim().strip_prefix(prefix.as_str()))
    };
    let values: Vec<Option<&str>> = operands.iter().map(|name| assigned(name)).collect();
    assert_eq!(
        values,
        [Some("i32(11);"), Some("i32(22);")],
        "{call}\n{wgsl}"
    );
}

/// On the device, a compare-exchange that finds the value it expects writes
/// the new one, and one that does not leaves the element alone.
#[cfg_attr(not(feature = "gpu_hardware"), ignore)]
#[test]
fn atomic_compare_exchange_writes_only_where_it_finds_the_expected_value() {
    crate::integration::utils::assert_runs_with_output(
        "
use system.gpu
use system.gpu.atomic

fn main()
    gpu var value = Array<Atomic<i32>, 2>()
    gpu forall i in 0..1
        atomic_compare_exchange(value, 0, 0 as i32, 7 as i32)
        atomic_compare_exchange(value, 1, 5 as i32, 9 as i32)
    let host = value
    println(f\"{host[0]} {host[1]}\")
",
        "7 0",
    );
}

/// Contended atomic counter: verify 147456 parallel increments produce correct result.
/// This test requires GPU hardware (Metal adapter).
#[cfg_attr(not(feature = "gpu_hardware"), ignore)]
#[test]
fn atomic_contended_counter_produces_correct_value() {
    use crate::integration::utils::assert_runs_with_output;
    assert_runs_with_output(
        "
use system.gpu
use system.gpu.atomic

fn main()
    gpu var hist = Array<Atomic<u32>, 1>()
    gpu forall i in 0..147456
        atomic_add(hist, 0, 1 as u32)
    let host = hist
    println(f\"counter={host[0]}\")
",
        "counter=147456",
    );
}

/// Atomic histogram: verify bucket accumulation with 256 atomic counters.
#[cfg_attr(not(feature = "gpu_hardware"), ignore)]
#[test]
fn atomic_histogram_accumulates_correctly() {
    use crate::integration::utils::assert_runs_with_output;
    assert_runs_with_output(
        "
use system.gpu
use system.gpu.atomic

fn main()
    gpu var hist = Array<Atomic<u32>, 256>()
    gpu forall i in 0..147456
        atomic_add(hist, i % 256, 1 as u32)
    let host = hist
    let bucket_0 = host[0]
    let bucket_1 = host[1]
    println(f\"bucket_0={bucket_0} bucket_1={bucket_1}\")
",
        "bucket_0=576 bucket_1=576",
    );
}

/// atomic_add outside a GPU kernel runs on the host buffer, and its element
/// reads back as the integer it holds.
#[test]
fn atomic_add_in_host_fn_runs_on_the_host_buffer() {
    crate::integration::utils::assert_runs_with_output(
        "
use system.gpu
use system.gpu.atomic

fn main()
    let hist = Array<Atomic<u32>, 4>()
    atomic_add(hist, 0, 1 as u32)
    let host = hist
    println(f\"counter={host[0]}\")
",
        "counter=1",
    );
}

/// An atomic writes through the buffer it is handed and keeps nothing, so the
/// buffer is still readable afterwards, at a script's top level as inside
/// `main`.
#[test]
fn an_atomic_call_leaves_its_buffer_usable() {
    let result = crate::utils::miri_check(
        "
use system.gpu
use system.gpu.atomic
use system.collections.array

gpu var hist = Array<Atomic<u32>, 4>()
gpu forall i in 0..4
    atomic_add(hist, i, 1 as u32)
let host = hist
",
    );
    assert!(result.success, "{}", result.output());
}

/// Every published web demo passes `miri check`, not only `miri build`.
#[test]
fn every_web_demo_passes_check() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/gpu/web");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        panic!("the web demos are in {}", dir.display());
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("mi") {
            continue;
        }
        let Ok(source) = std::fs::read_to_string(&path) else {
            panic!("{} reads", path.display());
        };
        let result = crate::utils::miri_check(&source);
        assert!(result.success, "{}: {}", path.display(), result.output());
    }
}

/// Other languages' atomic load has no Miri spelling of its own; the refusal
/// names the operation that does the same.
#[test]
fn atomic_load_is_refused_naming_its_substitute() {
    crate::integration::utils::assert_compiler_error(
        "
use system.gpu
use system.gpu.atomic

fn main()
    gpu var hist = Array<Atomic<i32>, 4>()
    gpu forall i in 0..4
        let v = atomic_load(hist, i)
",
        "`atomic_add(buf, i, 0)`",
    );
}

#[test]
fn atomic_store_is_refused_naming_atomic_exchange() {
    crate::integration::utils::assert_compiler_error(
        "
use system.gpu
use system.gpu.atomic

fn main()
    gpu var hist = Array<Atomic<i32>, 4>()
    gpu forall i in 0..4
        atomic_store(hist, i, 1 as i32)
",
        "`atomic_exchange(buf, i, value)`",
    );
}

/// An atomic operation Miri does not have is refused with the list it does.
#[test]
fn an_unknown_atomic_operation_lists_the_ones_that_exist() {
    crate::integration::utils::assert_compiler_error(
        "
use system.gpu
use system.gpu.atomic

fn main()
    gpu var hist = Array<Atomic<i32>, 4>()
    gpu forall i in 0..4
        atomic_inc(hist, i)
",
        "`atomic_compare_exchange`",
    );
}

/// `Atomic` without its import is one missing name: it carries the import,
/// and the buffer built from it is not reported again under other codes.
#[test]
fn an_unimported_atomic_is_reported_once_with_its_import() {
    let result = crate::utils::miri_check(
        "
use system.gpu

fn main()
    gpu var hist = Array<Atomic<i32>, 4>()
    gpu forall i in 0..4
        atomic_add(hist, i, 1 as i32)
",
    );
    let output = result.output();
    assert_eq!(
        output.matches("error[").count(),
        1,
        "only the missing import should be reported:\n{output}"
    );
    assert!(output.contains("MER_TYP_043"), "{output}");
    assert!(output.contains("system.gpu.atomic"), "{output}");
}

/// Declaring the readback as plain integers is refused with the readback that
/// works: the buffer's own type, whose elements read as integers.
#[test]
fn a_typed_atomic_readback_names_the_untyped_one() {
    crate::integration::utils::assert_compiler_error(
        "
use system.gpu
use system.gpu.atomic

fn main()
    gpu var hist = Array<Atomic<i32>, 4>()
    gpu forall i in 0..4
        atomic_add(hist, i, 1 as i32)
    let host Array<i32, 4> = hist
",
        "whose elements read as `i32`",
    );
}

/// The untyped readback indexes as the integers the buffer holds.
#[test]
fn an_atomic_readback_indexes_as_plain_integers() {
    let result = crate::utils::miri_check(
        "
use system.gpu
use system.gpu.atomic

fn main()
    gpu var hist = Array<Atomic<i32>, 4>()
    gpu forall i in 0..4
        atomic_add(hist, i, 1 as i32)
    let host = hist
    let first i32 = host[0]
    println(f\"{first}\")
",
    );
    assert!(result.success, "{}", result.output());
}

/// A `gpu fn` with a `shared` array of atomic elements `hits` running
/// `body`, launched as one workgroup of four threads, printing `dst[0]` and
/// `dst[3]`.
fn shared_atomics(body: &str) -> String {
    format!(
        "
use system.gpu.atomic
use system.collections.array

gpu fn count(dst out Array<i32, 4>)
    shared hits Array<Atomic<i32>, 4>
    let tx = kernel.thread_idx.x
{body}
fn main()
    gpu var out = Array<i32, 4>()
    count(out out).launch(Dim3(1, 1, 1), Dim3(4, 1, 1))
    let host = out
    println(f'{{host[0]}} {{host[3]}}')
"
    )
}

/// A `shared` array of atomic elements is workgroup memory of atomics, which
/// the atomic builtins reach.
#[test]
fn a_shared_atomic_array_is_declared_of_atomic_elements() {
    let source = shared_atomics(
        "    atomic_add(hits, 0, 1 as i32)\n    kernel.barrier()\n    dst[tx] = atomic_add(hits, 0, 0 as i32)\n",
    );
    let wgsl = super::helpers::compile_to_wgsl(&source);
    assert!(
        wgsl.contains("var<workgroup> hits: array<atomic<i32>, 4>;"),
        "the shared array holds atomic elements:\n{wgsl}"
    );
    assert_gpu_wgsl_valid(&source);
}

/// Each thread of the workgroup adds one to the same shared element, and
/// every thread reads the total after the barrier.
#[test]
fn every_thread_adding_to_one_shared_atomic_element_counts_them_all() {
    let source = shared_atomics(
        "    atomic_add(hits, 0, 1 as i32)\n    kernel.barrier()\n    dst[tx] = atomic_add(hits, 0, 0 as i32)\n",
    );
    super::device::assert_gpu_runs_with_output(&source, "4 4");
}

/// A plain read of a shared atomic element loads it atomically.
#[test]
fn a_plain_read_of_a_shared_atomic_element_loads_it_atomically() {
    let source = shared_atomics(
        "    atomic_max(hits, 1, tx as i32)\n    atomic_add(hits, 0, 1 as i32)\n    kernel.barrier()\n    dst[tx] = hits[0] + hits[1]\n",
    );
    let wgsl = super::helpers::compile_to_wgsl(&source);
    assert!(wgsl.contains("atomicLoad(&hits["), "{wgsl}");
    assert!(wgsl.contains("atomicMax(&hits["), "{wgsl}");
    assert_gpu_wgsl_valid(&source);
    super::device::assert_gpu_runs_with_output(&source, "7 7");
}

/// The exchanging and bitwise builtins reach a shared atomic element as
/// they reach an atomic buffer's.
#[test]
fn the_exchanging_builtins_reach_a_shared_atomic_element() {
    let source = shared_atomics(
        "    if tx == 0
        atomic_exchange(hits, 2, 5 as i32)
    kernel.barrier()
    atomic_or(hits, 2, 8 as i32)
    kernel.barrier()
    dst[tx] = atomic_sub(hits, 2, 0 as i32)
",
    );
    assert_gpu_wgsl_valid(&source);
    super::device::assert_gpu_runs_with_output(&source, "13 13");
    assert_gpu_wgsl_valid(&shared_atomics(
        "    dst[tx] = atomic_compare_exchange(hits, 2, 0 as i32, tx as i32)\n",
    ));
}
