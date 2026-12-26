// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A closure does not own what it captures, so handing a capture to a keeper
//! inside its body is refused. What a read captures is decided by the binding
//! the read names, never by its spelling: a local of the body, or a name a
//! match arm binds, spelled like a capture is the body's own value, and the
//! body may hand it on.

use super::super::utils::*;

const HANDLE: &str = r#"
class Handle
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"dropped {self.id}")

fn keep(h Handle) Handle
    return h

fn find(id int) Handle?
    return Handle(id)

fn run(g fn())
    g()
"#;

fn with_handle(program: &str) -> String {
    format!("{HANDLE}\n{program}")
}

/// Asserts `program` prints `expected` with each hook running once: under
/// the hook check, and exactly under the heap guard.
fn assert_each_hook_runs_once(program: &str, expected: &str) {
    let program = with_handle(program);
    assert_hook_check_output(&program, expected);
    assert_heap_guard_output(&program, expected);
}

/// Asserts `program` is refused at `marker` for handing on a capture.
fn assert_capture_refused_at(program: &str, marker: &str) {
    let refusal = assert_refused_at(&with_handle(program), "MER_OWN_005", marker);
    assert!(
        (refusal.message).contains("'h' is captured by the closure"),
        "{refusal:#?}"
    );
}

/// A local of the closure's body spelled like a name the body also reads
/// from the scope around it is the body's own: handing it to a keeper is
/// accepted, and the captured value is released with the closure.
#[test]
fn a_local_shadowing_a_capture_is_handed_to_a_keeper() {
    assert_each_hook_runs_once(
        r#"
fn main()
    let h = Handle(1)
    let f = fn()
        println(f"{h.id}")
        let h = Handle(2)
        let k = keep(h)
        println(f"{k.id}")
    run(f)
    println("after")
"#,
        "1\n2\ndropped 2\nafter\ndropped 1",
    );
}

/// A name a match arm binds, spelled like a capture of the closure, is the
/// arm's payload: handing it to a keeper is accepted.
#[test]
fn a_match_binding_shadowing_a_capture_is_handed_to_a_keeper() {
    assert_each_hook_runs_once(
        r#"
fn main()
    let h = Handle(1)
    let f = fn()
        println(f"{h.id}")
        match find(2)
            Some(h): println(f"kept {keep(h).id}")
            None: println("none")
    run(f)
    println("after")
"#,
        "1\nkept 2\ndropped 2\nafter\ndropped 1",
    );
}

/// A closure that never reads the scope's binding, only a match binding of
/// the same spelling, captures nothing: the scope's value stays usable after
/// the closure is created.
#[test]
fn a_match_binding_spelled_like_an_unread_binding_takes_nothing_from_the_scope() {
    assert_each_hook_runs_once(
        r#"
fn main()
    let h = Handle(1)
    let f = fn()
        match find(2)
            Some(h): println(f"kept {keep(h).id}")
            None: println("none")
    run(f)
    println(f"after {h.id}")
"#,
        "kept 2\ndropped 2\nafter 1\ndropped 1",
    );
}

/// A local of a type parameter spelled like a value of that type the body
/// also captures is the body's own at every copy: handed to a keeper where
/// the type is a resource, it is accepted, and each value's hook runs once.
#[test]
fn a_local_of_a_type_parameter_shadowing_a_capture_is_handed_to_a_keeper() {
    assert_each_hook_runs_once(
        r#"
fn keep_any<T>(x T) T
    return x

fn look<T>(_x T)
    println("looked")

fn hold<T>(x T, y T)
    let f = fn(z T)
        look(x)
        let x = z
        let k = keep_any(x)
        look(k)
    f(y)

fn main()
    hold(Handle(1), Handle(2))
    println("after")
"#,
        "looked\nlooked\ndropped 2\ndropped 1\nafter",
    );
}

/// A capture handed to a keeper is still refused.
#[test]
fn a_capture_handed_to_a_keeper_is_refused() {
    assert_capture_refused_at(
        r#"
fn main()
    let h = Handle(1)
    let f = fn()
        println(f"{h.id}")
        let k = keep(h)
        println(f"{k.id}")
    run(f)
"#,
        "let k = keep(h)",
    );
}

/// Past the block a shadowing local is declared in, the name reads the
/// capture again, and handing it on there is refused.
#[test]
fn a_capture_read_past_the_block_of_a_shadowing_local_is_refused() {
    assert_capture_refused_at(
        r#"
fn main()
    let h = Handle(1)
    let f = fn()
        if h.id > 0
            let h = Handle(2)
            println(f"{keep(h).id}")
        println(f"{keep(h).id} again")
    run(f)
"#,
        "again",
    );
}
