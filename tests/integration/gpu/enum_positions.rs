// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! An enum without payloads converts to its position in device code as on
//! the host: `kind as int` is the order its variant is declared in, so it
//! indexes a constant table or an atomic counter in a kernel.
//!
//! The way back, `n as Kind?`, builds an optional, and device code holds no
//! optional, so it is refused there and written on the host.

use super::device::assert_gpu_runs_with_output;
use super::helpers::assert_gpu_wgsl_valid;
use crate::integration::utils::assert_refused_at;

/// `Kind` declares its variants in an order sorting their names would not
/// give, and `kind_of` picks one per thread.
const KIND: &str = "
use system.gpu
use system.gpu.atomic
use system.collections.array

enum Kind
    Scout
    Brute
    Darter

fn kind_of(i int) Kind
    Kind.Darter if i % 3 == 2 else (Kind.Brute if i % 3 == 1 else Kind.Scout)
";

/// `KIND` followed by `body`.
fn with_kind(body: &str) -> String {
    format!("{KIND}\n{body}")
}

/// Each thread stores its kind's position at three widths, in the kernel
/// and in a function the kernel calls.
fn positions() -> String {
    with_kind(
        "
fn position(k Kind) i32
    k as i32

fn main()
    gpu var seen = Array<int, 6>()
    gpu var narrow = Array<u32, 6>()
    gpu var called = Array<i32, 6>()
    gpu forall i in 0..6
        let k = kind_of(i)
        seen[i] = k as int
        narrow[i] = k as u32
        called[i] = position(k)
    let s = seen
    let n = narrow
    let c = called
    println(f'{s[0]} {s[1]} {s[2]} {s[3]} {s[4]} {s[5]}')
    println(f'{n[0]} {n[1]} {n[2]} {c[3]} {c[4]} {c[5]}')
",
    )
}

#[test]
fn an_enum_position_in_a_kernel_emits_valid_wgsl() {
    assert_gpu_wgsl_valid(&positions());
}

#[test]
fn an_enum_converts_to_its_declared_position_in_a_kernel() {
    assert_gpu_runs_with_output(&positions(), "0 1 2 0 1 2\n0 1 2 0 1 2");
}

fn constant_table() -> String {
    with_kind(
        "
const SIZE = [10, 20, 30]

fn main()
    gpu var sizes = Array<int, 6>()
    gpu forall i in 0..6
        sizes[i] = SIZE[kind_of(i) as int]
    let s = sizes
    println(f'{s[0]} {s[1]} {s[2]} {s[3]} {s[4]} {s[5]}')
",
    )
}

#[test]
fn an_enum_position_indexes_a_constant_table_in_a_kernel() {
    assert_gpu_wgsl_valid(&constant_table());
    assert_gpu_runs_with_output(&constant_table(), "10 20 30 10 20 30");
}

/// Seven threads count their kinds: three scouts, two brutes, two darters.
fn atomic_counts() -> String {
    with_kind(
        "
fn main()
    gpu var counts = Array<Atomic<u32>, 3>()
    gpu forall i in 0..7
        atomic_add(counts, kind_of(i) as int, 1 as u32)
    let c = counts
    println(f'{c[0]} {c[1]} {c[2]}')
",
    )
}

#[test]
fn an_enum_position_indexes_an_atomic_counter_in_a_kernel() {
    assert_gpu_wgsl_valid(&atomic_counts());
    assert_gpu_runs_with_output(&atomic_counts(), "3 2 2");
}

/// A position past the 32-bit lane a kernel holds an integer in is refused
/// there, as for any integer cast.
#[test]
fn an_enum_position_cast_to_a_wide_integer_is_refused_in_a_kernel() {
    let source = with_kind(
        "
fn main()
    gpu var seen = Array<int, 6>()
    gpu forall i in 0..6
        let wide = kind_of(i) as u64
        seen[i] = 1
",
    );
    assert_refused_at(&source, "MER_TAR_002", "let wide");
}

/// Device code holds no optional, so the way back is refused in a kernel,
/// bound or matched at once.
#[test]
fn reading_a_position_back_is_refused_in_a_kernel() {
    for (body, marker) in [
        ("        let k = i as Kind?\n        seen[i] = 1\n", "let k"),
        (
            "        match i as Kind?\n            Some(Kind.Brute): seen[i] = 1\n            _: seen[i] = 0\n",
            "match i as Kind?",
        ),
    ] {
        let source = with_kind(&format!(
            "fn main()\n    gpu var seen = Array<int, 6>()\n    gpu forall i in 0..6\n{body}"
        ));
        assert_refused_at(&source, "MER_TAR_008", marker);
    }
}

/// A function only a kernel calls runs on the device, so the way back is
/// refused there too, and the host keeps it in a function it calls itself.
#[test]
fn reading_a_position_back_is_refused_in_a_function_a_kernel_calls() {
    let source = with_kind(
        "
fn is_brute(i int) int
    match i as Kind?
        Some(Kind.Brute): 1
        _: 0

fn main()
    gpu var seen = Array<int, 6>()
    gpu forall i in 0..6
        seen[i] = is_brute(i)
",
    );
    let diagnostic = assert_refused_at(&source, "MER_TAR_008", "match i as Kind?");
    assert!(
        diagnostic.message.contains("`is_brute` runs on the device"),
        "{}",
        diagnostic.message
    );
}

/// A kernel storing `Tile.V{last} as {target}`, `Tile` declaring `count`
/// variants.
fn narrow_kernel(count: usize, target: &str, last: usize) -> String {
    let variants: String = (0..count).map(|at| format!("    V{at}\n")).collect();
    format!(
        "
use system.gpu
use system.collections.array

enum Tile
{variants}
fn main()
    gpu var seen = Array<int, 2>()
    gpu forall i in 0..2
        let t = Tile.V{last} if i == 1 else Tile.V0
        seen[i] = (t as {target}) as int
    let s = seen
    println(f'{{s[0]}} {{s[1]}}')
"
    )
}

/// In a kernel as on the host, a narrow target holds every position up to
/// its last value and is refused one variant past it.
#[test]
fn a_narrow_target_is_judged_by_the_last_position_in_a_kernel() {
    for (count, target, last) in [(128, "i8", 127), (256, "u8", 255)] {
        let source = narrow_kernel(count, target, last);
        assert_gpu_wgsl_valid(&source);
        assert_gpu_runs_with_output(&source, &format!("0 {last}"));
    }
    for (count, target) in [(129, "i8"), (257, "u8")] {
        let source = narrow_kernel(count, target, 0);
        let diagnostic = assert_refused_at(&source, "MER_TYP_063", "seen[i] = (t as");
        assert!(
            diagnostic.message.contains("does not fit in"),
            "{}",
            diagnostic.message
        );
    }
}
