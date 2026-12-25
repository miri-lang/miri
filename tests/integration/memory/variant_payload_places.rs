// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A name written `var` names a slot in the payload of `Some` and in each
//! element of a tuple that payload holds (`Some((var a, b))`), at any depth
//! of tuples. A write through the name lands in the matched value, which
//! must be a `var` or an `out` parameter; a value another name shares is
//! copied first and that name keeps what it held. Each name is a place of
//! its own, so a write through one leaves its siblings standing, while a
//! write to the matched value ends every one of them. A slot in the payload
//! of any other variant, held as its bytes or as a counted block, is not
//! supported yet and is refused with the copy form as its repair.

use super::super::utils::*;
use crate::utils::miri_run_with_env;

const IMMUTABILITY: &str = "MER_TYP_042";
const PATTERN: &str = "MER_TYP_062";
const ENDED_BY_WRITE: &str = "MER_OWN_011";

/// `Shape` and `Layer` hold only numbers, so each is held as its bytes;
/// `Label` holds a string, so it is held as a counted block.
const SHAPES: &str = r#"
use system.io

enum Shape
    Circle(int)
    Rect(int, int)
    Pair((int, int))
    Empty

enum Layer
    Top(Shape)
    Bottom

enum Label
    Named(String)
    Blank

fn show(s Shape) String
    match s
        Shape.Circle(r): return f"circle {r}"
        Shape.Rect(w, h): return f"rect {w}x{h}"
        Shape.Pair((a, b)): return f"pair {a} {b}"
        Shape.Empty: return "empty"
"#;

fn with_shapes(program: &str) -> String {
    format!("{SHAPES}{program}")
}

#[test]
fn an_element_of_an_optional_tuple_is_written_in_place() {
    assert_heap_guard_output(
        r#"
use system.io

fn main()
    var p (int, String)? = (1, "one")
    match p
        Some((var n, var label))
            n += 1
            label = f"{label}+{n}"
        None
            println("absent")
    match p
        Some((n, label)): println(f"{n} {label}")
        None: println("absent")
"#,
        "2 one+2",
    );
}

#[test]
fn a_counted_element_of_an_optional_tuple_written_in_place_spares_a_sharer() {
    assert_heap_guard_output(
        r#"
use system.io

fn named(n int) String
    return f"item-{n}"

fn main()
    var p (int, String)? = (1, named(1))
    let kept = p
    match p
        Some((var n, var label))
            label = named(n + 1)
        None
            println("absent")
    match p
        Some((_, label)): println(label)
        None: println("absent")
    match kept
        Some((_, label)): println(label)
        None: println("absent")
"#,
        "item-2\nitem-1",
    );
}

#[test]
fn an_element_of_a_nested_tuple_in_an_optional_is_written_in_place() {
    assert_heap_guard_output(
        r#"
use system.io

fn main()
    var p ((int, int), int)? = ((1, 2), 3)
    match p
        Some(((a, var b), var c))
            b += a
            c = b * 10
        None
            println("absent")
    match p
        Some(((a, b), c)): println(f"{a} {b} {c}")
        None: println("absent")
"#,
        "1 3 30",
    );
}

#[test]
fn an_element_handed_out_through_its_binding_is_written_by_the_callee() {
    assert_heap_guard_output(
        r#"
use system.io

fn bump(n out int)
    n += 100

fn main()
    var p (int, int)? = (1, 2)
    match p
        Some((var w, h))
            bump(w)
            println(f"{h}")
        None
            println("absent")
    match p
        Some((w, h)): println(f"{w} {h}")
        None: println("absent")
"#,
        "2\n101 2",
    );
}

#[test]
fn writes_through_sibling_bindings_end_neither() {
    assert_heap_guard_output(
        r#"
use system.io

fn main()
    var p (int, int)? = (1, 2)
    match p
        Some((var a, var b))
            b = 5
            a = 3
            b += a
            a = b * 2
        None
            println("absent")
    match p
        Some((a, b)): println(f"{a} {b}")
        None: println("absent")
"#,
        "16 8",
    );
}

#[test]
fn a_write_to_the_matched_value_ends_every_payload_binding() {
    let program = r#"
use system.io

fn main()
    var p (int, int)? = (1, 2)
    match p
        Some((var a, var b))
            p = None
            a = 3
        None
            println("absent")
"#;
    let diagnostic = assert_refused_at(program, ENDED_BY_WRITE, "a = 3");
    assert_eq!(
        diagnostic.help.as_deref(),
        Some("use `a` before the assignment to `p`, or write `p` after the match"),
    );
    let sibling = r#"
use system.io

fn main()
    var p (int, int)? = (1, 2)
    match p
        Some((var a, var b))
            p = None
            println(f"{b}")
        None
            println("absent")
"#;
    assert_refused_at(sibling, ENDED_BY_WRITE, "println(f\"{b}\")");
}

#[test]
fn a_write_to_the_matched_value_ends_a_binding_nested_in_a_tuple() {
    let program = r#"
use system.io

fn main()
    var p ((int, int), int)? = ((1, 2), 3)
    match p
        Some(((var a, b), c))
            p = None
            a += 1
        None
            println("absent")
"#;
    assert_refused_at(program, ENDED_BY_WRITE, "a += 1");
}

#[test]
fn a_tuple_element_binding_over_a_let_is_refused_with_the_var_repair() {
    let program = r#"
use system.io

fn main()
    let p (int, int)? = (1, 2)
    match p
        Some((var a, b))
            a = b
        None
            println("absent")
"#;
    let diagnostic = assert_refused_at(program, IMMUTABILITY, "Some((var a, b))");
    assert_eq!(
        diagnostic.message,
        "'Some((var a, b))' names the payload of 'p' as a place, but 'p' is immutable: it is declared with 'let', and a write lands only in a place rooted at a 'var', an 'out' parameter or 'self'",
    );
    let repair = diagnostic.repair.as_ref().map(|repair| repair.id.as_str());
    assert_eq!(repair, Some("let-to-var"), "{diagnostic:#?}");
}

#[test]
fn a_tuple_element_binding_over_a_value_no_binding_holds_is_refused() {
    let program = r#"
use system.io

fn make() (int, int)?
    return (1, 2)

fn main()
    match make()
        Some((var a, b))
            a = b
        None
            println("absent")
"#;
    let diagnostic = assert_refused_at(program, PATTERN, "Some((var a, b))");
    assert_eq!(
        diagnostic.message,
        "'Some((var a, b))' names the payload of the value 'make()' as a place, but no binding holds that value, so a write through 'a' would be lost",
    );
    assert_eq!(
        diagnostic.help.as_deref(),
        Some("bind the value to a 'var' first ('var value = make()') and match 'value', or bind a copy with 'Some((a, b))'"),
    );
}

#[test]
fn a_var_binding_outside_any_payload_is_refused() {
    let program = with_shapes(
        r#"
fn main()
    var s = Shape.Circle(2)
    match s
        var whole
            println(show(whole))
"#,
    );
    let diagnostic = assert_refused_at(&program, PATTERN, "var whole");
    assert_eq!(
        diagnostic.message,
        "'var whole' names a place only inside the payload of 'Some', as in 'Some(var whole)'",
    );
    assert_eq!(
        diagnostic.help.as_deref(),
        Some("write 'whole' without 'var' to bind a copy of the value it matches"),
    );
}

#[test]
fn a_var_element_of_a_matched_tuple_is_refused_with_a_message() {
    let program = r#"
use system.io

fn main()
    var pair = (1, 2)
    match pair
        (var a, b)
            println(f"{a} {b}")
"#;
    let diagnostic = assert_refused_at(program, PATTERN, "(var a, b)");
    assert_eq!(
        diagnostic.message,
        "'var a' names a place only inside the payload of 'Some', as in 'Some(var a)'",
    );
}

#[test]
fn a_var_binding_in_an_arm_of_several_patterns_is_refused_with_a_message() {
    let program = with_shapes(
        r#"
fn main()
    var s = Shape.Rect(1, 2)
    match s
        Shape.Rect(var w, _) | Shape.Pair((var w, _))
            println(f"{w}")
        default
            println("other")
"#,
    );
    let diagnostic = assert_refused_at(&program, PATTERN, "Shape.Rect(var w, _)");
    assert_eq!(
        diagnostic.message,
        "'Shape.Rect(var w, _)' names a payload slot with 'var w' in an arm of several patterns, where each pattern would name a slot of its own",
    );
    assert_eq!(
        diagnostic.help.as_deref(),
        Some("give the pattern 'Shape.Rect(var w, _)' an arm of its own"),
    );
}

/// The refusal of a `var` name in the payload of a variant other than
/// `Some`, written `pattern`, of the enum `shown`.
fn variant_slot_message(pattern: &str, shown: &str, name: &str) -> String {
    format!(
        "'{pattern}' names a payload slot of a variant of '{shown}' with 'var {name}', which is not yet supported: 'var' names a slot only in the payload of 'Some' and in the elements of a tuple that payload holds"
    )
}

/// Asserts `program` is refused at `pattern`, a `var` name in the payload
/// of a variant of `shown`, with the copy form `copy` as the help.
fn assert_variant_slot_refused(
    program: &str,
    (pattern, shown, name): (&str, &str, &str),
    copy: &str,
) {
    let diagnostic = assert_refused_at(program, PATTERN, pattern);
    assert_eq!(
        diagnostic.message,
        variant_slot_message(pattern, shown, name)
    );
    let help = format!("bind a copy with '{copy}' and write the whole value back");
    assert_eq!(diagnostic.help.as_deref(), Some(help.as_str()));
}

#[test]
fn a_payload_slot_of_a_variant_held_as_its_bytes_is_refused_with_the_copy_repair() {
    let program = with_shapes(
        r#"
fn main()
    var s = Shape.Circle(2)
    match s
        Shape.Circle(var r)
            r += 3
        default
            println("other")
    println(show(s))
"#,
    );
    let refused = ("Shape.Circle(var r)", "Shape", "r");
    assert_variant_slot_refused(&program, refused, "Shape.Circle(r)");
}

#[test]
fn every_payload_slot_of_a_variant_is_refused() {
    let program = with_shapes(
        r#"
fn main()
    var s = Shape.Rect(2, 3)
    match s
        Shape.Rect(w, var h)
            h += w
        default
            println("other")
"#,
    );
    let refused = ("Shape.Rect(w, var h)", "Shape", "h");
    assert_variant_slot_refused(&program, refused, "Shape.Rect(w, h)");
}

#[test]
fn an_element_of_a_tuple_payload_of_a_variant_is_refused() {
    let program = with_shapes(
        r#"
fn main()
    var s = Shape.Pair((1, 2))
    match s
        Shape.Pair((var a, b))
            a = b + 10
        default
            println("other")
"#,
    );
    let refused = ("Shape.Pair((var a, b))", "Shape", "a");
    assert_variant_slot_refused(&program, refused, "Shape.Pair((a, b))");
}

#[test]
fn a_variant_nested_in_an_optional_is_refused() {
    let program = with_shapes(
        r#"
fn grow(slot out Shape?)
    match slot
        Some(Shape.Circle(var r))
            r *= 2
        default
            println("other")

fn main()
    var a Shape? = Shape.Circle(4)
    grow(a)
"#,
    );
    let refused = ("Some(Shape.Circle(var r))", "Shape", "r");
    assert_variant_slot_refused(&program, refused, "Some(Shape.Circle(r))");
}

#[test]
fn a_variant_nested_in_a_variant_is_refused() {
    let program = with_shapes(
        r#"
fn main()
    var l = Layer.Top(Shape.Circle(1))
    match l
        Layer.Top(Shape.Circle(var r))
            r = 7
        default
            println("other")
"#,
    );
    let refused = ("Layer.Top(Shape.Circle(var r))", "Layer", "r");
    assert_variant_slot_refused(&program, refused, "Layer.Top(Shape.Circle(r))");
}

#[test]
fn a_slot_of_an_enum_held_as_a_counted_block_is_refused_with_the_copy_repair() {
    let program = with_shapes(
        r#"
fn main()
    var l = Label.Named("ada")
    match l
        Label.Named(var name)
            name = "bea"
        Label.Blank
            println("blank")
"#,
    );
    let refused = ("Label.Named(var name)", "Label", "name");
    assert_variant_slot_refused(&program, refused, "Label.Named(name)");
}

#[test]
fn a_slot_of_a_counted_enum_inside_an_optional_is_refused() {
    let program = with_shapes(
        r#"
fn main()
    var l Label? = Label.Named("ada")
    match l
        Some(Label.Named(var name))
            name = "bea"
        default
            println("other")
"#,
    );
    let refused = ("Some(Label.Named(var name))", "Label", "name");
    assert_variant_slot_refused(&program, refused, "Some(Label.Named(name))");
}

const HOOKED: &str = r#"
use system.io

class Token
    public var id int
    fn drop(self)
        println(f"released {self.id}")

enum Slot
    Held(Token)
    Empty
"#;

#[test]
fn a_slot_of_a_resource_enum_is_refused_with_the_copy_repair() {
    let program = format!(
        "{HOOKED}{}",
        r#"
fn main()
    var s = Slot.Held(Token(id: 1))
    match s
        Slot.Held(var t)
            t = Token(id: 2)
        default
            println("other")
"#
    );
    let refused = ("Slot.Held(var t)", "Slot", "t");
    assert_variant_slot_refused(&program, refused, "Slot.Held(t)");
}

/// Runs `code` under the heap guard and under the hook check, expecting
/// `expected` from both.
fn assert_released_once(code: &str, expected: &str) {
    assert_heap_guard_output(code, expected);
    let result = miri_run_with_env(code, "MIRI_HOOK_CHECK", "1");
    assert!(
        result.success,
        "expected a clean run under MIRI_HOOK_CHECK=1:\n{}",
        result.output()
    );
    assert_eq!(result.stdout.trim_end(), expected, "{}", result.stderr);
}

#[test]
fn a_resource_in_an_optional_tuple_replaced_through_its_binding_is_released_once() {
    assert_released_once(
        &format!(
            "{HOOKED}{}",
            r#"
fn main()
    var p (Token, int)? = (Token(id: 1), 7)
    match p
        Some((var t, var n))
            n += 1
            t = Token(id: n)
            println(f"holding {t.id}")
        None
            println("absent")
    println("end")
"#
        ),
        "released 1\nholding 8\nend\nreleased 8",
    );
}
