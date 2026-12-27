// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! What an inherited method sees is decided by the `extends` clause, not by the
//! type arguments the child itself carries. `class Child extends Base<String>`
//! carries none and still reaches the parent's bodies compiled for `String`;
//! `class Wrap<U> extends Base<[U]>` reaches them compiled for a list. Without
//! the clause a call falls back to the shared body a generic class leaves
//! behind, which reads every parameter as an untyped word.
//!
//! Strings are built at run time so an empty answer or an unretained reference
//! cannot pass for the right one.

use super::utils::*;

const PINNED: &str = r#"
class Base<T>
    v T

    fn init(v T)
        self.v = v

    public fn get() T
        return self.v

class Child extends Base<String>
    fn init(v String)
        super.init(v)
"#;

fn with_pinned(main: &str) -> String {
    format!("{PINNED}\n{main}")
}

#[test]
fn an_inherited_method_returns_the_value_the_extends_clause_pins() {
    assert_runs_with_output(
        &with_pinned(
            r#"
fn main()
    let c = Child("C".to_lower())
    println(c.get())
"#,
        ),
        "c",
    );
}

#[test]
fn an_inherited_method_on_a_temporary_returns_its_value() {
    assert_runs_with_output(
        &with_pinned(
            r#"
fn main()
    println(Child("C".to_lower()).get())
    println("after")
"#,
        ),
        "c\nafter",
    );
}

#[test]
fn an_inherited_method_follows_a_clause_that_wraps_the_childs_parameter() {
    // `Base<[U]>` reaches the parent at a list of the child's parameter, so the
    // inherited `get` returns a list rather than the element the child carries.
    assert_runs_with_output(
        r#"
use system.collections.list

class Base<T>
    v T

    fn init(v T)
        self.v = v

    public fn get() T
        return self.v

class Wrap<U> extends Base<[U]>
    fn init(v [U])
        super.init(v)

fn main()
    let w = Wrap<String>(List(["W".to_lower()]))
    println(w.get()[0])
"#,
        "w",
    );
}

#[test]
fn an_inherited_method_follows_a_clause_that_fills_one_of_several_parameters() {
    // The child carries two parameters and the parent one; only the clause says
    // which of the child's fills it, so matching the parent's parameter by name
    // finds nothing.
    assert_runs_with_output(
        r#"
class Base<T>
    v T

    fn init(v T)
        self.v = v

    public fn get() T
        return self.v

class Swap<A, B> extends Base<B>
    fn init(v B)
        super.init(v)

fn main()
    let s = Swap<int, String>("S".to_lower())
    println(s.get())
"#,
        "s",
    );
}

#[test]
fn an_inherited_method_returns_an_integer_the_extends_clause_pins() {
    assert_runs_with_output(
        r#"
class Box<T>
    v T

    fn init(v T)
        self.v = v

    public fn get() T
        return self.v

class Counter extends Box<int>
    fn init(v int)
        super.init(v)

fn main()
    let c = Counter(7)
    println(f"{c.get()}")
"#,
        "7",
    );
}

#[test]
fn an_inherited_field_follows_a_clause_that_passes_a_value_parameter_inside_an_argument() {
    // `Base<Array<int, Size>>` at `Size = 3` is the `Array<int, 3>` the
    // constructor is handed: the clause's value is read as a written value, so
    // the checker accepts the array at the type the field stores it at.
    assert_runs_with_output(
        r#"
use system.io

class Base<T>
    var items T

    public fn held() T
        return self.items

class Child<Size> extends Base<Array<int, Size>>
    var tag int

fn main()
    let c = Child<3>([1, 2, 3], 7)
    let a = c.held()
    println(f"{c.tag} {a[2]} {a.length()}")
"#,
        "7 3 3",
    );
}

const HOLDER: &str = r#"
use system.collections.list

class Holder<T>
    var value T

    fn put(v T) int
        return 0
"#;

fn with_holder(rest: &str) -> String {
    format!("{HOLDER}\n{rest}")
}

#[test]
fn an_override_at_a_collection_of_the_childs_parameter_runs() {
    assert_runs_with_output(
        &with_holder(
            r#"
class Bag<U> extends Holder<[U]>
    fn put(v [U]) int
        return v.length() + self.value.length()

fn main()
    let b = Bag<int>(List([1, 2, 3]))
    println(f"{b.put(List([4, 5]))}")
"#,
        ),
        "5",
    );
}

#[test]
fn an_override_at_a_value_parameter_inside_an_argument_runs() {
    assert_runs_with_output(
        &with_holder(
            r#"
class Large<Size> extends Holder<Array<int, Size>>
    var tag int

    fn put(v Array<int, Size>) int
        return v[2] + self.value[1] + self.tag

fn main()
    let l = Large<3>([1, 2, 3], 7)
    println(f"{l.put([4, 5, 6])}")
"#,
        ),
        "15",
    );
}

#[test]
fn an_override_off_a_value_parameter_inside_an_argument_is_refused() {
    assert_compiler_error(
        &with_holder(
            r#"
class Large<Size> extends Holder<Array<int, Size>>
    var tag int

    fn put(v [int]) int
        return 0

fn main()
    let l = Large<3>([1, 2, 3], 7)
    println(f"{l.put([4, 5, 6])}")
"#,
        ),
        "Method 'put' has incompatible parameter type for 'v' (position 1): expected Array(int, Size), got List(int)",
    );
}

#[test]
fn an_override_two_links_up_reads_the_clauses_of_both() {
    assert_runs_with_output(
        &with_holder(
            r#"
class Mid<U> extends Holder<[U]>

class Leaf extends Mid<int>
    fn put(v [int]) int
        return v.length() * 10 + self.value[0]

fn main()
    let l = Leaf(List([4]))
    println(f"{l.put(List([1, 2]))}")
"#,
        ),
        "24",
    );
    assert_compiler_error(
        &with_holder(
            r#"
class Mid<U> extends Holder<[U]>

class Leaf extends Mid<int>
    fn put(v int) int
        return v

fn main()
    let l = Leaf(List([4]))
    println(f"{l.put(1)}")
"#,
        ),
        "Method 'put' has incompatible parameter type for 'v' (position 1): expected List(int), got int",
    );
}

#[test]
fn an_override_of_a_trait_default_a_generic_base_inherits_reads_the_clauses() {
    let source = |signature: &str| {
        format!(
            r#"
trait Describe<V>
    fn describe(a V) int
        return 0

class Base<T> implements Describe<[T]>
    var value T

class Kid extends Base<int>
    {signature}
        return 1

fn main()
    let k = Kid(3)
    println(f"{{k.value}}")
"#
        )
    };
    assert_runs_with_output(&source("fn describe(a [int]) int"), "3");
    assert_compiler_error(
        &source("fn describe(a int) int"),
        "Method 'describe' has incompatible parameter type for 'a' (position 1): expected List(int), got int",
    );
}

#[test]
fn an_inherited_field_two_links_up_is_read_at_the_clauses_of_both() {
    assert_runs_with_output(
        &with_holder(
            r#"
class Mid<U> extends Holder<[U]>
    fn first() U
        return self.value[0]

class Leaf extends Mid<String>

fn main()
    let l = Leaf(List([f"a{1}", "b"]))
    let v [String] = l.value
    println(f"{v.length()} {l.first()}")
"#,
        ),
        "2 a1",
    );
    assert_compiler_error(
        &with_holder(
            r#"
class Mid<U> extends Holder<[U]>

class Leaf extends Mid<String>

fn main()
    let l = Leaf(List(["a"]))
    let v int = l.value
    println(f"{v}")
"#,
        ),
        "Type mismatch",
    );
}

#[test]
fn an_inherited_field_at_a_value_parameter_is_read_at_the_value() {
    assert_runs_with_output(
        &with_holder(
            r#"
class Large<Size> extends Holder<Array<int, Size>>
    fn last() int
        return self.value[2]

fn main()
    let l = Large<3>([1, 2, 3])
    let a [int; 3] = l.value
    println(f"{a.length()} {l.last()}")
"#,
        ),
        "3 3",
    );
}

const SEQ: &str = r#"
use system.ops
use system.collections.list

class Seq<T> implements Indexed<T>
    var items [T]

    fn length() int
        return self.items.length()

    fn element_at(index int) T
        return self.items[index]
"#;

#[test]
fn a_subclass_iterates_at_the_element_its_extends_clause_pins() {
    assert_runs_with_output(
        &format!(
            r#"{SEQ}
class Rows<Size> extends Seq<Array<int, Size>>

class Nested<U> extends Seq<[U]>

fn main()
    let rows = Rows<2>(List([[1, 2], [3, 4]]))
    for row in rows
        println(f"{{row.length()}} {{row[1]}}")
    let nested = Nested<String>(List([List([f"x{{1}}"]), List(["y", "z"])]))
    for n in nested
        println(f"{{n.length()}} {{n[0]}}")
"#
        ),
        "2 2\n2 4\n1 x1\n2 y",
    );
}

#[test]
fn a_subclass_at_a_value_argument_walks_rows_of_the_length_it_pins() {
    assert_runs_with_output(
        &format!(
            r#"{SEQ}
class Rows<Size> extends Seq<Array<int, Size>>

fn main()
    for row in Rows<2>(List([[1, 2], [3, 4]]))
        let pair [int; 2] = row
        println(f"{{pair.length()}} {{pair[0]}}")
"#
        ),
        "2 1\n2 3",
    );
}

#[test]
fn a_row_of_a_subclass_at_a_value_argument_is_refused_at_another_length() {
    assert_compiler_error(
        &format!(
            r#"{SEQ}
class Rows<Size> extends Seq<Array<int, Size>>

fn main()
    for row in Rows<2>(List([[1, 2], [3, 4]]))
        let triple [int; 3] = row
        println(f"{{triple.length()}}")
"#
        ),
        "expected Array<int, 3>, got Array<int, 2>",
    );
}
