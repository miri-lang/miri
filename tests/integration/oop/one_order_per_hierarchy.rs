// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A class hierarchy has one order.
//!
//! The class that implements `Comparable` writes `compare` once, and every
//! class below it orders through that body: a subclass declaring its own
//! `compare` is refused. An order that varies by class is written in the base
//! over a method the subclasses override, called on both values, so `x < y`,
//! `x.compare(y)`, a sort, `min`, `max` and a search all follow one order,
//! symmetric by construction.

use super::utils::*;

/// The order written once in the base, over a `key()` each class overrides.
const KEYED: &str = r#"
use system.io
use system.collections.list

class A implements Comparable
    var n int
    fn init(n int)
        self.n = n
    public fn key() int
        return self.n
    public fn kind() String
        return "A"
    public fn compare(other A) int
        return self.key() - other.key()

class B extends A
    fn init(n int)
        super.init(n)
    public fn key() int
        return 0 - self.n
    public fn kind() String
        return "B"
"#;

fn keyed(rest: &str) -> String {
    format!("{KEYED}\n{rest}")
}

#[test]
fn test_a_subclass_overriding_compare_is_refused() {
    let code = r#"
use system.io

class A implements Comparable
    var n int
    fn init(n int)
        self.n = n
    public fn compare(other A) int
        println("A.compare")
        return self.n - other.n

class B extends A
    fn init(n int)
        super.init(n)
    public fn compare(that A) int
        println("B.compare")
        return that.n - self.n

fn main()
    let x A = B(1)
    let y A = A(2)
    println(f"{x < y}")
    println(f"{x.compare(y)}")
"#;
    let diagnostic = assert_only_refusal(
        "MER_TYP_106",
        code,
        "fn compare(that A)",
        "'B' declares its own 'compare', but 'A' implements Comparable: a class hierarchy \
         has one order, written once in 'A'",
    );
    assert_eq!(
        diagnostic.help.as_deref(),
        Some(
            "remove 'compare' from 'B' and write the order once in 'A': to order values of \
             'B' differently, have the 'compare' of 'A' call a method 'B' overrides on both \
             values, as in `return self.key() - other.key()`"
        )
    );
}

#[test]
fn test_a_grandchild_overriding_the_compare_of_its_grandparent_is_refused() {
    let code = keyed(
        r#"
class C extends B
    fn init(n int)
        super.init(n)
    public fn compare(that A) int
        return 0

fn main()
    println(f"{C(1) < C(2)}")
"#,
    );
    let diagnostic = assert_refused_at(&code, "MER_TYP_106", "fn compare(that A)");
    assert!(
        diagnostic
            .message
            .starts_with("'C' declares its own 'compare', but 'A' implements"),
        "names the class implementing Comparable: {diagnostic:#?}"
    );
}

#[test]
fn test_a_subclass_of_a_class_implementing_a_trait_that_extends_comparable_is_refused() {
    let code = r#"
use system.io

class Day implements Steppable
    var n int
    fn init(n int)
        self.n = n
    public fn compare(other Day) int
        return self.n - other.n
    public fn successor() Day
        return Day(self.n + 1)

class Night extends Day
    fn init(n int)
        super.init(n)
    public fn compare(that Day) int
        return that.n - self.n

fn main()
    println(f"{Night(1) < Night(2)}")
"#;
    assert_refused_at(code, "MER_TYP_106", "fn compare(that Day)");
}

/// Two sibling classes each writing `compare` under one base would give the
/// hierarchy two orders, so `x < y` and `y < x` could both hold.
#[test]
fn test_subclasses_writing_compare_under_an_abstract_comparable_base_are_refused() {
    let code = r#"
use system.io

abstract class Shape implements Comparable
    var size int
    fn init(size int)
        self.size = size

class Square extends Shape
    fn init(size int)
        super.init(size)
    public fn compare(other Shape) int
        return self.size - other.size

fn main()
    println(f"{Square(1) < Square(2)}")
"#;
    assert_refused_at(code, "MER_TYP_106", "fn compare(other Shape)");
}

#[test]
fn test_the_operator_and_compare_agree_on_an_order_written_once_over_a_virtual_key() {
    assert_runs_with_output(
        &keyed(
            r#"
fn main()
    let x A = B(1)
    let y A = A(2)
    println(f"{x < y} {x.compare(y)} {y < x} {y.compare(x)} {x <= y} {x > y} {x >= y}")
"#,
        ),
        "true -3 false 3 true false false",
    );
}

#[test]
fn test_a_sort_min_max_and_search_follow_the_one_order() {
    assert_runs_with_output(
        &keyed(
            r#"
fn search<T implements Comparable>(xs [T], x T) int
    var low = 0
    var high = xs.length()
    while low < high
        let mid = (low + high) / 2
        if xs[mid] < x
            low = mid + 1
        else
            high = mid
    return low

fn main()
    var xs = List<A>()
    xs.push(A(2))
    xs.push(B(1))
    xs.push(A(-5))
    xs.push(B(3))
    xs.sort()
    for v in xs
        print(f"{v.kind()}{v.n} ")
    println("")
    match xs.min()
        Some(v): println(f"min {v.kind()}{v.n}")
        None: println("none")
    match xs.max()
        Some(v): println(f"max {v.kind()}{v.n}")
        None: println("none")
    println(f"at {search(xs, B(1))}")
"#,
        ),
        "A-5 B3 B1 A2 \nmin A-5\nmax A2\nat 2",
    );
}

/// A class naming `Comparable` may replace a `compare` its base declares
/// without implementing it: the order starts there, and a value held at it,
/// of any class below it, orders through that body, as a written call does.
#[test]
fn test_a_class_implementing_comparable_may_replace_a_compare_its_base_declares() {
    assert_runs_with_output(
        r#"
use system.io
use system.collections.list

class Base
    var n int
    fn init(n int)
        self.n = n
    public fn compare(other Base) int
        return self.n - other.n

class Ranked extends Base implements Comparable
    fn init(n int)
        super.init(n)
    public fn compare(other Base) int
        return other.n - self.n

class Leaf extends Ranked
    fn init(n int)
        super.init(n)

fn main()
    let x Ranked = Leaf(1)
    let y Ranked = Ranked(2)
    println(f"{x < y} {x.compare(y)} {y < x}")
    var xs = List<Ranked>()
    xs.push(Leaf(1))
    xs.push(Ranked(3))
    xs.push(Leaf(2))
    xs.sort()
    println(f"{xs[0].n}{xs[1].n}{xs[2].n}")
"#,
        "false 1 true\n321",
    );
}

/// `<` on values held at a base calls the base's `compare`, which a sorted
/// container lends both elements to, so a `compare` keeping its parameter is
/// refused though only the operator calls it.
#[test]
fn test_a_compare_keeping_its_parameter_is_refused_when_only_the_operator_calls_it() {
    assert_compiler_error(
        r#"
use system.io

struct Shelf
    slot A?

class A implements Comparable
    var n int
    fn init(n int)
        self.n = n
    fn drop(self)
        println(f"dropped {self.n}")
    public fn compare(other A) int
        let _kept = Shelf(slot: Some(other))
        return 0

class B extends A
    fn init(n int)
        super.init(n)

fn main()
    let x A = B(1)
    let y A = A(2)
    println(f"{x < y}")
"#,
        "MER_OWN_006",
    );
}
