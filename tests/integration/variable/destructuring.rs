// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A binding whose target is a parenthesised list of names destructures a
//! tuple: `let (a, b) = pair` binds `a` to its first element and `b` to its
//! second. The value is evaluated once, each part is a binding of its own, and
//! the names must match the tuple's elements one for one.

use crate::integration::utils::{
    assert_compiler_error, assert_no_diagnostic, assert_project_runs_with_output,
    assert_runs_with_output,
};

#[test]
fn a_let_destructures_a_tuple_literal() {
    assert_runs_with_output(
        "
fn main()
    let (count, label) = (3, \"apples\")
    println(f\"{count} {label}\")
",
        "3 apples",
    );
}

#[test]
fn a_let_destructures_the_tuple_a_function_returns_and_calls_it_once() {
    assert_runs_with_output(
        "
fn divide(a int, b int) (int, int)
    println(\"divided\")
    return (a / b, a % b)

fn main()
    let (quotient, remainder) = divide(17, 5)
    println(f\"{quotient} {remainder}\")
",
        "divided\n3 2",
    );
}

#[test]
fn a_var_destructuring_binds_parts_that_can_be_reassigned() {
    assert_runs_with_output(
        "
fn main()
    var (low, high) = (1, 10)
    low = low + 4
    high = high - 1
    println(f\"{low} {high}\")
",
        "5 9",
    );
}

#[test]
fn a_let_destructuring_binds_parts_that_cannot_be_reassigned() {
    assert_compiler_error(
        "
fn main()
    let (low, high) = (1, 10)
    low = 4
    println(f\"{low} {high}\")
",
        "Cannot assign to immutable variable 'low'",
    );
}

#[test]
fn nested_parentheses_destructure_a_tuple_inside_the_tuple() {
    assert_runs_with_output(
        "
fn main()
    let ((x, y), (w, h)) = ((1, 2), (30, 40))
    println(f\"{x + w} {y + h}\")
",
        "31 42",
    );
}

#[test]
fn a_destructuring_sits_in_a_declaration_list_beside_plain_bindings() {
    assert_runs_with_output(
        "
fn main()
    let (a, b) = (2, 3), product = a * b
    println(f\"{product}\")
",
        "6",
    );
}

#[test]
fn an_underscore_part_binds_nothing() {
    assert_runs_with_output(
        "
fn main()
    let (_, middle, _) = (1, 2, 3)
    println(f\"{middle}\")
",
        "2",
    );
}

#[test]
fn destructured_strings_and_lists_outlive_the_tuple_they_came_from() {
    assert_runs_with_output(
        "
use system.collections.list

fn row() (String, [int])
    return (\"ab\" + \"cd\", List([1, 2, 3]))

fn main()
    let (name, values) = row()
    var copy = values
    copy.push(4)
    println(f\"{name} {values.length()} {copy.length()}\")
",
        "abcd 3 4",
    );
}

#[test]
fn a_destructured_resource_is_dropped_once() {
    assert_runs_with_output(
        "
class Handle
    var id int
    fn drop(self)
        println(f\"closed {self.id}\")

fn open() (Handle, int)
    return (Handle(id: 7), 3)

fn main()
    let (handle, size) = open()
    println(f\"{handle.id} {size}\")
",
        "7 3\nclosed 7",
    );
}

#[test]
fn a_destructured_resource_is_not_reported_as_unconsumed() {
    assert_no_diagnostic(
        "
class Handle
    var id int
    fn drop(self)
        println(f\"closed {self.id}\")

fn open() (Handle, int)
    return (Handle(id: 7), 3)

fn main()
    let (handle, size) = open()
    println(f\"{handle.id} {size}\")
",
        "MER_OWN_001",
    );
}

#[test]
fn a_destructured_part_is_captured_by_a_lambda() {
    assert_runs_with_output(
        "
fn main()
    let (base, step) = (2, 3)
    let next = fn(k int) int: base + step * k
    println(f\"{next(4)}\")
",
        "14",
    );
}

#[test]
fn a_script_destructures_at_the_top_level() {
    assert_runs_with_output(
        "
let (width, height) = (4, 5)
println(f\"{width * height}\")
",
        "20",
    );
}

#[test]
fn an_imported_module_destructures_in_its_own_bodies() {
    assert_project_runs_with_output(
        &[
            (
                "main.mi",
                concat!(
                    "use system.io\n",
                    "use local.labels\n",
                    "println(labelled((4, \"x\")))\n",
                ),
            ),
            (
                "labels.mi",
                concat!(
                    "public fn labelled(entry (int, String)) String\n",
                    "    let (count, label) = entry\n",
                    "    for (letter, times), index in [(label, count)]\n",
                    "        return f\"{letter}{times}{index}\"\n",
                    "    return label\n",
                ),
            ),
        ],
        "x40",
    );
}

#[test]
fn swapping_through_a_destructuring_reads_the_old_values() {
    assert_runs_with_output(
        "
fn main()
    let (a, b) = (1, 2)
    let (a, b) = (b, a)
    println(f\"{a} {b}\")
",
        "2 1",
    );
}

#[test]
fn a_value_that_is_not_a_tuple_is_refused() {
    assert_compiler_error(
        "
fn main()
    let (a, b) = 5
    println(f\"{a}\")
",
        "`(a, b)` destructures a tuple, but the value it binds is int",
    );
}

#[test]
fn a_tuple_of_another_size_is_refused() {
    assert_compiler_error(
        "
fn main()
    let (a, b) = (1, 2, 3)
    println(f\"{a}\")
",
        "`(a, b)` destructures a tuple of 2 values, but the value it binds is a tuple of 3",
    );
}

#[test]
fn the_refusal_names_the_pattern_match_code() {
    assert_compiler_error(
        "
fn main()
    let (a, b) = (1, 2, 3)
    println(f\"{a}\")
",
        "MER_TYP_062",
    );
}

#[test]
fn a_name_bound_twice_is_refused() {
    assert_compiler_error(
        "
fn main()
    let (a, a) = (1, 2)
    println(f\"{a}\")
",
        "'a' is bound twice in one destructuring",
    );
}

#[test]
fn a_destructuring_without_a_value_is_refused() {
    assert_compiler_error(
        "
fn main()
    let (a, b)
    println(f\"{a}\")
",
        "Expected `=` and the tuple to destructure",
    );
}

#[test]
fn a_single_parenthesised_name_is_refused() {
    assert_compiler_error(
        "
fn main()
    let (a) = 1
    println(f\"{a}\")
",
        "Expected `,` and a second name to destructure into",
    );
}

#[test]
fn a_constant_does_not_destructure() {
    assert_compiler_error(
        "
const (a, b) = (1, 2)

fn main()
    println(f\"{a}\")
",
        "Expected identifier, but found (",
    );
}

#[test]
fn a_class_field_does_not_destructure() {
    assert_compiler_error(
        "
class Point
    var (x, y) = (1, 2)

fn main()
    println(\"x\")
",
        "Expected identifier, but found (",
    );
}
