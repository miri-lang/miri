// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! `var found = None` names no payload. The binding's first use that does (a
//! store, a return, a branch beside it, a `??` default) types it from its
//! declaration on, and a later store at another type is refused there,
//! pointing at the use that named it. A binding nothing names still compiles,
//! and no message spells its type as anything but `None`.

use super::super::utils::*;
use miri::diagnostics::json::JsonDiagnostic;

/// Every line `diagnostic` shows a reader.
fn shown(diagnostic: &JsonDiagnostic) -> String {
    format!("{diagnostic:?}")
}

fn assert_never_says_void(diagnostic: &JsonDiagnostic) {
    let shown = shown(diagnostic);
    assert!(!shown.contains("void"), "a reader is shown `void`: {shown}");
}

#[test]
fn a_store_names_the_payload() {
    assert_runs_with_output(
        r#"
fn main()
    var found = None
    found = Some(3)
    println(f"{(found ?? 0) + 1}")
"#,
        "4",
    );
}

#[test]
fn a_bare_value_stored_names_the_payload() {
    assert_heap_guard_output(
        r#"
fn main()
    var s = None
    s = "a" + "b"
    println(s ?? "none")
"#,
        "ab",
    );
}

#[test]
fn a_stored_payload_is_released_once() {
    assert_heap_guard_output(
        r#"
class Note
    var k int
    fn init(k int)
        self.k = k
    fn drop(self)
        println(f"dropped {self.k}")

fn main()
    if true
        var s = None
        s = Some(Note(7))
        match s
            Some(n): println(f"{n.k}")
            None: println("none")
    println("end")
"#,
        "7\ndropped 7\nend",
    );
}

#[test]
fn a_return_names_the_payload() {
    assert_runs_with_output(
        r#"
fn find(n int) int?
    var found = None
    for i in 0..n
        if i == 3
            found = i
    return found

fn main()
    println(f"{find(2)} {find(5)}")
"#,
        "None Some(3)",
    );
}

#[test]
fn a_default_names_the_payload() {
    assert_runs_with_output(
        r#"
fn main()
    var found = None
    println(f"{(found ?? 1) + 1}")
"#,
        "2",
    );
}

#[test]
fn a_none_in_a_tuple_and_in_a_list_is_named_by_its_own_store() {
    assert_heap_guard_output(
        r#"
use system.collections.list

fn main()
    var p = (None, None)
    p = (Some(3), Some("a" + "b"))
    match p
        (Some(a), Some(b)): println(f"{a} {b}")
        _: println("no")
    var xs = List([None])
    xs.push(Some("c" + "d"))
    for x in xs
        println(x ?? "none")
"#,
        "3 ab\nnone\ncd",
    );
}

#[test]
fn a_binding_nothing_names_compiles() {
    assert_runs_with_output(
        r#"
fn main()
    let nothing = None
    println("end")
"#,
        "end",
    );
}

#[test]
fn a_store_at_another_type_is_refused_pointing_at_the_store_that_named_it() {
    let diagnostic = assert_refused_at(
        r#"
fn main()
    var found = None
    found = Some(3)
    found = Some("a")
"#,
        "MER_TYP_002",
        "found = Some(\"a\")",
    );
    assert_never_says_void(&diagnostic);
    assert_eq!(diagnostic.related.len(), 1, "{diagnostic:?}");
    assert_eq!(
        diagnostic.related[0].message,
        "`found` was written without a type, and takes it from here"
    );
    assert_eq!(
        diagnostic.related[0].line,
        Some(4),
        "the note names the line that fixed the type"
    );
    let help = diagnostic.help.unwrap_or_default();
    assert!(
        help.contains("declare the type where `found` is first written"),
        "{help}"
    );
}

/// A number written in the source takes the width another store names, so the
/// order of the two stores does not decide.
#[test]
fn a_written_number_takes_the_width_another_store_names_in_either_order() {
    for stores in [
        "found = Some(2)\n    found = Some(1 as i32)",
        "found = Some(1 as i32)\n    found = Some(2)",
    ] {
        assert_type_checks(&format!(
            r#"
fn takes(n i32?)
    println(f"{{n}}")

fn main()
    var found = None
    {stores}
    takes(found)
"#
        ));
    }
}

/// A module binding is read by every function, so no body's use names it.
#[test]
fn a_module_binding_holding_none_is_refused_its_store_without_naming_a_void() {
    let diagnostic = assert_refused_at(
        r#"
var found = None

fn fill()
    found = Some(3)

fn main()
    fill()
"#,
        "MER_TYP_002",
        "found = Some(3)",
    );
    assert_never_says_void(&diagnostic);
    let help = diagnostic.help.unwrap_or_default();
    assert!(help.contains("`int?`"), "the help names the type: {help}");
}

#[test]
fn a_none_read_as_a_plain_value_is_refused_without_naming_a_void() {
    for read in ["let k String = s", "let k int = [s]"] {
        let diagnostic = assert_refused_at(
            &format!("\nfn main()\n    var s = None\n    {read}\n"),
            "MER_TYP_002",
            read,
        );
        assert_never_says_void(&diagnostic);
    }
}

/// An array's size is part of its type, so the empty literal never grows; the
/// message shows the literal, not an element type nothing named.
#[test]
fn an_empty_array_refused_a_longer_one_shows_no_type_parameter() {
    let diagnostic = assert_refused_at(
        r#"
fn main()
    var xs = []
    xs = [1, 2]
"#,
        "MER_TYP_002",
        "xs = [1, 2]",
    );
    let shown = shown(&diagnostic);
    assert!(!shown.contains("[T; 0]"), "{shown}");
    let help = diagnostic.help.unwrap_or_default();
    assert!(
        help.contains("`[int; 2]`") && help.contains("`List`"),
        "{help}"
    );
}

#[test]
fn a_none_returned_as_a_plain_value_is_offered_the_optional_to_declare() {
    let diagnostic = assert_refused_at(
        r#"
fn name() String
    let nothing = None
    return nothing

fn main()
    println(name())
"#,
        "MER_TYP_002",
        "return nothing",
    );
    assert_never_says_void(&diagnostic);
    let help = diagnostic.help.unwrap_or_default();
    assert!(help.contains("return type as `String?`"), "{help}");
}

/// Of the types two stores name, the binding takes the one that holds both.
#[test]
fn a_base_class_and_its_subclass_are_stored_in_either_order() {
    for stores in [
        "f = Some(Dog(k: 1))\n    f = Some(Animal(k: 2))",
        "f = Some(Animal(k: 1))\n    f = Some(Dog(k: 2))",
    ] {
        assert_heap_guard_output(
            &format!(
                r#"
class Animal
    var k int

class Dog extends Animal

fn main()
    var f = None
    {stores}
    match f
        Some(a): println(f"{{a.k}}")
        None: println("none")
"#
            ),
            "2",
        );
    }
}

/// The element of an empty list is named by the same rule.
#[test]
fn an_empty_list_takes_the_wider_of_two_pushed_widths_in_either_order() {
    for pushes in ["xs.push(a)\n    xs.push(b)", "xs.push(b)\n    xs.push(a)"] {
        assert_heap_guard_output(
            &format!(
                r#"
use system.collections.list

fn total(a i32, b i64) i64
    var xs = List([])
    {pushes}
    var sum i64 = 0
    for x in xs
        sum = sum + x
    return sum

fn main()
    println(f"{{total(5 as i32, 7000000000 as i64)}}")
"#
            ),
            "7000000005",
        );
    }
}
