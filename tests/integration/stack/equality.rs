// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Two stacks are equal when they hand out equal items in the same order.

use super::utils::*;

#[test]
fn stacks_holding_the_same_items_are_equal_however_they_got_there() {
    assert_runs_with_output(
        r#"
use system.collections.stack

fn main()
    var a = Stack<int>()
    a.push(1)
    a.push(2)
    var b = Stack<int>()
    b.push(1)
    b.push(7)
    b.pop()
    b.push(2)
    println(f"{a == b} {a != b}")
"#,
        "true false",
    );
}

#[test]
fn stacks_differing_in_order_length_or_an_item_are_unequal() {
    assert_runs_with_output(
        r#"
use system.collections.stack

fn stack_of(items List<int>) Stack<int>
    let s = Stack<int>()
    for x in items
        s.push(x)
    return s

fn main()
    let base = stack_of(List([1, 2, 3]))
    println(f"{base == stack_of(List([3, 2, 1]))}")
    println(f"{base == stack_of(List([1, 2]))}")
    println(f"{base == stack_of(List([1, 9, 3]))}")
    println(f"{stack_of(List<int>()) == Stack<int>()}")
"#,
        "false\nfalse\nfalse\ntrue",
    );
}

#[test]
fn equal_stacks_hash_alike_and_a_set_holds_one_of_them() {
    assert_runs_with_output(
        r#"
use system.collections.stack
use system.collections.set

fn main()
    var a = Stack<String>()
    a.push("x")
    var b = Stack<String>()
    b.push("x")
    println(f"{a.hash() == b.hash()}")
    var seen = Set<Stack<String>>()
    seen.add(a)
    seen.add(b)
    println(f"{seen.length()}")
"#,
        "true\n1",
    );
}

#[test]
fn a_list_a_tuple_and_a_struct_holding_stacks_compare_them_by_content() {
    assert_runs_with_output(
        r#"
use system.collections.stack

struct Undo
    steps Stack<int>

fn stack_of(items List<int>) Stack<int>
    let s = Stack<int>()
    for x in items
        s.push(x)
    return s

fn main()
    println(f"{List([stack_of(List([1, 2]))]) == List([stack_of(List([1, 2]))])}")
    println(f"{(stack_of(List([1])), 2) == (stack_of(List([1])), 2)}")
    println(f"{Undo(steps: stack_of(List([1, 2]))) == Undo(steps: stack_of(List([2, 1])))}")
"#,
        "true\ntrue\nfalse",
    );
}

#[test]
fn assert_eq_on_two_unequal_stacks_shows_both_sides() {
    assert_runtime_error(
        r#"
use system.collections.stack
use system.testing

fn main()
    var a = Stack<int>()
    a.push(1)
    var b = Stack<int>()
    b.push(2)
    assert_eq(a, b)
"#,
        "expected Stack(items=List([2])), got Stack(items=List([1]))",
    );
}
