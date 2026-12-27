// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Headless-runner smoke tests for `--target web-gpu` bundles.
//!
//! A web-gpu bundle ships `miri-gpu-headless.js` (a CLI driver) and a
//! `package.json` ES-module marker alongside `miri-gpu.js` + the manifest, so a
//! WebGPU-capable JS runtime (Deno, or a WebGPU-enabled Node) can boot the
//! bundle without a browser and verify it actually loads, uploads, dispatches,
//! and reads back — the CI smoke path a real browser cannot provide on headless
//! CI.
//!
//! Two layers:
//! - Always-run plumbing: the runner + marker are emitted and wired to
//!   `runHeadless`. Needs no JS runtime and no GPU.
//! - Runtime-driven boot smoke: run the emitted runner under a JS runtime.
//!   Resolution mirrors the tint gate (`MIRI_NODE` / `MIRI_DENO` env, then
//!   PATH); the test skips gracefully when no runtime is installed. Under a
//!   GPU-less runtime (plain Node) the bundle boots up to the device request
//!   and fails with `WebGPU unavailable`; under a WebGPU runtime it dispatches
//!   and returns the readback values.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

/// The label the web runtime gives the fault word's buffer, which a kernel
/// with a checked index or checked arithmetic declares and the runtime reads
/// back to learn whether it faulted.
const FAULT_WORD_LABEL: &str = "miri-fault";

/// Extract the WGSL source from a `const NAME = \`…\`;` backtick template in the
/// runtime module. Panics if the marker or its closing backtick is missing.
fn extract_backtick_const(js: &str, name: &str) -> String {
    let marker = format!("const {} = `", name);
    let start = js
        .find(&marker)
        .unwrap_or_else(|| panic!("`{name}` template literal not found in miri-gpu.js"))
        + marker.len();
    let end = js[start..]
        .find("`;")
        .unwrap_or_else(|| panic!("`{name}` template literal is unterminated"));
    js[start..start + end].to_string()
}

/// The runtime ships two hand-written WGSL shaders — the fullscreen present blit
/// and the min/max reduction — that no compiler output covers, so a typo would
/// only surface in a browser. Validate them with `naga` here (parse + validate),
/// exactly as the kernel WGSL is checked.
#[test]
fn runtime_present_and_reduce_wgsl_are_valid() {
    let js = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/assets/web/miri-gpu.js"
    ))
    .expect("read assets/web/miri-gpu.js");

    for name in ["PRESENT_WGSL", "REDUCE_WGSL"] {
        let wgsl = extract_backtick_const(&js, name);
        let module = naga::front::wgsl::parse_str(&wgsl).unwrap_or_else(|err| {
            panic!(
                "{name}: naga parse failed: {}\nWGSL:\n{wgsl}",
                err.emit_to_string(&wgsl)
            )
        });
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap_or_else(|err| panic!("{name}: naga validate failed: {err:?}\nWGSL:\n{wgsl}"));
    }
}

/// Build a web-gpu bundle for `source` and return its directory.
pub(super) fn build_bundle(source: &str) -> PathBuf {
    use miri::codegen::backend::BuildTarget;
    use miri::pipeline::{BuildOptions, Pipeline};
    use std::sync::atomic::{AtomicU64, Ordering};

    let pipeline = Pipeline::new();
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir()
        .join("miri_headless_runner")
        .join(format!("test_{}_{}", std::process::id(), seq));
    fs::create_dir_all(&dir).expect("create test dir");

    let opts = BuildOptions {
        target: BuildTarget::WebGpu,
        out_path: Some(dir.clone()),
        release: false,
        opt_level: 0,
        preserve_frame_pointers: false,
        cpu_backend: Default::default(),
        // Bundle-only: this smoke validates the emitted JS, not a native link.
        emit_native_host: false,
        emit: Vec::new(),
    };
    pipeline.build(source, &opts).expect("build should succeed");
    dir
}

/// The `a[i] + b[i]` vector-add demo. Its `dst` paint buffer reads back
/// `[6, 8, 10, 12]` after a successful dispatch.
const VECTOR_ADD: &str = r#"
use system.gpu

gpu let a = [1, 2, 3, 4]
gpu let b = [5, 6, 7, 8]
gpu var dst = [0, 0, 0, 0]

gpu forall i in 0..4
    dst[i] = a[i] + b[i]
"#;

/// A multi-pass animated demo mirroring the interactive-Mandelbrot shape: a
/// `view_a`/`view_b` double-buffered state pair advanced from a `frame.*` input,
/// plus a distinct terminal `paint` output. Exercises the frame-input uniform
/// binding and the double-buffer swap.
const FRAME_PINGPONG: &str = r#"
use system.gpu
use system.collections.array

gpu var view_a = Array<f32, 4>()
gpu var view_b = Array<f32, 4>()
gpu var paint = Array<f32, 16>()

gpu forall i in 0..4
    view_a[i] = 1.0

gpu frame
    gpu forall i in 0..4
        view_b[i] = view_a[i] + frame.wheel
    gpu forall idx in 0..16
        paint[idx] = view_b[0]
"#;

/// A stub-GPU driver (no real WebGPU needed) that imports the emitted
/// `miri-gpu.js`, records the physical buffer bound at each binding across two
/// frames, and prints the trace as JSON. It proves two wirings a GPU-less CI
/// cannot otherwise check: the `frame.*` uniform is bound at the index the WGSL
/// declares, and the state pair double-buffers (frame 1 reads frame 0's write).
const STUB_DRIVER: &str = r#"
import { runHeadless } from "./miri-gpu.js";
import fs from "fs";
globalThis.GPUBufferUsage = { STORAGE:1, COPY_SRC:2, COPY_DST:4, UNIFORM:8, MAP_READ:16 };
globalThis.GPUShaderStage = { COMPUTE:1 };
globalThis.GPUMapMode = { READ:1 };
const dispatches = [];
const readbacks = [];
let pending = null;
function buf(label, size){ const ab = new ArrayBuffer(size||4);
  return { label, getMappedRange:(o=0,l)=>l?ab.slice(o,o+l):ab, unmap(){}, destroy(){}, mapAsync:async()=>{}, size }; }
const device = {
  limits:{}, lost:new Promise(()=>{}),
  createBuffer:({label,size})=>buf(label,size),
  createShaderModule:()=>({}), createBindGroupLayout:()=>({}), createPipelineLayout:()=>({}),
  createComputePipeline:(d)=>({ entry:d.compute.entryPoint }),
  createBindGroup:(d)=>({ entries:d.entries.map(e=>({ binding:e.binding, label:e.resource.buffer.label })) }),
  createCommandEncoder:()=>({
    beginComputePass:()=>({ setPipeline(p){ pending=p&&p.entry; },
      setBindGroup(_,bg){ dispatches.push({ entry:pending, entries:bg.entries }); },
      dispatchWorkgroups(){}, end(){} }),
    copyBufferToBuffer(src){ readbacks.push(src.label); }, finish:()=>({}) }),
  queue:{ submit(){}, writeBuffer(){}, onSubmittedWorkDone:async()=>{} }, destroy(){},
};
Object.defineProperty(globalThis, "navigator",
  { value:{ gpu:{ requestAdapter:async()=>({ requestDevice:async()=>device, limits:{} }) } }, configurable:true });
const manifest = JSON.parse(fs.readFileSync(process.argv[2], "utf8"));
await runHeadless(manifest, { frames: 2 });
console.log(JSON.stringify({ paint: manifest.paint, dispatches, readbacks }));
"#;

/// Manifest file emitted for a bundle directory (`<dirname>.json`).
pub(super) fn manifest_path(bundle_dir: &std::path::Path) -> PathBuf {
    let name = bundle_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("bundle");
    bundle_dir.join(format!("{}.json", name))
}

/// Resolve a JS runtime binary for `env_var` (e.g. `MIRI_NODE`), falling back
/// to `default_name` on `PATH`. Returns None when neither resolves (test skip).
pub(super) fn resolve_runtime(env_var: &str, default_name: &str) -> Option<PathBuf> {
    if let Ok(path) = std::env::var(env_var) {
        let p = PathBuf::from(&path);
        if p.exists() {
            return Some(p);
        }
    }
    let which = Command::new("which").arg(default_name).output().ok()?;
    if !which.status.success() {
        return None;
    }
    let path = String::from_utf8_lossy(&which.stdout).trim().to_string();
    if path.is_empty() {
        None
    } else {
        Some(PathBuf::from(path))
    }
}

#[test]
fn bundle_emits_headless_runner_and_package_json() {
    let bundle = build_bundle(VECTOR_ADD);

    let runner = bundle.join("miri-gpu-headless.js");
    let runner_src = fs::read_to_string(&runner).expect("headless runner must be emitted");
    assert!(!runner_src.is_empty(), "headless runner must be non-empty");
    assert!(
        runner_src.contains("runHeadless"),
        "runner must drive runHeadless"
    );
    assert!(
        runner_src.contains("./miri-gpu.js"),
        "runner must import the sibling harness module"
    );

    let pkg = bundle.join("package.json");
    let pkg_src = fs::read_to_string(&pkg).expect("package.json must be emitted");
    assert!(
        pkg_src.contains("\"type\": \"module\""),
        "package.json must mark the bundle as an ES module so `.js` imports as ESM"
    );
}

#[test]
fn harness_exports_run_headless() {
    let bundle = build_bundle(VECTOR_ADD);
    let harness = fs::read_to_string(bundle.join("miri-gpu.js")).expect("harness emitted");
    assert!(
        harness.contains("export async function runHeadless"),
        "miri-gpu.js must export the headless entry point"
    );
}

/// Boot the emitted bundle under Node. Node has no WebGPU, so the run boots
/// through module import + manifest parse + buffer construction and then fails
/// at the device request with a clear `WebGPU unavailable` error. Any *other*
/// failure (a syntax error, a failed import, a manifest-parse crash) means the
/// bundle did not boot and fails the test. Under a WebGPU-enabled Node, the run
/// succeeds and returns the readback values instead.
#[test]
fn headless_runner_boots_bundle_under_node() {
    let node = match resolve_runtime("MIRI_NODE", "node") {
        Some(n) => n,
        None => {
            eprintln!("skipping: no Node runtime found (set MIRI_NODE or install node)");
            return;
        }
    };

    let bundle = build_bundle(VECTOR_ADD);
    let runner = bundle.join("miri-gpu-headless.js");
    let manifest = manifest_path(&bundle);

    let output = Command::new(&node)
        .arg(&runner)
        .arg(&manifest)
        .output()
        .expect("run node headless runner");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    if output.status.success() {
        // WebGPU-enabled runtime: the bundle dispatched and read back.
        let result: serde_json::Value =
            serde_json::from_str(stdout.trim()).expect("runner must print JSON on success");
        let values = result["values"].as_array().expect("values array");
        let got: Vec<i64> = values
            .iter()
            .map(|v| v.as_i64().unwrap_or_default())
            .collect();
        assert_eq!(got, vec![6, 8, 10, 12], "vector-add readback");
    } else {
        // GPU-less runtime: booted to the device request, then a clean stop.
        assert!(
            stderr.contains("WebGPU unavailable"),
            "bundle must boot to the WebGPU device request; unexpected failure:\nstdout: {}\nstderr: {}",
            stdout,
            stderr
        );
    }
}

/// Under a stub GPU device (any Node, no WebGPU), drive the emitted runtime and
/// assert the two wirings that only manifest at dispatch time: the `frame.*`
/// input uniform is bound at the WGSL-declared binding, and the state pair
/// double-buffers so frame 1 reads the buffer frame 0 wrote. Both regressed to
/// a black canvas before this fix (missing `@binding(2)` layout entry; the
/// terminal paint buffer swapped into the view slot).
#[test]
fn stub_device_binds_inputs_uniform_and_double_buffers() {
    let node = match resolve_runtime("MIRI_NODE", "node") {
        Some(n) => n,
        None => {
            eprintln!("skipping: no Node runtime found (set MIRI_NODE or install node)");
            return;
        }
    };

    let bundle = build_bundle(FRAME_PINGPONG);
    let driver = bundle.join("stub-driver.mjs");
    fs::write(&driver, STUB_DRIVER).expect("write stub driver");
    let manifest = manifest_path(&bundle);

    let output = Command::new(&node)
        .arg(&driver)
        .arg(&manifest)
        .output()
        .expect("run node stub driver");
    assert!(
        output.status.success(),
        "stub driver must run:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let trace: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&output.stdout).trim())
            .expect("stub driver must print a JSON trace");
    let paint = trace["paint"].as_str().unwrap();
    let dispatches = trace["dispatches"].as_array().unwrap();

    // Every dispatch labels the physical buffer bound at each binding. The frame
    // passes are those following the single seed dispatch.
    let label_at = |d: &serde_json::Value, binding: u64| -> Option<String> {
        d["entries"].as_array().unwrap().iter().find_map(|e| {
            (e["binding"].as_u64() == Some(binding))
                .then(|| e["label"].as_str().unwrap().to_string())
        })
    };

    // The pass that reads `frame.*` must bind an `-inputs` uniform buffer; its
    // binding index is whatever the WGSL declared (not assumed positionally).
    let input_dispatches: Vec<&serde_json::Value> = dispatches
        .iter()
        .filter(|d| {
            d["entries"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["label"].as_str().unwrap().ends_with("-inputs"))
        })
        .collect();
    assert!(
        input_dispatches.len() >= 2,
        "the frame-input pass must dispatch (with its uniform bound) each of the two frames; got {} such dispatches",
        input_dispatches.len()
    );

    // Double-buffer proof: the input pass's read binding (0) alternates physical
    // buffers between frames, and frame 1 reads the buffer frame 0 wrote (1).
    let f0_read = label_at(input_dispatches[0], 0).unwrap();
    let f0_write = label_at(input_dispatches[0], 1).unwrap();
    let f1_read = label_at(input_dispatches[1], 0).unwrap();
    assert_ne!(
        f0_read, f1_read,
        "state pair must swap: frame 1 must not re-read frame 0's source buffer"
    );
    assert_eq!(
        f1_read, f0_write,
        "double-buffer: frame 1 must read the buffer frame 0 wrote ({f0_write})"
    );

    // The terminal paint target is never swapped into the view slot: it is the
    // readback source every frame. The fault word a kernel with a checked
    // index declares is read back beside it.
    let readbacks = trace["readbacks"].as_array().unwrap();
    assert!(
        readbacks
            .iter()
            .map(|r| r.as_str().unwrap())
            .filter(|label| *label != FAULT_WORD_LABEL)
            .all(|label| label == format!("miri-{paint}")),
        "paint must always read back the fixed terminal buffer 'miri-{paint}', got {readbacks:?}"
    );
}

/// Prints what the runtime reports for every fault word of the four known
/// bits, `null` for a clear one.
const FAULT_REPORT_DRIVER: &str = r#"
import { describeFaults } from "./miri-gpu.js";
const out = [];
for (let word = 0; word < 16; word++) out.push(describeFaults(word));
console.log(JSON.stringify(out));
"#;

/// The browser runtime reports a fault word the way the host does: every kind
/// that fired, lowest bit first, each with the host's sentence and code.
#[test]
fn fault_reports_match_the_hosts_for_every_word() {
    let node = match resolve_runtime("MIRI_NODE", "node") {
        Some(n) => n,
        None => {
            eprintln!("skipping: no Node runtime found (set MIRI_NODE or install node)");
            return;
        }
    };
    let bundle = build_bundle(FRAME_PINGPONG);
    let driver = bundle.join("fault-report-driver.mjs");
    fs::write(&driver, FAULT_REPORT_DRIVER).expect("write fault report driver");
    let output = Command::new(&node)
        .arg(&driver)
        .output()
        .expect("run node fault report driver");
    assert!(
        output.status.success(),
        "fault report driver must run:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let reported: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&output.stdout).trim())
            .expect("fault report driver must print JSON");
    let expected: Vec<serde_json::Value> = (0u32..16)
        .map(|word| {
            let mut summary = String::new();
            match miri::abi::gpu_fault::write_summary(word, &mut summary) {
                Ok(true) => serde_json::Value::String(summary),
                Ok(false) | Err(_) => serde_json::Value::Null,
            }
        })
        .collect();
    assert_eq!(reported, serde_json::Value::Array(expected));
}

/// Prints, per manifest given on the command line, the cross-frame ping-pong
/// pairs the runtime derives from it.
const STATE_PAIR_DRIVER: &str = r#"
import { statePairs } from "./miri-gpu.js";
import fs from "fs";
const out = {};
for (const path of process.argv.slice(2)) {
    const manifest = JSON.parse(fs.readFileSync(path, "utf8"));
    out[manifest.name] = statePairs(manifest.framePasses ?? [])
        .map((p) => `${p.source}->${p.dest}`)
        .sort();
}
console.log(JSON.stringify(out));
"#;

/// Every published demo's ping-pong pairs, as the runtime derives them.
///
/// The pairing rule keys on each binding's `writes` flag rather than its WGSL
/// `access` qualifier, because atomic storage is always bound read-write. Under
/// the old `access`-based rule the particle accumulator presented as two
/// destinations and no source, so `accum_a`/`accum_b` never registered as a pair
/// and never swapped: every frame's decay pass read a buffer nothing had
/// written, and the demo lost its motion trails entirely.
///
/// Pinning all eight demos, not just the one that broke, is the point — the rule
/// is shared, so a change to it has to be shown not to move any other demo's
/// pairs.
const EXPECTED_STATE_PAIRS: &[(&str, &[&str])] = &[
    ("mandelbrot", &["view_a->view_b"]),
    ("game_of_life", &["state_a->state_b"]),
    (
        "particles",
        &["accum_a->accum_b", "pstate_a->pstate_b", "warm_a->warm_b"],
    ),
    ("fluid", &["vx_a->vx_b", "vy_a->vy_b"]),
    ("raymarch", &["cam_a->cam_b"]),
    ("neural", &["v_a->v_b", "w_a->w_b"]),
    ("blackhole", &["cam_a->cam_b"]),
    ("wormhole", &["cam_a->cam_b"]),
];

#[test]
fn published_demos_derive_their_expected_state_pairs() {
    let node = match resolve_runtime("MIRI_NODE", "node") {
        Some(n) => n,
        None => {
            eprintln!("skipping: no Node runtime found (set MIRI_NODE or install node)");
            return;
        }
    };

    let demos_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/gpu/web");
    let mut manifests = Vec::new();
    let mut runtime_dir = None;
    for (name, _) in EXPECTED_STATE_PAIRS {
        let source = fs::read_to_string(demos_dir.join(format!("{name}.mi")))
            .unwrap_or_else(|e| panic!("read {name}.mi: {e}"));
        let bundle = build_bundle(&source);
        // The manifest is named after the bundle directory, so rename it to the
        // demo: the driver keys its output on `manifest.name`.
        let built = manifest_path(&bundle);
        let renamed = bundle.join(format!("{name}.json"));
        let mut value: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&built).expect("read manifest"))
                .expect("manifest parses");
        value["name"] = serde_json::Value::String((*name).to_string());
        fs::write(&renamed, value.to_string()).expect("write renamed manifest");
        manifests.push(renamed);
        runtime_dir.get_or_insert(bundle);
    }

    let runtime_dir = runtime_dir.expect("at least one demo");
    let driver = runtime_dir.join("state-pair-driver.mjs");
    fs::write(&driver, STATE_PAIR_DRIVER).expect("write state pair driver");

    let output = Command::new(&node)
        .arg(&driver)
        .args(&manifests)
        .output()
        .expect("run node state pair driver");
    assert!(
        output.status.success(),
        "state pair driver must run:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let derived: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&output.stdout).trim())
            .expect("state pair driver must print JSON");

    for (name, expected) in EXPECTED_STATE_PAIRS {
        let got: Vec<String> = derived[name]
            .as_array()
            .unwrap_or_else(|| panic!("{name}: no pairs reported"))
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        assert_eq!(
            got,
            expected.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            "{name}: derived ping-pong pairs changed"
        );
    }
}

/// A demo whose frame pass reads the pointer drag deltas, so the value the
/// runtime packs into the `_inputs` uniform can be read back and checked.
const DRAG_INPUTS: &str = r#"
use system.gpu
use system.collections.array

gpu var view_a = Array<f32, 4>()
gpu var view_b = Array<f32, 4>()
gpu var paint = Array<f32, 16>()

gpu forall i in 0..4
    view_a[i] = 0.0

gpu frame
    gpu forall i in 0..4
        view_b[i] = view_a[i] + frame.drag_dx + frame.drag_dy
    gpu forall idx in 0..16
        paint[idx] = view_b[0]
"#;

/// A stub-GPU driver that mounts a demo on a fake canvas whose CSS box
/// (512x288) deliberately differs from its backing store, fires a pointer drag,
/// and prints the drag deltas the runtime packed into the `_inputs` uniform plus
/// the pointer-capture calls it made.
const DRAG_INPUT_STUB_DRIVER: &str = r#"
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

const ctx = { configure(){}, getCurrentTexture:()=>({ createView:()=>({}) }) };
const listeners = {};
let captured = null, released = null;
const canvas = {
  width:0, height:0, getContext:()=>ctx,
  // A CSS box that differs from the backing store: a runtime that scaled drag
  // deltas by width/rect.width would report something other than the CSS delta.
  getBoundingClientRect:()=>({ left:0, top:0, width:512, height:288 }),
  addEventListener(type, fn){ (listeners[type] = listeners[type] || []).push(fn); },
  removeEventListener(){},
  setPointerCapture(id){ captured = id; },
  releasePointerCapture(id){ released = id; },
  hasPointerCapture(id){ return captured === id; },
};
const fire = (type, ev) => (listeners[type] || []).forEach((fn) => fn(ev));

const manifest = JSON.parse(fs.readFileSync(process.argv[2], "utf8"));
await mount(canvas, manifest, {});

fire("pointerdown", { clientX:100, clientY:100, pointerId:7, preventDefault(){} });
fire("pointermove", { clientX:150, clientY:130, pointerId:7, preventDefault(){} });
const cb = rafCb; rafCb = null; if (cb) cb(16);
fire("pointerup", { clientX:150, clientY:130, pointerId:7, preventDefault(){} });

const pass = (manifest.framePasses || []).find((p) => p.inputs && p.inputs.length);
const write = uniformWrites.filter((w) => w.label && w.label.endsWith("-inputs")).pop();
const view = new DataView(write.bytes.buffer, write.bytes.byteOffset, write.bytes.byteLength);
const read = (name) => {
  const f = pass.inputs.find((x) => x.name === name);
  return f ? view.getFloat32(f.offset, true) : null;
};
console.log(JSON.stringify({
  drag_dx: read("drag_dx"), drag_dy: read("drag_dy"),
  backingWidth: canvas.width, captured, released,
}));
"#;

/// Drag deltas must reach the kernel in CSS pixels — the units the pointer moves
/// in — not in backing-store pixels. A demo tunes its pan and orbit constants
/// against pointer travel, so scaling by the canvas's resolution would make
/// sensitivity depend on how large the canvas happens to be drawn. The drag also
/// has to capture the pointer, so leaving the canvas mid-drag does not stop it.
#[test]
fn drag_deltas_are_css_pixels_and_capture_the_pointer() {
    let node = match resolve_runtime("MIRI_NODE", "node") {
        Some(n) => n,
        None => {
            eprintln!("skipping: no Node runtime found (set MIRI_NODE or install node)");
            return;
        }
    };

    let bundle = build_bundle(DRAG_INPUTS);
    let driver = bundle.join("drag-input-stub-driver.mjs");
    fs::write(&driver, DRAG_INPUT_STUB_DRIVER).expect("write drag input stub driver");
    let manifest = manifest_path(&bundle);

    let output = Command::new(&node)
        .arg(&driver)
        .arg(&manifest)
        .output()
        .expect("run node drag input stub driver");
    assert!(
        output.status.success(),
        "drag input stub driver must run:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let trace: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&output.stdout).trim())
            .expect("drag input stub driver must print JSON");

    // The canvas is drawn in a 512-wide CSS box but its backing store is the
    // demo's own resolution; without a difference between the two this test
    // could not tell the units apart.
    assert_ne!(
        trace["backingWidth"].as_u64().unwrap(),
        512,
        "the fake canvas must have a backing width different from its CSS width"
    );

    let dx = trace["drag_dx"].as_f64().unwrap();
    let dy = trace["drag_dy"].as_f64().unwrap();
    assert!(
        (dx - 50.0).abs() < 1e-3,
        "a 50 CSS-pixel horizontal drag must report drag_dx = 50, got {dx}"
    );
    // Vertical is reported pointing up, opposite the pointer's downward travel.
    assert!(
        (dy + 30.0).abs() < 1e-3,
        "a 30 CSS-pixel downward drag must report drag_dy = -30, got {dy}"
    );

    assert_eq!(
        trace["captured"].as_u64(),
        Some(7),
        "pointerdown must capture the pointer so a drag survives leaving the canvas"
    );
    assert_eq!(
        trace["released"].as_u64(),
        Some(7),
        "pointerup must release the captured pointer"
    );
}

/// A stub-GPU driver that mounts the same demo on two canvases — the shape of a
/// page showing several demos — then stops both. Counts device requests, buffer
/// creations and destructions, and device destructions.
const TWO_MOUNT_STUB_DRIVER: &str = r#"
import { mount } from "./miri-gpu.js";
import fs from "fs";
globalThis.GPUBufferUsage = { STORAGE:1, COPY_SRC:2, COPY_DST:4, UNIFORM:8, MAP_READ:16 };
globalThis.GPUShaderStage = { COMPUTE:1, FRAGMENT:2, VERTEX:4 };
globalThis.GPUMapMode = { READ:1 };

let devicesRequested = 0, deviceDestroyed = 0, nextId = 0;
const created = [], destroyed = [];
// Identify buffers by allocation id, not by label: two mounts of the same demo
// allocate the same labels, and only ids can show a double free.
function buf(label, size){ const ab = new ArrayBuffer(size||4); const id = ++nextId; created.push(id);
  return { label, getMappedRange:(o=0,l)=>l?ab.slice(o,o+l):ab, unmap(){},
           destroy(){ destroyed.push(id); }, mapAsync:async()=>{}, size }; }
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
  queue:{ submit(){}, writeBuffer(){}, onSubmittedWorkDone:async()=>{} },
  destroy(){ deviceDestroyed++; },
};
Object.defineProperty(globalThis, "navigator",
  { value:{ gpu:{ requestAdapter:async()=>({
      requestDevice:async()=>{ devicesRequested++; return device; }, limits:{} }),
    getPreferredCanvasFormat:()=>"bgra8unorm" } }, configurable:true });

globalThis.requestAnimationFrame = () => 1;
globalThis.cancelAnimationFrame = () => {};

const ctx = { configure(){}, getCurrentTexture:()=>({ createView:()=>({}) }) };
function canvas(){ return {
  width:0, height:0, getContext:()=>ctx,
  getBoundingClientRect:()=>({ left:0, top:0, width:512, height:288 }),
  addEventListener(){}, removeEventListener(){},
}; }

const manifest = JSON.parse(fs.readFileSync(process.argv[2], "utf8"));
const a = await mount(canvas(), manifest, {});
const b = await mount(canvas(), manifest, {});
const afterMounts = { devicesRequested, created: created.length, destroyed: destroyed.length };
a.stop();
b.stop();
a.stop();   // idempotent: a second stop must not double-destroy
console.log(JSON.stringify({
  ...afterMounts,
  destroyedAfterStop: destroyed.length,
  uniqueDestroyed: new Set(destroyed).size,
  deviceDestroyed,
}));
"#;

/// A page shows many demos, so mounts must share one device and must give their
/// storage back when they scroll out of view. Both were leaks: every mount
/// requested its own device, and `stop()` freed nothing, so the buffers of every
/// demo ever scrolled past stayed resident for the session.
#[test]
fn mounts_share_one_device_and_release_their_buffers_on_stop() {
    let node = match resolve_runtime("MIRI_NODE", "node") {
        Some(n) => n,
        None => {
            eprintln!("skipping: no Node runtime found (set MIRI_NODE or install node)");
            return;
        }
    };

    let bundle = build_bundle(FRAME_PINGPONG);
    let driver = bundle.join("two-mount-stub-driver.mjs");
    fs::write(&driver, TWO_MOUNT_STUB_DRIVER).expect("write two mount stub driver");
    let manifest = manifest_path(&bundle);

    let output = Command::new(&node)
        .arg(&driver)
        .arg(&manifest)
        .output()
        .expect("run node two mount stub driver");
    assert!(
        output.status.success(),
        "two mount stub driver must run:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let trace: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&output.stdout).trim())
            .expect("two mount stub driver must print JSON");

    assert_eq!(
        trace["devicesRequested"].as_u64(),
        Some(1),
        "two mounts must share one device, got {} requests",
        trace["devicesRequested"]
    );

    let created = trace["created"].as_u64().unwrap();
    assert!(created > 0, "the mounts must have allocated buffers");
    assert_eq!(
        trace["destroyed"].as_u64(),
        Some(0),
        "nothing may be released while the demos are still mounted"
    );
    assert_eq!(
        trace["destroyedAfterStop"].as_u64(),
        Some(created),
        "stopping both mounts must release every buffer they allocated"
    );
    assert_eq!(
        trace["uniqueDestroyed"].as_u64(),
        Some(created),
        "no buffer may be destroyed twice — the third stop() call is a no-op"
    );
    assert_eq!(
        trace["deviceDestroyed"].as_u64(),
        Some(0),
        "stopping a mount must not destroy the device other mounts are still using"
    );
}

/// A stub-GPU driver for the canvas `mount` path. Stubs a `webgpu` canvas
/// context and requestAnimationFrame, runs two animation frames, and prints —
/// per render pass — the buffer bound at binding 0. Proves the paint buffer is
/// blitted via a render pass each frame (GPU present, no readback).
const MOUNT_STUB_DRIVER: &str = r#"
import { mount } from "./miri-gpu.js";
import fs from "fs";
globalThis.GPUBufferUsage = { STORAGE:1, COPY_SRC:2, COPY_DST:4, UNIFORM:8, MAP_READ:16 };
globalThis.GPUShaderStage = { COMPUTE:1, FRAGMENT:2, VERTEX:4 };
globalThis.GPUMapMode = { READ:1 };

const renderPasses = [];   // binding-0 buffer label per render pass
let renderPipelines = 0;
let pendingBg = null;
function buf(label, size){ const ab = new ArrayBuffer(size||4);
  return { label, getMappedRange:(o=0,l)=>l?ab.slice(o,o+l):ab, unmap(){}, destroy(){}, mapAsync:async()=>{}, size }; }
const device = {
  limits:{}, lost:new Promise(()=>{}),
  createBuffer:({label,size})=>buf(label,size),
  createShaderModule:()=>({}), createBindGroupLayout:()=>({}), createPipelineLayout:()=>({}),
  createComputePipeline:(d)=>({ entry:d.compute.entryPoint }),
  createRenderPipeline:()=>{ renderPipelines++; return {}; },
  createBindGroup:(d)=>({ entries:d.entries.map(e=>({ binding:e.binding, label:e.resource.buffer.label })) }),
  createCommandEncoder:()=>({
    beginComputePass:()=>({ setPipeline(){}, setBindGroup(){}, dispatchWorkgroups(){}, end(){} }),
    beginRenderPass:()=>({ setPipeline(){}, setBindGroup(_,bg){ pendingBg=bg; }, draw(){},
      end(){ const b0 = pendingBg.entries.find(e=>e.binding===0); renderPasses.push(b0 && b0.label); pendingBg=null; } }),
    copyBufferToBuffer(){}, finish:()=>({}) }),
  queue:{ submit(){}, writeBuffer(){}, onSubmittedWorkDone:async()=>{} }, destroy(){},
};
Object.defineProperty(globalThis, "navigator",
  { value:{ gpu:{ requestAdapter:async()=>({ requestDevice:async()=>device, limits:{} }),
    getPreferredCanvasFormat:()=>"bgra8unorm" } }, configurable:true });

let rafCb = null;
globalThis.requestAnimationFrame = (cb) => { rafCb = cb; return 1; };
globalThis.cancelAnimationFrame = () => {};

const ctx = { configure(){}, getCurrentTexture:()=>({ createView:()=>({}) }) };
const canvas = {
  width:0, height:0, getContext:()=>ctx,
  getBoundingClientRect:()=>({ left:0, top:0, width:512, height:512 }),
  addEventListener(){}, removeEventListener(){},
};

const manifest = JSON.parse(fs.readFileSync(process.argv[2], "utf8"));
await mount(canvas, manifest, { onFrame(){} });
let ts = 0;
for (let f = 0; f < 2; f++) { const cb = rafCb; rafCb = null; if (cb) cb(ts); ts += 16; }
console.log(JSON.stringify({ paint: manifest.paint, renderPipelines, renderPasses }));
"#;

/// Under a stub GPU device with a stubbed `webgpu` canvas, drive `mount` for two
/// frames and assert the paint buffer is presented via a render pass each frame
/// (the GPU-present blit) rather than read back to the CPU.
#[test]
fn stub_device_presents_paint_via_render_pass() {
    let node = match resolve_runtime("MIRI_NODE", "node") {
        Some(n) => n,
        None => {
            eprintln!("skipping: no Node runtime found (set MIRI_NODE or install node)");
            return;
        }
    };

    let bundle = build_bundle(FRAME_PINGPONG);
    let driver = bundle.join("mount-stub-driver.mjs");
    fs::write(&driver, MOUNT_STUB_DRIVER).expect("write mount stub driver");
    let manifest = manifest_path(&bundle);

    let output = Command::new(&node)
        .arg(&driver)
        .arg(&manifest)
        .output()
        .expect("run node mount stub driver");
    assert!(
        output.status.success(),
        "mount stub driver must run:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let trace: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&output.stdout).trim())
            .expect("mount stub driver must print JSON");
    let paint = trace["paint"].as_str().unwrap();
    assert_eq!(
        trace["renderPipelines"].as_u64().unwrap(),
        1,
        "mount must build exactly one present render pipeline"
    );
    let passes = trace["renderPasses"].as_array().unwrap();
    assert_eq!(
        passes.len(),
        2,
        "each of the two frames must issue one present render pass"
    );
    assert!(
        passes
            .iter()
            .all(|p| p.as_str() == Some(&format!("miri-{paint}"))),
        "every present render pass must bind the paint buffer 'miri-{paint}' at binding 0, got {passes:?}"
    );
}

/// Strict positive smoke under Deno (a WebGPU-capable runtime). Skips when Deno
/// is absent; when present, the bundle must dispatch and return the readback.
#[test]
fn headless_runner_dispatches_under_deno() {
    let deno = match resolve_runtime("MIRI_DENO", "deno") {
        Some(d) => d,
        None => {
            eprintln!("skipping: no Deno runtime found (set MIRI_DENO or install deno)");
            return;
        }
    };

    let bundle = build_bundle(VECTOR_ADD);
    let runner = bundle.join("miri-gpu-headless.js");
    let manifest = manifest_path(&bundle);

    let output = Command::new(&deno)
        .arg("run")
        .arg("--allow-read")
        .arg("--unstable-webgpu")
        .arg(&runner)
        .arg(&manifest)
        .output()
        .expect("run deno headless runner");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "deno headless run must dispatch and exit 0:\nstdout: {}\nstderr: {}",
        stdout,
        stderr
    );
    let result: serde_json::Value =
        serde_json::from_str(stdout.trim()).expect("runner must print JSON on success");
    let values = result["values"].as_array().expect("values array");
    let got: Vec<i64> = values
        .iter()
        .map(|v| v.as_i64().unwrap_or_default())
        .collect();
    assert_eq!(got, vec![6, 8, 10, 12], "vector-add readback under Deno");
}

/// Drives `mount` with a numeric readout wired, recording every readback the
/// driver issues and every value batch it hands back.
const STATS_STUB_DRIVER: &str = r#"
import { mount } from "./miri-gpu.js";
import fs from "fs";
globalThis.GPUBufferUsage = { STORAGE:1, COPY_SRC:2, COPY_DST:4, UNIFORM:8, MAP_READ:16 };
globalThis.GPUShaderStage = { COMPUTE:1, FRAGMENT:2, VERTEX:4 };
globalThis.GPUMapMode = { READ:1 };

const copies = [];   // source buffer label of every readback copy
const samples = [];  // value batches handed to onStats
function buf(label, size){ const ab = new ArrayBuffer(size||4);
  return { label, getMappedRange:(o=0,l)=>l?ab.slice(o,o+l):ab, unmap(){}, destroy(){}, mapAsync:async()=>{}, size }; }
const device = {
  limits:{}, lost:new Promise(()=>{}),
  createBuffer:({label,size})=>buf(label,size),
  createShaderModule:()=>({}), createBindGroupLayout:()=>({}), createPipelineLayout:()=>({}),
  createComputePipeline:(d)=>({ entry:d.compute.entryPoint }),
  createRenderPipeline:()=>({}),
  createBindGroup:(d)=>({ entries:d.entries.map(e=>({ binding:e.binding, label:e.resource.buffer.label })) }),
  createCommandEncoder:()=>({
    beginComputePass:()=>({ setPipeline(){}, setBindGroup(){}, dispatchWorkgroups(){}, end(){} }),
    beginRenderPass:()=>({ setPipeline(){}, setBindGroup(){}, draw(){}, end(){} }),
    copyBufferToBuffer(src){ copies.push(src.label); }, finish:()=>({}) }),
  queue:{ submit(){}, writeBuffer(){}, onSubmittedWorkDone:async()=>{} }, destroy(){},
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
const handle = await mount(canvas, manifest, {
  statsBuffer: "view_b", statsHz: 4, onStats: (v) => samples.push(v),
});
// 20 frames at 16 ms is 320 ms of demo time: at 4 Hz that is a couple of
// samples, not one per frame.
let ts = 0;
for (let f = 0; f < 20; f++) {
  const cb = rafCb; rafCb = null; if (cb) cb(ts); ts += 16;
  await new Promise((r) => setTimeout(r, 0));
}
handle.stop();
console.log(JSON.stringify({ copies, sampleCount: samples.length, first: samples[0] ?? null }));
"#;

/// A demo that publishes numbers reads them back through `onStats`: the values
/// reach the page, the copy reads the buffer the caller named, and sampling is
/// rate-limited well below frame rate so a readout cannot throttle the present
/// path it was added alongside.
#[test]
fn stats_readback_samples_the_named_buffer_below_frame_rate() {
    let node = match resolve_runtime("MIRI_NODE", "node") {
        Some(n) => n,
        None => {
            eprintln!("skipping: no Node runtime found (set MIRI_NODE or install node)");
            return;
        }
    };

    let bundle = build_bundle(FRAME_PINGPONG);
    let driver = bundle.join("stats-stub-driver.mjs");
    fs::write(&driver, STATS_STUB_DRIVER).expect("write stats stub driver");
    let manifest = manifest_path(&bundle);

    let output = Command::new(&node)
        .arg(&driver)
        .arg(&manifest)
        .output()
        .expect("run node stats stub driver");
    assert!(
        output.status.success(),
        "stats stub driver must run:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let trace: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&output.stdout).trim())
            .expect("stats stub driver must print JSON");

    let count = trace["sampleCount"].as_u64().expect("sampleCount");
    assert!(
        count >= 1,
        "the readout must be populated, got {} samples",
        count
    );
    assert!(
        count < 20,
        "sampling must be rate-limited below frame rate, got {} samples in 20 frames",
        count
    );

    let first = trace["first"].as_array().expect("a sample's values");
    assert_eq!(
        first.len(),
        4,
        "a sample must carry every element of the named buffer"
    );

    // `view_a`/`view_b` ping-pong, so the named buffer resolves to a different
    // physical buffer as the pair swaps; both are legitimate sources, and
    // nothing else is but the fault word the monitor watches.
    let copies: Vec<&str> = trace["copies"]
        .as_array()
        .expect("copies")
        .iter()
        .filter_map(|c| c.as_str())
        .filter(|label| *label != FAULT_WORD_LABEL)
        .collect();
    assert!(!copies.is_empty(), "a sample must issue a readback copy");
    for label in &copies {
        assert!(
            *label == "miri-view_a" || *label == "miri-view_b",
            "readback must copy from the buffer named to `statsBuffer`, got {}",
            label
        );
    }
}

/// The vector-add demo with one element at `i32::MAX`, so `a[0] + 1` does not
/// fit the device's 32-bit `int` and the kernel records an overflow.
const VECTOR_ADD_OVERFLOW: &str = r#"
use system.gpu

gpu let a = [2147483647, 2, 3, 4]
gpu var dst = [0, 0, 0, 0]

gpu forall i in 0..4
    dst[i] = a[i] + 1
"#;

/// A kernel whose arithmetic overflows under a real WebGPU device must fail
/// the headless run with the integer-overflow error rather than hand back the
/// wrapped values.
#[test]
fn headless_runner_reports_an_overflowing_kernel_under_deno() {
    let deno = match resolve_runtime("MIRI_DENO", "deno") {
        Some(d) => d,
        None => {
            eprintln!("skipping: no Deno runtime found (set MIRI_DENO or install deno)");
            return;
        }
    };

    let bundle = build_bundle(VECTOR_ADD_OVERFLOW);
    let runner = bundle.join("miri-gpu-headless.js");
    let manifest = manifest_path(&bundle);

    let output = Command::new(&deno)
        .arg("run")
        .arg("--allow-read")
        .arg("--unstable-webgpu")
        .arg(&runner)
        .arg(&manifest)
        .output()
        .expect("run deno headless runner");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success(),
        "an overflowing kernel must fail the headless run:\nstdout: {}\nstderr: {}",
        stdout,
        stderr
    );
    assert!(
        stderr.contains("integer overflow: the result does not fit its type"),
        "the headless run must report the integer overflow:\nstdout: {}\nstderr: {}",
        stdout,
        stderr
    );
    assert!(
        stdout.trim().is_empty(),
        "no values may be reported from a run that overflowed, got: {}",
        stdout
    );
}

/// An animated demo whose frame pass does checked integer arithmetic.
const FRAME_COUNTER: &str = r#"
use system.gpu
use system.collections.array

gpu var count_a = Array<i32, 4>()
gpu var count_b = Array<i32, 4>()

gpu frame
    gpu forall i in 0..4
        count_b[i] = count_a[i] + 1
"#;

/// Drives `mount` on a stub device whose fault word starts at the value given
/// as the second argument — `1` is an overflow already recorded, the way the
/// device holds it after a kernel set it. Copies move the stub bytes, so the
/// word read back is the word on the device. Prints how many frame-pass
/// dispatches ran, what was reported, and whether the loop was cancelled.
const FAULT_STUB_DRIVER: &str = r#"
import { mount } from "./miri-gpu.js";
import fs from "fs";
globalThis.GPUBufferUsage = { STORAGE:1, COPY_SRC:2, COPY_DST:4, UNIFORM:8, MAP_READ:16 };
globalThis.GPUShaderStage = { COMPUTE:1, FRAGMENT:2, VERTEX:4 };
globalThis.GPUMapMode = { READ:1 };

const errors = [];
console.error = (...args) => errors.push(args.join(" "));
let frameDispatches = 0;
let pipeline = null;
const faultGroups = [];
const manifest = JSON.parse(fs.readFileSync(process.argv[2], "utf8"));
const frameEntries = new Set((manifest.framePasses ?? []).map((p) => p.entryPoint));
function buf(label, size){ const ab = new ArrayBuffer(size||4);
  if (label === "miri-fault") new Uint32Array(ab)[0] = Number(process.argv[3]);
  return { label, ab, getMappedRange:(o=0,l)=>l?ab.slice(o,o+l):ab, unmap(){}, destroy(){}, mapAsync:async()=>{}, size }; }
const device = {
  limits:{}, lost:new Promise(()=>{}),
  createBuffer:({label,size})=>buf(label,size),
  createShaderModule:()=>({}), createBindGroupLayout:()=>({}), createPipelineLayout:(d)=>d,
  createComputePipeline:(d)=>({ entry:d.compute.entryPoint }),
  createRenderPipeline:()=>({}),
  createBindGroup:(d)=>({ entries:d.entries.map(e=>({ binding:e.binding, label:e.resource.buffer.label })) }),
  createCommandEncoder:()=>({
    beginComputePass:()=>({ setPipeline(p){ pipeline = p; }, end(){},
      dispatchWorkgroups(){ if (frameEntries.has(pipeline.entry)) frameDispatches++; },
      setBindGroup(g,bg){ if (g === 1) faultGroups.push(bg.entries[0].label); } }),
    beginRenderPass:()=>({ setPipeline(){}, setBindGroup(){}, draw(){}, end(){} }),
    copyBufferToBuffer(src, so, dst, d, n){ new Uint8Array(dst.ab, d, n).set(new Uint8Array(src.ab, so, n)); },
    finish:()=>({}) }),
  queue:{ submit(){}, writeBuffer(){}, onSubmittedWorkDone:async()=>{} }, destroy(){},
};
Object.defineProperty(globalThis, "navigator",
  { value:{ gpu:{ requestAdapter:async()=>({ requestDevice:async()=>device, limits:{} }),
    getPreferredCanvasFormat:()=>"bgra8unorm" } }, configurable:true });

let rafCb = null;
let cancelled = 0;
globalThis.requestAnimationFrame = (cb) => { rafCb = cb; return 1; };
globalThis.cancelAnimationFrame = () => { cancelled++; };
const ctx = { configure(){}, getCurrentTexture:()=>({ createView:()=>({}) }) };
const canvas = { width:0, height:0, getContext:()=>ctx,
  getBoundingClientRect:()=>({ left:0, top:0, width:512, height:512 }),
  addEventListener(){}, removeEventListener(){} };

const handle = await mount(canvas, manifest, {});
let ts = 0;
for (let f = 0; f < 5; f++) {
  const cb = rafCb; rafCb = null; if (cb) cb(ts); ts += 16;
  await new Promise((r) => setTimeout(r, 0));
}
handle.stop();
console.log(JSON.stringify({ frameDispatches, faultGroups, cancelled, errors }));
"#;

/// Runs the fault stub driver over the `FRAME_COUNTER` demo with the fault word
/// starting at `initial_word`, and returns the trace it prints; `None` when no
/// Node runtime is available.
fn run_fault_stub(initial_word: u32) -> Option<serde_json::Value> {
    let Some(node) = resolve_runtime("MIRI_NODE", "node") else {
        eprintln!("skipping: no Node runtime found (set MIRI_NODE or install node)");
        return None;
    };
    let bundle = build_bundle(FRAME_COUNTER);
    let driver = bundle.join("fault-stub-driver.mjs");
    fs::write(&driver, FAULT_STUB_DRIVER).expect("write fault stub driver");
    let manifest = manifest_path(&bundle);

    let output = Command::new(&node)
        .arg(&driver)
        .arg(&manifest)
        .arg(initial_word.to_string())
        .output()
        .expect("run node fault stub driver");
    assert!(
        output.status.success(),
        "fault stub driver must run:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Some(
        serde_json::from_str(String::from_utf8_lossy(&output.stdout).trim())
            .expect("fault stub driver must print JSON"),
    )
}

/// A frame pass that overflows stops the animation and reports the overflow:
/// the fault word is bound at group 1 for the pass, read back after the frame
/// without blocking it, and once it reads non-zero no further frame runs.
#[test]
fn an_overflowing_frame_pass_stops_the_mounted_demo() {
    let Some(trace) = run_fault_stub(1) else {
        return;
    };
    assert_eq!(
        trace["frameDispatches"].as_u64(),
        Some(1),
        "the frame that overflowed runs, and no frame after it: {trace}"
    );
    let groups = trace["faultGroups"].as_array().expect("faultGroups");
    assert!(
        !groups.is_empty() && groups.iter().all(|g| g.as_str() == Some("miri-fault")),
        "the frame pass must bind the fault word at group 1, got {groups:?}"
    );
    assert!(
        trace["cancelled"].as_u64().unwrap_or(0) >= 1,
        "the scheduled frame must be cancelled: {trace}"
    );
    let errors = trace["errors"].as_array().expect("errors");
    assert_eq!(
        errors
            .iter()
            .filter(|e| e
                .as_str()
                .is_some_and(|s| s.contains("integer overflow: the result does not fit its type")))
            .count(),
        1,
        "the overflow must be reported exactly once, got {errors:?}"
    );
}

/// A fault word that reads zero keeps the animation running: every frame
/// dispatches its pass, and nothing is reported.
#[test]
fn a_clear_fault_word_keeps_the_mounted_demo_running() {
    let Some(trace) = run_fault_stub(0) else {
        return;
    };
    assert_eq!(
        trace["frameDispatches"].as_u64(),
        Some(5),
        "every frame must dispatch its pass: {trace}"
    );
    let errors = trace["errors"].as_array().expect("errors");
    assert!(errors.is_empty(), "nothing may be reported, got {errors:?}");
}

/// A frame pass that stores the frame counter it was handed.
const FRAME_INDEX: &str = r#"
use system.collections.array

gpu var data = Array<f32, 4>()

gpu frame
    forall i in 0..1
        data[i] = frame.index as f32
"#;

/// Records the `index` field of every frame-input uniform the runtime writes.
/// It mounts the demo and runs ten animation frames, pausing after the fourth.
/// While paused it fires the cancelled callback and lets a second of clock time
/// pass. Then it runs `runHeadless` for five frames. Prints both sequences.
const FRAME_INDEX_STUB_DRIVER: &str = r#"
import { mount, runHeadless } from "./miri-gpu.js";
import fs from "fs";
globalThis.GPUBufferUsage = { STORAGE:1, COPY_SRC:2, COPY_DST:4, UNIFORM:8, MAP_READ:16 };
globalThis.GPUShaderStage = { COMPUTE:1, FRAGMENT:2, VERTEX:4 };
globalThis.GPUMapMode = { READ:1 };

const manifest = JSON.parse(fs.readFileSync(process.argv[2], "utf8"));
const field = manifest.framePasses[0].inputs.find((f) => f.name === "index");
let written = [];
function buf(label, size){ const ab = new ArrayBuffer(size||4);
  return { label, getMappedRange:(o=0,l)=>l?ab.slice(o,o+l):ab, unmap(){}, destroy(){}, mapAsync:async()=>{}, size }; }
const device = {
  limits:{}, lost:new Promise(()=>{}),
  createBuffer:({label,size})=>buf(label,size),
  createShaderModule:()=>({}), createBindGroupLayout:()=>({}), createPipelineLayout:(d)=>d,
  createComputePipeline:(d)=>({ entry:d.compute.entryPoint }), createRenderPipeline:()=>({}),
  createBindGroup:()=>({}),
  createCommandEncoder:()=>({
    beginComputePass:()=>({ setPipeline(){}, setBindGroup(){}, dispatchWorkgroups(){}, end(){} }),
    beginRenderPass:()=>({ setPipeline(){}, setBindGroup(){}, draw(){}, end(){} }),
    copyBufferToBuffer(){}, finish:()=>({}) }),
  queue:{ submit(){}, onSubmittedWorkDone:async()=>{},
    writeBuffer(b, _o, data){
      if (b.label.endsWith("-inputs")) written.push(new DataView(data).getInt32(field.offset, true));
    } },
  destroy(){},
};
Object.defineProperty(globalThis, "navigator",
  { value:{ gpu:{ requestAdapter:async()=>({ requestDevice:async()=>device, limits:{} }),
    getPreferredCanvasFormat:()=>"bgra8unorm" } }, configurable:true });

let rafCb = null;
let stale = null;
globalThis.requestAnimationFrame = (cb) => { rafCb = cb; return 1; };
globalThis.cancelAnimationFrame = () => { stale = rafCb; rafCb = null; };
const ctx = { configure(){}, getCurrentTexture:()=>({ createView:()=>({}) }) };
const canvas = { width:0, height:0, getContext:()=>ctx,
  getBoundingClientRect:()=>({ left:0, top:0, width:512, height:512 }),
  addEventListener(){}, removeEventListener(){} };

const handle = await mount(canvas, manifest, {});
let ts = 0;
const runFrames = (n) => {
  for (let f = 0; f < n; f++) { const cb = rafCb; rafCb = null; if (cb) cb(ts); ts += 16; }
};
runFrames(4);
handle.pause();
ts += 1000;
if (stale) stale(ts);
handle.resume();
runFrames(6);
handle.stop();
const mounted = written;
written = [];
await runHeadless(manifest, { frames: 5 });
console.log(JSON.stringify({ mounted, headless: written }));
"#;

/// `frame.index` counts frames on the web: a mounted demo hands its kernels 0
/// on the first frame and one more on each frame after it. A pause holds the
/// count the way it holds `frame.time`, so the frame after `resume()` continues
/// from the frame before `pause()`. `runHeadless` counts its frames the same
/// way.
#[test]
fn frame_index_counts_frames_in_mount_and_headless() {
    let Some(node) = resolve_runtime("MIRI_NODE", "node") else {
        eprintln!("skipping: no Node runtime found (set MIRI_NODE or install node)");
        return;
    };
    let bundle = build_bundle(FRAME_INDEX);
    let driver = bundle.join("frame-index-stub-driver.mjs");
    fs::write(&driver, FRAME_INDEX_STUB_DRIVER).expect("write frame index stub driver");
    let manifest = manifest_path(&bundle);

    let output = Command::new(&node)
        .arg(&driver)
        .arg(&manifest)
        .output()
        .expect("run node frame index stub driver");
    assert!(
        output.status.success(),
        "frame index stub driver must run:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let trace: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&output.stdout).trim())
            .expect("frame index stub driver must print JSON");
    let indices = |key: &str| -> Vec<i64> {
        trace[key]
            .as_array()
            .unwrap_or_else(|| panic!("`{key}` must be an array: {trace}"))
            .iter()
            .map(|v| v.as_i64().expect("an index is an integer"))
            .collect()
    };
    assert_eq!(
        indices("mounted"),
        (0..10).collect::<Vec<_>>(),
        "mount must count frames from 0, holding the count across a pause"
    );
    assert_eq!(
        indices("headless"),
        (0..5).collect::<Vec<_>>(),
        "runHeadless must count its frames from 0"
    );
}
