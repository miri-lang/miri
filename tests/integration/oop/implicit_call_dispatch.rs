// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A call the compiler writes for the program reaches the body a written
//! call of the method on the same value reaches: the instance's own class's
//! override, through the method's vtable slot when a class below the
//! receiver's overrides it. A `for` loop walking a class by position calls
//! its `length` and `element_at` this way, so the loop and the written calls
//! agree on every value, and what an override keeps, the loop keeps. A
//! struct compares and hashes a field held at a class the same way.

use super::utils::*;

const SHIFTED: &str = r#"
use system.io

class Base implements Indexed<int>
    fn length() int: 2
    fn element_at(i int) int: i

class Shifted extends Base
    fn length() int: 3
    fn element_at(i int) int: i + 100
"#;

fn with_shifted(program: &str) -> String {
    format!("{SHIFTED}\n{program}")
}

#[test]
fn a_loop_over_a_base_held_value_runs_the_subclass_length_and_element_at() {
    assert_runs_with_output(
        &with_shifted(
            r#"
fn main()
    let b Base = Shifted()
    for x in b
        println(f"loop {x}")
    println(f"written {b.length()} {b.element_at(0)}")
"#,
        ),
        "loop 100\nloop 101\nloop 102\nwritten 3 100",
    );
}

#[test]
fn a_loop_over_a_base_instance_held_at_the_base_runs_the_base_bodies() {
    assert_runs_with_output(
        &with_shifted(
            r#"
fn main()
    let b Base = Base()
    for x in b
        println(f"loop {x}")
"#,
        ),
        "loop 0\nloop 1",
    );
}

#[test]
fn a_loop_over_a_parameter_held_at_the_base_runs_each_instances_bodies() {
    assert_runs_with_output(
        &with_shifted(
            r#"
fn total(b Base) int
    var sum = 0
    for x in b
        sum = sum + x
    return sum

fn main()
    println(f"{total(Shifted())} {total(Base())}")
"#,
        ),
        "303 1",
    );
}

#[test]
fn a_loop_runs_the_override_of_the_one_method_a_subclass_overrides() {
    assert_runs_with_output(
        r#"
use system.io

class Base implements Indexed<int>
    fn length() int: 2
    fn element_at(i int) int: i

class Longer extends Base
    fn length() int: 4

fn main()
    let b Base = Longer()
    var seen = ""
    for x in b
        seen = f"{seen}{x}"
    println(seen)
"#,
        "0123",
    );
}

#[test]
fn a_loop_over_a_value_held_at_a_middle_class_runs_the_instances_bodies() {
    assert_runs_with_output(
        r#"
use system.io

class Base implements Indexed<int>
    fn length() int: 1
    fn element_at(i int) int: i

class Middle extends Base
    fn element_at(i int) int: i + 10

class Last extends Middle
    fn element_at(i int) int: i + 20

fn main()
    let m Middle = Middle()
    let l Middle = Last()
    for x in m
        println(f"m {x}")
    for x in l
        println(f"l {x}")
"#,
        "m 10\nl 20",
    );
}

#[test]
fn a_loop_over_a_class_no_class_extends_runs_its_own_bodies() {
    assert_runs_with_output(
        r#"
use system.io

class Leaf implements Indexed<int>
    fn length() int: 2
    fn element_at(i int) int: i * 7

fn main()
    for x in Leaf()
        println(f"leaf {x}")
"#,
        "leaf 0\nleaf 7",
    );
}

#[test]
fn a_loop_over_an_abstract_base_runs_each_subclass_element_at() {
    assert_runs_with_output(
        r#"
use system.io

abstract class Base implements Indexed<int>
    fn length() int: 2
    abstract fn element_at(i int) int

class One extends Base
    fn element_at(i int) int: i + 1

class Two extends Base
    fn element_at(i int) int: i + 2

fn show(b Base)
    for x in b
        println(f"{x}")

fn main()
    show(One())
    show(Two())
"#,
        "1\n2\n2\n3",
    );
}

/// The override hands back managed elements, read by the loop's index
/// binding and through `continue` and `break`, and each is released once.
#[test]
fn a_loop_over_a_generic_base_runs_the_subclass_element_at_at_its_arguments() {
    assert_heap_guard_output(
        r#"
use system.io
use system.collections.list

class Base<T> implements Indexed<T>
    var items [T]
    fn init(items [T])
        self.items = items
    fn length() int: self.items.length()
    fn element_at(i int) T: self.items[i]

class Reversed<T> extends Base<T>
    fn init(items [T])
        super.init(items)
    fn element_at(i int) T: self.items[self.items.length() - 1 - i]

fn main()
    let a Base<String> = Reversed<String>(List(["x", "y", "z"]))
    for s, i in a
        if i == 1
            continue
        println(f"{i} {s}")
    let b Base<int> = Reversed<int>(List([1, 2, 3]))
    for n in b
        if n == 1
            break
        println(f"n {n}")
"#,
        "0 z\n2 x\nn 3\nn 2",
    );
}

const SOURCES: &str = r#"
use system.ops

class Source implements Indexed<int>
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"closed {self.id}")
    public fn length() int: 2
    public fn element_at(index int) int
        return index

class Offset extends Source
    fn init(id int)
        super.init(id)
    public fn element_at(index int) int
        return index + self.id * 10
"#;

fn with_sources(program: &str) -> String {
    format!("{SOURCES}\n{program}")
}

/// The loop over each value reaches its own class's `element_at`, the base
/// one's directly held at the base and the override's through the slot, and
/// every hooked value keeps one holder throughout.
#[test]
fn a_loop_through_the_slot_leaves_each_walked_value_one_holder() {
    let program = with_sources(
        r#"
fn main()
    let a Source = Offset(1)
    let b Source = Source(2)
    for x in a
        println(f"a {x}")
    for x in b
        println(f"b {x}")
    println("after loops")
"#,
    );
    let expected = "a 10\na 11\nb 0\nb 1\nafter loops\nclosed 2\nclosed 1";
    assert_heap_guard_output(&program, expected);
    assert_hook_check_output(&program, expected);
}

const HOLDERS: &str = r#"
use system.ops

class Holder
    public var src Source
    fn init(src Source)
        self.src = src

class Source implements Indexed<Holder?>
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"closed {self.id}")
    public fn length() int: 1
    public fn element_at(_index int) Holder?
        return None

class Keeper extends Source
    fn init(id int)
        super.init(id)
    public fn element_at(_index int) Holder?
        return Some(Holder(self))
"#;

fn with_holders(program: &str) -> String {
    format!("{HOLDERS}\n{program}")
}

/// Only the override's `element_at` keeps its receiver, and the loop may run
/// it, so a function whose loop walks its parameter keeps the parameter, and
/// the caller's binding moves into the call, as it does into one calling
/// `element_at` written.
#[test]
fn a_function_keeps_what_an_override_its_loop_runs_keeps() {
    assert_compiler_error(
        &with_holders(
            r#"
fn first(s Source) Holder?
    for h in s
        return h
    return None

fn main()
    let a Source = Keeper(1)
    let _h = first(a)
    println(f"{a.id}")
"#,
        ),
        "'a' was consumed by 'first'",
    );
}

/// The override keeps the walked value in the element it returns: the value
/// is released with that element, and once. The walked class here has no
/// drop hook: the loop hands each call a reference of its own beside the one
/// it walks, which a hooked value may not have.
#[test]
fn a_value_an_overriding_element_at_keeps_is_released_with_the_element() {
    let unhooked = HOLDERS.replace(
        "    fn drop(self)\n        println(f\"closed {self.id}\")\n",
        "",
    );
    assert_heap_guard_output(
        &format!(
            "{unhooked}\n{}",
            r#"
fn first(s Source) Holder?
    for h in s
        return h
    return None

fn main()
    match first(Keeper(1))
        Some(h): println(f"held {h.src.id}")
        None: println("none")
    println("after")
"#
        ),
        "held 1\nafter",
    );
}

const OVERRIDDEN_EQUALITY: &str = r#"
use system.ops
use system.collections.set

class Base implements Equatable, Hashable
    public var n int
    fn init(n int)
        self.n = n
    public fn equals(other Base) bool
        return self.n == other.n
    public fn hash() int
        return self.n

class Same extends Base
    fn init(n int)
        super.init(n)
    public fn equals(_other Base) bool
        return true
    public fn hash() int
        return 42

struct Box
    b Base
"#;

fn with_overridden_equality(program: &str) -> String {
    format!("{OVERRIDDEN_EQUALITY}\n{program}")
}

#[test]
fn a_struct_compares_a_field_held_at_a_base_by_the_instances_equals() {
    assert_runs_with_output(
        &with_overridden_equality(
            r#"
fn main()
    let same = Box(b: Same(1)) == Box(b: Same(2))
    let base = Box(b: Base(1)) == Box(b: Base(2))
    let mixed = Box(b: Same(1)) == Box(b: Base(1))
    println(f"{same} {base} {mixed}")
"#,
        ),
        "true false false",
    );
}

#[test]
fn a_struct_hashes_a_field_held_at_a_base_by_the_instances_hash() {
    assert_runs_with_output(
        &with_overridden_equality(
            r#"
fn main()
    let s = Set<Box>()
    s.add(Box(b: Same(1)))
    s.add(Box(b: Same(2)))
    s.add(Box(b: Base(1)))
    s.add(Box(b: Base(2)))
    println(f"{s.length()}")
"#,
        ),
        "3",
    );
}
