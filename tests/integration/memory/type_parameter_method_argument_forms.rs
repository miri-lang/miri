// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! An argument a generic body hands to a method called on a value of one of
//! its type parameters, or relays to one through a call, that is not a plain
//! binding of the body's own: an element or a loop element borrowed from a
//! place, a payload bound out of an optional the body owns, a value the
//! argument builds, one binding handed at two positions of the call, and a
//! conditional choosing a binding or a value it builds. Each is decided at
//! each copy of the body as the same call written at the copy's type is:
//! refused where the method keeps what it is handed, naming the copy, and
//! lent where it only reads.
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

fn hand<U implements Stash>(u out U, x Shown) int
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

/// The function `name`, which answers what `call` does of a receiver it
/// builds and hands it `out`, `rest` the arguments after it. The receiver
/// ends before the function returns.
fn answering(name: &str, call: &str, receiver: &str, rest: &str) -> String {
    format!("fn {name}() int\n    var s = {receiver}\n    return {call}(out s{rest})\n\n")
}

/// `main` printing what `call` answers of a receiver it builds and hands it
/// `out`, `rest` the arguments after it.
fn printing_of(call: &str, receiver: &str, rest: &str) -> String {
    format!(
        "{}{}",
        answering("answer", call, receiver, rest),
        printing("answer()")
    )
}

/// `main` printing, under a label each, what every call of `calls` answers
/// of the receiver named beside it, then that it ends.
fn printing_each(calls: &[(&str, &str, &str, &str)]) -> String {
    let named = |index: usize| format!("answer_{index}");
    let functions: String = (calls.iter().enumerate())
        .map(|(index, (_, call, receiver, rest))| answering(&named(index), call, receiver, rest))
        .collect();
    let lines: String = (calls.iter().enumerate())
        .map(|(index, (label, ..))| format!("    println(f\"{label} {{{}()}}\")\n", named(index)))
        .collect();
    format!("{functions}fn main()\n{lines}    println(\"end\")\n")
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
fn give_all<U implements Stash>(u out U, items List<Shown>) int
    var total = 0
    for s in items
        total = total + u.stash(s)
    return total

fn give_first<U implements Stash>(u out U, items List<Shown>) int
    return u.stash(items[0])

fn give_bound<U implements Stash>(u out U, items List<Shown>) int
    let first = items[0]
    return u.stash(first)

fn relay_first<V implements Stash>(v out V, items List<Shown>) int
    return hand(out v, items[0])
"#;

/// `main` handing a list it owns to `call` at `receiver`.
fn handing_a_list(call: &str, receiver: &str) -> String {
    format!(
        "fn main()\n    if true\n        var s = {receiver}\n        let items = List([Shown(n: 1), Shown(n: 2)])\n        println(f\"r {{{call}(out s, items)}}\")\n    println(\"end\")\n"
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
        ("relay_first", "return hand(out v, items[0])"),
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
fn give_payload<U implements Stash>(u out U) int
    let o Shown? = Some(Shown(n: 3))
    match o
        Some(x)
            let r = u.stash(x)
            println(f"after {x.n}")
            return r
        None: return 0

fn relay_payload<V implements Stash>(v out V) int
    let o Shown? = Some(Shown(n: 3))
    match o
        Some(x)
            let r = hand(out v, x)
            println(f"relayed {x.n}")
            return r
        None: return 0

fn present(o Shown?) bool
    match o
        Some(_): return true
        None: return false

fn give_then_read<U implements Stash>(u out U) int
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
fn give_payload_once<U implements Stash>(u out U) int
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
        let source = with_prelude(PAYLOADS, &printing_of(call, "Keeper()", ""));
        assert_refused_at_copy(&source, "MER_OWN_003", marker, "Keeper");
    }
}

/// At `Looker` the payload is only read: the body reads it again and the
/// optional releases it once, where it ends.
#[test]
fn a_payload_handed_to_a_reading_method_stays_the_optionals() {
    let source = with_prelude(
        PAYLOADS,
        &printing_each(&[
            ("r", "give_payload", "Looker()", ""),
            ("r", "relay_payload", "Looker()", ""),
            ("r", "give_then_read", "Looker()", ""),
        ]),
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
        &printing_each(&[
            ("read", "give_payload_once", "Looker()", ""),
            ("kept", "give_payload_once", "Keeper()", ""),
        ]),
    );
    let expected = "stashed\ndrop 4\nread 4\nstashed\ndrop 4\nkept 1\nend";
    assert_one_holder_output(&source, expected);
}

/// Generic bodies handing `stash` a value the argument builds, directly and
/// relayed to `hand`.
const BUILT: &str = r#"
fn give_built<U implements Stash>(u out U) int
    let a = u.stash(Shown(n: 5))
    let b = u.stash(make(6))
    println("body ends")
    return a + b

fn relay_built<V implements Stash>(v out V) int
    let r = hand(out v, Shown(n: 9))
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
        &printing_each(&[
            ("read", "give_built", "Looker()", ""),
            ("kept", "give_built", "Keeper()", ""),
            ("read", "relay_built", "Looker()", ""),
            ("kept", "relay_built", "Keeper()", ""),
        ]),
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

fn both<P implements Pair>(p out P) int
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
    let source = with_prelude(PAIRED, &printing_of("both", "KeepsSecond()", ""));
    assert_refused_at_copy(&source, "MER_OWN_003", "p.pair(x, x)", "KeepsSecond");
}

/// At `ReadsBoth` both positions only read the binding, which the body
/// releases once.
#[test]
fn a_binding_handed_twice_to_a_reading_method_runs() {
    let source = with_prelude(PAIRED, &printing_of("both", "ReadsBoth()", ""));
    assert_one_holder_output(&source, "paired\ndrop 4\nr 8");
}

/// Generic bodies handing `stash` a conditional that chooses a binding of
/// their own or a value it builds, then reading the binding: directly,
/// relayed to `hand`, and with the binding a payload bound out of an
/// optional the body owns.
const CHOSEN: &str = r#"
fn give_chosen<U implements Stash>(u out U, c bool) int
    let t = Shown(n: 7)
    let r = u.stash(t if c else Shown(n: 8))
    println(f"after {t.n}")
    return r

fn relay_chosen<V implements Stash>(v out V, c bool) int
    let t = Shown(n: 7)
    let r = hand(out v, t if c else Shown(n: 8))
    println(f"relayed {t.n}")
    return r

fn give_matched<U implements Stash>(u out U, c bool) int
    let t = Shown(n: 7)
    let r = u.stash((match c: true: t, false: Shown(n: 8)))
    println(f"matched {t.n}")
    return r

fn give_chosen_payload<U implements Stash>(u out U, c bool) int
    let o Shown? = Some(Shown(n: 3))
    match o
        Some(x)
            let r = u.stash(x if c else Shown(n: 8))
            println(f"after {x.n}")
            return r
        None: return 0

fn relay_chosen_payload<V implements Stash>(v out V, c bool) int
    let o Shown? = Some(Shown(n: 3))
    match o
        Some(x)
            let r = hand(out v, x if c else Shown(n: 8))
            println(f"relayed {x.n}")
            return r
        None: return 0
"#;

/// At `Keeper` the branch choosing the binding hands it to the keeper: a
/// later read is refused at that copy, naming it, as it is after handing the
/// same conditional to `Keeper.stash`.
#[test]
fn a_read_after_handing_a_chosen_binding_to_a_keeping_method_is_refused_at_that_copy() {
    let cases = [
        ("give_chosen", "after {t.n}"),
        ("relay_chosen", "relayed {t.n}"),
        ("give_matched", "matched {t.n}"),
        ("give_chosen_payload", "after {x.n}"),
        ("relay_chosen_payload", "relayed {x.n}"),
    ];
    for (call, marker) in cases {
        let source = with_prelude(CHOSEN, &printing_of(call, "Keeper()", ", true"));
        assert_refused_at_copy(&source, "MER_OWN_003", marker, "Keeper");
    }
}

/// At `Looker` the binding the conditional chooses is only read: the body
/// reads it again and releases it once, and a value the other branch builds
/// is released when the statement ends.
#[test]
fn a_chosen_binding_handed_to_a_reading_method_stays_the_bodys() {
    let calls: Vec<_> = [
        "give_chosen",
        "relay_chosen",
        "give_matched",
        "give_chosen_payload",
        "relay_chosen_payload",
    ]
    .into_iter()
    .flat_map(|call| {
        [
            ("r", call, "Looker()", ", true"),
            ("r", call, "Looker()", ", false"),
        ]
    })
    .collect();
    let source = with_prelude(CHOSEN, &printing_each(&calls));
    let expected = "after 7\ndrop 7\nr 7\ndrop 8\nafter 7\ndrop 7\nr 8\n\
                    relayed 7\ndrop 7\nr 7\ndrop 8\nrelayed 7\ndrop 7\nr 8\n\
                    matched 7\ndrop 7\nr 7\ndrop 8\nmatched 7\ndrop 7\nr 8\n\
                    after 3\ndrop 3\nr 3\ndrop 8\nafter 3\ndrop 3\nr 8\n\
                    relayed 3\ndrop 3\nr 3\ndrop 8\nrelayed 3\ndrop 3\nr 8\nend";
    assert_one_holder_output(&source, expected);
}

/// Generic bodies handing `stash` a conditional choosing a binding, or a
/// payload of an optional they own, that they do not read again.
const CHOSEN_ONCE: &str = r#"
fn give_chosen_once<U implements Stash>(u out U, c bool) int
    let t = Shown(n: 7)
    let r = u.stash(t if c else Shown(n: 8))
    println("stashed")
    return r

fn relay_chosen_once<V implements Stash>(v out V, c bool) int
    let t = Shown(n: 7)
    let r = hand(out v, t if c else Shown(n: 8))
    println("relayed")
    return r

fn give_chosen_payload_once<U implements Stash>(u out U, c bool) int
    let o Shown? = Some(Shown(n: 3))
    match o
        Some(x)
            let r = u.stash(x if c else Shown(n: 8))
            println("stashed")
            return r
        None: return 0
"#;

/// The binding a conditional chooses is the keeper's at `Keeper`, released
/// once with it, and stays the body's at `Looker`, released where its scope
/// ends; a value the other branch builds is the keeper's at `Keeper` and
/// lent at `Looker`.
#[test]
fn a_chosen_binding_handed_once_is_taken_at_a_keeping_copy_and_lent_at_a_reading_one() {
    let calls = [
        ("give_chosen_once", "stashed", 7),
        ("relay_chosen_once", "relayed", 7),
        ("give_chosen_payload_once", "stashed", 3),
    ];
    for (call, said, n) in calls {
        let source = with_prelude(
            CHOSEN_ONCE,
            &printing_each(&[
                ("r", call, "Looker()", ", true"),
                ("r", call, "Looker()", ", false"),
                ("r", call, "Keeper()", ", true"),
                ("r", call, "Keeper()", ", false"),
            ]),
        );
        let expected = format!(
            "{said}\ndrop {n}\nr {n}\ndrop 8\n{said}\ndrop {n}\nr 8\n\
             {said}\ndrop {n}\nr 1\n{said}\ndrop {n}\ndrop 8\nr 1\nend"
        );
        assert_one_holder_output(&source, &expected);
    }
}

/// A generic body handing `stash` a conditional that chooses an element of a
/// list it is lent or a value it builds.
const CHOSEN_ELEMENT: &str = r#"
fn give_chosen_element<U implements Stash>(u out U, items List<Shown>, c bool) int
    return u.stash(items[0] if c else Shown(n: 8))
"#;

/// `main` handing a list it owns to `give_chosen_element` at `receiver`, once
/// down each branch of `calls`.
fn handing_a_chosen_element(receiver: &str, calls: &[bool]) -> String {
    let lines: String = (calls.iter())
        .map(|c| format!("    println(f\"r {{give_chosen_element(out s, items, {c})}}\")\n"))
        .collect();
    format!("fn main()\n    var s = {receiver}\n    let items = List([Shown(n: 1), Shown(n: 2)])\n{lines}    println(\"end\")\n")
}

/// At `Keeper` the element the conditional chooses would gain a second
/// holder, the list still holding it: refused at that copy, naming it, as
/// handing the element to `Keeper.stash` is. At `Looker` it stays the list's,
/// and the value the other branch builds is released when the statement
/// ends.
#[test]
fn an_element_a_conditional_chooses_is_refused_at_a_keeping_copy_and_lent_at_a_reading_one() {
    let keeping = with_prelude(
        CHOSEN_ELEMENT,
        &handing_a_chosen_element("Keeper()", &[true]),
    );
    let marker = "return u.stash(items[0] if c else Shown(n: 8))";
    assert_refused_at_copy(&keeping, "MER_OWN_008", marker, "Keeper");
    let main = handing_a_chosen_element("Looker()", &[true, false]);
    let reading = with_prelude(CHOSEN_ELEMENT, &main);
    assert_one_holder_output(&reading, "r 1\ndrop 8\nr 8\nend\ndrop 1\ndrop 2");
}

/// Generic bodies handing `stash` one binding of their own named by both
/// branches of the argument, that they do not read again: through a
/// conditional, directly and relayed to `hand`, a match and the block form
/// of a conditional, and with the binding a payload bound out of an optional
/// the body owns.
const SAME_BINDING_ONCE: &str = r#"
fn give_same<U implements Stash>(u out U, c bool) int
    let t = Shown(n: 7)
    let r = u.stash(t if c else t)
    println("stashed")
    return r

fn relay_same<V implements Stash>(v out V, c bool) int
    let t = Shown(n: 7)
    let r = hand(out v, t if c else t)
    println("relayed")
    return r

fn give_same_matched<U implements Stash>(u out U, c bool) int
    let t = Shown(n: 7)
    let r = u.stash((match c: true: t, _: t))
    println("matched")
    return r

fn give_same_block<U implements Stash>(u out U, c bool) int
    let t = Shown(n: 7)
    let r = u.stash(if c: t else: t)
    println("block")
    return r

fn give_same_payload<U implements Stash>(u out U, c bool) int
    let o Shown? = Some(Shown(n: 3))
    match o
        Some(x)
            let r = u.stash(x if c else x)
            println("stashed")
            return r
        None: return 0
"#;

/// The binding both branches name is handed once, on whichever path runs:
/// the keeper's at `Keeper`, released once with it, and the body's at
/// `Looker`, released where its scope ends.
#[test]
fn a_binding_named_by_both_branches_is_taken_once_at_a_keeping_copy_and_lent_at_a_reading_one() {
    let calls = [
        ("give_same", "stashed", 7),
        ("relay_same", "relayed", 7),
        ("give_same_matched", "matched", 7),
        ("give_same_block", "block", 7),
        ("give_same_payload", "stashed", 3),
    ];
    for (call, said, n) in calls {
        let source = with_prelude(
            SAME_BINDING_ONCE,
            &printing_each(&[
                ("r", call, "Looker()", ", true"),
                ("r", call, "Looker()", ", false"),
                ("r", call, "Keeper()", ", true"),
                ("r", call, "Keeper()", ", false"),
            ]),
        );
        let lent = format!("{said}\ndrop {n}\nr {n}\n");
        let kept = format!("{said}\ndrop {n}\nr 1\n");
        let expected = format!("{lent}{lent}{kept}{kept}end");
        assert_one_holder_output(&source, &expected);
    }
}

/// Generic bodies handing `stash` one binding named by both branches of the
/// argument, then reading the binding: directly and relayed to `hand`.
const SAME_BINDING_READ: &str = r#"
fn give_same_read<U implements Stash>(u out U, c bool) int
    let t = Shown(n: 7)
    let r = u.stash(t if c else t)
    println(f"after {t.n}")
    return r

fn relay_same_read<V implements Stash>(v out V, c bool) int
    let t = Shown(n: 7)
    let r = hand(out v, t if c else t)
    println(f"relayed {t.n}")
    return r
"#;

/// At `Keeper` a read after the hand-off is refused at that copy, naming
/// it; at `Looker` the binding is only read, and stays the body's.
#[test]
fn a_read_after_handing_a_binding_named_by_both_branches_is_refused_at_a_keeping_copy_only() {
    let cases = [
        ("give_same_read", "after {t.n}"),
        ("relay_same_read", "relayed {t.n}"),
    ];
    for (call, marker) in cases {
        let source = with_prelude(SAME_BINDING_READ, &printing_of(call, "Keeper()", ", true"));
        assert_refused_at_copy(&source, "MER_OWN_003", marker, "Keeper");
    }
    let source = with_prelude(
        SAME_BINDING_READ,
        &printing_each(&[
            ("r", "give_same_read", "Looker()", ", false"),
            ("r", "relay_same_read", "Looker()", ", true"),
        ]),
    );
    assert_one_holder_output(&source, "after 7\ndrop 7\nr 7\nrelayed 7\ndrop 7\nr 7\nend");
}
