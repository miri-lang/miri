// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A call naming its body through a member is judged by that body.
//!
//! `P.exit(3)` runs the function the module alias `P` reaches, `Util.stop(5)`
//! the static method the type `Util` declares, and `s.halt(4)` on a value of
//! a type parameter the `halt` of whichever type a copy of the body binds the
//! parameter to. Each may end the process exactly when that body may, so a
//! resource live across one is refused (MER_OWN_014); a value of a type
//! parameter is judged per copy, the refusal naming the copy it holds at.

use super::utils::*;
use crate::utils::{miri_check_json, miri_run, miri_run_project};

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

/// Asserts `code` is refused at the line holding `marker`, the refusal
/// saying each of `fragments`.
fn assert_refused_naming(code: &str, marker: &str, fragments: &[&str]) -> String {
    let diagnostic = format!("{:#?}", assert_refused_at(code, CODE, marker));
    for fragment in fragments {
        assert!(
            diagnostic.contains(fragment),
            "expected '{fragment}' in:\n{diagnostic}"
        );
    }
    diagnostic
}

/// The MER_OWN_014 refusals of `code`, each as its debug rendering.
fn exit_refusals(code: &str) -> Vec<String> {
    (miri_check_json(code).diagnostics.into_iter())
        .filter(|d| d.code.as_deref() == Some(CODE))
        .map(|d| format!("{d:#?}"))
        .collect()
}

/// Asserts `code` compiles and runs successfully, printing exactly
/// `expected`.
fn assert_prints_exactly(code: &str, expected: &str) {
    let result = miri_run(code);
    assert!(result.success, "the program runs:\n{}", result.output());
    assert_eq!(result.stdout.trim(), expected, "{}", result.output());
}

#[test]
fn test_exit_through_a_module_alias_is_refused() {
    let code = "use system.process as P

class Log
    var buf String
    fn drop(self)
        println(f\"flushed {self.buf}\")

fn main()
    let log = Log(buf: \"pending\")
    P.exit(3)
    println(log.buf)";
    assert_refused_naming(code, "P.exit(3)", &["'log'", "exit", "log.drop()"]);
}

const HELPERS: &str = "use system.process

public fn finish(code int)
    exit(code)

public fn note(text String)
    println(f\"note {text}\")
";

/// A program calling into `HELPERS` through the alias `H`, its `main`
/// written as `body`.
fn helpers_project(body: &str) -> String {
    format!("use local.helpers as H\n\n{LOG}\nfn main()\n{body}")
}

#[test]
fn test_a_helper_that_exits_through_a_module_alias_is_refused() {
    let main = helpers_project(
        "    let log = Log(buf: \"pending\")
    H.finish(3)
    println(log.buf)",
    );
    let files = [("main.mi", main.as_str()), ("helpers.mi", HELPERS)];
    assert_project_compiler_error(&files, CODE);
    let report = check_project_report(&files);
    assert!(report.contains("finish"), "names the helper:\n{report}");
}

#[test]
fn test_a_helper_that_cannot_exit_through_a_module_alias_runs() {
    let main = helpers_project(
        "    let log = Log(buf: \"pending\")
    H.note(log.buf)
    println(log.buf)",
    );
    let result = miri_run_project(&[("main.mi", &main), ("helpers.mi", HELPERS)]);
    assert!(result.success, "the program runs:\n{}", result.output());
    assert_eq!(
        result.stdout.trim(),
        "note pending\npending\nflushed pending",
        "{}",
        result.output()
    );
}

#[test]
fn test_a_resource_lent_to_a_helper_through_a_module_alias_stays_usable() {
    let helpers = format!(
        "{LOG}
public fn show(l Log)
    println(f\"show {{l.buf}}\")
"
    );
    let main = "use local.helpers as H
use local.helpers.{Log}

fn main()
    let log = Log(buf: \"pending\")
    H.show(log)
    println(log.buf)";
    let result = miri_run_project(&[("main.mi", main), ("helpers.mi", &helpers)]);
    assert!(result.success, "the program runs:\n{}", result.output());
    assert_eq!(
        result.stdout.trim(),
        "show pending\npending\nflushed pending",
        "{}",
        result.output()
    );
}

const UTIL: &str = "class Util
    var k int
    static fn stop(n int)
        exit(n)
    static fn show(l Log)
        println(f\"show {l.buf}\")
";

#[test]
fn test_a_static_method_that_exits_is_refused() {
    let code = with_log(&format!(
        "{UTIL}
fn main()
    let log = Log(buf: \"pending\")
    Util.stop(5)
    println(log.buf)"
    ));
    assert_refused_naming(&code, "Util.stop(5)", &["'log'", "Util.stop", "exit"]);
}

#[test]
fn test_a_resource_lent_to_a_static_method_stays_usable() {
    let code = with_log(&format!(
        "{UTIL}
fn main()
    let log = Log(buf: \"pending\")
    Util.show(log)
    println(log.buf)"
    ));
    assert_prints_exactly(&code, "show pending\npending\nflushed pending");
}

const STOPPERS: &str = "trait Stopper
    fn halt(self, n int)

class Hard implements Stopper
    var k int
    fn halt(self, n int)
        exit(n)

class Soft implements Stopper
    var k int
    fn halt(self, n int)
        println(f\"soft {n}\")

fn go<T implements Stopper>(s T)
    let log = Log(buf: \"pending\")
    s.halt(4)
    println(log.buf)
";

#[test]
fn test_a_method_on_a_type_parameter_is_refused_at_the_copy_that_exits() {
    let code = with_log(&format!("{STOPPERS}\nfn main()\n    go(Hard(k: 1))"));
    assert_refused_naming(
        &code,
        "s.halt(4)",
        &["'log'", "Hard.halt", "exit", "compiled at `Hard`"],
    );
}

#[test]
fn test_a_method_on_a_type_parameter_at_copies_that_cannot_exit_runs() {
    let code = with_log(&format!("{STOPPERS}\nfn main()\n    go(Soft(k: 1))"));
    assert_prints_exactly(&code, "soft 4\npending\nflushed pending");
}

#[test]
fn test_a_body_reached_at_both_copies_is_refused_once_for_the_one_that_exits() {
    let code = with_log(&format!(
        "{STOPPERS}\nfn main()\n    go(Soft(k: 1))\n    go(Hard(k: 2))"
    ));
    let diagnostic = assert_refused_naming(&code, "s.halt(4)", &["compiled at `Hard`"]);
    assert!(
        !diagnostic.contains("Soft"),
        "the Soft copy cannot exit: {diagnostic}"
    );
    let found = exit_refusals(&code);
    assert_eq!(found.len(), 1, "one refusal:\n{found:#?}");
}

#[test]
fn test_a_bound_whose_implementors_cannot_exit_runs() {
    let code = with_log(
        "trait Stopper
    fn halt(self, n int)

class Soft implements Stopper
    var k int
    fn halt(self, n int)
        println(f\"soft {n}\")

fn go<T implements Stopper>(s T)
    let log = Log(buf: \"pending\")
    s.halt(4)
    println(log.buf)

fn main()
    go(Soft(k: 1))",
    );
    assert_prints_exactly(&code, "soft 4\npending\nflushed pending");
}

const RELAY: &str = "trait Stopper
    fn halt(self, n int)

class Hard implements Stopper
    var k int
    fn halt(self, n int)
        exit(n)

class Soft implements Stopper
    var k int
    fn halt(self, n int)
        println(f\"soft {n}\")

fn stop<T implements Stopper>(s T)
    s.halt(4)
";

#[test]
fn test_a_call_to_a_body_whose_type_parameter_method_exits_is_refused_at_that_type() {
    let code = with_log(&format!(
        "{RELAY}
fn main()
    let log = Log(buf: \"pending\")
    stop(Hard(k: 1))
    println(log.buf)"
    ));
    assert_refused_naming(&code, "stop(Hard(k: 1))", &["'log'", "Hard.halt", "exit"]);
}

#[test]
fn test_a_call_to_a_body_whose_type_parameter_method_cannot_exit_there_runs() {
    let code = with_log(&format!(
        "{RELAY}
fn main()
    let log = Log(buf: \"pending\")
    stop(Soft(k: 1))
    println(log.buf)
    log.drop()
    stop(Hard(k: 2))"
    ));
    let result = miri_run(&code);
    assert!(
        !result.success,
        "exit(4) fails the run:\n{}",
        result.output()
    );
    assert_eq!(
        result.stdout.trim(),
        "soft 4\npending\nflushed pending",
        "{}",
        result.output()
    );
}

#[test]
fn test_a_type_parameter_handed_on_to_a_body_whose_method_exits_is_refused_per_copy() {
    let code = with_log(&format!(
        "{RELAY}
fn outer<U implements Stopper>(u U)
    let log = Log(buf: \"pending\")
    stop(u)
    println(log.buf)

fn main()
    outer(Soft(k: 1))
    outer(Hard(k: 2))"
    ));
    let diagnostic = assert_refused_naming(
        &code,
        "stop(u)",
        &["'log'", "Hard.halt", "compiled at `Hard`"],
    );
    assert!(
        !diagnostic.contains("Soft"),
        "the Soft copy cannot exit: {diagnostic}"
    );
}

const BOXED: &str = "trait Stopper
    fn halt(self, n int)

class Hard implements Stopper
    var k int
    fn halt(self, n int)
        exit(n)

class Soft implements Stopper
    var k int
    fn halt(self, n int)
        println(f\"soft {n}\")

class Box<T implements Stopper>
    var item T
    fn guarded(self)
        let log = Log(buf: \"pending\")
        self.item.halt(2)
        println(log.buf)
";

#[test]
fn test_a_method_on_a_class_type_parameter_is_refused_at_the_instance_that_exits() {
    let refused = with_log(&format!(
        "{BOXED}\nfn main()\n    let b = Box<Hard>(item: Hard(k: 1))\n    b.guarded()"
    ));
    assert_refused_naming(
        &refused,
        "self.item.halt(2)",
        &["'log'", "Hard.halt", "compiled at `Hard`"],
    );
    let accepted = with_log(&format!(
        "{BOXED}\nfn main()\n    let b = Box<Soft>(item: Soft(k: 1))\n    b.guarded()"
    ));
    assert_prints_exactly(&accepted, "soft 2\npending\nflushed pending");
}

const HOOKED: &str = "trait Stopper
    fn halt(self, n int)

class Hard implements Stopper
    var k int
    fn halt(self, n int)
        exit(n)

class Soft implements Stopper
    var k int
    fn halt(self, n int)
        println(f\"soft {n}\")

class Box<T implements Stopper>
    var item T
    fn drop(self)
        self.item.halt(7)
";

/// `HOOKED` followed by a `main` written as `body`.
fn hooked(body: &str) -> String {
    format!("use system.process\n\n{HOOKED}\nfn main()\n{body}")
}

#[test]
fn test_a_drop_hook_calling_a_class_type_parameter_method_is_refused_at_the_instance_that_exits() {
    let code =
        hooked("    let b = Box<Hard>(item: Hard(k: 1))\n    println(f\"built {b.item.k}\")");
    assert_refused_naming(
        &code,
        "fn drop",
        &["drop", "Hard.halt", "exit", "compiled at `Hard`"],
    );
}

#[test]
fn test_a_drop_hook_calling_a_class_type_parameter_method_at_instances_that_cannot_exit_runs() {
    let code =
        hooked("    let b = Box<Soft>(item: Soft(k: 1))\n    println(f\"built {b.item.k}\")");
    assert_prints_exactly(&code, "built 1\nsoft 7");
}

#[test]
fn test_a_drop_hook_reached_at_both_instances_is_refused_once_for_the_one_that_exits() {
    let code = hooked(
        "    let s = Box<Soft>(item: Soft(k: 1))
    let h = Box<Hard>(item: Hard(k: 2))
    println(f\"built {s.item.k} {h.item.k}\")",
    );
    let diagnostic = assert_refused_naming(&code, "fn drop", &["compiled at `Hard`"]);
    assert!(
        !diagnostic.contains("Soft"),
        "the Soft instance cannot exit: {diagnostic}"
    );
    let found = exit_refusals(&code);
    assert_eq!(found.len(), 1, "one refusal:\n{found:#?}");
}

#[test]
fn test_a_drop_hook_handing_its_type_parameter_to_a_body_whose_method_exits_is_refused() {
    let code = format!(
        "use system.process

{RELAY}
class Box<T implements Stopper>
    var item T
    fn drop(self)
        stop(self.item)

fn main()
    let b = Box<Hard>(item: Hard(k: 1))
    println(f\"built {{b.item.k}}\")"
    );
    assert_refused_naming(
        &code,
        "fn drop",
        &["drop", "Hard.halt", "compiled at `Hard`"],
    );
}

const BUILT: &str = "trait Stopper
    fn halt(self, n int)

class Hard implements Stopper
    var k int
    fn halt(self, n int)
        exit(n)

class Soft implements Stopper
    var k int
    fn halt(self, n int)
        println(f\"soft {n}\")

class Box<T implements Stopper>
    var item T
    fn init(item T)
        item.halt(6)
        self.item = item

fn outer<U implements Stopper>(u U)
    let log = Log(buf: \"pending\")
    let _b = Box<U>(item: u)
    println(log.buf)
";

#[test]
fn test_a_constructor_whose_init_calls_a_type_parameter_method_is_refused_at_the_copy_that_exits() {
    let code = with_log(&format!(
        "{BUILT}\nfn main()\n    outer(Soft(k: 1))\n    outer(Hard(k: 2))"
    ));
    let diagnostic = assert_refused_naming(
        &code,
        "Box<U>(item: u)",
        &["'log'", "Hard.halt", "compiled at `Hard`"],
    );
    assert!(
        !diagnostic.contains("Soft"),
        "the Soft copy cannot exit: {diagnostic}"
    );
}

#[test]
fn test_a_constructor_whose_init_calls_a_type_parameter_method_at_copies_that_cannot_exit_runs() {
    let code = with_log(&format!("{BUILT}\nfn main()\n    outer(Soft(k: 1))"));
    assert_prints_exactly(&code, "soft 6\npending\nflushed pending");
}
