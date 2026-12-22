// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! `==` on a class that other classes extend compares the two runtime classes
//! first: instances of different classes are unequal, and two of one class
//! compare through that class's own `equals`. A subclass of a class whose
//! `equals` is generated gets its own generated copy, comparing every field,
//! inherited ones included; a subclass of a class that writes `equals`
//! inherits the written one. `x.equals(y)` answers what `x == y` answers.

use super::utils::*;
use crate::utils::miri_check;

const GENERATED: &str = r#"
class Named implements Equatable
    var name String
    fn init(name String)
        self.name = name

class Tagged extends Named
    var tag int
    fn init(name String, tag int)
        super.init(name)
        self.tag = tag
"#;

const WRITTEN: &str = r#"
class Named
    var name String
    fn init(name String)
        self.name = name
    public fn equals(other Named) bool
        return self.name == other.name

class Tagged extends Named
    var tag int
    fn init(name String, tag int)
        super.init(name)
        self.tag = tag
"#;

/// A subclass narrowing `equals` to its own class, spelled `Self`, over a
/// base writing its `equals` and `hash`.
pub(super) const NARROWED_TO_SELF: &str = r#"
class Named
    var name String
    fn init(name String)
        self.name = name
    public fn equals(other Named) bool
        return self.name == other.name
    public fn hash() int
        return self.name.hash()

class Tagged extends Named
    var tag int
    fn init(name String, tag int)
        super.init(name)
        self.tag = tag
    public fn equals(other Self) bool
        return super.equals(other) and self.tag == other.tag
    public fn hash() int
        return hash_combine(super.hash(), self.tag.hash())
"#;

/// The same subclass spelling its own class by name.
pub(super) const NARROWED_TO_ITS_NAME: &str = r#"
class Named
    var name String
    fn init(name String)
        self.name = name
    public fn equals(other Named) bool
        return self.name == other.name
    public fn hash() int
        return self.name.hash()

class Tagged extends Named
    var tag int
    fn init(name String, tag int)
        super.init(name)
        self.tag = tag
    public fn equals(other Tagged) bool
        return super.equals(other) and self.tag == other.tag
    public fn hash() int
        return hash_combine(super.hash(), self.tag.hash())
"#;

/// A subclass narrowing `equals` over a base whose `equals` and `hash` are
/// generated, composing the generated pair through `super`.
pub(super) const NARROWED_OVER_GENERATED: &str = r#"
class Named implements Equatable, Hashable
    var name String
    fn init(name String)
        self.name = name

class Tagged extends Named
    var tag int
    fn init(name String, tag int)
        super.init(name)
        self.tag = tag
    public fn equals(other Self) bool
        return super.equals(other) and self.tag == other.tag
    public fn hash() int
        return hash_combine(super.hash(), self.tag.hash())
"#;

const NARROWED_EQUALITY: &str = r#"
fn main()
    println(f"{Tagged('a', 1) == Tagged('a', 2)},{Tagged('a', 1) == Tagged('a', 1)},{Tagged('a', 1) != Tagged('a', 2)}")
    let n Named = Named("a")
    let t Named = Tagged("a", 1)
    let u Named = Tagged("a", 1)
    let v Named = Tagged("a", 2)
    println(f"{n == t},{t == n},{t == u},{t == v},{t.equals(u)},{t.equals(n)},{n.equals(t)}")
    println(f"{Tagged('a', 1).equals(Tagged('a', 1))},{Tagged('a', 1).equals(Tagged('b', 1))}")
"#;

const NARROWED_EQUALITY_OUTPUT: &str =
    "false,true,true\nfalse,false,true,false,true,false,false\ntrue,false";

fn program(classes: &str, main: &str) -> String {
    format!("{classes}\n{main}")
}

#[test]
fn test_a_subclass_equals_taking_self_compares_its_own_instances_and_no_other_class() {
    assert_runs_with_output(
        &program(NARROWED_TO_SELF, NARROWED_EQUALITY),
        NARROWED_EQUALITY_OUTPUT,
    );
}

#[test]
fn test_a_subclass_equals_taking_its_own_class_by_name_compares_like_self() {
    assert_runs_with_output(
        &program(NARROWED_TO_ITS_NAME, NARROWED_EQUALITY),
        NARROWED_EQUALITY_OUTPUT,
    );
}

#[test]
fn test_a_subclass_equals_taking_self_composes_a_generated_base_equals() {
    assert_runs_with_output(
        &program(NARROWED_OVER_GENERATED, NARROWED_EQUALITY),
        NARROWED_EQUALITY_OUTPUT,
    );
}

#[test]
fn test_a_generic_function_comparing_its_parameter_runs_a_narrowed_equals_by_class() {
    assert_runs_with_output(
        &program(
            NARROWED_OVER_GENERATED,
            r#"
fn same<T extends Equatable>(a T, b T) bool
    return a == b

fn main()
    let n Named = Named("a")
    let t Named = Tagged("a", 1)
    let u Named = Tagged("a", 1)
    println(f"{same(n, t)},{same(t, n)},{same(t, u)},{same(Tagged('a', 1), Tagged('a', 2))}")
"#,
        ),
        "false,false,true,false",
    );
}

#[test]
fn test_a_subclass_writing_equals_without_hash_is_refused_naming_hash() {
    let output = miri_check(
        r#"
class Named
    var name String
    fn init(name String)
        self.name = name
    public fn equals(other Named) bool
        return self.name == other.name
    public fn hash() int
        return self.name.hash()

class Tagged extends Named
    var tag int
    fn init(name String, tag int)
        super.init(name)
        self.tag = tag
    public fn equals(other Self) bool
        return super.equals(other) and self.tag == other.tag

fn main()
    println(f"{Tagged('a', 1) == Tagged('a', 2)}")
"#,
    )
    .output();
    assert!(output.contains("MER_TYP_079"), "{output}");
    assert!(
        output.contains("write 'public fn hash() int' on 'Tagged'"),
        "{output}"
    );
}

#[test]
fn test_a_subclass_writing_hash_without_equals_is_refused_naming_equals() {
    let output = miri_check(
        r#"
class Named
    var name String
    fn init(name String)
        self.name = name
    public fn equals(other Named) bool
        return self.name == other.name
    public fn hash() int
        return self.name.hash()

class Tagged extends Named
    var tag int
    fn init(name String, tag int)
        super.init(name)
        self.tag = tag
    public fn hash() int
        return hash_combine(super.hash(), self.tag.hash())

fn main()
    println(f"{Tagged('a', 1) == Tagged('a', 2)}")
"#,
    )
    .output();
    assert!(output.contains("MER_TYP_079"), "{output}");
    assert!(
        output.contains("write 'public fn equals(other Self) bool' on 'Tagged'"),
        "{output}"
    );
}

#[test]
fn test_a_subclass_of_a_generated_pair_writing_one_half_is_refused_naming_the_other() {
    let classes = |member: &str| {
        format!(
            r#"
class Named implements Equatable, Hashable
    var name String
    fn init(name String)
        self.name = name

class Tagged extends Named
    var tag int
    fn init(name String, tag int)
        super.init(name)
        self.tag = tag
{member}

fn main()
    println(f"{{Tagged('a', 1) == Tagged('a', 2)}}")
"#
        )
    };
    let equals_only = miri_check(&classes(
        "    public fn equals(other Self) bool\n        return super.equals(other) and self.tag == other.tag",
    ))
    .output();
    assert!(equals_only.contains("MER_TYP_079"), "{equals_only}");
    assert!(
        equals_only.contains("write 'public fn hash() int' on 'Tagged'"),
        "{equals_only}"
    );
    let hash_only = miri_check(&classes(
        "    public fn hash() int\n        return hash_combine(super.hash(), self.tag.hash())",
    ))
    .output();
    assert!(hash_only.contains("MER_TYP_079"), "{hash_only}");
    assert!(
        hash_only.contains("write 'public fn equals(other Self) bool' on 'Tagged'"),
        "{hash_only}"
    );
}

#[test]
fn test_a_subclass_narrowing_a_parameter_of_another_method_is_refused() {
    assert_compiler_error(
        r#"
class Base
    var v int
    fn init(v int)
        self.v = v
    public fn combine(other Base) int
        return self.v + other.v

class Sub extends Base
    var w int
    fn init(v int, w int)
        super.init(v)
        self.w = w
    public fn combine(other Self) int
        return self.w + other.w

fn main()
    println(f"{Sub(1, 2).combine(Sub(3, 4))}")
"#,
        "Method 'combine' has incompatible parameter type for 'other' (position 1): expected Base, got Sub",
    );
}

#[test]
fn test_a_subclass_equals_taking_an_unrelated_class_is_refused() {
    assert_compiler_error(
        r#"
class Other
    var v int
    fn init(v int)
        self.v = v

class Named
    var name String
    fn init(name String)
        self.name = name
    public fn equals(other Named) bool
        return self.name == other.name
    public fn hash() int
        return self.name.hash()

class Tagged extends Named
    fn init(name String)
        super.init(name)
    public fn equals(other Other) bool
        return true
    public fn hash() int
        return 0

fn main()
    println(f"{Tagged('a') == Tagged('b')}")
"#,
        "Method 'equals' has incompatible parameter type for 'other' (position 1): expected Named, got Other",
    );
}

#[test]
fn test_a_sub_subclass_narrowing_equals_again_compares_by_its_own_class() {
    assert_runs_with_output(
        &program(
            NARROWED_TO_SELF,
            r#"
class Marked extends Tagged
    var mark bool
    fn init(name String, tag int, mark bool)
        super.init(name, tag)
        self.mark = mark
    public fn equals(other Self) bool
        return super.equals(other) and self.mark == other.mark
    public fn hash() int
        return hash_combine(super.hash(), self.mark.hash())

fn main()
    let a Named = Marked("a", 1, true)
    let b Named = Marked("a", 1, false)
    let c Named = Marked("a", 1, true)
    let d Named = Tagged("a", 1)
    println(f"{a == b},{a == c},{a == d},{d == a}")
    let e Tagged = Marked("a", 1, true)
    let f Tagged = Tagged("a", 1)
    let g Tagged = Marked("a", 1, true)
    println(f"{e == f},{f == e},{e.equals(g)}")
"#,
        ),
        "false,true,false,false\nfalse,false,true",
    );
}

#[test]
fn test_equal_subclass_instances_compare_every_field_through_a_generated_equals() {
    assert_runs_with_output(
        &program(
            GENERATED,
            r#"
fn main()
    println(f"{Tagged('a', 1) == Tagged('a', 2)}")
    println(f"{Tagged('a', 1) == Tagged('a', 1)}")
    println(f"{Tagged('a', 1) != Tagged('a', 2)}")
    println(f"{Tagged('a', 1) != Tagged('a', 1)}")
    println(f"{Tagged('a', 1) == Tagged('b', 1)}")
"#,
        ),
        "false\ntrue\ntrue\nfalse\nfalse",
    );
}

#[test]
fn test_equality_held_at_the_base_is_unequal_across_runtime_classes() {
    assert_runs_with_output(
        &program(
            GENERATED,
            r#"
fn main()
    let x Named = Tagged("a", 1)
    let y Named = Named("a")
    println(f"{x == y}")
    println(f"{y == x}")
    println(f"{x != y}")
    println(f"{y != x}")
    println(f"{y == Named('a')}")
"#,
        ),
        "false\nfalse\ntrue\ntrue\ntrue",
    );
}

#[test]
fn test_equality_held_at_the_base_runs_the_subclass_generated_equals() {
    assert_runs_with_output(
        &program(
            GENERATED,
            r#"
fn main()
    let a Named = Tagged("a", 1)
    let b Named = Tagged("a", 1)
    let c Named = Tagged("a", 2)
    println(f"{a == b}")
    println(f"{a == c}")
    println(f"{a != c}")
"#,
        ),
        "true\nfalse\ntrue",
    );
}

#[test]
fn test_a_written_equals_call_answers_what_equality_answers_across_classes() {
    assert_runs_with_output(
        &program(
            GENERATED,
            r#"
fn main()
    let x Named = Tagged("a", 1)
    let y Named = Named("a")
    let b Named = Tagged("a", 1)
    let c Named = Tagged("a", 2)
    println(f"{x.equals(y)}")
    println(f"{y.equals(x)}")
    println(f"{x.equals(b)}")
    println(f"{x.equals(c)}")
    println(f"{Tagged('a', 1).equals(Tagged('a', 1))}")
    println(f"{Tagged('a', 1).equals(Tagged('a', 2))}")
"#,
        ),
        "false\nfalse\ntrue\nfalse\ntrue\nfalse",
    );
}

#[test]
fn test_a_subclass_inherits_a_written_equals_and_is_unequal_to_its_base() {
    assert_runs_with_output(
        &program(
            WRITTEN,
            r#"
fn main()
    println(f"{Tagged('x', 1) == Tagged('x', 2)}")
    println(f"{Tagged('x', 1) == Tagged('y', 1)}")
    let n Named = Named("x")
    let t Named = Tagged("x", 1)
    println(f"{n == t}")
    println(f"{t == n}")
    println(f"{n != t}")
    println(f"{n.equals(t)}")
    println(f"{n == Named('x')}")
"#,
        ),
        "true\nfalse\nfalse\nfalse\ntrue\nfalse\ntrue",
    );
}

#[test]
fn test_equality_across_three_generations_compares_runtime_classes_then_fields() {
    assert_runs_with_output(
        r#"
class A implements Equatable
    var a int
    fn init(a int)
        self.a = a

class B extends A
    var b int
    fn init(a int, b int)
        super.init(a)
        self.b = b

class C extends B
    var c int
    fn init(a int, b int, c int)
        super.init(a, b)
        self.c = c

fn main()
    let a A = A(1)
    let b A = B(1, 2)
    let c A = C(1, 2, 3)
    println(f"{a == b},{b == a},{a == c},{c == a},{b == c},{c == b}")
    let c2 A = C(1, 2, 3)
    let c3 A = C(1, 2, 4)
    let b2 A = B(1, 3)
    println(f"{c == c2},{c == c3},{b == b2},{b == B(1, 2)},{a == A(1)}")
    println(f"{C(1, 2, 3) == C(1, 2, 3)},{C(1, 2, 3) == C(9, 2, 3)}")
"#,
        "false,false,false,false,false,false\ntrue,false,false,true,true\ntrue,false",
    );
}

#[test]
fn test_equality_nested_in_tuples_optionals_and_fields_compares_runtime_classes() {
    assert_runs_with_output(
        &program(
            GENERATED,
            r#"
class Holder implements Equatable
    var item Named
    fn init(item Named)
        self.item = item

fn main()
    let x Named = Tagged("a", 1)
    let y Named = Named("a")
    let z Named = Tagged("a", 1)
    println(f"{(x, 1) == (y, 1)},{(x, 1) == (z, 1)}")
    let ox Named? = Some(x)
    let oy Named? = Some(y)
    let oz Named? = Some(z)
    println(f"{ox == oy},{ox == oz},{ox != oy}")
    println(f"{Holder(x) == Holder(y)},{Holder(x) == Holder(z)}")
"#,
        ),
        "false,true\nfalse,true,true\nfalse,true",
    );
}

#[test]
fn test_a_super_equals_call_runs_the_base_body_without_a_class_check() {
    assert_runs_with_output(
        r#"
class Named
    var name String
    fn init(name String)
        self.name = name
    public fn equals(other Named) bool
        return self.name == other.name

class Tagged extends Named
    var tag int
    fn init(name String, tag int)
        super.init(name)
        self.tag = tag
    public fn equals(other Named) bool
        return super.equals(other)

fn main()
    let x Named = Tagged("a", 1)
    let y Named = Named("a")
    let z Named = Tagged("a", 2)
    println(f"{x == y},{y == x},{x == z},{x.equals(z)},{x.equals(y)}")
"#,
        "false,false,true,true,false",
    );
}

#[test]
fn test_a_generic_subclass_generates_an_equals_comparing_the_fields_it_adds() {
    assert_runs_with_output(
        r#"
class Box<T> implements Equatable
    var v T
    fn init(v T)
        self.v = v

class Sub<T> extends Box<T>
    var w int
    fn init(v T, w int)
        super.init(v)
        self.w = w

class Pinned extends Box<int>
    var w int
    fn init(v int, w int)
        super.init(v)
        self.w = w

fn main()
    println(f"{Sub<String>('a', 1) == Sub<String>('a', 2)},{Sub<String>('a', 1) == Sub<String>('a', 1)}")
    let a Box<String> = Sub<String>("a", 1)
    let b Box<String> = Box<String>("a")
    let c Box<String> = Sub<String>("a", 1)
    let d Box<String> = Sub<String>("a", 2)
    println(f"{a == b},{b == a},{a == c},{a == d},{a.equals(d)}")
    let p Box<int> = Pinned(1, 2)
    let q Box<int> = Pinned(1, 3)
    println(f"{p == q},{p == Box<int>(1)},{Pinned(1, 2) == Pinned(1, 2)}")
"#,
        "false,true\nfalse,false,true,false,false\nfalse,false,true",
    );
}

const GENERIC_NARROWED: &str = r#"
use system.collections.set

class Box<T> implements Equatable, Hashable
    var v T
    fn init(v T)
        self.v = v

class Sub<T> extends Box<T>
    var w int
    fn init(v T, w int)
        super.init(v)
        self.w = w
    public fn equals(other PARAMETER) bool
        return super.equals(other) and self.w == other.w
    public fn hash() int
        return hash_combine(super.hash(), self.w.hash())
"#;

#[test]
fn test_a_generic_subclass_equals_taking_self_compares_by_class_then_fields() {
    assert_runs_with_output(
        &program(
            &GENERIC_NARROWED.replace("PARAMETER", "Self"),
            r#"
fn main()
    let a Box<String> = Sub<String>("a", 1)
    let b Box<String> = Sub<String>("a", 1)
    let c Box<String> = Sub<String>("a", 2)
    let d Box<String> = Box<String>("a")
    println(f"{a == b},{a == c},{a == d},{d == a}")
    var boxes = Set<Box<String>>()
    boxes.add(a)
    boxes.add(b)
    boxes.add(c)
    boxes.add(d)
    var subs = Set<Sub<String>>()
    subs.add(Sub<String>("x", 1))
    subs.add(Sub<String>("x", 1))
    println(f"{boxes.length()},{subs.length()}")
"#,
        ),
        "true,false,false,false\n3,1",
    );
}

#[test]
fn test_a_generic_subclass_equals_taking_another_instantiation_of_itself_is_refused() {
    assert_compiler_error(
        &program(
            &GENERIC_NARROWED.replace("PARAMETER", "Sub<int>"),
            r#"
fn main()
    println(f"{Sub<int>(1, 1) == Sub<int>(1, 2)}")
"#,
        ),
        "Method 'equals' has incompatible parameter type for 'other' (position 1): expected Box<T>, got Sub<int>",
    );
}

/// A chain whose middle class overrides `equals` over the root's type.
const ROOT_TYPED_MIDDLE: &str = r#"
class Root
    var a int
    fn init(a int)
        self.a = a
    public fn equals(other Root) bool
        return self.a == other.a
    public fn hash() int
        return self.a

class Mid extends Root
    fn init(a int)
        super.init(a)
    public fn equals(other Root) bool
        return self.a == other.a
    public fn hash() int
        return self.a
"#;

#[test]
fn test_a_subclass_equals_taking_self_over_a_parent_taking_a_further_ancestor() {
    assert_runs_with_output(
        &program(
            ROOT_TYPED_MIDDLE,
            r#"
class Sub extends Mid
    var b int
    fn init(a int, b int)
        super.init(a)
        self.b = b
    public fn equals(other Self) bool
        return super.equals(other) and self.b == other.b
    public fn hash() int
        return hash_combine(super.hash(), self.b.hash())

fn main()
    let x Root = Sub(1, 2)
    let y Root = Sub(1, 2)
    let z Root = Sub(1, 3)
    let m Root = Mid(1)
    println(f"{x == y},{x == z},{x == m},{m == x},{Sub(1, 2) == Sub(1, 2)}")
"#,
        ),
        "true,false,false,false,true",
    );
}

#[test]
fn test_a_subclass_equals_taking_an_ancestor_its_parent_does_not_take_is_refused() {
    assert_compiler_error(
        &program(
            ROOT_TYPED_MIDDLE,
            r#"
class Sub extends Mid
    var b int
    fn init(a int, b int)
        super.init(a)
        self.b = b
    public fn equals(other Mid) bool
        return self.a == other.a
    public fn hash() int
        return self.a

fn main()
    println(f"{Sub(1, 2) == Sub(1, 2)}")
"#,
        ),
        "Method 'equals' has incompatible parameter type for 'other' (position 1): expected Root, got Mid",
    );
}

/// A base writing `equals` and `hash` with two subclasses inheriting both.
const INHERITED_BY_TWO: &str = r#"
class A
    var n int
    fn init(n int)
        self.n = n
    public fn equals(other A) bool
        return self.n == other.n
    public fn hash() int
        return self.n

class C extends A
    fn init(n int)
        super.init(n)

class D extends A
    fn init(n int)
        super.init(n)
"#;

#[test]
fn test_a_leaf_inheriting_a_written_equals_is_unequal_to_a_sibling_held_at_the_base() {
    assert_runs_with_output(
        &program(
            INHERITED_BY_TWO,
            r#"
fn main()
    let c = C(1)
    let d A = D(1)
    let e A = C(1)
    println(f"{c.equals(d)},{d.equals(c)},{d == c},{d != c}")
    println(f"{c.equals(e)},{e.equals(c)},{e == c}")
"#,
        ),
        "false,false,false,true\ntrue,true,true",
    );
}

#[test]
fn test_a_leaf_equals_given_its_base_held_value_compares_runtime_classes_both_ways() {
    assert_runs_with_output(
        &program(
            WRITTEN,
            r#"
fn main()
    let t Tagged = Tagged("a", 1)
    let n Named = Named("a")
    println(f"{t.equals(n)},{n.equals(t)}")
    let u Named = Tagged("a", 1)
    println(f"{t.equals(u)},{u.equals(t)},{t.equals(Tagged('a', 1))}")
"#,
        ),
        "false,false\ntrue,true,true",
    );
}

#[test]
fn test_a_leaf_overriding_equals_over_the_base_type_is_unequal_to_a_base_instance() {
    assert_runs_with_output(
        &program(
            r#"
class Named
    var name String
    fn init(name String)
        self.name = name
    public fn equals(other Named) bool
        return self.name == other.name

class Sized extends Named
    fn init(name String)
        super.init(name)
    public fn equals(other Named) bool
        return self.name.length() == other.name.length()
"#,
            r#"
fn main()
    let s Sized = Sized("ab")
    let n Named = Named("zz")
    let m Named = Named("ab")
    let z Named = Sized("zz")
    println(f"{s.equals(n)},{n.equals(s)},{s.equals(m)},{m.equals(s)}")
    println(f"{s.equals(z)},{z.equals(s)},{z == s}")
"#,
        ),
        "false,false,false,false\ntrue,true,true",
    );
}

#[test]
fn test_a_bounded_generic_calling_equals_at_a_leaf_compares_runtime_classes() {
    assert_runs_with_output(
        &program(
            r#"
class Named
    var name String
    fn init(name String)
        self.name = name
    public fn equals(other Named) bool
        return self.name == other.name
    public fn hash() int
        return self.name.hash()

class Tagged extends Named
    var tag int
    var label String
    fn init(name String, tag int)
        super.init(name)
        self.tag = tag
        self.label = "lbl"
    public fn equals(other Self) bool
        return super.equals(other) and self.tag == other.tag and self.label == other.label
    public fn hash() int
        return super.hash()
"#,
            r#"
fn eq<T extends Named>(a T, b Named) bool
    return a.equals(b)

fn main()
    println(f"{eq(Tagged('a', 1), Named('a'))},{eq(Tagged('a', 1), Tagged('a', 1))}")
    println(f"{eq(Tagged('a', 1), Tagged('a', 2))},{eq(Named('a'), Tagged('a', 1))},{eq(Named('a'), Named('a'))}")
"#,
        ),
        "false,true\nfalse,false,true",
    );
}

#[test]
fn test_an_equals_call_answers_what_equality_answers_for_every_pair_of_holders() {
    assert_runs_with_output(
        &program(
            WRITTEN,
            r#"
fn agree(left bool, right bool) String
    return "y" if left == right else "n"

fn equal_at_base(left Named, right Named) bool
    return left == right

fn main()
    let t = Tagged("a", 1)
    let n = Named("a")
    let bt Named = Tagged("a", 1)
    let bn Named = Named("a")
    let bv Named = Tagged("a", 2)
    var row = ""
    row = row + agree(t.equals(bt), equal_at_base(t, bt)) + agree(bt.equals(t), bt == t)
    row = row + agree(t.equals(bn), equal_at_base(t, bn)) + agree(bn.equals(t), bn == t)
    row = row + agree(n.equals(bt), equal_at_base(n, bt)) + agree(bt.equals(n), bt == n)
    row = row + agree(bt.equals(bv), bt == bv) + agree(n.equals(bn), equal_at_base(n, bn))
    println(row)
    println(f"{t.equals(bt)},{t.equals(bn)},{n.equals(bt)},{bt.equals(bv)},{n.equals(bn)}")
"#,
        ),
        "yyyyyyyy\ntrue,false,false,true,true",
    );
}

#[test]
fn test_an_abstract_base_implementing_equatable_compares_its_concrete_subclasses() {
    assert_runs_with_output(
        &program(
            r#"
use system.collections.set

abstract class Shape implements Equatable, Hashable
    var id int
    fn init(id int)
        self.id = id
    abstract fn area() int

class Circle extends Shape
    var r int
    fn init(id int, r int)
        super.init(id)
        self.r = r
    fn area() int
        return 3 * self.r * self.r

class Square extends Shape
    var side int
    fn init(id int, side int)
        super.init(id)
        self.side = side
    fn area() int
        return self.side * self.side
"#,
            r#"
fn main()
    let a Shape = Circle(1, 2)
    let b Shape = Square(1, 2)
    let c Shape = Circle(1, 2)
    let d Shape = Circle(1, 3)
    println(f"{a == b},{a == c},{a != b},{a == d},{a.equals(c)},{b.equals(a)}")
    var shapes = Set<Shape>()
    shapes.add(a)
    shapes.add(b)
    shapes.add(c)
    shapes.add(d)
    println(f"{shapes.length()},{shapes.contains(Square(1, 2))},{shapes.contains(Square(2, 2))}")
"#,
        ),
        "false,true,true,false,true,false\n3,true,false",
    );
}

#[test]
fn test_an_abstract_class_implementing_equatable_compiles_with_only_a_subclass_built() {
    assert_runs_with_output(
        &program(
            r#"
abstract class Shape implements Equatable
    var id int
    fn init(id int)
        self.id = id

class Circle extends Shape
    var r int
    fn init(id int, r int)
        super.init(id)
        self.r = r
"#,
            r#"
fn main()
    let a = Circle(1, 2)
    println(f"{a.r}")
"#,
        ),
        "2",
    );
}

/// A chain whose middle class narrows `equals` to itself over a root taking
/// the root.
const NARROWED_MIDDLE: &str = r#"
class Named
    var name String
    fn init(name String)
        self.name = name
    public fn equals(other Named) bool
        return self.name == other.name
    public fn hash() int
        return self.name.hash()

class Tagged extends Named
    fn init(name String)
        super.init(name)
    public fn equals(other Self) bool
        return super.equals(other)
    public fn hash() int
        return 0
"#;

#[test]
fn test_an_override_taking_what_its_nearest_ancestor_takes_is_a_plain_override() {
    assert_runs_with_output(
        &program(
            NARROWED_MIDDLE,
            r#"
class Leaf extends Tagged
    fn init(name String)
        super.init(name)
    public fn equals(other Tagged) bool
        return self.name.length() == other.name.length()
    public fn hash() int
        return 0

fn main()
    let a Named = Leaf("a")
    let b Named = Leaf("b")
    let t Named = Tagged("a")
    println(f"{a == a},{a == b},{a == t},{t == a}")
"#,
        ),
        "true,true,false,false",
    );
}

#[test]
fn test_an_override_widening_its_nearest_ancestors_parameter_is_refused_naming_it() {
    assert_compiler_error(
        &program(
            NARROWED_MIDDLE,
            r#"
class Leaf extends Tagged
    fn init(name String)
        super.init(name)
    public fn equals(other Named) bool
        return true
    public fn hash() int
        return 0

fn main()
    println(f"{Leaf('a') == Leaf('a')}")
"#,
        ),
        "Method 'equals' has incompatible parameter type for 'other' (position 1): expected Tagged, got Named",
    );
}

#[test]
fn test_a_subclass_equals_taking_a_sibling_class_is_refused() {
    assert_compiler_error(
        &program(
            r#"
class A
    var n int
    fn init(n int)
        self.n = n
    public fn equals(other A) bool
        return self.n == other.n
    public fn hash() int
        return self.n

class B extends A
    fn init(n int)
        super.init(n)

class C extends A
    fn init(n int)
        super.init(n)
    public fn equals(other B) bool
        return self.n == other.n
    public fn hash() int
        return self.n
"#,
            r#"
fn main()
    println(f"{C(1) == C(1)}")
"#,
        ),
        "Method 'equals' has incompatible parameter type for 'other' (position 1): expected A, got B",
    );
}

#[test]
fn test_instantiations_of_a_generic_subclass_held_at_its_base_are_distinct_classes() {
    assert_runs_with_output(
        r#"
use system.collections.set

class Base implements Equatable, Hashable
    var id int
    fn init(id int)
        self.id = id

class G<T> extends Base
    var value T
    fn init(id int, value T)
        super.init(id)
        self.value = value

fn main()
    let a Base = G<int>(1, 5)
    let b Base = G<String>(1, "5")
    let c Base = G<int>(1, 5)
    let d Base = G<float>(1, 5.0)
    let e Base = G<int>(1, 6)
    println(f"{a == b},{a == c},{a == d},{b == d},{a == e},{a != b}")
    var all = Set<Base>()
    all.add(a)
    all.add(b)
    all.add(c)
    all.add(d)
    println(f"{all.length()},{all.contains(G<String>(1, '5'))},{all.contains(G<String>(1, '6'))}")
"#,
        "false,true,false,false,false,true\n3,true,false",
    );
}

#[test]
fn test_assert_ne_passes_for_equal_fields_of_different_runtime_classes() {
    assert_runs_with_output(
        &program(
            GENERATED,
            r#"
use system.testing

fn main()
    let n Named = Named("a")
    let t Named = Tagged("a", 1)
    assert_ne(n, t)
    assert_eq(t, Tagged("a", 1))
    println("ok")
"#,
        ),
        "ok",
    );
}

#[test]
fn test_assert_eq_fails_for_equal_fields_of_different_runtime_classes() {
    assert_runtime_error(
        &program(
            GENERATED,
            r#"
use system.testing

fn main()
    let n Named = Named("a")
    let t Named = Tagged("a", 1)
    assert_eq(n, t, "held at the base")
"#,
        ),
        "assertion failed",
    );
}

#[test]
fn test_a_resource_subclass_compared_at_its_base_is_released_once_each() {
    assert_heap_guard_output(
        r#"
class Named
    var name String
    fn init(name String)
        self.name = name
    public fn equals(other Named) bool
        return self.name == other.name

class Guarded extends Named
    var tag int
    fn init(name String, tag int)
        super.init(name)
        self.tag = tag
    fn drop(self)
        println(f"drop {self.tag}")

fn main()
    let n Named = Named("a")
    let g Named = Guarded("a", 1)
    let h Named = Guarded("a", 2)
    println(f"{n == g},{g == h},{g != n},{g.equals(n)}")
"#,
        "false,true,true,false\ndrop 2\ndrop 1",
    );
}

#[test]
fn test_instances_of_one_generic_class_built_in_generic_bodies_compare_by_instantiation() {
    assert_runs_with_output(
        r#"
use system.collections.list

class Base implements Equatable
    var v int
    fn init(v int)
        self.v = v

class Box<T> extends Base
    var w int
    fn init(v int, w int)
        super.init(v)
        self.w = w

fn made<T>(v int) Base
    return Box<T>(v, 2)

fn maker<T>() fn() Base
    return fn() Base: Box<T>(1, 2)

class Maker<T>
    var n int
    fn init(n int)
        self.n = n
    fn make() Base
        return Box<T>(self.n, 2)

fn main()
    let a = made<int>(1)
    let b Base = Box<int>(1, 2)
    let c = made<String>(1)
    let d = Maker<int>(1).make()
    let e = Maker<String>(1).make()
    println(f"{a == b},{a == c},{b == c},{d == b},{d == e},{a == d},{c == e}")
    let int_box = maker<int>()
    let string_box = maker<String>()
    let f = int_box()
    let g = string_box()
    let h Base = Box<List<int>>(1, 2)
    let i Base = Box<List<String>>(1, 2)
    let j Base = Box<Box<int>>(1, 2)
    println(f"{f == b},{f == g},{g == c},{h == i},{h == j},{b == j}")
    let held = List<Base>([a, c, h])
    println(f"{held.contains(Box<String>(1, 2))},{held.contains(Box<float>(1, 2))}")
"#,
        "true,false,false,true,false,true,true\ntrue,false,true,false,false,false\ntrue,false",
    );
}
