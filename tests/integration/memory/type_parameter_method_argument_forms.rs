// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! An argument a generic body hands to a method called on a value of one of
//! its type parameters, or relays to one through a call, that is not a plain
//! binding of the body's own: an element or a loop element borrowed from a
//! place, a payload bound out of an optional the body owns, a value the
//! argument builds, and one binding handed at two positions of the call. Each is decided at each copy of the body as
//! the same call written at the copy's type is: refused where the method
//! keeps what it is handed, naming the copy, and lent where it only reads.
//! Every run is under the heap guard and the check that a hooked value never
//! gains a second holder.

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

fn make(n int) Shown
    return Shown(n: n)
"#;

fn with_prelude(forms: &str, main: &str) -> String {
    format!("{PRELUDE}\n{forms}\n{main}")
}

/// `main` printing what `call` answers, the receiver it names first built
/// in the call.
fn printing(call: &str) -> String {
    format!("fn main()\n    println(f\"r {{{call}}}\")\n")
}

/// Asserts `source` is refused with `code` at the line holding `marker`,
/// the refusal naming the copy `copy`.
fn assert_refused_at_copy(source: &str, code: &str, marker: &str, copy: &str) {
    let diagnostic = assert_refused_at(source, code, marker);
    assert!(
        diagnostic.message.contains(&format!("`{copy}`")),
        "the refusal names the copy `{copy}`: {diagnostic:#?}"
    );
}

/// Asserts `source` prints `expected` with the heap guard silent and with
/// one holder per hooked value.
fn assert_one_holder_output(source: &str, expected: &str) {
    assert_heap_guard_output(source, expected);
    assert_hook_check_output(source, expected);
}

/// Generic bodies handing `stash` an element of a list they are lent: one
/// walked by a loop, one read by index, one bound to a local first, and one
/// relayed to `hand`.
const BORROWED: &str = r#"
fn give_all<U implements Stash>(u U, items List<Shown>) int
    var total = 0
    for s in items
        total = total + u.stash(s)
    return total

fn give_first<U implements Stash>(u U, items List<Shown>) int
    return u.stash(items[0])

fn give_bound<U implements Stash>(u U, items List<Shown>) int
    let first = items[0]
    return u.stash(first)

fn relay_first<V implements Stash>(v V, items List<Shown>) int
    return hand(v, items[0])
"#;

/// `main` handing a list it owns to `call` at `receiver`.
fn handing_a_list(call: &str, receiver: &str) -> String {
    format!(
        "fn main()\n    if true\n        let items = List([Shown(n: 1), Shown(n: 2)])\n        println(f\"r {{{call}({receiver}, items)}}\")\n    println(\"end\")\n"
    )
}

/// At `Keeper` the element would gain a second holder, the list still
/// holding it: handing it is refused at that copy, as handing it to
/// `Keeper.stash` is, the refusal naming the copy.
#[test]
fn an_element_borrowed_from_a_place_handed_to_a_keeping_method_is_refused_at_that_copy() {
    let cases = [
        ("give_all", "total = total + u.stash(s)"),
        ("give_first", "return u.stash(items[0])"),
        ("give_bound", "return u.stash(first)"),
        ("relay_first", "return hand(v, items[0])"),
    ];
    for (call, marker) in cases {
        let source = with_prelude(BORROWED, &handing_a_list(call, "Keeper()"));
        assert_refused_at_copy(&source, "MER_OWN_008", marker, "Keeper");
    }
}

/// At `Looker` the element is only read: it stays the list's, released once
/// with it.
#[test]
fn an_element_borrowed_from_a_place_handed_to_a_reading_method_is_lent() {
    let cases = [
        ("give_all", "r 3"),
        ("give_first", "r 1"),
        ("give_bound", "r 1"),
        ("relay_first", "r 1"),
    ];
    for (call, printed) in cases {
        let source = with_prelude(BORROWED, &handing_a_list(call, "Looker()"));
        assert_one_holder_output(&source, &format!("{printed}\ndrop 1\ndrop 2\nend"));
    }
}

/// Generic bodies handing `stash` the payload of an optional they own, then
/// reading it, directly and relayed to `hand`, or reading the optional it
/// was matched out of.
const PAYLOADS: &str = r#"
fn give_payload<U implements Stash>(u U) int
    let o Shown? = Some(Shown(n: 3))
    match o
        Some(x)
            let r = u.stash(x)
            println(f"after {x.n}")
            return r
        None: return 0

fn relay_payload<V implements Stash>(v V) int
    let o Shown? = Some(Shown(n: 3))
    match o
        Some(x)
            let r = hand(v, x)
            println(f"relayed {x.n}")
            return r
        None: return 0

fn present(o Shown?) bool
    match o
        Some(_): return true
        None: return false

fn give_then_read<U implements Stash>(u U) int
    let o Shown? = Some(Shown(n: 3))
    var r = 0
    match o
        Some(x): r = u.stash(x)
        None: r = 0
    println(f"again {present(o)}")
    return r
"#;

/// A generic body handing `stash` the payload of an optional it owns, not
/// reading it again.
const PAYLOAD_ONCE: &str = r#"
fn give_payload_once<U implements Stash>(u U) int
    let o Shown? = Some(Shown(n: 4))
    match o
        Some(x)
            let r = u.stash(x)
            println("stashed")
            return r
        None: return 0
"#;

/// At `Keeper` the payload, and the optional it was matched out of, are the
/// keeper's from the call on: a later read is refused at that copy, naming
/// it, as it is after handing it to `Keeper.stash`.
#[test]
fn a_read_after_handing_a_payload_to_a_keeping_method_is_refused_at_that_copy() {
    let cases = [
        ("give_payload", "after {x.n}"),
        ("relay_payload", "relayed {x.n}"),
        ("give_then_read", "again {present(o)}"),
    ];
    for (call, marker) in cases {
        let source = with_prelude(PAYLOADS, &printing(&format!("{call}(Keeper())")));
        assert_refused_at_copy(&source, "MER_OWN_003", marker, "Keeper");
    }
}

/// At `Looker` the payload is only read: the body reads it again and the
/// optional releases it once, where it ends.
#[test]
fn a_payload_handed_to_a_reading_method_stays_the_optionals() {
    let source = with_prelude(
        PAYLOADS,
        r#"
fn main()
    println(f"r {give_payload(Looker())}")
    println(f"r {relay_payload(Looker())}")
    println(f"r {give_then_read(Looker())}")
    println("end")
"#,
    );
    let expected = "after 3\ndrop 3\nr 3\nrelayed 3\ndrop 3\nr 3\nagain true\ndrop 3\nr 3\nend";
    assert_one_holder_output(&source, expected);
}

/// A payload handed once is the keeper's at `Keeper`, released once with
/// it, and stays the optional's at `Looker`.
#[test]
fn a_payload_handed_once_is_taken_at_a_keeping_copy_and_lent_at_a_reading_one() {
    let source = with_prelude(
        PAYLOAD_ONCE,
        r#"
fn main()
    println(f"read {give_payload_once(Looker())}")
    println(f"kept {give_payload_once(Keeper())}")
    println("end")
"#,
    );
    let expected = "stashed\ndrop 4\nread 4\nstashed\ndrop 4\nkept 1\nend";
    assert_one_holder_output(&source, expected);
}

/// Generic bodies handing `stash` a value the argument builds, directly and
/// relayed to `hand`.
const BUILT: &str = r#"
fn give_built<U implements Stash>(u U) int
    let a = u.stash(Shown(n: 5))
    let b = u.stash(make(6))
    println("body ends")
    return a + b

fn relay_built<V implements Stash>(v V) int
    let r = hand(v, Shown(n: 9))
    println("relayed")
    return r
"#;

/// A value the argument builds is the keeper's at `Keeper`, released with
/// it, and lent at `Looker`, released when the statement ends: as the same
/// call written at either type.
#[test]
fn a_value_the_argument_builds_is_taken_at_a_keeping_copy_and_lent_at_a_reading_one() {
    let source = with_prelude(
        BUILT,
        r#"
fn main()
    println(f"read {give_built(Looker())}")
    println(f"kept {give_built(Keeper())}")
    println(f"read {relay_built(Looker())}")
    println(f"kept {relay_built(Keeper())}")
    println("end")
"#,
    );
    let expected = "drop 5\ndrop 6\nbody ends\nread 11\nbody ends\ndrop 5\ndrop 6\nkept 3\n\
                    drop 9\nrelayed\nread 9\nrelayed\ndrop 9\nkept 1\nend";
    assert_one_holder_output(&source, expected);
}

/// A generic body handing one binding at both positions of `pair`, which
/// `KeepsSecond` keeps the second of and `ReadsBoth` only reads.
const PAIRED: &str = r#"
trait Pair
    fn pair(a Shown, b Shown) int

class KeepsSecond implements Pair
    var kept List<Shown>
    fn init()
        self.kept = List<Shown>()
    public fn pair(a Shown, b Shown) int
        self.kept.push(b)
        return a.n

class ReadsBoth implements Pair
    fn init()
        return
    public fn pair(a Shown, b Shown) int
        return a.n + b.n

fn both<P implements Pair>(p P) int
    let x = Shown(n: 4)
    let r = p.pair(x, x)
    println("paired")
    return r
"#;

/// At `KeepsSecond` the call would keep the binding while lending it at the
/// other position: refused at that copy, naming it, as the same call to
/// `KeepsSecond.pair` is.
#[test]
fn a_binding_handed_twice_to_a_method_keeping_one_position_is_refused_at_that_copy() {
    let source = with_prelude(PAIRED, &printing("both(KeepsSecond())"));
    assert_refused_at_copy(&source, "MER_OWN_003", "p.pair(x, x)", "KeepsSecond");
}

/// At `ReadsBoth` both positions only read the binding, which the body
/// releases once.
#[test]
fn a_binding_handed_twice_to_a_reading_method_runs() {
    let source = with_prelude(PAIRED, &printing("both(ReadsBoth())"));
    assert_one_holder_output(&source, "paired\ndrop 4\nr 8");
}
