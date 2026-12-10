// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A function reading a binding the script's top-level code declares.
//!
//! A script's top-level statements run inside the synthetic `main` they are
//! wrapped in, so a `let` or `var` written there is that code's local and no
//! function the file declares can see it. A module-level value every function
//! reads is written `const`. These tests pin that the mistake is reported once,
//! where the binding is written, and never as an undefined name at each read.

use super::utils::*;
use crate::utils::miri_check_json;

const SIDE_READ_BY_A_FUNCTION: &str = "let SIDE = 3\n\nfn f() int\n    SIDE * 2\n";

#[test]
fn test_a_script_let_read_by_a_function_is_reported_once_where_it_is_written() {
    let envelope = miri_check_json(SIDE_READ_BY_A_FUNCTION);
    let codes: Vec<_> = (envelope.diagnostics.iter())
        .map(|d| (d.code.as_deref(), d.line, d.column))
        .collect();
    assert_eq!(codes, vec![(Some("MER_TYP_095"), Some(1), Some(1))]);
    let diagnostic = &envelope.diagnostics[0];
    assert!(
        diagnostic.message.contains("'f'") && diagnostic.message.contains("'SIDE'"),
        "the report names the binding and the function reading it: {diagnostic:#?}"
    );
    assert!(
        diagnostic
            .help
            .as_deref()
            .is_some_and(|h| h.contains("const")),
        "the help says the binding is written `const`: {diagnostic:#?}"
    );
}

#[test]
fn test_a_read_of_a_script_binding_is_never_reported_as_an_undefined_type() {
    assert_no_diagnostic(SIDE_READ_BY_A_FUNCTION, "MER_TYP_034");
}

#[test]
fn test_every_function_reading_the_binding_is_one_report_with_each_read_related() {
    let code = "let SIDE = 3\n\nfn f() int\n    SIDE * 2\n\nfn g() int\n    SIDE + SIDE\n\nprintln(f\"{f()}{g()}\")\n";
    let envelope = miri_check_json(code);
    assert_eq!(envelope.diagnostics.len(), 1, "{:#?}", envelope.diagnostics);
    let reads: Vec<_> = (envelope.diagnostics[0].related.iter())
        .map(|note| note.line)
        .collect();
    assert_eq!(reads, vec![Some(4), Some(7), Some(7)]);
}

#[test]
fn test_a_script_var_read_by_a_function_is_reported_without_const() {
    let code = "var count = 0\n\nfn bump() int\n    count + 1\n\nprintln(f\"{bump()}\")\n";
    let diagnostic = assert_refused_at(code, "MER_TYP_095", "var count");
    assert!(
        diagnostic
            .help
            .as_deref()
            .is_some_and(|h| h.contains("argument")),
        "a variable is passed to the function, not made constant: {diagnostic:#?}"
    );
    assert_no_diagnostic(code, "MER_TYP_034");
}

#[test]
fn test_a_method_reading_a_script_binding_is_reported_at_the_binding() {
    let code = "let LIMIT = 2\n\nclass Gate\n    fn open() bool\n        LIMIT > 1\n\nprintln(f\"{Gate().open()}\")\n";
    let diagnostic = assert_refused_at(code, "MER_TYP_095", "let LIMIT");
    assert!(
        diagnostic.message.contains("'Gate.open'"),
        "the report names the method reading it: {diagnostic:#?}"
    );
}

#[test]
fn test_a_function_declaring_its_own_binding_of_that_name_reads_its_own() {
    let code = "let SIDE = 3\n\nfn f() int\n    let SIDE = 4\n    SIDE * 2\n\nprintln(f\"{f()} {SIDE}\")\n";
    assert_runs_with_output(code, "8 3");
}

#[test]
fn test_the_scripts_own_code_reads_its_binding() {
    let code = "let SIDE = 3\nlet double = fn() int: SIDE * 2\nprintln(f\"{SIDE} {double()}\")\n";
    assert_runs_with_output(code, "3 6");
}

#[test]
fn test_a_script_reading_its_binding_before_writing_it_is_an_undefined_name() {
    let code = "println(f\"{early}\")\nlet early = 1\n";
    assert_compiler_error(code, "Undefined variable: early");
    assert_no_diagnostic(code, "MER_TYP_095");
}

#[test]
fn test_a_const_read_by_a_function_runs() {
    let code = "const SIDE = 3\n\nfn f() int\n    SIDE * 2\n\nprintln(f\"{f()}\")\n";
    assert_runs_with_output(code, "6");
}

#[test]
fn test_an_undefined_capitalized_name_read_as_a_value_is_not_called_a_type() {
    let code = "fn f() int\n    WIDTH * 2\n\nprintln(f\"{f()}\")\n";
    assert_compiler_error(code, "Undefined name: WIDTH");
}

#[test]
fn test_a_script_binding_a_function_assigns_is_lent_with_out_not_made_const() {
    let code = "let counter = 0\n\nfn bump()\n    counter = counter + 1\n\nbump()\nprintln(f\"{counter}\")\n";
    let diagnostic = assert_refused_at(code, "MER_TYP_095", "let counter");
    assert!(
        diagnostic
            .message
            .contains("function 'bump' assigns 'counter'"),
        "the first use is the assignment: {diagnostic:#?}"
    );
    assert!(
        diagnostic
            .help
            .as_deref()
            .is_some_and(|h| h.contains("`out`")),
        "an assigned binding is lent with `out`, never made `const`: {diagnostic:#?}"
    );
    let uses: Vec<_> = (diagnostic.related.iter())
        .map(|note| (note.message.as_str(), note.column))
        .collect();
    assert_eq!(
        uses,
        vec![
            ("assigned here, by function 'bump'", Some(5)),
            ("read here, by function 'bump'", Some(15)),
        ]
    );
}
