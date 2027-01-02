// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Buffers of structs holding a `bool` or an enum without payloads.
//!
//! The host keeps such a field at its own width, a `bool` in one byte and an
//! enum at its tag's, and the upload and the readback copy the element's
//! bytes as they are. A kernel views the buffer as 32-bit words: it reads the
//! field out of its word and writes it back into the word, leaving the other
//! bytes of the word as they were. Where elements are spaced by a number of
//! bytes that is no multiple of four, two threads' elements share a word, and
//! the write is one atomic operation on it, so no thread's write is lost.
//!
//! Each program is checked three ways: the kernel module validates, the host
//! computes the values the device is held to, and the device computes them.

use super::bundle_validation::{build_bundle_to_tempdir, read_manifest, validate_wgsl};
use super::device::assert_gpu_runs_with_output;
use super::headless_runner::{build_bundle, manifest_path, resolve_runtime};
use super::helpers::{assert_gpu_wgsl_valid, compile_to_wgsl};
use super::utils::assert_runs_with_output;
use crate::integration::utils::assert_refused_at;
use crate::utils::miri_check_json;

/// A `bool` beside an `i32`, written by one kernel and read by the next.
const HANDS: &str = "
use system.gpu
use system.collections.array

struct Hands
    held bool
    presses i32

fn main()
    gpu var hands = Array<Hands, 4>()
    gpu forall i in 0..4
        hands[i].held = i < 2
        hands[i].presses = i as i32 + 10
    gpu forall i in 0..4
        if hands[i].held
            hands[i].presses = hands[i].presses * 2
    let h = hands
    println(f'{h[0].held} {h[1].held} {h[2].held} {h[3].held} {h[0].presses} {h[1].presses} {h[2].presses} {h[3].presses}')
";

const HANDS_OUTPUT: &str = "true true false false 20 22 12 13";

/// A `bool`, an enum, an `f32` and an `i32`, uploaded from a literal, matched
/// on in the kernel and read back.
const SHIPS: &str = "
use system.gpu
use system.collections.array

enum Phase
    Waiting
    Flying
    Landed

struct Ship
    alive bool
    phase Phase
    fuel f32
    hits i32

fn main()
    gpu var ships = [Ship(alive: true, phase: Phase.Waiting, fuel: 1.5, hits: 3), Ship(alive: false, phase: Phase.Flying, fuel: 2.5, hits: 4), Ship(alive: true, phase: Phase.Landed, fuel: 3.5, hits: 5)]
    gpu forall i in 0..3
        match ships[i].phase
            Phase.Waiting: ships[i].phase = Phase.Flying
            Phase.Flying: ships[i].phase = Phase.Landed
            Phase.Landed: ships[i].alive = false
        if ships[i].alive
            ships[i].fuel = ships[i].fuel * 2.0
        ships[i].hits = ships[i].hits + 1
    let h = ships
    println(f'{h[0].alive} {h[0].phase} {h[0].fuel} {h[0].hits}')
    println(f'{h[1].alive} {h[1].phase} {h[1].fuel} {h[1].hits}')
    println(f'{h[2].alive} {h[2].phase} {h[2].fuel} {h[2].hits}')
";

const SHIPS_OUTPUT: &str = "true Flying 3.0 4\nfalse Landed 2.5 5\nfalse Landed 3.5 6";

/// A whole element read, handed to a function, and written back; a whole
/// element built in the kernel.
const WHOLE_SHIPS: &str = "
use system.gpu
use system.collections.array

enum Phase
    Waiting
    Flying
    Landed

struct Ship
    alive bool
    phase Phase
    fuel f32
    hits i32

fn landed(s Ship) Ship
    Ship(alive: not s.alive, phase: Phase.Landed, fuel: s.fuel + 1.0, hits: s.hits * 3)

fn main()
    gpu var ships = [Ship(alive: false, phase: Phase.Waiting, fuel: 0.0, hits: 0), Ship(alive: false, phase: Phase.Waiting, fuel: 0.0, hits: 0), Ship(alive: false, phase: Phase.Waiting, fuel: 0.0, hits: 0), Ship(alive: false, phase: Phase.Waiting, fuel: 0.0, hits: 0)]
    gpu forall i in 0..4
        ships[i] = Ship(alive: i == 1, phase: Phase.Flying, fuel: i as f32, hits: i as i32)
    gpu forall i in 0..4
        if i > 1
            ships[i] = landed(ships[i])
    let h = ships
    println(f'{h[0].alive} {h[0].phase} {h[0].fuel} {h[0].hits}')
    println(f'{h[1].alive} {h[1].phase} {h[1].fuel} {h[1].hits}')
    println(f'{h[2].alive} {h[2].phase} {h[2].fuel} {h[2].hits}')
    println(f'{h[3].alive} {h[3].phase} {h[3].fuel} {h[3].hits}')
";

const WHOLE_SHIPS_OUTPUT: &str =
    "false Flying 0.0 0\ntrue Flying 1.0 1\ntrue Landed 3.0 6\ntrue Landed 4.0 9";

/// One `bool` per element: four threads' elements share each word, and 1,024
/// threads write their own.
const FLAGS: &str = "
use system.gpu
use system.collections.array

struct Flag
    on bool

fn main()
    gpu var flags = Array<Flag, 1024>()
    gpu forall i in 0..1024
        flags[i].on = i % 3 == 0
    gpu forall i in 0..1024
        if i % 2 == 0
            flags[i].on = not flags[i].on
    let h = flags
    var count = 0
    for f in h
        if f.on
            count = count + 1
    println(f'{count} {h[0].on} {h[1].on} {h[2].on} {h[3].on} {h[1022].on} {h[1023].on}')
";

const FLAGS_OUTPUT: &str = "512 false false true true true true";

/// Three `bool`s per element: an element straddles the words of its
/// neighbours, and each thread writes all three of its own.
const TRIOS: &str = "
use system.gpu
use system.collections.array

struct Trio
    a bool
    b bool
    c bool

fn main()
    gpu var trios = Array<Trio, 1024>()
    gpu forall i in 0..1024
        trios[i].a = true
        trios[i].b = i % 2 == 1
        trios[i].c = i % 4 == 3
    gpu forall i in 0..1024
        trios[i].a = trios[i].b
    let h = trios
    var a = 0
    var b = 0
    var c = 0
    for t in h
        if t.a
            a = a + 1
        if t.b
            b = b + 1
        if t.c
            c = c + 1
    println(f'{a} {b} {c} {h[1022].a} {h[1023].a} {h[1023].c}')
";

const TRIOS_OUTPUT: &str = "512 512 256 false true true";

#[test]
fn a_bool_field_beside_a_number_emits_valid_wgsl() {
    assert_gpu_wgsl_valid(HANDS);
}

#[test]
fn a_bool_field_beside_a_number_computes_the_values_on_the_host() {
    assert_runs_with_output(&host_twin(HANDS), HANDS_OUTPUT);
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_bool_field_beside_a_number_computes_the_values() {
    assert_gpu_runs_with_output(HANDS, HANDS_OUTPUT);
}

/// Elements four bytes apart share no word, so each thread writes its own
/// words without an atomic.
#[test]
fn a_struct_spaced_by_whole_words_writes_its_bool_without_an_atomic() {
    let wgsl = compile_to_wgsl(HANDS);
    assert!(!wgsl.contains("atomic"), "{wgsl}");
}

#[test]
fn a_struct_of_a_bool_an_enum_and_numbers_emits_valid_wgsl() {
    assert_gpu_wgsl_valid(SHIPS);
}

#[test]
fn a_struct_of_a_bool_an_enum_and_numbers_computes_the_values_on_the_host() {
    assert_runs_with_output(&host_twin(SHIPS), SHIPS_OUTPUT);
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_struct_of_a_bool_an_enum_and_numbers_round_trips_and_matches_on_the_enum() {
    assert_gpu_runs_with_output(SHIPS, SHIPS_OUTPUT);
}

#[test]
fn a_whole_element_with_a_bool_and_an_enum_emits_valid_wgsl() {
    assert_gpu_wgsl_valid(WHOLE_SHIPS);
}

#[test]
fn a_whole_element_with_a_bool_and_an_enum_computes_the_values_on_the_host() {
    assert_runs_with_output(&host_twin(WHOLE_SHIPS), WHOLE_SHIPS_OUTPUT);
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_whole_element_with_a_bool_and_an_enum_is_read_passed_and_written() {
    assert_gpu_runs_with_output(WHOLE_SHIPS, WHOLE_SHIPS_OUTPUT);
}

#[test]
fn elements_sharing_a_word_emit_valid_wgsl() {
    assert_gpu_wgsl_valid(FLAGS);
    assert_gpu_wgsl_valid(TRIOS);
}

/// Elements one byte apart share a word, so a write to one is an atomic
/// operation on the word, never a plain store of it.
#[test]
fn elements_sharing_a_word_are_written_by_atomic_operations() {
    let wgsl = compile_to_wgsl(FLAGS);
    assert!(wgsl.contains("array<atomic<u32>>"), "{wgsl}");
    assert!(wgsl.contains("atomicOr"), "{wgsl}");
    assert!(wgsl.contains("atomicAnd"), "{wgsl}");
}

#[test]
fn elements_sharing_a_word_compute_the_values_on_the_host() {
    assert_runs_with_output(&host_twin(FLAGS), FLAGS_OUTPUT);
    assert_runs_with_output(&host_twin(TRIOS), TRIOS_OUTPUT);
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_thousand_threads_writing_one_byte_elements_lose_no_write() {
    assert_gpu_runs_with_output(FLAGS, FLAGS_OUTPUT);
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_thousand_threads_writing_three_byte_elements_lose_no_write() {
    assert_gpu_runs_with_output(TRIOS, TRIOS_OUTPUT);
}

/// Three one-byte elements: the buffer spans three bytes, which the upload
/// pads to a whole word and the readback leaves out.
const ODD_FLAGS: &str = "
use system.gpu
use system.collections.array

struct Flag
    on bool

fn main()
    gpu var flags = [Flag(on: true), Flag(on: false), Flag(on: true)]
    gpu forall i in 0..3
        flags[i].on = not flags[i].on
    let h = flags
    println(f'{h[0].on} {h[1].on} {h[2].on}')
";

const ODD_FLAGS_OUTPUT: &str = "false true false";

#[test]
fn a_buffer_of_no_whole_number_of_words_computes_the_values_on_the_host() {
    assert_runs_with_output(&host_twin(ODD_FLAGS), ODD_FLAGS_OUTPUT);
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_buffer_of_no_whole_number_of_words_uploads_and_reads_back() {
    assert_gpu_runs_with_output(ODD_FLAGS, ODD_FLAGS_OUTPUT);
}

/// An enum with a `drop` hook is a resource the host holds by reference, so a
/// struct holding one is refused where its buffer is declared, naming the
/// field and the reason, once.
#[test]
fn a_struct_holding_an_enum_with_a_drop_hook_is_refused_for_it() {
    let source = "
use system.gpu
use system.collections.array

enum Lamp
    On
    Off

    fn drop(self)
        println(\"gone\")

struct Slot
    lamp Lamp
    x f32

fn main()
    gpu var slots = [Slot(lamp: Lamp.On, x: 1.0)]
    gpu forall i in 0..1
        slots[i].x = 2.0
";
    let diagnostic = assert_refused_at(source, "MER_TAR_007", "gpu var slots");
    assert!(
        diagnostic.message.contains("'lamp' has type 'Lamp'")
            && diagnostic.message.contains("drop hook"),
        "{}",
        diagnostic.message
    );
    assert!(diagnostic.help.is_some(), "{diagnostic:#?}");
    assert_eq!(miri_check_json(source).diagnostics.len(), 1);
}

/// The frame program a game keeps its input and its state in: a `bool` held
/// from the mouse and an enum the frame moves on.
const FRAME_STATE: &str = "
use system.gpu
use system.collections.array

enum Phase
    Waiting
    Flying

struct Hands
    held bool
    presses i32

struct Run
    phase Phase
    clock f32

gpu var hands = Array<Hands, 1>()
gpu var run = [Run(phase: Phase.Waiting, clock: 0.0)]

gpu frame
    forall i in 0..1
        hands[i].held = frame.mouse_down
        run[i].phase = Phase.Flying
";

/// The web bundle lays each `bool` and enum field out where the host does, and
/// every kernel of the frame validates.
#[test]
fn the_web_manifest_carries_bool_and_enum_lanes_at_the_host_offsets() {
    let manifest = read_manifest(&build_bundle_to_tempdir(FRAME_STATE));
    let hands = buffer_named(&manifest, "hands");
    assert_eq!(hands["stride"], 8, "{hands:#}");
    assert_eq!(lanes(hands), [("held", "bool", 0), ("presses", "i32", 4)]);
    let run = buffer_named(&manifest, "run");
    assert_eq!(run["stride"], 16, "{run:#}");
    assert_eq!(lanes(run), [("phase", "enum", 0), ("clock", "f32", 8)]);
    assert_eq!(run["initialData"], serde_json::json!([0, 0]), "{run:#}");
    let kernels = (manifest["seed"].as_array().into_iter().flatten())
        .chain(manifest["framePasses"].as_array().into_iter().flatten());
    let mut validated = 0;
    for kernel in kernels {
        validate_wgsl(kernel["wgsl"].as_str().expect("wgsl is a string"));
        validated += 1;
    }
    assert!(validated > 0, "{manifest:#}");
}

/// A static web program over `Ship`s, uploaded from a literal and stepped
/// once, whose paint buffer the headless runner reads back lane by lane.
const WEB_SHIPS: &str = "
use system.gpu
use system.collections.array

enum Phase
    Waiting
    Flying
    Landed

struct Ship
    alive bool
    phase Phase
    fuel f32
    hits i32

gpu var ships = [Ship(alive: true, phase: Phase.Waiting, fuel: 1.5, hits: 3), Ship(alive: false, phase: Phase.Flying, fuel: 2.5, hits: 4)]

gpu forall i in 0..2
    match ships[i].phase
        Phase.Waiting: ships[i].phase = Phase.Landed
        Phase.Flying: ships[i].alive = true
        Phase.Landed: ships[i].hits = 0
    ships[i].fuel = ships[i].fuel + 1.0
";

/// The literal's lanes in manifest order: `alive`, `phase` (its stored tag,
/// the position the variant is declared at: `Waiting` 0, `Flying` 1, `Landed`
/// 2), `fuel`, `hits`.
#[test]
fn the_web_manifest_carries_a_literal_of_bools_and_enums_lane_by_lane() {
    let manifest = read_manifest(&build_bundle_to_tempdir(WEB_SHIPS));
    let ships = buffer_named(&manifest, "ships");
    assert_eq!(ships["stride"], 24, "{ships:#}");
    assert_eq!(
        lanes(ships),
        [
            ("alive", "bool", 0),
            ("phase", "enum", 8),
            ("fuel", "f32", 16),
            ("hits", "i32", 20)
        ]
    );
    assert_eq!(
        ships["initialData"],
        serde_json::json!([1, 0, 1.5, 3, 0, 1, 2.5, 4]),
        "{ships:#}"
    );
}

/// Under Deno's WebGPU the bundle uploads the literal, runs the kernel, and
/// reads the buffer back lane by lane.
#[test]
fn the_web_bundle_steps_bools_and_enums_on_the_device() {
    let Some(result) = deno_result(WEB_SHIPS) else {
        return;
    };
    assert_eq!(
        result["values"],
        serde_json::json!([1, 2, 2.5, 3, 1, 1, 3.5, 4]),
        "{result:#}"
    );
}

/// What the headless runner reads back of `source`'s bundle under Deno's
/// WebGPU; `None`, saying so, where no Deno or no adapter is here.
fn deno_result(source: &str) -> Option<serde_json::Value> {
    let Some(deno) = resolve_runtime("MIRI_DENO", "deno") else {
        eprintln!("skipping: no Deno runtime found (set MIRI_DENO or install deno)");
        return None;
    };
    let bundle = build_bundle(source);
    let output = std::process::Command::new(&deno)
        .arg("run")
        .arg("--allow-read")
        .arg("--unstable-webgpu")
        .arg(bundle.join("miri-gpu-headless.js"))
        .arg(manifest_path(&bundle))
        .output()
        .expect("run deno headless runner");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if stderr.contains("WebGPU unavailable") || stderr.contains("no adapter") {
        eprintln!("skipping: Deno has no WebGPU adapter here\n{stderr}");
        return None;
    }
    assert!(
        output.status.success(),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    Some(serde_json::from_str(stdout.trim()).expect("the runner prints JSON"))
}

/// A sized buffer starts zeroed, which for an enum without payloads is the
/// variant it declares first. The kernel matches with its arms in another
/// order than the declaration's, and moves the odd elements on.
const ZEROED_RUNS: &str = "
use system.gpu
use system.collections.array

enum Phase
    Waiting
    Flying
    Landed

struct Run
    clock f32
    phase Phase

fn main()
    gpu var run = Array<Run, 4>()
    gpu forall i in 0..4
        match run[i].phase
            Phase.Landed: run[i].clock = 3.0
            Phase.Waiting: run[i].clock = 1.0
            Phase.Flying: run[i].clock = 2.0
        if i % 2 == 1
            run[i].phase = Phase.Landed
    let r = run
    println(f'{r[0].phase} {r[0].clock} {r[1].phase} {r[1].clock} {r[2].phase} {r[2].clock} {r[3].phase} {r[3].phase as int}')
";

const ZEROED_RUNS_OUTPUT: &str = "Waiting 1.0 Landed 1.0 Waiting 1.0 Landed 2";

#[test]
fn a_zeroed_buffer_holding_an_enum_emits_valid_wgsl() {
    assert_gpu_wgsl_valid(ZEROED_RUNS);
}

#[test]
fn a_zeroed_buffer_holding_an_enum_starts_at_its_first_variant_on_the_host() {
    assert_runs_with_output(&host_twin(ZEROED_RUNS), ZEROED_RUNS_OUTPUT);
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_zeroed_buffer_holding_an_enum_starts_at_its_first_variant_on_the_device() {
    assert_gpu_runs_with_output(ZEROED_RUNS, ZEROED_RUNS_OUTPUT);
}

/// The same in a web bundle: the manifest gives the buffer no initial data,
/// and the kernel finds the first variant in every element.
#[test]
fn a_zeroed_web_buffer_holding_an_enum_starts_at_its_first_variant() {
    let source = "
use system.gpu
use system.collections.array

enum Phase
    Waiting
    Flying
    Landed

struct Run
    clock f32
    phase Phase

gpu var run = Array<Run, 2>()

gpu forall i in 0..2
    match run[i].phase
        Phase.Landed: run[i].clock = 3.0
        Phase.Waiting: run[i].clock = 1.0
        Phase.Flying: run[i].clock = 2.0
    if i == 1
        run[i].phase = Phase.Landed
";
    let manifest = read_manifest(&build_bundle_to_tempdir(source));
    let run = buffer_named(&manifest, "run");
    assert!(run["initialData"].is_null(), "{run:#}");
    let Some(result) = deno_result(source) else {
        return;
    };
    assert_eq!(
        result["values"],
        serde_json::json!([1, 0, 1, 2]),
        "{result:#}"
    );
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
