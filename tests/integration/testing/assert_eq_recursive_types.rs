// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! `assert_eq` / `assert_ne` compare with `==`, so a value `==` cannot
//! compare member by member — a type that holds itself — is refused at the
//! call with the refusal `==` gives, and a help that names the repair:
//! defining `equals`, which both then call.

use super::utils::*;

const CHAIN: &str = r#"
use system.testing.{assert_eq, assert_ne}

enum Chain
    End
    Link(int, Chain)
"#;

#[test]
fn assert_eq_on_a_recursive_enum_is_refused_at_the_call() {
    let program = format!(
        "{CHAIN}
fn main()
    assert_eq(Chain.Link(1, Chain.End), Chain.Link(1, Chain.End))
"
    );
    let diagnostic = assert_refused_at(&program, "MER_TYP_002", "assert_eq(Chain.Link");
    assert!(
        diagnostic
            .message
            .contains("Recursive type `Chain` cannot use structural equality"),
        "the refusal is the one `==` gives: {}",
        diagnostic.message
    );
    let help = diagnostic.help.unwrap_or_default();
    assert!(
        help.contains("equals") && !help.contains("change the type"),
        "the help names `equals`, not a type change: {help}"
    );
}

#[test]
fn assert_ne_on_a_recursive_enum_is_refused_at_the_call() {
    let program = format!(
        "{CHAIN}
fn main()
    assert_ne(Chain.End, Chain.Link(1, Chain.End))
"
    );
    assert_refused_at(&program, "MER_TYP_002", "assert_ne(Chain.End");
}

#[test]
fn assert_eq_on_a_generic_recursive_enum_is_refused_at_the_call() {
    let diagnostic = assert_refused_at(
        r#"
use system.testing.{assert_eq}

enum Chain<T>
    End
    Link(T, Chain<T>)

fn main()
    assert_eq(Chain<int>.End, Chain<int>.End)
"#,
        "MER_TYP_002",
        "assert_eq(Chain<int>.End",
    );
    assert!(
        diagnostic.message.contains("Recursive type `Chain`"),
        "{}",
        diagnostic.message
    );
}

#[test]
fn equality_on_a_recursive_enum_names_equals_in_its_help() {
    let program = format!(
        "{CHAIN}
fn main()
    println(f\"{{Chain.End == Chain.End}}\")
"
    );
    let diagnostic = assert_refused_at(&program, "MER_TYP_002", "Chain.End == Chain.End");
    let help = diagnostic.help.unwrap_or_default();
    assert!(
        help.contains("equals") && !help.contains("change the type"),
        "the help names `equals`, not a type change: {help}"
    );
}

#[test]
fn assert_eq_on_a_recursive_enum_that_defines_equals_compares_with_it() {
    assert_runs_with_output(
        r#"
use system.testing.{assert_eq, assert_ne}

enum Chain
    End
    Link(int, Chain)

    public fn length() int
        match self
            Chain.End: 0
            Chain.Link(_, rest): 1 + rest.length()

    public fn equals(other Self) bool
        return self.length() == other.length()

fn main()
    assert_eq(Chain.Link(1, Chain.End), Chain.Link(2, Chain.End))
    assert_ne(Chain.End, Chain.Link(1, Chain.End))
    println("compared by equals")
"#,
        "compared by equals",
    );
}

#[test]
fn a_failing_assert_eq_shows_a_recursive_enum_to_its_first_repeat() {
    assert_runtime_error(
        r#"
use system.testing.{assert_eq}

enum Chain<T>
    End
    Link(T, Chain<T>)

    public fn equals(other Self) bool
        return false

fn main()
    assert_eq(Chain<String>.Link("a" + "b", Chain<String>.End), Chain<String>.End)
"#,
        r#"expected End, got Link("ab", …)"#,
    );
}

#[test]
fn a_failing_assert_eq_shows_a_class_holding_a_list_of_itself() {
    assert_runtime_error(
        r#"
use system.testing.{assert_eq}
use system.collections.list

class Tree
    var value int
    var children [Tree]
    fn init(value int)
        self.value = value
        self.children = List<Tree>()

    public fn equals(other Self) bool
        return self.value == other.value

fn main()
    let a = Tree(1)
    a.children.push(Tree(5))
    assert_eq(a, Tree(2))
"#,
        "expected Tree(value=2, children=List([])), got Tree(value=1, children=List([…]))",
    );
}

#[test]
fn a_failing_assert_eq_shows_nested_values_that_do_not_repeat_in_full() {
    assert_runtime_error(
        r#"
use system.testing.{assert_eq}
use system.collections.list

fn main()
    assert_eq(List([List([1, 2]), List([3])]), List([List([1, 2]), List([4])]))
"#,
        "expected List([List([1, 2]), List([4])]), got List([List([1, 2]), List([3])])",
    );
}

#[test]
fn assert_eq_in_a_generic_body_is_refused_where_it_is_instantiated_at_a_recursive_type() {
    let program = format!(
        "{CHAIN}
fn same<T>(a T, b T)
    assert_eq(a, b)

fn main()
    same(Chain.End, Chain.End)
"
    );
    let diagnostic = assert_refused_at(&program, "MER_TYP_002", "same(Chain.End");
    assert!(
        diagnostic.message.contains("Recursive type `Chain`"),
        "{}",
        diagnostic.message
    );
}
