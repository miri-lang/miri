// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Checks of the GPU availability gate in `device`: how a value assertion
//! resolves with and without an adapter, and how the two capability probes
//! relate.

use super::device::{decide_value_check, gpu_float_available, gpu_int64_available, ValueCheck};

#[test]
fn value_check_asserts_when_adapter_available() {
    assert_eq!(decide_value_check(true, false), ValueCheck::Assert);
    assert_eq!(decide_value_check(true, true), ValueCheck::Assert);
}

#[test]
fn value_check_skips_without_adapter_when_suite_inactive() {
    assert_eq!(decide_value_check(false, false), ValueCheck::Skip);
}

#[test]
fn value_check_is_harness_break_without_adapter_under_value_suite() {
    assert_eq!(decide_value_check(false, true), ValueCheck::HarnessBreak);
}

/// An adapter that supports `SHADER_INT64` always supports f32, so the int64
/// probe can never be true while the float probe is false. This invariant holds
/// on every machine: with no adapter both are false (vacuously true); with an
/// int64-capable adapter the float baseline must also hold.
#[test]
fn int64_availability_implies_float_availability() {
    assert!(!gpu_int64_available() || gpu_float_available());
}
