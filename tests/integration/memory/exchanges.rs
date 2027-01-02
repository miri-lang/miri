// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! `swap(out a, out b)` exchanges two host values: each place holds what the
//! other held, no value is copied or released, and a resource keeps its one
//! owner. Two arguments of one variable fall under the rule every call with
//! two `out` arguments follows.

use super::super::utils::*;
use crate::utils::miri_check_json;

const CONN: &str = r#"
use system.io
use system.memory
use system.collections.list

class Conn
    var id int

    fn drop(self)
        println(f"closed {self.id}")
"#;

fn with_conn(program: &str) -> String {
    format!("{CONN}\n{program}")
}

#[test]
fn two_scalars_exchange_at_every_width() {
    assert_heap_guard_output(
        r#"
use system.io
use system.memory

fn main()
    var a = 1
    var b = 2
    swap(out a, out b)
    var small = 3 as u8
    var other = 200 as u8
    swap(out small, out other)
    var f = 1.5
    var g = 2.5
    swap(out f, out g)
    var t = true
    var u = false
    swap(out t, out u)
    var wide i128 = 170141183460469231731687303715884105727
    var narrow i128 = 7
    swap(out wide, out narrow)
    println(f"{a} {b} {small} {other} {f} {g} {t} {u}")
    let most i128 = 170141183460469231731687303715884105727
    println(f"{wide == 7} {narrow == most}")
"#,
        "2 1 200 3 2.5 1.5 false true\ntrue true",
    );
}

#[test]
fn two_aggregates_exchange_whole() {
    assert_heap_guard_output(
        r#"
use system.io
use system.memory

struct Point
    x int
    y int
    tag String

enum Shape
    Dot
    Named(String, int)

fn main()
    var p = Point(x: 1, y: 2, tag: "first")
    var q = Point(x: 3, y: 4, tag: "second")
    swap(out p, out q)
    println(f"{p.x} {p.y} {p.tag} {q.x} {q.y} {q.tag}")
    var s = ("left", 1)
    var t = ("right", 2)
    swap(out s, out t)
    println(f"{s.0} {s.1} {t.0} {t.1}")
    var some String? = "here"
    var none String? = None
    swap(out some, out none)
    println(f"{some ?? 'gone'} {none ?? 'gone'}")
    var dot = Shape.Dot
    var named = Shape.Named("n", 9)
    swap(out dot, out named)
    println(f"{dot} {named}")
"#,
        "3 4 second 1 2 first\nright 2 left 1\ngone here\nNamed(n, 9) Dot",
    );
}

#[test]
fn two_lists_exchange_and_keep_their_own_elements_afterwards() {
    assert_heap_guard_output(
        r#"
use system.io
use system.memory
use system.collections.list

fn main()
    var a = List(["a", "b"])
    var b = List(["c"])
    let kept = a
    swap(out a, out b)
    a.push("d")
    b.push("e")
    println(f"{a.length()} {a[0]} {a[1]} {b.length()} {b[2]} {kept.length()}")
"#,
        "2 c d 3 e 2",
    );
}

#[test]
fn two_class_instances_exchange() {
    assert_heap_guard_output(
        r#"
use system.io
use system.memory

class Box
    var n int

fn main()
    var a = Box(n: 1)
    var b = Box(n: 2)
    swap(out a, out b)
    a.n = a.n + 10
    println(f"{a.n} {b.n}")
"#,
        "12 1",
    );
}

const TWO_RESOURCES: &str = r#"
fn main()
    var a = Conn(id: 1)
    var b = Conn(id: 2)
    swap(out a, out b)
    println(f"{a.id} {b.id}")
    a = Conn(id: 3)
    println("end")
"#;

/// Each resource is closed once: `2` where its new owner is replaced, the
/// others at the end of the block.
#[test]
fn two_resources_exchange_owners_and_each_closes_once() {
    let source = with_conn(TWO_RESOURCES);
    let expected = "2 1\nclosed 2\nend\nclosed 1\nclosed 3";
    assert_hook_check_output(&source, expected);
    assert_heap_guard_output(&source, expected);
}

#[test]
fn two_lists_of_resources_exchange_and_each_element_closes_once() {
    let source = with_conn(
        r#"
fn main()
    var a = List<Conn>()
    a.push(Conn(id: 1))
    a.push(Conn(id: 2))
    var b = List<Conn>()
    swap(out a, out b)
    println(f"{a.length()} {b.length()} {b[1].id}")
"#,
    );
    let expected = "0 2 2\nclosed 1\nclosed 2";
    assert_hook_check_output(&source, expected);
    assert_heap_guard_output(&source, expected);
}

#[test]
fn a_generic_body_exchanges_what_it_was_handed() {
    let source = with_conn(
        r#"
fn rotate<T>(a out T, b out T, c out T)
    swap(out a, out b)
    swap(out b, out c)

fn main()
    var a = Conn(id: 1)
    var b = Conn(id: 2)
    var c = Conn(id: 3)
    rotate(out a, out b, out c)
    println(f"{a.id} {b.id} {c.id}")
    var x = 1
    var y = 2
    var z = 3
    rotate(out x, out y, out z)
    println(f"{x} {y} {z}")
"#,
    );
    let expected = "2 3 1\n2 3 1\nclosed 1\nclosed 3\nclosed 2";
    assert_hook_check_output(&source, expected);
    assert_heap_guard_output(&source, expected);
}

/// A place inside a value is exchanged with a variable: the field and the
/// element are taken and put back as for any `out` argument.
#[test]
fn a_field_and_an_element_exchange_with_a_variable() {
    let source = with_conn(
        r#"
class Holder
    var conn Conn

fn main()
    var h = Holder(conn: Conn(id: 1))
    var spare = Conn(id: 2)
    swap(out h.conn, out spare)
    println(f"{h.conn.id} {spare.id}")
    var v = List([10, 20])
    var n = 5
    swap(out v[1], out n)
    println(f"{v[0]} {v[1]} {n}")
"#,
    );
    let expected = "2 1\n10 5 20\nclosed 1\nclosed 2";
    assert_hook_check_output(&source, expected);
    assert_heap_guard_output(&source, expected);
}

/// A struct, a tuple and an optional of either carry their strings, lists and
/// instances across, wherever they live: a variable, a list element, a value
/// taken out of a map and stored back. A copy made before keeps what it held,
/// and a write after the exchange reaches one name alone.
#[test]
fn aggregates_holding_strings_lists_and_instances_exchange_wherever_they_live() {
    let source = r#"
use system.io
use system.memory
use system.collections.list

class Counter
    var n int

struct Entry
    name String
    marks [int]
    counter Counter

fn entry(n int) Entry
    Entry(name: f"e{n}", marks: List([n, n * 10]), counter: Counter(n: n))

fn show(e Entry) String
    f"{e.name}:{e.marks.length()}:{e.marks[1]}:{e.counter.n}"

fn name_of(e Entry?) String
    match e
        Some(x): show(x)
        None: "none"

fn main()
    var a = entry(1)
    var b = entry(2)
    let kept = a
    swap(out a, out b)
    a.marks.push(7)
    a.name = "x" + a.name
    println(f"{show(a)} {show(b)} {show(kept)} {a.marks.length()}")
    var s = (f"l{1}", List([1]), 3)
    var t = (f"m{2}", List([4, 5]), 6)
    swap(out s, out t)
    println(f"{s.0} {s.1.length()} {s.2} {t.0} {t.1.length()} {t.2}")
    var some Entry? = entry(3)
    var none Entry? = None
    swap(out some, out none)
    println(f"{name_of(some)} {name_of(none)}")
    var pair (String, int)? = (f"p{1}", 1)
    var gone (String, int)? = None
    swap(out pair, out gone)
    println(f"{pair == None} {gone == (f'p{1}', 1)}")
    var all = List([entry(4), entry(5)])
    let before = all
    var spare = entry(6)
    swap(out all[1], out spare)
    println(f"{show(all[0])} {show(all[1])} {show(spare)} {show(before[1])}")
    var m = {"k": entry(7)}
    let old = m
    var taken = m["k"]
    swap(out taken, out spare)
    m["k"] = taken
    println(f"{show(m['k'])} {show(spare)} {show(old['k'])}")
"#;
    let expected = "xe2:3:20:2 e1:2:10:1 e1:2:10:1 3\n\
                    m2 2 6 l1 1 3\n\
                    none e3:2:30:3\n\
                    true true\n\
                    e4:2:40:4 e6:2:60:6 e5:2:50:5 e5:2:50:5\n\
                    e5:2:50:5 e7:2:70:7 e7:2:70:7";
    assert_hook_check_output(source, expected);
    assert_heap_guard_output(source, expected);
}

/// A resource inside a struct, a tuple, an optional, a list element or an
/// instance's field moves with the value holding it and closes once, where its
/// new owner ends or is replaced.
#[test]
fn aggregates_holding_a_resource_exchange_and_each_closes_once() {
    let source = r#"
use system.io
use system.memory
use system.collections.list

class Conn
    var id int

    fn drop(self)
        println(f"closed {self.id}")

struct Held
    name String
    conn Conn

fn held(n int) Held
    Held(name: f"h{n}", conn: Conn(id: n))

class Holder
    var slot Held

fn id_of(h Held?) int
    match h
        Some(x): x.conn.id
        None: 0

fn structs()
    var a = held(1)
    var b = held(2)
    swap(out a, out b)
    println(f"{a.name} {a.conn.id} {b.name} {b.conn.id}")
    a = held(3)
    println("structs end")

fn tuples()
    var s = (Conn(id: 4), f"s{4}")
    var t = (Conn(id: 5), f"t{5}")
    swap(out s, out t)
    println(f"{s.0.id} {s.1} {t.0.id} {t.1}")

fn optionals()
    var some Held? = held(6)
    var none Held? = None
    swap(out some, out none)
    println(f"{id_of(some)} {id_of(none)}")
    some = held(7)
    println("optionals end")

fn places()
    var all = List<Held>()
    all.push(held(8))
    all.push(held(9))
    var spare = held(10)
    swap(out all[1], out spare)
    println(f"{all[0].conn.id} {all[1].conn.id} {spare.conn.id}")
    var h = Holder(slot: held(11))
    swap(out h.slot, out spare)
    println(f"{h.slot.conn.id} {spare.conn.id}")

fn main()
    structs()
    tuples()
    optionals()
    places()
"#;
    let expected = "h2 2 h1 1\nclosed 2\nstructs end\nclosed 1\nclosed 3\n\
                    5 t5 4 s4\nclosed 4\nclosed 5\n\
                    0 6\noptionals end\nclosed 6\nclosed 7\n\
                    8 10 9\n9 11\nclosed 9\nclosed 11\nclosed 8\nclosed 10";
    assert_hook_check_output(source, expected);
    assert_heap_guard_output(source, expected);
}

/// A swap in a loop, as a host double buffer is written.
#[test]
fn a_host_double_buffer_advances_through_swap() {
    assert_heap_guard_output(
        r#"
use system.io
use system.memory
use system.collections.array

fn main()
    var grid = [1, 2, 3, 4]
    var next = [0, 0, 0, 0]
    for _ in 0..3
        for i in 0..4
            next[i] = grid[(i + 1) % 4] * 2
        swap(out grid, out next)
    println(f"{grid[0]} {grid[1]} {grid[2]} {grid[3]}")
"#,
        "32 8 16 24",
    );
}

/// A program's own `swap` is the one it calls, with the library's imported or
/// not; the library's stays within reach under its module's name.
#[test]
fn a_function_of_the_programs_named_swap_is_the_one_it_calls() {
    let program = |import: &str, library_call: &str| {
        format!(
            r#"
use system.io
{import}

fn swap(a out int, b out int)
    a = a + 10
    b = b + 20

fn main()
    var x = 1
    var y = 2
    swap(out x, out y)
    println(f"{{x}} {{y}}")
{library_call}    println(f"{{x}} {{y}}")
"#
        )
    };
    assert_heap_guard_output(&program("", ""), "11 22\n11 22");
    assert_heap_guard_output(&program("use system.memory", ""), "11 22\n11 22");
    assert_heap_guard_output(
        &program(
            "use system.memory as memory",
            "    memory.swap(out x, out y)\n",
        ),
        "11 22\n22 11",
    );
}

#[test]
fn two_types_are_not_exchanged() {
    let envelope = miri_check_json(
        r#"
use system.memory

fn main()
    var a = 1
    var b = "one"
    swap(out a, out b)
"#,
    );
    assert!(!envelope.ok, "{envelope:#?}");
}

#[test]
fn one_variable_twice_is_refused_as_any_two_out_arguments_are() {
    for arguments in [
        "out a, out a",
        "out v[0], out v[1]",
        "out v[i], out v[j]",
        "out p.x, out p.y",
    ] {
        let source = format!(
            r#"
use system.memory
use system.collections.list

struct Point
    x int
    y int

fn main()
    var a = 1
    let i = 0
    let j = 1
    var v = List([1, 2])
    var p = Point(x: 1, y: 2)
    swap({arguments})
    println(f"{{a}} {{v[i]}} {{v[j]}} {{p.x}}")
"#
        );
        let errors: Vec<_> = (miri_check_json(&source).diagnostics.into_iter())
            .filter(|d| d.severity == "error")
            .collect();
        assert_eq!(errors.len(), 1, "{arguments}: {errors:#?}");
        assert_eq!(
            errors[0].code.as_deref(),
            Some("MER_TYP_066"),
            "{arguments}"
        );
    }
}

#[test]
fn an_argument_without_its_mark_is_refused() {
    assert_compiler_error(
        r#"
use system.memory

fn main()
    var a = 1
    var b = 2
    swap(a, out b)
"#,
        "MER_TYP_108",
    );
}

/// The mark that lets a call exchange two device buffers states a shape.
#[test]
fn exchanges_is_refused_on_a_function_of_another_shape() {
    for parameters in [
        "a int, b int",
        "a out int",
        "a out int, b out String",
        "a out int, b int",
    ] {
        let source = format!(
            "@exchanges\nfn trade({parameters})\n    let n = 1\n\nfn main()\n    let m = 1\n"
        );
        let codes: Vec<_> = (miri_check_json(&source).diagnostics.into_iter())
            .filter(|d| d.severity == "error")
            .filter_map(|d| d.code)
            .collect();
        assert_eq!(codes, ["MER_TYP_054"], "{parameters}");
    }
}
