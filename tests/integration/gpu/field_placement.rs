// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Where a plain `forall` over the fields of a struct runs.
//!
//! A plain `forall` runs on the device when its body names a gpu-resident
//! binding, and on the host otherwise. A field of a gpu-resident struct is
//! such a binding, so a loop reaching a buffer through one is placed, checked
//! and launched as a loop over a loose buffer is: written in place, or in a
//! function the struct or the field is handed to. The struct's shape decides
//! nothing: one held on the host keeps its loops there.

use super::device::{assert_gpu_runs_with_output, gpu_float_available};
use super::helpers::{assert_gpu_wgsl_valid, compile_project_to_wgsl, kernel_count};
use crate::integration::utils::{
    assert_compiler_error, assert_project_runs_with_output, assert_refused_at,
    assert_runs_with_output, assert_runtime_error,
};

/// A struct of two arrays and a number, and a `main` holding `body`.
fn bloom(body: &str) -> String {
    let body = body.replace('\n', "\n    ");
    format!(
        "
use system.collections.array

struct Bloom
    spots Array<f32, 4>
    glow Array<f32, 4>
    gain f32

fn main()
    {body}
"
    )
}

const GPU_BLOOM: &str =
    "gpu var b = Bloom(spots: [1.0, 2.0, 3.0, 4.0], glow: Array<f32, 4>(), gain: 2.0)";

/// Asserts `source` compiles `kernels` kernels and prints `expected`.
fn assert_on_device(source: &str, kernels: usize, expected: &str) {
    assert_eq!(kernel_count(source), kernels, "{source}");
    assert_gpu_wgsl_valid(source);
    assert_gpu_runs_with_output(source, expected);
}

/// Asserts every loop of `source` runs on the host, and it prints `expected`.
fn assert_on_host(source: &str, expected: &str) {
    assert_eq!(kernel_count(source), 0, "{source}");
    assert_runs_with_output(source, expected);
}

#[test]
fn a_plain_forall_running_an_atomic_on_a_field_runs_on_the_device() {
    assert_on_device(
        "
use system.gpu.atomic
use system.collections.array

struct Tally
    hits Array<Atomic<u32>, 1>

fn main()
    gpu var t = Tally(hits: Array<Atomic<u32>, 1>())
    forall x in 0..3
        atomic_add(t.hits, 0, 1 as u32)
    let h = t.hits
    println(f'<{h[0]}>')
",
        1,
        "<3>",
    );
}

#[test]
fn a_plain_forall_reading_and_writing_fields_runs_on_the_device() {
    let source = bloom(&format!(
        "{GPU_BLOOM}
forall i in 0..4
    b.glow[i] = b.spots[i] * b.gain
let g = b.glow
println(f'{{g[0]}} {{g[3]}}')"
    ));
    assert_on_device(&source, 1, "2.0 8.0");
}

#[test]
fn a_plain_forall_only_reading_a_field_runs_on_the_device() {
    let source = bloom(&format!(
        "{GPU_BLOOM}
gpu var out = Array<f32, 4>()
forall i in 0..4
    out[i] = b.spots[i] + 1.0
let g = out
println(f'{{g[0]}} {{g[3]}}')"
    ));
    assert_on_device(&source, 1, "2.0 5.0");
}

#[test]
fn a_plain_forall_only_writing_a_field_runs_on_the_device() {
    let source = bloom(&format!(
        "{GPU_BLOOM}
forall i in 0..4
    b.glow[i] = i as f32
let g = b.glow
println(f'{{g[0]}} {{g[3]}}')"
    ));
    assert_on_device(&source, 1, "0.0 3.0");
}

/// The loop's own kernel sees what the kernel before it wrote, and the one
/// after it sees what it wrote.
#[test]
fn plain_and_explicit_foralls_over_one_field_see_each_others_writes() {
    let source = bloom(&format!(
        "{GPU_BLOOM}
gpu forall i in 0..4
    b.glow[i] = b.spots[i] + 1.0
forall i in 0..4
    b.glow[i] = b.glow[i] * 10.0
gpu forall i in 0..4
    b.glow[i] = b.glow[i] + 0.5
let g = b.glow
println(f'{{g[0]}} {{g[3]}}')"
    ));
    assert_on_device(&source, 3, "20.5 50.5");
}

#[test]
fn a_plain_forall_over_a_field_and_a_host_number_runs_on_the_device() {
    let source = bloom(&format!(
        "{GPU_BLOOM}
let k = 3.0 as f32
forall i in 0..4
    b.glow[i] = b.spots[i] * k
let g = b.glow
println(f'{{g[0]}} {{g[3]}}')"
    ));
    assert_on_device(&source, 1, "3.0 12.0");
}

#[test]
fn a_plain_forall_over_a_field_of_a_gpu_class_runs_on_the_device() {
    assert_on_device(
        "
use system.accelerator
use system.collections.array

class Bloom implements Accelerable
    public var spots Array<f32, 4>

fn main()
    gpu var b = Bloom(spots: [1.0, 2.0, 3.0, 4.0])
    forall i in 0..4
        b.spots[i] = b.spots[i] * 2.0
    let g = b.spots
    println(f'{g[0]} {g[3]}')
",
        1,
        "2.0 8.0",
    );
}

#[test]
fn a_plain_forall_over_the_fields_of_a_host_struct_runs_on_the_host() {
    let source = bloom(
        "var b = Bloom(spots: [1.0, 2.0, 3.0, 4.0], glow: Array<f32, 4>(), gain: 2.0)
forall i in 0..4
    b.glow[i] = b.spots[i] * b.gain
println(f'{b.glow[0]} {b.glow[3]}')",
    );
    assert_on_host(&source, "2.0 8.0");
}

/// A gpu-resident struct beside the loop does not draw it to the device. Only
/// the program with no gpu binding is run, so that both engines can run it.
#[test]
fn a_plain_forall_naming_no_gpu_binding_runs_on_the_host() {
    let doubling = "var n = Array<int, 4>()
forall i in 0..4
    n[i] = i * 2
println(f'{n[3]}')";
    let beside_a_gpu_struct = bloom(&format!("{GPU_BLOOM}\n{doubling}\nlet g = b.spots"));
    assert_eq!(
        kernel_count(&beside_a_gpu_struct),
        0,
        "{beside_a_gpu_struct}"
    );
    assert_on_host(&bloom(doubling), "6");
}

#[test]
fn a_race_through_a_field_in_a_plain_forall_is_refused() {
    let source = bloom(&format!(
        "{GPU_BLOOM}
forall i in 0..4
    b.glow[0] = b.spots[i]"
    ));
    let refusal = assert_refused_at(&source, "MER_TAR_005", "b.glow[0]");
    assert!(
        refusal.message.contains("b.glow") && refusal.message.contains("concurrent write"),
        "{}",
        refusal.message
    );
}

#[test]
fn a_host_array_beside_a_field_in_a_plain_forall_is_refused() {
    let source = bloom(&format!(
        "{GPU_BLOOM}
let h Array<f32, 4> = [1.0, 2.0, 3.0, 4.0]
forall i in 0..4
    b.glow[i] = h[i]"
    ));
    let refusal = assert_refused_at(&source, "MER_TAR_006", "= h[i]");
    assert!(refusal.message.contains("'h'"), "{}", refusal.message);
}

#[test]
fn a_constant_index_past_the_end_of_a_field_in_a_plain_forall_is_refused() {
    let loose = "
use system.collections.array

fn main()
    gpu var spots Array<f32, 4> = [1.0, 2.0, 3.0, 4.0]
    gpu var glow = Array<f32, 4>()
    forall i in 0..4
        glow[i] = spots[4]
";
    assert_compiler_error(loose, "out of bounds");
    let source = bloom(&format!(
        "{GPU_BLOOM}
forall i in 0..4
    b.glow[i] = b.spots[4]"
    ));
    assert_compiler_error(&source, "out of bounds");
}

/// A kernel that overflows or leaves its buffer faults when the loop is plain
/// as when it is written `gpu forall`.
#[test]
fn a_plain_forall_over_a_field_faults_as_a_kernel_does() {
    if !gpu_float_available() {
        return;
    }
    let source = |bound: &str, last: &str| {
        format!(
            "
use system.collections.array

struct Tally
    counts Array<i32, 4>

fn main()
    gpu var t = Tally(counts: [1, 2, 3, {last}])
    let n = {bound}
    forall i in 0..n
        t.counts[i] = t.counts[i] + 1
    let h = t.counts
    println(f'{{h[0]}}')
"
        )
    };
    assert_runtime_error(
        &source("4", "2147483647"),
        "a GPU kernel faulted: integer overflow",
    );
    assert_runtime_error(
        &source("6", "4"),
        "a GPU kernel faulted: index out of bounds",
    );
}

/// The fields of a gpu-resident struct are bindings one level deep, whoever
/// writes the loop.
#[test]
fn a_plain_forall_reaching_through_a_struct_field_is_refused() {
    let source = "
use system.collections.array

struct Inner
    a Array<f32, 4>

struct Outer
    inner Inner
    w Array<f32, 4>

fn main()
    gpu var o = Outer(inner: Inner(a: [1.0, 2.0, 3.0, 4.0]), w: Array<f32, 4>())
    forall i in 0..4
        o.w[i] = o.inner.a[i]
";
    let refusal = assert_refused_at(source, "MER_TAR_005", "o.inner.a[i]");
    assert!(
        refusal.message.contains("one level deep"),
        "{}",
        refusal.message
    );
}

/// A struct of positions and speeds, a function stepping it with two loops,
/// and a `main` holding `body`.
fn swarm(body: &str) -> String {
    let body = body.replace('\n', "\n    ");
    format!(
        "
use system.collections.array

struct Swarm
    pos Array<f32, 4>
    vel Array<f32, 4>
    gain f32

fn step(s out Swarm)
    forall i in 0..4
        s.vel[i] = s.vel[i] + s.gain
    forall i in 0..4
        s.pos[i] = s.pos[i] + s.vel[i]

fn step_twice(s out Swarm)
    step(out s)
    step(out s)

fn total(s Swarm, sum out Array<f32, 4>)
    forall i in 0..4
        sum[i] = s.pos[i] + s.vel[i]

fn main()
    {body}
"
    )
}

const GPU_SWARM: &str = "gpu var s = Swarm(pos: Array<f32, 4>(), vel: Array<f32, 4>(), gain: 1.0)";

#[test]
fn a_gpu_struct_handed_out_to_a_launching_function_is_stepped_on_the_device() {
    let source = swarm(&format!(
        "{GPU_SWARM}
step(out s)
step(out s)
let p = s.pos
println(f'{{p[0]}} {{p[3]}}')"
    ));
    assert_on_device(&source, 2, "3.0 3.0");
}

#[test]
fn a_gpu_struct_handed_by_name_is_stepped_on_the_device() {
    let source = swarm(&format!(
        "{GPU_SWARM}
step(s: out s)
let p = s.pos
println(f'{{p[0]}} {{p[3]}}')"
    ));
    assert_on_device(&source, 2, "1.0 1.0");
}

#[test]
fn a_gpu_struct_handed_on_through_a_function_is_stepped_on_the_device() {
    let source = swarm(&format!(
        "{GPU_SWARM}
step_twice(out s)
gpu forall i in 0..4
    s.pos[i] = s.pos[i] * 10.0
step(out s)
let p = s.pos
println(f'{{p[0]}} {{p[3]}}')"
    ));
    assert_on_device(&source, 3, "33.0 33.0");
}

#[test]
fn two_gpu_structs_handed_to_one_function_are_stepped_apart() {
    let source = swarm(&format!(
        "{GPU_SWARM}
gpu var t = Swarm(pos: [5.0, 5.0, 5.0, 5.0], vel: Array<f32, 4>(), gain: 2.0)
step(out s)
step(out t)
let p = s.pos
let q = t.pos
println(f'{{p[0]}} {{q[3]}}')"
    ));
    assert_on_device(&source, 2, "1.0 7.0");
}

#[test]
fn a_host_struct_handed_to_the_same_function_is_stepped_on_the_host() {
    let source = swarm(
        "var s = Swarm(pos: Array<f32, 4>(), vel: Array<f32, 4>(), gain: 1.0)
step_twice(out s)
println(f'{s.pos[0]} {s.pos[3]}')",
    );
    assert_on_host(&source, "3.0 3.0");
}

/// A struct lent beside the buffer the function writes is read on the device
/// with it.
#[test]
fn a_gpu_struct_lent_beside_a_gpu_buffer_is_read_on_the_device() {
    let source = swarm(&format!(
        "{GPU_SWARM}
gpu var sum = Array<f32, 4>()
step(out s)
total(s, out sum)
let h = sum
println(f'{{h[0]}} {{h[3]}}')"
    ));
    assert_on_device(&source, 3, "2.0 2.0");
}

/// A launch hands a host buffer its kernel writes back to nobody, so a loop
/// reading a lent struct into one runs on the host, over what the device last
/// wrote to the struct's fields.
#[test]
fn a_loop_reading_a_lent_gpu_struct_into_a_host_buffer_runs_on_the_host() {
    let source = swarm(&format!(
        "{GPU_SWARM}
var sum = Array<f32, 4>()
step(out s)
total(s, out sum)
step(out s)
total(s, out sum)
let p = s.pos
println(f'{{sum[0]}} {{sum[3]}} {{p[0]}}')"
    ));
    assert_eq!(kernel_count(&source), 2);
    assert_gpu_runs_with_output(&source, "5.0 5.0 3.0");
}

#[test]
fn an_atomic_on_a_field_of_a_lent_gpu_struct_reaches_its_buffer() {
    assert_on_device(
        "
use system.gpu.atomic
use system.collections.array

struct Tally
    hits Array<Atomic<u32>, 1>

fn count(t Tally)
    forall x in 0..3
        atomic_add(t.hits, 0, 1 as u32)

fn main()
    gpu var t = Tally(hits: Array<Atomic<u32>, 1>())
    count(t)
    gpu forall x in 0..2
        atomic_add(t.hits, 0, 10 as u32)
    count(t)
    let h = t.hits
    println(f'<{h[0]}>')
",
        2,
        "<26>",
    );
}

#[test]
fn a_gpu_struct_handed_to_a_generic_function_is_written_on_the_device() {
    assert_on_device(
        "
use system.collections.array

struct Bin
    items Array<f32, 4>

fn fill<T>(b out Bin, k T)
    forall i in 0..4
        b.items[i] = b.items[i] + (k as f32)

fn main()
    gpu var b = Bin(items: Array<f32, 4>())
    fill<f32>(out b, 7.0)
    fill<int>(out b, 2)
    let h = b.items
    println(f'{h[0]} {h[3]}')
",
        2,
        "9.0 9.0",
    );
}

/// A default reading a struct the call hands as its fields reads the field.
#[test]
fn a_default_reading_a_gpu_struct_handed_as_its_fields_reads_the_field() {
    assert_on_device(
        "
use system.collections.array

struct Bloom
    spots Array<f32, 4>
    gain f32

fn scale(b out Bloom, k f32 = b.gain)
    forall i in 0..4
        b.spots[i] = b.spots[i] * k

fn sum(b Bloom, t out Array<f32, 4>, v Array<f32, 4> = b.spots)
    forall i in 0..4
        t[i] = b.spots[i] + v[i]

fn main()
    gpu var b = Bloom(spots: [1.0, 2.0, 3.0, 4.0], gain: 3.0)
    gpu var t = Array<f32, 4>()
    scale(out b)
    sum(b, out t)
    let h = b.spots
    let u = t
    println(f'{h[0]} {h[3]} {u[0]} {u[3]}')
",
        2,
        "3.0 12.0 6.0 24.0",
    );
}

/// The struct and the functions over it live in a module, as a program keeping
/// its buffers beside the passes over them declares them, called by name and
/// through the module's alias.
#[test]
fn a_gpu_struct_handed_to_a_launching_function_of_a_module_is_stepped_on_the_device() {
    let module = "
use system.collections.array

public const N = 4

public struct Swarm
    pos Array<f32, N>
    vel Array<f32, N>

public fn still() Swarm
    return Swarm(pos: Array<f32, N>(), vel: Array<f32, N>())

public fn step(s out Swarm)
    forall i in 0..N
        s.vel[i] = s.vel[i] + 1.0
    forall i in 0..N
        s.pos[i] = s.pos[i] + s.vel[i]

public fn raise(v out Array<f32, N>)
    forall i in 0..N
        v[i] = v[i] + 1.0

public fn fill<T>(v out Array<T, N>, k T)
    forall i in 0..N
        v[i] = k
";
    for (import, prefix) in [("use local.swarm", ""), ("use local.swarm as sw", "sw.")] {
        let main = format!(
            "
use system.collections.array
{import}

fn main()
    gpu var s = {prefix}still()
    {prefix}step(out s)
    {prefix}step(out s)
    {prefix}raise(out s.vel)
    {prefix}step(out s)
    {prefix}fill<f32>(out s.vel, 9.0)
    gpu var loose = Array<f32, 4>()
    gpu forall i in 0..4
        loose[i] = 5.0
    {prefix}raise(out loose)
    let p = s.pos
    let v = s.vel
    let l = loose
    println(f'{{p[0]}} {{v[3]}} {{l[0]}}')
"
        );
        let wgsl = compile_project_to_wgsl(&main, &[("swarm.mi", module)]);
        assert!(wgsl.contains("@compute"), "{wgsl}");
        if gpu_float_available() {
            assert_project_runs_with_output(
                &[("main.mi", &main), ("swarm.mi", module)],
                "7.0 9.0 6.0",
            );
        }
    }
}

/// A launching function takes a loose buffer or a field of a struct at every
/// way of writing the call.
#[test]
fn a_field_handed_to_a_launching_function_is_its_device_buffer() {
    let source = |step: &str| {
        format!(
            "
use system.collections.array

struct Swarm
    pos Array<f32, 4>
    vel Array<f32, 4>

fn bump<T>(v out Array<T, 4>, k T)
    forall i in 0..4
        v[i] = k

fn step(v out Array<f32, 4>)
    forall i in 0..4
        v[i] = v[i] + 1.0

fn main()
    gpu var s = Swarm(pos: Array<f32, 4>(), vel: Array<f32, 4>())
    gpu forall i in 0..4
        s.vel[i] = 5.0
    {step}
    gpu forall i in 0..4
        s.pos[i] = s.vel[i] + 1.0
    {step}
    let p = s.pos
    let v = s.vel
    println(f'{{p[0]}} {{v[3]}}')
"
        )
    };
    assert_on_device(&source("step(out s.vel)"), 3, "7.0 7.0");
    assert_on_device(&source("step(v: out s.vel)"), 3, "7.0 7.0");
    assert_on_device(&source("bump<f32>(out s.vel, 2.0)"), 3, "3.0 2.0");
}

/// The same spellings reach a loose buffer, which no field stands behind.
#[test]
fn a_loose_gpu_buffer_is_handed_as_its_device_buffer_however_the_call_is_written() {
    let source = |call: &str| {
        format!(
            "
use system.collections.array

fn bump<T>(v out Array<T, 4>, k T)
    forall i in 0..4
        v[i] = k

fn step(v out Array<f32, 4>)
    forall i in 0..4
        v[i] = v[i] + 1.0

fn main()
    gpu var v = Array<f32, 4>()
    gpu forall i in 0..4
        v[i] = 5.0
    {call}
    gpu forall i in 0..4
        v[i] = v[i] + 1.0
    {call}
    let h = v
    println(f'{{h[0]}} {{h[3]}}')
"
        )
    };
    assert_on_device(&source("step(out v)"), 3, "8.0 8.0");
    assert_on_device(&source("step(v: out v)"), 3, "8.0 8.0");
    assert_on_device(&source("bump<f32>(out v, 2.0)"), 3, "2.0 2.0");
    assert_on_device(&source("bump(out v, 2.0 as f32)"), 3, "2.0 2.0");
}

/// A loop that runs on the device for its struct is held to what a kernel can
/// do, as one handed a loose buffer is.
#[test]
fn a_launching_function_copying_a_field_whole_is_refused_for_a_gpu_struct() {
    let source = "
use system.collections.array

struct Bloom
    spots Array<f32, 4>
    glow Array<f32, 4>

fn copy(b out Bloom)
    forall i in 0..4
        b.glow = b.spots

fn main()
    gpu var b = Bloom(spots: [1.0, 2.0, 3.0, 4.0], glow: Array<f32, 4>())
    copy(out b)
";
    let refusal = assert_refused_at(source, "MER_TAR_006", "b.glow = b.spots");
    assert!(
        refusal.message.contains("cannot copy the buffer"),
        "{}",
        refusal.message
    );
}

#[test]
fn a_reduction_over_a_field_reads_its_device_buffer() {
    assert_gpu_runs_with_output(
        "
use system.collections.array

struct Bloom
    counts Array<int, 4>

fn main()
    gpu var b = Bloom(counts: [1, 2, 3, 4])
    forall i in 0..4
        b.counts[i] = b.counts[i] * 10
    let sum = b.counts.reduce(0, fn(x int, y int) int: x + y)
    println(f'{sum}')
",
        "100",
    );
}

#[test]
fn a_slice_of_a_field_reads_its_device_buffer() {
    assert_gpu_runs_with_output(
        "
use system.collections.array
use system.collections.list

struct Bloom
    counts Array<int, 4>

fn main()
    gpu var b = Bloom(counts: [1, 2, 3, 4])
    forall i in 0..4
        b.counts[i] = b.counts[i] * 10
    let part = b.counts.slice(1..3)
    println(f'{part[0]} {part[1]}')
",
        "20 30",
    );
}

/// A method reading the elements of a field on the host would read the copy
/// the struct was declared with, as one of a loose gpu binding would.
#[test]
fn a_host_method_reading_the_elements_of_a_field_is_refused() {
    let source = bloom(&format!(
        "{GPU_BLOOM}
println(f'{{b.spots.contains(1.0)}}')"
    ));
    let refusal = assert_refused_at(&source, "MER_TAR_006", "contains");
    assert!(refusal.message.contains("b.spots"), "{}", refusal.message);
}
