// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Which `equals` a container's thunk matches two class elements through.
//! It is the `equals` `==` runs on the class and nothing else, so a method
//! named `equals` that `==` does not run is never handed two elements.

use crate::type_checker::utils::{type_checker_error_test, type_checker_result};
use miri::type_checker::thunk_methods::{thunk_body, ThunkQuestion};

/// The class or trait declaring the `equals` a container's thunk calls for
/// elements of `class`, or `None` when no thunk calls one.
fn thunk_equals(source: &str, class: &str) -> Option<String> {
    let result = type_checker_result(source);
    let definitions = result.type_checker.type_definitions();
    thunk_body(class, ThunkQuestion::Equals, definitions).map(|(declaring, _)| declaring.into())
}

const BOX_AT_OWN_ARGUMENTS: &str = r#"
class Box<T>
    var v int
    fn init(v int)
        self.v = v
    fn equals(other Box<T>) bool
        return self.v == other.v

fn main()
    println(f"{Box<String>(1) == Box<String>(1)}")
"#;

const BOX_AT_OTHER_ARGUMENTS: &str = r#"
class Box<T>
    var v int
    fn init(v int)
        self.v = v
    fn equals(other Box<int>) bool
        return self.v == other.v

fn main()
    println(f"{Box<String>(1).equals(Box<int>(1))}")
"#;

#[test]
fn a_generic_class_equals_taking_itself_at_its_own_arguments_matches_elements() {
    assert_eq!(
        thunk_equals(BOX_AT_OWN_ARGUMENTS, "Box").as_deref(),
        Some("Box")
    );
}

#[test]
fn a_generic_class_equals_taking_itself_at_other_arguments_matches_no_elements() {
    assert_eq!(thunk_equals(BOX_AT_OTHER_ARGUMENTS, "Box"), None);
}

#[test]
fn equality_on_a_generic_class_whose_equals_takes_it_at_other_arguments_is_refused() {
    type_checker_error_test(
        &BOX_AT_OTHER_ARGUMENTS.replace(
            "Box<String>(1).equals(Box<int>(1))",
            "Box<String>(1) == Box<String>(1)",
        ),
        "has no equality",
    );
}

const ANCESTORS: &str = r#"
class Base<T>
    var v int
    fn init(v int)
        self.v = v

class Child<T> extends Base<T>
    fn init(v int)
        super.init(v)
    fn equals(other Base<T>) bool
        return self.v == other.v

class Odd<T> extends Base<T>
    fn init(v int)
        super.init(v)
    fn equals(other Base<int>) bool
        return self.v == other.v

fn main()
    println(f"{Child<String>(1) == Child<String>(1)}")
    println(f"{Odd<String>(1).equals(Base<int>(1))}")
"#;

#[test]
fn an_equals_taking_an_ancestor_at_the_arguments_its_extends_clause_gives_matches_elements() {
    assert_eq!(thunk_equals(ANCESTORS, "Child").as_deref(), Some("Child"));
}

#[test]
fn an_equals_taking_an_ancestor_at_other_arguments_matches_no_elements() {
    assert_eq!(thunk_equals(ANCESTORS, "Odd"), None);
}

#[test]
fn an_equals_declaring_its_own_type_parameter_matches_no_elements() {
    let source = r#"
class P
    var a int
    fn init(a int)
        self.a = a
    fn equals<U>(other P) bool
        return self.a == other.a

fn main()
    println(f"{P(1).equals<int>(P(1))}")
"#;
    assert_eq!(thunk_equals(source, "P"), None);
}
