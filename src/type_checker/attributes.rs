// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The closed registry of compiler-known attributes, and validation against it.
//!
//! Attributes are markers the compiler understands, not macros: there are no
//! user-defined attributes and no expansion. An unrecognized attribute is a
//! hard error rather than a silently ignored annotation.

use crate::ast::{
    Attribute, AttributeTarget, ALLOCATES_ATTRIBUTE, CLONES_ATTRIBUTE, CLOSURE_ATTRIBUTE,
    COPIES_ATTRIBUTE, COPY_TRAIT_ATTRIBUTE, DEPRECATED_ATTRIBUTE, DIVERGES_ATTRIBUTE,
    ELEMENT_ATTRIBUTE, EXCHANGES_ATTRIBUTE, IGNORE_ATTRIBUTE, INDEX_BOUNDS_CHECK_ATTRIBUTE,
    INDEX_RANGE_CHECK_ATTRIBUTE, KEY_ATTRIBUTE, LENDS_ELEMENT_ATTRIBUTE, MATCHES_ATTRIBUTE,
    MUST_USE_ATTRIBUTE, NON_EXHAUSTIVE_ATTRIBUTE, OPTIONAL_ATTRIBUTE, ORDERS_ATTRIBUTE,
    PATTERN_LITERAL_ATTRIBUTE, PATTERN_MATCH_ATTRIBUTE, READS_ATTRIBUTE, REMOVES_ATTRIBUTE,
    RETURNS_ELEMENT_ATTRIBUTE, STORES_ATTRIBUTE, TEST_ATTRIBUTE, VALUE_ATTRIBUTE, WRITES_ATTRIBUTE,
    XFAIL_ATTRIBUTE,
};
use crate::error::type_error::{TypeError, TypeErrorKind};

/// What a `@deprecated` declaration is, and the reason its author gave.
///
/// The kind selects the noun the use-site warning uses, so a deprecated class
/// does not report itself as a deprecated function.
#[derive(Debug, Clone)]
pub(crate) struct Deprecation {
    pub kind: DeprecatedKind,
    pub reason: String,
}

/// The kind of declaration a deprecation applies to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeprecatedKind {
    Function,
    Class,
    Enum,
}

impl DeprecatedKind {
    /// The noun used to describe this kind in a diagnostic.
    pub fn noun(self) -> &'static str {
        match self {
            DeprecatedKind::Function => "function",
            DeprecatedKind::Class => "class",
            DeprecatedKind::Enum => "enum",
        }
    }

    /// Warning title for a use of a declaration of this kind.
    pub fn warning_title(self) -> String {
        match self {
            DeprecatedKind::Function => "Deprecated Function".to_string(),
            DeprecatedKind::Class => "Deprecated Class".to_string(),
            DeprecatedKind::Enum => "Deprecated Enum".to_string(),
        }
    }
}

/// Registry entry describing where one attribute may appear and what it carries.
pub(crate) struct AttributeSpec {
    pub name: &'static str,
    pub valid_on: &'static [AttributeTarget],
    pub argument: ArgumentRule,
    /// If non-empty, this attribute requires all of these companion attributes
    /// to be present on the same declaration.
    pub requires: &'static [&'static str],
}

/// Whether an attribute carries its one string-literal argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ArgumentRule {
    /// The attribute is written bare.
    Refused,
    /// The attribute is written with its argument.
    Required,
    /// The attribute is written with its argument on a `runtime`
    /// declaration, and bare on any other.
    RequiredOnRuntime,
}

impl ArgumentRule {
    /// Whether the attribute carries its argument on `target`.
    fn requires_argument_on(self, target: AttributeTarget) -> bool {
        match self {
            ArgumentRule::Refused => false,
            ArgumentRule::Required => true,
            ArgumentRule::RequiredOnRuntime => target == AttributeTarget::RuntimeFunction,
        }
    }
}

/// An attribute stating what a runtime entry point does, valid on a `runtime`
/// declaration only; `takes_argument` when it names parameters.
const fn runtime_effect(name: &'static str, takes_argument: bool) -> AttributeSpec {
    AttributeSpec {
        name,
        valid_on: &[AttributeTarget::RuntimeFunction],
        argument: if takes_argument {
            ArgumentRule::Required
        } else {
            ArgumentRule::Refused
        },
        requires: &[],
    }
}

/// Every attribute the compiler knows. Adding one is a single entry here plus
/// the semantic hook that consumes it.
const ATTRIBUTE_REGISTRY: &[AttributeSpec] = &[
    AttributeSpec {
        name: NON_EXHAUSTIVE_ATTRIBUTE,
        valid_on: &[AttributeTarget::Enum],
        argument: ArgumentRule::Refused,
        requires: &[],
    },
    AttributeSpec {
        name: OPTIONAL_ATTRIBUTE,
        valid_on: &[AttributeTarget::Enum],
        argument: ArgumentRule::Refused,
        requires: &[],
    },
    AttributeSpec {
        name: COPY_TRAIT_ATTRIBUTE,
        valid_on: &[AttributeTarget::Trait],
        argument: ArgumentRule::Refused,
        requires: &[],
    },
    AttributeSpec {
        name: MUST_USE_ATTRIBUTE,
        valid_on: &[AttributeTarget::Enum, AttributeTarget::Function],
        argument: ArgumentRule::Refused,
        requires: &[],
    },
    AttributeSpec {
        name: DEPRECATED_ATTRIBUTE,
        valid_on: &[
            AttributeTarget::Function,
            AttributeTarget::Class,
            AttributeTarget::Enum,
        ],
        argument: ArgumentRule::Required,
        requires: &[],
    },
    AttributeSpec {
        name: TEST_ATTRIBUTE,
        valid_on: &[AttributeTarget::Function],
        argument: ArgumentRule::Refused,
        requires: &[],
    },
    AttributeSpec {
        name: IGNORE_ATTRIBUTE,
        valid_on: &[AttributeTarget::Function],
        argument: ArgumentRule::Required,
        requires: &[TEST_ATTRIBUTE],
    },
    AttributeSpec {
        name: XFAIL_ATTRIBUTE,
        valid_on: &[AttributeTarget::Function],
        argument: ArgumentRule::Required,
        requires: &[TEST_ATTRIBUTE],
    },
    AttributeSpec {
        name: INDEX_BOUNDS_CHECK_ATTRIBUTE,
        valid_on: &[AttributeTarget::Function],
        argument: ArgumentRule::Required,
        requires: &[],
    },
    AttributeSpec {
        name: INDEX_RANGE_CHECK_ATTRIBUTE,
        valid_on: &[AttributeTarget::Function],
        argument: ArgumentRule::Required,
        requires: &[],
    },
    AttributeSpec {
        name: PATTERN_LITERAL_ATTRIBUTE,
        valid_on: &[AttributeTarget::Function],
        argument: ArgumentRule::Refused,
        requires: &[],
    },
    AttributeSpec {
        name: PATTERN_MATCH_ATTRIBUTE,
        valid_on: &[AttributeTarget::Function],
        argument: ArgumentRule::Refused,
        requires: &[],
    },
    runtime_effect(READS_ATTRIBUTE, true),
    runtime_effect(WRITES_ATTRIBUTE, true),
    runtime_effect(CLONES_ATTRIBUTE, true),
    runtime_effect(STORES_ATTRIBUTE, true),
    runtime_effect(ELEMENT_ATTRIBUTE, true),
    runtime_effect(KEY_ATTRIBUTE, true),
    runtime_effect(VALUE_ATTRIBUTE, true),
    runtime_effect(CLOSURE_ATTRIBUTE, true),
    runtime_effect(ORDERS_ATTRIBUTE, true),
    AttributeSpec {
        requires: &[WRITES_ATTRIBUTE],
        ..runtime_effect(REMOVES_ATTRIBUTE, true)
    },
    runtime_effect(MATCHES_ATTRIBUTE, true),
    runtime_effect(COPIES_ATTRIBUTE, true),
    runtime_effect(RETURNS_ELEMENT_ATTRIBUTE, false),
    runtime_effect(LENDS_ELEMENT_ATTRIBUTE, false),
    runtime_effect(ALLOCATES_ATTRIBUTE, false),
    AttributeSpec {
        name: DIVERGES_ATTRIBUTE,
        valid_on: &[AttributeTarget::Function, AttributeTarget::RuntimeFunction],
        argument: ArgumentRule::RequiredOnRuntime,
        requires: &[],
    },
    AttributeSpec {
        name: EXCHANGES_ATTRIBUTE,
        valid_on: &[AttributeTarget::Function],
        argument: ArgumentRule::Refused,
        requires: &[],
    },
];

/// Returns every attribute a declaration of this kind accepts, for diagnostics.
fn attributes_valid_on(target: AttributeTarget) -> Vec<String> {
    ATTRIBUTE_REGISTRY
        .iter()
        .filter(|spec| spec.valid_on.contains(&target))
        .map(|spec| format!("@{}", spec.name))
        .collect()
}

fn known_attribute_names() -> Vec<String> {
    ATTRIBUTE_REGISTRY
        .iter()
        .map(|spec| format!("@{}", spec.name))
        .collect()
}

/// Validates every attribute on one declaration, returning all violations so a
/// declaration carrying several bad attributes reports them in one pass.
pub(crate) fn validate_attributes(
    attributes: &[Attribute],
    target: AttributeTarget,
) -> Vec<TypeError> {
    attributes
        .iter()
        .filter_map(|attribute| validate_attribute(attribute, target, attributes))
        .collect()
}

fn validate_attribute(
    attribute: &Attribute,
    target: AttributeTarget,
    all_attributes: &[Attribute],
) -> Option<TypeError> {
    let Some(spec) = ATTRIBUTE_REGISTRY
        .iter()
        .find(|spec| spec.name == attribute.name)
    else {
        return Some(TypeError::new(
            TypeErrorKind::UnknownAttribute {
                name: attribute.name.clone(),
                known: known_attribute_names(),
            },
            attribute.span,
        ));
    };

    if !spec.valid_on.contains(&target) {
        return Some(TypeError::new(
            TypeErrorKind::AttributeNotValid {
                name: attribute.name.clone(),
                target: target.to_string(),
                accepted: attributes_valid_on(target),
            },
            attribute.span,
        ));
    }

    match (
        spec.argument.requires_argument_on(target),
        attribute.argument.is_some(),
    ) {
        (true, false) => {
            return Some(TypeError::new(
                TypeErrorKind::AttributeArgumentMissing {
                    name: attribute.name.clone(),
                },
                attribute.span,
            ))
        }
        (false, true) => {
            return Some(TypeError::new(
                TypeErrorKind::AttributeArgumentExtra {
                    name: attribute.name.clone(),
                },
                attribute.span,
            ))
        }
        (true, true) | (false, false) => {}
    }

    // Check companion requirements
    for required_name in spec.requires {
        if !has_attribute(all_attributes, required_name) {
            return Some(TypeError::new(
                TypeErrorKind::MissingRequiredAttribute {
                    attribute_name: attribute.name.clone(),
                    required_attribute: required_name.to_string(),
                },
                attribute.span,
            ));
        }
    }

    None
}

/// True if the declaration carries the named attribute.
pub(crate) fn has_attribute(attributes: &[Attribute], name: &str) -> bool {
    attributes.iter().any(|attribute| attribute.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::AttributeSpelling;
    use crate::diagnostics::DiagnosticCode;
    use crate::error::syntax::Span;

    fn attribute(name: &str, argument: Option<&str>) -> Attribute {
        Attribute::new(
            name.to_string(),
            argument.map(str::to_string),
            Span::default(),
            AttributeSpelling::Attribute,
        )
    }

    #[test]
    fn accepts_a_registered_attribute_on_its_target() {
        let attributes = [attribute(MUST_USE_ATTRIBUTE, None)];
        assert!(validate_attributes(&attributes, AttributeTarget::Enum).is_empty());
    }

    #[test]
    fn rejects_an_unregistered_attribute() {
        let attributes = [attribute("nonexistent", None)];
        let errors = validate_attributes(&attributes, AttributeTarget::Enum);
        assert_eq!(errors.len(), 1);
        assert_eq!(
            errors[0].kind.properties().code,
            DiagnosticCode::TypUnknownAttribute
        );
    }

    #[test]
    fn rejects_an_attribute_on_the_wrong_declaration_kind() {
        let attributes = [attribute(NON_EXHAUSTIVE_ATTRIBUTE, None)];
        let errors = validate_attributes(&attributes, AttributeTarget::Function);
        assert_eq!(errors.len(), 1);
        assert_eq!(
            errors[0].kind.properties().code,
            DiagnosticCode::TypAttributeNotValidOnTarget
        );
    }

    #[test]
    fn rejects_an_argument_the_attribute_does_not_take() {
        let attributes = [attribute(MUST_USE_ATTRIBUTE, Some("why"))];
        let errors = validate_attributes(&attributes, AttributeTarget::Enum);
        assert_eq!(errors.len(), 1);
        assert_eq!(
            errors[0].kind.properties().code,
            DiagnosticCode::TypAttributeArgumentExtra
        );
    }

    #[test]
    fn reports_every_violation_on_one_declaration() {
        let attributes = [
            attribute("nonexistent", None),
            attribute(MUST_USE_ATTRIBUTE, Some("why")),
        ];
        let errors = validate_attributes(&attributes, AttributeTarget::Enum);
        assert_eq!(errors.len(), 2);
    }

    #[test]
    fn rejects_deprecated_without_argument() {
        let attributes = [attribute(DEPRECATED_ATTRIBUTE, None)];
        let errors = validate_attributes(&attributes, AttributeTarget::Function);
        assert_eq!(errors.len(), 1);
        assert_eq!(
            errors[0].kind.properties().code,
            DiagnosticCode::TypAttributeArgumentMissing
        );
    }

    #[test]
    fn accepts_deprecated_with_argument_on_function() {
        let attributes = [attribute(DEPRECATED_ATTRIBUTE, Some("use X instead"))];
        assert!(validate_attributes(&attributes, AttributeTarget::Function).is_empty());
    }

    #[test]
    fn accepts_deprecated_with_argument_on_class_and_enum() {
        let attributes = [attribute(DEPRECATED_ATTRIBUTE, Some("reason"))];
        assert!(validate_attributes(&attributes, AttributeTarget::Class).is_empty());
        assert!(validate_attributes(&attributes, AttributeTarget::Enum).is_empty());
    }

    #[test]
    fn rejects_deprecated_without_argument_on_class_and_enum() {
        let attributes = [attribute(DEPRECATED_ATTRIBUTE, None)];
        let class_errors = validate_attributes(&attributes, AttributeTarget::Class);
        assert_eq!(class_errors.len(), 1);
        assert_eq!(
            class_errors[0].kind.properties().code,
            DiagnosticCode::TypAttributeArgumentMissing
        );

        let enum_errors = validate_attributes(&attributes, AttributeTarget::Enum);
        assert_eq!(enum_errors.len(), 1);
        assert_eq!(
            enum_errors[0].kind.properties().code,
            DiagnosticCode::TypAttributeArgumentMissing
        );
    }

    #[test]
    fn accepts_test_attribute_on_function() {
        let attributes = [attribute(TEST_ATTRIBUTE, None)];
        assert!(validate_attributes(&attributes, AttributeTarget::Function).is_empty());
    }

    #[test]
    fn rejects_ignore_without_test() {
        let attributes = [attribute(IGNORE_ATTRIBUTE, Some("reason"))];
        let errors = validate_attributes(&attributes, AttributeTarget::Function);
        assert_eq!(errors.len(), 1);
        assert_eq!(
            errors[0].kind.properties().code,
            DiagnosticCode::TypMissingRequiredAttribute
        );
    }

    #[test]
    fn rejects_xfail_without_test() {
        let attributes = [attribute(XFAIL_ATTRIBUTE, Some("reason"))];
        let errors = validate_attributes(&attributes, AttributeTarget::Function);
        assert_eq!(errors.len(), 1);
        assert_eq!(
            errors[0].kind.properties().code,
            DiagnosticCode::TypMissingRequiredAttribute
        );
    }

    #[test]
    fn accepts_test_with_ignore() {
        let attributes = [
            attribute(TEST_ATTRIBUTE, None),
            attribute(IGNORE_ATTRIBUTE, Some("reason")),
        ];
        assert!(validate_attributes(&attributes, AttributeTarget::Function).is_empty());
    }

    #[test]
    fn accepts_test_with_xfail() {
        let attributes = [
            attribute(TEST_ATTRIBUTE, None),
            attribute(XFAIL_ATTRIBUTE, Some("reason")),
        ];
        assert!(validate_attributes(&attributes, AttributeTarget::Function).is_empty());
    }

    #[test]
    fn accepts_test_with_ignore_and_xfail() {
        let attributes = [
            attribute(TEST_ATTRIBUTE, None),
            attribute(IGNORE_ATTRIBUTE, Some("reason1")),
            attribute(XFAIL_ATTRIBUTE, Some("reason2")),
        ];
        assert!(validate_attributes(&attributes, AttributeTarget::Function).is_empty());
    }
}
