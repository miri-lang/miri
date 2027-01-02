// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A call lends its arguments, so a method that writes its receiver, called on
//! a parameter declared without `out`, writes nothing its caller sees. It is
//! refused where it is called (MER_TYP_042), as `xs[0] = 1` through the same
//! parameter is, and with `out` the write lands in the caller's value: one
//! holder, released once. A binding of the function's own is written freely.

use super::utils::*;

const CODE: &str = "MER_TYP_042";

const TOKEN: &str = r#"
use system.collections.list

class Token
    public var id int
    fn drop(self)
        println(f"drop {self.id}")
"#;

const CACHE: &str = r#"
class Cache
    public var n int
    fn get(_k String) int
        self.n = self.n + 1
        return 7
    fn peek(_k String) int
        return 7
"#;

const AGENT: &str = r#"
trait Agent
    fn step() int

class Rock implements Agent
    public var at int
    fn step() int
        return self.at
"#;

const WALKER: &str = r#"
class Walker implements Agent
    public var at int
    fn step() int
        self.at = self.at + 1
        return self.at
"#;

/// Asserts `code` is refused once, at the line marked `WRITE`, with `message`
/// and a help naming the declaration `declared` gives the parameter.
fn assert_write_refused(code: &str, message: &str, declared: &str) {
    let diagnostic = assert_only_refusal(CODE, code, "WRITE", message);
    let help = diagnostic.help.unwrap_or_default();
    assert!(help.contains(declared), "the help declares it: {help}");
}

#[test]
fn a_push_onto_a_lent_list_is_refused_naming_the_parameter() {
    assert_write_refused(
        r#"
use system.collections.list

fn fill(xs [int])
    xs.push(1) // WRITE

fn main()
    var ys = List<int>()
    fill(ys)
    println(f"{ys.length()}")
"#,
        "'push' writes 'xs', a parameter its caller lends: only a parameter declared 'out' is written for the caller",
        "declare the parameter 'xs' 'out' ('xs out [int]')",
    );
}

#[test]
fn a_push_onto_an_out_list_is_seen_by_the_caller_and_through_a_function_value() {
    assert_runs_with_output(
        r#"
use system.collections.list

fn fill(xs out [int])
    xs.push(1)

fn main()
    var ys = List<int>()
    fill(out ys)
    println(f"{ys.length()}")
    let f = fill
    f(out ys)
    println(f"{ys.length()}")
"#,
        "1\n2",
    );
}

#[test]
fn a_cache_lent_to_a_function_is_read_and_not_written() {
    let refused = format!(
        "{CACHE}
fn score(c Cache) int
    return c.get(\"a\") // WRITE

fn main()
    let c = Cache(0)
    println(f\"{{score(c)}}\")
"
    );
    assert_write_refused(
        &refused,
        "'get' writes 'c', a parameter its caller lends: only a parameter declared 'out' is written for the caller",
        "'c out Cache'",
    );
    assert_runs_with_output(
        &format!(
            "{CACHE}
fn score(c out Cache) int
    return c.get(\"a\")

fn look(c Cache) int
    return c.peek(\"a\")

fn main()
    var c = Cache(0)
    println(f\"{{score(out c)}} {{look(c)}} {{c.n}}\")
"
        ),
        "7 7 1",
    );
}

#[test]
fn a_trait_typed_parameter_is_written_when_any_implementor_writes() {
    let program = r#"
fn go(a Agent) int
    return a.step() // WRITE

fn main()
    println(f"{go(Rock(4))}")
"#;
    assert_runs_with_output(&format!("{AGENT}{program}"), "4");
    assert_write_refused(
        &format!("{AGENT}{WALKER}{program}"),
        "'step' writes 'a' in a type implementing or extending 'Agent', a parameter its caller lends: only a parameter declared 'out' is written for the caller",
        "'a out Agent'",
    );
}

#[test]
fn a_resource_the_function_keeps_is_its_own_to_write() {
    assert_hook_check_output(
        &format!(
            "{TOKEN}
    fn rename()
        self.id = 9

fn renamed(t Token) Token
    t.rename()
    return t

fn main()
    let t = renamed(Token(1))
    println(f\"{{t.id}}\")
"
        ),
        "9\ndrop 9",
    );
}

#[test]
fn a_list_of_resources_the_function_keeps_is_its_own_to_write() {
    assert_hook_check_output(
        &format!(
            "{TOKEN}
fn filled(xs [Token]) [Token]
    xs.push(Token(7))
    return xs

fn main()
    let xs = filled(List([Token(6)]))
    println(f\"{{xs.length()}}\")
"
        ),
        "2\ndrop 6\ndrop 7",
    );
}

#[test]
fn an_atomic_operation_writes_the_buffer_it_is_lent() {
    assert_builds(
        r#"
use system.collections.array
use system.gpu.atomic

gpu fn count(hits Array<Atomic<u32>, 4>)
    atomic_add(hits, kernel.thread_idx.x, 1 as u32)

fn main()
    gpu var hits = Array<Atomic<u32>, 4>()
    count(hits).launch(Dim3(1, 1, 1), Dim3(4, 1, 1))
"#,
    );
}

#[test]
fn a_parameter_of_a_base_class_is_written_when_a_subclass_writes() {
    assert_write_refused(
        r#"
class Shape
    public var n int
    fn touch() int
        return self.n

class Square extends Shape
    fn touch() int
        self.n = self.n + 1
        return self.n

fn poke(s Shape) int
    return s.touch() // WRITE

fn main()
    println(f"{poke(Square(1))}")
"#,
        "'touch' writes 's' in a type implementing or extending 'Shape', a parameter its caller lends: only a parameter declared 'out' is written for the caller",
        "'s out Shape'",
    );
}

#[test]
fn a_place_in_a_lent_parameter_is_refused_naming_both() {
    assert_write_refused(
        r#"
use system.collections.list

struct World
    cells [[int]]

fn wipe(w World)
    w.cells[0].clear() // WRITE

fn main()
    let w = World(cells: List([List([1])]))
    wipe(w)
    println(f"{w.cells[0].length()}")
"#,
        "'clear' writes 'w.cells[0]', a place in 'w', a parameter its caller lends: only a parameter declared 'out' is written for the caller",
        "'w out World'",
    );
}

#[test]
fn the_element_a_loop_over_a_lent_parameter_binds_is_refused() {
    let message = "'push' writes 'row', a place in 'rows', a parameter its caller lends: only a parameter declared 'out' is written for the caller";
    assert_write_refused(
        r#"
use system.collections.list

fn grow(rows [[int]])
    for row in rows
        row.push(1) // WRITE

fn main()
    let rows = List([List([0])])
    grow(rows)
    println(f"{rows[0].length()}")
"#,
        message,
        "'rows out [[int]]'",
    );
    assert_runs_with_output(
        r#"
use system.collections.list

fn grow(rows out [[int]])
    for row in rows
        row.push(1)

fn main()
    var rows = List([List([0]), List([0, 0])])
    grow(out rows)
    println(f"{rows[0].length()} {rows[1].length()}")
"#,
        "2 3",
    );
}

#[test]
fn a_lambdas_parameter_is_lent_as_a_functions_is() {
    let diagnostic = assert_refused_at(
        r#"
use system.collections.list

fn main()
    let f = fn(xs [int]): xs.push(4) // WRITE
    var ys = List([1, 2])
    f(ys)
    println(f"{ys.length()}")
"#,
        CODE,
        "WRITE",
    );
    assert!(
        diagnostic.message.starts_with("'push' writes 'xs'"),
        "{diagnostic:#?}"
    );
    assert!(diagnostic.repair.is_none(), "{diagnostic:#?}");
}

#[test]
fn a_lambda_and_a_nested_function_write_a_parameter_they_declare_out() {
    assert_heap_guard_output(
        r#"
use system.collections.list

fn main()
    let grow = fn(xs out [int], n int): xs.push(n)
    let raise = fn(n out int) int
        n += 4
        return n
    fn refill(xs out [int])
        xs[0] = 9
        xs.push(5)
    var ys = List([1])
    grow(out ys, 2)
    refill(out ys)
    var k = 1
    let raised = raise(out k)
    println(f"{ys.length()} {ys[0]} {raised} {k}")
"#,
        "3 9 5 5",
    );
}

/// A function handed its parameter `out` may not keep it, so handing one on
/// through a function value leaves it the caller's.
#[test]
fn an_out_parameter_is_handed_on_through_a_function_value() {
    assert_hook_check_output(
        &format!(
            "{TOKEN}
fn put(l out [Token])
    l.push(Token(7))

fn twice(l out [Token])
    let f = put
    f(out l)
    f(out l)

fn main()
    var m = List<Token>()
    twice(out m)
    println(f\"{{m.length()}}\")
"
        ),
        "2\ndrop 7\ndrop 7",
    );
}

#[test]
fn a_runtime_call_that_writes_its_argument_is_refused_on_a_lent_parameter() {
    let program = |marker: &str, call: &str| {
        format!(
            r#"
use system.collections.list

@writes("l")
runtime "core" fn miri_rt_list_reverse(l [int])

fn turn(l {marker}[int])
    miri_rt_list_reverse(l) // WRITE

fn main()
    var l = List([3, 1, 2])
    turn({call}l)
    println(f"{{l[0]}}")
"#
        )
    };
    assert_write_refused(
        &program("", ""),
        "'miri_rt_list_reverse' writes 'l', a parameter its caller lends: only a parameter declared 'out' is written for the caller",
        "'l out [int]'",
    );
    assert_runs_with_output(&program("out ", "out "), "2");
}

/// The entry point's value declares `out` what it writes, so a call through the
/// value is held to the rule of a call by its name.
#[test]
fn a_runtime_writer_held_in_a_variable_writes_only_an_out_parameter() {
    let program = |marker: &str, call: &str| {
        format!(
            r#"
use system.collections.list

@writes("l")
runtime "core" fn miri_rt_list_reverse(l [int])

fn turn(l {marker}[int])
    let reverse = miri_rt_list_reverse
    reverse(out l) // WRITE

fn main()
    var l = List([3, 1, 2])
    turn({call}l)
    println(f"{{l[0]}}")
"#
        )
    };
    let diagnostic = assert_refused_at(&program("", ""), CODE, "WRITE");
    assert!(
        diagnostic
            .message
            .starts_with("'out' parameter 'l' is handed 'l', but 'l' is immutable"),
        "{diagnostic:#?}"
    );
    assert!(diagnostic.repair.is_some(), "{diagnostic:#?}");
    assert_heap_guard_output(&program("out ", "out "), "2");
}

/// A call through a function value of any spelling writes only what its
/// caller owns: a parameter it was lent, a place in one and the element a loop
/// over one binds are refused, and each is written once declared `out`.
#[test]
fn a_call_through_a_function_value_writes_only_an_out_parameter() {
    let program = |function: &str, marker: &str, call: &str, arguments: &str| {
        let declared = function.replace("LENT ", marker);
        format!(
            r#"
use system.collections.list

class Tool
    public var fill fn(out [int])

fn fill(v out [int])
    v.push(7)

{declared}

fn main()
    var rows = List([List([1]), List([2])])
    write({call}rows{arguments})
    println(f"{{rows[0].length()}} {{rows[1].length()}}")
"#
        )
    };
    let whole = "fn write(rows LENT [[int]], f fn(v out [[int]]))\n    f(out rows) // WRITE";
    let element = "fn write(rows LENT [[int]], f fn(v out [int]))\n    f(out rows[0]) // WRITE";
    for (function, arguments, written) in [
        (whole, ", fn(v out [[int]]): v[0].push(7)", "2 1"),
        (element, ", fill", "2 1"),
        (element, ", fn(v out [int]): v.push(7)", "2 1"),
        (
            "fn write(rows LENT [[int]])\n    let f = fill\n    f(out rows[0]) // WRITE",
            "",
            "2 1",
        ),
        (
            "fn write(rows LENT [[int]])\n    let f = fn(v out [int]): v.push(7)\n    f(out rows[0]) // WRITE",
            "",
            "2 1",
        ),
        (
            "fn write(rows LENT [[int]], t Tool)\n    t.fill(out rows[0]) // WRITE",
            ", Tool(fill: fill)",
            "2 1",
        ),
        (
            "fn write(rows LENT [[int]], f fn(out [int]))\n    for row in rows\n        f(out row) // WRITE",
            ", fill",
            "2 2",
        ),
    ] {
        let diagnostic = assert_refused_at(&program(function, "", "", arguments), CODE, "WRITE");
        let help = diagnostic.help.unwrap_or_default();
        assert!(help.contains("'rows out [[int]]'"), "{function}\n{help}");
        assert!(diagnostic.repair.is_some(), "{function}");
        assert_heap_guard_output(&program(function, "out ", "out ", arguments), written);
    }
}

/// An argument given by name carries no mark, so which one the call takes
/// `out` is read off the value's type: the resource stays the caller's.
#[test]
fn an_out_parameter_is_handed_on_by_name_through_a_function_value() {
    assert_hook_check_output(
        &format!(
            "{TOKEN}
fn twice(step fn(t out Token), t out Token)
    step(t: t)
    step(out t)

fn main()
    var t = Token(7)
    twice(fn(t out Token): t.id += 1, out t)
    println(f\"{{t.id}}\")
"
        ),
        "9\ndrop 9",
    );
}

#[test]
fn a_resource_enum_written_through_a_lent_parameter_is_refused() {
    let program = |marker: &str, call: &str| {
        format!(
            r#"{TOKEN}
enum Pack
    Two(Token, Token)
    Empty
    fn clear()
        self = Pack.Empty

fn reset(x {marker}Pack)
    x.clear() // WRITE

fn main()
    var p = Pack.Two(Token(1), Token(2))
    reset({call}p)
    println("after")
"#
        )
    };
    let refused = program("", "");
    let diagnostic = assert_refused_at(&refused, CODE, "WRITE");
    let help = diagnostic.help.unwrap_or_default();
    assert!(
        help.contains("'x out Pack'") && !help.contains("copy"),
        "a resource has no copy to write: {help}"
    );
    assert_hook_check_output(&program("out ", "out "), "drop 1\ndrop 2\nafter");
}

#[test]
fn a_list_of_resources_written_through_a_lent_parameter_is_refused() {
    let shapes = [
        ("set", "l.set(0, Token(7))", "drop 6\nlen 1\ndrop 7"),
        ("push", "l.push(Token(7))", "len 2\ndrop 6\ndrop 7"),
        ("clear", "l.clear()", "drop 6\nlen 0"),
    ];
    for (method, write, expected) in shapes {
        let program = |marker: &str, call: &str| {
            format!(
                r#"{TOKEN}
fn put(l {marker}[Token])
    {write} // WRITE

fn main()
    var m = List<Token>()
    m.push(Token(6))
    put({call}m)
    println(f"len {{m.length()}}")
"#
            )
        };
        let diagnostic = assert_refused_at(&program("", ""), CODE, "WRITE");
        assert!(
            diagnostic
                .message
                .starts_with(&format!("'{method}' writes 'l'")),
            "{diagnostic:#?}"
        );
        assert_hook_check_output(&program("out ", "out "), expected);
    }
}

#[test]
fn a_local_of_either_kind_and_a_copy_of_a_parameter_are_written_freely() {
    assert_runs_with_output(
        r#"
use system.collections.list

fn grown(xs [int]) [int]
    var copy = xs
    copy.push(9)
    return copy

fn main()
    let ys = List([1])
    ys.push(2)
    let zs = grown(ys)
    println(f"{ys.length()} {zs.length()}")
"#,
        "2 3",
    );
}

#[test]
fn a_captured_parameter_a_lambda_writes_is_refused_as_the_lost_write_it_is() {
    let code = r#"
use system.collections.list

fn fill(xs [int]) int
    let f = fn(): xs.push(1) // WRITE
    f()
    return xs.length()

fn main()
    println(f"{fill(List([1]))}")
"#;
    assert_refused_at(code, "MER_TYP_090", "WRITE");
    let reported = crate::utils::miri_check_json(code).diagnostics;
    assert!(
        (reported.iter()).all(|d| d.code.as_deref() != Some(CODE)),
        "{reported:#?}"
    );
}

#[test]
fn a_method_a_trait_declares_is_refused_without_an_edit() {
    let diagnostic = assert_refused_at(
        r#"
use system.collections.list

trait Filler
    fn fill(xs [int])

class Ones implements Filler
    fn fill(xs [int])
        xs.push(1) // WRITE

fn main()
    let ys = List<int>()
    Ones().fill(ys)
    println(f"{ys.length()}")
"#,
        CODE,
        "WRITE",
    );
    assert!(
        diagnostic.repair.is_none(),
        "the trait declares the parameter too: {diagnostic:#?}"
    );
}

/// A library sequence answers its length and its elements without writing
/// itself, so a function lent one by the trait asks both, in any order.
#[test]
fn a_library_sequence_lent_by_its_trait_is_read() {
    assert_runs_with_output(
        r#"
use system.collections.queue

fn size(s Indexed<String>) int: s.length()

fn last(s Indexed<String>) String: s.element_at(s.length() - 1)

fn joined(s Indexed<String>) String
    var all = ""
    for i in 0..s.length()
        all = f"{all}[{s.element_at(i)}]"
    return all

fn main()
    let fields = "a,b,,d".pieces(",")
    let lines = "one\r\ntwo\n".lines()
    var waiting = Queue<String>()
    waiting.enqueue("x")
    waiting.enqueue("y")
    println(f"{size(fields)} {last(fields)} {joined(fields)}")
    println(f"{size(lines)} {last(lines)} {joined(lines)}")
    println(f"{size(waiting)} {last(waiting)} {joined(waiting)}")
    println(f"{last(fields)} {size(fields)}")
"#,
        "4 d [a][b][][d]\n2 two [one][two]\n2 y [x][y]\nd 4",
    );
}

/// Asserts the refusal of `code` at the line marked `WRITE` says exactly
/// `help`.
fn assert_help(code: &str, help: &str) {
    let diagnostic = assert_refused_at(code, CODE, "WRITE");
    assert_eq!(diagnostic.help.as_deref(), Some(help), "{code}");
}

#[test]
fn a_copy_is_offered_where_a_var_is_one() {
    for (body, name, declared) in [
        ("fn f(p [int])\n    p.push(1) // WRITE", "p", "[int]"),
        (
            "struct World\n    cells [[int]]\n\nfn f(p World)\n    p.cells[0].clear() // WRITE",
            "p",
            "World",
        ),
        (
            "fn f(p [[int]])\n    for row in p\n        row.clear() // WRITE",
            "p",
            "[[int]]",
        ),
    ] {
        assert_help(
            &format!("use system.collections.list\n\n{body}\n\nfn main()\n    println(\"x\")\n"),
            &format!("declare the parameter '{name}' 'out' ('{name} out {declared}') to write the caller's value, or copy it into a 'var' ('var copy = {name}') and write the copy"),
        );
    }
}

/// `var copy = counter` names the caller's instance, so writing the copy would
/// write the caller's value with nothing said.
#[test]
fn no_copy_is_offered_of_an_instance_a_var_shares_with_the_caller() {
    const COUNTER: &str = r#"
use system.collections.list

trait Adds
    fn add(amount int)

class Counter implements Adds
    public var total int
    public var seen [int]
    fn add(amount int)
        self.total += amount

struct Desk
    counter Counter
"#;
    for (declared, write) in [
        ("Counter", "p.add(1) // WRITE"),
        ("Adds", "p.add(1) // WRITE"),
        ("Counter", "p.seen.push(1) // WRITE"),
        ("[Counter]", "p[0].add(1) // WRITE"),
        ("Desk", "p.counter.add(1) // WRITE"),
        ("[Counter]", "for c in p\n        c.add(1) // WRITE"),
        ("[Counter]", "for c in p\n        c.seen.push(1) // WRITE"),
        ("[Desk]", "for d in p\n        d.counter.add(1) // WRITE"),
    ] {
        assert_help(
            &format!(
                "{COUNTER}\nfn f(p {declared})\n    {write}\n\nfn main()\n    println(\"x\")\n"
            ),
            &format!(
                "declare the parameter 'p' 'out' ('p out {declared}') to write the caller's value"
            ),
        );
    }
    assert_help(
        &format!("{COUNTER}\nfn bump(n out int)\n    n += 1\n\nfn f(p Counter)\n    bump(out p.total) // WRITE\n\nfn main()\n    println(\"x\")\n"),
        "declare the parameter 'out' ('p out Counter') so the call writes its caller's value",
    );
}
