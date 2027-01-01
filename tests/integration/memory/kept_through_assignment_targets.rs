// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A call written inside an assignment's target runs as a call anywhere
//! else does. In `xs[slot(out bag, p)] = v`, `cells[slot(out bag, p)].n = v` or
//! `xs[bag.slot(p)] = v`, a `slot` keeping `p` consumes the caller's binding,
//! so a later use is refused, and a function written that way is summarised
//! as keeping `p`, so its own caller hands the resource over and the hook
//! runs once, where the keeper ends. A call keeping nothing lends its
//! argument, in a target as elsewhere.

use super::super::utils::*;

const BAG: &str = r#"
use system.collections.list

class Conn
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"closed {self.id}")

class Bag
    public var items [Conn]
    fn init()
        self.items = List<Conn>()
    public fn slot(c Conn) int
        self.items.push(c)
        return 0

class Cell
    public var n int
    fn init(n int)
        self.n = n

class Grid
    public var cells [Cell]
    public var nums [int]
    fn init()
        self.cells = List([Cell(1), Cell(2)])
        self.nums = List([1, 2])

fn slot(bag out Bag, c Conn) int
    bag.items.push(c)
    return 0

fn measure(c Conn) int
    return c.id - c.id
"#;

fn with_bag(program: &str) -> String {
    format!("{BAG}\n{program}")
}

/// `main` hands `c` to `put` and reads it again; `put` writes its parameter
/// into a target as `target`.
fn put_then_read(target: &str) -> String {
    put_with_then_read(target, "=")
}

/// As [`put_then_read`], with `put` writing `target += 7`.
fn put_compound_then_read(target: &str) -> String {
    put_with_then_read(target, "+=")
}

fn put_with_then_read(target: &str, op: &str) -> String {
    with_bag(&format!(
        r#"
fn put(bag out Bag, p Conn)
    var xs = List([1, 2])
    var grid = List([List([1, 2])])
    var cells = List([Cell(1), Cell(2)])
    var g = Grid()
    {target} {op} 7
    println(f"{{xs[0]}} {{grid[0][0]}} {{cells[0].n}} {{g.cells[0].n}}")

fn main()
    var bag = Bag()
    let c = Conn(1)
    put(out bag, c)
    println(f"{{c.id}}")
"#
    ))
}

#[test]
fn an_argument_kept_by_a_call_in_an_index_target_cannot_be_used_again() {
    assert_compiler_error(
        &with_bag(
            r#"
fn main()
    var bag = Bag()
    var xs = List([1, 2])
    let c = Conn(1)
    xs[slot(out bag, c)] = 7
    println(f"{c.id}")
"#,
        ),
        "'c' was consumed by 'slot' and cannot be used again",
    );
}

#[test]
fn an_argument_kept_by_a_call_in_an_index_target_is_reported_with_its_code() {
    assert_compiler_error(
        &with_bag(
            r#"
fn main()
    var bag = Bag()
    var xs = List([1, 2])
    let c = Conn(1)
    xs[slot(out bag, c)] = 7
    println(f"{c.id}")
"#,
        ),
        "MER_OWN_003",
    );
}

/// A method keeping its argument, called in the index, consumes it as the
/// free function does.
#[test]
fn an_argument_kept_by_a_method_call_in_an_index_target_cannot_be_used_again() {
    assert_compiler_error(
        &with_bag(
            r#"
fn main()
    var bag = Bag()
    var xs = List([1, 2])
    let c = Conn(1)
    xs[bag.slot(c)] = 7
    println(f"{c.id}")
"#,
        ),
        "'c' was consumed by 'Bag.slot' and cannot be used again",
    );
}

/// `xs[slot(out bag, c)] += 7` reads and writes the element the call picks: the
/// call keeps `c` there as in a plain store.
#[test]
fn an_argument_kept_by_a_call_in_a_compound_index_target_cannot_be_used_again() {
    assert_compiler_error(
        &with_bag(
            r#"
fn main()
    var bag = Bag()
    var xs = List([1, 2])
    let c = Conn(1)
    xs[slot(out bag, c)] += 7
    println(f"{c.id}")
"#,
        ),
        "'c' was consumed by 'slot' and cannot be used again",
    );
}

#[test]
fn a_parameter_kept_by_a_call_in_an_index_target_is_kept_by_the_function() {
    assert_compiler_error(
        &put_then_read("xs[slot(out bag, p)]"),
        "'c' was consumed by 'put' and cannot be used again",
    );
}

#[test]
fn a_parameter_kept_by_a_call_in_a_nested_index_target_is_kept_by_the_function() {
    assert_compiler_error(
        &put_then_read("grid[0][slot(out bag, p)]"),
        "'c' was consumed by 'put' and cannot be used again",
    );
}

#[test]
fn a_parameter_kept_by_a_call_in_the_index_of_a_field_target_is_kept_by_the_function() {
    assert_compiler_error(
        &put_then_read("cells[slot(out bag, p)].n"),
        "'c' was consumed by 'put' and cannot be used again",
    );
}

#[test]
fn a_parameter_kept_by_a_call_in_a_field_path_target_is_kept_by_the_function() {
    assert_compiler_error(
        &put_then_read("g.cells[slot(out bag, p)].n"),
        "'c' was consumed by 'put' and cannot be used again",
    );
}

#[test]
fn a_parameter_kept_by_a_method_call_in_an_index_target_is_kept_by_the_function() {
    assert_compiler_error(
        &put_then_read("xs[bag.slot(p)]"),
        "'c' was consumed by 'put' and cannot be used again",
    );
}

#[test]
fn a_parameter_kept_by_a_call_in_a_compound_index_target_is_kept_by_the_function() {
    assert_compiler_error(
        &with_bag(
            r#"
fn put(bag out Bag, p Conn)
    var xs = List([1, 2])
    xs[slot(out bag, p)] += 7
    println(f"{xs[0]}")

fn main()
    var bag = Bag()
    let c = Conn(1)
    put(out bag, c)
    println(f"{c.id}")
"#,
        ),
        "'c' was consumed by 'put' and cannot be used again",
    );
}

/// The "consumed because" chain names the call in the target as the step
/// the function takes, not the store into the element the call picks.
#[test]
fn a_call_keeping_a_parameter_in_a_compound_index_target_is_named_in_the_chain() {
    assert_compiler_error(
        &put_compound_then_read("xs[slot(out bag, p)]"),
        "put \u{2192} calls slot (passes its argument)",
    );
}

#[test]
fn a_call_keeping_a_parameter_in_a_compound_nested_index_target_is_named_in_the_chain() {
    assert_compiler_error(
        &put_compound_then_read("grid[0][slot(out bag, p)]"),
        "put \u{2192} calls slot (passes its argument)",
    );
}

#[test]
fn a_call_keeping_a_parameter_in_a_compound_field_path_target_is_named_in_the_chain() {
    assert_compiler_error(
        &put_compound_then_read("g.cells[slot(out bag, p)].n"),
        "put \u{2192} calls slot (passes its argument)",
    );
}

#[test]
fn a_call_keeping_a_parameter_in_a_compound_index_of_a_field_target_is_named_in_the_chain() {
    assert_compiler_error(
        &put_compound_then_read("g.nums[slot(out bag, p)]"),
        "put \u{2192} calls slot (passes its argument)",
    );
}

#[test]
fn a_method_keeping_a_parameter_in_a_compound_index_target_is_named_in_the_chain() {
    assert_compiler_error(
        &put_compound_then_read("xs[bag.slot(p)]"),
        "put \u{2192} calls Bag.slot (passes its argument)",
    );
}

#[test]
fn a_call_keeping_a_parameter_in_an_index_target_is_named_in_the_chain() {
    assert_compiler_error(
        &put_then_read("xs[slot(out bag, p)]"),
        "put \u{2192} calls slot (passes its argument)",
    );
}

/// The resource `put` hands to `bag` through the index is released once,
/// with `bag`, not where the caller's binding ends.
#[test]
fn a_resource_kept_by_a_call_in_an_index_target_is_released_once_with_its_keeper() {
    assert_heap_guard_output(
        &with_bag(
            r#"
fn put(bag out Bag, p Conn)
    var cells = List([Cell(1), Cell(2)])
    cells[slot(out bag, p)].n = 7
    println(f"{cells[0].n}")

fn main()
    var bag = Bag()
    if true
        let c = Conn(1)
        put(out bag, c)
        println("put")
    println("after")
"#,
        ),
        "7\nput\nafter\nclosed 1",
    );
}

/// A call keeping nothing lends its argument from inside a target: the
/// caller still owns `c`, reads it after, and its hook runs where it ends.
#[test]
fn an_argument_a_call_in_an_index_target_keeps_nothing_of_stays_lent() {
    assert_heap_guard_output(
        &with_bag(
            r#"
fn put(p Conn)
    var xs = List([1, 2])
    xs[measure(p)] = 7
    println(f"{xs[0]}")

fn main()
    var xs = List([1, 2])
    if true
        let c = Conn(1)
        put(c)
        xs[measure(c)] = 9
        println(f"{c.id} {xs[0]}")
    println("after")
"#,
        ),
        "7\n1 9\nclosed 1\nafter",
    );
}

/// A keeper declared after the function calling it in a target is still
/// summarised first: the call in the target is an edge of the call graph.
#[test]
fn a_parameter_kept_by_a_later_declared_call_in_a_target_is_kept_by_the_function() {
    assert_compiler_error(
        &with_bag(
            r#"
fn put(bag out Bag, p Conn)
    var xs = List([1, 2])
    xs[stash(out bag, p)] = 7
    println(f"{xs[0]}")

fn stash(bag out Bag, c Conn) int
    bag.items.push(c)
    return 0

fn main()
    var bag = Bag()
    let c = Conn(1)
    put(out bag, c)
    println(f"{c.id}")
"#,
        ),
        "'c' was consumed by 'put' and cannot be used again",
    );
}

/// The store takes the value after the target's index is read, so the
/// index may read the resource being stored.
#[test]
fn an_index_reading_the_resource_it_stores_sees_it_before_the_store() {
    assert_heap_guard_output(
        &with_bag(
            r#"
use system.collections.map

fn main()
    var m = Map<int, Conn>()
    if true
        let c = Conn(3)
        m[c.id] = c
        println(f"{m.length()}")
    println("after")
"#,
        ),
        "1\nafter\nclosed 3",
    );
}

const FINISH: &str = r#"
fn finish(c Conn) int
    var gone = List<Conn>()
    gone.push(c)
    return 0
"#;

/// The value is evaluated before the target's index: a value consuming a
/// resource leaves nothing for the index to read.
#[test]
fn an_index_reading_a_resource_the_value_consumed_is_refused() {
    assert_compiler_error(
        &with_bag(&format!(
            r#"{FINISH}
fn main()
    var xs = List([1, 2])
    let c = Conn(1)
    xs[c.id] = finish(c)
    println(f"{{xs[0]}}")
"#
        )),
        "'c' was consumed by 'finish' and cannot be used again",
    );
}

#[test]
fn an_index_reading_a_resource_a_compound_value_consumed_is_refused() {
    assert_compiler_error(
        &with_bag(&format!(
            r#"{FINISH}
fn main()
    var xs = List([1, 2])
    let c = Conn(1)
    xs[c.id] += finish(c)
    println(f"{{xs[0]}}")
"#
        )),
        "'c' was consumed by 'finish' and cannot be used again",
    );
}
