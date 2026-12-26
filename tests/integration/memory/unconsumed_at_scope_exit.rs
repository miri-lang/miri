// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The scope-exit warning (MER_OWN_001) names a resource a scope ends
//! without consuming, as the consumption check records it.
//!
//! A body compiled once per copy, a generic function among them, holds a
//! value whose type names one of its type parameters, `Box<T>`, that is a
//! resource at some copies only. The warning is decided per copy: it is
//! given when some copy the program reaches binds the parameters so that
//! the value holds a resource, and never at a body whose every copy holds
//! none. A warning never flips the JSON envelope's `ok`.

use super::super::utils::*;
use crate::utils::miri_check_json;

const RESOURCE: &str = r#"
class Res
    public var n int
    fn init(n int)
        self.n = n
    fn drop(self)
        println(f"drop {self.n}")
"#;

/// A generic class over an unbounded parameter, and a generic function
/// leaving one built at its own parameter unconsumed.
const UNBOUNDED: &str = r#"
class Box<T>
    public var item T
    public var x int
    fn init(item T, x int)
        self.item = item
        self.x = x

fn boxed<T>(item T, x int) int
    let b = Box<T>(item, x)
    return b.x
"#;

/// A generic class over a parameter bounded by a trait one implementing
/// class of which runs a hook, and a generic function leaving one built at
/// its own parameter unconsumed.
const BOUNDED: &str = r#"
trait Named
    fn name() int

class Plain implements Named
    fn init()
        return
    public fn name() int
        return 1

class Hooked implements Named
    fn init()
        return
    public fn name() int
        return 2
    fn drop(self)
        println("hooked dropped")

class IBase<S implements Named>
    public var s S
    public var x int
    fn init(s S, x int)
        self.s = s
        self.x = x

fn make<S implements Named>(s S, x int) int
    let h = IBase<S>(s, x)
    return h.x + h.s.name()
"#;

/// `RESOURCE`, then `declarations`, then `main` running `body`.
fn program(declarations: &str, body: &str) -> String {
    format!("{RESOURCE}\n{declarations}\nfn main()\n{body}")
}

/// The warning for the binding `name` of the type spelled `spelled`.
fn unconsumed_warning(name: &str, spelled: &str) -> String {
    format!("resource '{name}' of type '{spelled}' was not consumed before scope exit")
}

/// How many MER_OWN_001 warnings checking `source` reports.
fn warnings_in(source: &str) -> usize {
    (miri_check_json(source).diagnostics.into_iter())
        .filter(|diagnostic| diagnostic.code.as_deref() == Some("MER_OWN_001"))
        .count()
}

#[test]
fn a_generic_binding_of_an_unbounded_parameter_is_warned_at_a_resource_copy() {
    let source = program(UNBOUNDED, "    println(f\"{boxed(Res(3), 1)}\")\n");
    assert_compiler_warning(&source, &unconsumed_warning("b", "Box<T>"));
    assert_heap_guard_output(&source, "drop 3\n1");
}

#[test]
fn a_generic_binding_of_an_unbounded_parameter_at_a_plain_copy_is_not_warned() {
    let source = program(UNBOUNDED, "    println(f\"{boxed(5, 1)}\")\n");
    assert_no_diagnostic(&source, "MER_OWN_001");
}

#[test]
fn a_generic_body_the_program_never_reaches_is_not_warned() {
    let source = program(UNBOUNDED, "    println(\"end\")\n");
    assert_no_diagnostic(&source, "MER_OWN_001");
}

#[test]
fn a_generic_binding_is_warned_once_when_one_of_its_copies_holds_a_resource() {
    let source = program(
        UNBOUNDED,
        "    println(f\"{boxed(5, 1)}\")\n    println(f\"{boxed(Res(3), 1)}\")\n",
    );
    assert_eq!(warnings_in(&source), 1, "one warning for 'b':\n{source}");
}

#[test]
fn a_generic_binding_of_a_bounded_parameter_is_warned_at_a_hooked_copy() {
    let source = program(BOUNDED, "    println(f\"{make(Hooked(), 1)}\")\n");
    assert_compiler_warning(&source, &unconsumed_warning("h", "IBase<S>"));
    assert_heap_guard_output(&source, "hooked dropped\n3");
}

#[test]
fn a_generic_binding_warned_at_a_resource_copy_leaves_the_envelope_ok() {
    let source = program(UNBOUNDED, "    println(f\"{boxed(Res(3), 1)}\")\n");
    let envelope = miri_check_json(&source);
    let warned = (envelope.diagnostics.iter())
        .any(|diagnostic| diagnostic.code.as_deref() == Some("MER_OWN_001"));
    assert!(warned, "the warning is reported:\n{source}");
    assert!(envelope.ok, "a warning never flips ok:\n{source}");
}

#[test]
fn a_resource_left_unconsumed_beside_a_generic_body_is_still_warned() {
    let source = program(
        UNBOUNDED,
        "    let r = Res(1)\n    println(f\"{boxed(5, r.n)}\")\n",
    );
    assert_compiler_warning(&source, &unconsumed_warning("r", "Res"));
}

/// Two functions keeping the resource they are handed: in a closure, and in
/// a local list.
const KEEPING_HELPERS: &str = r#"
use system.collections.list

fn keep_in_closure(r Res)
    let f = fn() int: r.n
    println(f"{f()}")

fn keep_in_list(r Res)
    var l = List<Res>()
    l.push(r)
    println(f"{l.length()}")
"#;

#[test]
fn a_resource_handed_to_a_function_keeping_it_in_a_closure_is_not_warned() {
    let source = program(
        KEEPING_HELPERS,
        "    let a = Res(1)\n    keep_in_closure(a)\n",
    );
    assert_no_diagnostic(&source, "resource 'a'");
    assert_heap_guard_output(&source, "1\ndrop 1");
}

#[test]
fn a_resource_handed_to_a_function_keeping_it_in_a_local_list_is_not_warned() {
    let source = program(KEEPING_HELPERS, "    let a = Res(1)\n    keep_in_list(a)\n");
    assert_no_diagnostic(&source, "resource 'a'");
}
