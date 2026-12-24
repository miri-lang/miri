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
use miri::mir::interpret::{Machine, RuntimeCalls, Trap, Value};
use miri::mir::rc::RcClassifier;
use miri::mir::text::{parse_program, ProgramTables};
use miri::type_checker::context::{ClassDefinition, GenericDefinition, TypeDefinition};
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
        rc_classifier: Default::default(),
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
        rc_classifier: RcClassifier::new(Rc::new(class_definitions())),
        resource_types: Default::default(),
    };
    let bodies =
        parse_program(&program, &crate::mir::text::runtime, &tables).expect("the body reads");
    let mut machine = Machine::new(&bodies, 1_000).with_runtime(Box::new(Blocks::default()));
    machine.run("main", Vec::new())
}

/// A runtime that hands out zeroed blocks and frees none.
#[derive(Default)]
struct Blocks {
    held: Vec<Box<[u64]>>,
}

impl RuntimeCalls for Blocks {
    fn call(&mut self, name: &str, _: &[(u64, &Type)], _: &Type) -> Result<Option<u64>, String> {
        Err(format!("the stand-in runs no `{name}`"))
    }

    fn call_words(&mut self, name: &str, args: &[u64], _: bool) -> Result<Option<u64>, String> {
        let [bytes] = args else {
            return Err(format!("the stand-in runs no `{name}`"));
        };
        let block = vec![0u64; bytes.div_ceil(8) as usize].into_boxed_slice();
        let address = block.as_ptr() as u64;
        self.held.push(block);
        Ok(Some(address))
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
