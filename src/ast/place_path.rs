// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The shape of a place written as fields and elements of a root.
//!
//! `grid[i].cells[j]`, `self.slot` and `h.conn` are places: a root expression
//! and a chain of field and element steps taken from it. Lowering a write,
//! finding the parameters and receivers a body writes, refusing a store
//! through an immutable binding and refusing a store that closes a cycle all
//! read a place's shape, so they read it here, and a new kind of step is
//! taught once.

use std::borrow::Cow;

use crate::ast::expression::{Expression, ExpressionKind};

/// One field or element step of a place, read off the expression that takes
/// it.
pub enum PathLink<'e> {
    /// `object.prop`: the object, the field, and the whole expression.
    Member(&'e Expression, &'e Expression, &'e Expression),
    /// `collection[index]`: the collection, the index, and the whole
    /// expression.
    Index(&'e Expression, &'e Expression, &'e Expression),
}

impl<'e> PathLink<'e> {
    /// The value the step is taken from: `object` in `object.prop`,
    /// `collection` in `collection[index]`.
    pub fn holder(&self) -> &'e Expression {
        match self {
            PathLink::Member(holder, _, _) | PathLink::Index(holder, _, _) => holder,
        }
    }

    /// The place the step reaches: the whole `object.prop` or
    /// `collection[index]`.
    pub fn place(&self) -> &'e Expression {
        match self {
            PathLink::Member(_, _, place) | PathLink::Index(_, _, place) => place,
        }
    }
}

/// The expression a place starts at, and the field and element steps taken
/// from it, in the order they are taken: the step nearest the root first.
pub fn path_links(expr: &Expression) -> (&Expression, Vec<PathLink<'_>>) {
    let mut links = Vec::new();
    let mut root = expr;
    loop {
        if let ExpressionKind::Member(inner, prop) = &root.node {
            links.push(PathLink::Member(inner, prop, root));
            root = inner;
        } else if let ExpressionKind::Index(collection, index) = &root.node {
            links.push(PathLink::Index(collection, index, root));
            root = collection;
        } else {
            break;
        }
    }
    links.reverse();
    (root, links)
}

/// The expressions reaching the place `expr` computes, in the order they are
/// taken: its root when that is not a binding (a call, say), then each
/// step's index. `f(p)` in `xs[f(p)]`, `g(p)` in `o.items[g(p)].n`, and
/// nothing in `self.slot` or `h.conn`. A walk looking for calls reads a
/// written target through these, so a call in a target is seen as one
/// written anywhere else.
pub fn place_operands(expr: &Expression) -> impl Iterator<Item = &Expression> {
    let (root, links) = path_links(expr);
    let is_binding = matches!(
        root.node,
        ExpressionKind::Identifier(..) | ExpressionKind::Super
    );
    let computed_root = (!is_binding).then_some(root);
    let indexes = links.into_iter().filter_map(|link| match link {
        PathLink::Index(_, index, _) => Some(index),
        PathLink::Member(..) => None,
    });
    computed_root.into_iter().chain(indexes)
}

/// The expression a place starts at: `expr` with every field and element step
/// taken off.
pub fn path_root(expr: &Expression) -> &Expression {
    let mut root = expr;
    while let ExpressionKind::Member(inner, _) | ExpressionKind::Index(inner, _) = &root.node {
        root = inner;
    }
    root
}

/// The name of the binding a place starts at: `buf` for `buf`, `buf[i]` and
/// `buf[i].x`; `None` for a place starting at anything but a name.
pub fn path_root_name(expr: &Expression) -> Option<&str> {
    let ExpressionKind::Identifier(name, _) = &path_root(expr).node else {
        return None;
    };
    Some(name)
}

/// The name a field of a gpu-resident struct or class binding is known by as
/// a binding of its own: `bloom.spots` for the field `spots` of `bloom`. No
/// source identifier holds a `.`, so the name is no other binding's.
pub fn field_binding_name(root: &str, field: &str) -> String {
    format!("{root}.{field}")
}

/// The binding and the field `root.field` names, when both are written as
/// names; `None` for any other expression.
pub fn member_names(expr: &Expression) -> Option<(&str, &str)> {
    let ExpressionKind::Member(object, field) = &expr.node else {
        return None;
    };
    let ExpressionKind::Identifier(root, None) = &object.node else {
        return None;
    };
    let ExpressionKind::Identifier(field, None) = &field.node else {
        return None;
    };
    Some((root, field))
}

/// The binding a place starts at, with the steps taken from it: the name the
/// place is rooted at and every step, or, when the place starts with a field
/// `is_field_binding` says is a binding of its own, that field's name
/// ([`field_binding_name`]) and the steps after it. `bloom.spots[i]` is the
/// binding `bloom.spots` and `[i]`. `None` for a place starting at anything
/// but a name.
pub fn named_place<'e>(
    expr: &'e Expression,
    is_field_binding: &dyn Fn(&Expression) -> bool,
) -> Option<(Cow<'e, str>, Vec<PathLink<'e>>)> {
    let (root, mut links) = path_links(expr);
    let ExpressionKind::Identifier(name, _) = &root.node else {
        return None;
    };
    let field = match links.first() {
        Some(PathLink::Member(_, _, place)) if is_field_binding(place) => member_names(place),
        Some(PathLink::Member(..) | PathLink::Index(..)) | None => None,
    };
    let Some((root, field)) = field else {
        return Some((Cow::Borrowed(name.as_str()), links));
    };
    links.remove(0);
    Some((Cow::Owned(field_binding_name(root, field)), links))
}

/// The name of the binding `expr` is, written whole: a name, or a field
/// `is_field_binding` says is a binding of its own. `None` for any other
/// expression, a step into a binding included.
pub fn binding_name<'e>(
    expr: &'e Expression,
    is_field_binding: &dyn Fn(&Expression) -> bool,
) -> Option<Cow<'e, str>> {
    if let ExpressionKind::Identifier(name, _) = &expr.node {
        return Some(Cow::Borrowed(name.as_str()));
    }
    if !is_field_binding(expr) {
        return None;
    }
    let (root, field) = member_names(expr)?;
    Some(Cow::Owned(field_binding_name(root, field)))
}
