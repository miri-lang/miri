// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use miri::ast::factory::make_type;
use miri::ast::type_arguments::{type_argument, value_argument};
use miri::ast::types::Type;
use miri::ast::types::{TypeDeclarationKind, TypeKind};
use miri::ast::{Statement, StatementKind};
use miri::error::compiler::CompilerError;
use miri::lexer::Lexer;
use miri::parser::Parser;
use miri::pipeline::{Pipeline, PipelineResult};
use miri::type_checker::context::{
    ClassDefinition, FieldInfo, GenericDefinition, MethodInfo, StructDefinition, TraitDefinition,
    TypeDefinition,
};
use miri::type_checker::utils::{
    has_drop_hook, is_residency_gated_buffer, Instantiations, ResourceTypes,
};
use miri::type_checker::TypeChecker;
use std::collections::{BTreeMap, HashMap};

/// Runs the frontend over `source` and hands back its result, panicking if the
/// source does not type-check. This is the single entry point for tests that
/// need to inspect what the type checker recorded (inferred types, warnings,
/// generic-class instantiations, GPU buffer initializers); they must not build a
/// `Pipeline` themselves, so the coupling to the pipeline API stays in one file.
pub fn type_checker_result(source: &str) -> PipelineResult {
    let pipeline = Pipeline::new();
    match pipeline.frontend(source) {
        Ok(result) => result,
        Err(e) => panic!("Expected success, but got error: {:?}", e),
    }
}

pub fn type_checker_test(source: &str) {
    type_checker_result(source);
}

pub fn type_checker_error_test(source: &str, expected_error: &str) {
    let pipeline = Pipeline::new();
    match pipeline.frontend(source) {
        Ok(_) => panic!("Expected error '{}', but got success", expected_error),
        Err(CompilerError::TypeErrors { errors, .. }) => {
            let found = errors
                .iter()
                .any(|e| e.to_string().contains(expected_error));
            if !found {
                panic!("Expected error '{}', but got: {:?}", expected_error, errors);
            }
        }
        Err(e) => panic!("Expected TypeErrors, but got: {:?}", e),
    }
}

pub fn type_checker_error_with_help_test(source: &str, expected_error: &str, expected_help: &str) {
    let pipeline = Pipeline::new();
    match pipeline.frontend(source) {
        Ok(_) => panic!("Expected error '{}', but got success", expected_error),
        Err(CompilerError::TypeErrors { errors, .. }) => {
            let found = errors.iter().any(|e| {
                e.to_string().contains(expected_error) && format!("{:?}", e).contains(expected_help)
            });
            if !found {
                panic!(
                    "Expected error '{}' with help '{}', but got: {:?}",
                    expected_error, expected_help, errors
                );
            }
        }
        Err(e) => panic!("Expected TypeErrors, but got: {:?}", e),
    }
}

/// Asserts the reported error carries no help line at all.
///
/// `type_checker_error_test` only looks at the message, so it passes even when
/// a wrong suggestion is attached. A negative case — a name no rule should
/// recognise, a hint whose precondition does not hold — needs the absence of
/// help asserted, or the rule under test can start firing everywhere and every
/// test still agrees.
pub fn type_checker_error_without_help_test(source: &str, expected_error: &str) {
    let pipeline = Pipeline::new();
    match pipeline.frontend(source) {
        Ok(_) => panic!("Expected error '{}', but got success", expected_error),
        Err(CompilerError::TypeErrors { errors, .. }) => {
            let matching: Vec<_> = errors
                .iter()
                .filter(|e| e.to_string().contains(expected_error))
                .collect();
            if matching.is_empty() {
                panic!("Expected error '{}', but got: {:?}", expected_error, errors);
            }
            for error in matching {
                assert!(
                    !format!("{:?}", error).contains("help: Some"),
                    "Expected '{}' to carry no help, but got: {:?}",
                    expected_error,
                    error
                );
            }
        }
        Err(e) => panic!("Expected TypeErrors, but got: {:?}", e),
    }
}

pub fn type_checker_errors_test(source: &str, expected_errors: Vec<&str>) {
    let pipeline = Pipeline::new();
    match pipeline.frontend(source) {
        Ok(_) => panic!("Expected errors, but got success"),
        Err(CompilerError::TypeErrors { errors, .. }) => {
            let error_messages: Vec<String> =
                errors.iter().map(|e| e.to_string().clone()).collect();
            for expected in expected_errors {
                if !error_messages.iter().any(|msg| msg.contains(expected)) {
                    panic!(
                        "Expected error '{}' not found. Found: {:?}",
                        expected, error_messages
                    );
                }
            }
        }
        Err(e) => panic!("Expected TypeErrors, but got: {:?}", e),
    }
}

pub fn type_checker_multi_module_test(modules: Vec<(&str, &str)>) {
    let mut type_checker = TypeChecker::new();

    for (module_name, source) in modules {
        type_checker.set_current_module(module_name.to_string());

        let mut lexer = Lexer::new(source);
        let mut parser = Parser::new(&mut lexer, source);
        let mut program = parser.parse().expect("Failed to parse module");

        if let Err(errors) = type_checker.check(&mut program) {
            panic!("Type check failed for module {}: {:?}", module_name, errors);
        }
    }
}

pub fn type_checker_multi_module_error_test(modules: Vec<(&str, &str)>, expected_error: &str) {
    let mut type_checker = TypeChecker::new();
    let mut last_result = Ok(());

    for (module_name, source) in modules {
        type_checker.set_current_module(module_name.to_string());

        let mut lexer = Lexer::new(source);
        let mut parser = Parser::new(&mut lexer, source);
        let mut program = parser.parse().expect("Failed to parse module");

        last_result = type_checker.check(&mut program);
    }

    match last_result {
        Ok(_) => panic!("Expected error '{}', but got success", expected_error),
        Err(errors) => {
            let found = errors
                .iter()
                .any(|e| e.to_string().contains(expected_error));
            if !found {
                panic!("Expected error '{}', but got: {:?}", expected_error, errors);
            }
        }
    }
}

pub fn type_checker_expr_type_test(source: &str, expected_type: Type) {
    let result = type_checker_result(source);

    let last_stmt = result
        .ast
        .body
        .iter()
        .rev()
        .find(|s| match &s.node {
            StatementKind::Empty => false,
            StatementKind::Block(stmts) if stmts.is_empty() => false,
            _ => true,
        })
        .expect("Program is empty or only contains empty statements");

    if let StatementKind::Expression(expr) = &last_stmt.node {
        let actual_type = result
            .type_checker
            .get_type(expr.id)
            .expect("Type not found for expression");
        assert_eq!(
            actual_type, &expected_type,
            "Type mismatch for expression '{}'",
            source
        );
    } else {
        panic!(
            "Last statement is not an expression in '{}'. Found: {:?}",
            source, last_stmt
        );
    }
}

pub fn type_checker_exprs_type_test(cases: Vec<(&str, Type)>) {
    for (source, expected_type) in cases {
        type_checker_expr_type_test(source, expected_type);
    }
}

fn find_variable_type_in_statement(
    stmt: &Statement,
    var_name: &str,
    type_checker: &TypeChecker,
) -> Option<Type> {
    match &stmt.node {
        StatementKind::Variable(decls, _) => {
            for decl in decls {
                if decl.name == var_name {
                    if let Some(init) = &decl.initializer {
                        return type_checker.get_type(init.id).cloned();
                    }
                }
            }
            None
        }
        StatementKind::Block(stmts) => {
            find_variable_type_in_statements(stmts, var_name, type_checker)
        }
        StatementKind::If(_, then_block, else_block, _) => {
            find_variable_type_in_statement(then_block, var_name, type_checker).or_else(|| {
                else_block
                    .as_ref()
                    .and_then(|s| find_variable_type_in_statement(s, var_name, type_checker))
            })
        }
        StatementKind::While(_, body, _) => {
            find_variable_type_in_statement(body, var_name, type_checker)
        }
        StatementKind::For(_, _, body) => {
            find_variable_type_in_statement(body, var_name, type_checker)
        }
        StatementKind::FunctionDeclaration(func) => func
            .body
            .as_ref()
            .and_then(|b| find_variable_type_in_statement(b, var_name, type_checker)),
        _ => None,
    }
}

fn find_variable_type_in_statements(
    stmts: &[Statement],
    var_name: &str,
    type_checker: &TypeChecker,
) -> Option<Type> {
    for stmt in stmts {
        if let Some(ty) = find_variable_type_in_statement(stmt, var_name, type_checker) {
            return Some(ty);
        }
    }
    None
}

pub fn type_checker_vars_type_test(source: &str, expected_types: Vec<(&str, Type)>) {
    let result = type_checker_result(source);

    for (var_name, expected_type) in expected_types {
        let actual_type = if let Some(ty) = result.type_checker.get_variable_type(var_name) {
            Some(ty.clone())
        } else {
            find_variable_type_in_statements(&result.ast.body, var_name, &result.type_checker)
        };

        if let Some(ty) = actual_type {
            assert_eq!(
                &ty, &expected_type,
                "Type mismatch for variable '{}'",
                var_name
            );
        } else {
            panic!("Variable '{}' not found or has no initializer", var_name);
        }
    }
}
pub fn type_checker_const_type_test(source: &str, expected_types: Vec<(&str, Type)>) {
    let result = type_checker_result(source);

    for (var_name, expected_type) in expected_types {
        let actual_type = if let Some(ty) = result.type_checker.get_variable_type(var_name) {
            Some(ty.clone())
        } else {
            find_variable_type_in_statements(&result.ast.body, var_name, &result.type_checker)
        };

        if let Some(ty) = actual_type {
            assert_eq!(
                &ty, &expected_type,
                "Type mismatch for constant '{}'",
                var_name
            );

            // Also verify it's a constant
            assert!(
                result.type_checker.is_constant(var_name),
                "Variable '{}' should be a constant",
                var_name
            );
        } else {
            panic!("Constant '{}' not found or has no initializer", var_name);
        }
    }
}

pub fn type_checker_warning_test(source: &str, expected_warning: &str) {
    let result = type_checker_result(source);

    let found = result
        .type_checker
        .diagnostics
        .warnings
        .iter()
        .any(|w| w.message.contains(expected_warning));

    if !found {
        let warning_messages: Vec<String> = result
            .type_checker
            .diagnostics
            .warnings
            .iter()
            .map(|w| w.message.clone())
            .collect();
        panic!(
            "Expected warning '{}' not found. Found: {:?}",
            expected_warning, warning_messages
        );
    }
}

pub fn count_warnings_with_code(source: &str, code: &str) -> usize {
    let result = type_checker_result(source);

    result
        .type_checker
        .diagnostics
        .warnings
        .iter()
        .filter(|w| w.code == Some(code))
        .count()
}

/// A class `C`, declaring the drop hook `fn drop(self)` when `has_drop`.
fn class_def(has_drop: bool) -> TypeDefinition {
    let methods = if has_drop {
        BTreeMap::from([("drop".to_string(), drop_method(false))])
    } else {
        BTreeMap::<String, MethodInfo>::new()
    };
    TypeDefinition::Class(ClassDefinition {
        name: "C".to_string(),
        generics: None,
        base_class: None,
        base_class_args: None,
        traits: vec![],
        trait_args: std::collections::HashMap::new(),
        fields: vec![] as Vec<(String, FieldInfo)>,
        methods,
        module: "test".to_string(),
        is_abstract: false,
        runtime_settled_methods: std::collections::BTreeSet::new(),
        has_equality: false,
    })
}

fn trait_def() -> TypeDefinition {
    TypeDefinition::Trait(TraitDefinition {
        name: "T".to_string(),
        generics: None,
        parent_traits: vec![],
        parent_trait_args: BTreeMap::new(),
        methods: BTreeMap::<String, MethodInfo>::new(),
        module: "test".to_string(),
        is_copy_trait: false,
        generated_defaults: Default::default(),
    })
}

fn drop_method(is_abstract: bool) -> MethodInfo {
    MethodInfo {
        generics: Vec::new(),
        params: vec![],
        is_out_flags: vec![],
        guards: Vec::new(),
        return_type: make_type(TypeKind::Void),
        visibility: miri::ast::common::MemberVisibility::Public,
        is_constructor: false,
        is_abstract,
        is_static: false,
        attributes: vec![],
    }
}

/// A class `C` implementing trait `T`, whose only method is a `drop` that is
/// abstract or carries a default body.
fn class_implementing_trait_with_drop(is_abstract: bool) -> HashMap<String, TypeDefinition> {
    let TypeDefinition::Class(mut class) = class_def(false) else {
        unreachable!("class_def builds a class");
    };
    class.traits = vec!["T".to_string()];
    let TypeDefinition::Trait(mut tr) = trait_def() else {
        unreachable!("trait_def builds a trait");
    };
    tr.methods
        .insert("drop".to_string(), drop_method(is_abstract));
    HashMap::from([
        ("C".to_string(), TypeDefinition::Class(class)),
        ("T".to_string(), TypeDefinition::Trait(tr)),
    ])
}

/// Whether a value of `kind` is a resource over `defs`, with no generic
/// class instantiated.
fn is_resource(kind: &TypeKind, defs: &HashMap<String, TypeDefinition>) -> bool {
    ResourceTypes::of(defs, &Instantiations::new()).holds(kind)
}

#[test]
fn trait_default_drop_is_the_hook_of_an_implementing_class() {
    let defs = class_implementing_trait_with_drop(false);
    assert!(has_drop_hook("C", &defs));
    assert!(is_resource(&TypeKind::Custom("C".to_string(), None), &defs));
}

/// A trait `T` implemented by the class `C`, which runs a drop hook when
/// `has_drop`.
fn trait_implemented_by(has_drop: bool) -> HashMap<String, TypeDefinition> {
    let TypeDefinition::Class(mut class) = class_def(has_drop) else {
        unreachable!("class_def builds a class");
    };
    class.traits = vec!["T".to_string()];
    HashMap::from([
        ("C".to_string(), TypeDefinition::Class(class)),
        ("T".to_string(), trait_def()),
    ])
}

/// A trait is a resource when a class implementing it is one.
#[test]
fn a_trait_a_resource_implements_is_a_resource() {
    let held_at_the_trait = TypeKind::Custom("T".to_string(), None);
    for has_drop in [true, false] {
        let defs = trait_implemented_by(has_drop);
        assert_eq!(is_resource(&held_at_the_trait, &defs), has_drop);
    }
}

/// `name` at the arguments `args`.
fn instance(name: &str, args: Vec<Type>) -> TypeKind {
    TypeKind::Custom(
        name.to_string(),
        Some(args.into_iter().map(type_argument).collect()),
    )
}

fn named(name: &str) -> Type {
    make_type(TypeKind::Custom(name.to_string(), None))
}

/// A hook-running class `Handle`, a generic class `Wrap<P>` holding a `P`
/// that implements the trait `T`, and the trait.
fn generic_wrapper() -> HashMap<String, TypeDefinition> {
    let TypeDefinition::Class(mut wrap) = class_def(false) else {
        unreachable!("class_def builds a class");
    };
    wrap.name = "Wrap".to_string();
    wrap.generics = Some(vec![GenericDefinition::unbounded("P")]);
    wrap.traits = vec!["T".to_string()];
    wrap.fields = vec![(
        "item".to_string(),
        FieldInfo {
            ty: named("P"),
            mutable: true,
            visibility: miri::ast::common::MemberVisibility::Public,
            initializer: None,
        },
    )];
    HashMap::from([
        ("Handle".to_string(), class_def(true)),
        ("Wrap".to_string(), TypeDefinition::Class(wrap)),
        ("T".to_string(), trait_def()),
    ])
}

/// A generic class is a resource at an instantiation whose field reaches a
/// hook, however deep, and no other.
#[test]
fn a_generic_class_is_a_resource_per_instantiation() {
    let defs = generic_wrapper();
    let resources = ResourceTypes::of(&defs, &Instantiations::new());
    let wrap_handle = instance("Wrap", vec![named("Handle")]);
    assert!(resources.holds(&wrap_handle));
    assert!(!resources.holds(&instance("Wrap", vec![make_type(TypeKind::Int)])));
    assert!(resources.holds(&instance("Wrap", vec![make_type(wrap_handle)])));
    assert!(!resources.holds(&TypeKind::Custom("Wrap".to_string(), None)));
}

/// A trait a generic class implements is a resource exactly when the
/// program builds that class at an instantiation that is one.
#[test]
fn a_trait_is_a_resource_at_the_instantiations_the_program_builds() {
    let defs = generic_wrapper();
    let held_at_the_trait = TypeKind::Custom("T".to_string(), None);
    let built_at = |arg: Type| Instantiations::from([("Wrap".to_string(), vec![vec![arg]])]);
    let plain = ResourceTypes::of(&defs, &built_at(make_type(TypeKind::Int)));
    assert!(!plain.holds(&held_at_the_trait));
    let resource = ResourceTypes::of(&defs, &built_at(named("Handle")));
    assert!(resource.holds(&held_at_the_trait));
}

/// A class extending a generic base at a resource holds the base's field at
/// that resource.
#[test]
fn a_class_extending_a_generic_base_at_a_resource_is_a_resource() {
    let mut defs = generic_wrapper();
    let TypeDefinition::Class(mut sub) = class_def(false) else {
        unreachable!("class_def builds a class");
    };
    sub.name = "Sub".to_string();
    sub.base_class = Some("Wrap".to_string());
    sub.base_class_args = Some(vec![named("Handle")]);
    defs.insert("Sub".to_string(), TypeDefinition::Class(sub));
    let resources = ResourceTypes::of(&defs, &Instantiations::new());
    assert!(resources.holds(&TypeKind::Custom("Sub".to_string(), None)));
}

/// A tuple is a resource when a slot holds one, and an array, in either
/// spelling, when its element does; a list of one is not yet.
#[test]
fn a_tuple_or_an_array_holding_a_resource_is_a_resource() {
    let defs = generic_wrapper();
    let resources = ResourceTypes::of(&defs, &Instantiations::new());
    let tuple_of = |slot: Type| {
        TypeKind::Tuple(vec![
            type_argument(slot),
            type_argument(make_type(TypeKind::Int)),
        ])
    };
    let array_of = |element: Type| {
        TypeKind::Array(
            Box::new(type_argument(element)),
            Box::new(value_argument(1)),
        )
    };
    let spelled_array_of = |element: Type| {
        TypeKind::Custom(
            "Array".to_string(),
            Some(vec![type_argument(element), value_argument(1)]),
        )
    };
    for (is_resource, element) in [(true, named("Handle")), (false, make_type(TypeKind::Int))] {
        assert_eq!(resources.holds(&tuple_of(element.clone())), is_resource);
        assert_eq!(resources.holds(&array_of(element.clone())), is_resource);
        assert_eq!(
            resources.holds(&spelled_array_of(element.clone())),
            is_resource
        );
        let nested = make_type(tuple_of(make_type(array_of(element))));
        assert_eq!(resources.holds(&array_of(nested)), is_resource);
    }
}

#[test]
fn a_list_set_or_map_holding_a_resource_is_a_resource_in_every_spelling() {
    let defs = generic_wrapper();
    let resources = ResourceTypes::of(&defs, &Instantiations::new());
    let spelled = |name: &str, args: Vec<Type>| {
        TypeKind::Custom(
            name.to_string(),
            Some(args.into_iter().map(type_argument).collect()),
        )
    };
    let int = || make_type(TypeKind::Int);
    for (is_resource, element) in [(true, named("Handle")), (false, int())] {
        let one = |e: &Type| Box::new(type_argument(e.clone()));
        let kinds = [
            TypeKind::List(one(&element)),
            TypeKind::Set(one(&element)),
            TypeKind::Map(Box::new(type_argument(int())), one(&element)),
            TypeKind::Map(one(&element), Box::new(type_argument(int()))),
            spelled("List", vec![element.clone()]),
            spelled("Set", vec![element.clone()]),
            spelled("Map", vec![int(), element.clone()]),
        ];
        for kind in kinds {
            assert_eq!(resources.holds(&kind), is_resource, "{kind:?}");
        }
    }
}

#[test]
fn abstract_trait_drop_is_not_a_hook_by_itself() {
    let defs = class_implementing_trait_with_drop(true);
    assert!(!has_drop_hook("C", &defs));
}

// `forall` residency-gated buffer classification (must track the MIR
// `is_gpu_buffer_capture` predicate: fixed-size `Array` only).

#[test]
fn residency_gated_buffer_accepts_array() {
    assert!(is_residency_gated_buffer(&TypeKind::Custom(
        "Array".to_string(),
        None
    )));
}

#[test]
fn residency_gated_buffer_rejects_list_and_scalar() {
    assert!(!is_residency_gated_buffer(&TypeKind::Custom(
        "List".to_string(),
        None
    )));
    assert!(!is_residency_gated_buffer(&TypeKind::Int));
}

// Generic-parameter classification by constraint.

#[test]
fn unbounded_generic_is_not_resource() {
    let defs: HashMap<String, TypeDefinition> = HashMap::new();
    let g = TypeKind::Generic("T".to_string(), miri::ast::bounds::Bounds::none());
    assert!(!is_resource(&g, &defs));
}

#[test]
fn generic_bounded_by_managed_class_is_not_resource() {
    let mut defs = HashMap::new();
    defs.insert("Greeter".to_string(), class_def(false));
    let bound = make_type(TypeKind::Custom("Greeter".to_string(), None));
    let g = TypeKind::Generic(
        "T".to_string(),
        miri::ast::bounds::Bounds::one(TypeDeclarationKind::Extends, bound),
    );
    assert!(!is_resource(&g, &defs));
}

#[test]
fn generic_bounded_by_resource_class_is_resource() {
    let mut defs = HashMap::new();
    defs.insert("Conn".to_string(), class_def(true));
    let bound = make_type(TypeKind::Custom("Conn".to_string(), None));
    let g = TypeKind::Generic(
        "T".to_string(),
        miri::ast::bounds::Bounds::one(TypeDeclarationKind::Extends, bound),
    );
    assert!(is_resource(&g, &defs));
}

#[test]
fn generic_bounded_by_trait_is_not_resource() {
    // Traits have no `has_drop` axis today, so a trait-bounded generic is
    // managed-typed.  If a future feature attaches resource
    // semantics to a trait, this test will fail and the classification
    // strategy must be revisited.
    let mut defs = HashMap::new();
    defs.insert("Drawable".to_string(), trait_def());
    let bound = make_type(TypeKind::Custom("Drawable".to_string(), None));
    let g = TypeKind::Generic(
        "T".to_string(),
        miri::ast::bounds::Bounds::one(TypeDeclarationKind::Implements, bound),
    );
    assert!(!is_resource(&g, &defs));
}

// GPU type-predicate coherence.
//
// `gpu_scalar_class` is the single source of truth for scalar-leaf device
// eligibility; the three GPU type predicates (`is_gpu_compatible`,
// `is_gpu_buffer_element`, and the accelerable element bound) all derive from
// it, so they can never disagree on a scalar. The matrix below is exhaustive
// over every `TypeKind` — the classification match has no wildcard, so a new
// variant cannot compile until it is classified — and asserts the capability
// ladder `Storage ⊂ kernel-usable`.

use miri::ast::types::FunctionTypeData;
use miri::type_checker::utils::{
    gpu_scalar_class, is_accelerable, is_gpu_buffer_element, is_gpu_compatible, GpuScalarClass,
};

/// The expected scalar class of every `TypeKind`, restated independently of the
/// production classifier. The match is exhaustive (no `_`): adding a `TypeKind`
/// variant forces a deliberate classification decision here.
fn expected_scalar_class(kind: &TypeKind) -> GpuScalarClass {
    match kind {
        TypeKind::Int
        | TypeKind::I8
        | TypeKind::I16
        | TypeKind::I32
        | TypeKind::I64
        | TypeKind::U8
        | TypeKind::U16
        | TypeKind::U32
        | TypeKind::U64
        | TypeKind::Float
        | TypeKind::F16
        | TypeKind::F32
        | TypeKind::F64 => GpuScalarClass::Storage,

        TypeKind::Boolean | TypeKind::Void | TypeKind::Error | TypeKind::I128 | TypeKind::U128 => {
            GpuScalarClass::KernelOnly
        }

        TypeKind::String
        | TypeKind::List(_)
        | TypeKind::Array(_, _)
        | TypeKind::Map(_, _)
        | TypeKind::Set(_)
        | TypeKind::Tuple(_)
        | TypeKind::Result(_, _)
        | TypeKind::Future(_)
        | TypeKind::Option(_)
        | TypeKind::Linear(_)
        | TypeKind::Meta(_)
        | TypeKind::RawPtr
        | TypeKind::Identifier
        | TypeKind::Function(_)
        | TypeKind::Generic(_, _)
        | TypeKind::OneOf(_)
        | TypeKind::Custom(_, _) => GpuScalarClass::Forbidden,
    }
}

/// One representative value of every `TypeKind` variant — the universe the
/// coherence matrix ranges over.
fn one_of_every_type_kind() -> Vec<TypeKind> {
    let elem = || Box::new(type_argument(make_type(TypeKind::Int)));
    let ty = || Box::new(make_type(TypeKind::Int));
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
        TypeKind::Void,
        TypeKind::Error,
        TypeKind::String,
        TypeKind::Identifier,
        TypeKind::RawPtr,
        TypeKind::List(elem()),
        TypeKind::Array(elem(), elem()),
        TypeKind::Map(elem(), elem()),
        TypeKind::Set(elem()),
        TypeKind::Tuple(vec![type_argument(make_type(TypeKind::Int))]),
        TypeKind::Result(elem(), elem()),
        TypeKind::Future(elem()),
        TypeKind::Option(ty()),
        TypeKind::Meta(ty()),
        TypeKind::Linear(ty()),
        TypeKind::Function(Box::new(FunctionTypeData {
            generics: None,
            params: vec![],
            return_type: None,
        })),
        TypeKind::Generic("T".to_string(), miri::ast::bounds::Bounds::none()),
        TypeKind::Custom("Foo".to_string(), None),
    ]
}

#[test]
fn gpu_scalar_class_agrees_with_independent_oracle() {
    for kind in one_of_every_type_kind() {
        assert_eq!(
            gpu_scalar_class(&kind),
            expected_scalar_class(&kind),
            "gpu_scalar_class disagrees for {:?}",
            kind
        );
    }
}

#[test]
fn storage_class_is_a_subset_of_kernel_compatible() {
    // Every storage-buffer element must also be kernel-body compatible: a value
    // the device can persist must be a value the kernel can name.
    for kind in one_of_every_type_kind() {
        if is_gpu_buffer_element(&kind) {
            assert!(
                is_gpu_compatible(&kind),
                "{:?} is a buffer element but not GPU-compatible",
                kind
            );
        }
    }
}

#[test]
fn scalar_predicates_are_coherent_for_every_scalar_leaf() {
    let defs: HashMap<String, TypeDefinition> = HashMap::new();
    for kind in one_of_every_type_kind() {
        let class = gpu_scalar_class(&kind);
        if class == GpuScalarClass::Forbidden {
            // Containers/context/generics are classified by their owning
            // predicate, not by the scalar rule — skip them here.
            continue;
        }
        let is_storage = class == GpuScalarClass::Storage;
        // A scalar leaf is always kernel-body compatible.
        assert!(
            is_gpu_compatible(&kind),
            "scalar leaf {:?} must be GPU-compatible",
            kind
        );
        // Storage membership is the single gate for buffer-element AND binding
        // eligibility — no scalar is accepted by one and rejected by the other.
        assert_eq!(
            is_gpu_buffer_element(&kind),
            is_storage,
            "buffer-element disagrees with scalar class for {:?}",
            kind
        );
        assert_eq!(
            is_accelerable(&kind, &defs),
            is_storage,
            "accelerable disagrees with scalar class for {:?}",
            kind
        );
    }
}

#[test]
fn boolean_is_kernel_only_not_bindable() {
    // `Boolean` was once accelerable (accepted at the
    // binding) yet not a buffer element (rejected at capture). It must now be
    // kernel-local only — usable inside a kernel, never a device buffer leaf.
    let defs: HashMap<String, TypeDefinition> = HashMap::new();
    assert_eq!(
        gpu_scalar_class(&TypeKind::Boolean),
        GpuScalarClass::KernelOnly
    );
    assert!(is_gpu_compatible(&TypeKind::Boolean));
    assert!(!is_gpu_buffer_element(&TypeKind::Boolean));
    assert!(!is_accelerable(&TypeKind::Boolean, &defs));
}

// Accelerator binding registry: how a host type binds on the device
// (`accelerable_binding_kind`) and how many bytes one element occupies
// (`accelerable_byte_size`).

use miri::ast::common::MemberVisibility;
use miri::ast::types::{BuiltinCollectionKind, VEC3_TYPE_NAME, VEC4_TYPE_NAME};
use miri::type_checker::context::AliasDefinition;
use miri::type_checker::utils::{
    accelerable_binding_kind, accelerable_byte_size, AcceleratorBindingKind,
};

fn array_name() -> &'static str {
    BuiltinCollectionKind::Array.name()
}

fn list_name() -> &'static str {
    BuiltinCollectionKind::List.name()
}

/// Builds a non-generic type alias whose underlying template is `template`,
/// e.g. `alias(TypeKind::U8)` models `type Byte is u8`.
fn alias(template: TypeKind) -> TypeDefinition {
    TypeDefinition::Alias(AliasDefinition {
        template: make_type(template),
        generics: None,
    })
}

fn custom(name: &str, args: Vec<TypeKind>) -> TypeKind {
    TypeKind::Custom(
        name.to_string(),
        Some(
            args.into_iter()
                .map(|kind| type_argument(make_type(kind)))
                .collect(),
        ),
    )
}

fn no_defs() -> HashMap<String, TypeDefinition> {
    HashMap::new()
}

#[test]
fn binding_kind_scalars_are_uniforms() {
    for kind in [
        TypeKind::Int,
        TypeKind::I8,
        TypeKind::I32,
        TypeKind::I64,
        TypeKind::U16,
        TypeKind::Float,
        TypeKind::F32,
        TypeKind::F64,
        // Kernel-only scalars still ride as uniforms even though they are
        // not storage-buffer elements — matches the forall capture split.
        TypeKind::Boolean,
        TypeKind::I128,
    ] {
        assert_eq!(
            accelerable_binding_kind(&kind),
            Some(AcceleratorBindingKind::Uniform),
            "{kind:?} should bind as a uniform"
        );
    }
}

#[test]
fn binding_kind_collections_and_aggregates_are_storage() {
    let cases = [
        custom(array_name(), vec![TypeKind::I32, TypeKind::Int]),
        custom(list_name(), vec![TypeKind::F32]),
        TypeKind::Tuple(vec![
            type_argument(make_type(TypeKind::I32)),
            type_argument(make_type(TypeKind::F32)),
        ]),
    ];
    for kind in cases {
        assert_eq!(
            accelerable_binding_kind(&kind),
            Some(AcceleratorBindingKind::Storage),
            "{kind:?} should bind as storage"
        );
    }
}

#[test]
fn binding_kind_vectors_are_uniforms() {
    assert_eq!(
        accelerable_binding_kind(&custom(VEC3_TYPE_NAME, vec![TypeKind::F32])),
        Some(AcceleratorBindingKind::Uniform)
    );
}

#[test]
fn binding_kind_unbindable_types_are_none() {
    assert_eq!(accelerable_binding_kind(&TypeKind::String), None);
    assert_eq!(
        accelerable_binding_kind(&TypeKind::Map(
            Box::new(type_argument(make_type(TypeKind::Int))),
            Box::new(type_argument(make_type(TypeKind::Int))),
        )),
        None
    );
}

#[test]
fn byte_size_scalars_use_host_widths() {
    let defs = no_defs();
    assert_eq!(accelerable_byte_size(&TypeKind::Int, &defs), Some(8));
    assert_eq!(accelerable_byte_size(&TypeKind::I8, &defs), Some(1));
    assert_eq!(accelerable_byte_size(&TypeKind::U16, &defs), Some(2));
    assert_eq!(accelerable_byte_size(&TypeKind::I32, &defs), Some(4));
    assert_eq!(accelerable_byte_size(&TypeKind::I64, &defs), Some(8));
    assert_eq!(accelerable_byte_size(&TypeKind::Float, &defs), Some(8));
    assert_eq!(accelerable_byte_size(&TypeKind::F32, &defs), Some(4));
    assert_eq!(accelerable_byte_size(&TypeKind::F64, &defs), Some(8));
}

#[test]
fn byte_size_non_accelerable_scalars_are_none() {
    let defs = no_defs();
    assert_eq!(accelerable_byte_size(&TypeKind::Boolean, &defs), None);
    assert_eq!(accelerable_byte_size(&TypeKind::I128, &defs), None);
}

#[test]
fn byte_size_collection_reports_element_width() {
    let defs = no_defs();
    // Element width only — the runtime multiplies by the length.
    assert_eq!(
        accelerable_byte_size(
            &custom(array_name(), vec![TypeKind::I32, TypeKind::Int]),
            &defs
        ),
        Some(4)
    );
    assert_eq!(
        accelerable_byte_size(&custom(list_name(), vec![TypeKind::F64]), &defs),
        Some(8)
    );
    assert_eq!(
        accelerable_byte_size(
            &custom(array_name(), vec![TypeKind::Int, TypeKind::Int]),
            &defs
        ),
        Some(8)
    );
}

#[test]
fn byte_size_vector_is_dim_times_component() {
    let defs = no_defs();
    assert_eq!(
        accelerable_byte_size(&custom(VEC3_TYPE_NAME, vec![TypeKind::F32]), &defs),
        Some(12)
    );
    assert_eq!(
        accelerable_byte_size(&custom(VEC4_TYPE_NAME, vec![TypeKind::F32]), &defs),
        Some(16)
    );
}

#[test]
fn byte_size_tuple_is_sum_of_fields() {
    let defs = no_defs();
    assert_eq!(
        accelerable_byte_size(
            &TypeKind::Tuple(vec![
                type_argument(make_type(TypeKind::I32)),
                type_argument(make_type(TypeKind::F64)),
            ]),
            &defs
        ),
        Some(12)
    );
}

#[test]
fn byte_size_struct_sums_field_widths_from_the_type_table() {
    let mut defs = no_defs();
    defs.insert(
        "Point".to_string(),
        TypeDefinition::Struct(StructDefinition {
            fields: vec![
                (
                    "x".to_string(),
                    make_type(TypeKind::I32),
                    MemberVisibility::Public,
                ),
                (
                    "y".to_string(),
                    make_type(TypeKind::F64),
                    MemberVisibility::Public,
                ),
            ],
            generics: None,
            module: String::new(),
        }),
    );
    assert_eq!(
        accelerable_byte_size(&TypeKind::Custom("Point".to_string(), None), &defs),
        Some(12)
    );
}

#[test]
fn byte_size_string_has_no_device_width() {
    assert_eq!(accelerable_byte_size(&TypeKind::String, &no_defs()), None);
}

#[test]
fn byte_size_follows_scalar_alias_to_its_width() {
    // `type Byte is u8`
    let mut defs = no_defs();
    defs.insert("Byte".to_string(), alias(TypeKind::U8));

    // A bare alias reference sizes as its underlying scalar.
    assert_eq!(
        accelerable_byte_size(&TypeKind::Custom("Byte".to_string(), None), &defs),
        Some(1)
    );
    // An `Array<Byte, N>` reports the alias element width, not `None`.
    assert_eq!(
        accelerable_byte_size(
            &custom(
                array_name(),
                vec![TypeKind::Custom("Byte".to_string(), None), TypeKind::Int],
            ),
            &defs
        ),
        Some(1)
    );
}

#[test]
fn byte_size_follows_alias_chain() {
    // `type A is B`, `type B is u16`
    let mut defs = no_defs();
    defs.insert(
        "A".to_string(),
        alias(TypeKind::Custom("B".to_string(), None)),
    );
    defs.insert("B".to_string(), alias(TypeKind::U16));
    assert_eq!(
        accelerable_byte_size(&TypeKind::Custom("A".to_string(), None), &defs),
        Some(2)
    );
}

#[test]
fn byte_size_follows_alias_to_a_collection() {
    // `type Buf is Array<i32, 4>` — the element width is still what matters.
    let mut defs = no_defs();
    defs.insert(
        "Buf".to_string(),
        alias(custom(array_name(), vec![TypeKind::I32, TypeKind::Int])),
    );
    assert_eq!(
        accelerable_byte_size(&TypeKind::Custom("Buf".to_string(), None), &defs),
        Some(4)
    );
}

#[test]
fn byte_size_alias_cycle_terminates_without_a_width() {
    // A pathological `type A is B`, `type B is A` must not loop forever.
    let mut defs = no_defs();
    defs.insert(
        "A".to_string(),
        alias(TypeKind::Custom("B".to_string(), None)),
    );
    defs.insert(
        "B".to_string(),
        alias(TypeKind::Custom("A".to_string(), None)),
    );
    assert_eq!(
        accelerable_byte_size(&TypeKind::Custom("A".to_string(), None), &defs),
        None
    );
}

/// Every type error the frontend reports for `source`, rendered, panicking if
/// the source type-checks or fails at another stage. A test reads it to check
/// that one refusal is among them and another is not.
pub fn type_checker_errors(source: &str) -> Vec<String> {
    let pipeline = Pipeline::new();
    match pipeline.frontend(source) {
        Ok(_) => panic!("Expected type errors, but got success"),
        Err(CompilerError::TypeErrors { errors, .. }) => {
            errors.iter().map(|e| e.to_string()).collect()
        }
        Err(e) => panic!("Expected TypeErrors, but got: {:?}", e),
    }
}
