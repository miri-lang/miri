// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use miri::ast::literal::{FloatLiteral, IntegerLiteral, Literal};
use miri::ast::type_arguments::{type_argument, value_argument, TypeArgument};
use miri::ast::types::{
    is_integer, is_same_type, is_vector_component, scalar_bits, BuiltinCollectionKind, Type,
    TypeKind, VECTOR_COMPONENT_TYPE_NAMES,
};
use miri::error::syntax::Span;

fn span() -> Span {
    Span { start: 0, end: 0 }
}

fn boxed(argument: TypeArgument) -> Box<TypeArgument> {
    Box::new(argument)
}

/// A type argument naming the type `name`, as the parser writes one.
fn named(name: &str) -> TypeArgument {
    type_argument(Type::new(TypeKind::Custom(name.to_string(), None), span()))
}

#[test]
fn test_type_new() {
    let kind = TypeKind::Int;
    let s = Span { start: 10, end: 20 };
    let typ = Type::new(kind.clone(), s);
    assert_eq!(typ.kind, kind);
    assert_eq!(typ.span, s);
}

#[test]
fn test_builtin_collection_from_name_known() {
    assert_eq!(
        BuiltinCollectionKind::from_name("Array"),
        Some(BuiltinCollectionKind::Array)
    );
    assert_eq!(
        BuiltinCollectionKind::from_name("List"),
        Some(BuiltinCollectionKind::List)
    );
    assert_eq!(
        BuiltinCollectionKind::from_name("Map"),
        Some(BuiltinCollectionKind::Map)
    );
    assert_eq!(
        BuiltinCollectionKind::from_name("Set"),
        Some(BuiltinCollectionKind::Set)
    );
}

#[test]
fn test_builtin_collection_from_name_unknown() {
    assert_eq!(BuiltinCollectionKind::from_name(""), None);
    assert_eq!(BuiltinCollectionKind::from_name("array"), None);
    assert_eq!(BuiltinCollectionKind::from_name("String"), None);
    assert_eq!(BuiltinCollectionKind::from_name("Option"), None);
    assert_eq!(BuiltinCollectionKind::from_name("MyType"), None);
}

#[test]
fn test_builtin_collection_name_roundtrip() {
    for k in [
        BuiltinCollectionKind::Array,
        BuiltinCollectionKind::List,
        BuiltinCollectionKind::Map,
        BuiltinCollectionKind::Set,
    ] {
        assert_eq!(BuiltinCollectionKind::from_name(k.name()), Some(k));
    }
}

#[test]
fn test_as_builtin_collection_canonical_variants() {
    assert_eq!(
        TypeKind::List(boxed(named("T"))).as_builtin_collection(),
        Some(BuiltinCollectionKind::List)
    );
    assert_eq!(
        TypeKind::Array(boxed(named("T")), boxed(value_argument(4))).as_builtin_collection(),
        Some(BuiltinCollectionKind::Array)
    );
    assert_eq!(
        TypeKind::Map(boxed(named("K")), boxed(named("V"))).as_builtin_collection(),
        Some(BuiltinCollectionKind::Map)
    );
    assert_eq!(
        TypeKind::Set(boxed(named("T"))).as_builtin_collection(),
        Some(BuiltinCollectionKind::Set)
    );
}

#[test]
fn test_as_builtin_collection_custom() {
    assert_eq!(
        TypeKind::Custom("Array".to_string(), None).as_builtin_collection(),
        Some(BuiltinCollectionKind::Array)
    );
    assert_eq!(
        TypeKind::Custom("List".to_string(), None).as_builtin_collection(),
        Some(BuiltinCollectionKind::List)
    );
    assert_eq!(
        TypeKind::Custom("Map".to_string(), None).as_builtin_collection(),
        Some(BuiltinCollectionKind::Map)
    );
    assert_eq!(
        TypeKind::Custom("Set".to_string(), None).as_builtin_collection(),
        Some(BuiltinCollectionKind::Set)
    );
    assert_eq!(
        TypeKind::Custom("MyType".to_string(), None).as_builtin_collection(),
        None
    );
}

#[test]
fn test_as_builtin_collection_other_types() {
    assert_eq!(TypeKind::Int.as_builtin_collection(), None);
    assert_eq!(TypeKind::String.as_builtin_collection(), None);
    assert_eq!(TypeKind::Boolean.as_builtin_collection(), None);
    assert_eq!(TypeKind::Void.as_builtin_collection(), None);
    assert_eq!(
        TypeKind::Option(Box::new(Type::new(TypeKind::Int, span()))).as_builtin_collection(),
        None
    );
    assert_eq!(
        TypeKind::Tuple(vec![named("a"), named("b")]).as_builtin_collection(),
        None
    );
}

#[test]
fn test_is_copy_tuple_defaults_to_move() {
    let t = TypeKind::Tuple(vec![named("a"), named("b")]);
    assert!(
        !t.is_copy(),
        "Tuple defaults to Move; element types are not resolved at this layer"
    );
}

#[test]
fn test_is_copy_primitives() {
    for k in [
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
        TypeKind::F32,
        TypeKind::F64,
        TypeKind::Boolean,
        TypeKind::Identifier,
        TypeKind::RawPtr,
        TypeKind::Void,
        TypeKind::Error,
    ] {
        assert!(k.is_copy(), "expected {:?} to be Copy", k);
    }
}

#[test]
fn test_is_copy_complex_types_require_move() {
    let inner_int = || Box::new(named("int"));
    let pairs: Vec<TypeKind> = vec![
        TypeKind::String,
        TypeKind::List(inner_int()),
        TypeKind::Array(inner_int(), Box::new(value_argument(4))),
        TypeKind::Map(inner_int(), inner_int()),
        TypeKind::Set(inner_int()),
        TypeKind::Result(inner_int(), inner_int()),
        TypeKind::Future(inner_int()),
        TypeKind::Custom("Foo".to_string(), None),
        TypeKind::Meta(Box::new(Type::new(TypeKind::Int, span()))),
    ];
    for k in pairs {
        assert!(!k.is_copy(), "expected {:?} to require Move", k);
    }
}

#[test]
fn test_is_copy_linear_never_copy() {
    let linear_int = TypeKind::Linear(Box::new(Type::new(TypeKind::Int, span())));
    assert!(!linear_int.is_copy());
}

#[test]
fn test_is_copy_option_inherits_inner() {
    let opt_int = TypeKind::Option(Box::new(Type::new(TypeKind::Int, span())));
    assert!(opt_int.is_copy());
    let opt_string = TypeKind::Option(Box::new(Type::new(TypeKind::String, span())));
    assert!(!opt_string.is_copy());
}

/// Every component the diagnostic advertises is accepted, and every kind the
/// diagnostic leaves out is refused. The message and the decision are one fact
/// spelled twice; this is what holds them together.
#[test]
fn the_advertised_components_are_exactly_the_accepted_ones() {
    let advertised = [
        ("f32", TypeKind::F32),
        ("i32", TypeKind::I32),
        ("u32", TypeKind::U32),
        ("f64", TypeKind::F64),
        ("i64", TypeKind::I64),
        ("u64", TypeKind::U64),
        ("int", TypeKind::Int),
        ("float", TypeKind::Float),
    ];
    for (name, kind) in &advertised {
        assert!(
            VECTOR_COMPONENT_TYPE_NAMES.contains(name),
            "'{name}' is accepted but the diagnostic does not name it"
        );
        assert!(
            is_vector_component(kind),
            "the diagnostic names '{name}' but it is refused"
        );
    }

    for kind in [
        TypeKind::I8,
        TypeKind::I16,
        TypeKind::U8,
        TypeKind::U16,
        TypeKind::F16,
        TypeKind::Boolean,
        TypeKind::I128,
        TypeKind::U128,
        TypeKind::String,
        TypeKind::Void,
    ] {
        assert!(
            !is_vector_component(&kind),
            "{kind:?} must not pass as a component"
        );
    }
}

fn integer(value: i128) -> Literal {
    Literal::Integer(miri::ast::factory::int(value))
}

#[test]
fn scalar_bits_keeps_an_integer_its_slot_holds() {
    assert_eq!(
        scalar_bits(&TypeKind::I8, &integer(-128)),
        Some(-128i128 as u128)
    );
    assert_eq!(scalar_bits(&TypeKind::U8, &integer(255)), Some(255));
    assert_eq!(
        scalar_bits(&TypeKind::Int, &integer(i64::MAX.into())),
        Some(i64::MAX as u128)
    );
    assert_eq!(
        scalar_bits(&TypeKind::I128, &integer(i128::MIN)),
        Some(i128::MIN as u128)
    );
}

#[test]
fn scalar_bits_refuses_an_integer_its_slot_would_truncate() {
    assert_eq!(scalar_bits(&TypeKind::I8, &integer(128)), None);
    assert_eq!(scalar_bits(&TypeKind::I8, &integer(-129)), None);
    assert_eq!(scalar_bits(&TypeKind::U8, &integer(256)), None);
    assert_eq!(scalar_bits(&TypeKind::I32, &integer(1 << 40)), None);
    let above = Literal::Integer(IntegerLiteral::U128(u128::MAX));
    assert_eq!(scalar_bits(&TypeKind::I128, &above), None);
    assert_eq!(scalar_bits(&TypeKind::U128, &above), Some(u128::MAX));
}

/// A hexadecimal mask written past the signed range reads as its signed
/// value, which an unsigned slot of its width holds as its bits.
#[test]
fn scalar_bits_keeps_a_full_width_mask_in_an_unsigned_slot() {
    let mask = Literal::Integer(IntegerLiteral::from_written("0xFFFF_FFFF_FFFF_FFFF").unwrap());
    assert_eq!(
        scalar_bits(&TypeKind::U64, &mask).map(|bits| bits as u64),
        Some(u64::MAX)
    );
}

#[test]
fn scalar_bits_narrows_a_float_only_while_it_stays_finite() {
    let half = Literal::Float(FloatLiteral::F64(0.5f64.to_bits()));
    let huge = Literal::Float(FloatLiteral::F64(1e300f64.to_bits()));
    assert_eq!(
        scalar_bits(&TypeKind::F32, &half),
        Some(u128::from(0.5f32.to_bits()))
    );
    assert_eq!(
        scalar_bits(&TypeKind::F64, &huge),
        Some(u128::from(1e300f64.to_bits()))
    );
    assert_eq!(scalar_bits(&TypeKind::F32, &huge), None);
    assert_eq!(scalar_bits(&TypeKind::F16, &half), None);
}

#[test]
fn scalar_bits_holds_each_literal_only_at_its_own_kind() {
    assert_eq!(
        scalar_bits(&TypeKind::Boolean, &Literal::Boolean(true)),
        Some(1)
    );
    assert_eq!(scalar_bits(&TypeKind::Int, &Literal::Boolean(true)), None);
    assert_eq!(scalar_bits(&TypeKind::Boolean, &integer(1)), None);
    assert_eq!(scalar_bits(&TypeKind::Float, &integer(1)), None);
    assert_eq!(scalar_bits(&TypeKind::String, &integer(1)), None);
}

#[test]
fn is_integer_answers_for_every_integer_and_nothing_else() {
    for kind in [TypeKind::Int, TypeKind::I8, TypeKind::U64, TypeKind::U128] {
        assert!(is_integer(&kind), "{kind:?}");
    }
    for kind in [
        TypeKind::Float,
        TypeKind::F16,
        TypeKind::Boolean,
        TypeKind::String,
    ] {
        assert!(!is_integer(&kind), "{kind:?}");
    }
}

/// `kind` written at `start`, so two writings of one type differ in span.
fn written_at(kind: TypeKind, start: usize) -> Type {
    Type::new(kind, Span::new(start, start + 3))
}

/// `[int; size]` as the parser writes it, its element written at `start`.
fn int_array(size: i128, start: usize) -> TypeKind {
    let element = type_argument(written_at(TypeKind::Int, start));
    TypeKind::Array(boxed(element), boxed(value_argument(size)))
}

/// `Array<int, size>`, the class `[int; size]` names, its element written at
/// `start`.
fn int_array_class(size: i128, start: usize) -> TypeKind {
    let element = type_argument(written_at(TypeKind::Int, start));
    TypeKind::Custom(
        "Array".to_string(),
        Some(vec![element, value_argument(size)]),
    )
}

#[test]
fn one_type_written_in_two_places_is_the_same_type() {
    let left = written_at(int_array_class(3, 1), 0);
    let right = written_at(int_array_class(3, 40), 30);
    assert_ne!(left, right, "the spans differ");
    assert!(is_same_type(&left, &right));
}

#[test]
fn an_array_written_as_its_constructor_is_the_array_class_it_names() {
    let written = written_at(int_array(3, 1), 0);
    let class = written_at(int_array_class(3, 40), 30);
    assert!(is_same_type(&written, &class));
    assert!(is_same_type(&class, &written));
}

#[test]
fn arrays_of_different_sizes_are_different_types_in_either_spelling() {
    let three = written_at(int_array(3, 1), 0);
    let four = written_at(int_array_class(4, 1), 0);
    assert!(!is_same_type(&three, &four));
    assert!(!is_same_type(
        &written_at(int_array(3, 1), 0),
        &written_at(int_array(4, 1), 0)
    ));
}

#[test]
fn a_list_and_an_array_of_one_element_are_different_types() {
    let element = type_argument(written_at(TypeKind::Int, 1));
    let list = written_at(TypeKind::List(boxed(element)), 0);
    assert!(!is_same_type(&list, &written_at(int_array(1, 1), 0)));
}

#[test]
fn a_marked_type_argument_is_the_optional_of_its_type() {
    use miri::ast::type_arguments::marked_type_argument;
    let marked = marked_type_argument(written_at(TypeKind::Int, 1), true, span());
    let optional = type_argument(written_at(
        TypeKind::Option(Box::new(written_at(TypeKind::Int, 8))),
        5,
    ));
    let list = |element| written_at(TypeKind::List(boxed(element)), 0);
    assert!(is_same_type(&list(marked.clone()), &list(optional)));
    let bare = type_argument(written_at(TypeKind::Int, 1));
    assert!(!is_same_type(&list(marked), &list(bare)));
}

#[test]
fn scalars_of_different_widths_are_different_types() {
    let float = written_at(TypeKind::Float, 0);
    assert!(!is_same_type(&float, &written_at(TypeKind::F64, 0)));
    assert!(is_same_type(&float, &written_at(TypeKind::Float, 9)));
}

#[test]
fn a_leading_read_spells_two_or_more_leading_components_of_a_longer_vector() {
    use miri::ast::types::leading_read_width;
    let vec4 = ["x", "y", "z", "w"];
    let vec3 = ["x", "y", "z"];
    assert_eq!(leading_read_width(vec4, "xy"), Some(2));
    assert_eq!(leading_read_width(vec4, "xyz"), Some(3));
    assert_eq!(leading_read_width(vec3, "xy"), Some(2));
    for not_leading in ["x", "xyzw", "yz", "zyx", "xz", "rgb", ""] {
        assert_eq!(leading_read_width(vec4, not_leading), None, "{not_leading}");
    }
    assert_eq!(leading_read_width(vec3, "xyz"), None);
    assert_eq!(leading_read_width(["x", "y"], "xy"), None);
}
