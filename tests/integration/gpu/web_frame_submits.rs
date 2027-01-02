// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! What the web driver hands the device for one frame of a `gpu frame`.
//!
//! A frame of many passes is recorded into one command encoder and handed to
//! the queue in one submit: the passes in order, then the copy to the canvas,
//! then the copy of the fault word. Each pass's frame inputs are written
//! through the queue before that submit, every pass into its own uniform. A
//! pass's bind group is made the first time it binds a set of buffers, so once
//! both sides of every swapped pair have been bound no frame makes another.

use super::headless_runner::{build_bundle, manifest_path, resolve_runtime};
use std::fs;
use std::process::Command;

/// Six one-thread passes and two paint passes. The frame swaps `s` and `next`,
/// the `+ 1` steps are checked, so the program carries a fault word, and two
/// passes read the frame's inputs.
const MANY_PASSES: &str = r#"
use system.gpu
use system.memory
use system.collections.array

gpu var s = Array<i32, 4>()
gpu var next = Array<i32, 4>()
gpu var t = Array<i32, 4>()
gpu var paint = Array<f32, 4>()

gpu forall i in 0..4
    s[i] = 1

gpu frame
    gpu forall i in 0..1
        next[i] = s[i] + 1
    gpu forall i in 0..1
        t[i] = next[i] + 1
    gpu forall i in 0..1
        t[i] = t[i] + 1
    gpu forall i in 0..1
        t[i] = t[i] + 1
    gpu forall i in 0..1
        t[i] = t[i] + 1
    gpu forall i in 0..1
        t[i] = t[i] + 1
    gpu forall i in 0..4
        paint[i] = frame.time + t[0] as f32
    gpu forall i in 0..4
        paint[i] = paint[i] + frame.dt
    swap(out s, out next)
"#;

/// A stub device that logs, in order, every uniform write and every submitted
/// command buffer (as the dispatches, draws and copies recorded into it, and
/// the bind groups made so far). It mounts the demo and steps five animation
/// frames, letting each frame's fault-word check settle before the next, then
/// runs `runHeadless` for four frames, and prints both logs.
const SUBMIT_COUNT_DRIVER: &str = r#"
import { mount, runHeadless } from "./miri-gpu.js";
import fs from "fs";
globalThis.GPUBufferUsage = { STORAGE:1, COPY_SRC:2, COPY_DST:4, UNIFORM:8, MAP_READ:16 };
globalThis.GPUShaderStage = { COMPUTE:1, FRAGMENT:2, VERTEX:4 };
globalThis.GPUMapMode = { READ:1 };

let log = [];
let bindGroups = 0;
function buf(label, size){ const ab = new ArrayBuffer(size||4);
  return { label, getMappedRange:(o=0,l)=>l?ab.slice(o,o+l):ab, unmap(){}, destroy(){}, mapAsync:async()=>{}, size }; }
const device = {
  limits:{}, lost:new Promise(()=>{}),
  createBuffer:({label,size})=>buf(label,size),
  createShaderModule:()=>({}), createBindGroupLayout:()=>({}), createPipelineLayout:()=>({}),
  createComputePipeline:(d)=>({ entry:d.compute.entryPoint }),
  createRenderPipeline:()=>({}),
  createBindGroup:()=>{ bindGroups++; return {}; },
  createCommandEncoder:()=>{
    const commands = [];
    let pipeline = null;
    return {
      beginComputePass:()=>({ setPipeline(p){ pipeline = p; }, setBindGroup(){},
        dispatchWorkgroups(){ commands.push("dispatch:" + pipeline.entry); }, end(){} }),
      beginRenderPass:()=>({ setPipeline(){}, setBindGroup(){}, draw(){ commands.push("draw"); }, end(){} }),
      copyBufferToBuffer(src){ commands.push("copy:" + src.label); },
      finish:()=>commands };
  },
  queue:{
    submit(list){ for (const commands of list) log.push({ op:"submit", commands, bindGroups }); },
    writeBuffer(b){ log.push({ op:"write", label:b.label }); },
    onSubmittedWorkDone:async()=>{} },
  destroy(){},
};
Object.defineProperty(globalThis, "navigator",
  { value:{ gpu:{ requestAdapter:async()=>({ requestDevice:async()=>device, limits:{} }),
    getPreferredCanvasFormat:()=>"bgra8unorm" } }, configurable:true });

let rafCb = null;
globalThis.requestAnimationFrame = (cb) => { rafCb = cb; return 1; };
globalThis.cancelAnimationFrame = () => {};
const ctx = { configure(){}, getCurrentTexture:()=>({ createView:()=>({}) }) };
const canvas = { width:0, height:0, getContext:()=>ctx,
  getBoundingClientRect:()=>({ left:0, top:0, width:512, height:512 }),
  addEventListener(){}, removeEventListener(){} };

const manifest = JSON.parse(fs.readFileSync(process.argv[2], "utf8"));
const handle = await mount(canvas, manifest, {});
const mounted = [];
let ts = 0;
for (let f = 0; f < 5; f++) {
  log = [];
  const before = bindGroups;
  const cb = rafCb; rafCb = null; if (cb) cb(ts); ts += 16;
  mounted.push({ log, bindGroupsMade: bindGroups - before });
  await new Promise((r) => setTimeout(r, 0));
}
handle.stop();
log = [];
bindGroups = 0;
await runHeadless(manifest, { frames: 4 });
console.log(JSON.stringify({
  passes: manifest.framePasses.filter((p) => !p.swap).map((p) => p.entryPoint),
  mounted,
  headless: log,
}));
"#;

/// Builds [`MANY_PASSES`], runs [`SUBMIT_COUNT_DRIVER`] over it and returns
/// what it printed, or `None` when no Node runtime is installed.
fn drive_submit_count() -> Option<serde_json::Value> {
    let Some(node) = resolve_runtime("MIRI_NODE", "node") else {
        eprintln!("skipping: no Node runtime found (set MIRI_NODE or install node)");
        return None;
    };
    let bundle = build_bundle(MANY_PASSES);
    let driver = bundle.join("submit-count-driver.mjs");
    fs::write(&driver, SUBMIT_COUNT_DRIVER).expect("write submit count driver");
    let output = Command::new(&node)
        .arg(&driver)
        .arg(manifest_path(&bundle))
        .output()
        .expect("run node submit count driver");
    assert!(
        output.status.success(),
        "submit count driver must run:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    Some(serde_json::from_str(stdout.trim()).expect("submit count driver prints JSON"))
}

fn strings(value: &serde_json::Value) -> Vec<String> {
    value
        .as_array()
        .unwrap_or_else(|| panic!("expected an array, got {value}"))
        .iter()
        .map(|item| item.as_str().unwrap_or_default().to_string())
        .collect()
}

fn submits(log: &serde_json::Value) -> Vec<&serde_json::Value> {
    log.as_array()
        .unwrap_or_else(|| panic!("expected a log, got {log}"))
        .iter()
        .filter(|entry| entry["op"] == "submit")
        .collect()
}

/// The frame-pass dispatches a command buffer carries, in the order recorded.
fn frame_dispatches(commands: &serde_json::Value, passes: &[String]) -> Vec<String> {
    strings(commands)
        .into_iter()
        .filter_map(|command| command.strip_prefix("dispatch:").map(str::to_string))
        .filter(|entry| passes.contains(entry))
        .collect()
}

/// Every animation frame of a mounted demo is one submit: all its passes in
/// order, then the draw to the canvas, then the fault-word copy, with every
/// pass's inputs written into its own uniform before that submit.
#[test]
fn mounted_frame_of_many_passes_is_one_submit() {
    let Some(trace) = drive_submit_count() else {
        return;
    };
    let passes = strings(&trace["passes"]);
    assert!(
        passes.len() >= 8,
        "every forall is its own pass: {passes:?}"
    );
    for (f, frame) in trace["mounted"]
        .as_array()
        .expect("frames")
        .iter()
        .enumerate()
    {
        let log = frame["log"].as_array().expect("log");
        let frame_submits = submits(&frame["log"]);
        assert_eq!(frame_submits.len(), 1, "frame {f} submits once: {log:?}");
        let commands = &frame_submits[0]["commands"];
        assert_eq!(
            frame_dispatches(commands, &passes),
            passes,
            "frame {f} runs every pass once, in order: {commands}"
        );
        let commands = strings(commands);
        let draw = commands.iter().position(|c| c == "draw");
        let fault = commands.iter().position(|c| c == "copy:miri-fault");
        let last_pass = commands.iter().rposition(|c| {
            c.strip_prefix("dispatch:")
                .is_some_and(|e| passes.iter().any(|p| p == e))
        });
        assert!(
            last_pass < draw && draw < fault,
            "frame {f}: passes, then the draw, then the fault-word copy: {commands:?}"
        );
        let submit_at = log.iter().position(|e| e["op"] == "submit");
        let writes: Vec<&str> = log
            .iter()
            .filter(|e| e["op"] == "write")
            .map(|e| e["label"].as_str().unwrap_or_default())
            .collect();
        assert!(
            log.iter().rposition(|e| e["op"] == "write") < submit_at,
            "frame {f} writes its inputs before it submits: {log:?}"
        );
        let mut distinct = writes.clone();
        distinct.sort_unstable();
        distinct.dedup();
        assert_eq!(
            (writes.len(), distinct.len()),
            (2, 2),
            "frame {f}: the two input-reading passes each write their own uniform once: {writes:?}"
        );
    }
}

/// Once the first two frames have bound both sides of the swapped pair, no
/// later frame makes a bind group.
#[test]
fn mounted_frames_reuse_their_bind_groups() {
    let Some(trace) = drive_submit_count() else {
        return;
    };
    let made: Vec<u64> = trace["mounted"]
        .as_array()
        .expect("frames")
        .iter()
        .map(|frame| frame["bindGroupsMade"].as_u64().unwrap_or(u64::MAX))
        .collect();
    assert!(
        made[0] > 0 && made[1] > 0,
        "the first two frames bind: {made:?}"
    );
    assert!(
        made[2..].iter().all(|&n| n == 0),
        "no frame after them binds anew: {made:?}"
    );
}

/// `runHeadless` hands each frame to the queue the same way: one submit per
/// frame carrying every pass in order, and no bind group made after the
/// second frame.
#[test]
fn headless_frame_of_many_passes_is_one_submit() {
    let Some(trace) = drive_submit_count() else {
        return;
    };
    let passes = strings(&trace["passes"]);
    let frames: Vec<&serde_json::Value> = submits(&trace["headless"])
        .into_iter()
        .filter(|submit| !frame_dispatches(&submit["commands"], &passes).is_empty())
        .collect();
    assert_eq!(
        frames.len(),
        4,
        "four frames, four submits: {}",
        trace["headless"]
    );
    for (f, submit) in frames.iter().enumerate() {
        assert_eq!(
            frame_dispatches(&submit["commands"], &passes),
            passes,
            "headless frame {f} runs every pass once, in order"
        );
    }
    let made: Vec<u64> = frames
        .iter()
        .map(|submit| submit["bindGroups"].as_u64().unwrap_or(u64::MAX))
        .collect();
    assert!(
        made[2..].iter().all(|&n| n == made[1]),
        "no headless frame after the second binds anew: {made:?}"
    );
}
