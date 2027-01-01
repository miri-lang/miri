// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use crate::mir::utils::{mir_lower_code, mir_snapshot_contains_test, mir_snapshot_test};
use miri::ast::types::TypeKind;
use miri::mir::{StatementKind, TerminatorKind};

#[test]
fn test_match_literal_patterns() {
    // Match generates a switchInt with targets for each literal pattern.
    // Each branch assigns its result directly to the result local, and the
    // catch-all arm binds nothing — a discard names no value to release.
    mir_snapshot_test(
        r#"
fn name(x int) String
    match x
        1: "one"
        2: "two"
        _: "other"
"#,
        r#"
            body "" cpu args 1 source 0 {
              signature {
                out [0]
              }
              generics {
              }
              captures {
              }
              let _0: string
              let _1: int name "x" user
              let _2: int
              bb0: {
                _2 = use copy _1;
                switch copy _2 to [1: bb2, 2: bb3] otherwise bb4
              }
              bb1: {
                dead _1 scope;
                return
              }
              bb2: {
                _0 = use const str "one": string;
                goto bb1
              }
              bb3: {
                _0 = use const str "two": string;
                goto bb1
              }
              bb4: {
                _0 = use const str "other": string;
                goto bb1
              }
            }
        "#,
    );
}

#[test]
fn test_match_identifier_binding() {
    mir_snapshot_contains_test(
        r#"
fn main()
    let x = 42
    match x
        n: n
"#,
        &[
            r#"let _1: int name "x" user"#,
            r#"let _4: int name "n" user"#,
        ],
    );
}

#[test]
fn test_match_multiple_patterns() {
    mir_snapshot_contains_test(
        r#"
fn main()
    let code = 200
    match code
        200 | 201 | 204: "success"
        404: "not found"
        _: "error"
"#,
        &[
            r#"let _1: int name "code" user"#,
            "switch copy _2 to [200: bb2, 201: bb2, 204: bb2, 404: bb3] otherwise bb4",
            r#"_4 = use const str "success": string"#,
            r#"_5 = use const str "not found": string"#,
        ],
    );
}

#[test]
fn test_match_guard() {
    mir_snapshot_contains_test(
        r#"
fn main()
    let num = 15
    match num
        x if x > 10: "large"
        x: "small"
"#,
        &[
            r#"let _1: int name "num" user"#,
            "goto bb2",
            "_5 = bin gt(copy _4, const i8 10: int)",
        ],
    );
}

#[test]
fn test_nested_match() {
    mir_snapshot_contains_test(
        r#"
fn main()
    let a = 1
    let b = 2
    match a
        1: match b
            2: "inner"
            _: "other inner"
        _: "outer"
"#,
        &[
            r#"let _1: int name "a" user"#,
            r#"let _2: int name "b" user"#,
            "switch copy _3 to [1: bb2] otherwise bb3",
            r#"_7 = use const str "inner": string"#,
            r#"_9 = use const str "outer": string"#,
        ],
    );
}

#[test]
fn test_match_produces_basic_blocks() {
    mir_snapshot_contains_test(
        r#"
fn main()
    let x = 2
    match x
        1: "one"
        2: "two"
        _: "other"
"#,
        &["bb0:", "bb1:", "bb2:", "bb3:", "bb4:"],
    );
}

#[test]
fn test_match_enum_with_binding() {
    mir_snapshot_contains_test(
        r#"
enum Color: Red(String), Green(String), Blue(String)

fn main()
    let c = Color.Red('#ff0000')
    match c
        Color.Red(x): x
        Color.Green(x): x
        Color.Blue(x): x

"#,
        &[
            r#"let _1: Color name "c" user"#,
            r#"let _5: string name "x" user"#,
            "switch copy _4 to [2: bb2, 1: bb3, 0: bb4] otherwise bb5",
        ],
    );
}

#[test]
fn test_match_many_literal_arms() {
    mir_snapshot_contains_test(
        r#"
fn main()
    let x = 5
    match x
        1: "one"
        2: "two"
        3: "three"
        4: "four"
        5: "five"
        6: "six"
        7: "seven"
        _: "other"
"#,
        &[r#"let _1: int name "x" user"#, "switch copy _2 to [1: bb2, 2: bb3, 3: bb4, 4: bb5, 5: bb6, 6: bb7, 7: bb8] otherwise bb9", "1: bb", "7: bb"],
    );
}

#[test]
fn test_match_with_expression_in_arm() {
    mir_snapshot_contains_test(
        r#"
fn main()
    let x = 2
    match x
        1: 1 + 1
        2: 2 + 2
        _: 0
"#,
        &[
            r#"let _1: int name "x" user"#,
            "switch copy _2 to [1: bb2, 2: bb3] otherwise bb4",
            "_4 = bin add(const i8 1: int, const i8 1: int)",
        ],
    );
}

#[test]
fn test_match_all_wildcards() {
    mir_snapshot_contains_test(
        r#"
fn main()
    let x = 42
    match x
        _: "any"
"#,
        &[
            r#"let _1: int name "x" user"#,
            r#"_4 = use const str "any": string"#,
        ],
    );
}

#[test]
fn test_match_deeply_nested() {
    mir_snapshot_contains_test(
        r#"
fn main()
    let a = 1
    let b = 2
    let c = 3
    match a
        1: match b
            2: match c
                3: "deep"
                _: "not deep c"
            _: "not deep b"
        _: "not deep a"
"#,
        &[
            r#"let _1: int name "a" user"#,
            r#"let _2: int name "b" user"#,
            r#"let _3: int name "c" user"#,
            r#"_10 = use const str "deep": string"#,
        ],
    );
}

#[test]
fn test_match_result_used() {
    mir_snapshot_contains_test(
        r#"
fn main()
    let x = 1
    let result = match x
        1: 100
        _: 0
"#,
        &[
            r#"let _1: int name "x" user"#,
            r#"let _2: int name "result" user"#,
            "_2 = use const i8 100: int",
        ],
    );
}

// =============================================================================
// Regression tests for bind_pattern bug fixes
// =============================================================================

/// Regression test: tuple pattern destructuring must assign element types,
/// not the whole tuple type. Previously, each bound variable incorrectly
/// received the full tuple type (e.g., Tuple([int, string])) instead of the
/// individual element type (e.g., int or string).
#[test]
fn test_tuple_pattern_element_types() {
    let body = mir_lower_code(
        r#"
fn main()
    let t = (10, 20)
    match t
        (a, b): a
"#,
    );

    // Find locals named "a" and "b" and verify they have int type, not tuple type
    for decl in &body.local_decls {
        if decl.name.as_deref() == Some("a") || decl.name.as_deref() == Some("b") {
            assert!(
                !matches!(decl.ty.kind, TypeKind::Tuple(_)),
                "Tuple pattern variable '{}' should have element type, not tuple type. Got: {:?}",
                decl.name.as_deref().unwrap_or("?"),
                decl.ty.kind
            );
        }
    }
}

/// Regression test: enum variant pattern destructuring must use push_local
/// (which tracks scope) instead of directly inserting into variable_map.
/// This ensures StorageDead is emitted when the scope exits.
#[test]
fn test_enum_variant_binding_scope_tracking() {
    let body = mir_lower_code(
        r#"
enum Event: Click(int), Move(int)
fn main()
    let e = Event.Click(42)
    match e
        Event.Click(x): x
        Event.Move(y): y
"#,
    );

    // Verify that StorageLive is emitted for pattern-bound variables
    // (push_local emits StorageLive, push_temp does not when used with manual insert)
    let has_storage_live_for_binding = body.basic_blocks.iter().any(|bb| {
        bb.statements.iter().any(|stmt| {
            if let StatementKind::StorageLive(place) = &stmt.kind {
                let name = body.local_decls[place.local.0].name.as_deref();
                name == Some("x") || name == Some("y")
            } else {
                false
            }
        })
    });
    assert!(
        has_storage_live_for_binding,
        "Expected StorageLive for pattern-bound variables (x, y) to ensure proper scope tracking"
    );
}

/// A typed function (not `main`, which is exempt from the return-type check)
/// whose last statement is a match returning from every arm lowers with each
/// arm storing its value in the return slot and returning.
#[test]
fn test_match_returning_from_every_arm_lowers_in_a_typed_function() {
    let body = mir_lower_code(
        r#"
fn describe(a int) String
    match a
        1
            return "one"
        _
            return "other"
"#,
    );
    let returns = body
        .basic_blocks
        .iter()
        .filter(|block| {
            matches!(
                block.terminator.as_ref().map(|t| &t.kind),
                Some(miri::mir::TerminatorKind::Return)
            )
        })
        .count();
    assert!(returns >= 1, "every arm must reach a return:\n{body}");
    let stores_into_return_slot = body.basic_blocks.iter().any(|block| {
        block.statements.iter().any(|statement| {
            matches!(&statement.kind, StatementKind::Assign(place, _) if place.local.0 == 0)
        })
    });
    assert!(
        stores_into_return_slot,
        "an arm must store its value in the return slot:\n{body}"
    );
}

/// The `otherwise` edge of every switch in `body`, with the terminator of the
/// block it leads to.
fn switch_otherwise_terminators(body: &miri::mir::Body) -> Vec<&miri::mir::TerminatorKind> {
    body.basic_blocks
        .iter()
        .filter_map(|block| match block.terminator.as_ref().map(|t| &t.kind) {
            Some(miri::mir::TerminatorKind::SwitchInt { otherwise, .. }) => body.basic_blocks
                [otherwise.0]
                .terminator
                .as_ref()
                .map(|t| &t.kind),
            _ => None,
        })
        .collect()
}

/// A match whose listed arms are every value of its subject, `true` and
/// `false` or each variant of an enum, sends the switch's `otherwise` edge
/// nowhere: the block it leads to is unreachable, not the match's join,
/// which reads the value an arm wrote.
#[test]
fn an_exhaustive_switch_sends_its_otherwise_edge_to_an_unreachable_block() {
    for source in [
        "fn main()\n    let c = true\n    let n = match c: true: 1, false: 2\n    println(f\"{n}\")\n",
        "enum Side\n    Left\n    Right\n\nfn main()\n    let d = Side.Left\n    let n = match d: Side.Left: 1, Side.Right: 2\n    println(f\"{n}\")\n",
    ] {
        let body = mir_lower_code(source);
        let otherwise = switch_otherwise_terminators(&body);
        assert!(
            !otherwise.is_empty()
                && otherwise
                    .iter()
                    .all(|kind| matches!(kind, miri::mir::TerminatorKind::Unreachable)),
            "every switch's otherwise edge leads to an unreachable block:\n{body}"
        );
    }
}

/// A match with a `_` arm keeps sending `otherwise` to that arm.
#[test]
fn a_switch_with_a_catch_all_arm_sends_its_otherwise_edge_to_that_arm() {
    let body = mir_lower_code(
        "fn main()\n    let c = true\n    let n = match c: true: 1, _: 2\n    println(f\"{n}\")\n",
    );
    let otherwise = switch_otherwise_terminators(&body);
    assert!(
        !otherwise.is_empty()
            && otherwise
                .iter()
                .all(|kind| !matches!(kind, miri::mir::TerminatorKind::Unreachable)),
        "the catch-all arm takes the otherwise edge:\n{body}"
    );
}

/// A tuple has no switch value: its arms test its elements, so the match
/// goes straight to the first arm and no branch reads the tuple itself.
#[test]
fn a_match_on_a_tuple_branches_on_its_elements_alone() {
    let body = mir_lower_code(
        r#"
fn pick(t (bool, int)) int
    match t
        (true, n): n
        (_, n): 0 - n
"#,
    );
    let mut branches = 0;
    for block in &body.basic_blocks {
        let Some(terminator) = &block.terminator else {
            continue;
        };
        if let TerminatorKind::SwitchInt { discr, .. } = &terminator.kind {
            branches += 1;
            let tested = &discr.ty(&body).kind;
            assert!(!matches!(tested, TypeKind::Tuple(_)), "{tested:?}");
        }
    }
    assert!(branches > 0, "the first element is tested");
}
