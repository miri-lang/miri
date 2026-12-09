// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A queue keeps insertion order whatever mix of enqueues and dequeues built
//! it: a dequeue, a peek, an index and a loop all see the oldest element
//! first, and an index outside the queue stops the program, naming the
//! queue's own length.

use super::utils::*;

#[test]
fn test_queue_keeps_fifo_order_across_interleaved_enqueues_and_dequeues() {
    assert_heap_guard_output(
        r#"
use system.collections.queue

fn main()
    let q = Queue<int>()
    q.enqueue(1)
    q.enqueue(2)
    q.enqueue(3)
    let a = q.dequeue() ?? 0
    q.enqueue(4)
    q.enqueue(5)
    let b = q.dequeue() ?? 0
    let c = q.dequeue() ?? 0
    q.enqueue(6)
    let d = q.dequeue() ?? 0
    let e = q.dequeue() ?? 0
    let f = q.dequeue() ?? 0
    let g = q.dequeue() ?? 0
    println(f"{a} {b} {c} {d} {e} {f} {g} {q.length()}")
"#,
        "1 2 3 4 5 6 0 0",
    );
}

#[test]
fn test_queue_peek_index_and_loop_see_the_oldest_element_first_after_a_dequeue() {
    assert_heap_guard_output(
        r#"
use system.collections.queue

fn main()
    let q = Queue<int>()
    q.enqueue(1)
    q.enqueue(2)
    q.enqueue(3)
    let gone = q.dequeue() ?? 0
    q.enqueue(4)
    q.enqueue(5)
    var walked = ""
    for x in q
        walked = walked + f"{x}"
    let front = q.peek() ?? 0
    println(f"{gone} {front} {q.element_at(0)} {q.element_at(1)} {q.element_at(3)} {walked} {q.length()}")
    println(f"{q.first() ?? 0} {q.last() ?? 0} {q.contains(4)} {q.contains(1)} {q.sum() ?? 0}")
"#,
        "1 2 2 3 5 2345 4\n2 5 true false 14",
    );
}

#[test]
fn test_queue_peek_on_a_queue_only_enqueued_to_sees_the_first_enqueued() {
    assert_heap_guard_output(
        r#"
use system.collections.queue

fn main()
    let q = Queue<int>()
    let empty = q.peek() ?? -1
    q.enqueue(7)
    q.enqueue(8)
    println(f"{empty} {q.peek() ?? 0} {q.length()}")
"#,
        "-1 7 2",
    );
}

const SPLIT_QUEUE: &str = r#"
use system.collections.queue

fn main()
    let q = Queue<int>()
    q.enqueue(1)
    q.enqueue(2)
    q.enqueue(3)
    let gone = q.dequeue() ?? 0
    q.enqueue(4)
    q.enqueue(5)
    let at = INDEX
    println(f"{q.element_at(at)}")
"#;

#[test]
fn test_queue_index_past_the_end_names_the_queue_length() {
    assert_runtime_error(
        &SPLIT_QUEUE.replace("INDEX", "4"),
        "the len is 4 but the index is 4",
    );
}

#[test]
fn test_queue_negative_index_names_the_queue_length() {
    assert_runtime_error(
        &SPLIT_QUEUE.replace("INDEX", "-1"),
        "the len is 4 but the index is -1",
    );
}

#[test]
fn test_queue_moves_strings_through_without_leaking() {
    assert_heap_guard_output(
        r#"
use system.collections.queue

fn main()
    let q = Queue<String>()
    var i = 0
    while i < 6
        q.enqueue(f"s{i}")
        if i % 2 == 1
            let out = q.dequeue() ?? "-"
            print(f"{out} ")
        i += 1
    while q.length() > 0
        let out = q.dequeue() ?? "-"
        print(f"{out} ")
    println("")
"#,
        "s0 s1 s2 s3 s4 s5",
    );
}

#[test]
fn test_queue_of_resources_runs_each_drop_hook_once() {
    assert_heap_guard_output(
        r#"
use system.collections.queue

class Ticket
    var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"drop {self.id}")

fn main()
    let q = Queue<Ticket>()
    q.enqueue(Ticket(1))
    q.enqueue(Ticket(2))
    match q.dequeue()
        Some(t): println(f"took {t.id}")
        None: println("none")
    q.enqueue(Ticket(3))
    println(f"left {q.length()}")
    while q.length() > 0
        match q.dequeue()
            Some(t): println(f"took {t.id}")
            None: println("none")
    println(f"empty {q.length()}")
"#,
        "took 1\ndrop 1\nleft 2\ntook 2\ndrop 2\ntook 3\ndrop 3\nempty 0",
    );
}
