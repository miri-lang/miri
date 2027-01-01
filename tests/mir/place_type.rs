// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The declared type a place reaches, read projection by projection.

use miri::ast::type_arguments::{TypeArgKind, TypeArgument};
use miri::ast::types::{Type, TypeKind, TUPLE_TYPE_NAME};
use miri::error::syntax::Span;
use miri::mir::place::PlaceElem;
use miri::mir::place_type::PlaceTypes;
use miri::mir::{Body, ExecutionModel, Local, LocalDecl, Place};
use miri::type_checker::value_class::CountedAggregates;

fn ty(kind: TypeKind) -> Type {
    Type::new(kind, Span::default())
}

fn written(kind: TypeKind) -> TypeArgument {
    TypeArgument {
        id: 0,
        node: TypeArgKind::Type(Box::new(ty(kind)), false),
        span: Span::default(),
    }
}

/// Locals: 0 nothing, 1 `(String, int)`, 2 an index, 3 `[String]`,
/// 4 `(String, String)`, 5 the tuple class at `String`.
fn body() -> Body {
    let mut body = Body::new(0, Span::default(), ExecutionModel::Cpu);
    for kind in [
        TypeKind::Void,
        TypeKind::Tuple(vec![written(TypeKind::String), written(TypeKind::Int)]),
        TypeKind::Int,
        TypeKind::List(Box::new(written(TypeKind::String))),
        TypeKind::Tuple(vec![written(TypeKind::String), written(TypeKind::String)]),
        TypeKind::Custom(
            TUPLE_TYPE_NAME.to_string(),
            Some(vec![written(TypeKind::String)]),
        ),
    ] {
        body.new_local(LocalDecl::new(ty(kind), Span::default()));
    }
    body
}

fn place(local: usize, projection: Vec<PlaceElem>) -> Place {
    Place {
        local: Local(local),
        projection,
    }
}

fn declared(body: &Body, place: &Place) -> Option<TypeKind> {
    PlaceTypes::of(body).declared(place).map(|ty| ty.kind)
}

#[test]
fn a_whole_local_reaches_its_declared_type() {
    let body = body();
    assert_eq!(declared(&body, &place(2, vec![])), Some(TypeKind::Int));
}

#[test]
fn a_tuple_field_reaches_its_element() {
    let body = body();
    let second = place(1, vec![PlaceElem::Field(1)]);
    assert_eq!(declared(&body, &second), Some(TypeKind::Int));
}

#[test]
fn a_collection_index_reaches_its_element() {
    let body = body();
    let element = place(3, vec![PlaceElem::index(Local(2))]);
    assert_eq!(declared(&body, &element), Some(TypeKind::String));
}

#[test]
fn a_tuple_picked_by_a_value_reaches_its_element() {
    let body = body();
    let element = place(4, vec![PlaceElem::index(Local(2))]);
    assert_eq!(declared(&body, &element), Some(TypeKind::String));
    let class_element = place(5, vec![PlaceElem::index(Local(2))]);
    assert_eq!(declared(&body, &class_element), Some(TypeKind::String));
}

#[test]
fn nothing_is_read_behind_a_dereference() {
    let body = body();
    assert_eq!(declared(&body, &place(3, vec![PlaceElem::Deref])), None);
}

/// `enum Slot<T>`: `Empty` (discriminant 0) and `Held(T, int)`
/// (discriminant 1), the variants numbered in the order the definition keeps
/// them.
fn slot_definitions(
) -> std::collections::HashMap<String, miri::type_checker::context::TypeDefinition> {
    use miri::type_checker::context::{EnumDefinition, GenericDefinition, TypeDefinition};
    use std::collections::BTreeMap;
    let parameter = GenericDefinition::unbounded("T");
    let slot = TypeDefinition::Enum(EnumDefinition {
        declared_order: vec!["Empty".to_string(), "Held".to_string()],
        variants: BTreeMap::from([
            ("Empty".to_string(), Vec::new()),
            (
                "Held".to_string(),
                vec![
                    ty(TypeKind::Custom("T".to_string(), None)),
                    ty(TypeKind::Int),
                ],
            ),
        ]),
        generics: Some(vec![parameter]),
        methods: BTreeMap::new(),
        module: String::new(),
        must_use: false,
        non_exhaustive: false,
    });
    std::collections::HashMap::from([("Slot".to_string(), slot)])
}

/// A body whose local 1 is a `Slot<String>`, reading [`slot_definitions`].
fn slot_body() -> Body {
    use miri::mir::rc::RcClassifier;
    let mut body = Body::new(0, Span::default(), ExecutionModel::Cpu);
    body.rc_classifier = RcClassifier::new(
        std::rc::Rc::new(slot_definitions()),
        CountedAggregates::SHIPPED,
    );
    let slot = TypeKind::Custom("Slot".to_string(), Some(vec![written(TypeKind::String)]));
    for kind in [TypeKind::Void, slot] {
        body.new_local(LocalDecl::new(ty(kind), Span::default()));
    }
    body
}

#[test]
fn a_variant_field_reaches_the_payload_its_variant_declares_at_the_enums_arguments() {
    let body = slot_body();
    let held = |field| place(1, vec![PlaceElem::VariantField { variant: 1, field }]);
    assert_eq!(declared(&body, &held(0)), Some(TypeKind::String));
    assert_eq!(declared(&body, &held(1)), Some(TypeKind::Int));
}

#[test]
fn a_variant_field_its_variant_does_not_carry_reaches_nothing() {
    let body = slot_body();
    let empty = place(
        1,
        vec![PlaceElem::VariantField {
            variant: 0,
            field: 0,
        }],
    );
    assert_eq!(declared(&body, &empty), None);
    let past = place(
        1,
        vec![PlaceElem::VariantField {
            variant: 1,
            field: 2,
        }],
    );
    assert_eq!(declared(&body, &past), None);
    let no_variant = place(
        1,
        vec![PlaceElem::VariantField {
            variant: 2,
            field: 0,
        }],
    );
    assert_eq!(declared(&body, &no_variant), None);
}

#[test]
fn a_variant_field_of_a_value_that_is_no_enum_reaches_nothing() {
    let body = body();
    let tuple_field = place(
        1,
        vec![PlaceElem::VariantField {
            variant: 0,
            field: 0,
        }],
    );
    assert_eq!(declared(&body, &tuple_field), None);
}

/// A program writing through `var` payload slots of a counted resource enum
/// and of an enum held as its bytes, nested in another variant included.
const VARIANT_SLOTS: &str = r#"
use system.io

class Token
    public var id int
    fn drop(self)
        println(f"released {self.id}")

enum Slot
    Held(Token)
    Empty

enum Shape
    Circle(int)
    Pair((int, int))

enum Layer
    Top(Shape)
    Bottom

fn main()
    var s = Slot.Held(Token(id: 1))
    match s
        Slot.Held(var t)
            t = Token(id: 2)
        default
            println("other")
    var l = Layer.Top(Shape.Pair((1, 2)))
    match l
        Layer.Top(Shape.Pair((var a, b)))
            a += b
        default
            println("other")
"#;

/// Every place of `body` with a payload field of a variant on it.
fn variant_field_places(body: &Body) -> Vec<Place> {
    use miri::mir::{Operand, Rvalue, StatementKind};
    let mut places = Vec::new();
    for block in &body.basic_blocks {
        for statement in &block.statements {
            let (StatementKind::Assign(dest, rvalue) | StatementKind::Reassign(dest, rvalue)) =
                &statement.kind
            else {
                continue;
            };
            places.push(dest.clone());
            if let Rvalue::Use(Operand::Copy(read) | Operand::Move(read)) = rvalue {
                places.push(read.clone());
            }
        }
    }
    let is_variant_field = |elem: &PlaceElem| matches!(elem, PlaceElem::VariantField { .. });
    places.retain(|place| place.projection.iter().any(is_variant_field));
    places
}

#[test]
fn a_payload_slot_written_through_a_var_binding_is_a_typed_variant_field_the_verifier_accepts() {
    let bodies = miri::pipeline::Pipeline::new()
        .with_verify_mir(true)
        .get_mir_bodies_with_rc(VARIANT_SLOTS)
        .unwrap_or_else(|error| panic!("lowering or verification failed: {error:?}"));
    let (_, main) = (bodies.iter())
        .find(|(name, _)| name == "main")
        .expect("the program has a main");
    let places = variant_field_places(main);
    let spelled: Vec<String> = places.iter().map(ToString::to_string).collect();
    assert!(
        spelled.iter().any(|place| place.ends_with(".<1>0")),
        "the token slot is `Held`'s field 0: {spelled:?}"
    );
    assert!(
        spelled.iter().any(|place| place.ends_with(".<1>0.<1>0.0")),
        "the element slot is field 0 of the tuple `Pair` holds inside `Top`: {spelled:?}"
    );
    for place in &places {
        assert!(
            PlaceTypes::of(main).declared(place).is_some(),
            "`{place}` has a type in\n{main}"
        );
    }
}
