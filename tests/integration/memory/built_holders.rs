// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Resources bound out of an object, a tuple or a map the expression itself
//! builds, and out of a holder a match arm builds. The holder stays the
//! resource's one owner: the binding borrows it, and the scope the binding
//! lives in releases the holder.

use super::super::utils::{assert_heap_guard_output, assert_runtime_error};

const HOLDERS: &str = r#"
use system.io
use system.collections.list

class Handle
    public var id int
    public var name String
    fn init(id int)
        self.id = id
        self.name = f"n{id}"
    fn drop(self)
        println(f"closed {self.id}")

class Holder
    public var handle Handle
    public var label String
    fn init(id int)
        self.handle = Handle(id)
        self.label = f"holder {id}"

struct Pair
    first Handle
    second Handle

fn pair(n int) (Handle, Handle)
    return (Handle(n), Handle(n + 10))

fn paired(n int) Pair
    return Pair(first: Handle(n), second: Handle(n + 10))

fn handles(n int) [Handle]
    return List([Handle(n), Handle(n + 10)])

fn array(n int) [Handle; 2]
    return [Handle(n), Handle(n + 10)]

fn table(n int) {String: Handle}
    return {"a": Handle(n)}

fn look(handle Handle) int
    return handle.id
"#;

/// The program of `body` beside the functions building holders, run under
/// the heap guard and the single-holder check, printing `expected`.
fn assert_holders(body: &str, expected: &str) {
    assert_heap_guard_output(&format!("{HOLDERS}\n{body}"), expected);
}

#[test]
fn a_binding_of_a_field_of_a_built_object_borrows_it() {
    assert_holders(
        r#"fn main()
    let handle = Holder(1).handle
    println(f"{handle.id}")
    println("done")
"#,
        "1\ndone\nclosed 1",
    );
}

#[test]
fn a_binding_of_a_field_of_a_returned_struct_borrows_it() {
    assert_holders(
        r#"fn main()
    let handle = paired(1).second
    println(f"{handle.id}")
"#,
        "11\nclosed 1\nclosed 11",
    );
}

#[test]
fn a_binding_of_a_slot_of_a_returned_tuple_borrows_it() {
    assert_holders(
        r#"fn main()
    let first = pair(1).0
    let second = pair(2)[1]
    println(f"{first.id} {second.id}")
"#,
        "1 12\nclosed 2\nclosed 12\nclosed 1\nclosed 11",
    );
}

#[test]
fn a_binding_of_a_string_field_outlives_the_object() {
    assert_holders(
        r#"fn main()
    let label = Holder(1).label
    println(label)
"#,
        "closed 1\nholder 1",
    );
}

#[test]
fn a_binding_of_an_entry_of_a_returned_map_borrows_it() {
    assert_holders(
        r#"fn main()
    let handle = table(1)["a"]
    println(f"{handle.id}")
    println("done")
"#,
        "1\ndone\nclosed 1",
    );
}

#[test]
fn a_binding_of_an_entry_of_a_named_map_borrows_it() {
    assert_holders(
        r#"fn main()
    let handles = table(1)
    let handle = handles["a"]
    println(f"{handle.id} {look(handle)}")
    println("done")
"#,
        "1 1\ndone\nclosed 1",
    );
}

#[test]
fn a_binding_of_an_entry_read_by_position_borrows_it() {
    assert_holders(
        r#"fn main()
    let handles = table(1)
    let handle = handles.value_at(0)
    println(f"{handle.id}")
    println("done")
"#,
        "1\ndone\nclosed 1",
    );
}

#[test]
fn a_variable_assigned_out_of_built_holders_closes_what_it_held() {
    assert_holders(
        r#"fn main()
    var handle = Handle(50)
    handle = Holder(1).handle
    println(f"{handle.id}")
    handle = pair(2).1
    println(f"{handle.id}")
    handle = table(3)["a"]
    println(f"{handle.id}")
"#,
        "closed 50\n1\n12\n3\nclosed 3\nclosed 2\nclosed 12\nclosed 1",
    );
}

#[test]
fn a_loop_body_closes_each_built_holder_on_every_pass() {
    assert_holders(
        r#"fn main()
    for i in 0..3
        let field = Holder(i).handle
        if field.id == 1
            continue
        println(f"{field.id}")
    for i in 20..23
        let entry = table(i)["a"]
        if entry.id == 22
            break
        println(f"{entry.id}")
    println("done")
"#,
        "0\nclosed 0\nclosed 1\n2\nclosed 2\n20\nclosed 20\n21\nclosed 21\nclosed 22\ndone",
    );
}

#[test]
fn a_match_arm_lends_out_of_the_collection_it_builds() {
    assert_holders(
        r#"fn chosen(n int)
    let handle = match n
        1: handles(1)[1]
        2: array(2)[0]
        3: Holder(3).handle
        4: pair(4).1
        _: table(5)["a"]
    println(f"got {handle.id}")

fn main()
    for n in 1..6
        chosen(n)
"#,
        "got 11\nclosed 1\nclosed 11\ngot 2\nclosed 2\nclosed 12\ngot 3\nclosed 3\n\
         got 14\nclosed 4\nclosed 14\ngot 5\nclosed 5",
    );
}

#[test]
fn a_match_arm_ending_in_a_block_or_a_conditional_lends_out_of_what_it_builds() {
    assert_holders(
        r#"fn chosen(n int)
    let handle = match n
        1:
            println("block")
            handles(1)[1]
        2: handles(2)[0] if n == 2 else array(9)[0]
        _: match n
            3: handles(3)[0]
            _: Holder(4).handle
    println(f"got {handle.id}")

fn main()
    for n in 1..5
        chosen(n)
"#,
        "block\ngot 11\nclosed 1\nclosed 11\ngot 2\nclosed 2\nclosed 12\n\
         got 3\nclosed 3\nclosed 13\ngot 4\nclosed 4",
    );
}

#[test]
fn a_match_arm_in_a_loop_closes_what_it_built_on_the_pass_that_built_it() {
    assert_holders(
        r#"fn main()
    let own = handles(40)
    for i in 0..3
        let handle = match i
            1: handles(1)[0]
            _: own[0]
        println(f"{i} {handle.id}")
    println("done")
"#,
        "0 40\n1 1\nclosed 1\nclosed 11\n2 40\ndone\nclosed 40\nclosed 50",
    );
}

#[test]
fn a_return_between_the_match_and_the_scope_end_closes_the_holder_once() {
    assert_holders(
        r#"fn chosen(n int) int
    let handle = match n
        1: handles(1)[1]
        2: return 0
        _: Holder(3).handle
    if handle.id == 3
        return 3
    return handle.id

fn main()
    for n in 1..4
        println(f"{chosen(n)}")
"#,
        "closed 1\nclosed 11\n11\n0\nclosed 3\n3",
    );
}

#[test]
fn a_missing_key_of_a_returned_map_stops_the_program() {
    assert_runtime_error(
        &format!("{HOLDERS}\nfn main()\n    let handle = table(1)[\"z\"]\n    println(f\"{{handle.id}}\")\n"),
        "key",
    );
}

/// Arms behind a guard or an alternative, left by `continue`, `break` and
/// the end of the body: each pass closes the one holder it built.
#[test]
fn leaving_a_loop_closes_the_holder_the_taken_arm_built() {
    assert_holders(
        r#"
fn main()
    for i in 0..9
        let handle = match i
            n if n > 3: table(n)["a"]
            0 | 1: handles(i)[1]
            _: pair(i).0
        if i == 1: continue
        println(f"read {handle.id}")
        if i == 4: break
    println("done")
"#,
        "read 10\nclosed 0\nclosed 10\nclosed 1\nclosed 11\nread 2\nclosed 2\nclosed 12\n\
         read 3\nclosed 3\nclosed 13\nread 4\nclosed 4\ndone",
    );
}

/// A `match` that is an arm's value lends to the scope around the outer one.
#[test]
fn a_match_inside_an_arm_lends_past_both_arms() {
    assert_holders(
        r#"
fn main()
    for i in 0..3
        let handle = match i
            0: match i + 1
                1: Holder(1).handle
                _: Holder(2).handle
            _: Holder(3).handle if i == 1 else Holder(4).handle
        println(f"read {handle.id}")
"#,
        "read 1\nclosed 1\nread 3\nclosed 3\nread 4\nclosed 4",
    );
}

/// A string an arm reads off what it built is a value of its own, and the
/// arm releases the rest.
#[test]
fn a_match_arm_reading_a_string_closes_the_holder_at_once() {
    assert_holders(
        r#"
fn main()
    for i in 0..3
        let label = match i
            0: Holder(1).label
            1: handles(2)[0].name
            _: table(3)["a"].name
        println(label)
"#,
        "closed 1\nholder 1\nclosed 2\nclosed 12\nn2\nclosed 3\nn3",
    );
}
