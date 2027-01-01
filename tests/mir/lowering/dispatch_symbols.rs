// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Vtable slots, the trait default a class inherits, and the symbols codegen
//! names outside any MIR call.

use miri::mir::lowering::dispatch_symbols::{
    collect_vtable_methods, inherited_trait_defaults, instantiation_substitution, method_symbol,
    open_drop_hooks, own_trait_defaults, resolve_vtable_method, synthesized_references,
    vtable_slot_index, VtableInstance, VtableLayout, ELEMENT_METHOD_NAMES,
};
use miri::type_checker::context::{
    inherited_trait_default, resolve_method_source, MethodSource, TraitDefault, TypeDefinition,
};
use miri::type_checker::DispatchTable;
use std::collections::HashMap;

use miri::ast::types::{Type, TypeKind};
use miri::ast::MemberVisibility;
use miri::error::syntax::Span;
use miri::type_checker::context::{
    ClassDefinition, GenericDefinition, MethodInfo, TraitDefinition,
};
use miri::type_checker::value_class::{CountedAggregates, LayoutScope};
use std::collections::BTreeMap;

fn span() -> Span {
    Span::new(0, 0)
}

fn void_type() -> Type {
    Type::new(TypeKind::Void, span())
}

fn method(is_abstract: bool, is_constructor: bool) -> MethodInfo {
    MethodInfo {
        generics: Vec::new(),
        params: Vec::new(),
        is_out_flags: Vec::new(),
        guards: Vec::new(),
        return_type: void_type(),
        visibility: MemberVisibility::Public,
        is_constructor,
        is_abstract,
        is_static: false,
        attributes: Vec::new(),
    }
}

fn class(
    name: &str,
    base: Option<&str>,
    traits: &[&str],
    methods: &[(&str, MethodInfo)],
    is_abstract: bool,
) -> ClassDefinition {
    let mut method_map: BTreeMap<String, MethodInfo> = BTreeMap::new();
    for (n, m) in methods {
        method_map.insert(n.to_string(), m.clone());
    }
    ClassDefinition {
        name: name.to_string(),
        generics: None,
        base_class: base.map(String::from),
        base_class_args: None,
        traits: traits.iter().map(|s| s.to_string()).collect(),
        trait_args: std::collections::HashMap::new(),
        fields: Vec::new(),
        methods: method_map,
        module: String::new(),
        is_abstract,
        runtime_settled_methods: std::collections::BTreeSet::new(),
        has_equality: false,
    }
}

fn trait_def(name: &str, parents: &[&str], methods: &[(&str, MethodInfo)]) -> TraitDefinition {
    let mut method_map: BTreeMap<String, MethodInfo> = BTreeMap::new();
    for (n, m) in methods {
        method_map.insert(n.to_string(), m.clone());
    }
    TraitDefinition {
        name: name.to_string(),
        generics: None,
        parent_traits: parents.iter().map(|s| s.to_string()).collect(),
        parent_trait_args: BTreeMap::new(),
        methods: method_map,
        module: String::new(),
        is_copy_trait: false,
        generated_defaults: Default::default(),
    }
}

fn make_defs<I: IntoIterator<Item = (String, TypeDefinition)>>(
    entries: I,
) -> HashMap<String, TypeDefinition> {
    entries.into_iter().collect()
}

#[test]
fn resolve_vtable_method_picks_concrete_override() {
    let base = class("Base", None, &[], &[("greet", method(true, false))], true);
    let derived = class(
        "Derived",
        Some("Base"),
        &[],
        &[("greet", method(false, false))],
        false,
    );
    let defs = make_defs([
        ("Base".to_string(), TypeDefinition::Class(base)),
        ("Derived".to_string(), TypeDefinition::Class(derived)),
    ]);
    assert_eq!(
        resolve_vtable_method("Derived", "greet", &defs).map(|symbol| symbol.link_name()),
        Some("miri.Derived.greet".to_string()),
    );
}

#[test]
fn resolve_vtable_method_leaves_a_method_re_declared_abstract_unfilled() {
    let base = class("Base", None, &[], &[("greet", method(false, false))], false);
    let mid = class(
        "Mid",
        Some("Base"),
        &[],
        &[("greet", method(true, false))],
        true,
    );
    let defs = make_defs([
        ("Base".to_string(), TypeDefinition::Class(base)),
        ("Mid".to_string(), TypeDefinition::Class(mid)),
    ]);
    // Mid re-declares greet abstract, which shadows Base's body: a class
    // extending Mid supplies its own.
    assert_eq!(
        resolve_vtable_method("Mid", "greet", &defs).map(|symbol| symbol.link_name()),
        None
    );
}

/// A default a non-generic class inherits resolves to the class's own copy,
/// the body lowered at the types its clauses pin.
#[test]
fn resolve_vtable_method_names_the_class_copy_of_a_trait_default() {
    let trait_with_default = trait_def("Greeter", &[], &[("greet", method(false, false))]);
    let impl_class = class("Impl", None, &["Greeter"], &[], false);
    let defs = make_defs([
        (
            "Greeter".to_string(),
            TypeDefinition::Trait(trait_with_default),
        ),
        ("Impl".to_string(), TypeDefinition::Class(impl_class)),
    ]);
    assert_eq!(
        resolve_vtable_method("Impl", "greet", &defs).map(|symbol| symbol.link_name()),
        Some("miri.Impl.greet".to_string()),
    );
}

#[test]
fn resolve_vtable_method_names_the_shared_default_for_a_generic_class() {
    let trait_with_default = trait_def("Greeter", &[], &[("greet", method(false, false))]);
    let mut impl_class = class("Impl", None, &["Greeter"], &[], false);
    impl_class.generics = Some(vec![GenericDefinition::unbounded("T".to_string())]);
    let defs = make_defs([
        (
            "Greeter".to_string(),
            TypeDefinition::Trait(trait_with_default),
        ),
        ("Impl".to_string(), TypeDefinition::Class(impl_class)),
    ]);
    assert_eq!(
        resolve_vtable_method("Impl", "greet", &defs).map(|symbol| symbol.link_name()),
        Some("miri.Greeter.greet".to_string()),
    );
}

/// A default fills a method the chain declares only abstractly, and the class
/// gets its own copy of it, as it would with no declaration at all.
#[test]
fn resolve_vtable_method_names_the_class_copy_of_a_default_under_an_abstract_declaration() {
    let trait_with_default = trait_def("Greeter", &[], &[("greet", method(false, false))]);
    let base = class(
        "Base",
        None,
        &["Greeter"],
        &[("greet", method(true, false))],
        true,
    );
    let impl_class = class("Impl", Some("Base"), &[], &[], false);
    let defs = make_defs([
        (
            "Greeter".to_string(),
            TypeDefinition::Trait(trait_with_default),
        ),
        ("Base".to_string(), TypeDefinition::Class(base)),
        ("Impl".to_string(), TypeDefinition::Class(impl_class)),
    ]);
    assert_eq!(
        resolve_vtable_method("Impl", "greet", &defs).map(|symbol| symbol.link_name()),
        Some("miri.Impl.greet".to_string()),
    );
}

#[test]
fn resolve_vtable_method_returns_none_when_method_absent() {
    let standalone = class("Standalone", None, &[], &[], false);
    let defs = make_defs([("Standalone".to_string(), TypeDefinition::Class(standalone))]);
    assert!(resolve_vtable_method("Standalone", "missing", &defs)
        .map(|symbol| symbol.link_name())
        .is_none());
}

#[test]
fn resolve_vtable_method_returns_none_for_non_class_types() {
    let defs = make_defs([(
        "AliasName".to_string(),
        TypeDefinition::Alias(miri::type_checker::context::AliasDefinition {
            template: void_type(),
            generics: None,
        }),
    )]);
    assert!(resolve_vtable_method("AliasName", "any", &defs)
        .map(|symbol| symbol.link_name())
        .is_none());
}

#[test]
fn collect_vtable_methods_orders_alphabetically_and_dedups() {
    let base = class(
        "Base",
        None,
        &[],
        &[
            ("zeta", method(true, false)),
            ("alpha", method(true, false)),
        ],
        true,
    );
    let derived = class(
        "Derived",
        Some("Base"),
        &[],
        &[
            ("alpha", method(false, false)),
            ("zeta", method(false, false)),
        ],
        false,
    );
    let defs = make_defs([
        ("Base".to_string(), TypeDefinition::Class(base)),
        ("Derived".to_string(), TypeDefinition::Class(derived)),
    ]);
    let methods = collect_vtable_methods("Derived", &defs);
    assert_eq!(methods, vec!["alpha", "zeta"]);
}

#[test]
fn collect_vtable_methods_skips_constructors() {
    let base = class(
        "Base",
        None,
        &[],
        &[("init", method(true, true)), ("greet", method(true, false))],
        true,
    );
    let derived = class("Derived", Some("Base"), &[], &[], false);
    let defs = make_defs([
        ("Base".to_string(), TypeDefinition::Class(base)),
        ("Derived".to_string(), TypeDefinition::Class(derived)),
    ]);
    let methods = collect_vtable_methods("Derived", &defs);
    assert_eq!(methods, vec!["greet"]);
}

#[test]
fn collect_vtable_methods_merges_trait_required_methods() {
    let trait_def_obj = trait_def("Greeter", &[], &[("greet", method(true, false))]);
    let class_obj = class("Impl", None, &["Greeter"], &[], false);
    let defs = make_defs([
        ("Greeter".to_string(), TypeDefinition::Trait(trait_def_obj)),
        ("Impl".to_string(), TypeDefinition::Class(class_obj)),
    ]);
    let methods = collect_vtable_methods("Impl", &defs);
    assert!(
        methods.contains(&"greet"),
        "expected 'greet' from trait, got {methods:?}",
    );
}

fn static_method() -> MethodInfo {
    MethodInfo {
        is_static: true,
        ..method(false, false)
    }
}

/// The slot a call through `receiver` reads under the layout `defs` gives.
fn slot_of(receiver: &str, method: &str, defs: &HashMap<String, TypeDefinition>) -> Option<usize> {
    slot_in(&VtableLayout::of(defs), receiver, method, defs)
}

/// The slot of `layout` a call through `receiver` reads, by the dispatch the
/// type checker decides for `defs` from the type table alone.
fn slot_in(
    layout: &VtableLayout,
    receiver: &str,
    method: &str,
    defs: &HashMap<String, TypeDefinition>,
) -> Option<usize> {
    vtable_slot_index(layout, &DispatchTable::of(defs), receiver, method).map(|(slot, _)| slot)
}

/// `trait A` requires `zeta`, `trait B` requires `alpha`, and `class C`
/// implements both.
fn two_traits_one_class() -> HashMap<String, TypeDefinition> {
    make_defs([
        (
            "A".to_string(),
            TypeDefinition::Trait(trait_def("A", &[], &[("zeta", method(true, false))])),
        ),
        (
            "B".to_string(),
            TypeDefinition::Trait(trait_def("B", &[], &[("alpha", method(true, false))])),
        ),
        (
            "C".to_string(),
            TypeDefinition::Class(class(
                "C",
                None,
                &["A", "B"],
                &[
                    ("alpha", method(false, false)),
                    ("zeta", method(false, false)),
                ],
                false,
            )),
        ),
    ])
}

/// Slots are numbered by the trait at the top of each hierarchy, then by
/// method name.
#[test]
fn vtable_slot_index_numbers_each_trait_method_under_its_own_trait() {
    let defs = two_traits_one_class();
    assert_eq!(slot_of("A", "zeta", &defs), Some(1));
    assert_eq!(slot_of("B", "alpha", &defs), Some(2));
}

#[test]
fn vtable_slot_index_agrees_with_the_slot_the_layout_fills() {
    let defs = two_traits_one_class();
    let layout = VtableLayout::of(&defs);
    assert_eq!(layout.slot_count(), 3);
    for method in collect_vtable_methods("C", &defs) {
        let receiver = if method == "zeta" { "A" } else { "B" };
        assert_eq!(
            slot_in(&layout, receiver, method, &defs),
            layout.slot(receiver, method)
        );
    }
}

/// The first slot of every vtable is the drop routine, so no method takes it.
#[test]
fn vtable_layout_reserves_the_drop_slot_before_every_method() {
    let defs = two_traits_one_class();
    let layout = VtableLayout::of(&defs);
    assert_eq!(miri::mir::dispatch::DROP_SLOT, 0);
    for method in collect_vtable_methods("C", &defs) {
        let receiver = if method == "zeta" { "A" } else { "B" };
        assert_ne!(
            layout.slot(receiver, method),
            Some(miri::mir::dispatch::DROP_SLOT)
        );
    }
}

#[test]
fn vtable_slot_index_is_none_for_a_method_the_receiver_does_not_declare() {
    let defs = two_traits_one_class();
    assert_eq!(slot_of("A", "alpha", &defs), None);
    assert_eq!(slot_of("C", "zeta", &defs), None);
}

#[test]
fn vtable_layout_gives_statics_and_constructors_no_slot() {
    let base = class(
        "Base",
        None,
        &[],
        &[
            ("apex", static_method()),
            ("init", method(false, true)),
            ("area", method(true, false)),
        ],
        true,
    );
    let defs = make_defs([("Base".to_string(), TypeDefinition::Class(base))]);
    let layout = VtableLayout::of(&defs);
    assert_eq!(layout.slot_count(), 2);
    assert_eq!(layout.slot("Base", "apex"), None);
    assert_eq!(slot_of("Base", "area", &defs), Some(1));
    assert_eq!(slot_of("Base", "apex", &defs), None);
}

#[test]
fn vtable_layout_counts_an_abstract_receivers_inherited_trait_methods() {
    let named = trait_def(
        "Named",
        &[],
        &[
            ("greet", method(false, false)),
            ("name", method(true, false)),
        ],
    );
    let base = class(
        "Base",
        None,
        &["Named"],
        &[("shout", method(false, false))],
        true,
    );
    let plain = class("Plain", None, &[], &[("aaa", method(false, false))], false);
    let defs = make_defs([
        ("Named".to_string(), TypeDefinition::Trait(named)),
        ("Base".to_string(), TypeDefinition::Class(base)),
        ("Plain".to_string(), TypeDefinition::Class(plain)),
    ]);
    assert_eq!(VtableLayout::of(&defs).slot_count(), 4);
    assert_eq!(slot_of("Base", "greet", &defs), Some(2));
    assert_eq!(slot_of("Base", "shout", &defs), Some(1));
}

fn generic(mut class_def: ClassDefinition, param: &str) -> ClassDefinition {
    class_def.generics = Some(vec![GenericDefinition::unbounded(param.to_string())]);
    class_def
}

/// `trait Op` defaults `describe` and requires `name`, which `class Impl<T>
/// implements Op` declares.
fn generic_implementor() -> HashMap<String, TypeDefinition> {
    let op = trait_def(
        "Op",
        &[],
        &[
            ("describe", method(false, false)),
            ("name", method(true, false)),
        ],
    );
    let implementor = generic(
        class(
            "Impl",
            None,
            &["Op"],
            &[("name", method(false, false))],
            false,
        ),
        "T",
    );
    make_defs([
        ("Op".to_string(), TypeDefinition::Trait(op)),
        ("Impl".to_string(), TypeDefinition::Class(implementor)),
    ])
}

/// `Impl<args>` as a constructor builds it, the arguments spelled as types.
fn instance_type(args: &[TypeKind]) -> Type {
    let exprs = args
        .iter()
        .map(|kind| miri::ast::type_arguments::type_argument(Type::new(kind.clone(), span())))
        .collect();
    Type::new(TypeKind::Custom("Impl".to_string(), Some(exprs)), span())
}

/// An instance built at spelled arguments points at its own vtable, whose
/// slots name the bodies compiled for those arguments — a trait default's
/// copy included — never the trait's shared body.
#[test]
fn vtable_instance_at_spelled_arguments_names_its_instantiation_bodies() {
    let defs = generic_implementor();
    let instance = VtableInstance::of(&instance_type(&[TypeKind::String]), &defs);
    let Some(instance) = instance else {
        panic!("a class implementing a trait takes part in virtual dispatch");
    };
    assert_eq!(instance.symbol(), "miri.Impl$String.$vtable");
    assert_eq!(
        slot_target_names(
            instance.slot_targets(LayoutScope::closed(&defs, CountedAggregates::SHIPPED))
        ),
        vec![
            ("describe", Some("miri.Impl$String.describe".to_string())),
            ("name", Some("miri.Impl$String.name".to_string())),
        ],
    );
    let at_int = VtableInstance::of(&instance_type(&[TypeKind::Int]), &defs);
    assert_eq!(
        at_int.map(|instance| instance.symbol()),
        Some("miri.Impl$int.$vtable".to_string()),
    );
}

/// An instance built where its arguments have no spelling points at the
/// class's bare vtable, whose slots name the shared bodies.
#[test]
fn vtable_instance_without_spelled_arguments_names_the_shared_bodies() {
    let defs = generic_implementor();
    let bare = Type::new(TypeKind::Custom("Impl".to_string(), None), span());
    let Some(instance) = VtableInstance::of(&bare, &defs) else {
        panic!("a class implementing a trait takes part in virtual dispatch");
    };
    assert_eq!(instance.symbol(), "miri.Impl.$vtable");
    assert_eq!(
        slot_target_names(
            instance.slot_targets(LayoutScope::closed(&defs, CountedAggregates::SHIPPED))
        ),
        vec![
            ("describe", Some("miri.Op.describe".to_string())),
            ("name", Some("miri.Impl.name".to_string())),
        ],
    );
}

/// A type that names no class in virtual dispatch has no vtable.
#[test]
fn vtable_instance_is_none_for_a_class_outside_virtual_dispatch() {
    let plain = class("Plain", None, &[], &[], false);
    let defs = make_defs([("Plain".to_string(), TypeDefinition::Class(plain))]);
    let ty = Type::new(TypeKind::Custom("Plain".to_string(), None), span());
    assert_eq!(VtableInstance::of(&ty, &defs), None);
    assert_eq!(VtableInstance::of(&void_type(), &defs), None);
}

/// `trait B<T> extends A<T>` with the default in `A`: a class implementing
/// `B` reaches it through the parent-trait chain.
#[test]
fn resolve_vtable_method_finds_a_default_through_a_parent_trait() {
    let parent = trait_def("A", &[], &[("who", method(false, false))]);
    let child = trait_def("B", &["A"], &[]);
    let impl_class = class("Impl", None, &["B"], &[], false);
    let generic_impl = generic(class("GenericImpl", None, &["B"], &[], false), "T");
    let defs = make_defs([
        ("A".to_string(), TypeDefinition::Trait(parent)),
        ("B".to_string(), TypeDefinition::Trait(child)),
        ("Impl".to_string(), TypeDefinition::Class(impl_class)),
        (
            "GenericImpl".to_string(),
            TypeDefinition::Class(generic_impl),
        ),
    ]);
    assert_eq!(
        resolve_vtable_method("Impl", "who", &defs).map(|symbol| symbol.link_name()),
        Some("miri.Impl.who".to_string()),
    );
    assert_eq!(
        resolve_vtable_method("GenericImpl", "who", &defs).map(|symbol| symbol.link_name()),
        Some("miri.A.who".to_string()),
    );
}

/// Two traits defaulting one method: the first the class lists supplies it,
/// and a vtable slot of a generic class names that same trait's body.
#[test]
fn inherited_trait_default_prefers_the_first_listed_trait() {
    let first = trait_def("First", &[], &[("who", method(false, false))]);
    let second = trait_def("Second", &[], &[("who", method(false, false))]);
    let boxed = generic(class("Box", None, &["First", "Second"], &[], false), "U");
    let defs = make_defs([
        ("First".to_string(), TypeDefinition::Trait(first)),
        ("Second".to_string(), TypeDefinition::Trait(second)),
        ("Box".to_string(), TypeDefinition::Class(boxed)),
    ]);
    assert!(matches!(
        inherited_trait_default(&defs, "Box", "who"),
        Some(TraitDefault {
            trait_name: "First",
            ..
        })
    ));
    assert_eq!(
        resolve_vtable_method("Box", "who", &defs).map(|symbol| symbol.link_name()),
        Some("miri.First.who".to_string()),
    );
}

/// An abstract class inheriting a trait's default `drop` releases through a
/// thunk naming the trait's shared body.
#[test]
fn synthesized_references_names_the_drop_hook_an_abstract_class_inherits() {
    let closer = trait_def("Closer", &[], &[("drop", method(false, false))]);
    let base = class("A", None, &["Closer"], &[], true);
    let defs = make_defs([
        ("Closer".to_string(), TypeDefinition::Trait(closer)),
        ("A".to_string(), TypeDefinition::Class(base)),
    ]);
    assert!(synthesized_references(&defs)
        .iter()
        .any(|symbol| symbol.link_name() == "miri.Closer.drop"));
}

/// A method the chain declares names its declaring class; one it does not
/// names the receiver's own symbol.
#[test]
fn method_symbol_names_the_declaring_class_else_the_type_itself() {
    let base = class("Base", None, &[], &[("area", method(false, false))], false);
    let sub = class("Sub", Some("Base"), &[], &[], false);
    let defs = make_defs([
        ("Base".to_string(), TypeDefinition::Class(base)),
        ("Sub".to_string(), TypeDefinition::Class(sub)),
    ]);
    assert_eq!(
        method_symbol(&defs, "Sub", "area").link_name(),
        "miri.Base.area"
    );
    assert_eq!(
        method_symbol(&defs, "Sub", "clone").link_name(),
        "miri.Sub.clone"
    );
}

/// `equals` matching an `Item` against another, as a container's thunk
/// calls it once the type checker records it as the class's equality.
fn element_equals() -> MethodInfo {
    let item = Type::new(TypeKind::Custom("Item".to_string(), None), span());
    MethodInfo {
        params: vec![("other".to_string(), item)],
        is_out_flags: vec![false],
        guards: Vec::new(),
        return_type: Type::new(TypeKind::Boolean, span()),
        ..method(false, false)
    }
}

/// `item` beside the two traits a container asks `compare` and `clone` of,
/// the second marked the copy trait.
fn defs_with_item(item: ClassDefinition) -> HashMap<String, TypeDefinition> {
    let copy_trait = TraitDefinition {
        is_copy_trait: true,
        ..trait_def("Cloneable", &[], &[])
    };
    make_defs([
        ("Item".to_string(), TypeDefinition::Class(item)),
        (
            "Comparable".to_string(),
            TypeDefinition::Trait(trait_def("Comparable", &[], &[])),
        ),
        ("Cloneable".to_string(), TypeDefinition::Trait(copy_trait)),
    ])
}

/// Every body a container's thunk calls on a class element is a body
/// codegen names without a MIR call: the `compare` of a `Comparable`
/// class, the `clone` of a `Cloneable` one, and an `equals` matching an
/// element against another.
#[test]
fn synthesized_references_names_each_body_a_thunk_calls() {
    let methods = [
        ("compare", method(false, false)),
        ("clone", method(false, false)),
        ("equals", element_equals()),
    ];
    let item = ClassDefinition {
        has_equality: true,
        ..class("Item", None, &["Comparable", "Cloneable"], &methods, false)
    };
    let symbols = synthesized_references(&defs_with_item(item));
    for name in ["compare", "clone", "equals"] {
        assert!(
            symbols
                .iter()
                .any(|symbol| symbol.link_name() == format!("miri.Item.{name}")),
            "{name}: {symbols:?}"
        );
    }
}

/// A method merely named like one a thunk calls is not named: `compare`
/// and `clone` of a class implementing neither trait, and an `equals` that
/// does not match an element against another.
#[test]
fn synthesized_references_skips_a_method_only_named_like_a_thunk_body() {
    let methods: Vec<(&str, MethodInfo)> = ELEMENT_METHOD_NAMES
        .into_iter()
        .chain(["clone"])
        .map(|name| (name, method(false, false)))
        .collect();
    let item = class("Item", None, &[], &methods, false);
    let symbols = synthesized_references(&defs_with_item(item));
    assert!(
        !(symbols.iter()).any(|symbol| symbol.link_name().starts_with("miri.Item.")),
        "{symbols:?}"
    );
}

fn instantiation_kind(source: &str, class: &str, method: &str, param: &str) -> Option<TypeKind> {
    let result = crate::type_checker::utils::type_checker_result(source);
    let class_subs = HashMap::from([("T".to_string(), Type::new(TypeKind::Float, span()))]);
    instantiation_substitution(&result.type_checker, class, method, &class_subs)
        .get(param)
        .map(|ty| ty.kind.clone())
}

const NAME_SHARING_SOURCE: &str = "
trait Op<T>
    fn keep(a T) T
        return a

class Box<T> implements Op<int>
    v T
    fn value() T
        return self.v
";

/// A default reads the trait's parameter at the clause's pin even where the
/// class names its own parameter the same.
#[test]
fn instantiation_substitution_reads_a_default_at_the_trait_pin() {
    let kind = instantiation_kind(NAME_SHARING_SOURCE, "Box", "keep", "T");
    assert_eq!(kind, Some(TypeKind::Int));
}

/// A method the class declares reads the class's own instantiation.
#[test]
fn instantiation_substitution_reads_a_declared_method_at_the_instantiation() {
    let kind = instantiation_kind(NAME_SHARING_SOURCE, "Box", "value", "T");
    assert_eq!(kind, Some(TypeKind::Float));
}

/// `Child extends Base implements Named`, where `Base` declares `name` with a
/// body and `Named` supplies a default `name`.
fn base_body_under_subclass_default() -> HashMap<String, TypeDefinition> {
    let named = trait_def("Named", &[], &[("name", method(false, false))]);
    let base = class("Base", None, &[], &[("name", method(false, false))], false);
    let child = class("Child", Some("Base"), &["Named"], &[], false);
    make_defs([
        ("Named".to_string(), TypeDefinition::Trait(named)),
        ("Base".to_string(), TypeDefinition::Class(base)),
        ("Child".to_string(), TypeDefinition::Class(child)),
    ])
}

#[test]
fn resolve_method_source_prefers_a_base_body_over_a_subclass_trait_default() {
    let defs = base_body_under_subclass_default();
    assert!(matches!(
        resolve_method_source(&defs, "Child", "name"),
        Some(MethodSource::Declared { class: "Base", .. })
    ));
}

#[test]
fn resolve_method_source_fills_an_abstract_declaration_with_a_default() {
    let named = trait_def("Named", &[], &[("name", method(false, false))]);
    let base = class("Base", None, &[], &[("name", method(true, false))], true);
    let child = class("Child", Some("Base"), &["Named"], &[], false);
    let defs = make_defs([
        ("Named".to_string(), TypeDefinition::Trait(named)),
        ("Base".to_string(), TypeDefinition::Class(base)),
        ("Child".to_string(), TypeDefinition::Class(child)),
    ]);
    assert!(matches!(
        resolve_method_source(&defs, "Child", "name"),
        Some(MethodSource::Default(TraitDefault {
            class_level: "Child",
            trait_name: "Named",
            ..
        }))
    ));
}

#[test]
fn resolve_method_source_reports_an_abstract_declaration_without_a_default() {
    let base = class("Base", None, &[], &[("name", method(true, false))], true);
    let child = class("Child", Some("Base"), &[], &[], false);
    let defs = make_defs([
        ("Base".to_string(), TypeDefinition::Class(base)),
        ("Child".to_string(), TypeDefinition::Class(child)),
    ]);
    assert!(matches!(
        resolve_method_source(&defs, "Child", "name"),
        Some(MethodSource::AbstractOnly { class: "Base", .. })
    ));
    assert!(resolve_method_source(&defs, "Child", "missing").is_none());
}

#[test]
fn a_default_a_base_body_shadows_is_compiled_under_no_class() {
    let defs = base_body_under_subclass_default();
    assert!(own_trait_defaults(&defs, "Child").is_empty());
    assert!(inherited_trait_defaults(&defs, "Child").is_empty());
}

#[test]
fn resolve_vtable_method_names_a_base_body_over_a_subclass_default() {
    let defs = base_body_under_subclass_default();
    assert_eq!(
        resolve_vtable_method("Child", "name", &defs).map(|symbol| symbol.link_name()),
        Some("miri.Base.name".to_string()),
    );
    assert_eq!(
        method_symbol(&defs, "Child", "name").link_name(),
        "miri.Base.name".to_string()
    );
}

/// `class Base` with `m` and `keep`, `class Derived extends Base` overriding
/// `m` alone.
fn concrete_chain() -> HashMap<String, TypeDefinition> {
    let base = class(
        "Base",
        None,
        &[],
        &[("m", method(false, false)), ("keep", method(false, false))],
        false,
    );
    let derived = class(
        "Derived",
        Some("Base"),
        &[],
        &[("m", method(false, false))],
        false,
    );
    make_defs([
        ("Base".to_string(), TypeDefinition::Class(base)),
        ("Derived".to_string(), TypeDefinition::Class(derived)),
    ])
}

/// A concrete method a subclass overrides takes a slot; one no subclass
/// overrides stays static.
#[test]
fn vtable_layout_gives_an_overridden_concrete_method_a_slot() {
    let defs = concrete_chain();
    let layout = VtableLayout::of(&defs);
    assert_eq!(layout.slot("Base", "m"), Some(1));
    assert_eq!(layout.slot("Base", "keep"), None);
    assert_eq!(layout.slot_count(), 2);
}

/// A call on a concrete base receiver reads the slot of a method a subclass
/// overrides; a call on the leaf, which nothing extends, stays static.
#[test]
fn vtable_slot_index_dispatches_a_concrete_receiver_only_where_a_subclass_overrides() {
    let defs = concrete_chain();
    assert_eq!(slot_of("Base", "m", &defs), Some(1));
    assert_eq!(slot_of("Base", "keep", &defs), None);
    assert_eq!(slot_of("Derived", "m", &defs), None);
}

/// Each class of the chain fills the overridden slot with its own body.
#[test]
fn collect_vtable_methods_lists_an_overridden_concrete_method() {
    let defs = concrete_chain();
    assert_eq!(collect_vtable_methods("Base", &defs), vec!["m"]);
    assert_eq!(collect_vtable_methods("Derived", &defs), vec!["m"]);
    assert_eq!(
        resolve_vtable_method("Base", "m", &defs).map(|symbol| symbol.link_name()),
        Some("miri.Base.m".to_string()),
    );
}

/// A class another class extends carries a vtable, so a receiver typed as it
/// can read one from an instance of the base itself.
#[test]
fn vtable_instance_is_some_for_a_class_another_class_extends() {
    let defs = concrete_chain();
    let ty = Type::new(TypeKind::Custom("Base".to_string(), None), span());
    assert!(VtableInstance::of(&ty, &defs).is_some());
}

/// Each slot's method with the link name of the body it names.
fn slot_target_names(
    targets: Vec<(&str, Option<miri::mir::symbol::Symbol>)>,
) -> Vec<(&str, Option<String>)> {
    targets
        .into_iter()
        .map(|(method, target)| (method, target.map(|symbol| symbol.link_name())))
        .collect()
}

/// An enum's drop hook is a body codegen names without a MIR call when the
/// enum declares no parameters. A generic enum's shared hook reads them
/// open, and every release runs its instantiation's hook instead, so it is
/// not named.
#[test]
fn synthesized_references_names_the_shared_hook_of_every_enum_its_shared_drop_thunk_runs() {
    let result = crate::type_checker::utils::type_checker_result(
        "
enum Plain
    A
    fn drop(self)
        return

enum Guard<T>
    Held(T)
    Empty
    fn drop(self)
        return
",
    );
    let symbols = synthesized_references(result.type_checker.type_definitions());
    let names: Vec<String> = symbols.iter().map(|symbol| symbol.link_name()).collect();
    assert!(
        names.iter().any(|name| name == "miri.Plain.drop"),
        "{names:?}"
    );
    assert!(
        names.iter().any(|name| name == "miri.Guard.drop"),
        "{names:?}"
    );
}

/// A generic class's own drop hook reads its parameters open and is listed;
/// a hook a class declaring no parameters runs, whether its own or one a
/// generic class inherits from it, is compiled anyway and is not.
#[test]
fn open_drop_hooks_lists_the_shared_hook_of_a_generic_class_alone() {
    let result = crate::type_checker::utils::type_checker_result(
        "
class Plain
    var id int
    fn drop(self)
        return

class Box<T>
    var value T
    fn drop(self)
        return

class Wrapped<T> extends Plain
    var value T

fn main()
    return
",
    );
    let definitions = result.type_checker.type_definitions();
    let hooks: Vec<(String, String)> = open_drop_hooks(definitions)
        .into_iter()
        .map(|(class, hook)| (class.to_string(), hook.link_name()))
        .collect();
    assert_eq!(hooks.len(), 1, "{hooks:?}");
    assert_eq!(hooks[0].0, "Box", "{hooks:?}");
    assert!(hooks[0].1.ends_with("Box.drop"), "{hooks:?}");
}
