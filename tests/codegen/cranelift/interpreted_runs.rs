// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A compiled program's bodies run in the reference interpreter, its runtime
//! calls made into the real runtime library through the shim, and every
//! counted block it touches checked against the interpreter's shadow.

use std::path::PathBuf;

use miri::codegen::cranelift::runtime_shim::RuntimeShim;
use miri::mir::interpret::{Machine, Trap, Value, Width};
use miri::mir::text::{parse_program, print_program, ProgramTables};
use miri::pipeline::Pipeline;

/// The core runtime built as the dynamic library the interpreter loads, by
/// `make runtimes`.
fn runtime_library() -> PathBuf {
    let name = format!(
        "{}miri_runtime_core{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    );
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("src/runtime/core/target/release/interp")
        .join(name)
}

/// The result of running the body `entry` of the program `source` with
/// `args`, and how many blocks the run left allocated.
fn interpret(source: &str, entry: &str, args: Vec<Value>) -> (Result<Value, Trap>, usize) {
    let bodies = Pipeline::new()
        .get_mir_bodies_with_rc(source)
        .expect("the program compiles");
    let shim = RuntimeShim::load(&runtime_library()).expect("the runtime loads");
    let mut machine = Machine::new(&bodies, 100_000).with_runtime(Box::new(shim));
    let result = machine.run(entry, args);
    (result, machine.live_allocations())
}

fn int(value: i64) -> Value {
    Value::Int {
        bits: u128::from(value as u64),
        width: Width {
            bits: 64,
            signed: true,
        },
    }
}

/// The allocator every compiled body takes as its last argument: the
/// default one, as `main` hands it.
fn default_allocator() -> Value {
    int(0)
}

const MEASURED: &str = "
fn measured() int
    let joined = \"ab\" + \"cde\"
    joined.length()
";

#[test]
fn a_string_built_at_run_time_is_measured_and_released() {
    let (result, leaked) = interpret(MEASURED, "miri.measured", vec![default_allocator()]);
    assert_eq!(result, Ok(int(5)));
    assert_eq!(leaked, 0, "the joined string outlived the run");
}

#[test]
fn a_body_handed_too_few_arguments_is_refused() {
    let (Err(Trap::Fault { reason, .. }), _) = interpret(MEASURED, "miri.measured", vec![]) else {
        panic!("a body of one parameter ran with none");
    };
    assert!(
        reason.contains("handing 0 arguments to a body of 1 parameters"),
        "{reason}"
    );
}

#[test]
fn a_block_released_twice_traps_at_the_second_release() {
    let bodies = Pipeline::new()
        .get_mir_bodies_with_rc(MEASURED)
        .expect("the program compiles");
    let printed = print_program(&bodies).expect("the bodies print");
    let release = "    decref _2;\n";
    assert!(printed.contains(release), "{printed}");
    let released_twice = printed.replacen(release, &release.repeat(2), 1);
    let tables = ProgramTables {
        rc_classifier: bodies[0].1.rc_classifier.clone(),
        resource_types: bodies[0].1.resource_types.clone(),
    };
    let bodies = parse_program(&released_twice, &crate::mir::text::runtime, &tables)
        .expect("the edited bodies read back");
    let shim = RuntimeShim::load(&runtime_library()).expect("the runtime loads");
    let mut machine = Machine::new(&bodies, 100_000).with_runtime(Box::new(shim));
    let Err(Trap::Fault { reason, .. }) = machine.run("miri.measured", vec![default_allocator()])
    else {
        panic!("a second release of a freed string ran");
    };
    assert!(reason.contains("freed earlier"), "{reason}");
}

/// Each piece of a formatted string is appended onto the text built so far,
/// which the append takes over and may move: the block it hands back
/// replaces the one it took, or a shared one loses the reference it gave.
const DESCRIBED: &str = "
fn described() int
    let joined = \"ab\" + \"cd\"
    let unique = f\"{joined.length()} chars in {joined}\"
    let alias = joined
    let grown = f\"{alias}, again\"
    unique.length() + grown.length()
";

#[test]
fn an_append_that_takes_its_text_over_leaves_nothing_behind() {
    let (result, leaked) = interpret(DESCRIBED, "miri.described", vec![default_allocator()]);
    assert_eq!(result, Ok(int(15 + 11)));
    assert_eq!(leaked, 0, "a block the appends took over outlived the run");
}
