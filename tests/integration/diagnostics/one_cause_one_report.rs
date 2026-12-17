// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! One cause should produce one report.
//!
//! Writing `Ok(n):` where `Result.Ok(n):` is required is a single mistake, but
//! it used to produce five diagnostics: the pattern failed to resolve, so the
//! names it binds were never defined, so the arm bodies referring to them were
//! reported undefined, and the match was reported non-exhaustive because no
//! variant had been covered. Two of the five carried a `Did you mean` line
//! naming something from the enclosing scope, which points away from the fix.
//!
//! These tests pin the shape an agent consumes: one primary diagnostic, the
//! echoes attached to it as `related` entries that carry their own location.

use crate::utils::miri_check_json;

/// A `match` whose arms both omit the `Result.` prefix the patterns require.
const BARE_RESULT_PATTERNS: &str = r#"fn classify(r Result<int, String>) int
    match r
        Ok(n): inv(n)
        Err(e): e.length()

fn inv(x int) int
    x

fn main()
    println(f"{classify(Result.Ok(1))}")
"#;

#[test]
fn test_a_failed_pattern_does_not_report_the_names_it_binds_as_undefined() {
    let envelope = miri_check_json(BARE_RESULT_PATTERNS);
    let undefined: Vec<_> = envelope
        .diagnostics
        .iter()
        .filter(|d| d.message.contains("Undefined variable"))
        .map(|d| d.message.clone())
        .collect();
    assert!(
        undefined.is_empty(),
        "a pattern that did not resolve still binds its names, so the arm body \
         must not be reported against the enclosing scope: {undefined:?}"
    );
}

#[test]
fn test_the_bare_pattern_program_reports_one_primary_diagnostic() {
    let envelope = miri_check_json(BARE_RESULT_PATTERNS);
    let messages: Vec<_> = envelope
        .diagnostics
        .iter()
        .map(|d| format!("{:?} {}", d.code, d.message))
        .collect();
    assert_eq!(
        envelope.diagnostics.len(),
        1,
        "one mistake should produce one report: {messages:#?}"
    );
}

#[test]
fn test_the_primary_diagnostic_names_the_fix() {
    let envelope = miri_check_json(BARE_RESULT_PATTERNS);
    let primary = &envelope.diagnostics[0];
    assert_eq!(primary.code.as_deref(), Some("MER_TYP_038"));
    assert!(
        primary.message.contains("Result.Ok"),
        "the report should spell the prefix the pattern is missing: {}",
        primary.message
    );
}

#[test]
fn test_the_second_bad_arm_is_attached_as_a_located_related_entry() {
    let envelope = miri_check_json(BARE_RESULT_PATTERNS);
    let primary = &envelope.diagnostics[0];
    assert_eq!(
        primary.related.len(),
        1,
        "the other arm with the same mistake belongs on the same report: {:#?}",
        primary.related
    );
    let related = &primary.related[0];
    assert!(
        related.message.contains("Result.Err"),
        "the related entry should name the second arm's fix: {}",
        related.message
    );
    assert_eq!(
        related.line,
        Some(4),
        "a related entry without a line cannot be acted on: {related:#?}"
    );
    assert!(
        related.path.is_some(),
        "a related entry must say which file it is in: {related:#?}"
    );
}

/// The match is not reported non-exhaustive: every variant *was* written, and
/// telling an author to add an `Err` arm they already wrote sends them the
/// wrong way.
#[test]
fn test_a_match_whose_patterns_did_not_resolve_is_not_also_called_non_exhaustive() {
    let envelope = miri_check_json(BARE_RESULT_PATTERNS);
    let exhaustiveness: Vec<_> = envelope
        .diagnostics
        .iter()
        .flat_map(|d| {
            std::iter::once(d.message.clone()).chain(d.related.iter().map(|r| r.message.clone()))
        })
        .filter(|m| m.contains("Non-exhaustive"))
        .collect();
    assert!(
        exhaustiveness.is_empty(),
        "the arms were written; they just failed to resolve: {exhaustiveness:?}"
    );
}

/// A correctly written match still reports what it genuinely misses, so the
/// suppression above cannot hide a real non-exhaustive match.
#[test]
fn test_a_resolved_match_that_is_genuinely_non_exhaustive_is_still_reported() {
    let code = r#"enum Color
    Red
    Green
    Blue

fn describe(c Color) String
    match c
        Color.Red: "red"
        Color.Green: "green"

fn main()
    println(describe(Color.Red))
"#;
    let envelope = miri_check_json(code);
    assert!(
        envelope
            .diagnostics
            .iter()
            .any(|d| d.message.contains("Missing variants: Blue")),
        "a match that resolved and still misses a variant is a real error: {:#?}",
        envelope.diagnostics
    );
}

/// Three arms with the same mistake stay one report, so the count of related
/// entries tracks the echoes rather than being fixed at one.
#[test]
fn test_every_repeat_of_the_mistake_hangs_off_the_same_report() {
    let code = r#"enum Signal
    Start(int)
    Stop(int)
    Reset(int)

fn handle(s Signal) int
    match s
        Start(x): x
        Stop(x): x
        Reset(x): x

fn main()
    println(f"{handle(Signal.Start(1))}")
"#;
    let envelope = miri_check_json(code);
    assert_eq!(envelope.diagnostics.len(), 1);
    let lines: Vec<_> = envelope.diagnostics[0]
        .related
        .iter()
        .map(|r| r.line)
        .collect();
    assert_eq!(
        lines,
        vec![Some(9), Some(10)],
        "each repeat keeps its own line: {:#?}",
        envelope.diagnostics[0].related
    );
}

/// The codes of every diagnostic checking `code` reports, primary ones only.
fn reported_codes(code: &str) -> Vec<String> {
    let envelope = miri_check_json(code);
    (envelope.diagnostics.iter())
        .map(|d| format!("{} {}", d.code.as_deref().unwrap_or("-"), d.message))
        .collect()
}

/// Asserts checking `code` reports exactly one diagnostic, carrying `expected`.
fn assert_one_report(code: &str, expected: &str) {
    let reported = reported_codes(code);
    assert!(
        reported.len() == 1 && reported[0].starts_with(expected),
        "one cause, one {expected} report, and no echo at the uses of what it left \
         unknown: {reported:#?}"
    );
}

#[test]
fn test_a_loop_over_an_iterable_that_failed_reports_only_the_iterable() {
    let code = r#"use system.collections.list

fn total(items [int]) int
    var sum = 0
    for i in (0..items.length()).reversed()
        sum += items[i]
    sum
"#;
    assert_one_report(code, "MER_TYP_033");
}

#[test]
fn test_a_loop_variable_left_unknown_is_silent_at_an_index_an_argument_and_arithmetic() {
    let code = r#"use system.collections.list

fn takes(n int) int
    n

fn total(items [int], fixed [int; 3]) int
    var sum = 0
    for i in (0..items.length()).reversed()
        sum += items[i]
        sum += fixed[i]
        sum += takes(i)
        sum += i * 2 + 1
        let c = "abc"[i]
        let same = (1, 2)[i]
        let mixed = (1, "a")[i]
        let part = items[i..2]
        let tail = "abc"[i..2]
    sum
"#;
    assert_one_report(code, "MER_TYP_033");
}

#[test]
fn test_both_variables_of_a_pair_loop_over_an_unknown_name_are_silent_at_their_uses() {
    let code = r#"use system.collections.list

fn takes(n int) int
    n

fn total(items [int]) int
    var sum = 0
    for k, v in not_declared
        sum += items[k]
        sum += takes(v)
    sum
"#;
    assert_one_report(code, "MER_TYP_034");
}

#[test]
fn test_a_let_left_unknown_by_an_error_is_silent_as_an_index() {
    let code = r#"use system.collections.list

fn first(items [int]) int
    let at = (0..items.length()).reversed()
    items[at]
"#;
    assert_one_report(code, "MER_TYP_033");
}

#[test]
fn test_a_loop_variable_of_a_known_wrong_type_is_still_refused_as_an_index() {
    let code = r#"use system.collections.list

fn total(items [int], names [String]) int
    var sum = 0
    for name in names
        sum += items[name]
    sum
"#;
    assert_one_report(code, "MER_TYP_040");
}

#[test]
fn test_a_while_let_over_a_subject_that_failed_reports_only_the_subject() {
    let code = r#"use system.collections.list

fn reach(count int) [bool]
    var reached = List<bool>()
    reached.resize(count, false)
    var frontier = Queue<int>()
    while let Some(vertex) = frontier.dequeue()
        reached[vertex] = true
    reached
"#;
    assert_one_report(code, "MER_TYP_043");
}

#[test]
fn test_an_if_let_over_a_subject_that_failed_binds_silent_names() {
    let code = r#"use system.collections.list

fn first(items [int]) int
    if let Some(at) = nothing_here.pop()
        return items[at] + at
    0
"#;
    assert_one_report(code, "MER_TYP_034");
}

#[test]
fn test_a_match_over_a_subject_that_failed_checks_none_of_its_patterns() {
    let code = r#"use system.collections.list

fn pick(items [int]) int
    match nothing_here.pop()
        Some((at, step)): items[at] + step
        None: 0
    match nothing_here
        (a, b): items[a] + b
        _: 0
    match nothing_here
        re"[a-z]+": 1
        "x": 2
        3: 3
        _: 0
"#;
    let reported = reported_codes(code);
    assert!(
        reported.len() == 3 && reported.iter().all(|r| r.starts_with("MER_TYP_034")),
        "only the undefined subject of each match is reported, never a pattern \
         checked against it: {reported:#?}"
    );
}

#[test]
fn test_a_pattern_over_a_subject_of_a_known_wrong_type_is_still_refused() {
    let code = r#"fn first(n int) int
    if let Some(at) = n
        return at
    0
"#;
    assert_one_report(code, "MER_TYP_038");
}

#[test]
fn test_a_tuple_subject_with_one_failed_element_still_checks_the_known_one() {
    let code = r#"fn takes(n int) int
    n

fn pick() int
    match (nothing_here, 1)
        (a, b): takes(a) + takes(b) + takes("no")
"#;
    let reported = reported_codes(code);
    assert!(
        reported.len() == 2
            && reported[0].starts_with("MER_TYP_034")
            && reported[1].starts_with("MER_TYP_002"),
        "the failed element is silent; the known element and the real mismatch \
         beside it are still checked: {reported:#?}"
    );
}

#[test]
fn test_an_undefined_name_in_a_condition_reports_only_the_name() {
    for statement in [
        "if nope == 1: println(\"a\")",
        "while nope < 2: println(\"a\")",
        "if not nope: println(\"a\")",
        "let a = -nope",
        "let a = nope as i32",
    ] {
        assert_one_report(&format!("fn main()\n    {statement}\n"), "MER_TYP_034");
    }
}

/// A condition whose type is known is still held to `bool`.
#[test]
fn test_a_condition_of_a_known_wrong_type_is_still_refused() {
    for statement in [
        "if n: println(\"a\")",
        "while n: println(\"a\")",
        "if not n: println(\"a\")",
    ] {
        assert_one_report(
            &format!("fn main()\n    let n = 3\n    {statement}\n"),
            "MER_TYP_002",
        );
    }
}

#[test]
fn test_a_variant_whose_payload_is_unknown_is_silent_at_its_values_and_patterns() {
    assert_one_report(
        r#"enum E
    A(Missing)
    B

fn main()
    let e = E.A(3, 4)
    match e
        E.A(v): println(f"{v + 1}")
        E.B: println("b")
"#,
        "MER_TYP_043",
    );
}

#[test]
fn test_a_device_binding_of_a_struct_with_an_unknown_field_reports_only_the_field() {
    assert_one_report(
        r#"struct P
    x Missing

fn main()
    gpu let points = [P(1.0), P(2.0)]
"#,
        "MER_TYP_043",
    );
}
