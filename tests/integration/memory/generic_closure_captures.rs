// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A closure does not own what it captures, so its body may read a capture
//! but never keep, move or return it. A generic body reads its type
//! parameter as a resource only at the copies compiled at one: a closure
//! there handing on a captured value of that type is refused at those
//! copies, naming the copy, and accepted at every copy where the value is no
//! resource. A generic body keeping its own parameter in a literal moves it
//! at a resource copy, as the same body written at the resource does. Every
//! run is checked that a hooked value never gains a second holder.

use super::super::utils::*;

const TRAY: &str = r#"
use system.collections.list

trait Tray
    fn label() int

class Lid implements Tray
    public var id int
    fn init(id int)
        self.id = id
    fn label() int
        return self.id
    fn drop(self)
        println(f"closed {self.id}")
"#;

fn with_tray(program: &str) -> String {
    format!("{TRAY}\n{program}")
}

const STORED_IN_A_LITERAL: &str = r#"
fn later<T>(x T) fn() int
    return fn() int
        let items = List<T>([x])
        return items.length()
"#;

/// The refusal names the copy that makes the captured value a resource.
fn assert_compiled_at(refusal: &miri::diagnostics::json::JsonDiagnostic, copy: &str) {
    let note = format!("the body is compiled at `{copy}`, where the value is a resource");
    assert!((refusal.message).contains(&note), "{refusal:#?}");
}

fn assert_capture_refused_at(program: &str, marker: &str, copy: &str) {
    let refusal = assert_refused_at(&with_tray(program), "MER_OWN_005", marker);
    assert!(
        (refusal.message).contains("is captured by the closure, and the closure does not own it"),
        "{refusal:#?}"
    );
    assert_compiled_at(&refusal, copy);
}

/// A closure storing a captured value of its function's type parameter in
/// a literal is refused where the function is compiled at a hooked class.
#[test]
fn a_generic_closure_storing_its_capture_in_a_literal_is_refused_at_a_hooked_class() {
    let program = format!(
        "{STORED_IN_A_LITERAL}
fn main()
    let t = Lid(1)
    let f = later(t)
    println(f\"{{f()}}\")
"
    );
    assert_capture_refused_at(&program, "List<T>([x])", "Lid");
}

/// The same closure is refused where the function is compiled at a trait a
/// hooked class implements: a value held at the trait is a resource.
#[test]
fn a_generic_closure_storing_its_capture_in_a_literal_is_refused_at_a_hooked_trait() {
    let program = format!(
        "{STORED_IN_A_LITERAL}
fn main()
    let t Tray = Lid(1)
    let f = later(t)
    println(f\"{{f()}}\")
"
    );
    assert_capture_refused_at(&program, "List<T>([x])", "Tray");
}

/// A closure pushing its capture into a list is refused at a hooked class.
#[test]
fn a_generic_closure_pushing_its_capture_is_refused_at_a_hooked_class() {
    let program = r#"
fn later<T>(x T) fn() int
    return fn() int
        var items = List<T>()
        items.push(x)
        return items.length()

fn main()
    let f = later(Lid(1))
    println(f"{f()}")
"#;
    assert_capture_refused_at(program, "items.push(x)", "Lid");
}

/// A closure binding its capture to a local of its own is refused at a
/// hooked class: the binding would move the capture.
#[test]
fn a_generic_closure_binding_its_capture_to_a_local_is_refused_at_a_hooked_class() {
    let program = r#"
fn later<T>(x T) fn() int
    return fn() int
        let held = x
        var items = List<T>()
        items.push(held)
        return items.length()

fn main()
    let f = later(Lid(1))
    println(f"{f()}")
"#;
    assert_capture_refused_at(program, "let held = x", "Lid");
}

/// A closure returning its capture is refused at a hooked class.
#[test]
fn a_generic_closure_returning_its_capture_is_refused_at_a_hooked_class() {
    let program = r#"
fn later<T>(x T) fn() T
    return fn() T
        return x

fn main()
    let f = later(Lid(1))
    let lid = f()
    println(f"{lid.id}")
"#;
    assert_capture_refused_at(program, "return x", "Lid");
}

/// At `int` the captured value is no resource: the closure storing it, and
/// a closure binding and returning it, compile and run.
#[test]
fn a_generic_closure_handing_on_its_capture_runs_at_int() {
    assert_heap_guard_output(
        &format!(
            "use system.collections.list
{STORED_IN_A_LITERAL}
fn echo<T>(x T) fn() T
    return fn() T
        let held = x
        return held

fn main()
    let f = later(5)
    let g = echo(7)
    println(f\"{{f()}} {{g()}}\")
"
        ),
        "1 7",
    );
}

/// At a trait no class running a hook implements, the captured value is no
/// resource: the closure storing it compiles and runs.
#[test]
fn a_generic_closure_storing_its_capture_runs_at_a_trait_with_no_hooked_class() {
    assert_heap_guard_output(
        &format!(
            "use system.collections.list

trait Shape
    fn area() int

class Square implements Shape
    public var side int
    fn init(side int)
        self.side = side
    fn area() int
        return self.side * self.side
{STORED_IN_A_LITERAL}
fn main()
    let s Shape = Square(3)
    let f = later(s)
    println(f\"{{f()}} {{s.area()}}\")
"
        ),
        "1 9",
    );
}

/// A generic function storing its parameter in a literal moves it there at
/// a hooked class: the hook runs once, where the list ends, before the
/// function hands back its result.
#[test]
fn a_generic_function_storing_its_parameter_in_a_literal_moves_it_at_a_hooked_class() {
    assert_heap_guard_output(
        &with_tray(
            r#"
fn keep<T>(x T) int
    let items = List<T>([x])
    return items.length()

fn main()
    println(f"{keep(Lid(1))}")
    println(f"{keep(2)}")
"#,
        ),
        "closed 1\n1\n1",
    );
}

/// A generic function storing its parameter in a second literal after the
/// first kept it is refused at a hooked class, naming the copy, and runs at
/// `int`.
#[test]
fn a_generic_function_storing_its_parameter_twice_is_refused_at_a_hooked_class() {
    let body = r#"
fn keep<T>(x T) int
    let items = List<T>([x])
    let more = List<T>([x])
    return items.length() + more.length()
"#;
    let refused = with_tray(&format!(
        "{body}\nfn main()\n    println(f\"{{keep(Lid(1))}}\")\n"
    ));
    let refusal = assert_refused_at(&refused, "MER_OWN_003", "let more = List<T>([x])");
    assert_compiled_at(&refusal, "Lid");
    let accepted = with_tray(&format!(
        "{body}\nfn main()\n    println(f\"{{keep(4)}}\")\n"
    ));
    assert_heap_guard_output(&accepted, "2");
}

const NESTED_CAPTURE: &str = r#"
fn later<T>(x T) fn() fn() int
    return fn() fn() int
        return fn() int
            let items = List<T>([x])
            return items.length()
"#;

/// A closure creating a kept closure that captures a value of its
/// function's type parameter runs at `int`: there the value is no resource,
/// so capturing it again hands nothing on.
#[test]
fn a_nested_generic_closure_capturing_its_capture_runs_at_int() {
    assert_heap_guard_output(
        &format!(
            "use system.collections.list
{NESTED_CAPTURE}
fn main()
    let f = later(5)
    let g = f()
    println(f\"{{g()}}\")
"
        ),
        "1",
    );
}

/// The same nested closure is refused where the function is compiled at a
/// hooked class: the outer closure does not own the value, so it cannot
/// capture it into a closure it hands on.
#[test]
fn a_nested_generic_closure_capturing_its_capture_is_refused_at_a_hooked_class() {
    let program = format!(
        "{NESTED_CAPTURE}
fn main()
    let f = later(Lid(1))
    let g = f()
    println(f\"{{g()}}\")
"
    );
    assert_capture_refused_at(&program, "List<T>([x])", "Lid");
}

/// And where it is compiled at a trait a hooked class implements.
#[test]
fn a_nested_generic_closure_capturing_its_capture_is_refused_at_a_hooked_trait() {
    let program = format!(
        "{NESTED_CAPTURE}
fn main()
    let t Tray = Lid(1)
    let f = later(t)
    let g = f()
    println(f\"{{g()}}\")
"
    );
    assert_capture_refused_at(&program, "List<T>([x])", "Tray");
}

/// A closure creating a kept closure that only reads its capture is refused
/// at the capture itself where the value is a resource, naming the copy,
/// and runs at a class with no hook.
#[test]
fn a_nested_generic_closure_reading_its_capture_is_refused_only_at_a_hooked_class() {
    let body = r#"
class Cup implements Tray
    fn label() int
        return 3

fn later<T implements Tray>(x T) fn() fn() int
    return fn() fn() int
        return fn() int: x.label()
"#;
    let refused =
        format!("{body}\nfn main()\n    let f = later(Lid(1))\n    println(f\"{{f()()}}\")\n");
    assert_capture_refused_at(&refused, "fn() int: x.label()", "Lid");
    let accepted = with_tray(&format!(
        "{body}\nfn main()\n    let f = later(Cup())\n    println(f\"{{f()()}}\")\n"
    ));
    assert_heap_guard_output(&accepted, "3");
}

/// A closure capturing a resource of a written type into a closure it
/// hands on is refused at every program, the type being no parameter.
#[test]
fn a_nested_closure_capturing_a_captured_resource_is_refused() {
    let program = with_tray(
        r#"
fn later(x Lid) fn() fn() int
    return fn() fn() int
        return fn() int
            return x.label()

fn main()
    let f = later(Lid(1))
    let g = f()
    println(f"{g()}")
"#,
    );
    let refusal = assert_refused_at(&program, "MER_OWN_005", "return x.label()");
    assert!(
        (refusal.message).contains("is captured by the closure, and the closure does not own it"),
        "{refusal:#?}"
    );
}
