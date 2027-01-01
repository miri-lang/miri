// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The fields of a gpu-resident struct or class binding.
//!
//! A `gpu let` or `gpu var` binding of a struct or class groups its fields at
//! compile time only. Each field means what a loose gpu binding of the
//! field's type means: an array field is a device buffer of its own, and a
//! number field binds as a loose `gpu var x = 0.0` does. A kernel names a
//! field, never the struct whole, and a pass binds the fields it names.
//!
//! The checker gives each field it sees named a binding of its own, named
//! `bloom.spots` ([`field_binding_name`]) and defined beside the struct's
//! binding, so every check that reads a captured name by its binding (its
//! residency, whether it is a buffer, whether a pass writes it) reads the
//! field as it reads a loose binding. It records each `root.field` place
//! naming one ([`OutArguments::record_field_binding`]); the walks over a
//! body's writes and reads, and lowering, read that record through
//! [`OutArgumentQuery::names_field_binding`].
//!
//! [`OutArguments::record_field_binding`]: super::out_positions::OutArguments::record_field_binding
//! [`OutArgumentQuery::names_field_binding`]: crate::ast::gpu_writes::OutArgumentQuery::names_field_binding

use std::collections::{HashMap, HashSet};

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::place_path::{field_binding_name, member_names};
use crate::ast::statement::BindingResidency;
use crate::ast::types::{array_element_and_size, is_unresolved, vec_type_dim, Type, TypeKind};

use super::context::{collect_class_fields_all, Context, SymbolInfo, TypeDefinition};
use super::TypeChecker;

impl TypeChecker {
    /// Notes the place `member`, of type `field_ty`, as a field binding when
    /// it is `root.field` with `root` a gpu-resident struct or class binding
    /// and `field` one of its fields: defines the field's binding beside
    /// `root`'s and records the place. `root` read whole defines the binding
    /// of each of its fields.
    pub(crate) fn note_field_binding(
        &mut self,
        member: &Expression,
        field_ty: &Type,
        context: &mut Context,
    ) {
        if let ExpressionKind::Identifier(root, None) = &member.node {
            self.note_group_read(root, context);
            return;
        }
        let Some((root, field)) = member_names(member) else {
            return;
        };
        if matches!(field_ty.kind, TypeKind::Error) || is_unresolved(&field_ty.kind) {
            return;
        }
        let Some(info) = context.resolve_info(root) else {
            return;
        };
        let definitions = &self.type_table.global_type_definitions;
        let is_group = info.residency == BindingResidency::Gpu
            && !info.is_parameter
            && group_fields(&info.ty.kind, definitions)
                .is_some_and(|fields| fields.contains(&field));
        if !is_group {
            return;
        }
        let binding = field_binding_info(info, field_ty.clone());
        context.define_beside(root, field_binding_name(root, field), binding);
        self.out_arguments.record_field_binding(member.id);
    }

    /// Infers `receiver`, a method call's receiver, when it is a field of a
    /// gpu-resident struct or class, so the field is known for the binding of
    /// its own it is before the call on it is judged.
    pub(crate) fn note_receiver_field(&mut self, receiver: &Expression, context: &mut Context) {
        let is_field =
            member_names(receiver).is_some_and(|(root, _)| self.names_field_group(root, context));
        if is_field {
            self.infer_expression(receiver, context);
        }
    }

    /// Defines the binding of every field of `root` beside it when `root` is
    /// a gpu-resident struct or class binding read whole: a kernel hands it
    /// whole to a function as all of its fields.
    fn note_group_read(&mut self, root: &str, context: &mut Context) {
        let Some(info) = context.resolve_info(root) else {
            return;
        };
        if info.residency != BindingResidency::Gpu || info.is_parameter {
            return;
        }
        let definitions = &self.type_table.global_type_definitions;
        let Some(fields) = group_field_types(&info.ty.kind, definitions) else {
            return;
        };
        let bindings: Vec<(String, SymbolInfo)> = (fields.into_iter())
            .map(|(field, ty)| {
                let name = field_binding_name(root, field);
                (name, field_binding_info(info, ty.clone()))
            })
            .collect();
        for (name, binding) in bindings {
            context.define_beside(root, name, binding);
        }
    }

    /// Whether `name` names a gpu-resident struct or class binding in
    /// `context`, whose fields are bindings of their own.
    pub(crate) fn names_field_group(&self, name: &str, context: &Context) -> bool {
        context.resolve_info(name).is_some_and(|info| {
            info.residency == BindingResidency::Gpu
                && !info.is_parameter
                && group_fields(&info.ty.kind, &self.type_table.global_type_definitions).is_some()
        })
    }
}

/// The binding of a field, of type `ty`, of the gpu-resident struct or class
/// binding `root`: as mutable as `root`, gpu-resident, declared with it.
fn field_binding_info(root: &SymbolInfo, ty: Type) -> SymbolInfo {
    let mut binding = SymbolInfo::new(
        ty,
        root.mutable,
        false,
        root.visibility.clone(),
        root.module.clone(),
        None,
    );
    binding.residency = BindingResidency::Gpu;
    binding.declared_at = root.declared_at;
    binding.module_scope = root.module_scope;
    binding
}

/// The fields of each gpu-resident struct or class binding `name` names
/// whole, in `context`: the bindings defined beside it, `bloom.spots` beside
/// `bloom`. Empty for any other name.
pub(crate) fn group_field_names(name: &str, context: &Context) -> Vec<String> {
    let is_gpu = (context.resolve_info(name))
        .is_some_and(|info| info.residency == BindingResidency::Gpu && !info.is_parameter);
    if !is_gpu {
        return Vec::new();
    }
    context.names_beside(name, &format!("{name}."))
}

/// `names` with the field bindings of each gpu-resident struct or class
/// binding among them added: `bloom.spots` beside `bloom`. Only a field some
/// place names has a binding.
pub(crate) fn with_field_bindings(names: HashSet<String>, context: &Context) -> HashSet<String> {
    let fields: Vec<String> = (names.iter())
        .filter(|name| {
            context
                .resolve_info(name)
                .is_some_and(|info| info.residency == BindingResidency::Gpu)
        })
        .flat_map(|name| context.names_beside(name, &format!("{name}.")))
        .collect();
    let mut names = names;
    names.extend(fields);
    names
}

/// The fields, in layout order, a gpu-resident binding of `kind` holds as
/// bindings of their own: those of a struct or class the program declares
/// with an array field, each array a device buffer of its own. `None` for any
/// other type: an array or a vector is one buffer or value the device holds
/// whole, and an aggregate with no array field is outside this grouping.
pub(crate) fn group_fields<'d>(
    kind: &TypeKind,
    definitions: &'d HashMap<String, TypeDefinition>,
) -> Option<Vec<&'d str>> {
    let fields = group_field_types(kind, definitions)?;
    Some(fields.into_iter().map(|(field, _)| field).collect())
}

/// The fields [`group_fields`] names, each with the type its definition
/// declares it at.
fn group_field_types<'d>(
    kind: &TypeKind,
    definitions: &'d HashMap<String, TypeDefinition>,
) -> Option<Vec<(&'d str, &'d Type)>> {
    if vec_type_dim(kind).is_some() || array_element_and_size(kind).is_some() {
        return None;
    }
    let TypeKind::Custom(name, _) = kind else {
        return None;
    };
    let fields: Vec<(&str, &Type)> = match definitions.get(name)? {
        TypeDefinition::Struct(definition) => (definition.fields.iter())
            .map(|(field, ty, _)| (field.as_str(), ty))
            .collect(),
        TypeDefinition::Class(definition) => (collect_class_fields_all(definition, definitions)
            .into_iter())
        .map(|(field, info)| (field, &info.ty))
        .collect(),
        TypeDefinition::Enum(_)
        | TypeDefinition::Trait(_)
        | TypeDefinition::Generic(_)
        | TypeDefinition::Alias(_) => return None,
    };
    let holds_a_buffer = (fields.iter()).any(|(_, ty)| array_element_and_size(&ty.kind).is_some());
    holds_a_buffer.then_some(fields)
}
