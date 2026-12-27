// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko
//
// Tests for memory correctness in conditional expressions.
// A branch that names a managed local hands the result a copy of it, never the
// local's own reference: only one branch runs, and the local is still released
// at its scope exit on every path, so both branches must reach the join with
// the result owning one reference and the local keeping its own.

use super::super::utils::*;

/// The then-branch reads a managed local; the else-branch builds a fresh array.
#[test]
fn test_conditional_reading_local_on_then_branch_keeps_both_values() {
    assert_heap_guard_output(
        r#"
use system.io

fn pick(c bool) int
    let x = [1, 2]
    let h = if c: x else: [3, 4]
    return h[0]

fn main()
    println(f"{pick(true)}")
    println(f"{pick(false)}")
"#,
        "1\n3",
    );
}

/// The else-branch reads the local, so the move would happen on the other path.
#[test]
fn test_conditional_reading_local_on_else_branch_keeps_both_values() {
    assert_heap_guard_output(
        r#"
use system.io

fn pick(c bool) int
    let x = [1, 2]
    let h = if c: [3, 4] else: x
    return h[0]

fn main()
    println(f"{pick(true)}")
    println(f"{pick(false)}")
"#,
        "3\n1",
    );
}

/// Each branch reads a different local; the one not chosen is still readable.
#[test]
fn test_conditional_reading_a_local_on_each_branch_leaves_both_readable() {
    assert_heap_guard_output(
        r#"
use system.io

fn pick(c bool) int
    let x = [1, 2]
    let y = [7, 8]
    let h = if c: x else: y
    return h[0] * 100 + x[1] * 10 + y[1]

fn main()
    println(f"{pick(true)}")
    println(f"{pick(false)}")
"#,
        "128\n728",
    );
}

/// `unless` swaps the targets; the branch reading the local is the false one.
#[test]
fn test_unless_reading_local_keeps_both_values() {
    assert_heap_guard_output(
        r#"
use system.io

fn pick(c bool) int
    let x = [1, 2]
    let h = unless c: x else: [3, 4]
    return h[0]

fn main()
    println(f"{pick(true)}")
    println(f"{pick(false)}")
"#,
        "3\n1",
    );
}

/// A heap string and a list, read on one branch of a nested conditional.
#[test]
fn test_nested_conditional_reading_string_and_list_locals() {
    assert_heap_guard_output(
        r#"
use system.io
use system.collections.list

fn label(c bool, d bool) String
    let s = "a" + "b"
    let t = if c: (if d: s else: "cd") else: "zz"
    return t

fn count(c bool) int
    let l = List([1, 2, 3])
    let m = if c: l else: List([9])
    return m.length() * 10 + l.length()

fn main()
    println(f"{label(true, true)} {label(true, false)} {label(false, true)}")
    println(f"{count(true)} {count(false)}")
"#,
        "ab cd zz\n33 13",
    );
}

/// A resource read on one branch moves into the result on that path; its
/// hook runs exactly once, where the result ends, and where its own scope
/// ends on the path that builds a fresh value.
#[test]
fn test_conditional_reading_resource_local_runs_hook_once() {
    assert_heap_guard_output(
        r#"
use system.io

class R
    var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"drop {self.id}")

fn pick(c bool)
    let a = R(1)
    let b = if c: a else: R(2)
    println(f"got {b.id}")

fn main()
    pick(true)
    pick(false)
"#,
        "got 1\ndrop 1\ngot 2\ndrop 2\ndrop 1",
    );
}

/// A branch written as a block whose value is a resource local it bound
/// moves that local into the result: the hook runs once, where the result
/// ends, and the local's own scope releases nothing more.
#[test]
fn test_block_branch_ending_in_its_resource_local_moves_it_into_the_result() {
    assert_heap_guard_output(
        r#"
use system.io

class R
    var id int
    fn drop(self)
        println(f"drop {self.id}")

fn pick(c bool)
    let b = if c
        let a = R(1)
        println("built")
        a
    else
        R(2)
    println(f"got {b.id}")

fn main()
    pick(true)
    pick(false)
"#,
        "built\ngot 1\ndrop 1\ngot 2\ndrop 2",
    );
}

/// The same block on the else branch.
#[test]
fn test_else_block_branch_ending_in_its_resource_local_moves_it_into_the_result() {
    assert_heap_guard_output(
        r#"
use system.io

class R
    var id int
    fn drop(self)
        println(f"drop {self.id}")

fn pick(c bool)
    let b = if c
        R(1)
    else
        let a = R(2)
        println("built")
        a
    println(f"got {b.id}")

fn main()
    pick(true)
    pick(false)
"#,
        "got 1\ndrop 1\nbuilt\ngot 2\ndrop 2",
    );
}

/// A block branch whose value is a local holding a closure, made by a call
/// that consumed a resource the block bound.
#[test]
fn test_block_branch_ending_in_its_closure_local_moves_it_into_the_result() {
    assert_heap_guard_output(
        r#"
use system.io

class Handle
    var id int
    fn drop(self)
        println(f"dropped {self.id}")

fn later(h Handle) fn() int
    println(f"later {h.id}")
    fn() int: 7

fn main()
    let g = if true
        let h = Handle(1)
        println(f"before {h.id}")
        let made = later(h)
        made
    else
        fn() int: 0
    println(f"{g()}")
"#,
        "before 1\nlater 1\ndropped 1\n7",
    );
}

/// A block branch whose value is a string local it built.
#[test]
fn test_block_branch_ending_in_its_string_local_hands_the_result_one_reference() {
    assert_heap_guard_output(
        r#"
use system.io

fn label(c bool) String
    let s = if c
        let made = "ab".to_upper()
        made
    else
        "zz"
    return s

fn main()
    println(label(true))
    println(label(false))
"#,
        "AB\nzz",
    );
}

/// A block branch whose value is its resource local, assigned to a variable
/// that already holds one: the old value is released by the assignment, the
/// new one where the variable ends.
#[test]
fn test_assigned_block_branch_ending_in_its_resource_local_moves_it_into_the_variable() {
    assert_heap_guard_output(
        r#"
use system.io

class R
    var id int
    fn drop(self)
        println(f"drop {self.id}")

fn main()
    var b = R(0)
    b = if true
        let a = R(1)
        a
    else
        R(2)
    println(f"got {b.id}")
"#,
        "drop 0\ngot 1\ndrop 1",
    );
}

/// A block branch is a scope: a binding in it ends where the block does, and
/// a name it shadows is the outer binding again after the block.
#[test]
fn test_block_branch_ends_its_bindings_where_the_block_ends() {
    assert_heap_guard_output(
        r#"
use system.io

class R
    var id int
    fn drop(self)
        println(f"drop {self.id}")

fn main()
    let n = 1
    let g = if true
        let n = 2
        let r = R(n)
        r.id + 10
    else
        0
    println(f"{n} {g}")
"#,
        "drop 2\n1 12",
    );
}

/// A block branch is opened in a scope of its own wherever its `if` is a
/// value: a match arm, the default of `??`, an `else if` chain, the right of
/// an assignment, a compound assignment and an operator. Each block's
/// resource ends with the block, and a name it shadows is the outer binding
/// again after it.
#[test]
fn test_block_branches_in_every_value_position_end_their_bindings_with_the_block() {
    assert_heap_guard_output(
        r#"
use system.io

class R
    var id int
    fn drop(self)
        println(f"drop {self.id}")

fn arm(n int?) int
    match n
        Some(v): if v > 0
            let r = R(v)
            r.id * 2
        else
            0
        None: 5

fn fallback(n int?) int
    n ?? if true
        let r = R(7)
        r.id
    else
        8

fn chain(c bool, d bool) int
    if c
        let a = R(1)
        a.id
    else if d
        let b = R(2)
        b.id
    else
        3

fn assigned() int
    var x = 1
    x = if true
        let r = R(20)
        r.id
    else
        30
    x += if true
        let r = R(1)
        r.id
    else
        2
    1 + if x > 0
        let y = 100
        y
    else
        0

fn shadowed() int
    let a = 100
    let v = if true
        let a = 1
        a
    else
        2
    a + v

fn main()
    println(f"{arm(Some(3))} {arm(None)}")
    println(f"{fallback(None)}")
    println(f"{chain(false, true)}")
    println(f"{assigned()}")
    println(f"{shadowed()}")
"#,
        "drop 3\n6 5\ndrop 7\n7\ndrop 2\n2\ndrop 20\ndrop 1\n101\n101",
    );
}
