// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! An element of an atomic buffer is changed only by an atomic builtin, in
//! device code. A plain store — an assignment or a compound assignment —
//! reads the element and writes it back in two steps another thread can come
//! between, so `iv[k] = iv[k] + 1` loses increments. It is refused with the
//! builtin that makes the change in one step. Reading an element stays a
//! plain, atomic load.

use super::helpers::assert_gpu_wgsl_valid;
use crate::integration::utils::assert_refused_at;

/// A `forall` pass over an atomic buffer `iv` running `body`.
fn pass_over_atomics(body: &str) -> String {
    format!(
        "
use system.gpu
use system.gpu.atomic

fn main()
    gpu var iv = Array<Atomic<u32>, 4>()
    gpu var out = Array<u32, 1024>()
    gpu forall i in 0..1024
{body}"
    )
}

/// Asserts `source` is refused at the line containing `marker` with the
/// plain-store message for `iv`, and the help naming the atomic builtins.
fn assert_plain_store_refused(source: &str, marker: &str) {
    let diagnostic = assert_refused_at(source, "MER_TAR_005", marker);
    assert!(
        diagnostic
            .message
            .starts_with("plain store into 'iv[k]', an element of the atomic buffer 'iv'"),
        "{}",
        diagnostic.message
    );
    let help = diagnostic.help.unwrap_or_default();
    assert!(
        help.contains("'atomic_add(iv, k, 1)'") && help.contains("'atomic_exchange("),
        "{help}"
    );
}

#[test]
fn a_read_modify_write_of_an_atomic_element_is_refused() {
    let source = pass_over_atomics("        let k = i / 256\n        iv[k] = iv[k] + 1 as u32\n");
    assert_plain_store_refused(&source, "iv[k] = iv");
}

#[test]
fn a_plain_store_of_a_value_into_an_atomic_element_is_refused() {
    let source = pass_over_atomics("        let k = i / 256\n        iv[k] = 5 as u32\n");
    assert_plain_store_refused(&source, "iv[k] = 5");
}

#[test]
fn a_compound_assignment_to_an_atomic_element_is_refused() {
    let source = pass_over_atomics("        let k = i / 256\n        iv[k] += 1 as u32\n");
    assert_plain_store_refused(&source, "iv[k] +=");
}

#[test]
fn a_plain_store_into_an_atomic_element_in_a_match_arm_is_refused() {
    let body = "        let k = i / 256\n        match i\n            0: iv[k] = 5 as u32\n            _: out[i] = 1 as u32\n";
    assert_plain_store_refused(&pass_over_atomics(body), "0: iv[k]");
}

#[test]
fn a_plain_store_into_an_atomic_parameter_of_a_gpu_fn_is_refused() {
    let source = "
use system.gpu
use system.gpu.atomic
use system.collections.array

gpu fn bump(iv out Array<Atomic<u32>, 4>)
    let k = kernel.global_idx.x / 256
    iv[k] = 5 as u32

fn main()
    gpu var iv = Array<Atomic<u32>, 4>()
    bump(out iv).launch(Dim3(4, 1, 1), Dim3(256, 1, 1))
";
    assert_plain_store_refused(source, "iv[k] = 5");
}

/// A `gpu fn` with a `shared` array of atomic elements `iv` whose
/// workgroup runs `body`.
fn kernel_with_shared_atomics(body: &str) -> String {
    format!(
        "
use system.gpu
use system.gpu.atomic
use system.collections.array

gpu fn bump(dst out Array<u32, 4>)
    shared iv Array<Atomic<u32>, 4>
    let k = kernel.thread_idx.x
{body}    dst[k] = atomic_add(iv, k, 0 as u32)

fn main()
    gpu var dst = Array<u32, 4>()
    bump(out dst).launch(Dim3(1, 1, 1), Dim3(4, 1, 1))
"
    )
}

#[test]
fn a_plain_store_into_a_shared_atomic_element_is_refused() {
    let source = kernel_with_shared_atomics("    iv[k] = 5 as u32\n");
    assert_plain_store_refused(&source, "iv[k] = 5");
}

#[test]
fn a_compound_assignment_to_a_shared_atomic_element_is_refused() {
    let source = kernel_with_shared_atomics("    iv[k] += 1 as u32\n");
    assert_plain_store_refused(&source, "iv[k] +=");
}

#[test]
fn a_plain_store_into_a_shared_atomic_element_in_a_branch_is_refused() {
    let source = kernel_with_shared_atomics("    if k == 0\n        iv[k] = 5 as u32\n");
    assert_plain_store_refused(&source, "iv[k] = 5");
}

#[test]
fn a_plain_store_into_a_shared_atomic_array_declared_in_a_branch_is_refused() {
    let source = "
use system.gpu
use system.gpu.atomic
use system.collections.array

gpu fn bump(dst out Array<u32, 4>)
    let k = kernel.thread_idx.x
    if k < 4
        shared iv Array<Atomic<u32>, 4>
        iv[k] = 5 as u32
        dst[k] = atomic_add(iv, k, 0 as u32)

fn main()
    gpu var dst = Array<u32, 4>()
    bump(out dst).launch(Dim3(1, 1, 1), Dim3(4, 1, 1))
";
    assert_plain_store_refused(source, "iv[k] = 5");
}

#[test]
fn an_atomic_builtin_on_a_shared_atomic_element_is_accepted() {
    assert_gpu_wgsl_valid(&kernel_with_shared_atomics(
        "    atomic_exchange(iv, k, 5 as u32)\n",
    ));
}

#[test]
fn reading_an_atomic_element_into_a_plain_buffer_is_accepted() {
    assert_gpu_wgsl_valid(&pass_over_atomics(
        "        atomic_add(iv, i / 256, 1 as u32)\n        out[i] = iv[i / 256]\n",
    ));
}
