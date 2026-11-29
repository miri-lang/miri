// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A payload of an enum the match holds alone, handed to a keeper, leaves
//! the enum's block by a take: the payload moves out and its hole is left
//! empty — `None` for an optional, a null for a value held as one counted
//! pointer, which only the enum's release, right after, reads. Every payload
//! one call hands over is taken before the enum ends, so each resource keeps
//! one holder.

use super::super::utils::*;

const TOKEN: &str = r#"
use system.io
class Token
    public var id int
    fn drop(self)
        println(f"dropped {self.id}")

class Slot
    public var held Token?

fn shelve(t Token) int
    let s = Slot(held: Some(t))
    println("shelved")
    return 1
"#;

fn with_token(program: &str) -> String {
    format!("{TOKEN}{program}")
}

#[test]
fn a_plain_resource_payload_handed_to_a_keeper_moves_out_of_its_enum() {
    assert_runs_with_output(
        &with_token(
            r#"
enum Pair
    Two(Token, int)
    One(Token)

fn main()
    let p = Pair.One(Token(id: 7))
    match p
        Pair.One(r): println(f"{shelve(r)}")
        Pair.Two(_, _): println("two")
    println("end")
"#,
        ),
        "shelved\ndropped 7\n1\nend",
    );
}

#[test]
fn an_enum_held_in_another_enums_payload_hands_its_optional_payload_over() {
    assert_runs_with_output(
        &with_token(
            r#"
enum TokenBox
    Full(Token?)
    Empty

enum Outer
    Holds(TokenBox)
    Nothing

fn main()
    let o = Outer.Holds(TokenBox.Full(Some(Token(id: 11))))
    match o
        Outer.Holds(e)
            match e
                TokenBox.Full(q)
                    match q
                        Some(r)
                            let _s = shelve(r)
                        None: println("inner none")
                TokenBox.Empty: println("empty")
        Outer.Nothing: println("none")
    println("end")
"#,
        ),
        "shelved\ndropped 11\nend",
    );
}

#[test]
fn two_optional_payloads_of_one_enum_handed_to_one_keeper_move_out_together() {
    assert_runs_with_output(
        &with_token(
            r#"
enum Pair
    Two(Token?, Token?)
    None2

fn both(a Token, b Token) int
    let s = Slot(held: Some(a))
    let t = Slot(held: Some(b))
    return 1

fn main()
    let p = Pair.Two(Some(Token(id: 4)), Some(Token(id: 5)))
    match p
        Pair.Two(Some(a), Some(b)): println(f"both {both(a, b)}")
        Pair.Two(_, _): println("partial")
        Pair.None2: println("none")
    println("end")
"#,
        ),
        "dropped 5\ndropped 4\nboth 1\nend",
    );
}

#[test]
fn a_plain_payload_an_arms_alternatives_bind_moves_out_of_its_enum() {
    assert_runs_with_output(
        &with_token(
            r#"
enum Pair
    Two(Token, int)
    One(Token)

fn main()
    let p = Pair.Two(Token(id: 3), 1)
    match p
        Pair.Two(r, _) | Pair.One(r): println(f"{shelve(r)}")
    println("end")
"#,
        ),
        "shelved\ndropped 3\n1\nend",
    );
}
