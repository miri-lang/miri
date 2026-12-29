// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Statements and match arms written where nothing runs.

use crate::ast::pattern::MatchBranch;
use crate::ast::statement::{Statement, StatementKind};
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::expressions::constant_guards::AlternativeTest;
use crate::type_checker::hygiene::walk::Contents;
use crate::type_checker::pattern_coverage::{row_of, Coverage};
use crate::type_checker::TypeChecker;

impl TypeChecker {
    /// Reports the first statement of each scope that follows one leaving it.
    ///
    /// Only the first is reported: every statement after it is unreachable for
    /// the same reason, and repeating that once per line buries the one thing
    /// the author has to move.
    pub(super) fn report_unreachable_statements(&mut self, contents: &Contents<'_>) {
        for scope in &contents.scopes {
            let Some((keyword, unreachable)) = first_unreachable(scope.statements) else {
                continue;
            };
            self.report_warning(
                DiagnosticCode::TypUnreachableStatement,
                DiagnosticCode::TypUnreachableStatement.title().to_string(),
                format!(
                    "Unreachable statement: the '{}' above leaves this block, so nothing after \
                     it runs",
                    keyword
                ),
                unreachable.span,
                Some(format!(
                    "move the statement above the '{}', or remove it.",
                    keyword
                )),
            );
        }
    }
}

impl TypeChecker {
    /// Reports the first arm of each `match` that follows an arm matching
    /// every value: a binding, `_`, or a tuple of them, with no guard.
    ///
    /// Only the first is reported, as for statements: the arms after it are
    /// unreachable for the same reason. A name that names a constant has
    /// been written as the value it compares with by now, so it matches only
    /// that value, or as a binding a guard or a test of its pattern compares.
    pub(super) fn report_unreachable_arms(&mut self, contents: &Contents<'_>) {
        for (id, branches) in &contents.matches {
            let tests = |arm: usize| self.compared_constants.alternative_tests(*id, arm);
            let Some(unreachable) = first_unreachable_arm(branches, tests) else {
                continue;
            };
            self.report_warning(
                DiagnosticCode::TypUnreachableMatchArm,
                DiagnosticCode::TypUnreachableMatchArm.title().to_string(),
                "Unreachable arm: the arm above matches every value, so this arm never runs"
                    .to_string(),
                unreachable,
                Some(
                    "remove this arm, or move it above the arm that matches every value."
                        .to_string(),
                ),
            );
        }
    }
}

/// Where the first arm of `branches` written after one that matches every
/// value starts; `None` when every arm can run, or the arm has no source
/// text to point at. `tests` gives the test each pattern of an arm, by the
/// arm's index, must pass besides its shape.
fn first_unreachable_arm<'t>(
    branches: &[MatchBranch],
    tests: impl Fn(usize) -> &'t [Option<AlternativeTest>],
) -> Option<Span> {
    let always = (branches.iter().enumerate())
        .position(|(index, branch)| matches_every_value(branch, tests(index)))?;
    branches.get(always + 1)?.pattern_span(0)
}

/// Whether `branch` is taken whatever value it is given: it has no guard,
/// and one of its patterns, with no test among `tests`, matches every value
/// by itself. No enum's variant set is consulted, so an arm naming a variant
/// never counts, even the only variant of its enum.
fn matches_every_value(branch: &MatchBranch, tests: &[Option<AlternativeTest>]) -> bool {
    let no_variants = |_: &str| None;
    let coverage = Coverage {
        variants: &no_variants,
        optional: None,
    };
    branch.guard.is_none()
        && (branch.patterns.iter().enumerate())
            .filter(|(index, _)| tests.get(*index).is_none_or(Option::is_none))
            .any(|(_, pattern)| coverage.is_exhaustive(&[row_of(pattern)]))
}

/// The statement a scope can never reach, with the keyword that made it so.
///
/// A statement carrying no span is one the compiler put there — the `return 0`
/// appended to every `main`, for one — and it follows the author's own `return`
/// by construction. Reporting on code nobody wrote would be wrong wherever it
/// landed, and it has no location to land on.
fn first_unreachable(scope: &[Statement]) -> Option<(&'static str, &Statement)> {
    let mut leaves = None;
    for statement in scope {
        if let Some(keyword) = leaves {
            if is_written(statement) {
                return Some((keyword, statement));
            }
            continue;
        }
        leaves = leaving_keyword(statement);
    }
    None
}

/// True when the statement is one the author wrote, rather than one synthesis
/// added.
fn is_written(statement: &Statement) -> bool {
    !statement.span.is_empty() && !matches!(statement.node, StatementKind::Empty)
}

/// The keyword a statement uses to leave its block, when it leaves at all.
fn leaving_keyword(statement: &Statement) -> Option<&'static str> {
    match &statement.node {
        StatementKind::Return(_) => Some("return"),
        StatementKind::Break => Some("break"),
        StatementKind::Continue => Some("continue"),
        StatementKind::Empty
        | StatementKind::Expression(_)
        | StatementKind::Block(_)
        | StatementKind::Variable(_, _)
        | StatementKind::If(..)
        | StatementKind::While(..)
        | StatementKind::For(..)
        | StatementKind::Forall { .. }
        | StatementKind::GpuFrame(..)
        | StatementKind::GpuFrameBlock(_)
        | StatementKind::FunctionDeclaration(_)
        | StatementKind::Use(_, _)
        | StatementKind::Type(_, _)
        | StatementKind::Enum(..)
        | StatementKind::Struct(..)
        | StatementKind::Class(_)
        | StatementKind::Trait(..)
        | StatementKind::RuntimeFunctionDeclaration(..)
        | StatementKind::IntrinsicFunctionDeclaration(..) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::syntax::Span;

    fn written(node: StatementKind) -> Statement {
        Statement {
            id: 0,
            node,
            span: Span::new(1, 2),
            trivia: Default::default(),
        }
    }

    fn synthesized(node: StatementKind) -> Statement {
        Statement {
            id: 0,
            node,
            span: Span::new(0, 0),
            trivia: Default::default(),
        }
    }

    #[test]
    fn test_a_statement_after_a_return_is_unreachable() {
        let scope = vec![
            written(StatementKind::Return(None)),
            written(StatementKind::Empty),
            written(StatementKind::Break),
        ];
        let Some((keyword, unreachable)) = first_unreachable(&scope) else {
            panic!("the break follows a return");
        };
        assert_eq!(keyword, "return");
        assert!(matches!(unreachable.node, StatementKind::Break));
    }

    #[test]
    fn test_a_return_that_ends_its_block_leaves_nothing_unreachable() {
        let scope = vec![
            written(StatementKind::Empty),
            written(StatementKind::Return(None)),
        ];
        assert!(first_unreachable(&scope).is_none());
    }

    #[test]
    fn test_a_statement_the_compiler_added_is_not_reported() {
        let scope = vec![
            written(StatementKind::Return(None)),
            synthesized(StatementKind::Return(None)),
        ];
        assert!(first_unreachable(&scope).is_none());
    }
}
