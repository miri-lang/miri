// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The keyboard a `gpu frame` pass reads: `frame.key_down(Key.W)` while a key
//! is held and `frame.key_pressed(Key.W)` once when it goes down.
//!
//! A pass that asks about a key carries the two key sets as 32-bit words of
//! bits after the frame's other inputs, and the bundle's manifest lists the
//! keys the passes read, so the web driver tracks those keys alone and stops
//! the page's default action for them only. A pass that asks about no key
//! carries exactly the inputs it carried before keys existed.

use super::headless_runner::{build_bundle, manifest_path, resolve_runtime};
use super::helpers::{assert_gpu_wgsl_valid, compile_to_wgsl};
use crate::integration::utils::{
    assert_compiler_error, assert_runs_with_output, assert_type_checks,
};
use std::fs;
use std::process::Command;

/// A one-pass frame program in `main` whose pass body is `body`, written as
/// if the pass were at the top level.
fn frame_program(body: &str) -> String {
    let body: String = body.lines().map(|line| format!("    {line}\n")).collect();
    format!(
        "use system.gpu\nuse system.gpu.keyboard\nuse system.collections.array\n\n\
         fn main()\n    gpu var paint = Array<f32, 16>()\n    \
         gpu frame\n        gpu forall i in 0..16\n{body}"
    )
}

const READS_W_AND_SPACE: &str = "        var v = 0.0\n        \
     if frame.key_down(Key.W)\n            v = 1.0\n        \
     if frame.key_pressed(Key.Space)\n            v = v + 2.0\n        \
     paint[i] = v\n";

const READS_NO_KEY: &str = "        paint[i] = frame.time\n";

#[test]
fn key_queries_type_check_as_bool() {
    let body = "        let held bool = frame.key_down(Key.ArrowLeft)\n        \
                let tapped bool = frame.key_pressed(Key.Digit1)\n        \
                paint[i] = 1.0 if held and tapped else 0.0\n";
    assert_type_checks(&frame_program(body));
}

#[test]
fn key_query_refuses_an_argument_that_is_not_a_key() {
    let body = "        if frame.key_down(5)\n            paint[i] = 1.0\n";
    assert_compiler_error(&frame_program(body), "Key");
}

/// A kernel holds no key value, so the key a query tests is written where
/// the query is.
#[test]
fn key_query_refuses_a_key_chosen_at_run_time() {
    let body = "        if frame.key_down(Key.W if i > 0 else Key.S)\n            paint[i] = 1.0\n";
    assert_compiler_error(&frame_program(body), "takes a key written as a constant");
}

#[test]
fn key_query_refuses_a_key_spelled_outside_the_set() {
    let body = "        if frame.key_down(Key.Insert)\n            paint[i] = 1.0\n";
    assert_compiler_error(&frame_program(body), "Insert");
}

#[test]
fn key_query_refuses_a_method_the_frame_does_not_have() {
    let body = "        if frame.key_held(Key.W)\n            paint[i] = 1.0\n";
    assert_compiler_error(&frame_program(body), "key_held");
}

/// The keys are a module's enum: a program asking about one without
/// importing it is told so where it asks.
#[test]
fn key_query_without_the_keys_module_is_refused() {
    let code = "use system.gpu\nuse system.collections.array\n\n\
                fn main()\n    gpu var paint = Array<f32, 16>()\n    gpu frame\n        \
                gpu forall i in 0..16\n            if frame.key_down(Key.W)\n                \
                paint[i] = 1.0\n";
    assert_compiler_error(code, "no module the program uses declares the keys");
}

#[test]
fn key_query_wgsl_is_valid() {
    assert_gpu_wgsl_valid(&frame_program(READS_W_AND_SPACE));
}

/// The keys are numbered in the order of their names, so `Key.W` is bit 47,
/// bit 15 of the second word of each set, and `Key.Space` bit 42, bit 10 of
/// the second word; each query tests its one bit of the word its set travels
/// in, the held words first and the pressed words after them.
#[test]
fn key_query_tests_its_bit_of_its_sets_word() {
    let wgsl = compile_to_wgsl(&frame_program(READS_W_AND_SPACE));
    for field in ["f14: u32", "f15: u32", "f16: u32", "f17: u32"] {
        assert!(wgsl.contains(field), "missing `{field}` in:\n{wgsl}");
    }
    assert!(!wgsl.contains("f18"), "two words per set, no more:\n{wgsl}");
    assert!(
        wgsl.contains("_inputs.f15 & 32768u"),
        "`key_down(Key.W)` tests bit 15 of the second held word:\n{wgsl}"
    );
    assert!(
        wgsl.contains("_inputs.f17 & 1024u"),
        "`key_pressed(Key.Space)` tests bit 10 of the second pressed word:\n{wgsl}"
    );
}

/// A pass that asks about no key keeps the fourteen inputs it always had, so
/// a program written before keys existed builds to the same kernel.
#[test]
fn pass_reading_no_key_keeps_its_inputs() {
    let wgsl = compile_to_wgsl(&frame_program(READS_NO_KEY));
    assert!(wgsl.contains("f13: u32"), "the inputs are there:\n{wgsl}");
    assert!(!wgsl.contains("f14"), "no key words:\n{wgsl}");
}

/// A native run has no keyboard: every key reads as up, never pressed.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn native_run_sees_every_key_up() {
    let code = r#"use system.io
use system.gpu
use system.gpu.keyboard

fn main()
    gpu let a = [1.0, 2.0, 3.0, 4.0]
    gpu var b = [0.0, 0.0, 0.0, 0.0]
    gpu frame i in 0..4:
        var v = a[i] + frame.time
        if frame.key_down(Key.W) or frame.key_pressed(Key.Space)
            v = v + 100.0
        b[i] = v
    let host = b
    println(f"{host[0]} {host[3]}")
"#;
    assert_runs_with_output(code, "1.0 4.0");
}

fn manifest_of(source: &str) -> serde_json::Value {
    let bundle = build_bundle(source);
    let text = fs::read_to_string(manifest_path(&bundle)).expect("read manifest");
    serde_json::from_str(&text).expect("manifest is JSON")
}

/// The pass reading keys lists its key words after the fourteen inputs, and
/// the manifest names exactly the keys read, by their `KeyboardEvent.code`.
#[test]
fn manifest_lists_key_words_and_the_keys_read() {
    let manifest = manifest_of(&frame_program(READS_W_AND_SPACE));
    let inputs = manifest["framePasses"][0]["inputs"]
        .as_array()
        .expect("the pass has inputs");
    let words: Vec<(&str, &str, u64)> = inputs[14..]
        .iter()
        .map(|input| {
            (
                input["name"].as_str().unwrap_or_default(),
                input["ty"].as_str().unwrap_or_default(),
                input["offset"].as_u64().unwrap_or_default(),
            )
        })
        .collect();
    assert_eq!(
        words,
        [
            ("key_down0", "u32", 56),
            ("key_down1", "u32", 60),
            ("key_pressed0", "u32", 64),
            ("key_pressed1", "u32", 68),
        ]
    );
    assert_eq!(
        manifest["keys"],
        serde_json::json!([
            { "name": "Space", "code": "Space", "bit": 42 },
            { "name": "W", "code": "KeyW", "bit": 47 },
        ])
    );
}

#[test]
fn manifest_of_a_program_reading_no_key_has_no_keys() {
    let manifest = manifest_of(&frame_program(READS_NO_KEY));
    assert!(manifest.get("keys").is_none(), "no keys: {manifest}");
    let inputs = manifest["framePasses"][0]["inputs"]
        .as_array()
        .expect("the pass has inputs");
    assert_eq!(inputs.len(), 14);
}

/// Two passes, one asking about a key: the other keeps its fourteen inputs
/// and its kernel text is the one it has in a program that reads no key.
#[test]
fn pass_beside_a_key_reading_pass_is_unchanged() {
    let two_passes = |second: &str| {
        format!(
            "use system.gpu\nuse system.gpu.keyboard\nuse system.collections.array\n\n\
             gpu var state = Array<f32, 16>()\ngpu var paint = Array<f32, 16>()\n\n\
             gpu frame\n    gpu forall i in 0..16\n        state[i] = frame.time\n    \
             gpu forall i in 0..16\n{second}"
        )
    };
    let with_keys = manifest_of(&two_passes(
        "        paint[i] = 1.0 if frame.key_down(Key.A) else 0.0\n",
    ));
    let without = manifest_of(&two_passes("        paint[i] = frame.dt\n"));
    let first = |m: &serde_json::Value| m["framePasses"][0].clone();
    assert_eq!(first(&with_keys)["wgsl"], first(&without)["wgsl"]);
    assert_eq!(
        first(&with_keys)["inputs"].as_array().map(Vec::len),
        Some(14)
    );
    assert_eq!(
        with_keys["framePasses"][1]["inputs"]
            .as_array()
            .map(Vec::len),
        Some(18)
    );
}

/// The demo the driver tests mount: it reads `W`, `ArrowLeft` and `Space`.
const DRIVER_DEMO: &str =
    "use system.gpu\nuse system.gpu.keyboard\nuse system.collections.array\n\n\
     gpu var paint = Array<f32, 16>()\n\n\
     gpu frame\n    gpu forall i in 0..16\n        var v = 0.0\n        \
     if frame.key_down(Key.W) or frame.key_down(Key.ArrowLeft)\n            v = 1.0\n        \
     if frame.key_pressed(Key.Space)\n            v = v + 2.0\n        \
     paint[i] = v\n";

/// A stub-GPU driver that mounts a demo on a fake canvas, plays the event
/// script named by `argv[3]`, steps one animation frame after each `frame`
/// entry, and prints the key words each frame packed into the `_inputs`
/// uniform, the calls that stopped a default action, and what the canvas was
/// given.
const KEYBOARD_STUB_DRIVER: &str = r#"
import { mount } from "./miri-gpu.js";
import fs from "fs";
globalThis.GPUBufferUsage = { STORAGE:1, COPY_SRC:2, COPY_DST:4, UNIFORM:8, MAP_READ:16 };
globalThis.GPUShaderStage = { COMPUTE:1, FRAGMENT:2, VERTEX:4 };
globalThis.GPUMapMode = { READ:1 };

const uniformWrites = [];
function buf(label, size){ const ab = new ArrayBuffer(size||4);
  return { label, getMappedRange:(o=0,l)=>l?ab.slice(o,o+l):ab, unmap(){}, destroy(){}, mapAsync:async()=>{}, size }; }
const device = {
  limits:{}, lost:new Promise(()=>{}),
  createBuffer:({label,size})=>buf(label,size),
  createShaderModule:()=>({}), createBindGroupLayout:()=>({}), createPipelineLayout:()=>({}),
  createComputePipeline:(d)=>({ entry:d.compute.entryPoint }),
  createRenderPipeline:()=>({}),
  createBindGroup:()=>({ entries:[] }),
  createCommandEncoder:()=>({
    beginComputePass:()=>({ setPipeline(){}, setBindGroup(){}, dispatchWorkgroups(){}, end(){} }),
    beginRenderPass:()=>({ setPipeline(){}, setBindGroup(){}, draw(){}, end(){} }),
    copyBufferToBuffer(){}, finish:()=>({}) }),
  queue:{ submit(){},
    writeBuffer(buffer, _off, data){ uniformWrites.push({ label:buffer.label, bytes:new Uint8Array(data).slice() }); },
    onSubmittedWorkDone:async()=>{} },
  destroy(){},
};
Object.defineProperty(globalThis, "navigator",
  { value:{ gpu:{ requestAdapter:async()=>({ requestDevice:async()=>device, limits:{} }),
    getPreferredCanvasFormat:()=>"bgra8unorm" } }, configurable:true });

let rafCb = null;
globalThis.requestAnimationFrame = (cb) => { rafCb = cb; return 1; };
globalThis.cancelAnimationFrame = () => {};

const docListeners = {};
globalThis.document = {
  hidden: false,
  addEventListener(type, fn){ (docListeners[type] = docListeners[type] || []).push(fn); },
  removeEventListener(){},
};

const ctx = { configure(){}, getCurrentTexture:()=>({ createView:()=>({}) }) };
const listeners = {};
const attributes = {};
const canvas = {
  width:0, height:0, getContext:()=>ctx,
  getBoundingClientRect:()=>({ left:0, top:0, width:16, height:16 }),
  addEventListener(type, fn){ (listeners[type] = listeners[type] || []).push(fn); },
  removeEventListener(){},
  hasAttribute(name){ return name in attributes; },
  setAttribute(name, value){ attributes[name] = String(value); },
};
const prevented = [];
const key = (type, code, repeat = false) => {
  const ev = { code, repeat, preventDefault(){ prevented.push(type + ":" + code); } };
  (listeners[type] || []).forEach((fn) => fn(ev));
};

const manifest = JSON.parse(fs.readFileSync(process.argv[2], "utf8"));
const opts = process.argv[4] === "no-input" ? { input:false } : {};
await mount(canvas, manifest, opts);

const pass = manifest.framePasses.find((p) => p.inputs && p.inputs.length > 14);
const words = () => {
  const write = uniformWrites.filter((w) => w.label && w.label.endsWith("-inputs")).pop();
  const view = new DataView(write.bytes.buffer, write.bytes.byteOffset, write.bytes.byteLength);
  const out = {};
  for (const f of pass.inputs.slice(14)) out[f.name] = view.getUint32(f.offset, true);
  return out;
};
const frames = [];
const step = () => { const cb = rafCb; rafCb = null; if (cb) cb(16); frames.push(words()); };
const script = JSON.parse(process.argv[3]);
for (const entry of script) {
  if (entry === "frame") step();
  else if (entry === "blur") (listeners.blur || []).forEach((fn) => fn({}));
  else if (entry === "hide") { document.hidden = true; (docListeners.visibilitychange || []).forEach((fn) => fn({})); }
  else key(entry[0], entry[1], entry[2] === "repeat");
}
console.log(JSON.stringify({
  frames, prevented, tabindex: attributes.tabindex ?? null,
  keyListeners: (listeners.keydown || []).length,
}));
"#;

/// Mounts [`DRIVER_DEMO`] under the stub driver, plays `script` and returns
/// what the driver printed, or `None` when no Node runtime is installed.
fn drive_keyboard(script: serde_json::Value, mode: &str) -> Option<serde_json::Value> {
    let Some(node) = resolve_runtime("MIRI_NODE", "node") else {
        eprintln!("skipping: no Node runtime found (set MIRI_NODE or install node)");
        return None;
    };
    let bundle = build_bundle(DRIVER_DEMO);
    let driver = bundle.join("keyboard-stub-driver.mjs");
    fs::write(&driver, KEYBOARD_STUB_DRIVER).expect("write keyboard stub driver");
    let output = Command::new(&node)
        .arg(&driver)
        .arg(manifest_path(&bundle))
        .arg(script.to_string())
        .arg(mode)
        .output()
        .expect("run node keyboard stub driver");
    assert!(
        output.status.success(),
        "keyboard stub driver must run:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    Some(serde_json::from_str(stdout.trim()).expect("keyboard stub driver prints JSON"))
}

/// `Key.W` is bit 47, `Key.ArrowLeft` bit 4 and `Key.Space` bit 42.
const W_BIT: u64 = 1 << (47 - 32);
const ARROW_LEFT_BIT: u64 = 1 << 4;
const SPACE_BIT: u64 = 1 << (42 - 32);

/// A key that goes down and up between two frames is seen by the next frame
/// as pressed, and by no frame after it; it is never seen as held.
#[test]
fn tap_between_frames_is_pressed_exactly_once() {
    let script = serde_json::json!([
        "frame",
        ["keydown", "Space"],
        ["keyup", "Space"],
        "frame",
        "frame"
    ]);
    let Some(trace) = drive_keyboard(script, "") else {
        return;
    };
    let frames = &trace["frames"];
    assert_eq!(frames[0]["key_pressed1"], 0);
    assert_eq!(frames[1]["key_pressed1"], SPACE_BIT, "trace: {trace}");
    assert_eq!(
        frames[1]["key_down1"], 0,
        "released before the frame: {trace}"
    );
    assert_eq!(frames[2]["key_pressed1"], 0, "seen once: {trace}");
}

/// A held key stays down frame after frame, two at once for a diagonal, and
/// the key's auto-repeat presses it no second time.
#[test]
fn held_keys_stay_down_and_repeat_presses_nothing() {
    let script = serde_json::json!([
        ["keydown", "KeyW"],
        ["keydown", "ArrowLeft"],
        "frame",
        ["keydown", "KeyW", "repeat"],
        "frame",
        ["keyup", "KeyW"],
        "frame"
    ]);
    let Some(trace) = drive_keyboard(script, "") else {
        return;
    };
    let frames = &trace["frames"];
    assert_eq!(frames[0]["key_down1"], W_BIT, "trace: {trace}");
    assert_eq!(frames[0]["key_down0"], ARROW_LEFT_BIT, "trace: {trace}");
    assert_eq!(frames[0]["key_pressed1"], W_BIT, "trace: {trace}");
    assert_eq!(frames[1]["key_down1"], W_BIT, "trace: {trace}");
    assert_eq!(
        frames[1]["key_pressed1"], 0,
        "a repeat is no press: {trace}"
    );
    assert_eq!(frames[2]["key_down1"], 0, "trace: {trace}");
    assert_eq!(frames[2]["key_down0"], ARROW_LEFT_BIT, "trace: {trace}");
}

/// The canvas losing focus, or the page being hidden, releases every key, so
/// the player stops walking.
#[test]
fn losing_focus_releases_every_key() {
    let script = serde_json::json!([
        ["keydown", "KeyW"],
        ["keydown", "ArrowLeft"],
        "blur",
        "frame",
        ["keydown", "KeyW"],
        "hide",
        "frame"
    ]);
    let Some(trace) = drive_keyboard(script, "") else {
        return;
    };
    for frame in trace["frames"].as_array().expect("frames") {
        assert_eq!(frame["key_down0"], 0, "trace: {trace}");
        assert_eq!(frame["key_down1"], 0, "trace: {trace}");
    }
}

/// Only a key the program reads has its default action stopped; any other key
/// keeps doing what the page does with it, and is not tracked.
#[test]
fn default_is_prevented_only_for_keys_read() {
    let script = serde_json::json!([
        ["keydown", "Space"],
        ["keydown", "KeyQ"],
        ["keydown", "Tab"],
        "frame",
        ["keyup", "Space"],
        ["keyup", "KeyQ"]
    ]);
    let Some(trace) = drive_keyboard(script, "") else {
        return;
    };
    assert_eq!(
        trace["prevented"],
        serde_json::json!(["keydown:Space", "keyup:Space"])
    );
    assert_eq!(trace["tabindex"], "0", "the canvas takes focus: {trace}");
}

/// `opts.input: false` leaves the keyboard unwired with the pointer.
#[test]
fn input_false_leaves_the_keyboard_unwired() {
    let script = serde_json::json!([["keydown", "KeyW"], "frame"]);
    let Some(trace) = drive_keyboard(script, "no-input") else {
        return;
    };
    assert_eq!(trace["keyListeners"], 0, "trace: {trace}");
    assert_eq!(trace["tabindex"], serde_json::Value::Null);
    assert_eq!(trace["frames"][0]["key_down1"], 0);
}
