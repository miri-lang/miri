// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Tests for the rule that every device handle activation a body opens is
//! released exactly once on every path that returns, and never read after.
//!
//! The fixture is a `main` declaring one `gpu` binding, launching on it and
//! reading it back, taken through the readback pass and the release
//! placement. Each mutation breaks the account in one way and is refused; the
//! placed releases verify clean.

use crate::mir::utils::lower_named;
use miri::mir::block::{BasicBlock, BasicBlockData};
use miri::mir::verify::{verify_device_releases, VerificationViolation};
use miri::mir::{Body, Terminator, TerminatorKind};

const SOURCE: &str = "
use system.io

fn main()
    gpu var data = [0, 0, 0, 0]
    gpu forall i in 0..4
        data[i] = i
    let host = data
    println(f'{host[3]}')
";

fn lowered_with_readbacks() -> Body {
    let mut body = lower_named(SOURCE, "main", false);
    miri::mir::residency::insert_readbacks(&mut body);
    body
}

fn with_releases_placed() -> Body {
    let mut body = lowered_with_readbacks();
    miri::mir::residency::place_device_releases(&mut body);
    body
}

fn is_release(terminator: &Terminator) -> bool {
    matches!(&terminator.kind, TerminatorKind::Call { func, .. }
        if func.called_runtime_name() == Some("miri_gpu_release"))
}

fn release_blocks(body: &Body) -> Vec<usize> {
    (0..body.basic_blocks.len())
        .filter(|&bb| {
            body.basic_blocks[bb]
                .terminator
                .as_ref()
                .is_some_and(is_release)
        })
        .collect()
}

fn launch_block(body: &Body) -> usize {
    (0..body.basic_blocks.len())
        .find(|&bb| {
            matches!(
                body.basic_blocks[bb].terminator.as_ref().map(|t| &t.kind),
                Some(TerminatorKind::GpuLaunch { .. })
            )
        })
        .expect("the fixture launches")
}

/// Route every edge into `target` through a new block ending in a copy of
/// `release`.
fn release_before(body: &mut Body, target: usize, release: &Terminator) {
    let mut moved = release.clone();
    if let TerminatorKind::Call { target: next, .. } = &mut moved.kind {
        *next = Some(BasicBlock(target));
    }
    body.basic_blocks.push(BasicBlockData::new(Some(moved)));
    let inserted = BasicBlock(body.basic_blocks.len() - 1);
    for bb in 0..inserted.0 {
        if let Some(terminator) = body.basic_blocks[bb].terminator.as_mut() {
            terminator.replace_successor(BasicBlock(target), inserted);
        }
    }
}

fn messages(violations: &[VerificationViolation]) -> String {
    violations
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("; ")
}

fn assert_refused(body: &Body, wanted: &str) {
    let violations = verify_device_releases(body);
    assert!(
        violations.iter().any(|v| v.message.contains(wanted)),
        "expected a finding containing `{wanted}`, got: [{}]",
        messages(&violations)
    );
}

#[test]
fn the_placed_releases_verify_clean() {
    let body = with_releases_placed();
    assert_eq!(release_blocks(&body).len(), 1, "one release of one buffer");
    let violations = verify_device_releases(&body);
    assert!(violations.is_empty(), "got: {}", messages(&violations));
}

#[test]
fn a_body_that_never_releases_leaves_its_activation_open() {
    assert_refused(
        &lowered_with_readbacks(),
        "still open when the body returns",
    );
}

#[test]
fn a_second_release_is_refused() {
    let mut body = with_releases_placed();
    let release_bb = release_blocks(&body)[0];
    let release = body.basic_blocks[release_bb]
        .terminator
        .clone()
        .expect("a release block ends in its call");
    let after = release.successors()[0].0;
    release_before(&mut body, after, &release);
    assert_refused(&body, "released where its activation is not open");
}

#[test]
fn a_launch_after_the_release_is_refused() {
    let mut body = with_releases_placed();
    let release_bb = release_blocks(&body)[0];
    let release = body.basic_blocks[release_bb]
        .terminator
        .clone()
        .expect("a release block ends in its call");
    let launch = launch_block(&body);
    release_before(&mut body, launch, &release);
    assert_refused(&body, "whose activation is not open on every path");
}
