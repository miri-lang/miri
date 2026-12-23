// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A trait default that hands its own `self` to a generic function or method.
//!
//! The default is checked once, with `Self` a parameter of the trait, so the
//! type argument the call pins is recorded at `Self`. Each class's copy of the
//! default reads that argument as the class the copy is compiled for, and the
//! callee is instantiated there rather than at `Self` itself.

use super::utils::*;

/// `discard` keeps nothing, so the call lends the receiver and the hook runs
/// where `h`'s owner ends, as it does when `main` calls `discard(h)` itself.
#[test]
fn default_hands_self_to_a_generic_function() {
    assert_heap_guard_output(
        r#"
use system.io

fn discard<T>(x T)
    return

trait Stowable
    fn put_away(self)
        println("shelved")
        discard(self)
        println("leaving put_away")

class Handle implements Stowable
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"closed {self.id}")

fn main()
    let h = Handle(1)
    h.put_away()
"#,
        "shelved\nleaving put_away\nclosed 1",
    );
}

#[test]
fn default_copies_instantiate_the_generic_function_at_each_class() {
    assert_heap_guard_output(
        r#"
use system.io

trait Labeled
    fn label() String

fn label_of<T implements Labeled>(x T) String
    return x.label()

trait Announced extends Labeled
    fn announce() String
        return label_of(self)

class Cat implements Announced
    fn init()
        return
    public fn label() String: "cat"

class Dog implements Announced
    fn init()
        return
    public fn label() String: "dog"

fn main()
    println(Cat().announce())
    println(Dog().announce())
"#,
        "cat\ndog",
    );
}

#[test]
fn default_hands_self_to_a_generic_method() {
    assert_heap_guard_output(
        r#"
use system.io

trait Labeled
    fn label() String

class Shelf
    fn init()
        return
    public fn keep<T implements Labeled>(x T) String
        return f"kept {x.label()}"

trait Kept extends Labeled
    fn store() String
        return Shelf().keep(self)

class Jar implements Kept
    fn init()
        return
    public fn label() String: "jar"

fn main()
    println(Jar().store())
"#,
        "kept jar",
    );
}

#[test]
fn default_hands_a_list_of_self_to_a_generic_function() {
    assert_heap_guard_output(
        r#"
use system.io
use system.collections.list

trait Labeled
    fn label() String

fn first_label<T implements Labeled>(xs [T]) String
    return xs[0].label()

trait Listed extends Labeled
    fn listed() String
        return first_label(List([self]))

class Pen implements Listed
    fn init()
        return
    public fn label() String: "pen"

fn main()
    println(Pen().listed())
"#,
        "pen",
    );
}

#[test]
fn default_inherited_through_a_base_class_hands_self_to_a_generic_function() {
    assert_heap_guard_output(
        r#"
use system.io

trait Labeled
    fn label() String

fn label_of<T implements Labeled>(x T) String
    return x.label()

trait Announced extends Labeled
    fn announce() String
        return label_of(self)

class Animal implements Announced
    fn init()
        return
    public fn label() String: "animal"

class Bird extends Animal
    fn init()
        super.init()
    public fn label() String: "bird"

fn main()
    println(Animal().announce())
    println(Bird().announce())
"#,
        "animal\nbird",
    );
}
