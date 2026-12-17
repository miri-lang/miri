// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The type arguments a construction of a generic struct is built at.
//!
//! Each type parameter is bound, first to last, by the type arguments written
//! on the construction (`Walk<int>(..)`), by the type the construction is
//! declared at (`Walk(None, 3)` returned from a function declared
//! `Walk<int>`, stored in a `Walk<int>?` binding, or passed for a `Walk<int>`
//! parameter), and by the arguments stored in the fields that name it. An
//! argument whose type leaves part of itself open — a bare `None` is typed
//! `void?` — binds only what nothing else binds, so it never decides a
//! parameter the declaration or another argument settles.

use std::collections::HashMap;

use crate::ast::type_arguments::{TypeArgKind, TypeArgument};
use crate::ast::types::{Type, TypeKind};
use crate::ast::Expression;
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::context::{Context, GenericDefinition, StructDefinition};
use crate::type_checker::diagnostics::spelled;
use crate::type_checker::expressions::collections::without_optional_layers;
use crate::type_checker::type_mismatch::TypeSides;
use crate::type_checker::TypeChecker;

/// One field of a constructed struct with the argument written for it, if
/// any, and that argument's inferred type.
pub(super) struct FieldArgument<'a> {
    pub(super) name: &'a str,
    pub(super) declared: &'a Type,
    pub(super) argument: Option<(&'a Expression, Type)>,
}

/// Each field of `def` with the argument written for it: the positional ones
/// in field order, then the named one taken out of `named_args`. Also whether
/// more positional arguments are written than `def` has fields.
pub(super) fn paired_field_arguments<'a, 'n: 'a>(
    def: &'a StructDefinition,
    positional_args: &[(&'a Expression, Type)],
    named_args: &mut HashMap<String, (&'n Expression, Type, Span)>,
) -> (Vec<FieldArgument<'a>>, bool) {
    let mut positional = positional_args.iter();
    let fields = def
        .fields
        .iter()
        .map(|(name, declared, _)| {
            let argument = match positional.next() {
                Some((expr, ty)) => Some((*expr, ty.clone())),
                None => named_args.remove(name).map(|(expr, ty, _)| (expr, ty)),
            };
            FieldArgument {
                name,
                declared,
                argument,
            }
        })
        .collect();
    (fields, positional.next().is_some())
}

impl TypeChecker {
    /// What a construction of the struct `name`, defined `def`, binds of its
    /// type parameters: written on it as `type_args`, declared for it in
    /// `context`, and stored as `fields`. Empty for a struct that declares
    /// none.
    pub(super) fn bound_struct_parameters(
        &self,
        def: &StructDefinition,
        name: &str,
        type_args: &Option<Vec<TypeArgument>>,
        fields: &[FieldArgument<'_>],
        context: &Context,
    ) -> HashMap<String, Type> {
        let mut bound = HashMap::new();
        let Some(generics) = &def.generics else {
            return bound;
        };
        if let Some(written) = type_args {
            bind_from_type_arguments(generics, written, &mut bound);
        }
        if let Some(declared) = declared_type_arguments(name, context) {
            bind_from_type_arguments(generics, declared, &mut bound);
        }
        for binds_an_open_type in [false, true] {
            for (declared, ty) in fields
                .iter()
                .filter_map(|field| Some((field.declared, &field.argument.as_ref()?.1)))
            {
                if self.leaves_its_type_open(ty, context) == binds_an_open_type {
                    self.infer_generic_types(declared, ty, &mut bound);
                }
            }
        }
        bound
    }

    /// Checks the argument `field` holds against the field's declared type,
    /// with `bound` substituted for the struct's type parameters where it
    /// `is_generic`; a missing argument is reported at the construction's
    /// `span`. A field whose declaration was refused asks for nothing more.
    pub(super) fn check_struct_field_argument(
        &mut self,
        field: &FieldArgument<'_>,
        is_generic: bool,
        bound: &HashMap<String, Type>,
        span: Span,
        context: &mut Context,
    ) {
        let Some((arg_expr, arg_type)) = &field.argument else {
            if field.declared.kind == TypeKind::Error {
                return;
            }
            self.report_error(
                DiagnosticCode::TypArgumentCountMismatch,
                format!("Missing argument for field '{}'", field.name),
                span,
            );
            return;
        };
        let field_type = if is_generic {
            self.substitute_type(field.declared, bound)
        } else {
            field.declared.clone()
        };
        // The field declares a width, so a literal initializer takes it.
        let arg_type = self
            .narrow_float_literals(arg_expr, &field_type, arg_type, context)
            .or_else(|| self.widen_int_literals(arg_expr, &field_type, arg_type, context))
            .unwrap_or_else(|| arg_type.clone());
        if !self.accepts_value_at(&field_type, &arg_type, Some(arg_expr), context) {
            let help = self.conversion_help(&field_type, &arg_type);
            self.report_type_mismatch(
                DiagnosticCode::TypTypeMismatch,
                format!(
                    "Type mismatch for field '{}': expected {}, got {}",
                    field.name,
                    spelled(&field_type),
                    spelled(&arg_type)
                ),
                arg_expr.span,
                TypeSides::of(&field_type, &arg_type),
                help,
            );
        }
    }
}

/// The type arguments the value `context` declares for a construction of the
/// struct `name` spells, through any optional it is lifted into: `[int]` where
/// a `Walk<int>?` is declared. `None` where nothing is declared, or a value of
/// another type is.
fn declared_type_arguments<'c>(name: &str, context: &'c Context) -> Option<&'c [TypeArgument]> {
    let declared = without_optional_layers(context.declared_literal.as_ref()?);
    let TypeKind::Custom(declared_name, Some(arguments)) = &declared.kind else {
        return None;
    };
    (declared_name == name).then_some(arguments.as_slice())
}

/// Binds each of `generics` not yet in `bound` to the type `arguments` spells
/// at its position. A value argument, or a type an error stands in for,
/// binds nothing.
fn bind_from_type_arguments(
    generics: &[GenericDefinition],
    arguments: &[TypeArgument],
    bound: &mut HashMap<String, Type>,
) {
    for (generic, argument) in generics.iter().zip(arguments) {
        let TypeArgKind::Type(ty, _) = &argument.node else {
            continue;
        };
        if ty.kind != TypeKind::Error {
            bound
                .entry(generic.name.clone())
                .or_insert_with(|| (**ty).clone());
        }
    }
}
