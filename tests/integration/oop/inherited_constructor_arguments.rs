// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A constructor argument that fills an inherited field, or a parameter of an
//! inherited `init`, is checked at the type the `extends` clauses bind that
//! field or parameter to, never through the constructed class's own parameter
//! names. Under `class Kid<A, B> extends Base<B, A>` the parent's `a` is the
//! child's `B`: `Kid<String, i16>` takes an `i16` for it and refuses a
//! `String`.
//!
//! Strings are built at run time so an unretained reference cannot pass for
//! the right value.

use super::utils::*;

const SWAPPED_INIT: &str = r#"
abstract class Base<A, B>
    var a A
    var b B

    fn init(a A, b B)
        self.a = a
        self.b = b

class Kid<A, B> extends Base<B, A>
    fn one() int
        return 1
"#;

const SWAPPED_FIELDS: &str = r#"
class Base<A, B>
    var a A
    var b B

class Kid<A, B> extends Base<B, A>
    var n int
"#;

fn with(classes: &str, main: &str) -> String {
    format!("{classes}\n{main}")
}

#[test]
fn an_inherited_init_takes_its_parameters_at_what_a_swapped_clause_binds() {
    assert_runs_with_output(
        &with(
            SWAPPED_INIT,
            r#"
fn main()
    let k = Kid<String, i16>(9, "x" + "1")
    println(f"{k.a} {k.b} {k.one()}")
"#,
        ),
        "9 x1 1",
    );
}

#[test]
fn an_inherited_init_refuses_arguments_at_the_childs_parameter_names() {
    assert_compiler_error(
        &with(
            SWAPPED_INIT,
            r#"
fn main()
    let k = Kid<String, i16>("x" + "1", 9)
    println(f"{k.a}")
"#,
        ),
        "Type mismatch for argument 'a': expected i16, got String",
    );
}

#[test]
fn inherited_fields_take_their_values_at_what_a_swapped_clause_binds() {
    assert_runs_with_output(
        &with(
            SWAPPED_FIELDS,
            r#"
fn main()
    let k = Kid<String, i16>(a: 9, b: "x" + "1", n: 1)
    println(f"{k.a} {k.b} {k.n}")
"#,
        ),
        "9 x1 1",
    );
}

#[test]
fn inherited_fields_refuse_values_at_the_childs_parameter_names() {
    assert_compiler_error(
        &with(
            SWAPPED_FIELDS,
            r#"
fn main()
    let k = Kid<String, i16>(a: "x" + "1", b: 9, n: 1)
    println(f"{k.n}")
"#,
        ),
        "Type mismatch for field 'a': expected i16, got String",
    );
}

const WRAPPED_FIELD: &str = r#"
use system.collections.list

class Base<T>
    var a T

class Kid<T> extends Base<[T]>
    var n T
"#;

#[test]
fn an_inherited_field_takes_the_list_a_wrapping_clause_binds() {
    assert_runs_with_output(
        &with(
            WRAPPED_FIELD,
            r#"
fn main()
    let k = Kid<String>(a: List(["p" + "q"]), n: "z" + "y")
    println(f"{k.a.length()} {k.a[0]} {k.n}")
"#,
        ),
        "1 pq zy",
    );
}

#[test]
fn an_inherited_field_refuses_an_element_where_a_wrapping_clause_binds_a_list() {
    assert_compiler_error(
        &with(
            WRAPPED_FIELD,
            r#"
fn main()
    let k = Kid<String>(a: "p" + "q", n: "z")
    println(k.n)
"#,
        ),
        "Type mismatch for field 'a': expected List<String>, got String",
    );
}

const TWO_CLAUSES: &str = r#"
abstract class Base<A, B>
    var a A
    var b B

    fn init(a A, b B)
        self.a = a
        self.b = b

abstract class Mid<P, Q> extends Base<Q, P>
    fn two() int
        return 2

class Kid<A, B> extends Mid<B, A>
    fn one() int
        return 1
"#;

#[test]
fn an_init_two_swapping_clauses_up_takes_the_childs_own_order() {
    assert_runs_with_output(
        &with(
            TWO_CLAUSES,
            r#"
fn main()
    let k = Kid<String, i16>("x" + "1", 9)
    println(f"{k.a} {k.b} {k.one()}")
"#,
        ),
        "x1 9 1",
    );
}

#[test]
fn an_init_two_swapping_clauses_up_refuses_the_once_swapped_order() {
    assert_compiler_error(
        &with(
            TWO_CLAUSES,
            r#"
fn main()
    let k = Kid<String, i16>(9, "x" + "1")
    println(f"{k.one()}")
"#,
        ),
        "Type mismatch for argument 'a': expected String, got int",
    );
}

const PLAIN_CHILD: &str = r#"
class Base<A, B>
    var a A
    var b B

    fn init(a A, b B)
        self.a = a
        self.b = b

class Kid extends Base<String, i16>
    fn one() int
        return 1

class Bare<A, B>
    var a A
    var b B

class Holder extends Bare<i16, String>
    var n int
"#;

#[test]
fn a_plain_child_takes_what_its_clause_pins_through_both_construction_forms() {
    assert_runs_with_output(
        &with(
            PLAIN_CHILD,
            r#"
fn main()
    let k = Kid("x" + "1", 9)
    let h = Holder(a: 7, b: "y" + "2", n: 3)
    println(f"{k.a} {k.b} {h.a} {h.b} {h.n}")
"#,
        ),
        "x1 9 7 y2 3",
    );
}

#[test]
fn a_plain_child_refuses_an_init_argument_its_clause_does_not_pin() {
    assert_compiler_error(
        &with(
            PLAIN_CHILD,
            r#"
fn main()
    let k = Kid(9, "x" + "1")
    println(f"{k.one()}")
"#,
        ),
        "Type mismatch for argument 'a': expected String, got int",
    );
}

#[test]
fn a_plain_child_refuses_a_field_value_its_clause_does_not_pin() {
    assert_compiler_error(
        &with(
            PLAIN_CHILD,
            r#"
fn main()
    let h = Holder(a: "y" + "2", b: "z", n: 3)
    println(f"{h.n}")
"#,
        ),
        "Type mismatch for field 'a': expected i16, got String",
    );
}

const RENAMED_BOUNDED: &str = r#"
use system.ops

class Base<T implements Equatable>
    var a T

class Kid<U implements Equatable> extends Base<U>
    var n int

abstract class Root<T implements Equatable>
    var a T

    fn init(a T)
        self.a = a

class Leaf<U implements Equatable> extends Root<U>
    fn one() int
        return 1

fn build<Z implements Equatable>(x Z) Kid<Z>
    return Kid<Z>(a: x, n: 1)

fn grow<Z implements Equatable>(x Z) Leaf<Z>
    return Leaf<Z>(x)
"#;

#[test]
fn a_generic_function_builds_a_renamed_child_through_both_construction_forms() {
    assert_runs_with_output(
        &with(
            RENAMED_BOUNDED,
            r#"
fn main()
    let k = build("x" + "1")
    let l = grow("y" + "2")
    println(f"{k.a} {k.n} {l.a} {l.one()}")
"#,
        ),
        "x1 1 y2 1",
    );
}
