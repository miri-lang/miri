// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Every form that ends a scope or joins branches judges a linear value as
//! an `if` statement does.
//!
//! A `Linear<T>` value is consumed exactly once: a linear binding a scope
//! declares is consumed before the scope ends, whether the scope is a
//! function body, a lambda body, a match arm or a loop body, and a linear
//! value reached by branches is consumed on every branch or on none, whether
//! the branches are an `if`'s or a `match`'s arms. The refusal of a binding
//! left unconsumed points at where the binding is declared.

use crate::utils::miri_check_json;

const LINEAR_TAKER: &str = r#"
fn take(x Linear<int>) int
    return 1
"#;

/// One error checking `source` reports: its code, line, column and message.
type Reported = (String, usize, usize, String);

/// The errors checking `source` reports, in order.
fn errors_of(source: &str) -> Vec<Reported> {
    (miri_check_json(source).diagnostics.into_iter())
        .filter(|d| d.severity == "error")
        .map(|d| {
            let code = d.code.unwrap_or_default();
            let (line, column) = (d.line.unwrap_or_default(), d.column.unwrap_or_default());
            (code, line, column, d.message)
        })
        .collect()
}

/// The line and column where `marker` first starts in `source`, each
/// counted from 1.
fn position_of(source: &str, marker: &str) -> (usize, usize) {
    (source.lines().enumerate())
        .find_map(|(index, line)| line.find(marker).map(|at| (index + 1, at + 1)))
        .unwrap_or_else(|| panic!("'{marker}' is in the program:\n{source}"))
}

/// Asserts checking `source` reports exactly one error: `name` left
/// unconsumed, pointing where `marker`, which starts with `name`, starts.
fn assert_unconsumed_at(source: &str, marker: &str, name: &str) {
    assert!(marker.starts_with(name), "'{marker}' starts with '{name}'");
    let (line, column) = position_of(source, marker);
    let message = format!("Linear variable '{name}' must be consumed exactly once");
    let expected = [("MER_OWN_002".to_string(), line, column, message)];
    assert_eq!(errors_of(source), expected, "{source}");
}

/// Asserts checking `source` reports exactly one error: `name` consumed on
/// some branches only, at the line holding `marker`.
fn assert_consumed_on_some_branches(source: &str, marker: &str, name: &str) {
    let reported = errors_of(source);
    let (line, _) = position_of(source, marker);
    let summary: Vec<(&str, usize)> = (reported.iter())
        .map(|(code, line, _, _)| (code.as_str(), *line))
        .collect();
    assert_eq!(summary, [("MER_OWN_002", line)], "{source}\n{reported:#?}");
    let prefix = format!("Linear variable '{name}' is consumed in one branch but not");
    assert!(reported[0].3.starts_with(&prefix), "{reported:#?}");
}

/// Asserts checking `source` reports no error.
fn assert_accepted(source: &str) {
    assert_eq!(errors_of(source), [], "{source}");
}

#[test]
fn a_linear_local_a_lambda_body_leaves_unconsumed_is_refused_as_in_a_named_function() {
    let named = r#"
fn f(p Linear<int>) int
    let l = p
    return 1
fn main()
    println("x")
"#;
    let captured = r#"
fn f(p Linear<int>) int
    let g = fn() int
        let l = p
        return 1
    return g()
fn main()
    println("x")
"#;
    let parameter = r#"
fn main()
    let g = fn(p Linear<int>) int
        let l = p
        return 1
    println("x")
"#;
    for source in [named, captured, parameter] {
        assert_unconsumed_at(source, "l = p", "l");
    }
}

#[test]
fn a_linear_local_a_lambda_body_consumes_is_accepted() {
    let source = format!(
        "{LINEAR_TAKER}{}",
        r#"
fn main()
    let g = fn(p Linear<int>) int
        let l = p
        return take(l)
    println("x")
"#
    );
    assert_accepted(&source);
}

#[test]
fn a_linear_value_consumed_in_one_match_arm_only_is_refused_as_in_an_if_statement() {
    let if_statement = r#"
fn f(p Linear<int>, c int) int
    if c == 1
        take(p)
    return 0
"#;
    let match_statement = r#"
fn f(p Linear<int>, c int) int
    match c
        1: take(p)
        _: println("n")
    return 0
"#;
    let match_expression = r#"
fn f(p Linear<int>, c int) int
    let b = match c
        1: 0
        _: take(p)
    return b
"#;
    let cases = [
        (if_statement, "c == 1"),
        (match_statement, "match c"),
        (match_expression, "match c"),
    ];
    for (source, at) in cases {
        let source = format!("{LINEAR_TAKER}{source}");
        assert_consumed_on_some_branches(&source, at, "p");
    }
}

#[test]
fn a_linear_value_consumed_in_every_match_arm_is_accepted() {
    let statement = r#"
fn f(p Linear<int>, c int) int
    var b = 0
    match c
        1: b = take(p)
        2: b = take(p)
        _: b = take(p)
    return b
"#;
    let expression = r#"
fn f(p Linear<int>, c int) int
    let b = match c
        1: take(p)
        _: take(p)
    return b
"#;
    for source in [statement, expression] {
        assert_accepted(&format!("{LINEAR_TAKER}{source}"));
    }
}

#[test]
fn a_linear_value_consumed_in_some_arms_of_three_is_refused_once() {
    let source = format!(
        "{LINEAR_TAKER}{}",
        r#"
fn f(p Linear<int>, c int) int
    let b = match c
        1: take(p)
        2: take(p)
        _: 0
    return b
"#
    );
    assert_consumed_on_some_branches(&source, "match c", "p");
}

#[test]
fn a_linear_local_a_match_arm_leaves_unconsumed_is_refused_at_its_binding() {
    let source = format!(
        "{LINEAR_TAKER}{}",
        r#"
fn f(p Linear<int>, c int) int
    let b = match c
        1:
            let l = p
            1
        _: take(p)
    return b
"#
    );
    assert_unconsumed_at(&source, "l = p", "l");
}

#[test]
fn a_linear_value_a_match_pattern_binds_is_consumed_in_its_arm() {
    let unconsumed = r#"
fn f(p Linear<int>) int
    let b = match p
        x: 0
    return b
"#;
    let consumed = r#"
fn f(p Linear<int>) int
    let b = match p
        x: take(x)
    return b
"#;
    assert_unconsumed_at(&format!("{LINEAR_TAKER}{unconsumed}"), "x: 0", "x");
    assert_accepted(&format!("{LINEAR_TAKER}{consumed}"));
}

#[test]
fn the_unconsumed_linear_refusal_points_at_the_binding_in_every_form() {
    let inferred = r#"
fn f(xs [Linear<int>]) int
    var b = 0
    for x in xs
        let held = x
        b = b + 1
    return b
"#;
    let written = r#"
fn f(p Linear<int>) int
    let held Linear<int> = p
    return 0
"#;
    let looped = r#"
fn f(xs [Linear<int>]) int
    for held in xs
        println("a")
    return 0
"#;
    let cases = [
        (inferred, "held = x"),
        (written, "held Linear<int>"),
        (looped, "held in xs"),
    ];
    for (source, marker) in cases {
        assert_unconsumed_at(source, marker, "held");
    }
}

#[test]
fn each_destructured_part_left_unconsumed_is_refused_at_its_name_in_order() {
    let source = r#"
fn f(p Linear<int>, q Linear<int>) int
    let (first, second) = (p, q)
    return 0
"#;
    let expected: Vec<Reported> = [("first", "first,"), ("second", "second)")]
        .into_iter()
        .map(|(name, marker)| {
            let (line, column) = position_of(source, marker);
            let message = format!("Linear variable '{name}' must be consumed exactly once");
            ("MER_OWN_002".to_string(), line, column, message)
        })
        .collect();
    assert_eq!(errors_of(source), expected);
}

#[test]
fn a_linear_value_a_loop_body_consumes_from_outside_is_refused_as_a_one_branch_if() {
    let while_body = r#"
fn f(p Linear<int>) int
    var i = 0
    while i < 3
        take(p)
        i = i + 1
    return 0
"#;
    let while_condition = r#"
fn f(p Linear<int>) int
    var i = 0
    while take(p) == i
        i = i + 1
    return 0
"#;
    let for_body = r#"
fn f(p Linear<int>, xs [int]) int
    for x in xs
        take(p)
    return 0
"#;
    let forall_body = r#"
fn f(p Linear<int>) int
    forall i in 0..4
        take(p)
    return 0
"#;
    let forall_2d_body = r#"
fn f(p Linear<int>) int
    forall i, j in 0..2, 0..2
        take(p)
    return 0
"#;
    let cases = [
        (while_body, "while i < 3"),
        (while_condition, "while take(p)"),
        (for_body, "for x in xs"),
        (forall_body, "forall i in"),
        (forall_2d_body, "forall i, j"),
    ];
    for (source, at) in cases {
        let source = format!("{LINEAR_TAKER}{source}");
        assert_consumed_on_some_branches(&source, at, "p");
    }
}

#[test]
fn a_linear_value_every_while_form_consumes_from_outside_is_refused_at_its_header() {
    let do_while = r#"
fn f(p Linear<int>, c bool) int
    do
        take(p)
    while c
    return 0
"#;
    let forever = r#"
fn f(p Linear<int>) int
    forever
        take(p)
        break
    return 0
"#;
    let while_let = r#"
fn pick(n int) int?
    return None
fn f(p Linear<int>) int
    while let Some(x) = pick(take(p))
        println("a")
    return 0
"#;
    let cases = [
        (do_while, "while c"),
        (forever, "forever"),
        (while_let, "while let"),
    ];
    for (source, at) in cases {
        let source = format!("{LINEAR_TAKER}{source}");
        assert_consumed_on_some_branches(&source, at, "p");
    }
}

#[test]
fn a_linear_value_a_loop_body_consumes_before_a_break_or_continue_is_refused() {
    let before_break = r#"
fn f(p Linear<int>, c bool) int
    while c
        take(p)
        break
    return 0
"#;
    let after_continue = r#"
fn f(p Linear<int>, xs [int]) int
    for x in xs
        if x == 1
            continue
        take(p)
    return 0
"#;
    let cases = [(before_break, "while c"), (after_continue, "for x in xs")];
    for (source, at) in cases {
        let source = format!("{LINEAR_TAKER}{source}");
        assert_consumed_on_some_branches(&source, at, "p");
    }
}

#[test]
fn a_linear_value_a_loop_leaves_alone_or_its_header_consumes_once_is_accepted() {
    let declared_in_the_body = r#"
fn f(xs [Linear<int>]) int
    var n = 0
    var i = 0
    while i < 2
        let held = xs[i]
        n = n + take(held)
        i = i + 1
    return n
"#;
    let consumed_after_the_loop = r#"
fn f(p Linear<int>) int
    var i = 0
    while i < 3
        i = i + 1
    return take(p)
"#;
    let consumed_by_the_iterable = r#"
fn f(p Linear<int>) int
    var n = 0
    for i in 0..take(p)
        n = n + i
    return n
"#;
    for source in [
        declared_in_the_body,
        consumed_after_the_loop,
        consumed_by_the_iterable,
    ] {
        assert_accepted(&format!("{LINEAR_TAKER}{source}"));
    }
}

#[test]
fn a_linear_value_an_operand_consumes_only_when_the_other_lets_it_run_is_refused() {
    let and = r#"
fn f(p Linear<int>, c bool) bool
    return c and take(p) == 1
"#;
    let or = r#"
fn f(p Linear<int>, c bool) bool
    return c or take(p) == 1
"#;
    let coalesce = r#"
fn f(p Linear<int>, o int?) int
    return o ?? take(p)
"#;
    let cases = [(and, "c and"), (or, "c or"), (coalesce, "o ??")];
    for (source, at) in cases {
        let source = format!("{LINEAR_TAKER}{source}");
        assert_consumed_on_some_branches(&source, at, "p");
    }
}

#[test]
fn a_linear_value_the_operand_that_always_runs_consumes_is_accepted() {
    let and = r#"
fn f(p Linear<int>, c bool) bool
    return take(p) == 1 and c
"#;
    let coalesce = r#"
fn f(p Linear<int>) int
    let o = Some(take(p))
    return o ?? 0
"#;
    for source in [and, coalesce] {
        assert_accepted(&format!("{LINEAR_TAKER}{source}"));
    }
}
