// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A write to the value a `match` reads ends the bindings its arm's patterns
//! read out of it. Assigning the matched place or a place containing it,
//! passing either `out`, or calling a method that writes either, releases
//! the payload a binding reads, so a later use of a binding that reaches a
//! drop hook is refused (MER_OWN_011), with the repair: use the binding
//! before the write, or write after the match. A binding read only before the
//! write keeps borrowing the payload to its last use, so the hook check sees
//! one holder; a write beside the matched place, and a payload that reaches
//! no hook, are accepted.

use super::super::utils::*;
use crate::utils::miri_run_with_env;

const CODE: &str = "MER_OWN_011";

const PACK: &str = r#"
class Token
    public var id int
    fn drop(self)
        println(f"released {self.id}")

enum Pack
    Two(Token, Token)
    Empty
    fn drop(self)
        println("pack dropped")
    fn clear(self)
        self = Pack.Empty

class Holder
    public var pack Pack
    public var count int
    fn reset(self)
        self.pack = Pack.Empty

fn empty(p out Pack)
    p = Pack.Empty
"#;

fn with_pack(program: &str) -> String {
    format!("{PACK}{program}")
}

/// Run `code` with the hook check on, expecting `expected` and a clean exit.
fn assert_one_holder_output(code: &str, expected: &str) {
    let result = miri_run_with_env(code, "MIRI_HOOK_CHECK", "1");
    assert!(
        result.success,
        "expected a clean run under MIRI_HOOK_CHECK=1:\n{}",
        result.output()
    );
    assert_eq!(result.stdout.trim_end(), expected, "{}", result.stderr);
}

/// Asserts `program` is refused at the use of `a` after a write ended it,
/// with a message naming the write and a repair.
fn assert_refused_use(program: &str, write: &str) {
    let code = with_pack(program);
    let diagnostic = assert_refused_at(&code, CODE, "USE");
    assert!(
        diagnostic.message.contains("`a`") && diagnostic.message.contains(write),
        "the refusal names the binding and the write '{write}': {diagnostic:#?}"
    );
    let help = diagnostic.help.unwrap_or_default();
    assert!(
        help.contains("before") && help.contains("after the match"),
        "the refusal gives the repair: {help}"
    );
}

#[test]
fn a_payload_used_after_a_method_replaces_the_matched_value_is_refused() {
    assert_refused_use(
        r#"
fn main()
    var p = Pack.Two(Token(id: 1), Token(id: 2))
    match p
        Pack.Two(a, _)
            p.clear()
            println(f"{a.id}") // USE
        Pack.Empty: println("none")
"#,
        "p.clear()",
    );
}

#[test]
fn a_payload_used_after_the_matched_value_is_assigned_is_refused() {
    assert_refused_use(
        r#"
fn main()
    var p = Pack.Two(Token(id: 1), Token(id: 2))
    match p
        Pack.Two(a, _)
            p = Pack.Empty
            println(f"{a.id}") // USE
        Pack.Empty: println("none")
"#,
        "p",
    );
}

#[test]
fn a_payload_used_after_a_function_clears_the_matched_value_is_refused() {
    let program = |marker: &str, call: &str, after: &str| {
        format!(
            r#"
fn reset(x {marker}Pack)
    x.clear() // WRITE

fn main()
    var p = Pack.Two(Token(id: 1), Token(id: 2))
    match p
        Pack.Two(a, _)
            println(f"{{a.id}}")
            reset({call}p)
            {after}
        Pack.Empty: println("none")
"#
        )
    };
    let used_after = r#"println(f"{a.id}") // USE"#;
    assert_refused_use(&program("out ", "out ", used_after), "reset(out p)");
    assert_refused_at(
        &with_pack(&program("", "", used_after)),
        "MER_TYP_042",
        "WRITE",
    );
    assert_one_holder_output(
        &with_pack(&program("out ", "out ", r#"println("done")"#)),
        "1\npack dropped\nreleased 1\nreleased 2\ndone\npack dropped",
    );
}

#[test]
fn a_payload_used_after_the_matched_value_is_passed_out_is_refused() {
    assert_refused_use(
        r#"
fn main()
    var p = Pack.Two(Token(id: 1), Token(id: 2))
    match p
        Pack.Two(a, _)
            empty(out p)
            println(f"{a.id}") // USE
        Pack.Empty: println("none")
"#,
        "empty(out p)",
    );
}

#[test]
fn a_payload_used_after_a_place_containing_the_matched_value_is_written_is_refused() {
    assert_refused_use(
        r#"
fn main()
    var h = Holder(pack: Pack.Two(Token(id: 1), Token(id: 2)), count: 0)
    match h.pack
        Pack.Two(a, _)
            h.reset()
            println(f"{a.id}") // USE
        Pack.Empty: println("none")
"#,
        "h.reset()",
    );
}

#[test]
fn a_payload_read_again_on_the_next_pass_of_a_loop_that_writes_the_matched_value_is_refused() {
    assert_refused_use(
        r#"
fn main()
    var p = Pack.Two(Token(id: 1), Token(id: 2))
    match p
        Pack.Two(a, _)
            var i = 0
            while i < 2
                println(f"{a.id}") // USE
                if i == 1: p.clear()
                i = i + 1
        Pack.Empty: println("none")
"#,
        "p.clear()",
    );
}

#[test]
fn a_payload_handed_to_the_call_that_writes_the_matched_value_is_refused() {
    let code = with_pack(
        r#"
fn refill(p out Pack, t Token)
    println(f"refill {t.id}")
    p = Pack.Empty

fn main()
    var p = Pack.Two(Token(id: 1), Token(id: 2))
    match p
        Pack.Two(a, _)
            refill(out p, a) // USE
        Pack.Empty: println("none")
"#,
    );
    let diagnostic = assert_refused_at(&code, CODE, "USE");
    assert!(
        diagnostic.message.contains("handed to `refill(out p)`"),
        "the refusal names the call writing the matched value: {diagnostic:#?}"
    );
}

#[test]
fn a_payload_of_a_value_matched_inside_an_arm_is_ended_by_a_write_to_the_outer_value() {
    let code = with_pack(
        r#"
fn main()
    var o Pack? = Some(Pack.Two(Token(id: 1), Token(id: 2)))
    match o
        Some(inner)
            match inner
                Pack.Two(a, _)
                    o = None
                    println(f"{a.id}") // USE
                Pack.Empty: println("empty")
        None: println("none")
"#,
    );
    let diagnostic = assert_refused_at(&code, CODE, "USE");
    let help = diagnostic.help.unwrap_or_default();
    assert!(
        help.contains("write `o` after the match"),
        "the repair names the place written: {help}"
    );
}

#[test]
fn a_payload_used_in_one_arm_while_another_arm_writes_the_matched_value_has_one_holder() {
    assert_one_holder_output(
        &with_pack(
            r#"
fn main()
    var p = Pack.Two(Token(id: 1), Token(id: 2))
    match p
        Pack.Two(a, _): println(f"{a.id}")
        Pack.Empty: p.clear()
    println("end")
"#,
        ),
        "1\nend\npack dropped\nreleased 1\nreleased 2",
    );
}

#[test]
fn a_payload_used_before_the_matched_value_is_replaced_has_one_holder() {
    assert_one_holder_output(
        &with_pack(
            r#"
fn main()
    var p = Pack.Two(Token(id: 1), Token(id: 2))
    match p
        Pack.Two(a, _)
            println(f"{a.id}")
            p.clear()
        Pack.Empty: println("none")
    println("end")
"#,
        ),
        "1\npack dropped\nreleased 1\nreleased 2\nend\npack dropped",
    );
}

#[test]
fn a_payload_used_in_its_arm_and_the_value_replaced_after_the_match_has_one_holder() {
    assert_one_holder_output(
        &with_pack(
            r#"
fn main()
    var p = Pack.Two(Token(id: 1), Token(id: 2))
    match p
        Pack.Two(a, _): println(f"{a.id}")
        Pack.Empty: println("none")
    p.clear()
    println("end")
"#,
        ),
        "1\npack dropped\nreleased 1\nreleased 2\nend\npack dropped",
    );
}

#[test]
fn a_payload_used_after_a_write_beside_the_matched_place_has_one_holder() {
    assert_one_holder_output(
        &with_pack(
            r#"
fn main()
    var h = Holder(pack: Pack.Two(Token(id: 1), Token(id: 2)), count: 0)
    match h.pack
        Pack.Two(a, _)
            h.count = 1
            println(f"{a.id} {h.count}")
        Pack.Empty: println("none")
"#,
        ),
        "1 1\npack dropped\nreleased 1\nreleased 2",
    );
}

#[test]
fn a_payload_used_after_a_counted_value_replaced_beside_the_matched_place_has_one_holder() {
    assert_one_holder_output(
        &with_pack(
            r#"
class Labelled
    public var pack Pack
    public var name String

fn main()
    var h = Labelled(pack: Pack.Two(Token(id: 1), Token(id: 2)), name: "old")
    match h.pack
        Pack.Two(a, _)
            h.name = "new"
            println(f"{a.id} {h.name}")
        Pack.Empty: println("none")
"#,
        ),
        "1 new\npack dropped\nreleased 1\nreleased 2",
    );
}

/// Overwriting a hooked value beside the matched place runs its hook there,
/// and the hook receives only the overwritten token: the holder is a
/// resource nothing else holds, so the payload keeps one holder.
#[test]
fn a_payload_used_after_a_hooked_value_overwritten_beside_the_matched_place_has_one_holder() {
    assert_one_holder_output(
        &with_pack(
            r#"
class Kept
    public var pack Pack
    public var other Token

fn main()
    var h = Kept(pack: Pack.Two(Token(id: 1), Token(id: 2)), other: Token(id: 9))
    match h.pack
        Pack.Two(a, _)
            h.other = Token(id: 3)
            println(f"{a.id}")
        Pack.Empty: println("none")
"#,
        ),
        "released 9\n1\npack dropped\nreleased 1\nreleased 2\nreleased 3",
    );
}

/// `main` over a holder whose `toks` field, beside the matched `pack`, is a
/// `collection` holding `Token(id: 9)` at `key`; the arm runs `store` before
/// using the payload binding.
fn store_beside_the_matched_place(collection: &str, initial: &str, store: &str) -> String {
    format!(
        r#"use system.collections.list
use system.collections.map
{PACK}
class Stocked
    public var pack Pack
    public var toks {collection}

fn main()
    var h = Stocked(pack: Pack.Two(Token(id: 1), Token(id: 2)), toks: {initial})
    match h.pack
        Pack.Two(a, _)
            {store}
            println(f"{{a.id}}")
        Pack.Empty: println("none")
"#
    )
}

/// A store into a collection beside the matched place runs inside the
/// runtime or a collection method: a copy-on-write check, a copy, the store
/// itself and the release of the element it replaces or removes. Each
/// reaches only the collection it is handed, and the holder is a resource
/// nothing else holds, so the payload keeps one holder and every hook runs
/// where its value is released.
#[test]
fn a_payload_used_after_a_store_into_a_collection_beside_the_matched_place_has_one_holder() {
    let list = ("[Token]", "List([Token(id: 9)])");
    let map = ("Map<int, Token>", "{7: Token(id: 9)}");
    let replaced = "released 9\n1\npack dropped\nreleased 1\nreleased 2\nreleased 3";
    let removed = "released 9\n1\npack dropped\nreleased 1\nreleased 2";
    let inserted = "1\npack dropped\nreleased 1\nreleased 2\nreleased 3\nreleased 9";
    let cases = [
        (list, "h.toks[0] = Token(id: 3)", replaced),
        (list, "h.toks.set(0, Token(id: 3))", replaced),
        (list, "h.toks.remove_at(0)", removed),
        (list, "h.toks.insert(0, Token(id: 3))", inserted),
        (map, "h.toks[7] = Token(id: 3)", replaced),
        (map, "h.toks.set(7, Token(id: 3))", replaced),
        (map, "h.toks.remove(7)", removed),
    ];
    for ((collection, initial), store, expected) in cases {
        assert_one_holder_output(
            &store_beside_the_matched_place(collection, initial, store),
            expected,
        );
    }
}

/// `main` over a struct local `p` whose `pack` field is matched and whose
/// `toks` and `n` fields sit beside it, built by `build`; the arm runs
/// `store` before using the payload binding.
fn store_beside_the_matched_field_of_a_struct_local(build: &str, store: &str) -> String {
    format!(
        r#"use system.collections.list
{PACK}
struct Pair
    pack Pack
    toks [Token]
    n int

fn make() Pair
    return Pair(pack: Pack.Two(Token(id: 1), Token(id: 2)), toks: List([Token(id: 9)]), n: 0)

fn main()
    var p = {build}
    match p.pack
        Pack.Two(a, _)
            {store}
            println(f"{{a.id}}")
        Pack.Empty: println("none")
"#
    )
}

/// A write into a field of a struct local first asks whether the whole
/// struct is shared and, when it is, replaces it with a copy holding the
/// same field values. Neither changes the payload the binding reads, so a
/// store beside the matched field keeps it one holder, whether the struct
/// was built in place (the check is settled before it runs) or handed back
/// by a call (the check stays).
#[test]
fn a_payload_used_after_a_store_beside_the_matched_field_of_a_struct_local_has_one_holder() {
    let kept = "1\npack dropped\nreleased 1\nreleased 2\nreleased 9";
    let replaced = "released 9\n1\npack dropped\nreleased 1\nreleased 2\nreleased 3";
    let removed = "released 9\n1\npack dropped\nreleased 1\nreleased 2";
    let pushed = "1\npack dropped\nreleased 1\nreleased 2\nreleased 9\nreleased 3";
    let cases = [
        ("p.n = 4", kept),
        ("p.toks[0] = Token(id: 3)", replaced),
        ("p.toks.remove_at(0)", removed),
        ("p.toks.push(Token(id: 3))", pushed),
    ];
    let built_in_place =
        "Pair(pack: Pack.Two(Token(id: 1), Token(id: 2)), toks: List([Token(id: 9)]), n: 0)";
    for build in [built_in_place, "make()"] {
        for (store, expected) in cases {
            assert_one_holder_output(
                &store_beside_the_matched_field_of_a_struct_local(build, store),
                expected,
            );
        }
    }
}

/// When another binding shares the struct, the store beside the matched
/// field first replaces it with a copy holding the same field values while
/// the payload binding still reads the original's: the binding keeps its
/// value, and the other binding keeps the struct as it was.
#[test]
fn a_payload_read_after_a_store_beside_the_matched_field_of_a_shared_struct_keeps_its_value() {
    assert_one_holder_output(
        r#"
enum Label
    Named(String, String)
    Blank

struct Card
    label Label
    n int

fn main()
    var p = Card(label: Label.Named("alpha" + "x", "beta" + "y"), n: 0)
    let q = p
    match p.label
        Label.Named(a, _)
            p.n = 4
            println(f"{a} {p.n} {q.n}")
        Label.Blank: println("none")
    match q.label
        Label.Named(a, b): println(f"{a} {b} {q.n}")
        Label.Blank: println("none")
"#,
        "alphax 4 0\nalphax betay 0",
    );
}

/// A store into the matched field of a struct local still ends the payload
/// binding: the copy-on-write check before it changes nothing, the store
/// does.
#[test]
fn a_payload_used_after_the_matched_field_of_a_struct_local_is_assigned_is_refused() {
    let code = store_beside_the_matched_field_of_a_struct_local("make()", "p.pack = Pack.Empty")
        .replace("println(f\"{a.id}\")", "println(f\"{a.id}\") // USE");
    let diagnostic = assert_refused_at(&code, CODE, "USE");
    assert!(
        diagnostic.message.contains("`a`") && diagnostic.message.contains("p.pack"),
        "the refusal names the binding and the write: {diagnostic:#?}"
    );
}

/// `main` over a struct local `o` whose `inner` field is a struct whose
/// `pack` field is matched, with `toks` and `n` beside it and `m` beside
/// `inner`, built by `build`; the arm runs `store` before using the payload
/// binding.
fn store_beside_the_matched_field_of_a_nested_struct(build: &str, store: &str) -> String {
    format!(
        r#"use system.collections.list
{PACK}
struct Inner
    pack Pack
    toks [Token]
    n int

struct Outer
    inner Inner
    m int

fn make() Outer
    return Outer(inner: Inner(pack: Pack.Two(Token(id: 1), Token(id: 2)), toks: List([Token(id: 9)]), n: 0), m: 0)

fn main()
    var o = {build}
    match o.inner.pack
        Pack.Two(a, _)
            {store}
            println(f"{{a.id}} {{o.inner.n}} {{o.m}}")
        Pack.Empty: println("none")
"#
    )
}

/// A write into a field of a struct nested in a struct local copies each
/// shared struct on its path first, writing every copy back into the place
/// it was read from: `o`, then `o.inner`. Each copy holds the same field
/// values, so a store beside the matched field `o.inner.pack` keeps the
/// payload one holder, whether the struct was built in place or handed
/// back by a call.
#[test]
fn a_payload_used_after_a_store_beside_the_matched_field_of_a_nested_struct_has_one_holder() {
    let tail = "pack dropped\nreleased 1\nreleased 2";
    let cases = [
        ("o.inner.n = 4", format!("1 4 0\n{tail}\nreleased 9")),
        ("o.m = 5", format!("1 0 5\n{tail}\nreleased 9")),
        (
            "o.inner.toks[0] = Token(id: 3)",
            format!("released 9\n1 0 0\n{tail}\nreleased 3"),
        ),
        (
            "o.inner.toks.remove_at(0)",
            format!("released 9\n1 0 0\n{tail}"),
        ),
    ];
    let built_in_place = "Outer(inner: Inner(pack: Pack.Two(Token(id: 1), Token(id: 2)), toks: List([Token(id: 9)]), n: 0), m: 0)";
    for build in [built_in_place, "make()"] {
        for (store, expected) in &cases {
            assert_one_holder_output(
                &store_beside_the_matched_field_of_a_nested_struct(build, store),
                expected,
            );
        }
    }
}

/// Every shared struct or tuple on a write's path is copied and written
/// back into its own place, however deep the matched field sits and
/// whether the place is a struct's field or a tuple's member.
#[test]
fn a_payload_used_after_a_store_beside_the_matched_field_two_levels_down_has_one_holder() {
    let three_levels = with_pack(
        r#"
struct Inner
    pack Pack
    n int

struct Mid
    inner Inner
    k int

struct Outer
    mid Mid
    m int

fn make() Outer
    return Outer(mid: Mid(inner: Inner(pack: Pack.Two(Token(id: 1), Token(id: 2)), n: 0), k: 0), m: 0)

fn main()
    var o = make()
    match o.mid.inner.pack
        Pack.Two(a, _)
            o.mid.inner.n = 4
            o.mid.k = 7
            println(f"{a.id} {o.mid.inner.n} {o.mid.k}")
        Pack.Empty: println("none")
"#,
    );
    assert_one_holder_output(&three_levels, "1 4 7\npack dropped\nreleased 1\nreleased 2");
    let in_a_tuple = with_pack(
        r#"
struct Inner
    pack Pack
    n int

fn make() (Inner, int)
    return (Inner(pack: Pack.Two(Token(id: 1), Token(id: 2)), n: 0), 0)

fn main()
    var o = make()
    match o.0.pack
        Pack.Two(a, _)
            o.0.n = 4
            println(f"{a.id} {o.0.n}")
        Pack.Empty: println("none")
"#,
    );
    assert_one_holder_output(&in_a_tuple, "1 4\npack dropped\nreleased 1\nreleased 2");
}

/// A store into the matched field of a nested struct still ends the
/// payload binding: the copies written back on its path change nothing,
/// the store does.
#[test]
fn a_payload_used_after_the_matched_field_of_a_nested_struct_is_assigned_is_refused() {
    let code =
        store_beside_the_matched_field_of_a_nested_struct("make()", "o.inner.pack = Pack.Empty")
            .replace("{o.m}\")", "{o.m}\") // USE");
    let diagnostic = assert_refused_at(&code, CODE, "USE");
    assert!(
        diagnostic.message.contains("`a`") && diagnostic.message.contains("o.inner.pack"),
        "the refusal names the binding and the write: {diagnostic:#?}"
    );
}

#[test]
fn a_payload_used_after_a_write_to_a_new_binding_shadowing_the_matched_name_has_one_holder() {
    assert_one_holder_output(
        &with_pack(
            r#"
fn main()
    var p = Pack.Two(Token(id: 1), Token(id: 2))
    match p
        Pack.Two(a, _)
            var p = Pack.Empty
            p.clear()
            println(f"{a.id}")
        Pack.Empty: println("none")
    println("end")
"#,
        ),
        "pack dropped\n1\npack dropped\nend\npack dropped\nreleased 1\nreleased 2",
    );
}

#[test]
fn a_payload_without_a_hook_used_after_the_matched_value_is_replaced_keeps_the_old_value() {
    assert_one_holder_output(
        r#"
class Box
    public var id int

enum Crate
    Two(Box, Box)
    Empty
    fn clear(self)
        self = Crate.Empty
    fn size(self) int
        match self
            Crate.Two(_, _): return 2
            Crate.Empty: return 0

fn main()
    var c = Crate.Two(Box(id: 1), Box(id: 2))
    match c
        Crate.Two(a, _)
            c.clear()
            println(f"{a.id} {c.size()}")
        Crate.Empty: println("none")
"#,
        "1 0",
    );
}

/// `Bag`, an enum with a drop hook whose payload, `Item`, reaches none: a
/// binding read out of it may outlive a write to the matched value.
const BAG: &str = r#"
class Item
    public var n int

enum Bag
    Two(Item, Item)
    Empty
    fn drop(self)
        println("bag dropped")
    fn clear(self)
        self = Bag.Empty

class BagHolder
    public var bag Bag
    public var count int

fn empty(p out Bag)
    p = Bag.Empty
"#;

/// The bag `main` matches inside a holder, with `write` ending the matched
/// value inside the arm before its payload is read.
fn matching_held_bag(write: &str) -> String {
    format!(
        r#"{BAG}
fn main()
    var h = BagHolder(bag: Bag.Two(Item(n: 1), Item(n: 2)), count: 0)
    match h.bag
        Bag.Two(a, _)
            {write}
            println(f"{{a.n}}")
        Bag.Empty: println("none")
    println("end")
"#
    )
}

/// The bag `main` matches as a local of its own, with `write` ending it.
fn matching_local_bag(write: &str) -> String {
    format!(
        r#"{BAG}
fn main()
    var p = Bag.Two(Item(n: 1), Item(n: 2))
    match p
        Bag.Two(a, _)
            {write}
            println(f"{{a.n}}")
        Bag.Empty: println("none")
    println("end")
"#
    )
}

#[test]
fn a_hook_free_payload_used_after_the_held_hooked_value_is_assigned_runs_the_hook_at_the_write() {
    assert_one_holder_output(
        &matching_held_bag("h.bag = Bag.Empty"),
        "bag dropped\n1\nend\nbag dropped",
    );
}

#[test]
fn a_hook_free_payload_used_after_a_method_replaces_the_hooked_value_runs_the_hook_at_the_write() {
    assert_one_holder_output(
        &matching_local_bag("p.clear()"),
        "bag dropped\n1\nend\nbag dropped",
    );
}

#[test]
fn a_hook_free_payload_used_after_the_hooked_value_is_passed_out_runs_the_hook_at_the_write() {
    assert_one_holder_output(
        &matching_local_bag("empty(out p)"),
        "bag dropped\n1\nend\nbag dropped",
    );
}

#[test]
fn a_hook_free_payload_used_after_the_hooked_value_is_assigned_runs_the_hook_at_the_write() {
    assert_one_holder_output(
        &matching_local_bag("p = Bag.Empty"),
        "bag dropped\n1\nend\nbag dropped",
    );
}
