// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Atomic operations on a host buffer.
//!
//! Each atomic builtin is one read-modify-write of one element, so it runs
//! wherever its buffer lives: on the host it is a CPU atomic instruction on
//! the element's address, giving the result the device gives. A function
//! running an atomic on its parameter is an ordinary function, called from
//! host code with a host buffer and from a kernel with a device buffer.

use super::utils::*;

/// Every atomic builtin on a host `Atomic<i32>` element, each printing the
/// element it found, then the element as the sequence leaves it.
#[test]
fn every_atomic_builtin_runs_on_a_host_i32_element() {
    assert_runs_with_output(
        "
use system.io
use system.gpu.atomic
use system.collections.array

fn main()
    var a = Array<Atomic<i32>, 1>()
    let add = atomic_add(a, 0, 5 as i32)
    let sub = atomic_sub(a, 0, 7 as i32)
    let max = atomic_max(a, 0, -5 as i32)
    let min = atomic_min(a, 0, -9 as i32)
    let exchange = atomic_exchange(a, 0, 12 as i32)
    let anded = atomic_and(a, 0, 10 as i32)
    let ored = atomic_or(a, 0, 3 as i32)
    let xored = atomic_xor(a, 0, 6 as i32)
    let swapped = atomic_compare_exchange(a, 0, 13 as i32, 20 as i32)
    let kept = atomic_compare_exchange(a, 0, 13 as i32, 30 as i32)
    let h = a
    println(f\"{add} {sub} {max} {min} {exchange} {anded} {ored} {xored} {swapped} {kept} {h[0]}\")
",
        "0 5 -2 -2 -9 12 8 11 13 20 20",
    );
}

/// Every atomic builtin on a host `Atomic<u32>` element. `max` and `min`
/// compare without a sign, and `sub` below zero wraps, as on the device.
#[test]
fn every_atomic_builtin_runs_on_a_host_u32_element() {
    assert_runs_with_output(
        "
use system.io
use system.gpu.atomic
use system.collections.array

fn main()
    var a = Array<Atomic<u32>, 1>()
    let sub = atomic_sub(a, 0, 1 as u32)
    let add = atomic_add(a, 0, 6 as u32)
    let min = atomic_min(a, 0, 4000000000 as u32)
    let max = atomic_max(a, 0, 4000000000 as u32)
    let exchange = atomic_exchange(a, 0, 12 as u32)
    let anded = atomic_and(a, 0, 10 as u32)
    let ored = atomic_or(a, 0, 3 as u32)
    let xored = atomic_xor(a, 0, 6 as u32)
    let swapped = atomic_compare_exchange(a, 0, 13 as u32, 20 as u32)
    let kept = atomic_compare_exchange(a, 0, 13 as u32, 30 as u32)
    let h = a
    println(f\"{sub} {add} {min} {max} {exchange} {anded} {ored} {xored} {swapped} {kept} {h[0]}\")
",
        "0 4294967295 5 5 4000000000 12 8 11 13 20 20",
    );
}

/// An atomic in a loop lands on the element its index picks each time.
#[test]
fn atomics_in_a_host_loop_count_into_the_elements_they_pick() {
    assert_runs_with_output(
        "
use system.io
use system.gpu.atomic
use system.collections.array

fn main()
    var hist = Array<Atomic<u32>, 3>()
    for i in 0..10
        atomic_add(hist, i % 3, 1 as u32)
    let h = hist
    println(f\"{h[0]} {h[1]} {h[2]}\")
",
        "4 3 3",
    );
}

/// A struct's `Atomic` buffer field is the buffer an atomic runs on.
#[test]
fn an_atomic_runs_on_a_buffer_field_of_a_host_struct() {
    assert_runs_with_output(
        "
use system.io
use system.gpu.atomic
use system.collections.array

struct Tally
    hits Array<Atomic<i32>, 2>
    label int

fn main()
    var t = Tally(hits: Array<Atomic<i32>, 2>(), label: 7)
    atomic_add(t.hits, 1, 3 as i32)
    let old = atomic_sub(t.hits, 1, 5 as i32)
    let h = t.hits
    println(f\"{old} {h[0]} {h[1]} {t.label}\")
",
        "3 0 -2 7",
    );
}

/// The two functions the host calls: `bump` runs an atomic on its
/// parameter, `bump_loud` does and then prints.
const BUMPS: &str = "
use system.io
use system.gpu.atomic
use system.collections.array

fn bump(hits Array<Atomic<u32>, 1>)
    atomic_add(hits, 0, 1 as u32)

fn bump_loud(hits Array<Atomic<u32>, 1>)
    atomic_add(hits, 0, 1 as u32)
    println(\"bumped\")
";

/// A function running an atomic on its parameter runs on the host buffer
/// its caller hands it, and the caller sees each write.
#[test]
fn a_function_running_an_atomic_on_its_parameter_runs_on_a_host_buffer() {
    assert_runs_with_output(
        &format!(
            "{BUMPS}
fn main()
    var hits = Array<Atomic<u32>, 1>()
    bump(hits)
    bump_loud(hits)
    let h = hits
    println(f\"<{{h[0]}}>\")
"
        ),
        "bumped\n<2>",
    );
}

/// A function handing its parameter on to one running an atomic runs on a
/// host buffer too, through a chain of any length.
#[test]
fn a_chain_handing_a_host_buffer_on_to_an_atomic_runs_each_link() {
    assert_runs_with_output(
        &format!(
            "{BUMPS}
fn bump_via(hits Array<Atomic<u32>, 1>)
    bump(hits)

fn bump_far(hits Array<Atomic<u32>, 1>)
    bump_via(hits)
    bump(hits)

fn main()
    var hits = Array<Atomic<u32>, 1>()
    bump_via(hits)
    bump_far(hits)
    let h = hits
    println(f\"<{{h[0]}}>\")
"
        ),
        "<3>",
    );
}

/// A function running an atomic on its parameter is a value like any other.
#[test]
fn a_function_running_an_atomic_on_its_parameter_is_a_host_value() {
    assert_runs_with_output(
        &format!(
            "{BUMPS}
fn main()
    var hits = Array<Atomic<u32>, 1>()
    let run = bump
    run(hits)
    run(hits)
    let h = hits
    println(f\"<{{h[0]}}>\")
"
        ),
        "<2>",
    );
}

/// The same function runs on the host with a host buffer and in a kernel
/// with a device buffer, in one program.
#[test]
fn a_function_running_an_atomic_runs_on_the_host_and_in_a_kernel_in_one_program() {
    let code = format!(
        "{BUMPS}
fn main()
    var hits = Array<Atomic<u32>, 1>()
    bump(hits)
    bump_loud(hits)
    let h = hits
    println(f\"<{{h[0]}}>\")
    gpu var dev = Array<Atomic<u32>, 1>()
    gpu forall i in 0..4
        bump(dev)
    let d = dev
    println(f\"<{{d[0]}}>\")
"
    );
    assert_builds(&code);
    super::helpers::assert_gpu_wgsl_valid(&code);
}

/// A host `forall` whose iterations each add into one element: every
/// iteration's add lands, however the passes are spread over threads.
#[test]
fn a_host_forall_running_an_atomic_counts_every_iteration() {
    assert_runs_with_output(
        "
use system.io
use system.gpu.atomic
use system.collections.array

fn main()
    var hits = Array<Atomic<u32>, 2>()
    forall i in 0..1000
        atomic_add(hits, i % 2, 1 as u32)
    let h = hits
    println(f\"<{h[0]} {h[1]}>\")
",
        "<500 500>",
    );
}

/// A host `forall` handing its buffer to a function running an atomic.
#[test]
fn a_host_forall_handing_its_buffer_to_a_function_running_an_atomic_counts_every_call() {
    assert_runs_with_output(
        &format!(
            "{BUMPS}
fn count_each(hits Array<Atomic<u32>, 1>)
    forall x in 0..300
        bump(hits)

fn main()
    var hits = Array<Atomic<u32>, 1>()
    count_each(hits)
    let h = hits
    println(f\"<{{h[0]}}>\")
"
        ),
        "<300>",
    );
}

/// An atomic past the buffer's end stops the program, as any
/// out-of-bounds element access does on the host.
#[test]
fn a_host_atomic_past_the_buffer_end_stops_the_program() {
    assert_runtime_error(
        "
use system.io
use system.gpu.atomic
use system.collections.array

fn pick() int
    return 5

fn main()
    var hits = Array<Atomic<u32>, 2>()
    atomic_add(hits, pick(), 1 as u32)
    let h = hits
    println(f\"<{h[0]}>\")
",
        "index out of bounds: the len is 2 but the index is 5",
    );
}

/// The copy-on-write copies `MIRI_RC_STATS` counted running `code`, which
/// must print `expected`.
fn copies_made(code: &str, expected: &str) -> usize {
    let result = crate::utils::miri_run_with_env_multiple(code, &[("MIRI_RC_STATS", "1")]);
    assert!(result.success, "the program failed:\n{}", result.output());
    assert_eq!(result.stdout.trim(), expected, "{}", result.output());
    let line = (result.stderr.lines())
        .find(|line| line.starts_with("MIRI_RC_STATS:"))
        .unwrap_or_else(|| panic!("no MIRI_RC_STATS line in:\n{}", result.stderr));
    (line.split_whitespace())
        .find_map(|field| field.strip_prefix("cow_copy="))
        .and_then(|count| count.parse().ok())
        .unwrap_or_else(|| panic!("no cow_copy count in {line}"))
}

/// An atomic writes its buffer, so a second name of the buffer keeps the
/// value it had: the written name is made its own first, and that copy is
/// counted like any copy a write forces.
#[test]
fn an_atomic_through_one_name_leaves_a_second_name_unchanged() {
    let copies = copies_made(
        "
use system.io
use system.gpu.atomic
use system.collections.array

fn main()
    var a = Array<Atomic<u32>, 2>()
    let b = a
    atomic_add(a, 0, 5 as u32)
    atomic_add(a, 1, 7 as u32)
    let ha = a
    let hb = b
    println(f\"{ha[0]} {ha[1]}\")
    println(f\"{hb[0]} {hb[1]}\")
",
        "5 7\n0 0",
    );
    assert_eq!(copies, 1);
}

/// A buffer no other name holds is written where it is, with no copy.
#[test]
fn an_atomic_on_a_buffer_no_other_name_holds_makes_no_copy() {
    let copies = copies_made(
        &format!(
            "{BUMPS}
fn main()
    var a = Array<Atomic<u32>, 1>()
    atomic_add(a, 0, 5 as u32)
    bump(a)
    bump(a)
    let ha = a
    println(f\"{{ha[0]}}\")
"
        ),
        "7",
    );
    assert_eq!(copies, 0);
}

/// A call handing a buffer to a function running an atomic on it makes the
/// caller's buffer its own first, so a second name keeps its value.
#[test]
fn a_call_running_an_atomic_on_a_shared_buffer_leaves_the_other_name_unchanged() {
    assert_runs_with_output(
        &format!(
            "{BUMPS}
fn main()
    var a = Array<Atomic<u32>, 1>()
    let b = a
    bump(a)
    bump(a)
    let ha = a
    let hb = b
    println(f\"<{{ha[0]}} {{hb[0]}}>\")
"
        ),
        "<2 0>",
    );
}

/// The same holds through a function that hands its parameter on to the
/// one running the atomic.
#[test]
fn a_chain_running_an_atomic_on_a_shared_buffer_leaves_the_other_name_unchanged() {
    assert_runs_with_output(
        &format!(
            "{BUMPS}
fn bump_via(hits Array<Atomic<u32>, 1>)
    bump(hits)

fn main()
    var a = Array<Atomic<u32>, 1>()
    let b = a
    bump_via(a)
    let ha = a
    let hb = b
    println(f\"<{{ha[0]}} {{hb[0]}}>\")
"
        ),
        "<1 0>",
    );
}

/// An atomic on a struct's buffer field leaves a second name of that
/// buffer unchanged.
#[test]
fn an_atomic_on_a_shared_buffer_field_leaves_the_other_name_unchanged() {
    assert_runs_with_output(
        "
use system.io
use system.gpu.atomic
use system.collections.array

struct Tally
    hits Array<Atomic<i32>, 2>

fn main()
    var t = Tally(hits: Array<Atomic<i32>, 2>())
    let kept = t.hits
    atomic_add(t.hits, 1, 3 as i32)
    let h = t.hits
    println(f\"<{h[1]} {kept[1]}>\")
",
        "<3 0>",
    );
}

/// Two parameters may name one buffer: every access is atomic, so both
/// writes land in it.
#[test]
fn a_buffer_handed_to_two_atomic_parameters_takes_both_writes() {
    assert_runs_with_output(
        "
use system.io
use system.gpu.atomic
use system.collections.array

fn count(seen Array<Atomic<u32>, 1>, hits Array<Atomic<u32>, 1>)
    atomic_add(seen, 0, 1 as u32)
    atomic_add(hits, 0, 1 as u32)

fn main()
    var hits = Array<Atomic<u32>, 1>()
    count(hits, hits)
    let h = hits
    println(f\"<{h[0]}>\")
",
        "<2>",
    );
}
