// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! An operator on a value of a generic body's type parameter calls the
//! method of whichever type a copy binds the parameter to, as the written
//! call does: `u + v` is `u.concat(v)`, its receiver the left operand and
//! its argument the right. So it keeps an operand exactly at the copies whose
//! `concat` keeps it. There a second use of the operand, or one value handed
//! as both operands, is refused, naming the copy, as the body written at that
//! copy's type is; the operand is handed over once, and its hook runs where
//! its new owner lets it go. At a copy whose `concat` only reads its
//! operands, and at `int`, the body runs. A compound assignment `w += v` is
//! the same call, its result stored back into `w`. Every run is under the
//! heap guard, with the check that a hooked value never gains a second
//! holder on.

use super::super::utils::*;

/// `TakesOther` keeps its argument, `TakesSelf` its receiver, and
/// `ReadsBoth` reads both; each one's hook prints its number.
const ADDED: &str = r#"
use system.ops

class TakesOther implements Addable
    public var n int
    var prev TakesOther?
    fn init(n int, prev TakesOther?)
        self.n = n
        self.prev = prev
    fn drop(self)
        println(f"closed {self.n}")
    public fn concat(other Self) Self
        return TakesOther(self.n + other.n, Some(other))

class TakesSelf implements Addable
    public var n int
    var prev TakesSelf?
    fn init(n int, prev TakesSelf?)
        self.n = n
        self.prev = prev
    fn drop(self)
        println(f"closed {self.n}")
    public fn concat(other Self) Self
        return TakesSelf(self.n + other.n, Some(self))

class ReadsBoth implements Addable
    public var n int
    fn init(n int)
        self.n = n
    fn drop(self)
        println(f"closed {self.n}")
    public fn concat(other Self) Self
        return ReadsBoth(self.n + other.n)

fn doubled<U implements Addable>(u U) U
    return u + u

fn summed<U implements Addable>(u U, v U) U
    return u + v

fn summed_twice<U implements Addable>(u U, v U) U
    let s = u + v
    let t = u + v
    return s

fn doubled_in_place<U implements Addable>(u U) U
    var w = u
    w += w
    return w

fn summed_in_place<U implements Addable>(u U, v U) U
    var w = u
    w += v
    return w

fn summed_locals<U implements Addable>(u U, v U) U
    let a = u
    let b = v
    return a + b

fn summed_locals_in_place<U implements Addable>(u U, v U) U
    var w = u
    let b = v
    w += b
    return w
"#;

fn with_added(main: &str) -> String {
    format!("{ADDED}\n{main}")
}

/// At a copy whose `concat` keeps either operand, `u + u` hands the value a
/// keeper took at the other position: refused at that copy, the refusal
/// naming it, as `k + k` written at that type is; and so is `w += w` at a
/// copy keeping either operand, as `a += a` is: the store replacing `w`
/// after the call changes nothing the call holds.
#[test]
fn a_generic_operator_handing_one_value_as_both_operands_is_refused_at_a_keeping_copy() {
    let cases = [
        ("doubled(TakesOther(1, None))", "return u + u", "TakesOther"),
        ("doubled(TakesSelf(1, None))", "return u + u", "TakesSelf"),
        (
            "doubled_in_place(TakesOther(1, None))",
            "w += w",
            "TakesOther",
        ),
        (
            "doubled_in_place(TakesSelf(1, None))",
            "w += w",
            "TakesSelf",
        ),
    ];
    for (call, marker, copy) in cases {
        let source = with_added(&format!(
            "fn main()\n    let r = {call}\n    println(f\"r {{r.n}}\")\n"
        ));
        let diagnostic = assert_refused_at(&source, "MER_OWN_003", marker);
        assert!(
            diagnostic.message.contains("more than once")
                && diagnostic.message.contains(&format!("`{copy}`")),
            "the refusal names the value passed twice and the copy `{copy}`: {diagnostic:#?}"
        );
    }
}

/// At `ReadsBoth` and at `int` the call reads the value at both positions,
/// which stays the body's: accepted, and released once, where the body ends.
#[test]
fn a_generic_operator_handing_one_value_as_both_operands_runs_at_a_reading_copy() {
    let source = with_added(
        r#"
fn main()
    if true
        let r = doubled(ReadsBoth(1))
        println(f"ran {r.n}")
    println(f"int {doubled(2)}")
    println("end")
"#,
    );
    let expected = "closed 1\nran 2\nclosed 2\nint 4\nend";
    assert_heap_guard_output(&source, expected);
    assert_hook_check_output(&source, expected);
}

/// At `ReadsBoth` and at `int`, `w += w` reads the value at both positions:
/// the store releases it once, replacing it with the sum.
#[test]
fn a_generic_compound_assignment_of_a_value_to_itself_runs_at_a_reading_copy() {
    let source = with_added(
        r#"
fn main()
    if true
        let r = doubled_in_place(ReadsBoth(1))
        println(f"ran {r.n}")
    println(f"int {doubled_in_place(2)}")
    println("end")
"#,
    );
    let expected = "closed 1\nran 2\nclosed 2\nint 4\nend";
    assert_heap_guard_output(&source, expected);
    assert_hook_check_output(&source, expected);
}

/// At a copy whose `concat` keeps one operand, `a + b` on bindings of the
/// body's own hands that operand over once: its hook runs with the sum
/// holding it, and the operand the copy reads is released where the body
/// ends.
#[test]
fn a_generic_operator_keeping_a_binding_of_its_own_hands_it_over_once() {
    let source = with_added(
        r#"
fn main()
    if true
        let r = summed_locals(TakesSelf(1, None), TakesSelf(2, None))
        println(f"self {r.n}")
    if true
        let r = summed_locals(TakesOther(1, None), TakesOther(2, None))
        println(f"other {r.n}")
    println(f"int {summed_locals(2, 3)}")
    println("end")
"#,
    );
    let expected =
        "closed 2\nself 3\nclosed 3\nclosed 1\nclosed 1\nother 3\nclosed 3\nclosed 2\nint 5\nend";
    assert_heap_guard_output(&source, expected);
    assert_hook_check_output(&source, expected);
}

/// At a copy whose `concat` keeps one operand, `u + v` and `w += v` hand the
/// parameter that operand reads over once, so the copy keeps it and its
/// caller hands its argument over: its hook runs with the sum holding it,
/// and the argument the copy reads is released by its caller after the call.
#[test]
fn a_generic_operator_keeping_a_parameter_hands_it_over_once() {
    let source = with_added(
        r#"
fn main()
    if true
        let r = summed(TakesSelf(1, None), TakesSelf(2, None))
        println(f"self {r.n}")
    if true
        let r = summed(TakesOther(1, None), TakesOther(2, None))
        println(f"other {r.n}")
    if true
        let r = summed_in_place(TakesOther(1, None), TakesOther(2, None))
        println(f"in place {r.n}")
    println(f"int {summed(2, 3)}")
    println("end")
"#,
    );
    let expected = "closed 2\nself 3\nclosed 3\nclosed 1\nclosed 1\nother 3\nclosed 3\nclosed 2\nclosed 1\nin place 3\nclosed 3\nclosed 2\nint 5\nend";
    assert_heap_guard_output(&source, expected);
    assert_hook_check_output(&source, expected);
}

/// At a copy whose `concat` keeps its receiver, `w += v` hands it the value
/// `w` holds, which the sum then holds, and reads `v`: each is released once.
#[test]
fn a_generic_compound_assignment_keeping_its_receiver_hands_it_over_once() {
    let source = with_added(
        r#"
fn main()
    if true
        let r = summed_in_place(TakesSelf(1, None), TakesSelf(2, None))
        println(f"self {r.n}")
    println("end")
"#,
    );
    let expected = "closed 2\nself 3\nclosed 3\nclosed 1\nend";
    assert_heap_guard_output(&source, expected);
    assert_hook_check_output(&source, expected);
}

/// The operand a keeping copy's `concat` takes is the callee's, so using it
/// again is refused at that copy, naming it.
#[test]
fn a_use_after_a_generic_operator_kept_an_operand_is_refused_at_that_copy() {
    for copy in ["TakesSelf", "TakesOther"] {
        let source = with_added(&format!(
            "fn main()\n    let r = summed_twice({copy}(1, None), {copy}(2, None))\n    println(f\"r {{r.n}}\")\n"
        ));
        let diagnostic = assert_refused_at(&source, "MER_OWN_003", "let t = u + v");
        assert!(
            diagnostic.message.contains(&format!("`{copy}`")),
            "the refusal names the copy `{copy}`: {diagnostic:#?}"
        );
    }
}

/// At `ReadsBoth` the operands stay the body's, so a second `u + v` reads
/// them again.
#[test]
fn a_use_after_a_generic_operator_read_its_operands_runs() {
    let source = with_added(
        r#"
fn main()
    if true
        let r = summed_twice(ReadsBoth(1), ReadsBoth(2))
        println(f"r {r.n}")
    println("end")
"#,
    );
    let expected = "closed 3\nclosed 1\nclosed 2\nr 3\nclosed 3\nend";
    assert_heap_guard_output(&source, expected);
    assert_hook_check_output(&source, expected);
}

/// `w += b` is the call `w + b`, its result stored back into `w`: at a copy
/// keeping either operand each value is held once, by the result `w` ends
/// holding, and released with it; at `int` it adds.
#[test]
fn a_generic_compound_assignment_keeping_an_operand_hands_it_over_once() {
    let source = with_added(
        r#"
fn main()
    if true
        let r = summed_locals_in_place(TakesSelf(1, None), TakesSelf(2, None))
        println(f"self {r.n}")
    if true
        let r = summed_locals_in_place(TakesOther(1, None), TakesOther(2, None))
        println(f"other {r.n}")
    println(f"int {summed_locals_in_place(2, 3)}")
    println("end")
"#,
    );
    let expected =
        "closed 2\nself 3\nclosed 3\nclosed 1\nclosed 1\nother 3\nclosed 3\nclosed 2\nint 5\nend";
    assert_heap_guard_output(&source, expected);
    assert_hook_check_output(&source, expected);
}
