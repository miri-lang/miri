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

fn hand<U implements Stash>(u out U, x Shown) int
    return u.stash(x)

fn wrap(x Shown) int
    var k = Keeper()
    return hand(out k, x)

fn hand_on<V implements Stash>(v out V, x Shown) int
    return hand(out v, x)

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
        var k = Keeper()
        println(f"kept {hand(out k, b)}")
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
    var k = Keeper()
    println(f"kept {hand(out k, b)}")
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
        var looker = Looker()
        println(f"look {hand(out looker, c)}")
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
        var k = Keeper()
        println(f"kept {hand_on(out k, b)}")
        println("after keeper")
    if true
        let c = Shown(n: 2)
        var looker = Looker()
        println(f"look {hand_on(out looker, c)}")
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
    var k = Keeper()
    println(f"kept {hand_on(out k, b)}")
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

/// Classes reaching `give`, which `Base` declares, through their `extends`
/// clauses: `Child` passes its own parameter on, `Grand` passes its own to
/// `Child`, and `KChild` binds the base to `Keeper` though it carries no
/// parameter. `AChild` reaches the `give` the abstract `ABase` declares. `Relay` is a generic caller of `give` on a `Child` at its own
/// type parameter.
const INHERITED: &str = r#"
class Base<U implements Stash>
    var u U
    fn init(u U)
        self.u = u
    public fn give(x Shown) int
        return self.u.stash(x)

class Child<V implements Stash> extends Base<V>
    fn init(v V)
        super.init(v)

class Grand<W implements Stash> extends Child<W>
    fn init(w W)
        super.init(w)

class KChild extends Base<Keeper>
    fn init()
        super.init(Keeper())

abstract class ABase<U implements Stash>
    var u U
    fn init(u U)
        self.u = u
    public fn give(x Shown) int
        return self.u.stash(x)

class AChild<V implements Stash> extends ABase<V>
    fn init(v V)
        super.init(v)

fn relay<S implements Stash>(c out Child<S>, x Shown) int
    return c.give(x)
"#;

fn with_inherited(main: &str) -> String {
    format!("{PRELUDE}\n{INHERITED}\n{main}")
}

/// A `main` handing a fresh `Shown(n: 2)` to `give` on the instance
/// `instance` builds, which outlives it.
fn giving_through(instance: &str) -> String {
    with_inherited(&format!(
        r#"
fn main()
    if true
        let h = {instance}
        if true
            let c = Shown(n: 2)
            println(f"give {{h.give(c)}}")
            println("after give")
        println("holder lives")
    println("end")
"#
    ))
}

/// A `main` using its argument after handing it to `give` on the instance
/// `instance` builds.
fn using_after_giving_through(instance: &str) -> String {
    with_inherited(&format!(
        r#"
fn main()
    let c = Shown(n: 1)
    println(f"give {{{instance}.give(c)}}")
    println(f"use {{c.n}}")
"#
    ))
}

/// The method a child inherits runs at the base's arguments the `extends`
/// clause maps the child's onto, so at `Child<Keeper>` it keeps what it is
/// handed: the hook runs once, where the keeper lets it go.
#[test]
fn a_method_inherited_from_a_generic_base_handing_to_a_keeping_method_takes_it() {
    assert_heap_guard_output(
        &giving_through("Child<Keeper>(Keeper())"),
        "give 1\nafter give\nholder lives\ndrop 2\nend",
    );
}

/// A use after handing the argument to the inherited keeping method is
/// refused.
#[test]
fn a_use_after_handing_to_an_inherited_keeping_method_is_refused() {
    assert_refused_at(
        &using_after_giving_through("Child<Keeper>(Keeper())"),
        "MER_OWN_003",
        "use {c.n}",
    );
}

/// At `Child<Looker>` the inherited method only reads what it is handed,
/// which stays the caller's.
#[test]
fn a_method_inherited_from_a_generic_base_handing_to_a_reading_method_lends_it() {
    assert_heap_guard_output(
        &with_inherited(
            r#"
fn main()
    if true
        let h = Child<Looker>(Looker())
        let c = Shown(n: 3)
        println(f"give {h.give(c)}")
        println(f"still {c.n}")
    println("end")
"#,
        ),
        "give 3\nstill 3\ndrop 3\nend",
    );
}

/// Two `extends` clauses on the way up map `Grand<Keeper>` onto
/// `Base<Keeper>`, which keeps the argument.
#[test]
fn a_method_inherited_through_two_clauses_handing_to_a_keeping_method_takes_it() {
    assert_heap_guard_output(
        &giving_through("Grand<Keeper>(Keeper())"),
        "give 1\nafter give\nholder lives\ndrop 2\nend",
    );
    assert_refused_at(
        &using_after_giving_through("Grand<Keeper>(Keeper())"),
        "MER_OWN_003",
        "use {c.n}",
    );
}

/// A child binding the base to `Keeper` in its clause reaches the keeping
/// method though it carries no argument of its own.
#[test]
fn a_method_inherited_from_a_base_the_clause_binds_to_a_keeping_type_takes_it() {
    assert_heap_guard_output(
        &giving_through("KChild()"),
        "give 1\nafter give\nholder lives\ndrop 2\nend",
    );
    assert_refused_at(
        &using_after_giving_through("KChild()"),
        "MER_OWN_003",
        "use {c.n}",
    );
}

/// A generic caller of the inherited method on a `Child` at its own type
/// parameter keeps the argument at its copies whose type argument's method
/// keeps it, and lends it at the others.
#[test]
fn a_generic_caller_of_an_inherited_method_takes_at_a_keeping_copy_and_lends_at_a_reading_one() {
    assert_heap_guard_output(
        &with_inherited(
            r#"
fn main()
    if true
        var k = Child<Keeper>(Keeper())
        if true
            let b = Shown(n: 1)
            println(f"kept {relay(out k, b)}")
            println("after keeper")
        println("keeper lives")
    if true
        let c = Shown(n: 2)
        var looker = Child<Looker>(Looker())
        println(f"look {relay(out looker, c)}")
        println(f"still {c.n}")
    println("end")
"#,
        ),
        "kept 1\nafter keeper\nkeeper lives\ndrop 1\nlook 2\nstill 2\ndrop 2\nend",
    );
    assert_refused_at(
        &with_inherited(
            r#"
fn main()
    let b = Shown(n: 1)
    var k = Child<Keeper>(Keeper())
    println(f"kept {relay(out k, b)}")
    println(f"use {b.n}")
"#,
        ),
        "MER_OWN_003",
        "use {b.n}",
    );
}

/// A concrete child compiles its own copy of the body an abstract base
/// declares, still written in the base's parameters, which the child's
/// clause binds: at `AChild<Keeper>` the copy keeps the argument, the hook
/// runs once, and a later use is refused.
#[test]
fn a_method_an_abstract_generic_base_declares_handing_to_a_keeping_method_takes_it() {
    assert_heap_guard_output(
        &giving_through("AChild<Keeper>(Keeper())"),
        "give 1\nafter give\nholder lives\ndrop 2\nend",
    );
    assert_refused_at(
        &using_after_giving_through("AChild<Keeper>(Keeper())"),
        "MER_OWN_003",
        "use {c.n}",
    );
}

/// A class whose `init` hands its second parameter to `stash` on its first,
/// a value of its type parameter, before storing the first: a `Keeper`
/// holds a list of a resource, so it is a resource the store takes; a child
/// that inherits that `init` under a parameter of another name; and one
/// whose clause binds the base to `Keeper`, carrying no argument of its own.
const CONSTRUCTED: &str = r#"
class IBase<U implements Stash>
    var u U
    var n int
    fn init(u U, x Shown)
        self.n = u.stash(x)
        self.u = u

class IChild<V implements Stash> extends IBase<V>

class KIChild extends IBase<Keeper>
"#;

fn with_constructed(main: &str) -> String {
    format!("{PRELUDE}\n{CONSTRUCTED}\n{main}")
}

/// A `main` building the instance `call` names with `Shown(n: 2)` bound
/// first, the instance and the argument released at the end of one block.
fn building_with(call: &str) -> String {
    with_constructed(&format!(
        r#"
fn main()
    if true
        let c = Shown(n: 2)
        let h = {call}(Keeper(), c)
        println(f"built {{h.n}}")
    println("end")
"#
    ))
}

/// A `main` using its argument after building the instance `call` names
/// with it.
fn using_after_building_with(call: &str, first: &str) -> String {
    with_constructed(&format!(
        r#"
fn main()
    let c = Shown(n: 2)
    let h = {call}({first}, c)
    println(f"built {{h.n}}")
    println(f"use {{c.n}}")
"#
    ))
}

/// A `main` building the instance `call` names with a fresh argument, the
/// instance outliving the call by a line.
fn building_fresh_with(call: &str) -> String {
    with_constructed(&format!(
        r#"
fn main()
    if true
        let h = {call}(Keeper(), Shown(n: 2))
        println(f"built {{h.n}}")
        println("after build")
    println("end")
"#
    ))
}

/// At `IBase<Keeper>` the `init` keeps what it hands `stash`: the argument
/// is the instance's, its hook running once, where the instance's keeper
/// lets it go.
#[test]
fn a_constructor_whose_init_hands_to_a_keeping_method_takes_the_argument() {
    assert_heap_guard_output(&building_with("IBase<Keeper>"), "built 1\ndrop 2\nend");
    assert_heap_guard_output(
        &building_fresh_with("IBase<Keeper>"),
        "built 1\nafter build\ndrop 2\nend",
    );
}

/// A use after handing the argument to a keeping `init` is refused.
#[test]
fn a_use_after_handing_to_a_keeping_init_is_refused() {
    assert_refused_at(
        &using_after_building_with("IBase<Keeper>", "Keeper()"),
        "MER_OWN_003",
        "use {c.n}",
    );
}

/// A child inheriting the `init` reaches it at the base's arguments its
/// clause maps the child's onto, whatever it names its own parameter, so at
/// `IChild<Keeper>` the call keeps the argument as `IBase<Keeper>` does; so
/// does `KIChild`, whose clause binds the base to `Keeper`.
#[test]
fn a_constructor_inheriting_an_init_that_hands_to_a_keeping_method_takes_the_argument() {
    for call in ["IChild<Keeper>", "KIChild"] {
        assert_heap_guard_output(&building_with(call), "built 1\ndrop 2\nend");
        assert_heap_guard_output(
            &building_fresh_with(call),
            "built 1\nafter build\ndrop 2\nend",
        );
        assert_refused_at(
            &using_after_building_with(call, "Keeper()"),
            "MER_OWN_003",
            "use {c.n}",
        );
    }
}

/// At `Looker` the `init` only reads what it hands `stash`, which stays the
/// caller's: usable after the call, its hook running where its binding
/// ends.
#[test]
fn a_constructor_whose_init_hands_to_a_reading_method_lends_the_argument() {
    for call in ["IBase<Looker>", "IChild<Looker>"] {
        assert_heap_guard_output(
            &with_constructed(&format!(
                r#"
fn main()
    if true
        let c = Shown(n: 3)
        let h = {call}(Looker(), c)
        println(f"built {{h.n}}")
        println(f"still {{c.n}}")
    println("end")
"#
            )),
            "built 3\nstill 3\ndrop 3\nend",
        );
    }
}

/// A generic function and a generic class's `init` each building `IBase`
/// at their own type parameter, so each copy keeps the argument exactly
/// where `IBase` at its type argument does.
const BUILT_AT_PARAMETER: &str = r#"
fn mk<S implements Stash>(s S, x Shown) int
    let h = IBase<S>(s, x)
    return h.n

class Wrap<S implements Stash>
    var b IBase<S>
    fn init(s S, x Shown)
        self.b = IBase<S>(s, x)
"#;

fn with_built_at_parameter(main: &str) -> String {
    with_constructed(&format!("{BUILT_AT_PARAMETER}\n{main}"))
}

/// At `Keeper` the copy of `mk` builds an `IBase<Keeper>`, whose `init`
/// keeps the argument, so the call takes it: its hook runs once, when the
/// instance `mk` builds is released before the call returns.
#[test]
fn a_generic_body_building_at_its_type_parameter_takes_the_argument_at_a_keeping_copy() {
    let source = with_built_at_parameter(
        r#"
fn main()
    if true
        let c = Shown(n: 2)
        println(f"mk {mk(Keeper(), c)}")
    println("end")
"#,
    );
    let expected = "drop 2\nmk 1\nend";
    assert_heap_guard_output(&source, expected);
    assert_hook_check_output(&source, expected);
}

/// A use after handing the argument to the keeping copy of `mk` is refused.
#[test]
fn a_use_after_handing_to_a_generic_body_building_at_a_keeping_copy_is_refused() {
    assert_refused_at(
        &with_built_at_parameter(
            r#"
fn main()
    let c = Shown(n: 2)
    println(f"mk {mk(Keeper(), c)}")
    println(f"use {c.n}")
"#,
        ),
        "MER_OWN_003",
        "use {c.n}",
    );
}

/// At `Looker` the copy of `mk` builds an `IBase<Looker>`, whose `init`
/// only reads the argument, which stays the caller's.
#[test]
fn a_generic_body_building_at_its_type_parameter_lends_the_argument_at_a_reading_copy() {
    assert_heap_guard_output(
        &with_built_at_parameter(
            r#"
fn main()
    if true
        let c = Shown(n: 3)
        println(f"mk {mk(Looker(), c)}")
        println(f"still {c.n}")
    println("end")
"#,
        ),
        "mk 3\nstill 3\ndrop 3\nend",
    );
}

/// `Wrap<Keeper>` runs an `init` building an `IBase<Keeper>` into its
/// field, so the instance keeps the argument: its hook runs once, when the
/// instance is released, and a later use is refused. At `Looker` the
/// argument stays the caller's.
#[test]
fn a_generic_init_building_at_its_type_parameter_takes_at_a_keeping_type_and_lends_otherwise() {
    let source = with_built_at_parameter(
        r#"
fn main()
    if true
        let c = Shown(n: 2)
        let w = Wrap<Keeper>(Keeper(), c)
        println(f"wrap {w.b.n}")
    println("end")
"#,
    );
    let expected = "wrap 1\ndrop 2\nend";
    assert_heap_guard_output(&source, expected);
    assert_hook_check_output(&source, expected);
    assert_refused_at(
        &with_built_at_parameter(
            r#"
fn main()
    let c = Shown(n: 2)
    let w = Wrap<Keeper>(Keeper(), c)
    println(f"wrap {w.b.n}")
    println(f"use {c.n}")
"#,
        ),
        "MER_OWN_003",
        "use {c.n}",
    );
    assert_heap_guard_output(
        &with_built_at_parameter(
            r#"
fn main()
    if true
        let c = Shown(n: 3)
        let w = Wrap<Looker>(Looker(), c)
        println(f"wrap {w.b.n}")
        println(f"still {c.n}")
    println("end")
"#,
        ),
        "wrap 3\nstill 3\ndrop 3\nend",
    );
}

/// A generic body stepping through a range from its parameter hands the
/// start to `successor()` on a value of its type parameter. `Day`'s keeps
/// its receiver; `Week`'s builds the next value and keeps nothing. Each value
/// holds a `Tag` whose hook shows where it is released, and a subclass
/// extends each, so a value is held as a counted block its holder gives up
/// whole. `outer` binds `walk`'s type parameter to its own; `walk_twice`
/// steps from its start again after the first loop.
const STEPPED: &str = r#"use system.ops

class Tag
    var n int
    fn drop(self)
        println(f"closed {self.n}")

class Day implements Steppable
    public var n int
    var tag Tag
    var prev Day?
    fn init(n int, prev Day?)
        self.n = n
        self.tag = Tag(n: n)
        self.prev = prev
    public fn compare(other Self) int
        return self.n - other.n
    public fn successor() Self
        return Day(self.n + 1, Some(self))

class LaterDay extends Day
    fn init(n int)
        super.init(n, None)
    public fn successor() Self
        return LaterDay(self.n + 1)

class Week implements Steppable
    public var n int
    var tag Tag
    fn init(n int)
        self.n = n
        self.tag = Tag(n: n * 10)
    public fn compare(other Self) int
        return self.n - other.n
    public fn successor() Self
        return Week(self.n + 1)

class LaterWeek extends Week
    fn init(n int)
        super.init(n)
    public fn successor() Self
        return LaterWeek(self.n + 1)

fn walk<T implements Steppable>(a T, b T)
    for d in a..b
        println("step")
    println("walked")

fn outer<S implements Steppable>(a S, b S)
    walk(a, b)

fn walk_twice<T implements Steppable>(a T, b T)
    for d in a..b
        println("step")
    for e in a..b
        println("again")
"#;

fn with_stepped(main: &str) -> String {
    format!("{STEPPED}\n{main}")
}

/// At `Day` the copy of `walk` hands its start to the `successor` keeping
/// it, so the call takes `x`: it is released once, with the days the loop
/// holds, before the call returns.
#[test]
fn a_generic_stepped_range_at_a_keeping_successor_takes_its_start() {
    assert_heap_guard_output(
        &with_stepped(
            r#"
fn main()
    let x = Day(1, None)
    let y = Day(3, None)
    if true
        walk(x, y)
        println("called")
    println(f"after {y.n}")
"#,
        ),
        "step\nstep\nclosed 3\nclosed 2\nclosed 1\nwalked\ncalled\nafter 3\nclosed 3",
    );
}

/// The start the keeping copy takes is the callee's, so a later use of it
/// is refused.
#[test]
fn a_use_after_a_generic_stepped_range_takes_its_start_is_refused() {
    assert_refused_at(
        &with_stepped(
            r#"
fn main()
    let x = Day(1, None)
    walk(x, Day(3, None))
    println(f"use {x.n}")
"#,
        ),
        "MER_OWN_003",
        "use {x.n}",
    );
}

/// At `Week` the copy only steps from a value `successor` reads, so the
/// start stays the caller's: usable after the call, and released where its
/// binding ends.
#[test]
fn a_generic_stepped_range_at_a_reading_successor_lends_its_start() {
    assert_heap_guard_output(
        &with_stepped(
            r#"
fn main()
    if true
        let w = Week(1)
        let e = Week(3)
        walk(w, e)
        println(f"still {w.n} {e.n}")
    println("end")
"#,
        ),
        "step\nstep\nclosed 20\nclosed 30\nwalked\nstill 1 3\nclosed 30\nclosed 10\nend",
    );
}

/// A generic caller relaying its own parameter to `walk` takes it at `Day`
/// and lends it at `Week`.
#[test]
fn a_generic_caller_relaying_to_a_stepped_range_takes_at_a_keeping_successor_and_lends_otherwise() {
    assert_heap_guard_output(
        &with_stepped(
            r#"
fn main()
    let x = Day(1, None)
    let y = Day(3, None)
    if true
        outer(x, y)
        println("called")
    if true
        let w = Week(1)
        let e = Week(3)
        outer(w, e)
        println(f"still {w.n} {e.n}")
    println(f"end {y.n}")
"#,
        ),
        "step\nstep\nclosed 3\nclosed 2\nclosed 1\nwalked\ncalled\nstep\nstep\nclosed 20\nclosed 30\nwalked\nstill 1 3\nclosed 30\nclosed 10\nend 3\nclosed 3",
    );
}

/// A use after relaying the start to the keeping copy is refused.
#[test]
fn a_use_after_relaying_to_a_keeping_stepped_range_is_refused() {
    assert_refused_at(
        &with_stepped(
            r#"
fn main()
    let x = Day(1, None)
    outer(x, Day(3, None))
    println(f"use {x.n}")
"#,
        ),
        "MER_OWN_003",
        "use {x.n}",
    );
}

/// A generic body stepping from its start a second time reads a value the
/// first loop's `successor` took at `Day`, so the body is refused at that
/// copy, the refusal naming it.
#[test]
fn a_generic_body_stepping_from_a_start_a_keeping_successor_took_is_refused_at_that_copy() {
    let diagnostic = assert_refused_at(
        &with_stepped(
            r#"
fn main()
    walk_twice(Day(1, None), Day(2, None))
"#,
        ),
        "MER_OWN_003",
        "for e in a..b",
    );
    assert!(
        diagnostic.message.contains("Day"),
        "the refusal names the copy: {diagnostic:#?}"
    );
}

/// At `Week` the first loop only lends the start, so stepping from it again
/// is accepted and runs.
#[test]
fn a_generic_body_stepping_from_a_start_a_reading_successor_lent_runs() {
    assert_heap_guard_output(
        &with_stepped(
            r#"
fn main()
    walk_twice(Week(1), Week(2))
    println("end")
"#,
        ),
        "step\nclosed 20\nagain\nclosed 20\nclosed 10\nclosed 20\nend",
    );
}

/// A generic class holding values of its type parameter in a field and a
/// list, whose methods step from the field or from the list's first element,
/// step from a local reading that element, or ask the element for its
/// `successor()` as a written call.
const STEPPER: &str = r#"
use system.collections.list

class Stepper<T implements Steppable>
    var start T
    var items List<T>
    fn init(start T, first T)
        self.start = start
        self.items = List<T>()
        self.items.push(first)
    fn from_field(b T)
        for d in self.start..b
            println("field step")
    fn from_element(b T)
        for d in self.items[0]..b
            println("element step")
    fn from_local(b T)
        let first = self.items[0]
        for d in first..b
            println("local step")
    fn after_element() T
        return self.items[0].successor()
"#;

fn with_stepper(main: &str) -> String {
    format!("{STEPPED}\n{STEPPER}\n{main}")
}

/// At `Day` the loop would hand the list's element to the `successor`
/// keeping it while the list still holds it, so the copy is refused as the
/// same loop over a list of days is, with the repair that takes the element
/// out, and the refusal names the copy.
#[test]
fn a_generic_class_stepping_from_its_element_at_a_keeping_successor_is_refused_at_that_copy() {
    let diagnostic = assert_refused_at(
        &with_stepper(
            r#"
fn main()
    let s = Stepper<Day>(Day(1, None), Day(1, None))
    s.from_element(Day(3, None))
"#,
        ),
        "MER_OWN_008",
        "for d in self.items[0]..b",
    );
    assert!(
        diagnostic.message.contains("Day"),
        "the refusal names the copy: {diagnostic:#?}"
    );
    assert!(
        (diagnostic.help.as_deref()).is_some_and(|help| help.contains("self.items.remove_at(0)")),
        "the repair takes the element out of the list: {diagnostic:#?}"
    );
}

/// A local reading the element borrows it, so stepping from the local at
/// `Day` is refused the same way.
#[test]
fn a_generic_class_stepping_from_a_local_reading_its_element_at_a_keeping_successor_is_refused() {
    assert_refused_at(
        &with_stepper(
            r#"
fn main()
    let s = Stepper<Day>(Day(1, None), Day(1, None))
    s.from_local(Day(3, None))
"#,
        ),
        "MER_OWN_008",
        "for d in first..b",
    );
}

/// The written call `self.items[0].successor()` hands the element to the
/// same keeping method at `Day`, and is refused the same way.
#[test]
fn a_generic_class_handing_its_element_to_a_keeping_method_is_refused_at_that_copy() {
    assert_refused_at(
        &with_stepper(
            r#"
fn main()
    let s = Stepper<Day>(Day(1, None), Day(1, None))
    println(f"{s.after_element().n}")
"#,
        ),
        "MER_OWN_008",
        "return self.items[0].successor()",
    );
}

/// At `Week` every loop only lends its start, so stepping from the field,
/// the element and a local reading it runs, each start released once with
/// the instance holding it.
#[test]
fn a_generic_class_stepping_from_its_field_or_element_at_a_reading_successor_runs() {
    assert_heap_guard_output(
        &with_stepper(
            r#"
fn main()
    if true
        let s = Stepper<Week>(Week(1), Week(1))
        s.from_field(Week(3))
        s.from_element(Week(2))
        s.from_local(Week(2))
        println(f"next {s.after_element().n}")
        println("walked")
    println("end")
"#,
        ),
        "field step\nfield step\nclosed 20\nclosed 30\nclosed 30\nelement step\nclosed 20\nclosed 20\nlocal step\nclosed 20\nclosed 20\nnext 2\nclosed 20\nwalked\nclosed 10\nclosed 10\nend",
    );
}

/// A generic body calling a method of its type parameter on its parameter
/// hands the parameter to that method as its receiver. `Keeping`'s `keep`
/// keeps its receiver; `Reading`'s builds the next value and keeps nothing.
/// Each value holds a `Tag` whose hook shows where it is released, and a
/// subclass extends each, so a value is held as a counted block its holder
/// gives up whole. `keep_twice` calls `keep` on its parameter again after the first call,
/// and returns what the second call builds.
const RECEIVED: &str = r#"
class Tag
    var n int
    fn drop(self)
        println(f"closed {self.n}")

trait Keep
    fn keep() Self

class Keeping implements Keep
    public var n int
    var tag Tag
    var prev Keeping?
    fn init(n int, prev Keeping?)
        self.n = n
        self.tag = Tag(n: n)
        self.prev = prev
    public fn keep() Self
        return Keeping(self.n + 1, Some(self))

class LaterKeeping extends Keeping
    fn init(n int)
        super.init(n, None)
    public fn keep() Self
        return LaterKeeping(self.n + 1)

class Reading implements Keep
    public var n int
    var tag Tag
    fn init(n int)
        self.n = n
        self.tag = Tag(n: n * 10)
    public fn keep() Self
        return Reading(self.n + 1)

class LaterReading extends Reading
    fn init(n int)
        super.init(n)
    public fn keep() Self
        return LaterReading(self.n + 1)

fn keep_once<T implements Keep>(x T)
    x.keep()
    println("kept once")

fn keep_twice<T implements Keep>(x T) T
    x.keep()
    return x.keep()
"#;

fn with_received(main: &str) -> String {
    format!("{RECEIVED}\n{main}")
}

/// At `Keeping` the first `keep` takes the receiver, so the second call
/// uses a value the first one kept: the body is refused at that copy, the
/// refusal naming it.
#[test]
fn a_generic_body_using_a_receiver_a_keeping_method_took_is_refused_at_that_copy() {
    let diagnostic = assert_refused_at(
        &with_received(
            r#"
fn main()
    keep_twice(Keeping(1, None))
"#,
        ),
        "MER_OWN_003",
        "return x.keep()",
    );
    assert!(
        diagnostic.message.contains("Keeping"),
        "the refusal names the copy: {diagnostic:#?}"
    );
}

/// At `Reading` the first `keep` only reads its receiver, which stays the
/// body's, so calling it again is accepted and runs.
#[test]
fn a_generic_body_using_a_receiver_a_reading_method_lent_runs() {
    assert_heap_guard_output(
        &with_received(
            r#"
fn main()
    if true
        let r = keep_twice(Reading(1))
        println(f"twice {r.n}")
    println("end")
"#,
        ),
        "closed 20\nclosed 10\ntwice 2\nclosed 20\nend",
    );
}

/// At `Keeping` the one `keep` takes the receiver and the value it returns
/// holds it: the receiver's hook runs once, when that value is released.
#[test]
fn a_generic_body_handing_its_parameter_to_a_keeping_method_as_receiver_releases_it_once() {
    let source = with_received(
        r#"
fn main()
    keep_once(Keeping(1, None))
    println("end")
"#,
    );
    let expected = "closed 2\nclosed 1\nkept once\nend";
    assert_heap_guard_output(&source, expected);
    assert_hook_check_output(&source, expected);
}

/// Generic bodies handing an argument to `stash` on a value of their type
/// parameter more than once: `twice` hands its parameter, `twice_local` a
/// binding of its own, and `twice_open` a parameter of its other type
/// parameter, through a trait generic over what it stashes.
const HANDED_TWICE: &str = r#"
fn twice<U implements Stash>(u U, x Shown) int
    u.stash(x)
    let again = u.stash(x)
    return again

fn twice_local<U implements Stash>(u U) int
    let x = Shown(n: 4)
    u.stash(x)
    let r = u.stash(x)
    println("body ends")
    return r

trait StashOf<T>
    fn stash(x T) int

class KeeperOf implements StashOf<Shown>
    var kept List<Shown>
    fn init()
        self.kept = List<Shown>()
    public fn stash(x Shown) int
        self.kept.push(x)
        return self.kept.length()

class LookerOf implements StashOf<Shown>
    fn init()
        return
    public fn stash(x Shown) int
        return x.n

fn twice_open<T, U implements StashOf<T>>(u U, x T) int
    u.stash(x)
    let more = u.stash(x)
    return more
"#;

fn with_handed_twice(main: &str) -> String {
    with_prelude(&format!("{HANDED_TWICE}\n{main}"))
}

/// At `Keeper` the first `stash` keeps the argument, so the second hands on
/// a value the first one took: the body is refused at that copy, the
/// refusal naming it, whether the argument is the body's parameter, a
/// binding of its own, or a value of its other type parameter.
#[test]
fn a_generic_body_handing_an_argument_a_keeping_method_took_is_refused_at_that_copy() {
    let cases = [
        (
            "twice(Keeper(), Shown(n: 1))",
            "let again = u.stash(x)",
            "Keeper",
        ),
        ("twice_local(Keeper())", "let r = u.stash(x)", "Keeper"),
        (
            "twice_open(KeeperOf(), Shown(n: 1))",
            "let more = u.stash(x)",
            "KeeperOf",
        ),
    ];
    for (call, marker, copy) in cases {
        let source = with_handed_twice(&format!("fn main()\n    println(f\"{{{call}}}\")\n"));
        let diagnostic = assert_refused_at(&source, "MER_OWN_003", marker);
        assert!(
            diagnostic.message.contains(&format!("`{copy}`")),
            "the refusal names the copy `{copy}`: {diagnostic:#?}"
        );
    }
}

/// At `Looker` each `stash` only reads the argument, which stays the body's
/// caller's: handing it twice is accepted, and it is released once, after
/// the call.
#[test]
fn a_generic_body_handing_an_argument_twice_to_a_reading_method_runs() {
    let source = with_handed_twice(
        r#"
fn main()
    if true
        let c = Shown(n: 1)
        println(f"twice {twice(Looker(), c)}")
        println(f"still {c.n}")
    println(f"open {twice_open(LookerOf(), Shown(n: 2))}")
    println("end")
"#,
    );
    let expected = "twice 1\nstill 1\ndrop 1\ndrop 2\nopen 2\nend";
    assert_heap_guard_output(&source, expected);
    assert_hook_check_output(&source, expected);
}

/// At `Looker` a binding of the body's own handed twice stays the body's,
/// released once, where the body ends.
#[test]
fn a_binding_of_a_generic_body_handed_twice_to_a_reading_method_is_released_at_its_end() {
    let source = with_handed_twice(
        r#"
fn main()
    println(f"local {twice_local(Looker())}")
    println("end")
"#,
    );
    let expected = "body ends\ndrop 4\nlocal 4\nend";
    assert_heap_guard_output(&source, expected);
    assert_hook_check_output(&source, expected);
}

/// A generic body handing its parameter to a method of its type parameter
/// both as the receiver and as the argument, `u.absorb(u)`: `TakesOther`
/// keeps the argument, `TakesSelf` the receiver, and `ReadsBoth` reads both.
const ABSORBED: &str = r#"
class Tag
    var n int
    fn drop(self)
        println(f"closed {self.n}")

trait Absorb
    fn absorb(other Self) Self

class TakesOther implements Absorb
    public var n int
    var tag Tag
    var prev TakesOther?
    fn init(n int, prev TakesOther?)
        self.n = n
        self.tag = Tag(n: n)
        self.prev = prev
    public fn absorb(other Self) Self
        return TakesOther(self.n + other.n, Some(other))

class TakesSelf implements Absorb
    public var n int
    var tag Tag
    var prev TakesSelf?
    fn init(n int, prev TakesSelf?)
        self.n = n
        self.tag = Tag(n: n)
        self.prev = prev
    public fn absorb(other Self) Self
        return TakesSelf(self.n + other.n, Some(self))

class ReadsBoth implements Absorb
    public var n int
    var tag Tag
    fn init(n int)
        self.n = n
        self.tag = Tag(n: n)
    public fn absorb(other Self) Self
        return ReadsBoth(self.n + other.n)

fn absorb_itself<U implements Absorb>(u U) U
    return u.absorb(u)

fn absorb_local<U implements Absorb>(u U, c bool) U
    let w = u
    return w.absorb(w if c else w)
"#;

/// At a copy whose `absorb` keeps either its receiver or its argument the
/// one call hands the value a keeper took at the other position: the body
/// is refused at that copy, the refusal naming it, as `k.absorb(k)` written
/// at that type is, whether the value is the body's parameter or a binding
/// of its own an argument's branch names.
#[test]
fn a_generic_body_handing_a_value_as_receiver_and_argument_is_refused_at_a_keeping_copy() {
    let cases = [
        (
            "absorb_itself(TakesOther(1, None))",
            "return u.absorb(u)",
            "TakesOther",
        ),
        (
            "absorb_itself(TakesSelf(1, None))",
            "return u.absorb(u)",
            "TakesSelf",
        ),
        (
            "absorb_local(TakesSelf(1, None), true)",
            "return w.absorb(w if",
            "TakesSelf",
        ),
    ];
    for (call, marker, copy) in cases {
        let main = format!("fn main()\n    let r = {call}\n    println(f\"r {{r.n}}\")\n");
        let source = format!("{ABSORBED}\n{main}");
        let diagnostic = assert_refused_at(&source, "MER_OWN_003", marker);
        assert!(
            diagnostic.message.contains("more than once")
                && diagnostic.message.contains(&format!("`{copy}`")),
            "the refusal names the value passed twice and the copy `{copy}`: {diagnostic:#?}"
        );
    }
}

/// At `ReadsBoth` the call reads the value at both positions, which stays
/// the body's: accepted, and released once, where the body ends.
#[test]
fn a_generic_body_handing_a_value_as_receiver_and_argument_to_a_reading_method_runs() {
    let source = format!(
        "{ABSORBED}\n{}",
        r#"
fn main()
    if true
        let r = absorb_itself(ReadsBoth(1))
        println(f"ran {r.n}")
    println("end")
"#
    );
    let expected = "closed 1\nran 2\nclosed 2\nend";
    assert_heap_guard_output(&source, expected);
    assert_hook_check_output(&source, expected);
}

/// A generic body relaying its parameter to `hand`, or to the `init` of an
/// `IBase` at its own type parameter, then reading it.
const RELAYED_THEN_READ: &str = r#"
fn relay<V implements Stash>(v out V, x Shown) int
    let r = hand(out v, x)
    println(f"inner {x.n}")
    return r

fn mk_read<S implements Stash>(s S, x Shown) int
    let h = IBase<S>(s, x)
    println(f"read {x.n}")
    return h.n
"#;

fn with_relayed_then_read(main: &str) -> String {
    with_constructed(&format!("{RELAYED_THEN_READ}\n{main}"))
}

/// At `Keeper` the call `relay` and `mk_read` make keeps the argument, so
/// reading it afterwards is refused at that copy, the refusal naming it.
#[test]
fn a_read_after_relaying_an_argument_to_a_keeping_copy_is_refused_at_that_copy() {
    for (call, marker) in [
        ("relay(out k, Shown(n: 2))", "inner {x.n}"),
        ("mk_read(k, Shown(n: 2))", "read {x.n}"),
    ] {
        let source = with_relayed_then_read(&format!(
            "fn main()\n    var k = Keeper()\n    println(f\"r {{{call}}}\")\n"
        ));
        let diagnostic = assert_refused_at(&source, "MER_OWN_003", marker);
        assert!(
            diagnostic.message.contains("`Keeper`"),
            "the refusal names the copy: {diagnostic:#?}"
        );
    }
}

/// At `Looker` the relayed call only reads the argument, which the body
/// reads again and its caller releases once.
#[test]
fn a_read_after_relaying_an_argument_to_a_reading_copy_runs() {
    let source = with_relayed_then_read(
        r#"
fn main()
    var looker = Looker()
    println(f"r {relay(out looker, Shown(n: 2))}")
    println(f"mk {mk_read(Looker(), Shown(n: 3))}")
    println("end")
"#,
    );
    let expected = "inner 2\ndrop 2\nr 2\nread 3\ndrop 3\nmk 3\nend";
    assert_heap_guard_output(&source, expected);
    assert_hook_check_output(&source, expected);
}

/// A generic class whose drop hook hands one of its fields to a generic
/// function, which hands it on to a method of the class's type parameter:
/// `Keeper` keeps the value it is handed, `Looker` only reads it.
const RELAYING_HOOK: &str = r#"use system.collections.list

class Note
    var n int

trait Stash
    fn stash(x Note) int

class Keeper implements Stash
    var kept List<Note>
    fn init()
        self.kept = List<Note>()
    public fn stash(x Note) int
        self.kept.push(x)
        return self.kept.length() * 10 + x.n

class Looker implements Stash
    fn init()
        return
    public fn stash(x Note) int
        return x.n

fn hand<U implements Stash>(u out U, x Note) int
    return u.stash(x)

class Box<T implements Stash>
    var item T
    var note Note
    fn init(item T, note Note)
        self.item = item
        self.note = note
    fn drop(self)
        println(f"relayed {hand(out self.item, self.note)}")
"#;

/// Each instance runs the drop hook compiled for it, at an instance whose
/// type argument keeps the field and at one that only reads it, each once and
/// in reverse order of declaration, and nothing is left behind.
#[test]
fn a_generic_class_drop_hook_relays_a_field_at_a_keeping_and_a_reading_instance() {
    let source = format!(
        "{RELAYING_HOOK}\n{}",
        r#"
fn main()
    if true
        let _kept = Box<Keeper>(Keeper(), Note(n: 1))
        let _lent = Box<Looker>(Looker(), Note(n: 2))
        println("made")
    println("end")
"#
    );
    assert_heap_guard_output(&source, "made\nrelayed 2\nrelayed 11\nend");
}

/// `Tag`, a generic class whose drop hook reads a field, and `Slot`, an enum
/// with a payload-less variant beside one carrying a `Tag<T>`.
const SLOT_OF_TAG: &str = r#"
class Note
    var n int

class Tag<T>
    var item T
    var note Note
    fn init(item T, note Note)
        self.item = item
        self.note = note
    fn drop(self)
        println(f"dropped {self.note.n}")

enum Slot<T>
    Empty
    Full(Tag<T>)
"#;

/// A payload-less variant names no arguments, so the `Full` stored into `s`
/// names them: `s` is a `Slot<int>`, whose thunk releases the `Tag<int>`
/// through Tag's hook, once.
#[test]
fn a_value_written_with_no_arguments_given_a_payload_runs_its_drop_hook_once() {
    let source = format!(
        "{SLOT_OF_TAG}\n{}",
        r#"
fn main()
    if true
        var s = Slot.Empty
        s = Slot.Full(Tag<int>(1, Note(n: 3)))
        match s
            Slot.Empty: println("empty")
            Slot.Full(_): println("full")
    println("end")
"#
    );
    assert_heap_guard_output(&source, "full\ndropped 3\nend");
}

/// A value holding only the payload-less variant releases no payload.
#[test]
fn a_payload_less_variant_held_with_no_arguments_releases_no_payload() {
    let source = format!(
        "{SLOT_OF_TAG}\n{}",
        r#"
fn main()
    if true
        let s = Slot.Empty
        match s
            Slot.Empty: println("empty")
            Slot.Full(_): println("full")
    println("end")
"#
    );
    assert_heap_guard_output(&source, "empty\nend");
}

/// The head of a generic class whose `equals`, `hash`, `compare` and
/// `clone`, the bodies a container's thunks call ([`RELAYING_THUNK_BODIES`]),
/// each hand the instance to a generic function, which hands it on to a
/// method of the class's type parameter: `Keeper` keeps the value it is
/// handed, `Looker` only reads it.
const RELAYING_THUNKS_HEAD: &str = r#"use system.collections.list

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

class Box<T implements Stash> implements Shown, Comparable, Cloneable
    public var item T
    public var n int
    fn init(item T, n int)
        self.item = item
        self.n = n
    public fn id() int
        return self.n
"#;

/// The thunk bodies of the class [`RELAYING_THUNKS_HEAD`] opens.
const RELAYING_THUNK_BODIES: &str = r#"    public fn equals(other Self) bool
        return hand(self.item, self) == other.n
    public fn hash() int
        return hand(self.item, self)
    public fn compare(other Self) int
        return hand(self.item, self) - other.n
    public fn clone() Self
        return Box<T>(self.item, hand(self.item, self) + 10)
"#;

/// At an instance whose type argument only reads what it is handed, each
/// thunk body runs the copy compiled for it: `==`, ordering, hashing and a
/// copy read the instance, and nothing is left behind.
#[test]
fn the_thunk_bodies_of_a_generic_class_relay_the_instance_at_a_reading_instance() {
    let source = format!(
        "{RELAYING_THUNKS_HEAD}{RELAYING_THUNK_BODIES}\n{}",
        r#"
fn main()
    let a = Box<Looker>(Looker(), 1)
    let b = Box<Looker>(Looker(), 2)
    let c = a.clone()
    println(f"{a == b} {a < b} {a.hash()} {c.n}")
"#
    );
    assert_heap_guard_output(&source, "false true 1 11");
}

/// Where the class runs a drop hook, a thunk body at an instance whose type
/// argument keeps what it is handed would keep the instance the container
/// only lends it, which is refused at that instance.
#[test]
fn a_thunk_body_relaying_a_resource_to_a_keeping_instance_is_refused() {
    let hook = "    fn drop(self)\n        println(f\"drop {self.n}\")\n";
    let source = format!(
        "{RELAYING_THUNKS_HEAD}{hook}{RELAYING_THUNK_BODIES}\n{}",
        r#"
fn main()
    let a = Box<Keeper>(Keeper(), 1)
    let b = Box<Keeper>(Keeper(), 2)
    println(f"{a == b}")
"#
    );
    assert_compiler_error(&source, "the body is compiled at `Keeper`");
}

/// `Box`, a generic class every container question of which reads only a
/// field, and `Slot`, whose method holds a list and a set of `Box<T>`.
const SLOT_OF_BOXES: &str = r#"use system.collections.list
use system.collections.set

class Box<T> implements Comparable, Cloneable
    public var item T
    public var n int
    fn init(item T, n int)
        self.item = item
        self.n = n
    public fn compare(other Self) int
        return self.n - other.n
    public fn equals(other Self) bool
        return self.n == other.n
    public fn hash() int
        return self.n
    public fn clone() Self
        return Box<T>(self.item, self.n + 100)

enum Slot<T>
    Empty
    Full(Box<T>)

    fn count() int
        match self
            Slot.Empty: return 0
            Slot.Full(b)
                var l = List<Box<T>>()
                l.push(Box<T>(b.item, 9))
                l.push(b)
                l.sort()
                let c = l.clone()
                var s = Set<Box<T>>()
                s.add(b)
                s.add(Box<T>(b.item, 4))
                return l.get(0).n * 1000 + c.get(1).n * 10 + s.length()
"#;

/// The payload a store gives `s` names its type, so its method's list and set
/// order, copy and match their elements as they do for a binding declared
/// `Slot<int>`: the set holds the two equal boxes as one. Called on `empty`,
/// which nothing names, the method is compiled at the open parameter, where
/// the containers ask through the class's shared thunks, and nothing is left
/// behind either.
#[test]
fn containers_of_a_payload_a_store_names_ask_at_its_instance() {
    let source = format!(
        "{SLOT_OF_BOXES}\n{}",
        r#"
fn main()
    let empty = Slot.Empty
    var s = Slot.Empty
    s = Slot.Full(Box<int>(1, 4))
    println(f"{s.count()} {empty.count()}")
"#
    );
    assert_heap_guard_output(&source, "5091 0");
}
