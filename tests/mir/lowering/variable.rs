// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use crate::mir::utils::{mir_lower_code, mir_snapshot_test};
use miri::ast::statement::StatementKind as AstStatementKind;
use miri::ast::types::TypeKind;
use miri::mir::lowering::lower_function;
use miri::mir::types::MirType;
use miri::pipeline::Pipeline;

#[test]
fn test_lower_variable_declaration() {
    mir_snapshot_test(
        "fn main(): let x = 10",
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
                _1 = use const i8 10: int;
                dead _1 scope;
                return
              }
            }
        "#,
    );
}

#[test]
fn test_variable_access_and_assignment() {
    // Note: The last assignment `x = 2` becomes both an assignment to x
    // and an implicit return value (the expression value is propagated to _0)
    mir_snapshot_test(
        "
fn main()
    var x = 1
    var y = x
    x = 2
",
        r#"
            body "" cpu args 0 source 0 {
              signature {
              }
              generics {
              }
              captures {
              }
              let _0: int
              let _1: int name "x" user
              let _2: int name "y" user
              bb0: {
                live _1;
                _1 = use const i8 1: int;
                live _2;
                _2 = use copy _1;
                _1 = use const i8 2: int;
                _0 = use const i8 2: int;
                dead _2 scope;
                dead _1 scope;
                return
              }
            }
        "#,
    );
}

#[test]
fn test_multiple_variables() {
    mir_snapshot_test(
        "
fn main()
    let a = 1
    let b = 2
    let c = 3
",
        r#"
            body "" cpu args 0 source 0 {
              signature {
              }
              generics {
              }
              captures {
              }
              let _0: void
              let _1: int name "a" user
              let _2: int name "b" user
              let _3: int name "c" user
              bb0: {
                live _1;
                _1 = use const i8 1: int;
                live _2;
                _2 = use const i8 2: int;
                live _3;
                _3 = use const i8 3: int;
                dead _3 scope;
                dead _2 scope;
                dead _1 scope;
                return
              }
            }
        "#,
    );
}

#[test]
fn test_variable_with_expression() {
    // The temporary (_2) is created for the addition, then assigned to y (_3)
    mir_snapshot_test(
        "
fn main()
    let x = 5
    let y = x + 1
",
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
              let _2: int name "y" user
              bb0: {
                live _1;
                _1 = use const i8 5: int;
                live _2;
                _2 = bin add(copy _1, const i8 1: int);
                dead _2 scope;
                dead _1 scope;
                return
              }
            }
        "#,
    );
}

#[test]
fn test_declared_optional_keeps_its_payload_type() {
    // `Option<T>` written as a generic argument must reach MIR as the same type
    // the inferred form produces. Left as `Custom("Option", [T])` the payload is
    // invisible, and a drop frees the optional's own block without releasing
    // what it holds.
    let body = mir_lower_code(
        r#"
fn main()
    let c Option<Option<int>> = Some(Some(42))
"#,
    );

    let declared = &body.local_decls[1].ty.kind;
    assert!(
        matches!(declared, TypeKind::Option(inner) if matches!(inner.kind, TypeKind::Option(_))),
        "the declared optional must carry its payload type: {:?}",
        declared
    );
}

#[test]
fn test_declared_nullable_element_stays_managed() {
    // `int?` and `Option<int>` name the same type, so a collection declared with
    // either must classify its elements the same way. Dropping the nullable
    // spelling leaves the element looking like a bare integer, and the block
    // behind each `Some` is never released.
    let body = mir_lower_code(
        r#"
use system.collections.list

fn main()
    let e List<int?> = List([Some(1)])
"#,
    );

    assert_eq!(
        body.local_decls[1].mir_ty,
        MirType::List(Box::new(MirType::Option(Box::new(MirType::Int)))),
        "a nullable element type must survive into the MIR type"
    );
}

#[test]
fn test_a_local_lowering_never_bound_is_refused_where_it_is_read() {
    let source = "
fn next(count int) int
    count + 1
";
    let mut checked = Pipeline::new()
        .frontend(source)
        .expect("the program checks");
    let next = checked
        .ast
        .body
        .iter_mut()
        .find(|stmt| matches!(&stmt.node, AstStatementKind::FunctionDeclaration(f) if f.name == "next"))
        .expect("next is declared");
    let AstStatementKind::FunctionDeclaration(declaration) = &mut next.node else {
        unreachable!("found as a function declaration");
    };
    declaration.params.clear();
    let Err(error) = lower_function(next, &checked.type_checker, false, false) else {
        panic!("a name with no local lowered");
    };
    let text = error.to_string();
    assert!(
        text.contains("`count` was resolved to no binding"),
        "{text}"
    );
}
