// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A function type declares an `out` parameter, `fn(n out int)` or
//! `fn(out int)`, wherever a type is written: a call through a value of that
//! type writes the caller's place, spells `out` as any call does, and a
//! function that differs from the type only in an `out` is refused.

use super::utils::*;

const BUMP: &str = r#"
use system.collections.list

fn bump(n out int)
    n += 1

fn show(n int)
    println(f"{n}")
"#;

fn with_bump(program: &str) -> String {
    format!("{BUMP}\n{program}")
}

/// Asserts `program`, after [`BUMP`], prints `expected`, clean under the
/// leak check and, in a second run, under the heap guard.
fn assert_prints_clean(program: &str, expected: &str) {
    let source = with_bump(program);
    assert_runs_with_output(&source, expected);
    assert_heap_guard_output(&source, expected);
}

#[test]
fn a_parameter_of_a_function_type_with_out_writes_every_kind_of_place() {
    assert_prints_clean(
        r#"
class Cell
    var n int

struct Point
    x int
    y int

fn twice(step fn(n out int), count out int)
    step(out count)
    step(out count)

fn main()
    var k = 1
    twice(bump, out k)
    var xs = List([1, 2, 3])
    twice(bump, out xs[1])
    var c = Cell(n: 5)
    twice(bump, out c.n)
    var p = Point(x: 1, y: 2)
    twice(bump, out p.y)
    println(f"{k} {xs[0]} {xs[1]} {xs[2]} {c.n} {p.x} {p.y}")
"#,
        "3 1 4 3 7 1 4",
    );
}

#[test]
fn a_function_type_with_out_is_written_wherever_a_type_is() {
    assert_prints_clean(
        r#"
type Step is fn(out int)

struct Ops
    step fn(n out int)
    label String

class Holder
    var step fn(out int)
    fn run(k out int)
        let step = self.step
        step(out k)

enum Act
    Do(fn(out int))
    Nothing

trait Runner
    fn run_on(step fn(out int), k out int)

class Once implements Runner
    public fn run_on(step fn(out int), k out int)
        step(out k)

fn pick(is_large bool) fn(out int)
    if is_large
        return fn(n out int): n += 100
    return bump

fn aliased(step Step, k out int)
    step(out k)

fn main()
    var k = 0
    let held fn(out int) = bump
    held(out k)
    aliased(bump, out k)
    let ops = Ops(step: bump, label: "b")
    ops.step(out k)
    Holder(step: bump).run(out k)
    println(f"{k}")
    pick(true)(out k)
    let small = pick(false)
    small(out k)
    println(f"{k}")
    let runner Runner = Once()
    runner.run_on(fn(n out int): n += 10, out k)
    println(f"{k}")
    match Act.Do(bump)
        Act.Do(step): step(out k)
        Act.Nothing: println("nothing")
    let optional fn(out int)? = bump
    match optional
        Some(step): step(out k)
        None: println("none")
    println(f"{k}")
"#,
        "4\n105\n115\n117",
    );
}

#[test]
fn a_type_parameter_is_bound_through_an_out_of_a_function_type() {
    assert_prints_clean(
        r#"
fn with<T>(change fn(slot out T), slot out T)
    change(out slot)

fn main()
    var k = 1
    with(bump, out k)
    with(fn(n out int): n *= 10, out k)
    var s = "a" + "b"
    with(fn(t out String): t = t + "c", out s)
    var xs = List([1])
    with(fn(ys out [int]): ys.push(2), out xs)
    println(f"{k} {s} {xs.length()}")
"#,
        "20 abc 2",
    );
}

#[test]
fn a_collection_holds_functions_with_out_and_each_is_called_in_a_loop() {
    assert_prints_clean(
        r#"
fn main()
    let by = 5
    var steps = List<fn(out int)>()
    steps.push(bump)
    steps.push(fn(n out int): n *= 2)
    steps.push(fn(n out int): n += by)
    var k = 1
    for step in steps
        step(out k)
    println(f"{k}")
    for i in 0..steps.length()
        steps[i](out k)
    println(f"{k}")
"#,
        "9\n25",
    );
}

#[test]
fn a_function_handed_to_itself_keeps_writing_the_first_callers_place() {
    assert_prints_clean(
        r#"
fn repeat(step fn(out int), times int, total out int)
    if times == 0: return
    step(out total)
    repeat(step, times - 1, out total)

fn main()
    var total = 0
    repeat(fn(n out int): n += 3, 5, out total)
    repeat(bump, 2, out total)
    println(f"{total}")
"#,
        "17",
    );
}

#[test]
fn a_shared_list_written_through_a_function_value_leaves_its_other_name_alone() {
    assert_prints_clean(
        r#"
fn fill(change fn(out [String]), xs out [String])
    change(out xs)
    change(out xs)

fn main()
    let word = "w" + "!"
    var xs = List([word])
    let before = xs
    fill(fn(ys out [String]): ys.push(word), out xs)
    println(f"{xs.length()} {before.length()}")
"#,
        "3 1",
    );
}

/// The elements are ints, which the callee writes through a copy stored back
/// after each call, into a list the body made its own before the first.
#[test]
fn each_element_of_an_out_list_is_written_through_a_function_value() {
    assert_prints_clean(
        r#"
fn each(change fn(n out int), xs out [int])
    for i in 0..xs.length()
        change(out xs[i])

fn first(xs out [int])
    bump(out xs[0])

fn main()
    var xs = List([1, 2, 3])
    let before = xs
    each(fn(n out int): n *= 5, out xs)
    first(out xs)
    println(f"{xs[0]} {xs[1]} {xs[2]} {before[0]} {before[2]}")
"#,
        "6 10 15 1 3",
    );
}

/// The value is lent its place, so a resource stays its caller's: changed in
/// place, or replaced with the old one released at the write.
#[test]
fn a_resource_written_through_a_function_value_keeps_its_one_owner() {
    let source = with_bump(
        r#"
class Conn
    var id int
    fn drop(self)
        println(f"drop {self.id}")

class Pool
    var conns [Conn]
    fn each(change fn(c out Conn))
        for i in 0..self.conns.length()
            change(out self.conns[i])

fn poke(c out Conn)
    c.id += 1

fn run(change fn(out Conn), c out Conn)
    change(out c)
    let again = change
    again(out c)

fn main()
    var c = Conn(id: 1)
    run(poke, out c)
    println(f"{c.id}")
    run(fn(slot out Conn): slot = Conn(id: slot.id + 10), out c)
    println(f"{c.id}")
    var pool = Pool(conns: List<Conn>())
    pool.conns.push(Conn(id: 100))
    pool.each(poke)
    pool.each(fn(slot out Conn): slot.id += 5)
    println(f"{pool.conns[0].id}")
    println("end")
"#,
    );
    let expected = "3\ndrop 3\ndrop 13\n23\n106\nend\ndrop 106\ndrop 23";
    assert_hook_check_output(&source, expected);
    assert_heap_guard_output(&source, expected);
}

/// What the function a mismatch hands over is told to declare.
const DECLARE_OUT_IN_THE_FUNCTION: &str = "a call through a `fn(out int)` hands its function a place to write, so the function declares the parameter `out` too: write `n out int` in the function, or change the type this place declares to `fn(int)`";
const DECLARE_OUT_IN_THE_TYPE: &str = "a call through a function value writes the caller's place only where its type declares `out`: declare this type as `fn(out int)`, or pass a function that takes the value as a plain parameter and returns the new one";

/// Each place a function is stored at a written type that differs from its
/// own in an `out` alone, with what its refusal says and its help.
#[test]
fn a_function_differing_from_the_type_in_an_out_alone_is_refused_everywhere() {
    let declared = r#"
struct Ops
    step fn(out int)

fn take(f fn(out int))
    var k = 1
    f(out k)

fn lend(f fn(int))
    f(1)

fn give() fn(out int)
    return HERE

fn main()
"#;
    let wants_out = "expected fn(out int), got fn(int)";
    let wants_value = "expected fn(int), got fn(out int)";
    let in_main: &[(&str, &str, &str)] = &[
        ("take(show)", wants_out, DECLARE_OUT_IN_THE_FUNCTION),
        (
            "take(fn(n int): show(n))",
            wants_out,
            DECLARE_OUT_IN_THE_FUNCTION,
        ),
        ("lend(bump)", wants_value, DECLARE_OUT_IN_THE_TYPE),
        (
            "lend(fn(n out int): n += 1)",
            wants_value,
            DECLARE_OUT_IN_THE_TYPE,
        ),
        (
            "let a fn(out int) = show",
            wants_out,
            DECLARE_OUT_IN_THE_FUNCTION,
        ),
        ("let b fn(int) = bump", wants_value, DECLARE_OUT_IN_THE_TYPE),
        (
            "let o = Ops(step: show)",
            wants_out,
            DECLARE_OUT_IN_THE_FUNCTION,
        ),
    ];
    for (statement, says, help) in in_main {
        let source = with_bump(&format!(
            "{}    {statement}\n",
            declared.replace("HERE", "bump")
        ));
        let refused = assert_refused_at(&source, "MER_TYP_002", statement);
        assert!(refused.message.contains(says), "{}", refused.message);
        assert_eq!(refused.help.as_deref(), Some(*help), "{statement}");
    }
    let returned = with_bump(&format!(
        "{}    take(give())\n",
        declared.replace("HERE", "show")
    ));
    let refused = assert_refused_at(&returned, "MER_TYP_002", "return show");
    assert!(refused.message.contains(wants_out), "{}", refused.message);
    assert_eq!(refused.help.as_deref(), Some(DECLARE_OUT_IN_THE_FUNCTION));
}

#[test]
fn a_method_whose_function_parameter_loses_the_out_does_not_implement_the_trait() {
    assert_compiler_error(
        &with_bump(
            r#"
trait Runner
    fn run_on(step fn(out int), k out int)

class Once implements Runner
    public fn run_on(step fn(int), k out int)
        step(k)

fn main()
    println("unreached")
"#,
        ),
        "fn(out int)",
    );
}

#[test]
fn device_code_calls_no_function_value_whatever_its_type_declares() {
    assert_compiler_error(
        r#"
use system.gpu

fn square(n out int)
    n = n * n

fn main()
    gpu var a = [1, 2, 3, 4]
    let f fn(out int) = square
    forall i in 0..4
        var x = a[i]
        f(out x)
        a[i] = x
"#,
        "MER_TAR_002",
    );
    assert_compiler_error(
        r#"
use system.gpu

gpu fn apply(a out [int; 4], f fn(out int))
    a[0] = 1

fn main()
    println("unreached")
"#,
        "MER_TAR_008",
    );
}
