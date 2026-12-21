// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Two queues are equal when they hand out equal items in the same order,
//! however the items got there: a queue keeps them in two lists, and equal
//! queues may hold them split differently between the two.

use super::utils::*;

#[test]
fn queues_holding_the_same_items_split_differently_are_equal() {
    assert_runs_with_output(
        r#"
use system.collections.queue

fn main()
    var a = Queue<int>()
    a.enqueue(1)
    a.enqueue(2)
    a.enqueue(3)
    var b = Queue<int>()
    b.enqueue(0)
    b.enqueue(1)
    b.enqueue(2)
    b.dequeue()
    b.enqueue(3)
    println(f"{a == b} {a != b} {b == a}")
"#,
        "true false true",
    );
}

#[test]
fn queues_differing_in_order_length_or_an_item_are_unequal() {
    assert_runs_with_output(
        r#"
use system.collections.queue

fn queue_of(items List<int>) Queue<int>
    let q = Queue<int>()
    for x in items
        q.enqueue(x)
    return q

fn main()
    let base = queue_of(List([1, 2, 3]))
    println(f"{base == queue_of(List([3, 2, 1]))}")
    println(f"{base == queue_of(List([1, 2]))}")
    println(f"{base == queue_of(List([1, 2, 3, 4]))}")
    println(f"{base == queue_of(List([1, 9, 3]))}")
    println(f"{queue_of(List<int>()) == Queue<int>()}")
"#,
        "false\nfalse\nfalse\nfalse\ntrue",
    );
}

#[test]
fn equal_queues_hash_alike_and_a_set_holds_one_of_them() {
    assert_runs_with_output(
        r#"
use system.collections.queue
use system.collections.set

fn main()
    var a = Queue<String>()
    a.enqueue("x")
    a.enqueue("y")
    var b = Queue<String>()
    b.enqueue("w")
    b.enqueue("x")
    b.dequeue()
    b.enqueue("y")
    println(f"{a.hash() == b.hash()}")
    var seen = Set<Queue<String>>()
    seen.add(a)
    seen.add(b)
    println(f"{seen.length()} {seen.contains(b)}")
"#,
        "true\n1 true",
    );
}

#[test]
fn a_list_a_tuple_and_a_struct_holding_queues_compare_them_by_content() {
    assert_runs_with_output(
        r#"
use system.collections.queue

struct Inbox
    name String
    pending Queue<int>

fn queue_of(items List<int>) Queue<int>
    let q = Queue<int>()
    for x in items
        q.enqueue(x)
    return q

fn main()
    let split = queue_of(List([0, 1, 2]))
    split.dequeue()
    println(f"{List([queue_of(List([1, 2]))]) == List([split])}")
    println(f"{(1, queue_of(List([1, 2]))) == (1, split)}")
    let held = Inbox(name: "a", pending: split)
    let same = Inbox(name: "a", pending: queue_of(List([1, 2])))
    let reordered = Inbox(name: "a", pending: queue_of(List([2, 1])))
    println(f"{same == held}")
    println(f"{reordered == held}")
"#,
        "true\ntrue\ntrue\nfalse",
    );
}

#[test]
fn assert_eq_on_two_unequal_queues_shows_both_sides() {
    assert_runtime_error(
        r#"
use system.collections.queue
use system.testing

fn main()
    var a = Queue<int>()
    a.enqueue(0)
    a.enqueue(1)
    a.dequeue()
    a.enqueue(2)
    var b = Queue<int>()
    b.enqueue(1)
    b.enqueue(3)
    assert_eq(a, b)
"#,
        "expected Queue(front=List([]), back=List([1, 3])), got Queue(front=List([1]), back=List([2]))",
    );
}
