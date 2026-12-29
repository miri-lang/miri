// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! What each kernel's WGSL module in a web bundle holds: its entry point and
//! what that entry point reaches, and nothing another kernel alone needs.

use super::bundle_validation::{build_bundle_in_mode, read_manifest, validate_wgsl};
use std::fs;

/// Two frame passes: the first calls `far`, which reads a constant table and
/// calls the checked multiply and add; the second calls nothing.
const TWO_PASSES: &str = r#"
use system.gpu
use system.collections.array

const TABLE = [3, 1, 2, 0]

fn far(x int) int
    x * 7 + TABLE[x % 4]

gpu var a = Array<int, 1024>()
gpu var b = Array<int, 1024>()

gpu frame
    forall i in 0..1024
        a[i] = far(i)

    forall i in 0..1024
        b[i] = i
"#;

/// The WGSL of every frame pass of `manifest`, in pass order.
fn frame_pass_wgsl(manifest: &serde_json::Value) -> Vec<String> {
    let passes = manifest["framePasses"]
        .as_array()
        .expect("the program declares frame passes");
    (passes.iter())
        .map(|pass| pass["wgsl"].as_str().expect("wgsl is text").to_string())
        .collect()
}

#[test]
fn pass_module_leaves_out_functions_it_never_calls() {
    let manifest = read_manifest(&build_bundle_in_mode(TWO_PASSES, false));
    let wgsl = frame_pass_wgsl(&manifest);
    assert_eq!(wgsl.len(), 2, "expected two frame passes");
    let (calling, plain) = (&wgsl[0], &wgsl[1]);
    assert!(calling.contains("fn far("), "{calling}");
    assert!(calling.contains("const _table_0"), "{calling}");
    assert!(calling.contains("fn _checked_mul__i32("), "{calling}");
    for unreached in ["far", "_table_", "_checked_mul", "_checked_add"] {
        assert!(
            !plain.contains(unreached),
            "the second pass never reaches `{unreached}`, yet its module holds it:\n{plain}"
        );
    }
    validate_wgsl(calling);
    validate_wgsl(plain);
}

#[test]
fn pass_module_keeps_functions_reached_through_another_function() {
    let source = r#"
use system.gpu
use system.collections.array

const STEPS = [1, 2, 3, 4]

fn inner(x int) int
    x + STEPS[x % 4]

fn outer(x int) int
    inner(x) * 2

fn unused(x int) int
    x - 1

gpu var a = Array<int, 256>()
gpu var b = Array<int, 256>()

gpu frame
    forall i in 0..256
        a[i] = outer(i)

    forall i in 0..256
        b[i] = unused(i)
"#;
    let manifest = read_manifest(&build_bundle_in_mode(source, false));
    let wgsl = frame_pass_wgsl(&manifest);
    assert_eq!(wgsl.len(), 2, "expected two frame passes");
    let (nested, single) = (&wgsl[0], &wgsl[1]);
    assert!(nested.contains("fn outer("), "{nested}");
    assert!(nested.contains("fn inner("), "{nested}");
    assert!(nested.contains("const _table_0"), "{nested}");
    assert!(!nested.contains("fn unused("), "{nested}");
    assert!(single.contains("fn unused("), "{single}");
    for unreached in ["fn outer(", "fn inner(", "_table_"] {
        assert!(!single.contains(unreached), "{single}");
    }
    validate_wgsl(nested);
    validate_wgsl(single);
}

#[test]
fn release_manifest_is_compact_and_carries_no_source_map() {
    let bundle_dir = build_bundle_in_mode(TWO_PASSES, true);
    let name = (bundle_dir.file_name())
        .and_then(|name| name.to_str())
        .expect("the bundle directory has a name");
    let text = fs::read_to_string(bundle_dir.join(format!("{name}.json")))
        .expect("the bundle holds its manifest");
    assert!(
        !text.contains("\n  "),
        "a release manifest is written without indentation"
    );
    assert!(
        !text.contains("\"sourceMap\""),
        "a release manifest leaves out the source map no driver reads"
    );
    let manifest = read_manifest(&bundle_dir);
    assert_eq!(frame_pass_wgsl(&manifest).len(), 2, "{text}");
}

#[test]
fn debug_manifest_keeps_the_source_map() {
    let manifest = read_manifest(&build_bundle_in_mode(TWO_PASSES, false));
    let passes = manifest["framePasses"]
        .as_array()
        .expect("the program declares frame passes");
    for pass in passes {
        let entries = pass["sourceMap"].as_array();
        assert!(
            entries.is_some_and(|entries| !entries.is_empty()),
            "a debug manifest maps each pass back to its source: {pass}"
        );
    }
}
