// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A resource binding handed, bare, to an optional parameter that only lends
//! it is wrapped as a view of the binding, not as a `Some(..)` around a copy
//! of it: the call borrows the binding's own reference, the binding stays the
//! caller's, and its hook runs where the binding's scope ends. A wrap holding
//! a copy would be a second holder for the call, which `MIRI_HOOK_CHECK=1`
//! traps. Every test reads the exact order of the hook's output.

use super::super::utils::*;

const NODE: &str = r#"
class Node
    var val int
    var next Node?
    fn init(v int)
        self.val = v
    fn drop(self)
        println(f"drop {self.val}")
"#;

fn with_node(program: &str) -> String {
    format!("{NODE}\n{program}")
}

#[test]
fn a_function_lent_a_binding_as_an_optional_borrows_it() {
    assert_hook_check_output(
        &with_node(
            r#"
fn peek(n Node?, m Node?) int
    if let Some(x) = n
        return x.val
    return 0

fn main()
    var a = Node(1)
    println(f"sum {peek(a, None)}")
    println("end")
"#,
        ),
        "sum 1\nend\ndrop 1",
    );
}

#[test]
fn a_function_lent_two_bindings_as_optionals_borrows_both() {
    assert_hook_check_output(
        &with_node(
            r#"
fn walk(start Node?, stop Node?) int
    var total = 0
    if let Some(x) = start
        total = total + x.val
    if let Some(y) = stop
        total = total + y.val
    return total

fn main()
    if true
        let a = Node(1)
        let stop = Node(3)
        println(f"walked {walk(a, stop)}")
    println("end")
"#,
        ),
        "walked 4\ndrop 3\ndrop 1\nend",
    );
}

#[test]
fn a_binding_lent_as_an_optional_beside_a_read_of_its_field_is_borrowed() {
    assert_hook_check_output(
        &with_node(
            r#"
fn peek(n Node?, v int) int
    if let Some(x) = n
        return x.val + v
    return v

fn main()
    if true
        let a = Node(2)
        println(f"sum {peek(a, a.val)}")
        println(f"still {a.val}")
    println("end")
"#,
        ),
        "sum 4\nstill 2\ndrop 2\nend",
    );
}

#[test]
fn a_method_lent_a_binding_as_an_optional_borrows_it() {
    assert_hook_check_output(
        &with_node(
            r#"
class Probe
    var seen int
    fn look(n Node?) int
        if let Some(x) = n
            return x.val + self.seen
        return self.seen

fn main()
    if true
        let p = Probe(seen: 10)
        let a = Node(1)
        println(f"looked {p.look(a)}")
    println("end")
"#,
        ),
        "looked 11\ndrop 1\nend",
    );
}

/// Two views of one binding lent to one call each borrow it: the second
/// copies the binding whole while the first is lent, and a copy into a
/// borrow takes no reference of its own.
#[test]
fn a_binding_lent_as_two_optionals_of_one_call_is_borrowed_by_both() {
    assert_hook_check_output(
        &with_node(
            r#"
fn peek(n Node?, m Node?) int
    if let Some(x) = n
        return x.val
    return 0

fn main()
    let a = Node(1)
    println(f"p {peek(a, a)}")
    var total = 0
    for i in 0..3: total = total + peek(a, a)
    println(f"t {total}")
    println("end")
"#,
        ),
        "p 1\nt 3\nend\ndrop 1",
    );
}
