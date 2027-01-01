// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Resources and strings read through a class field or out of a map entry,
//! and read again past a call that may release what it is handed, or past
//! another resource being rebound. While nothing the call is handed leads
//! back to the value's owner, the binding borrows and the owner stays the one
//! holder; a call handed a second name for the owner ends the borrow, and the
//! binding keeps what it read alive itself.

use super::super::utils::assert_heap_guard_output;

const CELLAR: &str = r#"
use system.io
use system.collections.list

class Bottle
    public var id int
    public var label String
    fn init(id int)
        self.id = id
        self.label = f"n{id}"
    public fn relabel(id int)
        self.label = f"r{id}"
    fn drop(self)
        println(f"closed {self.id}")

class Crate
    public var bottle Bottle
    public var mark String
    fn init(id int)
        self.bottle = Bottle(id)
        self.mark = f"crate {id}"
    public fn refill(id int)
        self.bottle = Bottle(id)
        self.mark = f"crate {id}"

class Cellar
    public var box Crate
    public var count int
    fn init(id int)
        self.box = Crate(id)
        self.count = id

fn bottles(id int) [Bottle]
    return List([Bottle(id), Bottle(id + 10)])

fn refilled(box out Crate) int
    box.refill(88)
    return box.bottle.id

fn counted(count int, box out Crate) int
    box.refill(77)
    return count
"#;

/// The program of `body` beside the cellar's classes, run under the heap
/// guard and the single-holder check, printing `expected`.
fn assert_cellar(body: &str, expected: &str) {
    assert_heap_guard_output(&format!("{CELLAR}\n{body}"), expected);
}

#[test]
fn a_field_stays_borrowed_past_a_call_handed_no_resource() {
    assert_cellar(
        r#"
fn main()
    let box = Crate(1)
    let bottle = box.bottle
    let others = bottles(4)
    println(f"{bottle.id} {others.length()}")
"#,
        "1 2\nclosed 4\nclosed 14\nclosed 1",
    );
}

#[test]
fn a_map_entry_stays_borrowed_past_a_call_handed_no_resource() {
    assert_cellar(
        r#"
fn main()
    let shelf = {"a": Bottle(1)}
    let bottle = shelf["a"]
    let others = bottles(4)
    println(f"{bottle.id} {others.length()}")
"#,
        "1 2\nclosed 4\nclosed 14\nclosed 1",
    );
}

#[test]
fn a_field_and_a_map_entry_stay_borrowed_past_another_resource_being_rebound() {
    assert_cellar(
        r#"
fn main()
    let box = Crate(1)
    let shelf = {"a": Bottle(2)}
    let spare = Bottle(3)
    var other = Bottle(4)
    let bottle = box.bottle
    let entry = shelf["a"]
    other = spare
    println(f"{bottle.id} {entry.id} {other.id}")
"#,
        "closed 4\n1 2 3\nclosed 3\nclosed 2\nclosed 1",
    );
}

/// The call writes the borrowed resource itself, which holds nothing that
/// leads back to its owner.
#[test]
fn a_field_stays_borrowed_past_a_method_writing_the_resource_it_holds() {
    assert_cellar(
        r#"
fn main()
    let box = Crate(1)
    let bottle = box.bottle
    bottle.relabel(3)
    println(f"{bottle.id} {bottle.label} {box.bottle.label}")
"#,
        "1 r3 r3\nclosed 1",
    );
}

/// Another resource of the owner's own type, which nothing ties to it.
#[test]
fn a_field_stays_borrowed_past_a_call_writing_an_unrelated_resource_of_the_same_type() {
    assert_cellar(
        r#"
fn main()
    let box = Crate(1)
    var other = Crate(2)
    let bottle = box.bottle
    other.refill(9)
    let read = refilled(out other)
    println(f"{bottle.id} {read}")
"#,
        "closed 2\nclosed 9\n1 88\nclosed 88\nclosed 1",
    );
}

#[test]
fn a_field_stays_borrowed_past_a_call_on_every_pass_of_a_loop() {
    assert_cellar(
        r#"
fn main()
    let box = Crate(1)
    for i in 0..2
        let bottle = box.bottle
        let others = bottles(i + 4)
        println(f"{bottle.id} {others[0].id}")
"#,
        "1 4\nclosed 4\nclosed 14\n1 5\nclosed 5\nclosed 15\nclosed 1",
    );
}

/// The call writes the crate `cellar` holds, so it releases the string `mark`
/// reads while `cellar` itself is handed over only by a number.
#[test]
fn a_string_outlives_a_call_writing_the_place_it_was_read_from() {
    assert_cellar(
        r#"
fn main()
    var cellar = Cellar(1)
    let mark = cellar.box.mark
    let count = counted(cellar.count, out cellar.box)
    println(f"{mark} {count} {cellar.box.mark}")
"#,
        "closed 1\ncrate 1 1 crate 77\nclosed 77",
    );
}

/// The same through a second name for the crate, read out of the first, with
/// no argument naming the owner.
#[test]
fn a_string_outlives_a_method_called_on_a_second_name_for_its_owner() {
    assert_cellar(
        r#"
fn main()
    let cellar = Cellar(1)
    let first = cellar.box
    let second = first
    let mark = first.mark
    second.refill(5)
    println(f"{mark} {first.mark}")
"#,
        "closed 1\ncrate 1 crate 5\nclosed 5",
    );
}
