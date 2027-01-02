// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! `swap(out a, out b)` of two `gpu var` buffers exchanges which buffer each
//! name denotes. Every launch, readback and release after it goes by the new
//! meaning of the name, and nothing is copied: neither the elements between
//! the two buffers, nor either buffer to or from the host.

use super::device::require_gpu_int64;
use super::utils::*;
use crate::utils::miri_check_json;

/// Game of Life on a 6×6 torus, one glider, in the form the device writes a
/// double buffer.
const LIFE: &str = r#"
use system.io
use system.gpu
use system.memory
use system.collections.array

const SIDE = 6
const CELLS = SIDE * SIDE

fn rule(grid Array<int, CELLS>, i int) int
    let x = i % SIDE
    let y = i / SIDE
    var n = 0
    for dy in 0..3
        for dx in 0..3
            if dx != 1 or dy != 1
                n = n + grid[((y + dy + SIDE - 1) % SIDE) * SIDE + (x + dx + SIDE - 1) % SIDE]
    if n == 3
        return 1
    return grid[i] if n == 2 else 0
"#;

/// The glider after eight generations: each four move it one cell down and one
/// to the right.
const GLIDER_AFTER_EIGHT: &str = "......\n......\n...X..\n....X.\n..XXX.\n......";

const SHOW: &str = r#"
    let host = grid
    for y in 0..SIDE
        var line = ""
        for x in 0..SIDE
            line = line + ("X" if host[y * SIDE + x] == 1 else ".")
        println(line)
"#;

const SEED: &str = r#"
fn main()
    gpu var grid = Array<int, CELLS>()
    gpu var next = Array<int, CELLS>()
    forall i in 0..CELLS
        grid[i] = 1 if i == 1 or i == 8 or i == 12 or i == 13 or i == 14 else 0
"#;

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn life_advances_through_a_host_loop_of_steps() {
    require_gpu_int64();
    let steps = "    for _ in 0..8
        forall i in 0..CELLS
            next[i] = rule(grid, i)
        swap(out grid, out next)
";
    assert_runs_with_output(&format!("{LIFE}{SEED}{steps}{SHOW}"), GLIDER_AFTER_EIGHT);
}

/// A step a frame for eight frames, and eight steps in one frame.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn life_advances_through_gpu_frames_however_the_steps_are_cut() {
    require_gpu_int64();
    let eight_frames = "    for _ in 0..8
        gpu frame
            forall i in 0..CELLS
                next[i] = rule(grid, i)
            swap(out grid, out next)
";
    let one_frame = "    gpu frame
        for _ in 0..8
            forall i in 0..CELLS
                next[i] = rule(grid, i)
            swap(out grid, out next)
";
    for steps in [eight_frames, one_frame] {
        assert_runs_with_output(&format!("{LIFE}{SEED}{steps}{SHOW}"), GLIDER_AFTER_EIGHT);
    }
}

/// An odd number of swaps leaves each name with the other's buffer; both read
/// back what their own buffer holds, and are released once each.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn both_names_read_back_the_exchanged_buffers_and_no_element_moves() {
    require_gpu_int64();
    assert_runs_with_output(
        r#"
use system.io
use system.gpu
use system.memory

fn work()
    gpu var a = [0, 0, 0, 0]
    gpu var b = [0, 0, 0, 0]
    forall i in 0..4
        a[i] = i + 1
    forall i in 0..4
        b[i] = (i + 1) * 10
    gpu_reset_telemetry()
    swap(out a, out b)
    println(f"launches {gpu_launches()} uploads {gpu_uploads()} readbacks {gpu_readbacks()}")
    let x = a
    let y = b
    println(f"{x[0]} {x[3]} {y[0]} {y[3]}")
    forall i in 0..4
        a[i] = a[i] + 1
    let z = a
    let w = b
    println(f"{z[0]} {z[3]} {w[0]} {w[3]}")

fn main()
    work()
    println(f"releases {gpu_releases()}")
"#,
        "launches 0 uploads 0 readbacks 0\n10 40 1 4\n11 41 1 4\nreleases 2",
    );
}

/// A value read back before the exchange is the host's own.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_readback_before_the_swap_is_not_moved_by_it() {
    require_gpu_int64();
    assert_runs_with_output(
        r#"
use system.io
use system.memory

fn main()
    gpu var a = [1, 1]
    gpu var b = [2, 2]
    forall i in 0..2
        a[i] = a[i] + 2
    let before = a
    swap(out a, out b)
    let after = a
    let other = b
    println(f"{before[0]} {after[0]} {other[0]}")
"#,
        "3 2 3",
    );
}

/// Two buffers no kernel has touched hold their initial values, which the
/// exchange exchanges all the same.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn buffers_no_kernel_has_bound_exchange_their_initial_values() {
    require_gpu_int64();
    assert_runs_with_output(
        r#"
use system.io
use system.memory

fn main()
    gpu var a = [1, 2]
    gpu var b = [3, 4]
    swap(out a, out b)
    forall i in 0..2
        b[i] = b[i] + 10
    let x = a
    let y = b
    println(f"{x[0]} {x[1]} {y[0]} {y[1]}")
"#,
        "3 4 11 12",
    );
}

/// The branch is taken once: the exchange holds for what runs after it.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_swap_in_a_branch_outside_a_frame_happens_when_the_branch_is_taken() {
    require_gpu_int64();
    assert_runs_with_output(
        r#"
use system.io
use system.memory

fn main()
    gpu var a = [0, 0]
    gpu var b = [0, 0]
    forall i in 0..2
        a[i] = 1
    forall i in 0..2
        b[i] = 2
    for k in 0..3
        if k == 1
            swap(out a, out b)
        forall i in 0..2
            a[i] = a[i] * 10
    let x = a
    let y = b
    println(f"{x[0]} {y[0]}")
"#,
        "200 10",
    );
}

/// A buffer swapped out of an inner scope lives on under the outer name, and
/// the one swapped in is released where the inner name ends: one release each
/// time round the loop, and the last buffer at the end.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn buffers_of_two_scopes_exchange_and_each_is_released_once() {
    require_gpu_int64();
    assert_runs_with_output(
        r#"
use system.io
use system.gpu
use system.memory

fn work()
    gpu var kept = [0, 0]
    forall i in 0..2
        kept[i] = 100
    for k in 0..3
        gpu var fresh = [0, 0]
        forall i in 0..2
            fresh[i] = kept[i] + k + 1
        swap(out kept, out fresh)
    println(f"released {gpu_releases()}")
    let host = kept
    println(f"{host[0]} {host[1]}")

fn main()
    gpu_reset_telemetry()
    work()
    println(f"released {gpu_releases()}")
"#,
        "released 3\n106 106\nreleased 4",
    );
}

/// Each activation of a recursive function exchanges its own two buffers.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_recursive_activation_exchanges_only_its_own_buffers() {
    require_gpu_int64();
    assert_runs_with_output(
        r#"
use system.io
use system.memory

fn level(depth int)
    gpu var a = [0, 0]
    gpu var b = [0, 0]
    forall i in 0..2
        a[i] = depth * 10
    forall i in 0..2
        b[i] = depth * 10 + 1
    if depth % 2 == 1
        swap(out a, out b)
    if depth > 0
        level(depth - 1)
    let x = a
    let y = b
    println(f"{depth}: {x[0]} {y[0]}")

fn main()
    level(2)
"#,
        "0: 0 1\n1: 11 10\n2: 20 21",
    );
}

/// Asserts `source` has one error, with `code` and `message`, whose help holds
/// `repair`.
fn assert_sole_refusal(source: &str, code: &str, message: &str, repair: &str) {
    let envelope = miri_check_json(source);
    let errors: Vec<_> = (envelope.diagnostics.iter())
        .filter(|d| d.severity == "error")
        .collect();
    let [diagnostic] = errors.as_slice() else {
        panic!("one refusal expected, got {errors:#?} for:\n{source}");
    };
    assert_eq!(diagnostic.code.as_deref(), Some(code), "{diagnostic:#?}");
    assert_eq!(diagnostic.message, message, "{diagnostic:#?}");
    let help = diagnostic.help.as_deref().unwrap_or_default();
    assert!(help.contains(repair), "{diagnostic:#?}");
}

fn program(declarations: &str, call: &str) -> String {
    format!(
        "use system.memory\nuse system.collections.array\n\nstruct Two\n    x int\n    y int\n\nfn main()\n{declarations}    {call}\n"
    )
}

#[test]
fn buffers_of_two_sizes_are_refused_with_the_declaration_that_fits() {
    assert_sole_refusal(
        &program(
            "    gpu var a = Array<f32, 4>()\n    gpu var b = Array<f32, 8>()\n",
            "swap(out a, out b)",
        ),
        "MER_TYP_002",
        "two device buffers are exchanged only at one type and size: expected [f32; 4], got [f32; 8]",
        "gpu var b = ",
    );
}

#[test]
fn buffers_of_two_element_types_are_refused() {
    assert_sole_refusal(
        &program(
            "    gpu var a = Array<f32, 4>()\n    gpu var b = Array<i32, 4>()\n",
            "swap(out a, out b)",
        ),
        "MER_TYP_002",
        "two device buffers are exchanged only at one type and size: expected [f32; 4], got [i32; 4]",
        "gpu var b = ",
    );
}

#[test]
fn a_device_buffer_and_a_host_array_are_refused_either_way_round() {
    for call in ["swap(out a, out h)", "swap(out h, out a)"] {
        assert_sole_refusal(
            &program("    gpu var a = [1, 2]\n    var h = [3, 4]\n", call),
            "MER_TAR_006",
            "'a' is a device buffer and the value it is exchanged with is held by the host: an exchange moves no element between the two",
            "`values = a` reads it back",
        );
    }
}

#[test]
fn a_device_scalar_and_a_device_struct_are_refused() {
    for declaration in ["5", "Two(x: 1, y: 2)"] {
        let declarations =
            format!("    gpu var a = {declaration}\n    gpu var b = {declaration}\n");
        assert_sole_refusal(
            &program(&declarations, "swap(out a, out b)"),
            "MER_TAR_006",
            "'a' is not a device buffer with a name of its own, so its value cannot be exchanged with another's on the device",
            "only two `gpu var` arrays are exchanged on the device",
        );
    }
}

/// A buffer whose declaration is refused is reported there alone.
#[test]
fn a_buffer_of_an_unknown_type_is_reported_where_it_is_declared() {
    let envelope = miri_check_json(&program(
        "    gpu var a = Arrey<f32, 4>()\n    gpu var b = Array<f32, 4>()\n",
        "swap(out a, out b)",
    ));
    let codes: Vec<_> = (envelope.diagnostics.iter())
        .filter(|d| d.severity == "error")
        .filter_map(|d| d.code.as_deref())
        .collect();
    assert_eq!(codes, ["MER_TYP_034"], "{envelope:#?}");
}

#[test]
fn a_gpu_let_is_refused_as_any_out_argument_of_a_let_is() {
    let envelope = miri_check_json(&program(
        "    gpu let a = [1, 2]\n    gpu var b = [3, 4]\n",
        "swap(out a, out b)",
    ));
    let codes: Vec<_> = (envelope.diagnostics.iter())
        .filter(|d| d.severity == "error")
        .filter_map(|d| d.code.as_deref())
        .collect();
    assert_eq!(codes, ["MER_TYP_042"], "{envelope:#?}");
}

#[test]
fn one_buffer_twice_is_refused_as_any_two_out_arguments_are() {
    let envelope = miri_check_json(&program("    gpu var a = [1, 2]\n", "swap(out a, out a)"));
    let codes: Vec<_> = (envelope.diagnostics.iter())
        .filter(|d| d.severity == "error")
        .filter_map(|d| d.code.as_deref())
        .collect();
    assert_eq!(codes, ["MER_TYP_066"], "{envelope:#?}");
}

/// A function taking two arrays `out` runs on the host, so a device buffer
/// reaches it nowhere: the buffers are exchanged where they are declared.
#[test]
fn a_buffer_handed_to_a_host_function_that_swaps_is_refused_at_the_call() {
    assert_compiler_error(
        r#"
use system.memory

fn trade(a out [int; 2], b out [int; 2])
    swap(out a, out b)

fn main()
    gpu var a = [1, 2]
    gpu var b = [3, 4]
    trade(out a, out b)
"#,
        "MER_TAR_006",
    );
}

/// A kernel has no name to rebind: its buffers are bound before it starts.
#[test]
fn a_swap_of_buffers_inside_a_kernel_is_refused() {
    let envelope = miri_check_json(
        r#"
use system.memory

fn main()
    gpu var a = [1, 2]
    gpu var b = [3, 4]
    forall i in 0..2
        swap(out a, out b)
"#,
    );
    assert!(!envelope.ok, "{envelope:#?}");
}
