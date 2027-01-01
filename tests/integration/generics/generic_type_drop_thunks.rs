// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A generic struct and a generic enum are released through the same
//! per-instantiation drop thunk a generic class is, so the concrete field a
//! given instantiation stores is the one the thunk decrements.
//!
//! Each of these programs is checked under the heap guard: a missing thunk
//! shows up as a link failure when the element is reached through a collection
//! and as a silently leaked payload when it is not, and only running the guard
//! separates a thunk that exists from one that releases the right field.

use super::utils::*;

const HOLDER: &str = r#"
use system.collections.list

enum Holder<T>
    One(T)
    Two(T, T)

    fn size() int
        match self
            Holder.One(_): 1
            Holder.Two(_, _): 2
"#;

fn with_holder(main: &str) -> String {
    format!("{HOLDER}\n{main}")
}

#[test]
fn a_generic_struct_with_a_collection_field_links_and_reads_it_back() {
    assert_heap_guard_output(
        r#"
use system.collections.list

struct Bag<T>
    items List<T>

fn main()
    var b = Bag<String>(items: List<String>())
    b.items.push("a" + "b")
    b.items[0] = "e" + "f"
    println(b.items[0])
"#,
        "ef",
    );
}

#[test]
fn a_generic_struct_releases_the_managed_field_of_its_instantiation() {
    assert_heap_guard_output(
        r#"
struct Wrapper<T>
    value T

fn main()
    let s = Wrapper<String>(value: "h" + "i")
    println(s.value)
"#,
        "hi",
    );
}

#[test]
fn a_generic_struct_at_a_scalar_argument_keeps_its_field_intact() {
    assert_heap_guard_output(
        r#"
struct Wrapper<T>
    value T

fn main()
    let w = Wrapper<int>(value: 42)
    println(f"{w.value}")
"#,
        "42",
    );
}

#[test]
fn a_generic_struct_held_in_a_list_releases_its_elements() {
    assert_heap_guard_output(
        r#"
use system.collections.list

struct Wrapper<T>
    value T

fn main()
    var xs = List<Wrapper<String>>()
    xs.push(Wrapper<String>(value: "o" + "n"))
    xs.push(Wrapper<String>(value: "t" + "w"))
    println(f"{xs.length()} {xs[0].value}")
"#,
        "2 on",
    );
}

#[test]
fn a_generic_enum_in_a_list_links_and_answers_its_method() {
    assert_heap_guard_output(
        &with_holder(
            r#"
fn main()
    let a Holder<int> = Holder.Two(1, 2)
    var out = List<Holder<int>>()
    out.push(a)
    println(f"{out.length()} {out[0].size()}")
"#,
        ),
        "1 2",
    );
}

#[test]
fn a_generic_enum_with_a_managed_payload_in_a_list_releases_it() {
    assert_heap_guard_output(
        &with_holder(
            r#"
fn main()
    let a Holder<String> = Holder.One("h" + "i")
    var out = List<Holder<String>>()
    out.push(a)
    println(f"{out.length()} {out[0].size()}")
"#,
        ),
        "1 1",
    );
}

#[test]
fn a_generic_enum_in_a_set_releases_its_elements() {
    assert_heap_guard_output(
        &with_holder(
            r#"
use system.collections.set

fn main()
    var s = Set<Holder<int>>()
    s.add(Holder.One(3))
    println(f"{s.length()}")
"#,
        ),
        "1",
    );
}

#[test]
fn a_generic_enum_as_a_map_value_releases_its_entries() {
    assert_heap_guard_output(
        &with_holder(
            r#"
use system.collections.map

fn main()
    var m = Map<int, Holder<String>>()
    m.set(1, Holder.One("h" + "i"))
    let got = m[1]
    println(f"{m.length()} {got.size()}")
"#,
        ),
        "1 1",
    );
}

#[test]
fn a_generic_enum_in_an_array_releases_its_elements() {
    assert_heap_guard_output(
        &with_holder(
            r#"
use system.collections.array

fn main()
    let xs Array<Holder<String>, 2> = [Holder.One("h" + "i"), Holder.Two("a" + "b", "c" + "d")]
    println(f"{xs[0].size()} {xs[1].size()}")
"#,
        ),
        "1 2",
    );
}

#[test]
fn two_instantiations_of_one_generic_enum_each_release_their_own_payload() {
    assert_heap_guard_output(
        &with_holder(
            r#"
fn main()
    var ints = List<Holder<int>>()
    ints.push(Holder.Two(1, 2))
    var texts = List<Holder<String>>()
    texts.push(Holder.One("h" + "i"))
    println(f"{ints[0].size()} {texts[0].size()}")
"#,
        ),
        "2 1",
    );
}

#[test]
fn two_instantiations_of_one_generic_struct_each_release_their_own_field() {
    assert_heap_guard_output(
        r#"
struct Wrapper<T>
    value T

fn main()
    let w = Wrapper<int>(value: 42)
    let s = Wrapper<String>(value: "h" + "i")
    println(f"{w.value} {s.value}")
"#,
        "42 hi",
    );
}

/// A 128-bit argument widens the field it binds and moves every field after
/// it, so the thunk must find the managed field where the instance put it.
#[test]
fn a_generic_struct_at_i128_releases_the_string_after_its_wide_field() {
    assert_heap_guard_output(
        r#"
struct Wide<T>
    v T
    n int
    s String

fn main()
    let a i128 = 170141183460469231731687303715884105727
    let w = Wide<i128>(v: a, n: 7, s: "x" + "y")
    println(f"{w.v == a} {w.n} {w.s}")
"#,
        "true 7 xy",
    );
}

#[test]
fn a_generic_class_at_u128_releases_the_string_after_its_wide_field() {
    assert_heap_guard_output(
        r#"
class Wide<T>
    public v T
    public n int
    public s String

    fn init(v T, n int, s String)
        self.v = v
        self.n = n
        self.s = s

fn main()
    let a u128 = 340282366920938463463374607431768211455
    let w = Wide<u128>(v: a, n: 7, s: "x" + "y")
    println(f"{w.v == a} {w.n} {w.s}")
"#,
        "true 7 xy",
    );
}

/// A nullable argument is the option it stands for: the instance is released
/// at `Option<String>`, and each held string is freed exactly once.
#[test]
fn a_generic_class_at_a_nullable_string_is_released_at_the_option() {
    assert_heap_guard_output(
        r#"
class Cell<T>
    v T
    fn init(v T)
        self.v = v
    public fn get() T
        return self.v

fn main()
    let full = Cell<String?>("a" + "b")
    let empty = Cell<String?>(None)
    let a = full.get() ?? "-"
    let c = empty.get() ?? "-"
    println(f"{a} {c}")
"#,
        "ab -",
    );
}

/// Held at a trait, the instance is released as the class it was built as,
/// at the option its argument stands for.
#[test]
fn a_generic_class_at_a_nullable_string_held_at_a_trait_is_released_at_the_option() {
    assert_heap_guard_output(
        r#"
trait Get<T>
    fn get() T

class Cell<T> implements Get<T>
    v T
    fn init(v T)
        self.v = v
    fn get() T
        return self.v

fn main()
    let held Get<String?> = Cell<String?>("c" + "d")
    println(held.get() ?? "-")
"#,
        "cd",
    );
}

const PAIR: &str = r#"
use system.io
use system.collections.list

struct Pair<T>
    a T
    b int
"#;

fn with_pair(main: &str) -> String {
    format!("{PAIR}\n{main}")
}

/// `Result.Err` leaves the success argument open, so the struct is a
/// `Pair<Result<'T, String>>`; it is released through the thunk of that
/// instantiation, which releases the result and the string it holds.
#[test]
fn a_generic_struct_holding_a_result_whose_success_argument_is_open_releases_it() {
    assert_heap_guard_output(
        &with_pair(
            r#"
fn main()
    let p = Pair(a: Result.Err("x" + "y"), b: 1)
    match p.a
        Result.Ok(_): println("ok")
        Result.Err(e): println(f"err {e} {p.b}")
"#,
        ),
        "err xy 1",
    );
}

/// `Result.Ok` leaves the error argument open: a `Pair<Result<String, 'E>>`.
#[test]
fn a_generic_struct_holding_a_result_whose_error_argument_is_open_releases_it() {
    assert_heap_guard_output(
        &with_pair(
            r#"
fn main()
    let p = Pair(a: Result.Ok("s" + "t"), b: 1)
    match p.a
        Result.Ok(v): println(f"ok {v} {p.b}")
        Result.Err(_): println("err")
"#,
        ),
        "ok st 1",
    );
}

/// Two instances differing only beside the open argument are released by two
/// thunks, each releasing what its own result holds.
#[test]
fn two_generic_structs_holding_results_open_beside_different_payloads_release_each() {
    assert_heap_guard_output(
        &with_pair(
            r#"
fn main()
    let s = Pair(a: Result.Err("x" + "y"), b: 1)
    let l = Pair(a: Result.Err(List([1, 2])), b: 2)
    match s.a
        Result.Ok(_): println("ok")
        Result.Err(e): println(f"err {e} {s.b}")
    match l.a
        Result.Ok(_): println("ok")
        Result.Err(e): println(f"err {e.length()} {l.b}")
"#,
        ),
        "err xy 1\nerr 2 2",
    );
}

/// The result holds a class with a drop hook: the struct's release runs it
/// once.
#[test]
fn a_generic_struct_holding_a_result_whose_success_argument_is_open_drops_its_payload_once() {
    assert_heap_guard_output(
        r#"
use system.io

class Hook
    var id int
    fn drop(self)
        println(f"drop {self.id}")

struct Pair<T>
    a T
    b int

fn main()
    let p = Pair(a: Result.Err(Hook(id: 7)), b: 1)
    match p.a
        Result.Ok(_): println("ok")
        Result.Err(e): println(f"err {e.id} {p.b}")
"#,
        "err 7 1\ndrop 7",
    );
}

/// One generic struct inside another: the open argument sits two arguments
/// deep.
#[test]
fn a_generic_struct_inside_another_holding_a_result_whose_success_argument_is_open_releases_it() {
    assert_heap_guard_output(
        &with_pair(
            r#"
struct Outer<U>
    p U

fn main()
    let o = Outer(p: Pair(a: Result.Err("x" + "y"), b: 1))
    match o.p.a
        Result.Ok(_): println("ok")
        Result.Err(e): println(f"err {e} {o.p.b}")
"#,
        ),
        "err xy 1",
    );
}

/// A generic enum's payload holding the result.
#[test]
fn a_generic_enum_holding_a_result_whose_success_argument_is_open_releases_it() {
    assert_heap_guard_output(
        r#"
use system.io

enum Wrap<T>
    W(T)
    Empty

fn main()
    let w = Wrap.W(Result.Err("x" + "y"))
    match w
        Wrap.W(r)
            match r
                Result.Ok(_): println("ok")
                Result.Err(e): println(f"err {e}")
        Wrap.Empty: println("empty")
"#,
        "err xy",
    );
}

/// The struct as a list element, released by the list's element thunk.
#[test]
fn a_list_of_generic_structs_holding_a_result_whose_success_argument_is_open_releases_them() {
    assert_heap_guard_output(
        &with_pair(
            r#"
fn main()
    let l = List([Pair(a: Result.Err("x" + "y"), b: 1)])
    match l[0].a
        Result.Ok(_): println("ok")
        Result.Err(e): println(f"err {e} {l.length()}")
"#,
        ),
        "err xy 1",
    );
}

/// The struct held in an optional.
#[test]
fn an_optional_generic_struct_holding_a_result_whose_success_argument_is_open_releases_it() {
    assert_heap_guard_output(
        &with_pair(
            r#"
fn main()
    let o = Some(Pair(a: Result.Err("x" + "y"), b: 1))
    if let Some(p) = o
        match p.a
            Result.Ok(_): println("ok")
            Result.Err(e): println(f"err {e} {p.b}")
"#,
        ),
        "err xy 1",
    );
}

/// The struct held in a tuple.
#[test]
fn a_tuple_holding_a_generic_struct_with_a_result_whose_success_argument_is_open_releases_it() {
    assert_heap_guard_output(
        &with_pair(
            r#"
fn main()
    let t = (Pair(a: Result.Err("x" + "y"), b: 1), 2)
    match t.0.a
        Result.Ok(_): println("ok")
        Result.Err(e): println(f"err {e} {t.1}")
"#,
        ),
        "err xy 2",
    );
}

/// In an arm that never runs, the binding has the open argument `'E`, and
/// the struct built from it sits inside another: the outer instance is
/// released by its own thunk, the inner one through the shared body.
#[test]
fn a_generic_struct_inside_another_built_from_an_open_binding_in_a_dead_arm_compiles() {
    assert_heap_guard_output(
        &with_pair(
            r#"
struct Outer<U>
    p U
    label String

fn main()
    let label = "la" + "bel"
    let r = Result.Ok(5)
    match r
        Result.Ok(v): println(f"ok:{v} {label}")
        Result.Err(e)
            let o = Outer(p: Pair(a: e, b: 1), label: label)
            println(f"err:{o.label}")
"#,
        ),
        "ok:5 label",
    );
}

/// An argument standing alone that nothing named (the element of an empty
/// list) leaves the parameter unbound whichever type it came from, so the
/// instance still releases what its other argument holds.
#[test]
fn a_generic_struct_holding_an_empty_list_beside_a_result_releases_the_result() {
    assert_heap_guard_output(
        r#"
use system.collections.list

struct Duo<A, B>
    first [A]
    second B

fn main()
    let d = Duo(first: List([]), second: Result.Err("x" + "y"))
    println(f"{d.first.length()}")
    match d.second
        Result.Ok(_): println("ok")
        Result.Err(e): println(e)
"#,
        "0\nxy",
    );
}
