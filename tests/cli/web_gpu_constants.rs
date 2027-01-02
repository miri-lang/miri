// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A constant whose value is known when the program is checked reads as that
//! value wherever `miri build --target web-gpu` needs a number fixed when the
//! bundle is built: the length of a sized buffer, the count of a `gpu frame`
//! repeat, and the bound of a parallel loop. It does so whichever file
//! declares it and however it is computed from other constants.

use crate::utils::miri_cmd;
use serde_json::Value;
use std::path::PathBuf;
use tempfile::TempDir;

/// A finished `web-gpu` build of `main.mi` beside the modules it imports.
struct WebBuild {
    _dir: TempDir,
    bundle_dir: PathBuf,
    output: std::process::Output,
}

impl WebBuild {
    fn stderr(&self) -> String {
        String::from_utf8_lossy(&self.output.stderr).into_owned()
    }

    fn manifest(&self) -> Value {
        assert!(
            self.output.status.success(),
            "web-gpu build failed:\n{}",
            self.stderr()
        );
        let text = std::fs::read_to_string(self.bundle_dir.join("bundle.json"))
            .unwrap_or_else(|err| panic!("read manifest: {err}"));
        serde_json::from_str(&text).unwrap_or_else(|err| panic!("parse manifest: {err}"))
    }
}

/// Builds `main` for the web, with each `(module, source)` of `modules`
/// written beside it as `<module>.mi`.
fn build_web(main: &str, modules: &[(&str, &str)]) -> WebBuild {
    let dir = tempfile::tempdir().unwrap_or_else(|err| panic!("temp dir: {err}"));
    for (module, source) in modules {
        std::fs::write(dir.path().join(format!("{module}.mi")), source)
            .unwrap_or_else(|err| panic!("write module {module}: {err}"));
    }
    let main_path = dir.path().join("main.mi");
    std::fs::write(&main_path, main).unwrap_or_else(|err| panic!("write main: {err}"));
    let bundle_dir = dir.path().join("bundle");
    let output = miri_cmd()
        .arg("build")
        .arg(&main_path)
        .args(["--target", "web-gpu", "--out"])
        .arg(&bundle_dir)
        .output()
        .unwrap_or_else(|err| panic!("spawn miri: {err}"));
    WebBuild {
        _dir: dir,
        bundle_dir,
        output,
    }
}

fn buffer<'m>(manifest: &'m Value, name: &str) -> &'m Value {
    manifest["buffers"]
        .as_array()
        .unwrap_or_else(|| panic!("manifest.buffers must be an array: {manifest}"))
        .iter()
        .find(|buffer| buffer["name"] == name)
        .unwrap_or_else(|| panic!("no buffer {name:?} in {manifest}"))
}

fn buffer_length(manifest: &Value, name: &str) -> Option<u64> {
    buffer(manifest, name)["length"].as_u64()
}

fn frame_passes(manifest: &Value) -> &Vec<Value> {
    manifest["framePasses"]
        .as_array()
        .unwrap_or_else(|| panic!("manifest.framePasses must be an array: {manifest}"))
}

const SIZES_MODULE: &str = "const SIZE = 64\n";

#[test]
fn web_gpu_sizes_a_buffer_by_a_constant_another_file_declares() {
    let build = build_web(
        r#"use system.collections.array
use local.sizes

gpu var data = Array<f32, SIZE>()

forall i in 0..64
    data[i] = 1.0
"#,
        &[("sizes", SIZES_MODULE)],
    );
    assert_eq!(buffer_length(&build.manifest(), "data"), Some(64));
}

#[test]
fn web_gpu_sizes_a_buffer_by_a_constant_naming_one_another_file_declares() {
    let build = build_web(
        r#"use system.collections.array
use local.sizes

const LOCAL = SIZE
gpu var data = Array<f32, LOCAL>()

forall i in 0..64
    data[i] = 1.0
"#,
        &[("sizes", SIZES_MODULE)],
    );
    assert_eq!(buffer_length(&build.manifest(), "data"), Some(64));
}

#[test]
fn web_gpu_repeats_frame_passes_as_often_as_a_constant_says() {
    let build = build_web(
        r#"use system.collections.array

const ROUNDS = 8
gpu var a = Array<f32, 16>()
gpu var b = Array<f32, 16>()

gpu frame
    for _round in 0..ROUNDS
        forall i in 0..16
            b[i] = a[i] + 1.0
"#,
        &[],
    );
    assert_eq!(frame_passes(&build.manifest()).len(), 8);
}

#[test]
fn web_gpu_repeats_frame_passes_as_often_as_a_constant_another_file_declares() {
    let build = build_web(
        r#"use system.collections.array
use local.rounds

gpu var a = Array<f32, 16>()
gpu var b = Array<f32, 16>()

gpu frame
    for _round in 2..ROUNDS
        forall i in 0..16
            b[i] = a[i] + 1.0
"#,
        &[("rounds", "const ROUNDS = 5\n")],
    );
    assert_eq!(frame_passes(&build.manifest()).len(), 3);
}

#[test]
fn web_gpu_refuses_a_frame_repeat_bound_known_only_at_run_time() {
    let build = build_web(
        r#"use system.collections.array

gpu var a = Array<f32, 16>()
gpu var b = Array<f32, 16>()

fn rounds() int
    return 8

let count = rounds()

gpu frame
    for _round in 0..count
        forall i in 0..16
            b[i] = a[i] + 1.0
"#,
        &[],
    );
    assert!(!build.output.status.success(), "the build must be refused");
    let stderr = build.stderr();
    for needle in [
        "MER_TAR_005",
        "known when the program is checked",
        "an integer literal or an integer `const`",
    ] {
        assert!(
            stderr.contains(needle),
            "stderr must contain {needle:?}; got:\n{stderr}"
        );
    }
}

/// A buffer's size is a compile-time value on every target, and a `let` is
/// never one: the web build refuses it as the native build does.
#[test]
fn web_gpu_refuses_a_buffer_sized_by_a_let() {
    let build = build_web(
        r#"use system.collections.array

let n = 4
gpu var data = Array<f32, n>()

forall i in 0..4
    data[i] = 1.0
"#,
        &[],
    );
    assert!(!build.output.status.success(), "the build must be refused");
    let stderr = build.stderr();
    for needle in [
        "MER_TYP_076",
        "`n` is not a compile-time constant",
        "declare `n` with `const` instead of `let`",
    ] {
        assert!(
            stderr.contains(needle),
            "stderr must contain {needle:?}; got:\n{stderr}"
        );
    }
}

#[test]
fn web_gpu_bounds_a_frame_pass_by_a_product_of_constants() {
    let build = build_web(
        r#"use system.collections.array

const ARCS = 16
const STRANDS = 32
gpu var a = Array<f32, 512>()
gpu var b = Array<f32, 512>()

gpu frame
    forall strand in 0..ARCS * STRANDS
        b[strand] = a[strand] + 1.0
"#,
        &[],
    );
    let manifest = build.manifest();
    let passes = frame_passes(&manifest);
    assert_eq!(passes.len(), 1);
    assert_eq!(
        passes[0]["workgroups"][0].as_u64(),
        Some(2),
        "a 512-thread pass dispatches ceil(512 / 256) = 2 workgroups: {manifest}"
    );
}

/// A constant naming one declared `float` is a `float` in a bundle too: an
/// `f32` buffer refuses it, where a constant folded from numbers written in
/// the source takes the width of the buffer's element.
#[test]
fn web_gpu_stores_a_constant_at_the_width_it_was_declared_with() {
    let program = |declarations: &str| {
        format!(
            "use system.collections.array

{declarations}
gpu var data = Array<f32, 16>()

forall i in 0..16
    data[i] = SCALE
"
        )
    };
    let declared = build_web(&program("const WIDE float = 0.1\nconst SCALE = WIDE"), &[]);
    assert!(
        !declared.output.status.success(),
        "the build must be refused"
    );
    let stderr = declared.stderr();
    for needle in ["MER_TYP_002", "cannot assign float to f32"] {
        assert!(
            stderr.contains(needle),
            "stderr must contain {needle:?}; got:\n{stderr}"
        );
    }
    let written = build_web(&program("const TENTH = 0.1\nconst SCALE = TENTH"), &[]);
    assert_eq!(buffer_length(&written.manifest(), "data"), Some(16));
}

/// A bundle's fixed numbers are the same whatever order the constants they
/// are computed from are written in, and wherever they stand beside the code
/// reading them.
#[test]
fn web_gpu_reads_a_chain_of_constants_in_every_order() {
    let chain = [
        "const SIZE = SIDE * 2",
        "const SIDE = ROUNDS + 4",
        "const ROUNDS = 4",
    ];
    let code = "
gpu var a = Array<f32, SIZE>()
gpu var b = Array<f32, SIZE>()
gpu var steps = [ROUNDS, SIDE]

gpu frame
    for _round in 0..ROUNDS
        forall i in 0..SIZE
            b[i] = a[i] + (steps[0] as f32)
";
    for order in [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ] {
        let constants = order.map(|at| chain[at]).join("\n");
        for program in [
            format!("use system.collections.array\n{code}\n{constants}\n"),
            format!("use system.collections.array\n\n{constants}\n{code}"),
        ] {
            let manifest = build_web(&program, &[]).manifest();
            assert_eq!(buffer_length(&manifest, "a"), Some(16), "{program}");
            assert_eq!(frame_passes(&manifest).len(), 4, "{program}");
            assert_eq!(
                buffer(&manifest, "steps")["initialData"],
                serde_json::json!([4, 8]),
                "{program}"
            );
        }
    }
}
