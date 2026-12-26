// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A class names a trait once in its whole lineage.
//!
//! A trait an ancestor class implements, by naming it or a trait that extends
//! it, is implemented by every class below it. Naming it again in a subclass's
//! `implements` clause is refused, and so is naming it at other type
//! arguments. A subclass may still name any trait no ancestor implements.

use super::utils::*;

const SHAPES: &str = r#"
use system.io

trait Shape
    fn area() int

trait Solid extends Shape
    fn volume() int

class Base implements Shape
    var w int
    fn init(w int)
        self.w = w
    public fn area() int
        return self.w
"#;

fn program(rest: &str) -> String {
    format!("{SHAPES}\n{rest}")
}

#[test]
fn test_a_subclass_naming_a_trait_its_base_implements_is_refused() {
    let code = program(
        r#"
class Child extends Base implements Shape
    var h int
    fn init(w int, h int)
        super.init(w)
        self.h = h

fn main()
    println(f"{Child(2, 3).area()}")
"#,
    );
    let diagnostic = assert_only_refusal(
        "MER_TYP_102",
        &code,
        "class Child",
        "'Child' names 'Shape', which 'Base' already implements",
    );
    assert_eq!(
        diagnostic.help.as_deref(),
        Some(
            "remove 'Shape' from the implements clause of 'Child'; \
             'Child' implements it through 'Base'"
        )
    );
}

#[test]
fn test_a_grandchild_naming_a_trait_its_grandparent_implements_is_refused() {
    let code = program(
        r#"
class Mid extends Base
    fn init(w int)
        super.init(w)

class Leaf extends Mid implements Shape
    fn init(w int)
        super.init(w)

fn main()
    println(f"{Leaf(4).area()}")
"#,
    );
    assert_only_refusal(
        "MER_TYP_102",
        &code,
        "class Leaf",
        "'Leaf' names 'Shape', which 'Base' already implements",
    );
}

#[test]
fn test_a_subclass_naming_a_trait_its_base_implements_through_another_is_refused() {
    let code = r#"
use system.io

trait Shape
    fn area() int

trait Solid extends Shape
    fn volume() int

class Cube implements Solid
    var w int
    fn init(w int)
        self.w = w
    public fn area() int
        return 6 * self.w * self.w
    public fn volume() int
        return self.w * self.w * self.w

class Dice extends Cube implements Shape
    fn init(w int)
        super.init(w)

fn main()
    println(f"{Dice(1).area()}")
"#;
    let diagnostic = assert_only_refusal(
        "MER_TYP_102",
        code,
        "class Dice",
        "'Dice' names 'Shape', which 'Cube' already implements through 'Solid'",
    );
    assert_eq!(
        diagnostic.help.as_deref(),
        Some(
            "remove 'Shape' from the implements clause of 'Dice'; \
             'Dice' implements it through 'Cube'"
        )
    );
}

#[test]
fn test_a_subclass_naming_a_trait_its_base_implements_at_other_arguments_is_refused() {
    let code = r#"
use system.io

trait Conv<T>
    fn conv() T

class Base implements Conv<int>
    var w int
    fn init(w int)
        self.w = w
    public fn conv() int
        return self.w

class Child extends Base implements Conv<String>
    fn init(w int)
        super.init(w)

fn main()
    println(f"{Child(2).conv()}")
"#;
    let diagnostic = assert_only_refusal(
        "MER_TYP_102",
        code,
        "class Child",
        "'Child' names 'Conv<String>', but 'Base' already implements 'Conv<int>'",
    );
    assert_eq!(
        diagnostic.help.as_deref(),
        Some(
            "a class implements a trait once, at the type arguments its ancestor chose; \
             remove 'Conv<String>' from the implements clause of 'Child'"
        )
    );
}

#[test]
fn test_a_generic_subclass_naming_its_generic_base_trait_at_the_same_arguments_is_refused() {
    let code = r#"
use system.io

trait Conv<T>
    fn conv() T

class Base<T> implements Conv<T>
    var v T
    fn init(v T)
        self.v = v
    public fn conv() T
        return self.v

class Child<T> extends Base<T> implements Conv<T>
    fn init(v T)
        super.init(v)

fn main()
    println(f"{Child<int>(2).conv()}")
"#;
    assert_only_refusal(
        "MER_TYP_102",
        code,
        "class Child",
        "'Child' names 'Conv<T>', which 'Base' already implements",
    );
}

#[test]
fn test_a_subclass_naming_equatable_under_a_base_that_writes_equals_is_refused() {
    let code = r#"
use system.io

class Named implements Equatable
    var name String
    fn init(name String)
        self.name = name
    public fn equals(other Self) bool
        return self.name == other.name

class Tagged extends Named implements Equatable
    var tag int
    fn init(name String, tag int)
        super.init(name)
        self.tag = tag

fn main()
    println(f"{Tagged('a', 1) == Tagged('a', 2)}")
"#;
    assert_only_refusal(
        "MER_TYP_102",
        code,
        "class Tagged",
        "'Tagged' names 'Equatable', which 'Named' already implements",
    );
}

#[test]
fn test_a_subclass_naming_a_trait_no_ancestor_implements_runs() {
    assert_runs_with_output(
        &program(
            r#"
trait Labelled
    fn label() String

class Child extends Base implements Labelled
    fn init(w int)
        super.init(w)
    public fn label() String
        return f"child {self.area()}"

fn main()
    println(Child(5).label())
"#,
        ),
        "child 5",
    );
}

#[test]
fn test_a_class_naming_a_trait_beside_one_that_extends_it_runs() {
    assert_runs_with_output(
        &program(
            r#"
class Cube implements Solid, Shape
    var w int
    fn init(w int)
        self.w = w
    public fn area() int
        return 6 * self.w * self.w
    public fn volume() int
        return self.w * self.w * self.w

fn main()
    println(f"{Cube(2).area()} {Cube(2).volume()}")
"#,
        ),
        "24 8",
    );
}

#[test]
fn test_a_subclass_naming_a_trait_that_extends_one_its_base_implements_runs() {
    assert_runs_with_output(
        &program(
            r#"
class Block extends Base implements Solid
    var d int
    fn init(w int, d int)
        super.init(w)
        self.d = d
    public fn volume() int
        return self.area() * self.d

fn main()
    println(f"{Block(3, 4).volume()}")
"#,
        ),
        "12",
    );
}

const CONV_BASE: &str = r#"
use system.io
use system.collections.list

trait Conv<T>
    fn conv() T

class Base<T> implements Conv<T>
    var v T
    public fn conv() T
        return self.v
"#;

#[test]
fn test_a_subclass_naming_its_base_trait_at_the_collection_its_clause_passes_is_refused() {
    let code = format!(
        "{CONV_BASE}
class Kid<U> extends Base<[U]> implements Conv<[U]>

fn main()
    println(f\"{{Kid<int>(List([1])).conv().length()}}\")
"
    );
    assert_only_refusal(
        "MER_TYP_102",
        &code,
        "class Kid",
        "'Kid' names 'Conv<List(U)>', which 'Base' already implements",
    );
    let code = format!(
        "{CONV_BASE}
class Kid<U> extends Base<[U]> implements Conv<U>

fn main()
    println(f\"{{Kid<int>(List([1])).conv().length()}}\")
"
    );
    assert_only_refusal(
        "MER_TYP_102",
        &code,
        "class Kid",
        "'Kid' names 'Conv<U>', but 'Base' already implements 'Conv<List(U)>'",
    );
}

#[test]
fn test_a_subclass_naming_its_base_trait_at_a_value_parameter_argument_is_refused() {
    let code = format!(
        "{CONV_BASE}
class Large<Size> extends Base<Array<int, Size>> implements Conv<Array<int, Size>>

fn main()
    println(f\"{{Large<2>([1, 2]).conv().length()}}\")
"
    );
    assert_only_refusal(
        "MER_TYP_102",
        &code,
        "class Large",
        "'Large' names 'Conv<Array(int, Size)>', which 'Base' already implements",
    );
    let code = format!(
        "{CONV_BASE}
class Large<Size> extends Base<Array<int, Size>> implements Conv<int>

fn main()
    println(f\"{{Large<2>([1, 2]).conv().length()}}\")
"
    );
    assert_only_refusal(
        "MER_TYP_102",
        &code,
        "class Large",
        "'Large' names 'Conv<int>', but 'Base' already implements 'Conv<Array(int, Size)>'",
    );
}

#[test]
fn test_a_grandchild_naming_the_trait_at_the_arguments_both_clauses_pass_is_refused() {
    let code = format!(
        "{CONV_BASE}
class Mid<U> extends Base<[U]>

class Leaf extends Mid<String> implements Conv<[String]>

fn main()
    println(f\"{{Leaf(List(['a'])).conv().length()}}\")
"
    );
    assert_only_refusal(
        "MER_TYP_102",
        &code,
        "class Leaf",
        "'Leaf' names 'Conv<List(String)>', which 'Base' already implements",
    );
}
