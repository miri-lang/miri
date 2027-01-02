// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A resource variable an earlier pass of a loop, or a branch, may have left
//! borrowing a value a collection holds: `held` owns a value where the loop
//! is entered, and `held = c` binds it to an element from the second pass on.
//! One loop body serves every pass, so what it does with `held` is judged for
//! all of them. A keeper is refused `held` with the repair its place has, a
//! function passed for a parameter the body calls with `held` may not keep it,
//! and `held.drop()` is refused; reading `held` is accepted, each value then
//! having one holder and its hook running once. Only a path that goes on to
//! the next pass counts, so what a pass does right before `break` is judged
//! after the loop alone.

use super::super::utils::*;

const PRELUDE: &str = r#"use system.collections.list

class Conn
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"closed {self.id}")

class Shelf
    var kept List<Conn>
    fn init()
        self.kept = List<Conn>()
    fn keep(c Conn) bool
        self.kept.push(c)
        return true

fn three() List<Conn>
    var l = List<Conn>()
    l.push(Conn(1))
    l.push(Conn(2))
    l.push(Conn(3))
    return l

fn stash(c Conn) bool
    let shelf = Shelf()
    return shelf.keep(c)
"#;

/// `body`, its first line blank and the others indented by `by` levels.
fn indented(body: &str, by: usize) -> String {
    let margin = "    ".repeat(by);
    (body.lines().filter(|line| !line.trim().is_empty()))
        .map(|line| format!("{margin}{line}\n"))
        .collect()
}

/// A program whose `Pool.count` runs `body`, calling its parameter `f` with
/// the resources the body holds and adding to `n`, and whose `main` passes
/// `passed` for `f`.
fn counting(body: &str, passed: &str) -> String {
    format!(
        r#"{PRELUDE}
class Pool
    var items List<Conn>
    fn init()
        self.items = three()
    fn count(f fn(Conn) bool) int
        var n = 0
{}        return n

fn main()
    let pool = Pool()
    let shelf = Shelf()
    println(f"counted {{pool.count({passed})}}")
"#,
        indented(body, 2)
    )
}

const KEEPING_CLOSURE: &str = "fn(c Conn) bool: shelf.keep(c)";
const READING_CLOSURE: &str = "fn(c Conn) bool: c.id > 1";

/// Asserts that `body` may be passed no function keeping what it is called
/// with, a closure or a named one.
fn assert_keeping_refused(body: &str) {
    for keeper in [KEEPING_CLOSURE, "stash"] {
        assert_refused_at(&counting(body, keeper), "MER_OWN_009", "pool.count(");
    }
}

/// Asserts that `body` may be passed no function keeping what it is called
/// with, and runs to `expected` with one reading it.
fn assert_lends(body: &str, expected: &str) {
    assert_keeping_refused(body);
    assert_heap_guard_output(&counting(body, READING_CLOSURE), expected);
}

/// A program whose `main` runs `body` over `l`, a list of three resources.
fn walking(body: &str) -> String {
    format!(
        "{PRELUDE}\nfn main()\n    let l = three()\n    let shelf = Shelf()\n{}    println(\"end\")\n",
        indented(body, 1)
    )
}

/// Asserts `body` is refused handing `held` to the keeper at `marker`.
fn assert_keeper_refused(body: &str, marker: &str) {
    assert_refused_at(&walking(body), "MER_OWN_008", marker);
}

#[test]
fn a_function_called_before_the_rebinding_is_lent_what_the_pass_before_bound() {
    assert_lends(
        r#"
var held = Conn(9)
for c in self.items
    if f(held): n += 1
    held = c
"#,
        "closed 9\ncounted 2\nclosed 1\nclosed 2\nclosed 3",
    );
}

#[test]
fn a_function_called_after_the_rebinding_is_lent_the_element() {
    assert_lends(
        r#"
var held = Conn(9)
for c in self.items
    held = c
    if f(held): n += 1
"#,
        "closed 9\ncounted 2\nclosed 1\nclosed 2\nclosed 3",
    );
}

#[test]
fn a_while_loop_lends_what_the_pass_before_bound() {
    assert_keeping_refused(
        r#"
var held = Conn(9)
var i = 0
while i < self.items.length()
    if f(held): n += 1
    held = self.items[i]
    i += 1
"#,
    );
}

#[test]
fn a_while_condition_lends_what_the_pass_before_bound() {
    assert_keeping_refused(
        r#"
var held = Conn(9)
var i = 0
while i < 3 and f(held)
    held = self.items[2 - i]
    i += 1
    n += 1
"#,
    );
}

#[test]
fn a_loop_testing_after_its_body_lends_what_the_pass_before_bound() {
    assert_keeping_refused(
        r#"
var held = Conn(9)
var i = 0
do
    if f(held): n += 1
    held = self.items[i]
    i += 1
while i < 3
"#,
    );
}

#[test]
fn an_endless_loop_left_by_a_break_lends_what_the_pass_before_bound() {
    assert_keeping_refused(
        r#"
var held = Conn(9)
var i = 0
forever
    if i == 3: break
    if f(held): n += 1
    held = self.items[i]
    i += 1
"#,
    );
}

#[test]
fn an_inner_loop_lends_what_a_pass_of_either_loop_bound() {
    assert_keeping_refused(
        r#"
var held = Conn(9)
for i in 0..2
    for c in self.items
        if f(held): n += 1
        held = c
"#,
    );
}

#[test]
fn an_outer_loop_lends_what_its_inner_loop_bound() {
    assert_keeping_refused(
        r#"
var held = Conn(9)
for i in 0..2
    if f(held): n += 1
    for c in self.items
        held = c
"#,
    );
}

#[test]
fn a_match_arm_inside_a_loop_lends_what_the_pass_before_bound() {
    assert_lends(
        r#"
var held = Conn(9)
for c in self.items
    match c.id
        2: n += 5
        _:
            if f(held): n += 1
            held = c
"#,
        "closed 9\ncounted 6\nclosed 1\nclosed 2\nclosed 3",
    );
}

/// What a pass leaves may reach another variable on the next: `a` borrows
/// from the third pass on.
#[test]
fn a_borrow_handed_from_variable_to_variable_reaches_the_call_passes_later() {
    assert_keeping_refused(
        r#"
var a = Conn(8)
var b = Conn(9)
for c in self.items
    if f(a): n += 1
    a = b
    b = c
"#,
    );
}

/// The statement and the expression form of an `if` get one answer: a
/// variable declared in the loop owns its value whenever the condition runs,
/// whatever a branch then binds it to.
#[test]
fn a_branch_binding_a_variable_of_the_pass_leaves_its_condition_owning_it() {
    let statement = r#"
for c in self.items
    var held = Conn(10 + c.id)
    if f(held)
        held = c
        n += 1
"#;
    let expression = r#"
for c in self.items
    var held = Conn(10 + c.id)
    let step = if f(held)
        held = c
        1
    else
        0
    n += step
"#;
    for body in [statement, expression] {
        assert_heap_guard_output(
            &counting(body, KEEPING_CLOSURE),
            "counted 3\nclosed 11\nclosed 12\nclosed 13\nclosed 1\nclosed 2\nclosed 3",
        );
        assert_heap_guard_output(
            &counting(body, READING_CLOSURE),
            "closed 11\nclosed 12\nclosed 13\ncounted 3\nclosed 1\nclosed 2\nclosed 3",
        );
    }
}

/// Declared around the loop, the variable is what the branch of the pass
/// before bound, in both forms.
#[test]
fn a_branch_binding_a_variable_around_the_loop_lends_it_to_the_next_condition() {
    let expected = "closed 9\ncounted 2\nclosed 1\nclosed 2\nclosed 3";
    assert_lends(
        r#"
var held = Conn(9)
for c in self.items
    if f(held)
        held = c
        n += 1
    else
        held = c
"#,
        expected,
    );
    assert_lends(
        r#"
var held = Conn(9)
for c in self.items
    let step = if f(held)
        held = c
        1
    else
        held = c
        0
    n += step
"#,
        expected,
    );
}

/// One branch's rebinding says nothing of the other branch.
#[test]
fn a_branch_binding_an_element_leaves_the_other_branch_owning() {
    assert_heap_guard_output(
        &counting(
            r#"
var held = Conn(9)
if self.items.length() > 5
    held = self.items[0]
else
    if f(held): n += 1
"#,
            KEEPING_CLOSURE,
        ),
        "counted 1\nclosed 9\nclosed 1\nclosed 2\nclosed 3",
    );
}

#[test]
fn a_value_of_its_own_bound_on_every_pass_is_kept_each_time() {
    assert_heap_guard_output(
        &counting(
            r#"
var held = Conn(9)
for c in self.items
    if f(held): n += 1
    held = Conn(10 + c.id)
"#,
            KEEPING_CLOSURE,
        ),
        "closed 13\ncounted 3\nclosed 9\nclosed 11\nclosed 12\nclosed 1\nclosed 2\nclosed 3",
    );
}

/// A struct or a tuple holding a resource, and an optional of either or of
/// the resource itself, are resources too.
#[test]
fn a_list_of_values_holding_a_resource_lends_them_the_same_way() {
    let program = |elements: &str, held: &str, passed: &str| {
        format!(
            r#"{PRELUDE}
struct Seat
    conn Conn
    row int

class Rows
    var items List<{elements}>
    fn init()
        self.items = List<{elements}>()
    fn add(row {elements})
        self.items.push(row)
    fn count(f fn({elements}) bool) int
        var n = 0
        var held {elements} = {held}
        for row in self.items
            if f(held): n += 1
            held = row
        return n

class Racks
    var kept List<{elements}>
    fn init()
        self.kept = List<{elements}>()
    fn keep(row {elements}) bool
        self.kept.push(row)
        return true

fn main()
    let rows = Rows()
    rows.add({held})
    rows.add({held})
    let racks = Racks()
    println(f"counted {{rows.count({passed})}}")
"#
        )
    };
    for (elements, held) in [
        ("Seat", "Seat(Conn(7), 1)"),
        ("(Conn, int)", "(Conn(7), 1)"),
        ("Seat?", "Seat(Conn(7), 1)"),
        ("Conn?", "Conn(7)"),
    ] {
        let keeping = format!("fn(row {elements}) bool: racks.keep(row)");
        assert_refused_at(
            &program(elements, held, &keeping),
            "MER_OWN_009",
            "rows.count(",
        );
        let reading = format!("fn(row {elements}) bool: true");
        assert_heap_guard_output(
            &program(elements, held, &reading),
            "closed 7\ncounted 2\nclosed 7\nclosed 7",
        );
    }
}

/// A class with no `drop` hook has no one owner: a keeper may hold what the
/// list holds.
#[test]
fn a_plain_class_bound_to_an_element_is_kept_beside_the_list() {
    let source = counting(
        r#"
var held = Conn(9)
for c in self.items
    if f(held): n += 1
    held = c
"#,
        KEEPING_CLOSURE,
    );
    let hook = "    fn drop(self)\n        println(f\"closed {self.id}\")\n";
    assert!(source.contains(hook), "the prelude declares the hook");
    assert_heap_guard_output(&source.replace(hook, ""), "counted 3");
}

#[test]
fn a_keeper_called_before_the_rebinding_is_refused_what_the_pass_before_bound() {
    let refusal = assert_refused_at(
        &walking(
            r#"
var held = Conn(9)
for c in l
    shelf.keep(held)
    held = c
"#,
        ),
        "MER_OWN_008",
        "shelf.keep(held)",
    );
    let message = refusal.message.as_str();
    assert!(message.contains("'held'"), "names the value: {message}");
    assert!(message.contains("'l'"), "names its place: {message}");
    assert!(
        message.contains("'Shelf.keep'"),
        "names the keeper: {message}"
    );
}

#[test]
fn a_keeper_in_any_kind_of_loop_is_refused_what_a_pass_bound() {
    let counted = |header: &str, footer: &str| {
        format!(
            "var held = Conn(9)\nvar i = 0\n{header}\n    if i == 3: break\n    shelf.keep(held)\n    held = l[i]\n    i += 1\n{footer}"
        )
    };
    for body in [
        counted("while i < 3", ""),
        counted("until i == 3", ""),
        counted("forever", ""),
        counted("do", "while i < 3"),
    ] {
        assert_keeper_refused(&body, "shelf.keep(held)");
    }
}

#[test]
fn a_keeper_is_refused_what_a_pass_bound_before_going_on_with_continue() {
    assert_keeper_refused(
        r#"
var held = Conn(9)
for c in l
    if c.id < 3
        shelf.keep(held)
        held = c
        continue
    println("three")
"#,
        "shelf.keep(held)",
    );
}

#[test]
fn a_keeper_is_refused_what_a_match_arm_of_the_pass_before_bound() {
    assert_keeper_refused(
        r#"
var held = Conn(9)
for c in l
    match c.id
        2: println("two")
        _:
            shelf.keep(held)
            held = c
"#,
        "shelf.keep(held)",
    );
}

#[test]
fn a_keeper_is_refused_a_borrow_handed_from_variable_to_variable() {
    assert_keeper_refused(
        r#"
var a = Conn(8)
var b = Conn(9)
for c in l
    shelf.keep(a)
    a = b
    b = c
"#,
        "shelf.keep(a)",
    );
}

/// A borrow bound in a nested block reaches the code after it, whether the
/// block is a branch, an arm or a loop's body, left by its end or a `break`.
#[test]
fn a_keeper_after_a_nested_block_is_refused_what_the_block_may_have_bound() {
    for block in [
        "if l.length() > 1\n    held = l[0]",
        "if l.length() > 1: held = l[0]",
        "match l.length()\n    3:\n        held = l[0]\n        println(\"three\")\n    _: println(\"other\")",
        "for c in l\n    held = c",
        "for c in l\n    if c.id == 2\n        held = c\n        break",
    ] {
        assert_keeper_refused(
            &format!("var held = Conn(9)\n{block}\nshelf.keep(held)"),
            "shelf.keep(held)",
        );
    }
}

#[test]
fn a_function_value_called_in_a_loop_is_refused_what_the_pass_before_bound() {
    assert_keeper_refused(
        r#"
let f = fn(c Conn) bool: shelf.keep(c)
var held = Conn(9)
for c in l
    f(held)
    held = c
"#,
        "f(held)",
    );
}

#[test]
fn dropping_a_variable_an_earlier_pass_bound_to_an_element_is_refused() {
    for body in [
        "for c in l\n    held.drop()\n    held = c",
        "for c in l\n    if c.id == 2\n        held = c\n        break\nheld.drop()",
    ] {
        let body = format!("var held = Conn(9)\n{body}");
        assert_refused_at(&walking(&body), "MER_OWN_005", "held.drop()");
    }
}

/// A variable bound to what may be borrowed borrows with it: nothing moves,
/// and the value of its own stays where it was held.
#[test]
fn a_variable_bound_to_one_an_earlier_pass_left_borrowing_borrows_with_it() {
    assert_heap_guard_output(
        &walking(
            r#"
var held = Conn(9)
for c in l
    let seen = held
    println(f"seen {seen.id}")
    held = c
"#,
        ),
        "seen 9\nclosed 9\nseen 1\nseen 2\nend\nclosed 1\nclosed 2\nclosed 3",
    );
}

/// A keeper on a path that leaves the loop, or reached only while the
/// variable still owns, is accepted, whether named or passed for `f`.
#[test]
fn a_keeper_reached_only_while_the_variable_owns_is_accepted() {
    assert_builds(&counting(
        r#"
var held = Conn(9)
for c in self.items
    if c.id == 2
        if f(held): n += 1
        held = c
        break
"#,
        KEEPING_CLOSURE,
    ));
    assert_heap_guard_output(
        &walking(
            r#"
var held = Conn(9)
for c in l
    if c.id == 2
        shelf.keep(held)
        held = c
        break
"#,
        ),
        "end\nclosed 9\nclosed 1\nclosed 2\nclosed 3",
    );
    assert_heap_guard_output(
        &walking(
            r#"
var held = Conn(9)
for c in l
    let id = c.id
    held = c
    held = Conn(20 + id)
    shelf.keep(held)
    held = Conn(30 + id)
"#,
        ),
        "closed 9\nclosed 31\nclosed 32\nend\nclosed 33\nclosed 21\nclosed 22\nclosed 23\nclosed 1\nclosed 2\nclosed 3",
    );
}

/// Every path giving the variable a value of its own leaves it owning one,
/// though it borrowed before.
#[test]
fn a_keeper_takes_a_value_every_branch_gave_a_variable_that_borrowed() {
    assert_heap_guard_output(
        &walking(
            r#"
var held = l[0]
if l.length() > 1
    held = Conn(7)
else
    held = Conn(8)
shelf.keep(held)
"#,
        ),
        "end\nclosed 7\nclosed 1\nclosed 2\nclosed 3",
    );
}

/// A name the loop's body declares hides the variable around the loop, which
/// keeps what it was bound to before.
#[test]
fn a_name_shadowing_the_variable_leaves_what_the_loop_bound_it_to() {
    assert_keeping_refused(
        r#"
var held = Conn(9)
for c in self.items
    if f(held): n += 1
    held = c
    var held = Conn(20)
    held = Conn(30)
"#,
    );
    assert_keeper_refused(
        r#"
var held = Conn(9)
for c in l
    held = c
    if c.id == 2
        let held = Conn(5)
        println(f"inner {held.id}")
        break
shelf.keep(held)
"#,
        "shelf.keep(held)",
    );
    assert_heap_guard_output(
        &walking(
            r#"
var held = Conn(9)
for c in l
    var held = Conn(20 + c.id)
    held = c
    println(f"inner {held.id}")
shelf.keep(held)
"#,
        ),
        "closed 21\ninner 1\nclosed 22\ninner 2\nclosed 23\ninner 3\nend\nclosed 9\nclosed 1\nclosed 2\nclosed 3",
    );
}

/// A variable of any kind of loop reads what the pass before bound, each value
/// released once: the first at the store replacing it, the elements by their
/// list.
#[test]
fn a_variable_read_in_any_kind_of_loop_is_released_once() {
    let counted = |header: &str, footer: &str| {
        format!(
            "var held = Conn(9)\nvar i = 0\n{header}\n    if i == 3: break\n    println(f\"held {{held.id}}\")\n    held = l[i]\n    i += 1\n{footer}"
        )
    };
    for body in [
        counted("while i < 3", ""),
        counted("until i == 3", ""),
        counted("forever", ""),
        counted("do", "while i < 3"),
    ] {
        assert_heap_guard_output(
            &walking(&body),
            "held 9\nclosed 9\nheld 1\nheld 2\nend\nclosed 1\nclosed 2\nclosed 3",
        );
    }
    assert_heap_guard_output(
        &walking(
            r#"
var held = Conn(9)
for i in 0..2
    println(f"outer {held.id}")
    for c in l
        println(f"held {held.id}")
        held = c
"#,
        ),
        "outer 9\nheld 9\nclosed 9\nheld 1\nheld 2\nouter 3\nheld 3\nheld 1\nheld 2\nend\nclosed 1\nclosed 2\nclosed 3",
    );
}

/// A plain field offers no way to take its value out, so a keeper is handed a
/// counted copy of what the variable reads, and never the value of its own a
/// path bound to the field no longer holds.
#[test]
fn a_keeper_handed_what_a_plain_field_may_hold_takes_no_value_the_variable_lacks() {
    assert_builds(&format!(
        r#"{PRELUDE}
class Holder
    public var conn Conn
    fn init(conn Conn)
        self.conn = conn

fn main()
    let holder = Holder(Conn(5))
    let shelf = Shelf()
    var held = Conn(9)
    if holder.conn.id == 5
        held = holder.conn
    shelf.keep(held)
    println("end")
"#
    ));
}

/// A generic body is judged at the types it is reached at: a resource is
/// refused the keeper, a number is kept each time.
#[test]
fn a_generic_body_is_refused_what_a_pass_bound_only_at_a_resource() {
    let program = |first: &str, list: &str| {
        format!(
            r#"{PRELUDE}
class Keep<T>
    var kept List<T>
    fn init()
        self.kept = List<T>()
    fn keep(value T)
        self.kept.push(value)
    fn size() int: self.kept.length()

fn walk<T>(first T, l List<T>) int
    let store = Keep<T>()
    var held = first
    for value in l
        store.keep(held)
        held = value
    return store.size()

fn main()
    println(f"kept {{walk({first}, {list})}}")
"#
        )
    };
    assert_refused_at(
        &program("Conn(9)", "three()"),
        "MER_OWN_008",
        "store.keep(held)",
    );
    assert_heap_guard_output(&program("9", "List([1, 2, 3])"), "kept 3");
}
