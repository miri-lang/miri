// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! One field per name in a class or a struct.
//!
//! An instance holds one value under each name: a field is found by its name,
//! in the class or in one it extends. A second declaration of a name adds no
//! second value. At another type it reads what the first stored as something
//! it is not, and at the same type its starting value is never used. So a
//! class declares each field once, and never one a class it extends declares,
//! private or not. A struct extends nothing, so its rule is the first half
//! alone, checked where its fields are collected.
//!
//! A class's rule is checked once every class of a module is defined, since a
//! class may extend one written below it, and before any body is checked. The
//! field refused is left with the error type, as one whose type did not
//! resolve is, so that nothing the bodies do with it is reported again.

use std::collections::{HashMap, HashSet};

use super::class_def::ClassBodies;
use crate::ast::types::TypeKind;
use crate::ast::MemberVisibility;
use crate::diagnostics::DiagnosticCode;
use crate::error::diagnostic::RelatedNote;
use crate::error::syntax::Span;
use crate::type_checker::context::{class_ancestry, ClassDefinition, FieldInfo, TypeDefinition};
use crate::type_checker::diagnostics::shown_type_name;
use crate::type_checker::TypeChecker;

/// A field declared under a name its class holds already.
struct RedeclaredField {
    class: String,
    /// Which of the class's own fields it is, in declaration order.
    position: usize,
    name: String,
    span: Span,
    first: FirstDeclaration,
}

/// The declaration that took the name.
enum FirstDeclaration {
    /// An earlier one in the same class.
    SameClass(Span),
    /// One of a class it extends.
    Inherited {
        parent: String,
        access: InheritedAccess,
        note: RelatedNote,
    },
}

/// What a class may do with a field it inherits, which decides the repair.
enum InheritedAccess {
    /// Nothing: the field is private to the class declaring it.
    Hidden,
    /// Read it: only the class declaring a `let` field sets it.
    ReadOnly,
    Writable,
}

impl InheritedAccess {
    fn of(field: &FieldInfo) -> Self {
        if field.visibility == MemberVisibility::Private {
            InheritedAccess::Hidden
        } else if field.mutable {
            InheritedAccess::Writable
        } else {
            InheritedAccess::ReadOnly
        }
    }

    /// The repair for `class` redeclaring the field `name` of `parent`.
    fn repair(&self, class: &str, name: &str, parent: &str) -> String {
        match self {
            InheritedAccess::Hidden => format!(
                "give the field another name: the one '{parent}' declares is private to it, and \
                 every '{class}' holds that one too"
            ),
            InheritedAccess::ReadOnly => format!(
                "remove this declaration to use the inherited field, which only '{parent}' sets \
                 since it is a `let`; or give the field another name"
            ),
            InheritedAccess::Writable => format!(
                "remove this declaration, and write `self.{name} = ...` in 'init' to start the \
                 inherited field at another value; or give the field another name"
            ),
        }
    }
}

impl TypeChecker {
    /// Refuses each field among `classes`, the classes of one module, whose
    /// name the class holds already.
    pub(crate) fn refuse_redeclared_fields(&mut self, classes: &[&ClassBodies]) {
        let declarations: HashMap<&str, &ClassBodies> = (classes.iter())
            .map(|class| (class.name(), *class))
            .collect();
        let redeclared: Vec<RedeclaredField> = (classes.iter())
            .flat_map(|class| self.redeclared_fields(class, &declarations))
            .collect();
        for field in redeclared {
            self.leave_field_untyped(&field);
            self.report_redeclared_field(field);
        }
    }

    /// The fields `class` declares under a name it holds already.
    fn redeclared_fields(
        &self,
        class: &ClassBodies,
        declarations: &HashMap<&str, &ClassBodies>,
    ) -> Vec<RedeclaredField> {
        let mut own: HashMap<&str, Span> = HashMap::new();
        let mut redeclared = Vec::new();
        for (position, (name, span)) in class.declared_fields().enumerate() {
            let first = (own.get(name).copied())
                .map(FirstDeclaration::SameClass)
                .or_else(|| self.inherited_field(class.name(), name, declarations));
            own.entry(name).or_insert(span);
            redeclared.extend(first.map(|first| RedeclaredField {
                class: class.name().to_string(),
                position,
                name: name.to_string(),
                span,
                first,
            }));
        }
        redeclared
    }

    /// The declaration of the field `name` that `class` inherits, or `None`
    /// when no class it extends has one. The topmost is the one every other
    /// repeats.
    fn inherited_field(
        &self,
        class: &str,
        name: &str,
        declarations: &HashMap<&str, &ClassBodies>,
    ) -> Option<FirstDeclaration> {
        let (parent, definition, field) = self
            .extended_classes(class)
            .filter_map(|(parent, definition)| {
                let (_, field) = definition.fields.iter().find(|(own, _)| own == name)?;
                Some((parent, definition, field))
            })
            .last()?;
        let declared_at = (declarations.get(parent))
            .and_then(|class| class.declared_fields().find(|(own, _)| *own == name));
        let shown = shown_type_name(parent).to_string();
        let note = match declared_at {
            Some((_, span)) => RelatedNote::at(format!("'{name}' is declared here"), span),
            // Another module's file has positions of its own.
            None => RelatedNote {
                message: format!("'{shown}' of module '{}' declares it", definition.module),
                span: None,
            },
        };
        Some(FirstDeclaration::Inherited {
            parent: shown,
            access: InheritedAccess::of(field),
            note,
        })
    }

    /// Every class `class` extends, nearest first. A circular `extends`,
    /// reported where it is written, ends the walk where it comes round.
    fn extended_classes(&self, class: &str) -> impl Iterator<Item = (&str, &ClassDefinition)> {
        let mut met = HashSet::from([class.to_string()]);
        class_ancestry(class, self.type_definitions())
            .skip(1)
            .take_while(move |(name, _)| met.insert((*name).to_string()))
    }

    /// Gives the refused `field` the error type in its class's definition.
    fn leave_field_untyped(&mut self, field: &RedeclaredField) {
        let definitions = &mut self.type_table.global_type_definitions;
        if let Some(TypeDefinition::Class(definition)) = definitions.get_mut(&field.class) {
            if let Some((_, info)) = definition.fields.get_mut(field.position) {
                info.ty.kind = TypeKind::Error;
            }
        }
    }

    fn report_redeclared_field(&mut self, field: RedeclaredField) {
        let RedeclaredField {
            class, name, span, ..
        } = field;
        match field.first {
            FirstDeclaration::SameClass(first) => {
                self.report_field_declared_twice("class", &class, &name, span, first);
            }
            FirstDeclaration::Inherited {
                parent,
                access,
                note,
            } => {
                let class = shown_type_name(&class);
                self.report_error_with_related(
                    DiagnosticCode::TypFieldAlreadyDeclared,
                    format!("'{class}' already has the field '{name}', inherited from '{parent}'"),
                    span,
                    Some(access.repair(class, &name, &parent)),
                    vec![note],
                    None,
                );
            }
        }
    }

    /// Reports the field `name` declared at `span` in `owner`, a type of
    /// `owner_kind` (`class`, `struct`) that declares it at `first` already.
    pub(super) fn report_field_declared_twice(
        &mut self,
        owner_kind: &str,
        owner: &str,
        name: &str,
        span: Span,
        first: Span,
    ) {
        let owner = shown_type_name(owner);
        self.report_error_with_related(
            DiagnosticCode::TypFieldAlreadyDeclared,
            format!("'{owner}' declares the field '{name}' twice"),
            span,
            Some(format!(
                "a {owner_kind} declares each field once: remove this declaration, or give the \
                 field another name"
            )),
            vec![RelatedNote::at(
                format!("the first declaration of '{name}' is here"),
                first,
            )],
            None,
        );
    }
}
