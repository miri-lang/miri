// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! What the interpreter does with each value a statement computes.
//!
//! A constant table is an array, and the interpreter runs no array yet: it
//! builds no array block and reads no element through an index. A read of a
//! table is refused as a form it does not run, never run to a wrong value.
//!
//! Two instances compare as one runtime class when the interpreter built
//! both as one class at one set of type arguments; it answers from the type
//! it remembers each block was built as, never from the block's class word.

use miri::ast::types::Type;
use miri::ast::types::TypeKind;
use miri::ast::MemberVisibility;
use miri::mir::interpret::{Machine, RuntimeCalls, Trap, Value};
use miri::mir::rc::RcClassifier;
use miri::mir::text::{parse_program, ProgramTables};
use miri::type_checker::context::{
    ClassDefinition, EnumDefinition, GenericDefinition, MethodInfo, TypeDefinition,
};
use miri::type_checker::resource_types::ResourceTypes;
use miri::type_checker::value_class::CountedAggregates;
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

/// Reads element 1 of the table `[10, 20]`.
const TABLE_READ: &str = r#"
body "main" cpu args 0 {
  let _0: int
  let _1: [int; #2]
  let _2: int
  bb0: {
    _1 = table <[int; #2]> [i64 10, i64 20];
    _2 = use const i64 1: int;
    _0 = use copy _1[_2];
    return
  }
}
"#;

#[test]
fn a_constant_table_read_is_refused_as_a_form_the_interpreter_does_not_run() {
    let tables = ProgramTables {
        rc_classifier: RcClassifier::new(Default::default(), CountedAggregates::SHIPPED),
        resource_types: Default::default(),
    };
    let bodies =
        parse_program(TABLE_READ, &crate::mir::text::runtime, &tables).expect("the body reads");
    let trap = Machine::new(&bodies, 1_000)
        .run("main", Vec::new())
        .expect_err("a table is an array, which the interpreter does not run");
    let Trap::Unsupported(what) = &trap else {
        panic!("a table read is refused as unsupported, not as {trap}");
    };
    assert!(what.contains("a constant table"), "{what}");
}

/// `Dog` extends `Animal`; `Cell<T>` is generic over what it holds, and
/// `Shelf<T>` extends it; `Plain` takes no part in virtual dispatch, so its
/// instances carry no class word.
fn class_definitions() -> std::collections::HashMap<String, TypeDefinition> {
    let class = |name: &str, base: Option<&str>, generics| ClassDefinition {
        name: name.to_string(),
        generics,
        base_class: base.map(str::to_string),
        base_class_args: None,
        traits: Vec::new(),
        trait_args: HashMap::new(),
        fields: Vec::new(),
        methods: BTreeMap::new(),
        module: String::new(),
        is_abstract: false,
        runtime_settled_methods: BTreeSet::new(),
        has_equality: false,
    };
    let cell_generics = Some(vec![GenericDefinition::unbounded("T")]);
    HashMap::from([
        (
            "Animal".to_string(),
            TypeDefinition::Class(class("Animal", None, None)),
        ),
        (
            "Dog".to_string(),
            TypeDefinition::Class(class("Dog", Some("Animal"), None)),
        ),
        (
            "Cell".to_string(),
            TypeDefinition::Class(class("Cell", None, cell_generics.clone())),
        ),
        (
            "Shelf".to_string(),
            TypeDefinition::Class(class("Shelf", Some("Cell"), cell_generics)),
        ),
        (
            "Plain".to_string(),
            TypeDefinition::Class(class("Plain", None, None)),
        ),
    ])
}

/// Whether an instance built as `left` and one built as `right`, both held
/// at `held`, compare as one runtime class.
fn compares_as_one_class(held: &str, left: &str, right: &str) -> Result<Value, Trap> {
    let program = format!(
        r#"
body "main" cpu args 0 {{
  let _0: bool
  let _1: {held}
  let _2: {held}
  bb0: {{
    _1 = aggregate class<{left}> ();
    _2 = aggregate class<{right}> ();
    _0 = same_class(_1, _2);
    return
  }}
}}
"#
    );
    let tables = ProgramTables {
        rc_classifier: RcClassifier::new(Rc::new(class_definitions()), CountedAggregates::SHIPPED),
        resource_types: Default::default(),
    };
    let bodies =
        parse_program(&program, &crate::mir::text::runtime, &tables).expect("the body reads");
    let mut machine = Machine::new(&bodies, 1_000).with_runtime(Box::new(Blocks::default()));
    machine.run("main", Vec::new())
}

/// A runtime that hands out zeroed blocks and frees none, counting the blocks
/// it hands out and the blocks the interpreter reports as laid out.
#[derive(Default)]
struct Blocks {
    held: Vec<Box<[u64]>>,
    handed: Rc<Cell<usize>>,
    reported: Rc<Cell<usize>>,
}

impl RuntimeCalls for Blocks {
    fn call(&mut self, name: &str, _: &[(u64, &Type)], _: &Type) -> Result<Option<u64>, String> {
        Err(format!("the stand-in runs no `{name}`"))
    }

    fn call_words(&mut self, name: &str, args: &[u64], _: bool) -> Result<Option<u64>, String> {
        match (name, args) {
            ("miri_rt_block_alloc", [bytes]) => {
                let block = vec![0u64; bytes.div_ceil(8) as usize].into_boxed_slice();
                let address = block.as_ptr() as u64;
                self.held.push(block);
                self.handed.set(self.handed.get() + 1);
                Ok(Some(address))
            }
            ("miri_rt_class_alloc_track", [_]) => {
                self.reported.set(self.reported.get() + 1);
                Ok(None)
            }
            (other, _) => Err(format!("the stand-in runs no `{other}`")),
        }
    }
}

#[test]
fn instances_built_as_one_class_compare_as_one_runtime_class() {
    let result = compares_as_one_class("Animal", "Dog", "Dog");
    assert_eq!(result, Ok(Value::Bool(true)));
}

#[test]
fn instances_of_a_class_and_its_subclass_compare_as_two_runtime_classes() {
    let result = compares_as_one_class("Animal", "Animal", "Dog");
    assert_eq!(result, Ok(Value::Bool(false)));
}

#[test]
fn instances_of_two_instantiations_of_one_class_compare_as_two_runtime_classes() {
    let result = compares_as_one_class("Cell<int>", "Cell<int>", "Cell<string>");
    assert_eq!(result, Ok(Value::Bool(false)));
    let result = compares_as_one_class("Cell<int>", "Cell<int>", "Cell<int>");
    assert_eq!(result, Ok(Value::Bool(true)));
}

#[test]
fn instances_of_a_class_carrying_no_class_word_are_not_compared() {
    let result = compares_as_one_class("Plain", "Plain", "Plain");
    assert!(
        matches!(&result, Err(Trap::Fault { reason, .. }) if reason.contains("no class word")),
        "{result:?}"
    );
}

/// The blocks a run building an instance of `Plain`, and a tuple holding it
/// beside an `int`, asks the runtime for and reports to it, each once, in a
/// program holding such a tuple as `aggregates` says.
fn blocks_of_a_tuple_with_an_instance(aggregates: CountedAggregates) -> usize {
    let program = r#"
body "main" cpu args 0 {
  let _0: int
  let _1: Plain
  let _2: (Plain, int)
  bb0: {
    _1 = aggregate class<Plain> ();
    _2 = aggregate tuple<(Plain, int)>(move _1, const i64 7: int);
    _0 = use copy _2.1;
    return
  }
}
"#;
    let tables = ProgramTables {
        rc_classifier: RcClassifier::new(Rc::new(class_definitions()), aggregates),
        resource_types: Default::default(),
    };
    let bodies =
        parse_program(program, &crate::mir::text::runtime, &tables).expect("the body reads");
    let runtime = Blocks::default();
    let (handed, reported) = (Rc::clone(&runtime.handed), Rc::clone(&runtime.reported));
    let mut machine = Machine::new(&bodies, 1_000).with_runtime(Box::new(runtime));
    let result = machine.run("main", Vec::new());
    assert_eq!(result.map(|value| value.integer()), Ok(Some(7)));
    assert_eq!(reported.get(), handed.get(), "each block is reported once");
    handed.get()
}

/// A tuple held as its bytes lives where it is built and asks for no block;
/// held as a block it asks for one beside its member's.
#[test]
fn a_tuple_held_as_its_bytes_allocates_no_block() {
    let inline = blocks_of_a_tuple_with_an_instance(CountedAggregates::Inline);
    assert_eq!(inline, 1, "the instance alone");
    let blocks = blocks_of_a_tuple_with_an_instance(CountedAggregates::Blocks);
    assert_eq!(blocks, 2, "the instance and the tuple");
}

/// The enum `name`, its variants each with its payload types.
fn enum_definition(
    variants: &[(&str, Vec<Type>)],
    methods: BTreeMap<String, MethodInfo>,
) -> TypeDefinition {
    TypeDefinition::Enum(EnumDefinition {
        declared_order: variants.iter().map(|(name, _)| name.to_string()).collect(),
        variants: (variants.iter())
            .map(|(name, payloads)| (name.to_string(), payloads.clone()))
            .collect(),
        generics: None,
        methods,
        module: String::new(),
        must_use: false,
        non_exhaustive: false,
    })
}

fn of_kind(kind: TypeKind) -> Type {
    Type::new(kind, Default::default())
}

/// `Shape` holds only numbers, so it is held as its bytes: `Circle` lays
/// out one `int` where `Rect` lays out two. `Label` holds a string, so it
/// is held as a counted block. `Slot` declares a drop hook, so it is a
/// resource, held as a block of its own.
fn enum_definitions() -> HashMap<String, TypeDefinition> {
    let int = || of_kind(TypeKind::Int);
    let shape = enum_definition(
        &[("Circle", vec![int()]), ("Rect", vec![int(), int()])],
        BTreeMap::new(),
    );
    let label = enum_definition(
        &[
            ("Code", vec![int()]),
            ("Named", vec![of_kind(TypeKind::String), int()]),
        ],
        BTreeMap::new(),
    );
    let drop = MethodInfo {
        generics: Vec::new(),
        params: Vec::new(),
        is_out_flags: Vec::new(),
        guards: Vec::new(),
        return_type: of_kind(TypeKind::Void),
        visibility: MemberVisibility::Public,
        is_constructor: false,
        is_abstract: false,
        is_static: false,
        attributes: Vec::new(),
    };
    let slot = enum_definition(
        &[("Empty", vec![]), ("Held", vec![int()])],
        BTreeMap::from([("drop".to_string(), drop)]),
    );
    HashMap::from([
        ("Shape".to_string(), shape),
        ("Label".to_string(), label),
        ("Slot".to_string(), slot),
    ])
}

/// Runs `main`, which builds the value `built` of the enum `ty` and reads
/// the `int` payload field `projected` names.
fn reads_a_payload((ty, built): (&str, &str), projected: &str) -> Result<Value, Trap> {
    let program = format!(
        r#"
body "main" cpu args 0 {{
  let _0: int
  let _1: {ty}
  bb0: {{
    _1 = {built};
    _0 = use copy _1.{projected};
    return
  }}
}}
"#
    );
    let definitions = Rc::new(enum_definitions());
    let tables = ProgramTables {
        rc_classifier: RcClassifier::new(Rc::clone(&definitions), CountedAggregates::SHIPPED),
        resource_types: Rc::new(ResourceTypes::of(&definitions, &Default::default())),
    };
    let bodies =
        parse_program(&program, &crate::mir::text::runtime, &tables).expect("the body reads");
    let mut machine = Machine::new(&bodies, 1_000).with_runtime(Box::new(Blocks::default()));
    machine.run("main", Vec::new())
}

/// Reads the field `projected` names out of `Shape.Circle(7)`.
fn reads_a_shape_payload(projected: &str) -> Result<Value, Trap> {
    let built = r#"aggregate enum "Shape" "Circle" (const i64 0: int, const i64 7: int)"#;
    reads_a_payload(("Shape", built), projected)
}

/// Reads the field `projected` names out of `Label.Named("ada", 7)`.
fn reads_a_label_payload(projected: &str) -> Result<Value, Trap> {
    let built = r#"aggregate enum "Label" "Named" (const i64 1: int, const str "ada": string, const i64 7: int)"#;
    reads_a_payload(("Label", built), projected)
}

/// Reads the field `projected` names out of `Slot.Held(7)`.
fn reads_a_slot_payload(projected: &str) -> Result<Value, Trap> {
    let built = r#"aggregate enum "Slot" "Held" (const i64 1: int, const i64 7: int)"#;
    reads_a_payload(("Slot", built), projected)
}

fn is_seven(result: &Result<Value, Trap>) -> bool {
    matches!(result, Ok(value) if value.integer() == Some(7))
}

#[test]
fn a_payload_field_of_the_variant_an_enum_holds_reads_its_value() {
    let result = reads_a_shape_payload("<0>0");
    assert!(is_seven(&result), "{result:?}");
}

#[test]
fn a_payload_field_of_a_variant_the_enum_does_not_hold_traps_naming_both() {
    let result = reads_a_shape_payload("<1>1");
    assert!(
        matches!(&result, Err(Trap::Fault { reason, .. })
            if reason.contains("`Rect`") && reason.contains("holds the variant `Circle`")),
        "{result:?}"
    );
}

#[test]
fn a_payload_field_of_a_counted_enum_reads_its_value() {
    let result = reads_a_label_payload("<1>1");
    assert!(is_seven(&result), "{result:?}");
}

#[test]
fn a_payload_field_of_a_variant_a_counted_enum_does_not_hold_traps() {
    let result = reads_a_label_payload("<0>0");
    assert!(
        matches!(&result, Err(Trap::Fault { reason, .. })
            if reason.contains("`Code`") && reason.contains("holds the variant `Named`")),
        "{result:?}"
    );
}

#[test]
fn a_payload_field_of_a_resource_enum_reads_its_value() {
    let result = reads_a_slot_payload("<1>0");
    assert!(is_seven(&result), "{result:?}");
}
