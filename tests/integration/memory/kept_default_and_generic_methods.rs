// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A trait's default is compiled once for each class inheriting it, and a
//! method of a generic class once for each instantiation, so each copy owns
//! the resource parameters and the receiver it keeps, decided at the types
//! that copy is compiled at: a resource it keeps is its own from the call
//! on, and the hook runs where its new owner ends, inside the call. A call
//! naming the copy and a call through the slot it fills hand it over alike;
//! a plain field the caller only reads is handed over as a funded copy, and
//! its holder releases it; an element or a loop binding is refused, and a
//! payload of an optional the scope owns is handed over with it.
//! Every test reads the exact order of the hooks' output under the heap
//! guard.

use super::super::utils::*;

const HANDLE: &str = r#"
struct Shelf
    slot Handle?

class Handle
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"closed {self.id}")
"#;

fn with_handle(program: &str) -> String {
    format!("{HANDLE}\n{program}")
}

const DEFAULT_TAKERS: &str = r#"
trait Taker
    fn take(h Handle) int
        if true
            let _shelf = Shelf(slot: Some(h))
            println("kept by default")
        println("leaving default take")
        return 1

class Inheritor implements Taker
    fn init()
        println("inheritor")

class Reader implements Taker
    fn init()
        println("reader")
    fn take(h Handle) int
        println(f"read {h.id}")
        return 2
"#;

fn with_default_takers(program: &str) -> String {
    with_handle(&format!("{DEFAULT_TAKERS}\n{program}"))
}

/// A keeping default owns its parameter in every class inheriting it: the
/// hook runs where the default's shelf ends, before it returns, whether the
/// default is reached through the slot or by a call naming the class.
#[test]
fn a_keeping_trait_default_owns_its_parameter_through_the_slot_and_by_name() {
    assert_heap_guard_output(
        &with_default_takers(
            r#"
fn run(t Taker, h Handle)
    t.take(h)
    println("after take")

fn main()
    run(Inheritor(), Handle(1))
    run(Reader(), Handle(2))
    let i = Inheritor()
    i.take(Handle(3))
    println("after static")
    println("end")
"#,
        ),
        "inheritor\nkept by default\nclosed 1\nleaving default take\nafter take\nreader\nread 2\nclosed 2\nafter take\ninheritor\nkept by default\nclosed 3\nleaving default take\nafter static\nend",
    );
}

/// A binding handed to an inherited default by a call naming the class is
/// taken over: a second use is refused.
#[test]
fn a_binding_handed_to_an_inherited_keeping_default_cannot_be_used_after() {
    assert_compiler_error(
        &with_default_takers(
            r#"
fn main()
    let i = Inheritor()
    let h = Handle(4)
    i.take(h)
    println(f"{h.id}")
"#,
        ),
        "MER_OWN_003",
    );
}

/// A field handed to a keeping default is a funded copy: the default's shelf
/// releases its own reference, and the holder releases the field once.
#[test]
fn a_field_handed_to_a_keeping_default_stays_its_holders() {
    assert_heap_guard_output(
        &with_default_takers(
            r#"
class Pocket
    public var h Handle
    fn init(h Handle)
        self.h = h

fn main()
    let i = Inheritor()
    let p = Pocket(Handle(1))
    i.take(p.h)
    println("after field")
    println(f"{p.h.id}")
"#,
        ),
        "inheritor\nkept by default\nleaving default take\nafter field\n1\nclosed 1",
    );
}

/// An element, read by index or bound by a loop, is the list's, so a
/// keeping default cannot take it.
#[test]
fn an_element_and_a_loop_binding_handed_to_a_keeping_default_are_refused() {
    for (handing, marker) in [
        ("i.take(hs[0])", "i.take(hs[0])"),
        ("for h in hs\n        i.take(h)", "        i.take(h)"),
    ] {
        assert_refused_at(
            &format!(
                "use system.collections.list\n{}",
                with_default_takers(&format!(
                    "fn main()\n    let i = Inheritor()\n    var hs List<Handle> = List<Handle>()\n    hs.push(Handle(1))\n    {handing}\n"
                ))
            ),
            "MER_OWN_008",
            marker,
        );
    }
}

/// An element removed from its list is handed to the keeping default, whose
/// shelf releases it before the default returns.
#[test]
fn an_element_removed_for_a_keeping_default_is_released_by_it() {
    assert_heap_guard_output(
        &format!(
            "use system.collections.list\n{}",
            with_default_takers(
                r#"
fn main()
    let i = Inheritor()
    var hs List<Handle> = List<Handle>()
    hs.push(Handle(1))
    match hs.remove_at(0)
        Some(h): i.take(h)
        None: println("none")
    println(f"after {hs.length()}")
"#,
            )
        ),
        "inheritor\nkept by default\nclosed 1\nleaving default take\nafter 0",
    );
}

/// A payload bound out of an optional the scope owns is handed to a keeping
/// default: the optional ends at the call, so the hook runs where the
/// default's shelf ends.
#[test]
fn a_payload_binding_handed_to_a_keeping_default_is_handed_over() {
    assert_heap_guard_output(
        &with_default_takers(
            r#"
fn main()
    let i = Inheritor()
    let o Handle? = Some(Handle(5))
    match o
        Some(h): println(f"{i.take(h)}")
        None: println("none")
    println("end")
"#,
        ),
        "inheritor\nkept by default\nclosed 5\nleaving default take\n1\nend",
    );
}

const TRAYS: &str = r#"
struct TrayShelf
    slot Tray?

trait Tray
    fn stow(n int) int
        if true
            let _shelf = TrayShelf(slot: Some(self))
            println("stowed")
        println("leaving stow")
        return n

class Plain implements Tray
    public var id int
    fn init(id int)
        self.id = id

class Lidded implements Tray
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"closed lidded {self.id}")
"#;

/// A default keeping its receiver owns it in a class running a hook, and the
/// copy compiled for that class moves it into the shelf, so the hook runs
/// where the shelf ends, through the slot and by name alike; in a class
/// running none the receiver is a plain value, lent, and stays usable.
#[test]
fn a_default_keeping_its_receiver_owns_it_only_where_the_class_is_a_resource() {
    assert_heap_guard_output(
        &format!(
            "{TRAYS}\n{}",
            r#"
fn main()
    let t Tray = Lidded(1)
    println(f"{t.stow(1)}")
    let l = Lidded(2)
    println(f"{l.stow(2)}")
    let p = Plain(3)
    println(f"{p.stow(3)}")
    println(f"{p.stow(4)}")
    println("end")
"#
        ),
        "stowed\nclosed lidded 1\nleaving stow\n1\nstowed\nclosed lidded 2\nleaving stow\n2\nstowed\nleaving stow\n3\nstowed\nleaving stow\n4\nend",
    );
}

/// A resource receiver a keeping default took over by a call naming its
/// class cannot be used again.
#[test]
fn a_resource_receiver_handed_to_a_keeping_default_cannot_be_used_after() {
    assert_compiler_error(
        &format!(
            "{TRAYS}\n{}",
            r#"
fn main()
    let l = Lidded(2)
    println(f"{l.stow(1)}")
    println(f"{l.stow(2)}")
"#
        ),
        "MER_OWN_003",
    );
}

const BINS: &str = r#"
struct BinShelf
    slot Bin?

trait Bin
    fn stow(n int) int
        if true
            let _shelf = BinShelf(slot: Some(self))
            println("stowed")
        println("leaving stow")
        return n

    fn relay(n int) int
        let r = self.stow(n)
        println("leaving relay")
        return r

    fn relay_alias(n int) int
        let me = self
        let r = me.stow(n)
        println("leaving relay_alias")
        return r

class Lid implements Bin
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"closed lid {self.id}")

class Open implements Bin
    public var id int
    fn init(id int)
        self.id = id

"#;

/// A default handing its own receiver to a default that keeps it, directly
/// or through a `let` bound to it, hands it over in the copy compiled for a
/// class running a hook: the hook runs where the keeping default's shelf
/// ends, before either default returns. In a class running none the
/// receiver is a plain value, lent, and stays usable.
#[test]
fn a_default_handing_its_receiver_to_a_keeping_default_hands_it_over() {
    assert_heap_guard_output(
        &format!(
            "{BINS}\n{}",
            r#"
fn main()
    let a = Lid(1)
    println(f"{a.relay(1)}")
    let b = Lid(2)
    println(f"{b.relay_alias(2)}")
    let o = Open(3)
    println(f"{o.relay(3)}")
    println(f"{o.relay_alias(4)}")
    println("end")
"#
        ),
        "stowed\nclosed lid 1\nleaving stow\nleaving relay\n1\n\
         stowed\nclosed lid 2\nleaving stow\nleaving relay_alias\n2\n\
         stowed\nleaving stow\nleaving relay\n3\n\
         stowed\nleaving stow\nleaving relay_alias\n4\nend",
    );
}

/// A `let` bound to a default's receiver and handed to a keeping default
/// cannot be used again where a class inheriting the default runs a hook.
#[test]
fn a_receiver_alias_handed_to_a_keeping_default_cannot_be_used_after() {
    let source = BINS.replace(
        "        let r = me.stow(n)\n        println(\"leaving relay_alias\")",
        "        let r = me.stow(n)\n        println(f\"{me.stow(n)}\")\n        println(\"leaving relay_alias\")",
    );
    assert_ne!(source, BINS, "the second use is written in");
    assert_compiler_error(
        &format!(
            "{source}\nfn main()\n    let b = Lid(2)\n    println(f\"{{b.relay_alias(2)}}\")\n"
        ),
        "MER_OWN_003",
    );
}

const GENERIC_TAKERS: &str = r#"
trait Taker
    fn take(h Handle) int

class Keeper implements Taker
    fn init()
        println("keeper")
    fn take(h Handle) int
        if true
            let _shelf = Shelf(slot: Some(h))
            println("kept")
        println("leaving keeper")
        return 1

class Boxed<T> implements Taker
    var v T
    fn init(v T)
        self.v = v
    fn take(h Handle) int
        println(f"boxed read {h.id}")
        return 2

class GKeeper<T> implements Taker
    var v T
    fn init(v T)
        self.v = v
    fn take(h Handle) int
        if true
            let _shelf = Shelf(slot: Some(h))
            println("gkept")
        println("leaving gkeeper")
        return 3
"#;

/// A generic class's keeping method owns its parameter at every
/// instantiation: the hook runs where its shelf ends, before it returns,
/// beside a plain keeper and a generic reader reached through adapters.
#[test]
fn a_keeping_generic_class_method_owns_its_parameter_through_the_slot() {
    assert_heap_guard_output(
        &with_handle(&format!(
            "{GENERIC_TAKERS}\n{}",
            r#"
fn run(t Taker, h Handle)
    println(f"{t.take(h)}")

fn main()
    run(Keeper(), Handle(1))
    run(Boxed<int>(1), Handle(2))
    run(Boxed<String>("s"), Handle(3))
    run(GKeeper<int>(1), Handle(4))
    let g = GKeeper<String>("g")
    println(f"{g.take(Handle(5))}")
    println("end")
"#
        )),
        "keeper\nkept\nclosed 1\nleaving keeper\n1\nboxed read 2\nclosed 2\n2\nboxed read 3\nclosed 3\n2\ngkept\nclosed 4\nleaving gkeeper\n3\ngkept\nclosed 5\nleaving gkeeper\n3\nend",
    );
}

const HOLDERS: &str = r#"
struct Cell<T>
    item T?

class Holder<T>
    public var tag int
    fn init(tag int)
        self.tag = tag
    fn keep(x T) int
        if true
            let _cell = Cell<T>(item: Some(x))
            println("holder kept")
        println("leaving holder keep")
        return self.tag
"#;

/// A generic class's method keeping a parameter of the class's own type
/// parameter owns it at an instantiation making it a resource, and that copy
/// moves it into the cell, so the hook runs where the cell ends; at a plain
/// instantiation the same method keeps a plain value it is lent.
#[test]
fn a_method_keeping_a_type_parameter_owns_it_only_at_a_resource_instantiation() {
    assert_heap_guard_output(
        &with_handle(&format!(
            "{HOLDERS}\n{}",
            r#"
fn main()
    let h = Holder<Handle>(1)
    println(f"{h.keep(Handle(1))}")
    let n = Holder<int>(2)
    let five = 5
    println(f"{n.keep(five)}")
    println(f"{n.keep(five)}")
    println("end")
"#
        )),
        "holder kept\nclosed 1\nleaving holder keep\n1\nholder kept\nleaving holder keep\n2\nholder kept\nleaving holder keep\n2\nend",
    );
}

/// A resource binding a generic class's method took over at a resource
/// instantiation cannot be used again.
#[test]
fn a_binding_a_resource_instantiation_keeps_cannot_be_used_after() {
    assert_compiler_error(
        &with_handle(&format!(
            "{HOLDERS}\n{}",
            r#"
fn main()
    let h = Holder<Handle>(1)
    let x = Handle(3)
    println(f"{h.keep(x)}")
    println(f"{x.id}")
"#
        )),
        "MER_OWN_003",
    );
}

const TWICE_TRAY: &str = r#"
struct TrayShelf
    slot Tray?

trait Tray
    fn stow(n int) int
        if true
            let _first = TrayShelf(slot: Some(self))
            let _second = TrayShelf(slot: Some(self))
            println("stowed twice")
        return n

class Plain implements Tray
    public var id int
    fn init(id int)
        self.id = id
"#;

/// A default storing its receiver twice compiles where every class
/// inheriting it is a plain value: each copy keeps a funded copy.
#[test]
fn a_default_storing_its_receiver_twice_compiles_where_no_inheritor_is_a_resource() {
    assert_heap_guard_output(
        &format!(
            "{TWICE_TRAY}\n{}",
            r#"
fn main()
    let p = Plain(1)
    println(f"{p.stow(1)}")
    println(f"{p.stow(2)}")
"#
        ),
        "stowed twice\n1\nstowed twice\n2",
    );
}

/// The same default is refused once a class inheriting it runs a hook: the
/// copy compiled for that class consumes its receiver at the first store.
#[test]
fn a_default_storing_its_receiver_twice_is_refused_where_an_inheritor_is_a_resource() {
    let program = format!(
        "{TWICE_TRAY}\n{}",
        r#"
class Lidded implements Tray
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"closed lidded {self.id}")

fn main()
    let p = Plain(1)
    println(f"{p.stow(1)}")
"#
    );
    assert_compiler_error(&program, "MER_OWN_003");
    assert_compiler_error(&program, "compiled at `Lidded`");
}

const TWICE_HOLDER: &str = r#"
struct Cell<T>
    item T?

class Holder<T>
    public var tag int
    fn init(tag int)
        self.tag = tag
    fn keep(x T) int
        if true
            let _first = Cell<T>(item: Some(x))
            let _second = Cell<T>(item: Some(x))
            println("held twice")
        return self.tag
"#;

/// A generic class's method storing its parameter twice compiles where the
/// program instantiates the class only at plain types.
#[test]
fn a_method_storing_a_type_parameter_twice_compiles_at_a_plain_instantiation() {
    assert_heap_guard_output(
        &with_handle(&format!(
            "{TWICE_HOLDER}\n{}",
            r#"
fn main()
    let n = Holder<int>(2)
    println(f"{n.keep(5)}")
"#
        )),
        "held twice\n2",
    );
}

/// The same method is refused once the program instantiates the class at a
/// resource: that copy consumes the parameter at the first store.
#[test]
fn a_method_storing_a_type_parameter_twice_is_refused_at_a_resource_instantiation() {
    let program = with_handle(&format!(
        "{TWICE_HOLDER}\n{}",
        r#"
fn main()
    let n = Holder<int>(2)
    println(f"{n.keep(5)}")
    let h = Holder<Handle>(1)
    println(f"{h.keep(Handle(1))}")
"#
    ));
    assert_compiler_error(&program, "MER_OWN_003");
    assert_compiler_error(&program, "compiled at `Handle`");
}

/// A copy built only inside a generic function's body is a copy the type
/// checker knows too: `f` called at `Handle` builds `Holder<Handle>`, so a
/// method storing its parameter twice is refused there, naming that copy, as
/// it is at a `Holder<Handle>` the program builds directly.
#[test]
fn a_method_storing_a_type_parameter_twice_is_refused_at_a_copy_built_in_a_generic_function() {
    let program = with_handle(&format!(
        "{TWICE_HOLDER}\n{}",
        r#"
fn f<T>(x T) int
    let h = Holder<T>(7)
    return h.keep(x)

fn main()
    println(f"{f(Handle(1))}")
    println("end")
"#
    ));
    assert_compiler_error(&program, "MER_OWN_003");
    assert_compiler_error(&program, "compiled at `Handle`");
}

/// The copy is known however many generic functions it is built through:
/// `g` calls `f` at its own parameter, and `g` is called at `Handle`.
#[test]
fn a_method_storing_a_type_parameter_twice_is_refused_at_a_copy_built_two_generic_calls_deep() {
    let program = with_handle(&format!(
        "{TWICE_HOLDER}\n{}",
        r#"
fn f<T>(x T) int
    let h = Holder<T>(7)
    return h.keep(x)

fn g<T>(x T) int
    return f(x)

fn main()
    println(f"{g(Handle(1))}")
"#
    ));
    assert_compiler_error(&program, "MER_OWN_003");
    assert_compiler_error(&program, "compiled at `Handle`");
}

/// A copy the program reaches only through an `extends` clause is a copy
/// the type checker knows too: `Pinned` declares no parameters and extends
/// `Holder<Handle>`, so calling the method it inherits runs the copy at
/// `Handle`, which is refused, naming that copy, though nothing builds a
/// `Holder<Handle>`.
#[test]
fn a_method_storing_a_type_parameter_twice_is_refused_at_a_copy_an_extends_clause_reaches() {
    let program = with_handle(&format!(
        "{TWICE_HOLDER}\n{}",
        r#"
class Pinned extends Holder<Handle>
    fn init(tag int)
        super.init(tag)

fn main()
    let p = Pinned(3)
    println(f"{p.keep(Handle(1))}")
    println("end")
"#
    ));
    assert_compiler_error(&program, "MER_OWN_003");
    assert_compiler_error(&program, "compiled at `Handle`");
}

/// A generic class reaches its base at the arguments its `extends` clause
/// restates: `Sub<Handle>` is a `Holder<Handle>`, so the inherited copy at
/// `Handle` is refused though the program writes only the subclass.
#[test]
fn a_method_storing_a_type_parameter_twice_is_refused_at_a_copy_a_generic_subclass_reaches() {
    let program = with_handle(&format!(
        "{TWICE_HOLDER}\n{}",
        r#"
class Sub<U> extends Holder<U>
    fn init(tag int)
        super.init(tag)

fn main()
    let s = Sub<Handle>(3)
    println(f"{s.keep(Handle(1))}")
    println("end")
"#
    ));
    assert_compiler_error(&program, "MER_OWN_003");
    assert_compiler_error(&program, "compiled at `Handle`");
}

/// The same class extending the holder at a plain type leaves the method
/// storing its parameter twice accepted.
#[test]
fn a_method_storing_a_type_parameter_twice_compiles_at_a_plain_copy_an_extends_clause_reaches() {
    assert_heap_guard_output(
        &with_handle(&format!(
            "{TWICE_HOLDER}\n{}",
            r#"
class Pinned extends Holder<int>
    fn init(tag int)
        super.init(tag)

fn main()
    let p = Pinned(3)
    println(f"{p.keep(5)}")
"#
        )),
        "held twice\n3",
    );
}

/// A copy the program reaches only through an instance a body holds is a
/// copy the type checker knows too: nothing builds a `Holder<Handle>`, but
/// the list holds them, and calling `keep` on its elements runs the copy at
/// `Handle`, which is refused, naming that copy.
#[test]
fn a_method_storing_a_type_parameter_twice_is_refused_at_a_copy_only_a_held_instance_reaches() {
    let program = with_handle(&format!(
        "use system.collections.list\n{TWICE_HOLDER}\n{}",
        r#"
fn main()
    let holders = List<Holder<Handle>>()
    for h in holders
        println(f"{h.keep(Handle(1))}")
    println("end")
"#
    ));
    assert_compiler_error(&program, "MER_OWN_003");
    assert_compiler_error(&program, "compiled at `Handle`");
}

/// The same list holding the holder at a plain type leaves the method
/// storing its parameter twice accepted.
#[test]
fn a_method_storing_a_type_parameter_twice_compiles_at_a_plain_held_instance() {
    assert_heap_guard_output(
        &with_handle(&format!(
            "use system.collections.list\n{TWICE_HOLDER}\n{}",
            r#"
fn main()
    let holders = List<Holder<int>>()
    for h in holders
        println(f"{h.keep(5)}")
    println("end")
"#
        )),
        "end",
    );
}

/// A generic function building the copy only at a plain type leaves the
/// method storing its parameter twice accepted.
#[test]
fn a_method_storing_a_type_parameter_twice_compiles_at_a_plain_copy_built_in_a_generic_function() {
    assert_heap_guard_output(
        &with_handle(&format!(
            "{TWICE_HOLDER}\n{}",
            r#"
fn f<T>(x T) int
    let h = Holder<T>(7)
    return h.keep(x)

fn main()
    println(f"{f(5)}")
"#
        )),
        "held twice\n7",
    );
}

/// The same copy storing its parameter once moves it at the store, so the
/// hook runs where the cell holding it ends, inside the call.
#[test]
fn a_method_storing_a_type_parameter_once_moves_it_at_a_copy_built_in_a_generic_function() {
    assert_heap_guard_output(
        &with_handle(
            r#"
struct Cell<T>
    item T?

class Holder<T>
    public var tag int
    fn init(tag int)
        self.tag = tag
    fn keep(x T) int
        if true
            let _first = Cell<T>(item: Some(x))
            println("held once")
        return self.tag

fn f<T>(x T) int
    let h = Holder<T>(7)
    return h.keep(x)

fn main()
    println(f"{f(Handle(1))}")
    println("end")
"#,
        ),
        "held once\nclosed 1\n7\nend",
    );
}

/// A method storing its parameter and then returning it, at a copy built
/// only inside a generic function's body, is refused there: the copy at
/// `Handle` consumes the parameter at the store, so the return reads a value
/// already handed on.
#[test]
fn a_method_storing_a_type_parameter_then_returning_it_is_refused_at_a_copy_built_in_a_generic_function(
) {
    let program = with_handle(
        r#"
struct Cell<T>
    item T?

class Holder<T>
    fn init()
        println("holder")
    fn back(x T) T
        let _c = Cell<T>(item: Some(x))
        return x

fn f<T>(x T) T
    let h = Holder<T>()
    return h.back(x)

fn main()
    let r = f(Handle(4))
    println(f"{r.id}")
    println("end")
"#,
    );
    assert_compiler_error(&program, "MER_OWN_003");
    assert_compiler_error(&program, "compiled at `Handle`");
}

/// A method storing its parameter in a loop, at a copy built only inside a
/// generic function's body, is refused there: the copy at `Handle` consumes
/// the parameter on the first pass.
#[test]
fn a_method_storing_a_type_parameter_in_a_loop_is_refused_at_a_copy_built_in_a_generic_function() {
    let program = with_handle(
        r#"
struct Cell<T>
    item T?

class Holder<T>
    fn init()
        println("holder")
    fn loop_keep(x T) int
        for i in 0..2
            let _c = Cell<T>(item: Some(x))
        return 2

fn f<T>(x T) int
    let h = Holder<T>()
    return h.loop_keep(x)

fn main()
    println(f"{f(Handle(6))}")
    println("end")
"#,
    );
    assert_compiler_error(&program, "MER_OWN_003");
    assert_compiler_error(&program, "compiled at `Handle`");
}

const CLOSURE_TRAY: &str = r#"
struct Keep
    f fn() int

trait Tray
    fn ident() int
    fn stash() int
        let _k = Keep(f: fn() int: self.ident())
        println("stashed")
        return self.ident()

class Plain implements Tray
    public var id int
    fn init(id int)
        self.id = id
    fn ident() int
        return self.id
"#;

/// A default keeping a closure over its receiver and then reading the
/// receiver compiles where every class inheriting it is a plain value, even
/// when a class implementing the trait runs a hook but overrides the
/// default: each copy's closure holds a funded copy.
#[test]
fn a_default_capturing_its_receiver_then_reading_it_compiles_where_no_inheritor_is_a_resource() {
    assert_heap_guard_output(
        &format!(
            "{CLOSURE_TRAY}\n{}",
            r#"
class Sealed implements Tray
    public var id int
    fn init(id int)
        self.id = id
    fn ident() int
        return self.id
    fn stash() int
        return self.id
    fn drop(self)
        println(f"closed sealed {self.id}")

fn main()
    let p = Plain(3)
    println(f"{p.stash()}")
    println(f"{p.stash()}")
    let s = Sealed(9)
    println(f"{s.stash()}")
    println("end")
"#
        ),
        "stashed\n3\nstashed\n3\n9\nend\nclosed sealed 9",
    );
}

/// The same default is refused once a class inheriting it runs a hook: the
/// copy compiled for that class hands its receiver to the closure it keeps.
#[test]
fn a_default_capturing_its_receiver_then_reading_it_is_refused_where_an_inheritor_is_a_resource() {
    let program = format!(
        "{CLOSURE_TRAY}\n{}",
        r#"
class Lidded implements Tray
    public var id int
    fn init(id int)
        self.id = id
    fn ident() int
        return self.id
    fn drop(self)
        println(f"closed lidded {self.id}")

fn main()
    let p = Plain(1)
    println(f"{p.stash()}")
"#
    );
    assert_compiler_error(&program, "MER_OWN_003");
    assert_compiler_error(&program, "compiled at `Lidded`");
}

/// A default capturing its receiver in a kept closure and not reading it
/// again hands it to the closure in a class running a hook, so the hook runs
/// where the closure's holder ends.
#[test]
fn a_default_capturing_its_receiver_once_hands_it_to_the_closure_at_a_resource() {
    assert_heap_guard_output(
        r#"
struct Keep
    f fn() int

trait Tray
    fn ident() int
    fn stash() int
        let _k = Keep(f: fn() int: self.ident())
        println("stashed")
        return 7

class Plain implements Tray
    public var id int
    fn init(id int)
        self.id = id
    fn ident() int
        return self.id

class Lidded implements Tray
    public var id int
    fn init(id int)
        self.id = id
    fn ident() int
        return self.id
    fn drop(self)
        println(f"closed lidded {self.id}")

fn main()
    let l = Lidded(7)
    println(f"{l.stash()}")
    let p = Plain(1)
    println(f"{p.stash()}")
    println("end")
"#,
        "stashed\nclosed lidded 7\n7\nstashed\n7\nend",
    );
}

const CLOSURE_HOLDER: &str = r#"
struct Keep
    f fn() int

class Holder<T>
    public var tag int
    fn init(tag int)
        self.tag = tag
    fn count(_x T) int
        return self.tag
    fn keep(x T) int
        let _k = Keep(f: fn() int: self.count(x))
        println("held in a closure")
        return self.count(x)
"#;

/// A generic class's method capturing its parameter in a kept closure and
/// then reading it compiles where the program instantiates the class only at
/// plain types.
#[test]
fn a_method_capturing_a_type_parameter_then_reading_it_compiles_at_a_plain_instantiation() {
    assert_heap_guard_output(
        &with_handle(&format!(
            "{CLOSURE_HOLDER}\n{}",
            r#"
fn main()
    let n = Holder<int>(2)
    println(f"{n.keep(5)}")
"#
        )),
        "held in a closure\n2",
    );
}

/// The same method is refused once the program instantiates the class at a
/// resource: that copy hands the parameter to the closure it keeps.
#[test]
fn a_method_capturing_a_type_parameter_then_reading_it_is_refused_at_a_resource_instantiation() {
    let program = with_handle(&format!(
        "{CLOSURE_HOLDER}\n{}",
        r#"
fn main()
    let n = Holder<int>(2)
    println(f"{n.keep(5)}")
    let h = Holder<Handle>(1)
    println(f"{h.keep(Handle(1))}")
"#
    ));
    assert_compiler_error(&program, "MER_OWN_003");
    assert_compiler_error(&program, "compiled at `Handle`");
}

/// A copy built only inside a generic function's body is refused alike.
#[test]
fn a_method_capturing_a_type_parameter_then_reading_it_is_refused_at_a_copy_built_in_a_generic_function(
) {
    let program = with_handle(&format!(
        "{CLOSURE_HOLDER}\n{}",
        r#"
fn f<T>(x T) int
    let h = Holder<T>(7)
    return h.keep(x)

fn main()
    println(f"{f(Handle(1))}")
    println("end")
"#
    ));
    assert_compiler_error(&program, "MER_OWN_003");
    assert_compiler_error(&program, "compiled at `Handle`");
}

/// A method capturing its parameter in a kept closure and not reading it
/// again hands it to the closure at a resource instantiation, so the hook
/// runs where the closure's holder ends.
#[test]
fn a_method_capturing_a_type_parameter_once_hands_it_to_the_closure_at_a_resource_instantiation() {
    assert_heap_guard_output(
        &with_handle(
            r#"
struct Keep
    f fn() int

class Holder<T>
    public var tag int
    fn init(tag int)
        self.tag = tag
    fn count(_x T) int
        return self.tag
    fn keep(x T) int
        let _k = Keep(f: fn() int: self.count(x))
        println("held in a closure")
        return self.tag

fn main()
    let n = Holder<int>(2)
    println(f"{n.keep(5)}")
    let h = Holder<Handle>(1)
    println(f"{h.keep(Handle(1))}")
    println("end")
"#,
        ),
        "held in a closure\n2\nheld in a closure\nclosed 1\n1\nend",
    );
}

/// A generic class moving each element of one list to another through
/// `arm`, the arm a `match` on the popped element runs for `Some(item)`,
/// and a `main` running it at `Handle`, `int` and `String`.
fn shifting_pair(arm: &str) -> String {
    let program = with_handle(&format!(
        r#"
class Pair<T>
    var a List<T>
    var b List<T>
    fn init()
        self.a = List<T>()
        self.b = List<T>()
    fn add(item T)
        self.a.push(item)
    fn put(item T)
        self.b.push(item)
    fn shift()
        while self.a.length() > 0
            match self.a.pop()
                Some(item): {arm}
                None: return

fn main()
    if true
        let p = Pair<Handle>()
        p.add(Handle(1))
        p.add(Handle(2))
        p.shift()
        println(f"shifted {{p.b.length()}}")
    let q = Pair<int>()
    q.add(4)
    q.shift()
    let s = Pair<String>()
    s.add("x")
    s.shift()
    println(f"{{q.b[0]}} {{s.b[0]}}")
"#
    ));
    format!("use system.collections.list\n{program}")
}

/// Asserts `source` prints `expected` with the heap guard silent and with
/// one holder per hooked value.
fn assert_one_holder_output(source: &str, expected: &str) {
    assert_heap_guard_output(source, expected);
    assert_hook_check_output(source, expected);
}

/// A method of a generic class handing a payload it matched out of a
/// popped element to a method of the class keeping it moves the payload on
/// at a resource instantiation: each element has one holder throughout, and
/// each hook runs once, where the list holding it ends. At `int` and
/// `String` the same bodies share the elements.
#[test]
fn a_payload_handed_to_a_keeping_method_of_a_generic_class_moves_at_a_resource() {
    assert_one_holder_output(
        &shifting_pair("self.put(item)"),
        "shifted 2\nclosed 2\nclosed 1\n4 x",
    );
}

/// The same payload stored straight into a list of the class's type
/// parameter takes the popped optional's one reference at a resource
/// instantiation, as the class written at `Handle` does, rather than a
/// retained copy beside it; at `int` and `String` the store shares it.
#[test]
fn a_payload_stored_into_a_list_of_a_generic_class_moves_at_a_resource() {
    assert_one_holder_output(
        &shifting_pair("self.b.push(item)"),
        "shifted 2\nclosed 2\nclosed 1\n4 x",
    );
}

/// The payload bound to a local first, and the local stored, moves the
/// same way: the `let` takes the popped optional's one reference at a
/// resource instantiation and the store takes it from the local.
#[test]
fn a_payload_bound_to_a_local_of_a_generic_class_moves_at_a_resource() {
    let arm = "\n                    let held = item\n                    self.b.push(held)";
    assert_one_holder_output(&shifting_pair(arm), "shifted 2\nclosed 2\nclosed 1\n4 x");
}

/// The payload written into a list literal the class stores moves into the
/// literal at a resource instantiation, as the class written at `Handle`
/// does; at `int` and `String` the literal shares it.
#[test]
fn a_payload_written_into_a_list_literal_of_a_generic_class_moves_at_a_resource() {
    let program = with_handle(
        r#"
class Nest<T>
    var a List<T>
    var c List<List<T>>
    fn init()
        self.a = List<T>()
        self.c = List<List<T>>()
    fn add(item T)
        self.a.push(item)
    fn shift()
        while self.a.length() > 0
            match self.a.pop()
                Some(item): self.c.push(List([item]))
                None: return

fn main()
    if true
        let p = Nest<Handle>()
        p.add(Handle(1))
        p.add(Handle(2))
        p.shift()
        println(f"shifted {p.c.length()}")
    let q = Nest<int>()
    q.add(4)
    q.shift()
    let s = Nest<String>()
    s.add("x")
    s.shift()
    println(f"{q.c[0][0]} {s.c[0][0]}")
"#,
    );
    assert_one_holder_output(
        &format!("use system.collections.list\n{program}"),
        "shifted 2\nclosed 2\nclosed 1\n4 x",
    );
}

/// A generic class storing a payload of a popped optional it holds in a
/// local, and reading that optional again, with `main` building it at
/// `instance` and adding `element`.
fn reading_after_storing_a_payload(instance: &str, element: &str) -> String {
    let program = with_handle(&format!(
        r#"
class Pair<T>
    var a List<T>
    var b List<T>
    fn init()
        self.a = List<T>()
        self.b = List<T>()
    fn add(item T)
        self.a.push(item)
    fn shift_one()
        let o = self.a.pop()
        match o
            Some(item): self.b.push(item)
            None: return
        println(f"{{o.is_some()}}")

fn main()
    let p = {instance}
    p.add({element})
    p.shift_one()
    println(f"{{p.b.length()}}")
"#
    ));
    format!("use system.collections.list\n{program}")
}

/// Storing the payload takes the optional it was matched out of at a
/// resource instantiation, so reading the optional after is refused there,
/// naming the copy, as the class written at `Handle` is refused; at `int`
/// the optional still holds its value and the body runs.
#[test]
fn a_matched_optional_read_after_its_payload_is_stored_is_refused_at_a_resource_copy() {
    let refused = reading_after_storing_a_payload("Pair<Handle>()", "Handle(1)");
    let diagnostic = assert_refused_at(&refused, "MER_OWN_003", "println(f\"{o.is_some()}\")");
    assert!(
        diagnostic.message.contains("compiled at `Handle`"),
        "the refusal names the copy: {diagnostic:#?}"
    );
    assert_one_holder_output(
        &reading_after_storing_a_payload("Pair<int>()", "1"),
        "true\n1",
    );
}

/// A trait generic over what it stashes, one class keeping each value it is
/// handed and one only reading it, and a generic class holding a list of
/// its first type parameter and a value of its second, which implements the
/// trait; the tests below add the method handing the list's elements on.
const STASHING_PAIR: &str = r#"
trait Stash<T>
    fn stash_t(x T) int

class Keeper<T> implements Stash<T>
    var kept List<T>
    fn init()
        self.kept = List<T>()
    public fn stash_t(x T) int
        self.kept.push(x)
        return self.kept.length()

class Looker<T> implements Stash<T>
    fn init()
        return
    public fn stash_t(_x T) int
        return 0

class Pair<T, U implements Stash<T>>
    var a List<T>
    var u U
    fn init(u U)
        self.a = List<T>()
        self.u = u
    fn add(item T)
        self.a.push(item)
"#;

/// [`STASHING_PAIR`] with `shift`, its method moving each element of its
/// list to `stash_t` by matching `scrutinee`, after `before` binds it, and a
/// `main` running it at `Handle`, `int` and `String` with a keeping `U`.
fn stashing_pair(before: &str, scrutinee: &str) -> String {
    let program = with_handle(&format!(
        r#"{STASHING_PAIR}
    fn shift()
        while self.a.length() > 0
            {before}
            match {scrutinee}
                Some(item): self.u.stash_t(item)
                None: return

fn main()
    if true
        let p = Pair<Handle, Keeper<Handle>>(Keeper<Handle>())
        p.add(Handle(1))
        p.add(Handle(2))
        p.shift()
        println(f"stashed {{p.u.kept.length()}}")
    let q = Pair<int, Keeper<int>>(Keeper<int>())
    q.add(4)
    q.shift()
    let s = Pair<String, Keeper<String>>(Keeper<String>())
    s.add("x")
    s.shift()
    println(f"{{q.u.kept[0]}} {{s.u.kept[0]}}")
"#
    ));
    format!("use system.collections.list\n{program}")
}

/// A payload of a generic class's type parameter, matched out of a popped
/// element and handed to a keeping method of its other type parameter,
/// takes the optional's one reference at a resource instantiation, whether
/// the `match` reads a local holding the popped element or the call: each
/// element has one holder throughout, and each hook runs once, where the
/// keeper ends. At `int` and `String` the same bodies share the elements.
#[test]
fn a_payload_handed_to_a_keeping_method_of_another_type_parameter_moves_at_a_resource() {
    let expected = "stashed 2\nclosed 2\nclosed 1\n4 x";
    let local = stashing_pair("let o = self.a.pop()", "o");
    assert_one_holder_output(&local, expected);
    let call = stashing_pair("", "self.a.pop()");
    assert_one_holder_output(&call, expected);
}

/// [`STASHING_PAIR`] with `shift_one`, handing the payload of a popped
/// optional it holds in a local to `stash_t` and reading that optional
/// again, and a `main` building it as `instance` and adding `element`.
fn reading_after_stashing_a_payload(instance: &str, element: &str) -> String {
    let program = with_handle(&format!(
        r#"{STASHING_PAIR}
    fn shift_one()
        let o = self.a.pop()
        match o
            Some(item): self.u.stash_t(item)
            None: return
        println(f"{{o.is_some()}}")

fn main()
    let p = {instance}
    p.add({element})
    p.shift_one()
    println("shifted")
"#
    ));
    format!("use system.collections.list\n{program}")
}

/// Handing the payload to a keeping method of the other type parameter
/// takes the optional it was matched out of at a resource instantiation, so
/// reading the optional after is refused there, naming the keeping type the
/// copy binds; at `int`, or where the method only reads the payload, the
/// optional still holds its value and the body runs, releasing it where the
/// method ends.
#[test]
fn a_matched_optional_read_after_its_payload_is_stashed_is_refused_at_a_resource_copy() {
    let refused = reading_after_stashing_a_payload(
        "Pair<Handle, Keeper<Handle>>(Keeper<Handle>())",
        "Handle(1)",
    );
    let diagnostic = assert_refused_at(&refused, "MER_OWN_003", "println(f\"{o.is_some()}\")");
    assert!(
        diagnostic.message.contains("compiled at `Keeper<Handle>`"),
        "the refusal names the copy of the keeping type: {diagnostic:#?}"
    );
    assert_one_holder_output(
        &reading_after_stashing_a_payload("Pair<int, Keeper<int>>(Keeper<int>())", "1"),
        "true\nshifted",
    );
    assert_one_holder_output(
        &reading_after_stashing_a_payload(
            "Pair<Handle, Looker<Handle>>(Looker<Handle>())",
            "Handle(1)",
        ),
        "true\nclosed 1\nshifted",
    );
}
