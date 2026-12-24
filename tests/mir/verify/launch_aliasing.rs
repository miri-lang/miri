// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Tests for the rule that a launch never hands a kernel one buffer twice when
//! either capture is writable.
//!
//! The fixture is a `main` whose kernel writes one `gpu` binding and reads
//! another. Each mutation rewrites the launch's captures to name one buffer
//! twice and is refused when either capture is writable; the launch as lowered,
//! and one buffer read twice, verify clean.

use crate::mir::utils::lower_named;
use miri::mir::body::DeviceHandleId;
use miri::mir::place::PlaceElem;
use miri::mir::verify::{verify_launch_aliasing, VerificationViolation};
use miri::mir::{Body, GpuLaunchArgs, Operand, Place, TerminatorKind};

const SOURCE: &str = "
fn main()
    gpu var a = [0, 0, 0, 0]
    gpu var b = [1, 2, 3, 4]
    gpu forall i in 0..4
        a[i] = b[i]
";

fn lowered() -> Body {
    lower_named(SOURCE, "main", false)
}

fn launch_args_mut(body: &mut Body) -> &mut GpuLaunchArgs {
    body.basic_blocks
        .iter_mut()
        .filter_map(|block| block.terminator.as_mut())
        .find_map(|terminator| match &mut terminator.kind {
            TerminatorKind::GpuLaunch { launch_args, .. } => Some(launch_args),
            _ => None,
        })
        .expect("the fixture launches")
}

/// The writable capture of the launch: its place and its handle.
fn written_capture(body: &mut Body) -> (Place, Option<DeviceHandleId>) {
    let args = launch_args_mut(body);
    let position = args
        .arg_read_only()
        .iter()
        .position(|read_only| !read_only)
        .expect("the kernel writes a capture");
    let place = args.args()[position]
        .place()
        .cloned()
        .expect("a capture is a place");
    (place, args.arg_handles()[position])
}

/// Replace the launch's captures with `captures`: place, handle, read-only.
fn recapture(body: &mut Body, captures: Vec<(Place, Option<DeviceHandleId>, bool)>) {
    let args = launch_args_mut(body);
    let narrow = vec![args.arg_int_narrow()[0]; captures.len()];
    let (operands, (handles, read_only)): (Vec<_>, (Vec<_>, Vec<_>)) = captures
        .into_iter()
        .map(|(place, handle, read_only)| (Operand::Copy(place), (handle, read_only)))
        .unzip();
    *args = GpuLaunchArgs::new(operands, handles, read_only, narrow).expect("equal lengths");
}

fn messages(violations: &[VerificationViolation]) -> String {
    violations
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("; ")
}

#[test]
fn a_launch_over_two_buffers_verifies_clean() {
    let violations = verify_launch_aliasing(&lowered());
    assert!(violations.is_empty(), "got: {}", messages(&violations));
}

#[test]
fn one_device_buffer_captured_twice_with_one_writable_is_refused() {
    let mut body = lowered();
    let (place, handle) = written_capture(&mut body);
    assert!(
        handle.is_some(),
        "a gpu binding's capture carries its handle"
    );
    recapture(
        &mut body,
        vec![(place.clone(), handle, false), (place, handle, true)],
    );
    let violations = verify_launch_aliasing(&body);
    assert_eq!(violations.len(), 1, "got: {}", messages(&violations));
    assert!(violations[0].message.contains("captures one buffer twice"));
}

#[test]
fn one_device_handle_under_two_places_with_one_writable_is_refused() {
    let mut body = lowered();
    let (place, handle) = written_capture(&mut body);
    let other = Place::new(miri::mir::Local(place.local.0 + 1));
    recapture(
        &mut body,
        vec![(place, handle, false), (other, handle, true)],
    );
    let violations = verify_launch_aliasing(&body);
    assert_eq!(violations.len(), 1, "got: {}", messages(&violations));
}

#[test]
fn one_device_buffer_read_twice_verifies_clean() {
    let mut body = lowered();
    let (place, handle) = written_capture(&mut body);
    recapture(
        &mut body,
        vec![(place.clone(), handle, true), (place, handle, true)],
    );
    let violations = verify_launch_aliasing(&body);
    assert!(violations.is_empty(), "got: {}", messages(&violations));
}

#[test]
fn two_views_of_one_host_value_with_one_writable_are_refused() {
    let mut body = lowered();
    let (place, _) = written_capture(&mut body);
    let mut view = place.clone();
    view.projection.push(PlaceElem::index(place.local));
    recapture(&mut body, vec![(place, None, false), (view, None, true)]);
    let violations = verify_launch_aliasing(&body);
    assert_eq!(violations.len(), 1, "got: {}", messages(&violations));
    assert!(violations[0].message.contains("two views of one buffer"));
}
