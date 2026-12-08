// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A class may declare a field and a method of the same name: a call
//! `x.name(...)` reaches the method, and `x.name` without a call reads the
//! field.

use super::utils::*;

#[test]
fn test_call_reaches_public_method_beside_private_field_of_same_name() {
    assert_runs_with_output(
        r#"
class Counter
    private var count int

    fn init()
        self.count = 3

    public fn count() int
        self.count

fn main()
    let counter = Counter()
    println(f"{counter.count()}")
"#,
        "3",
    );
}

#[test]
fn test_public_field_and_same_named_method_are_each_reached_by_their_spelling() {
    assert_runs_with_output(
        r#"
class Counter
    public var count int

    public fn count() int
        self.count * 10

fn main()
    let counter = Counter(count: 4)
    println(f"{counter.count} {counter.count()}")
"#,
        "4 40",
    );
}

#[test]
fn test_self_call_inside_the_class_reaches_the_method_not_the_field() {
    assert_runs_with_output(
        r#"
class Counter
    private var count int

    fn init()
        self.count = 2

    public fn count() int
        self.count + 1

    public fn doubled() int
        self.count() * 2

fn main()
    let counter = Counter()
    println(f"{counter.doubled()}")
"#,
        "6",
    );
}

#[test]
fn test_call_reaches_inherited_method_beside_subclass_field_of_same_name() {
    assert_runs_with_output(
        r#"
class Base
    public fn size() int
        7

class Child extends Base
    public var size int

fn main()
    let child = Child(size: 1)
    println(f"{child.size} {child.size()}")
"#,
        "1 7",
    );
}

#[test]
fn test_call_to_private_field_without_a_method_is_still_refused_as_private() {
    assert_compiler_error(
        r#"
class Counter
    private var count int

    fn init()
        self.count = 3

fn main()
    let counter = Counter()
    println(f"{counter.count()}")
"#,
        "Field 'count' of class 'Counter' is Private",
    );
}

#[test]
fn test_read_reaches_inherited_field_beside_subclass_method_of_same_name() {
    assert_runs_with_output(
        r#"
class Base
    public var count int

class Child extends Base
    public fn count() int
        self.count + 100

fn main()
    let c = Child(count: 1)
    println(f"{c.count} {c.count()}")
"#,
        "1 101",
    );
}

#[test]
fn test_mutating_method_beside_same_named_field_writes_the_field() {
    assert_runs_with_output(
        r#"
class Counter
    private var count int

    fn init()
        self.count = 0

    public fn count() int
        self.count += 1
        self.count

fn main()
    var c = Counter()
    c.count()
    c.count()
    println(f"{c.count()}")
"#,
        "3",
    );
}
