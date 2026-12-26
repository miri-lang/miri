// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Where the body of a method a generic class inherits is compiled.
//!
//! A class that inherits a method gets no copy of it: the body belongs to the
//! ancestor that declares it and is monomorphized once per instantiation of
//! *that* ancestor. So a call on `Child<String>` to an `equals` declared by
//! `Base` reaches `Base`'s body at `Base`'s own type arguments, which the
//! `extends` clause maps from the child's.
//!
//! Every place that names such a body — the MIR call site, the operator
//! callee, the container's element thunk, and the pipeline that decides which
//! instantiation bodies to lower — asks here, so they cannot drift onto
//! different symbols for one body.

use crate::ast::types::Type;
use crate::type_checker::context::{resolve_method_source, MethodSource, TypeDefinition};
pub(crate) use crate::type_checker::substitution::base_class_instantiation;
use crate::type_checker::substitution::{ancestry_pins, apply_generic_sub, class_substitution};

use std::collections::HashMap;

/// One class, instantiated at concrete type arguments.
pub(crate) type ClassInstantiation = (String, Vec<Type>);

/// The class whose body `class_name` runs for `method_name`, and the type
/// arguments that class is instantiated at when `class_name` carries
/// `type_args`.
///
/// The class is the one [`resolve_method_source`] names: the nearest class in
/// the chain giving the method a body, else the nearest whose trait clauses
/// supply the default — a default is re-lowered once per implementing class,
/// under that class's symbol, so the class owns that body as much as a written
/// method; a default generated over the fields of the class running it is
/// that class's own ([`TraitDefault::owner`]). A body an abstract class
/// declares is likewise copied into each concrete class, so a concrete
/// `class_name` owns it. Returns `class_name` and `type_args` unchanged when
/// that is the class itself. `None` when nothing in the chain declares the
/// method, or when a link's `extends` arguments do not fill the parent's
/// generic parameters — there is no instantiation to name in either case.
///
/// [`TraitDefault::owner`]: crate::type_checker::context::TraitDefault::owner
pub(crate) fn declaring_class_instantiation(
    type_definitions: &HashMap<String, TypeDefinition>,
    class_name: &str,
    type_args: &[Type],
    method_name: &str,
) -> Option<ClassInstantiation> {
    let owner = match resolve_method_source(type_definitions, class_name, method_name)? {
        MethodSource::Declared { class, .. } | MethodSource::AbstractOnly { class, .. } => {
            // A concrete class compiles its own copy of a body an abstract
            // class declares, as static dispatch names it, so the copy is
            // instantiated at the class's own arguments.
            if is_abstract_class(type_definitions, class)
                && !is_abstract_class(type_definitions, class_name)
            {
                class_name
            } else {
                class
            }
        }
        MethodSource::Default(default) => default.owner(class_name),
    };
    let mut current = class_name.to_string();
    let mut current_args = type_args.to_vec();

    // A circular `extends` is reported where the class is declared; bounding
    // the walk by the number of definitions keeps this from hanging before the
    // report is produced.
    for _ in 0..type_definitions.len() {
        if current == owner {
            return Some((current, current_args));
        }
        let (base, base_args) =
            base_class_instantiation(type_definitions, &current, &current_args)?;
        current = base;
        current_args = base_args;
    }
    None
}

/// Whether `name` is an abstract class.
fn is_abstract_class(type_definitions: &HashMap<String, TypeDefinition>, name: &str) -> bool {
    matches!(type_definitions.get(name), Some(TypeDefinition::Class(class)) if class.is_abstract)
}

/// The type each field of an instance of `class_name` at `type_args` is stored
/// at, in the order [`collect_class_fields_all`] lists them.
///
/// A field is written in the parameters of the class that *declares* it, and a
/// class reaches its parent's parameters through its own `extends` clause. So
/// each ancestor's fields are substituted by the arguments that ancestor is
/// reached at — `class Child extends Base<String>` stores `Base`'s `value T` as
/// a `String` although the child carries no parameter — and never by the
/// arguments of the class furthest down, whose parameters may share a name with
/// the parent's and mean something else entirely.
///
/// Each link is read by [`base_class_pins`], as the type checker reads it for
/// a constructor's arguments and an inherited body
/// (`TypeChecker::inherited_body_substitution`), so the checker accepts a
/// value at the type this stores it at. A clause argument nothing pins is left
/// out of both alike: `class Kid<U> extends Base<int, U>` reached at no
/// arguments still stores `Base`'s first field as an `int`.
///
/// [`base_class_pins`]: crate::type_checker::substitution::base_class_pins
///
/// [`collect_class_fields_all`]: crate::type_checker::context::collect_class_fields_all
pub(crate) fn instantiated_field_types(
    type_definitions: &HashMap<String, TypeDefinition>,
    class_name: &str,
    type_args: &[Type],
) -> Vec<Type> {
    let Some(TypeDefinition::Class(class_def)) = type_definitions.get(class_name) else {
        return Vec::new();
    };
    let own = class_substitution(class_def, type_args).unwrap_or_default();
    ancestry_pins(type_definitions, class_name, own)
        .iter()
        .rev()
        .flat_map(|(class_def, pins)| {
            (class_def.fields.iter()).map(move |(_, field)| apply_generic_sub(&field.ty, pins))
        })
        .collect()
}

/// The type each field of `class_name` is declared at, written in
/// `class_name`'s **own** type parameters, in the order
/// [`collect_class_fields_all`] lists them.
///
/// An ancestor declares its fields in its own parameters, and the `extends`
/// clause says what those are bound to. A caller holding no concrete arguments
/// — the shared body of a generic class, or the table a reference-counting pass
/// reads a field projection through — still has to follow that binding: in
/// `class Child<X, Y> extends Base<Y, X>` the inherited `left`, declared `A`,
/// is a `Y`, and reading it as `A` names a parameter the child does not have.
///
/// [`collect_class_fields_all`]: crate::type_checker::context::collect_class_fields_all
pub(crate) fn declared_field_types(
    type_definitions: &HashMap<String, TypeDefinition>,
    class_name: &str,
) -> Vec<Type> {
    let own_args = own_parameters_as_arguments(type_definitions, class_name);
    instantiated_field_types(type_definitions, class_name, &own_args)
}

/// `class_name`'s own type parameters, spelled as the type arguments an
/// instance of it at itself would carry. Empty for a class declaring none.
pub(crate) fn own_parameters_as_arguments(
    type_definitions: &HashMap<String, TypeDefinition>,
    class_name: &str,
) -> Vec<Type> {
    own_parameters(type_definitions, class_name)
        .iter()
        .map(open_parameter)
        .collect()
}

/// `class_name`'s own type parameters, each bound to itself as an open
/// parameter. Empty for a class declaring none.
///
/// A generic class's bare copy of an inherited default reads the trait's
/// parameters through the class's clauses: `class Base<U> implements Op<U>`
/// binds the trait's `T` to the class's open `U`. Left unbound instead, `T`
/// names no parameter of the class, and a local declared at it is lowered as a
/// value of an unknown named type that owns a reference.
pub(crate) fn own_parameters_left_open(
    type_definitions: &HashMap<String, TypeDefinition>,
    class_name: &str,
) -> HashMap<String, Type> {
    own_parameters(type_definitions, class_name)
        .iter()
        .map(|param| (param.name.clone(), open_parameter(param)))
        .collect()
}

/// The type parameters `class_name` declares, none for a class declaring none.
fn own_parameters<'td>(
    type_definitions: &'td HashMap<String, TypeDefinition>,
    class_name: &str,
) -> &'td [crate::type_checker::context::GenericDefinition] {
    match type_definitions.get(class_name) {
        Some(TypeDefinition::Class(class_def)) => class_def.generics.as_deref().unwrap_or_default(),
        Some(
            TypeDefinition::Struct(_)
            | TypeDefinition::Enum(_)
            | TypeDefinition::Trait(_)
            | TypeDefinition::Generic(_)
            | TypeDefinition::Alias(_),
        )
        | None => &[],
    }
}

/// `param` as the open type it stands for inside its class, carrying the
/// bounds it is declared with.
fn open_parameter(param: &crate::type_checker::context::GenericDefinition) -> Type {
    Type::new(
        crate::ast::types::TypeKind::Generic(param.name.clone(), param.bounds.clone()),
        crate::error::syntax::Span::new(0, 0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::types::TypeKind;
    use crate::ast::MemberVisibility;
    use crate::error::syntax::Span;
    use crate::type_checker::context::{ClassDefinition, GenericDefinition, MethodInfo};

    use std::collections::BTreeMap;

    fn span() -> Span {
        Span::new(0, 0)
    }

    fn generic_param(name: &str) -> GenericDefinition {
        GenericDefinition::unbounded(name.to_string())
    }

    fn generic_type(name: &str) -> Type {
        Type::new(
            TypeKind::Generic(name.to_string(), crate::ast::bounds::Bounds::none()),
            span(),
        )
    }

    fn string_type() -> Type {
        Type::new(TypeKind::String, span())
    }

    fn method() -> MethodInfo {
        MethodInfo {
            generics: Vec::new(),
            params: Vec::new(),
            is_out_flags: Vec::new(),
            guards: Vec::new(),
            return_type: Type::new(TypeKind::Boolean, span()),
            visibility: MemberVisibility::Public,
            is_constructor: false,
            is_abstract: false,
            is_static: false,
            attributes: Vec::new(),
        }
    }

    /// A generic class, optionally extending `base` at `base_args` and
    /// optionally declaring `equals`.
    fn class(
        name: &str,
        params: &[&str],
        base: Option<(&str, Vec<Type>)>,
        declares_equals: bool,
    ) -> ClassDefinition {
        let (base_class, base_class_args) = match base {
            Some((base_name, args)) => (Some(base_name.to_string()), Some(args)),
            None => (None, None),
        };
        let mut methods = BTreeMap::new();
        if declares_equals {
            methods.insert("equals".to_string(), method());
        }
        ClassDefinition {
            name: name.to_string(),
            generics: Some(params.iter().map(|p| generic_param(p)).collect()),
            base_class,
            base_class_args,
            traits: Vec::new(),
            trait_args: HashMap::new(),
            fields: Vec::new(),
            methods,
            module: String::new(),
            is_abstract: false,
            runtime_settled_methods: std::collections::BTreeSet::new(),
            has_equality: false,
        }
    }

    fn definitions(classes: Vec<ClassDefinition>) -> HashMap<String, TypeDefinition> {
        classes
            .into_iter()
            .map(|def| (def.name.clone(), TypeDefinition::Class(def)))
            .collect()
    }

    #[test]
    fn a_class_declaring_the_method_is_its_own_declaring_instantiation() {
        let defs = definitions(vec![class("Base", &["T"], None, true)]);
        let found =
            declaring_class_instantiation(&defs, "Base", &[string_type()], "equals").unwrap();
        assert_eq!(found.0, "Base");
        assert_eq!(found.1[0].kind, TypeKind::String);
    }

    #[test]
    fn an_inherited_method_is_declared_by_the_parent_at_the_same_arguments() {
        let defs = definitions(vec![
            class("Base", &["T"], None, true),
            class(
                "Child",
                &["T"],
                Some(("Base", vec![generic_type("T")])),
                false,
            ),
        ]);
        let found =
            declaring_class_instantiation(&defs, "Child", &[string_type()], "equals").unwrap();
        assert_eq!(found.0, "Base");
        assert_eq!(found.1[0].kind, TypeKind::String);
    }

    #[test]
    fn parent_arguments_are_remapped_through_the_extends_clause() {
        let list_of_u = Type::new(
            TypeKind::List(Box::new(
                crate::type_checker::TypeChecker::new().create_type_argument(generic_type("U")),
            )),
            span(),
        );
        let defs = definitions(vec![
            class("Base", &["T"], None, true),
            class("Child", &["U"], Some(("Base", vec![list_of_u])), false),
        ]);
        let found =
            declaring_class_instantiation(&defs, "Child", &[string_type()], "equals").unwrap();
        assert_eq!(found.0, "Base");
        assert!(matches!(found.1[0].kind, TypeKind::List(_)));
        assert_eq!(
            crate::mir::symbol::Symbol::function(
                &crate::type_checker::ModuleId::Program,
                "Base",
                &found.1
            )
            .link_name(),
            "miri.Base$List_String"
        );
    }

    #[test]
    fn a_swapped_extends_clause_reorders_the_parent_arguments() {
        let defs = definitions(vec![
            class("Base", &["A", "B"], None, true),
            class(
                "Child",
                &["X", "Y"],
                Some(("Base", vec![generic_type("Y"), generic_type("X")])),
                false,
            ),
        ]);
        let int = Type::new(TypeKind::Int, span());
        let found =
            declaring_class_instantiation(&defs, "Child", &[int, string_type()], "equals").unwrap();
        assert_eq!(found.0, "Base");
        assert_eq!(found.1[0].kind, TypeKind::String);
        assert_eq!(found.1[1].kind, TypeKind::Int);
    }

    #[test]
    fn a_grandparent_declaring_the_method_is_reached_through_the_chain() {
        let defs = definitions(vec![
            class("Base", &["T"], None, true),
            class(
                "Middle",
                &["T"],
                Some(("Base", vec![generic_type("T")])),
                false,
            ),
            class(
                "Leaf",
                &["T"],
                Some(("Middle", vec![generic_type("T")])),
                false,
            ),
        ]);
        let found =
            declaring_class_instantiation(&defs, "Leaf", &[string_type()], "equals").unwrap();
        assert_eq!(found.0, "Base");
        assert_eq!(found.1[0].kind, TypeKind::String);
    }

    #[test]
    fn no_class_in_the_chain_declaring_the_method_names_no_instantiation() {
        let defs = definitions(vec![
            class("Base", &["T"], None, false),
            class(
                "Child",
                &["T"],
                Some(("Base", vec![generic_type("T")])),
                false,
            ),
        ]);
        assert!(
            declaring_class_instantiation(&defs, "Child", &[string_type()], "equals").is_none()
        );
    }

    /// `class_def` with one field named `value` at `field_ty`.
    fn with_field(mut class_def: ClassDefinition, field_ty: Type) -> ClassDefinition {
        class_def.fields.push((
            "value".to_string(),
            crate::type_checker::context::FieldInfo {
                ty: field_ty,
                mutable: false,
                visibility: MemberVisibility::Public,
                initializer: None,
            },
        ));
        class_def
    }

    fn custom_type(name: &str) -> Type {
        Type::new(TypeKind::Custom(name.to_string(), None), span())
    }

    fn list_of(element: Type) -> Type {
        Type::new(
            TypeKind::List(Box::new(
                crate::type_checker::TypeChecker::new().create_type_argument(element),
            )),
            span(),
        )
    }

    #[test]
    fn a_field_resolves_to_the_argument_at_its_parameter_position() {
        let mut pair = class("Pair", &["K", "V"], None, false);
        pair = with_field(pair, generic_type("V"));
        let defs = definitions(vec![pair]);
        let int = Type::new(TypeKind::Int, span());

        let fields = instantiated_field_types(&defs, "Pair", &[string_type(), int]);

        assert_eq!(fields[0].kind, TypeKind::Int);
    }

    #[test]
    fn a_field_spelled_as_a_bare_custom_name_also_resolves() {
        // A field declared `value T` can reach lowering as `Custom("T", None)`
        // rather than `Generic("T")`; both spellings must resolve identically.
        let box_def = with_field(class("Box", &["T"], None, false), custom_type("T"));
        let defs = definitions(vec![box_def]);

        let fields = instantiated_field_types(&defs, "Box", &[string_type()]);

        assert_eq!(fields[0].kind, TypeKind::String);
    }

    #[test]
    fn an_element_type_nested_in_a_collection_field_resolves() {
        // `items [T]` is what a collection-backed generic class declares. The
        // element type has to be substituted too, or the list is dropped
        // without ever releasing what it holds.
        let box_def = with_field(
            class("Box", &["T"], None, false),
            list_of(generic_type("T")),
        );
        let defs = definitions(vec![box_def]);

        let fields = instantiated_field_types(&defs, "Box", &[string_type()]);

        let TypeKind::List(element) = &fields[0].kind else {
            panic!("expected a list field, got {:?}", fields[0].kind);
        };
        let crate::ast::type_arguments::TypeArgKind::Type(element, _) = &element.node else {
            panic!("expected a resolved element type argument");
        };
        assert_eq!(element.kind, TypeKind::String);
    }

    #[test]
    fn a_field_naming_a_non_parameter_type_is_left_as_written() {
        let box_def = with_field(class("Box", &["T"], None, false), custom_type("Widget"));
        let defs = definitions(vec![box_def]);

        let fields = instantiated_field_types(&defs, "Box", &[string_type()]);

        assert_eq!(fields[0].kind, custom_type("Widget").kind);
    }

    #[test]
    fn a_field_reached_without_arguments_is_left_as_written() {
        // The shared bare-name drop thunk carries no arguments; the field stays
        // spelled as its parameter rather than being guessed at.
        let box_def = with_field(class("Box", &["T"], None, false), generic_type("T"));
        let defs = definitions(vec![box_def]);

        let fields = instantiated_field_types(&defs, "Box", &[]);

        assert_eq!(fields[0].kind, generic_type("T").kind);
    }

    #[test]
    fn an_inherited_field_resolves_to_what_the_extends_clause_pins() {
        let base = with_field(class("Base", &["T"], None, false), generic_type("T"));
        let mut child = class("Child", &[], Some(("Base", vec![string_type()])), false);
        child.generics = None;
        let defs = definitions(vec![base, child]);

        let fields = instantiated_field_types(&defs, "Child", &[]);

        assert_eq!(fields.len(), 1);
        assert_eq!(fields[0].kind, TypeKind::String);
    }

    #[test]
    fn an_inherited_field_is_substituted_by_the_parents_arguments_not_the_childs() {
        // Both classes name their parameter `T`, and the clause binds the
        // parent's to something else: a single flat substitution would give the
        // parent's field the child's argument.
        let base = with_field(class("Base", &["T"], None, false), generic_type("T"));
        let int = Type::new(TypeKind::Int, span());
        let child = with_field(
            class("Child", &["T"], Some(("Base", vec![int])), false),
            generic_type("T"),
        );
        let defs = definitions(vec![base, child]);

        let fields = instantiated_field_types(&defs, "Child", &[string_type()]);

        // The parent's fields come first: `collect_class_fields_all` lists the
        // root class's before the ones declared below it.
        assert_eq!(fields[0].kind, TypeKind::Int);
        assert_eq!(fields[1].kind, TypeKind::String);
    }

    #[test]
    fn a_field_of_a_non_generic_ancestor_keeps_its_own_type() {
        let mut base = class("Base", &[], None, false);
        base.generics = None;
        base = with_field(base, string_type());
        let child = with_field(
            class("Child", &["T"], Some(("Base", Vec::new())), false),
            generic_type("T"),
        );
        let defs = definitions(vec![base, child]);

        let int = Type::new(TypeKind::Int, span());
        let fields = instantiated_field_types(&defs, "Child", &[int]);

        assert_eq!(fields.len(), 2);
        assert_eq!(fields[0].kind, TypeKind::String);
        assert_eq!(fields[1].kind, TypeKind::Int);
    }

    #[test]
    fn a_non_generic_parent_names_no_instantiation() {
        let mut base = class("Base", &[], None, true);
        base.generics = None;
        let defs = definitions(vec![
            base,
            class("Child", &["T"], Some(("Base", Vec::new())), false),
        ]);
        assert!(
            declaring_class_instantiation(&defs, "Child", &[string_type()], "equals").is_none()
        );
    }

    /// A checker that has checked `source`, so its type table holds every
    /// class the source declares.
    fn checked(source: &str) -> crate::type_checker::TypeChecker {
        let mut lexer = crate::lexer::Lexer::new(source);
        let mut parser = crate::parser::Parser::new(&mut lexer, source);
        let Ok(mut program) = parser.parse() else {
            panic!("the test source parses");
        };
        let mut checker = crate::type_checker::TypeChecker::new();
        if let Err(error) = checker.check(&mut program) {
            panic!("the test source type-checks: {error:?}");
        }
        checker
    }

    /// The type each field of `class` is stored at when its own parameters are
    /// bound to `args`, read three ways: the field walk lowering stores through,
    /// the inherited-body substitution the checker reads a constructor through,
    /// and the ancestor substitution — each over `Base`'s fields.
    fn base_fields_three_ways(
        checker: &crate::type_checker::TypeChecker,
        class: &str,
        args: &[Type],
    ) -> [Vec<Type>; 3] {
        let defs = &checker.type_table.global_type_definitions;
        let Some(TypeDefinition::Class(class_def)) = defs.get(class) else {
            panic!("`{class}` is a class");
        };
        let Some(TypeDefinition::Class(base_def)) = defs.get("Base") else {
            panic!("`Base` is a class");
        };
        let own = class_substitution(class_def, args).unwrap_or_default();
        let body = checker.inherited_body_substitution(class, "Base", &own);
        let Some(ancestor) = checker.ancestor_substitution(class, args, "Base") else {
            panic!("`Base` is on the chain");
        };
        let read_through = |subs: &HashMap<String, Type>| -> Vec<Type> {
            (base_def.fields.iter())
                .map(|(_, field)| apply_generic_sub(&field.ty, subs))
                .collect()
        };
        let stored = instantiated_field_types(defs, class, args);
        let inherited = stored[..base_def.fields.len()].to_vec();
        [inherited, read_through(&body), read_through(&ancestor)]
    }

    fn kinds(types: &[Type]) -> Vec<TypeKind> {
        types.iter().map(|ty| ty.kind.clone()).collect()
    }

    #[test]
    fn a_clause_argument_nothing_pins_is_left_out_of_every_walk_alike() {
        let checker = checked(
            "class Base<A, B>\n    var a A\n    var b B\n\n\
             class Kid<U> extends Base<int, U>\n    var c int\n",
        );

        let [stored, body, ancestor] = base_fields_three_ways(&checker, "Kid", &[]);

        assert_eq!(stored[0].kind, TypeKind::Int);
        assert!(
            crate::type_checker::generics::generic_parameter_name(&stored[1].kind) == Some("B"),
            "the unpinned field keeps its own parameter, got {:?}",
            stored[1].kind
        );
        assert_eq!(kinds(&body), kinds(&stored));
        assert_eq!(kinds(&ancestor), kinds(&stored));
    }

    #[test]
    fn a_list_clause_argument_is_spelled_as_the_type_table_spells_a_list() {
        let checker = checked(
            "class Base<T>\n    var items T\n\n\
             class Kid<U> extends Base<[U]>\n    var c int\n",
        );

        let [stored, body, ancestor] = base_fields_three_ways(&checker, "Kid", &[string_type()]);

        let TypeKind::Custom(name, Some(element)) = &stored[0].kind else {
            panic!(
                "expected the list spelled by name, got {:?}",
                stored[0].kind
            );
        };
        assert_eq!(name, "List");
        let crate::ast::type_arguments::TypeArgKind::Type(element, _) = &element[0].node else {
            panic!("expected a type element, got {:?}", element[0].node);
        };
        assert_eq!(element.kind, TypeKind::String);
        assert_eq!(kinds(&body), kinds(&stored));
        assert_eq!(kinds(&ancestor), kinds(&stored));
    }

    #[test]
    fn a_value_parameter_inside_a_clause_argument_is_spelled_as_a_written_value() {
        let checker = checked(
            "class Base<T>\n    var items T\n\n\
             class Kid<Size> extends Base<Array<int, Size>>\n    var c int\n",
        );
        let three = crate::type_checker::generics::value_generic_marker_type(
            crate::ast::type_arguments::value_argument(3),
        );

        let [stored, body, ancestor] = base_fields_three_ways(&checker, "Kid", &[three]);

        let TypeKind::Custom(_, Some(args)) = &stored[0].kind else {
            panic!("expected an array, got {:?}", stored[0].kind);
        };
        assert_eq!(
            args[1].node,
            crate::ast::type_arguments::TypeArgKind::Value(
                crate::ast::type_arguments::ValueArg::Int(3)
            )
        );
        assert_eq!(kinds(&body), kinds(&stored));
        assert_eq!(kinds(&ancestor), kinds(&stored));
    }
}
