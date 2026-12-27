// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A resource binding handed to a parameter written at a trait it implements,
//! or at a class it extends, is that very instance seen at the parameter's
//! type. A callee that only lends the parameter borrows the binding's own
//! reference: the binding stays the caller's and its hook runs where the
//! binding's scope ends. A funded copy would be a second holder for the call,
//! which `MIRI_HOOK_CHECK=1` traps. A callee that keeps the parameter takes
//! the binding over. Every test reads the exact order of the hook's output.

use super::super::utils::*;

const BOX: &str = r#"
use system.collections.list

trait Shown
    fn id() int

class Box implements Shown
    public var n int
    fn init(n int)
        self.n = n
    public fn id() int
        return self.n
    fn drop(self)
        println(f"drop {self.n}")
"#;

fn with_box(program: &str) -> String {
    format!("{BOX}\n{program}")
}

#[test]
fn a_function_lent_a_binding_at_a_trait_borrows_it() {
    assert_heap_guard_output(
        &with_box(
            r#"
fn show(x Shown) int
    return x.id()

fn main()
    let a = Box(1)
    println(f"{show(a)}")
    println("end")
"#,
        ),
        "1\nend\ndrop 1",
    );
}

#[test]
fn a_method_lent_two_bindings_at_a_trait_borrows_each() {
    assert_heap_guard_output(
        &with_box(
            r#"
class Viewer
    var seen int
    fn init()
        self.seen = 0
    fn look(x Shown) int
        return x.id() + self.seen

fn main()
    let v = Viewer()
    let a = Box(1)
    let b = Box(2)
    println(f"{v.look(a) + v.look(b)}")
    println("end")
"#,
        ),
        "3\nend\ndrop 2\ndrop 1",
    );
}

#[test]
fn a_generic_function_lent_a_field_beside_its_holder_at_a_trait_borrows_both() {
    assert_heap_guard_output(
        &with_box(
            r#"
trait Stash
    fn stash(x Shown) int

class Looker implements Stash
    fn init()
        return
    public fn stash(x Shown) int
        return x.id()

class Pair implements Shown
    public var item Looker
    public var n int
    fn init(item Looker, n int)
        self.item = item
        self.n = n
    public fn id() int
        return self.n
    fn drop(self)
        println(f"drop pair {self.n}")

fn hand<U implements Stash>(u U, x Shown) int
    return u.stash(x)

fn main()
    let a = Pair(Looker(), 1)
    println(f"{hand(a.item, a)}")
    println("end")
"#,
        ),
        "1\nend\ndrop pair 1",
    );
}

#[test]
fn a_function_lent_a_binding_at_a_class_it_extends_borrows_it() {
    assert_heap_guard_output(
        r#"
class Base
    public var n int
    fn init(n int)
        self.n = n
    fn drop(self)
        println(f"drop {self.n}")

class Derived extends Base
    fn init(n int)
        super.init(n)

fn show(x Base) int
    return x.n

fn main()
    let a = Derived(1)
    println(f"{show(a)}")
    println("end")
"#,
        "1\nend\ndrop 1",
    );
}

#[test]
fn a_binding_handed_to_a_keeping_trait_parameter_is_taken_over() {
    assert_heap_guard_output(
        &with_box(
            r#"
class Shelf
    var kept List<Shown>
    fn init()
        self.kept = List<Shown>()
    fn keep(x Shown) int
        self.kept.push(x)
        return self.kept.length()

fn main()
    let s = Shelf()
    let a = Box(1)
    println(f"{s.keep(a)}")
    println("end")
"#,
        ),
        "1\nend\ndrop 1",
    );
}

#[test]
fn a_binding_read_after_a_keeping_trait_parameter_took_it_is_refused() {
    assert_compiler_error(
        &with_box(
            r#"
class Shelf
    var kept List<Shown>
    fn init()
        self.kept = List<Shown>()
    fn keep(x Shown) int
        self.kept.push(x)
        return self.kept.length()

fn main()
    let s = Shelf()
    let a = Box(1)
    println(f"{s.keep(a)}")
    println(f"{a.n}")
"#,
        ),
        "'a' was consumed by 'Shelf.keep' and cannot be used again",
    );
}
