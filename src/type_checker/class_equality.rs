// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! How `==` compares two instances of a class.
//!
//! A class instance is a value, so there is no identity to compare it by:
//! `==` on a class runs an `equals` or is refused. The `equals` is the one the
//! class writes or inherits, or the one `Equatable`'s default gives a class
//! that writes none, which compares every field. Such a default, and
//! `Hashable`'s default `hash`, are bodies that call a field intrinsic alone
//! ([`FieldIntrinsic`]); the trait declaring one records it, and a class
//! running it has the generated form. [`TypeChecker::class_equality`] is the
//! one answer every question about a class's `==` reads.
//!
//! A generated `equals` compares the fields of the class it is compiled for,
//! inherited ones included, so a subclass of a class whose `equals` is
//! generated runs a copy of its own. A field `==` cannot compare leaves a
//! generated `equals` with nothing to compare, so it is refused. A generated
//! `hash` folds the same fields, so it stands only beside a generated
//! `equals`. A class decides its `equals` and `hash` together: one writing
//! either while it inherits the other is refused
//! ([`TypeChecker::check_equality_pair`]).
//!
//! A value held at a class other classes extend may be an instance of any of
//! them, so `==` on it compares the two runtime classes first and runs the
//! runtime class's `equals` only when they are one
//! ([`class_equality_dispatch`]).

use std::collections::HashMap;

use super::context::{
    class_is_extended, resolve_method_source, runs_generated_method, Context, MethodInfo,
    MethodSource, TypeDefinition,
};
use super::operators::Uncomparable;
use super::TypeChecker;
use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::field_intrinsic::FieldIntrinsic;
use crate::ast::statement::{Statement, StatementKind};
use crate::ast::types::{is_trait_self, Type, TypeKind, EQUALS_METHOD_NAME, HASH_METHOD_NAME};
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::diagnostics::{shown_type_name, spelled};
use crate::type_checker::CalleeKind;
use std::collections::BTreeSet;

/// Where the `equals` `==` runs on a class's instances comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClassEquality {
    /// An `equals` the class or a class it extends writes, or a trait default
    /// the program wrote.
    Written,
    /// The `equals` generated over the class's fields.
    Generated,
    /// No `equals` at all: `==` on the class is refused.
    Absent,
}

/// How `==` on a value held at a class reaches the `equals` it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClassEqualityDispatch {
    /// No class extends the class, so every value held at it is an instance
    /// of it: `==` calls the class's `equals` directly.
    Static,
    /// Some class extends the class, so two values held at it may be
    /// instances of different classes: `==` is false unless the two runtime
    /// classes are one, and then runs that class's `equals`.
    ByRuntimeClass,
}

/// How `==` on a value held at the class `class` reaches its `equals`: the
/// one answer lowering emits a comparison from and the verifier checks it
/// against. A name registering no class answers [`ClassEqualityDispatch::Static`]:
/// only a class is extended.
///
/// The answer reads every class `definitions` holds, so it assumes a closed
/// world: the whole program, imported modules included, is compiled at once
/// and no class declared elsewhere extends `class` later. A class compiled
/// as `Static` while a separately compiled class extends it would call its
/// own `equals` on an instance of the other class.
pub(crate) fn class_equality_dispatch(
    class: &str,
    definitions: &HashMap<String, TypeDefinition>,
) -> ClassEqualityDispatch {
    if class_is_extended(class, definitions) {
        ClassEqualityDispatch::ByRuntimeClass
    } else {
        ClassEqualityDispatch::Static
    }
}

/// How `==` on a value held at `ty` reaches its `equals`: the answer of
/// [`class_equality_dispatch`] for the class `ty` names, and
/// [`ClassEqualityDispatch::Static`] for a type naming no class.
pub(crate) fn class_equality_dispatch_of(
    ty: &Type,
    definitions: &HashMap<String, TypeDefinition>,
) -> ClassEqualityDispatch {
    if let TypeKind::Custom(class, _) = &ty.kind {
        class_equality_dispatch(class, definitions)
    } else {
        ClassEqualityDispatch::Static
    }
}

/// Who gives the class `class` the body it runs for `method`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Supplier<'d> {
    /// The class writes it, or a trait its own `implements` list reaches
    /// supplies a default the program wrote.
    Written,
    /// The class runs one generated over its own fields, from a trait the
    /// `implements` list of the class named reaches: the class itself or one
    /// it extends.
    Generated(&'d str),
    /// The class inherits it from the class named, which writes it or lists
    /// the trait supplying its default.
    Inherited(&'d str),
}

/// Who gives the class `class` the body it runs for `method`; `None` when it
/// runs none.
fn supplier<'d>(
    definitions: &'d HashMap<String, TypeDefinition>,
    class: &str,
    method: &str,
) -> Option<Supplier<'d>> {
    let level = match resolve_method_source(definitions, class, method)? {
        MethodSource::Declared { class, .. } => class,
        MethodSource::Default(default) if default.is_generated => {
            return Some(Supplier::Generated(default.class_level));
        }
        MethodSource::Default(default) => default.class_level,
        MethodSource::AbstractOnly { .. } => return None,
    };
    Some(if level == class {
        Supplier::Written
    } else {
        Supplier::Inherited(level)
    })
}

impl TypeChecker {
    /// How `==` compares two instances of the class `class`: through the
    /// `equals` it runs when that is the equality `==` runs
    /// ([`Self::is_equality_method`]), and not at all otherwise.
    pub(crate) fn class_equality(&self, class: &str) -> ClassEquality {
        let definitions = &self.type_table.global_type_definitions;
        let Some(source) = resolve_method_source(definitions, class, EQUALS_METHOD_NAME) else {
            return ClassEquality::Absent;
        };
        let (declaring, info) = match source {
            MethodSource::Declared { class, info } | MethodSource::AbstractOnly { class, info } => {
                (class, info)
            }
            MethodSource::Default(default) => (class, default.info),
        };
        if !self.is_equality_method(declaring, info) {
            return ClassEquality::Absent;
        }
        match source {
            MethodSource::Default(default) if default.is_generated => ClassEquality::Generated,
            MethodSource::Declared { .. }
            | MethodSource::AbstractOnly { .. }
            | MethodSource::Default(_) => ClassEquality::Written,
        }
    }

    /// Records on every class whether the `equals` it runs is its equality
    /// ([`Self::class_equality`]), so a container's thunk, which reads only
    /// the definitions (`thunk_methods::thunk_body`), matches elements
    /// through the `equals` `==` runs and no other.
    ///
    /// Runs once every class's signatures are checked and before the first
    /// reader, the thunk bodies the ownership verdict reads.
    pub(crate) fn record_class_equalities(&mut self) {
        let answers: Vec<(String, bool)> = (self.type_table.global_type_definitions.iter())
            .filter(|(_, definition)| matches!(definition, TypeDefinition::Class(_)))
            .map(|(name, _)| {
                let has_equality = self.class_equality(name) != ClassEquality::Absent;
                (name.clone(), has_equality)
            })
            .collect();
        for (name, has_equality) in answers {
            if let Some(TypeDefinition::Class(definition)) =
                self.type_table.global_type_definitions.get_mut(&name)
            {
                definition.has_equality = has_equality;
            }
        }
        // Which types are resources does not read the answer, so only the
        // shared copy of the definitions is stale.
        self.shared_type_definitions.take();
    }

    /// Whether `method`, an `equals` the class `class` declares or a trait
    /// default it runs, is the equality `==` runs: an instance method
    /// declaring no type parameters of its own, taking one value of `class`
    /// itself, written `Self` or by its name, or of a class `class` extends,
    /// at what its `extends` clauses bind that class's parameters to, not as
    /// `out`, and answering `bool`. A method named `equals` with any other
    /// signature is an ordinary method, and `==` on the class finds no
    /// equality in it.
    pub(crate) fn is_equality_method(&self, class: &str, method: &MethodInfo) -> bool {
        let [(_, parameter)] = method.params.as_slice() else {
            return false;
        };
        self.is_equality_signature(class, method, parameter)
    }

    /// [`Self::is_equality_method`], with `parameter` read as the method's
    /// one parameter: an override check reads an ancestor's at the
    /// arguments the class binds it to.
    pub(crate) fn is_equality_signature(
        &self,
        class: &str,
        method: &MethodInfo,
        parameter: &Type,
    ) -> bool {
        method.params.len() == 1
            && !method.is_static
            && !method.is_param_out(0)
            && !method.declares_type_parameters()
            && method.return_type.kind == TypeKind::Boolean
            && self.is_class_or_ancestor(class, parameter)
    }

    /// Whether `ty` is the class `class` at its own parameters, a trait's
    /// `Self` standing for it, or a class `class` extends as its `extends`
    /// clauses reach it.
    fn is_class_or_ancestor(&self, class: &str, ty: &Type) -> bool {
        if is_trait_self(&ty.kind) {
            return true;
        }
        let TypeKind::Custom(name, _) = &ty.kind else {
            return false;
        };
        ty.kind == self.class_at_own_parameters(class).kind
            || self
                .ancestor_seen_from(class, name)
                .is_some_and(|ancestor| ancestor.kind == ty.kind)
    }

    /// Whether the class `class` runs the `hash` generated over its fields.
    pub(crate) fn runs_generated_hash(&self, class: &str) -> bool {
        runs_generated_method(
            &self.type_table.global_type_definitions,
            class,
            HASH_METHOD_NAME,
        )
    }

    /// The methods among a trait's `statements` whose default body is a call
    /// of a field intrinsic alone, resolved where the trait is declared.
    pub(crate) fn generated_defaults(
        &self,
        statements: &[&Statement],
        context: &Context,
    ) -> BTreeSet<String> {
        statements
            .iter()
            .filter_map(|statement| {
                let StatementKind::FunctionDeclaration(decl) = &statement.node else {
                    return None;
                };
                decl.body
                    .as_deref()
                    .and_then(returned_call)
                    .filter(|callee| names_field_intrinsic(callee, context))
                    .map(|_| decl.name.clone())
            })
            .collect()
    }

    /// Refuses what a class's generated `equals` or `hash` cannot answer: a
    /// field `==` cannot compare, and a generated `hash` beside an `equals` it
    /// does not fold.
    pub(crate) fn check_generated_members(&mut self, class: &str, span: Span) {
        match self.class_equality(class) {
            ClassEquality::Generated => self.refuse_uncomparable_fields(class, span),
            ClassEquality::Written if self.runs_generated_hash(class) => {
                self.refuse_generated_hash_beside_written_equals(class, span)
            }
            ClassEquality::Absent if self.runs_generated_hash(class) => {
                self.refuse_generated_hash_without_equality(class, span)
            }
            ClassEquality::Written | ClassEquality::Absent => {}
        }
    }

    /// Refuses the generated `equals` of `class` at the first field `==`
    /// cannot compare, naming it.
    fn refuse_uncomparable_fields(&mut self, class: &str, span: Span) {
        let Some((field, field_ty, reason)) = self.first_uncomparable_field(class) else {
            return;
        };
        let shown = shown_type_name(class);
        let field_ty = spelled(&field_ty);
        self.report_error_with_help(
            DiagnosticCode::TypEqualityNotSupported,
            format!(
                "'{shown}' implements Equatable with a generated `equals`, but its field \
                 '{field}' is a '{field_ty}', which `==` cannot compare: {}",
                reason.message()
            ),
            span,
            format!(
                "write `public fn equals(other Self) bool` on '{shown}', comparing the fields \
                 that make two of its values equal"
            ),
        );
    }

    /// The first field of `class`, inherited fields first, that `==` cannot
    /// compare, with its type and the reason.
    fn first_uncomparable_field(&self, class: &str) -> Option<(String, Type, Uncomparable)> {
        let definitions = &self.type_table.global_type_definitions;
        let Some(TypeDefinition::Class(definition)) = definitions.get(class) else {
            return None;
        };
        super::context::collect_class_fields_all(definition, definitions)
            .into_iter()
            .find_map(|(field, info)| {
                let reason = self.check_type_structurally_comparable(&info.ty).err()?;
                Some((field.to_string(), info.ty.clone(), reason))
            })
    }

    fn refuse_generated_hash_beside_written_equals(&mut self, class: &str, span: Span) {
        let shown = shown_type_name(class);
        self.report_error_with_help(
            DiagnosticCode::TypHashingNotSupported,
            format!(
                "'{shown}' defines its own 'equals' but no 'hash' consistent with it: the \
                 generated 'hash' folds every field, which its 'equals' may not compare"
            ),
            span,
            written_hash_help(shown),
        );
    }

    /// Refuses a class that writes one of `equals` and `hash` and inherits
    /// the other, written or generated: two values `equals` calls equal must
    /// hash alike, so a class decides both together. A generated `hash`
    /// beside a written `equals` is refused by
    /// [`Self::check_generated_members`]. A method named `equals` that is not
    /// the class's equality ([`Self::is_equality_method`]) is no half of the
    /// pair.
    pub(crate) fn check_equality_pair(&mut self, class: &str, span: Span) {
        let has_equality = self.class_equality(class) != ClassEquality::Absent;
        let definitions = &self.type_table.global_type_definitions;
        let equals = supplier(definitions, class, EQUALS_METHOD_NAME).filter(|_| has_equality);
        let hash = supplier(definitions, class, HASH_METHOD_NAME);
        if let (Some(Supplier::Written), Some(Supplier::Inherited(ancestor))) = (equals, hash) {
            let ancestor = ancestor.to_string();
            self.refuse_inherited_hash_beside_written_equals(class, &ancestor, span);
        } else if let (
            Some(Supplier::Inherited(ancestor) | Supplier::Generated(ancestor)),
            Some(Supplier::Written),
        ) = (equals, hash)
        {
            if ancestor != class {
                let ancestor = ancestor.to_string();
                self.refuse_written_hash_beside_inherited_equals(class, &ancestor, span);
            }
        }
    }

    fn refuse_inherited_hash_beside_written_equals(
        &mut self,
        class: &str,
        ancestor: &str,
        span: Span,
    ) {
        let shown = shown_type_name(class);
        let ancestor = shown_type_name(ancestor);
        self.report_error_with_help(
            DiagnosticCode::TypHashingNotSupported,
            format!(
                "'{shown}' writes its own 'equals' but inherits 'hash' from '{ancestor}': two \
                 values its 'equals' calls equal must hash alike, so it writes both"
            ),
            span,
            written_hash_help(shown),
        );
    }

    fn refuse_written_hash_beside_inherited_equals(
        &mut self,
        class: &str,
        ancestor: &str,
        span: Span,
    ) {
        let shown = shown_type_name(class);
        let ancestor = shown_type_name(ancestor);
        self.report_error_with_help(
            DiagnosticCode::TypHashingNotSupported,
            format!(
                "'{shown}' writes its own 'hash' but inherits 'equals' from '{ancestor}': two \
                 values its 'equals' calls equal must hash alike, so it writes both"
            ),
            span,
            format!(
                "write 'public fn equals(other Self) bool' on '{shown}', calling two values \
                 equal only where its 'hash' returns the same value for both"
            ),
        );
    }

    fn refuse_generated_hash_without_equality(&mut self, class: &str, span: Span) {
        let shown = shown_type_name(class);
        self.report_error_with_help(
            DiagnosticCode::TypEqualityNotSupported,
            format!(
                "'{shown}' implements Hashable but has no `equals`: a hash places values `==` \
                 then matches"
            ),
            span,
            format!(
                "add Equatable to the traits '{shown}' implements: its generated `equals` and \
                 `hash` compare and fold the same fields"
            ),
        );
    }
}

/// The repair for a class whose `hash` does not follow its written `equals`.
fn written_hash_help(shown: impl std::fmt::Display) -> String {
    format!(
        "write 'public fn hash() int' on '{shown}', returning the same value for any two values \
         its 'equals' calls equal"
    )
}

/// The callee of the call a body returns and does nothing else: `return f(..)`
/// or `: f(..)`.
fn returned_call(body: &Statement) -> Option<&Expression> {
    let statement = if let StatementKind::Block(statements) = &body.node {
        let [only] = statements.as_slice() else {
            return None;
        };
        only
    } else {
        body
    };
    let value = if let StatementKind::Return(Some(value)) = &statement.node {
        value.as_ref()
    } else if let StatementKind::Expression(value) = &statement.node {
        value
    } else {
        return None;
    };
    let ExpressionKind::Call(callee, _) = &value.node else {
        return None;
    };
    Some(callee.as_ref())
}

/// Whether `callee` names, where it is written, a declaration made
/// `intrinsic` under one of the field intrinsics' names.
fn names_field_intrinsic(callee: &Expression, context: &Context) -> bool {
    let ExpressionKind::Identifier(name, _) = &callee.node else {
        return false;
    };
    context.resolve_info(name).is_some_and(|info| {
        CalleeKind::of(info) == CalleeKind::Intrinsic
            && FieldIntrinsic::from_name(info.original_name.as_deref().unwrap_or(name)).is_some()
    })
}
