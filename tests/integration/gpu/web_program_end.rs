// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! How a mounted web program tells its page that it ended on its own.
//!
//! A program ends on its own when its device is lost or a kernel faults. Then
//! `mount`'s `opts.onEnd` is called once with the reason and the text the
//! console gets, the frame loop stops, input is detached and `resume()` does
//! nothing. The page's own `stop()` is not an ending: it calls nothing, and
//! after an ending it still releases the program's resources. The generated
//! `index.html` shows the reason beside its canvas.

use super::headless_runner::{build_bundle, manifest_path, resolve_runtime};
use std::fs;
use std::path::Path;
use std::process::Command;

/// A frame whose cast is checked and which reads the frame counter, so the
/// program carries a fault word and wires input. Under a real device its
/// cast faults within a few dozen frames.
const FRAME_CAST: &str = r#"
use system.collections.array

gpu var out = Array<i32, 64>()

gpu frame
    gpu forall i in 0..64
        out[i] = (i + frame.index * 100000000) as i32
"#;

/// The stub WebGPU a driver runs against. Each requested device is fresh and
/// can be lost on demand with `lose(info)`; its fault word starts at
/// `faultWord`, so `1` is an overflow already recorded. Animation frames are
/// queued per mount, and `runFrames` runs every queued one.
const STUB_PRELUDE: &str = r#"
globalThis.__stub = (() => {
  globalThis.GPUBufferUsage = { STORAGE:1, COPY_SRC:2, COPY_DST:4, UNIFORM:8, MAP_READ:16 };
  globalThis.GPUShaderStage = { COMPUTE:1, FRAGMENT:2, VERTEX:4 };
  globalThis.GPUMapMode = { READ:1 };
  const s = { errors: [], devices: [], frameDispatches: 0, listeners: 0, faultWord: 0,
    elements: {}, frames: new Map(), nextFrame: 1, ts: 0 };
  console.error = (...args) => s.errors.push(args.join(" "));
  s.tick = async (n = 3) => { for (let i = 0; i < n; i++) await new Promise((r) => setTimeout(r, 0)); };
  function buf(label, size) {
    const ab = new ArrayBuffer(size || 4);
    if (label === "miri-fault") new Uint32Array(ab)[0] = s.faultWord;
    return { label, ab, size, getMappedRange:(o=0,l)=>l?ab.slice(o,o+l):ab, unmap(){}, destroy(){},
      mapAsync:async()=>{} };
  }
  function makeDevice() {
    let lose = null;
    let pipeline = null;
    const device = {
      limits:{}, lost:new Promise((r) => { lose = r; }), lose:(info) => lose(info),
      createBuffer:({label,size})=>buf(label,size),
      createShaderModule:()=>({}), createBindGroupLayout:()=>({}), createPipelineLayout:(d)=>d,
      createComputePipeline:(d)=>({ entry:d.compute.entryPoint }), createRenderPipeline:()=>({}),
      createBindGroup:()=>({}),
      createCommandEncoder:()=>({
        beginComputePass:()=>({ setPipeline(p){ pipeline = p; }, setBindGroup(){}, end(){},
          dispatchWorkgroups(){ if (s.frameEntries.has(pipeline.entry)) s.frameDispatches++; } }),
        beginRenderPass:()=>({ setPipeline(){}, setBindGroup(){}, draw(){}, end(){} }),
        copyBufferToBuffer(src, so, dst, d, n){ new Uint8Array(dst.ab, d, n).set(new Uint8Array(src.ab, so, n)); },
        finish:()=>({}) }),
      queue:{ submit(){}, writeBuffer(){}, onSubmittedWorkDone:async()=>{} },
      destroy(){},
    };
    s.devices.push(device);
    return device;
  }
  Object.defineProperty(globalThis, "navigator",
    { value:{ gpu:{ requestAdapter:async()=>({ requestDevice:async()=>makeDevice(), limits:{} }),
      getPreferredCanvasFormat:()=>"bgra8unorm" } }, configurable:true });
  globalThis.requestAnimationFrame = (cb) => { const id = s.nextFrame++; s.frames.set(id, cb); return id; };
  globalThis.cancelAnimationFrame = (id) => { s.frames.delete(id); };
  s.runFrames = async (n) => {
    for (let f = 0; f < n; f++) {
      const due = [...s.frames.values()];
      s.frames.clear();
      for (const cb of due) cb(s.ts);
      s.ts += 16;
      await s.tick();
    }
  };
  const ctx = { configure(){}, getCurrentTexture:()=>({ createView:()=>({}) }) };
  s.canvas = () => ({ width:0, height:0, getContext:()=>ctx,
    getBoundingClientRect:()=>({ left:0, top:0, width:512, height:512 }),
    addEventListener(){ s.listeners++; }, removeEventListener(){ s.listeners--; } });
  s.element = (id) => {
    if (!s.elements[id]) {
      s.elements[id] = id === "output" ? s.canvas()
        : { id, textContent: "", innerHTML: "", className: "", hidden: true };
    }
    return s.elements[id];
  };
  globalThis.document = { getElementById: (id) => s.element(id) };
  return s;
})();
"#;

/// Mounts [`FRAME_CAST`] under the stub and plays the scenario named by the
/// second argument, recording every `onEnd` call:
/// - `fault`: the fault word reads an overflow; five frames, then `stop()`.
/// - `lost`: two programs share the device; two frames, the device is lost,
///   both are resumed and three more frames are offered, then both stop.
/// - `stop`: two frames, `stop()`, then the device is lost.
/// - `fault-then-lost`: the fault ends the program, then the device is lost.
const MOUNT_DRIVER: &str = r#"
import { mount } from "./miri-gpu.js";
import fs from "fs";
const s = globalThis.__stub;
const manifest = JSON.parse(fs.readFileSync(process.argv[2], "utf8"));
const scenario = process.argv[3];
s.frameEntries = new Set(manifest.framePasses.map((p) => p.entryPoint));
s.faultWord = scenario.startsWith("fault") ? 1 : 0;
const ends = [];
const onEndFor = (name) => (end) => ends.push({ mount: name, ...end });
const a = await mount(s.canvas(), manifest, { onEnd: onEndFor("a") });
const b = scenario === "lost" ? await mount(s.canvas(), manifest, { onEnd: onEndFor("b") }) : null;
const trace = { scenario };
if (scenario === "fault") {
  await s.runFrames(5);
  trace.endsBeforeStop = ends.length;
  a.stop();
} else if (scenario === "lost") {
  await s.runFrames(2);
  trace.dispatchesBeforeLoss = s.frameDispatches;
  trace.listenersBeforeLoss = s.listeners;
  s.devices[0].lose({ reason: "unknown", message: "driver reset" });
  await s.tick();
  trace.listenersAfterLoss = s.listeners;
  trace.framesQueuedAfterLoss = s.frames.size;
  a.resume();
  b.resume();
  await s.runFrames(3);
  trace.dispatchesAfterLoss = s.frameDispatches;
  a.stop();
  b.stop();
  a.stop();
} else if (scenario === "stop") {
  await s.runFrames(2);
  a.stop();
  s.devices[0].lose({ reason: "unknown", message: "driver reset" });
  await s.tick();
} else if (scenario === "fault-then-lost") {
  await s.runFrames(3);
  s.devices[0].lose({ reason: "unknown", message: "driver reset" });
  await s.tick();
  a.stop();
}
await s.tick();
console.log(JSON.stringify({ ...trace, ends, errors: s.errors }));
"#;

/// Writes `driver` beside a fresh [`FRAME_CAST`] bundle, runs it under Node
/// with the bundle's manifest and `args`, and returns what it printed; `None`
/// when no Node runtime is installed.
fn run_driver(name: &str, driver: &str, args: &[&str]) -> Option<serde_json::Value> {
    let Some(node) = resolve_runtime("MIRI_NODE", "node") else {
        eprintln!("skipping: no Node runtime found (set MIRI_NODE or install node)");
        return None;
    };
    let bundle = build_bundle(FRAME_CAST);
    let path = bundle.join(name);
    fs::write(&path, driver).expect("write driver");
    let output = Command::new(&node)
        .arg(&path)
        .arg(manifest_path(&bundle))
        .args(args)
        .current_dir(&bundle)
        .output()
        .expect("run node driver");
    assert!(
        output.status.success(),
        "{name} must run:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    Some(serde_json::from_str(stdout.trim()).expect("driver prints JSON"))
}

fn run_mount_scenario(scenario: &str) -> Option<serde_json::Value> {
    let driver = format!("{STUB_PRELUDE}\n{MOUNT_DRIVER}");
    run_driver("program-end-driver.mjs", &driver, &[scenario])
}

fn ends(trace: &serde_json::Value) -> &Vec<serde_json::Value> {
    trace["ends"]
        .as_array()
        .unwrap_or_else(|| panic!("the trace records its endings: {trace}"))
}

/// A fault ends the program once, with reason `fault` and the same summary the
/// console gets, code included; the page's later `stop()` adds nothing.
#[test]
fn a_fault_ends_the_mounted_program_once_with_its_code() {
    let Some(trace) = run_mount_scenario("fault") else {
        return;
    };
    let ends = ends(&trace);
    assert_eq!(ends.len(), 1, "one ending, and stop() adds none: {trace}");
    assert_eq!(trace["endsBeforeStop"], 1, "the fault ends it: {trace}");
    assert_eq!(ends[0]["reason"], "fault", "{trace}");
    let message = ends[0]["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("MER_RT_003"),
        "the message names the code: {message:?}"
    );
    let console = format!("[miri-gpu] {message}");
    let errors = trace["errors"].as_array().expect("errors");
    assert!(
        errors.iter().any(|e| e.as_str() == Some(console.as_str())),
        "the console gets the same text: {errors:?}"
    );
}

/// A lost device ends every program mounted on it: each `onEnd` is called once
/// with reason `device-lost` and the console's text, no frame is queued or run
/// after the loss even when resumed, and input is detached.
#[test]
fn a_lost_device_ends_every_mounted_program_and_stops_its_loop() {
    let Some(trace) = run_mount_scenario("lost") else {
        return;
    };
    let ends = ends(&trace);
    let mut mounts: Vec<&str> = ends.iter().filter_map(|e| e["mount"].as_str()).collect();
    mounts.sort_unstable();
    assert_eq!(mounts, ["a", "b"], "each program ends once: {trace}");
    for end in ends {
        assert_eq!(end["reason"], "device-lost", "{trace}");
        assert_eq!(
            end["message"], "device lost (unknown): driver reset",
            "{trace}"
        );
    }
    let errors = trace["errors"].as_array().expect("errors");
    assert!(
        errors
            .iter()
            .any(|e| e.as_str() == Some("[miri-gpu] device lost (unknown): driver reset")),
        "the console line stays: {errors:?}"
    );
    assert!(
        trace["dispatchesBeforeLoss"].as_u64().unwrap_or(0) > 0,
        "frames ran before the loss: {trace}"
    );
    assert_eq!(
        trace["dispatchesAfterLoss"], trace["dispatchesBeforeLoss"],
        "no frame runs after the loss, resumed or not: {trace}"
    );
    assert_eq!(
        trace["framesQueuedAfterLoss"], 0,
        "no frame is left queued: {trace}"
    );
    assert!(
        trace["listenersBeforeLoss"].as_u64().unwrap_or(0) > 0,
        "the program wired input: {trace}"
    );
    assert_eq!(trace["listenersAfterLoss"], 0, "input is detached: {trace}");
}

/// The page's own `stop()` is not an ending: a device lost afterwards calls
/// nothing.
#[test]
fn a_stopped_program_is_not_told_it_ended() {
    let Some(trace) = run_mount_scenario("stop") else {
        return;
    };
    assert!(ends(&trace).is_empty(), "stop() is not an ending: {trace}");
}

/// The first ending wins: a device lost after a fault ended the program calls
/// nothing more.
#[test]
fn the_first_ending_wins() {
    let Some(trace) = run_mount_scenario("fault-then-lost") else {
        return;
    };
    let ends = ends(&trace);
    assert_eq!(ends.len(), 1, "one ending: {trace}");
    assert_eq!(ends[0]["reason"], "fault", "{trace}");
}

/// The page script of a bundle's `index.html`: the inline module between its
/// `<script type="module">` and the closing tag.
fn index_page_script(bundle: &Path) -> String {
    let html = fs::read_to_string(bundle.join("index.html")).expect("read index.html");
    let open = "<script type=\"module\">";
    let start = html.find(open).expect("index.html has a module script") + open.len();
    let end = html
        .rfind("</script>")
        .expect("the module script is closed");
    html[start..end].to_string()
}

/// Runs the page script of the generated `index.html` under the stub, lets it
/// mount and run three frames, then loses the device when the argument is
/// `lost` (with `fault`, the fault word ends the program), and prints the
/// reason element before and after.
const INDEX_EPILOGUE: &str = r#"
{
  const s = globalThis.__stub;
  const mode = process.argv[3];
  await s.tick(5);
  await s.runFrames(3);
  const before = { ...s.element("ended") };
  if (mode === "lost") s.devices[0].lose({ reason: "unknown", message: "driver reset" });
  await s.tick();
  console.log(JSON.stringify({ before, after: s.element("ended"), errors: s.errors }));
}
"#;

fn run_index_page(mode: &str) -> Option<serde_json::Value> {
    let Some(node) = resolve_runtime("MIRI_NODE", "node") else {
        eprintln!("skipping: no Node runtime found (set MIRI_NODE or install node)");
        return None;
    };
    let bundle = build_bundle(FRAME_CAST);
    let html = fs::read_to_string(bundle.join("index.html")).expect("read index.html");
    assert!(
        html.contains(r#"id="ended""#) && html.contains("hidden"),
        "index.html has a hidden element for the reason a program ended"
    );
    let manifest = manifest_path(&bundle);
    let setup = format!(
        "{STUB_PRELUDE}\n{{ const m = JSON.parse((await import(\"fs\")).readFileSync(process.argv[2], \"utf8\"));\n\
         globalThis.__stub.frameEntries = new Set(m.framePasses.map((p) => p.entryPoint));\n\
         globalThis.__stub.faultWord = process.argv[3] === \"fault\" ? 1 : 0; }}\n"
    );
    let driver = format!("{setup}{}\n{INDEX_EPILOGUE}", index_page_script(&bundle));
    let path = bundle.join("index-page-driver.mjs");
    fs::write(&path, driver).expect("write index page driver");
    let output = Command::new(&node)
        .arg(&path)
        .arg(&manifest)
        .arg(mode)
        .output()
        .expect("run node index page driver");
    assert!(
        output.status.success(),
        "index page driver must run:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    Some(serde_json::from_str(stdout.trim()).expect("index page driver prints JSON"))
}

/// The generated page shows why its program ended, beside the canvas: the
/// reason element stays hidden while the program runs and shows the message
/// once the device is lost.
#[test]
fn the_generated_page_shows_a_lost_device() {
    let Some(trace) = run_index_page("lost") else {
        return;
    };
    assert_eq!(
        trace["before"]["hidden"], true,
        "hidden while running: {trace}"
    );
    assert_eq!(trace["after"]["hidden"], false, "shown once ended: {trace}");
    let text = trace["after"]["textContent"].as_str().unwrap_or_default();
    assert!(
        text.contains("device lost (unknown): driver reset"),
        "the page shows the reason: {text:?}"
    );
}

/// The generated page shows a kernel fault the same way, code included.
#[test]
fn the_generated_page_shows_a_fault() {
    let Some(trace) = run_index_page("fault") else {
        return;
    };
    assert_eq!(trace["after"]["hidden"], false, "shown once ended: {trace}");
    let text = trace["after"]["textContent"].as_str().unwrap_or_default();
    assert!(
        text.contains("MER_RT_003"),
        "the page shows the fault and its code: {text:?}"
    );
}
