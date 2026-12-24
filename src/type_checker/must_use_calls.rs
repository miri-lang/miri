// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Which calls hand back a result their caller must read.
//!
//! A function or a method declared `@must_use` asks every caller to read what
//! it returns. The mark is found through the declaration the call reaches —
//! the function its name resolved to, or the method its receiver's type
//! declares or inherits — never by the function's name. A method carries the
//! mark of every declaration it overrides: a base class's method, or a trait's
//! method it implements, so a subclass's override cannot drop the contract a
//! caller holding the base relies on.
//!
//! Whether the result is read is answered where every discarded value is
//! (`refuse_discarded_must_use`): this module only says whether the call asks.

use crate::ast::types::{Type, TypeKind};
use crate::ast::{Expression, ExpressionKind, MUST_USE_ATTRIBUTE};
use crate::type_checker::attributes::has_attribute;
use crate::type_checker::context::{
    class_ancestry, trait_lineage, MethodInfo, SymbolInfo, TypeDefinition,
};
use crate::type_checker::function_analysis::DeclaredFunction;
use crate::type_checker::TypeChecker;

impl TypeChecker {
    /// Records the function `name` of the module being checked as one whose
    /// result its callers must read, when its `attributes` say so.
    pub(crate) fn note_must_use_declaration(
        &mut self,
        name: &str,
        attributes: &[crate::ast::Attribute],
    ) {
        if has_attribute(attributes, MUST_USE_ATTRIBUTE) {
            let declared = self.declared_here(name);
            self.fn_analysis.must_use_functions.insert(declared);
        }
    }

    /// Records the identifier `expr_id`, written as `written` and resolved to
    /// the module-level declaration `info`, as naming a `@must_use` function.
    /// A function a body declares under the same name is another declaration,
    /// so its caller never records one.
    pub(crate) fn note_must_use_callee(
        &mut self,
        expr_id: usize,
        written: &str,
        info: &SymbolInfo,
    ) {
        let analysis = &mut self.fn_analysis;
        if !analysis.must_use_functions.is_empty()
            && matches!(info.ty.kind, TypeKind::Function(_))
            && analysis
                .must_use_functions
                .contains(&DeclaredFunction::resolved(written, info))
        {
            analysis.must_use_callees.insert(expr_id);
        }
    }

    /// The name of the `@must_use` function or method the call `value`
    /// reaches, as a warning names it: `put`, or `Store.set` for a method read
    /// off a `Store`. `None` when `value` is no call, or its callee asks
    /// nothing of its caller.
    pub(crate) fn must_use_callee(&self, value: &Expression) -> Option<String> {
        let ExpressionKind::Call(callee, _) = &value.node else {
            return None;
        };
        self.must_use_callee_named(callee)
    }

    /// The same for the callee expression `callee` of a call.
    fn must_use_callee_named(&self, callee: &Expression) -> Option<String> {
        if let ExpressionKind::GenericType(base, _, _)
        | ExpressionKind::TypeDeclaration(base, _, _, _) = &callee.node
        {
            return self.must_use_callee_named(base);
        }
        if let ExpressionKind::Member(receiver, member) = &callee.node {
            return (self.must_use_function(member))
                .or_else(|| self.must_use_method(receiver, member));
        }
        self.must_use_function(callee)
    }

    /// The name of the `@must_use` function the identifier `named` resolved
    /// to where it was written, a module alias's member included.
    fn must_use_function(&self, named: &Expression) -> Option<String> {
        if !self.fn_analysis.must_use_callees.contains(&named.id) {
            return None;
        }
        self.declared_callee(named.id)
            .map(|declared| declared.name.clone())
    }

    /// The name of the `@must_use` method `member` read off `receiver` is,
    /// spelled after the type its receiver names.
    fn must_use_method(&self, receiver: &Expression, member: &Expression) -> Option<String> {
        let ExpressionKind::Identifier(method, _) = &member.node else {
            return None;
        };
        let receiver_type = self.get_type(receiver.id)?;
        let owner = (self.receiver_owners(receiver_type).into_iter())
            .find(|owner| self.method_marked_must_use(owner, method))?;
        Some(format!("{owner}.{method}"))
    }

    /// The types whose methods a receiver of type `receiver_type` reaches:
    /// the type a static call names, each bound of a type parameter, or the
    /// declaration a value's methods belong to.
    fn receiver_owners(&self, receiver_type: &Type) -> Vec<String> {
        if let TypeKind::Meta(held) = &receiver_type.kind {
            return self.method_owner(held).into_iter().collect();
        }
        if let TypeKind::Generic(_, bounds) = &receiver_type.kind {
            return (bounds.iter())
                .filter_map(|bound| self.method_owner(&bound.ty))
                .collect();
        }
        self.method_owner(receiver_type).into_iter().collect()
    }

    /// Whether `method`, called on a receiver of the type named `owner`,
    /// reaches a declaration marked `@must_use`: the type's own, one a class
    /// it extends declares, or one a trait it implements declares.
    fn method_marked_must_use(&self, owner: &str, method: &str) -> bool {
        let definitions = &self.type_table.global_type_definitions;
        let marked = |info: Option<&MethodInfo>| {
            info.is_some_and(|info| has_attribute(&info.attributes, MUST_USE_ATTRIBUTE))
        };
        let trait_marks = |trait_name: &str| {
            trait_lineage(definitions, trait_name).any(|(_, def)| marked(def.methods.get(method)))
        };
        match definitions.get(owner) {
            Some(TypeDefinition::Class(_)) => class_ancestry(owner, definitions).any(|(_, def)| {
                marked(def.methods.get(method))
                    || def.traits.iter().any(|listed| trait_marks(listed))
            }),
            Some(TypeDefinition::Trait(_)) => trait_marks(owner),
            Some(TypeDefinition::Enum(def)) => marked(def.methods.get(method)),
            Some(
                TypeDefinition::Struct(_) | TypeDefinition::Generic(_) | TypeDefinition::Alias(_),
            )
            | None => false,
        }
    }
}
