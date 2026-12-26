// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A value of a type parameter is a resource at the copies of its body that
//! bind the parameter to one.
//!
//! A generic body is compiled once for each set of types the program reaches
//! it at. A value it owns whose type names a type parameter (`T`, `T?`, a
//! tuple holding `T`, `Holder<T>`) runs a `drop` hook when released at a copy
//! binding `T` to a type with one, and none at a copy binding `T` to `int`.
//! Live across a call that may end the process, such a value is refused
//! (MER_OWN_014) at the copy where its release reaches a hook, the note naming
//! that copy, and accepted at every other.

use super::utils::*;
use crate::utils::{miri_check_json, miri_run};

const CODE: &str = "MER_OWN_014";

const LOG: &str = "use system.process

class Log
    var buf String
    fn drop(self)
        println(f\"flushed {self.buf}\")
";

/// `LOG` followed by `rest`.
fn with_log(rest: &str) -> String {
    format!("{LOG}\n{rest}")
}

/// The MER_OWN_014 refusals of `code`, each as its debug rendering.
fn exit_refusals(code: &str) -> Vec<String> {
    (miri_check_json(code).diagnostics.into_iter())
        .filter(|d| d.code.as_deref() == Some(CODE))
        .map(|d| format!("{d:#?}"))
        .collect()
}

/// Asserts `code` is refused once, at the line holding `marker`, the
/// refusal saying each of `fragments`.
fn assert_refused_once_naming(code: &str, marker: &str, fragments: &[&str]) {
    let diagnostic = format!("{:#?}", assert_refused_at(code, CODE, marker));
    for fragment in fragments {
        assert!(
            diagnostic.contains(fragment),
            "expected '{fragment}' in:\n{diagnostic}"
        );
    }
    let found = exit_refusals(code);
    assert_eq!(found.len(), 1, "one refusal of:\n{code}\n{found:#?}");
}

/// Asserts `code` compiles, passes the verifiers, and runs to `exit(0)`
/// printing `expected`.
fn assert_exits_cleanly_with(code: &str, expected: &str) {
    let result = miri_run(code);
    assert!(result.success, "exit(0) succeeds:\n{}", result.output());
    assert!(
        result.output().contains(expected),
        "expected '{expected}' in:\n{}",
        result.output()
    );
}

const KEEP_HELD: &str = "fn keep<T>(x T)
    let held = x
    println(\"kept\")
    exit(0)
";

#[test]
fn test_a_binding_of_a_type_parameter_is_refused_at_the_copy_binding_a_resource() {
    let code = with_log(&format!(
        "{KEEP_HELD}
fn main()
    let log = Log(buf: \"pending\")
    keep(log)"
    ));
    assert_refused_once_naming(
        &code,
        "exit(0)",
        &[
            "'held'",
            "exit",
            "compiled at `Log`",
            "a function that takes it over",
        ],
    );
}

#[test]
fn test_a_binding_of_a_type_parameter_at_hook_free_copies_is_accepted() {
    let code = format!(
        "use system.process

{KEEP_HELD}
fn main()
    keep(3)
    keep(\"s\")"
    );
    assert_exits_cleanly_with(&code, "kept");
}

#[test]
fn test_a_body_reached_at_a_resource_and_at_int_is_refused_for_the_resource_only() {
    let code = with_log(&format!(
        "{KEEP_HELD}
fn main()
    keep(1)
    let log = Log(buf: \"pending\")
    keep(log)"
    ));
    assert_refused_once_naming(&code, "exit(0)", &["'held'", "compiled at `Log`"]);
    let found = exit_refusals(&code);
    assert!(
        !found[0].contains("compiled at `int`"),
        "the int copy runs no hook: {found:#?}"
    );
}

#[test]
fn test_a_generic_class_built_at_a_type_parameter_is_refused_at_the_copy_binding_a_resource() {
    let body = "class Holder<T>
    var item T

fn hold<T>(x T)
    let h = Holder<T>(item: x)
    println(\"held\")
    exit(0)
";
    let refused = with_log(&format!(
        "{body}
fn main()
    let log = Log(buf: \"pending\")
    hold(log)"
    ));
    assert_refused_once_naming(&refused, "exit(0)", &["'h'", "compiled at `Log`"]);
    let accepted = format!("use system.process\n\n{body}\nfn main()\n    hold(3)");
    assert_exits_cleanly_with(&accepted, "held");
}

#[test]
fn test_a_binding_in_a_method_of_a_generic_class_is_refused_at_the_instance_binding_a_resource() {
    let body = "class Box<T>
    var count int
    fn stop(self, x T)
        let held = x
        println(\"stopping\")
        exit(0)
";
    let refused = with_log(&format!(
        "{body}
fn main()
    let b = Box<Log>(count: 0)
    let log = Log(buf: \"pending\")
    b.stop(log)"
    ));
    assert_refused_once_naming(&refused, "exit(0)", &["'held'", "compiled at `Log`"]);
    let accepted = format!(
        "use system.process\n\n{body}\nfn main()\n    let b = Box<int>(count: 0)\n    b.stop(3)"
    );
    assert_exits_cleanly_with(&accepted, "stopping");
}

#[test]
fn test_an_optional_of_a_type_parameter_is_refused_at_the_copy_binding_a_resource() {
    let body = "fn wrap<T>(x T)
    let o T? = x
    println(\"wrapped\")
    exit(0)
";
    let refused = with_log(&format!(
        "{body}
fn main()
    let log = Log(buf: \"pending\")
    wrap(log)"
    ));
    assert_refused_once_naming(&refused, "exit(0)", &["'o'", "compiled at `Log`"]);
    let accepted = format!("use system.process\n\n{body}\nfn main()\n    wrap(3)");
    assert_exits_cleanly_with(&accepted, "wrapped");
}

#[test]
fn test_a_tuple_holding_a_type_parameter_is_refused_at_the_copy_binding_a_resource() {
    let body = "fn pair<T>(x T)
    let t = (x, 1)
    println(\"paired\")
    exit(0)
";
    let refused = with_log(&format!(
        "{body}
fn main()
    let log = Log(buf: \"pending\")
    pair(log)"
    ));
    assert_refused_once_naming(&refused, "exit(0)", &["'t'", "compiled at `Log`"]);
    let accepted = format!("use system.process\n\n{body}\nfn main()\n    pair(3)");
    assert_exits_cleanly_with(&accepted, "paired");
}

#[test]
fn test_a_kept_parameter_of_a_type_parameter_is_refused_at_the_copy_binding_a_resource() {
    let body = "fn keep<T>(x T, go bool)
    if go
        let held = x
        println(\"held\")
    println(\"stopping\")
    exit(0)
";
    let refused = with_log(&format!(
        "{body}
fn main()
    let log = Log(buf: \"pending\")
    keep(log, false)"
    ));
    assert_refused_once_naming(&refused, "exit(0)", &["'x'", "compiled at `Log`"]);
    let accepted = format!("use system.process\n\n{body}\nfn main()\n    keep(3, false)");
    assert_exits_cleanly_with(&accepted, "stopping");
}

#[test]
fn test_handing_the_binding_on_before_the_exit_runs_its_hook_at_every_copy() {
    let code = with_log(
        "fn finish<T>(x T)
    let done = x
    println(\"finished\")

fn keep<T>(x T)
    let held = x
    finish(held)
    exit(0)

fn main()
    let log = Log(buf: \"pending\")
    keep(log)
    keep(1)",
    );
    assert_exits_cleanly_with(&code, "finished\nflushed pending");
}
