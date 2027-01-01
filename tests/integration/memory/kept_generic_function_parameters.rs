// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A generic function is compiled once for each set of types a call binds,
//! and so is a method declaring type parameters of its own. Each copy owns
//! the parameters it keeps at the types it is compiled at: at a resource the
//! caller hands the value over and the hook runs where the copy's new owner
//! ends, inside the call; at a plain type the copy lends, and the same body
//! runs unchanged. Every test reads the exact order of the hooks' output
//! under the heap guard, with the check that a hooked value never gains a
//! second holder on.

use super::super::utils::*;

const RES: &str = r#"
use system.collections.list

class Res
    var id int
    fn drop(self)
        println(f"drop {self.id}")
"#;

fn with_res(program: &str) -> String {
    format!("{RES}\n{program}")
}

/// A generic function storing its parameter in a list that ends inside the
/// body owns it at a resource: the hook runs where the list ends, before the
/// function returns, for a temporary and for a binding alike. At `int` the
/// same body lends and runs as before.
#[test]
fn a_generic_function_keeping_its_parameter_owns_it_at_a_resource() {
    assert_heap_guard_output(
        &with_res(
            r#"
fn keep_param<T>(x T)
    if true
        var items = List<T>()
        items.push(x)
        println("inner")
    println("leaving keep_param")

fn main()
    keep_param(Res(id: 1))
    let r = Res(id: 2)
    keep_param(r)
    println("after")
    keep_param(5)
    println("end")
"#,
        ),
        "inner\ndrop 1\nleaving keep_param\ninner\ndrop 2\nleaving keep_param\nafter\ninner\nleaving keep_param\nend",
    );
}

/// A generic function returning its parameter hands the caller's value to
/// the result: one holder throughout, whether the call binds the type from
/// the argument or writes it out, and the hook runs where the result's
/// binding ends.
#[test]
fn a_generic_function_returning_its_parameter_hands_it_to_the_result() {
    assert_heap_guard_output(
        &with_res(
            r#"
fn ident<T>(x T) T
    return x

fn main()
    if true
        let b = Res(id: 1)
        let c = ident(b)
        println(f"got {c.id}")
    println("between")
    if true
        let d = Res(id: 2)
        let e = ident<Res>(d)
        println(f"got {e.id}")
    let n = ident(7)
    println(f"int {n}")
"#,
        ),
        "got 1\ndrop 1\nbetween\ngot 2\ndrop 2\nint 7",
    );
}

/// A generic function handing its parameter on to another generic keeper
/// owns it too, so the value travels down both copies and is released
/// where the innermost owner ends.
#[test]
fn a_generic_function_handing_its_parameter_to_a_generic_keeper_owns_it() {
    assert_heap_guard_output(
        &with_res(
            r#"
fn keep_param<T>(x T)
    if true
        var items = List<T>()
        items.push(x)
        println("inner")
    println("leaving inner")

fn forward<T>(x T)
    keep_param(x)
    println("leaving forward")

fn main()
    forward(Res(id: 1))
    println("after")
    forward(2)
    println("end")
"#,
        ),
        "inner\ndrop 1\nleaving inner\nleaving forward\nafter\ninner\nleaving inner\nleaving forward\nend",
    );
}

/// A generic function keeping its parameter on one path only owns it on
/// both: the path keeping it releases it where the list ends, the other
/// where the function ends, before its caller goes on.
#[test]
fn a_generic_function_keeping_its_parameter_on_one_path_releases_it_on_each() {
    assert_heap_guard_output(
        &with_res(
            r#"
fn maybe_keep<T>(x T, keep bool)
    if keep
        var items = List<T>()
        items.push(x)
        println("kept")
    println("leaving")

fn main()
    maybe_keep(Res(id: 1), true)
    println("after first")
    maybe_keep(Res(id: 2), false)
    println("after second")
"#,
        ),
        "kept\ndrop 1\nleaving\nafter first\nleaving\ndrop 2\nafter second",
    );
}

/// A method declaring a type parameter of its own owns what it keeps at a
/// resource, called on an instance or as a static method: the hook runs
/// inside the method. At `int` it lends.
#[test]
fn a_method_keeping_its_own_type_parameter_owns_it_at_a_resource() {
    assert_heap_guard_output(
        &with_res(
            r#"
class Keeper
    var n int
    fn keep<T>(x T)
        if true
            var items = List<T>()
            items.push(x)
            println("inner")
        println("leaving keep")
    static fn take<T>(x T)
        if true
            var items = List<T>()
            items.push(x)
            println("inner static")
        println("leaving static")

fn main()
    let k = Keeper(n: 1)
    k.keep(Res(id: 1))
    let r = Res(id: 2)
    k.keep(r)
    k.keep(5)
    Keeper.take(Res(id: 3))
    Keeper.take(4)
    println("end")
"#,
        ),
        "inner\ndrop 1\nleaving keep\ninner\ndrop 2\nleaving keep\ninner\nleaving keep\ninner static\ndrop 3\nleaving static\ninner static\nleaving static\nend",
    );
}

/// A function handing its resource parameter to a generic keeper whose type
/// arguments the call writes out keeps the parameter as one naming them
/// bare does, so the caller's binding is consumed and a later use refused.
#[test]
fn a_parameter_handed_to_a_generic_keeper_with_written_type_arguments_is_kept() {
    assert_compiler_error(
        &with_res(
            r#"
fn keep_it<T>(x T)
    var items = List<T>()
    items.push(x)

fn outer(r Res)
    keep_it<Res>(r)

fn main()
    let r = Res(id: 1)
    outer(r)
    println(f"{r.id}")
"#,
        ),
        "MER_OWN_003",
    );
}

/// The function handing its parameter to a generic keeper whose type
/// arguments the call writes out owns it, and hands it on: the hook runs
/// inside the keeper.
#[test]
fn a_parameter_handed_to_a_generic_keeper_with_written_type_arguments_is_released_by_it() {
    assert_heap_guard_output(
        &with_res(
            r#"
fn keep_it<T>(x T)
    if true
        var items = List<T>()
        items.push(x)
        println("inner")
    println("leaving keep_it")

fn outer(r Res)
    keep_it<Res>(r)
    println("leaving outer")

fn main()
    outer(Res(id: 1))
    println("end")
"#,
        ),
        "inner\ndrop 1\nleaving keep_it\nleaving outer\nend",
    );
}

/// Asserts `source` prints `expected` with the heap guard silent and with
/// one holder per hooked value.
fn assert_one_holder_output(source: &str, expected: &str) {
    assert_heap_guard_output(source, expected);
    assert_hook_check_output(source, expected);
}

/// A generic function relaying a parameter to another that keeps it, beside
/// an `out` parameter the callee's default reads, owns it at a resource and
/// hands it on by `move`: the kept value has one holder, the caller's `out`
/// binding stays its own, and each hook runs once where its owner ends. At
/// `int` and `String` the same bodies share the values.
#[test]
fn a_generic_relay_hands_a_kept_parameter_on_beside_an_out_parameter() {
    assert_one_holder_output(
        &with_res(
            r#"
fn keep_both<T>(r out T, keep T = r) List<T>
    List([keep])

fn relay<T>(v out T, other T) List<T>
    return keep_both(out v, other)

fn main()
    var c = Res(id: 3)
    let kept = relay(out c, Res(id: 9))
    println(f"{c.id} {kept[0].id}")
    var n = 3
    let ints = relay(out n, 9)
    println(f"{n} {ints[0]}")
    var s = "a"
    let strs = relay(out s, "b")
    println(f"{s} {strs[0]}")
"#,
        ),
        "3 9\n3 9\na b\ndrop 9\ndrop 3",
    );
}

/// A generic function storing its parameter in a list it builds, of the
/// parameter's type or of its optional, moves it in at a resource, for a
/// temporary and for a binding alike, and the hook runs where the list ends.
/// At `int` and `String` the same body stores a shared value.
#[test]
fn a_generic_function_storing_its_parameter_in_a_local_list_moves_it_in() {
    for element in ["T", "T?"] {
        let program = format!(
            r#"
fn put<T>(x T) int
    var l = List<{element}>()
    l.push(x)
    println("pushed")
    return l.length()

fn main()
    let a = put(Res(id: 9))
    let t = Res(id: 7)
    let b = put(t)
    println(f"{{a}} {{b}}")
    let n = put(5)
    let w = put("s")
    println(f"{{n}} {{w}}")
"#
        );
        assert_one_holder_output(
            &with_res(&program),
            "pushed\ndrop 9\npushed\ndrop 7\n1 1\npushed\npushed\n1 1",
        );
    }
}
