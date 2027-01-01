// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A lambda writes the parameter it declares `out` as a named function does,
//! and so does a function declared inside another: the caller's place holds
//! what the body left there.

use super::super::utils::*;

/// Asserts `code` prints `expected`, clean under the leak check and, in a
/// second run, under the heap guard.
fn assert_prints_clean(code: &str, expected: &str) {
    assert_runs_with_output(code, expected);
    assert_heap_guard_output(code, expected);
}

#[test]
fn a_lambda_writes_its_out_parameter_in_either_form() {
    assert_prints_clean(
        r#"
use system.collections.list

fn main()
    let step = fn(n out int): n = n + 1
    let grow = fn(n out int)
        n += 7
        n *= 2
    var k = 1
    step(out k)
    grow(out k)
    println(f"{k}")
    var xs = List([1, 2, 3])
    step(out xs[1])
    grow(out xs[2])
    println(f"{xs[0]} {xs[1]} {xs[2]}")
"#,
        "18\n1 3 20",
    );
}

#[test]
fn a_lambda_capturing_a_variable_writes_its_out_parameter() {
    assert_prints_clean(
        r#"
use system.collections.list

struct Bag
    items [String]
    n int

fn main()
    let by = 10
    let word = "w" + "!"
    let add = fn(n out int): n += by
    var k = 1
    add(out k)
    add(out k)
    let put = fn(xs out [String]): xs.push(word)
    var xs = List([word])
    let alias = xs
    put(out xs)
    put(out xs)
    println(f"{k} {xs.length()} {alias.length()}")
    let refill = fn(b out Bag)
        b.items.push(word)
        b = Bag(items: b.items, n: b.n + by)
    var b = Bag(items: List([word]), n: 1)
    let before = b
    refill(out b)
    println(f"{b.items.length()} {b.n} {before.items.length()} {before.n}")
"#,
        "21 3 1\n2 11 1 1",
    );
}

/// Each type is held its own way: an optional, a tuple held as its bytes
/// with a counted part, a counted string.
#[test]
fn a_lambda_writes_an_out_parameter_of_every_representation() {
    assert_prints_clean(
        r#"
fn main()
    let word = "x" + "y"
    let fill = fn(o out String?)
        match o
            Some(var held): held = held + word
            None: o = Some(word)
    var o String? = None
    fill(out o)
    fill(out o)
    println(o ?? "none")
    let pair = fn(t out (int, String)): t = (t.0 + 1, t.1 + word)
    var t = (1, "a" + "")
    pair(out t)
    println(f"{t.0} {t.1}")
    let wide = fn(n out i128, f out f32, b out bool)
        n = n * n
        f = f / 2.0
        b = not b
    var n = 5000000000000 as i128
    var f = 3.0 as f32
    var b = false
    wide(out n, out f, out b)
    let square = 5000000000000 as i128
    println(f"{n == square * square} {f} {b}")
"#,
        "xyxy\n2 axy\ntrue 1.5 true",
    );
}

#[test]
fn a_return_in_the_middle_of_a_lambda_restores_what_was_written_so_far() {
    assert_prints_clean(
        r#"
fn main()
    let step = fn(n out int, is_short bool) int
        n += 1
        if is_short: return 7
        n += 1
        return 8
    var k = 0
    println(f"{step(out k, true)}")
    println(f"{k}")
    println(f"{step(out k, false)}")
    println(f"{k}")
"#,
        "7\n1\n8\n3",
    );
}

#[test]
fn a_lambda_hands_its_out_parameter_on_to_a_method_a_static_and_a_lambda() {
    assert_prints_clean(
        r#"
class Steps
    var by int
    fn up(n out int)
        n += self.by
    public static fn reset(n out int)
        n = 0

fn main()
    let steps = Steps(by: 4)
    let up = fn(n out int): steps.up(out n)
    let reset = fn(n out int): Steps.reset(out n)
    let nested = fn(n out int)
        let double = fn(m out int): m *= 2
        double(out n)
        double(out n)
    var k = 1
    up(out k)
    println(f"{k}")
    nested(out k)
    println(f"{k}")
    reset(out k)
    println(f"{k}")
"#,
        "5\n20\n0",
    );
}

#[test]
fn a_lambda_with_an_out_parameter_is_returned_with_what_it_captured() {
    assert_prints_clean(
        r#"
fn adder(by int) fn(out int)
    return fn(n out int): n += by

fn joiner(tail String) fn(s out String)
    return fn(s out String): s = s + tail

fn main()
    let add = adder(3)
    let join = joiner("-" + "z")
    var k = 1
    var s = "a" + ""
    for i in 0..3
        add(out k)
        join(out s)
    println(f"{k} {s}")
"#,
        "10 a-z-z-z",
    );
}

/// A function declared inside another is a closure too, so the place it is
/// handed is written back the same way, when it calls itself and when it is
/// held as a value.
#[test]
fn a_nested_function_writes_its_out_parameter() {
    assert_prints_clean(
        r#"
use system.collections.list

fn main()
    let by = 2
    fn add(n out int)
        n += by
    fn sum_to(n int, total out int)
        if n == 0: return
        total += n
        sum_to(n - 1, out total)
    fn append(xs out [int])
        xs.push(by)
    fn shout(s out String)
        s = s + "!"
    var k = 1
    add(out k)
    sum_to(4, out k)
    let held = sum_to
    held(2, out k)
    var xs = List([1, 2])
    add(out xs[1])
    append(out xs)
    var s = "hi" + ""
    shout(out s)
    println(f"{k} {xs[1]} {xs.length()} {s}")
"#,
        "16 4 3 hi!",
    );
}

/// The parameter's `out` is written on the lambda, which the type it is
/// stored at does not supply, so the refusal names the word to write.
#[test]
fn a_lambda_stored_at_a_type_with_out_declares_its_own_parameter_out() {
    let refused = assert_refused_at(
        r#"
fn run(step fn(out int))
    var k = 1
    step(out k)

fn main()
    run(fn(n int): println(f"{n}"))
"#,
        "MER_TYP_002",
        "run(fn(n int)",
    );
    let help = refused.help.unwrap_or_default();
    assert!(help.contains("write `n out int` in the function"), "{help}");
}

#[test]
fn a_parameter_the_lambda_does_not_declare_out_is_still_lent() {
    for body in ["n = n + 1", "n += 1"] {
        assert_refused_at(
            &format!("fn main()\n    let f = fn(n int): {body}\n    f(1)\n"),
            "MER_TYP_042",
            body,
        );
    }
}

/// The closure inside holds a copy of what the outer one was handed.
#[test]
fn an_out_parameter_written_by_a_closure_inside_the_lambda_is_a_lost_write() {
    assert_refused_at(
        r#"
fn main()
    let outer = fn(n out int)
        let inner = fn(): n += 1
        inner()
    var k = 1
    outer(out k)
"#,
        "MER_TYP_090",
        "n += 1",
    );
}
