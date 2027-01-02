// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Buffers of structs: a `gpu let`/`gpu var` array whose element is a struct
//! of `i32`, `u32` and `f32` fields, vectors of those, and structs of those.
//!
//! The host lays such a struct out as a storage buffer does (std430), so the
//! upload and the readback copy its bytes, and a kernel reads and writes the
//! fields of an element in place. Each program is checked three ways: the
//! kernel module validates, the host computes the values the device is held
//! to, and the device computes them. A struct holding a field whose host bytes
//! differ from the device's is refused where the buffer is declared.

use super::bundle_validation::{build_bundle_to_tempdir, read_manifest, validate_wgsl};
use super::device::assert_gpu_runs_with_output;
use super::headless_runner::{build_bundle, manifest_path, resolve_runtime};
use super::helpers::{assert_gpu_wgsl_valid, compile_to_wgsl};
use super::utils::*;
use crate::utils::miri_check_json;

/// 1,024 bolts filled by one kernel and moved in place by another, each
/// reading and writing the fields of its own element.
const MOVE_BOLTS: &str = "
use system.gpu
use system.collections.array

struct Bolt
    x f32
    vx f32
    life i32

fn main()
    gpu var bolts = Array<Bolt, 1024>()
    gpu forall i in 0..1024
        bolts[i].x = i as f32
        bolts[i].vx = 0.5
        bolts[i].life = i as i32
    gpu forall i in 0..1024
        bolts[i].x = bolts[i].x + bolts[i].vx
        bolts[i].life = bolts[i].life - 1
    let h = bolts
    var sum f32 = 0.0
    for b in h
        sum = sum + b.x
    println(f'{h[0].x} {h[1].x} {h[1023].x} {h[1023].life} {h[0].life} {sum}')
";

const MOVE_BOLTS_OUTPUT: &str = "0.5 1.5 1023.5 1022 -1 524288.0";

/// Bolts uploaded from a literal the host built, moved by a kernel and read
/// back: the upload copies every field to its offset.
const UPLOAD_BOLTS: &str = "
use system.gpu
use system.collections.array

struct Bolt
    x f32
    vx f32
    life i32

fn main()
    gpu var bolts = [Bolt(x: 1.0, vx: 0.5, life: 3), Bolt(x: 2.0, vx: -1.0, life: 7)]
    gpu forall i in 0..2
        bolts[i].x = bolts[i].x + bolts[i].vx
        bolts[i].life = bolts[i].life * 2
    let h = bolts
    println(f'{h[0].x} {h[0].vx} {h[0].life} {h[1].x} {h[1].vx} {h[1].life}')
";

const UPLOAD_BOLTS_OUTPUT: &str = "1.5 0.5 6 1.0 -1.0 14";

/// An `f32` followed by a `Vec3<f32>`: the vector starts at byte 16 and the
/// element strides by 32, on the host and in the kernel alike.
const PADDED: &str = "
use system.gpu
use system.gpu.vector
use system.collections.array

struct Padded
    a f32
    v Vec3<f32>

fn main()
    gpu var ps = [Padded(a: 1.0, v: Vec3<f32>(2.0, 3.0, 4.0)), Padded(a: 10.0, v: Vec3<f32>(20.0, 30.0, 40.0))]
    gpu forall i in 0..2
        ps[i].a = ps[i].a + ps[i].v.x + ps[i].v.y + ps[i].v.z
        ps[i].v.y = ps[i].a
    let h = ps
    println(f'{h[0].a} {h[0].v.x} {h[0].v.y} {h[0].v.z} {h[1].a} {h[1].v.x} {h[1].v.y} {h[1].v.z}')
";

const PADDED_OUTPUT: &str = "10.0 2.0 10.0 4.0 100.0 20.0 100.0 40.0";

/// A struct holding a struct and a vector, written whole and read field by
/// field through a function the kernel calls.
const NESTED: &str = "
use system.gpu
use system.gpu.vector
use system.collections.array

struct Spark
    heat f32
    id u32

struct Cell
    spark Spark
    at Vec2<f32>

fn warmed(s Spark) Spark
    Spark(heat: s.heat * 2.0, id: s.id + 1)

fn main()
    gpu var cells = Array<Cell, 4>()
    gpu forall i in 0..4
        cells[i] = Cell(spark: Spark(heat: i as f32, id: i as u32), at: Vec2<f32>(1.0, 2.0))
    gpu forall i in 0..4
        cells[i].spark = warmed(cells[i].spark)
        cells[i].at.y = cells[i].at.y + cells[i].spark.heat
    let h = cells
    println(f'{h[3].spark.heat} {h[3].spark.id} {h[3].at.x} {h[3].at.y} {h[0].at.y}')
";

const NESTED_OUTPUT: &str = "6.0 4 1.0 8.0 2.0";

#[test]
fn moving_bolts_in_place_emits_valid_wgsl() {
    assert_gpu_wgsl_valid(MOVE_BOLTS);
}

/// The buffer is declared as an array of the struct the kernel holds.
#[test]
fn a_struct_buffer_is_declared_as_an_array_of_its_struct() {
    let wgsl = compile_to_wgsl(MOVE_BOLTS);
    assert!(wgsl.contains("array<_struct_0>"), "{wgsl}");
    assert!(wgsl.contains("x: f32"), "{wgsl}");
    assert!(wgsl.contains("life: i32"), "{wgsl}");
}

#[test]
fn moving_bolts_in_place_computes_the_values_on_the_host() {
    assert_runs_with_output(&host_twin(MOVE_BOLTS), MOVE_BOLTS_OUTPUT);
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn moving_bolts_in_place_computes_the_values() {
    assert_gpu_runs_with_output(MOVE_BOLTS, MOVE_BOLTS_OUTPUT);
}

#[test]
fn uploading_bolts_emits_valid_wgsl() {
    assert_gpu_wgsl_valid(UPLOAD_BOLTS);
}

#[test]
fn uploading_bolts_computes_the_values_on_the_host() {
    assert_runs_with_output(&host_twin(UPLOAD_BOLTS), UPLOAD_BOLTS_OUTPUT);
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn uploading_bolts_computes_the_values() {
    assert_gpu_runs_with_output(UPLOAD_BOLTS, UPLOAD_BOLTS_OUTPUT);
}

#[test]
fn a_padded_struct_emits_valid_wgsl() {
    assert_gpu_wgsl_valid(PADDED);
}

#[test]
fn a_padded_struct_computes_the_values_on_the_host() {
    assert_runs_with_output(&host_twin(PADDED), PADDED_OUTPUT);
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_padded_struct_round_trips_at_its_std430_offsets() {
    assert_gpu_runs_with_output(PADDED, PADDED_OUTPUT);
}

#[test]
fn a_nested_struct_buffer_emits_valid_wgsl() {
    assert_gpu_wgsl_valid(NESTED);
}

#[test]
fn a_nested_struct_buffer_computes_the_values_on_the_host() {
    assert_runs_with_output(&host_twin(NESTED), NESTED_OUTPUT);
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_nested_struct_buffer_computes_the_values() {
    assert_gpu_runs_with_output(NESTED, NESTED_OUTPUT);
}

/// A field whose host bytes are not the bytes the device reads, each with the
/// field's spelling and what the refusal names: a 64-bit integer, a `float`,
/// an `f64`, a string, a class instance, a vector of `float`, and such a
/// field reached through a nested struct.
const UNBUFFERED: [(&str, &str, &str); 7] = [
    (
        "count int",
        "Bolt(x: 1.0, count: 1)",
        "'count' has type 'int'",
    ),
    (
        "speed float",
        "Bolt(x: 1.0, speed: 1.0)",
        "'speed' has type 'float'",
    ),
    (
        "wide f64",
        "Bolt(x: 1.0, wide: 1.0)",
        "'wide' has type 'f64'",
    ),
    (
        "name String",
        "Bolt(x: 1.0, name: \"a\")",
        "'name' has type 'String'",
    ),
    (
        "owner Owner",
        "Bolt(x: 1.0, owner: Owner(n: 1))",
        "'owner' has type 'Owner'",
    ),
    (
        "dir Vec2<float>",
        "Bolt(x: 1.0, dir: Vec2<float>(1.0, 2.0))",
        "'dir' has type 'Vec2<float>'",
    ),
    (
        "inner Inner",
        "Bolt(x: 1.0, inner: Inner(n: 1))",
        "'inner.n' has type 'int'",
    ),
];

/// A buffer of a struct with such a field is refused where it is declared,
/// naming the field and its type, with a repair, and only there: the kernel
/// reading a field of an element is not refused again for the element.
#[test]
fn a_struct_with_a_field_no_buffer_holds_is_refused_at_the_declaration() {
    for (field, element, named) in UNBUFFERED {
        let source = format!(
            "
use system.gpu
use system.gpu.vector
use system.collections.array

class Owner
    var n int

struct Inner
    n int

struct Bolt
    x f32
    {field}

fn main()
    gpu var bolts = [{element}]
    gpu forall i in 0..1
        bolts[i].x = 2.0
"
        );
        let diagnostic = assert_refused_at(&source, "MER_TAR_007", "gpu var bolts");
        assert!(diagnostic.message.contains(named), "{}", diagnostic.message);
        assert!(
            diagnostic
                .help
                .as_deref()
                .is_some_and(|help| !help.is_empty()),
            "{diagnostic:#?}"
        );
        let reported = miri_check_json(&source).diagnostics;
        assert_eq!(reported.len(), 1, "{field}: {reported:#?}");
    }
}

/// A list of structs holding strings keeps its structs in one buffer on the
/// host, and that buffer still does not cross: the addresses of the strings
/// are among its bytes.
#[test]
fn a_list_of_structs_holding_strings_is_refused_as_a_device_buffer() {
    let source = "
use system.gpu
use system.collections.list

struct Record
    name String
    weight f32

fn main()
    let held = List([Record(name: f\"a{1}\", weight: 1.0)])
    gpu let records = held
    gpu forall i in 0..1
        let w = records[i].weight
";
    assert_refused_at(source, "MER_TAR_007", "gpu let records");
}

/// The repair names the 32-bit type that holds the field's numbers.
#[test]
fn the_refusal_of_an_int_field_repairs_it_to_i32() {
    let source = "
use system.gpu
use system.collections.array

struct Bolt
    x f32
    count int

fn main()
    gpu var bolts = Array<Bolt, 4>()
    gpu forall i in 0..4
        bolts[i].x = 2.0
";
    let diagnostic = assert_refused_at(source, "MER_TAR_007", "gpu var bolts");
    assert!(
        diagnostic.message.contains("'count'"),
        "{}",
        diagnostic.message
    );
    let reported = miri_check_json(source).diagnostics;
    assert_eq!(reported.len(), 1, "{reported:#?}");
    let help = diagnostic.help.unwrap_or_default();
    assert!(help.contains("count i32"), "{help}");
}

/// A sized constructor of a struct with a string field is refused for the
/// field no buffer holds, the reason a literal is refused too, with no
/// follow-on refusal of the zeroed elements or of the kernel's capture.
#[test]
fn a_sized_constructor_of_a_struct_with_a_string_is_refused_once() {
    let source = "
use system.gpu
use system.collections.array

struct Label
    x f32
    name String

fn main()
    gpu var labels = Array<Label, 4>()
    gpu forall i in 0..4
        labels[i].x = 2.0
";
    let envelope = miri_check_json(source);
    let codes: Vec<_> = (envelope.diagnostics.iter())
        .filter_map(|d| d.code.as_deref())
        .collect();
    assert_eq!(codes, ["MER_TAR_007"], "{:#?}", envelope.diagnostics);
    assert!(
        envelope.diagnostics[0]
            .message
            .contains("'name' has type 'String'"),
        "{:#?}",
        envelope.diagnostics
    );
}

/// A fixed-size array field, in each spelling and of each element a buffer
/// could otherwise hold or not: its type, a value of it, and the type the
/// refusal names it at. The host holds such an array behind a reference, not
/// inline in the struct, so a buffer holding the struct as its bytes would
/// hold the reference.
const ARRAY_FIELDS: [(&str, &str, &str); 6] = [
    (
        "Array<f32, 5>",
        "[1.0, 2.0, 3.0, 4.0, 5.0]",
        "'broken' has type '[f32; 5]'",
    ),
    (
        "[f32; 5]",
        "[1.0, 2.0, 3.0, 4.0, 5.0]",
        "'broken' has type '[f32; 5]'",
    ),
    (
        "[Vec4<f32>; 2]",
        "[Vec4<f32>(1.0, 2.0, 3.0, 4.0), Vec4<f32>(5.0, 6.0, 7.0, 8.0)]",
        "'broken' has type '[Vec4<f32>; 2]'",
    ),
    (
        "[Spark; 2]",
        "[Spark(heat: 1.0), Spark(heat: 2.0)]",
        "'broken' has type '[Spark; 2]'",
    ),
    (
        "[[f32; 2]; 2]",
        "[[1.0, 2.0], [3.0, 4.0]]",
        "'broken' has type '[[f32; 2]; 2]'",
    ),
    (
        "[bool; 2]",
        "[true, false]",
        "'broken' has type '[bool; 2]'",
    ),
];

/// A program declaring `Board`, whose field `broken` has type `field`, made
/// gpu-resident at the top level by `declaration` and written by a frame.
fn board_program(field: &str, declaration: &str) -> String {
    format!(
        "
use system.gpu
use system.gpu.vector
use system.collections.array

struct Spark
    heat f32

struct Board
    score f32
    broken {field}

{declaration}

gpu frame
    forall i in 0..1
        board[i].score = 1.0
"
    )
}

/// A struct with a fixed-size array field is refused once, where its buffer
/// is declared, naming the field and its type, however the buffer is made:
/// never as a sized constructor whose zeroed elements are invalid, and with
/// no follow-on refusal of the frame that writes the refused buffer.
#[test]
fn a_struct_with_an_array_field_is_refused_once_for_the_field_however_its_buffer_is_made() {
    let declarations = [
        "gpu var board = Array<Board, 1>()",
        "gpu var board = [Board(score: 1.0, broken: VALUE)]",
        "let host = [Board(score: 1.0, broken: VALUE)]\ngpu var board = host",
    ];
    for (field, value, named) in ARRAY_FIELDS {
        for declaration in declarations {
            let declaration = declaration.replace("VALUE", value);
            let source = board_program(field, &declaration);
            let reported = miri_check_json(&source).diagnostics;
            let codes: Vec<_> = (reported.iter())
                .filter_map(|d| d.code.as_deref())
                .collect();
            assert_eq!(codes, ["MER_TAR_007"], "{source}\n{reported:#?}");
            assert!(reported[0].message.contains(named), "{reported:#?}");
        }
    }
}

/// A struct of `fields` `f32` fields, named `Run`: 32 of them fill the
/// 128 bytes the host holds a struct inline in, 33 spill past them.
fn run_struct(fields: usize) -> String {
    (0..fields).map(|n| format!("    f{n} f32\n")).collect()
}

/// A `Run` built with every one of its `fields` fields written.
fn run_value(fields: usize) -> String {
    let written: Vec<String> = (0..fields).map(|n| format!("f{n}: 0.0")).collect();
    format!("Run({})", written.join(", "))
}

/// A program with a buffer of `Run`, a struct of `fields` fields, made by
/// `declaration` and written by a kernel.
fn run_program(fields: usize, declaration: &str) -> String {
    format!(
        "
use system.gpu
use system.collections.array

struct Run
{}
fn main()
    {declaration}
    gpu forall i in 0..1
        run[i].f0 = 1.0
",
        run_struct(fields)
    )
}

/// Each way a buffer of a struct is made: the sized constructor, a literal,
/// and a host value made resident.
fn run_buffer_declarations(fields: usize) -> [String; 3] {
    let value = run_value(fields);
    [
        "gpu var run = Array<Run, 1>()".to_string(),
        format!("gpu var run = [{value}]"),
        format!("let host = [{value}]\n    gpu var run = host"),
    ]
}

/// A struct past the 128 bytes the host holds inline is refused once,
/// for its size and with the repair that splits it, however its buffer is
/// made: never as a sized constructor whose zeroed elements are invalid.
#[test]
fn a_struct_past_the_inline_bound_is_refused_once_for_its_size_however_its_buffer_is_made() {
    for declaration in run_buffer_declarations(33) {
        let source = run_program(33, &declaration);
        let reported = miri_check_json(&source).diagnostics;
        assert_eq!(reported.len(), 1, "{declaration}: {reported:#?}");
        let diagnostic = &reported[0];
        assert_eq!(
            diagnostic.code.as_deref(),
            Some("MER_TAR_007"),
            "{diagnostic:#?}"
        );
        assert!(
            diagnostic.message.contains("spans more than 128 bytes"),
            "{diagnostic:#?}"
        );
        let help = diagnostic.help.as_deref().unwrap_or_default();
        assert!(help.contains("Split the struct"), "{diagnostic:#?}");
    }
}

/// A struct that fills the 128 bytes exactly is held inline, so every way
/// of making its buffer is accepted.
#[test]
fn a_struct_at_the_inline_bound_makes_a_buffer_every_way() {
    for declaration in run_buffer_declarations(32) {
        let source = run_program(32, &declaration);
        let reported = miri_check_json(&source).diagnostics;
        let errors: Vec<_> = (reported.iter())
            .filter(|d| d.severity == "error")
            .collect();
        assert!(errors.is_empty(), "{declaration}: {errors:#?}");
    }
}

/// On the host, whether zero is a valid struct past the inline bound is the
/// sized constructor's own question, refused once as it always was.
#[test]
fn a_host_sized_constructor_of_a_struct_past_the_inline_bound_is_refused_as_zeroed() {
    let source = format!(
        "
use system.collections.array

struct Run
{}
fn main()
    let run = Array<Run, 1>()
    println(f'{{run[0].f0}}')
",
        run_struct(33)
    );
    let codes: Vec<_> = (miri_check_json(&source).diagnostics.into_iter())
        .filter_map(|d| d.code)
        .collect();
    assert_eq!(codes, ["MER_TYP_052"]);
}

/// A buffer of strings made by the sized constructor is refused as the
/// literal is, for what a gpu-resident value may hold, and only once.
#[test]
fn a_sized_constructor_of_strings_in_a_buffer_is_refused_as_not_accelerable() {
    let source = "
use system.collections.array

fn main()
    gpu var names = Array<String, 2>()
";
    let reported = miri_check_json(source).diagnostics;
    let codes: Vec<_> = (reported.iter())
        .filter_map(|d| d.code.as_deref())
        .collect();
    assert_eq!(codes, ["MER_TAR_007"], "{reported:#?}");
    assert!(
        reported[0].message.contains("cannot be gpu-resident"),
        "{reported:#?}"
    );
}

/// The sized constructor of a struct whose every field is valid at zero
/// builds zeroed elements on the host.
#[test]
fn a_sized_constructor_of_a_struct_starts_every_field_at_zero() {
    let source = "
use system.gpu.vector
use system.collections.array

struct Cell
    n int
    on bool
    at Vec2<f32>

fn main()
    var cells = Array<Cell, 3>()
    cells[1].n = 5
    println(f'{cells[0].n} {cells[0].on} {cells[0].at.y} {cells[1].n} {cells[2].n}')
";
    assert_runs_with_output(source, "0 false 0.0 5 0");
}

/// A struct holding an enum has no zero value of its own: the enum's first
/// variant is no value a reader wrote, so the constructor is refused.
#[test]
fn a_sized_constructor_of_a_struct_holding_an_enum_is_refused() {
    let source = "
use system.collections.array

enum Color
    Red
    Green

struct Paint
    color Color

let a = Array<Paint, 4>()
";
    assert_compiler_error(source, "allocates its elements zeroed");
}

/// The web bundle tells the browser runtime each element's stride and the
/// offset and type of every number it holds; a sized buffer starts zeroed.
#[test]
fn the_web_manifest_carries_the_stride_and_offsets_of_a_struct_buffer() {
    let manifest = read_manifest(&build_bundle_to_tempdir(&web_program(
        "Array<Padded, 4>()",
        "ps[i].a = ps[i].v.y + 1.0",
    )));
    let buffer = buffer_named(&manifest, "ps");
    assert_eq!(buffer["stride"], 32, "{buffer:#}");
    assert_eq!(buffer["length"], 4, "{buffer:#}");
    assert!(buffer["initialData"].is_null(), "{buffer:#}");
    assert_eq!(
        lanes(buffer),
        [
            ("a", "f32", 0),
            ("v.x", "f32", 16),
            ("v.y", "f32", 20),
            ("v.z", "f32", 24),
            ("id", "u32", 28)
        ]
    );
    for kernel in manifest["seed"].as_array().expect("seed is an array") {
        validate_wgsl(kernel["wgsl"].as_str().expect("wgsl is a string"));
    }
}

/// A literal's elements are written lane by lane, in the order the manifest
/// lists the lanes.
#[test]
fn the_web_manifest_carries_a_struct_literal_lane_by_lane() {
    let manifest = read_manifest(&build_bundle_to_tempdir(&web_program(
        "[Padded(a: 1.0, v: Vec3<f32>(2.0, 3.0, 4.0), id: 5), Padded(id: 6, a: 7.5, v: Vec3<f32>(8.0, 9.0, 10.0))]",
        "ps[i].a = ps[i].v.y + 1.0",
    )));
    let buffer = buffer_named(&manifest, "ps");
    assert_eq!(buffer["length"], 2, "{buffer:#}");
    assert_eq!(
        buffer["initialData"],
        serde_json::json!([1, 2, 3, 4, 5, 7.5, 8, 9, 10, 6]),
        "{buffer:#}"
    );
}

/// A buffer of vectors strides by the vector's alignment on the web too.
#[test]
fn the_web_manifest_carries_the_stride_of_a_vector_buffer() {
    let source = "
use system.gpu
use system.gpu.vector
use system.collections.array

fn main()
    gpu var vs = [Vec3<f32>(1.0, 2.0, 3.0), Vec3<f32>(4.0, 5.0, 6.0)]
    gpu var out = Array<f32, 2>()
    gpu forall i in 0..2
        out[i] = vs[i].x + vs[i].z
";
    let manifest = read_manifest(&build_bundle_to_tempdir(source));
    let buffer = buffer_named(&manifest, "vs");
    assert_eq!(buffer["stride"], 16, "{buffer:#}");
    assert_eq!(
        lanes(buffer),
        [("x", "f32", 0), ("y", "f32", 4), ("z", "f32", 8)]
    );
    assert_eq!(
        buffer["initialData"],
        serde_json::json!([1, 2, 3, 4, 5, 6]),
        "{buffer:#}"
    );
}

/// A buffer of numbers keeps the manifest entry it had: no stride and no
/// lanes.
#[test]
fn the_web_manifest_of_a_number_buffer_has_no_lanes() {
    let source = "
use system.gpu
use system.collections.array

fn main()
    gpu var out = Array<f32, 4>()
    gpu forall i in 0..4
        out[i] = i as f32
";
    let manifest = read_manifest(&build_bundle_to_tempdir(source));
    let buffer = buffer_named(&manifest, "out");
    assert!(buffer.get("stride").is_none(), "{buffer:#}");
    assert!(buffer.get("lanes").is_none(), "{buffer:#}");
}

/// Under a stub GPU device the browser runtime writes each lane of a struct
/// literal at its offset and reads the paint buffer back lane by lane.
const STRUCT_STUB_DRIVER: &str = r#"
import { runHeadless } from "./miri-gpu.js";
import fs from "fs";
globalThis.GPUBufferUsage = { STORAGE:1, COPY_SRC:2, COPY_DST:4, UNIFORM:8, MAP_READ:16 };
globalThis.GPUShaderStage = { COMPUTE:1 };
globalThis.GPUMapMode = { READ:1 };
const uploads = {};
const byLabel = {};
function buf(label, size){ const ab = new ArrayBuffer(size||4); byLabel[label] = ab;
  return { label, ab, getMappedRange:(o=0,l)=>l?ab.slice(o,o+l):ab, unmap(){
    if (label.startsWith("miri-") && !(label in uploads)) uploads[label] = Array.from(new Uint8Array(ab)); },
    destroy(){}, mapAsync:async()=>{}, size }; }
let staged = null;
const device = {
  limits:{}, lost:new Promise(()=>{}),
  createBuffer:({label,size,mappedAtCreation})=>{ const b = buf(label,size);
    if (label === "miri-readback") staged = b; return b; },
  createShaderModule:()=>({}), createBindGroupLayout:()=>({}), createPipelineLayout:()=>({}),
  createComputePipeline:(d)=>({ entry:d.compute.entryPoint }),
  createBindGroup:()=>({}),
  createCommandEncoder:()=>({
    beginComputePass:()=>({ setPipeline(){}, setBindGroup(){}, dispatchWorkgroups(){}, end(){} }),
    copyBufferToBuffer(src, so, dst, d, size){ new Uint8Array(dst.ab).set(new Uint8Array(src.ab).slice(so, so + size), d); },
    finish:()=>({}) }),
  queue:{ submit(){}, writeBuffer(){}, onSubmittedWorkDone:async()=>{} }, destroy(){},
};
Object.defineProperty(globalThis, "navigator",
  { value:{ gpu:{ requestAdapter:async()=>({ requestDevice:async()=>device, limits:{} }) } }, configurable:true });
const manifest = JSON.parse(fs.readFileSync(process.argv[2], "utf8"));
const result = await runHeadless(manifest, { frames: 0 });
console.log(JSON.stringify({ paint: manifest.paint, values: result.values, uploads }));
"#;

#[test]
fn the_browser_runtime_uploads_and_reads_back_a_struct_buffer_lane_by_lane() {
    let Some(node) = resolve_runtime("MIRI_NODE", "node") else {
        eprintln!("skipping: no Node runtime found (set MIRI_NODE or install node)");
        return;
    };
    // The kernel writes nothing a stub device runs, so the readback is the
    // upload, decoded lane by lane.
    let bundle = build_bundle(&web_program(
        "[Padded(a: 1.0, v: Vec3<f32>(2.0, 3.0, 4.0), id: 5), Padded(a: -7.5, v: Vec3<f32>(8.0, 9.0, 10.0), id: 6)]",
        "ps[i].a = ps[i].v.y + 1.0",
    ));
    let driver = bundle.join("struct-stub-driver.mjs");
    std::fs::write(&driver, STRUCT_STUB_DRIVER).expect("write stub driver");
    let output = std::process::Command::new(&node)
        .arg(&driver)
        .arg(manifest_path(&bundle))
        .output()
        .expect("run node stub driver");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "stub driver must run:\nstdout: {stdout}\nstderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let trace: serde_json::Value = serde_json::from_str(stdout.trim()).expect("a JSON trace");
    assert_eq!(trace["paint"], "ps", "{trace:#}");
    assert_eq!(
        trace["values"],
        serde_json::json!([1, 2, 3, 4, 5, -7.5, 8, 9, 10, 6]),
        "{trace:#}"
    );
    let bytes: Vec<u8> = (trace["uploads"]["miri-ps"].as_array())
        .expect("the buffer was uploaded")
        .iter()
        .map(|byte| {
            byte.as_u64()
                .and_then(|b| u8::try_from(b).ok())
                .unwrap_or(0)
        })
        .collect();
    assert_eq!(bytes.len(), 64, "two elements of 32 bytes");
    let f32_at = |offset: usize| f32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
    let u32_at = |offset: usize| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
    assert_eq!(
        [f32_at(0), f32_at(16), f32_at(20), f32_at(24)],
        [1.0, 2.0, 3.0, 4.0]
    );
    assert_eq!(u32_at(28), 5);
    assert_eq!([f32_at(32), f32_at(48), f32_at(56)], [-7.5, 8.0, 10.0]);
    assert_eq!(u32_at(60), 6);
}

/// A web program binding one buffer `ps` of `Padded`, an `f32`, a
/// `Vec3<f32>` and a `u32`, built by `init` and written by `step`.
fn web_program(init: &str, step: &str) -> String {
    format!(
        "
use system.gpu
use system.gpu.vector
use system.collections.array

struct Padded
    a f32
    v Vec3<f32>
    id u32

gpu var ps = {init}

gpu forall i in 0..2
    {step}
"
    )
}

fn buffer_named<'m>(manifest: &'m serde_json::Value, name: &str) -> &'m serde_json::Value {
    (manifest["buffers"].as_array().expect("buffers is an array"))
        .iter()
        .find(|buffer| buffer["name"] == name)
        .unwrap_or_else(|| panic!("a buffer '{name}' in {manifest:#}"))
}

fn lanes(buffer: &serde_json::Value) -> Vec<(&str, &str, u64)> {
    (buffer["lanes"].as_array().expect("lanes is an array"))
        .iter()
        .map(|lane| {
            (
                lane["name"].as_str().unwrap_or_default(),
                lane["ty"].as_str().unwrap_or_default(),
                lane["offset"].as_u64().unwrap_or_default(),
            )
        })
        .collect()
}

/// `source` with every kernel run on the host: `gpu var` a plain `var` and
/// `gpu forall` a plain `for`, so the host computes what the device must.
fn host_twin(source: &str) -> String {
    source
        .replace("gpu var", "var")
        .replace("gpu forall", "for")
}
