// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The one way a type error that compares two types is reported.
//!
//! Such an error says what was found, what was expected and how to fix it:
//! the message names both types as source spells them, the label sits on the
//! expression whose type is wrong, the help names the edit, and the diagnostic
//! carries both types as structured fields. Every code that compares types is
//! raised through [`TypeChecker::report_type_mismatch`] or one of its siblings
//! here, none of which can be called without both sides and a help.

use super::utils::MatchedBy;
use super::TypeChecker;
use crate::ast::common::Parameter;
use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::factory::make_type;
use crate::ast::type_arguments::argument_type_at;
use crate::ast::types::{
    is_open_argument, BuiltinCollectionKind, FunctionTypeData, Type, TypeKind,
};
use crate::diagnostics::{DiagnosticCode, RepairRequest};
use crate::error::diagnostic::RelatedNote;
use crate::error::syntax::Span;
use crate::error::type_error::TypeError;
use crate::type_checker::diagnostics::{spelled, spelled_out_declaration};
use crate::type_checker::expressions::collections::{
    fill_open_arguments, holds_bare_none, is_bare_none, is_unnamed, optional_where_none,
};
use crate::type_checker::instantiation_requirements::spells_a_type;
use crate::type_checker::value_class::is_absent_placeholder;

/// The two sides a type error compares, each spelled as source spells it.
pub(crate) struct TypeSides {
    pub expected: String,
    pub found: String,
}

impl TypeSides {
    /// A value of type `found` where one of type `expected` belongs.
    ///
    /// An argument the value left open reads as the one the place declares
    /// there: `Result.Err("x")` where a `Result<Item, int>` belongs is a
    /// `Result<Item, String>`, never a `Result<T, String>` naming a parameter
    /// of the enum's own.
    pub(crate) fn of(expected: &Type, found: &Type) -> Self {
        Self {
            expected: spelled(expected),
            found: spelled(&fill_open_arguments(found, expected)),
        }
    }

    /// A value of type `found` where no single type is expected, only one
    /// that `wanted` describes (`a boolean`, `a numeric type`).
    pub(crate) fn wanting(wanted: &str, found: &Type) -> Self {
        Self {
            expected: wanted.to_string(),
            found: spelled(found),
        }
    }
}

/// The two types a mismatch compares, as its message words them (`expected
/// X, got Y`): as [`TypeSides::of`] spells them, and where that spells both
/// the same, the value's with what sets it apart.
pub(crate) fn worded_sides(expected: &Type, found: &Type) -> TypeSides {
    let mut sides = TypeSides::of(expected, found);
    if let Some(difference) = told_apart(expected, found) {
        sides.found = format!("a {} {}", sides.found, difference.how());
    }
    sides
}

/// How two different types a diagnostic spells the same differ.
enum SpelledAlike {
    /// A value left one of them open, and nothing named it.
    LeftOpen,
    /// One name in the two belongs to two declarations.
    DeclaredTwice,
}

impl SpelledAlike {
    /// What the message says of the value's type.
    fn how(&self) -> &'static str {
        match self {
            Self::LeftOpen => "with an argument nothing has named",
            Self::DeclaredTwice => "declared elsewhere under the same name",
        }
    }

    /// The fix for the value, whose type is spelled `text`.
    fn help(&self, text: &str) -> String {
        match self {
            Self::LeftOpen => format!(
                "the value names only part of its type: declare the type where it is first \
                 written, as `{text}`"
            ),
            Self::DeclaredTwice => format!(
                "two declarations share a name `{text}` spells: rename one of them, so each \
                 type has a name of its own"
            ),
        }
    }
}

/// How `found` differs from `expected` when a diagnostic spells the two the
/// same; `None` for one type, and where their spellings tell two apart.
fn told_apart(expected: &Type, found: &Type) -> Option<SpelledAlike> {
    let sides = TypeSides::of(expected, found);
    if expected.kind == found.kind || sides.expected != sides.found {
        return None;
    }
    let is_open = |kind: &TypeKind| matches!(kind, TypeKind::Generic(name, _) if is_unnamed(name));
    let is_left_open = [expected, found]
        .iter()
        .any(|ty| spells_a_type(&ty.kind, &is_open));
    Some(if is_left_open {
        SpelledAlike::LeftOpen
    } else {
        SpelledAlike::DeclaredTwice
    })
}

/// What a reported type mismatch carries beyond its code, message and sides.
#[derive(Default)]
pub(crate) struct MismatchExtras {
    pub repair: Option<RepairRequest>,
    pub related: Vec<RelatedNote>,
}

impl TypeChecker {
    /// Reports a type error that compares two types: `message` names both
    /// `sides`, `help` names the fix.
    pub(crate) fn report_type_mismatch(
        &mut self,
        code: DiagnosticCode,
        message: String,
        span: Span,
        sides: TypeSides,
        help: String,
    ) {
        self.push_type_mismatch(code, message, span, sides, help, MismatchExtras::default());
    }

    /// Report that `==` cannot compare what it was given: under `own_code`
    /// when the reason has a code of its own (a type with no equality), as a
    /// mismatch of the types `==` was given otherwise.
    pub(crate) fn push_refused_comparison(
        &mut self,
        own_code: Option<DiagnosticCode>,
        message: String,
        span: Span,
        sides: TypeSides,
        (help, extras): (String, MismatchExtras),
    ) {
        match own_code {
            Some(code) => self.push_type_mismatch(code, message, span, sides, help, extras),
            None => self.push_type_mismatch(
                DiagnosticCode::TypTypeMismatch,
                message,
                span,
                sides,
                help,
                extras,
            ),
        }
    }

    /// Records the mismatch once per file, message and span, like every type error.
    pub(crate) fn push_type_mismatch(
        &mut self,
        code: DiagnosticCode,
        message: String,
        span: Span,
        sides: TypeSides,
        help: String,
        extras: MismatchExtras,
    ) {
        if self.suppress_diagnostics {
            return;
        }
        if !self.mark_first_report(&message, span) {
            return;
        }
        let mut err = TypeError::coded_with_types(
            code,
            message,
            span,
            Some(help),
            Some(sides.expected),
            Some(sides.found),
        );
        err.source_override = self.modules.current_source_override.clone();
        err.repair = extras.repair;
        err.related = extras.related;
        self.diagnostics.push_error(err);
    }

    /// The fix for a value of type `found` where `expected` belongs, when the
    /// site knows nothing more specific to say.
    pub(crate) fn conversion_help(&self, expected: &Type, found: &Type) -> String {
        let sides = TypeSides::of(expected, found);
        let (expected_text, found_text) = (sides.expected, sides.found);
        if let Some(difference) = told_apart(expected, found) {
            return difference.help(&expected_text);
        }
        if self.is_numeric_type(&expected.kind) && self.is_numeric_type(&found.kind) {
            return format!(
                "convert the value with `as {expected_text}`, which truncates or rounds a value \
                 outside its range"
            );
        }
        if let Some(help) = out_difference_help(expected, found) {
            return help;
        }
        if let TypeKind::Option(inner) = &found.kind {
            if spelled(inner) == expected_text {
                return format!(
                    "the value may be absent; handle `None` first (with `match`, `if let` or `??`) \
                     to get the `{expected_text}` inside"
                );
            }
        }
        if let Some(help) = unnamed_place_help(expected, found) {
            return help;
        }
        // `None` names no payload of its own, so the type of a value holding
        // only `None` is one no declaration wants.
        if spells_a_type(&found.kind, &is_absent_placeholder) {
            return format!(
                "use a value of type `{expected_text}` here; a value holding only `None` takes \
                 its type from where it is first written, so declare the type there"
            );
        }
        format!(
            "use a value of type `{expected_text}` here, or change the type this place declares \
             to `{found_text}`"
        )
    }

    /// The cast [`Self::conversion_help`] names for a number of type `found`
    /// stored where `expected` belongs, as an edit on `value`: both must be
    /// numeric types, and `value` must be text a reader wrote.
    pub(crate) fn cast_repair(
        &self,
        expected: &Type,
        found: &Type,
        value: &Expression,
    ) -> Option<RepairRequest> {
        let numeric = self.is_numeric_type(&expected.kind) && self.is_numeric_type(&found.kind);
        (numeric && !value.span.is_empty()).then(|| RepairRequest::CastToSlotType {
            start: value.span.start,
            end: value.span.end,
            target: spelled(expected),
            parenthesize: !binds_tighter_than_a_cast(value),
        })
    }

    /// Refuses iterating over a value of type `ty`, which holds no elements.
    pub(crate) fn refuse_not_iterable(&mut self, ty: &Type, span: Span) {
        // TODO: a value typed as the `Iterable` trait itself, or as a type
        // parameter bounded by it, is refused here even though it has an
        // `iterator()`. Walking one needs an iteration plan that calls
        // `iterator()` and `next()` through the trait, which no plan offers yet.
        self.report_type_mismatch(
            DiagnosticCode::TypTypeMismatch,
            format!(
                "a `for` loop iterates over a range or a collection, but this is `{}`",
                spelled(ty)
            ),
            span,
            TypeSides::wanting("a range or a collection", ty),
            "iterate over a range such as `0..n`, a list, array, set or map, or a class that \
             implements `Iterable` or `Indexed`"
                .to_string(),
        );
    }

    /// Refuses an optional type `ty` as a Set element or a Map key: a
    /// collection matches those by value, and an absent value has none.
    pub(crate) fn refuse_optional_member(&mut self, member: MatchedBy, ty: &Type, span: Span) {
        let TypeKind::Option(inner) = &ty.kind else {
            return;
        };
        if matches!(inner.kind, TypeKind::Void) {
            self.report_type_mismatch(
                DiagnosticCode::TypCollectionElementType,
                format!("{} cannot hold only `None`", member.collection()),
                span,
                TypeSides::wanting("an element type", ty),
                format!(
                    "`None` alone has no element type; build an empty one instead, e.g. `{}`",
                    member.empty_example()
                ),
            );
            return;
        }
        let (role, help) = match member {
            MatchedBy::SetElement => (
                "a Set element",
                format!(
                    "store `{}` and leave the absent values out of the set",
                    spelled(inner)
                ),
            ),
            MatchedBy::MapKey => (
                "a Map key",
                format!(
                    "key the map by `{}` and leave the absent keys out",
                    spelled(inner)
                ),
            ),
        };
        self.report_type_mismatch(
            DiagnosticCode::TypCollectionElementType,
            format!(
                "{role} cannot be optional, but this one is `{}`",
                spelled(ty)
            ),
            span,
            TypeSides::of(inner, ty),
            help,
        );
    }

    /// The fix for a literal element of type `found` among elements of type
    /// `first`. A bare `None` beside a bare value is repaired by making the
    /// value optional, never by naming the `void?` a `None` is typed alone.
    /// `nones_settle` says whether every `None` either holds is one its own
    /// literal builds, which writing its siblings as `Some(..)` decides; one
    /// held by a value built elsewhere is repaired where that value is
    /// written.
    pub(crate) fn literal_element_help(
        &self,
        first: &Type,
        found: &Type,
        nones_settle: bool,
    ) -> String {
        if self.is_numeric_type(&first.kind) && self.is_numeric_type(&found.kind) {
            return format!("convert this element with `as {}`", spelled(first));
        }
        if is_bare_none(first) {
            return format!(
                "write this element as `Some(..)`, or declare the collection's element type as `{}?`",
                spelled(found)
            );
        }
        if is_bare_none(found) {
            return format!(
                "write the other elements as `Some(..)`, or declare the collection's element type as `{}?`",
                spelled(first)
            );
        }
        if holds_bare_none(first) || holds_bare_none(found) {
            return nested_none_help(first, found, nones_settle);
        }
        format!(
            "write every element as `{}`, or declare the collection's element type",
            spelled(first)
        )
    }

    /// The fix for a literal part of type `found` that the type `declared`
    /// for its collection's elements cannot hold: a number is converted to
    /// the declared width (an optional's payload's), anything else written as
    /// a value of the declared type. Never a declaration of the type the part
    /// happens to have.
    pub(crate) fn declared_element_help(&self, declared: &Type, found: &Type) -> String {
        let (held, or_none) = if let TypeKind::Option(payload) = &declared.kind {
            (payload.as_ref(), " or `None`")
        } else {
            (declared, "")
        };
        let value = if let TypeKind::Option(inner) = &found.kind {
            inner.as_ref()
        } else {
            found
        };
        if self.is_numeric_type(&held.kind) && self.is_numeric_type(&value.kind) {
            return format!("convert this element's value with `as {}`", spelled(held));
        }
        format!(
            "write this element as `{}`{or_none}, as declared",
            spelled(held)
        )
    }

    /// Refuses the condition of an `if` or `while` (`construct`) whose type
    /// `ty` is not `bool`.
    pub(crate) fn refuse_non_boolean_condition(&mut self, construct: &str, ty: &Type, span: Span) {
        let help = if matches!(ty.kind, TypeKind::Option(_)) {
            "test whether it holds a value with `if let Some(v) = ...`, or compare it with `None`"
                .to_string()
        } else if self.is_numeric_type(&ty.kind) {
            "write the comparison that yields a `bool`, e.g. `n != 0`".to_string()
        } else {
            "write an expression that yields a `bool`, such as a comparison".to_string()
        };
        self.report_type_mismatch(
            DiagnosticCode::TypTypeMismatch,
            format!(
                "{construct} condition must be a boolean, got {}",
                spelled(ty)
            ),
            span,
            TypeSides::of(&crate::ast::factory::make_type(TypeKind::Boolean), ty),
            help,
        );
    }

    /// Refuses a loop variable declared `declared` over elements of type
    /// `element`.
    pub(crate) fn refuse_loop_variable_type(
        &mut self,
        decl: &crate::ast::statement::VariableDeclaration,
        declared: &Type,
        element: &Type,
        span: Span,
    ) {
        self.report_type_mismatch(
            DiagnosticCode::TypTypeMismatch,
            format!(
                "Type mismatch for loop variable '{}': the loop yields `{}`, but it is declared `{}`",
                decl.name,
                spelled(element),
                spelled(declared)
            ),
            span,
            TypeSides::of(element, declared),
            format!(
                "declare `{}` as `{}`, or leave its type out to take the type the loop yields",
                decl.name,
                spelled(element)
            ),
        );
    }

    /// Refuses a returned value of type `found` from a function declared to
    /// return `expected`.
    pub(crate) fn refuse_return_type(&mut self, expected: &Type, found: &Type, span: Span) {
        let help = if self.is_numeric_type(&expected.kind) && self.is_numeric_type(&found.kind) {
            format!("convert the value with `as {}`", spelled(expected))
        } else if let Some(difference) = told_apart(expected, found) {
            difference.help(&spelled(expected))
        } else if let Some(help) = out_difference_help(expected, found) {
            help
        } else {
            // A bare `None` names no type to declare: the function that may
            // return one returns an optional.
            let declared = if is_bare_none(found) {
                optional_where_none(found, expected)
            } else {
                fill_open_arguments(found, expected)
            };
            format!(
                "return a `{}`, or declare the function's return type as `{}`",
                spelled(expected),
                spelled(&declared)
            )
        };
        let worded = worded_sides(expected, found);
        self.report_type_mismatch(
            DiagnosticCode::TypTypeMismatch,
            format!(
                "Invalid return type: expected {}, got {}",
                worded.expected, worded.found
            ),
            span,
            TypeSides::of(expected, found),
            help,
        );
    }
}

/// The fix for a value of type `found` stored where nothing but a value
/// naming no type was written, so that `expected` is no type a reader can use:
/// a place holding only `None`, or the array of no elements `[]` is. `None`
/// for a place of any other type.
fn unnamed_place_help(expected: &Type, found: &Type) -> Option<String> {
    if holds_bare_none(expected) {
        let declared = optional_where_none(expected, found);
        if holds_bare_none(&declared) {
            return None;
        }
        return Some(format!(
            "this place was first written holding only `None`: declare its type there as `{}`",
            spelled(&declared)
        ));
    }
    is_empty_array_literal(expected).then(|| {
        format!(
            "an array's size is part of its type, and `[]` is an array of no elements: declare \
             the type where it is first written as `{}`, or use a `List` to hold a number of \
             values that changes",
            spelled(found)
        )
    })
}

/// Whether `ty` is the type of the array literal `[]` where nothing named an
/// element type.
fn is_empty_array_literal(ty: &Type) -> bool {
    let TypeKind::Custom(name, Some(arguments)) = &ty.kind else {
        return false;
    };
    BuiltinCollectionKind::from_name(name) == Some(BuiltinCollectionKind::Array)
        && argument_type_at(arguments, 0).is_some_and(
            |element| matches!(&element.kind, TypeKind::Generic(name, _) if is_open_argument(name)),
        )
}

/// Whether `value` reads as one operand to the `as` written after it, so the
/// cast converts all of it without parentheses: a name, a literal, a call, a
/// member or an index. Anything with an operator of its own is wrapped.
pub(crate) fn binds_tighter_than_a_cast(value: &Expression) -> bool {
    match &value.node {
        ExpressionKind::Identifier(..)
        | ExpressionKind::Call(..)
        | ExpressionKind::Member(..)
        | ExpressionKind::Index(..)
        | ExpressionKind::Literal(..) => true,
        ExpressionKind::Binary(..)
        | ExpressionKind::Logical(..)
        | ExpressionKind::Unary(..)
        | ExpressionKind::Assignment(..)
        | ExpressionKind::Conditional(..)
        | ExpressionKind::Range(..)
        | ExpressionKind::Guard(..)
        | ExpressionKind::ImportPath(..)
        | ExpressionKind::Type(..)
        | ExpressionKind::GenericType(..)
        | ExpressionKind::TypeDeclaration(..)
        | ExpressionKind::EnumValue(..)
        | ExpressionKind::StructMember(..)
        | ExpressionKind::Lambda(..)
        | ExpressionKind::List(..)
        | ExpressionKind::Array(..)
        | ExpressionKind::Map(..)
        | ExpressionKind::Tuple(..)
        | ExpressionKind::Set(..)
        | ExpressionKind::Match(..)
        | ExpressionKind::FormattedString(..)
        | ExpressionKind::NamedArgument(..)
        | ExpressionKind::Super
        | ExpressionKind::Block(..)
        | ExpressionKind::Cast(..) => false,
    }
}

/// The fix where `expected` and `found` are function types of one arity and
/// some parameter is `out` in one and not in the other, `None` for any other
/// two types. A function value is called as its type declares, so neither
/// converts to the other: the declared type gains the `out`, or the function
/// declares its parameter as the type does.
fn out_difference_help(expected: &Type, found: &Type) -> Option<String> {
    let (TypeKind::Function(wanted), TypeKind::Function(given)) = (&expected.kind, &found.kind)
    else {
        return None;
    };
    if wanted.params.len() != given.params.len() {
        return None;
    }
    let mut pairs = wanted.params.iter().zip(&given.params);
    let wanted_declaring = |is_out: fn(bool, bool) -> bool| {
        let params = (pairs.clone())
            .map(|(wanted, given)| Parameter {
                is_out: is_out(wanted.is_out, given.is_out),
                ..wanted.clone()
            })
            .collect();
        spelled(&make_type(TypeKind::Function(Box::new(FunctionTypeData {
            params,
            ..(**wanted).clone()
        }))))
    };
    if (pairs.clone()).any(|(wanted, given)| given.is_out && !wanted.is_out) {
        let declaring_out = wanted_declaring(|wanted, given| wanted || given);
        return Some(format!(
            "a call through a function value writes the caller's place only where its type \
             declares `out`: declare this type as `{}`, or pass a function that takes the value \
             as a plain parameter and returns the new one",
            declaring_out
        ));
    }
    let declaring_value = wanted_declaring(|wanted, given| wanted && given);
    let (_, lent) = pairs.find(|(wanted, given)| wanted.is_out && !given.is_out)?;
    Some(format!(
        "a call through a `{}` hands its function a place to write, so the function declares the \
         parameter `out` too: write `{}` in the function, or change the type this \
         place declares to `{}`",
        spelled(expected),
        spelled_out_declaration(lent),
        declaring_value
    ))
}

/// The fix for two literal elements, `first` and `found`, one holding a
/// `None` nested inside it (`[[None], [5]]`): the optional the other holds at
/// that position, named as the type every element becomes. Never a type
/// holding the `void?` a `None` is typed alone.
fn nested_none_help(first: &Type, found: &Type, nones_settle: bool) -> String {
    let optional = if holds_bare_none(first) {
        optional_where_none(first, found)
    } else {
        optional_where_none(found, first)
    };
    if holds_bare_none(&optional) {
        return "write every element with the same shape, each value beside a `None` as `Some(..)`"
            .to_string();
    }
    if nones_settle {
        format!(
            "write each value beside a `None` as `Some(..)`, so every element is `{}`",
            spelled(&optional)
        )
    } else {
        format!(
            "declare the type where the value holding `None` is first written, as `{}`",
            spelled(&optional)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::bounds::Bounds;
    use crate::ast::factory::make_type;
    use crate::ast::type_arguments::type_argument;
    use crate::ast::types::open_argument_name;

    /// An enum named `name` at one argument, the type parameter `parameter`.
    fn enum_at(name: &str, parameter: &str) -> Type {
        let parameter = TypeKind::Generic(parameter.to_string(), Bounds::none());
        make_type(TypeKind::Custom(
            name.to_string(),
            Some(vec![type_argument(make_type(parameter))]),
        ))
    }

    fn worded(expected: &Type, found: &Type) -> String {
        let sides = worded_sides(expected, found);
        format!("expected {}, got {}", sides.expected, sides.found)
    }

    #[test]
    fn a_value_differing_only_by_an_open_argument_is_told_apart_from_the_declared_type() {
        let (declared, open) = (
            enum_at("Slot", "T"),
            enum_at("Slot", &open_argument_name("T")),
        );
        assert_eq!(
            worded(&declared, &open),
            "expected Slot<T>, got a Slot<T> with an argument nothing has named"
        );
        assert_eq!(
            TypeChecker::new().conversion_help(&declared, &open),
            "the value names only part of its type: declare the type where it is first written, \
             as `Slot<T>`"
        );
    }

    #[test]
    fn two_declarations_of_one_name_are_told_apart() {
        let (written, private) = (enum_at("Slot", "T"), enum_at("local.shapes.Slot", "T"));
        assert_eq!(
            worded(&written, &private),
            "expected Slot<T>, got a Slot<T> declared elsewhere under the same name"
        );
        assert_eq!(
            TypeChecker::new().conversion_help(&written, &private),
            "two declarations share a name `Slot<T>` spells: rename one of them, so each type \
             has a name of its own"
        );
    }

    #[test]
    fn two_types_spelled_apart_are_named_as_they_are() {
        assert_eq!(
            worded(&enum_at("Slot", "A"), &enum_at("Slot", "B")),
            "expected Slot<A>, got Slot<B>"
        );
    }
}
