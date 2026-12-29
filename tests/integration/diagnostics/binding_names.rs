// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The names a value binding may take.
//!
//! No binding takes the name of a constant in scope (`MER_TYP_064`), and every
//! value binding starts with a lower-case letter after any leading underscores
//! (`MER_NAM_004`): an upper-case name is a type or a constant. Where both
//! apply, the shadowing is the one reported.

use crate::integration::utils::assert_runs_with_output;
use crate::utils::{miri_check_json, miri_cmd};
use miri::diagnostics::json::JsonDiagnostic;
use std::fs;
use std::path::PathBuf;

/// The diagnostics `miri check` reports for `source`.
fn diagnostics_of(source: &str) -> Vec<JsonDiagnostic> {
    miri_check_json(source).diagnostics
}

/// Asserts `source` is refused with exactly one diagnostic, under `code`,
/// whose message contains `message`, and returns it.
fn assert_one_refusal(source: &str, code: &str, message: &str) -> JsonDiagnostic {
    let diagnostics = diagnostics_of(source);
    assert_eq!(
        diagnostics.len(),
        1,
        "expected exactly one diagnostic for:\n{source}\ngot {diagnostics:#?}"
    );
    let diagnostic = diagnostics.into_iter().next().expect("one diagnostic");
    assert_eq!(diagnostic.code.as_deref(), Some(code), "{diagnostic:#?}");
    assert!(
        diagnostic.message.contains(message),
        "expected a message containing {message:?}, got {:?}",
        diagnostic.message
    );
    diagnostic
}

/// Asserts `source` is refused for an upper-case binding named `name`, whose
/// help renames it to `renamed`.
fn assert_upper_case_refused(source: &str, name: &str, renamed: &str) {
    let diagnostic = assert_one_refusal(
        source,
        "MER_NAM_004",
        &format!("'{name}' binds a value, and a value's name starts with a lower-case letter"),
    );
    let help = diagnostic.help.unwrap_or_default();
    assert!(
        help.contains(&format!("rename '{name}' to '{renamed}'")),
        "expected the help to rename {name} to {renamed}, got {help:?}"
    );
}

#[test]
fn a_parameter_named_after_a_constant_is_refused_as_shadowing() {
    assert_one_refusal(
        "const CELL = 5

fn grow(CELL int) int
    CELL + 1

fn main()
    println(f\"{grow(1)}\")
",
        "MER_TYP_064",
        "Cannot shadow constant 'CELL'.",
    );
}

#[test]
fn a_method_parameter_named_after_a_constant_is_refused_as_shadowing() {
    assert_one_refusal(
        "const CELL = 5

class Grid
    var size int
    fn grow(CELL int) int
        self.size + CELL

fn main()
    println(f\"{Grid(size: 1).grow(2)}\")
",
        "MER_TYP_064",
        "Cannot shadow constant 'CELL'.",
    );
}

#[test]
fn a_loop_variable_named_after_a_constant_is_refused_as_shadowing() {
    assert_one_refusal(
        "const CELL = 5

fn main()
    for CELL in 0..3
        println(f\"{CELL}\")
",
        "MER_TYP_064",
        "Cannot shadow constant 'CELL'.",
    );
}

#[test]
fn a_lambda_parameter_named_after_a_constant_is_refused_as_shadowing() {
    assert_one_refusal(
        "const CELL = 5

fn main()
    let grow = fn(CELL int) int: CELL + 1
    println(f\"{grow(1)}\")
",
        "MER_TYP_064",
        "Cannot shadow constant 'CELL'.",
    );
}

#[test]
fn a_place_binding_named_after_a_constant_is_refused_as_shadowing() {
    assert_one_refusal(
        "const CELL = 5

fn main()
    var slot int? = Some(1)
    match slot
        Some(var CELL): CELL = 2
        None: println(\"none\")
    println(f\"{slot}\")
",
        "MER_TYP_064",
        "Cannot shadow constant 'CELL'.",
    );
}

#[test]
fn a_lower_case_parameter_named_after_a_lower_case_constant_is_refused() {
    assert_one_refusal(
        "const limit = 5

fn cap(limit int) int
    limit

fn main()
    println(f\"{cap(1)}\")
",
        "MER_TYP_064",
        "Cannot shadow constant 'limit'.",
    );
}

#[test]
fn an_upper_case_parameter_is_refused() {
    assert_upper_case_refused(
        "fn twice(Count int) int
    Count * 2

fn main()
    println(f\"{twice(2)}\")
",
        "Count",
        "count",
    );
}

#[test]
fn an_upper_case_let_is_refused() {
    assert_upper_case_refused(
        "fn main()
    let Total = 0
    println(f\"{Total}\")
",
        "Total",
        "total",
    );
}

#[test]
fn an_upper_case_var_is_refused() {
    assert_upper_case_refused(
        "fn main()
    var Total = 0
    Total = 2
    println(f\"{Total}\")
",
        "Total",
        "total",
    );
}

#[test]
fn an_upper_case_loop_variable_is_refused() {
    assert_upper_case_refused(
        "fn main()
    for Row in 0..3
        println(f\"{Row}\")
",
        "Row",
        "row",
    );
}

#[test]
fn an_upper_case_lambda_parameter_is_refused() {
    assert_upper_case_refused(
        "fn main()
    let grow = fn(Step int) int: Step + 1
    println(f\"{grow(1)}\")
",
        "Step",
        "step",
    );
}

#[test]
fn an_upper_case_name_bound_in_a_tuple_pattern_is_refused() {
    assert_upper_case_refused(
        "fn main()
    let pair = (1, 2)
    match pair
        (X, y): println(f\"{X} {y}\")
",
        "X",
        "x",
    );
}

#[test]
fn an_upper_case_name_bound_in_a_payload_is_refused() {
    assert_upper_case_refused(
        "fn main()
    let maybe int? = Some(3)
    match maybe
        Some(Value): println(f\"{Value}\")
        None: println(\"none\")
",
        "Value",
        "value",
    );
}

#[test]
fn an_upper_case_part_of_a_destructuring_is_refused() {
    assert_upper_case_refused(
        "fn main()
    let (Left, right) = (1, 2)
    println(f\"{Left} {right}\")
",
        "Left",
        "left",
    );
}

#[test]
fn an_upper_case_part_of_a_destructured_loop_variable_is_refused() {
    assert_upper_case_refused(
        "use system.collections.list

fn main()
    let pairs = List([(1, 2)])
    for (Left, right) in pairs
        println(f\"{Left} {right}\")
",
        "Left",
        "left",
    );
}

#[test]
fn a_leading_underscore_does_not_hide_an_upper_case_letter() {
    assert_upper_case_refused(
        "fn main()
    let _Count = 0
",
        "_Count",
        "_count",
    );
}

#[test]
fn an_upper_case_parameter_named_after_a_constant_reports_only_the_shadowing() {
    assert_one_refusal(
        "const CELL = 5

fn grow(CELL int) int
    CELL + 1

fn main()
    println(f\"{grow(1)}\")
",
        "MER_TYP_064",
        "Cannot shadow constant 'CELL'.",
    );
}

#[test]
fn an_unqualified_variant_in_a_pattern_is_refused_as_a_variant_not_a_binding() {
    let diagnostic = assert_one_refusal(
        "enum Color
    Red
    Green

fn main()
    match Color.Red
        Red: println(\"r\")
        Color.Green: println(\"g\")
",
        "MER_TYP_038",
        "Expected enum variant pattern like Color.Red",
    );
    assert!(diagnostic.repair.is_some(), "{diagnostic:#?}");
}

#[test]
fn lower_case_names_and_leading_underscores_are_accepted() {
    assert_runs_with_output(
        "const CELL = 5

fn grow(cELL int, _unused int) int
    cELL + CELL

fn main()
    let _ = grow(1, 2)
    let __ = 3
    let _count = grow(2, 0)
    for _ in 0..1
        println(f\"{_count}\")
",
        "7",
    );
}

/// `source` as `miri fix --apply` leaves it.
fn fixed(name: &str, source: &str) -> String {
    let stdlib = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("src")
        .join("stdlib");
    let directory = tempfile::tempdir().expect("a temp directory");
    let file = directory.path().join(format!("{name}.mi"));
    fs::write(&file, source).expect("the program is written");
    let output = miri_cmd()
        .env("MIRI_STDLIB_PATH", &stdlib)
        .arg("fix")
        .arg(&file)
        .arg("--apply")
        .arg("--yes")
        .output()
        .expect("fix runs");
    assert!(
        output.status.success(),
        "fix failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    fs::read_to_string(&file).expect("the fixed program is read")
}

#[test]
fn the_repair_renames_each_refused_binding_and_every_read_of_it() {
    let source = "const CELL = 5

fn main()
    var Total = 0
    for Row in 0..3
        Total += Row
    let grow = fn(Step int) int: Step + CELL
    let (Left, right) = (1, 2)
    for CELL in 0..1
        Total = Total + CELL
    println(f\"{Total} {grow(1)} {Left} {right}\")
";
    let repaired = fixed("renames", source);
    assert_eq!(
        repaired,
        "const CELL = 5

fn main()
    var total = 0
    for row in 0..3
        total += row
    let grow = fn(step int) int: step + CELL
    let (left, right) = (1, 2)
    for cell in 0..1
        total = total + cell
    println(f\"{total} {grow(1)} {left} {right}\")
"
    );
    assert_runs_with_output(&repaired, "3 6 1 2");
}

#[test]
fn the_repair_is_withheld_where_the_new_name_is_already_spelled() {
    let diagnostics = diagnostics_of(
        "fn main()
    let Total = 1
    let total = 2
    println(f\"{Total} {total}\")
",
    );
    assert_eq!(diagnostics.len(), 1, "{diagnostics:#?}");
    assert!(diagnostics[0].repair.is_none(), "{diagnostics:#?}");
}

#[test]
fn a_function_parameter_keeps_the_help_without_a_repair() {
    let diagnostic = assert_one_refusal(
        "fn twice(Count int) int
    Count * 2

fn main()
    println(f\"{twice(Count: 2)}\")
",
        "MER_NAM_004",
        "'Count' binds a value",
    );
    assert!(diagnostic.repair.is_none(), "{diagnostic:#?}");
}

#[test]
fn a_script_let_rewritten_as_a_constant_keeps_its_upper_case_name() {
    let diagnostics =
        diagnostics_of("let SIDE = 3\n\nfn f() int\n    SIDE * 2\n\nprintln(f\"{f()}\")\n");
    let codes: Vec<_> = diagnostics.iter().map(|d| d.code.as_deref()).collect();
    assert_eq!(codes, vec![Some("MER_TYP_095")], "{diagnostics:#?}");
}

#[test]
fn a_script_variable_a_function_reads_keeps_the_help_without_a_rename() {
    let diagnostics =
        diagnostics_of("var Count = 0\n\nfn f() int\n    Count + 1\n\nprintln(f\"{f()}\")\n");
    let refusal = diagnostics
        .iter()
        .find(|d| d.code.as_deref() == Some("MER_NAM_004"))
        .unwrap_or_else(|| panic!("an upper-case refusal: {diagnostics:#?}"));
    assert!(refusal.repair.is_none(), "{refusal:#?}");
}

#[test]
fn a_name_written_in_capitals_is_renamed_to_lower_case_whole() {
    assert_upper_case_refused(
        "fn main()
    let MAX_SIDE = 3
    println(f\"{MAX_SIDE}\")
",
        "MAX_SIDE",
        "max_side",
    );
}

#[test]
fn a_mixed_case_name_keeps_its_later_capitals() {
    assert_upper_case_refused(
        "fn main()
    let XPos = 3
    println(f\"{XPos}\")
",
        "XPos",
        "xPos",
    );
}

#[test]
fn a_binding_named_after_a_capitalised_constant_is_told_the_lower_case_name() {
    let diagnostic = assert_one_refusal(
        "const CELL = 5

fn main()
    for CELL in 0..2
        println(f\"{CELL}\")
",
        "MER_TYP_064",
        "Cannot shadow constant 'CELL'.",
    );
    let help = diagnostic.help.unwrap_or_default();
    assert!(help.contains("rename 'CELL' to 'cell'"), "{help:?}");
}
