// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A name written `var` names a slot in the payload of a variant — `Some`
//! or any variant of an enum the program declares, held as its bytes, as a
//! counted block or as a resource — and in each element of a tuple or each
//! payload of a variant that payload holds, at any depth. A write through
//! the name lands in the matched value, which must be a `var` or an `out`
//! parameter; a value another name shares is copied first and that name
//! keeps what it held. Each name is a place of its own, so a write through
//! one leaves its siblings standing, while a write to the matched value ends
//! every one of them.

use super::super::utils::*;
use crate::utils::{miri_check_json, miri_run_with_env, miri_run_with_env_multiple};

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
            bump(out w)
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
        "'var whole' names a place only inside the payload of a variant, as in 'Some(var whole)'",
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
        "'var a' names a place only inside the payload of a variant, as in 'Some(var a)'",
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

/// Runs `code` under the heap guard, the leak check, the hook check and the
/// MIR verifiers at once, expecting a clean run printing `expected`, and
/// compiled and interpreted, expecting the two engines to agree.
fn assert_runs_clean(code: &str, expected: &str) {
    assert_engines_agree(code);
    assert_compiled_runs_clean(code, expected);
}

/// Runs `code` as [`assert_runs_clean`] does, compiled only.
// TODO: the interpreter reads no payload column of an enum held as its
// bytes where a value held inline overlays other members (`Shape.Pair`
// beside `Shape.Rect`), so a program matching such an enum is not compared
// with the compiled run yet; these tests use `assert_runs_clean` once it is.
fn assert_compiled_runs_clean(code: &str, expected: &str) {
    let checks = [
        ("MIRI_HEAP_GUARD", "1"),
        ("MIRI_LEAK_CHECK", "1"),
        ("MIRI_HOOK_CHECK", "1"),
        ("MIRI_VERIFY_MIR", "1"),
    ];
    let result = miri_run_with_env_multiple(code, &checks);
    assert!(
        result.success && !result.stderr.contains("MIRI_HEAP_GUARD:"),
        "expected a clean run under the heap guard and the hook check:\n{}",
        result.output()
    );
    assert_eq!(result.stdout.trim_end(), expected, "{}", result.stderr);
}

/// Runs `code` through `miri difftest`, expecting no divergence between the
/// compiled and the interpreted run.
fn assert_engines_agree(code: &str) {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().join("program.mi");
    std::fs::write(&path, code).expect("the program is written");
    let stdlib = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/stdlib");
    let output = (crate::utils::miri_cmd().env("MIRI_STDLIB_PATH", stdlib))
        .arg("difftest")
        .arg(&path)
        .output()
        .expect("miri runs");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains(", 0 diverge,"),
        "expected the compiled and the interpreted run to agree:\n{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn a_payload_slot_of_a_variant_held_as_its_bytes_is_written_in_place() {
    let program = with_shapes(
        r#"
fn main()
    var s = Shape.Circle(2)
    match s
        Shape.Circle(var r)
            r += 1
        default
            println("other")
    match s
        Shape.Circle(r): println(f"{r}")
        default: println("x")
"#,
    );
    assert_compiled_runs_clean(&program, "3");
}

#[test]
fn every_payload_slot_of_a_variant_is_a_place_and_siblings_end_neither() {
    let program = with_shapes(
        r#"
fn main()
    var s = Shape.Rect(2, 3)
    match s
        Shape.Rect(var w, var h)
            w += 1
            h += w
            w = h * 2
        default
            println("other")
    println(show(s))
"#,
    );
    assert_compiled_runs_clean(&program, "rect 12x6");
}

#[test]
fn an_element_of_a_tuple_payload_of_a_variant_is_written_in_place() {
    let program = with_shapes(
        r#"
fn main()
    var s = Shape.Pair((1, 2))
    match s
        Shape.Pair((var a, b))
            a = b + 10
        default
            println("other")
    println(show(s))
"#,
    );
    assert_compiled_runs_clean(&program, "pair 12 2");
}

#[test]
fn a_variant_nested_in_an_optional_is_written_through_an_out_parameter() {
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
    grow(out a)
    match a
        Some(shape): println(show(shape))
        None: println("absent")
"#,
    );
    assert_compiled_runs_clean(&program, "circle 8");
}

#[test]
fn a_variant_nested_in_a_variant_is_written_in_place() {
    let program = with_shapes(
        r#"
fn main()
    var l = Layer.Top(Shape.Circle(1))
    match l
        Layer.Top(Shape.Circle(var r))
            r = r + 6
        default
            println("other")
    match l
        Layer.Top(shape): println(show(shape))
        Layer.Bottom: println("bottom")
"#,
    );
    assert_compiled_runs_clean(&program, "circle 7");
}

#[test]
fn a_slot_of_an_enum_held_as_a_counted_block_is_written_in_place() {
    let program = with_shapes(
        r#"
fn main()
    var l = Label.Named("ada")
    match l
        Label.Named(var name)
            name = f"{name}+bea"
        Label.Blank
            println("blank")
    match l
        Label.Named(name): println(name)
        Label.Blank: println("blank")
"#,
    );
    assert_runs_clean(&program, "ada+bea");
}

#[test]
fn a_write_through_a_slot_of_a_shared_counted_enum_spares_the_sharer() {
    let program = with_shapes(
        r#"
fn main()
    var l = Label.Named("ada")
    let kept = l
    match l
        Label.Named(var name)
            name = f"{name}+bea"
        Label.Blank
            println("blank")
    match l
        Label.Named(name): println(name)
        Label.Blank: println("blank")
    match kept
        Label.Named(name): println(name)
        Label.Blank: println("blank")
"#,
    );
    assert_runs_clean(&program, "ada+bea\nada");
}

#[test]
fn a_slot_of_a_counted_enum_inside_an_optional_is_written_in_place() {
    let program = with_shapes(
        r#"
fn main()
    var l Label? = Label.Named("ada")
    match l
        Some(Label.Named(var name))
            name = "bea"
        default
            println("other")
    match l
        Some(Label.Named(name)): println(name)
        default: println("other")
"#,
    );
    assert_runs_clean(&program, "bea");
}

#[test]
fn a_method_replacing_its_receiver_through_a_variant_slot_releases_what_it_held() {
    let program = r#"
use system.io

enum Inner
    Named(String)
    Gone

    fn clear(self)
        self = Inner.Gone

enum Outer
    In(Inner)
    Out

fn main()
    var o = Outer.In(Inner.Named("ada"))
    match o
        Outer.In(var inner)
            inner.clear()
        default
            println("other")
    match o
        Outer.In(Inner.Named(n)): println(n)
        Outer.In(Inner.Gone): println("gone")
        default: println("other")
"#;
    assert_runs_clean(program, "gone");
}

#[test]
fn a_variant_slot_over_a_let_is_refused_with_the_var_repair() {
    let program = with_shapes(
        r#"
fn main()
    let s = Shape.Circle(2)
    match s
        Shape.Circle(var r)
            r += 1
        default
            println("other")
"#,
    );
    let diagnostic = assert_refused_at(&program, IMMUTABILITY, "Shape.Circle(var r)");
    assert_eq!(
        diagnostic.message,
        "'Shape.Circle(var r)' names the payload of 's' as a place, but 's' is immutable: it is declared with 'let', and a write lands only in a place rooted at a 'var', an 'out' parameter or 'self'",
    );
    let repair = diagnostic.repair.as_ref().map(|repair| repair.id.as_str());
    assert_eq!(repair, Some("let-to-var"), "{diagnostic:#?}");
}

#[test]
fn a_variant_slot_over_a_value_no_binding_holds_is_refused() {
    let program = with_shapes(
        r#"
fn make() Shape
    return Shape.Circle(2)

fn main()
    match make()
        Shape.Circle(var r)
            r += 1
        default
            println("other")
"#,
    );
    let diagnostic = assert_refused_at(&program, PATTERN, "Shape.Circle(var r)");
    assert_eq!(
        diagnostic.message,
        "'Shape.Circle(var r)' names the payload of the value 'make()' as a place, but no binding holds that value, so a write through 'r' would be lost",
    );
}

#[test]
fn a_write_to_the_matched_value_ends_a_variant_slot_binding() {
    let program = with_shapes(
        r#"
fn main()
    var s = Shape.Rect(1, 2)
    match s
        Shape.Rect(var w, var h)
            s = Shape.Empty
            w = 3
        default
            println("other")
"#,
    );
    assert_refused_at(&program, ENDED_BY_WRITE, "w = 3");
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

/// `program` after the [`HOOKED`] declarations.
fn hooked(program: &str) -> String {
    format!("{HOOKED}{program}")
}

#[test]
fn a_resource_payload_replaced_through_its_binding_is_released_once() {
    let program = hooked(
        r#"
fn main()
    var s = Slot.Held(Token(id: 1))
    match s
        Slot.Held(var t)
            t = Token(id: 2)
        default
            println("other")
    println("end")
"#,
    );
    assert_runs_clean(&program, "released 1\nend\nreleased 2");
}

#[test]
fn a_resource_in_a_tuple_payload_replaced_through_its_binding_is_released_once() {
    let program = hooked(
        r#"
enum Crate
    Pair((Token, int))
    Empty

fn main()
    var c = Crate.Pair((Token(id: 1), 5))
    match c
        Crate.Pair((var t, n))
            t = Token(id: n)
            println(f"holding {t.id}")
        default
            println("other")
    println("end")
"#,
    );
    assert_runs_clean(&program, "released 1\nholding 5\nend\nreleased 5");
}

#[test]
fn a_resource_in_a_variant_nested_in_a_variant_is_replaced_in_place() {
    let program = hooked(
        r#"
enum Outer
    In(Slot)
    Out

fn main()
    var o = Outer.In(Slot.Held(Token(id: 1)))
    match o
        Outer.In(Slot.Held(var t))
            t = Token(id: 2)
        default
            println("other")
    match o
        Outer.In(Slot.Held(t)): println(f"now {t.id}")
        default: println("other")
    println("end")
"#,
    );
    assert_runs_clean(&program, "released 1\nnow 2\nend\nreleased 2");
}

#[test]
fn resource_slots_of_one_variant_are_siblings_a_write_through_one_leaves_standing() {
    let program = hooked(
        r#"
enum Two
    Both(Token, Token)
    Neither

fn main()
    var two = Two.Both(Token(id: 1), Token(id: 2))
    match two
        Two.Both(var a, var b)
            a = Token(id: 3)
            println(f"b {b.id}")
            b = Token(id: 4)
            println(f"a {a.id}")
        default
            println("other")
    println("end")
"#,
    );
    let expected = "released 1\nb 2\nreleased 2\na 3\nend\nreleased 3\nreleased 4";
    assert_runs_clean(&program, expected);
}

#[test]
fn a_resource_slot_is_handed_out_and_written_through_a_field() {
    let program = hooked(
        r#"
fn replace(t out Token, id int)
    t = Token(id: id)

fn main()
    var s = Slot.Held(Token(id: 1))
    match s
        Slot.Held(var t)
            replace(out t, 2)
            t.id = 3
        default
            println("other")
    match s
        Slot.Held(t): println(f"now {t.id}")
        default: println("other")
    println("end")
"#,
    );
    let expected = "released 1\nnow 3\nend\nreleased 3";
    assert_runs_clean(&program, expected);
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

#[test]
fn a_variant_slot_through_a_field_of_a_class_instance_is_refused() {
    let program = r#"
use system.io

enum Label
    Named(String, String)
    Blank

class Box
    public var label Label

fn main()
    var b = Box(label: Label.Named("a", "b"))
    var alias = b
    match b.label
        Label.Named(var s, var t)
            alias.label = Label.Blank
            s = "x"
        default
            println("o")
"#;
    let diagnostic = assert_refused_at(program, PATTERN, "Label.Named(var s, var t)");
    assert!(
        diagnostic
            .message
            .contains("lies in the field 'label' of a class instance another binding may hold"),
        "{}",
        diagnostic.message
    );
}

#[test]
fn a_variant_slot_through_a_class_instance_another_holder_reaches_is_refused() {
    let program = r#"
use system.io

enum Shape
    Circle(String)
    Square(int, int)

class Holder
    var shape Shape
    fn flip(self)
        self.shape = Shape.Square(7, 9)

class Box
    var h Holder

fn main()
    var a = Holder(shape: Shape.Circle("round"))
    var bx = Box(h: a)
    match a.shape
        Shape.Circle(var r)
            bx.h.flip()
            r = "replaced"
        Shape.Square(w, h)
            println(f"{w}")
"#;
    assert_refused_at(program, PATTERN, "Shape.Circle(var r)");
}

#[test]
fn a_variant_slot_under_a_boxed_optional_is_written_and_a_sharer_keeps_its_value() {
    let program = r#"
use system.io

enum E
    A(Option<String?>)
    B

fn show(e E) String
    match e
        E.A(o): return f"{o}"
        E.B: return "b"

fn main()
    var e = E.A(Some(Some(f"old{1}")))
    let kept = e
    match e
        E.A(Some(Some(var s)))
            s = f"new{2}"
        default
            println("other")
    println(f"{show(kept)} {show(e)}")
"#;
    assert_runs_clean(program, "Some(Some(old1)) Some(Some(new2))");
}

#[test]
fn a_variant_slot_in_a_struct_field_is_written_and_a_sharer_keeps_its_value() {
    let program = r#"
use system.io

enum M
    Named(String, int)
    Nothing

struct Pt
    m M
    k int

fn show(m M) String
    match m
        M.Named(s, b): return f"Named {s} {b}"
        M.Nothing: return "Nothing"

fn edit(m out M)
    match m
        M.Named(var s, var b)
            s = "edited"
            b = 99
        M.Nothing
            println("nothing")

fn main()
    let e = M.Named("a", 1)
    var ms = [e]
    match ms[0]
        M.Named(var s, b)
            s = "z"
        default
            println("o")
    println(show(ms[0]))
    println(show(e))
    var m = M.Named("c", 2)
    let km = m
    edit(out m)
    println(show(m))
    println(show(km))
    var p = Pt(m: M.Named("p", 3), k: 0)
    let kp = p
    match p.m
        M.Named(var s, var b)
            s = "pp"
            b = 4
        default
            println("o")
    println(show(p.m))
    println(show(kp.m))
    var ps = [Pt(m: e, k: 1)]
    match ps[0].m
        M.Named(var s, b)
            s = "deep"
        default
            println("o")
    println(show(ps[0].m))
    println(show(e))
"#;
    assert_runs_clean(
        program,
        "Named z 1\nNamed a 1\nNamed edited 99\nNamed c 2\nNamed pp 4\nNamed p 3\nNamed deep 1\nNamed a 1",
    );
}

#[test]
fn a_slot_of_a_shared_enum_under_an_optional_list_element_is_released_once() {
    let program = r#"
use system.io
use system.collections.list

enum Label
    Named(String)
    Blank

fn main()
    let lab = Label.Named("p")
    var opts = List<Label?>()
    opts.push(lab)
    match opts[0]
        Some(Label.Named(var n))
            n = "q"
        default
            println("o")
    match opts[0]
        Some(Label.Named(n)): println(f"opts {n}")
        default: println("opts other")
    match lab
        Label.Named(n): println(f"kept {n}")
        default: println("kept other")
"#;
    assert_runs_clean(program, "opts q\nkept p");
}

#[test]
fn a_slot_of_a_shared_enum_under_an_optional_array_element_is_released_once() {
    let program = r#"
use system.io

enum Label
    Named(String)
    Blank

fn main()
    var ls = [Label.Named("p")]
    var opts [Label?; 1] = [ls[0]]
    match opts[0]
        Some(Label.Named(var n))
            n = "q"
        default
            println("o")
    match opts[0]
        Some(Label.Named(n)): println(f"opts {n}")
        default: println("opts other")
    match ls[0]
        Label.Named(n): println(f"ls {n}")
        default: println("ls other")
"#;
    assert_runs_clean(program, "opts q\nls p");
}

#[test]
fn a_shared_list_in_an_optional_array_element_written_through_some_is_released_once() {
    let program = r#"
use system.io
use system.collections.list

fn main()
    let ls = List([1])
    var opts [[int]?; 1] = [ls]
    match opts[0]
        Some(var xs)
            xs.push(2)
        None
            println("o")
    match opts[0]
        Some(xs): println(f"opts {xs.length()}")
        None: println("none")
    println(f"ls {ls.length()}")
"#;
    assert_runs_clean(program, "opts 2\nls 1");
}

#[test]
fn a_write_through_a_slot_after_its_resource_enum_is_moved_into_a_field_is_refused() {
    let program = hooked(
        r#"
class Keeper
    public var held Slot

fn main()
    var s = Slot.Held(Token(id: 1))
    match s
        Slot.Held(var t)
            let k = Keeper(held: s)
            t = Token(id: 2)
            match k.held
                Slot.Held(h): println(f"keeper holds {h.id}")
                Slot.Empty: println("empty")
        default
            println("other")
"#,
    );
    let diagnostic = assert_refused_at(&program, ENDED_BY_WRITE, "t = Token(id: 2)");
    assert!(
        diagnostic.message.contains("moves `s`"),
        "{}",
        diagnostic.message
    );
}

#[test]
fn a_write_through_a_slot_after_its_resource_enum_is_moved_to_a_binding_is_refused() {
    let program = hooked(
        r#"
fn sink(s Slot)
    match s
        Slot.Held(t): println(f"sunk {t.id}")
        Slot.Empty: println("sunk empty")

fn main()
    var s = Slot.Held(Token(id: 1))
    match s
        Slot.Held(var t)
            var moved = s
            t = Token(id: 2)
            sink(moved)
        default
            println("other")
"#,
    );
    assert_refused_at(&program, ENDED_BY_WRITE, "t = Token(id: 2)");
}

#[test]
fn a_loop_writing_through_a_list_in_a_variant_slot_copies_a_shared_enum_first() {
    let program = r#"
use system.io
use system.collections.list

enum Poly
    Pts(List<int>, String)
    Nothing

fn main()
    var s = Poly.Pts(List([1, 2, 3]), "p")
    let kept = s
    match s
        Poly.Pts(var pts, _)
            for p in pts
                p = p * 10
        default
            println("d")
    match s
        Poly.Pts(pts, _): println(f"{pts[0]} {pts[2]}")
        default: println("d")
    match kept
        Poly.Pts(pts, _): println(f"{pts[0]} {pts[2]}")
        default: println("d")
"#;
    assert_runs_clean(program, "10 30\n1 3");
}

#[test]
fn slots_of_a_generic_library_enum_are_written_in_place() {
    let program = r#"
use system.io

fn main()
    var r Result<int, String> = Result.Ok(4)
    match r
        Result.Ok(var v)
            v += 10
        Result.Err(e)
            println(e)
    match r
        Result.Ok(v): println(f"ok {v}")
        Result.Err(e): println(e)
    var q Result<f64, String> = Result.Err("bad")
    let kept = q
    match q
        Result.Ok(v)
            println("ok")
        Result.Err(var e)
            e = f"{e}+worse"
    match q
        Result.Ok(v): println(f"ok {v}")
        Result.Err(e): println(e)
    match kept
        Result.Ok(v): println(f"ok {v}")
        Result.Err(e): println(e)
    var z Result<f64, String> = Result.Ok(1.5)
    match z
        Result.Ok(var v)
            v = v * 3.0
        Result.Err(e)
            println(e)
    match z
        Result.Ok(v): println(f"ok {v}")
        Result.Err(e): println(e)
"#;
    assert_runs_clean(program, "ok 14\nbad+worse\nbad\nok 4.5");
}

#[test]
fn slots_of_a_generic_enum_are_written_at_each_argument_and_through_a_generic_out() {
    let program = r#"
use system.io

enum Holder<T>
    Full(T)
    Two(T, int)
    Empty

fn bump<T>(h out Holder<T>, v T)
    match h
        Holder.Full(var x)
            x = v
        default
            println("other")

fn main()
    var a Holder<int> = Holder.Full(1)
    match a
        Holder.Full(var x)
            x += 41
        default
            println("other")
    match a
        Holder.Full(x): println(f"{x}")
        default: println("other")
    var b Holder<String> = Holder.Two("s", 3)
    let kb = b
    match b
        Holder.Two(var s, var n)
            s = f"{s}{n}"
            n = 9
        default
            println("other")
    match b
        Holder.Two(s, n): println(f"{s} {n}")
        default: println("other")
    match kb
        Holder.Two(s, n): println(f"{s} {n}")
        default: println("other")
    var c Holder<f64> = Holder.Full(1.0)
    bump(out c, 2.5)
    match c
        Holder.Full(x): println(f"{x}")
        default: println("other")
    var d Holder<String> = Holder.Full("a")
    let kd = d
    bump(out d, "b")
    match d
        Holder.Full(x): println(x)
        default: println("other")
    match kd
        Holder.Full(x): println(x)
        default: println("other")
"#;
    assert_runs_clean(program, "42\ns3 9\ns 3\n2.5\nb\na");
}

#[test]
fn slots_of_a_byte_held_enum_with_mixed_width_columns_are_written_in_place() {
    let program = r#"
use system.io

enum V
    A(int, i8)
    B(f64, bool)
    C(i8, i64, f32)
    D((i8, i16), u8)
    E

fn show(v V) String
    match v
        V.A(x, y): return f"A {x} {y}"
        V.B(x, y): return f"B {x} {y}"
        V.C(x, y, z): return f"C {x} {y} {z}"
        V.D((x, y), z): return f"D {x} {y} {z}"
        V.E: return "E"

fn main()
    var a = V.A(-1, 3)
    match a
        V.A(var x, var y)
            y = -7
            x = 12345678901
        default
            println("o")
    println(show(a))
    var b = V.B(1.5, false)
    match b
        V.B(var x, var y)
            x = -2.25
            y = true
        default
            println("o")
    println(show(b))
    var c = V.C(1, 2, 3.5)
    match c
        V.C(var x, var y, var z)
            x = -128
            y = -9
            z = 0.25
        default
            println("o")
    println(show(c))
    var d = V.D((1, 2), 3)
    match d
        V.D((var x, var y), var z)
            x = 100
            y = -300
            z = 255
        default
            println("o")
    println(show(d))
    var vs = [V.C(1, 2, 3.0), V.B(0.5, true)]
    for i in 0..2
        match vs[i]
            V.C(x, var y, z)
                y = 40
            V.B(var x, y)
                x = 9.5
            default
                println("o")
    println(show(vs[0]))
    println(show(vs[1]))
"#;
    assert_compiled_runs_clean(
        program,
        "A 12345678901 -7\nB -2.25 true\nC -128 -9 0.25\nD 100 -300 255\nC 1 40 3.0\nB 9.5 true",
    );
}

#[test]
fn an_out_subject_the_caller_shares_is_copied_before_its_slot_is_written() {
    let program = r#"
use system.io

fn fix<T, E>(r out Result<T, E>, v T)
    match r
        Result.Ok(var x)
            x = v
        Result.Err(e)
            println("err")

fn main()
    var a Result<int, String> = Result.Ok(1)
    fix(out a, 5)
    var b Result<String, int> = Result.Ok("a")
    let kb = b
    fix(out b, "z")
    var c Result<int, String>? = Result.Ok(3)
    match c
        Some(Result.Ok(var x))
            x = 30
        default
            println("o")
    var l = [Result.Ok(1.5), Result.Err("e")]
    match l[0]
        Result.Ok(var f)
            f = 2.5
        default
            println("o")
    match a
        Result.Ok(x): println(f"{x}")
        Result.Err(e): println(e)
    match b
        Result.Ok(x): println(x)
        Result.Err(e): println(f"{e}")
    match kb
        Result.Ok(x): println(x)
        Result.Err(e): println(f"{e}")
    match c
        Some(Result.Ok(x)): println(f"{x}")
        default: println("o")
    match l[0]
        Result.Ok(x): println(f"{x}")
        default: println("o")
"#;
    assert_runs_clean(program, "5\nz\na\n30\n2.5");
}

#[test]
fn a_read_of_a_slot_after_its_resource_enum_is_moved_is_refused() {
    let program = hooked(
        r#"
fn sink(s Slot)
    match s
        Slot.Held(t): println(f"sunk {t.id}")
        Slot.Empty: println("sunk empty")

fn main()
    var s = Slot.Held(Token(id: 1))
    match s
        Slot.Held(var t)
            var moved = s
            moved = Slot.Empty
            println(f"read {t.id}")
            sink(moved)
        default
            println("other")
"#,
    );
    let diagnostic = assert_refused_at(&program, ENDED_BY_WRITE, "println(f\"read {t.id}\")");
    assert!(
        diagnostic.message.contains("is used after") && diagnostic.message.contains("moves `s`"),
        "{}",
        diagnostic.message
    );
}

#[test]
fn a_read_of_a_some_slot_after_its_resource_optional_is_moved_is_refused() {
    let program = r#"
use system.io

class Token
    public var id int
    fn drop(self)
        println(f"released {self.id}")

fn main()
    var s Token? = Token(id: 1)
    match s
        Some(var t)
            var moved = s
            moved = None
            println(f"read {t.id}")
        None
            println("none")
"#;
    assert_refused_at(program, ENDED_BY_WRITE, "println(f\"read {t.id}\")");
}

#[test]
fn a_slot_read_before_its_resource_enum_is_moved_is_accepted() {
    let program = hooked(
        r#"
fn sink(s Slot)
    match s
        Slot.Held(t): println(f"sunk {t.id}")
        Slot.Empty: println("sunk empty")

fn main()
    var s = Slot.Held(Token(id: 1))
    match s
        Slot.Held(var t)
            println(f"read {t.id}")
            var moved = s
            sink(moved)
        default
            println("other")
    println("end")
"#,
    );
    assert_runs_clean(&program, "read 1\nsunk 1\nend\nreleased 1");
}

#[test]
fn a_slot_read_in_an_arm_that_moves_nothing_is_accepted() {
    let program = hooked(
        r#"
fn main()
    var s = Slot.Held(Token(id: 1))
    match s
        Slot.Held(var t)
            println(f"read {t.id}")
            t = Token(id: 2)
            println(f"read {t.id}")
        default
            println("other")
    println("end")
"#,
    );
    assert_runs_clean(&program, "read 1\nreleased 1\nread 2\nend\nreleased 2");
}

#[test]
fn a_write_through_a_nested_slot_after_the_outer_enum_is_moved_is_refused() {
    let program = hooked(
        r#"
enum Outer
    Wrap(Slot)
    Nothing

fn main()
    var o = Outer.Wrap(Slot.Held(Token(id: 1)))
    match o
        Outer.Wrap(var inner)
            match inner
                Slot.Held(var t)
                    var moved = o
                    t = Token(id: 2)
                    match moved
                        Outer.Wrap(_): println("wrapped")
                        Outer.Nothing: println("nothing")
                default
                    println("d")
        default
            println("d")
"#,
    );
    let diagnostic = assert_refused_at(&program, ENDED_BY_WRITE, "t = Token(id: 2)");
    assert!(
        diagnostic.message.contains("moves `o`"),
        "{}",
        diagnostic.message
    );
}

#[test]
fn a_write_through_a_nested_slot_after_a_call_keeps_the_outer_enum_is_refused() {
    let program = hooked(
        r#"
use system.collections.list

enum Outer
    Wrap(Slot)
    Nothing

fn eat(o Outer) int
    var keep = List<Outer>()
    keep.push(o)
    return keep.length()

fn main()
    var o = Outer.Wrap(Slot.Held(Token(id: 1)))
    match o
        Outer.Wrap(var inner)
            match inner
                Slot.Held(var t)
                    println(f"ate {eat(o)}")
                    t = Token(id: 2)
                default
                    println("d")
        default
            println("d")
"#,
    );
    assert_refused_at(&program, ENDED_BY_WRITE, "t = Token(id: 2)");
}

#[test]
fn a_write_through_a_slot_after_the_matched_field_is_moved_out_is_refused() {
    let program = hooked(
        r#"
struct W
    slot Slot

fn main()
    var w = W(slot: Slot.Held(Token(id: 1)))
    match w.slot
        Slot.Held(var t)
            var m = w.slot
            t = Token(id: 2)
            match m
                Slot.Held(h): println(f"{h.id}")
                Slot.Empty: println("empty")
        default
            println("d")
"#,
    );
    let diagnostic = assert_refused_at(&program, ENDED_BY_WRITE, "t = Token(id: 2)");
    assert!(
        diagnostic.message.contains("moves `w.slot`"),
        "{}",
        diagnostic.message
    );
}

#[test]
fn a_write_through_a_slot_after_the_matched_element_is_moved_out_is_refused() {
    let program = hooked(
        r#"
fn main()
    var arr = [Slot.Held(Token(id: 1)), Slot.Empty]
    match arr[0]
        Slot.Held(var t)
            var moved = arr[0]
            t = Token(id: 2)
            match moved
                Slot.Held(h): println(f"{h.id}")
                Slot.Empty: println("empty")
        default
            println("other")
"#,
    );
    assert_refused_at(&program, ENDED_BY_WRITE, "t = Token(id: 2)");
}

#[test]
fn a_write_through_a_slot_inside_some_after_the_optional_is_moved_is_refused() {
    let program = hooked(
        r#"
fn main()
    var o Slot? = Slot.Held(Token(id: 1))
    match o
        Some(var inner)
            match inner
                Slot.Held(var t)
                    var moved = o
                    t = Token(id: 2)
                    match moved
                        Some(_): println("some")
                        None: println("none")
                default
                    println("d")
        None
            println("n")
"#,
    );
    assert_refused_at(&program, ENDED_BY_WRITE, "t = Token(id: 2)");
}

#[test]
fn a_loop_variable_shadowing_a_slot_after_its_enum_is_moved_is_accepted() {
    let program = hooked(
        r#"
fn main()
    var s = Slot.Held(Token(id: 1))
    var moved = Slot.Empty
    match s
        Slot.Held(var t)
            moved = s
            for t in [1, 2]
                println(f"{t}")
        default
            println("d")
    match moved
        Slot.Held(h): println(f"m {h.id}")
        default: println("x")
"#,
    );
    assert_runs_clean(&program, "1\n2\nm 1\nreleased 1");
}

#[test]
fn a_method_call_through_a_slot_after_its_enum_is_moved_is_refused_once() {
    let program = r#"
use system.io

class Token
    public var id int
    fn bump(self)
        self.id = self.id + 1
    fn drop(self)
        println(f"released {self.id}")

enum Slot
    Held(Token)
    Empty

fn main()
    var s = Slot.Held(Token(id: 1))
    match s
        Slot.Held(var t)
            var moved = s
            t.bump()
            match moved
                Slot.Held(h): println(f"{h.id}")
                Slot.Empty: println("empty")
        default
            println("d")
"#;
    assert_refused_at(program, ENDED_BY_WRITE, "t.bump()");
    let refusals = (miri_check_json(program).diagnostics.iter())
        .filter(|d| d.code.as_deref() == Some(ENDED_BY_WRITE))
        .count();
    assert_eq!(refusals, 1, "one use is refused once");
}

#[test]
fn a_closure_made_after_the_matched_value_is_written_cannot_capture_a_slot() {
    let program = with_shapes(
        r#"
fn main()
    var s = Shape.Circle(1)
    match s
        Shape.Circle(var r)
            s = Shape.Rect(5, 6)
            let f = fn() int: r
            println(f"{f()}")
        default
            println("d")
"#,
    );
    let diagnostic = assert_refused_at(&program, ENDED_BY_WRITE, "let f = fn() int: r");
    assert!(
        diagnostic.message.contains("`r` is used after"),
        "{}",
        diagnostic.message
    );
}

#[test]
fn a_closure_made_after_the_matched_counted_enum_is_written_cannot_capture_a_slot() {
    let program = with_shapes(
        r#"
fn main()
    var s = Label.Named(f"a{1}")
    match s
        Label.Named(var r)
            s = Label.Blank
            let f = fn() int: r.length()
            println(f"[{f()}]")
        default
            println("d")
"#,
    );
    assert_refused_at(&program, ENDED_BY_WRITE, "let f = fn() int: r.length()");
}

#[test]
fn a_closure_made_after_the_matched_optional_is_written_cannot_capture_a_some_slot() {
    let program = r#"
use system.io

fn main()
    var o String? = f"a{1}"
    match o
        Some(var r)
            o = None
            let f = fn() String: r
            println(f"[{f()}]")
        None
            println("d")
"#;
    assert_refused_at(program, ENDED_BY_WRITE, "let f = fn() String: r");
}

#[test]
fn a_closure_made_after_the_matched_optional_is_written_cannot_capture_a_tuple_slot() {
    let program = r#"
use system.io

fn main()
    var o (int, int)? = (1, 2)
    match o
        Some((var r, _))
            o = None
            let f = fn() int: r
            println(f"[{f()}]")
        None
            println("d")
"#;
    assert_refused_at(program, ENDED_BY_WRITE, "let f = fn() int: r");
}

#[test]
fn a_closure_made_after_the_matched_resource_enum_is_moved_cannot_capture_a_slot() {
    let program = hooked(
        r#"
fn main()
    var s = Slot.Held(Token(id: 1))
    match s
        Slot.Held(var t)
            var moved = s
            let f = fn() int: t.id
            println(f"{f()}")
            match moved
                Slot.Held(h): println(f"{h.id}")
                Slot.Empty: println("empty")
        default
            println("d")
"#,
    );
    let diagnostic = assert_refused_at(&program, ENDED_BY_WRITE, "let f = fn() int: t.id");
    assert!(
        diagnostic.message.contains("moves `s`"),
        "{}",
        diagnostic.message
    );
}

#[test]
fn a_variant_slot_through_a_slot_over_a_class_field_is_refused() {
    let program = r#"
use system.io

enum E
    A(String)
    B(int)

class C
    public var e E?

fn main()
    var c = C(e: E.A(f"a{1}"))
    var d = c
    match c.e
        Some(var inner)
            match inner
                E.A(var r)
                    d.e = Some(E.B(1234567))
                    println(f"{r.length()}")
                default
                    println("d")
        default
            println("d")
"#;
    let diagnostic = assert_refused_at(program, PATTERN, "E.A(var r)");
    assert!(
        diagnostic
            .message
            .contains("lies in the field 'e' of a class instance another binding may hold"),
        "{}",
        diagnostic.message
    );
}

#[test]
fn a_variant_slot_through_a_loop_over_a_class_field_is_refused() {
    let program = r#"
use system.io
use system.collections.list

enum Label
    Named(String, String)
    Blank

class Box
    public var items List<Label>
    fn reset(self)
        self.items[0] = Label.Blank

fn main()
    var b = Box(items: List([Label.Named("a", "b")]))
    var alias = b
    for x in b.items
        match x
            Label.Named(var s, var t)
                alias.reset()
                s = "x"
                t = "y"
            default
                println("o")
"#;
    let diagnostic = assert_refused_at(program, PATTERN, "Label.Named(var s, var t)");
    assert!(
        diagnostic.message.contains("lies in the field 'items'"),
        "{}",
        diagnostic.message
    );
}

/// `ls` holds labels; the loop below matches each element with slots
/// `s` and `t`, and the arm writes the element through `{write}` before
/// writing through the slots.
fn element_written_in_loop(header: &str, subject: &str, write: &str) -> String {
    format!(
        r#"
use system.io
use system.collections.list

enum Label
    Named(String, String)
    Blank

fn main()
    var ls = List([Label.Named("a", "b"), Label.Blank])
    {header}
        match {subject}
            Label.Named(var s, var t)
                {write}
                s = "x"
                t = "y"
            default
                println("o")
"#
    )
}

#[test]
fn a_write_to_the_walked_element_ends_slots_over_the_loop_binding() {
    let program = element_written_in_loop("for x in ls", "x", "ls[0] = Label.Blank");
    let diagnostic = assert_refused_at(&program, ENDED_BY_WRITE, "s = \"x\"");
    assert!(
        diagnostic
            .message
            .contains("the assignment to `ls[0]` writes `x`"),
        "{}",
        diagnostic.message
    );
}

#[test]
fn a_write_through_the_loop_binding_ends_slots_over_the_walked_element() {
    let program = element_written_in_loop("for x, i in ls", "ls[i]", "x = Label.Blank");
    let diagnostic = assert_refused_at(&program, ENDED_BY_WRITE, "s = \"x\"");
    assert!(
        diagnostic
            .message
            .contains("the assignment to `x` writes `ls[i]`"),
        "{}",
        diagnostic.message
    );
}

#[test]
fn a_write_to_the_walked_element_ends_some_slots_over_the_loop_binding() {
    let program = r#"
use system.io
use system.collections.list

fn main()
    var ls List<(String, String)?> = List([Some(("a", "b")), None])
    for x in ls
        match x
            Some((var s, var t))
                ls[0] = None
                s = "x"
                t = "y"
            None
                println("o")
"#;
    assert_refused_at(program, ENDED_BY_WRITE, "s = \"x\"");
}

#[test]
fn a_write_through_the_loop_binding_ends_some_slots_over_the_walked_element() {
    let program = r#"
use system.io
use system.collections.list

fn main()
    var ls List<(String, String)?> = List([Some(("a", "b")), None])
    for x, i in ls
        match ls[i]
            Some((var s, var t))
                x = None
                s = "x"
                t = "y"
            None
                println("o")
"#;
    assert_refused_at(program, ENDED_BY_WRITE, "s = \"x\"");
}

#[test]
fn slots_over_the_loop_binding_written_with_no_other_write_are_accepted() {
    let program = r#"
use system.io
use system.collections.list

enum Label
    Named(String, String)
    Blank

fn main()
    var ls = List([Label.Named("a", "b"), Label.Blank])
    for x in ls
        match x
            Label.Named(var s, var t)
                s = f"{s}x"
                t = f"{t}y"
            default
                println("o")
    for x in ls
        match x
            Label.Named(s, t): println(f"{s} {t}")
            Label.Blank: println("blank")
"#;
    assert_runs_clean(program, "o\nax by\nblank");
}

#[test]
fn a_tuple_of_variant_slots_writes_a_later_slot_under_a_boxed_optional_and_a_sharer_keeps_its_value(
) {
    let program = r#"
use system.io

enum E
    A(Option<String?>)
    B

enum F
    C(int)
    D

fn show(p (F, E)?) String
    match p
        Some((F.C(x), E.A(o))): return f"{x} {o}"
        default: return "other"

fn main()
    var p (F, E)? = (F.C(1), E.A(Some(Some(f"old{1}"))))
    let kept = p
    match p
        Some((F.C(var x), E.A(Some(Some(var s)))))
            x = 2
            s = f"new{2}"
        default
            println("other")
    println(f"{show(kept)}; {show(p)}")
"#;
    assert_runs_clean(program, "1 Some(Some(old1)); 2 Some(Some(new2))");
}

#[test]
fn a_slot_under_a_boxed_optional_matched_through_a_variant_slot_spares_a_sharer() {
    let program = r#"
use system.io

enum E
    A(Option<String?>)
    B

fn show(e E) String
    match e
        E.A(o): return f"{o}"
        E.B: return "b"

fn main()
    var e = E.A(Some(Some(f"old{1}")))
    let kept = e
    match e
        E.A(var opt)
            match opt
                Some(Some(var s))
                    s = f"new{2}"
                default
                    println("d")
        default
            println("other")
    println(f"{show(kept)} {show(e)}")
"#;
    assert_runs_clean(program, "Some(Some(old1)) Some(Some(new2))");
}

/// `String??` holds its outer layer in a box of its own around the string's
/// nullable pointer, and `let kept = o` shares that box: a write through a
/// slot under it copies the box first, so `kept` keeps what it held.
#[test]
fn a_write_through_a_slot_under_a_boxed_optional_layer_spares_a_sharer() {
    let program = r#"
use system.io

fn main()
    var o Option<String?> = Some(Some("old"))
    let kept = o
    match o
        Some(Some(var s))
            s = "new"
        default
            println("none")
    println(f"{kept} {o}")
"#;
    assert_runs_clean(program, "Some(Some(old)) Some(Some(new))");
}

#[test]
fn a_nested_match_through_a_slot_under_a_boxed_optional_layer_spares_a_sharer() {
    let program = r#"
use system.io

fn main()
    var o Option<String?> = Some(Some(f"old{1}"))
    let kept = o
    match o
        Some(var inner)
            match inner
                Some(var s)
                    s = f"new{2}"
                None
                    println("inner none")
        None
            println("none")
    println(f"{kept} {o}")
"#;
    assert_runs_clean(program, "Some(Some(old1)) Some(Some(new2))");
}

#[test]
fn a_tuple_slot_under_a_boxed_optional_layer_spares_a_sharer() {
    let program = r#"
use system.io

fn main()
    var p (int, Option<String?>) = (1, Some(Some(f"old{1}")))
    let kept = p
    match p
        (x, Some(Some(var s)))
            s = f"new{x}"
        default
            println("other")
    println(f"{kept.1} {p.1}")
"#;
    assert_runs_clean(program, "Some(Some(old1)) Some(Some(new1))");
}

#[test]
fn replacing_a_boxed_optional_layer_through_its_slot_spares_a_sharer() {
    let program = r#"
use system.io

fn main()
    var o Option<String?> = Some(Some(f"old{1}"))
    let kept = o
    match o
        Some(var inner)
            inner = None
        None
            println("none")
    println(f"{kept} {o}")
"#;
    assert_runs_clean(program, "Some(Some(old1)) Some(None)");
}

#[test]
fn a_slot_under_a_boxed_optional_layer_handed_out_spares_a_sharer() {
    let program = r#"
use system.io

fn renew(t out String?)
    t = f"new{2}"

fn main()
    var o Option<String?> = Some(Some(f"old{1}"))
    let kept = o
    match o
        Some(var inner)
            renew(out inner)
        None
            println("none")
    println(f"{kept} {o}")
"#;
    assert_runs_clean(program, "Some(Some(old1)) Some(Some(new2))");
}

#[test]
fn a_slot_under_two_boxed_optional_layers_spares_a_sharer() {
    let program = r#"
use system.io

fn main()
    var o Option<Option<String?>> = Some(Some(Some(f"old{1}")))
    let kept = o
    match o
        Some(Some(Some(var s)))
            s = f"new{2}"
        default
            println("none")
    println(f"{kept} {o}")
"#;
    assert_runs_clean(program, "Some(Some(Some(old1))) Some(Some(Some(new2)))");
}

#[test]
fn a_some_copy_of_a_shared_class_field_is_accepted_and_reads_the_old_value() {
    let program = r#"
use system.io

class C
    public var e (String, String)?

fn main()
    var c = C(e: Some(("a", "b")))
    var d = c
    match c.e
        Some((s, t))
            d.e = None
            println(f"{s} {t}")
            d.e = Some((f"{s}x", f"{t}y"))
        None
            println("o")
    match c.e
        Some((s, t)): println(f"{s} {t}")
        None: println("none")
"#;
    assert_runs_clean(program, "a b\nax by");
}

/// `String?` is held as the string's own pointer, null when absent, so its
/// payload has no slot of its own: an `out` argument naming the payload
/// hands over the optional's own word, and the callee's write lands in `o`
/// while `kept` keeps the string it shares.
#[test]
fn a_payload_held_as_its_optionals_pointer_is_handed_out_and_spares_a_sharer() {
    let program = r#"
use system.io

fn renew(t out String)
    t = "new"

fn main()
    var o String? = Some(f"old{1}")
    let kept = o
    match o
        Some(var s)
            renew(out s)
        None
            println("none")
    if let Some(var s) = o
        renew(out s)
    println(f"{o} {kept}")
"#;
    assert_runs_clean(program, "Some(new) Some(old1)");
}

#[test]
fn a_class_instance_payload_is_handed_out_and_spares_a_sharer() {
    let program = r#"
use system.io

class C
    var n int

fn renew(c out C)
    c = C(n: 7)

fn bump(c out C)
    c.n = c.n + 1

fn show(o C?) String
    match o
        Some(c): return f"{c.n}"
        None: return "none"

fn main()
    var o C? = Some(C(n: 1))
    let kept = o
    match o
        Some(var c)
            renew(out c)
            bump(out c)
        None
            println("none")
    println(f"{show(o)} {show(kept)}")
"#;
    assert_runs_clean(program, "8 1");
}

/// A list handed out of the payload is grown in place: the callee's push
/// copies the block only while `kept` shares it, and the copy lands in `o`.
#[test]
fn a_list_payload_is_grown_in_place_through_an_out_parameter() {
    let program = r#"
use system.io
use system.collections.list

fn grow(xs out List<int>)
    xs.push(9)

fn size(o List<int>?) int
    match o
        Some(xs): return xs.length()
        None: return 0

fn main()
    var o List<int>? = Some(List([1, 2]))
    let kept = o
    match o
        Some(var xs)
            grow(out xs)
            grow(out xs)
        None
            println("none")
    println(f"{size(o)} {size(kept)}")
"#;
    assert_runs_clean(program, "4 2");
    let checks = [("MIRI_RC_STATS", "1")];
    let result = miri_run_with_env_multiple(program, &checks);
    let copies = (result.stderr.split_whitespace())
        .find_map(|field| field.strip_prefix("cow_copy="))
        .and_then(|count| count.parse::<usize>().ok());
    assert_eq!(
        copies,
        Some(1),
        "one copy, while kept shares the list:\n{}",
        result.output()
    );
}

#[test]
fn a_pointer_payload_in_a_field_an_element_and_a_loop_binding_is_handed_out() {
    let program = r#"
use system.io
use system.collections.list

fn renew(t out String)
    t = f"new{2}"

struct H
    name String?

fn main()
    var h = H(name: Some(f"old{1}"))
    let kept_h = h
    match h.name
        Some(var s)
            renew(out s)
        None
            println("none")
    var xs = List<String?>([Some(f"old{3}"), None])
    let kept_xs = xs
    match xs[0]
        Some(var s)
            renew(out s)
        None
            println("none")
    var ys = List<String?>([None, Some(f"old{4}")])
    let kept_ys = ys
    for y in ys
        match y
            Some(var s)
                renew(out s)
            None
                println("skip")
    println(f"{h.name} {kept_h.name} {xs[0]} {kept_xs[0]} {ys[1]} {kept_ys[1]}")
"#;
    assert_runs_clean(
        program,
        "skip\nSome(new2) Some(old1) Some(new2) Some(old3) Some(new2) Some(old4)",
    );
}

#[test]
fn a_pointer_payload_of_an_out_parameter_is_handed_out() {
    let program = r#"
use system.io

fn renew(t out String)
    t = f"new{2}"

fn touch(o out String?)
    match o
        Some(var s)
            renew(out s)
        None
            println("none")

fn main()
    var o String? = Some(f"old{1}")
    let kept = o
    touch(out o)
    println(f"{o} {kept}")
"#;
    assert_runs_clean(program, "Some(new2) Some(old1)");
}

/// `String??` holds its outer layer in a box of its own around the inner
/// layer, the string's pointer: the box is copied first, and the inner
/// payload handed out is the word the box holds.
#[test]
fn a_pointer_payload_under_a_boxed_layer_is_handed_out_and_spares_a_sharer() {
    let program = r#"
use system.io

fn renew(t out String)
    t = f"new{2}"

fn main()
    var o Option<String?> = Some(Some(f"old{1}"))
    let kept = o
    match o
        Some(Some(var s))
            renew(out s)
        default
            println("none")
    println(f"{o} {kept}")
"#;
    assert_runs_clean(program, "Some(Some(new2)) Some(Some(old1))");
}
