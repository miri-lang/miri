// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The backend releases a generic instance only through a drop thunk the type
//! facts it was handed emit. From source, every instance a compiled body holds
//! is in those facts — the pipeline settles them over the same bodies it hands
//! the backend — so a release no thunk covers can only come from a pipeline
//! that settled them over different bodies. That mismatch surfaces as a
//! codegen error naming the instantiation, never as a fallback to the shared
//! thunk that would leak the managed field.

use miri::ast::type_arguments::type_argument;
use miri::ast::types::{Type, TypeKind};
use miri::ast::MemberVisibility;
use miri::codegen::backend::Backend;
use miri::codegen::cranelift::{CraneliftBackend, CraneliftOptions};
use miri::error::syntax::Span;
use miri::mir::type_facts::{
    ClassDefinition, FieldInfo, GenericDefinition, TypeDefinition, TypeFacts,
};
use miri::mir::{
    BasicBlockData, Body, ExecutionModel, Local, LocalDecl, Place, Statement, StatementKind,
    Terminator, TerminatorKind,
};
use miri::type_checker::value_class::CountedAggregates;
use std::collections::{BTreeMap, BTreeSet, HashMap};

fn ty(kind: TypeKind) -> Type {
    Type::new(kind, Span::default())
}

/// `class Box<T>` holding one `value T`.
fn definitions() -> HashMap<String, TypeDefinition> {
    let parameter = ty(TypeKind::Generic(
        "T".to_string(),
        miri::ast::bounds::Bounds::none(),
    ));
    HashMap::from([(
        "Box".to_string(),
        TypeDefinition::Class(ClassDefinition {
            name: "Box".to_string(),
            generics: Some(vec![GenericDefinition::unbounded("T".to_string())]),
            base_class: None,
            base_class_args: None,
            traits: Vec::new(),
            trait_args: HashMap::new(),
            fields: vec![(
                "value".to_string(),
                FieldInfo {
                    ty: parameter,
                    mutable: true,
                    visibility: MemberVisibility::Public,
                    initializer: None,
                },
            )],
            methods: BTreeMap::new(),
            module: String::new(),
            is_abstract: false,
            runtime_settled_methods: BTreeSet::new(),
            has_equality: false,
        }),
    )])
}

/// A body releasing one local held at `Box<String>`.
fn body_releasing_a_box_of_string() -> Body {
    let mut body = Body::new(0, Span::default(), ExecutionModel::Cpu);
    body.new_local(LocalDecl::new(ty(TypeKind::Void), Span::default()));
    let string_arg = type_argument(ty(TypeKind::String));
    body.new_local(LocalDecl::new(
        ty(TypeKind::Custom("Box".to_string(), Some(vec![string_arg]))),
        Span::default(),
    ));
    let mut block = BasicBlockData::new(None);
    block.statements.push(Statement {
        kind: StatementKind::DecRef(Place::new(Local(1))),
        span: Span::default(),
    });
    block.terminator = Some(Terminator::new(TerminatorKind::Return, Span::default()));
    body.basic_blocks.push(block);
    body
}

fn compile(facts: TypeFacts, body: &Body) -> Result<(), String> {
    let mut backend = CraneliftBackend::new().map_err(|e| e.to_string())?;
    backend.set_type_facts(facts);
    backend
        .compile(&[("release_box", body)], &CraneliftOptions::default())
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[test]
fn a_release_no_drop_thunk_covers_is_reported() {
    let body = body_releasing_a_box_of_string();
    // Settled over no bodies, the facts emit no thunk for `Box<String>`.
    let facts = TypeFacts::new(
        definitions(),
        CountedAggregates::SHIPPED,
        HashMap::new(),
        Default::default(),
        [],
    )
    .unwrap();

    let error = compile(facts, &body).expect_err("the release has no thunk to call");

    assert!(
        error.contains("no drop thunk is emitted for"),
        "unexpected error: {error}"
    );
}

#[test]
fn a_release_the_settled_facts_cover_compiles() {
    let body = body_releasing_a_box_of_string();
    let facts = TypeFacts::new(
        definitions(),
        CountedAggregates::SHIPPED,
        HashMap::new(),
        Default::default(),
        [&body],
    )
    .unwrap();

    compile(facts, &body).expect("the facts settled over this body cover its release");
}

/// A value argument still spelled as a name, not folded: what lowering
/// hands the backend only when it failed to substitute one.
fn unresolved_argument() -> miri::ast::type_arguments::TypeArgument {
    miri::ast::node::IdNode::new(
        0,
        miri::ast::type_arguments::TypeArgKind::Value(miri::ast::type_arguments::ValueArg::Name(
            "T".to_string(),
        )),
        Span::default(),
    )
}

/// A body releasing one local held at `kind`.
fn body_releasing(kind: TypeKind) -> Body {
    let mut body = Body::new(0, Span::default(), ExecutionModel::Cpu);
    body.new_local(LocalDecl::new(ty(TypeKind::Void), Span::default()));
    body.new_local(LocalDecl::new(ty(kind), Span::default()));
    let mut block = BasicBlockData::new(None);
    block.statements.push(Statement {
        kind: StatementKind::DecRef(Place::new(Local(1))),
        span: Span::default(),
    });
    block.terminator = Some(Terminator::new(TerminatorKind::Return, Span::default()));
    body.basic_blocks.push(block);
    body
}

/// Releasing a collection or tuple whose element type the backend cannot
/// read is refused: skipping the elements would leak every counted one.
#[test]
fn a_release_whose_element_type_is_unresolved_is_refused() {
    let string = || type_argument(ty(TypeKind::String));
    for kind in [
        TypeKind::List(Box::new(unresolved_argument())),
        TypeKind::Array(
            Box::new(unresolved_argument()),
            Box::new(type_argument(ty(TypeKind::Int))),
        ),
        TypeKind::Map(Box::new(string()), Box::new(unresolved_argument())),
        TypeKind::Tuple(vec![string(), unresolved_argument()]),
    ] {
        let body = body_releasing(kind.clone());
        let facts = TypeFacts::new(
            definitions(),
            CountedAggregates::SHIPPED,
            HashMap::new(),
            Default::default(),
            [&body],
        )
        .unwrap();

        let error = compile(facts, &body).expect_err("the element type is unresolved");

        assert!(
            error.contains("unresolved type argument"),
            "{kind:?}: unexpected error: {error}"
        );
    }
}
