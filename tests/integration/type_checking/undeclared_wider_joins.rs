// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Values that agree on a type with no declaration to settle it (the elements
//! of one literal, the branches of one `if` or `match`) agree on the widest
//! of their types that holds the others, wherever it stands: a subclass
//! beside its base class joins at the base, and a narrow number beside a
//! wider one at the wider width, in either order. Classes neither of which
//! holds the other join at their nearest common base class. A declared type
//! still decides alone.

use super::super::utils::*;

const SHAPES: &str = r#"
class A
    var x int
    fn init(x int)
        self.x = x
    fn name() String
        return f"a:{self.x}"

class B extends A
    fn init(x int)
        super.init(x)
    fn name() String
        return f"b:{self.x}"

class C extends A
    fn init(x int)
        super.init(x)
    fn name() String
        return f"c:{self.x}"

class D extends B
    fn init(x int)
        super.init(x)
    fn name() String
        return f"d:{self.x}"
"#;

fn with_shapes(main: &str) -> String {
    format!("{SHAPES}\n{main}")
}

#[test]
fn a_subclass_before_its_base_joins_at_the_base() {
    assert_heap_guard_output(
        &with_shapes(
            r#"
fn main()
    let a = A(1)
    let b = B(2)
    let first = [b, a]
    let second = [a, b]
    let k = first.length() == 2
    let picked = b if k else a
    let other = b if not k else a
    println(f"{first[0].name()} {first[1].name()} {second[0].name()} {second[1].name()}")
    println(f"{picked.name()} {other.name()}")
"#,
        ),
        "b:2 a:1 a:1 b:2\nb:2 a:1",
    );
}

#[test]
fn sibling_classes_join_at_their_nearest_common_base() {
    assert_heap_guard_output(
        &with_shapes(
            r#"
fn main()
    let siblings = [B(2), C(3)]
    let cousins = [D(4), C(3)]
    let lineage = [D(4), B(2)]
    let k = siblings.length() == 2
    let picked = C(3) if not k else D(4)
    println(f"{siblings[0].name()} {siblings[1].name()} {cousins[0].name()} {cousins[1].name()}")
    println(f"{lineage[0].name()} {lineage[1].name()} {picked.name()}")
"#,
        ),
        "b:2 c:3 d:4 c:3\nd:4 b:2 d:4",
    );
}

#[test]
fn one_binding_joined_at_its_base_in_two_literals_is_read_from_both() {
    assert_heap_guard_output(
        &with_shapes(
            r#"
fn main()
    let b = B(2)
    let c = C(3)
    let d = D(4)
    let siblings = [b, c]
    let lineage = [d, b]
    println(f"{siblings[0].name()} {lineage[1].name()} {b.name()}")
"#,
        ),
        "b:2 b:2 b:2",
    );
}

#[test]
fn match_arms_of_sibling_classes_join_at_their_common_base() {
    assert_heap_guard_output(
        &with_shapes(
            r#"
fn pick(n int) A
    let chosen = match n
        0: B(n)
        1: C(n)
        _: D(n)
    return chosen

fn main()
    println(f"{pick(0).name()} {pick(1).name()} {pick(2).name()}")
"#,
        ),
        "b:0 c:1 d:2",
    );
}

#[test]
fn sibling_classes_join_inside_optionals_and_tuples() {
    assert_heap_guard_output(
        &with_shapes(
            r#"
fn main()
    let b = B(2)
    let c = C(3)
    let maybe = [Some(b), c, None]
    let pairs = [(c, 1), (b, 2)]
    let (first, n) = pairs[1]
    if let Some(found) = maybe[1]
        println(f"{found.name()} {first.name()} {n}")
"#,
        ),
        "c:3 b:2 2",
    );
}

#[test]
fn sibling_classes_under_a_declared_base_element_type_are_accepted() {
    assert_heap_guard_output(
        &with_shapes(
            r#"
fn main()
    let b = B(2)
    let c = C(3)
    let held [A; 2] = [b, c]
    let k = held.length() == 2
    let picked A = b if k else c
    println(f"{held[0].name()} {held[1].name()} {picked.name()}")
"#,
        ),
        "b:2 c:3 b:2",
    );
}

#[test]
fn sibling_resources_joined_at_their_base_are_each_dropped_once() {
    assert_heap_guard_output(
        r#"
class Token
    var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"drop {self.id}")

class Left extends Token
    fn init(id int)
        super.init(id)

class Right extends Token
    fn init(id int)
        super.init(id)

fn main()
    let tokens = [Right(2), Left(1)]
    println(f"held {tokens[0].id} {tokens[1].id}")
"#,
        "held 2 1\ndrop 2\ndrop 1",
    );
}

#[test]
fn siblings_of_a_generic_base_join_at_the_base_they_extend() {
    assert_heap_guard_output(
        r#"
class Holder<T>
    var value T
    fn init(value T)
        self.value = value

class Small extends Holder<int>
    fn init(value int)
        super.init(value)

class Large extends Holder<int>
    fn init(value int)
        super.init(value * 100)

fn main()
    let held = [Small(1), Large(2)]
    println(f"{held[0].value} {held[1].value}")
"#,
        "1 200",
    );
}

#[test]
fn siblings_extending_a_base_at_a_list_of_their_parameter_join_at_the_base() {
    assert_heap_guard_output(
        r#"
use system.collections.list

class Holder<T>
    var value T
    fn init(value T)
        self.value = value

class Small<T> extends Holder<[T]>
    fn init(value [T])
        super.init(value)

class Large<T> extends Holder<[T]>
    fn init(value [T])
        super.init(value)

fn main()
    let held = [Small<int>(List([1, 2])), Large<int>(List([4, 5, 6]))]
    println(f"{held[0].value.length()} {held[1].value[2]}")
"#,
        "2 6",
    );
}

#[test]
fn siblings_passing_one_parameter_on_join_at_the_base_both_clauses_pin() {
    assert_heap_guard_output(
        r#"
class Base<A, B>
    var a A
    var b B
    fn init(a A, b B)
        self.a = a
        self.b = b

class Kid<U> extends Base<int, U>
    fn init(b U)
        super.init(1, b)

class Other<U> extends Base<int, U>
    fn init(b U)
        super.init(2, b)

fn main()
    let held = [Kid<String>("x"), Other<String>("y")]
    println(f"{held[0].a} {held[1].b}")
"#,
        "1 y",
    );
}

#[test]
fn siblings_whose_clauses_pin_their_base_at_two_types_are_refused() {
    assert_compiler_error(
        r#"
class Base<A, B>
    var a A
    var b B
    fn init(a A, b B)
        self.a = a
        self.b = b

class Kid<U> extends Base<int, U>
    fn init(b U)
        super.init(1, b)

class Other<U> extends Base<int, U>
    fn init(b U)
        super.init(2, b)

fn main()
    let held = [Kid<String>("x"), Other<bool>(true)]
    println(f"{held.length()}")
"#,
        "Other<bool>",
    );
}

#[test]
fn siblings_extending_a_base_at_an_array_of_their_value_parameter_join_at_the_base() {
    assert_heap_guard_output(
        r#"
class Holder<T>
    var value T
    fn init(value T)
        self.value = value

class Small<Size> extends Holder<Array<int, Size>>
    fn init(value Array<int, Size>)
        super.init(value)

class Large<Size> extends Holder<Array<int, Size>>
    fn init(value Array<int, Size>)
        super.init(value)

fn main()
    let held = [Small<3>([1, 2, 3]), Large<3>([4, 5, 6])]
    println(f"{held[0].value[0]} {held[1].value[2]}")
"#,
        "1 6",
    );
}

#[test]
fn siblings_reaching_their_base_at_two_values_are_refused() {
    assert_compiler_error(
        r#"
class Holder<T>
    var value T
    fn init(value T)
        self.value = value

class Small<Size> extends Holder<Array<int, Size>>
    fn init(value Array<int, Size>)
        super.init(value)

class Large<Size> extends Holder<Array<int, Size>>
    fn init(value Array<int, Size>)
        super.init(value)

fn main()
    let held = [Small<3>([1, 2, 3]), Large<2>([4, 5])]
    println(f"{held.length()}")
"#,
        "Large<2>",
    );
}

#[test]
fn classes_with_no_common_base_are_still_refused() {
    assert_compiler_error(
        &with_shapes(
            r#"
class Other
    var y int
    fn init(y int)
        self.y = y

fn main()
    let mixed = [B(1), Other(2)]
    println(f"{mixed.length()}")
"#,
        ),
        "Other",
    );
}

#[test]
fn a_narrow_number_before_a_wider_one_joins_at_the_wider_width() {
    assert_heap_guard_output(
        r#"
fn main()
    let i i32 = 3
    let n = 70000000000
    let first = [i, n]
    let second = [n, i]
    let f f32 = 1.5
    let d = 2.25
    let k = first.length() == 2
    let wide = f if k else d
    let other = f if not k else d
    let floats = [f, d]
    println(f"{first[0]} {first[1]} {second[0]} {second[1]}")
    println(f"{wide} {other} {floats[0]} {floats[1]}")
"#,
        "3 70000000000 70000000000 3\n1.5 2.25 1.5 2.25",
    );
}

#[test]
fn match_arms_of_two_widths_join_at_the_wider_one() {
    assert_heap_guard_output(
        r#"
fn widen(n int) int
    let small i32 = 7
    let joined = match n
        0: small
        _: n * 1000000000
    return joined

fn main()
    println(f"{widen(0)} {widen(5)}")
"#,
        "7 5000000000",
    );
}

#[test]
fn a_declared_narrow_width_still_refuses_a_wider_branch() {
    assert_compiler_error(
        r#"
fn pick(c bool, d float) f32
    let f f32 = 1.5
    return f if c else d

fn main()
    println(f"{pick(true, 2.25)}")
"#,
        "f32",
    );
}
