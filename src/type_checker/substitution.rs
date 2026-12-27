// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! How a substitution of generic parameters rewrites a type, and the
//! arguments a class's `extends` clause gives its base.
//!
//! Both read the type table alone, so the type checker's walks and MIR
//! lowering ask the same question of one function: the arguments a hand-off
//! is read at and the arguments an inherited body is compiled and a field is
//! stored at cannot drift apart. Every walk up a class chain reads each
//! `extends` link through [`base_class_pins`].
//!
//! A substitution keeps the spelling of the type it rewrites. The type table
//! spells a collection by name — resolving a written `[T]` gives
//! `Custom("List", ..)` — so a clause or field read from it comes out spelled
//! that way, and nothing here respells one. A value parameter's value is
//! spelled as a written value: `Array<int, Size>` at `Size = 3` is the
//! `Array<int, 3>` a source writes, never a marker standing for the 3.

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::type_arguments::{rewritten, TypeArgKind, TypeArgument, ValueArg};
use crate::ast::types::{Type, TypeKind};
use crate::error::syntax::Span;
use crate::type_checker::context::{ClassDefinition, GenericDefinition, TypeDefinition};
use crate::type_checker::generics::{
    binds_a_value, generic_parameter_name, substitute_value_generic,
};
use crate::type_checker::instantiation_requirements::spells_a_type;

use std::collections::HashMap;

/// The class `class_name` extends and the type arguments it is instantiated at
/// when `class_name` carries `type_args`.
///
/// The `extends Base<...>` arguments are written in the child's generic-param
/// scope, so substituting the child's own arguments into them yields the
/// parent's: `Child<U> extends Base<List<U>>` at `U = String` gives
/// `List<String>`. `None` when the class extends nothing, extends something
/// that is not a generic class, or carries arguments its own parameters do not
/// account for — none of those name an instantiation of a parent.
pub(crate) fn base_class_instantiation(
    type_definitions: &HashMap<String, TypeDefinition>,
    class_name: &str,
    type_args: &[Type],
) -> Option<(String, Vec<Type>)> {
    let Some(TypeDefinition::Class(class_def)) = type_definitions.get(class_name) else {
        return None;
    };
    let base = class_def.base_class.as_deref()?;
    if !class_takes_generics(base, type_definitions) {
        return None;
    }
    let declared = class_def.base_class_args.as_ref()?;
    let subs = class_substitution(class_def, type_args)?;
    let base_args = declared
        .iter()
        .map(|arg| apply_generic_sub(arg, &subs))
        .collect();
    Some((base.to_string(), base_args))
}

/// The class `class_name` extends, and what its `extends` clause pins each of
/// that base's parameters to when `substitution` binds `class_name`'s own.
///
/// The clause is read through [`base_class_instantiation`], with a parameter
/// `substitution` leaves unbound standing for itself. A base parameter whose
/// clause argument names such a parameter is left out of the pins: nothing
/// binds it, and naming the child's parameter would read as the caller's own.
/// A base declaring no parameters is pinned nothing. `None` when `class_name`
/// is no class or extends nothing.
pub(crate) fn base_class_pins(
    type_definitions: &HashMap<String, TypeDefinition>,
    class_name: &str,
    substitution: &HashMap<String, Type>,
) -> Option<(String, HashMap<String, Type>)> {
    let Some(TypeDefinition::Class(class_def)) = type_definitions.get(class_name) else {
        return None;
    };
    let base = class_def.base_class.clone()?;
    let own = class_def.generics.as_deref().unwrap_or_default();
    let arguments: Vec<Type> = (own.iter())
        .map(|param| {
            (substitution.get(&param.name).cloned()).unwrap_or_else(|| open_parameter(param))
        })
        .collect();
    let Some((_, base_args)) = base_class_instantiation(type_definitions, class_name, &arguments)
    else {
        return Some((base, HashMap::new()));
    };
    let written = class_def.base_class_args.as_deref().unwrap_or_default();
    let pins = (generics_of_class(type_definitions, &base).iter())
        .zip(written.iter().zip(base_args))
        .filter(|(_, (written, _))| !names_an_unpinned_parameter(written, own, substitution))
        .map(|(param, (_, argument))| (param.name.clone(), argument))
        .collect();
    Some((base, pins))
}

/// `class_name` and every class it extends, nearest first, each paired with
/// what the `extends` clauses on the way up pin its own parameters to, when
/// `substitution` binds `class_name`'s.
///
/// Each link is read by [`base_class_pins`], so a walk asking where a field is
/// stored and one asking what an inherited body is compiled at leave out the
/// same parameters. A circular `extends` is reported where the class is
/// declared; bounding the walk by the number of definitions keeps this from
/// hanging before that report is produced.
pub(crate) fn ancestry_pins<'d>(
    type_definitions: &'d HashMap<String, TypeDefinition>,
    class_name: &str,
    substitution: HashMap<String, Type>,
) -> Vec<(&'d ClassDefinition, HashMap<String, Type>)> {
    let mut chain = Vec::new();
    let mut next = Some((class_name.to_string(), substitution));
    for _ in 0..=type_definitions.len() {
        let Some((current, pins)) = next.take() else {
            break;
        };
        let Some(TypeDefinition::Class(class_def)) = type_definitions.get(&current) else {
            break;
        };
        next = base_class_pins(type_definitions, &current, &pins);
        chain.push((class_def, pins));
    }
    chain
}

/// The class `base` an `extends` clause names and every class it extends,
/// nearest first, each paired with what the clauses pin its parameters to,
/// spelled in the terms the clause is written in.
///
/// `base`'s parameters are pinned to `written`, the clause's arguments as the
/// class declaring it writes them; every link above is read by
/// [`ancestry_pins`]. A count of arguments `base`'s parameters do not
/// account for pins nothing. Empty when `base` is no class.
pub(crate) fn ancestry_from_clause<'d>(
    type_definitions: &'d HashMap<String, TypeDefinition>,
    base: &str,
    written: &[Type],
) -> Vec<(&'d ClassDefinition, HashMap<String, Type>)> {
    let Some(TypeDefinition::Class(base_def)) = type_definitions.get(base) else {
        return Vec::new();
    };
    let pins = class_substitution(base_def, written).unwrap_or_default();
    ancestry_pins(type_definitions, base, pins)
}

/// Whether the clause argument `written` names, at any depth, a parameter
/// `substitution` does not bind: an open parameter, or one of
/// `writer_parameters` — those of the type that wrote the clause.
pub(crate) fn names_an_unpinned_parameter(
    written: &Type,
    writer_parameters: &[GenericDefinition],
    substitution: &HashMap<String, Type>,
) -> bool {
    let is_unpinned = |kind: &TypeKind| {
        generic_parameter_name(kind).is_some_and(|name| {
            !substitution.contains_key(name)
                && (matches!(kind, TypeKind::Generic(..))
                    || writer_parameters.iter().any(|param| param.name == name))
        })
    };
    spells_a_type(&written.kind, &is_unpinned)
}

/// `param` as the open type it stands for inside the type declaring it.
fn open_parameter(param: &GenericDefinition) -> Type {
    Type::new(
        TypeKind::Generic(param.name.clone(), param.bounds.clone()),
        Span::new(0, 0),
    )
}

/// The parameters the class `class_name` declares, none for anything else.
fn generics_of_class<'d>(
    type_definitions: &'d HashMap<String, TypeDefinition>,
    class_name: &str,
) -> &'d [GenericDefinition] {
    match type_definitions.get(class_name) {
        Some(TypeDefinition::Class(def)) => def.generics.as_deref().unwrap_or_default(),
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

/// Whether `class_name` declares generic parameters.
fn class_takes_generics(
    class_name: &str,
    type_definitions: &HashMap<String, TypeDefinition>,
) -> bool {
    matches!(
        type_definitions.get(class_name),
        Some(TypeDefinition::Class(def)) if def.generics.is_some()
    )
}

/// `class_def`'s generic parameters paired with `class_args`, or `None` when
/// the counts disagree and the pairing would be a guess.
///
/// A class that declares no parameters substitutes nothing: it is reached at no
/// arguments, and whatever its `extends` clause writes is already concrete.
pub(crate) fn class_substitution(
    class_def: &ClassDefinition,
    class_args: &[Type],
) -> Option<HashMap<String, Type>> {
    let Some(generics) = class_def.generics.as_ref() else {
        return class_args.is_empty().then(HashMap::new);
    };
    if generics.len() != class_args.len() {
        return None;
    }
    Some(
        generics
            .iter()
            .zip(class_args)
            .map(|(g, t)| (g.name.clone(), t.clone()))
            .collect(),
    )
}

/// Apply a generic substitution mapping to a `Type`, replacing generic parameters
/// with their concrete counterparts. Exhaustively handles all `TypeKind` variants
/// that can contain nested types: recursively substitutes in `Option<T>`, `List<T>`,
/// `Custom<T>`, `Tuple`, `Result<T, E>`, `Function`, `Meta<T>`, `Linear<T>`,
/// `Generic` bounds, and all other type constructors.
///
/// Handles two representations that appear in `resolve_type` output:
/// - `TypeKind::Generic("T", ...)` - explicit generic placeholder
/// - `TypeKind::Custom("T", None)` - generic param written as a plain identifier
pub(crate) fn apply_generic_sub(ty: &Type, subs: &HashMap<String, Type>) -> Type {
    if subs.is_empty() {
        return ty.clone();
    }

    match &ty.kind {
        // Direct generic: replace with concrete type if in map
        TypeKind::Generic(name, bounds) => {
            if let Some(concrete) = subs.get(name) {
                concrete.clone()
            } else {
                // The bounds themselves might name parameters
                let bounds = bounds.map_types(|bound| apply_generic_sub(bound, subs));
                Type::new(TypeKind::Generic(name.clone(), bounds), ty.span)
            }
        }
        // Custom type with no args: replace if it's a generic param name
        TypeKind::Custom(name, None) => {
            if let Some(concrete) = subs.get(name.as_str()) {
                concrete.clone()
            } else {
                ty.clone()
            }
        }
        // Custom type with args: substitute in each arg expression
        TypeKind::Custom(name, Some(args)) => {
            let new_args = args
                .iter()
                .map(|arg| substitute_in_type_expr(arg, subs))
                .collect();
            Type::new(TypeKind::Custom(name.clone(), Some(new_args)), ty.span)
        }
        // Type wrappers that directly contain Type (not Expression)
        TypeKind::Option(inner) => {
            let new_inner = apply_generic_sub(inner, subs);
            Type::new(TypeKind::Option(Box::new(new_inner)), ty.span)
        }
        TypeKind::Meta(inner) => {
            let new_inner = apply_generic_sub(inner, subs);
            Type::new(TypeKind::Meta(Box::new(new_inner)), ty.span)
        }
        TypeKind::Linear(inner) => {
            let new_inner = apply_generic_sub(inner, subs);
            Type::new(TypeKind::Linear(Box::new(new_inner)), ty.span)
        }
        // Type constructors that use Expression (parser-only or container variants)
        TypeKind::List(expr) => {
            let new_expr = substitute_in_type_expr(expr, subs);
            Type::new(TypeKind::List(Box::new(new_expr)), ty.span)
        }
        TypeKind::Array(elem_expr, size_expr) => {
            let new_elem = substitute_in_type_expr(elem_expr, subs);
            Type::new(
                TypeKind::Array(Box::new(new_elem), size_expr.clone()),
                ty.span,
            )
        }
        TypeKind::Map(key_expr, val_expr) => {
            let new_key = substitute_in_type_expr(key_expr, subs);
            let new_val = substitute_in_type_expr(val_expr, subs);
            Type::new(TypeKind::Map(Box::new(new_key), Box::new(new_val)), ty.span)
        }
        TypeKind::Set(elem_expr) => {
            let new_elem = substitute_in_type_expr(elem_expr, subs);
            Type::new(TypeKind::Set(Box::new(new_elem)), ty.span)
        }
        TypeKind::Tuple(exprs) => {
            let new_exprs = exprs
                .iter()
                .map(|expr| substitute_in_type_expr(expr, subs))
                .collect();
            Type::new(TypeKind::Tuple(new_exprs), ty.span)
        }
        TypeKind::OneOf(members) => {
            let new_members = members
                .iter()
                .map(|expr| substitute_in_type_expr(expr, subs))
                .collect();
            Type::new(TypeKind::OneOf(new_members), ty.span)
        }
        TypeKind::Result(ok_expr, err_expr) => {
            let new_ok = substitute_in_type_expr(ok_expr, subs);
            let new_err = substitute_in_type_expr(err_expr, subs);
            Type::new(
                TypeKind::Result(Box::new(new_ok), Box::new(new_err)),
                ty.span,
            )
        }
        TypeKind::Future(expr) => {
            let new_expr = substitute_in_type_expr(expr, subs);
            Type::new(TypeKind::Future(Box::new(new_expr)), ty.span)
        }
        TypeKind::Function(fdata) => {
            use crate::ast::common::Parameter as AstParameter;
            let new_generics = fdata.generics.as_ref().map(|gens| {
                gens.iter()
                    .map(|gen| substitute_in_written_type(gen, subs))
                    .collect()
            });
            let new_params = fdata
                .params
                .iter()
                .map(|p| AstParameter {
                    typ: Box::new(substitute_in_written_type(&p.typ, subs)),
                    ..p.clone()
                })
                .collect();
            let new_return_type = fdata
                .return_type
                .as_ref()
                .map(|rt| Box::new(substitute_in_written_type(rt, subs)));
            let new_fdata = crate::ast::types::FunctionTypeData {
                generics: new_generics,
                params: new_params,
                return_type: new_return_type,
            };
            Type::new(TypeKind::Function(Box::new(new_fdata)), ty.span)
        }
        // Leaf types that cannot contain generics: clone as-is
        TypeKind::Int
        | TypeKind::I8
        | TypeKind::I16
        | TypeKind::I32
        | TypeKind::I64
        | TypeKind::I128
        | TypeKind::U8
        | TypeKind::U16
        | TypeKind::U32
        | TypeKind::U64
        | TypeKind::U128
        | TypeKind::Float
        | TypeKind::F16
        | TypeKind::F32
        | TypeKind::F64
        | TypeKind::String
        | TypeKind::Boolean
        | TypeKind::Identifier
        | TypeKind::RawPtr
        | TypeKind::Void
        | TypeKind::Error => ty.clone(),
    }
}

/// Apply a generic substitution mapping to a type argument, replacing generic
/// parameters in the type it names.
fn substitute_in_type_expr(arg: &TypeArgument, subs: &HashMap<String, Type>) -> TypeArgument {
    match &arg.node {
        TypeArgKind::Type(ty, nullable) => rewritten(
            arg,
            TypeArgKind::Type(Box::new(apply_generic_sub(ty, subs)), *nullable),
        ),
        // A value naming a parameter bound to a type is spelled as that type.
        // Every other value reads `subs` as a size position does: a value
        // parameter's value is spelled as a written value is, so
        // `Array<int, Size>` at `Size = 3` is the `Array<int, 3>` a source
        // writes; bound to a parameter, it names that parameter, so a walk
        // reading a class at its own parameters keeps `Array<int, Size>` and
        // `extends Holder<N>` reads it as `Array<int, N>`; and `Size + 1`
        // folds once its parameters are values.
        TypeArgKind::Value(ValueArg::Name(name)) => match subs.get(name.as_str()) {
            Some(concrete) if !binds_a_value(concrete) => {
                rewritten(arg, TypeArgKind::Type(Box::new(concrete.clone()), false))
            }
            Some(_) | None => substitute_value_generic(arg, subs),
        },
        TypeArgKind::Value(
            ValueArg::Int(_) | ValueArg::Binary(..) | ValueArg::OutOfRange { .. },
        ) => substitute_value_generic(arg, subs),
    }
}

/// Apply a generic substitution mapping to a closure type's component — a
/// parameter or return type, or a generic it declares — replacing generic
/// parameters in the type it writes. A generic declaration holds no parameter
/// to substitute and is kept as written.
fn substitute_in_written_type(expr: &Expression, subs: &HashMap<String, Type>) -> Expression {
    let node = match &expr.node {
        ExpressionKind::Type(ty, nullable) => {
            ExpressionKind::Type(Box::new(apply_generic_sub(ty, subs)), *nullable)
        }
        ExpressionKind::Identifier(name, _) => match subs.get(name.as_str()) {
            Some(concrete) => ExpressionKind::Type(Box::new(concrete.clone()), false),
            None => return expr.clone(),
        },
        ExpressionKind::Literal(..)
        | ExpressionKind::Binary(..)
        | ExpressionKind::Unary(..)
        | ExpressionKind::Logical(..)
        | ExpressionKind::Assignment(..)
        | ExpressionKind::Conditional(..)
        | ExpressionKind::Range(..)
        | ExpressionKind::Guard(..)
        | ExpressionKind::Member(..)
        | ExpressionKind::Index(..)
        | ExpressionKind::Call(..)
        | ExpressionKind::ImportPath(..)
        | ExpressionKind::GenericType(..)
        | ExpressionKind::TypeDeclaration(..)
        | ExpressionKind::EnumValue(..)
        | ExpressionKind::StructMember(..)
        | ExpressionKind::Lambda(..)
        | ExpressionKind::List(..)
        | ExpressionKind::Array(..)
        | ExpressionKind::Map(..)
        | ExpressionKind::Tuple(..)
        | ExpressionKind::Set(..)
        | ExpressionKind::Match(..)
        | ExpressionKind::FormattedString(..)
        | ExpressionKind::NamedArgument(..)
        | ExpressionKind::Block(..)
        | ExpressionKind::Cast(..)
        | ExpressionKind::Super => return expr.clone(),
    };
    Expression {
        id: expr.id,
        span: expr.span,
        node,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::bounds::Bounds;
    use crate::ast::type_arguments::{type_argument, TypeArgKind};
    use crate::ast::types::{Type, TypeKind};
    use crate::error::syntax::Span;
    use crate::type_checker::context::{ClassDefinition, GenericDefinition, TypeDefinition};

    use std::collections::{BTreeMap, BTreeSet, HashMap};

    fn span() -> Span {
        Span::new(0, 0)
    }

    fn parameter(name: &str) -> Type {
        Type::new(TypeKind::Generic(name.to_string(), Bounds::none()), span())
    }

    fn list_of(element: Type) -> Type {
        Type::new(TypeKind::List(Box::new(type_argument(element))), span())
    }

    /// A class declaring the parameters `params`, extending `base` at the
    /// clause arguments it names.
    fn class(name: &str, params: &[&str], base: Option<(&str, Vec<Type>)>) -> ClassDefinition {
        let (base_class, base_class_args) = base.map_or((None, None), |(base, args)| {
            (Some(base.to_string()), Some(args))
        });
        ClassDefinition {
            name: name.to_string(),
            generics: (!params.is_empty()).then(|| {
                (params.iter())
                    .map(|param| GenericDefinition::unbounded(param.to_string()))
                    .collect()
            }),
            base_class,
            base_class_args,
            traits: Vec::new(),
            trait_args: HashMap::new(),
            fields: Vec::new(),
            methods: BTreeMap::new(),
            module: String::new(),
            is_abstract: false,
            runtime_settled_methods: BTreeSet::new(),
            has_equality: false,
        }
    }

    fn definitions(classes: Vec<ClassDefinition>) -> HashMap<String, TypeDefinition> {
        (classes.into_iter())
            .map(|def| (def.name.clone(), TypeDefinition::Class(def)))
            .collect()
    }

    #[test]
    fn a_clause_argument_built_over_a_parameter_is_substituted_inside() {
        let defs = definitions(vec![
            class("Base", &["T"], None),
            class(
                "Child",
                &["V"],
                Some(("Base", vec![list_of(parameter("V"))])),
            ),
        ]);
        let string = Type::new(TypeKind::String, span());

        let Some((base, arguments)) = base_class_instantiation(&defs, "Child", &[string]) else {
            panic!("`Child` extends the generic `Base`");
        };

        assert_eq!(base, "Base");
        let TypeKind::List(element) = &arguments[0].kind else {
            panic!("expected a list argument, got {:?}", arguments[0].kind);
        };
        let TypeArgKind::Type(element, _) = &element.node else {
            panic!("expected a type element, got {:?}", element.node);
        };
        assert_eq!(element.kind, TypeKind::String);
    }

    #[test]
    fn a_swapped_clause_reorders_the_arguments() {
        let defs = definitions(vec![
            class("Base", &["A", "B"], None),
            class(
                "Child",
                &["X", "Y"],
                Some(("Base", vec![parameter("Y"), parameter("X")])),
            ),
        ]);
        let (int, string) = (
            Type::new(TypeKind::Int, span()),
            Type::new(TypeKind::String, span()),
        );

        let Some((_, arguments)) = base_class_instantiation(&defs, "Child", &[int, string]) else {
            panic!("`Child` extends the generic `Base`");
        };

        assert_eq!(arguments[0].kind, TypeKind::String);
        assert_eq!(arguments[1].kind, TypeKind::Int);
    }

    /// `Array<int, Size>` with its size written as the value `Size`.
    fn array_sized_by(size: &str) -> Type {
        array_sized(ValueArg::Name(size.to_string()))
    }

    /// `Array<int, size>` with its size written as the value `size`.
    fn array_sized(size: ValueArg) -> Type {
        let size = crate::ast::IdNode::new(0, TypeArgKind::Value(size), span());
        let int = type_argument(Type::new(TypeKind::Int, span()));
        Type::new(
            TypeKind::Custom("Array".to_string(), Some(vec![int, size])),
            span(),
        )
    }

    #[test]
    fn a_value_parameter_bound_to_a_parameter_stays_a_value_naming_it() {
        let itself = HashMap::from([("Size".to_string(), parameter("Size"))]);
        let renamed = HashMap::from([("Size".to_string(), parameter("N"))]);

        let kept = apply_generic_sub(&array_sized_by("Size"), &itself);
        let passed_on = apply_generic_sub(&array_sized_by("Size"), &renamed);

        assert_eq!(kept.kind, array_sized_by("Size").kind);
        assert_eq!(passed_on.kind, array_sized_by("N").kind);
    }

    #[test]
    fn arithmetic_over_a_value_parameter_passed_on_names_the_parameter_it_is_passed_on_to() {
        let plus_one = |name: &str| {
            ValueArg::Binary(
                crate::ast::type_arguments::ArithOp::Add,
                Box::new(ValueArg::Name(name.to_string())),
                Box::new(ValueArg::Int(1)),
            )
        };
        let renamed = HashMap::from([("Size".to_string(), parameter("N"))]);

        let passed_on = apply_generic_sub(&array_sized(plus_one("Size")), &renamed);

        assert_eq!(passed_on.kind, array_sized(plus_one("N")).kind);
    }

    #[test]
    fn a_non_generic_base_names_no_instantiation() {
        let defs = definitions(vec![
            class("Base", &[], None),
            class("Child", &["V"], Some(("Base", Vec::new()))),
        ]);
        let string = Type::new(TypeKind::String, span());

        assert!(base_class_instantiation(&defs, "Child", &[string]).is_none());
    }
}
