// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! GPU subgroup (warp) intrinsics: size, lane_id, shuffle_down.
//!
//! These tests verify:
//! - `kernel.warp.size` property read (u32, at runtime from subgroup_size builtin)
//! - `kernel.warp.lane_id` property read (u32, at runtime from subgroup_invocation_id builtin)
//! - `kernel.warp.shuffle_down(v, n)` method (compile-time literal offset n)

use super::device::assert_gpu_runs_with_output;
use super::helpers::{assert_gpu_wgsl_valid, compile_to_wgsl};

const RAISE_SHUFFLE_PAST_SUBGROUP: &str = "_thread_faults |= 16u;";
const SHUFFLE_PAST_SUBGROUP: &str =
    "warp shuffle past its subgroup: no lane is the offset away from another (MER_RT_022)";

#[test]
fn warp_size_property_emits_subgroup_size_builtin() {
    assert_gpu_wgsl_valid(
        "
use system.gpu
use system.collections.array

gpu fn warp_size_kernel(dst out Array<i32, 32>)
    let size = kernel.warp.size
    dst[kernel.global_idx.x] = size as i32

fn main()
    gpu var dst = Array<i32,32>()
    warp_size_kernel(out dst).launch(Dim3(1, 1, 1), Dim3(32, 1, 1))
",
    );
}

#[test]
fn warp_lane_id_property_emits_subgroup_invocation_id_builtin() {
    assert_gpu_wgsl_valid(
        "
use system.gpu
use system.collections.array

gpu fn lane_id_kernel(dst out Array<i32, 32>)
    let lane = kernel.warp.lane_id
    dst[kernel.thread_idx.x] = lane as i32

fn main()
    gpu var dst = Array<i32,32>()
    lane_id_kernel(out dst).launch(Dim3(1, 1, 1), Dim3(32, 1, 1))
",
    );
}

#[test]
fn warp_shuffle_down_method_emits_subgroup_shuffle_down() {
    assert_gpu_wgsl_valid(
        "
use system.gpu
use system.collections.array

gpu fn shuffle_kernel(src Array<int, 32>, dst out Array<int, 32>)
    let v = src[kernel.warp.lane_id]
    let shuffled = kernel.warp.shuffle_down(v, 1)
    dst[kernel.thread_idx.x] = shuffled

fn main()
    gpu let src = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32]
    gpu var dst = Array<int,32>()
    shuffle_kernel(src, out dst).launch(Dim3(1, 1, 1), Dim3(32, 1, 1))
",
    );
}

#[test]
fn a_shuffle_200_lanes_down_is_refused() {
    use super::super::utils::assert_compiler_error;
    assert_compiler_error(
        "
use system.gpu
use system.collections.array

gpu fn bad_shuffle_big_offset(dst out Array<int, 1>)
    let v = 0
    dst[0] = kernel.warp.shuffle_down(v, 200)

fn main()
    gpu var dst = Array<int,1>()
    bad_shuffle_big_offset(out dst).launch(Dim3(1, 1, 1), Dim3(1, 1, 1))
",
        "shuffle offset 200 is outside the largest subgroup a device has",
    );
}

#[test]
fn warp_shuffle_non_literal_offset_rejected() {
    use super::super::utils::assert_compiler_error;
    assert_compiler_error(
        "
use system.gpu
use system.collections.array

gpu fn bad_shuffle_var_offset(n int, dst out Array<int, 1>)
    let v = 0
    dst[0] = kernel.warp.shuffle_down(v, n)

fn main()
    gpu var dst = Array<int,1>()
    bad_shuffle_var_offset(5, out dst).launch(Dim3(1, 1, 1), Dim3(1, 1, 1))
",
        "must be a compile-time literal",
    );
}

/// Metal value test: warp size on this box (Apple Metal = 32 subgroup size).
/// This test documents and guards the assumption that the reduction tests rely on.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn warp_size_is_32_on_metal() {
    assert_gpu_runs_with_output(
        "
use system.gpu
use system.collections.array

gpu fn probe_warp_size(dst out Array<int, 32>)
    let size = kernel.warp.size
    dst[kernel.thread_idx.x] = size as i32

fn main()
    gpu var dst = Array<int,32>()
    probe_warp_size(out dst).launch(Dim3(1, 1, 1), Dim3(32, 1, 1))
    let result = dst
    println(f'{result[0]}')
",
        "32",
    );
}

/// Metal value test: lane_id is the invocation's position within the subgroup.
/// A 32-thread block has lanes 0..31; each lane reads its own index.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn warp_lane_id_0_to_31_in_32_thread_block() {
    assert_gpu_runs_with_output(
        "
use system.gpu
use system.collections.array

gpu fn probe_lane_ids(dst out Array<int, 32>)
    let lane = kernel.warp.lane_id
    dst[kernel.thread_idx.x] = lane as i32

fn main()
    gpu var dst = Array<int,32>()
    probe_lane_ids(out dst).launch(Dim3(1, 1, 1), Dim3(32, 1, 1))
    let result = dst
    println(f'{result[0]} {result[1]} {result[2]} {result[3]} {result[4]} {result[5]} {result[6]} {result[7]} {result[8]} {result[9]} {result[10]} {result[11]} {result[12]} {result[13]} {result[14]} {result[15]} {result[16]} {result[17]} {result[18]} {result[19]} {result[20]} {result[21]} {result[22]} {result[23]} {result[24]} {result[25]} {result[26]} {result[27]} {result[28]} {result[29]} {result[30]} {result[31]}')
",
        "0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31",
    );
}

/// Metal value test: shuffle reduction.
/// Single 32-thread block (one subgroup). Each lane has value (lane_id + 1).
/// Tree-reduce with offsets 16, 8, 4, 2, 1 → lane 0 has sum of all input values.
/// Each thread stores its own partial sum, and element 0 is lane 0's.
/// Sum of 1..32 = 528.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn warp_shuffle_reduction_sum_1_to_32_equals_528() {
    assert_gpu_runs_with_output(
        "
use system.gpu
use system.collections.array

gpu fn warp_reduce_sum(input Array<int, 32>, dst out Array<int, 32>)
    let lane = kernel.warp.lane_id
    var v = input[lane]

    v = v + kernel.warp.shuffle_down(v, 16)
    v = v + kernel.warp.shuffle_down(v, 8)
    v = v + kernel.warp.shuffle_down(v, 4)
    v = v + kernel.warp.shuffle_down(v, 2)
    v = v + kernel.warp.shuffle_down(v, 1)

    dst[kernel.thread_idx.x] = v

fn main()
    gpu let input = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32]
    gpu var dst = Array<int,32>()
    warp_reduce_sum(input, out dst).launch(Dim3(1, 1, 1), Dim3(32, 1, 1))
    let result = dst
    println(f'{result[0]}')
",
        "528",
    );
}

/// Metal value test: shuffle reduction with f32.
/// Same pattern but with floats: all-ones f32 array, sum should be 32.0.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn warp_shuffle_reduction_float_all_ones_equals_32() {
    assert_gpu_runs_with_output(
        "
use system.gpu
use system.collections.array

gpu fn warp_reduce_sum_f32(input Array<f32, 32>, dst out Array<f32, 32>)
    let lane = kernel.warp.lane_id
    var v = input[lane]

    v = v + kernel.warp.shuffle_down(v, 16)
    v = v + kernel.warp.shuffle_down(v, 8)
    v = v + kernel.warp.shuffle_down(v, 4)
    v = v + kernel.warp.shuffle_down(v, 2)
    v = v + kernel.warp.shuffle_down(v, 1)

    dst[kernel.thread_idx.x] = v

fn main()
    gpu let input = [1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0]
    gpu var dst = Array<f32,32>()
    warp_reduce_sum_f32(input, out dst).launch(Dim3(1, 1, 1), Dim3(32, 1, 1))
    let result = dst
    println(f'{result[0]}')
",
        "32.0",
    );
}

/// No device has a subgroup wider than 128 lanes, so a shuffle 128 lanes down
/// never finds its source lane: the value it reads is unspecified everywhere.
#[test]
fn a_shuffle_128_lanes_down_reads_no_lane_and_is_refused() {
    use super::super::utils::assert_compiler_error;
    assert_compiler_error(
        "
use system.gpu
use system.collections.array

gpu fn far_shuffle(dst out Array<int, 128>)
    let v = 1
    dst[kernel.thread_idx.x] = kernel.warp.shuffle_down(v, 128)

fn main()
    gpu var dst = Array<int,128>()
    far_shuffle(out dst).launch(Dim3(1, 1, 1), Dim3(128, 1, 1))
",
        "shuffle offset 128 is outside the largest subgroup a device has: an offset runs from 0 to 127",
    );
}

/// A launch of one `block` of threads, each storing the value it reads
/// `offset` lanes down in its own element: the block is 8 wide when it has a
/// second axis, and holds at most 32 threads.
fn shuffle_in_block(offset: u32, block: &str) -> String {
    format!(
        "
use system.gpu
use system.collections.array

gpu fn block_shuffle(dst out Array<int, 32>)
    let v = 1
    dst[kernel.thread_idx.x + 8 * kernel.thread_idx.y] = kernel.warp.shuffle_down(v, {offset})

fn main()
    gpu var dst = Array<int,32>()
    block_shuffle(out dst).launch(Dim3(1, 1, 1), {block})
"
    )
}

/// A subgroup never spans two blocks, so in a block of 16 threads the lane 16
/// places down from any lane is never in its subgroup, on every device: the
/// shuffle is refused where it is written, naming the block and a repair.
#[test]
fn a_shuffle_as_far_down_as_the_block_is_wide_is_refused() {
    use super::super::utils::assert_refused_at;
    let source = shuffle_in_block(16, "Dim3(16, 1, 1)");
    let diagnostic = assert_refused_at(&source, "MER_TAR_001", "shuffle_down(v, 16)");
    assert!(
        diagnostic.message.contains("16 lanes down")
            && diagnostic.message.contains("`block_shuffle`")
            && diagnostic.message.contains("blocks of 16 threads"),
        "{}",
        diagnostic.message
    );
    let help = diagnostic.help.unwrap_or_default();
    assert!(help.contains("below 16"), "{help}");
}

/// A lane has no index in its subgroup in a block with more than one axis,
/// and a shuffle checks its source against that index, so a shuffle in a
/// block of 8 by 2 threads is refused where it is written, with the one-axis
/// block of the same size as the repair.
#[test]
fn a_shuffle_in_a_two_axis_block_is_refused() {
    use super::super::utils::assert_refused_at;
    let source = shuffle_in_block(4, "Dim3(8, 2, 1)");
    let diagnostic = assert_refused_at(&source, "MER_TAR_002", "shuffle_down(v, 4)");
    assert!(
        diagnostic.message.contains("blocks of 8 by 2 by 1 threads")
            && diagnostic.message.contains("more than one axis"),
        "{}",
        diagnostic.message
    );
    let help = diagnostic.help.unwrap_or_default();
    assert!(help.contains("`Dim3(16, 1, 1)`"), "{help}");
}

/// Reading the lane index in a two-axis block is refused the same way,
/// rather than reaching the device as a shader it refuses to create.
#[test]
fn the_lane_index_in_a_two_axis_block_is_refused() {
    use super::super::utils::assert_refused_at;
    let source = "
use system.gpu
use system.collections.array

gpu fn lanes(dst out Array<int, 16>)
    dst[kernel.thread_idx.x + 8 * kernel.thread_idx.y] = kernel.warp.lane_id as int

fn main()
    gpu var dst = Array<int,16>()
    lanes(out dst).launch(Dim3(1, 1, 1), Dim3(8, 2, 1))
";
    let diagnostic = assert_refused_at(source, "MER_TAR_002", "kernel.warp.lane_id as int");
    assert!(
        diagnostic.message.contains("reads `kernel.warp.lane_id`"),
        "{}",
        diagnostic.message
    );
}

/// An offset below the block's size can find its source lane, so it compiles.
#[test]
fn a_shuffle_less_far_down_than_the_block_is_wide_compiles() {
    assert_gpu_wgsl_valid(&shuffle_in_block(8, "Dim3(16, 1, 1)"));
}

/// The tree reduction over one block of `threads` threads, each starting
/// from its lane's input, storing every lane's partial sum and printing the
/// partial sums of lanes 0, 16 and 31.
fn reduction_in_block(threads: u32) -> String {
    format!(
        "
use system.gpu
use system.collections.array

gpu fn reduce(dst out Array<int, {threads}>)
    var v = (kernel.warp.lane_id + 1) as int

    v = v + kernel.warp.shuffle_down(v, 16)
    v = v + kernel.warp.shuffle_down(v, 8)
    v = v + kernel.warp.shuffle_down(v, 4)
    v = v + kernel.warp.shuffle_down(v, 2)
    v = v + kernel.warp.shuffle_down(v, 1)

    dst[kernel.thread_idx.x] = v

fn main()
    gpu var dst = Array<int,{threads}>()
    reduce(out dst).launch(Dim3(1, 1, 1), Dim3({threads}, 1, 1))
    let result = dst
    println(f'{{result[0]}} {{result[16]}} {{result[31]}}')
"
    )
}

/// A shuffle is emitted as a call to a helper that reads the running lanes
/// from a ballot, hands a lane its own value when the lane it reads from is
/// not running, and records the shuffle fault when no lane is the offset away
/// from another.
#[test]
fn a_shuffle_is_checked_against_the_running_lanes_of_its_subgroup() {
    let source = reduction_in_block(32);
    let wgsl = compile_to_wgsl(&source);
    assert!(wgsl.contains("_checked_shuffle_down__i32("), "{wgsl}");
    assert!(wgsl.contains(", 16u, SUBGROUP_INVOCATION_ID)"), "{wgsl}");
    assert!(wgsl.contains("subgroupBallot(true)"), "{wgsl}");
    assert!(wgsl.contains("if (lanes <= delta) {"), "{wgsl}");
    assert!(wgsl.contains(RAISE_SHUFFLE_PAST_SUBGROUP), "{wgsl}");
    assert!(
        wgsl.contains("return select(value, subgroupShuffleDown(value, delta), served);"),
        "{wgsl}"
    );
    assert_gpu_wgsl_valid(&source);
}

/// The helper is defined once per type shuffled: a float is shuffled as a
/// float.
#[test]
fn a_float_shuffle_is_checked_as_a_float() {
    let wgsl = compile_to_wgsl(
        "
use system.gpu
use system.collections.array

gpu fn reduce_f32(dst out Array<f32, 32>)
    var v = 1.0 as f32
    v = v + kernel.warp.shuffle_down(v, 1)
    dst[kernel.thread_idx.x] = v

fn main()
    gpu var dst = Array<f32,32>()
    reduce_f32(out dst).launch(Dim3(1, 1, 1), Dim3(32, 1, 1))
",
    );
    assert!(
        wgsl.contains("fn _checked_shuffle_down__f32(value: f32, delta: u32, lane: u32) -> f32"),
        "{wgsl}"
    );
}

/// On a 32-lane subgroup every lane's partial sum is defined: a lane whose
/// source is past the subgroup adds its own value, so lane 16 holds
/// 17+...+32 plus its own repeats and lane 31 holds 32 doubled five times.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn every_lane_of_a_warp_reduction_holds_a_defined_value() {
    assert_gpu_runs_with_output(&reduction_in_block(32), "528 784 1024");
}

/// A block of 48 threads on a 32-lane device runs a second subgroup of 16
/// lanes, in which no lane is 16 away from another: the shuffle by 16 would
/// hand each of them its own value back, so the program stops.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_shuffle_no_lane_of_a_partly_filled_subgroup_can_serve_stops_the_program() {
    use super::super::utils::assert_runtime_error;
    assert_runtime_error(&reduction_in_block(48), SHUFFLE_PAST_SUBGROUP);
}
