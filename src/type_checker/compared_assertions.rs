// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The comparison `assert_eq` and `assert_ne` make.
//!
//! Both compare their two values with `==`, so a value `==` cannot compare —
//! a type that holds itself, one nested past the comparison's depth, or one
//! holding a function — is refused at the assertion with the refusal and the
//! repair `==` gives ([`Uncomparable`]). Lowering expands the comparison
//! member by member, and a type that holds itself would expand without end.
//! In a generic body the values' type is decided where the body is
//! instantiated, so the assertion states the obligation `==` on that type
//! would, and the instantiating call is refused as it would be for `==`.

use super::context::Context;
use super::instantiation_requirements::WrittenLiterals;
use super::operators::Uncomparable;
use super::type_mismatch::TypeSides;
use super::TypeChecker;
use crate::ast::factory::make_type;
use crate::ast::testing_intrinsic::TestingIntrinsic;
use crate::ast::types::{Type, TypeKind};
use crate::ast::BinaryOp;
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;

impl TypeChecker {
    /// Refuses the call whose callee is the expression `callee`, spanning
    /// `span`, when it is an assertion comparing its values with `==` and the
    /// first of the `compared` types is one `==` cannot compare.
    pub(crate) fn refuse_uncomparable_assertion<'a>(
        &mut self,
        callee: usize,
        mut compared: impl Iterator<Item = &'a Type>,
        span: Span,
        context: &Context,
    ) {
        let compares = (self.fn_analysis.intrinsic_names.get(&callee))
            .and_then(|name| TestingIntrinsic::from_name(name))
            .is_some_and(TestingIntrinsic::compares_with_equality);
        let Some(ty) = compared.next().filter(|_| compares) else {
            return;
        };
        if let Err(reason) = self.check_type_structurally_comparable(ty) {
            self.refuse_assertion_comparison(&reason, ty, span);
            return;
        }
        let no_literals = WrittenLiterals {
            left: false,
            right: false,
        };
        self.record_binary_requirement(
            (ty, &BinaryOp::Equal, ty),
            &make_type(TypeKind::Boolean),
            no_literals,
            context,
        );
    }

    fn refuse_assertion_comparison(&mut self, reason: &Uncomparable, ty: &Type, span: Span) {
        self.report_type_mismatch(
            DiagnosticCode::TypTypeMismatch,
            reason.message(),
            span,
            TypeSides::wanting("a type `==` can compare", ty),
            reason.help().to_string(),
        );
    }
}
