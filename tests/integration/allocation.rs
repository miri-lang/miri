// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use super::utils::*;
use crate::utils::miri_run_with_env_multiple;

#[test]
fn test_class_instance_allocation() {
    let code = r#"
class Point
    var x i32
    var y i32

fn main():
    let p = Point(x: 10, y: 20)
    println("class created")
"#;
    // Class instances are allocated inline (not RC tracked via the RC module).
    // The Point(x: 10, y: 20) constructor allocates the struct via miri_rt_block_alloc,
    // which codegen tracks via miri_rt_class_alloc_track, incrementing the inline counter once.
    // The println call uses string literals which are compile-time constants and allocate nothing.
    assert_allocation_count(code, 1);
}

#[test]
fn test_string_allocations() {
    let code = r#"
fn main():
    let s = "hello world"
    println(f"String: {s}")
"#;
    // The formatted string "String: hello world" is short enough to keep its
    // bytes in the same RC block as its header, so building it is one
    // alloc_with_rc (rc=1) and no raw data buffer. The string literal
    // "hello world" is compile-time constant and allocates nothing.
    assert_allocation_count(code, 1);
}

#[test]
fn test_alloc_count_disabled() {
    let code = r#"
class Point
    var x i32
    var y i32

fn main():
    let p = Point(x: 5, y: 10)
    println("test")
"#;
    // When MIRI_ALLOC_COUNT is not set, ensure:
    // 1. The program runs successfully
    // 2. No MIRI_ALLOC_COUNT line appears in stderr
    // 3. Leak check behavior is unchanged
    assert_allocation_count_disabled(code);
}

#[test]
fn test_zero_allocation_program() {
    let code = r#"
fn main():
    println("hello")
"#;
    // A program that allocates nothing must still report MIRI_ALLOC_COUNT: 0
    assert_allocation_count(code, 0);
}

#[test]
fn test_list_buffer_growth() {
    // Single push should have minimal buffer allocations
    let single_push = r#"
use system.collections.list

fn main()
    var l = List<i32>()
    l.push(1)
"#;
    let single = parse_alloc_count_breakdown(single_push);

    // 64 pushes should trigger multiple reallocations, increasing buffer count
    let many_pushes = r#"
use system.collections.list

fn main()
    var l = List<i32>()
    var i i32 = 0
    while i < 64
        l.push(i)
        i += 1
"#;
    let many = parse_alloc_count_breakdown(many_pushes);

    assert!(
        many.buffers > single.buffers,
        "List growth should allocate more buffers: single={}, many={}",
        single.buffers,
        many.buffers
    );
}

#[test]
fn test_trap_1_instances_are_counted_with_every_checker_off() {
    let code = r#"
class Point
    var x int
    var name String

fn main()
    let tuple = (42, "test")
    let point = Point(x: tuple.0, name: tuple.1)
    println(point.name)
"#;
    // The block of a class instance is counted even with MIRI_LEAK_CHECK=0
    // and MIRI_HEAP_GUARD=0 (the "trap" being that it's only counted if
    // ensure_exit_handler_registered is called, which now happens at startup).
    // The tuple beside it is held in place and has no block.
    let breakdown = parse_alloc_count_breakdown_with_env(
        code,
        &[
            ("MIRI_ALLOC_COUNT", "1"),
            ("MIRI_LEAK_CHECK", "0"),
            ("MIRI_HEAP_GUARD", "0"),
        ],
    );

    assert_eq!(breakdown.inline, 1);
}

/// The leak is a cycle of two nodes, each holding a list: reference counting
/// cannot free the cycle, so the lists' counted blocks stay live and the leak
/// check's balance is non-zero at exit. The heap guard is held off, whatever
/// the suite runs under: on a leak it writes its own report and exits before
/// the count and the leak counter's report are written.
#[test]
fn test_trap_2_both_count_and_leak_reported() {
    let code = r#"
use system.collections.list

class Node
    public var items [int]
    public var peer Node?
    public fn init()
        self.items = List([1, 2, 3])
        self.peer = None

fn main():
    var a = Node()
    var b = Node()
    a.peer = Some(b)
    b.peer = Some(a)
    println("leaked")
"#;
    let result = miri_run_with_env_multiple(
        code,
        &[
            ("MIRI_ALLOC_COUNT", "1"),
            ("MIRI_LEAK_CHECK", "1"),
            ("MIRI_HEAP_GUARD", "0"),
        ],
    );

    // Should fail with both leak and count reported
    if result.success {
        panic!(
            "Expected program to detect a leak and fail, but it exited successfully:\n{}",
            result.output()
        );
    }

    let stderr = &result.stderr;

    // Both messages must appear
    if !stderr.contains("MIRI_ALLOC_COUNT:") {
        panic!(
            "Expected MIRI_ALLOC_COUNT line in stderr when both counters are on, but got:\n{}",
            result.output()
        );
    }

    if !stderr.contains("MIRI_LEAK_CHECK:") {
        panic!(
            "Expected MIRI_LEAK_CHECK leak message in stderr, but got:\n{}",
            result.output()
        );
    }
}

#[test]
fn test_alloc_count_total_equals_sum_of_parts() {
    let code = r#"
use system.collections.list

fn main():
    var l = List<i32>()
    l.push(1)
    l.push(2)
    l.push(3)
    println("list created")
"#;
    let breakdown = parse_alloc_count_breakdown(code);

    // Verify that total == rc + inline + buffers + raw
    let calculated_total = breakdown.rc + breakdown.inline + breakdown.buffers + breakdown.raw;

    // Re-parse to get the total from the actual output
    use crate::utils::miri_run_with_env_multiple;
    let result =
        miri_run_with_env_multiple(code, &[("MIRI_ALLOC_COUNT", "1"), ("MIRI_LEAK_CHECK", "1")]);
    let line = result
        .stderr
        .lines()
        .find(|line| line.starts_with("MIRI_ALLOC_COUNT:"))
        .unwrap_or_else(|| panic!("Expected MIRI_ALLOC_COUNT line in {}", result.stderr));

    // Parse the total from the line: "MIRI_ALLOC_COUNT: X allocation(s) ..."
    let parts: Vec<&str> = line.split_whitespace().collect();
    let reported_total: usize = parts
        .get(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| panic!("Failed to parse total from: {}", line));

    assert_eq!(
        reported_total, calculated_total,
        "Total allocation count {} does not equal sum of parts: rc={} + inline={} + buffers={} + raw={}",
        reported_total, breakdown.rc, breakdown.inline, breakdown.buffers, breakdown.raw
    );
}

/// A list holds its structs in its own buffer: a record costs the string it
/// names and nothing for itself, and reading or writing its members costs
/// nothing more.
#[test]
fn a_struct_in_a_list_costs_only_the_strings_it_holds() {
    let program = |records: usize| {
        format!(
            r#"
use system.collections.list

struct Record
    name String
    count int

fn main()
    var records = List<Record>()
    records.reserve({records})
    for i in 0..{records}
        records.push(Record(name: f"n{{i}}", count: i))
    var total = 0
    for i in 0..{records}
        records[i].count += 1
        total += records[i].count
    println(f"{{total > 0}}")
"#
        )
    };
    let counted = |records: usize| {
        let found = parse_alloc_count_breakdown(&program(records));
        found.rc + found.inline + found.buffers + found.raw
    };
    // The two programs differ in the number of records alone, and a name this
    // short is one allocation.
    assert_eq!(counted(110) - counted(10), 100);
}
