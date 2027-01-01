// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A class's `equals` is the equality `==` runs only when it takes one value
//! of the class itself, or of a class it extends, and answers with a `bool`.
//! A method named `equals` with any other signature is an ordinary method:
//! a call to it is a plain call, a subclass overrides it as it overrides any
//! method, and `==` on the class finds no equality.

use super::utils::*;

/// A base whose `equals` takes an `int`, extended by a class adding a field.
const TAKES_INT: &str = r#"
class P
    var a int
    fn init(a int)
        self.a = a
    fn equals(other int) bool
        return self.a == other

class S extends P
    var b int
    fn init(a int, b int)
        super.init(a)
        self.b = b
"#;

fn program(classes: &str, main: &str) -> String {
    format!("{classes}\n{main}")
}

#[test]
fn test_an_equals_taking_an_int_on_an_extended_class_is_an_ordinary_method() {
    assert_runs_with_output(
        &program(
            TAKES_INT,
            r#"
fn main()
    let p = P(4096)
    let s P = S(7, 1)
    println(f"{p.equals(4096)},{p.equals(1)},{s.equals(7)},{S(3, 4).equals(3)}")
"#,
        ),
        "true,false,true,true",
    );
}

#[test]
fn test_an_override_of_an_equals_taking_an_int_runs_through_the_receiver_class() {
    assert_runs_with_output(
        &program(
            r#"
class P
    var a int
    fn init(a int)
        self.a = a
    fn equals(other int) bool
        return self.a == other

class S extends P
    var b int
    fn init(a int, b int)
        super.init(a)
        self.b = b
    fn equals(other int) bool
        return self.b == other
"#,
            r#"
fn main()
    let p P = P(1)
    let s P = S(1, 2)
    println(f"{p.equals(1)},{p.equals(2)},{s.equals(1)},{s.equals(2)}")
"#,
        ),
        "true,false,false,true",
    );
}

#[test]
fn test_an_equals_taking_an_unrelated_class_is_an_ordinary_method() {
    assert_runs_with_output(
        &program(
            r#"
class Q
    var z int
    fn init(z int)
        self.z = z

class P
    var a int
    fn init(a int)
        self.a = a
    fn equals(other Q) bool
        return self.a == other.z

class S extends P
    var b int
    fn init(a int, b int)
        super.init(a)
        self.b = b
"#,
            r#"
fn main()
    let p = P(1)
    let s P = S(2, 3)
    println(f"{p.equals(Q(1))},{p.equals(Q(2))},{s.equals(Q(2))}")
"#,
        ),
        "true,false,true",
    );
}

#[test]
fn test_an_equals_answering_an_int_is_an_ordinary_method() {
    assert_runs_with_output(
        &program(
            r#"
class P
    var a int
    fn init(a int)
        self.a = a
    fn equals(other P) int
        return self.a * 100 + other.a

class S extends P
    var b int
    fn init(a int, b int)
        super.init(a)
        self.b = b
    fn equals(other P) int
        return self.b * 1000 + other.a
"#,
            r#"
fn main()
    let p = P(1)
    let s P = S(2, 3)
    println(f"{p.equals(s)},{s.equals(p)},{s.equals(s)}")
"#,
        ),
        "102,3001,3002",
    );
}

#[test]
fn test_equality_on_a_class_whose_equals_takes_an_int_is_refused() {
    assert_compiler_error(
        &program(
            TAKES_INT,
            r#"
fn main()
    println(f"{P(1) == P(1)}")
"#,
        ),
        "'P' has no equality",
    );
}

#[test]
fn test_equality_on_a_struct_holding_a_class_whose_equals_takes_an_int_is_refused() {
    assert_compiler_error(
        &program(
            TAKES_INT,
            r#"
struct W
    p P

fn main()
    println(f"{W(P(1)) == W(S(1, 2))}")
"#,
        ),
        "'P' has no equality",
    );
}

#[test]
fn test_a_subclass_narrowing_an_equals_answering_an_int_is_refused() {
    assert_compiler_error(
        &program(
            r#"
class P
    var a int
    fn init(a int)
        self.a = a
    fn equals(other P) int
        return self.a

class S extends P
    fn init(a int)
        super.init(a)
    fn equals(other Self) int
        return self.a
"#,
            r#"
fn main()
    println(f"{S(1).equals(S(1))}")
"#,
        ),
        "Method 'equals' has incompatible parameter type for 'other' (position 1): expected P, got S",
    );
}

/// A base whose `equals` writes its `out` parameter, extended by a class
/// adding a field.
const TAKES_OUT: &str = r#"
class P
    var a int
    fn init(a int)
        self.a = a
    fn equals(other out P) bool
        other = P(7)
        return self.a == other.a

class S extends P
    var b int
    fn init(a int, b int)
        super.init(a)
        self.b = b
"#;

#[test]
fn test_equality_on_a_class_whose_equals_takes_an_out_parameter_is_refused() {
    assert_compiler_error(
        &program(
            TAKES_OUT,
            r#"
fn main()
    let x = P(5)
    let y = P(5)
    println(f"{x == y}")
"#,
        ),
        "MER_TYP_101",
    );
}

#[test]
fn test_equality_on_a_subclass_inheriting_an_equals_taking_an_out_parameter_is_refused() {
    assert_compiler_error(
        &program(
            TAKES_OUT,
            r#"
fn main()
    let x P = S(5, 1)
    let y P = S(5, 2)
    println(f"{x == y}")
"#,
        ),
        "MER_TYP_101",
    );
}

#[test]
fn test_an_equals_taking_an_out_parameter_is_an_ordinary_method() {
    assert_runs_with_output(
        &program(
            TAKES_OUT,
            r#"
fn main()
    let x = P(5)
    var y = P(5)
    let s P = S(7, 1)
    var t P = S(3, 2)
    let first = x.equals(out y)
    let second = s.equals(out t)
    println(f"{first},{y.a},{second},{t.a}")
"#,
        ),
        "false,7,true,7",
    );
}

#[test]
fn test_equality_on_a_class_whose_equals_declares_a_type_parameter_is_refused() {
    assert_compiler_error(
        &program(
            r#"
class P
    var a int
    fn init(a int)
        self.a = a
    fn equals<U>(other P) bool
        return self.a == other.a

class S extends P
    var b int
    fn init(a int, b int)
        super.init(a)
        self.b = b
"#,
            r#"
fn main()
    let x = P(5)
    let y = P(5)
    println(f"{x == y}")
"#,
        ),
        "MER_TYP_101",
    );
}

/// A class whose `equals` takes a trait it implements: `==` runs it.
const TAKES_ITS_TRAIT: &str = r#"
trait Shape
    fn area() int

class Sq implements Shape
    var s int
    fn init(s int)
        self.s = s
    fn area() int
        return self.s * self.s
    fn equals(other Shape) bool
        return self.area() == other.area()
    fn hash() int
        return self.s
"#;

#[test]
fn test_a_set_and_a_map_match_elements_through_an_equals_taking_a_trait_the_class_implements() {
    assert_runs_with_output(
        &program(
            TAKES_ITS_TRAIT,
            r#"
fn main()
    println(f"{Sq(2) == Sq(2)},{Sq(2) == Sq(3)}")
    let st = {Sq(2), Sq(2), Sq(3)}
    println(f"{st.length()},{st.contains(Sq(3))},{st.contains(Sq(5))}")
    var m = {Sq(2): "a", Sq(3): "b"}
    m[Sq(2)] = "c"
    println(f"{m.length()},{m[Sq(2)]}")
"#,
        ),
        "true,false\n2,true,false\n2,c",
    );
}
