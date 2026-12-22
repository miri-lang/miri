// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! How `==` on a class reaches its `equals`: a class no class extends calls
//! its `equals` directly, and a class other classes extend compares the two
//! runtime classes first, then calls the runtime class's `equals` through
//! its vtable slot.

use miri::mir::{Body, Rvalue, StatementKind, TerminatorKind};
use miri::pipeline::Pipeline;

const BASE: &str = r#"
class Named implements Equatable
    var name String
    fn init(name String)
        self.name = name
"#;

const SUBCLASS: &str = r#"
class Tagged extends Named
    var tag int
    fn init(name String, tag int)
        super.init(name)
        self.tag = tag
"#;

const MAIN: &str = r#"
fn main()
    let x = Named("a")
    let y = Named("a")
    println(f"{x == y}")
    println(f"{x.equals(y)}")
"#;

/// The body of `main` that `source` lowers to.
fn main_body(source: &str) -> Body {
    Pipeline::new()
        .get_mir_bodies_with_rc(source)
        .expect("pipeline should lower the program")
        .into_iter()
        .find(|(symbol, _)| symbol.ends_with("main"))
        .map(|(_, body)| body)
        .expect("the program has a main")
}

/// How many runtime class comparisons `body` makes.
fn same_class_count(body: &Body) -> usize {
    (body.basic_blocks.iter())
        .flat_map(|block| &block.statements)
        .filter(|statement| {
            matches!(
                &statement.kind,
                StatementKind::Assign(_, Rvalue::SameClass(..))
                    | StatementKind::Reassign(_, Rvalue::SameClass(..))
            )
        })
        .count()
}

/// How many calls through a vtable slot `body` makes.
fn virtual_call_count(body: &Body) -> usize {
    (body.basic_blocks.iter())
        .filter_map(|block| block.terminator.as_ref())
        .filter(|terminator| matches!(terminator.kind, TerminatorKind::VirtualCall { .. }))
        .count()
}

#[test]
fn equality_on_a_class_nothing_extends_calls_its_equals_directly() {
    let body = main_body(&format!("{BASE}\n{MAIN}"));
    assert_eq!(same_class_count(&body), 0);
    assert_eq!(virtual_call_count(&body), 0);
}

#[test]
fn equality_on_an_extended_class_checks_the_runtime_class_before_a_virtual_equals() {
    let body = main_body(&format!("{BASE}\n{SUBCLASS}\n{MAIN}"));
    assert_eq!(
        same_class_count(&body),
        2,
        "one check for `==`, one for `.equals`"
    );
    assert_eq!(virtual_call_count(&body), 2);
}

const HASHED_BASE: &str = r#"
class Named
    var name String
    fn init(name String)
        self.name = name
    public fn equals(other Named) bool
        return self.name == other.name
    public fn hash() int
        return self.name.hash()
"#;

const SUBCLASS_WITH_OWN_PAIR: &str = r#"
class Sized extends Named
    fn init(name String)
        super.init(name)
    public fn equals(other Named) bool
        return self.name.length() == other.name.length()
    public fn hash() int
        return self.name.length()
"#;

const SET_MAIN: &str = r#"
use system.collections.set

fn main()
    var names = Set<Named>()
    names.add(Named("a"))
    println(f"{names.length()}")
"#;

/// The body `source` lowers under the link name ending in `suffix`.
fn body_ending_in(source: &str, suffix: &str) -> Body {
    let bodies = Pipeline::new()
        .get_mir_bodies_with_rc(source)
        .expect("pipeline should lower the program");
    let names: Vec<String> = bodies.iter().map(|(symbol, _)| symbol.clone()).collect();
    bodies
        .into_iter()
        .find(|(symbol, _)| symbol.ends_with(suffix))
        .map(|(_, body)| body)
        .unwrap_or_else(|| panic!("no body ends in `{suffix}` among {names:?}"))
}

#[test]
fn a_set_of_a_class_nothing_extends_matches_and_hashes_by_direct_calls() {
    let source = format!("{HASHED_BASE}\n{SET_MAIN}");
    let equality = body_ending_in(&source, "Named.$equals");
    assert_eq!(same_class_count(&equality), 0);
    assert_eq!(virtual_call_count(&equality), 0);
    let hash = body_ending_in(&source, "Named.$hash");
    assert_eq!(same_class_count(&hash), 0);
    assert_eq!(virtual_call_count(&hash), 0);
}

#[test]
fn a_set_of_an_extended_class_checks_the_runtime_class_and_hashes_through_the_slot() {
    let source = format!("{HASHED_BASE}\n{SUBCLASS_WITH_OWN_PAIR}\n{SET_MAIN}");
    let equality = body_ending_in(&source, "Named.$equals");
    assert_eq!(same_class_count(&equality), 1);
    assert_eq!(virtual_call_count(&equality), 1);
    let hash = body_ending_in(&source, "Named.$hash");
    assert_eq!(same_class_count(&hash), 0, "a hash reads no runtime class");
    assert_eq!(virtual_call_count(&hash), 1);
}

const NARROWED_LEAF: &str = r#"
class Named
    var name String
    fn init(name String)
        self.name = name
    public fn equals(other Named) bool
        return self.name == other.name
    public fn hash() int
        return self.name.hash()

class Tagged extends Named
    var tag int
    fn init(name String, tag int)
        super.init(name)
        self.tag = tag
    public fn equals(other Self) bool
        return super.equals(other) and self.tag == other.tag
    public fn hash() int
        return super.hash()

fn eq<T extends Named>(a T, b Named) bool
    return a.equals(b)

fn main()
    println(f"{eq(Tagged('a', 1), Named('a'))}")
"#;

#[test]
fn an_equals_call_at_a_leaf_given_a_base_held_value_checks_the_runtime_class_first() {
    let copy = body_ending_in(NARROWED_LEAF, "eq$Tagged");
    assert_eq!(same_class_count(&copy), 1);
    assert_eq!(
        virtual_call_count(&copy),
        0,
        "a leaf receiver runs its own `equals`, called directly"
    );
}

#[test]
fn an_equals_call_on_two_values_of_one_leaf_class_calls_its_equals_directly() {
    let source = format!("{HASHED_BASE}\n{SUBCLASS_WITH_OWN_PAIR}\n{LEAF_MAIN}");
    let body = main_body(&source);
    assert_eq!(same_class_count(&body), 0);
    assert_eq!(virtual_call_count(&body), 0);
}

const LEAF_MAIN: &str = r#"
fn main()
    let x = Sized("a")
    let y = Sized("b")
    println(f"{x == y},{x.equals(y)}")
"#;
