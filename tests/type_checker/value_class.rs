// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The value-class authority, judged over types the type checker builds from
//! real source: each case declares its types and spells the type asked about
//! as a parameter of `probe`.

use crate::type_checker::utils::type_checker_result;
use miri::ast::expression::ExpressionKind;
use miri::ast::factory::make_type;
use miri::ast::type_arguments::type_argument;
use miri::ast::types::{
    Type, TypeKind, ATOMIC_TYPE_NAME, VEC2_TYPE_NAME, VEC3_TYPE_NAME, VEC4_TYPE_NAME,
};
use miri::ast::StatementKind;
use miri::type_checker::context::TypeDefinition;
use miri::type_checker::value_class::{
    class_reads_open_parameter, holding, slot_release, value_class, CountedAggregates, FieldRepr,
    Holding, LayoutScope, LayoutShape, ScalarKind, SlotRelease, ValueClass, ValueField,
    ValueLayout, WordRole,
};
use std::collections::{HashMap, HashSet};

/// The program's type table and the declared type of every `probe` parameter.
struct Probe {
    definitions: HashMap<String, TypeDefinition>,
    parameters: HashMap<String, Type>,
}

impl Probe {
    fn of(source: &str) -> Self {
        let result = type_checker_result(source);
        let parameters = result
            .ast
            .body
            .iter()
            .find_map(|statement| match &statement.node {
                StatementKind::FunctionDeclaration(function) if function.name == "probe" => Some(
                    function
                        .params
                        .iter()
                        .map(|param| (param.name.clone(), declared_type(&param.typ.node))),
                ),
                _ => None,
            })
            .expect("source declares `probe`")
            .collect();
        Self {
            definitions: result.type_checker.type_definitions().clone(),
            parameters,
        }
    }

    /// The class of `parameter` in a program holding a counted aggregate as
    /// its own bytes.
    fn inline_class_of(&self, parameter: &str) -> ValueClass {
        let kind = &self.parameters[parameter].kind;
        let scope = LayoutScope::closed(&self.definitions, CountedAggregates::Inline);
        value_class(kind, scope)
    }

    fn class_of(&self, parameter: &str) -> ValueClass {
        self.class_in(parameter, &HashSet::new())
    }

    fn class_in(&self, parameter: &str, open: &HashSet<String>) -> ValueClass {
        let ty = &self.parameters[parameter];
        value_class(
            &ty.kind,
            LayoutScope::new(&self.definitions, CountedAggregates::SHIPPED, open),
        )
    }

    fn layout_of(&self, parameter: &str) -> ValueLayout {
        match self.class_of(parameter) {
            ValueClass::Bitwise(layout) => layout,
            other => panic!("`{parameter}` should be a bitwise value, got {other:?}"),
        }
    }
}

fn declared_type(node: &ExpressionKind) -> Type {
    match node {
        ExpressionKind::Type(ty, false) => (**ty).clone(),
        ExpressionKind::Type(ty, true) => Type::new(TypeKind::Option(ty.clone()), ty.span),
        other => panic!("parameter type is not a type: {other:?}"),
    }
}

fn scalar_at(offset: u32, kind: ScalarKind) -> ValueField {
    ValueField {
        offset,
        repr: FieldRepr::Scalar(kind),
    }
}

const INT: ScalarKind = ScalarKind::Signed(8);
const FLOAT: ScalarKind = ScalarKind::Float(8);

const DECLARATIONS: &str = "
struct P
    x int
    y float

struct Pair<A, B>
    first A
    second B

struct Point3
    x float
    y float
    z float

struct Sphere
    center Point3
    radius float

struct Op
    run fn(x int) int

type Meters is float

type MaybeInt is int?

struct Mixed
    small i8
    whole int
    single f32

class Node
    var value int

struct Nine
    a int
    b int
    c int
    d int
    e int
    f int
    g int
    h int
    i int

struct NineF
    a float
    b float
    c float
    d float
    e float
    f float
    g float
    h float
    i float

struct Both
    ints Nine
    floats NineF

struct V
    x int

struct Holder
    v V
";

fn probe() -> Probe {
    Probe::of(&format!(
        "{DECLARATIONS}
fn probe(p P, pair Pair<int, float>, named Pair<String, int>, sphere Sphere, ints (int, int), mixed_tuple (int, String), op Op, meters Meters, mixed Mixed, maybe int?, node Node?, nine Nine, both Both, v V, holder Holder, twice MaybeInt?, maybe_p P?)
    return

fn main()
    probe(P(1, 2.0), Pair(1, 2.0), Pair(\"a\", 1), Sphere(Point3(0.0, 0.0, 0.0), 1.0), (1, 2), (1, \"a\"), Op(fn(x int) int: x), 1.0, Mixed(1, 2, 3.0), None, None, Nine(1, 2, 3, 4, 5, 6, 7, 8, 9), Both(Nine(1, 2, 3, 4, 5, 6, 7, 8, 9), NineF(1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0)), V(1), Holder(V(1)), None, None)
"
    ))
}

#[test]
fn value_class_scalar_struct_is_bitwise_16() {
    let layout = probe().layout_of("p");
    assert_eq!(
        layout,
        ValueLayout {
            size: 16,
            align: 8,
            shape: LayoutShape::Record,
            fields: vec![scalar_at(0, INT), scalar_at(8, FLOAT)],
        }
    );
}

#[test]
fn value_class_generic_struct_is_decided_at_its_arguments() {
    let layout = probe().layout_of("pair");
    assert_eq!(layout.size, 16);
    assert_eq!(layout.fields, vec![scalar_at(0, INT), scalar_at(8, FLOAT)]);
}

#[test]
fn value_class_generic_struct_with_managed_argument_is_managed() {
    assert_eq!(probe().class_of("named"), ValueClass::Managed);
}

#[test]
fn value_class_generic_struct_over_open_parameters_is_managed() {
    let probe = Probe::of(&format!(
        "{DECLARATIONS}
fn probe<T, U>(open Pair<T, U>, bare T)
    return
"
    ));
    let open: HashSet<String> = ["T", "U"].map(String::from).into();
    assert_eq!(probe.class_in("open", &open), ValueClass::Managed);
    assert_eq!(
        probe.class_in("bare", &open),
        ValueClass::Word(WordRole::Parameter)
    );
}

/// A class is decided by an open parameter exactly where its verdict reads
/// one: the parameter itself, an optional of it, a struct holding it; never
/// a collection of it or a struct a counted field already decides.
#[test]
fn class_reads_open_parameter_only_where_the_verdict_reads_one() {
    let probe = Probe::of(&format!(
        "{DECLARATIONS}
fn probe<T>(bare T, maybe T?, open Pair<T, int>, counted Pair<String, T>, list [T], fixed Pair<int, int>)
    return
"
    ));
    let open: HashSet<String> = ["T"].map(String::from).into();
    let reads = |parameter: &str| {
        let ty = &probe.parameters[parameter];
        class_reads_open_parameter(
            &ty.kind,
            LayoutScope::new(&probe.definitions, CountedAggregates::SHIPPED, &open),
        )
    };
    for parameter in ["bare", "maybe", "open"] {
        assert!(reads(parameter), "{parameter}");
    }
    for parameter in ["counted", "list", "fixed"] {
        assert!(!reads(parameter), "{parameter}");
    }
}

#[test]
fn value_class_nested_struct_is_inline_at_its_offset() {
    let layout = probe().layout_of("sphere");
    assert_eq!(layout.size, 32);
    let center = ValueLayout {
        size: 24,
        align: 8,
        shape: LayoutShape::Record,
        fields: vec![
            scalar_at(0, FLOAT),
            scalar_at(8, FLOAT),
            scalar_at(16, FLOAT),
        ],
    };
    assert_eq!(
        layout.fields,
        vec![
            ValueField {
                offset: 0,
                repr: FieldRepr::Value(center),
            },
            scalar_at(24, FLOAT),
        ]
    );
}

#[test]
fn value_class_scalar_tuple_is_bitwise_16() {
    let layout = probe().layout_of("ints");
    assert_eq!(layout.size, 16);
    assert_eq!(layout.fields, vec![scalar_at(0, INT), scalar_at(8, INT)]);
}

#[test]
fn value_class_tuple_with_string_is_managed() {
    assert_eq!(probe().class_of("mixed_tuple"), ValueClass::Managed);
}

#[test]
fn value_class_struct_with_function_field_is_managed() {
    assert_eq!(probe().class_of("op"), ValueClass::Managed);
}

#[test]
fn value_class_scalar_alias_is_scalar() {
    assert_eq!(probe().class_of("meters"), ValueClass::Scalar(FLOAT));
}

#[test]
fn value_class_fields_are_naturally_aligned() {
    let layout = probe().layout_of("mixed");
    assert_eq!(
        layout,
        ValueLayout {
            size: 24,
            align: 8,
            shape: LayoutShape::Record,
            fields: vec![
                scalar_at(0, ScalarKind::Signed(1)),
                scalar_at(8, INT),
                scalar_at(16, ScalarKind::Float(4)),
            ],
        }
    );
}

#[test]
fn value_class_optional_scalar_is_tag_then_payload() {
    let layout = probe().layout_of("maybe");
    assert_eq!(
        layout,
        ValueLayout {
            size: 16,
            align: 8,
            shape: LayoutShape::Optional,
            fields: vec![
                ValueField {
                    offset: 0,
                    repr: FieldRepr::OptionTag,
                },
                scalar_at(8, INT),
            ],
        }
    );
}

#[test]
fn value_class_nested_optional_scalar_carries_two_tags() {
    let layout = probe().layout_of("twice");
    assert_eq!(layout.size, 24);
    let inner = probe().layout_of("maybe");
    assert_eq!(
        layout.fields,
        vec![
            ValueField {
                offset: 0,
                repr: FieldRepr::OptionTag,
            },
            ValueField {
                offset: 8,
                repr: FieldRepr::Value(inner),
            },
        ]
    );
}

#[test]
fn value_class_optional_struct_is_bitwise() {
    let layout = probe().layout_of("maybe_p");
    assert_eq!(layout.size, 24);
    assert_eq!(layout.fields[1].offset, 8);
}

#[test]
fn value_class_optional_class_is_a_nullable_pointer_word() {
    assert_eq!(
        probe().class_of("node"),
        ValueClass::Word(WordRole::NullablePointer)
    );
}

#[test]
fn value_class_struct_over_the_size_limit_is_managed() {
    let probe = probe();
    assert_eq!(probe.layout_of("nine").size, 72);
    assert_eq!(probe.class_of("both"), ValueClass::Managed);
}

#[test]
fn value_class_bare_name_open_in_the_body_is_the_parameter() {
    let probe = probe();
    let open: HashSet<String> = ["V"].map(String::from).into();
    assert_eq!(
        probe.class_in("v", &open),
        ValueClass::Word(WordRole::Parameter)
    );
    assert_eq!(probe.layout_of("v").size, 8);
}

#[test]
fn value_class_field_named_like_an_open_parameter_is_the_program_type() {
    let probe = probe();
    let open: HashSet<String> = ["V"].map(String::from).into();
    match probe.class_in("holder", &open) {
        ValueClass::Bitwise(layout) => assert_eq!(layout.size, 8),
        other => panic!("`Holder` should be a bitwise value, got {other:?}"),
    }
}

#[test]
fn value_class_unit_tuple_is_an_empty_value() {
    let definitions = HashMap::new();
    let class = value_class(
        &TypeKind::Tuple(Vec::new()),
        LayoutScope::closed(&definitions, CountedAggregates::SHIPPED),
    );
    assert_eq!(
        class,
        ValueClass::Bitwise(ValueLayout {
            size: 0,
            align: 1,
            shape: LayoutShape::Record,
            fields: Vec::new(),
        })
    );
}

#[test]
fn value_class_self_referential_struct_terminates_as_managed() {
    let probe = Probe::of(
        "
struct Link
    value int
    next Link?

fn probe(link Link)
    return
",
    );
    assert_eq!(probe.class_of("link"), ValueClass::Managed);
}

fn written_with_component(name: &str, component: TypeKind) -> TypeKind {
    TypeKind::Custom(
        name.to_string(),
        Some(vec![type_argument(make_type(component))]),
    )
}

/// A vector of `dim` components of `component`, each `bytes` wide, at the
/// size and alignment WGSL gives it: `vec2` aligned to two components, `vec3`
/// and `vec4` to four, a `vec3` three components long.
#[test]
fn value_class_vector_is_held_as_its_components_at_the_wgsl_size_and_alignment() {
    let definitions = HashMap::new();
    let cases = [
        (VEC2_TYPE_NAME, TypeKind::F32, ScalarKind::Float(4), 8, 8),
        (VEC3_TYPE_NAME, TypeKind::F32, ScalarKind::Float(4), 12, 16),
        (VEC4_TYPE_NAME, TypeKind::F32, ScalarKind::Float(4), 16, 16),
        (VEC2_TYPE_NAME, TypeKind::I32, ScalarKind::Signed(4), 8, 8),
        (
            VEC3_TYPE_NAME,
            TypeKind::U32,
            ScalarKind::Unsigned(4),
            12,
            16,
        ),
        (VEC2_TYPE_NAME, TypeKind::F64, ScalarKind::Float(8), 16, 16),
        (VEC3_TYPE_NAME, TypeKind::F64, ScalarKind::Float(8), 24, 32),
        (VEC4_TYPE_NAME, TypeKind::Int, ScalarKind::Signed(8), 32, 32),
    ];
    for (name, component, scalar, size, align) in cases {
        let vector = written_with_component(name, component);
        let bytes = scalar.size();
        let fields = (0..size / bytes)
            .map(|index| scalar_at(index * bytes, scalar))
            .collect();
        assert_eq!(
            value_class(
                &vector,
                LayoutScope::closed(&definitions, CountedAggregates::SHIPPED)
            ),
            ValueClass::Bitwise(ValueLayout {
                size,
                align,
                shape: LayoutShape::Record,
                fields,
            }),
            "`{vector}`"
        );
    }
}

/// A collection spaces vectors by their size rounded up to their alignment:
/// a `Vec3<f32>` takes twelve bytes and strides by sixteen.
#[test]
fn value_layout_stride_rounds_a_vector_up_to_its_alignment() {
    let definitions = HashMap::new();
    let stride_of = |name: &str, component: TypeKind| {
        let vector = written_with_component(name, component);
        match value_class(
            &vector,
            LayoutScope::closed(&definitions, CountedAggregates::SHIPPED),
        ) {
            ValueClass::Bitwise(layout) => layout.stride(),
            other => panic!("`{vector}` should be bitwise, got {other:?}"),
        }
    };
    assert_eq!(stride_of(VEC2_TYPE_NAME, TypeKind::F32), 8);
    assert_eq!(stride_of(VEC3_TYPE_NAME, TypeKind::F32), 16);
    assert_eq!(stride_of(VEC4_TYPE_NAME, TypeKind::F32), 16);
    assert_eq!(stride_of(VEC3_TYPE_NAME, TypeKind::F64), 32);
}

const VECTOR_MEMBERS: &str = "
use system.gpu.vector

struct After
    v Vec3<f32>
    w f32

struct Before
    w f32
    v Vec3<f32>

enum Shape
    Point(Vec3<f32>)
    Scaled(Vec3<f32>, f32)

fn probe(after After, before Before, maybe Vec3<f32>?, pair (Vec3<f32>, Vec3<f32>), shape Shape)
    return
";

/// A scalar after a `Vec3<f32>` fills the vector's fourth slot, as WGSL
/// places a struct member; one before it pushes it to the next sixteen.
#[test]
fn value_class_vector_members_are_placed_at_the_vector_alignment() {
    let probe = Probe::of(VECTOR_MEMBERS);
    let after = probe.layout_of("after");
    assert_eq!((after.size, after.align), (16, 16));
    assert_eq!(after.fields[1], scalar_at(12, ScalarKind::Float(4)));
    let before = probe.layout_of("before");
    assert_eq!((before.size, before.align), (32, 16));
    assert_eq!(before.fields[1].offset, 16);
}

/// An optional, a tuple and an enum around vectors are held as their bytes.
#[test]
fn value_class_vector_inside_an_optional_tuple_or_enum_is_bitwise() {
    let probe = Probe::of(VECTOR_MEMBERS);
    let maybe = probe.layout_of("maybe");
    assert_eq!((maybe.size, maybe.align), (32, 16));
    assert_eq!(maybe.fields[1].offset, 16);
    let pair = probe.layout_of("pair");
    assert_eq!((pair.size, pair.align), (32, 16));
    assert_eq!(pair.fields[1].offset, 16);
    let shape = probe.layout_of("shape");
    assert_eq!(shape.align, 16);
    assert_eq!(shape.fields[1].offset, 16);
}

/// A vector whose component is a type parameter left open has no bytes to
/// lay out, and is held as a counted struct like any generic struct is.
#[test]
fn value_class_vector_of_an_open_parameter_is_not_held_as_bytes() {
    let probe = Probe::of(
        "
use system.gpu.vector

fn probe<T>(v Vec2<T>)
    return
",
    );
    let open = HashSet::from(["T".to_string()]);
    assert_eq!(probe.class_in("v", &open), ValueClass::Managed);
}

#[test]
fn value_class_atomic_is_held_as_its_component() {
    let definitions = HashMap::new();
    let atomic = written_with_component(ATOMIC_TYPE_NAME, TypeKind::U32);
    assert_eq!(
        value_class(
            &atomic,
            LayoutScope::closed(&definitions, CountedAggregates::SHIPPED)
        ),
        ValueClass::Scalar(ScalarKind::Unsigned(4))
    );
}

#[test]
fn value_class_program_struct_named_like_a_vector_is_an_ordinary_struct() {
    let probe = Probe::of(
        "
struct Vec3
    x float
    y float
    z float

fn probe(v Vec3)
    return
",
    );
    assert_eq!(probe.layout_of("v").size, 24);
}

/// Sixteen `i64` fields fill the 128 bytes a value may take; one byte more,
/// padded to the next eight, is past the limit and stays a counted struct.
#[test]
fn held_value_layout_holds_a_struct_up_to_the_size_limit() {
    use miri::type_checker::value_class::held_value_layout;
    let fields: String = (0..16).map(|i| format!("    f{i} i64\n")).collect();
    let probe = Probe::of(&format!(
        "struct Fits\n{fields}\nstruct Over\n{fields}    extra i8\n\nfn probe(fits Fits, over Over)\n    return\n"
    ));
    let held = |parameter: &str| {
        let ty = &probe.parameters[parameter];
        held_value_layout(
            &ty.kind,
            LayoutScope::closed(&probe.definitions, CountedAggregates::SHIPPED),
        )
    };
    assert_eq!(held("fits").map(|layout| layout.size), Some(128));
    assert_eq!(held("over"), None);
}

const ENUMS: &str = "
struct P
    x int
    y float

enum Dir
    North
    East
    South
    West

enum Shape
    Circle(float)
    Rect(float, float)

enum Token
    Num(int)
    Real(float)
    Pair(i8, P)

enum Named
    Text(String)
    Empty

enum Handle
    Open(int)

    fn drop()
        return

enum Boxed<T>
    Full(T)
    Hollow

enum Wide
    A(int, int, int, int, int, int, int, int, int, int, int, int, int, int, int, int)
";

fn enum_probe() -> Probe {
    Probe::of(&format!(
        "{ENUMS}
fn probe(dir Dir, shape Shape, token Token, named Named, handle Handle, boxed Boxed<int>, boxed_p Boxed<P>, wide Wide, maybe Shape?, p P)
    return
"
    ))
}

fn overlay_at(offset: u32, members: Vec<FieldRepr>) -> ValueField {
    ValueField {
        offset,
        repr: FieldRepr::Overlay(members),
    }
}

#[test]
fn value_class_payload_free_enum_is_its_tag() {
    assert_eq!(
        enum_probe().layout_of("dir"),
        ValueLayout {
            size: 8,
            align: 8,
            shape: LayoutShape::Enum {
                variants: vec![vec![]; 4],
            },
            fields: vec![scalar_at(0, INT)],
        }
    );
}

#[test]
fn value_class_enum_of_floats_is_its_tag_then_a_column_per_position() {
    assert_eq!(
        enum_probe().layout_of("shape"),
        ValueLayout {
            size: 24,
            align: 8,
            shape: LayoutShape::Enum {
                variants: vec![vec![0], vec![0, 0]],
            },
            fields: vec![
                scalar_at(0, INT),
                overlay_at(8, vec![FieldRepr::Scalar(FLOAT)]),
                overlay_at(16, vec![FieldRepr::Scalar(FLOAT)]),
            ],
        }
    );
}

/// A column holds whatever each variant stores at its position, once each in
/// variant order, and is as wide as the widest of them and never narrower than a word.
#[test]
fn value_class_enum_column_overlays_every_variant_at_its_position() {
    let probe = enum_probe();
    let p_members = vec![FieldRepr::Value(probe.layout_of("p"))];
    let layout = probe.layout_of("token");
    assert_eq!(layout.size, 32);
    // `Num` stores member 0 of the first column, `Pair` member 1 of it and
    // the only member of the second, `Real` member 2 of the first.
    assert_eq!(
        layout.shape,
        LayoutShape::Enum {
            variants: vec![vec![0], vec![1, 0], vec![2]],
        }
    );
    assert_eq!(
        layout.fields,
        vec![
            scalar_at(0, INT),
            overlay_at(
                8,
                vec![
                    FieldRepr::Scalar(INT),
                    FieldRepr::Scalar(ScalarKind::Signed(1)),
                    FieldRepr::Scalar(FLOAT),
                ]
            ),
            overlay_at(16, p_members),
        ]
    );
}

#[test]
fn value_class_enum_with_a_managed_payload_is_managed() {
    assert_eq!(enum_probe().class_of("named"), ValueClass::Managed);
}

/// A value held as its bytes has no identity, so the hook could run for
/// every copy or for none: an enum declaring one stays a counted allocation.
#[test]
fn value_class_enum_with_a_drop_hook_is_managed() {
    assert_eq!(enum_probe().class_of("handle"), ValueClass::Managed);
}

/// A generic enum's methods are lowered as bodies its instantiations share,
/// which hand its values over counted: every instantiation stays counted, so
/// no value meets two representations.
#[test]
fn value_class_generic_enum_stays_managed_at_every_argument() {
    let probe = enum_probe();
    assert_eq!(probe.class_of("boxed"), ValueClass::Managed);
    assert_eq!(probe.class_of("boxed_p"), ValueClass::Managed);
}

#[test]
fn value_class_enum_over_the_size_limit_is_managed() {
    assert_eq!(enum_probe().class_of("wide"), ValueClass::Managed);
}

#[test]
fn value_class_optional_enum_is_tag_then_the_enum() {
    let probe = enum_probe();
    let layout = probe.layout_of("maybe");
    assert_eq!(layout.shape, LayoutShape::Optional);
    assert!(layout.is_optional());
    assert_eq!(layout.size, 32);
    assert_eq!(
        layout.projected_field(0).map(|field| field.repr.clone()),
        Some(FieldRepr::Value(probe.layout_of("shape")))
    );
}

/// The tag is member 0 and payload position `k` member `k + 1`, the numbers
/// a match reads them by.
#[test]
fn value_class_enum_members_are_numbered_tag_first() {
    let layout = enum_probe().layout_of("shape");
    assert!(!layout.is_optional());
    assert_eq!(layout.projected_field(0), Some(&scalar_at(0, INT)));
    assert_eq!(
        layout.projected_field(2).map(|field| field.offset),
        Some(16)
    );
    assert_eq!(layout.projected_field(3), None);
}

/// Only a payload-free enum is its bytes: a column's bytes past the variant
/// that wrote it are no part of the value.
#[test]
fn value_class_only_a_payload_free_enum_compares_by_bytes() {
    let probe = enum_probe();
    assert!(probe.layout_of("dir").is_compared_by_bytes());
    assert!(!probe.layout_of("token").is_compared_by_bytes());
    assert!(!probe.layout_of("shape").is_compared_by_bytes());
}

const OWN_EQUALS: &str = "
enum Cell
    Null
    Num(int)

    fn equals(other Self) bool
        return false

struct Row
    c Cell

enum Holder
    Has(Cell)
    Bare(int)
";

/// An enum writing its own `equals` decides alone what equal means, which a
/// comparison of its bytes would bypass: it stays counted, and so does the
/// struct, the tuple and the enum holding it, whose derived `==` reaches that
/// `equals`.
#[test]
fn value_class_enum_with_its_own_equals_is_managed() {
    let probe = Probe::of(&format!(
        "{OWN_EQUALS}
fn probe(cell Cell, row Row, pair (Cell, int), holder Holder)
    return
"
    ));
    assert_eq!(probe.class_of("cell"), ValueClass::Managed);
    assert_eq!(probe.class_of("row"), ValueClass::Managed);
    assert_eq!(probe.class_of("pair"), ValueClass::Managed);
    assert_eq!(probe.class_of("holder"), ValueClass::Managed);
}

/// An enum's tag word and its payload columns, each at least a word, fill
/// the bytes a value may take with one `int` column per word left beside the
/// tag; a payload position more, even of one byte, is a word past the limit
/// and stays a counted enum.
#[test]
fn held_value_layout_holds_an_enum_up_to_the_size_limit() {
    use miri::ast::types::AUTO_COPY_MAX_SIZE;
    use miri::type_checker::value_class::held_value_layout;
    let columns = (AUTO_COPY_MAX_SIZE - 8) / 8;
    let ints = vec!["int"; columns].join(", ");
    let probe = Probe::of(&format!(
        "enum Fits\n    Full({ints})\n    Bare\n\nenum Over\n    Full({ints}, i8)\n    Bare\n\nfn probe(fits Fits, over Over)\n    return\n"
    ));
    let held = |parameter: &str| {
        let ty = &probe.parameters[parameter];
        held_value_layout(
            &ty.kind,
            LayoutScope::closed(&probe.definitions, CountedAggregates::SHIPPED),
        )
    };
    assert_eq!(
        held("fits").map(|layout| layout.size as usize),
        Some(AUTO_COPY_MAX_SIZE)
    );
    assert_eq!(held("over"), None);
}

const NESTED_IDENTITY: &str = "
enum Handle
    Open(int)

    fn drop()
        return

enum Holder
    Has(Handle)
    Nothing

enum Tree
    Leaf(int)
    Node(Tree, Tree)

enum Ping
    Stop(int)
    Next(Pong)

enum Pong
    Back(Ping)
    End
";

/// An enum carrying one whose drop hook keeps it counted is counted too: its
/// payload is a reference, never bytes. An enum reaching itself, directly or
/// through another, is counted, and deciding so ends.
#[test]
fn value_class_enum_holding_a_counted_enum_or_itself_is_managed() {
    let probe = Probe::of(&format!(
        "{NESTED_IDENTITY}
fn probe(holder Holder, tree Tree, ping Ping, pong Pong)
    return
"
    ));
    for parameter in ["holder", "tree", "ping", "pong"] {
        assert_eq!(
            probe.class_of(parameter),
            ValueClass::Managed,
            "{parameter}"
        );
    }
}

/// A built-in collection named without arguments, as the receiver of its own
/// shared generic body is, is still the collection: a counted allocation.
#[test]
fn value_class_bare_collection_name_is_counted() {
    let probe = probe();
    for name in ["List", "Set", "Map", "Array"] {
        let bare = TypeKind::Custom(name.to_string(), None);
        assert_eq!(
            value_class(
                &bare,
                LayoutScope::new(
                    &probe.definitions,
                    CountedAggregates::SHIPPED,
                    &HashSet::new()
                )
            ),
            ValueClass::Managed,
            "a bare `{name}`"
        );
    }
}

const HOLDINGS: &str = "
struct P
    x int
    y int

struct Record
    name String
    count int

enum Token
    Word(String, int)
    Space

enum Flag
    On(int)
    Off

class Account
    var balance int

struct Big
    f0 i64
    f1 i64
    f2 i64
    f3 i64
    f4 i64
    f5 i64
    f6 i64
    f7 i64
    f8 i64
    f9 i64
    f10 i64
    f11 i64
    f12 i64
    f13 i64
    f14 i64
    f15 i64
    f16 i64

struct Node
    value int
    left Node?

struct Pair<A, B>
    first A
    second B

fn probe(count int, words [String], p P, record Record, ints (int, int), named (String, int), token Token, flag Flag, account Account, big Big, node Node, pair Pair<int, int>, named_pair Pair<String, int>, maybe_p P?, maybe_record Record?, maybe_ints (int, int)?, maybe_named (String, int)?, maybe_token Token?, maybe_flag Flag?, maybe_account Account?, maybe_big Big?, maybe_node Node?)
    return

fn main()
    return
";

/// What the holding of a type is, without its layout.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Held {
    Nothing,
    Open,
    Block,
    Bitwise,
    Inline,
}

fn held_as(holding: &Holding) -> Held {
    match holding {
        Holding::Nothing => Held::Nothing,
        Holding::Open => Held::Open,
        Holding::Block => Held::Block,
        Holding::Bitwise(_) => Held::Bitwise,
        Holding::Inline(_) => Held::Inline,
    }
}

/// Every representative type has the holding the value-class authority
/// gives it, as every program is compiled today and in a program holding a
/// counted aggregate as its own bytes: a scalar holds nothing; a value of
/// scalars under the size bound, and an optional of one, is bitwise; a
/// string, a collection, a class, an enum with a counted payload, an
/// aggregate over the bound, a recursive struct, and an optional of any of
/// them, is a counted block; and a generic struct is decided at its
/// arguments. The two differ only in an aggregate with a counted member.
#[test]
fn holding_of_each_representative_type() {
    let probe = Probe::of(HOLDINGS);
    let expected = [
        ("count", Held::Nothing, Held::Nothing),
        ("words", Held::Block, Held::Block),
        ("p", Held::Bitwise, Held::Bitwise),
        ("record", Held::Block, Held::Inline),
        ("ints", Held::Bitwise, Held::Bitwise),
        ("named", Held::Block, Held::Inline),
        ("token", Held::Block, Held::Block),
        ("flag", Held::Bitwise, Held::Bitwise),
        ("account", Held::Block, Held::Block),
        ("big", Held::Block, Held::Block),
        ("node", Held::Block, Held::Block),
        ("pair", Held::Bitwise, Held::Bitwise),
        ("named_pair", Held::Block, Held::Inline),
        ("maybe_p", Held::Bitwise, Held::Bitwise),
        ("maybe_record", Held::Block, Held::Inline),
        ("maybe_ints", Held::Bitwise, Held::Bitwise),
        ("maybe_named", Held::Block, Held::Inline),
        ("maybe_token", Held::Block, Held::Block),
        ("maybe_flag", Held::Bitwise, Held::Bitwise),
        ("maybe_account", Held::Block, Held::Block),
        ("maybe_big", Held::Block, Held::Block),
        ("maybe_node", Held::Block, Held::Block),
    ];
    assert_eq!(expected.len(), probe.parameters.len());
    let held = |parameter: &str, aggregates| {
        let scope = LayoutScope::closed(&probe.definitions, aggregates);
        held_as(&holding(&probe.parameters[parameter].kind, scope))
    };
    let wrong: Vec<String> = expected
        .iter()
        .filter_map(|(parameter, shipped, inline)| {
            let got = (
                held(parameter, CountedAggregates::SHIPPED),
                held(parameter, CountedAggregates::Inline),
            );
            (got != (*shipped, *inline))
                .then(|| format!("`{parameter}`: {got:?}, expected {:?}", (shipped, inline)))
        })
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A holding as bytes carries the layout the value class lays the value out
/// in, so the two answers never differ.
#[test]
fn a_bitwise_holding_carries_its_value_layout() {
    let probe = Probe::of(HOLDINGS);
    let scope = LayoutScope::closed(&probe.definitions, CountedAggregates::SHIPPED);
    for parameter in ["p", "ints", "flag", "pair", "maybe_p", "maybe_flag"] {
        let Holding::Bitwise(layout) = holding(&probe.parameters[parameter].kind, scope) else {
            panic!("`{parameter}` should be bitwise");
        };
        assert_eq!(layout, probe.layout_of(parameter), "`{parameter}`");
    }
}

/// A type parameter left open, and the kinds no value of which a body
/// counts, are open: neither counted nor known to hold no reference.
#[test]
fn an_open_parameter_and_a_never_counted_kind_are_open() {
    let probe = Probe::of("fn probe<T>(bare T)\n    return\n\nfn main()\n    return\n");
    let open = HashSet::from(["T".to_string()]);
    let bare = &probe.parameters["bare"].kind;
    for aggregates in [CountedAggregates::Blocks, CountedAggregates::Inline] {
        let scope = LayoutScope::new(&probe.definitions, aggregates, &open);
        let open_holding = holding(bare, scope);
        assert_eq!(open_holding, Holding::Open);
        assert!(!open_holding.holds_counted());
        assert!(!open_holding.is_block());
        assert!(!open_holding.holds_no_reference());
        let closed = LayoutScope::closed(&probe.definitions, aggregates);
        assert_eq!(holding(&TypeKind::Void, closed), Holding::Open);
    }
}

/// A slot releases one word exactly when the value it holds is a counted
/// block, its members when the value holds its references among its bytes,
/// and nothing otherwise; a value holding no reference is never counted.
#[test]
fn a_slot_releases_what_its_value_holds() {
    let probe = Probe::of(HOLDINGS);
    let mut members = 0;
    for aggregates in [CountedAggregates::Blocks, CountedAggregates::Inline] {
        let scope = LayoutScope::closed(&probe.definitions, aggregates);
        for (parameter, ty) in &probe.parameters {
            let held = holding(&ty.kind, scope);
            let want = match (held.is_block(), held.holds_counted()) {
                (true, true) => SlotRelease::Word,
                (false, true) => SlotRelease::Members,
                (false, false) => SlotRelease::Nothing,
                (true, false) => panic!("`{parameter}`: a block that is not counted"),
            };
            let release = slot_release(&ty.kind, scope);
            assert_eq!(release, want, "`{parameter}`: {held:?}");
            assert!(
                !(held.holds_counted() && held.holds_no_reference()),
                "`{parameter}`: {held:?}"
            );
            members += usize::from(release == SlotRelease::Members);
        }
    }
    assert_eq!(members, 5, "only the five counted aggregates, held inline");
}

/// Aggregates with counted members, held as their own bytes.
const COUNTED_AGGREGATES: &str = "
struct Record
    name String
    count int

struct Labelled
    small u8
    label String?
    inner Record

struct Node
    value int
    left Node?

struct Wrapper
    root Node?
    name String

struct Ping
    pong Pong?
    name String

struct Pong
    ping Ping?

struct Cell<T>
    value T

struct Looped
    cell Cell<Looped?>

fn probe(record Record, labelled Labelled, maybe Record?, twice (String?, int), nested Cell<Cell<String>>, node Node, wrapper Wrapper, ping Ping, pong Pong, looped Looped, holds_ping Cell<Ping>)
    return

fn main()
    return
";

fn inline_layout(probe: &Probe, parameter: &str) -> ValueLayout {
    match probe.inline_class_of(parameter) {
        ValueClass::Inline(layout) => layout,
        other => panic!("`{parameter}` should be inline, got {other:?}"),
    }
}

fn counted_at(offset: u32) -> ValueField {
    ValueField {
        offset,
        repr: FieldRepr::Counted,
    }
}

/// A struct with a counted member is its members in order, the counted one a
/// word of its own; an optional of a counted value is that word, null when
/// absent, and a nested aggregate is laid out at its offset.
#[test]
fn an_inline_aggregate_holds_each_counted_member_as_a_word() {
    let probe = Probe::of(COUNTED_AGGREGATES);
    let int = ScalarKind::Signed(8);
    let record = inline_layout(&probe, "record");
    assert_eq!((record.size, record.align), (16, 8));
    assert_eq!(record.fields, vec![counted_at(0), scalar_at(8, int)]);

    let labelled = inline_layout(&probe, "labelled");
    assert_eq!((labelled.size, labelled.align), (32, 8));
    let nested = ValueField {
        offset: 16,
        repr: FieldRepr::Value(record.clone()),
    };
    assert_eq!(
        labelled.fields,
        vec![scalar_at(0, ScalarKind::Unsigned(1)), counted_at(8), nested]
    );

    let maybe = inline_layout(&probe, "maybe");
    assert_eq!(maybe.shape, LayoutShape::Optional);
    assert_eq!((maybe.size, maybe.align), (24, 8));
    assert_eq!(maybe.fields[1].offset, 8);
    assert_eq!(maybe.fields[1].repr, FieldRepr::Value(record));

    let twice = inline_layout(&probe, "twice");
    assert_eq!(twice.fields, vec![counted_at(0), scalar_at(8, int)]);
}

/// A struct that holds itself through members held inline is one block, and
/// so is every struct on the way round, whichever the walk enters by; what
/// only holds such a struct stays inline around its word.
#[test]
fn a_struct_that_holds_itself_is_a_block_inside_an_inline_holder() {
    let probe = Probe::of(COUNTED_AGGREGATES);
    for parameter in ["node", "ping", "pong", "looped"] {
        let class = probe.inline_class_of(parameter);
        assert_eq!(class, ValueClass::Managed, "`{parameter}`");
    }
    let wrapper = inline_layout(&probe, "wrapper");
    assert_eq!(wrapper.size, 16);
    assert_eq!(wrapper.fields, vec![counted_at(0), counted_at(8)]);
    let holds_ping = inline_layout(&probe, "holds_ping");
    assert_eq!(holds_ping.fields, vec![counted_at(0)]);
}

/// A type written inside its own argument holds no cycle: each mention is
/// another instantiation, laid out on its own.
#[test]
fn a_generic_struct_at_itself_is_inline() {
    let probe = Probe::of(COUNTED_AGGREGATES);
    let nested = inline_layout(&probe, "nested");
    assert_eq!(nested.size, 8);
    assert!(
        matches!(&nested.fields[0].repr, FieldRepr::Value(inner) if inner.fields == [counted_at(0)])
    );
}

/// The rule is one a program is compiled under, never one a type asks for:
/// each of these is a block as programs are compiled today.
#[test]
fn a_counted_aggregate_is_a_block_as_shipped() {
    let probe = Probe::of(COUNTED_AGGREGATES);
    for (parameter, ty) in &probe.parameters {
        let scope = LayoutScope::closed(&probe.definitions, CountedAggregates::SHIPPED);
        assert_eq!(
            held_as(&holding(&ty.kind, scope)),
            Held::Block,
            "`{parameter}`"
        );
    }
}
