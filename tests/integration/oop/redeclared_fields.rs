// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A class has one field of each name: its own, or the one a class it extends
//! declares. Declaring the name again is refused, whatever the type, since the
//! instance holds one value under it.

use super::utils::*;
use crate::utils::miri_check_json;

const REDECLARED: &str = "MER_TYP_098";

/// The refusal of `code` at `marker`, which is the only thing reported: a
/// field refused once says nothing further through its uses.
fn assert_only_refusal(
    code: &str,
    marker: &str,
    message: &str,
) -> miri::diagnostics::json::JsonDiagnostic {
    let diagnostic = assert_refused_at(code, REDECLARED, marker);
    assert_eq!(diagnostic.message, message);
    let reported = miri_check_json(code).diagnostics;
    assert_eq!(reported.len(), 1, "{reported:#?}");
    diagnostic
}

#[test]
fn an_inherited_string_redeclared_as_an_int_is_refused() {
    let diagnostic = assert_only_refusal(
        r#"
class A
    var x String
    fn init()
        self.x = "parent"

class B extends A
    var x int
    fn init()
        super.init()

fn main()
    println(f"{B().x + 1}")
"#,
        "    var x int",
        "'B' already has the field 'x', inherited from 'A'",
    );
    let note = (diagnostic.related.first()).expect("a note at the inherited field");
    assert_eq!(note.line, Some(3), "{note:#?}");
    let help = diagnostic.help.unwrap_or_default();
    assert!(
        help.contains("remove this declaration") && help.contains("self.x = ..."),
        "{help}"
    );
}

/// The direction that follows an arbitrary word as a pointer.
#[test]
fn an_inherited_int_redeclared_as_a_string_is_refused() {
    assert_only_refusal(
        r#"
class A
    var x int
    fn init()
        self.x = 12345

class B extends A
    var x String
    fn init()
        super.init()
        self.x = "abc"

fn main()
    let b = B()
    println(b.x)
"#,
        "    var x String",
        "'B' already has the field 'x', inherited from 'A'",
    );
}

/// At the same type the two would share a slot, and the child's starting
/// value would never be used.
#[test]
fn an_inherited_field_redeclared_at_its_own_type_is_refused() {
    assert_only_refusal(
        r#"
class A
    var x = "parent"

class B extends A
    var x = "child"

fn main()
    println(B().x)
"#,
        "\"child\"",
        "'B' already has the field 'x', inherited from 'A'",
    );
}

/// The repair the help names: no second declaration, the value set in `init`.
#[test]
fn an_inherited_field_takes_the_value_the_childs_init_gives_it() {
    assert_runs_with_output(
        r#"
class A
    var x = "parent"

class B extends A
    fn init()
        self.x = "child"

fn main()
    println(f"{A().x} {B().x}")
"#,
        "parent child",
    );
}

/// With no `init`, a call naming the field once used to be told the field
/// had no value.
#[test]
fn a_call_naming_a_redeclared_field_adds_no_report_of_its_own() {
    assert_only_refusal(
        r#"
class A
    var x int

class B extends A
    var x int // again

fn main()
    println(f"{B(x: 4).x}")
"#,
        "    var x int // again",
        "'B' already has the field 'x', inherited from 'A'",
    );
}

#[test]
fn a_field_of_a_grandparent_redeclared_is_refused_naming_the_grandparent() {
    assert_only_refusal(
        r#"
class Root
    var id int
    fn init()
        self.id = 1

class Middle extends Root
    var label = "m"

class Leaf extends Middle
    var id float
    fn init()
        super.init()

fn main()
    println(f"{Leaf().label}")
"#,
        "    var id float",
        "'Leaf' already has the field 'id', inherited from 'Root'",
    );
}

/// The name is taken even where the child cannot read it, so the repair is
/// another name.
#[test]
fn a_private_inherited_field_redeclared_is_refused_with_a_rename() {
    let diagnostic = assert_only_refusal(
        r#"
class A
    private var x int
    fn init()
        self.x = 7
    fn get() int: self.x

class B extends A
    var x String
    fn init()
        super.init()
        self.x = "abc"

fn main()
    println(f"{B().get()}")
"#,
        "    var x String",
        "'B' already has the field 'x', inherited from 'A'",
    );
    let help = diagnostic.help.unwrap_or_default();
    assert!(
        help.contains("another name") && !help.contains("self.x"),
        "{help}"
    );
}

/// Only the class declaring a `let` field sets it, so the help does not send
/// the child to its `init`.
#[test]
fn an_inherited_let_field_redeclared_is_refused_without_an_assignment_to_write() {
    let diagnostic = assert_only_refusal(
        r#"
class A
    let x = "parent"

class B extends A
    let x = "child"

fn main()
    println(B().x)
"#,
        "\"child\"",
        "'B' already has the field 'x', inherited from 'A'",
    );
    let help = diagnostic.help.unwrap_or_default();
    assert!(
        help.contains("remove this declaration") && !help.contains("self.x ="),
        "{help}"
    );
}

#[test]
fn a_field_of_a_generic_parent_redeclared_is_refused() {
    assert_only_refusal(
        r#"
class Box<T>
    var value T
    fn init(v T)
        self.value = v

class Named extends Box<String>
    var value String
    fn init()
        super.init("a")

fn main()
    println(Named().value)
"#,
        "    var value String",
        "'Named' already has the field 'value', inherited from 'Box'",
    );
}

/// The parent may be written below the child.
#[test]
fn a_parent_declared_after_the_child_is_seen() {
    assert_only_refusal(
        r#"
class B extends A
    var x int

class A
    var x = "parent"

fn main()
    println("unreached")
"#,
        "    var x int",
        "'B' already has the field 'x', inherited from 'A'",
    );
}

#[test]
fn every_class_of_a_chain_redeclaring_a_field_is_refused_against_the_first() {
    let code = r#"
class A
    var x int

class B extends A
    var x int

class C extends B
    var x int

fn main()
    println("unreached")
"#;
    let reported: Vec<_> = (miri_check_json(code).diagnostics.into_iter())
        .map(|found| (found.line, found.message))
        .collect();
    assert_eq!(
        reported,
        [
            (
                Some(6),
                "'B' already has the field 'x', inherited from 'A'".to_string()
            ),
            (
                Some(9),
                "'C' already has the field 'x', inherited from 'A'".to_string()
            ),
        ]
    );
}

/// The note places the inherited field by its module: the two files do not
/// share positions.
#[test]
fn a_field_of_a_parent_in_another_module_redeclared_is_refused() {
    let report = check_project_report(&[
        (
            "main.mi",
            r#"
use local.base

class Child extends Base
    var x String
    fn init()
        super.init()

fn main()
    println(Child().x)
"#,
        ),
        (
            "base.mi",
            r#"
public class Base
    public var x int
    public fn init()
        self.x = 3
"#,
        ),
    ]);
    assert_eq!(report.matches("error[").count(), 1, "{report}");
    for part in [
        "error[MER_TYP_098]",
        "main.mi:5:9",
        "'Child' already has the field 'x', inherited from 'Base'",
        "'Base' of module 'local.base' declares it",
    ] {
        assert!(report.contains(part), "{part} is not in:\n{report}");
    }
    assert!(!report.contains("base.mi:"), "{report}");
}

#[test]
fn a_redeclaration_inside_an_imported_module_is_refused() {
    assert_project_compiler_error(
        &[
            (
                "main.mi",
                "\nuse local.shapes\n\nfn main()\n    println(Leaf().name())\n",
            ),
            (
                "shapes.mi",
                r#"
public class Root
    var x = 1

public class Leaf extends Root
    var x = 2
    public fn name() String: "leaf"
"#,
            ),
        ],
        "'Leaf' already has the field 'x', inherited from 'Root'",
    );
}

#[test]
fn a_class_declaring_a_field_twice_is_refused_at_the_second() {
    let diagnostic = assert_only_refusal(
        r#"
class A
    var x int
    var y = 2
    var x String
    fn init()
        self.x = 3

fn main()
    println(f"{A().x} {A().y}")
"#,
        "    var x String",
        "'A' declares the field 'x' twice",
    );
    let note = (diagnostic.related.first()).expect("a note at the first declaration");
    assert_eq!(note.line, Some(3), "{note:#?}");
}

/// Two classes sharing a parent each have their own field of one name, and a
/// field may be named as a method is.
#[test]
fn a_name_is_taken_only_by_a_field_the_class_itself_holds() {
    assert_runs_with_output(
        r#"
class Base
    var id = 1
    fn size() int: 10

class Left extends Base
    var x = "left"
    var size = 2

class Right extends Base
    var x = 5

fn main()
    let left = Left()
    let right = Right()
    println(f"{left.x} {left.size} {left.size()} {right.x} {right.id}")
"#,
        "left 2 10 5 1",
    );
}

/// A class met again going round a cycle of `extends` is not its own parent.
#[test]
fn a_circular_class_is_not_told_it_redeclares_its_own_field() {
    let reported = miri_check_json(
        r#"
class A extends B
    var x int

class B extends A
    var y int

fn main()
    println("unreached")
"#,
    )
    .diagnostics;
    assert!(!reported.is_empty());
    assert!(
        (reported.iter()).all(|found| found.code.as_deref() != Some(REDECLARED)),
        "{reported:#?}"
    );
}
