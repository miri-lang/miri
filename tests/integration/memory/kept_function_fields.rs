// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A call through a function value a field holds, `self.cb(h)`, is a call
//! through a function value: it owns every resource it is handed, as a call
//! through a function-typed parameter or a local does, so a method making it
//! keeps the resource it passes. The caller's binding is consumed at the
//! method call, a later use of it is refused, and the hook runs where the
//! function the field holds lets go of it, never at the caller's scope end.
//! A value with no drop hook handed through the field stays the caller's.

use super::super::utils::*;

const RES: &str = r#"
struct Shelf
    slot Res?

class Res
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"drop {self.id}")

fn keep(r Res)
    if true
        let _shelf = Shelf(slot: Some(r))
        println("kept")
    println("leaving keep")

fn look(r Res)
    println(f"look {r.id}")

class Holder
    var cb fn(r Res)
    fn init(cb fn(r Res))
        self.cb = cb
    fn run(h Res)
        self.cb(h)
        println("after cb")

fn run_param(f fn(r Res), h Res)
    f(h)
    println("after cb")
"#;

fn with_res(program: &str) -> String {
    format!("{RES}\n{program}")
}

/// The keeper the field holds releases the argument where its shelf ends,
/// inside the call, exactly as the same call through a parameter does.
#[test]
fn a_keeper_called_through_a_field_releases_the_argument_where_its_owner_ends() {
    let expected = "kept\ndrop 1\nleaving keep\nafter cb\nin block\nafter block";
    assert_heap_guard_output(
        &with_res(
            r#"
fn main()
    let a = Res(1)
    if true
        Holder(keep).run(a)
        println("in block")
    println("after block")
"#,
        ),
        expected,
    );
    assert_heap_guard_output(
        &with_res(
            r#"
fn main()
    let a = Res(1)
    if true
        run_param(keep, a)
        println("in block")
    println("after block")
"#,
        ),
        expected,
    );
}

/// A function that only reads its argument, held by the field, is handed
/// the argument by the call and releases it once it returns, before the
/// method goes on: the call owns what it is handed, whichever body runs.
#[test]
fn a_reader_called_through_a_field_releases_the_argument_once_it_returns() {
    assert_heap_guard_output(
        &with_res(
            r#"
fn main()
    let a = Res(1)
    Holder(look).run(a)
    println("after run")
"#,
        ),
        "look 1\ndrop 1\nafter cb\nafter run",
    );
}

#[test]
fn an_argument_a_method_hands_to_its_field_function_cannot_be_used_again() {
    assert_compiler_error(
        &with_res(
            r#"
fn main()
    let a = Res(1)
    Holder(keep).run(a)
    println(f"{a.id}")
"#,
        ),
        "'a' was consumed by 'Holder.run' and cannot be used again",
    );
}

#[test]
fn an_argument_a_method_hands_to_its_field_function_is_reported_with_its_code() {
    assert_compiler_error(
        &with_res(
            r#"
fn main()
    let a = Res(1)
    Holder(keep).run(a)
    println(f"{a.id}")
"#,
        ),
        "MER_OWN_003",
    );
}

/// The "consumed because" chain names the field the method calls through,
/// as it names a function-typed parameter.
#[test]
fn an_argument_handed_to_a_field_function_names_the_field_in_the_chain() {
    assert_compiler_error(
        &with_res(
            r#"
fn main()
    let a = Res(1)
    Holder(keep).run(a)
    println(f"{a.id}")
"#,
        ),
        "Holder.run \u{2192} passes its argument to dynamic fn 'cb'",
    );
}

/// A method of a class extending the one declaring the field calls through
/// the inherited field and keeps what it passes.
#[test]
fn a_call_through_an_inherited_field_keeps_its_argument() {
    assert_compiler_error(
        &with_res(
            r#"
class Wrapped extends Holder
    fn init(cb fn(r Res))
        super.init(cb)
    fn twice(h Res)
        self.cb(h)

fn main()
    let a = Res(1)
    Wrapped(keep).twice(a)
    println(f"{a.id}")
"#,
        ),
        "'a' was consumed by 'Wrapped.twice' and cannot be used again",
    );
}

/// A struct's function field is called the same way: a function calling
/// through it keeps what it passes.
#[test]
fn a_call_through_a_struct_field_keeps_its_argument() {
    assert_heap_guard_output(
        &with_res(
            r#"
struct Pack
    cb fn(r Res)

fn run_pack(p Pack, h Res)
    p.cb(h)
    println("after cb")

fn main()
    let a = Res(1)
    if true
        run_pack(Pack(cb: keep), a)
        println("in block")
    println("after block")
"#,
        ),
        "kept\ndrop 1\nleaving keep\nafter cb\nin block\nafter block",
    );
}

/// A generic class's function field, instantiated at the resource, keeps
/// what its method passes, as the class written at the resource does.
#[test]
fn a_call_through_a_generic_class_field_keeps_its_argument() {
    assert_heap_guard_output(
        &with_res(
            r#"
class Relay<T>
    var cb fn(r T)
    fn init(cb fn(r T))
        self.cb = cb
    fn run(h T)
        self.cb(h)
        println("after cb")

fn main()
    let a = Res(1)
    if true
        Relay<Res>(keep).run(a)
        println("in block")
    println("after block")
"#,
        ),
        "kept\ndrop 1\nleaving keep\nafter cb\nin block\nafter block",
    );
}

/// A value with no drop hook handed through the field is only lent: the
/// caller still holds it after the method returns.
#[test]
fn a_value_with_no_hook_handed_to_a_field_function_stays_the_callers() {
    assert_heap_guard_output(
        r#"
class Note
    public var id int
    fn init(id int)
        self.id = id

fn read(n Note)
    println(f"read {n.id}")

class Reader
    var cb fn(n Note)
    fn init(cb fn(n Note))
        self.cb = cb
    fn run(n Note)
        self.cb(n)

fn main()
    let n = Note(3)
    Reader(read).run(n)
    println(f"after {n.id}")
"#,
        "read 3\nafter 3",
    );
}
