// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A variant carrying no payload names none of its enum's type arguments, so a
//! binding holding one is a `Slot<T>` with `T` still to be named. The first
//! use that names it (a store, a literal or a branch beside it, a call)
//! decides the type the binding has from its declaration on. The value is then
//! built and released at that type, so the payload a later store puts there is
//! released with its drop hook, once, whatever order the stores come in.

use super::super::utils::*;

const HEAD: &str = r#"
use system.collections.list
use system.collections.set

trait Shown
    fn id() int

class Looker implements Shown
    var k int
    fn init(k int)
        self.k = k
    fn drop(self)
        println(f"drop looker {self.k}")
    public fn id() int
        return self.k

enum Slot<T>
    Empty
    Full(T)

fn take(s Slot<Looker>)
    match s
        Slot.Empty: println("took empty")
        Slot.Full(x): println(f"took {x.k}")
"#;

fn with_slot(main: &str) -> String {
    format!("{HEAD}\n{main}")
}

fn assert_slot_output(main: &str, expected: &str) {
    assert_heap_guard_output(&with_slot(main), expected);
}

#[test]
fn a_payload_stored_after_the_payload_less_variant_is_dropped_once() {
    assert_slot_output(
        r#"
fn main()
    if true
        var s = Slot.Empty
        s = Slot.Full(Looker(5))
        println("stored")
    println("end")
"#,
        "stored\ndrop looker 5\nend",
    );
}

#[test]
fn a_payload_overwritten_by_the_payload_less_variant_is_dropped_there() {
    assert_slot_output(
        r#"
fn main()
    var s = Slot.Empty
    s = Slot.Full(Looker(5))
    s = Slot.Empty
    println("emptied")
"#,
        "drop looker 5\nemptied",
    );
}

#[test]
fn a_value_named_by_a_store_is_handed_to_a_function_taking_that_type() {
    assert_slot_output(
        r#"
fn main()
    if true
        var s = Slot.Empty
        s = Slot.Full(Looker(5))
        take(s)
    println("end")
"#,
        "took 5\ndrop looker 5\nend",
    );
}

#[test]
fn a_call_before_any_store_names_the_type() {
    assert_slot_output(
        r#"
fn main()
    if true
        var s = Slot.Empty
        take(s)
        s = Slot.Full(Looker(5))
        match s
            Slot.Empty: println("empty")
            Slot.Full(x): println(f"full {x.k}")
    println("end")
"#,
        "took empty\nfull 5\ndrop looker 5\nend",
    );
}

#[test]
fn a_matched_payload_has_the_type_the_store_named() {
    assert_slot_output(
        r#"
fn main()
    var s = Slot.Empty
    s = Slot.Full("a" + "b")
    match s
        Slot.Empty: println("empty")
        Slot.Full(x): println(x + "c")
"#,
        "abc",
    );
}

#[test]
fn a_list_literal_releases_its_payload_whichever_element_comes_first() {
    for elements in [
        "Slot.Empty, Slot.Full(Looker(5))",
        "Slot.Full(Looker(5)), Slot.Empty",
    ] {
        assert_slot_output(
            &format!(
                r#"
fn main()
    if true
        let s = [{elements}]
        println(f"{{s.length()}}")
    println("end")
"#
            ),
            "2\ndrop looker 5\nend",
        );
    }
}

#[test]
fn an_if_releases_its_payload_whichever_branch_carries_it() {
    for (first, second) in [
        ("Slot.Empty", "Slot.Full(Looker(5))"),
        ("Slot.Full(Looker(5))", "Slot.Empty"),
    ] {
        assert_slot_output(
            &format!(
                r#"
fn pick(c bool)
    let s = if c: {first} else: {second}
    match s
        Slot.Empty: println("empty")
        Slot.Full(x): println(f"full {{x.k}}")

fn main()
    pick({})
    pick({})
    println("end")
"#,
                first == "Slot.Empty",
                first != "Slot.Empty",
            ),
            "empty\nfull 5\ndrop looker 5\nend",
        );
    }
}

#[test]
fn a_match_releases_its_payload_whichever_arm_carries_it() {
    assert_slot_output(
        r#"
fn pick(n int)
    let s = match n
        0: Slot.Empty
        _: Slot.Full(Looker(n))
    match s
        Slot.Empty: println("empty")
        Slot.Full(x): println(f"full {x.k}")

fn main()
    pick(0)
    pick(5)
    println("end")
"#,
        "empty\nfull 5\ndrop looker 5\nend",
    );
}

#[test]
fn a_value_only_ever_empty_compiles_and_releases_nothing() {
    assert_slot_output(
        r#"
fn main()
    let s = Slot.Empty
    match s
        Slot.Empty: println("empty")
        Slot.Full(_): println("full")
"#,
        "empty",
    );
}

#[test]
fn a_return_names_the_type() {
    assert_slot_output(
        r#"
fn make(full bool) Slot<Looker>
    var s = Slot.Empty
    if full
        s = Slot.Full(Looker(5))
    return s

fn main()
    if true
        take(make(false))
        take(make(true))
    println("end")
"#,
        "took empty\ntook 5\ndrop looker 5\nend",
    );
}

#[test]
fn a_binding_read_from_an_unnamed_one_names_both() {
    assert_slot_output(
        r#"
fn main()
    if true
        let first = Slot.Empty
        var second = first
        second = Slot.Full(Looker(5))
        take(second)
    println("end")
"#,
        "took 5\ndrop looker 5\nend",
    );
}

#[test]
fn a_store_in_a_generic_body_names_the_bodys_own_parameter() {
    assert_slot_output(
        r#"
fn keep<T>(item T) int
    var s = Slot.Empty
    s = Slot.Full(item)
    return match s
        Slot.Empty: 0
        Slot.Full(_): 1

fn main()
    println(f"{keep(Looker(5))}")
    println(f"{keep('a' + 'b')} {keep(3)}")
"#,
        "drop looker 5\n1\n1 1",
    );
}

#[test]
fn two_fields_left_open_alike_are_named_apart() {
    assert_slot_output(
        r#"
struct Two<A, B>
    a A
    b B

fn main()
    if true
        var p = Two(a: Slot.Empty, b: Slot.Empty)
        p.a = Slot.Full(Looker(5))
        p.b = Slot.Full("x" + "y")
        take(p.a)
        match p.b
            Slot.Full(s): println(s)
            Slot.Empty: println("empty")
    println("end")
"#,
        "took 5\nxy\ndrop looker 5\nend",
    );
}

/// A store at another type than the first one named is refused where it is
/// written, pointing at the store that named the type.
#[test]
fn a_store_at_another_type_is_refused_pointing_at_the_first() {
    let diagnostic = assert_refused_at(
        &with_slot(
            r#"
fn main()
    var s = Slot.Empty
    s = Slot.Full(Looker(1))
    s = Slot.Full(5)
"#,
        ),
        "MER_TYP_002",
        "s = Slot.Full(5)",
    );
    assert_eq!(diagnostic.related.len(), 1, "{diagnostic:?}");
    assert!(
        diagnostic.related[0].message.contains("takes it from here"),
        "{diagnostic:?}"
    );
}

/// A type parameter names the slot as a concrete type does: the first store
/// wins, and the later one is refused.
#[test]
fn a_type_parameter_stored_first_is_not_replaced_by_a_later_type() {
    for later in ["5", "\"x\""] {
        let store = format!("s = Slot.Full({later})");
        let diagnostic = assert_refused_at(
            &with_slot(&format!(
                r#"
fn keep<T>(item T)
    var s = Slot.Empty
    s = Slot.Full(item)
    {store}

fn main()
    keep(Looker(1))
"#
            )),
            "MER_TYP_002",
            &store,
        );
        assert_eq!(diagnostic.expected.as_deref(), Some("Slot<T>"));
        assert_eq!(diagnostic.related.len(), 1, "{diagnostic:?}");
    }
}

#[test]
fn an_out_argument_names_the_type_the_callee_writes() {
    assert_slot_output(
        r#"
fn fill(s out Slot<Looker>, k int)
    s = Slot.Full(Looker(k))

fn refill<T>(s out Slot<T>, item T)
    s = Slot.Full(item)

fn keep<T>(item T) int
    var s = Slot.Empty
    refill(out s, item)
    match s
        Slot.Empty: 0
        Slot.Full(_): 1

fn count(n out int?)
    n = 3

fn main()
    if true
        var s = Slot.Empty
        fill(out s, 5)
        take(s)
    println(f"{keep(Looker(6))}")
    var n = None
    count(out n)
    println(f"{n ?? 0}")
"#,
        "took 5\ndrop looker 5\ndrop looker 6\n1\n3",
    );
}

#[test]
fn an_out_argument_named_at_another_type_is_refused_pointing_at_the_first_use() {
    let diagnostic = assert_refused_at(
        &with_slot(
            r#"
fn fill(s out Slot<int>)
    s = Slot.Full(3)

fn main()
    var s = Slot.Empty
    s = Slot.Full("a" + "b")
    fill(out s)
"#,
        ),
        "MER_TYP_002",
        "fill(out s)",
    );
    assert!(
        (diagnostic.message).contains("expected Slot<int>, got Slot<String>"),
        "{diagnostic:?}"
    );
    assert_eq!(diagnostic.related.len(), 1, "{diagnostic:?}");
}

const SLOT_OF_BOX: &str = r#"
use system.collections.list
use system.collections.set

trait Stash
    fn stash(x int) int

class Plain implements Stash
    public fn stash(x int) int
        return x

class Hooked implements Stash
    public fn stash(x int) int
        return x
    fn drop(self)
        println("drop item")

class Box<T implements Stash> implements Comparable, Hashable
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
    fn drop(self)
        println(f"drop {self.n}")

enum Slot<T implements Stash>
    Empty
    Full(Box<T>)
"#;

/// A method of the enum builds boxes at its own parameter. It is compiled at
/// the payload's type the store named, so each box it builds runs its hook.
#[test]
fn a_method_building_a_container_of_boxes_drops_each_of_them_once() {
    for (collection, filled, dropped) in [
        (
            "List",
            "l.push(Box<T>(b.item, 9))\n                l.sort()",
            "drop 9",
        ),
        ("List", "l.insert(0, Box<T>(b.item, 9))", "drop 9"),
        ("Set", "l.add(Box<T>(b.item, 9))", "drop 9"),
    ] {
        assert_heap_guard_output(
            &format!(
                r#"{SLOT_OF_BOX}
    fn count() int
        match self
            Slot.Empty: return 0
            Slot.Full(b)
                var l = {collection}<Box<T>>()
                {filled}
                return l.length()

fn main()
    if true
        var s = Slot.Empty
        s = Slot.Full(Box<Plain>(Plain(), 7))
        println(f"{{s.count()}}")
    println("end")
"#
            ),
            &format!("{dropped}\n1\ndrop 7\nend"),
        );
    }
}

/// The payload's hook runs, and then that of the value the payload holds.
#[test]
fn a_box_a_store_gives_drops_what_it_holds() {
    assert_heap_guard_output(
        &format!(
            "{SLOT_OF_BOX}\n{}",
            r#"
fn main()
    if true
        var s = Slot.Empty
        s = Slot.Full(Box<Hooked>(Hooked(), 7))
        match s
            Slot.Empty: println("empty")
            Slot.Full(b): println(f"{b.n}")
    println("end")
"#
        ),
        "7\ndrop 7\ndrop item\nend",
    );
}

/// The hook relays the instance to a method of its class's type parameter,
/// and runs at the instance the store named.
#[test]
fn a_hook_relaying_a_field_to_its_type_parameter_releases_the_field() {
    assert_heap_guard_output(
        r#"
class Note
    public var n int

trait Stash
    fn stash(x Note) int

class Looker implements Stash
    public fn stash(x Note) int
        return x.n

fn hand<U implements Stash>(u U, x Note) int
    return u.stash(x)

class Box<T implements Stash>
    public var item T
    public var note Note
    fn init(item T, note Note)
        self.item = item
        self.note = note
    fn drop(self)
        println(f"relayed {hand(self.item, self.note)}")

enum Slot<T implements Stash>
    Empty
    Full(Box<T>)

fn main()
    if true
        var s = Slot.Empty
        s = Slot.Full(Box<Looker>(Looker(), Note(n: 3)))
        match s
            Slot.Empty: println("empty")
            Slot.Full(_): println("full")
    println("end")
"#,
        "full\nrelayed 3\nend",
    );
}
