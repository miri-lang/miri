// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! `==` on a class is declared or refused: a class compares through the
//! `equals` it writes or inherits, or through the one `implements Equatable`
//! generates when it writes none, which compares every field. A class with no
//! `equals` at all is refused wherever equality is used.

use super::utils::*;
use crate::utils::miri_check;

#[test]
fn test_implements_equatable_generates_an_equals_comparing_every_field() {
    assert_runs_with_output(
        r#"
class Point implements Equatable
    var x int
    var label String
    fn init(x int, label String)
        self.x = x
        self.label = label

fn main()
    println(f"{Point(1, 'a') == Point(1, 'a')}")
    println(f"{Point(1, 'a') == Point(2, 'a')}")
    println(f"{Point(1, 'a') == Point(1, 'b')}")
    println(f"{Point(1, 'a') != Point(1, 'b')}")
    println(f"{Point(3, 'c').equals(Point(3, 'c'))}")
"#,
        "true\nfalse\nfalse\ntrue\ntrue",
    );
}

#[test]
fn test_a_generated_equals_answers_inside_collections_and_assertions() {
    assert_runs_with_output(
        r#"
use system.testing

class Point implements Equatable
    var x int
    fn init(x int)
        self.x = x

fn main()
    println(f"{[Point(1)] == [Point(1)]}")
    println(f"{[Point(1)] == [Point(2)]}")
    println(f"{Point(2) in [Point(1), Point(2)]}")
    println(f"{[Point(1), Point(2)].contains(Point(3))}")
    let held Point? = Some(Point(4))
    println(f"{held == Some(Point(4))}")
    println(f"{(Point(5), 1) == (Point(5), 1)}")
    assert_eq(Point(6), Point(6))
    assert_ne(Point(6), Point(7))
    println("asserted")
"#,
        "true\nfalse\ntrue\nfalse\ntrue\ntrue\nasserted",
    );
}

#[test]
fn test_a_generated_equals_includes_inherited_fields() {
    assert_runs_with_output(
        r#"
class Named
    var name String
    fn init(name String)
        self.name = name

class Tagged extends Named implements Equatable
    var tag int
    fn init(name String, tag int)
        super.init(name)
        self.tag = tag

fn main()
    println(f"{Tagged('a', 1) == Tagged('a', 1)}")
    println(f"{Tagged('a', 1) == Tagged('b', 1)}")
    println(f"{Tagged('a', 1) == Tagged('a', 2)}")
"#,
        "true\nfalse\nfalse",
    );
}

#[test]
fn test_a_class_with_no_fields_generates_an_equals_that_is_always_true() {
    assert_runs_with_output(
        r#"
class Unit implements Equatable

fn main()
    println(f"{Unit() == Unit()}")
"#,
        "true",
    );
}

#[test]
fn test_a_class_holding_itself_through_an_optional_compares_the_whole_chain() {
    assert_runs_with_output(
        r#"
class Node implements Equatable
    var value int
    var next Node?
    fn init(value int, next Node?)
        self.value = value
        self.next = next

fn main()
    let a = Node(1, Some(Node(2, None)))
    let b = Node(1, Some(Node(2, None)))
    let c = Node(1, Some(Node(3, None)))
    let d = Node(1, None)
    println(f"{a == b}")
    println(f"{a == c}")
    println(f"{a == d}")
"#,
        "true\nfalse\nfalse",
    );
}

#[test]
fn test_a_class_holding_another_generated_class_compares_it_by_content() {
    assert_runs_with_output(
        r#"
use system.collections.list

class Inner implements Equatable
    var n int
    fn init(n int)
        self.n = n

class Outer implements Equatable
    var inner Inner
    var items [Inner]
    fn init(n int)
        self.inner = Inner(n)
        self.items = List([Inner(n), Inner(n + 1)])

fn main()
    println(f"{Outer(1) == Outer(1)}")
    println(f"{Outer(1) == Outer(2)}")
"#,
        "true\nfalse",
    );
}

#[test]
fn test_a_generic_class_generates_an_equals_at_each_instantiation() {
    assert_runs_with_output(
        r#"
use system.collections.list

class Box<T> implements Equatable
    var value T
    fn init(value T)
        self.value = value

fn main()
    println(f"{Box<int>(1) == Box<int>(1)}")
    println(f"{Box<String>('a') == Box<String>('b')}")
    println(f"{Box<[int]>(List([1, 2])) == Box<[int]>(List([1, 2]))}")
"#,
        "true\nfalse\ntrue",
    );
}

#[test]
fn test_implements_hashable_generates_a_hash_beside_a_generated_equals() {
    assert_runs_with_output(
        r#"
use system.collections.map

class Point implements Equatable, Hashable
    var x int
    var y int
    fn init(x int, y int)
        self.x = x
        self.y = y

fn main()
    let points = {Point(1, 2), Point(1, 2), Point(2, 1)}
    println(f"{points.length()}")
    println(f"{points.contains(Point(2, 1))}")
    var names = Map<Point, String>()
    names[Point(1, 2)] = "first"
    names[Point(1, 2)] = "again"
    println(f"{names.length()} {names[Point(1, 2)]}")
    println(f"{Point(1, 2).hash() == Point(1, 2).hash()}")
"#,
        "2\ntrue\n1 again\ntrue",
    );
}

const BARE_POINT: &str = r#"
use system.collections.list
use system.collections.set
use system.collections.map
use system.testing

class Point
    var x int
    fn init(x int)
        self.x = x
"#;

/// The program `BARE_POINT` declares, with `main` running `body`.
fn with_bare_point(body: &str) -> String {
    format!("{BARE_POINT}\nfn main()\n{body}\n")
}

/// Asserts `body` is refused for comparing a `Point`, which has no `equals`,
/// with the repair that gives it one, and never as an internal error or in
/// words about object identity.
fn assert_refused_for_lacking_equality(body: &str) {
    let program = with_bare_point(body);
    let output = miri_check(&program).output();
    assert!(
        output.contains("MER_TYP_101") && output.contains("'Point' has no equality"),
        "{body}\n{output}"
    );
    assert!(output.contains("implements Equatable"), "{output}");
    assert!(
        !output.contains("MER_CG_008") && !output.contains("identity"),
        "{output}"
    );
}

#[test]
fn test_equality_on_a_class_without_equals_is_refused() {
    assert_refused_for_lacking_equality("    println(f\"{Point(1) == Point(1)}\")");
    assert_refused_for_lacking_equality("    println(f\"{Point(1) != Point(1)}\")");
}

#[test]
fn test_assertions_on_a_class_without_equals_are_refused_at_check_time() {
    assert_refused_for_lacking_equality("    assert_eq(Point(1), Point(1))");
    assert_refused_for_lacking_equality("    assert_ne(Point(1), Point(2))");
}

#[test]
fn test_membership_of_a_class_without_equals_is_refused() {
    assert_refused_for_lacking_equality("    println(f\"{Point(1) in [Point(1)]}\")");
    assert_refused_for_lacking_equality(
        "    let points = List([Point(1)])\n    println(f\"{points.contains(Point(1))}\")",
    );
}

#[test]
fn test_a_class_without_equals_is_refused_as_a_set_element_or_map_key() {
    assert_refused_for_lacking_equality("    let points = {Point(1), Point(1)}");
    assert_refused_for_lacking_equality("    let points = Set<Point>()");
    assert_refused_for_lacking_equality(
        "    var names = Map<Point, int>()\n    names[Point(1)] = 1",
    );
}

#[test]
fn test_an_aggregate_holding_a_class_without_equals_is_refused() {
    assert_refused_for_lacking_equality("    println(f\"{[Point(1)] == [Point(1)]}\")");
    assert_refused_for_lacking_equality("    println(f\"{(Point(1), 1) == (Point(1), 1)}\")");
    assert_refused_for_lacking_equality(
        "    let a Point? = Some(Point(1))\n    println(f\"{a == Some(Point(1))}\")",
    );
    let program = format!(
        "{BARE_POINT}\nstruct Pair\n    p Point\n\nenum Held\n    One(Point)\n\nfn main()\n    \
         println(f\"{{Pair(Point(1)) == Pair(Point(1))}}\")\n    \
         println(f\"{{Held.One(Point(1)) == Held.One(Point(1))}}\")\n"
    );
    let output = miri_check(&program).output();
    assert_eq!(
        output.matches("'Point' has no equality").count(),
        2,
        "{output}"
    );
}

#[test]
fn test_an_optional_class_without_equals_compares_with_none_by_presence() {
    // Comparing with a written `None` asks only whether a payload is there,
    // so it runs no `equals` and needs none.
    assert_runs_with_output(
        r#"
use system.io

class Node
    var value int
    var next Node?

fn main()
    let tail = Node(value: 2, next: None)
    let head = Node(value: 1, next: Some(tail))
    let missing Node? = None
    println(f"{head.next == None} {head.next != None} {tail.next == None} {missing == None}")
"#,
        "false true true true",
    );
}

#[test]
fn test_a_generic_struct_holding_a_class_without_equals_is_refused() {
    let program = format!(
        "{BARE_POINT}\nstruct Head<T>\n    value T\n    pile int\n\n\
         fn main()\n    println(f\"{{Head(Point(1), 0) == Head(Point(1), 0)}}\")\n    \
         let heads = List([Head(Point(1), 0)])\n    println(f\"{{heads == heads}}\")\n"
    );
    let output = miri_check(&program).output();
    assert_eq!(
        output.matches("'Point' has no equality").count(),
        2,
        "{output}"
    );
    assert!(!output.contains("MER_CG_008"), "{output}");
}

#[test]
fn test_a_list_of_a_generic_struct_holding_a_class_without_equals_runs_when_never_compared() {
    assert_runs_with_output(
        r#"
use system.io
use system.collections.list

struct Head<T>
    value T
    pile int

class Record
    key int

class Heap<T>
    private var heads [Head<T>]
    fn init()
        self.heads = List<Head<T>>()
    public fn push(head Head<T>)
        self.heads.push(head)
    public fn size() int
        self.heads.length()

fn main()
    var heap = Heap<Record>()
    heap.push(Head(Record(1), 0))
    heap.push(Head(Record(2), 1))
    println(f"{heap.size()}")
"#,
        "2\n",
    );
}

#[test]
fn test_a_generic_body_comparing_its_parameter_refuses_a_class_without_equals() {
    let program = format!(
        "{BARE_POINT}\nfn same<T>(a T, b T) bool\n    return a == b\n\nfn main()\n    \
         println(f\"{{same(1, 1)}}\")\n    println(f\"{{same(Point(1), Point(1))}}\")\n"
    );
    let output = miri_check(&program).output();
    assert!(output.contains("'Point' has no equality"), "{output}");
    assert!(output.contains("same(Point(1), Point(1))"), "{output}");
    assert!(
        output.contains("MER_TYP_101") && output.contains("implements Equatable"),
        "{output}"
    );
    assert_eq!(output.matches("error[").count(), 1, "{output}");
}

#[test]
fn test_the_assertion_repro_on_an_iterable_class_without_equals_is_refused() {
    let output = miri_check(
        r#"
use system.ops
use system.testing

class Digits implements Iterable<int>
    public fn iterator() Iterator<int>
        return DigitsIterator(2)

class DigitsIterator implements Iterator<int>
    var left int
    fn init(left int)
        self.left = left
    public fn next() int?
        if self.left <= 0: return None
        self.left -= 1
        return Some(self.left + 1)

fn main()
    assert_ne(Digits(), Digits())
"#,
    )
    .output();
    assert!(
        output.contains("MER_TYP_101") && output.contains("'Digits' has no equality"),
        "{output}"
    );
    assert!(!output.contains("MER_CG_008"), "{output}");
}

#[test]
fn test_a_generated_equals_refuses_a_field_it_cannot_compare_naming_it() {
    let output = miri_check(
        r#"
class Handler implements Equatable
    var id int
    var run fn() int
    fn init(id int, run fn() int)
        self.id = id
        self.run = run

fn main()
    let h = Handler(1, fn() int: 1)
"#,
    )
    .output();
    assert!(output.contains("MER_TYP_101"), "{output}");
    assert!(output.contains("its field 'run'"), "{output}");
    assert!(
        output.contains("public fn equals(other Self) bool"),
        "{output}"
    );
}

#[test]
fn test_extending_a_class_whose_equals_is_generated_is_refused() {
    let output = miri_check(
        r#"
class Shape implements Equatable
    var n int
    fn init(n int)
        self.n = n

class Circle extends Shape
    var r int
    fn init(n int, r int)
        super.init(n)
        self.r = r

fn main()
    let c = Circle(1, 2)
"#,
    )
    .output();
    assert!(output.contains("MER_TYP_101"), "{output}");
    assert!(
        output.contains("'Circle' extends 'Shape', whose `equals` is generated"),
        "{output}"
    );
}

#[test]
fn test_a_written_equals_with_hashable_still_writes_its_hash() {
    let output = miri_check(
        r#"
class Point implements Equatable, Hashable
    var x int
    var label String
    fn init(x int, label String)
        self.x = x
        self.label = label
    public fn equals(other Self) bool
        return self.x == other.x

fn main()
    let p = Point(1, "a")
"#,
    )
    .output();
    assert!(output.contains("MER_TYP_079"), "{output}");
    assert!(output.contains("public fn hash() int"), "{output}");
}

#[test]
fn test_a_generated_equals_without_hashable_is_refused_as_a_set_element() {
    let output = miri_check(
        r#"
use system.collections.set

class Point implements Equatable
    var x int
    fn init(x int)
        self.x = x

fn main()
    let points = {Point(1)}
"#,
    )
    .output();
    assert!(output.contains("MER_TYP_079"), "{output}");
    assert!(output.contains("add 'Hashable'"), "{output}");
}

#[test]
fn test_a_trait_value_whose_trait_has_no_equals_is_refused() {
    let output = miri_check(
        r#"
trait Shape
    fn area() int

class Square implements Shape
    var side int
    fn init(side int)
        self.side = side
    fn area() int: self.side * self.side

fn main()
    let a Shape = Square(1)
    let b Shape = Square(1)
    println(f"{a == b}")
"#,
    )
    .output();
    assert!(
        output.contains("MER_TYP_101") && output.contains("'Shape' has no equality"),
        "{output}"
    );
}
