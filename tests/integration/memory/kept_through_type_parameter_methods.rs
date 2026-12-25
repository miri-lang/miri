// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A generic body handing a parameter to a method called on a value of one
//! of its type parameters keeps that parameter exactly at the copies whose
//! type argument runs a method keeping it. There the caller's argument is
//! the callee's: a later use is refused, and its hook runs once, where the
//! keeper lets it go. At a copy whose method only reads it, the argument
//! stays the caller's. A caller handing its own parameter on to such a body
//! at a keeping type keeps it too, and a generic caller binding the body's
//! type parameter to one of its own keeps it at its own keeping copies. Every
//! run is under the heap guard, with the check that a hooked value never
//! gains a second holder on.

use super::super::utils::*;

const PRELUDE: &str = r#"use system.collections.list

class Shown
    var n int
    fn drop(self)
        println(f"drop {self.n}")

trait Stash
    fn stash(x Shown) int

class Keeper implements Stash
    var kept List<Shown>
    fn init()
        self.kept = List<Shown>()
    public fn stash(x Shown) int
        self.kept.push(x)
        return self.kept.length()

class Looker implements Stash
    fn init()
        return
    public fn stash(x Shown) int
        return x.n

fn hand<U implements Stash>(u U, x Shown) int
    return u.stash(x)

fn wrap(x Shown) int
    return hand(Keeper(), x)

fn hand_on<V implements Stash>(v V, x Shown) int
    return hand(v, x)

class Holder<U implements Stash>
    var u U
    fn init(u U)
        self.u = u
    public fn give(x Shown) int
        return self.u.stash(x)

trait Giver
    fn give(x Shown) int

class Passer<U implements Stash> implements Giver
    var u U
    fn init(u U)
        self.u = u
    public fn give(x Shown) int
        return self.u.stash(x)
"#;

fn with_prelude(main: &str) -> String {
    format!("{PRELUDE}\n{main}")
}

/// At `Keeper` the copy of `hand` keeps what it is handed: the hook runs
/// once, when the keeper holding it is released.
#[test]
fn a_generic_body_handing_a_parameter_to_a_keeping_method_takes_it() {
    assert_heap_guard_output(
        &with_prelude(
            r#"
fn main()
    if true
        let b = Shown(n: 1)
        let k = Keeper()
        println(f"kept {hand(k, b)}")
        println("after keeper")
    println("end")
"#,
        ),
        "kept 1\nafter keeper\ndrop 1\nend",
    );
}

/// The argument a keeping copy takes is the callee's, so a later use of it
/// is refused.
#[test]
fn a_use_after_handing_to_a_keeping_copy_is_refused() {
    assert_refused_at(
        &with_prelude(
            r#"
fn main()
    let b = Shown(n: 1)
    println(f"kept {hand(Keeper(), b)}")
    println(f"use {b.n}")
"#,
        ),
        "MER_OWN_003",
        "use {b.n}",
    );
}

/// At `Looker` the copy only reads what it is handed, which stays the
/// caller's: usable after the call, its hook running where its binding
/// ends.
#[test]
fn a_generic_body_handing_a_parameter_to_a_reading_method_lends_it() {
    assert_heap_guard_output(
        &with_prelude(
            r#"
fn main()
    if true
        let c = Shown(n: 2)
        println(f"look {hand(Looker(), c)}")
        println(f"still {c.n}")
    println("end")
"#,
        ),
        "look 2\nstill 2\ndrop 2\nend",
    );
}

/// A function handing its parameter on to the keeping copy keeps it, so its
/// own caller hands the argument over.
#[test]
fn a_caller_handing_its_parameter_to_a_keeping_copy_takes_it() {
    assert_heap_guard_output(
        &with_prelude(
            r#"
fn main()
    if true
        let b = Shown(n: 1)
        println(f"wrap {wrap(b)}")
        println("after wrap")
    println("end")
"#,
        ),
        "drop 1\nwrap 1\nafter wrap\nend",
    );
}

/// A use after handing the argument to such a caller is refused.
#[test]
fn a_use_after_handing_to_a_caller_of_a_keeping_copy_is_refused() {
    assert_refused_at(
        &with_prelude(
            r#"
fn main()
    let b = Shown(n: 1)
    println(f"wrap {wrap(b)}")
    println(f"use {b.n}")
"#,
        ),
        "MER_OWN_003",
        "use {b.n}",
    );
}

/// A method of a generic class handing its parameter to its type
/// parameter's method keeps it at the instance whose method keeps it.
#[test]
fn a_generic_class_method_handing_to_a_keeping_method_takes_it() {
    assert_heap_guard_output(
        &with_prelude(
            r#"
fn main()
    if true
        let h = Holder<Keeper>(Keeper())
        if true
            let c = Shown(n: 2)
            println(f"give {h.give(c)}")
            println("after give")
        println("holder lives")
    println("end")
"#,
        ),
        "give 1\nafter give\nholder lives\ndrop 2\nend",
    );
}

/// A use after handing the argument to the keeping instance is refused.
#[test]
fn a_use_after_handing_to_a_keeping_instance_is_refused() {
    assert_refused_at(
        &with_prelude(
            r#"
fn main()
    let h = Holder<Keeper>(Keeper())
    let c = Shown(n: 2)
    println(f"give {h.give(c)}")
    println(f"use {c.n}")
"#,
        ),
        "MER_OWN_003",
        "use {c.n}",
    );
}

/// At the instance whose method only reads it, the argument stays the
/// caller's.
#[test]
fn a_generic_class_method_handing_to_a_reading_method_lends_it() {
    assert_heap_guard_output(
        &with_prelude(
            r#"
fn main()
    if true
        let h = Holder<Looker>(Looker())
        let c = Shown(n: 3)
        println(f"give {h.give(c)}")
        println(f"still {c.n}")
    println("end")
"#,
        ),
        "give 3\nstill 3\ndrop 3\nend",
    );
}

/// A generic function binding `hand`'s type parameter to its own keeps what
/// it hands on at its copies whose type argument's method keeps it, and
/// lends it at the others.
#[test]
fn a_generic_caller_relaying_to_a_keeping_copy_takes_it_and_to_a_reading_one_lends_it() {
    assert_heap_guard_output(
        &with_prelude(
            r#"
fn main()
    if true
        let b = Shown(n: 1)
        let k = Keeper()
        println(f"kept {hand_on(k, b)}")
        println("after keeper")
    if true
        let c = Shown(n: 2)
        println(f"look {hand_on(Looker(), c)}")
        println(f"still {c.n}")
    println("end")
"#,
        ),
        "kept 1\nafter keeper\ndrop 1\nlook 2\nstill 2\ndrop 2\nend",
    );
}

/// A use after handing the argument to a generic caller's keeping copy is
/// refused.
#[test]
fn a_use_after_relaying_to_a_keeping_copy_is_refused() {
    assert_refused_at(
        &with_prelude(
            r#"
fn main()
    let b = Shown(n: 1)
    println(f"kept {hand_on(Keeper(), b)}")
    println(f"use {b.n}")
"#,
        ),
        "MER_OWN_003",
        "use {b.n}",
    );
}

/// A call through a trait's slot follows the slot, which owns what some body
/// filling it keeps: the instance whose method keeps the argument takes it,
/// and the one whose method only reads it releases it once the call
/// returns.
#[test]
fn a_call_through_a_slot_some_copy_keeps_at_hands_the_argument_over() {
    assert_heap_guard_output(
        &with_prelude(
            r#"
fn main()
    if true
        let g Giver = Passer<Keeper>(Keeper())
        let c = Shown(n: 4)
        println(f"give {g.give(c)}")
        println("after give")
    if true
        let g Giver = Passer<Looker>(Looker())
        let c = Shown(n: 5)
        println(f"give {g.give(c)}")
        println("after give")
    println("end")
"#,
        ),
        "give 1\nafter give\ndrop 4\ndrop 5\ngive 5\nafter give\nend",
    );
}

/// A generic class whose hook hands `self` on to a generic function, or to
/// a method of its own, that hands it to a method of the class's type
/// parameter. `body` is the hook's one statement and `instance` the line
/// building the instance in `main`.
fn relaying_hook(body: &str, instance: &str) -> String {
    format!(
        r#"use system.collections.list

trait Shown
    fn id() int

trait Stash
    fn stash(x Shown) int

class Keeper implements Stash
    var kept List<Shown>
    fn init()
        self.kept = List<Shown>()
    public fn stash(x Shown) int
        self.kept.push(x)
        return self.kept.length()

class Looker implements Stash
    fn init()
        return
    public fn stash(x Shown) int
        return x.id()

fn hand<U implements Stash>(u U, x Shown) int
    return u.stash(x)

class Box<T implements Stash> implements Shown
    public var item T
    public var n int
    fn init(item T, n int)
        self.item = item
        self.n = n
    public fn id() int
        return self.n
    fn relay() int
        let it = self.item
        return it.stash(self)
    fn drop(self)
        println(f"relayed {{{body}}}")

fn main()
    let _b = {instance}
    println("made")
"#
    )
}

/// The hook handing `self` to `hand` at `Box<Keeper>` keeps it through
/// `Keeper.stash`, so it is refused at that instance.
#[test]
fn a_hook_handing_self_through_a_generic_function_to_a_keeping_method_is_refused() {
    let source = relaying_hook("hand(self.item, self)", "Box<Keeper>(Keeper(), 2)");
    let diagnostic = assert_refused_at(&source, "MER_OWN_007", "hand(self.item, self)");
    assert!(
        diagnostic.message.contains("Box<Keeper>"),
        "the refusal names the instance: {diagnostic:#?}"
    );
}

/// The same hook at `Box<Looker>` only lends `self`, and runs once.
#[test]
fn a_hook_handing_self_through_a_generic_function_to_a_reading_method_runs() {
    assert_heap_guard_output(
        &relaying_hook("hand(self.item, self)", "Box<Looker>(Looker(), 1)"),
        "made\nrelayed 1",
    );
}

/// The hook calling a method of its own that hands `self` to the type
/// parameter's method keeps it at `Box<Keeper>`, and is refused there.
#[test]
fn a_hook_relaying_self_through_its_own_method_to_a_keeping_method_is_refused() {
    let source = relaying_hook("self.relay()", "Box<Keeper>(Keeper(), 2)");
    let diagnostic = assert_refused_at(&source, "MER_OWN_007", "self.relay()");
    assert!(
        diagnostic.message.contains("Box<Keeper>"),
        "the refusal names the instance: {diagnostic:#?}"
    );
}

/// The same hook at `Box<Looker>` only lends `self`, and runs once.
#[test]
fn a_hook_relaying_self_through_its_own_method_to_a_reading_method_runs() {
    assert_heap_guard_output(
        &relaying_hook("self.relay()", "Box<Looker>(Looker(), 1)"),
        "made\nrelayed 1",
    );
}
