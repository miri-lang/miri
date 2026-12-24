// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A generic body compiled at a trait reads its type parameter at that
//! trait. When a class implementing the trait runs a drop hook, a value held
//! at the trait is a resource, so the copy moves what it keeps exactly as the
//! same body written at the trait without generics does: one holder, and the
//! hook runs where the copy's new owner ends. A later use of a value the copy
//! kept is refused, naming the copy. Every run reads the exact order of the
//! hooks' output under the heap guard, with the check that a hooked value
//! never gains a second holder on.

use super::super::utils::*;

const TRAY: &str = r#"
use system.collections.list

trait Tray
    fn label() int

class Lid implements Tray
    public var id int
    fn init(id int)
        self.id = id
    fn label() int
        return self.id
    fn drop(self)
        println(f"closed {self.id}")

class Open implements Tray
    public var id int
    fn init(id int)
        self.id = id
    fn label() int
        return self.id
"#;

fn with_tray(program: &str) -> String {
    format!("{TRAY}\n{program}")
}

/// A generic function storing its parameter in a list that ends inside the
/// body, called at a trait a hooked class implements, runs the hook where
/// the list ends, before the function returns, for a binding and for a
/// temporary alike. A class running no hook passes through the same copy.
#[test]
fn a_generic_function_at_a_trait_with_a_hooked_class_moves_what_it_keeps() {
    assert_heap_guard_output(
        &with_tray(
            r#"
fn keep_param<T>(x T)
    if true
        var items = List<T>()
        items.push(x)
        println("inner")
    println("leaving keep_param")

fn main()
    let t Tray = Lid(1)
    keep_param(t)
    let l Tray = Lid(2)
    keep_param<Tray>(l)
    let o Tray = Open(3)
    keep_param(o)
    println("end")
"#,
        ),
        "inner\nclosed 1\nleaving keep_param\ninner\nclosed 2\nleaving keep_param\ninner\nleaving keep_param\nend",
    );
}

/// A method of a generic class instantiated at a trait a hooked class
/// implements binds its parameter to a local and hands that on to a method
/// keeping it: the local moves, so the hook runs inside the keeping method
/// where its list ends, as it does when the class is written at the trait
/// without generics.
#[test]
fn a_generic_class_method_at_a_trait_with_a_hooked_class_moves_its_own_binding() {
    assert_heap_guard_output(
        &with_tray(
            r#"
class Bin<T>
    var n int
    fn init()
        self.n = 0
    fn put(x T)
        if true
            var items = List<T>()
            items.push(x)
            println("put")
        println("leaving put")
    fn relay_to(x T)
        let held = x
        self.put(held)
        println("leaving relay_to")

fn main()
    let b = Bin<Tray>()
    let t Tray = Lid(1)
    b.relay_to(t)
    b.relay_to(Lid(2))
    let o Tray = Open(3)
    b.relay_to(o)
    println("end")
"#,
        ),
        "put\nclosed 1\nleaving put\nleaving relay_to\nput\nclosed 2\nleaving put\nleaving relay_to\nput\nleaving put\nleaving relay_to\nend",
    );
}

/// A generic function reading its parameter after a store that keeps it is
/// refused where it is compiled at a trait a hooked class implements: the
/// store took the value there.
#[test]
fn a_generic_function_using_a_kept_value_again_is_refused_at_a_hooked_trait() {
    let program = with_tray(
        r#"
fn keep_param<T>(x T) List<T>
    var items = List<T>()
    items.push(x)
    var more = List<T>()
    more.push(x)
    return items

fn main()
    let t Tray = Lid(1)
    let kept = keep_param(t)
    println(f"{kept.length()}")
"#,
    );
    let refusal = assert_refused_at(&program, "MER_OWN_003", "more.push(x)");
    assert_compiled_at_tray(&refusal);
}

/// A method of a generic class reading its own binding again after handing
/// it to a keeper is refused where the class is instantiated at a trait a
/// hooked class implements.
#[test]
fn a_generic_class_method_using_a_kept_binding_again_is_refused_at_a_hooked_trait() {
    let program = with_tray(
        r#"
class Bin<T>
    var items List<T>
    var spare List<T>
    fn init()
        self.items = List<T>()
        self.spare = List<T>()
    fn relay_to(x T)
        let held = x
        self.items.push(held)
        self.spare.push(held)

fn main()
    var b = Bin<Tray>()
    b.relay_to(Lid(1))
"#,
    );
    let refusal = assert_refused_at(&program, "MER_OWN_003", "self.spare.push(held)");
    assert_compiled_at_tray(&refusal);
}

/// The refusal names the copy that makes the value a resource.
fn assert_compiled_at_tray(refusal: &miri::diagnostics::json::JsonDiagnostic) {
    assert!(
        (refusal.message).contains("the body is compiled at `Tray`, where the value is a resource"),
        "{refusal:#?}"
    );
}

/// At a trait no class running a hook implements, the value held at the
/// trait is no resource: the same body storing it twice compiles and runs.
#[test]
fn a_generic_function_at_a_trait_with_no_hooked_class_keeps_lending() {
    assert_heap_guard_output(
        r#"
use system.collections.list

trait Shape
    fn area() int

class Square implements Shape
    public var side int
    fn init(side int)
        self.side = side
    fn area() int
        return self.side * self.side

fn twice<T>(x T) List<T>
    var items = List<T>()
    items.push(x)
    items.push(x)
    return items

fn main()
    let s Shape = Square(3)
    let both = twice(s)
    println(f"{both.length()} {s.area()}")
"#,
        "2 9",
    );
}
