// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Temporaries built by the parts of a loop that run on every pass: its
//! condition, its body, and a range's bounds. Each pass releases what it built
//! before the next one builds it again, and nothing that only an earlier pass
//! built.

use super::super::utils::assert_heap_guard_output;

const HANDLE: &str = r#"
use system.io
use system.collections.list

class Handle
    public var id int
    public var small bool
    fn init(id int)
        self.id = id
        self.small = id < 2
    fn drop(self)
        println(f"closed {self.id}")

class Named
    public var name String
    fn init(name String)
        self.name = name

fn mk(n int) Handle
    return Handle(n)

fn names(n int) [Named]
    return List([Named(f"n{n}"), Named(f"n{n + 1}")])
"#;

/// `main` with `body` as its statements, run beside the `Handle` helpers under
/// the heap guard, printing `expected`.
fn assert_handles(body: &str, expected: &str) {
    assert_heap_guard_output(&format!("{HANDLE}\nfn main()\n{body}"), expected);
}

#[test]
fn a_while_condition_releases_its_temporary_before_the_body_runs() {
    assert_handles(
        r#"    var i = 0
    while mk(i).id < 2
        println(f"body {i}")
        i = i + 1
    println("done")
"#,
        "closed 0\nbody 0\nclosed 1\nbody 1\nclosed 2\ndone",
    );
}

#[test]
fn a_condition_that_is_a_field_of_its_temporary_is_read_before_the_release() {
    assert_handles(
        r#"    var i = 0
    while mk(i).small
        i = i + 1
    println(f"done {i}")
"#,
        "closed 0\nclosed 1\nclosed 2\ndone 2",
    );
}

#[test]
fn an_until_condition_releases_its_temporary_on_every_test() {
    assert_handles(
        r#"    var i = 0
    until mk(i).id > 1
        i = i + 1
    println("done")
"#,
        "closed 0\nclosed 1\nclosed 2\ndone",
    );
}

#[test]
fn a_do_while_condition_releases_its_temporary_on_every_test() {
    assert_handles(
        r#"    var i = 0
    do
        i = i + 1
    while mk(i).id < 3
    println("done")
"#,
        "closed 1\nclosed 2\nclosed 3\ndone",
    );
}

#[test]
fn a_do_until_condition_releases_its_temporary_on_every_test() {
    assert_handles(
        r#"    var i = 0
    do
        i = i + 1
    until mk(i).small == false
    println("done")
"#,
        "closed 1\nclosed 2\ndone",
    );
}

#[test]
fn an_operand_a_condition_skips_releases_nothing() {
    assert_handles(
        r#"    var i = 0
    while i < 2 and mk(i).id < 9
        i = i + 1
    until i == 2 or mk(i).id > 9
        i = i + 1
    println("done")
"#,
        "closed 0\nclosed 1\ndone",
    );
}

#[test]
fn every_temporary_of_one_condition_is_released_last_built_first() {
    assert_handles(
        r#"    var i = 0
    while mk(i).id + mk(i + 100).id < 102
        i = i + 1
    println("done")
"#,
        "closed 100\nclosed 0\nclosed 101\nclosed 1\ndone",
    );
}

#[test]
fn an_element_read_off_a_list_a_condition_built_releases_the_list() {
    assert_handles(
        r#"    var i = 0
    while names(i)[1].name != "n3"
        i = i + 1
    println(f"done {i}")
"#,
        "done 2",
    );
}

#[test]
fn a_nested_loop_condition_releases_its_own_temporaries() {
    assert_handles(
        r#"    var i = 0
    while mk(i).id < 1
        var j = 10
        while mk(j).id < 11
            j = j + 1
        i = i + 1
    println("done")
"#,
        "closed 0\nclosed 10\nclosed 11\nclosed 1\ndone",
    );
}

#[test]
fn leaving_a_pass_early_releases_the_condition_temporary_once() {
    assert_handles(
        r#"    var i = 0
    while mk(i).id < 9
        i = i + 1
        if i == 1
            continue
        if i == 3
            break
        println(f"body {i}")
    println("done")
"#,
        "closed 0\nclosed 1\nbody 2\nclosed 2\ndone",
    );
}

#[test]
fn returning_from_a_loop_releases_the_condition_temporary_once() {
    assert_handles(
        r#"    var i = 0
    while mk(i).id < 9
        i = i + 1
        if i == 2
            return
    println("never")
"#,
        "closed 0\nclosed 1",
    );
}

#[test]
fn a_hook_free_object_a_condition_built_is_released_on_every_test() {
    assert_handles(
        r#"    var i = 0
    while Named(f"n{i}").name != "n2"
        i = i + 1
    println("done")
"#,
        "done",
    );
}

#[test]
fn an_operand_a_later_test_skips_is_not_released_again() {
    assert_handles(
        r#"    var i = 0
    while i < 2 and mk(i).id < 9
        println(f"body {i}")
        i = i + 1
    println("done")
"#,
        "closed 0\nbody 0\nclosed 1\nbody 1\ndone",
    );
}

#[test]
fn a_temporary_a_later_pass_skips_is_not_released_again() {
    assert_handles(
        r#"    var i = 0
    while i < 3
        let both = i < 1 and mk(i).id < 9
        let either = i > 0 or mk(i + 10).id < 9
        let chosen = mk(i + 20).id if i < 1 else 7
        let nothing int? = None if i < 1 else Some(i)
        let other = nothing ?? mk(i + 30).id
        println(f"{both} {either} {chosen} {other}")
        i = i + 1
    println("done")
"#,
        "closed 0\nclosed 10\nclosed 20\nclosed 30\ntrue false 20 30\nfalse true 7 1\nfalse true 7 2\ndone",
    );
}

#[test]
fn a_temporary_a_later_pass_builds_first_is_released_once() {
    assert_handles(
        r#"    for i in 0..3
        if i == 1 and mk(i).id == 1
            println("one")
    println("done")
"#,
        "one\nclosed 1\ndone",
    );
}

#[test]
fn a_pass_left_early_releases_only_the_temporaries_it_built() {
    assert_handles(
        r#"    for i in 0..3
        let built = i == 0 and mk(i).id == 0
        if i == 1
            continue
        if i == 2
            break
        println(f"{built}")
    println("done")
"#,
        "closed 0\ntrue\ndone",
    );
}

#[test]
fn an_inline_if_branch_releases_its_temporary_where_it_ends() {
    assert_handles(
        r#"    var sum = 0
    for i in 0..3
        if i < 1: sum = sum + mk(i + 5).id
        println(f"pass {i}")
    println(f"done {sum}")
"#,
        "closed 5\npass 0\npass 1\npass 2\ndone 5",
    );
}

#[test]
fn an_inline_if_branch_releases_its_binding_where_it_ends() {
    assert_handles(
        r#"    for i in 0..3
        if i > 0: println("other") else: let _h = mk(i)
        println(f"pass {i}")
    println("done")
"#,
        "closed 0\npass 0\nother\npass 1\nother\npass 2\ndone",
    );
}

#[test]
fn an_inline_while_body_releases_its_temporary_on_every_pass() {
    assert_handles(
        r#"    var i = 0
    while i < 3: i = mk(i).id + 1
    println("done")
"#,
        "closed 0\nclosed 1\nclosed 2\ndone",
    );
}

#[test]
fn an_inline_for_body_releases_its_temporary_on_every_pass() {
    assert_handles(
        r#"    var sum = 0
    for i in 0..3: sum = sum + mk(i).id
    println(f"done {sum}")
"#,
        "closed 0\nclosed 1\nclosed 2\ndone 3",
    );
}

#[test]
fn an_inline_forall_body_releases_its_temporary_on_every_pass() {
    assert_handles(
        r#"    forall i in 0..2: println(f"{mk(i).id}")
    println("done")
"#,
        "0\nclosed 0\n1\nclosed 1\ndone",
    );
}

#[test]
fn a_forall_bound_is_built_once_and_released_after_the_loop() {
    assert_handles(
        r#"    forall i in 0..mk(2).id
        println(f"body {i}")
    println("done")
"#,
        "body 0\nbody 1\nclosed 2\ndone",
    );
}

#[test]
fn every_bound_of_a_three_way_forall_is_released() {
    assert_handles(
        r#"    forall i, j, k in 0..mk(1).id, 0..mk(1).id, 0..mk(2).id
        println(f"{i}{j}{k}")
    println("done")
"#,
        "000\n001\nclosed 2\nclosed 1\nclosed 1\ndone",
    );
}
