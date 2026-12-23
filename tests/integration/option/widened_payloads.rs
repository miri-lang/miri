// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A narrower number handed to `Some` where a wider optional is declared is
//! widened on the way, as a plain assignment widens it: its value, sign
//! included, survives. So is a narrower optional stored, passed or returned
//! where a wider one is declared, an element beside a bare number included.

use super::super::utils::*;

const SHOW: &str = r#"
fn show(o i64?)
    match o
        Some(v): println(f"{v}")
        None: println("none")
"#;

#[test]
fn test_some_of_a_narrow_integer_passed_where_a_wider_optional_is_declared_keeps_its_value() {
    assert_runs_with_output(
        &format!(
            "{SHOW}{}",
            r#"
fn main()
    let b i8 = -5
    show(Some(b))
"#
        ),
        "-5",
    );
}

#[test]
fn test_some_of_a_narrow_integer_stored_at_a_wider_optional_keeps_its_value() {
    assert_runs_with_output(
        &format!(
            "{SHOW}{}",
            r#"
fn main()
    let c i32 = -70000
    let p i64? = Some(c)
    show(p)
    let u u8 = 200
    let q i64? = Some(u)
    show(q)
"#
        ),
        "-70000\n200",
    );
}

#[test]
fn test_some_of_a_narrow_float_stored_at_a_wider_optional_keeps_its_value() {
    assert_runs_with_output(
        r#"
fn main()
    let f f32 = 1.5
    let o f64? = Some(f)
    match o
        Some(v): println(f"{v}")
        None: println("none")
"#,
        "1.5",
    );
}

#[test]
fn test_some_of_a_narrow_integer_in_a_literal_of_wider_optionals_keeps_its_value() {
    assert_runs_with_output(
        r#"
use system.collections.array

fn main()
    let b i8 = -5
    let xs Array<i64?, 1> = [Some(b)]
    match xs[0]
        Some(v): println(f"{v}")
        None: println("none")
"#,
        "-5",
    );
}

#[test]
fn a_narrower_optional_beside_a_bare_number_in_a_declared_array_keeps_its_value() {
    assert_runs_with_output(
        r#"
fn main()
    let k i8? = Some(-4)
    let x [int?; 2] = [k, 1]
    println(f"{x[0]} {x[1]}")
"#,
        "Some(-4) Some(1)",
    );
}

#[test]
fn an_absent_narrower_optional_beside_a_bare_number_stays_absent() {
    assert_runs_with_output(
        r#"
fn main()
    let k u8? = None
    let u u8? = Some(200)
    let x [int?; 3] = [k, u, 2]
    println(f"{x[0]} {x[1]} {x[2]}")
"#,
        "None Some(200) Some(2)",
    );
}

#[test]
fn a_narrower_float_optional_beside_a_bare_number_keeps_its_value() {
    assert_runs_with_output(
        r#"
fn main()
    let k f32? = Some(4.5)
    let x [float?; 2] = [k, 1.5]
    println(f"{x[0]} {x[1]}")
"#,
        "Some(4.5) Some(1.5)",
    );
}

#[test]
fn a_narrower_optional_beside_a_bare_number_in_a_list_keeps_its_value() {
    assert_heap_guard_output(
        r#"
use system.collections.list

fn main()
    let k i16? = Some(-300)
    let x [int?] = List([k, 1])
    println(f"{x[0]} {x[1]}")
"#,
        "Some(-300) Some(1)",
    );
}

#[test]
fn a_narrower_optional_tuple_position_keeps_its_value() {
    assert_runs_with_output(
        r#"
fn main()
    let k i8? = Some(4)
    let w i16? = Some(-3)
    let x (int?, i32?) = (k, 7)
    let y (int?, int?) = (w, k)
    println(f"{x.0} {x.1} {y.0} {y.1}")
"#,
        "Some(4) Some(7) Some(-3) Some(4)",
    );
}

#[test]
fn a_narrower_optional_passed_where_a_wider_optional_is_declared_keeps_its_value() {
    assert_runs_with_output(
        &format!(
            "{SHOW}{}",
            r#"
fn main()
    let k i8? = Some(-5)
    show(k)
"#
        ),
        "-5",
    );
}

#[test]
fn a_narrower_optional_returned_as_a_wider_optional_keeps_its_value() {
    assert_runs_with_output(
        r#"
fn widen(k i8?) int?
    return k

fn tail(k u16?) int?
    k

fn main()
    println(f"{widen(Some(-4))} {tail(Some(60000))} {widen(None)}")
"#,
        "Some(-4) Some(60000) None",
    );
}

#[test]
fn a_narrower_optional_stored_into_a_wider_optional_keeps_its_value() {
    assert_runs_with_output(
        r#"
struct Holder
    a int?

fn main()
    let k i8? = Some(4)
    let h = Holder(a: k)
    var y int? = None
    y = k
    println(f"{h.a} {y}")
"#,
        "Some(4) Some(4)",
    );
}
