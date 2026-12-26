// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! What a closure captures from the body around it: the bindings its body
//! reads that neither its parameters nor its own bindings bind. A name a
//! match arm binds is the arm's own, however it is spelled.

use miri::ast::statement::StatementKind as AstStatementKind;
use miri::mir::lambda::LambdaInfo;
use miri::mir::lowering::lower_function;
use miri::mir::Body;
use miri::pipeline::Pipeline;

const HANDLE: &str = r#"
use system.collections.list

class Handle
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"dropped {self.id}")

fn find(id int) Handle?
    return Handle(id)

fn spare() List<int>?
    return List([7, 8])
"#;

/// Lower the top-level function `name` of `HANDLE` then `source`, returning
/// its body and every body lowered inside it.
fn lower(source: &str, name: &str) -> (Body, Vec<LambdaInfo>) {
    let source = format!("{HANDLE}\n{source}");
    let result = Pipeline::new().frontend(&source).expect("Frontend failed");
    let stmt = (result.ast.body.iter())
        .find(|stmt| {
            matches!(&stmt.node, AstStatementKind::FunctionDeclaration(decl) if decl.name == name)
        })
        .expect("function not found");
    let lowered =
        lower_function(stmt, &result.type_checker, false, false).expect("Lowering failed");
    (lowered.body, lowered.lambdas)
}

/// The names each closure lowered inside the function captures.
fn captured_names(lambdas: &[LambdaInfo]) -> Vec<String> {
    (lambdas.iter())
        .flat_map(|info| info.captures.iter().map(|capture| capture.name.to_string()))
        .collect()
}

#[test]
fn a_closure_reading_only_a_match_binding_spelled_like_a_parameter_captures_nothing() {
    let (_, lambdas) = lower(
        r#"
fn later(h Handle) fn() int
    return fn() int: match find(2)
        Some(h): h.id
        None: 0
"#,
        "later",
    );
    assert_eq!(lambdas.len(), 1, "one closure is lowered");
    assert_eq!(captured_names(&lambdas), Vec::<String>::new());
}

#[test]
fn a_closure_reading_the_parameter_in_another_arm_captures_it() {
    let (_, lambdas) = lower(
        r#"
fn later(h Handle) fn() int
    return fn() int: match find(2)
        Some(h): h.id
        None: h.id
"#,
        "later",
    );
    assert_eq!(captured_names(&lambdas), vec!["h".to_string()]);
}

/// A loop writing through its binding holds the element a closure built in
/// its body captures; `arm` is the name the closure's match arm binds.
fn loop_with_closure_binding(arm: &str, otherwise: &str) -> String {
    format!(
        r#"
fn main()
    var g = List([List([3, 1, 2])])
    for row in g
        row.push(1)
        let size = fn() int: match spare()
            Some({arm}): {arm}.length()
            None: {otherwise}
        println(f"{{size()}} {{row.length()}}")
"#
    )
}

/// A closure whose match arm binds the spelling of a loop binding the body
/// writes through reads nothing of the element: the body around it holds
/// no element for it, as with any other spelling of the arm's name.
#[test]
fn a_match_binding_spelled_like_a_written_loop_binding_holds_no_element() {
    let (spelled_like_the_loop, _) = lower(&loop_with_closure_binding("row", "0"), "main");
    let (spelled_apart, _) = lower(&loop_with_closure_binding("other", "0"), "main");
    assert_eq!(
        spelled_like_the_loop.local_decls.len(),
        spelled_apart.local_decls.len(),
        "the arm's spelling adds a local:\n{spelled_like_the_loop:#?}"
    );
}

/// The same closure reading the loop binding in another arm reads the
/// element, and the body around it holds the element for it.
#[test]
fn a_closure_reading_a_written_loop_binding_in_another_arm_holds_the_element() {
    let (reading_the_loop, _) = lower(&loop_with_closure_binding("row", "row.length()"), "main");
    let (spelled_apart, _) = lower(&loop_with_closure_binding("other", "0"), "main");
    assert!(
        reading_the_loop.local_decls.len() > spelled_apart.local_decls.len(),
        "no element is held for the closure:\n{reading_the_loop:#?}"
    );
}
