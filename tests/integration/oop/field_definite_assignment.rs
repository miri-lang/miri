// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Every field of a class is set before the instance is used: by its own
//! initializer, on every path through `init`, or, in a class with no `init`,
//! by a constructor argument. Only an optional may be left out; it starts at
//! `None`.

use super::utils::*;
use crate::utils::miri_check_json;

const NOT_SET: &str = "MER_TYP_097";

#[test]
fn an_init_returning_before_a_class_field_is_set_is_refused() {
    let diagnostic = assert_refused_at(
        r#"
class Inner
    public var n int
    fn init(n int)
        self.n = n

class Outer
    public var inner Inner
    fn init(flag bool)
        if flag
            return
        self.inner = Inner(5)

fn main()
    let o = Outer(true)
    println(f"{o.inner.n}")
"#,
        NOT_SET,
        "return",
    );
    assert!(
        diagnostic.message.contains("'inner'") && diagnostic.message.contains("returns here"),
        "{diagnostic:#?}"
    );
    let help = diagnostic.help.unwrap_or_default();
    assert!(help.contains("self.inner = ..."), "{help}");
}

#[test]
fn an_init_returning_before_a_resource_field_is_set_is_refused() {
    assert_refused_at(
        r#"
class File
    var name String
    fn init(name String)
        self.name = name
    fn drop(self)
        println(f"close {self.name}")

class Log
    var file File
    fn init(quiet bool)
        if quiet
            return
        self.file = File("log")

fn main()
    let l = Log(true)
"#,
        NOT_SET,
        "return",
    );
}

#[test]
fn an_init_setting_every_field_runs_each_hook_once_in_order() {
    assert_heap_guard_output(
        r#"
class File
    var name String
    fn init(name String)
        self.name = name
    fn drop(self)
        println(f"close {self.name}")

class Log
    var file File
    fn init(quiet bool)
        if quiet
            self.file = File("null")
            return
        self.file = File("log")
    fn drop(self)
        println("close the log")

fn run(quiet bool)
    let l = Log(quiet)
    println("built")

fn main()
    run(true)
    run(false)
"#,
        "built\nclose the log\nclose null\nbuilt\nclose the log\nclose log",
    );
}

#[test]
fn a_number_string_or_list_left_unset_at_the_end_of_init_is_refused() {
    for field in [
        "balance int",
        "owner String",
        "open bool",
        "rate float",
        "history List<int>",
        "position (int, int)",
        "scores Map<String, int>",
        "visit fn(int) int",
    ] {
        let code = format!(
            r#"
class Account
    var id int
    var {field}

    fn init(id int)
        self.id = id

fn main()
    let a = Account(1)
    println(f"{{a.id}}")
"#
        );
        let diagnostic = assert_refused_at(&code, NOT_SET, "fn init");
        assert!(
            diagnostic
                .message
                .contains("can end without setting the field"),
            "{diagnostic:#?}"
        );
    }
}

#[test]
fn an_optional_field_left_unset_starts_at_none() {
    assert_heap_guard_output(
        r#"
struct Point
    x int
    y int

class Node
    var value int
    var next Node?
    var label String?
    var at Point?
    var weight float?

    fn init(value int)
        self.value = value

class Bare
    var count int?

fn main()
    let n = Node(3)
    let label = n.label ?? "-"
    println(f"{n.value} {n.next == None} {label} {n.at == None} {n.weight ?? 1.5}")
    let b = Bare()
    println(f"{b.count ?? -1}")
"#,
        "3 true - true 1.5\n-1",
    );
}

#[test]
fn a_field_set_on_only_one_branch_is_refused() {
    assert_refused_at(
        r#"
class A
    var n int
    fn init(flag bool)
        if flag
            self.n = 1

fn main()
    let a = A(true)
    println(f"{a.n}")
"#,
        NOT_SET,
        "fn init",
    );
    assert_refused_at(
        r#"
class A
    var n int
    fn init(k int)
        match k
            0: self.n = 1
            _: println("other")

fn main()
    let a = A(0)
    println(f"{a.n}")
"#,
        NOT_SET,
        "fn init",
    );
}

#[test]
fn a_field_set_only_inside_a_loop_is_refused() {
    assert_refused_at(
        r#"
class A
    var n int
    fn init(k int)
        for i in 0..k
            self.n = i

fn main()
    let a = A(0)
    println(f"{a.n}")
"#,
        NOT_SET,
        "fn init",
    );
    assert_refused_at(
        r#"
class A
    var n int
    fn init(k int)
        while true
            if k > 3
                break
            self.n = k
            break

fn main()
    let a = A(0)
    println(f"{a.n}")
"#,
        NOT_SET,
        "fn init",
    );
}

#[test]
fn every_path_that_sets_the_field_or_never_finishes_is_accepted() {
    assert_heap_guard_output(
        r#"
class A
    var n int
    var name String

    fn init(k int)
        if k < 0
            panic("negative")
        else if k == 0
            self.n = 10
        else
            self.n = 20
        match k
            0: self.name = "zero"
            1: self.name = "one"
            _: panic("too big")

class B
    var n int
    fn init(k int)
        var i = k
        while true
            i += 1
            if i > 5
                self.n = i
                break

class C
    var n int
    fn init(k int)
        var i = k
        do
            self.n = i
            i += 1
        while i < 3

fn main()
    let a = A(0)
    let b = A(1)
    println(f"{a.n} {a.name} {b.n} {b.name} {B(2).n} {C(7).n}")
"#,
        "10 zero 20 one 6 7",
    );
}

/// `self.n += 1` reads the field it then sets, as `self.n = self.n + 1` does.
#[test]
fn a_field_read_before_it_is_set_is_refused() {
    for read in [
        "let m = self.n",
        "self.n += 1",
        "self.n = self.n + 1",
        "println(f\"{self.n}\")",
    ] {
        let code = format!(
            r#"
class A
    var n int
    fn init()
        {read}
        self.n = 1

fn main()
    let a = A()
    println(f"{{a.n}}")
"#
        );
        let diagnostic = assert_refused_at(&code, NOT_SET, read);
        assert!(
            diagnostic
                .message
                .contains("before setting it, the field 'n'"),
            "{diagnostic:#?}"
        );
    }
}

#[test]
fn a_write_inside_an_unset_field_is_refused() {
    assert_refused_at(
        r#"
class Inner
    public var n int
    fn init()
        self.n = 0

class A
    var inner Inner
    fn init()
        self.inner.n = 3
        self.inner = Inner()

fn main()
    let a = A()
    println(f"{a.inner.n}")
"#,
        NOT_SET,
        "self.inner.n = 3",
    );
}

#[test]
fn the_instance_used_whole_before_every_field_is_set_is_refused() {
    for (line, marker) in [
        ("self.show()", "self.show()"),
        ("keep(self)", "keep(self)"),
        ("let f = fn() int: self.m", "let f = fn() int"),
    ] {
        let code = format!(
            r#"
class A
    var m int
    var n int
    fn init()
        self.m = 1
        {line}
        self.n = 1
    fn show()
        println(f"{{self.n}}")

fn keep(a A)
    println(f"{{a.n}}")

fn main()
    let a = A()
    println(f"{{a.n}}")
"#
        );
        let diagnostic = assert_refused_at(&code, NOT_SET, marker);
        assert!(
            diagnostic.message.contains("'self'") && diagnostic.message.contains("'n'"),
            "{diagnostic:#?}"
        );
    }
}

#[test]
fn a_method_called_once_every_field_is_set_runs() {
    assert_heap_guard_output(
        r#"
class A
    var n int
    var label String?
    fn init()
        self.n = 1
        self.bump()
    fn bump()
        self.n += 1

fn main()
    println(f"{A().n}")
"#,
        "2",
    );
}

#[test]
fn a_constructor_call_leaving_out_a_field_is_refused_in_a_class_with_no_init() {
    let diagnostic = assert_refused_at(
        r#"
class Inner
    public var n int

class Outer
    public var inner Inner
    public var tag = "t"

fn main()
    let o = Outer()
    println(f"{o.inner.n}")
"#,
        NOT_SET,
        "Outer()",
    );
    assert!(
        diagnostic.message.contains("'inner'") && !diagnostic.message.contains("'tag'"),
        "{diagnostic:#?}"
    );
    let help = diagnostic.help.unwrap_or_default();
    assert!(help.contains("inner: ..."), "{help}");
}

#[test]
fn a_constructor_call_leaving_out_an_inherited_field_is_refused() {
    assert_refused_at(
        r#"
class Base
    var a int

class Child extends Base
    var b int

fn main()
    let c = Child(b: 2)
    println(f"{c.a}")
"#,
        NOT_SET,
        "Child(b: 2)",
    );
}

#[test]
fn a_class_inheriting_init_must_start_its_own_fields_where_they_are_declared() {
    let diagnostic = assert_refused_at(
        r#"
class Base
    var a int
    fn init(a int)
        self.a = a

class Child extends Base
    var extra int

fn main()
    let c = Child(1)
    println(f"{c.extra}")
"#,
        NOT_SET,
        "var extra int",
    );
    assert!(
        diagnostic.message.contains("'Child'") && diagnostic.message.contains("'Base'"),
        "{diagnostic:#?}"
    );
}

#[test]
fn super_init_sets_the_inherited_fields() {
    assert_heap_guard_output(
        r#"
class Base
    var a String
    fn init(a String)
        self.a = a

class Child extends Base
    var b String
    fn init(a String, b String)
        super.init(a)
        self.b = self.a + b

fn main()
    let c = Child("x" + "y", "z")
    println(f"{c.a} {c.b}")
"#,
        "xy xyz",
    );
}

#[test]
fn an_inherited_field_read_before_super_init_is_refused() {
    assert_refused_at(
        r#"
class Base
    var a int
    fn init(a int)
        self.a = a

class Child extends Base
    var b int
    fn init()
        self.b = self.a
        super.init(1)

fn main()
    println(f"{Child().b}")
"#,
        NOT_SET,
        "self.b = self.a",
    );
}

#[test]
fn a_child_of_a_class_with_no_init_sets_the_inherited_fields_itself() {
    assert_refused_at(
        r#"
class Base
    var a int

class Child extends Base
    var b int
    fn init()
        self.b = 1

fn main()
    println(f"{Child().a}")
"#,
        NOT_SET,
        "fn init",
    );
    assert_heap_guard_output(
        r#"
class Base
    var a String

class Child extends Base
    var b int
    fn init()
        self.a = "a" + "b"
        self.b = 1

fn main()
    let c = Child()
    println(f"{c.a} {c.b}")
"#,
        "ab 1",
    );
}

/// The parent's constructor calls a method the child overrides, so the
/// child's override runs while `super.init()` does: its fields are set first,
/// wherever in the file the parent is written.
#[test]
fn a_parent_constructor_reaching_an_override_needs_the_childs_fields_set_first() {
    let child_first = r#"
class Child extends Base
    var inner String
    fn init()
        super.init()
        self.inner = "i" + "n"
    fn show()
        println(self.inner)

class Base
    fn init()
        self.show()
    fn show()
        println("base")

fn main()
    let c = Child()
    println(c.inner)
"#;
    let diagnostic = assert_refused_at(child_first, NOT_SET, "super.init()");
    assert!(diagnostic.message.contains("'inner'"), "{diagnostic:#?}");
    assert_heap_guard_output(
        &child_first.replace(
            "        super.init()\n        self.inner = \"i\" + \"n\"\n",
            "        self.inner = \"i\" + \"n\"\n        super.init()\n",
        ),
        "in\nin",
    );
}

#[test]
fn a_parent_in_another_module_reaching_an_override_is_seen() {
    assert_project_compiler_error(
        &[
            (
                "main.mi",
                r#"
use local.base

class Child extends Base
    var inner String
    fn init()
        super.init()
        self.inner = "in"
    public fn show()
        println(self.inner)

fn main()
    let c = Child()
    println(c.inner)
"#,
            ),
            (
                "base.mi",
                r#"
public class Base
    public fn init()
        self.show()
    public fn show()
        println("base")
"#,
            ),
        ],
        NOT_SET,
    );
}

#[test]
fn a_generic_class_sets_the_field_typed_by_its_parameter() {
    assert_refused_at(
        r#"
class Box<T>
    var value T
    fn init(v T, keep bool)
        if keep
            self.value = v

fn main()
    let b = Box<String>("a", false)
    println(b.value)
"#,
        NOT_SET,
        "fn init",
    );
}

#[test]
fn several_unset_fields_are_reported_once() {
    let code = r#"
class A
    var a int
    var b String
    fn init()
        println("x")

fn main()
    let x = A()
    println(f"{x.a}{x.b}")
"#;
    let diagnostic = assert_refused_at(code, NOT_SET, "fn init");
    assert!(
        diagnostic.message.contains("'a' and 'b'"),
        "{diagnostic:#?}"
    );
    assert_eq!(miri_check_json(code).diagnostics.len(), 1);
}

/// A field held as its own bytes is wider than a word, and the memory an
/// instance is built in may hold what another one left there. The first
/// assignment `init` makes finds nothing to release.
#[test]
fn a_wide_field_first_set_in_init_releases_nothing_left_in_the_memory() {
    assert_heap_guard_output(
        r#"
struct Pair
    a String
    b String

class Holder
    var pair Pair
    var both (String, String)
    fn init(a String, b String)
        self.pair = Pair(a, b)
        self.both = (b, a)

fn main()
    var i = 0
    while i < 4
        let h = Holder(f"a{i}", f"b{i}")
        println(f"{h.pair.a}{h.pair.b}{h.both.0}{h.both.1}")
        i += 1
"#,
        "a0b0b0a0\na1b1b1a1\na2b2b2a2\na3b3b3a3",
    );
}

/// A `return` in a `forall` body ends one index's pass, not the `init`, so a
/// field set after the loop is set on every path out of the `init`.
#[test]
fn an_init_setting_a_field_after_a_forall_whose_pass_returns_runs() {
    assert_heap_guard_output(
        r#"
class Table
    var counts [int; 3]
    var name String
    fn init(name String)
        self.counts = [0, 0, 0]
        forall i in 0..3
            if i == 1
                return
            self.counts[i] = i + 1
        self.name = name + "!"

fn main()
    let t = Table("t")
    println(f"{t.name} {t.counts[0]} {t.counts[1]} {t.counts[2]}")
"#,
        "t! 1 0 3",
    );
}
