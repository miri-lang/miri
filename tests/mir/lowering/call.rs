// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use crate::mir::utils::runtime_callee;
use crate::mir::utils::{mir_lower_code, mir_snapshot_test};
use miri::mir::symbol::Symbol;
use miri::mir::{Body, Operand, TerminatorKind};
use miri::type_checker::ModuleId;

#[test]
fn test_simple_call() {
    mir_snapshot_test(
        r#"
fn foo() int: 0
fn main()
    let x = foo()
"#,
        r#"
            body "" cpu args 0 source 0 {
              signature {
              }
              generics {
              }
              captures {
              }
              let _0: void
              let _1: int name "x" user
              bb0: {
                live _1;
                call _1 = func (fn program "foo"<>): identifier() -> bb1
              }
              bb1: {
                dead _1 scope;
                return
              }
            }
        "#,
    );
}

#[test]
fn test_call_with_arguments() {
    mir_snapshot_test(
        r#"
fn add(a int, b int) int: a + b
fn main()
    let x = add(1, 2)
"#,
        r#"
            body "" cpu args 0 source 0 {
              signature {
              }
              generics {
              }
              captures {
              }
              let _0: void
              let _1: int name "x" user
              bb0: {
                live _1;
                call _1 = func (fn program "add"<>): identifier(const i8 1: int, const i8 2: int) modes [borrowed, borrowed] -> bb1
              }
              bb1: {
                dead _1 scope;
                return
              }
            }
        "#,
    );
}

#[test]
fn test_nested_calls() {
    mir_snapshot_test(
        r#"
fn add(a int, b int) int: a + b
fn mul(a int, b int) int: a * b
fn main()
    let x = add(mul(2, 3), 4)
"#,
        r#"
            body "" cpu args 0 source 0 {
              signature {
              }
              generics {
              }
              captures {
              }
              let _0: void
              let _1: int name "x" user
              let _2: int
              bb0: {
                live _1;
                call _2 = func (fn program "mul"<>): identifier(const i8 2: int, const i8 3: int) modes [borrowed, borrowed] -> bb1
              }
              bb1: {
                call _1 = func (fn program "add"<>): identifier(copy _2, const i8 4: int) modes [borrowed, borrowed] -> bb2
              }
              bb2: {
                dead _1 scope;
                return
              }
            }
        "#,
    );
}

#[test]
fn test_void_call_statement() {
    mir_snapshot_test(
        r#"
fn do_something()
    let x = 1
fn main()
    do_something()
"#,
        r#"
            body "" cpu args 0 source 0 {
              signature {
              }
              generics {
              }
              captures {
              }
              let _0: void
              let _1: void
              bb0: {
                call _1 = func (fn program "do_something"<>): identifier() -> bb1
              }
              bb1: {
                return
              }
            }
        "#,
    );
}

fn call_targets(body: &Body) -> Vec<&Operand> {
    body.basic_blocks
        .iter()
        .filter_map(|block| {
            let TerminatorKind::Call { func, .. } = &block.terminator.as_ref()?.kind else {
                return None;
            };
            Some(func)
        })
        .collect()
}

#[test]
fn test_call_to_declared_function_names_its_symbol() {
    let body = mir_lower_code(
        r#"
fn foo() int: 1
fn main()
    let x = foo()
"#,
    );
    let expected = Symbol::declared_function(&ModuleId::Program, "foo");
    let targets = call_targets(&body);
    assert!(
        targets
            .iter()
            .any(|func| matches!(func, Operand::Function(function) if function.symbol == expected)),
        "expected a call to `foo` through its symbol, got {targets:?}"
    );
}

#[test]
fn test_runtime_call_names_its_runtime_symbol() {
    let body = mir_lower_code("fn main(): let s = {1, 2, 3}");
    let expected = Symbol::runtime(runtime_callee("miri_rt_set_add"));
    let targets = call_targets(&body);
    assert!(
        targets
            .iter()
            .any(|func| matches!(func, Operand::Function(function) if function.symbol == expected)),
        "expected a call to the runtime's set insertion through its symbol, got {targets:?}"
    );
}

/// The lowered body of `function` in `program`, built with the standard
/// library as `miri build --emit mir` writes it.
fn emitted_function_mir(program: &str, function: &str) -> String {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("prog.mi");
    std::fs::write(&source, program).unwrap();
    let out = dir.path().join("prog");
    crate::utils::miri_cmd()
        .arg("build")
        .arg(&source)
        .arg("--out")
        .arg(&out)
        .args(["--emit", "mir"])
        .assert()
        .success();
    let mir = std::fs::read_to_string(dir.path().join("prog.mir")).unwrap();
    let header = format!("body \"{function}\" ");
    let start = mir
        .find(&header)
        .unwrap_or_else(|| panic!("no `{function}` in:\n{mir}"));
    let body = &mir[start..];
    let end = body.find("\nbody ").unwrap_or(body.len());
    body[..end].to_string()
}

/// A `String` method hands `self` to a runtime function declared to take a
/// `String`: the class's own name and the built-in type are one type, so the
/// receiver is passed as it is, with no cast and no reference taken for it.
#[test]
fn test_a_string_receiver_reaches_a_runtime_string_parameter_as_it_is() {
    let body = emitted_function_mir(
        "use system.io\nlet s = \"hello\"\nprintln(f\"{s.code_at(1) ?? 0}\")\n",
        "miri.String.code_at",
    );
    assert!(
        !body.contains("incref _1;") && !body.contains(" = cast copy _1 as "),
        "code_at retains or re-spells its receiver:\n{body}"
    );
}

/// A runtime call carries the record of what its entry point does: the one
/// the stdlib's declaration states, or the compiler's own.
#[test]
fn every_runtime_call_carries_its_entry_points_record() {
    let body = mir_lower_code("fn main(): let s = f\"{1} {[1, 2].length()}\"");
    let calls: Vec<&Operand> = call_targets(&body)
        .into_iter()
        .filter(|func| func.called_runtime_name().is_some())
        .collect();
    assert!(calls.len() >= 2, "expected runtime calls, got {calls:?}");
    for func in calls {
        let name = func.called_runtime_name().unwrap_or_default();
        let carried = func.called_runtime_effect();
        assert_eq!(carried, Some(runtime_callee(name).effect()), "{name}");
    }
}
