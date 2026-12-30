// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A vector's leading components read as one shorter vector, and a shorter
//! vector widened by a constructor.
//!
//! `v.xy` and `v.xyz` of a `Vec4`, and `v.xy` of a `Vec3`, read the vector's
//! first two or three components as a vector of the same component type
//! ([`leading_read_width`] says which names those are). `Vec4(v3, w)`,
//! `Vec3(v2, z)` and `Vec4(v2, z, w)` construct a vector from a shorter one
//! written first, filling its leading fields with that vector's components,
//! then the fields after them from the arguments that follow.
//!
//! Neither has a form of its own past the type checker: lowering spells a
//! read as the component reads `v.x`, `v.y`, … gathered into the shorter
//! vector, and a widening constructor as the aggregate of the leading
//! vector's components and the arguments after it, the instructions every
//! backend already lowers for `v.x` and `Vec4(a, b, c, d)`. A read is a new
//! value and no place, so a write through it is refused.

use std::collections::HashMap;

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::type_arguments::type_argument;
use crate::ast::types::{
    leading_read_width, vec_dim, vec_type_dim, vec_type_name, written_vec_dim, Type, TypeKind,
};
use crate::type_checker::context::{StructDefinition, TypeDefinition};
use crate::type_checker::place_reads::value_spelling;
use crate::type_checker::TypeChecker;

/// A leading read of a vector: the shorter vector it gives, and the names
/// of the components it reads, in order.
pub(crate) struct LeadingRead<'d> {
    /// The vector the read gives, of the receiver's component type.
    pub(crate) ty: TypeKind,
    /// The name of that vector's type (`Vec3`).
    pub(crate) name: &'static str,
    /// The receiver's components the read takes, first to last.
    pub(crate) components: Vec<&'d str>,
    /// The receiver's components the read leaves out, first to last.
    pub(crate) rest: Vec<&'d str>,
    /// The name of the receiver's vector type (`Vec4`).
    pub(crate) receiver: &'d str,
}

/// The leading read `read` of a value of `receiver`, when `receiver` is a
/// compiler-known vector written with its component and `read` spells two
/// or more of its leading components, fewer than it has. `None` otherwise.
pub(crate) fn leading_vector_read<'d>(
    receiver: &TypeKind,
    read: &str,
    definitions: &'d HashMap<String, TypeDefinition>,
) -> Option<LeadingRead<'d>> {
    let TypeKind::Custom(name, type_args) = receiver else {
        return None;
    };
    written_vec_dim(name, type_args.as_deref())?;
    let (receiver, TypeDefinition::Struct(def)) = definitions.get_key_value(name)? else {
        return None;
    };
    let names = def.fields.iter().map(|(field, _, _)| field.as_str());
    let width = leading_read_width(names.clone(), read)?;
    let name = vec_type_name(width)?;
    Some(LeadingRead {
        ty: TypeKind::Custom(name.to_string(), type_args.clone()),
        name,
        components: names.clone().take(width).collect(),
        rest: names.skip(width).collect(),
        receiver: receiver.as_str(),
    })
}

/// How many leading fields of the struct `name`, defined `def`, a
/// construction's first positional argument, of type `first`, fills: every
/// component of a shorter compiler-known vector, when `name` is itself a
/// compiler-known vector generic over its component. `Vec4(v3, w)` fills
/// `x`, `y` and `z` from `v3`. `None` for any other construction, whose
/// first argument fills its first field alone.
pub(crate) fn widening_width(
    name: &str,
    def: &StructDefinition,
    first: &TypeKind,
) -> Option<usize> {
    let dim = vec_dim(name)?;
    let is_generic_over_a_component = def.generics.as_ref().is_some_and(|g| g.len() == 1);
    let width = vec_type_dim(first)?;
    (is_generic_over_a_component && width < dim).then_some(usize::from(width))
}

/// The leading vector of a widening construction, as the construction's
/// fields are checked against it.
pub(crate) struct Widening {
    /// How many leading fields the vector fills.
    pub(crate) width: usize,
    /// The type it is checked at: the vector of `width` components of the
    /// type the first field declares, `Vec3<T>` for `Vec4(v3, w)`.
    pub(crate) declared: Type,
    /// The name it is reported under: the names of the fields it fills run
    /// together, `xyz` for `Vec4(v3, w)`, the leading read that gives such
    /// a vector back.
    pub(crate) name: String,
}

/// The leading vector a construction of the struct `name`, defined `def`,
/// opens with, when its first positional argument, of type `first`, widens
/// ([`widening_width`]).
pub(crate) fn widening(name: &str, def: &StructDefinition, first: &TypeKind) -> Option<Widening> {
    let width = widening_width(name, def, first)?;
    let (_, component, _) = def.fields.first()?;
    let kind = TypeKind::Custom(
        vec_type_name(width)?.to_string(),
        Some(vec![type_argument(component.clone())]),
    );
    Some(Widening {
        width,
        declared: Type::new(kind, component.span),
        name: (def.fields.iter().take(width))
            .map(|(field, _, _)| field.as_str())
            .collect(),
    })
}

/// The help of a refused member of the compiler-known vector `name`,
/// defined `def`: the components it reads, its leading reads, and a
/// constructor building any other selection, `Vec3(v.z, v.y, v.x)` off a
/// `Vec4`.
pub(crate) fn vector_members_help(def: &StructDefinition, name: &str) -> String {
    let names: Vec<&str> = def
        .fields
        .iter()
        .map(|(field, _, _)| field.as_str())
        .collect();
    let leading: Vec<String> = (2..names.len())
        .map(|width| format!("'{}'", names[..width].concat()))
        .collect();
    let leading = if leading.is_empty() {
        String::new()
    } else {
        format!(
            ", and its leading components as one shorter vector, {}",
            joined(&leading)
        )
    };
    let quoted: Vec<String> = names.iter().map(|field| format!("'{field}'")).collect();
    let picked: Vec<String> = (names.iter().take(3).rev())
        .map(|field| format!("v.{field}"))
        .collect();
    let built = vec_type_name(picked.len()).unwrap_or(name);
    format!(
        "a {name} reads its components {}{leading}; any other selection is built with a constructor, such as '{built}({})'",
        joined(&quoted),
        picked.join(", ")
    )
}

/// `items` as a sentence lists them: `'x', 'y' and 'z'`.
fn joined(items: &[String]) -> String {
    match items.split_last() {
        Some((last, leading)) if !leading.is_empty() => {
            format!("{} and {last}", leading.join(", "))
        }
        Some((last, _)) => last.clone(),
        None => String::new(),
    }
}

/// The refusal of a widening construction of the vector `name` whose
/// leading vector, of type `first`, fills `width` fields and is followed by
/// `following` more positional arguments than the vector has fields left.
pub(crate) fn widening_past_its_fields(
    name: &str,
    (width, first): (usize, &Type),
    following: usize,
) -> String {
    let leading = if let TypeKind::Custom(leading, _) = &first.kind {
        leading.as_str()
    } else {
        name
    };
    let dim = vec_dim(name).map_or(0, usize::from);
    format!(
        "Too many components for '{name}': the leading {leading} gives {width} and {following} more are written, {} in all, where a {name} has {dim}",
        width + following
    )
}

/// What a write through the leading read `read` would land in, said of
/// `subject` (`it`, or the read as written) and the value spelled `holder`
/// the read is taken off, and the help that repairs it: the components
/// assigned one at a time, or a new vector assigned whole.
pub(crate) fn leading_read_refusal(
    read: &LeadingRead<'_>,
    (subject, holder): (&str, &str),
) -> (String, String) {
    let quoted: Vec<String> = (read.components.iter())
        .map(|name| format!("'{name}'"))
        .collect();
    let components = joined(&quoted);
    let what = format!(
        "{subject} reads {components} of '{holder}' into a new {}, which no write lands in",
        read.name
    );
    let one_at_a_time: Vec<String> = (read.components.iter())
        .map(|name| format!("'{holder}.{name} = …'"))
        .collect();
    let kept: String = (read.rest.iter())
        .map(|name| format!(", {holder}.{name}"))
        .collect();
    let help = format!(
        "assign the components one at a time ({}), or build a new vector and assign it whole ('{holder} = {}(…{kept})')",
        one_at_a_time.join(", "),
        read.receiver
    );
    (what, help)
}

impl TypeChecker {
    /// What a write into `target`, a path through the leading read `read`,
    /// would land in, and the help that repairs it
    /// ([`leading_read_refusal`]). `None` when `read` is no leading read.
    pub(crate) fn write_through_leading_read(
        &self,
        read: &Expression,
        target: &Expression,
    ) -> Option<(String, String)> {
        let ExpressionKind::Member(holder, prop) = &read.node else {
            return None;
        };
        let ExpressionKind::Identifier(name, _) = &prop.node else {
            return None;
        };
        let definitions = &self.type_table.global_type_definitions;
        let leading = leading_vector_read(&self.get_type(holder.id)?.kind, name, definitions)?;
        let holder = value_spelling(holder);
        let subject = if std::ptr::eq(read, target) {
            "it".to_string()
        } else {
            format!("'{}'", value_spelling(read))
        };
        Some(leading_read_refusal(&leading, (&subject, &holder)))
    }
}
