// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A value leaving a type argument open (a variant carrying no payload, an
//! empty literal) written where a type naming the enclosing body's own
//! parameter is declared. The declaration names what the value left open, as
//! it does where it names a concrete type, so the value is built, held and
//! released at the body's parameter. Each place that declares a type is asked
//! the same question, at a payload with a drop hook, at a managed one and at
//! a scalar.

use super::super::utils::*;

const HEAD: &str = r#"
enum Slot<T>
    Empty
    Full(T)

class Looker
    var k int
    fn init(k int)
        self.k = k
    fn drop(self)
        println(f"drop looker {self.k}")
"#;

fn with_slot(main: &str) -> String {
    format!("{HEAD}\n{main}")
}

fn assert_slot_output(main: &str, expected: &str) {
    assert_heap_guard_output(&with_slot(main), expected);
}

#[test]
fn a_payload_less_variant_starts_a_binding_declared_at_the_functions_parameter() {
    assert_slot_output(
        r#"
fn filled<T>(item T) Slot<T>
    var slot Slot<T> = Slot.Empty
    slot = Slot.Full(item)
    slot

fn main()
    match filled(7)
        Slot.Full(value): println(f"{value}")
        Slot.Empty: println("empty")
    match filled("a" + "b")
        Slot.Full(value): println(value)
        Slot.Empty: println("empty")
    if true
        match filled(Looker(5))
            Slot.Full(value): println(f"holds {value.k}")
            Slot.Empty: println("empty")
    println("end")
"#,
        "7\nab\nholds 5\ndrop looker 5\nend",
    );
}

/// The enum and the function may name their parameters apart, and a `let` is
/// checked as a `var` is.
#[test]
fn a_let_declared_at_a_parameter_of_another_name_holds_a_payload_less_variant() {
    assert_slot_output(
        r#"
fn vacant<Item>(item Item) Slot<Item>
    let slot Slot<Item> = Slot.Empty
    let spare Item = item
    slot

fn main()
    match vacant("a" + "b")
        Slot.Full(value): println(value)
        Slot.Empty: println("empty")
"#,
        "empty",
    );
}

#[test]
fn a_method_declares_a_binding_at_its_classs_parameter_and_at_its_own() {
    assert_slot_output(
        r#"
class Holder<T>
    var item T
    fn init(item T)
        self.item = item
    public fn beside<U>(other U) int
        var mine Slot<T> = Slot.Empty
        var theirs Slot<U> = Slot.Empty
        mine = Slot.Full(self.item)
        theirs = Slot.Full(other)
        var full = 0
        match mine
            Slot.Full(_): full = full + 1
            Slot.Empty: full = full + 10
        match theirs
            Slot.Full(_): full = full + 100
            Slot.Empty: full = full + 1000
        full

fn main()
    let holder = Holder<String>("a" + "b")
    println(f"{holder.beside(7)}")
    println(f"{holder.beside(Looker(4))}")
"#,
        "101\ndrop looker 4\n101",
    );
}

#[test]
fn a_generic_classs_field_starts_as_a_payload_less_variant() {
    assert_slot_output(
        r#"
class Cell<T>
    var slot Slot<T> = Slot.Empty
    public fn put(item T)
        self.slot = Slot.Full(item)
    public fn count() int
        match self.slot
            Slot.Full(_): 1
            Slot.Empty: 0

fn main()
    if true
        var cell = Cell<Looker>()
        println(f"{cell.count()}")
        cell.put(Looker(5))
        println(f"{cell.count()}")
    println("end")
"#,
        "0\n1\ndrop looker 5\nend",
    );
}

#[test]
fn a_payload_less_variant_is_held_at_two_parameters_in_either_order() {
    assert_heap_guard_output(
        r#"
enum Either<A, B>
    Neither
    Left(A)
    Right(B)

fn pick<A, B>(a A, b B, n int) Either<A, B>
    var chosen Either<A, B> = Either.Neither
    if n == 1
        chosen = Either.Left(a)
    if n == 2
        chosen = Either.Right(b)
    chosen

fn swapped<A, B>(a A, b B) Either<B, A>
    var chosen Either<B, A> = Either.Right(a)
    chosen = Either.Left(b)
    chosen

fn main()
    for n in 0..3
        match pick(7, "a" + "b", n)
            Either.Neither: println("neither")
            Either.Left(a): println(f"{a}")
            Either.Right(b): println(b)
    match swapped(7, "c" + "d")
        Either.Neither: println("neither")
        Either.Left(b): println(b)
        Either.Right(a): println(f"{a}")
"#,
        "neither\n7\nab\ncd",
    );
}

#[test]
fn a_nested_declaration_names_the_open_argument_at_every_depth() {
    assert_slot_output(
        r#"
fn nest<T>(item T, depth int) Slot<Slot<T>>
    var slot Slot<Slot<T>> = Slot.Empty
    if depth == 1
        slot = Slot.Full(Slot.Empty)
    if depth == 2
        slot = Slot.Full(Slot.Full(item))
    slot

fn main()
    for depth in 0..3
        match nest("a" + "b", depth)
            Slot.Empty: println("outer empty")
            Slot.Full(inner)
                match inner
                    Slot.Empty: println("inner empty")
                    Slot.Full(value): println(value)
"#,
        "outer empty\ninner empty\nab",
    );
}

/// Every branch leaves the argument open, so the declaration alone names it.
#[test]
fn a_match_of_payload_less_arms_is_held_at_the_declared_parameter() {
    assert_slot_output(
        r#"
fn joined<T>(item T, n int) Slot<T>
    var slot Slot<T> = match n
        0: Slot.Empty
        _: Slot.Empty
    if n == 1
        slot = Slot.Full(item)
    slot

fn main()
    for n in 0..2
        match joined("a" + "b", n)
            Slot.Full(value): println(value)
            Slot.Empty: println("empty")
"#,
        "empty\nab",
    );
}

#[test]
fn an_empty_collection_literal_is_held_at_the_declared_parameter() {
    assert_heap_guard_output(
        r#"
use system.collections.list

fn counted<T>(item T) int
    var items List<T> = List([])
    items.push(item)
    var keyed {String: T} = {}
    keyed["a"] = item
    var nested List<List<T>> = List([List([])])
    nested.push(List([item]))
    items.length() * 100 + keyed.length() * 10 + nested.length()

fn main()
    let of_strings = counted("a" + "b")
    println(f"{of_strings} {counted(7)}")
"#,
        "112 112",
    );
}

/// The array a list constructor copies is an instance the body holds only at
/// the type the declaration gives it, which ownership is decided over.
#[test]
fn a_list_of_payload_less_variants_releases_a_payload_pushed_later() {
    assert_heap_guard_output(
        &format!(
            "use system.collections.list\n{HEAD}\n{}",
            r#"
fn declared<T>(item T) int
    var slots List<Slot<T>> = List([Slot.Empty])
    slots.push(Slot.Full(item))
    slots.length()

fn named_later<T>(item T) int
    var slots = List([Slot.Empty])
    slots.push(Slot.Full(item))
    slots.length()

fn half_named<T>(item T) int
    var results List<Result<T, int>> = List([Result.Err(3)])
    results.push(Result.Ok(item))
    results.length()

fn main()
    println(f"{declared(Looker(1))}")
    println(f"{named_later(Looker(2))}")
    println(f"{half_named(Looker(3))}")
"#
        ),
        "drop looker 1\n2\ndrop looker 2\n2\ndrop looker 3\n2",
    );
}

#[test]
fn a_bounded_parameter_names_the_open_argument() {
    assert_heap_guard_output(
        r#"
trait Named
    fn name() String

class Dog implements Named
    public fn name() String
        "rex"

enum Kennel<T implements Named>
    Vacant
    Holds(T)

fn housed<U implements Named>(dog U) Kennel<U>
    var kennel Kennel<U> = Kennel.Vacant
    kennel = Kennel.Holds(dog)
    kennel

fn main()
    match housed(Dog())
        Kennel.Holds(dog): println(dog.name())
        Kennel.Vacant: println("vacant")
"#,
        "rex",
    );
}

/// The declaration's parameter stays the only type a later store may have.
#[test]
fn a_later_store_at_another_type_is_refused() {
    for (stored, found) in [("5", "Slot<int>"), ("other", "Slot<B>")] {
        let diagnostic = assert_refused_at(
            &with_slot(&format!(
                r#"
fn refused<A, B>(item A, other B)
    var slot Slot<A> = Slot.Empty
    slot = Slot.Full({stored})

fn main()
    refused(7, 8)
"#
            )),
            "MER_TYP_002",
            &format!("slot = Slot.Full({stored})"),
        );
        assert_eq!(diagnostic.expected.as_deref(), Some("Slot<A>"));
        assert_eq!(diagnostic.actual.as_deref(), Some(found));
    }
}

/// An argument the value left open is no disagreement, so the message shows
/// it as the declaration names it rather than by the enum's own parameter.
#[test]
fn a_mismatch_names_an_open_argument_as_the_declaration_does() {
    let diagnostic = assert_refused_at(
        r#"
fn refused<Item>(item Item) Item
    let result Result<Item, int> = Result.Err("no")
    item

fn main()
    println(f"{refused(7)}")
"#,
        "MER_TYP_002",
        r#"let result Result<Item, int> = Result.Err("no")"#,
    );
    assert!(
        diagnostic
            .message
            .contains("expected Result<Item, int>, got Result<Item, String>"),
        "{diagnostic:?}"
    );
    assert!(
        (diagnostic.help.as_deref()).is_some_and(|help| help.contains("to `Result<Item, String>`")),
        "{diagnostic:?}"
    );
}
