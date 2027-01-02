// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A `gpu frame` exchanges two of its buffers where it says so: `swap` is a
//! step of the frame's sequence, natively and in a web bundle's manifest, and
//! it is the only thing that exchanges two buffers. A frame written for a
//! driver that paired `x_a` with `x_b` by name is reported, with the `swap` to
//! add.
//!
//! The values of a web bundle are read from a real WebGPU device, under Deno.
//! Where no Deno is installed those tests are skipped, and the manifest and
//! stub-device tests stand alone.

use super::device::require_gpu_int64;
use super::headless_runner::{build_bundle, manifest_path, resolve_runtime};
use super::utils::*;
use crate::utils::miri_check_json;
use std::fs;
use std::process::Command;

/// Runs the bundle of `source` for each of `frames` frames on a real WebGPU
/// device and returns what `reduce`, a JavaScript function of the paint
/// buffer's values, makes of each run. `None` when no Deno is installed.
fn run_on_the_web(source: &str, frames: &[usize], reduce: &str) -> Option<Vec<serde_json::Value>> {
    let Some(deno) = resolve_runtime("MIRI_DENO", "deno") else {
        eprintln!("skipping: no Deno runtime found (set MIRI_DENO or install deno)");
        return None;
    };
    let bundle = build_bundle(source);
    let driver = bundle.join("frames-driver.mjs");
    let script = format!(
        r#"import {{ runHeadless }} from "./miri-gpu.js";
import {{ readFileSync }} from "node:fs";
import process from "node:process";
const manifest = JSON.parse(readFileSync(process.argv[2], "utf8"));
const reduce = {reduce};
const out = [];
for (const frames of {frames:?}) {{
    out.push(reduce((await runHeadless(manifest, {{ frames }})).values));
}}
process.stdout.write(JSON.stringify(out) + "\n");
process.exit(0);
"#
    );
    fs::write(&driver, script).expect("write the frames driver");
    let output = Command::new(&deno)
        .args(["run", "--allow-read", "--unstable-webgpu"])
        .arg(&driver)
        .arg(manifest_path(&bundle))
        .output()
        .expect("run the frames driver");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "the bundle runs:\nstdout: {stdout}\nstderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Some(serde_json::from_str(stdout.trim()).expect("the driver prints JSON"))
}

const WHOLE: &str = "(values) => Array.from(values)";

fn web_values(source: &str, frames: &[usize]) -> Option<Vec<Vec<f64>>> {
    let runs = run_on_the_web(source, frames, WHOLE)?;
    let numbers = |run: &serde_json::Value| {
        (run.as_array().expect("values").iter())
            .map(|value| value.as_f64().expect("a number"))
            .collect()
    };
    Some(runs.iter().map(numbers).collect())
}

/// A frame of `steps` generations of Game of Life on a 6×6 torus, painting the
/// newest one.
fn life(steps: &str) -> String {
    format!(
        r#"
use system.memory
use system.collections.array

const SIDE = 6
const CELLS = SIDE * SIDE

gpu var grid = Array<i32, CELLS>()
gpu var next = Array<i32, CELLS>()
gpu var paint = Array<f32, CELLS>()

fn rule(grid Array<i32, CELLS>, i int) i32
    let x = i % SIDE
    let y = i / SIDE
    var n = 0
    for dy in 0..3
        for dx in 0..3
            if dx != 1 or dy != 1
                if grid[((y + dy + SIDE - 1) % SIDE) * SIDE + (x + dx + SIDE - 1) % SIDE] == 1
                    n = n + 1
    if n == 3
        return 1
    return grid[i] if n == 2 else 0

forall i in 0..CELLS
    grid[i] = 1 if i == 1 or i == 8 or i == 12 or i == 13 or i == 14 else 0

gpu frame
{steps}    forall i in 0..CELLS
        paint[i] = grid[i] as f32
"#
    )
}

const ONE_STEP: &str = "    forall i in 0..CELLS
        next[i] = rule(grid, i)
    swap(out grid, out next)
";

const TEN_STEPS: &str = "    for _ in 0..10
        forall i in 0..CELLS
            next[i] = rule(grid, i)
        swap(out grid, out next)
";

/// The live cells of generation `generations` of the glider, by the rules.
fn glider(generations: usize) -> Vec<f64> {
    let mut grid = vec![false; 36];
    for i in [1, 8, 12, 13, 14] {
        grid[i] = true;
    }
    for _ in 0..generations {
        grid = life_step(&grid, 6, 6);
    }
    grid.iter()
        .map(|&alive| f64::from(u8::from(alive)))
        .collect()
}

fn life_step(grid: &[bool], width: usize, height: usize) -> Vec<bool> {
    (0..grid.len())
        .map(|i| {
            let (x, y) = (i % width, i / width);
            let neighbours = (0..9)
                .filter(|&k| k != 4)
                .filter(|k| {
                    let row = (y + k / 3 + height - 1) % height;
                    grid[row * width + (x + k % 3 + width - 1) % width]
                })
                .count();
            neighbours == 3 || (neighbours == 2 && grid[i])
        })
        .collect()
}

#[test]
fn life_advances_one_generation_a_frame_on_the_web() {
    let Some(runs) = web_values(&life(ONE_STEP), &[1, 2, 7, 10]) else {
        return;
    };
    assert_eq!(runs, [glider(1), glider(2), glider(7), glider(10)]);
    assert_ne!(runs[0], runs[1], "the glider moves");
}

#[test]
fn ten_steps_in_one_frame_equal_ten_frames_of_one_step_on_the_web() {
    let (Some(ten_steps), Some(ten_frames)) = (
        web_values(&life(TEN_STEPS), &[1, 3]),
        web_values(&life(ONE_STEP), &[10, 30]),
    ) else {
        return;
    };
    assert_eq!(ten_steps, ten_frames);
    assert_eq!(ten_steps[0], glider(10));
}

/// A buffer read across the exchange in the same frame: after the swap each
/// name denotes what the other did, so the first frame paints 10 and each
/// later one, reading what the last frame left, 11. The order of the two reads
/// in the pass decides the order of its bindings and nothing else.
#[test]
fn a_frame_reads_across_its_swap_what_the_last_frame_wrote() {
    for sum in [
        "step_b[i] * 10.0 + step_a[i]",
        "step_a[i] + step_b[i] * 10.0",
    ] {
        let source = format!(
            r#"
use system.memory
use system.collections.array

gpu var step_a = Array<f32, 4>()
gpu var step_b = Array<f32, 4>()
gpu var paint = Array<f32, 4>()

gpu frame
    forall i in 0..4
        step_b[i] = 1.0
    forall i in 0..4
        paint[i] = {sum}
    swap(out step_a, out step_b)
"#
        );
        let Some(runs) = web_values(&source, &[1, 2, 3]) else {
            return;
        };
        assert_eq!(runs, [[10.0; 4], [11.0; 4], [11.0; 4]], "{sum}");
    }
}

/// The swap takes effect where it stands: the pass after it reads under `a`
/// what the pass before it wrote to `b`.
const SWAP_BETWEEN_PASSES: &str = r#"
use system.io
use system.memory
use system.collections.array

gpu var a = Array<f32, 2>()
gpu var b = Array<f32, 2>()
gpu var paint = Array<f32, 2>()

forall i in 0..2
    a[i] = 1.0

gpu frame
    forall i in 0..2
        b[i] = a[i] + 1.0
    swap(out a, out b)
    forall i in 0..2
        paint[i] = a[i] * 10.0 + b[i]
"#;

#[test]
fn a_swap_between_two_passes_takes_effect_in_order_on_the_web() {
    let Some(runs) = web_values(SWAP_BETWEEN_PASSES, &[1, 2, 3]) else {
        return;
    };
    assert_eq!(runs, [[21.0; 2], [32.0; 2], [43.0; 2]]);
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_swap_between_two_passes_takes_effect_in_order_natively() {
    require_gpu_int64();
    assert_runs_with_output(
        &format!(
            "{SWAP_BETWEEN_PASSES}\nlet host = paint\nprintln(f\"{{host[0]}} {{host[1]}}\")\n"
        ),
        "21.0 21.0",
    );
}

/// The published Game of Life, against the rules run on the host: every cell
/// of its 320×180 grid, over the frames a viewer sees first.
#[test]
fn the_published_life_demo_follows_the_rules_on_the_web() {
    let source = include_str!("../../../examples/gpu/web/game_of_life.mi");
    // A live cell glows yellow past any trail; the pixel read is its second of
    // four, which the rounded dot fills.
    let alive = "(values) => { const cells = []; \
         for (let y = 0; y < 180; y++) for (let x = 0; x < 320; x++) \
         if (values[((y * 4 + 1) * 1280 + x * 4 + 1) * 4] > 1) cells.push(y * 320 + x); \
         return cells; }";
    let Some(runs) = run_on_the_web(source, &[1, 2, 5], alive) else {
        return;
    };
    let soup = |i: usize| {
        let a = (i * 1597 + 51749) % 40000;
        let b = (a * a + a * 37 + 11) % 40009;
        (b * 613 + 7919) % 40009 % 100 < 18
    };
    let mut grid: Vec<bool> = (0..320 * 180).map(soup).collect();
    let mut generation = 0;
    for (run, frames) in runs.iter().zip([1, 2, 5]) {
        while generation < frames {
            grid = life_step(&grid, 320, 180);
            generation += 1;
        }
        let expected: Vec<usize> = (0..grid.len()).filter(|&i| grid[i]).collect();
        let shown: Vec<usize> = serde_json::from_value(run.clone()).expect("cells");
        assert_eq!(shown, expected, "after {frames} frames");
    }
}

/// The published particle field fades what the last frame left and adds to it.
#[test]
fn the_published_particles_demo_moves_on_the_web() {
    let source = include_str!("../../../examples/gpu/web/particles.mi");
    let total = "(values) => values.reduce((sum, value, i) => i % 4 == 3 ? sum : sum + value, 0)";
    let Some(runs) = run_on_the_web(source, &[1, 2, 6], total) else {
        return;
    };
    let light: Vec<f64> = runs.iter().filter_map(serde_json::Value::as_f64).collect();
    // Each frame adds the same deposit to what is left of the trails, so the
    // field brightens until the two balance. With no exchange every frame
    // fades an empty surface and the sum never moves.
    assert!(
        light[1] > light[0] * 1.1 && light[2] > light[1] * 1.1,
        "the trails build up over frames: {light:?}"
    );
}

/// The names and order of a frame's steps in the manifest: each pass as
/// `pass`, each swap as its two buffers.
fn manifest_steps(source: &str) -> Vec<String> {
    let text = fs::read_to_string(manifest_path(&build_bundle(source))).expect("the manifest");
    let manifest: serde_json::Value = serde_json::from_str(&text).expect("manifest parses");
    (manifest["framePasses"].as_array().expect("steps").iter())
        .map(|step| match step["swap"].as_array() {
            Some(pair) => {
                assert!(step.get("wgsl").is_none(), "a swap is no kernel: {step}");
                format!("{} <-> {}", pair[0], pair[1])
            }
            None => {
                assert!(step["wgsl"].is_string(), "a pass is a kernel: {step}");
                "pass".to_string()
            }
        })
        .collect()
}

#[test]
fn a_manifest_lists_each_swap_where_the_frame_makes_it() {
    let swap = "\"a\" <-> \"b\"";
    assert_eq!(manifest_steps(SWAP_BETWEEN_PASSES), ["pass", swap, "pass"]);
    let repeated = SWAP_BETWEEN_PASSES.replace(
        "    forall i in 0..2\n        b[i] = a[i] + 1.0\n    swap(out a, out b)\n",
        "    for _ in 0..2\n        forall i in 0..2\n            b[i] = a[i] + 1.0\n        swap(out a, out b)\n",
    );
    assert_eq!(
        manifest_steps(&repeated),
        ["pass", swap, "pass", swap, "pass"]
    );
}

/// The function may be imported under another name; the mark on it is what
/// makes the call a step.
#[test]
fn a_swap_imported_under_another_name_is_the_same_step() {
    let source = SWAP_BETWEEN_PASSES
        .replace("use system.memory\n", "use system.memory.{swap as trade}\n")
        .replace("swap(out a", "trade(out a");
    assert_eq!(manifest_steps(&source), ["pass", "\"a\" <-> \"b\"", "pass"]);
}

/// A bundle runs no host code after its seed kernels, so an exchange written
/// outside the frame would be lost: it is refused, with where to put it.
#[test]
fn a_swap_outside_the_frame_is_refused_by_the_web_build() {
    use miri::codegen::backend::BuildTarget;
    use miri::pipeline::{BuildOptions, Pipeline};
    let source =
        SWAP_BETWEEN_PASSES.replace("\ngpu frame\n", "\nswap(out a, out b)\n\ngpu frame\n");
    let directory = tempfile::tempdir().expect("a directory");
    let options = BuildOptions {
        target: BuildTarget::WebGpu,
        out_path: Some(directory.path().join("bundle")),
        release: false,
        opt_level: 0,
        preserve_frame_pointers: false,
        cpu_backend: Default::default(),
        emit_native_host: false,
        emit: Vec::new(),
    };
    let refused = Pipeline::new().build(&source, &options);
    let error = format!("{:?}", refused.expect_err("the build is refused"));
    assert!(error.contains("which a web bundle does not run"), "{error}");
    assert!(
        error.contains("move the `swap` into the `gpu frame`"),
        "{error}"
    );
}

/// Everything else a frame could hold in a swap's place is refused.
#[test]
fn a_frame_holds_no_other_call_and_no_branch_around_a_swap() {
    let frame = |step: &str| {
        format!(
            r#"
use system.io
use system.memory

fn main()
    gpu var a = [1, 2]
    gpu var b = [3, 4]
    var h = 1
    var k = 2
    gpu frame
        forall i in 0..2
            b[i] = a[i]
{step}
"#
        )
    };
    for (step, expected) in [
        (
            "        println(\"hi\")",
            "may only contain 'gpu forall' passes",
        ),
        (
            "        if h == 1\n            swap(out a, out b)",
            "may only contain 'gpu forall' passes",
        ),
        (
            "        swap(out h, out k)",
            "a 'gpu frame' exchanges device buffers only",
        ),
        (
            "        swap(out a, out h)",
            "an exchange moves no element between the two",
        ),
        ("        swap(out a, out a)", "same variable"),
        ("        swap(a, out b)", "MER_TYP_108"),
        ("        swap(a: out a, b: b)", "MER_TYP_108"),
    ] {
        assert_compiler_error(&frame(step), expected);
    }
}

/// A swap naming its parameters is the same step of the frame: the manifest
/// is the one of the swap written by position.
#[test]
fn a_swap_by_name_exchanges_the_same_two_buffers() {
    let manifest = |swap: &str| {
        let steps = ONE_STEP.replace("swap(out grid, out next)", swap);
        let bundle = build_bundle(&life(&steps));
        let text = fs::read_to_string(manifest_path(&bundle)).expect("the bundle has a manifest");
        // The first member is the program's file name, which each build makes up.
        let contents = text
            .split_once("\"canvas\"")
            .map(|(_, rest)| rest.to_string());
        contents.expect("the manifest describes its canvas")
    };
    let positional = manifest("swap(out grid, out next)");
    assert_eq!(manifest("swap(a: out grid, b: out next)"), positional);
    assert_eq!(manifest("swap(b: out next, a: out grid)"), positional);
}

#[test]
fn a_frame_of_swaps_alone_has_no_pass_to_run() {
    assert_compiler_error(
        r#"
use system.memory

fn main()
    gpu var a = [1, 2]
    gpu var b = [3, 4]
    gpu frame
        swap(out a, out b)
"#,
        "MER_TAR_005",
    );
}

const WARNING: &str = "MER_TAR_012";

/// How many diagnostics of `code` checking `source` reports.
fn count_warnings_with_code(source: &str, code: &str) -> usize {
    let envelope = miri_check_json(source);
    assert!(envelope.ok, "the program checks: {envelope:#?}");
    (envelope.diagnostics.iter())
        .filter(|d| d.code.as_deref() == Some(code))
        .count()
}

/// A frame in the shape the web driver used to pair, with `tail` after its
/// passes.
fn paired(tail: &str) -> String {
    format!(
        r#"
use system.memory
use system.collections.array

gpu var pos_a = Array<f32, 4>()
gpu var pos_b = Array<f32, 4>()
gpu var paint = Array<f32, 4>()

gpu frame
    forall i in 0..4
        pos_b[i] = pos_a[i] + 1.0
    forall i in 0..4
        paint[i] = pos_b[i]
{tail}"#
    )
}

#[test]
fn a_paired_frame_without_a_swap_is_reported_with_the_swap_to_add() {
    let envelope = miri_check_json(&paired(""));
    let warning = (envelope.diagnostics.iter())
        .find(|d| d.code.as_deref() == Some(WARNING))
        .unwrap_or_else(|| panic!("{WARNING} expected: {envelope:#?}"));
    assert!(envelope.ok, "a warning: the program still builds");
    let help = warning.help.as_deref().unwrap_or_default();
    assert!(
        help.contains("end the frame with `swap(out pos_a, out pos_b)`"),
        "{warning:#?}"
    );
}

/// A program with a `swap` of its own is told the same and edited by nobody:
/// the call the repair would write means the program's function there.
#[test]
fn a_program_with_a_swap_of_its_own_is_offered_no_edit() {
    let own = "fn swap(x int) int\n    return x\n\nlet n = swap(1)\nprintln(f\"{n}\")\n";
    for (declared, offers_an_edit) in [("", true), (own, false)] {
        let source = paired("").replace("use system.memory\n", "") + declared;
        let envelope = miri_check_json(&source);
        let warning = (envelope.diagnostics.iter())
            .find(|d| d.code.as_deref() == Some(WARNING))
            .unwrap_or_else(|| panic!("{WARNING} expected: {envelope:#?}"));
        assert_eq!(warning.repair.is_some(), offers_an_edit, "{warning:#?}");
    }
}

/// The pair's two names may be used either way round, and the program that
/// follows the repair is not reported.
#[test]
fn a_frame_that_swaps_the_pair_is_not_reported() {
    for swap in ["swap(out pos_a, out pos_b)", "swap(out pos_b, out pos_a)"] {
        let source = paired(&format!("    {swap}\n"));
        assert_eq!(count_warnings_with_code(&source, WARNING), 0, "{swap}");
    }
}

#[test]
fn a_pair_written_through_a_function_or_in_a_one_pass_frame_is_reported() {
    let through_a_function = r#"
use system.collections.array

gpu var s_a = Array<Atomic<u32>, 4>()
gpu var s_b = Array<Atomic<u32>, 4>()

fn carry(target Array<Atomic<u32>, 4>, source Array<Atomic<u32>, 4>, i int)
    atomic_exchange(target, i, source[i])

gpu frame
    forall i in 0..4
        carry(s_b, s_a, i)
"#
    .replace(
        "use system.collections.array\n",
        "use system.collections.array\nuse system.gpu.atomic\n",
    );
    let one_pass = r#"
use system.collections.array

gpu var s_a = Array<f32, 4>()
gpu var s_b = Array<f32, 4>()

gpu frame i in 0..4
    s_b[i] = s_a[i] + 1.0
"#;
    for source in [through_a_function.as_str(), one_pass] {
        assert_eq!(count_warnings_with_code(source, WARNING), 1, "{source}");
    }
}

/// A frame that carries nothing from one run to the next in the pair, or that
/// writes the new values back to the buffer it reads first, advances as it is.
#[test]
fn a_frame_that_needs_no_swap_is_not_reported() {
    let frame = |declarations: &str, body: &str| {
        format!("use system.collections.array\n\n{declarations}gpu var paint = Array<f32, 4>()\n\ngpu frame\n{body}")
    };
    let like = "gpu var s_a = Array<f32, 4>()\ngpu var s_b = Array<f32, 4>()\n";
    let unlike = "gpu var s_a = Array<f32, 4>()\ngpu var s_b = Array<f32, 8>()\n";
    let copy =
        |to: &str, from: &str| format!("    forall i in 0..4\n        {to}[i] = {from}[i]\n");
    let round_trip = frame(like, &(copy("s_b", "s_a") + &copy("s_a", "s_b")));
    let unlike_sizes = frame(unlike, &copy("s_b", "s_a"));
    let written_first = frame(
        like,
        &("    forall i in 0..4\n        s_a[i] = frame.time\n".to_string()
            + &copy("s_b", "s_a")
            + &copy("paint", "s_b")),
    );
    for source in [round_trip, unlike_sizes, written_first] {
        assert_eq!(count_warnings_with_code(&source, WARNING), 0, "{source}");
    }
}

/// Two buffers whose names pair nothing were never exchanged, and are not
/// guessed at.
#[test]
fn only_the_two_retired_suffixes_are_reported() {
    let source = paired("").replace("pos_b", "posb");
    assert_eq!(count_warnings_with_code(&source, WARNING), 0);
}
