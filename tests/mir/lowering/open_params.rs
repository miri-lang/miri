// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A body lowered for one instantiation leaves no parameter open, and names
//! the ones its substitution bound; a shared generic body leaves its own
//! parameters open, and a closure inside it inherits them. Code generation
//! releases a value at an open instantiation through the shared drop function
//! only when the body leaves that parameter open, so a missed substitution in
//! an instantiated body is reported rather than silently shared.

use miri::ast::statement::StatementKind as AstStatementKind;
use miri::ast::types::{Type, TypeKind};
use miri::error::syntax::Span;
use miri::mir::lowering::Lowered;
use miri::mir::lowering::{lower_function, lower_generic_instantiation};
use miri::mir::{Body, TerminatorKind};
use miri::pipeline::Pipeline;
use std::collections::{HashMap, HashSet};

const PICK: &str = r#"
fn pick<T>(x T) T
    let f = fn() int
        return 1
    return x

fn main()
    let s = pick("a" + "b")
    println(s)
"#;

/// The bodies lowering `pick` gives: its own, and its closure's.
fn lower_pick(subs: Option<HashMap<String, Type>>) -> (Body, Vec<Body>) {
    let result = Pipeline::new()
        .frontend(PICK)
        .expect("the program type-checks");
    let pick = result
        .ast
        .body
        .iter()
        .find(|stmt| {
            matches!(&stmt.node, AstStatementKind::FunctionDeclaration(func) if func.name == "pick")
        })
        .expect("`pick` is declared");
    let Lowered { body, lambdas, .. } = match subs {
        None => lower_function(pick, &result.type_checker, false, false),
        Some(subs) => lower_generic_instantiation(pick, &result.type_checker, false, false, &subs),
    }
    .expect("`pick` lowers");
    (
        body,
        lambdas.into_iter().map(|lambda| lambda.body).collect(),
    )
}

fn names(list: &[&str]) -> HashSet<String> {
    list.iter().map(|name| name.to_string()).collect()
}

#[test]
fn a_body_lowered_for_one_instantiation_leaves_no_parameter_open() {
    let string = Type::new(TypeKind::String, Span::default());
    let (body, lambdas) = lower_pick(Some(HashMap::from([("T".to_string(), string)])));

    assert!(
        body.generics.open_params.is_empty(),
        "{:?}",
        body.generics.open_params
    );
    assert_eq!(body.generics.bound_params, names(&["T"]));
    for lambda in &lambdas {
        assert!(
            lambda.generics.open_params.is_empty(),
            "{:?}",
            lambda.generics.open_params
        );
        assert_eq!(lambda.generics.bound_params, names(&["T"]));
    }
}

#[test]
fn a_shared_generic_body_and_its_closures_leave_its_parameters_open() {
    let (body, lambdas) = lower_pick(None);

    assert_eq!(body.generics.open_params, names(&["T"]));
    assert!(body.generics.bound_params.is_empty());
    assert!(!lambdas.is_empty(), "the closure inside `pick` is lowered");
    for lambda in &lambdas {
        assert_eq!(lambda.generics.open_params, names(&["T"]));
    }
}

#[test]
fn a_body_substituted_at_an_open_parameter_leaves_that_parameter_open() {
    // A shared body calling `pick` at its own parameter reaches `pick` at a
    // type that still names one: the callee is shared too.
    let open = Type::new(
        TypeKind::Generic("U".to_string(), miri::ast::bounds::Bounds::none()),
        Span::default(),
    );
    let (body, _) = lower_pick(Some(HashMap::from([("T".to_string(), open)])));

    assert_eq!(body.generics.open_params, names(&["U"]));
    assert!(
        body.generics.bound_params.is_empty(),
        "{:?}",
        body.generics.bound_params
    );
}

/// The shared `equals` is compiled where `Slot.same`, compiled at the
/// enum's open parameters for a value held with no arguments, compares two
/// `Tag<T, Size>`.
#[test]
fn a_shared_body_stops_where_it_reads_a_value_parameter_it_leaves_open() {
    let source = r#"
class Tag<T, Size>
    var v int
    fn init(v int)
        self.v = v
    fn equals(_other Tag<T, Size>) bool
        return Size == 3
    fn hash() int
        return 0

enum Slot<T, Size>
    Empty
    Full(Tag<T, Size>)

    fn same() bool
        match self
            Slot.Empty: return false
            Slot.Full(t): return t == t

fn main()
    let same = Tag<int, 3>(1) == Tag<int, 3>(2)
    let s = Slot.Empty
    let held = s.same()
"#;
    let bodies = Pipeline::new()
        .get_mir_bodies_with_rc(source)
        .expect("the program lowers");
    let equals = |symbol: &str| {
        let (_, body) = bodies
            .iter()
            .find(|(name, _)| name.ends_with(symbol))
            .unwrap_or_else(|| panic!("no body `{symbol}`"));
        let entry = body.basic_blocks[0].terminator.as_ref();
        entry.expect("the entry block ends").kind.clone()
    };
    assert_eq!(equals("Tag.equals"), TerminatorKind::Unreachable);
    assert_eq!(equals("Tag$int$3.equals"), TerminatorKind::Return);
}

#[test]
fn a_trait_default_copied_at_the_class_own_parameter_leaves_that_parameter_open() {
    // A built-in collection inherits `unique` from a trait whose parameter it
    // pins to its own, still open: the copy's substitution maps the name to
    // a type that spells it, so the name leaves the copy's type parameters
    // and stays in its open ones. A list or an array of integers runs that
    // shared copy, whose element callbacks are registered by the open set.
    let source = r#"
use system.collections.list

fn main()
    let grown = List([3, 1, 3]).unique()
    let fixed = [3, 1, 3].unique()
"#;
    let bodies = Pipeline::new()
        .get_mir_bodies_with_rc(source)
        .expect("the program lowers");
    for (symbol, open) in [
        ("List.unique", names(&["T"])),
        ("Array.unique", names(&["T", "Size"])),
    ] {
        let (_, body) = bodies
            .iter()
            .find(|(name, _)| name.ends_with(symbol))
            .unwrap_or_else(|| panic!("no body `{symbol}`"));
        assert_eq!(body.generics.open_params, open, "{symbol}");
        assert!(
            !body.generics.type_params.contains("T"),
            "{symbol}: {:?}",
            body.generics.type_params
        );
        assert!(
            body.generics.bound_params.is_empty(),
            "{symbol}: {:?}",
            body.generics.bound_params
        );
    }
}
