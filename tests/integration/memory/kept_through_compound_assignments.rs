// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A compound assignment is the operator call it stands for, its result
//! stored back. `x += y` hands `y` to the `concat` it calls as `x + y` does:
//! a `concat` keeping `y` consumes the caller's binding, so a later use is
//! refused and the hook runs where the new owner ends, and a `concat` keeping
//! nothing lends both operands. The target is stored into by the same
//! statement, so it is never left consumed. A comparison the compiler makes
//! for a parameter guard calls `compare` or `equals`, which a container also
//! calls and so may keep nothing, and a method read as a property is refused
//! before any call is made.

use super::super::utils::*;

const CONN: &str = r#"
use system.ops

class Conn implements Addable
    public var id int
    var peer Conn?
    fn init(id int, peer Conn?)
        self.id = id
        self.peer = peer
    fn drop(self)
        println(f"closed {self.id}")
    public fn concat(other Conn) Conn
        return Conn(self.id + 10, Some(other))
"#;

fn with_conn(program: &str) -> String {
    format!("{CONN}\n{program}")
}

const NUM: &str = r#"
use system.ops

class Num implements Addable
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"closed {self.id}")
    public fn concat(other Num) Num
        return Num(self.id + other.id)
"#;

fn with_num(program: &str) -> String {
    format!("{NUM}\n{program}")
}

/// `a += b` hands `b` to the `concat` keeping it: `b` is released with the
/// sum `a` holds, as the inner block ends, not where `b`'s binding would
/// have ended.
#[test]
fn an_operand_a_compound_assignment_keeps_is_released_with_its_new_owner() {
    assert_heap_guard_output(
        &with_conn(
            r#"
fn main()
    let b = Conn(2, None)
    if true
        var a = Conn(1, None)
        a += b
        println("joined")
    println("after")
"#,
        ),
        "closed 1\njoined\nclosed 11\nclosed 2\nafter",
    );
}

#[test]
fn an_operand_a_compound_assignment_keeps_cannot_be_used_again() {
    assert_compiler_error(
        &with_conn(
            r#"
fn main()
    var a = Conn(1, None)
    let b = Conn(2, None)
    a += b
    println(f"{b.id}")
"#,
        ),
        "'b' was consumed by 'Conn.concat' and cannot be used again",
    );
}

#[test]
fn an_operand_a_compound_assignment_keeps_is_reported_with_its_code() {
    assert_compiler_error(
        &with_conn(
            r#"
fn main()
    var a = Conn(1, None)
    let b = Conn(2, None)
    a += b
    println(f"{b.id}")
"#,
        ),
        "MER_OWN_003",
    );
}

/// `a += a` passes one resource to both positions of a `concat` keeping its
/// argument, as `a + a` does.
#[test]
fn a_target_added_to_itself_through_a_keeping_operator_is_refused() {
    assert_compiler_error(
        &with_conn(
            r#"
fn main()
    var a = Conn(1, None)
    a += a
    println("x")
"#,
        ),
        "'a' is passed to 'Conn.concat' more than once, and 'Conn.concat' keeps it",
    );
}

/// A field written by `+=` hands the operand over as a variable does: it is
/// released with the holder whose field keeps the sum.
#[test]
fn an_operand_a_compound_field_write_keeps_is_released_with_the_holder() {
    assert_heap_guard_output(
        &with_conn(
            r#"
class Holder
    public var c Conn
    fn init(c Conn)
        self.c = c

fn main()
    let b = Conn(2, None)
    if true
        var h = Holder(Conn(1, None))
        h.c += b
        println("joined")
    println("after")
"#,
        ),
        "closed 1\njoined\nclosed 11\nclosed 2\nafter",
    );
}

#[test]
fn an_operand_a_compound_field_write_keeps_cannot_be_used_again() {
    assert_compiler_error(
        &with_conn(
            r#"
class Holder
    public var c Conn
    fn init(c Conn)
        self.c = c

fn main()
    var h = Holder(Conn(1, None))
    let b = Conn(2, None)
    h.c += b
    println(f"{b.id}")
"#,
        ),
        "'b' was consumed by 'Conn.concat' and cannot be used again",
    );
}

/// A `concat` keeping nothing leaves `a += b` lending `b`: the caller goes on
/// using it, and it is released where its binding ends.
#[test]
fn an_operand_a_non_keeping_compound_assignment_reads_stays_the_callers() {
    assert_heap_guard_output(
        &with_num(
            r#"
fn main()
    var a = Num(1)
    let b = Num(2)
    a += b
    println(f"{a.id} {b.id}")
"#,
        ),
        "closed 1\n3 2\nclosed 2\nclosed 3",
    );
}

#[test]
fn an_operand_a_non_keeping_compound_field_write_reads_stays_the_callers() {
    assert_heap_guard_output(
        &with_num(
            r#"
class Holder
    public var n Num
    fn init(n Num)
        self.n = n

fn main()
    var h = Holder(Num(1))
    let b = Num(2)
    h.n += b
    println(f"{h.n.id} {b.id}")
"#,
        ),
        "closed 1\n3 2\nclosed 2\nclosed 3",
    );
}

/// A `repeat` keeping its receiver is handed the target's value, and the
/// target holds the product, which holds that value: each is released once,
/// with the target.
#[test]
fn a_target_a_compound_assignment_keeps_as_its_receiver_is_held_by_the_result() {
    assert_heap_guard_output(
        r#"
use system.ops

class Rope implements Multiplicable
    public var id int
    var src Rope?
    fn init(id int, src Rope?)
        self.id = id
        self.src = src
    fn drop(self)
        println(f"closed {self.id}")
    public fn repeat(count int) Rope
        return Rope(self.id * count, Some(self))

fn main()
    if true
        var r = Rope(2, None)
        r *= 3
        println(f"built {r.id}")
    println("after")
"#,
        "built 6\nclosed 6\nclosed 2\nafter",
    );
}

const JOIN: &str = r#"
fn join(x Conn, y Conn) Conn
    var s = Conn(x.id + 100, None)
    s += y
    return s
"#;

/// `join` hands `y` to the `concat` its `+=` calls, which keeps it, so the
/// call hands `b` to `join`: `b` is released with the sum holding it.
#[test]
fn an_argument_a_function_keeps_through_a_compound_assignment_is_released_with_its_result() {
    assert_heap_guard_output(
        &with_conn(&format!(
            "{JOIN}\n{}",
            r#"
fn main()
    let a = Conn(1, None)
    let b = Conn(2, None)
    if true
        let _sum = join(a, b)
        println("built")
    println("after")
"#
        )),
        "closed 101\nbuilt\nclosed 111\nclosed 2\nafter\nclosed 1",
    );
}

/// The "consumed because" chain names the operator's method as the step the
/// function takes, as it does for `x + y`.
#[test]
fn an_argument_kept_through_a_compound_assignment_names_its_method_in_the_chain() {
    assert_compiler_error(
        &with_conn(&format!(
            "{JOIN}\n{}",
            r#"
fn main()
    let a = Conn(1, None)
    let b = Conn(2, None)
    let _sum = join(a, b)
    println(f"{b.id}")
"#
        )),
        "join \u{2192} calls Conn.concat (passes its argument)",
    );
}

/// A function whose `+=` calls a `concat` keeping nothing lends the operand:
/// the caller goes on using it.
#[test]
fn an_argument_a_non_keeping_compound_assignment_reads_stays_lent() {
    assert_heap_guard_output(
        &with_num(
            r#"
fn sum(x Num, y Num) Num
    var s = Num(x.id)
    s += y
    return s

fn main()
    let a = Num(1)
    let b = Num(2)
    if true
        let s = sum(a, b)
        println(f"sum {s.id}")
    println(f"{a.id} {b.id}")
"#,
        ),
        "closed 1\nsum 3\nclosed 3\n1 2\nclosed 2\nclosed 1",
    );
}

const KEEPING_COMPARE: &str = r#"
use system.ops

struct Shelf
    slot Tag?

class Tag implements Comparable
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"dropped {self.id}")
    public fn compare(other Tag) int
        let _kept = Shelf(slot: Some(other))
        return self.id - other.id
"#;

/// A parameter guard compares through `compare`, which a container calls on
/// elements it only lends: a `compare` keeping its parameter is refused where
/// it is declared, so neither the guard nor the written call reaches it.
#[test]
fn a_guard_comparing_through_a_keeping_compare_is_refused_where_compare_is_declared() {
    assert_compiler_error(
        &format!(
            "{KEEPING_COMPARE}\n{}",
            r#"
fn pick(t Tag > Tag(0))
    println(f"picked {t.id}")

fn main()
    let a = Tag(1)
    pick(a)
"#
        ),
        "MER_OWN_006",
    );
}

/// A guard comparing through a `compare` that keeps nothing lends the
/// parameter: the caller goes on using its argument.
#[test]
fn a_guard_comparing_through_a_non_keeping_compare_lends_the_parameter() {
    assert_heap_guard_output(
        r#"
use system.ops

class Tag implements Comparable
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"dropped {self.id}")
    public fn compare(other Tag) int
        return self.id - other.id

fn pick(t Tag > Tag(0))
    println(f"picked {t.id}")

fn main()
    let a = Tag(1)
    pick(a)
    println(f"{a.id}")
"#,
        "dropped 0\npicked 1\n1\ndropped 1",
    );
}

/// A method keeping its receiver, read as a property, is refused with the
/// repair to call it, before any call is lowered.
#[test]
fn a_keeping_method_read_as_a_property_is_refused_with_the_repair_to_call_it() {
    assert_compiler_error(
        r#"
struct Shelf
    slot Tag?

class Tag
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"dropped {self.id}")
    public fn shelved() Shelf
        return Shelf(slot: Some(self))

fn main()
    let a = Tag(1)
    let _s = a.shelved
"#,
        "MER_TYP_078",
    );
}
