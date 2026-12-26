// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The reference interpreter reaches the runtime library through a
//! trampoline compiled for each entry point's declared signature: the
//! library loaded as a dynamic library, the call made as compiled code makes
//! it.

use std::path::PathBuf;

use miri::ast::common::RuntimeKind;
use miri::ast::types::{Type, TypeKind};
use miri::codegen::cranelift::runtime_shim::RuntimeShim;
use miri::mir::interpret::RuntimeCalls;
use miri::pipeline::runtime_dynamic_library;

/// The core runtime built as the dynamic library the interpreter loads, by
/// `make runtimes`, found where the compiler finds it.
fn runtime_library() -> PathBuf {
    runtime_dynamic_library(&RuntimeKind::Core).expect("the core runtime is built")
}

fn int() -> Type {
    Type::new(TypeKind::Int, Default::default())
}

/// The runtime's own mixing step, spelled out.
fn expected_combine(seed: i64, value: i64) -> i64 {
    let mixed = (value as u64)
        .wrapping_mul(0x9e37_79b9_7f4a_7c15)
        .rotate_left(31);
    ((seed as u64 ^ mixed).wrapping_mul(0x0000_0100_0000_01b3)) as i64
}

#[test]
fn a_runtime_entry_point_is_called_through_its_declared_signature() {
    let mut shim = RuntimeShim::load(&runtime_library()).expect("the runtime library loads");
    for (seed, value) in [(0i64, 1i64), (7, -3), (i64::MAX, i64::MIN)] {
        let result = shim
            .call(
                "miri_rt_hash_combine",
                &[(seed as u64, &int()), (value as u64, &int())],
                &int(),
            )
            .expect("the call is made")
            .expect("the entry point returns a word");
        assert_eq!(
            result as i64,
            expected_combine(seed, value),
            "({seed}, {value})"
        );
    }
}

#[test]
fn a_call_of_an_entry_point_the_library_does_not_export_is_refused() {
    let mut shim = RuntimeShim::load(&runtime_library()).expect("the runtime library loads");
    let error = shim
        .call("miri_rt_nothing", &[], &int())
        .expect_err("an entry point no library exports");
    assert!(error.contains("exports no `miri_rt_nothing`"), "{error}");
}
