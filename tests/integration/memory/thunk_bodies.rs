// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The bodies a container's runtime thunk calls are the ones the ownership
//! verdict refuses to let keep a value, and no others. Each case pairs the
//! two sides of the one answer: a body a thunk reaches runs when the
//! container asks it, and the same body keeping a value is refused with
//! MER_OWN_006; a body no thunk reaches keeps what it is handed like any
//! method.

use super::super::utils::*;

const BASE: &str = r#"
use system.collections.set

struct Shelf
    slot Base?

class Base
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"dropped {self.id}")
    public fn equals(other Base) bool
        println("base equals")
        return self.id == other.id
    public fn hash() int
        return 0
"#;

const KEEPING_SUB: &str = r#"
class Sub extends Base
    fn init(id int)
        super.init(id)
    public fn equals(other Base) bool
        println("sub equals")
        let _kept = Shelf(slot: Some(other))
        return false
    public fn hash() int
        return 0
"#;

const LENDING_SUB: &str = r#"
class Sub extends Base
    fn init(id int)
        super.init(id)
    public fn equals(other Base) bool
        println("sub equals")
        return false
    public fn hash() int
        return 0
"#;

fn with_base_and(sub: &str, program: &str) -> String {
    format!("{BASE}\n{sub}\n{program}")
}

/// A set of the base type matches two instances of one subclass through the
/// subclass's own `equals`, reached through the base's vtable slot, so an
/// override taking the base type is a body a thunk calls and may keep
/// nothing it is handed.
#[test]
fn an_override_a_base_set_reaches_through_the_slot_is_refused_when_it_keeps() {
    assert_compiler_error(
        &with_base_and(
            KEEPING_SUB,
            r#"
fn main()
    var s = Set<Base>()
    s.add(Sub(1))
    println(f"{s.length()}")
"#,
        ),
        "'Sub.equals' keeps 'other'",
    );
}

/// The override a set of the base type reaches through the slot runs when
/// the set matches two instances of the subclass.
#[test]
fn a_base_set_runs_the_override_of_its_elements_runtime_class() {
    assert_heap_guard_output(
        &with_base_and(
            LENDING_SUB,
            r#"
fn main()
    var s = Set<Base>()
    s.add(Sub(1))
    s.add(Sub(1))
    println(f"{s.length()}")
"#,
        ),
        "sub equals\n2\ndropped 1\ndropped 1",
    );
}

/// A set of the subclass matches its elements as `==` compares them: through
/// the subclass's own `equals`, which takes the base type and so accepts
/// every subclass element.
#[test]
fn a_set_of_the_subclass_calls_an_override_taking_the_base_type() {
    assert_heap_guard_output(
        &with_base_and(
            LENDING_SUB,
            r#"
fn main()
    var s = Set<Sub>()
    s.add(Sub(1))
    s.add(Sub(1))
    println(f"{s.length()}")
"#,
        ),
        "sub equals\n2\ndropped 1\ndropped 1",
    );
}

/// A trait's default `equals` is the body a set calls for a class taking
/// it, compiled under that class.
#[test]
fn a_set_matches_through_a_trait_default_equals() {
    assert_heap_guard_output(
        r#"
use system.collections.set

trait Same
    public fn key() int
    public fn equals(other Self) bool
        println("same")
        return self.key() == other.key()

class Tag implements Same
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"dropped {self.id}")
    public fn key() int
        return self.id
    public fn hash() int
        return 0

fn main()
    var s = Set<Tag>()
    s.add(Tag(1))
    s.add(Tag(1))
    println(f"{s.length()}")
"#,
        "same\ndropped 1\n1\ndropped 1",
    );
}

/// A trait's default `clone` keeping its receiver is refused at the trait,
/// since a container copies the class taking it through that default.
#[test]
fn a_trait_default_clone_keeping_its_receiver_is_refused_at_the_trait() {
    assert_compiler_error(
        r#"
use system.memory
use system.collections.list

trait Twin extends Cloneable
    public fn clone() Self
        return self

class Tag implements Twin
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"dropped {self.id}")

fn main()
    let xs = List<Tag>([Tag(1)])
    println(f"{xs[0].id}")
"#,
        "'Twin.clone' keeps 'self'",
    );
}

/// An abstract class has no instance of its own to copy, and every concrete
/// class below it declares its own `clone`, so the abstract class's `clone`
/// is no body a container calls: it may keep its receiver, and a list of
/// the concrete class copies through the concrete `clone`.
#[test]
fn an_abstract_cloneable_class_may_keep_in_its_own_clone() {
    assert_heap_guard_output(
        r#"
use system.memory
use system.collections.list

abstract class Base implements Cloneable
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"dropped {self.id}")
    public fn clone() Self
        return self

class Sub extends Base
    fn init(id int)
        super.init(id)
    public fn clone() Self
        println("sub clone")
        return Sub(self.id + 10)

fn main()
    let xs = List<Sub>([Sub(1)])
    let ys = xs.clone()
    println(f"{ys[0].id}")
"#,
        "sub clone\n11\ndropped 11\ndropped 1",
    );
}

/// A sorted container orders through `compare`, lending both elements.
#[test]
fn a_compare_keeping_its_parameter_is_refused() {
    assert_compiler_error(
        r#"
use system.ops

struct Shelf
    slot Tag?

class Tag implements Comparable
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"dropped {self.id}")
    public fn compare(other Tag) int
        let _kept = Shelf(slot: Some(other))
        return 0

fn main()
    println(f"{Tag(1).id}")
"#,
        "'Tag.compare' keeps 'other'",
    );
}

/// A set places a class declaring `equals` by its `hash`, lending the
/// element.
#[test]
fn a_hash_keeping_its_receiver_is_refused() {
    assert_compiler_error(
        r#"
struct Shelf
    slot Tag?

class Tag
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"dropped {self.id}")
    public fn equals(other Tag) bool
        return self.id == other.id
    public fn hash() int
        let _kept = Shelf(slot: Some(self))
        return 0

fn main()
    println(f"{Tag(1).id}")
"#,
        "'Tag.hash' keeps 'self'",
    );
}

/// `==` calls the same `equals` a container does, so a keeping `equals` the
/// program reaches only through the operator is refused alike.
#[test]
fn an_equals_keeping_its_parameter_is_refused_when_only_the_operator_calls_it() {
    assert_compiler_error(
        r#"
struct Shelf
    slot Tag?

class Tag
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"dropped {self.id}")
    public fn equals(other Tag) bool
        let _kept = Shelf(slot: Some(other))
        return true

fn main()
    let a = Tag(1)
    let b = Tag(2)
    println(f"{a == b}")
"#,
        "MER_OWN_006",
    );
}

/// `<` calls the `compare` a sorted container does.
#[test]
fn a_compare_keeping_its_parameter_is_refused_when_only_the_operator_calls_it() {
    assert_compiler_error(
        r#"
use system.ops

struct Shelf
    slot Tag?

class Tag implements Comparable
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"dropped {self.id}")
    public fn compare(other Tag) int
        let _kept = Shelf(slot: Some(other))
        return 0

fn main()
    let a = Tag(1)
    let b = Tag(2)
    println(f"{a < b}")
"#,
        "MER_OWN_006",
    );
}
