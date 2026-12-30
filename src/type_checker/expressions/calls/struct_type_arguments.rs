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
//!
//! A construction whose parameters only numbers written in the source bound
//! (`Vec2(1.0, 2.0)`, read as a `Vec2<float>`) has no width of its own, so
//! where it meets a type that names the struct after it was checked — an
//! operand of an operator, a field, a declared element — it is rebuilt at
//! that type's arguments, each number at its field's width.

use std::borrow::Cow;
use std::collections::HashMap;

use crate::ast::type_arguments::{TypeArgKind, TypeArgument};
use crate::ast::types::{Type, TypeKind};
use crate::ast::{Expression, ExpressionKind};
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::context::{Context, GenericDefinition, StructDefinition, TypeDefinition};
use crate::type_checker::diagnostics::spelled;
use crate::type_checker::expressions::collections::without_optional_layers;
use crate::type_checker::type_mismatch::TypeSides;
use crate::type_checker::vector_reads::{widening, Widening};
use crate::type_checker::TypeChecker;

/// One field of a constructed struct with the argument written for it, if
/// any, and that argument's inferred type. A widening construction's leading
/// vector stands for the fields it fills as one ([`Widening`]).
pub(super) struct FieldArgument<'a> {
    pub(super) name: Cow<'a, str>,
    pub(super) declared: Cow<'a, Type>,
    pub(super) argument: Option<(&'a Expression, Type)>,
}

/// Each field of `def` with the argument written for it: the positional ones
/// in field order, then the named one taken out of `named_args`. A
/// `widening` leading vector takes the first positional argument for the
/// fields it fills. Also whether more positional arguments are written than
/// `def` has fields.
pub(super) fn paired_field_arguments<'a, 'n: 'a>(
    def: &'a StructDefinition,
    positional_args: &[(&'a Expression, Type)],
    named_args: &mut HashMap<String, (&'n Expression, Type, Span)>,
    widening: Option<Widening>,
) -> (Vec<FieldArgument<'a>>, bool) {
    let mut positional = positional_args.iter();
    let mut fields = Vec::with_capacity(def.fields.len());
    let mut skipped = 0;
    if let Some(widening) = widening {
        skipped = widening.width;
        fields.push(FieldArgument {
            name: Cow::Owned(widening.name),
            declared: Cow::Owned(widening.declared),
            argument: positional.next().map(|(expr, ty)| (*expr, ty.clone())),
        });
    }
    for (name, declared, _) in def.fields.iter().skip(skipped) {
        let argument = match positional.next() {
            Some((expr, ty)) => Some((*expr, ty.clone())),
            None => named_args.remove(name).map(|(expr, ty, _)| (expr, ty)),
        };
        fields.push(FieldArgument {
            name: Cow::Borrowed(name),
            declared: Cow::Borrowed(declared),
            argument,
        });
    }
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
                .filter_map(|field| Some((&*field.declared, &field.argument.as_ref()?.1)))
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
            self.substitute_type(&field.declared, bound)
        } else {
            (*field.declared).clone()
        };
        // The field declares a width, so a literal initializer takes it.
        let arg_type = self
            .build_at_declared(arg_expr, arg_type, &field_type, context)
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

impl TypeChecker {
    /// The type the construction `expr` is built at where it meets
    /// `declared`, recorded on it and on every number written inside it,
    /// when it constructs a generic struct with no type arguments written,
    /// so its type arguments were bound by its arguments alone, and each
    /// argument either already holds its field's type at `declared` or is a
    /// number written in the source (or such a construction) that takes it.
    /// Such a construction has no width of its own, as none of its numbers
    /// has: `Vec2(1.0, 2.0)` beside a `Vec2<f32>` is a `Vec2<f32>`, as `1.0`
    /// beside an `f32` is an `f32`. `None`, with nothing recorded, for any
    /// other value.
    pub(crate) fn construction_at_declared(
        &mut self,
        expr: &Expression,
        declared: &Type,
        context: &Context,
    ) -> Option<Type> {
        let taken = self.fields_taking_declared(expr, declared, context)?;
        for (argument, field) in taken {
            self.record_argument_at_field(argument, &field, context);
        }
        let built = Type::new(declared.kind.clone(), expr.span);
        self.type_table.types.insert(expr.id, built.clone());
        Some(built)
    }

    /// Whether [`Self::construction_at_declared`] builds `expr` at
    /// `declared`, judged without recording anything.
    pub(crate) fn construction_takes(
        &self,
        expr: &Expression,
        declared: &Type,
        context: &Context,
    ) -> bool {
        self.fields_taking_declared(expr, declared, context)
            .is_some()
    }

    /// Each argument of the construction `expr` that takes its field's type
    /// at `declared`, paired with that type, when every other argument
    /// already holds its field's type there and one at least takes it;
    /// `None` otherwise. Nothing is recorded.
    fn fields_taking_declared<'e>(
        &self,
        expr: &'e Expression,
        declared: &Type,
        context: &Context,
    ) -> Option<Vec<(&'e Expression, Type)>> {
        let ExpressionKind::Call(callee, arguments) = &expr.node else {
            return None;
        };
        let def = self.struct_constructed_unwritten(callee, declared, context)?;
        let TypeKind::Custom(name, Some(declared_arguments)) = &declared.kind else {
            return None;
        };
        let mut bound = HashMap::new();
        bind_from_type_arguments(def.generics.as_deref()?, declared_arguments, &mut bound);
        let leading = (arguments.first())
            .filter(|argument| !matches!(argument.node, ExpressionKind::NamedArgument(..)))
            .and_then(|argument| self.get_type(argument.id))
            .and_then(|first| widening(name, def, &first.kind));
        let mut taken = Vec::new();
        for (field, argument) in fields_written_in(def, arguments, leading)? {
            let field = self.substitute_type(&field, &bound);
            let value = named_value(argument);
            let own = self.get_type(value.id)?;
            if own.kind == field.kind {
                continue;
            }
            let takes = self.written_number_takes_width(value, own, &field, context)
                || self
                    .fields_taking_declared(value, &field, context)
                    .is_some();
            if !takes {
                return None;
            }
            taken.push((argument, field));
        }
        (!taken.is_empty()).then_some(taken)
    }

    /// The definition of the generic struct `callee` constructs with no type
    /// arguments written on it, when `declared` names that struct; `None`
    /// for any other callee, so a component type the source writes out
    /// (`Vec2<float>(..)`) is never rebuilt.
    fn struct_constructed_unwritten<'d>(
        &'d self,
        callee: &Expression,
        declared: &Type,
        context: &'d Context,
    ) -> Option<&'d StructDefinition> {
        let TypeKind::Meta(constructed) = &self.get_type(callee.id)?.kind else {
            return None;
        };
        let (TypeKind::Custom(name, None), TypeKind::Custom(declared_name, Some(_))) =
            (&constructed.kind, &declared.kind)
        else {
            return None;
        };
        if name != declared_name {
            return None;
        }
        match self.resolve_visible_type(name, context)? {
            TypeDefinition::Struct(def) if def.generics.is_some() => Some(def),
            TypeDefinition::Struct(_)
            | TypeDefinition::Class(_)
            | TypeDefinition::Enum(_)
            | TypeDefinition::Trait(_)
            | TypeDefinition::Generic(_)
            | TypeDefinition::Alias(_) => None,
        }
    }

    /// Record `argument`, which [`Self::fields_taking_declared`] found takes
    /// `field`, at that type: a construction through its own arguments, a
    /// number at the field's width. A named argument is recorded through
    /// the value it names.
    fn record_argument_at_field(&mut self, argument: &Expression, field: &Type, context: &Context) {
        let value = named_value(argument);
        let Some(own) = self.get_type(value.id).cloned() else {
            return;
        };
        if self
            .construction_at_declared(value, field, context)
            .is_none()
        {
            self.record_literal_at_width(value, &own, field, context);
        }
        if let Some(recorded) = self.get_type(value.id).cloned() {
            self.type_table.types.insert(argument.id, recorded);
        }
    }
}

/// Each field of `def` a written argument among `arguments` fills, paired
/// with that argument: the positional ones in field order, then the named
/// ones by name. A `widening` leading vector is paired, at the type it is
/// checked at, with the first positional argument, for the fields it fills.
/// `None` when an argument names no field or more are written than `def`
/// has, so the construction was refused where it was written.
fn fields_written_in<'d, 'e>(
    def: &'d StructDefinition,
    arguments: &'e [Expression],
    widening: Option<Widening>,
) -> Option<Vec<(Cow<'d, Type>, &'e Expression)>> {
    let (mut leading, mut positional) = match widening {
        Some(widening) => (Some(widening.declared), widening.width),
        None => (None, 0),
    };
    arguments
        .iter()
        .map(|argument| {
            if let ExpressionKind::NamedArgument(name, _) = &argument.node {
                let field = def.fields.iter().find(|(field, _, _)| field == name);
                return field.map(|(_, declared, _)| (Cow::Borrowed(declared), argument));
            }
            if let Some(declared) = leading.take() {
                return Some((Cow::Owned(declared), argument));
            }
            positional += 1;
            let (_, declared, _) = def.fields.get(positional - 1)?;
            Some((Cow::Borrowed(declared), argument))
        })
        .collect()
}

/// The value a named argument names, or `argument` itself.
fn named_value(argument: &Expression) -> &Expression {
    if let ExpressionKind::NamedArgument(_, value) = &argument.node {
        value
    } else {
        argument
    }
}
