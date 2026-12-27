// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! An operator on a trait default's `self` is the call it stands for, made
//! on `self`: `self + other` is `self.concat(other)`, and a default is
//! compiled once for each class inheriting it, so the operator keeps an
//! operand exactly at the classes whose `concat` keeps it, as the written
//! call does. There the operand is handed over once and its hook runs where
//! its new owner lets it go; `self + self`, and `w += w` on a copy of
//! `self`, hand one value to a keeper at both positions and are refused,
//! naming the class, as `k + k` written at that class is. At a class whose
//! `concat` only reads its operands, and at a class running no hook, both
//! run. Every run is under the heap guard, with the check that a hooked
//! value never gains a second holder on.

use super::super::utils::*;

/// `Twice`'s defaults reach `concat` on `self` by the operator, by the
/// compound assignment and by the written call; `TakesOther` keeps its
/// argument, `TakesSelf` its receiver, `ReadsBoth` reads both, and each
/// prints its number when released; `Plain` runs no hook.
const TWICE: &str = r#"
use system.ops

trait Twice extends Addable
    fn twice(other Self) Self
        return self + other

    fn twice_in_place(other Self) Self
        var w = self
        w += other
        return w

    fn twice_by_call(other Self) Self
        return self.concat(other)

class TakesOther implements TRAITS
    public var n int
    var prev TakesOther?
    fn init(n int, prev TakesOther?)
        self.n = n
        self.prev = prev
    fn drop(self)
        println(f"closed {self.n}")
    public fn concat(other Self) Self
        return TakesOther(self.n + other.n, Some(other))

class TakesSelf implements TRAITS
    public var n int
    var prev TakesSelf?
    fn init(n int, prev TakesSelf?)
        self.n = n
        self.prev = prev
    fn drop(self)
        println(f"closed {self.n}")
    public fn concat(other Self) Self
        return TakesSelf(self.n + other.n, Some(self))

class ReadsBoth implements TRAITS
    public var n int
    fn init(n int)
        self.n = n
    fn drop(self)
        println(f"closed {self.n}")
    public fn concat(other Self) Self
        return ReadsBoth(self.n + other.n)

class Plain implements TRAITS
    public var n int
    fn init(n int)
        self.n = n
    public fn concat(other Self) Self
        return Plain(self.n + other.n)
"#;

/// The classes, each implementing `Twice`.
fn with_twice(main: &str) -> String {
    format!("{}\n{main}", TWICE.replace("TRAITS", "Twice"))
}

/// The classes, each implementing `Twice`, and those named in `implementors`
/// also the trait `Extra`, which declares the default `extra`.
fn with_extra(extra: &str, implementors: &[&str], main: &str) -> String {
    let mut classes = TWICE.replace("TRAITS", "Twice");
    for class in implementors {
        let declared = format!("class {class} implements Twice\n");
        classes = classes.replace(
            &declared,
            &format!("class {class} implements Twice, Extra\n"),
        );
    }
    format!("{classes}\ntrait Extra extends Addable\n{extra}\n\n{main}")
}

/// Calls the default `method` on a value of each class, the receiver and the
/// argument each a fresh value.
fn calling_each_class(method: &str) -> String {
    format!(
        r#"
fn main()
    if true
        let r = TakesSelf(1, None).{method}(TakesSelf(2, None))
        println(f"self {{r.n}}")
    if true
        let r = TakesOther(1, None).{method}(TakesOther(2, None))
        println(f"other {{r.n}}")
    if true
        let r = ReadsBoth(1).{method}(ReadsBoth(2))
        println(f"reads {{r.n}}")
    let p = Plain(1)
    println(f"plain {{p.{method}(Plain(2)).n}} {{p.n}}")
    println("end")
"#
    )
}

/// `self + other` in a default keeps, at each class, the operand that
/// class's `concat` keeps, exactly as `self.concat(other)` in a default
/// does: the kept operand's hook runs with the sum holding it, the one read
/// is released by the caller after the call, and at `ReadsBoth` and `Plain`
/// the call reads both.
#[test]
fn a_trait_default_operator_hands_over_the_operand_each_class_keeps() {
    let expected = "closed 2\nself 3\nclosed 3\nclosed 1\n\
                    closed 1\nother 3\nclosed 3\nclosed 2\n\
                    closed 1\nclosed 2\nreads 3\nclosed 3\n\
                    plain 3 1\nend";
    for method in ["twice", "twice_by_call"] {
        let source = with_twice(&calling_each_class(method));
        assert_heap_guard_output(&source, expected);
        assert_hook_check_output(&source, expected);
    }
}

/// `w += other` on a copy of `self` in a default is the same call, its
/// result stored back into `w`: each operand is held once, by the result.
#[test]
fn a_trait_default_compound_assignment_hands_over_the_operand_each_class_keeps() {
    let expected = "closed 2\nself 3\nclosed 3\nclosed 1\n\
                    closed 1\nother 3\nclosed 3\nclosed 2\n\
                    closed 1\nclosed 2\nreads 3\nclosed 3\n\
                    plain 3 1\nend";
    let source = with_twice(&calling_each_class("twice_in_place"));
    assert_heap_guard_output(&source, expected);
    assert_hook_check_output(&source, expected);
}

/// A receiver a keeping class's default operator took over is the callee's,
/// so a later use of the binding by the caller is refused.
#[test]
fn a_receiver_a_trait_default_operator_keeps_cannot_be_used_after() {
    let source = with_twice(
        r#"
fn main()
    let a = TakesSelf(1, None)
    let r = a.twice(TakesSelf(2, None))
    println(f"after {a.n} {r.n}")
"#,
    );
    assert_refused_at(&source, "MER_OWN_003", "println(f\"after");
}

/// A default reaching `concat` on `self` twice with the same operands.
const TWICE_AGAIN: &str = "    fn twice_again(other Self) Self
        let s = self + other
        let t = self + other
        return s";

/// The operand a keeping class's `concat` takes is the callee's, so using it
/// again in the default is refused at that class, naming it.
#[test]
fn a_use_after_a_trait_default_operator_kept_an_operand_is_refused_at_that_class() {
    for class in ["TakesSelf", "TakesOther"] {
        let source = with_extra(
            TWICE_AGAIN,
            &[class],
            &format!(
                "fn main()\n    let r = {class}(1, None).twice_again({class}(2, None))\n    println(f\"r {{r.n}}\")\n"
            ),
        );
        let diagnostic = assert_refused_at(&source, "MER_OWN_003", "let t = self + other");
        assert!(
            diagnostic.message.contains(&format!("`{class}`")),
            "the refusal names the class `{class}`: {diagnostic:#?}"
        );
    }
}

/// A default handing `self` to `concat` at both positions, by the operator.
const DOUBLED: &str = "    fn doubled() Self
        return self + self";

/// A default handing a copy of `self` to `concat` at both positions, by the
/// compound assignment.
const DOUBLED_IN_PLACE: &str = "    fn doubled() Self
        var w = self
        w += w
        return w";

/// `self + self` in a default, and `w += w` on a copy of `self`, hand one
/// value to a keeper at both positions: refused, naming the class, as
/// `k + k` and `a += a` written at that class are.
#[test]
fn a_trait_default_operator_handing_self_as_both_operands_is_refused_at_a_keeping_class() {
    let bodies = [
        (DOUBLED, "return self + self"),
        (DOUBLED_IN_PLACE, "w += w"),
    ];
    for (body, marker) in bodies {
        for class in ["TakesSelf", "TakesOther"] {
            let source = with_extra(body, &[class], "fn main()\n    println(\"end\")\n");
            let diagnostic = assert_refused_at(&source, "MER_OWN_003", marker);
            assert!(
                diagnostic.message.contains("more than once")
                    && diagnostic.message.contains(&format!("`{class}`")),
                "the refusal names the value passed twice and the class `{class}`: {diagnostic:#?}"
            );
        }
    }
}

/// At `ReadsBoth` and `Plain`, `self + self` and `w += w` read the value at
/// both positions, which stays the caller's: accepted, and the receiver
/// released once, by the caller.
#[test]
fn a_trait_default_operator_handing_self_as_both_operands_runs_at_a_reading_class() {
    let main = r#"
fn main()
    if true
        let r = ReadsBoth(1).doubled()
        println(f"reads {r.n}")
    let p = Plain(1)
    println(f"plain {p.doubled().n} {p.n}")
    println("end")
"#;
    let expected = "closed 1\nreads 2\nclosed 2\nplain 2 1\nend";
    for body in [DOUBLED, DOUBLED_IN_PLACE] {
        let source = with_extra(body, &["ReadsBoth", "Plain"], main);
        assert_heap_guard_output(&source, expected);
        assert_hook_check_output(&source, expected);
    }
}
