// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A trait a class implements is implemented by every class that extends it.
//!
//! A trait method taking `Self` as a parameter (`compare`, `equals`) is
//! answered by the body the subclass inherits: that body accepts any instance
//! of the base, which a subclass instance is. A trait method returning `Self`
//! (`clone`) is not: the inherited body builds the base, so each concrete
//! subclass declares its own.

use super::utils::*;

const COMPARABLE_MEASURE: &str = r#"
use system.collections.list

class Measure implements Comparable
    value int

    fn init(value int)
        self.value = value

    public fn compare(other Self) int
        return self.value - other.value
"#;

const EQUATABLE_MEASURE: &str = r#"
use system.ops

class Measure implements Equatable
    value int

    fn init(value int)
        self.value = value

    public fn equals(other Self) bool
        return self.value % 10 == other.value % 10
    public fn hash() int
        return (self.value % 10).hash()
"#;

const CLONEABLE_MEASURE: &str = r#"
use system.collections.list

class Measure implements Cloneable
    value int

    fn init(value int)
        self.value = value

    public fn clone() Self
        return Measure(self.value)
"#;

fn program(base: &str, rest: &str) -> String {
    format!("{base}\n{rest}")
}

#[test]
fn test_subclass_orders_through_the_compare_its_base_implements() {
    assert_runs_with_output(
        &program(
            COMPARABLE_MEASURE,
            r#"
class Length extends Measure
    fn init(value int)
        super.init(value)

fn main()
    let a = Length(1)
    let b = Length(2)
    println(f"{a < b} {a <= b} {a > b} {a >= b}")
"#,
        ),
        "true true false false",
    );
}

#[test]
fn test_subclass_restating_comparable_its_base_implements_is_refused() {
    assert_compiler_error(
        &program(
            COMPARABLE_MEASURE,
            r#"
class Length extends Measure implements Comparable
    fn init(value int)
        super.init(value)

fn main()
    println(f"{Length(5) < Length(2)}")
"#,
        ),
        "'Length' names 'Comparable', which 'Measure' already implements",
    );
}

#[test]
fn test_grandchild_orders_through_a_compare_two_classes_up() {
    assert_runs_with_output(
        &program(
            COMPARABLE_MEASURE,
            r#"
class Length extends Measure
    fn init(value int)
        super.init(value)

class Span extends Length
    fn init(value int)
        super.init(value)

fn main()
    let a = Span(7)
    let b = Span(3)
    println(f"{a < b} {a > b}")
"#,
        ),
        "false true",
    );
}

/// A hierarchy has one order: the class implementing `Comparable` writes the
/// `compare` every class below it orders through.
#[test]
fn test_subclass_overriding_compare_is_refused() {
    assert_compiler_error(
        &program(
            COMPARABLE_MEASURE,
            r#"
class Reversed extends Measure
    fn init(value int)
        super.init(value)

    public fn compare(other Measure) int
        return other.value - self.value

fn main()
    let a = Reversed(1)
    let b = Reversed(2)
    println(f"{a < b} {a > b}")
"#,
        ),
        "MER_TYP_106",
    );
}

#[test]
fn test_sorting_a_list_of_subclass_uses_the_inherited_compare() {
    assert_runs_with_output(
        &program(
            COMPARABLE_MEASURE,
            r#"
class Length extends Measure
    fn init(value int)
        super.init(value)

fn main()
    var l = List<Length>()
    l.push(Length(20))
    l.push(Length(10))
    l.push(Length(30))
    l.sort()
    println(f"{l[0].value},{l[1].value},{l[2].value}")
"#,
        ),
        "10,20,30",
    );
}

#[test]
fn test_subclass_compares_equal_through_the_equals_its_base_implements() {
    // `equals` looks only at the last digit, so a structural comparison of
    // the fields would answer differently for 3 and 13.
    assert_runs_with_output(
        &program(
            EQUATABLE_MEASURE,
            r#"
class Length extends Measure
    fn init(value int)
        super.init(value)

fn main()
    let a = Length(3)
    let b = Length(13)
    let c = Length(4)
    println(f"{a == b} {a != b} {a == c}")
"#,
        ),
        "true false false",
    );
}

#[test]
fn test_subclass_declaring_its_own_clone_copies_its_own_fields() {
    assert_runs_with_output(
        &program(
            CLONEABLE_MEASURE,
            r#"
class Length extends Measure
    unit String

    fn init(value int, unit String)
        super.init(value)
        self.unit = unit

    public fn clone() Self
        return Length(self.value, self.unit)

fn main()
    var l = List<Length>()
    l.push(Length(1, "cm"))
    let copies = l.clone()
    let single = Length(2, "mm").clone()
    println(f"{copies[0].value}{copies[0].unit} {single.value}{single.unit}")
"#,
        ),
        "1cm 2mm",
    );
}

#[test]
fn test_subclass_inheriting_clone_without_its_own_is_refused() {
    assert_compiler_error(
        &program(
            CLONEABLE_MEASURE,
            r#"
class Length extends Measure
    unit String

    fn init(value int, unit String)
        super.init(value)
        self.unit = unit

fn main()
    var l = List<Length>()
    l.push(Length(1, "cm"))
    let copies = l.clone()
    println(copies[0].unit)
"#,
        ),
        "Class 'Length' must declare its own 'clone'",
    );
}

#[test]
fn test_subclass_restating_cloneable_its_base_implements_is_refused() {
    assert_compiler_error(
        &program(
            CLONEABLE_MEASURE,
            r#"
class Length extends Measure implements Cloneable
    fn init(value int)
        super.init(value)

fn main()
    println(f"{Length(1).value}")
"#,
        ),
        "'Length' names 'Cloneable', which 'Measure' already implements",
    );
}

#[test]
fn test_abstract_subclass_declaring_clone_abstract_leaves_it_to_its_descendants() {
    assert_runs_with_output(
        &program(
            CLONEABLE_MEASURE,
            r#"
abstract class Scaled extends Measure
    fn init(value int)
        super.init(value)

    public abstract fn clone() Self

class Length extends Scaled
    fn init(value int)
        super.init(value)

    public fn clone() Self
        return Length(self.value + 100)

fn main()
    var l = List<Length>()
    l.push(Length(1))
    let copies = l.clone()
    println(f"{Length(1).clone().value} {copies[0].value}")
"#,
        ),
        "101 101",
    );
}

#[test]
fn test_abstract_subclass_inheriting_clone_without_declaring_it_is_refused() {
    assert_compiler_error(
        &program(
            CLONEABLE_MEASURE,
            r#"
abstract class Scaled extends Measure
    fn init(value int)
        super.init(value)

class Length extends Scaled
    fn init(value int)
        super.init(value)

    public fn clone() Self
        return Length(self.value)

fn main()
    println(f"{Length(1).value}")
"#,
        ),
        "Class 'Scaled' must declare its own 'clone'",
    );
}

#[test]
fn test_concrete_descendant_of_an_abstract_clone_must_implement_it() {
    assert_compiler_error(
        &program(
            CLONEABLE_MEASURE,
            r#"
abstract class Scaled extends Measure
    fn init(value int)
        super.init(value)

    public abstract fn clone() Self

class Length extends Scaled
    fn init(value int)
        super.init(value)

fn main()
    println(f"{Length(1).value}")
"#,
        ),
        "Class 'Length' must implement abstract method 'clone'",
    );
}

#[test]
fn test_override_narrowing_a_self_parameter_to_the_subclass_is_refused() {
    // A call through the base type may hand the override any `Measure`, so an
    // override typed over the subclass would read fields a `Measure` lacks.
    assert_compiler_error(
        &program(
            COMPARABLE_MEASURE,
            r#"
class Reversed extends Measure
    fn init(value int)
        super.init(value)

    public fn compare(other Self) int
        return other.value - self.value

fn main()
    println(f"{Reversed(1) < Reversed(2)}")
"#,
        ),
        "Method 'compare' has incompatible parameter type for 'other'",
    );
}

#[test]
fn test_set_of_subclass_matches_elements_through_the_inherited_equals() {
    assert_runs_with_output(
        &program(
            EQUATABLE_MEASURE,
            r#"
use system.collections.set

class Length extends Measure
    fn init(value int)
        super.init(value)

fn main()
    var s = Set<Length>()
    s.add(Length(3))
    s.add(Length(13))
    println(f"{s.length()} {s.contains(Length(23))}")
"#,
        ),
        "1 true",
    );
}

const ADDABLE_MONEY: &str = r#"
use system.ops

class Money implements Addable
    cents int

    fn init(cents int)
        self.cents = cents

    public fn concat(other Self) Self
        return Money(self.cents + other.cents)
"#;

#[test]
fn test_subclass_inheriting_concat_without_its_own_is_refused() {
    assert_compiler_error(
        &program(
            ADDABLE_MONEY,
            r#"
class Euro extends Money
    fn init(cents int)
        super.init(cents)

fn main()
    println(f"{(Euro(1) + Euro(2)).cents}")
"#,
        ),
        "Class 'Euro' must declare its own 'concat'",
    );
}

#[test]
fn test_subclass_override_returning_itself_adds_through_its_own_concat() {
    // The override accepts every `Money` its base does and narrows only the
    // return, so `+` on two `Euro` values yields a `Euro` with its own field.
    assert_runs_with_output(
        &program(
            ADDABLE_MONEY,
            r#"
class Euro extends Money
    tag String

    fn init(cents int, tag String)
        super.init(cents)
        self.tag = tag

    public fn concat(other Money) Self
        return Euro(self.cents + other.cents, self.tag)

fn main()
    let e = Euro(1, "eur") + Euro(2, "x")
    println(f"{e.cents} {e.tag}")
"#,
        ),
        "3 eur",
    );
}

const ABSTRACT_SIZED_BASE: &str = r#"
trait Sized
    fn size() int

abstract class Base implements Sized
    fn twice() int
        return self.size() * 2
"#;

#[test]
fn test_abstract_class_leaves_a_trait_method_to_its_concrete_subclass() {
    // The abstract class gives `size` no body; its own `twice` and a receiver
    // typed as the abstract class both reach the subclass's body.
    assert_runs_with_output(
        &program(
            ABSTRACT_SIZED_BASE,
            r#"
class Box extends Base
    fn size() int
        return 4

fn report(b Base) int
    return b.size()

fn main()
    let b = Box()
    println(f"{report(b)} {b.twice()}")
"#,
        ),
        "4 8",
    );
}

#[test]
fn test_trait_method_left_open_two_abstract_classes_up_reaches_the_concrete_body() {
    assert_runs_with_output(
        &program(
            ABSTRACT_SIZED_BASE,
            r#"
abstract class Middle extends Base
    fn thrice() int
        return self.size() * 3

class Leaf extends Middle
    fn size() int
        return 5

fn total(s Sized, b Base, m Middle) int
    return s.size() + b.size() + m.size() + b.twice() + m.thrice()

fn main()
    let leaf = Leaf()
    println(f"{total(leaf, leaf, leaf)}")
"#,
        ),
        "40",
    );
}

#[test]
fn test_subclass_converts_to_the_parent_of_a_trait_its_abstract_base_implements() {
    // `Base implements Q` and `Q extends P`, so a `Leaf` is a `P` as well as a
    // `Q`, and `p` reaches the body `Leaf` gives it.
    assert_runs_with_output(
        r#"
trait P
    fn p() int

trait Q extends P
    fn q() int

abstract class Base implements Q
    fn q() int
        return 2

class Leaf extends Base
    fn p() int
        return 1

fn main()
    let x P = Leaf()
    let y Q = Leaf()
    println(f"{x.p()} {y.q()} {y.p()}")
"#,
        "1 2 1",
    );
}

#[test]
fn test_concrete_subclass_without_the_trait_method_its_abstract_base_left_open_is_refused() {
    assert_compiler_error(
        &program(
            ABSTRACT_SIZED_BASE,
            r#"
class Box extends Base
    fn other() int
        return 1

fn main()
    println(f"{Box().twice()}")
"#,
        ),
        "Class 'Box' must implement method 'size' from trait 'Sized'",
    );
}

#[test]
fn test_subclass_method_mismatching_a_trait_its_abstract_base_implements_is_refused() {
    assert_compiler_error(
        &program(
            ABSTRACT_SIZED_BASE,
            r#"
class Box extends Base
    fn size() String
        return "x"

fn main()
    println(f"{Box().twice()}")
"#,
        ),
        "Method 'size' in class 'Box' does not match trait 'Sized' signature",
    );
}

#[test]
fn test_subclass_method_mismatching_a_generic_trait_at_its_base_arguments_is_refused() {
    // `Base<int>` pins the trait's `T` to `int`, so the subclass owes `get() int`.
    assert_compiler_error(
        r#"
trait Holder<T>
    fn get() T

abstract class Base<T> implements Holder<T>
    fn show() String
        return "s"

class IntBox extends Base<int>
    fn get() String
        return "no"

fn main()
    println(IntBox().show())
"#,
        "expected fn get() -> int",
    );
}

#[test]
fn test_generic_abstract_base_body_runs_at_the_arguments_its_subclass_extends_it_at() {
    // `fetch` is declared on `Base<T>` and compiled into each subclass. Under
    // `extends Base<int>` and `extends Base<String>` its `T` is `int` and
    // `String`: the copy holds a counted `String` as one, and the MIR it is
    // lowered to names no parameter left unbound.
    assert_runs_with_output(
        r#"
trait Holder<T>
    fn get() T

abstract class Base<T> implements Holder<T>
    abstract fn label() T

    fn fetch() T
        return self.get()

    fn named() T
        return self.label()

class IntBox extends Base<int>
    fn get() int
        return 7
    fn label() int
        return 1

class StrBox extends Base<String>
    fn get() String
        return "s"
    fn label() String
        return "L"

fn main()
    let h Holder<int> = IntBox()
    let b Base<String> = StrBox()
    println(f"{IntBox().fetch()} {h.get()} {b.fetch()} {StrBox().named()} {IntBox().named()}")
"#,
        "7 7 s L 1",
    );
}

#[test]
fn test_subclass_owes_an_open_trait_method_at_the_collection_its_clause_passes() {
    let source = |returns: &str, body: &str| {
        format!(
            r#"
use system.collections.list

trait Holder<T>
    fn get() T

abstract class Base<T> implements Holder<[T]>
    fn show() String
        return "s"

class Box<Size> extends Base<Array<int, Size>>
    fn get() {returns}
        return {body}

fn main()
    println(f"{{Box<2>().get().length()}} {{Box<2>().show()}}")
"#
        )
    };
    assert_runs_with_output(
        &source("[Array<int, Size>]", "List<Array<int, Size>>()"),
        "0 s",
    );
    assert_compiler_error(
        &source("Array<int, Size>", "[1, 2]"),
        "expected fn get() -> List(Array(int, Size))",
    );
}

#[test]
fn test_a_class_owes_a_parent_trait_method_at_what_the_child_trait_passes_it() {
    let source = |signature: &str, body: &str| {
        format!(
            r#"
use system.collections.list

trait Op<V>
    fn run(a V) V

trait Big<W> extends Op<[W]>
    fn more(a W) W

class Bag<Size> implements Big<Array<int, Size>>
    var n int
    fn more(a Array<int, Size>) Array<int, Size>
        return a
    {signature}
        return {body}

fn main()
    let b = Bag<2>(1)
    println(f"{{b.run(List([[1, 2]])).length()}} {{b.more([3, 4])[1]}}")
"#
        )
    };
    assert_runs_with_output(
        &source("fn run(a [Array<int, Size>]) [Array<int, Size>]", "a"),
        "1 4",
    );
    assert_compiler_error(
        &source("fn run(a Array<int, Size>) Array<int, Size>", "a"),
        "expected fn run(a: List(Array(int, Size))) -> List(Array(int, Size))",
    );
}
