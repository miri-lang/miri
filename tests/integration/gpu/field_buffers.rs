// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A `gpu let` or `gpu var` binding of a struct or class whose fields kernels
//! read and write.
//!
//! Each field of such a binding means what a loose gpu binding of the field's
//! type means: an array field is a device buffer of its own, and a number
//! field binds as a loose `gpu var x = 0.0` does. The struct groups them at
//! compile time only, so a pass binds the fields it names and nothing else,
//! and copying the binding to the host (`let h = bloom`) reads every field
//! back. The race check, the idle-thread warning and the web bundle follow a
//! field where they follow a name.

use super::bundle_validation::{build_bundle_to_tempdir, read_manifest, validate_wgsl};
use super::device::assert_gpu_runs_with_output;
use super::helpers::assert_gpu_wgsl_valid;
use crate::integration::utils::{assert_compiler_error, assert_refused_at};
use crate::utils::miri_check_json;

/// Two passes over the fields of one struct: the first fills `spots`, the
/// second reads it into `rows`.
const TWO_PASSES: &str = "
use system.gpu
use system.collections.array

struct Bloom
    spots Array<f32, 8>
    rows Array<f32, 8>

fn main()
    gpu var bloom = Bloom(spots: Array<f32, 8>(), rows: Array<f32, 8>())
    gpu forall i in 0..8
        bloom.spots[i] = i as f32
    gpu forall i in 0..8
        bloom.rows[i] = bloom.spots[i] * 2.0
    let h = bloom
    println(f'{h.spots[3]} {h.rows[3]} {h.rows[7]}')
";

/// The same program with two loose buffers.
const TWO_LOOSE_PASSES: &str = "
use system.gpu
use system.collections.array

fn main()
    gpu var spots = Array<f32, 8>()
    gpu var rows = Array<f32, 8>()
    gpu forall i in 0..8
        spots[i] = i as f32
    gpu forall i in 0..8
        rows[i] = spots[i] * 2.0
    let s = spots
    let h = rows
    println(f'{s[3]} {h[3]} {h[7]}')
";

const TWO_PASSES_OUTPUT: &str = "3.0 6.0 14.0";

#[test]
fn two_passes_over_the_fields_of_a_struct_emit_valid_wgsl() {
    assert_gpu_wgsl_valid(TWO_PASSES);
}

#[test]
fn two_passes_over_the_fields_of_a_struct_compute_what_two_loose_buffers_do() {
    assert_gpu_runs_with_output(TWO_LOOSE_PASSES, TWO_PASSES_OUTPUT);
    assert_gpu_runs_with_output(TWO_PASSES, TWO_PASSES_OUTPUT);
}

/// A frame of two passes over a struct declared at the top level, the shape
/// a web page runs.
const FRAME: &str = "
use system.gpu
use system.collections.array

struct Bloom
    spots Array<f32, 8>
    rows Array<f32, 8>

gpu var bloom = Bloom(spots: [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0], rows: Array<f32, 8>())

gpu frame
    forall i in 0..8
        bloom.spots[i] = bloom.spots[i] + 1.0
    forall i in 0..8
        bloom.rows[i] = bloom.spots[i] * 2.0
";

/// The web bundle carries each field as a buffer of its own, with the
/// contents its constructor gives it, and each pass binds the fields it names.
#[test]
fn the_web_bundle_carries_each_field_as_a_buffer() {
    let manifest = read_manifest(&build_bundle_to_tempdir(FRAME));
    let buffers = manifest["buffers"].as_array().expect("buffers is an array");
    let named = |name: &str| {
        (buffers.iter())
            .find(|buffer| buffer["name"] == name)
            .unwrap_or_else(|| panic!("no buffer '{name}' in {manifest:#}"))
    };
    let spots = named("bloom.spots");
    assert_eq!(spots["length"], 8, "{spots:#}");
    assert_eq!(
        spots["initialData"],
        serde_json::json!([1, 2, 3, 4, 5, 6, 7, 8]),
        "{spots:#}"
    );
    assert_eq!(named("bloom.rows")["length"], 8);
    assert_eq!(buffers.len(), 2, "{manifest:#}");
    let passes = (manifest["framePasses"].as_array()).expect("framePasses is an array");
    assert_eq!(passes.len(), 2, "{manifest:#}");
    for pass in passes {
        validate_wgsl(pass["wgsl"].as_str().expect("wgsl is a string"));
    }
    assert_eq!(passes[0]["bindings"].as_array().map(Vec::len), Some(1));
    assert_eq!(passes[1]["bindings"].as_array().map(Vec::len), Some(2));
}

/// A race through a field is refused as one through a loose buffer is: one
/// thread writes the element the next one reads.
#[test]
fn a_race_through_a_field_is_refused() {
    assert_compiler_error(
        "
use system.gpu
use system.collections.array

struct Bloom
    spots Array<f32, 8>
    rows Array<f32, 9>

fn main()
    gpu var bloom = Bloom(spots: Array<f32, 8>(), rows: Array<f32, 9>())
    gpu forall i in 0..8
        bloom.rows[i + 1] = bloom.rows[i] + bloom.spots[i]
",
        "bloom.rows",
    );
}

/// A kernel reads a struct's fields, never the struct whole: it has no device
/// form of its own.
#[test]
fn a_kernel_copying_a_gpu_struct_whole_is_refused() {
    let diagnostic = assert_refused_at(
        "
use system.collections.array

struct Bloom
    spots Array<f32, 8>

fn main()
    gpu var bloom = Bloom(spots: Array<f32, 8>())
    gpu var out = Array<f32, 8>()
    gpu forall i in 0..8
        let c = bloom
        out[i] = c.spots[i]
",
        "MER_TAR_005",
        "let c = bloom",
    );
    assert!(
        diagnostic
            .message
            .contains("reads gpu-resident struct 'bloom' whole"),
        "{}",
        diagnostic.message
    );
}

/// Two instances of one struct are two groups of buffers: a pass names a
/// field of each, and each copies back on its own.
#[test]
fn two_instances_of_a_struct_hold_buffers_of_their_own() {
    assert_gpu_runs_with_output(
        "
use system.collections.array

struct Bloom
    spots Array<f32, 8>
    rows Array<f32, 8>

fn main()
    gpu var a = Bloom(spots: Array<f32, 8>(), rows: Array<f32, 8>())
    gpu var b = Bloom(spots: Array<f32, 8>(), rows: Array<f32, 8>())
    gpu forall i in 0..8
        a.spots[i] = i as f32
        b.spots[i] = (i as f32) * 10.0
    gpu forall i in 0..8
        b.rows[i] = a.spots[i] + b.spots[i]
    let ha = a
    let hb = b
    println(f'{ha.spots[3]} {hb.spots[3]} {hb.rows[3]} {ha.rows[3]}')
",
        "3.0 30.0 33.0 0.0",
    );
}

/// A number field beside the arrays means what a loose `gpu var` number
/// does: a kernel reads it, also in arithmetic, and the host writes it.
const NUMBER_FIELD: &str = "
use system.collections.array

struct Bloom
    spots Array<f32, 4>
    scale f32

fn main()
    gpu var bloom = Bloom(spots: [1.0, 2.0, 3.0, 4.0], scale: 0.5)
    gpu forall i in 0..4
        bloom.spots[i] = bloom.spots[i] + bloom.scale
    bloom.scale = 2.0
    bloom.spots = [10.0, 20.0, 30.0, 40.0]
    gpu forall i in 0..4
        bloom.spots[i] = bloom.spots[i] * bloom.scale
    let h = bloom
    println(f'{h.spots[0]} {h.spots[3]} {h.scale}')
";

/// The same program with a loose array and a loose number.
const LOOSE_NUMBER: &str = "
use system.collections.array

fn main()
    gpu var spots = [1.0, 2.0, 3.0, 4.0]
    gpu var scale = 0.5
    gpu forall i in 0..4
        spots[i] = spots[i] + scale
    scale = 2.0
    spots = [10.0, 20.0, 30.0, 40.0]
    gpu forall i in 0..4
        spots[i] = spots[i] * scale
    let h = spots
    let s = scale
    println(f'{h[0]} {h[3]} {s}')
";

#[test]
fn a_number_field_binds_as_a_loose_gpu_number_does() {
    assert_gpu_wgsl_valid(NUMBER_FIELD);
    assert_gpu_runs_with_output(LOOSE_NUMBER, "20.0 80.0 2.0");
    assert_gpu_runs_with_output(NUMBER_FIELD, "20.0 80.0 2.0");
}

/// A class with array fields groups its fields as a struct does.
#[test]
fn a_class_with_array_fields_groups_them_as_a_struct_does() {
    assert_gpu_runs_with_output(
        "
use system.collections.array

class Field implements Accelerable
    var cells Array<f32, 4>
    var next Array<f32, 4>
    var scale f32

fn main()
    gpu var f = Field(cells: [1.0, 2.0, 3.0, 4.0], next: Array<f32, 4>(), scale: 3.0)
    gpu forall i in 0..4
        f.next[i] = f.cells[i] * f.scale
    let h = f
    println(f'{h.next[0]} {h.next[3]}')
",
        "3.0 12.0",
    );
}

/// A field of a `gpu let` struct is as read-only as a loose `gpu let`.
#[test]
fn a_kernel_writing_a_field_of_a_gpu_let_is_refused() {
    assert_refused_at(
        "
use system.collections.array

struct Bloom
    spots Array<f32, 8>

fn main()
    gpu let bloom = Bloom(spots: Array<f32, 8>())
    gpu forall i in 0..8
        bloom.spots[i] = 1.0
",
        "MER_TYP_042",
        "bloom.spots[i] = 1.0",
    );
}

/// A kernel reads a struct's fields one level deep: a struct field of the
/// struct is refused with the reason.
#[test]
fn a_kernel_reaching_through_a_struct_field_is_refused() {
    let diagnostic = assert_refused_at(
        "
use system.collections.array

struct Inner
    a Array<f32, 4>

struct Outer
    inner Inner
    b Array<f32, 4>

fn main()
    gpu var o = Outer(inner: Inner(a: Array<f32, 4>()), b: Array<f32, 4>())
    gpu forall i in 0..4
        o.inner.a[i] = 1.0
",
        "MER_TAR_005",
        "o.inner.a[i]",
    );
    assert!(
        diagnostic.message.contains("one level deep"),
        "{}",
        diagnostic.message
    );
}

/// A pass whose every effect sits under a guard pinning the thread index
/// gets the idle-thread warning through a field as through a loose buffer.
#[test]
fn a_pass_writing_one_element_of_a_field_warns_of_idle_threads() {
    let envelope = miri_check_json(
        "
use system.collections.array

struct Bloom
    spots Array<f32, 8>

fn main()
    gpu var bloom = Bloom(spots: Array<f32, 8>())
    gpu forall i in 0..8
        if i == 0
            bloom.spots[0] = 7.0
    let h = bloom
    println(f'{h.spots[0]}')
",
    );
    assert!(envelope.ok, "a warning never fails the check: {envelope:?}");
    let idle = (envelope.diagnostics.iter())
        .filter(|diagnostic| diagnostic.code.as_deref() == Some("MER_TAR_011"))
        .count();
    assert_eq!(idle, 1, "{envelope:?}");
}

/// A kernel's store to a number field is refused as one to a loose number
/// is: every thread writes the one value.
#[test]
fn a_kernel_writing_a_number_field_is_refused() {
    assert_compiler_error(
        "
use system.collections.array

struct Bloom
    spots Array<f32, 8>
    count f32

fn main()
    gpu var bloom = Bloom(spots: Array<f32, 8>(), count: 0.0)
    gpu forall i in 0..8
        bloom.count = 1.0
",
        "loop-carried accumulator 'bloom.count'",
    );
}

/// A kernel's assignment of a whole array to an array field is refused as
/// one to a loose buffer is.
#[test]
fn a_kernel_assigning_a_whole_field_is_refused() {
    assert_compiler_error(
        "
use system.collections.array

struct Bloom
    spots Array<f32, 8>

fn main()
    gpu var bloom = Bloom(spots: Array<f32, 8>())
    gpu var other = Array<f32, 8>()
    gpu forall i in 0..8
        bloom.spots = other
",
        "a kernel cannot copy the buffer 'other' into 'bloom.spots'",
    );
}

/// The host reads an element of a field only from a copy, as it reads one
/// of a loose buffer.
#[test]
fn a_host_read_of_a_field_element_is_refused() {
    assert_refused_at(
        "
use system.collections.array

struct Bloom
    spots Array<f32, 8>

fn main()
    gpu var bloom = Bloom(spots: Array<f32, 8>())
    println(f'{bloom.spots[0]}')
",
        "MER_TAR_006",
        "println",
    );
}

/// The host combines a number field with a host value only once it is
/// copied back, as it does a loose gpu number.
#[test]
fn host_arithmetic_on_a_number_field_is_refused() {
    assert_compiler_error(
        "
use system.collections.array

struct Bloom
    spots Array<f32, 8>
    count f32

fn main()
    gpu var bloom = Bloom(spots: Array<f32, 8>(), count: 0.0)
    let x = bloom.count + 1.0
    println(f'{x}')
",
        "cannot add gpu-resident 'bloom.count' and a host value",
    );
}

/// A field passed to a function a kernel calls is the buffer it binds, as a
/// loose buffer is.
#[test]
fn a_field_passed_to_a_function_a_kernel_calls_is_its_buffer() {
    assert_gpu_runs_with_output(
        "
use system.collections.array

struct Bloom
    seen Array<f32, 4>
    dst Array<f32, 4>

fn sample(field Array<f32, 4>, at int) f32
    field[at] * 2.0

fn main()
    gpu var bloom = Bloom(seen: [1.0, 2.0, 3.0, 4.0], dst: [0.0, 0.0, 0.0, 0.0])
    gpu forall i in 0..4
        bloom.dst[i] = sample(bloom.seen, i)
    let host = bloom.dst
    println(f'{host[0]} {host[1]} {host[2]} {host[3]}')
",
        "2.0 4.0 6.0 8.0",
    );
}

/// A field handed `out` to a function that launches a kernel over it is
/// the binding itself, as a loose buffer is.
#[test]
fn a_field_handed_out_to_a_launching_function_is_written_in_place() {
    assert_gpu_runs_with_output(
        "
use system.collections.array

struct Bloom
    data Array<int, 8>

fn scale(a out Array<int, 8>)
    forall i in 0..a.length()
        a[i] = a[i] * 2

fn main()
    gpu var bloom = Bloom(data: [1, 2, 3, 4, 5, 6, 7, 8])
    scale(out bloom.data)
    let host = bloom.data
    println(f'{host[0]} {host[7]}')
",
        "2 16",
    );
}

/// Assigning the struct whole on the host stores each field into its own
/// buffer, as `let h = bloom` reads each back; the next pass reads the new
/// contents.
#[test]
fn assigning_a_gpu_struct_whole_stores_every_field() {
    assert_gpu_runs_with_output(
        "
use system.collections.array

struct Bloom
    spots Array<f32, 4>
    count f32

fn main()
    gpu var bloom = Bloom(spots: [1.0, 2.0, 3.0, 4.0], count: 0.5)
    bloom = Bloom(spots: [5.0, 6.0, 7.0, 8.0], count: 2.0)
    gpu forall i in 0..4
        bloom.spots[i] = bloom.spots[i] * bloom.count
    let h = bloom
    println(f'{h.spots[0]} {h.spots[3]} {h.count}')
",
        "10.0 16.0 2.0",
    );
}

/// A struct assigned whole again and again, from a function returning it,
/// releases the buffers each assignment replaces.
#[test]
fn a_gpu_struct_assigned_in_a_loop_from_a_function_holds_the_last_value() {
    assert_gpu_runs_with_output(
        "
use system.collections.array

struct Bloom
    spots Array<f32, 4>
    count f32

fn make(k f32) Bloom
    Bloom(spots: [k, k, k, k], count: k)

fn main()
    gpu var bloom = Bloom(spots: [1.0, 2.0, 3.0, 4.0], count: 0.5)
    var k = 0
    while k < 3
        bloom = make(k as f32 + 1.0)
        gpu forall i in 0..4
            bloom.spots[i] = bloom.spots[i] + bloom.count
        k += 1
    let h = bloom
    println(f'{h.spots[0]} {h.count}')
",
        "6.0 3.0",
    );
}

/// A class with array fields is assigned whole as a struct is.
#[test]
fn assigning_a_gpu_class_whole_stores_every_field() {
    assert_gpu_runs_with_output(
        "
use system.collections.array

class Field implements Accelerable
    var cells Array<f32, 4>
    var scale f32

fn main()
    gpu var f = Field(cells: [1.0, 2.0, 3.0, 4.0], scale: 3.0)
    f = Field(cells: [2.0, 2.0, 2.0, 2.0], scale: 5.0)
    gpu forall i in 0..4
        f.cells[i] = f.cells[i] * f.scale
    let h = f
    println(f'{h.cells[0]} {h.scale}')
",
        "10.0 5.0",
    );
}

/// Inside a kernel every value is on the device, so an element of a loose
/// gpu array and a loose gpu number combine there.
#[test]
fn a_kernel_combines_a_gpu_element_with_a_loose_gpu_number() {
    assert_gpu_runs_with_output(
        "
use system.collections.array

fn main()
    gpu var spots = [1.0, 2.0, 3.0, 4.0]
    gpu var count = 0.5
    gpu forall i in 0..4
        spots[i] = spots[i] + count
    let h = spots
    println(f'{h[0]} {h[3]}')
",
        "1.5 4.5",
    );
}

/// On the host a loose gpu number combines with a host value only once it
/// is copied back.
#[test]
fn host_arithmetic_on_a_loose_gpu_number_is_refused() {
    assert_compiler_error(
        "
fn main()
    gpu var count = 0.5
    let x = count + 1.0
    println(f'{x}')
",
        "cannot add gpu-resident 'count' and a host value",
    );
}

/// A struct handed whole to a function a kernel calls hands it each field:
/// the function reads two array fields and a number field.
const HANDED_WHOLE: &str = "
use system.collections.array

struct Bloom
    spots Array<f32, 4>
    rows Array<f32, 4>
    scale f32

fn blur(b Bloom, i int) f32
    b.spots[i] * b.scale + b.rows[i]

fn main()
    gpu var bloom = Bloom(spots: [1.0, 2.0, 3.0, 4.0], rows: [10.0, 20.0, 30.0, 40.0], scale: 2.0)
    gpu var out = Array<f32, 4>()
    gpu forall i in 0..4
        out[i] = blur(bloom, i)
    let h = out
    println(f'{h[0]} {h[3]}')
";

#[test]
fn a_struct_handed_whole_to_a_function_a_kernel_calls_hands_its_fields() {
    assert_gpu_wgsl_valid(HANDED_WHOLE);
    assert_gpu_runs_with_output(HANDED_WHOLE, "12.0 48.0");
}

/// The struct handed on through two functions, and one function called with
/// two instances, each reading its own buffers.
#[test]
fn a_struct_handed_on_through_two_functions_reads_its_own_fields() {
    assert_gpu_runs_with_output(
        "
use system.collections.array

struct Bloom
    spots Array<f32, 4>
    rows Array<f32, 4>
    scale f32

fn inner(b Bloom, i int) f32
    b.spots[i] * b.scale + b.rows[i]

fn outer(b Bloom, i int) f32
    inner(b, i) + 1.0

fn main()
    gpu var a = Bloom(spots: [1.0, 2.0, 3.0, 4.0], rows: [10.0, 20.0, 30.0, 40.0], scale: 2.0)
    gpu var c = Bloom(spots: [5.0, 6.0, 7.0, 8.0], rows: [0.5, 0.5, 0.5, 0.5], scale: 3.0)
    gpu var out = Array<f32, 4>()
    gpu forall i in 0..4
        out[i] = outer(a, i) + inner(c, i)
    let h = out
    println(f'{h[0]} {h[3]}')
",
        "28.5 73.5",
    );
}

/// A function running an atomic on a field of the struct it is handed
/// writes that field's buffer.
#[test]
fn a_function_handed_a_struct_writes_a_field_through_an_atomic() {
    assert_gpu_runs_with_output(
        "
use system.gpu.atomic
use system.collections.array

struct Tally
    hits Array<Atomic<u32>, 1>
    seen Array<f32, 4>

fn bump(t Tally, i int)
    if t.seen[i] > 1.5
        atomic_add(t.hits, 0, 1 as u32)

fn main()
    gpu var t = Tally(hits: Array<Atomic<u32>, 1>(), seen: [1.0, 2.0, 3.0, 4.0])
    gpu forall i in 0..4
        bump(t, i)
    let h = t
    println(f'<{h.hits[0]}>')
",
        "<3>",
    );
}

/// The race check follows the fields a struct handed whole hands: the pass
/// writes the element of `rows` the next thread's call reads.
#[test]
fn a_race_through_a_struct_handed_whole_is_refused() {
    assert_compiler_error(
        "
use system.collections.array

struct Bloom
    spots Array<f32, 8>
    rows Array<f32, 8>

fn take(b Bloom, i int) f32
    b.rows[i] + b.spots[i]

fn main()
    gpu var bloom = Bloom(spots: Array<f32, 8>(), rows: Array<f32, 8>())
    gpu forall i in 0..7
        bloom.rows[i + 1] = take(bloom, i)
",
        "concurrent access to gpu buffer 'bloom.rows'",
    );
}

/// A function a kernel hands a struct reads its fields; returning the struct
/// reads it whole, and it has no device form beside its fields.
#[test]
fn a_function_returning_a_struct_a_kernel_hands_it_is_refused() {
    assert_compiler_error(
        "
use system.collections.array

struct Bloom
    spots Array<f32, 8>

fn pass(b Bloom) Bloom
    b

fn main()
    gpu var bloom = Bloom(spots: Array<f32, 8>())
    gpu var out = Array<f32, 8>()
    gpu forall i in 0..8
        out[i] = pass(bloom).spots[i]
",
        "reads gpu-resident struct 'b' whole",
    );
}

/// A function a kernel hands a struct does not write it through `out`: only
/// the kernel holding a buffer writes its elements.
#[test]
fn a_struct_handed_out_to_a_function_a_kernel_calls_is_refused() {
    assert_refused_at(
        "
use system.collections.array

struct Bloom
    spots Array<f32, 8>

fn put(b out Bloom, i int)
    b.spots[i] = 1.0

fn main()
    gpu var bloom = Bloom(spots: Array<f32, 8>())
    gpu forall i in 0..8
        put(out bloom, i)
",
        "MER_TAR_008",
        "put(out bloom, i)",
    );
}

/// A frame pass hands a struct whole to a function: each field is a buffer
/// of the bundle, and the pass binds the fields the function reads.
#[test]
fn a_frame_pass_handing_a_struct_whole_binds_its_fields() {
    let manifest = read_manifest(&build_bundle_to_tempdir(
        "
use system.gpu
use system.collections.array

struct Bloom
    spots Array<f32, 4>
    rows Array<f32, 4>

fn blur(b Bloom, i int) f32
    b.spots[i] + b.rows[i]

gpu var bloom = Bloom(spots: [1.0, 2.0, 3.0, 4.0], rows: [10.0, 20.0, 30.0, 40.0])
gpu var out = Array<f32, 4>()

gpu frame
    forall i in 0..4
        out[i] = blur(bloom, i)
",
    ));
    let passes = (manifest["framePasses"].as_array()).expect("framePasses is an array");
    assert_eq!(passes.len(), 1, "{manifest:#}");
    validate_wgsl(passes[0]["wgsl"].as_str().expect("wgsl is a string"));
    let bindings = passes[0]["bindings"]
        .as_array()
        .expect("bindings is an array");
    let access = |name: &str| {
        (bindings.iter())
            .find(|binding| binding["name"] == name)
            .map(|binding| binding["access"].clone())
    };
    assert_eq!(
        access("out"),
        Some(serde_json::json!("read_write")),
        "{manifest:#}"
    );
    assert_eq!(
        access("bloom.spots"),
        Some(serde_json::json!("read")),
        "{manifest:#}"
    );
    assert_eq!(
        access("bloom.rows"),
        Some(serde_json::json!("read")),
        "{manifest:#}"
    );
}

/// A frame pass whose only write is an atomic a function runs on a field of
/// the struct it is handed writes that field, so the pass writes a buffer.
#[test]
fn a_frame_pass_writing_a_field_through_a_handed_struct_is_accepted() {
    let manifest = read_manifest(&build_bundle_to_tempdir(
        "
use system.gpu
use system.gpu.atomic
use system.collections.array

struct Tally
    hits Array<Atomic<u32>, 1>
    seen Array<f32, 4>

fn bump(t Tally, i int)
    if t.seen[i] > 1.5
        atomic_add(t.hits, 0, 1 as u32)

gpu var t = Tally(hits: Array<Atomic<u32>, 1>(), seen: [1.0, 2.0, 3.0, 4.0])

gpu frame
    forall i in 0..4
        bump(t, i)
",
    ));
    let passes = (manifest["framePasses"].as_array()).expect("framePasses is an array");
    validate_wgsl(passes[0]["wgsl"].as_str().expect("wgsl is a string"));
    let bindings = passes[0]["bindings"]
        .as_array()
        .expect("bindings is an array");
    let hits = (bindings.iter()).find(|binding| binding["name"] == "t.hits");
    assert_eq!(
        hits.map(|binding| binding["access"].clone()),
        Some(serde_json::json!("read_write")),
        "{manifest:#}"
    );
}
