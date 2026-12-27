// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A method whose body calls its function-typed parameter `f` with a value
//! it does not own whole — an element of its receiver, a `for` binding, a
//! borrowed place — lends `f` the argument at that position: the method
//! still holds the value afterwards. The function a caller passes for `f`
//! may keep none of its resource parameters at a lent position: one that
//! keeps is refused with MER_OWN_009 where it is passed. A position the
//! body hands only values it owns keeps owning them, and a method with no
//! body, or one implementing a declaration that does not lend, lends
//! nothing.

use super::super::utils::*;

const CODE: &str = "MER_OWN_009";

const PRELUDE: &str = r#"use system.collections.list

class Conn
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"closed {self.id}")

class Pool
    var items List<Conn>
    fn init()
        self.items = List<Conn>()
    fn add(c Conn)
        self.items.push(c)
    fn count(f fn(Conn) bool) int
        var n = 0
        for c in self.items
            if f(c): n += 1
        return n

class Shelf
    var kept List<Conn>
    fn init()
        self.kept = List<Conn>()
    fn keep(c Conn) bool
        self.kept.push(c)
        return true
"#;

/// The program `PRELUDE` declares, then `main`.
fn program(main: &str) -> String {
    format!("{PRELUDE}{main}")
}

#[test]
fn a_call_through_a_lending_parameter_lends_an_element_of_the_receiver() {
    assert_runs_with_output(
        &program(
            r#"
fn main()
    let pool = Pool()
    pool.add(Conn(1))
    pool.add(Conn(2))
    let n = pool.count(fn(c Conn) bool: c.id > 1)
    println(f"counted {n}")
    println("end")
"#,
        ),
        "counted 1\nend\nclosed 1\nclosed 2",
    );
}

/// In one body, a call through a lending parameter lends the element it is
/// handed, while a call through a known function held in a local owns the
/// parameter it is handed: that parameter's hook runs once the call returns,
/// and each element stays the tray's, released once where the tray ends.
#[test]
fn a_lending_parameter_still_lends_beside_a_call_through_a_known_function_value() {
    assert_heap_guard_output(
        &program(
            r#"
fn is_big(c Conn) bool
    return c.id > 1

class Tray
    var items List<Conn>
    fn init()
        self.items = List<Conn>()
    fn add(c Conn)
        self.items.push(c)
    fn tally(f fn(Conn) bool, extra Conn) int
        let check = is_big
        var n = 0
        if check(extra): n += 10
        println("checked")
        for c in self.items
            if f(c): n += 1
        return n

fn main()
    let tray = Tray()
    tray.add(Conn(1))
    tray.add(Conn(2))
    let n = tray.tally(is_big, Conn(9)) + tray.tally(fn(c Conn) bool: c.id > 0, Conn(0))
    println(f"counted {n}")
    println("end")
"#,
        ),
        "closed 9\nchecked\nclosed 0\nchecked\ncounted 13\nend\nclosed 1\nclosed 2",
    );
}

#[test]
fn a_named_function_that_only_reads_is_passed_to_a_lending_parameter() {
    assert_runs_with_output(
        &program(
            r#"
fn is_first(c Conn) bool
    return c.id == 1

fn main()
    let pool = Pool()
    pool.add(Conn(1))
    pool.add(Conn(2))
    println(f"counted {pool.count(is_first)}")
"#,
        ),
        "counted 1\nclosed 1\nclosed 2",
    );
}

/// A local holding a named function, or a closure literal, is the function
/// it holds where it is passed: one that only reads what it is handed is
/// lent each element, as the function written in its place is.
#[test]
fn a_local_holding_a_function_that_only_reads_is_passed_to_a_lending_parameter() {
    assert_heap_guard_output(
        &program(
            r#"
fn is_big(c Conn) bool
    return c.id > 1

fn main()
    let pool = Pool()
    pool.add(Conn(1))
    pool.add(Conn(2))
    let f = is_big
    let g = fn(c Conn) bool: c.id > 0
    let n = pool.count(f) + pool.count(g)
    println(f"counted {n}")
    println("end")
"#,
        ),
        "counted 3\nend\nclosed 1\nclosed 2",
    );
}

/// The local is read where it is passed, wherever that is: a returned call,
/// and a local naming another local holding the function.
#[test]
fn a_local_holding_a_reading_function_is_passed_in_a_returned_call_and_through_another_local() {
    assert_heap_guard_output(
        &program(
            r#"
fn is_big(c Conn) bool
    return c.id > 1

fn tally(pool Pool) int
    let f = is_big
    let g = f
    return pool.count(g)

fn main()
    let pool = Pool()
    pool.add(Conn(1))
    pool.add(Conn(2))
    println(f"counted {tally(pool)}")
    println("end")
"#,
        ),
        "counted 1\nend\nclosed 1\nclosed 2",
    );
}

/// A closure holds a copy of each value it captures, taken where it is
/// created, so a local holding a reading function, passed from inside a
/// closure's body, is the function it held there.
#[test]
fn a_local_holding_a_reading_function_is_passed_from_inside_a_closure() {
    assert_heap_guard_output(
        &program(
            r#"
fn is_big(c Conn) bool
    return c.id > 1

fn tally(pool Pool) int
    let f = is_big
    let h = fn() int: pool.count(f)
    return h()

fn main()
    let pool = Pool()
    pool.add(Conn(1))
    pool.add(Conn(2))
    println(f"counted {tally(pool)}")
    println("end")
"#,
        ),
        "counted 1\nend\nclosed 1\nclosed 2",
    );
}

/// A closure literal held by a local every read of which is passed to a
/// lending parameter is lent each element at every one of those calls,
/// in a loop and after it.
#[test]
fn a_local_holding_a_reading_lambda_is_passed_to_a_lending_parameter_on_every_pass() {
    assert_heap_guard_output(
        &program(
            r#"
fn main()
    let pool = Pool()
    pool.add(Conn(1))
    pool.add(Conn(2))
    let g = fn(c Conn) bool: c.id > 1
    var n = 0
    for i in 0..3
        n += pool.count(g)
    println(f"counted {n + pool.count(g)}")
    println("end")
"#,
        ),
        "counted 4\nend\nclosed 1\nclosed 2",
    );
}

/// A closure literal is built lent only when every read of the local
/// holding it is passed to a lending parameter. One the local also hands
/// elsewhere — captured by another closure, or called — owns what its calls
/// hand over, so the lending call could hand it only a copy funded for it:
/// it is refused as a function whose body cannot be seen is.
#[test]
fn a_local_holding_a_lambda_read_other_than_at_a_lending_parameter_is_refused() {
    let captured = program(
        r#"
fn main()
    let pool = Pool()
    pool.add(Conn(1))
    let g = fn(c Conn) bool: c.id > 1
    let h = fn() int: pool.count(g)
    println(f"{h()}")
"#,
    );
    assert_refused_at(&captured, CODE, "pool.count(g)");
    let called = program(
        r#"
fn main()
    let pool = Pool()
    pool.add(Conn(1))
    let g = fn(c Conn) bool: c.id > 1
    println(f"{g(Conn(5))}")
    println(f"{pool.count(g)}")
"#,
    );
    assert_refused_at(&called, CODE, "pool.count(g)");
}

#[test]
fn a_local_holding_a_named_function_keeping_its_lent_argument_is_refused() {
    let source = program(
        r#"
fn stash(c Conn) bool
    let shelf = Shelf()
    return shelf.keep(c)

fn main()
    let pool = Pool()
    pool.add(Conn(1))
    let f = stash
    println(f"{pool.count(f)}")
"#,
    );
    assert_refused_at(&source, CODE, "pool.count(f)");
}

#[test]
fn a_local_holding_a_lambda_keeping_its_lent_argument_is_refused() {
    let source = program(
        r#"
fn main()
    let pool = Pool()
    let shelf = Shelf()
    pool.add(Conn(1))
    let f = fn(c Conn) bool: shelf.keep(c)
    println(f"{pool.count(f)}")
"#,
    );
    assert_refused_at(&source, CODE, "pool.count(f)");
}

/// A `var` holding a reading function, rebound to one that keeps, holds the
/// keeper where it is passed.
#[test]
fn a_var_rebound_to_a_keeping_function_is_refused_where_it_is_passed() {
    let source = program(
        r#"
fn is_big(c Conn) bool
    return c.id > 1

fn stash(c Conn) bool
    let shelf = Shelf()
    return shelf.keep(c)

fn main()
    let pool = Pool()
    pool.add(Conn(1))
    var f = is_big
    f = stash
    println(f"{pool.count(f)}")
"#,
    );
    assert_refused_at(&source, CODE, "pool.count(f)");
}

#[test]
fn a_lambda_keeping_its_lent_argument_is_refused_where_it_is_passed() {
    let source = program(
        r#"
fn main()
    let pool = Pool()
    let shelf = Shelf()
    pool.add(Conn(1))
    let n = pool.count(fn(c Conn) bool: shelf.keep(c))
    println(f"{n}")
"#,
    );
    let diagnostic = assert_refused_at(&source, CODE, "pool.count(fn(c Conn) bool");
    assert!(
        diagnostic
            .message
            .contains("`Pool.count` lends the function passed as `f`"),
        "the refusal names the lending method: {diagnostic:#?}"
    );
}

#[test]
fn a_named_function_keeping_its_lent_argument_is_refused_where_it_is_passed() {
    let source = program(
        r#"
fn stash(c Conn) bool
    let shelf = Shelf()
    return shelf.keep(c)

fn main()
    let pool = Pool()
    pool.add(Conn(1))
    println(f"{pool.count(stash)}")
"#,
    );
    assert_refused_at(&source, CODE, "pool.count(stash)");
}

#[test]
fn a_function_value_whose_body_cannot_be_seen_is_refused_at_a_resource_parameter() {
    let source = program(
        r#"
fn tally(pool Pool, f fn(Conn) bool) int
    return pool.count(f)

fn main()
    let pool = Pool()
    pool.add(Conn(1))
    println(f"{tally(pool, fn(c Conn) bool: true)}")
"#,
    );
    assert_refused_at(&source, CODE, "return pool.count(f)");
}

#[test]
fn a_function_value_whose_body_cannot_be_seen_is_passed_at_a_plain_parameter() {
    assert_runs_with_output(
        r#"
use system.collections.list

class Ints
    var items List<int>
    fn init()
        self.items = List([1, 2, 3])
    fn count(f fn(int) bool) int
        var n = 0
        for x in self.items
            if f(x): n += 1
        return n

fn tally(ints Ints, f fn(int) bool) int
    return ints.count(f)

fn main()
    println(f"{tally(Ints(), fn(x int) bool: x > 1)}")
"#,
        "2",
    );
}

#[test]
fn a_function_keeping_a_plain_argument_is_passed_to_a_lending_parameter() {
    assert_runs_with_output(
        r#"
use system.collections.list

class Ints
    var items List<int>
    fn init()
        self.items = List([1, 2, 3])
    fn count(f fn(int) bool) int
        var n = 0
        for x in self.items
            if f(x): n += 1
        return n

class IntShelf
    var kept List<int>
    fn init()
        self.kept = List<int>()
    fn keep(x int) bool
        self.kept.push(x)
        return x > 1

fn stash(x int) bool
    let shelf = IntShelf()
    return shelf.keep(x)

fn main()
    println(f"{Ints().count(stash)}")
"#,
        "2",
    );
}

#[test]
fn a_library_predicate_reads_each_resource_element_it_is_lent() {
    assert_runs_with_output(
        &program(
            r#"
fn main()
    let conns = List([Conn(1), Conn(2), Conn(3)])
    let any = conns.any(fn(c Conn) bool: c.id == 2)
    let all = conns.all(fn(c Conn) bool: c.id > 0)
    let n = conns.count_where(fn(c Conn) bool: c.id > 1)
    println(f"{any} {all} {n}")
"#,
        ),
        "true true 2\nclosed 1\nclosed 2\nclosed 3",
    );
}

#[test]
fn a_library_mapping_keeping_its_lent_element_is_refused_where_it_is_passed() {
    let source = program(
        r#"
fn main()
    let conns = List([Conn(1), Conn(2)])
    let same = conns.map(fn(c Conn) Conn: c)
    println(f"{same.length()}")
"#,
    );
    let diagnostic = assert_refused_at(&source, CODE, "conns.map(fn(c Conn) Conn: c)");
    assert!(
        diagnostic
            .message
            .contains("lends the function passed as `f`"),
        "the refusal names the lent parameter: {diagnostic:#?}"
    );
}

#[test]
fn a_library_mapping_building_new_resources_runs_every_hook_once() {
    assert_runs_with_output(
        &program(
            r#"
fn main()
    let conns = List([Conn(1), Conn(2)])
    let next = conns.map(fn(c Conn) Conn: Conn(c.id + 10))
    println(f"{next.length()} {next[1].id}")
"#,
        ),
        "2 12\nclosed 11\nclosed 12\nclosed 1\nclosed 2",
    );
}

#[test]
fn a_method_handing_its_function_an_element_by_index_lends_it() {
    let source = r#"
use system.collections.list

class Conn
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"closed {self.id}")

class Row
    var items List<Conn>
    fn init()
        self.items = List([Conn(1), Conn(2)])
    fn any(f fn(Conn) bool) bool
        var i = 0
        while i < self.items.length()
            if f(self.items.element_at(i)): return true
            i += 1
        return false

class Shelf
    var kept List<Conn>
    fn init()
        self.kept = List<Conn>()
    fn keep(c Conn) bool
        self.kept.push(c)
        return true

fn main()
    let row = Row()
    let shelf = Shelf()
    println(f"{row.any(fn(c Conn) bool: shelf.keep(c))}")
"#;
    assert_refused_at(source, CODE, "row.any(fn(c Conn) bool");
}

#[test]
fn a_method_handing_its_function_only_owned_values_owns_them() {
    assert_runs_with_output(
        &program(
            r#"
class Maker
    var next int
    fn init()
        self.next = 7
    fn each(f fn(Conn) bool) bool
        return f(Conn(self.next))

fn main()
    let shelf = Shelf()
    let kept = Maker().each(fn(c Conn) bool: shelf.keep(c))
    println(f"{kept} {shelf.kept.length()}")
"#,
        ),
        "true 1\nclosed 7",
    );
}

#[test]
fn an_implementation_of_an_abstract_method_handing_its_function_an_element_is_refused() {
    let source = r#"
use system.collections.list

class Conn
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"closed {self.id}")

trait Visits
    abstract fn visit(f fn(Conn) bool) int

class Pool implements Visits
    var items List<Conn>
    fn init()
        self.items = List([Conn(1)])
    fn visit(f fn(Conn) bool) int
        var n = 0
        for c in self.items
            if f(c): n += 1
        return n

fn main()
    println(f"{Pool().visit(fn(c Conn) bool: c.id > 0)}")
"#;
    let diagnostic = assert_refused_at(source, "MER_OWN_008", "if f(c): n += 1");
    assert!(
        diagnostic
            .message
            .contains("'c' is borrowed from 'self.items'"),
        "the override hands the element on owned: {diagnostic:#?}"
    );
}

#[test]
fn a_call_through_a_trait_typed_receiver_is_checked_against_the_default() {
    let source = r#"
use system.collections.list

class Conn
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"closed {self.id}")

trait Walk
    abstract fn at(i int) Conn
    fn apply(f fn(Conn) bool) bool
        return f(self.at(0))

class Pool implements Walk
    var items List<Conn>
    fn init()
        self.items = List([Conn(1)])
    fn at(i int) Conn: self.items[i]

class Shelf
    var kept List<Conn>
    fn init()
        self.kept = List<Conn>()
    fn keep(c Conn) bool
        self.kept.push(c)
        return true

fn walk(w Walk, shelf Shelf) bool
    return w.apply(fn(c Conn) bool: shelf.keep(c))

fn main()
    println(f"{walk(Pool(), Shelf())}")
"#;
    assert_refused_at(source, CODE, "w.apply(fn(c Conn) bool");
}

#[test]
fn a_default_handing_its_function_what_an_owned_getter_builds_owns_it_at_that_class() {
    assert_runs_with_output(
        r#"
use system.collections.list

class Conn
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"closed {self.id}")

trait Walk
    abstract fn at(i int) Conn
    fn apply(f fn(Conn) bool) bool
        return f(self.at(0))

class Fresh implements Walk
    fn init()
        let unused = 0
    fn at(i int) Conn: Conn(i + 5)

class Shelf
    var kept List<Conn>
    fn init()
        self.kept = List<Conn>()
    fn keep(c Conn) bool
        self.kept.push(c)
        return true

fn main()
    let shelf = Shelf()
    println(f"{Fresh().apply(fn(c Conn) bool: shelf.keep(c))} {shelf.kept.length()}")
"#,
        "true 1\nclosed 5",
    );
}

#[test]
fn a_lambda_parameter_shadowing_a_lending_parameter_is_not_lent() {
    let source = program(
        r#"
class Probe
    var items List<Conn>
    fn init()
        self.items = List([Conn(1)])
    fn check(f fn(Conn) bool) bool
        let inner = fn(f fn(Conn) bool) bool: f(self.items[0])
        return inner(f)

fn main()
    println(f"{Probe().check(fn(c Conn) bool: c.id > 0)}")
"#,
    );
    assert_refused_at(
        &source,
        "MER_OWN_008",
        "fn(f fn(Conn) bool) bool: f(self.items[0])",
    );
}

#[test]
fn a_loop_binding_shadowing_a_lending_parameter_is_not_lent() {
    let source = program(
        r#"
class Probe
    var items List<Conn>
    var checks List<fn(Conn) bool>
    fn init()
        self.items = List([Conn(1)])
        self.checks = List<fn(Conn) bool>()
    fn check(f fn(Conn) bool) int
        var n = 0
        for f in self.checks
            if f(self.items[0]): n += 1
        return n

fn main()
    println(f"{Probe().check(fn(c Conn) bool: c.id > 0)}")
"#,
    );
    assert_refused_at(&source, "MER_OWN_008", "if f(self.items[0]): n += 1");
}

#[test]
fn a_reducer_returning_its_accumulator_runs_at_a_resource() {
    assert_runs_with_output(
        &program(
            r#"
fn main()
    let conns = List([Conn(1), Conn(2)])
    let first = conns.reduce(Conn(0), fn(acc Conn, c Conn) Conn: acc)
    let total = conns.reduce(Conn(0), fn(acc Conn, c Conn) Conn: Conn(acc.id + c.id))
    println(f"{first.id} {total.id}")
"#,
        ),
        "closed 1\nclosed 0\n0 3\nclosed 3\nclosed 0\nclosed 1\nclosed 2",
    );
}

#[test]
fn a_reducer_keeping_the_element_it_is_lent_is_refused() {
    let source = program(
        r#"
fn main()
    let conns = List([Conn(1), Conn(2)])
    let last = conns.reduce(Conn(0), fn(acc Conn, c Conn) Conn: c)
    println(f"{last.id}")
"#,
    );
    let diagnostic = assert_refused_at(&source, CODE, "fn(acc Conn, c Conn) Conn: c");
    assert!(
        diagnostic.message.contains("its argument 2"),
        "only the element is lent: {diagnostic:#?}"
    );
}

#[test]
fn a_generic_function_mapping_by_identity_is_refused_at_a_resource() {
    let source = program(
        r#"
fn keep_all<T>(l [T]) [T]
    return l.map(fn(x T) T: x)

fn main()
    let conns = List([Conn(1)])
    println(f"{keep_all(conns).length()}")
"#,
    );
    assert_refused_at(&source, CODE, "l.map(fn(x T) T: x)");
}

#[test]
fn a_generic_function_mapping_by_identity_runs_at_a_plain_type() {
    assert_runs_with_output(
        r#"
use system.collections.list

fn keep_all<T>(l [T]) [T]
    return l.map(fn(x T) T: x)

fn main()
    println(f"{keep_all(List([1, 2])).length()}")
"#,
        "2",
    );
}

/// A base handing its function what its abstract `get` hands back on
/// `self`, then returning it: whether the function is lent the value is each
/// class's own `get`'s answer, and the body is one for every class.
fn each_program(classes: &str, main: &str) -> String {
    format!(
        r#"use system.collections.list

class R
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"drop {{self.id}}")

abstract class Base
    abstract fn get() R
    fn each(f fn(R)) R
        let v = self.get()
        f(v)
        return v

class Shelf
    var kept List<R>
    fn init()
        self.kept = List<R>()
    fn keep(r R)
        self.kept.push(r)
{classes}{main}"#
    )
}

const HELD: &str = r#"
class Held extends Base
    var items List<R>
    fn init()
        self.items = List<R>()
        self.items.push(R(1))
    fn get() R: self.items[0]
"#;

const FRESH: &str = r#"
class Fresh extends Base
    fn get() R: R(2)
"#;

#[test]
fn a_body_lends_what_every_class_running_it_hands_back_from_a_place() {
    let source = each_program(
        HELD,
        "\nfn main()\n    let h = Held()\n    let shelf = Shelf()\n    let r = h.each(fn(x R): shelf.keep(x))\n    println(f\"{r.id}\")\n",
    );
    assert_refused_at(&source, CODE, "let r = h.each(");
}

#[test]
fn a_function_reading_what_every_class_lends_runs() {
    assert_heap_guard_output(
        &each_program(
            HELD,
            "\nfn main()\n    let h = Held()\n    let r = h.each(fn(x R): println(f\"saw {x.id}\"))\n    println(f\"got {r.id}\")\n",
        ),
        "saw 1\ngot 1\ndrop 1",
    );
}

/// At a class whose getter builds a value a caller may hand a keeper, so
/// the body, one for every class, cannot treat its function as lent: the
/// value handed on is refused there, wherever its place may be.
#[test]
fn a_body_handing_a_value_some_class_owns_to_its_function_is_refused_in_the_body() {
    let source = each_program(
        &format!("{HELD}{FRESH}"),
        "\nfn main()\n    let f = Fresh()\n    let shelf = Shelf()\n    let r = f.each(fn(x R): shelf.keep(x))\n    println(f\"{r.id}\")\n",
    );
    assert_refused_at(&source, "MER_OWN_008", "        f(v)");
}

/// A pool whose methods combine its elements with an operator: `concat`
/// builds a new `Num` and keeps neither operand.
const SUMMING: &str = r#"use system.ops
use system.collections.list

class Num implements Addable
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"closed {self.id}")
    public fn concat(other Num) Num
        return Num(self.id + other.id)

class Bag
    var items List<Num>
    fn init()
        self.items = List<Num>()
    fn add(n Num)
        self.items.push(n)
    fn summed(f fn(Num) bool) bool
        var x = Num(100)
        for c in self.items
            x += c
        return f(x)
    fn last(f fn(Num) bool) bool
        var x = Num(100)
        for c in self.items
            x = c
        return f(x)

class Basket
    var kept List<Num>
    fn init()
        self.kept = List<Num>()
    fn keep(n Num) bool
        self.kept.push(n)
        return true
"#;

/// `x += c` stores the result of `x + c`, a value `concat` builds, so the
/// body hands `f` a value it owns, as it would handing `f` `x + c`: the
/// position keeps owning, and a function keeping it may be passed. The
/// replaced value is released at the store, the sum where the basket ends.
#[test]
fn a_target_a_loop_element_is_added_to_is_handed_to_the_function_owned() {
    assert_heap_guard_output(
        &format!(
            "{SUMMING}\nfn main()\n    let bag = Bag()\n    bag.add(Num(1))\n    let basket = Basket()\n    println(f\"{{bag.summed(fn(n Num) bool: basket.keep(n))}}\")\n    println(\"end\")\n"
        ),
        "closed 100\ntrue\nend\nclosed 101\nclosed 1",
    );
}

/// A plain assignment of a loop element still binds the target to it: the
/// body lends `f` what it hands it there.
#[test]
fn a_target_a_loop_element_is_assigned_to_is_lent_to_the_function() {
    let source = format!(
        "{SUMMING}\nfn main()\n    let bag = Bag()\n    bag.add(Num(1))\n    let basket = Basket()\n    println(f\"{{bag.last(fn(n Num) bool: basket.keep(n))}}\")\n"
    );
    assert_refused_at(&source, CODE, "bag.last(fn(n Num)");
}

/// `Bin`, a holder of connections whose `first_built` hands its function a
/// fresh connection built from its first element.
const BIN: &str = r#"
class Bin
    var items List<Conn>
    fn init()
        self.items = List<Conn>()
    fn add(c Conn)
        self.items.push(c)
    fn first_built(f fn(Conn) bool) bool
        let e = self.items[0]
        return f(Conn(e.id))
"#;

/// The binding `e` reads the first element of the receiver, and the fresh
/// connection built from it is handed to `f` only after `e` is last read:
/// the element keeps its one holder, the list, and the fresh connection's
/// hook runs when the function it was handed returns.
#[test]
fn a_fresh_value_built_from_an_element_of_the_receiver_is_handed_to_a_lending_parameter() {
    assert_heap_guard_output(
        &program(&format!(
            "{BIN}\nfn main()\n    let bin = Bin()\n    bin.add(Conn(1))\n    println(f\"{{bin.first_built(fn(c Conn) bool: c.id > 0)}}\")\n"
        )),
        "closed 1\ntrue\nclosed 1",
    );
}

/// The same body handed a function that keeps the fresh connection: the
/// shelf holds it until the shelf ends, and the element stays the list's.
#[test]
fn a_fresh_value_built_from_an_element_of_the_receiver_is_kept_by_the_function_it_is_handed() {
    assert_heap_guard_output(
        &program(&format!(
            "{BIN}\nfn main()\n    let bin = Bin()\n    bin.add(Conn(1))\n    let shelf = Shelf()\n    println(f\"{{bin.first_built(fn(c Conn) bool: shelf.keep(c))}}\")\n"
        )),
        "true\nclosed 1\nclosed 1",
    );
}

/// `Tray`, a holder of two connections whose methods call their function
/// through a `let` naming the function parameter: `count_through` with each
/// element, through one alias and then another, and `tally` by handing the
/// alias on to `count_through`.
const TRAY: &str = r#"
class Tray
    var items List<Conn>
    fn init()
        self.items = List([Conn(1), Conn(2)])
    fn count_through(f fn(Conn) bool) int
        let g = f
        let h = g
        var n = 0
        for c in self.items
            if h(c): n += 1
        return n
    fn tally(f fn(Conn) bool) int
        let g = f
        return self.count_through(g)
"#;

/// A program declaring `PRELUDE` and `TRAY`, then `main`.
fn tray_program(main: &str) -> String {
    program(&format!("{TRAY}{main}"))
}

/// A call through a `let` naming a lending parameter, directly or through
/// another such `let`, lends the element it is handed exactly as a call
/// through the parameter does: each element keeps its one holder, the tray,
/// and its hook runs once, where the tray ends.
#[test]
fn a_call_through_a_let_naming_a_lending_parameter_lends_as_the_parameter_does() {
    let source = tray_program(
        r#"
fn main()
    let tray = Tray()
    println(f"counted {tray.count_through(fn(c Conn) bool: c.id > 1)}")
    println("end")
"#,
    );
    let expected = "counted 1\nend\nclosed 1\nclosed 2";
    assert_heap_guard_output(&source, expected);
    assert_hook_check_output(&source, expected);
}

/// A `let` naming a lending parameter, handed on to another method's
/// lending parameter, lends there what that method lends: the caller may
/// not pass a function that keeps what it is lent, and is refused where it
/// passes one, not where the `let` is handed on.
#[test]
fn a_let_naming_a_lending_parameter_is_handed_on_as_the_parameter_is() {
    let source = tray_program(
        r#"
fn main()
    let tray = Tray()
    let shelf = Shelf()
    println(f"{tray.tally(fn(c Conn) bool: shelf.keep(c))}")
"#,
    );
    assert_refused_at(&source, CODE, "tray.tally(fn(c Conn)");
}

/// The method lends through the `let` naming its parameter, so the caller
/// may not pass a function that keeps what it is lent.
#[test]
fn a_keeping_function_is_refused_where_a_method_lends_through_a_let_naming_its_parameter() {
    let source = tray_program(
        r#"
fn main()
    let tray = Tray()
    let shelf = Shelf()
    println(f"{tray.count_through(fn(c Conn) bool: shelf.keep(c))}")
"#,
    );
    assert_refused_at(&source, CODE, "tray.count_through(fn(c Conn)");
}

/// A `var` naming a lending parameter, rebound to a function that keeps,
/// holds that function where it is called: the element it is handed would
/// gain a second holder, so the call is refused.
#[test]
fn a_var_naming_a_lending_parameter_rebound_to_a_keeping_function_is_judged_by_that_function() {
    let source = program(
        r#"
fn stash(c Conn) bool
    let shelf = Shelf()
    return shelf.keep(c)

class Rack
    var items List<Conn>
    fn init()
        self.items = List([Conn(1)])
    fn count(f fn(Conn) bool) int
        var g = f
        g = stash
        var n = 0
        for c in self.items
            if g(c): n += 1
        return n

fn main()
    println(f"{Rack().count(fn(c Conn) bool: c.id > 0)}")
"#,
    );
    assert_refused_at(&source, "MER_OWN_008", "if g(c): n += 1");
}

/// A `let` shadowing a lending parameter holds its own value: a call through
/// it is judged by the function it holds, which keeps, not as the parameter.
#[test]
fn a_let_shadowing_a_lending_parameter_is_judged_by_its_own_value() {
    let source = program(
        r#"
fn stash(c Conn) bool
    let shelf = Shelf()
    return shelf.keep(c)

class Rack
    var items List<Conn>
    fn init()
        self.items = List([Conn(1)])
    fn count(f fn(Conn) bool) int
        let f = stash
        var n = 0
        for c in self.items
            if f(c): n = n + 1
        return n

fn main()
    println(f"{Rack().count(fn(c Conn) bool: c.id > 0)}")
"#,
    );
    assert_refused_at(&source, "MER_OWN_008", "if f(c): n = n + 1");
}

/// A `let` naming a parameter the body hands only values it owns keeps
/// owning them: the function passed may keep what it is handed, and its
/// hook runs where that function lets it go.
#[test]
fn a_let_naming_a_parameter_handed_only_owned_values_keeps_them() {
    let source = program(
        r#"
fn stash(c Conn) bool
    let shelf = Shelf()
    return shelf.keep(c)

class Feeder
    fn init()
        return
    fn feed(f fn(Conn) bool) bool
        let g = f
        return g(Conn(7))

fn main()
    println(f"{Feeder().feed(stash)}")
    println("end")
"#,
    );
    let expected = "closed 7\ntrue\nend";
    assert_heap_guard_output(&source, expected);
    assert_hook_check_output(&source, expected);
}

/// `Rack`, whose `count_through` lends its function each element it walks,
/// and `main` building a rack and printing what `call` counts.
fn rack_program(methods: &str, call: &str) -> String {
    program(&format!(
        r#"
class Rack
    var items List<Conn>
    fn init()
        self.items = List([Conn(1), Conn(2)])
    fn count_through(f fn(Conn) bool) int
        var n = 0
        for c in self.items
            if f(c): n += 1
        return n
{methods}
fn main()
    let rack = Rack()
    println(f"{{{call}}}")
"#
    ))
}

/// A method handing its function on to a method that lends it each
/// element lends what that method lends: the closure the caller builds
/// owns no element, and each element keeps the rack as its one holder.
#[test]
fn a_function_handed_on_to_a_lending_method_is_lent_what_that_method_lends() {
    assert_heap_guard_output(
        &rack_program(
            "    fn tally(f fn(Conn) bool) int\n        return self.count_through(f)\n",
            "rack.tally(fn(c Conn) bool: c.id > 0)",
        ),
        "2\nclosed 1\nclosed 2",
    );
}

/// A body calling its function with an element it walks and also handing
/// the function on to a lending method lends at both.
#[test]
fn a_function_called_with_an_element_and_handed_on_to_a_lending_method_is_lent_at_both() {
    assert_heap_guard_output(
        &rack_program(
            r#"    fn tally(f fn(Conn) bool) int
        var n = 0
        for c in self.items
            if f(c): n += 1
        return n + self.count_through(f)
"#,
            "rack.tally(fn(c Conn) bool: c.id > 0)",
        ),
        "4\nclosed 1\nclosed 2",
    );
}

/// A function handed on through two methods to the one that lends is lent
/// at every step of the chain.
#[test]
fn a_function_handed_on_through_a_chain_of_methods_is_lent_at_every_step() {
    assert_heap_guard_output(
        &rack_program(
            r#"    fn tally(f fn(Conn) bool) int
        return self.count_through(f)
    fn outer(f fn(Conn) bool) int
        return self.tally(f)
"#,
            "rack.outer(fn(c Conn) bool: c.id > 0)",
        ),
        "2\nclosed 1\nclosed 2",
    );
}

/// A method handing its function back to itself lends what its own calls
/// through the function lend.
#[test]
fn a_function_a_method_hands_back_to_itself_is_lent_what_its_calls_lend() {
    assert_heap_guard_output(
        &rack_program(
            r#"    fn walk(f fn(Conn) bool, depth int) int
        if depth == 0
            return self.count_through(f)
        return self.walk(f, depth - 1)
"#,
            "rack.walk(fn(c Conn) bool: c.id > 0, 2)",
        ),
        "2\nclosed 1\nclosed 2",
    );
}
