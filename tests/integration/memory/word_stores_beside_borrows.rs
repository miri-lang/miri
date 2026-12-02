// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A payload binding read out of a lent optional parameter borrows the
//! caller's value: it takes no reference of its own while it lives. A store
//! through a class field in its range that writes a word with no count
//! (`self.seen = x.val`) releases nothing and stores no reference, so it
//! leaves the borrow standing; a second holder for the call would be trapped
//! by `MIRI_HOOK_CHECK=1`. Every program here reads the exact order of the
//! hook's output.

use super::super::utils::*;

const NODE: &str = r#"
class Node
    var val int
    fn init(v int)
        self.val = v
    fn drop(self)
        println(f"drop {self.val}")
"#;

fn with_node(program: &str) -> String {
    format!("{NODE}\n{program}")
}

#[test]
fn a_method_storing_a_word_read_out_of_a_lent_payload_into_its_field_borrows_it() {
    assert_hook_check_output(
        &with_node(
            r#"
class Probe
    var seen int
    fn look(n Node?)
        if let Some(x) = n
            self.seen = x.val

fn main()
    if true
        var p = Probe(seen: 10)
        let a Node? = Node(1)
        p.look(a)
        println(f"looked {p.seen}")
    println("end")
"#,
        ),
        "looked 1\ndrop 1\nend",
    );
}

#[test]
fn an_init_storing_a_word_read_out_of_a_lent_payload_borrows_it() {
    assert_hook_check_output(
        &with_node(
            r#"
class Summary
    var v int
    fn init(n Node?)
        self.v = 0
        if let Some(x) = n
            self.v = x.val

fn main()
    if true
        let a Node? = Node(1)
        let s = Summary(a)
        println(f"summary {s.v}")
    println("end")
"#,
        ),
        "summary 1\ndrop 1\nend",
    );
}

#[test]
fn a_method_storing_words_into_its_fields_and_a_nested_struct_beside_a_payload_borrows_it() {
    assert_hook_check_output(
        &with_node(
            r#"
struct Stats
    looks int
    total int

class Probe
    var seen int
    var stats Stats
    fn note(n Node?)
        if let Some(x) = n
            self.seen = x.val
            self.stats.looks = self.stats.looks + 1
            self.stats.total = self.stats.total + x.val
            self.seen = self.seen + x.val

fn main()
    if true
        var p = Probe(seen: 0, stats: Stats(looks: 0, total: 0))
        let a Node? = Node(2)
        p.note(a)
        println(f"noted {p.seen} {p.stats.looks} {p.stats.total}")
    println("end")
"#,
        ),
        "noted 4 1 2\ndrop 2\nend",
    );
}

#[test]
fn a_method_storing_values_held_as_bytes_beside_a_payload_borrows_it() {
    assert_hook_check_output(
        &with_node(
            r#"
struct Stats
    looks int
    total int

class Probe
    var maybe int?
    var ratio float
    var hit bool
    var stats Stats
    fn note(n Node?)
        if let Some(x) = n
            self.maybe = x.val
            self.ratio = 0.5
            self.hit = x.val > 0
            self.stats = Stats(looks: 1, total: x.val)

fn main()
    if true
        var p = Probe(maybe: None, ratio: 0.0, hit: false, stats: Stats(looks: 0, total: 0))
        let a Node? = Node(3)
        p.note(a)
        println(f"noted {p.maybe ?? 0} {p.ratio} {p.hit} {p.stats.total}")
    println("end")
"#,
        ),
        "noted 3 0.5 true 3\ndrop 3\nend",
    );
}
