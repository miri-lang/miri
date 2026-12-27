// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A compound assignment is the operator call it stands for, its result
//! stored back. `x += y` hands `y` to the `concat` it calls as `x + y` does:
//! a `concat` keeping `y` consumes the caller's binding, so a later use is
//! refused and the hook runs where the new owner ends, and a `concat` keeping
//! nothing lends both operands. The target is stored into by the same
//! statement, so it is never left consumed, and what it holds then is the
//! method's result, its own whatever its operands borrow. A comparison the compiler makes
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

const CHAIN: &str = r#"
use system.ops

class Chain implements Addable
    public var id int
    var prev Chain?
    fn init(id int, prev Chain?)
        self.id = id
        self.prev = prev
    fn drop(self)
        println(f"closed {self.id}")
    public fn concat(other Chain) Chain
        return Chain(self.id + other.id, Some(self))
"#;

fn with_chain(program: &str) -> String {
    format!("{CHAIN}\n{program}")
}

/// `a += a` at a `concat` keeping its receiver hands the call the value it
/// keeps and lends it the same value as its argument, as `a + a` does; that
/// the store then replaces `a` changes nothing the call holds. Refused as
/// `a + a` is, at the argument, with the repair to pass it once.
#[test]
fn a_target_added_to_itself_through_an_operator_keeping_its_receiver_is_refused() {
    let source = with_chain(
        r#"
fn main()
    var a = Chain(1, None)
    a += a
    println(f"{a.id}")
"#,
    );
    let diagnostic = assert_refused_at(&source, "MER_OWN_003", "a += a");
    assert_eq!(
        diagnostic.column,
        Some(10),
        "at the argument: {diagnostic:#?}"
    );
    assert!(
        diagnostic.message.contains(
            "'a' is passed to 'Chain.concat' more than once, and 'Chain.concat' keeps it"
        ) && diagnostic.message.contains("fix: pass 'a' once"),
        "the refusal names the value passed twice and the repair: {diagnostic:#?}"
    );
}

/// `a += b` at a `concat` keeping its receiver hands it the target's value,
/// which the sum holds: each value is released once, `b` where its binding
/// ends and the first value with the sum.
#[test]
fn a_compound_assignment_keeping_its_receiver_with_another_operand_runs() {
    let source = with_chain(
        r#"
fn main()
    if true
        var a = Chain(4, None)
        let b = Chain(2, None)
        a += b
        println(f"sum {a.id}")
    println("end")
"#,
    );
    let expected = "sum 6\nclosed 2\nclosed 6\nclosed 4\nend";
    assert_heap_guard_output(&source, expected);
    assert_hook_check_output(&source, expected);
}

/// `a += a` at a `concat` reading both operands lends the value twice: the
/// store releases it once, replacing it with the sum.
#[test]
fn a_target_added_to_itself_through_a_reading_operator_runs() {
    let source = with_num(
        r#"
fn main()
    if true
        var a = Num(2)
        a += a
        println(f"sum {a.id}")
    println("end")
"#,
    );
    let expected = "closed 2\nsum 4\nclosed 4\nend";
    assert_heap_guard_output(&source, expected);
    assert_hook_check_output(&source, expected);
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

/// `NUM` with a list of its values to read borrowed operands out of.
fn with_listed_num(program: &str) -> String {
    format!("use system.collections.list\n{NUM}\n{program}")
}

/// `x += y` stores the sum the operator's method makes, a value of its own,
/// whatever `y` is: an operand borrowed out of a list leaves `x` owning, so
/// the store releases the value it replaces right there, as `x = x + y` does.
#[test]
fn a_compound_assignment_of_a_borrowed_operand_releases_the_replaced_value_at_the_store() {
    assert_heap_guard_output(
        &with_listed_num(
            r#"
fn main()
    var l = List<Num>()
    l.push(Num(1))
    var y = l[0]
    var x = Num(5)
    x += y
    println(f"{x.id}")
"#,
        ),
        "closed 5\n6\nclosed 6\nclosed 1",
    );
}

#[test]
fn a_compound_assignment_of_a_borrowed_operand_in_a_nested_block_releases_at_the_store() {
    assert_heap_guard_output(
        &with_listed_num(
            r#"
fn main()
    var l = List<Num>()
    l.push(Num(1))
    var y = l[0]
    var x = Num(5)
    if l.length() > 0
        x += y
    println(f"{x.id}")
"#,
        ),
        "closed 5\n6\nclosed 6\nclosed 1",
    );
}

/// The sum a compound assignment stores is the target's own, so `drop()`
/// releases it, even where the operand was borrowed out of a list.
#[test]
fn a_target_given_a_sum_with_a_borrowed_operand_owns_it_and_drops_it() {
    assert_heap_guard_output(
        &with_listed_num(
            r#"
fn main()
    var l = List<Num>()
    l.push(Num(1))
    var y = l[0]
    var x = Num(5)
    x += y
    x.drop()
    println("after")
"#,
        ),
        "closed 5\nclosed 6\nafter\nclosed 1",
    );
}

/// A string sum is a value of its own too: replacing the element its
/// operand was read out of leaves the target's value as it was.
#[test]
fn a_string_sum_with_a_borrowed_operand_outlives_a_write_to_the_list() {
    assert_heap_guard_output(
        r#"
use system.collections.list

fn main()
    var l = List<String>()
    l.push("b")
    var y = l[0]
    var s = "a"
    s += y
    l[0] = "c"
    println(f"{s} {l[0]}")
"#,
        "ab c",
    );
}

/// The sum is the target's own, so storing the target elsewhere moves it,
/// and a later use is refused.
#[test]
fn a_target_given_a_sum_with_a_borrowed_operand_is_moved_by_a_later_store() {
    assert_compiler_error(
        &with_listed_num(
            r#"
fn main()
    var l = List<Num>()
    l.push(Num(1))
    var y = l[0]
    var x = Num(5)
    x += y
    let z = x
    println(f"{z.id} {x.id}")
"#,
        ),
        "'x' was consumed by 'assignment to 'z'' and cannot be used again",
    );
}

/// `y += v` on a variable borrowing an element stores a sum of its own,
/// so it binds the variable afresh as `y = y + v` does: the element keeps
/// its one holder and the sum is released where `y`'s scope ends.
#[test]
fn a_compound_assignment_to_a_borrowing_variable_binds_it_afresh() {
    assert_heap_guard_output(
        &with_listed_num(
            r#"
fn main()
    var l = List<Num>()
    l.push(Num(1))
    var y = l[0]
    y += Num(3)
    println(f"{y.id}")
"#,
        ),
        "closed 3\n4\nclosed 4\nclosed 1",
    );
}

/// Both operands borrowed out of one list: the target's sum is its own.
#[test]
fn a_compound_assignment_of_two_borrowed_elements_leaves_each_with_its_list() {
    assert_heap_guard_output(
        &with_listed_num(
            r#"
fn main()
    var l = List<Num>()
    l.push(Num(1))
    l.push(Num(2))
    var y = l[0]
    var x = l[1]
    x += y
    println(f"{x.id}")
"#,
        ),
        "3\nclosed 3\nclosed 1\nclosed 2",
    );
}

/// A borrowing variable given a sum by a compound assignment owns it, so
/// `drop()` releases the sum right there.
#[test]
fn a_borrowing_variable_given_a_compound_sum_drops_it_at_the_call() {
    assert_heap_guard_output(
        &with_listed_num(
            r#"
fn main()
    var l = List<Num>()
    l.push(Num(1))
    l.push(Num(2))
    var x = l[1]
    x += Num(2)
    println(f"{x.id}")
    x.drop()
    println("after")
"#,
        ),
        "closed 2\n4\nclosed 4\nafter\nclosed 1\nclosed 2",
    );
}

/// The same with a borrowed operand.
#[test]
fn a_borrowing_variable_given_a_sum_of_borrowed_elements_drops_it_at_the_call() {
    assert_heap_guard_output(
        &with_listed_num(
            r#"
fn main()
    var l = List<Num>()
    l.push(Num(1))
    l.push(Num(2))
    var y = l[0]
    var x = l[1]
    x += y
    println(f"{x.id}")
    x.drop()
    println("after")
"#,
        ),
        "3\nclosed 3\nafter\nclosed 1\nclosed 2",
    );
}

/// A variable that borrows on one path and owns on another stores a
/// compound sum through the slot holding its values of its own, releasing
/// the value it replaces at the store, as `y = y + v` does.
#[test]
fn a_compound_assignment_to_a_variable_held_by_path_releases_at_the_store() {
    assert_heap_guard_output(
        &with_listed_num(
            r#"
fn main()
    var l = List<Num>()
    l.push(Num(1))
    var y = l[0]
    if l.length() > 0
        y = Num(9)
    y += Num(3)
    println(f"{y.id}")
"#,
        ),
        "closed 3\nclosed 9\n12\nclosed 12\nclosed 1",
    );
}

/// A compound assignment in a nested block leaves the borrowing variable
/// owning on one path only: the sum lives in the variable's slot.
#[test]
fn a_compound_assignment_in_a_nested_block_to_a_borrowing_variable_keeps_one_holder() {
    assert_heap_guard_output(
        &with_listed_num(
            r#"
fn main()
    var l = List<Num>()
    l.push(Num(1))
    var y = l[0]
    if l.length() > 0
        y += Num(3)
    println(f"{y.id}")
"#,
        ),
        "closed 3\n4\nclosed 4\nclosed 1",
    );
}

/// The sum is the variable's own, so storing it elsewhere moves it.
#[test]
fn a_borrowing_variable_given_a_compound_sum_is_moved_by_a_later_store() {
    assert_compiler_error(
        &with_listed_num(
            r#"
fn main()
    var l = List<Num>()
    l.push(Num(1))
    var y = l[0]
    y += Num(3)
    let z = y
    println(f"{z.id} {y.id}")
"#,
        ),
        "'y' was consumed by 'assignment to 'z'' and cannot be used again",
    );
}

/// A string read out of a list and appended to is a value: the element
/// stays as it was, and a later write to it leaves the string alone.
#[test]
fn a_string_read_out_of_a_list_and_appended_to_leaves_the_element() {
    assert_heap_guard_output(
        r#"
use system.collections.list

fn main()
    var l = List<String>()
    l.push("b")
    var s = l[0]
    s += "c"
    l[0] = "d"
    println(f"{s} {l[0]}")
"#,
        "bc d",
    );
}

/// A variable owning its value is stored into in place: the sum replaces
/// it at the store, and the operand stays the caller's.
#[test]
fn a_compound_assignment_to_an_owning_variable_replaces_its_value_at_the_store() {
    assert_heap_guard_output(
        &with_num(
            r#"
fn main()
    var x = Num(5)
    let d = Num(2)
    x += d
    x.drop()
    println("after")
"#,
        ),
        "closed 5\nclosed 7\nafter\nclosed 2",
    );
}

/// A second rebinding of a variable that borrowed an element stores into the
/// binding the first one made, which owns its sum: the sum it replaces is
/// released at the store, and the element keeps its one holder. A plain
/// store releases its right-hand side's operand first; a compound one
/// releases the replaced value first.
#[test]
fn a_second_rebinding_of_a_borrowing_variable_releases_the_first_sum_at_its_store() {
    assert_heap_guard_output(
        &with_listed_num(
            r#"
fn main()
    var l = List<Num>()
    l.push(Num(1))
    var y = l[0]
    y = y + Num(3)
    y = y + Num(5)
    println(f"{y.id}")
"#,
        ),
        "closed 3\nclosed 5\nclosed 4\n9\nclosed 9\nclosed 1",
    );
}

#[test]
fn a_second_compound_assignment_to_a_borrowing_variable_releases_the_first_sum_at_its_store() {
    assert_heap_guard_output(
        &with_listed_num(
            r#"
fn main()
    var l = List<Num>()
    l.push(Num(1))
    var y = l[0]
    y += Num(3)
    y += Num(5)
    println(f"{y.id}")
"#,
        ),
        "closed 3\nclosed 5\nclosed 4\n9\nclosed 9\nclosed 1",
    );
}

#[test]
fn three_rebindings_of_a_borrowing_variable_each_release_the_sum_they_replace() {
    assert_heap_guard_output(
        &with_listed_num(
            r#"
fn main()
    var l = List<Num>()
    l.push(Num(1))
    var y = l[0]
    y = y + Num(3)
    y = y + Num(5)
    y = y + Num(10)
    println(f"{y.id}")
"#,
        ),
        "closed 3\nclosed 5\nclosed 4\nclosed 10\nclosed 9\n19\nclosed 19\nclosed 1",
    );
}

/// A plain rebinding and a compound one store through the same binding. A
/// compound store releases the value it replaces before its operand.
#[test]
fn a_rebinding_followed_by_a_compound_assignment_releases_at_each_store() {
    assert_heap_guard_output(
        &with_listed_num(
            r#"
fn main()
    var l = List<Num>()
    l.push(Num(1))
    var y = l[0]
    y = y + Num(3)
    y += Num(5)
    println(f"{y.id}")
"#,
        ),
        "closed 3\nclosed 5\nclosed 4\n9\nclosed 9\nclosed 1",
    );
}

#[test]
fn a_compound_assignment_followed_by_a_rebinding_releases_at_each_store() {
    assert_heap_guard_output(
        &with_listed_num(
            r#"
fn main()
    var l = List<Num>()
    l.push(Num(1))
    var y = l[0]
    y += Num(3)
    y = y + Num(5)
    println(f"{y.id}")
"#,
        ),
        "closed 3\nclosed 5\nclosed 4\n9\nclosed 9\nclosed 1",
    );
}

/// A rebinding in a nested block leaves the variable held by path; the one
/// after the block stores through the same slot.
#[test]
fn a_rebinding_in_a_nested_block_followed_by_one_outside_keeps_one_holder() {
    assert_heap_guard_output(
        &with_listed_num(
            r#"
fn main()
    var l = List<Num>()
    l.push(Num(1))
    var y = l[0]
    if l.length() > 0
        y = y + Num(3)
    y = y + Num(5)
    println(f"{y.id}")
"#,
        ),
        "closed 3\nclosed 5\nclosed 4\n9\nclosed 9\nclosed 1",
    );
}

/// A rebinding in the variable's own block, then one in a nested block: the
/// second stores into the binding the first made, which owns on every path.
#[test]
fn a_rebinding_followed_by_one_in_a_nested_block_keeps_one_holder() {
    assert_heap_guard_output(
        &with_listed_num(
            r#"
fn main()
    var l = List<Num>()
    l.push(Num(1))
    var y = l[0]
    y = y + Num(3)
    if l.length() > 0
        y = y + Num(5)
    println(f"{y.id}")
"#,
        ),
        "closed 3\nclosed 5\nclosed 4\n9\nclosed 9\nclosed 1",
    );
}

/// A rebinding in a loop body replaces the sum the previous pass stored.
#[test]
fn a_rebinding_in_a_loop_body_releases_each_sum_at_its_store() {
    assert_heap_guard_output(
        &with_listed_num(
            r#"
fn main()
    var l = List<Num>()
    l.push(Num(1))
    var y = l[0]
    for i in 0..3
        y = y + Num(10)
    println(f"{y.id}")
"#,
        ),
        "closed 10\nclosed 10\nclosed 11\nclosed 10\nclosed 21\n31\nclosed 31\nclosed 1",
    );
}

/// After successive rebindings the variable owns its sum, so storing it
/// elsewhere moves it and a later use is refused.
#[test]
fn a_variable_rebound_twice_is_moved_by_a_later_store() {
    assert_compiler_error(
        &with_listed_num(
            r#"
fn main()
    var l = List<Num>()
    l.push(Num(1))
    var y = l[0]
    y = y + Num(3)
    y += Num(5)
    let z = y
    println(f"{z.id} {y.id}")
"#,
        ),
        "'y' was consumed by 'assignment to 'z'' and cannot be used again",
    );
}
