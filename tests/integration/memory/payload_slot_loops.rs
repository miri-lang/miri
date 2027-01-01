// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A loop writing through its binding walks a list held in the payload of an
//! optional bound `Some(var x)`. A write through the binding first makes
//! every value on its path the program's own; the payload of an optional laid
//! out as the payload's own pointer is made its own by storing `Some` of its
//! copy back into the optional, which leaves the walked list where it was.
//! Each program runs as written, a sharer keeps what it held, and a loop that
//! does change the list it walks is still refused.

use super::super::utils::*;

const WALKED_CHANGED: &str = "MER_TYP_100";

/// A holder whose optional child carries a list.
const HOLDERS: &str = r#"
use system.collections.list

struct Leaf
    values [int]

struct Holder
    child Leaf?

fn show(h Holder) String
    match h.child
        Some(x): return f"{x.values[0]} {x.values[1]}"
        None: return "none"
"#;

fn with_holders(program: &str) -> String {
    format!("{HOLDERS}{program}")
}

const SCALED_IN_A_FIELD: &str = r#"
fn main()
    var h = Holder(child: Leaf(values: List([1, 2])))
    match h.child
        Some(var x)
            for v in x.values
                v = v * 10
        None
            println("none")
    println(show(h))
"#;

#[test]
fn a_written_loop_over_a_list_in_a_field_payload_writes_each_element() {
    assert_heap_guard_output(&with_holders(SCALED_IN_A_FIELD), "10 20");
}

#[test]
fn a_written_loop_over_a_list_in_a_field_payload_runs_under_the_hook_check() {
    assert_hook_check_output(&with_holders(SCALED_IN_A_FIELD), "10 20");
}

#[test]
fn a_written_loop_over_a_shared_payload_spares_the_sharer() {
    assert_heap_guard_output(
        &with_holders(
            r#"
fn main()
    var h = Holder(child: Leaf(values: List([1, 2])))
    let kept = h
    match h.child
        Some(var x)
            for v in x.values
                v = v * 10
        None
            println("none")
    println(f"{show(h)} {show(kept)}")
"#,
        ),
        "10 20 1 2",
    );
}

const SCALED_FOR_EACH_HOLDER: &str = r#"
fn scale(slot out Leaf?)
    match slot
        Some(var x)
            for v in x.values
                v = v * 10
        None
            println("none")

fn main()
    var hs = List([Holder(child: Leaf(values: List([1, 2]))), Holder(child: None)])
    for h in hs
        scale(out h.child)
    println(f"{show(hs[0])} {show(hs[1])}")
"#;

#[test]
fn a_written_loop_over_a_payload_handed_out_for_each_holder_writes_each_element() {
    assert_heap_guard_output(&with_holders(SCALED_FOR_EACH_HOLDER), "none\n10 20 none");
}

#[test]
fn a_written_loop_over_a_payload_handed_out_for_each_holder_runs_under_the_hook_check() {
    assert_hook_check_output(&with_holders(SCALED_FOR_EACH_HOLDER), "10 20 none");
}

#[test]
fn a_written_loop_over_a_list_in_an_element_payload_writes_each_element() {
    assert_heap_guard_output(
        &with_holders(
            r#"
fn main()
    var hs = List([Holder(child: None), Holder(child: Leaf(values: List([3, 4])))])
    for i in 0..hs.length()
        match hs[i].child
            Some(var x)
                for v in x.values
                    v = v + 1
            None
                println("none")
    println(f"{show(hs[0])} {show(hs[1])}")
"#,
        ),
        "none\nnone 4 5",
    );
}

#[test]
fn growing_the_list_a_payload_loop_walks_is_refused() {
    assert_compiler_error(
        &with_holders(
            r#"
fn main()
    var h = Holder(child: Leaf(values: List([1, 2])))
    match h.child
        Some(var x)
            for v in x.values
                v = v * 10
                x.values.push(3)
        None
            println("none")
    println(show(h))
"#,
        ),
        WALKED_CHANGED,
    );
}

#[test]
fn replacing_the_payload_a_loop_walks_a_list_of_is_refused() {
    assert_compiler_error(
        &with_holders(
            r#"
fn main()
    var h = Holder(child: Leaf(values: List([1, 2])))
    match h.child
        Some(var x)
            for v in x.values
                v = v * 10
                x = Leaf(values: List([5, 6]))
        None
            println("none")
    println(show(h))
"#,
        ),
        WALKED_CHANGED,
    );
}
