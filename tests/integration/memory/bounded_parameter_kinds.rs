// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A field typed by a type parameter whose bound is a trait some class with
//! a drop hook implements is a resource exactly at the instances binding the
//! parameter to one. The bound says what the argument may be, not what it
//! is: `IBase<Plain>` holds a class without a hook and is a value, copied by
//! a second binding, where `IBase<Hooked>` holds one and is moved. The same
//! holds when the parameter sits in an optional, an array or an enum's
//! payload, and for a bound no class with a hook implements. Every run reads
//! the exact output under the heap guard, and the hook check confirms no
//! hooked value gains a second holder.

use super::super::utils::*;

/// Two traits: one a class with a hook implements, one no such class does.
const CLASSES: &str = r#"
trait Named
    fn name() int

trait Quiet
    fn quiet() int

class Plain implements Named, Quiet
    fn init()
        return
    public fn name() int
        return 1
    public fn quiet() int
        return 1

class Hooked implements Named
    fn init()
        return
    public fn name() int
        return 2
    fn drop(self)
        println("hooked dropped")
"#;

/// A class whose field is the bounded parameter itself.
const DIRECT: &str = r#"
class IBase<S implements Named>
    public var s S
    public var x int
    fn init(s S, x int)
        self.s = s
        self.x = x
"#;

/// `CLASSES`, then `declarations`, then `main` running `body`.
fn program(declarations: &str, body: &str) -> String {
    format!("{CLASSES}\n{declarations}\nfn main()\n{body}")
}

/// `source` runs, printing exactly `expected` with the heap guard silent and
/// every hooked value held once, and the type checker refuses nothing and
/// warns of no unconsumed resource.
fn assert_copies_and_runs(source: &str, expected: &str) {
    assert_no_diagnostic(source, "MER_OWN_001");
    assert_no_diagnostic(source, "MER_OWN_003");
    assert_heap_guard_output(source, expected);
    assert_hook_check_output(source, expected);
}

#[test]
fn a_bounded_field_at_a_class_without_a_hook_is_copied() {
    let source = program(
        DIRECT,
        "    let h = IBase<Plain>(Plain(), 1)\n    let g = h\n    println(f\"{g.x + h.x}\")\n",
    );
    assert_copies_and_runs(&source, "2");
}

#[test]
fn a_bounded_field_at_a_class_with_a_hook_is_moved() {
    let source = program(
        DIRECT,
        "    let h = IBase<Hooked>(Hooked(), 1)\n    let g = h\n    println(f\"{g.x + h.x}\")\n",
    );
    assert_compiler_error(&source, "'h' was consumed by 'assignment to 'g''");
}

#[test]
fn a_bounded_field_at_a_class_with_a_hook_left_unconsumed_is_warned() {
    let source = program(
        DIRECT,
        "    let h = IBase<Hooked>(Hooked(), 1)\n    let g = h\n    println(f\"{g.x}\")\n",
    );
    assert_compiler_warning(
        &source,
        "resource 'g' of type 'IBase<Hooked>' was not consumed before scope exit",
    );
    assert_heap_guard_output(&source, "1\nhooked dropped");
    assert_hook_check_output(&source, "1\nhooked dropped");
}

#[test]
fn a_bounded_optional_field_at_a_class_without_a_hook_is_copied() {
    let declarations = r#"
class OBase<S implements Named>
    public var s S?
    public var x int
    fn init(s S?, x int)
        self.s = s
        self.x = x
"#;
    let source = program(
        declarations,
        "    let h = OBase<Plain>(Some(Plain()), 1)\n    let g = h\n    println(f\"{g.x + h.x}\")\n",
    );
    assert_copies_and_runs(&source, "2");
}

#[test]
fn a_bounded_array_field_at_a_class_without_a_hook_is_copied() {
    let declarations = r#"
class ABase<S implements Named>
    public var s [S; 2]
    public var x int
    fn init(s [S; 2], x int)
        self.s = s
        self.x = x
"#;
    let source = program(
        declarations,
        "    let h = ABase<Plain>([Plain(), Plain()], 1)\n    let g = h\n    println(f\"{g.x + h.x}\")\n",
    );
    assert_copies_and_runs(&source, "2");
}

/// A generic enum whose payload is the bounded parameter, and a reader of it.
const SLOT: &str = r#"
enum Slot<S implements Named>
    Filled(S)
    Vacant

fn show<S implements Named>(s Slot<S>) int
    match s
        Slot.Filled(v): return v.name()
        Slot.Vacant: return 0
"#;

#[test]
fn a_bounded_enum_payload_at_a_class_without_a_hook_is_copied() {
    let source = program(
        SLOT,
        "    let h Slot<Plain> = Slot.Filled(Plain())\n    let g = h\n    println(f\"{show(g) + show(h)}\")\n",
    );
    assert_copies_and_runs(&source, "2");
}

#[test]
fn a_bounded_enum_payload_at_a_class_with_a_hook_is_moved() {
    let source = program(
        SLOT,
        "    let h Slot<Hooked> = Slot.Filled(Hooked())\n    let g = h\n    println(f\"{show(g) + show(h)}\")\n",
    );
    assert_compiler_error(&source, "'h' was consumed by 'assignment to 'g''");
}

#[test]
fn a_field_bounded_by_a_trait_no_hooked_class_implements_is_copied() {
    let declarations = r#"
class QBase<S implements Quiet>
    public var s S
    public var x int
    fn init(s S, x int)
        self.s = s
        self.x = x
"#;
    let source = program(
        declarations,
        "    let h = QBase<Plain>(Plain(), 1)\n    let g = h\n    println(f\"{g.x + h.x}\")\n",
    );
    assert_copies_and_runs(&source, "2");
}

/// A generic function building the class at its own bounded parameter.
const MAKE: &str = r#"
fn make<S implements Named>(s S, x int) int
    let h = IBase<S>(s, x)
    return h.x + h.s.name()
"#;

#[test]
fn a_generic_binding_of_a_bounded_field_at_a_copy_without_a_hook_is_not_warned() {
    let declarations = format!("{DIRECT}\n{MAKE}");
    let source = program(&declarations, "    println(f\"{make(Plain(), 1)}\")\n");
    assert_no_diagnostic(&source, "MER_OWN_001");
    assert_heap_guard_output(&source, "2");
}

#[test]
fn a_generic_binding_of_a_bounded_field_at_a_copy_with_a_hook_is_warned() {
    let declarations = format!("{DIRECT}\n{MAKE}");
    let source = program(&declarations, "    println(f\"{make(Hooked(), 1)}\")\n");
    assert_compiler_warning(
        &source,
        "resource 'h' of type 'IBase<S>' was not consumed before scope exit",
    );
    assert_heap_guard_output(&source, "hooked dropped\n3");
}
