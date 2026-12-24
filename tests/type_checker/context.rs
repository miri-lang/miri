// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The order a trait hierarchy is searched in, and what a copy of a
//! binding's record shares with the record it was copied from.

use miri::ast::factory::{array, int_literal_expression, make_type};
use miri::ast::types::TypeKind;
use miri::ast::MemberVisibility;
use miri::type_checker::context::{trait_lineage, SymbolInfo, TraitDefinition, TypeDefinition};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

fn trait_def(name: &str, parents: &[&str]) -> (String, TypeDefinition) {
    (
        name.to_string(),
        TypeDefinition::Trait(TraitDefinition {
            name: name.to_string(),
            generics: None,
            parent_traits: parents.iter().map(|p| p.to_string()).collect(),
            parent_trait_args: BTreeMap::new(),
            methods: BTreeMap::new(),
            module: String::new(),
            is_copy_trait: false,
            generated_defaults: Default::default(),
        }),
    )
}

#[test]
fn trait_lineage_asks_a_trait_before_its_parents_in_the_order_it_lists_them() {
    let defs: HashMap<String, TypeDefinition> = [
        trait_def("Both", &["Left", "Right"]),
        trait_def("Left", &["Root"]),
        trait_def("Right", &["Root"]),
        trait_def("Root", &[]),
    ]
    .into_iter()
    .collect();
    let order: Vec<&str> = trait_lineage(&defs, "Both").map(|(name, _)| name).collect();
    assert_eq!(order, ["Both", "Left", "Right", "Root"]);
}

/// Every read of a binding copies its record, so a copy of a constant's
/// record shares the array literal it holds rather than copying it: reading a
/// constant table then costs the same however many entries the table has.
#[test]
fn a_copy_of_a_constant_shares_the_array_literal_it_holds() {
    let entries = (0..1000).map(int_literal_expression).collect();
    let literal = array(entries, Box::new(int_literal_expression(1000)));
    let mut constant = SymbolInfo::new(
        make_type(TypeKind::Int),
        false,
        true,
        MemberVisibility::Private,
        String::new(),
        None,
    );
    constant.aggregate_value = Some(Rc::new(literal));
    let read = constant.clone();
    let (Some(held), Some(copied)) = (&constant.aggregate_value, &read.aggregate_value) else {
        panic!("the copy lost the literal its constant holds");
    };
    assert!(Rc::ptr_eq(held, copied));
}
