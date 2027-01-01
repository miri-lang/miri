// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A method is called on the value it is read from; read without a call it
//! has no receiver, so it is refused rather than run as a value.

use super::utils::*;

/// A method read without a call has no receiver bound to it, so it names no
/// function to run: it is refused, on an instance, on `self` inside a trait
/// default, and on an enum value alike.
#[test]
fn a_method_read_as_a_value_is_refused() {
    assert_compiler_error(
        r#"
class K
    n int
    fn a() int
        return self.n

fn main()
    let k = K(n: 4)
    let g = k.a
    println(f"{g()}")
"#,
        "MER_TYP_078",
    );
    assert_compiler_error(
        r#"
trait Tr
    fn a() int
    fn go() int
        let f = self.a
        return f()

class K implements Tr
    n int
    fn a() int
        return self.n

fn main()
    println(f"{K(n: 4).go()}")
"#,
        "the method `a` is read as a value, but a method can only be called",
    );
    assert_compiler_error(
        r#"
enum E
    One

    fn n() int
        return 1

fn main()
    let f = E.One.n
    println(f"{f()}")
"#,
        "MER_TYP_078",
    );
}

/// A static method has no receiver, and is still a method: read off the type
/// that declares it, it is refused like one read off a value, and wrapped the
/// same way.
#[test]
fn a_static_method_read_off_its_type_is_refused() {
    let counter = r#"
class Counter
    var k int
    public static fn after(n int) int
        return n + 1
"#;
    assert_compiler_error(
        &format!(
            r#"{counter}
fn main()
    let next = Counter.after
    println(f"{{next(1)}}")
"#
        ),
        "the method `after` is read as a value, but a method can only be called",
    );
    assert_runs_with_output(
        &format!(
            r#"{counter}
fn main()
    let next = fn(n int) int: Counter.after(n)
    println(f"{{next(1)}}")
"#
        ),
        "2",
    );
}

/// A field holding a function is a value, not a method, and a lambda
/// wrapping a method call hands the method on with its receiver.
#[test]
fn a_function_field_and_a_wrapped_method_are_values() {
    assert_runs_with_output(
        r#"
class K
    n int
    f fn() int
    fn a() int
        return self.n

fn main()
    let k = K(n: 4, f: fn() int: 9)
    let g = k.f
    let h = fn() int: k.a()
    println(f"{g()} {h()}")
"#,
        "9 4",
    );
}

/// A method of a string read without a call is refused as a user class's
/// is, with or without parameters, bound or passed straight on: a string
/// is an instance of a library class, and its methods are methods.
#[test]
fn a_string_method_read_as_a_value_is_refused() {
    let method_value = "the method `length` is read as a value, but a method can only be called";
    assert_compiler_error(
        r#"
fn main()
    let t = "abc"
    let n = t.length
    println(f"{n()}")
"#,
        method_value,
    );
    assert_compiler_error(
        r#"
fn main()
    let t = "abc"
    let f = t.contains
    println(f"{f('b')}")
"#,
        "MER_TYP_078",
    );
    assert_compiler_error(
        r#"
fn main()
    let up = "abc".to_upper
    println(up())
"#,
        "MER_TYP_078",
    );
    assert_compiler_error(
        r#"
fn apply(f fn() int) int
    return f()

fn main()
    let t = "abc"
    println(f"{apply(t.length)}")
"#,
        method_value,
    );
}

/// A method of a list, a map, a set, an array or a tuple read without a
/// call is refused the same way.
#[test]
fn a_collection_method_read_as_a_value_is_refused() {
    assert_compiler_error(
        r#"
use system.collections.list

fn main()
    var xs = List([1, 2])
    let f = xs.push
    f(3)
"#,
        "the method `push` is read as a value, but a method can only be called",
    );
    assert_compiler_error(
        r#"
fn main()
    let m = {"a": 1}
    let g = m.get
    println(f"{g('a') ?? 0}")
"#,
        "MER_TYP_078",
    );
    assert_compiler_error(
        r#"
fn main()
    let s = {1, 2}
    let n = s.length
    println(f"{n()}")
"#,
        "MER_TYP_078",
    );
    assert_compiler_error(
        r#"
use system.collections.array

fn main()
    let a = Array<int, 4>()
    let n = a.length
    println(f"{n()}")
"#,
        "MER_TYP_078",
    );
    assert_compiler_error(
        r#"
fn main()
    let t = (1, 2, 3)
    let n = t.length
    println(f"{n()}")
"#,
        "MER_TYP_078",
    );
}

/// A string's or a collection's method called, or wrapped in a lambda that
/// calls it, still runs.
#[test]
fn a_called_or_wrapped_library_method_runs() {
    assert_runs_with_output(
        r#"
use system.collections.list

fn apply(f fn() int) int
    return f()

fn main()
    let t = "abc"
    var xs = List([1, 2])
    xs.push(3)
    let n = fn() int: t.length()
    println(f"{t.length()} {apply(n)} {apply(fn() int: xs.length())} {t.contains('b')}")
"#,
        "3 3 3 true",
    );
}
