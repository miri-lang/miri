// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A binding at a module's top level is never a resource.
//!
//! A module's top-level statements never run, so no scope ends there to run
//! a `drop` hook. A `let` or `var` there whose type may reach a hook (the
//! class declaring it, or an optional, a collection or a class holding one)
//! is refused where it is declared (MER_OWN_013), with the repair of creating
//! the value inside `main` or the function that uses it. A binding whose
//! release runs no hook is left alone, and so is the entry program's own
//! top-level code, which runs as `main`.

use super::super::utils::*;

const CODE: &str = "MER_OWN_013";

const CONN: &str = "class Conn
    var id int
    fn drop(self)
        println(f\"drop {self.id}\")
";

/// The entry program, importing `lib` and calling the function it declares.
const MAIN: &str = "use local.lib

fn main()
    println(f\"{helper()}\")
";

/// A module declaring `Conn`, `binding` at its top level, and `helper`.
fn module_with(binding: &str) -> String {
    format!("{CONN}\n{binding}\n\nfn helper() int\n    return 7\n")
}

fn refused(binding: &str) -> String {
    let lib = module_with(binding);
    check_project_report(&[("main.mi", MAIN), ("lib.mi", &lib)])
}

fn assert_refused(binding: &str) {
    let report = refused(binding);
    assert!(report.contains(CODE), "expected {CODE}:\n{report}");
    assert!(
        report.contains("inside `main`"),
        "expected the repair to create it inside main:\n{report}"
    );
}

#[test]
fn test_a_module_level_binding_of_a_class_with_a_hook_is_refused() {
    let report = refused("let c = Conn(id: 1)");
    assert!(report.contains(CODE), "expected {CODE}:\n{report}");
    assert!(
        report.contains("module-level binding 'c'"),
        "expected the binding named:\n{report}"
    );
    assert!(
        report.contains("lib.mi"),
        "expected the report in the module's file:\n{report}"
    );
}

#[test]
fn test_the_refusal_says_to_create_the_value_inside_main() {
    assert_refused("let c = Conn(id: 1)");
}

#[test]
fn test_a_module_level_var_holding_a_resource_is_refused() {
    assert_refused("var c = Conn(id: 1)");
}

#[test]
fn test_a_module_level_optional_of_a_resource_is_refused() {
    assert_refused("let maybe Conn? = None");
}

#[test]
fn test_a_module_level_list_of_resources_is_refused() {
    assert_refused("let conns = [Conn(id: 1)]");
}

#[test]
fn test_a_module_level_class_holding_a_resource_is_refused() {
    assert_refused("class Holder\n    var conn Conn\n\nlet h = Holder(conn: Conn(id: 1))");
}

#[test]
fn test_a_module_level_tuple_holding_a_resource_is_refused() {
    assert_refused("let pair = (1, Conn(id: 1))");
}

#[test]
fn test_a_module_level_generic_instance_holding_a_resource_is_refused() {
    assert_refused("class Box<T>\n    var item T\n\nlet b = Box<Conn>(item: Conn(id: 1))");
}

#[test]
fn test_a_module_level_binding_whose_release_runs_no_hook_is_accepted() {
    let lib = "class Point
    var x int

let limit = 5
let origin = Point(x: 0)

fn helper() int
    return limit
";
    assert_project_runs_with_output(&[("main.mi", MAIN), ("lib.mi", lib)], "5");
}

#[test]
fn test_the_same_resource_created_inside_main_runs_its_hook() {
    let main = "use local.lib

fn main()
    let c = Conn(id: 1)
    println(f\"{helper()} {c.id}\")
";
    let lib = format!("{CONN}\nfn helper() int\n    return 7\n");
    assert_project_runs_with_output(&[("main.mi", main), ("lib.mi", &lib)], "7 1\ndrop 1");
}

#[test]
fn test_a_script_top_level_resource_is_mains_own_and_runs_its_hook() {
    let source = format!("{CONN}\nlet c = Conn(id: 1)\nprintln(f\"{{c.id}}\")\n");
    assert_runs_with_output(&source, "1\ndrop 1");
}

#[test]
fn test_a_destructured_module_level_binding_is_refused_once_for_the_part_holding_a_resource() {
    let report = refused("let (conn, count) = (Conn(id: 1), 2)");
    assert_eq!(
        report.matches(CODE).count(),
        1,
        "expected one refusal, for 'conn':\n{report}"
    );
    assert!(
        report.contains("module-level binding 'conn'"),
        "expected the part holding the resource named:\n{report}"
    );
}
