// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A resource read out of a place and bound to a variable of the optional
//! type borrows it, as the same read bound without the type does: the place
//! keeps its one holder, the variable releases nothing, and handing the
//! variable to a keeper is refused.

use super::super::utils::*;

const HANDLE: &str = r#"
use system.io
use system.collections.list

class Handle
    public var id int
    public fn drop(self)
        println(f"dropped {self.id}")
"#;

fn with_handle(program: &str) -> String {
    format!("{HANDLE}{program}")
}

#[test]
fn an_element_bound_to_an_optional_variable_is_borrowed() {
    assert_runs_with_output(
        &with_handle(
            r#"
fn main()
    var l = List([Handle(id: 1)])
    var y Handle? = l[0]
    match y
        Some(h): println(f"got {h.id}")
        None: println("none")
    println("end")
"#,
        ),
        "got 1\nend\ndropped 1",
    );
}

#[test]
fn a_field_and_a_tuple_element_bound_to_optional_variables_are_borrowed() {
    assert_runs_with_output(
        &with_handle(
            r#"
class Holder
    public var h Handle

fn main()
    let holder = Holder(h: Handle(id: 2))
    var y Handle? = holder.h
    match y
        Some(h): println(f"got {h.id}")
        None: println("none")
    let t = (Handle(id: 3), 4)
    var z Handle? = t.0
    match z
        Some(h): println(f"got {h.id}")
        None: println("none")
    println("end")
"#,
        ),
        "got 2\ngot 3\nend\ndropped 3\ndropped 2",
    );
}

#[test]
fn an_element_assigned_to_an_optional_variable_is_borrowed() {
    assert_runs_with_output(
        &with_handle(
            r#"
fn main()
    var l = List([Handle(id: 1), Handle(id: 2)])
    var y Handle? = None
    y = l[1]
    match y
        Some(h): println(f"got {h.id}")
        None: println("none")
    println("end")
"#,
        ),
        "got 2\nend\ndropped 1\ndropped 2",
    );
}

#[test]
fn handing_an_optional_variable_borrowing_an_element_to_a_keeper_is_refused() {
    assert_refused_at(
        &with_handle(
            r#"
class Box2
    public var h Handle?

fn keep(h Handle?) Box2
    return Box2(h: h)

fn main()
    var l = List([Handle(id: 1)])
    var y Handle? = l[0]
    let b = keep(y)
    println("end")
"#,
        ),
        "MER_OWN_008",
        "let b = keep(y)",
    );
}
