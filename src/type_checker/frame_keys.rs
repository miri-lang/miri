// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The keys a `gpu frame` pass asks about, found by their attribute.
//!
//! `frame.key_down(k)` and `frame.key_pressed(k)` take a variant of the enum
//! a module declares `@frame_key`. The compiler learns which enum that is
//! from the declaration and names no type of the standard library: the
//! first top-level enum carrying the mark is the one.

use crate::ast::common::Parameter;
use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::factory as ast_factory;
use crate::ast::types::{FrameKeySet, FunctionTypeData, Type, TypeKind, FRAME_INPUT_IDENT};
use crate::ast::FRAME_KEY_ATTRIBUTE;
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::context::Context;
use crate::type_checker::TypeChecker;

impl TypeChecker {
    /// The enum naming the keys a frame pass asks about, once a module has
    /// declared it.
    pub fn frame_key_enum(&self) -> Option<&str> {
        self.type_table.frame_key.as_deref()
    }

    /// Takes the top-level enum `name`, declared with `attributes`, as the
    /// one naming the frame's keys when it is marked so and no enum is yet.
    pub(crate) fn record_frame_key_enum(
        &mut self,
        name: &str,
        attributes: &[crate::ast::Attribute],
        is_local: bool,
    ) {
        let is_marked =
            crate::type_checker::attributes::has_attribute(attributes, FRAME_KEY_ATTRIBUTE);
        if is_marked && !is_local && self.type_table.frame_key.is_none() {
            self.type_table.frame_key = Some(name.to_string());
        }
    }

    /// The type of the frame's method `prop_name` when it asks about a key
    /// set: a function of one key answering `bool`. `None` for any other
    /// member, which the frame's fields answer.
    pub(crate) fn frame_key_query_type(&mut self, prop_name: &str, span: Span) -> Option<Type> {
        FrameKeySet::from_method_name(prop_name)?;
        let Some(key_enum) = self.frame_key_enum().map(str::to_string) else {
            self.report_error_with_help(
                DiagnosticCode::TypFieldNotFound,
                format!(
                    "'frame.{prop_name}' asks about a key, and no module the program uses \
                     declares the keys"
                ),
                span,
                "import the module declaring the enum marked `@frame_key`".to_string(),
            );
            return Some(ast_factory::make_type(TypeKind::Error));
        };
        Some(key_query_type(key_enum))
    }
}

impl TypeChecker {
    /// Whether the call of `func` in device code is a key query of the
    /// frame, refusing any argument but a key written as a constant: a kernel
    /// holds no value of the key enum, so the key a query tests is fixed
    /// where it is written.
    pub(crate) fn check_frame_key_query(
        &mut self,
        func: &Expression,
        positional_args: &[(&Expression, Type)],
        context: &Context,
    ) -> bool {
        let Some(set) = frame_key_query_set(func) else {
            return false;
        };
        for (arg, arg_type) in positional_args {
            // A value of another type is refused by the parameter's type.
            let is_key = matches!(&arg_type.kind, TypeKind::Custom(name, _)
                if Some(name.as_str()) == self.frame_key_enum());
            if !is_key || self.names_a_key_constant(arg) {
                continue;
            }
            let example = self
                .frame_key_enum()
                .map(|name| format!(", such as `{name}.{}`", first_variant_hint(self, name)))
                .unwrap_or_default();
            self.report_error(
                DiagnosticCode::TarGpuIncompatibleSignature,
                format!(
                    "`frame.{}` takes a key written as a constant{example}: {} holds no \
                     key value",
                    set.method_name(),
                    context.device_code_name()
                ),
                arg.span,
            );
        }
        true
    }

    /// Whether `arg` names a variant of the key enum by its type (`Key.W`).
    fn names_a_key_constant(&self, arg: &Expression) -> bool {
        let ExpressionKind::Member(obj, _) = &arg.node else {
            return false;
        };
        self.frame_key_enum()
            .is_some_and(|key_enum| self.type_identity_named_by(obj) == Some(key_enum))
    }
}

/// The key set the callee `func` asks about, when it is `frame.key_down` or
/// `frame.key_pressed`.
fn frame_key_query_set(func: &Expression) -> Option<FrameKeySet> {
    let ExpressionKind::Member(obj, prop) = &func.node else {
        return None;
    };
    let (ExpressionKind::Identifier(obj, _), ExpressionKind::Identifier(prop, _)) =
        (&obj.node, &prop.node)
    else {
        return None;
    };
    (obj == FRAME_INPUT_IDENT)
        .then(|| FrameKeySet::from_method_name(prop))
        .flatten()
}

/// The first variant of the key enum `name`, for a repair's example.
fn first_variant_hint(checker: &TypeChecker, name: &str) -> String {
    match checker.type_table.global_type_definitions.get(name) {
        Some(crate::type_checker::context::TypeDefinition::Enum(definition)) => definition
            .variants
            .keys()
            .next()
            .cloned()
            .unwrap_or_default(),
        Some(_) | None => String::new(),
    }
}

/// `fn(key <key_enum>) bool`, the type of both key queries.
fn key_query_type(key_enum: String) -> Type {
    let key_type = ast_factory::make_type(TypeKind::Custom(key_enum, None));
    let bool_type = ast_factory::make_type(TypeKind::Boolean);
    ast_factory::make_type(TypeKind::Function(Box::new(FunctionTypeData {
        generics: None,
        params: vec![Parameter {
            name_span: Default::default(),
            name: "key".to_string(),
            typ: Box::new(ast_factory::type_expr_non_null(key_type)),
            guard: None,
            default_value: None,
            is_out: false,
            residency: None,
        }],
        return_type: Some(Box::new(ast_factory::type_expr_non_null(bool_type))),
    })))
}
