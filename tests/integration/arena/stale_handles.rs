// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A handle names one element of an arena for as long as that element is
//! there. Once it is removed the handle is stale, and every operation answers
//! for it instead of following it: `get` and `remove` answer `None`, `set` and
//! `update` answer `false` and write nothing, `contains` answers `false`. The
//! answer is the same after the slot it named holds another element.

use super::assert_prints_clean;

/// `show` prints an optional element, `none` when it is absent. Elements are
/// built at run time so each one is a counted string the leak check follows.
const SHOW: &str = r#"
use system.collections.arena

fn show(v String?) String
    match v
        Some(s): s
        None: "none"

fn word(stem String) String: stem + "!"
"#;

fn program(body: &str) -> String {
    format!("{SHOW}\nfn main()\n{body}")
}

#[test]
fn test_a_live_handle_reads_writes_and_removes_its_element() {
    assert_prints_clean(
        &program(
            r#"
    var names = Arena<String>()
    let a = names.insert(word("a"))
    let b = names.insert(word("b"))
    println(f"{show(names.get(a))} {show(names.get(b))} {names.contains(a)}")
    let written = names.set(a, word("c"))
    println(f"{written} {show(names.get(a))}")
    let changed = names.update(b, fn(s out String): s = s + "?")
    println(f"{changed} {show(names.get(b))}")
    println(f"{show(names.remove(a))} {show(names.get(b))}")
"#,
        ),
        "a! b! true\ntrue c!\ntrue b!?\nc! b!?",
    );
}

#[test]
fn test_a_removed_handle_reads_none_and_writes_nothing() {
    assert_prints_clean(
        &program(
            r#"
    var names = Arena<String>()
    let a = names.insert(word("a"))
    let b = names.insert(word("b"))
    println(show(names.remove(a)))
    println(f"{show(names.get(a))} {show(names.remove(a))} {names.contains(a)}")
    let written = names.set(a, word("x"))
    let changed = names.update(a, fn(s out String): s = s + "?")
    println(f"{written} {changed}")
    println(f"{show(names.get(a))} {show(names.get(b))} {names.contains(b)}")
"#,
        ),
        "a!\nnone none false\nfalse false\nnone b! true",
    );
}

#[test]
fn test_a_stale_handle_never_reaches_the_element_that_reuses_its_slot() {
    assert_prints_clean(
        &program(
            r#"
    var names = Arena<String>()
    let old = names.insert(word("old"))
    println(show(names.remove(old)))
    let new = names.insert(word("new"))
    println(f"{show(names.get(old))} {names.contains(old)} {names.contains(new)}")
    let written = names.set(old, word("x"))
    let changed = names.update(old, fn(s out String): s = s + "?")
    println(f"{written} {changed} {show(names.get(new))}")
    println(f"{show(names.remove(old))} {show(names.get(new))}")
    println(f"{show(names.remove(new))} {show(names.get(new))}")
"#,
        ),
        "old!\nnone false true\nfalse false new!\nnone new!\nnew! none",
    );
}

#[test]
fn test_a_handle_stays_stale_through_every_later_reuse_of_its_slot() {
    assert_prints_clean(
        &program(
            r#"
    var counts = Arena<int>()
    let first = counts.insert(1)
    var held = first
    var round = 0
    while round < 5
        if counts.remove(held) == None: println("stale")
        held = counts.insert(round + 10)
        round += 1
    let written = counts.set(first, 99)
    println(f"{counts.contains(first)} {written} {counts.get(held) ?? -1}")
"#,
        ),
        "false false 14",
    );
}

#[test]
fn test_a_removed_element_with_a_drop_hook_is_released_once_by_its_taker() {
    assert_prints_clean(
        r#"
use system.collections.arena

class Guard
    let name String
    fn drop(self)
        println(f"drop {self.name}")

fn main()
    var guards = Arena<Guard>()
    let a = guards.insert(Guard(name: "a"))
    let b = guards.insert(Guard(name: "b"))
    match guards.remove(a)
        Some(g): println(f"took {g.name}")
        None: println("stale")
    match guards.remove(a)
        Some(g): println(f"took {g.name}")
        None: println("stale")
    let replaced = guards.set(b, Guard(name: "c"))
    println(f"set {replaced}")
    println("end")
"#,
        "took a\ndrop a\nstale\ndrop b\nset true\nend\ndrop c",
    );
}
