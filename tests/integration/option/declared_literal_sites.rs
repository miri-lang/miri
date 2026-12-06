// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A literal is built at the type declared for the place it is stored in,
//! wherever that place is declared: a function's return type for a value it
//! returns, the target's type for an assignment, and a parameter's type for
//! an argument of a call resolved to one signature. A bare value or a `None`
//! inside the literal lifts to an optional declared there, at any depth and
//! through a variant constructor.

use super::utils::*;

#[test]
fn a_declared_return_type_reaches_the_literal_a_variant_wraps() {
    assert_heap_guard_output(
        r#"
fn make() [String?; 1]?
    return Some([None])

fn main()
    match make()
        Some(v): println(f"{v[0]}")
        None: println("absent")
"#,
        "None",
    );
}

#[test]
fn a_declared_return_type_reaches_a_nested_collection_literal() {
    assert_heap_guard_output(
        r#"
fn make() [[String?; 1]; 2]
    return [[None], ["a" + "b"]]

fn main()
    let xs = make()
    println(f"{xs[0][0]} {xs[1][0]}")
"#,
        "None Some(ab)",
    );
}

#[test]
fn an_assignment_target_type_reaches_the_literal_a_variant_wraps() {
    assert_heap_guard_output(
        r#"
fn main()
    var x [String?; 1]? = None
    x = Some([None])
    match x
        Some(v): println(f"{v[0]}")
        None: println("absent")
"#,
        "None",
    );
}

#[test]
fn an_assignment_target_type_reaches_a_nested_collection_literal() {
    assert_heap_guard_output(
        r#"
fn main()
    var xs [[String?; 1]; 2] = [["x"], ["y"]]
    xs = [[None], ["a" + "b"]]
    println(f"{xs[0][0]} {xs[1][0]}")
"#,
        "None Some(ab)",
    );
}

#[test]
fn an_assignment_target_type_reaches_the_literal_an_enum_variant_carries() {
    assert_heap_guard_output(
        r#"
enum E<A>
    V(A)
    W

fn main()
    var e E<[String?; 1]>? = None
    e = E.V(["a" + "b"])
    match e
        Some(E.V(xs)): println(f"{xs[0]}")
        _: println("other")
"#,
        "Some(ab)",
    );
}

#[test]
fn an_element_target_type_reaches_the_literal_stored_in_it() {
    assert_heap_guard_output(
        r#"
fn main()
    var grid [[String?; 1]; 2] = [["x"], ["y"]]
    grid[1] = [None]
    println(f"{grid[0][0]} {grid[1][0]}")
"#,
        "Some(x) None",
    );
}

#[test]
fn a_parameter_type_reaches_the_argument_literal_a_variant_wraps() {
    assert_heap_guard_output(
        r#"
fn take(x [String?; 1]?)
    match x
        Some(v): println(f"{v[0]}")
        None: println("absent")

fn main()
    take(Some([None]))
"#,
        "None",
    );
}

#[test]
fn a_parameter_type_reaches_a_nested_collection_argument_literal() {
    assert_heap_guard_output(
        r#"
fn take(xs [[String?; 1]; 2])
    println(f"{xs[0][0]} {xs[1][0]}")

fn main()
    take([[None], ["a" + "b"]])
"#,
        "None Some(ab)",
    );
}

#[test]
fn a_method_parameter_type_reaches_the_argument_literal() {
    assert_heap_guard_output(
        r#"
class Box
    var n int

    fn show(self, x [String?; 1]?)
        match x
            Some(v): println(f"{self.n} {v[0]}")
            None: println("absent")

fn main()
    let b = Box(n: 7)
    b.show(Some([None]))
"#,
        "7 None",
    );
}

#[test]
fn a_named_parameter_type_reaches_the_argument_literal() {
    assert_heap_guard_output(
        r#"
fn take(first int, xs [String?; 1]?)
    match xs
        Some(v): println(f"{first} {v[0]}")
        None: println("absent")

fn main()
    take(first: 3, xs: Some([None]))
"#,
        "3 None",
    );
}

#[test]
fn a_generic_parameter_left_open_hands_the_argument_literal_nothing() {
    assert_heap_guard_output(
        r#"
fn first<T>(xs [T; 2]) T
    return xs[0]

fn main()
    let x = first([Some(1), None])
    match x
        Some(n): println(f"{n}")
        None: println("absent")
"#,
        "1",
    );
}

#[test]
fn an_argument_that_is_not_the_parameter_type_is_still_refused() {
    assert_compiler_error(
        r#"
fn take(x [int?; 1]?)
    println("took")

fn main()
    take(Some(["a"]))
"#,
        "Array<String, 1>",
    );
}

#[test]
fn a_returned_literal_that_is_not_the_declared_type_is_still_refused() {
    assert_compiler_error(
        r#"
fn make() [int?; 1]?
    return Some(["a"])

fn main()
    make()
"#,
        "Array<String, 1>",
    );
}
