// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The methods whose result is a borrow of their receiver at run time.
//!
//! A runtime entry point declared to lend an element
//! ([`crate::runtime_effects::RuntimeEffect::hands_back_a_borrow`]) hands
//! back a reference the collection keeps owning. A method whose body only
//! returns what such an entry point lends out of `self`
//! (`fn nth_value(index int) V: miri_rt_map_value_at(self, index)`) hands
//! that borrow on to its caller as it is: the body funds no reference of
//! its own for its result, and every call of it reads the result as a
//! borrow of its receiver, the way a read of the entry itself would be.
//!
//! TODO: a body returning a field or an element of `self` (`fn peek() Res:
//! self.r`) hands back a place of its receiver too, but still funds its
//! result: reading through it gives a resource a second holder while the
//! temporary lives.
//!
//! Both ends read one answer, [`super::TypeChecker::lends_result`], so a
//! body returning an unfunded result and a caller expecting a funded one
//! never meet. That answer holds only for a method no call reaches through
//! a vtable: a virtual call reads no body's convention, and a body of an
//! override returning a funded result would disagree.

use std::collections::HashSet;

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::statement::{Statement, StatementKind, RECEIVER_PARAM_NAME};
use crate::runtime_effects::RuntimeEffects;

use super::type_identities::DeclaredNames;

/// Every method whose body returns only an element a runtime entry point
/// lends out of its receiver, by the identity of the type declaring it and
/// the method's name.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct LentResults {
    methods: HashSet<(String, String)>,
}

impl LentResults {
    /// The methods among the declarations of `statements` whose result is a
    /// borrow of their receiver.
    pub(crate) fn of<'s>(
        statements: impl Iterator<Item = &'s Statement>,
        (names, effects): (&DeclaredNames<'_>, &RuntimeEffects),
    ) -> Self {
        let mut found = LentResults::default();
        for statement in statements {
            found.collect(statement, (names, effects));
        }
        found
    }

    /// Whether the method `method` declared by the type `owner` returns a
    /// borrow of its receiver.
    pub(crate) fn contains(&self, owner: &str, method: &str) -> bool {
        self.methods
            .contains(&(owner.to_string(), method.to_string()))
    }

    /// Records the methods `statement` declares whose result is a borrow.
    fn collect(&mut self, statement: &Statement, facts: (&DeclaredNames<'_>, &RuntimeEffects)) {
        let (name, methods) = match &statement.node {
            StatementKind::Class(class) => (class.name.as_ref(), class.body.as_slice()),
            StatementKind::Struct(name, _, _, methods, _, _)
            | StatementKind::Enum(name, _, _, methods, _, _) => (name.as_ref(), methods.as_slice()),
            StatementKind::Block(inner) => {
                for statement in inner {
                    self.collect(statement, facts);
                }
                return;
            }
            StatementKind::Trait(..)
            | StatementKind::Empty
            | StatementKind::Break
            | StatementKind::Continue
            | StatementKind::Expression(_)
            | StatementKind::Variable(..)
            | StatementKind::If(..)
            | StatementKind::While(..)
            | StatementKind::For(..)
            | StatementKind::Forall { .. }
            | StatementKind::GpuFrame(..)
            | StatementKind::GpuFrameBlock(_)
            | StatementKind::FunctionDeclaration(_)
            | StatementKind::Return(_)
            | StatementKind::Use(..)
            | StatementKind::Type(..)
            | StatementKind::RuntimeFunctionDeclaration(..)
            | StatementKind::IntrinsicFunctionDeclaration(..) => return,
        };
        let (names, effects) = facts;
        let Some(owner) = names.declared(name) else {
            return;
        };
        for member in methods {
            let StatementKind::FunctionDeclaration(decl) = &member.node else {
                continue;
            };
            let lends = (decl.body.as_deref())
                .and_then(only_returned)
                .is_some_and(|value| lends_out_of_receiver(value, effects));
            if lends {
                (self.methods).insert((owner.to_string(), decl.name.clone()));
            }
        }
    }
}

/// The one value a body returns, when its only statement returns it.
fn only_returned(body: &Statement) -> Option<&Expression> {
    match &body.node {
        StatementKind::Block(statements) => match statements.as_slice() {
            [only] => only_returned(only),
            _ => None,
        },
        StatementKind::Expression(value) => Some(value),
        StatementKind::Return(Some(value)) => Some(value),
        StatementKind::Return(None)
        | StatementKind::Empty
        | StatementKind::Break
        | StatementKind::Continue
        | StatementKind::Variable(..)
        | StatementKind::If(..)
        | StatementKind::While(..)
        | StatementKind::For(..)
        | StatementKind::Forall { .. }
        | StatementKind::GpuFrame(..)
        | StatementKind::GpuFrameBlock(_)
        | StatementKind::FunctionDeclaration(_)
        | StatementKind::Struct(..)
        | StatementKind::Enum(..)
        | StatementKind::Class(_)
        | StatementKind::Trait(..)
        | StatementKind::Use(..)
        | StatementKind::Type(..)
        | StatementKind::RuntimeFunctionDeclaration(..)
        | StatementKind::IntrinsicFunctionDeclaration(..) => None,
    }
}

/// Whether `value` calls a runtime entry point that lends an element of
/// the collection it reads first, handed `self`.
fn lends_out_of_receiver(value: &Expression, effects: &RuntimeEffects) -> bool {
    let ExpressionKind::Call(callee, args) = &value.node else {
        return false;
    };
    let ExpressionKind::Identifier(entry, _) = &callee.node else {
        return false;
    };
    let is_receiver = |arg: &Expression| matches!(&arg.node, ExpressionKind::Identifier(name, _) if name == RECEIVER_PARAM_NAME);
    effects
        .get(entry)
        .is_some_and(|effect| effect.hands_back_a_borrow())
        && args.first().is_some_and(is_receiver)
}
