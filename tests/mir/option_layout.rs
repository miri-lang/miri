// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! An optional's layout: which layers stay boxed, and whether the innermost
//! layer can spell its absence as a null payload pointer.

use miri::ast::type_arguments::{TypeArgKind, TypeArgument};
use miri::ast::types::{
    FunctionTypeData, Type, TypeKind, ATOMIC_TYPE_NAME, VEC2_TYPE_NAME, VEC3_TYPE_NAME,
    VEC4_TYPE_NAME,
};
use miri::ast::MemberVisibility;
use miri::error::syntax::Span;
use miri::mir::option_layout::{
    is_nullable_pointer_optional, payload_is_nullable_pointer, resolve_alias, taken_payload_hole,
    LayerRepr, LayoutScope, OptionalLayers,
};
use miri::type_checker::context::{
    AliasDefinition, ClassDefinition, EnumDefinition, GenericDefinition, StructDefinition,
    TraitDefinition, TypeDefinition,
};
use miri::type_checker::value_class::{held_value_layout, CountedAggregates};
use std::collections::{BTreeMap, BTreeSet, HashMap};

fn ty(kind: TypeKind) -> Type {
    Type::new(kind, Span::default())
}

fn type_expr(kind: TypeKind) -> TypeArgument {
    TypeArgument::new(
        0,
        TypeArgKind::Type(Box::new(ty(kind)), false),
        Span::default(),
    )
}

fn custom(name: &str) -> TypeKind {
    TypeKind::Custom(name.to_string(), None)
}

fn custom_of(name: &str, args: Vec<TypeKind>) -> TypeKind {
    TypeKind::Custom(
        name.to_string(),
        Some(args.into_iter().map(type_expr).collect()),
    )
}

fn optional(kind: TypeKind) -> TypeKind {
    TypeKind::Option(Box::new(ty(kind)))
}

fn class(name: &str) -> TypeDefinition {
    TypeDefinition::Class(ClassDefinition {
        name: name.to_string(),
        generics: None,
        base_class: None,
        base_class_args: None,
        traits: Vec::new(),
        trait_args: HashMap::new(),
        fields: Vec::new(),
        methods: BTreeMap::new(),
        module: String::new(),
        is_abstract: false,
        runtime_settled_methods: BTreeSet::new(),
        has_equality: false,
    })
}

fn structure() -> TypeDefinition {
    TypeDefinition::Struct(StructDefinition {
        fields: Vec::new(),
        generics: None,
        module: String::new(),
    })
}

/// An enum whose one variant carries `payload`: none, or a string.
fn enumeration(payload: Vec<Type>) -> TypeDefinition {
    TypeDefinition::Enum(EnumDefinition {
        declared_order: vec!["A".to_string()],
        variants: BTreeMap::from([("A".to_string(), payload)]),
        generics: None,
        methods: BTreeMap::new(),
        module: String::new(),
        must_use: false,
        non_exhaustive: false,
    })
}

fn trait_definition(name: &str) -> TypeDefinition {
    TypeDefinition::Trait(TraitDefinition {
        name: name.to_string(),
        generics: None,
        parent_traits: Vec::new(),
        parent_trait_args: BTreeMap::new(),
        methods: BTreeMap::new(),
        module: String::new(),
        is_copy_trait: false,
        generated_defaults: Default::default(),
    })
}

fn alias_to(kind: TypeKind) -> TypeDefinition {
    TypeDefinition::Alias(AliasDefinition {
        template: ty(kind),
        generics: None,
    })
}

/// `type <name><T> is <template>`, the template naming `T` as a bare name.
fn generic_alias_to(template: TypeKind) -> TypeDefinition {
    TypeDefinition::Alias(AliasDefinition {
        template: ty(template),
        generics: Some(vec![GenericDefinition::unbounded("T".to_string())]),
    })
}

fn generic_definition(name: &str) -> TypeDefinition {
    TypeDefinition::Generic(GenericDefinition::unbounded(name.to_string()))
}

/// A table holding one definition of each kind, the collections as classes
/// (as the standard library declares them), and the inline vector and atomic
/// names as structs — so the tests prove those are decided by their component,
/// not by being absent from the table.
fn definitions() -> HashMap<String, TypeDefinition> {
    [
        ("Node", class("Node")),
        ("Point", structure()),
        ("Color", enumeration(Vec::new())),
        ("Label", enumeration(vec![ty(TypeKind::String)])),
        ("Shape", trait_definition("Shape")),
        ("Meters", alias_to(TypeKind::Int)),
        ("Distance", alias_to(custom("Meters"))),
        ("Graph", alias_to(custom("Node"))),
        ("MaybeNode", alias_to(optional(custom("Node")))),
        ("Id", generic_alias_to(custom("T"))),
        ("Opt", generic_alias_to(optional(custom("T")))),
        ("U", generic_definition("U")),
        ("List", class("List")),
        ("Map", class("Map")),
        ("Set", class("Set")),
        ("Array", class("Array")),
        (VEC2_TYPE_NAME, structure()),
        (VEC3_TYPE_NAME, structure()),
        (VEC4_TYPE_NAME, structure()),
        (ATOMIC_TYPE_NAME, structure()),
    ]
    .into_iter()
    .map(|(name, def)| (name.to_string(), def))
    .collect()
}

fn function_kind() -> TypeKind {
    TypeKind::Function(Box::new(FunctionTypeData {
        generics: None,
        params: Vec::new(),
        return_type: None,
    }))
}

fn nullable_pointer_payloads() -> Vec<(&'static str, TypeKind)> {
    vec![
        ("String", TypeKind::String),
        ("List<int>", custom_of("List", vec![TypeKind::Int])),
        (
            "Map<String, int>",
            custom_of("Map", vec![TypeKind::String, TypeKind::Int]),
        ),
        ("Set<int>", custom_of("Set", vec![TypeKind::Int])),
        ("Array<int>", custom_of("Array", vec![TypeKind::Int])),
        ("(int, String)", {
            TypeKind::Tuple(vec![type_expr(TypeKind::Int), type_expr(TypeKind::String)])
        }),
        ("fn()", function_kind()),
        ("class", custom("Node")),
        ("struct", custom("Point")),
        ("enum carrying a string", custom("Label")),
        ("trait", custom("Shape")),
        ("alias to a class", custom("Graph")),
    ]
}

fn scalar_kinds() -> Vec<TypeKind> {
    vec![
        TypeKind::Int,
        TypeKind::I8,
        TypeKind::I16,
        TypeKind::I32,
        TypeKind::I64,
        TypeKind::I128,
        TypeKind::U8,
        TypeKind::U16,
        TypeKind::U32,
        TypeKind::U64,
        TypeKind::U128,
        TypeKind::Float,
        TypeKind::F16,
        TypeKind::F32,
        TypeKind::F64,
        TypeKind::Boolean,
    ]
}

fn value_payloads() -> Vec<(String, TypeKind)> {
    let named = vec![
        ("enum held as its bytes", custom("Color")),
        ("alias to a scalar", custom("Meters")),
        ("alias chain to a scalar", custom("Distance")),
        ("alias to an optional", custom("MaybeNode")),
        (
            "Atomic<u32>",
            custom_of(ATOMIC_TYPE_NAME, vec![TypeKind::U32]),
        ),
        ("Vec2<f32>", custom_of(VEC2_TYPE_NAME, vec![TypeKind::F32])),
        ("Vec3<f32>", custom_of(VEC3_TYPE_NAME, vec![TypeKind::F32])),
        ("Vec4<f32>", custom_of(VEC4_TYPE_NAME, vec![TypeKind::F32])),
        (
            "generic parameter",
            TypeKind::Generic("T".to_string(), miri::ast::bounds::Bounds::none()),
        ),
        ("generic definition", custom("U")),
        ("placeholder naming no type", custom("T")),
        ("collection self-reference", custom("List")),
        ("Self", custom("Self")),
        ("Option", optional(custom("Node"))),
        ("RawPtr", TypeKind::RawPtr),
        ("Linear", TypeKind::Linear(Box::new(ty(custom("Node"))))),
        (
            "Result",
            TypeKind::Result(
                Box::new(type_expr(TypeKind::Int)),
                Box::new(type_expr(TypeKind::String)),
            ),
        ),
        (
            "Future",
            TypeKind::Future(Box::new(type_expr(TypeKind::Int))),
        ),
        ("OneOf", TypeKind::OneOf(vec![type_expr(TypeKind::F32)])),
        ("Error", TypeKind::Error),
        ("Void", TypeKind::Void),
    ];
    let scalars = scalar_kinds()
        .into_iter()
        .map(|kind| (format!("{kind:?}"), kind));
    named
        .into_iter()
        .map(|(name, kind)| (name.to_string(), kind))
        .chain(scalars)
        .collect()
}

#[test]
fn test_option_layout_pointer_payloads_are_nullable() {
    let defs = definitions();
    for (name, kind) in nullable_pointer_payloads() {
        assert!(
            payload_is_nullable_pointer(
                &kind,
                LayoutScope::closed(&defs, CountedAggregates::SHIPPED)
            ),
            "{name} is a pointer an optional may spell absent as null"
        );
    }
}

#[test]
fn test_option_layout_value_payloads_are_not_nullable() {
    let defs = definitions();
    for (name, kind) in value_payloads() {
        assert!(
            !payload_is_nullable_pointer(
                &kind,
                LayoutScope::closed(&defs, CountedAggregates::SHIPPED)
            ),
            "{name} must stay boxed inside an optional"
        );
    }
}

#[test]
fn test_option_layout_non_optional_has_no_layers() {
    let defs = definitions();
    let kind = custom("Node");
    let layers = OptionalLayers::of(
        &kind,
        LayoutScope::closed(&defs, CountedAggregates::SHIPPED),
    );
    assert_eq!(layers.boxed, 0);
    assert!(!layers.innermost_nullable_pointer);
    assert_eq!(*layers.value, kind);
}

fn assert_layers(kind: TypeKind, boxed: usize, nullable: bool, value: &TypeKind) {
    let defs = definitions();
    let layers = OptionalLayers::of(
        &kind,
        LayoutScope::closed(&defs, CountedAggregates::SHIPPED),
    );
    assert_eq!(layers.boxed, boxed, "boxed layers of {kind:?}");
    assert_eq!(
        layers.innermost_nullable_pointer, nullable,
        "innermost nullable pointer of {kind:?}"
    );
    assert_eq!(&*layers.value, value, "innermost value of {kind:?}");
}

/// Asserts that `kind` is `inline` optional layers held as their bytes,
/// around `value`, with no box and no nullable pointer.
fn assert_inline_layers(kind: TypeKind, inline: usize, value: &TypeKind) {
    let defs = definitions();
    let layers = OptionalLayers::of(
        &kind,
        LayoutScope::closed(&defs, CountedAggregates::SHIPPED),
    );
    assert_eq!(
        (
            layers.boxed,
            layers.inline,
            layers.innermost_nullable_pointer
        ),
        (0, inline, false),
        "layers of {kind:?}"
    );
    assert_eq!(&*layers.value, value, "innermost value of {kind:?}");
}

#[test]
fn test_option_layout_pointer_payload_layers() {
    let node = custom("Node");
    assert_layers(optional(node.clone()), 0, true, &node);
    assert_layers(optional(optional(node.clone())), 1, true, &node);
    assert_layers(optional(optional(optional(node.clone()))), 2, true, &node);
    assert_layers(optional(TypeKind::String), 0, true, &TypeKind::String);
    let list = custom_of("List", vec![TypeKind::Int]);
    assert_layers(optional(list.clone()), 0, true, &list);
}

#[test]
fn test_option_layout_value_payload_layers() {
    assert_inline_layers(optional(TypeKind::Int), 1, &TypeKind::Int);
    assert_inline_layers(optional(optional(TypeKind::Int)), 2, &TypeKind::Int);
    assert_inline_layers(optional(custom("Meters")), 1, &TypeKind::Int);
    // A vector is held as its bytes, so its optional is held so too.
    let vector = custom_of(VEC3_TYPE_NAME, vec![TypeKind::F32]);
    assert_inline_layers(optional(vector.clone()), 1, &vector);
}

#[test]
fn test_option_layout_alias_naming_an_optional_adds_its_layers() {
    let node = custom("Node");
    assert_layers(custom("MaybeNode"), 0, true, &node);
    assert_layers(optional(custom("MaybeNode")), 1, true, &node);
    assert_eq!(
        OptionalLayers::of(
            &optional(custom("MaybeNode")),
            LayoutScope::closed(&definitions(), CountedAggregates::SHIPPED)
        ),
        OptionalLayers::of(
            &optional(optional(node.clone())),
            LayoutScope::closed(&definitions(), CountedAggregates::SHIPPED)
        ),
        "an optional of an alias naming `Node?` is laid out as `Node??`"
    );
}

#[test]
fn test_option_layout_generic_alias_is_judged_at_its_arguments() {
    let node = custom("Node");
    assert_layers(
        optional(custom_of("Id", vec![node.clone()])),
        0,
        true,
        &node,
    );
    assert_inline_layers(
        optional(custom_of("Id", vec![TypeKind::Int])),
        1,
        &TypeKind::Int,
    );
    assert_layers(custom_of("Opt", vec![node.clone()]), 0, true, &node);
    assert_layers(
        optional(custom_of("Opt", vec![node.clone()])),
        1,
        true,
        &node,
    );
    assert_inline_layers(custom_of("Opt", vec![TypeKind::Int]), 1, &TypeKind::Int);
}

#[test]
fn test_option_layout_nullable_pointer_optional_sees_through_aliases() {
    let defs = definitions();
    assert!(is_nullable_pointer_optional(
        &optional(custom("Node")),
        LayoutScope::closed(&defs, CountedAggregates::SHIPPED)
    ));
    assert!(is_nullable_pointer_optional(
        &custom("MaybeNode"),
        LayoutScope::closed(&defs, CountedAggregates::SHIPPED)
    ));
    assert!(is_nullable_pointer_optional(
        &custom_of("Opt", vec![custom("Node")]),
        LayoutScope::closed(&defs, CountedAggregates::SHIPPED)
    ));
    assert!(is_nullable_pointer_optional(
        &optional(custom_of("Id", vec![custom("Node")])),
        LayoutScope::closed(&defs, CountedAggregates::SHIPPED)
    ));
    assert!(!is_nullable_pointer_optional(
        &optional(custom("MaybeNode")),
        LayoutScope::closed(&defs, CountedAggregates::SHIPPED)
    ));
    assert!(!is_nullable_pointer_optional(
        &custom("Node"),
        LayoutScope::closed(&defs, CountedAggregates::SHIPPED)
    ));
}

#[test]
fn test_alias_resolves_to_its_underlying_kind() {
    let table = HashMap::from([("Name".to_string(), alias_to(TypeKind::String))]);
    assert_eq!(
        resolve_alias(&custom("Name"), &table).map(|target| target.kind),
        Some(TypeKind::String)
    );
}

#[test]
fn test_chained_alias_resolves_to_the_final_kind() {
    assert_eq!(
        resolve_alias(&custom("Distance"), &definitions()).map(|target| target.kind),
        Some(TypeKind::Int),
        "the drop path must see through every hop of an alias chain"
    );
}

#[test]
fn test_generic_alias_resolves_at_its_arguments() {
    let defs = definitions();
    assert_eq!(
        resolve_alias(&custom_of("Id", vec![custom("Node")]), &defs).map(|target| target.kind),
        Some(custom("Node"))
    );
    assert_eq!(
        resolve_alias(&custom_of("Opt", vec![custom("Node")]), &defs).map(|target| target.kind),
        Some(optional(custom("Node")))
    );
}

#[test]
fn test_alias_cycle_does_not_resolve() {
    let table = HashMap::from([
        ("A".to_string(), alias_to(custom("B"))),
        ("B".to_string(), alias_to(custom("A"))),
    ]);
    assert_eq!(resolve_alias(&custom("A"), &table), None);
}

#[test]
fn test_non_alias_kinds_do_not_resolve() {
    let defs = definitions();
    assert_eq!(resolve_alias(&custom("Node"), &defs), None);
    assert_eq!(resolve_alias(&TypeKind::String, &defs), None);
}

/// Inside a body that leaves `Node` open as a type parameter, the bare name
/// means the parameter, though the program defines a class of that name: its
/// optional is boxed like every other parameter's.
#[test]
fn test_option_layout_an_open_parameter_shadows_a_type_of_the_same_name() {
    let defs = definitions();
    let open: std::collections::HashSet<String> = ["Node".to_string()].into_iter().collect();
    let in_body = LayoutScope::new(&defs, CountedAggregates::SHIPPED, &open);
    assert!(!payload_is_nullable_pointer(&custom("Node"), in_body));
    assert!(!is_nullable_pointer_optional(
        &optional(custom("Node")),
        in_body
    ));
    assert!(is_nullable_pointer_optional(
        &optional(custom("Node")),
        LayoutScope::closed(&defs, CountedAggregates::SHIPPED)
    ));
}

/// The table of [`definitions`] with `Pair`, a struct of two `int`s: a value
/// held as its bytes.
fn definitions_with_a_held_struct() -> HashMap<String, TypeDefinition> {
    let field = |name: &str| {
        (
            name.to_string(),
            ty(TypeKind::Int),
            MemberVisibility::Public,
        )
    };
    let mut defs = definitions();
    defs.insert(
        "Pair".to_string(),
        TypeDefinition::Struct(StructDefinition {
            fields: vec![field("a"), field("b")],
            generics: None,
            module: String::new(),
        }),
    );
    defs
}

/// Each layer of `kind`, outermost first, with the counts behind them.
fn layer_reprs(kind: &TypeKind) -> (Vec<LayerRepr>, usize, bool) {
    let defs = definitions_with_a_held_struct();
    let layers = OptionalLayers::of(kind, LayoutScope::closed(&defs, CountedAggregates::SHIPPED));
    (layers.reprs(), layers.inline, layers.is_optional())
}

/// An optional's layers, named outermost first. An optional around a scalar
/// or a value held as its bytes — the struct `Pair` — is itself held as its
/// bytes, and an optional around a reference is that reference, null when
/// absent, with any layer outside it boxed.
#[test]
fn test_option_layout_reprs_name_each_layer_outermost_first() {
    use LayerRepr::{Boxed, Inline, NullablePointer};
    let node = custom("Node");
    let pair = custom("Pair");
    let defs = definitions_with_a_held_struct();
    assert!(held_value_layout(
        &pair,
        LayoutScope::closed(&defs, CountedAggregates::SHIPPED)
    )
    .is_some());
    assert_eq!(
        layer_reprs(&optional(TypeKind::Int)),
        (vec![Inline], 1, true)
    );
    assert_eq!(
        layer_reprs(&optional(optional(TypeKind::Int))),
        (vec![Inline, Inline], 2, true)
    );
    assert_eq!(
        layer_reprs(&optional(node.clone())),
        (vec![NullablePointer], 0, true)
    );
    assert_eq!(
        layer_reprs(&optional(optional(node.clone()))),
        (vec![Boxed, NullablePointer], 0, true)
    );
    assert_eq!(
        layer_reprs(&optional(pair.clone())),
        (vec![Inline], 1, true)
    );
    assert_eq!(
        layer_reprs(&custom("MaybeNode")),
        (vec![NullablePointer], 0, true)
    );
    assert_eq!(
        layer_reprs(&optional(custom("MaybeNode"))),
        (vec![Boxed, NullablePointer], 0, true)
    );
}

#[test]
fn test_option_layout_a_type_that_is_not_optional_has_no_layer() {
    for kind in [
        custom("Node"),
        custom("Pair"),
        TypeKind::Int,
        custom("Meters"),
    ] {
        assert_eq!(layer_reprs(&kind), (Vec::new(), 0, false), "{kind:?}");
    }
}

/// A body whose local 1 has type `kind`, reading the program `definitions`.
fn body_holding(kind: TypeKind, definitions: HashMap<String, TypeDefinition>) -> miri::mir::Body {
    use miri::mir::rc::RcClassifier;
    use miri::mir::{Body, ExecutionModel, LocalDecl};
    let mut body = Body::new(0, Span::new(0, 0), ExecutionModel::Cpu);
    body.rc_classifier =
        RcClassifier::new(std::rc::Rc::new(definitions), CountedAggregates::SHIPPED);
    body.new_local(LocalDecl::new(ty(TypeKind::Void), Span::new(0, 0)));
    body.new_local(LocalDecl::new(ty(kind), Span::new(0, 0)));
    body
}

/// What a take `depth` layers into an optional of type `kind` moves out:
/// the value inside that many layers.
fn inside_layers(kind: &TypeKind, depth: usize) -> TypeKind {
    (0..depth).fold(kind.clone(), |kind, _| match kind {
        TypeKind::Option(inner) => inner.kind,
        other => other,
    })
}

/// The hole a take of the payload `depth` layers into a local of type
/// `kind` empties, as the depth of the optional it writes `None` into.
fn taken_hole_depth(kind: TypeKind, depth: usize) -> Option<usize> {
    use miri::mir::{Local, Place, PlaceElem};
    let moved = inside_layers(&kind, depth);
    let body = body_holding(kind, HashMap::new());
    let payload = Place {
        local: Local(1),
        projection: vec![PlaceElem::Field(0); depth],
    };
    let hole = taken_payload_hole(&payload, &moved, &body)?;
    assert_eq!(hole.local, Local(1));
    assert!(hole
        .projection
        .iter()
        .all(|elem| *elem == PlaceElem::Field(0)));
    Some(hole.projection.len())
}

/// The hole a take of `moved`, `depth` optional layers into payload field
/// `field` of an enum local, empties, as the projection below the local.
fn taken_enum_hole(field: usize, depth: usize, moved: TypeKind) -> Option<Vec<usize>> {
    use miri::mir::{Local, Place, PlaceElem};
    let definitions = HashMap::from([("Holder".to_string(), enumeration(Vec::new()))]);
    let body = body_holding(custom("Holder"), definitions);
    let mut projection = vec![PlaceElem::Field(field)];
    projection.extend(vec![PlaceElem::Field(0); depth]);
    let payload = Place {
        local: Local(1),
        projection,
    };
    let hole = taken_payload_hole(&payload, &moved, &body)?;
    assert_eq!(hole.local, Local(1));
    let fields = hole.projection.iter().map(|elem| match elem {
        PlaceElem::Field(index) => Some(*index),
        PlaceElem::Deref | PlaceElem::Index(..) | PlaceElem::VariantField { .. } => None,
    });
    fields.collect()
}

#[test]
fn a_take_out_of_an_enum_payload_empties_the_optional_its_field_holds() {
    let string = TypeKind::String;
    assert_eq!(
        taken_enum_hole(1, 0, optional(string.clone())),
        Some(vec![1])
    );
    assert_eq!(
        taken_enum_hole(2, 0, optional(string.clone())),
        Some(vec![2])
    );
    let nested = optional(optional(string));
    assert_eq!(taken_enum_hole(1, 0, nested), Some(vec![1]));
}

#[test]
fn an_enum_payload_with_no_empty_state_is_no_take() {
    assert_eq!(taken_enum_hole(1, 0, TypeKind::Int), None);
    assert_eq!(taken_enum_hole(0, 0, optional(TypeKind::String)), None);
    assert_eq!(taken_enum_hole(1, 0, optional(TypeKind::Int)), None);
}

/// A field held as one counted pointer has no empty state of its own, but
/// the enum is released right after the take, so the hole is the field
/// itself, left null for that release to skip.
#[test]
fn an_enum_payload_held_as_one_counted_pointer_leaves_a_null_hole() {
    assert_eq!(taken_enum_hole(1, 0, TypeKind::String), Some(vec![1]));
    assert_eq!(taken_enum_hole(2, 0, TypeKind::String), Some(vec![2]));
}

#[test]
fn a_place_past_an_enum_field_is_no_take() {
    let string = TypeKind::String;
    assert_eq!(taken_enum_hole(1, 1, string.clone()), None);
    assert_eq!(taken_enum_hole(1, 2, string), None);
}

#[test]
fn a_take_out_of_a_box_empties_the_innermost_optional_it_crosses() {
    let nested = optional(optional(TypeKind::String));
    assert_eq!(taken_hole_depth(nested.clone(), 2), Some(1));
    assert_eq!(taken_hole_depth(nested, 1), Some(1));
    let twice_boxed = optional(optional(optional(TypeKind::String)));
    assert_eq!(taken_hole_depth(twice_boxed.clone(), 3), Some(2));
    assert_eq!(taken_hole_depth(twice_boxed.clone(), 2), Some(2));
    assert_eq!(taken_hole_depth(twice_boxed, 1), Some(1));
}

#[test]
fn a_payload_crossing_no_box_or_held_as_bytes_is_no_take() {
    assert_eq!(taken_hole_depth(optional(TypeKind::String), 1), None);
    assert_eq!(taken_hole_depth(optional(optional(TypeKind::Int)), 2), None);
    assert_eq!(
        taken_hole_depth(optional(optional(TypeKind::String)), 0),
        None
    );
    assert_eq!(
        taken_hole_depth(optional(optional(TypeKind::String)), 3),
        None
    );
    assert_eq!(taken_hole_depth(TypeKind::String, 1), None);
}
