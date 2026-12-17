// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A method body an abstract generic class declares, compiled under each
//! concrete class that inherits it. The body is written in the abstract
//! class's parameters, which the `extends` clauses bind, so it never reads a
//! parameter of the inheriting class, whatever that one is named.

use super::utils::*;

/// The hook reads the fields at the type the clause binds, once per instance,
/// whether that type is counted or a scalar.
#[test]
fn a_drop_hook_runs_at_the_argument_a_renamed_parameter_binds() {
    assert_heap_guard_output(
        r#"
use system.io

abstract class Base<T implements Equatable>
    var a T
    var b T

    fn drop()
        println(f"hook {self.a.equals(self.b)}")

class Kid<U implements Equatable> extends Base<U>
    var n i8

fn counted()
    let s = Kid<String>(a: "x", b: "y", n: 4)
    println(f"live {s.n}")

fn scalar()
    let k = Kid<i16>(a: 2, b: 2, n: 5)
    println(f"live {k.n}")

fn main()
    counted()
    scalar()
"#,
        "live 4\nhook false\nlive 5\nhook true",
    );
}

/// An instance held at its base type is released through its vtable, whose drop
/// slot runs the same hook a release at the instance's own type runs.
#[test]
fn a_drop_hook_reached_through_the_base_type_runs_once() {
    assert_heap_guard_output(
        r#"
use system.io
use system.collections.list

abstract class Base<T implements Equatable>
    var a T
    var b T

    fn drop()
        println(f"hook {self.a.equals(self.b)}")

class Kid<U implements Equatable> extends Base<U>
    var n i8

fn listed()
    var held = List<Base<String>>()
    held.push(Kid<String>(a: "p", b: "p", n: 1))
    println(f"held {held.length()}")

fn single()
    let one Base<i16> = Kid<i16>(a: 1, b: 2, n: 1)
    println(f"one {one.a}")

fn main()
    listed()
    single()
    println("end")
"#,
        "held 1\nhook true\none 1\nhook false\nend",
    );
}

/// A static call, a call through the base type and a call the inherited body
/// makes to another method all read the parameter at the bound type.
#[test]
fn an_inherited_method_runs_at_the_argument_a_renamed_parameter_binds() {
    assert_heap_guard_output(
        r#"
use system.io

abstract class Base<T implements Equatable>
    var a T

    fn same(o T) bool
        return self.a.equals(o)

    fn label(o T) String
        return f"base {self.same(o)}"

class Kid<U implements Equatable> extends Base<U>
    var n i8

class Loud<L implements Equatable> extends Base<L>
    var n i8

    fn same(o L) bool
        return not self.a.equals(o)

fn show(b Base<String>)
    println(b.label("x"))

fn main()
    show(Kid<String>(a: "x", n: 1))
    show(Loud<String>(a: "x", n: 1))
    let i = Kid<i16>(a: 1, n: 2)
    println(f"{i.same(1)} {i.label(2)}")
"#,
        "base true\nbase false\ntrue base false",
    );
}

/// The clause passes the parameters in the other order, so the parent's `A` is
/// not the child's `A` though both are spelled alike.
#[test]
fn an_inherited_method_reads_swapped_parameters_through_the_clause() {
    assert_heap_guard_output(
        r#"
use system.io

abstract class Base<A implements Equatable, B implements Equatable>
    var a A
    var b B

    fn init(a A, b B)
        self.a = a
        self.b = b

    fn same_first(v A) bool
        return self.a.equals(v)

    fn same_second(v B) bool
        return self.b.equals(v)

    fn second() B
        let x = self.b
        return x

class Kid<A implements Equatable, B implements Equatable> extends Base<B, A>
    fn init(a A, b B)
        super.init(b, a)

fn main()
    let k = Kid<String, i16>("long " + "string", 7)
    println(f"{k.same_first(7)} {k.same_second('long string')} {k.second()}")
"#,
        "true true long string",
    );
}

/// The parent's `T` is a list of the child's `T`, so a body copying the field
/// shares the list rather than one element.
#[test]
fn an_inherited_method_holds_the_list_the_clause_binds() {
    assert_heap_guard_output(
        r#"
use system.io
use system.collections.list

abstract class Base<T>
    var a T

    fn init(a T)
        self.a = a

    fn twice() [T]
        let l = List<T>()
        l.push(self.a)
        l.push(self.a)
        return l

class Kid<T> extends Base<[T]>
    var n T

    fn init(a [T], n T)
        super.init(a)
        self.n = n

fn main()
    let k = Kid<String>(List(["p", "q"]), "z")
    let l = k.twice()
    println(f"{l.length()} {l[1][1]} {k.n}")
    let j = Kid<i16>(List<i16>([4, 5]), 6)
    println(f"{j.twice()[0][1]}")
"#,
        "2 q z\n5",
    );
}

/// Two clauses stand between the instance and the body, past a concrete class
/// and past an abstract one, each renaming the parameter.
#[test]
fn an_inherited_body_two_clauses_up_reads_the_bound_argument() {
    assert_heap_guard_output(
        r#"
use system.io

abstract class Base<T implements Equatable>
    var a T
    var b T

    fn same() bool
        return self.a.equals(self.b)

    fn drop()
        println(f"hook {self.a.equals(self.b)}")

class Mid<M implements Equatable> extends Base<M>
    var m M

class Kid<U implements Equatable> extends Mid<U>
    var n i8

abstract class AbstractMid<M implements Equatable> extends Base<M>
    var m M

class Other<V implements Equatable> extends AbstractMid<V>
    var n i8

fn past_concrete()
    let k = Kid<String>(a: "x", b: "x", m: "m", n: 4)
    println(f"{k.same()} {k.m}")

fn past_abstract()
    let o = Other<i16>(a: 1, b: 2, m: 3, n: 4)
    println(f"{o.same()} {o.m}")

fn main()
    past_concrete()
    past_abstract()
"#,
        "true m\nhook true\nfalse 3\nhook false",
    );
}

/// A method with a type parameter of its own is copied per call; its copy
/// reads the abstract class's parameter through the clause too, also where the
/// child declares no parameter.
#[test]
fn an_inherited_generic_method_reads_the_bound_argument() {
    assert_heap_guard_output(
        r#"
use system.io

abstract class Base<T implements Equatable>
    var a T

    fn pair<V>(o T, v V) (bool, V)
        return (self.a.equals(o), v)

class Kid<U implements Equatable> extends Base<U>
    var n i8

class Plain extends Base<String>
    var n i8

fn main()
    let k = Kid<String>(a: "x", n: 4)
    let p = Plain(a: "pl", n: 4)
    let i = Kid<i16>(a: 5, n: 4)
    let (a, b) = k.pair<int>("x", 3)
    let (c, d) = p.pair<String>("pl", "w")
    let (e, f) = i.pair<String>(6, "w")
    println(f"{a} {b} {c} {d} {e} {f}")
"#,
        "true 3 true w false w",
    );
}

/// A closure written in the inherited body is typed and captures at the bound
/// argument.
#[test]
fn a_closure_in_an_inherited_body_captures_at_the_bound_argument() {
    assert_heap_guard_output(
        r#"
use system.io

abstract class Base<T implements Equatable>
    var a T

    fn check(v T) bool
        let mine = self.a
        let f = fn(x T) bool: x.equals(mine)
        return f(v)

class Kid<U implements Equatable> extends Base<U>
    var n i8

fn main()
    let k = Kid<String>(a: "x", n: 4)
    let i = Kid<i16>(a: 5, n: 4)
    println(f"{k.check('x')} {k.check('y')} {i.check(5)}")
"#,
        "true false true",
    );
}

/// A bare value passed where the body takes an optional of its parameter is
/// wrapped at the bound type, for a generic child and a plain one.
#[test]
fn an_inherited_optional_parameter_wraps_a_bare_value_at_the_bound_type() {
    assert_heap_guard_output(
        r#"
use system.io

abstract class Base<T>
    var a T?

    fn put(x T?)
        self.a = x

    fn get(d T) T
        return self.a ?? d

class Kid<U> extends Base<U>
    var n i8

class Plain extends Base<String>
    var n i8

fn main()
    let p = Plain(a: None, n: 1)
    p.put("bare")
    let k = Kid<i16>(a: None, n: 1)
    k.put(9)
    let s = Kid<String>(a: None, n: 1)
    println(f"{p.get('d')} {k.get(1)} {s.get('dd')}")
"#,
        "bare 9 dd",
    );
}

/// A constructor call hands its arguments to the copy of the inherited `init`
/// compiled for the class being built, at the types the clause binds, for a
/// child that renames the parameter and for one that declares none.
#[test]
fn an_inherited_init_takes_its_arguments_at_the_bound_type() {
    assert_heap_guard_output(
        r#"
use system.io
use system.collections.list

abstract class Base<T>
    var a T
    var l [T]

    fn init(a T, b T)
        self.a = a
        self.l = List<T>()
        self.l.push(b)

    fn add(x T)
        self.l.push(x)

class Kid<U> extends Base<U>
    fn count() int
        return self.l.length()

class Plain extends Base<String>
    fn last() String
        return self.l[self.l.length() - 1]

fn main()
    let k = Kid<String>("a" + "b", "c" + "d")
    k.add("e" + "f")
    let i = Kid<i16>(3, -4)
    let p = Plain("g" + "h", "i" + "j")
    println(f"{k.count()} {k.a} {k.l[0]} {k.l[1]}")
    println(f"{i.count()} {i.a} {i.l[0]}")
    println(f"{p.a} {p.last()}")
"#,
        "2 ab cd ef\n1 3 -4\ngh ij",
    );
}

/// A child that declares no parameter runs the `init` of the concrete base it
/// extends at the arguments its clause writes.
#[test]
fn a_plain_child_runs_the_init_of_its_generic_base_at_the_bound_type() {
    assert_heap_guard_output(
        r#"
use system.io

class Base<T>
    var a T
    var b T

    fn init(a T, b T)
        self.a = a
        self.b = b

class Words extends Base<String>
    fn both() String
        return self.a + self.b

class Shorts extends Base<i16>
    fn sum() i16
        return self.a + self.b

fn main()
    let w = Words("a" + "b", "c" + "d")
    let s = Shorts(3, -4)
    println(f"{w.both()} {s.a} {s.b} {s.sum()}")
"#,
        "abcd 3 -4 -1",
    );
}

/// A trait's default `init` is a method, not a constructor: a class inheriting
/// one, itself or through its base, is built field by field.
#[test]
fn a_trait_default_init_is_not_the_constructor_of_a_class_inheriting_it() {
    assert_heap_guard_output(
        r#"
use system.io

trait Maker
    fn init(a int)
        println(f"trait init {a}")

class Own implements Maker
    var b int

class Base<T> implements Maker
    var v T

class Kid<U> extends Base<U>
    var b int

fn main()
    let o = Own(b: 4)
    let k = Kid<String>(v: "x" + "y", b: 5)
    println(f"{o.b} {k.v} {k.b}")
"#,
        "4 xy 5",
    );
}
