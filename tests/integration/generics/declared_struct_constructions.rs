// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A generic struct constructed where its type is declared takes the type
//! arguments the declaration spells: `Walk(None, 3)` returned from a function
//! declared `Walk<int>` is a `Walk<int>`. A bare `None` among the arguments
//! names no payload, so it binds no type parameter while anything else can:
//! not the declared type, and not another argument written after it.

use super::utils::*;

const WALK: &str = "
struct Walk<T>
    found T?
    remaining int
";

fn with_walk(program: &str) -> String {
    format!("{WALK}\n{program}")
}

#[test]
fn a_bare_none_takes_the_declared_return_type() {
    assert_runs_with_output(
        &with_walk(
            "
fn empty_walk(remaining int) Walk<int>
    Walk(None, remaining)

fn main()
    let w = empty_walk(3)
    println(f\"{w.remaining} {w.found ?? 7}\")
",
        ),
        "3 7",
    );
}

#[test]
fn a_bare_none_takes_the_generic_return_type_in_if_branches_and_match_arms() {
    assert_runs_with_output(
        &with_walk(
            "
use system.collections.list

fn walk<T>(items [T], k int) Walk<T>
    if k > items.length()
        Walk(None, k - items.length())
    else
        Walk(Some(items[k - 1]), 0)

fn pick<T>(items [T], k int) Walk<T>
    match k
        0: Walk(None, 0)
        _: Walk(Some(items[0]), k)

fn main()
    let far = walk(List([1, 2, 3]), 5)
    let near = walk(List([1, 2]), 2)
    let none = pick(List([\"a\"]), 0)
    let some = pick(List([\"a\"]), 4)
    let dash = \"-\"
    println(f\"{far.remaining} {far.found ?? 0} {near.found ?? 0} {none.found ?? dash} {some.found ?? dash} {some.remaining}\")
",
        ),
        "2 0 2 - a 4",
    );
}

#[test]
fn a_bare_none_takes_the_declared_binding_and_parameter_types() {
    assert_runs_with_output(
        &with_walk(
            "
fn remaining_of(walk Walk<String>) int
    walk.remaining + (walk.found ?? \"\").length()

fn main()
    let named Walk<String> = Walk(None, 1)
    let maybe Walk<float>? = Walk(None, 2)
    let held = match maybe
        Some(walk): walk.remaining
        None: 0
    let dash = \"-\"
    println(f\"{named.found ?? dash} {held} {remaining_of(Walk(None, 5))}\")
",
        ),
        "- 2 5",
    );
}

#[test]
fn a_bare_none_waits_for_a_later_argument_to_bind_its_parameter() {
    assert_runs_with_output(
        "
struct Pair<T>
    first T?
    second T

fn main()
    let p = Pair(None, 5)
    let q = Pair(None, \"b\")
    let dash = \"-\"
    println(f\"{p.second} {p.first ?? 0} {q.second} {q.first ?? dash}\")
",
        "5 0 b -",
    );
}

#[test]
fn an_argument_the_declared_type_refuses_names_the_declared_parameter() {
    assert_compiler_error(
        &with_walk(
            "
fn named_walk() Walk<int>
    Walk(Some(\"x\"), 1)

fn main()
    println(f\"{named_walk().remaining}\")
",
        ),
        "Type mismatch for field 'found': expected int?, got String?",
    );
}
