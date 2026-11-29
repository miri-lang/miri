// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A resource stored through a branch value moves on the path that takes the
//! branch, as storing it by name does on every path: `let b = t if c else u`
//! and `let b = match p` with `Some(r): r` leave the stored value one holder,
//! so its hook runs once, where `b` ends. The path that does not take the
//! branch keeps the binding, released where its own scope ends. A later read
//! of the moved binding is refused.

use super::super::utils::*;

const TOKEN: &str = r#"
use system.io

class Token
    public var id int
    fn drop(self)
        println(f"released {self.id}")
"#;

fn with_token(program: &str) -> String {
    format!("{TOKEN}{program}")
}

#[test]
fn a_local_moved_through_a_conditional_is_released_once_on_each_path() {
    assert_runs_with_output(
        &with_token(
            r#"
fn pick(c bool)
    let t = Token(id: 1)
    let b = t if c else Token(id: 0)
    println(f"b {b.id}")

fn main()
    pick(true)
    println("--")
    pick(false)
"#,
        ),
        "b 1\nreleased 1\n--\nb 0\nreleased 0\nreleased 1",
    );
}

#[test]
fn a_local_moved_through_a_nested_conditional_is_released_once() {
    assert_runs_with_output(
        &with_token(
            r#"
fn pick(c bool, d bool)
    let t = Token(id: 3)
    let u = Token(id: 4)
    let b = (t if c else u) if d else Token(id: 0)
    println(f"b {b.id}")

fn main()
    pick(false, true)
    println("--")
    pick(true, false)
"#,
        ),
        "b 4\nreleased 4\nreleased 3\n--\nb 0\nreleased 0\nreleased 4\nreleased 3",
    );
}

#[test]
fn a_local_moved_through_a_conditional_in_a_loop_is_released_each_pass() {
    assert_runs_with_output(
        &with_token(
            r#"
fn main()
    var i = 0
    while i < 2
        let t = Token(id: 20 + i)
        let b = t if i == 0 else Token(id: 30)
        println(f"b {b.id}")
        i = i + 1
"#,
        ),
        "b 20\nreleased 20\nb 30\nreleased 30\nreleased 21",
    );
}

#[test]
fn a_local_assigned_through_a_conditional_is_released_once() {
    assert_runs_with_output(
        &with_token(
            r#"
fn main()
    let c = true
    let t = Token(id: 1)
    var b = Token(id: 0)
    b = t if c else Token(id: 7)
    println(f"b {b.id}")
"#,
        ),
        "released 0\nb 1\nreleased 1",
    );
}

#[test]
fn a_local_stored_in_a_field_through_a_conditional_is_released_once() {
    assert_runs_with_output(
        &with_token(
            r#"
class Holder
    public var t Token

fn store(c bool)
    let t = Token(id: 1)
    var o = Holder(t: Token(id: 0))
    o.t = t if c else Token(id: 7)
    println(f"o {o.t.id}")

fn main()
    store(true)
    println("--")
    store(false)
"#,
        ),
        "released 0\no 1\nreleased 1\n--\nreleased 0\no 7\nreleased 7\nreleased 1",
    );
}

#[test]
fn a_local_returned_through_a_conditional_is_released_by_the_caller() {
    assert_runs_with_output(
        &with_token(
            r#"
fn pick(c bool) Token
    let t = Token(id: 7)
    return t if c else Token(id: 8)

fn main()
    let w = pick(true)
    println(f"w {w.id}")
"#,
        ),
        "w 7\nreleased 7",
    );
}

#[test]
fn reading_a_local_after_moving_it_through_a_conditional_is_refused() {
    assert_refused_at(
        &with_token(
            r#"
fn main()
    let c = true
    let t = Token(id: 1)
    let b = t if c else Token(id: 0)
    println(f"{b.id} {t.id}")
"#,
        ),
        "MER_OWN_003",
        "println(f\"{b.id} {t.id}\")",
    );
}

#[test]
fn a_payload_moved_through_a_match_value_is_released_once_on_each_path() {
    assert_runs_with_output(
        &with_token(
            r#"
fn pick(p Token?)
    let b = match p
        Some(r): r
        None: Token(id: 9)
    println(f"b {b.id}")

fn main()
    pick(Some(Token(id: 1)))
    println("--")
    pick(None)
"#,
        ),
        "b 1\nreleased 1\n--\nb 9\nreleased 9",
    );
}

#[test]
fn a_payload_moved_through_a_block_arm_is_released_once() {
    assert_runs_with_output(
        &with_token(
            r#"
fn main()
    let p Token? = Some(Token(id: 11))
    let b = match p
        Some(r)
            println("got")
            r
        None: Token(id: 0)
    println(f"b {b.id}")
"#,
        ),
        "got\nb 11\nreleased 11",
    );
}

#[test]
fn a_payload_returned_from_a_match_arm_is_released_by_the_caller() {
    assert_runs_with_output(
        &with_token(
            r#"
fn unwrap(p Token?) Token
    match p
        Some(r): return r
        None: return Token(id: 0)

fn main()
    let u = unwrap(Some(Token(id: 5)))
    println(f"u {u.id}")
"#,
        ),
        "u 5\nreleased 5",
    );
}

#[test]
fn reading_an_optional_after_moving_its_payload_through_a_match_value_is_refused() {
    assert_refused_at(
        &with_token(
            r#"
fn main()
    let p Token? = Some(Token(id: 1))
    let b = match p
        Some(r): r
        None: Token(id: 0)
    println(f"{b.id}")
    println(f"{p.is_some()}")
"#,
        ),
        "MER_OWN_003",
        "println(f\"{p.is_some()}\")",
    );
}
