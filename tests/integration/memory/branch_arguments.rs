// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A resource handed to a call through a branch value keeps one holder on
//! every path. A lent parameter reads a local, a field or an element on the
//! path that names it and a fresh value, released right after the call, on
//! the path that builds one. A parameter the callee keeps consumes the local
//! on the path that names it, as `let` does, so a later read of that local
//! is refused, and so is one local handed to a keeper by two arguments. Two
//! branch values of one call may both read the same local.

use super::super::utils::*;

const TOKEN: &str = r#"
use system.io

class Token
    public var id int
    fn drop(self)
        println(f"drop {self.id}")

fn look(t Token) int: t.id

fn peek(t Token?) int
    match t
        Some(v): v.id
        None: 0

fn eat(t Token) Token: t

fn keep(t Token?) Token?: t

fn both(a Token, b Token) int: a.id * 10 + b.id

class Pair
    public var a Token
    public var b Token

fn pair(a Token, b Token) Pair: Pair(a: a, b: b)
"#;

fn with_token(program: &str) -> String {
    format!("{TOKEN}{program}")
}

#[test]
fn a_local_lent_beside_a_fresh_value_keeps_one_holder() {
    assert_hook_check_output(
        &with_token(
            r#"
fn main()
    let t = Token(id: 5)
    println(f"{look(t if t.id == 5 else Token(id: 6))}")
    println(f"{look(t if t.id == 4 else Token(id: 6))}")
    println("end")
"#,
        ),
        "5\ndrop 6\n6\nend\ndrop 5",
    );
}

#[test]
fn a_local_lent_beside_a_fresh_optional_keeps_one_holder() {
    assert_hook_check_output(
        &with_token(
            r#"
fn main()
    let t = Token(id: 5)
    let c = t.id == 5
    println(f"{peek(t if c else Some(Token(id: 6)))}")
    println(f"{peek(t if not c else Some(Token(id: 6)))}")
    println("end")
"#,
        ),
        "5\ndrop 6\n6\nend\ndrop 5",
    );
}

#[test]
fn a_local_lent_through_a_match_beside_a_fresh_value_keeps_one_holder() {
    assert_hook_check_output(
        &with_token(
            r#"
fn main()
    let t = Token(id: 5)
    for n in 1..3
        println(f"{look((match n: 1: t, _: Token(id: 6)))}")
    println("end")
"#,
        ),
        "5\ndrop 6\n6\nend\ndrop 5",
    );
}

#[test]
fn a_local_lent_through_a_nested_conditional_keeps_one_holder() {
    assert_hook_check_output(
        &with_token(
            r#"
fn main()
    let t = Token(id: 5)
    for a in 0..3
        println(f"{look(t if a == 0 else (Token(id: 6) if a == 1 else Token(id: 7)))}")
    println("end")
"#,
        ),
        "5\ndrop 6\n6\ndrop 7\n7\nend\ndrop 5",
    );
}

#[test]
fn a_local_lent_beside_a_fresh_value_in_a_loop_keeps_one_holder() {
    assert_hook_check_output(
        &with_token(
            r#"
fn main()
    let t = Token(id: 5)
    for i in 0..3
        println(f"{look(t if i == 1 else Token(id: i))}")
    println("end")
"#,
        ),
        "drop 0\n0\n5\ndrop 2\n2\nend\ndrop 5",
    );
}

#[test]
fn a_local_kept_through_a_conditional_moves_on_its_own_path() {
    assert_hook_check_output(
        &with_token(
            r#"
fn main()
    let t = Token(id: 1)
    let u = Token(id: 2)
    let c = 3 > 2
    let k = eat(t if c else u)
    println(f"{k.id}")
    println("end")
"#,
        ),
        "1\nend\ndrop 1\ndrop 2",
    );
}

#[test]
fn a_local_kept_through_a_match_moves_on_its_own_path() {
    assert_hook_check_output(
        &with_token(
            r#"
fn main()
    let t = Token(id: 1)
    let u = Token(id: 2)
    let n = 2
    let k = eat((match n: 1: t, _: u))
    println(f"{k.id}")
    println("end")
"#,
        ),
        "2\nend\ndrop 2\ndrop 1",
    );
}

#[test]
fn a_local_kept_through_a_conditional_in_a_loop_moves_each_pass() {
    assert_hook_check_output(
        &with_token(
            r#"
fn main()
    for i in 0..2
        let t = Token(id: i)
        let u = Token(id: i + 10)
        let k = eat(t if i == 0 else u)
        println(f"{k.id}")
    println("end")
"#,
        ),
        "0\ndrop 0\ndrop 10\n11\ndrop 11\ndrop 1\nend",
    );
}

#[test]
fn a_local_kept_beside_none_moves_on_its_own_path() {
    assert_hook_check_output(
        &with_token(
            r#"
fn main()
    let t = Token(id: 1)
    let c = 3 > 2
    let k = keep(t if c else None)
    println(f"{peek(k)}")
    println("end")
"#,
        ),
        "1\nend\ndrop 1",
    );
}

#[test]
fn a_local_read_by_two_branch_arguments_of_one_call_keeps_one_holder() {
    assert_hook_check_output(
        &with_token(
            r#"
fn main()
    let t = Token(id: 1)
    let u = Token(id: 2)
    for i in 0..3
        println(f"{both(t if i == 0 else u, t if i == 1 else u)}")
    println("end")
"#,
        ),
        "12\n21\n22\nend\ndrop 2\ndrop 1",
    );
}

#[test]
fn reading_a_local_after_a_keeper_took_it_through_a_conditional_is_refused() {
    assert_refused_at(
        &with_token(
            r#"
fn main()
    let t = Token(id: 1)
    let u = Token(id: 2)
    let c = 3 > 2
    let k = eat(t if c else u)
    println(f"{k.id} {t.id}")
"#,
        ),
        "MER_OWN_003",
        "println(f\"{k.id} {t.id}\")",
    );
}

#[test]
fn a_local_lent_through_a_nested_conditional_beside_a_lent_local_keeps_one_holder() {
    assert_hook_check_output(
        &with_token(
            r#"
fn main()
    let t = Token(id: 5)
    let u = Token(id: 8)
    for a in 0..3
        println(f"{look(t if a == 0 else (u if a == 1 else Token(id: 7)))}")
    println("end")
"#,
        ),
        "5\n8\ndrop 7\n7\nend\ndrop 8\ndrop 5",
    );
}

#[test]
fn a_field_lent_beside_a_fresh_value_keeps_one_holder() {
    assert_hook_check_output(
        &with_token(
            r#"
class Holder
    public var tok Token

fn main()
    let h = Holder(tok: Token(id: 5))
    for a in 0..2
        println(f"{look(h.tok if a == 0 else Token(id: 6))}")
    println("end")
"#,
        ),
        "5\ndrop 6\n6\nend\ndrop 5",
    );
}

#[test]
fn an_element_lent_beside_a_fresh_value_keeps_one_holder() {
    assert_hook_check_output(
        &with_token(
            r#"
fn main()
    let l = [Token(id: 5)]
    for a in 0..2
        println(f"{look(l[0] if a == 0 else Token(id: 6))}")
    println("end")
"#,
        ),
        "5\ndrop 6\n6\nend\ndrop 5",
    );
}

#[test]
fn a_member_read_of_a_branch_value_beside_a_fresh_value_keeps_one_holder() {
    assert_hook_check_output(
        &with_token(
            r#"
fn main()
    let t = Token(id: 5)
    for a in 0..2
        println(f"{(t if a == 0 else Token(id: 6)).id}")
    println("end")
"#,
        ),
        "5\n6\ndrop 6\nend\ndrop 5",
    );
}

#[test]
fn two_branch_values_each_beside_a_fresh_value_keep_one_holder() {
    assert_hook_check_output(
        &with_token(
            r#"
fn main()
    let t = Token(id: 1)
    for i in 0..3
        println(f"{both(t if i == 0 else Token(id: 7), t if i == 1 else Token(id: 8))}")
    println("end")
"#,
        ),
        "drop 8\n18\ndrop 7\n71\ndrop 7\ndrop 8\n78\nend\ndrop 1",
    );
}

#[test]
fn a_fresh_value_kept_beside_a_local_moves_with_it() {
    assert_hook_check_output(
        &with_token(
            r#"
fn main()
    let t = Token(id: 5)
    let c = 1 > 2
    let k = eat(t if c else Token(id: 6))
    println(f"{k.id}")
    println("end")
"#,
        ),
        "6\nend\ndrop 6\ndrop 5",
    );
}

#[test]
fn a_local_handed_to_a_keeper_by_two_branch_values_is_refused() {
    assert_refused_at(
        &with_token(
            r#"
fn main()
    let t = Token(id: 5)
    let u = Token(id: 6)
    let c = 1 > 2
    let p = pair(t if c else u, u if c else t)
    println(f"{p.a.id} {p.b.id}")
"#,
        ),
        "MER_OWN_003",
        "let p = pair(t if c else u, u if c else t)",
    );
}

/// Bodies handing a keeper one local named by both branches of an argument:
/// a method keeping it through a conditional, a match and the block form of
/// a conditional, a function keeping it through a conditional, and a
/// function only reading it.
const SAME_LOCAL: &str = r#"
class Shelf
    var kept Token?
    fn init()
        self.kept = None
    public fn stash(t Token) int
        let id = t.id
        self.kept = t
        return id

fn by_method(c bool) int
    let s = Shelf()
    let t = Token(id: 1)
    let r = s.stash(t if c else t)
    println("method")
    return r

fn by_match(c bool) int
    let s = Shelf()
    let t = Token(id: 2)
    let r = s.stash((match c: true: t, _: t))
    println("match")
    return r

fn by_block(c bool) int
    let s = Shelf()
    let t = Token(id: 3)
    let r = s.stash(if c: t else: t)
    println("block")
    return r

fn by_function(c bool) int
    let t = Token(id: 4)
    let k = eat(t if c else t)
    println("function")
    return k.id

fn by_reading(c bool) int
    let t = Token(id: 5)
    let r = look(t if c else t)
    println(f"read {t.id}")
    return r

fn main()
    for c in [true, false]
        println(f"r {by_method(c)}")
        println(f"r {by_match(c)}")
        println(f"r {by_block(c)}")
        println(f"r {by_function(c)}")
        println(f"r {by_reading(c)}")
    println("end")
"#;

/// The local is handed once, on whichever path runs: the keeper holds its
/// only reference and releases it once, and a function only reading it
/// leaves it the body's, read again and released where its scope ends.
#[test]
fn a_local_named_by_both_branches_of_a_kept_argument_moves_once() {
    let source = with_token(SAME_LOCAL);
    let pass = "method\ndrop 1\nr 1\nmatch\ndrop 2\nr 2\nblock\ndrop 3\nr 3\n\
                function\ndrop 4\nr 4\nread 5\ndrop 5\nr 5\n";
    let expected = format!("{pass}{pass}end");
    assert_heap_guard_output(&source, &expected);
    assert_hook_check_output(&source, &expected);
}

#[test]
fn reading_a_local_after_a_keeper_took_it_through_both_branches_is_refused() {
    assert_refused_at(
        &with_token(
            r#"
fn main()
    let t = Token(id: 1)
    let c = 3 > 2
    let k = eat(t if c else t)
    println(f"{k.id} {t.id}")
"#,
        ),
        "MER_OWN_003",
        "println(f\"{k.id} {t.id}\")",
    );
}
