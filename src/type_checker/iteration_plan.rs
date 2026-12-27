// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! How a `for` loop walks a value: by position, or through its iterator.
//!
//! [`TypeChecker::iteration_plan`] is the one answer, read by the checker to
//! type a loop and by lowering to build it. It is keyed on the traits the
//! language knows — `Indexed` and `Iterable` — and on the built-in sequences
//! the language indexes itself, never on the name of a library collection.
//!
//! A value that implements `Indexed` is walked by position, from index 0
//! while the index is below its `length()`. Any other `Iterable` is walked
//! through the iterator its `iterator()` hands out, one `next()` per pass.
//!
//! An iterator is declared as the trait `Iterator<T>`, and the class standing
//! behind it is known only from the bodies of `iterator()`: the checker notes,
//! for each `iterator()` declared to return a trait, the one class every value
//! it returns is an instance of. Those bodies are checked before any other
//! body of their module, so a loop anywhere in the module reads a complete
//! note. The loop calls `iterator()` as a written call is called, reaching a
//! subclass's override; the noted class is proof of the iterator the loop
//! holds only when no subclass overrides `iterator()` to return another, which
//! [`TypeChecker::settle_iteration_plans`] decides once every class of the
//! program is known. A second loop variable reads `Entries.value()`, which only
//! such a proven class can be shown to have.
//!
//! The settled plan of each loop is recorded against the loop's statement, and
//! lowering reads it from there rather than asking again.

use std::collections::HashMap;

use super::context::{
    class_ancestry, class_implements_trait, class_method_declaration, Context, TypeDefinition,
};
use super::diagnostics::spelled;
use super::instantiation_requirements::parameters_spelled;
use super::resource_types::ResourceTypes;
use super::used_methods::CallWriter;
use super::TypeChecker;
use crate::ast::factory::make_type;
use crate::ast::statement::VariableDeclaration;
use crate::ast::type_arguments::type_arguments;
use crate::ast::types::{
    BuiltinCollectionKind, Type, TypeKind, ENTRIES_TRAIT_NAME, INDEXED_TRAIT_NAME,
    ITERABLE_TRAIT_NAME, ITERATOR_METHOD_NAME, ITERATOR_TRAIT_NAME, NEXT_METHOD_NAME,
    TUPLE_TYPE_NAME,
};
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;

/// How a `for` loop over values of one type walks them.
#[derive(Debug, Clone, PartialEq)]
pub enum IterationPlan {
    /// Read by position, from index 0 while the index is below the length.
    Indexed(PositionalAccess),
    /// Through the iterator the value's `iterator()` hands out.
    Protocol(ProtocolWalk),
}

/// How a sequence walked by position is read.
#[derive(Debug, Clone, PartialEq)]
pub enum PositionalAccess {
    /// A list, an array or a tuple, which the language indexes itself: the
    /// loop reads its length and each element in place.
    Language,
    /// A class implementing `Indexed`, whose `length` and `element_at` the
    /// loop calls.
    Methods { class: String },
}

/// A walk through the iterator a value's `iterator()` hands out.
#[derive(Debug, Clone, PartialEq)]
pub struct ProtocolWalk {
    /// The class whose `iterator()` the loop calls.
    pub class: String,
    /// The iterator as the loop holds it: the class the `iterator()` body
    /// returns when the checker knows it, else the trait it is declared to
    /// return.
    pub iterator: Type,
    /// Whether [`Self::iterator`] is that class, so the loop calls its `next`
    /// and `value` directly rather than through the trait.
    pub iterator_is_class: bool,
    /// The type of `Entries.value()` when the iterator implements `Entries`,
    /// which a second loop variable reads.
    pub entries: Option<Type>,
}

/// A value an assertion failure shows by walking its iterator: the walk, and
/// the type of each element the iterator's `next` hands back.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderedWalk {
    pub walk: ProtocolWalk,
    pub element: Type,
}

impl RenderedWalk {
    /// Whether the iterator hands out a resource, as an element or as the
    /// `Entries` value beside one.
    pub(crate) fn hands_out_a_resource(&self, resources: &ResourceTypes) -> bool {
        std::iter::once(&self.element)
            .chain(&self.walk.entries)
            .any(|handed_out| resources.holds(&handed_out.kind))
    }
}

/// The class instances a method declared to return a trait hands back.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ReturnedClass {
    /// Every value it returns is an instance of this class, written in the
    /// owner's own generic parameters.
    Only(Type),
    /// It returns values of more than one type, or one that is not a class.
    Several,
}

/// The method whose returned values are being noted: its owner, its name and
/// the depth of the return-type stack its own `return`s are checked at.
#[derive(Debug, Clone)]
pub(crate) struct ReturningMethod {
    pub owner: String,
    pub method: String,
    pub depth: usize,
}

/// A loop the checker planned to walk through an iterator, kept until every
/// class of the program is known so its plan can be settled.
#[derive(Debug, Clone)]
pub(crate) struct ProtocolLoop {
    /// The `for` statement.
    pub statement: usize,
    /// The type of the value the loop walks.
    pub iterable: Type,
    /// The loop's second variable, when it names one.
    pub second: Option<VariableDeclaration>,
    /// Where the loop's iterable is written.
    pub span: Span,
    /// The body the loop is written in, with the parameters of it the
    /// walked type spells, which a call through the iterator's trait is
    /// read at.
    pub writer: CallWriter,
}

impl TypeChecker {
    /// Records `plan` as how the `for` statement `statement` walks its value.
    /// A walk through an iterator is also kept for
    /// [`Self::settle_iteration_plans`], with the body `context` is checking.
    pub(crate) fn record_iteration_plan(
        &mut self,
        plan: &IterationPlan,
        statement: usize,
        (iterable, span): (&Type, Span),
        second: Option<&VariableDeclaration>,
        context: &Context,
    ) {
        if let IterationPlan::Protocol(_) = plan {
            let writer = CallWriter {
                body: self.current_body(context),
                parameters: parameters_spelled(std::iter::once(iterable), context),
            };
            self.protocol_loops.push(ProtocolLoop {
                statement,
                iterable: iterable.clone(),
                second: second.cloned(),
                span,
                writer,
            });
        }
        self.iteration_plans.insert(statement, plan.clone());
    }

    /// The plan the checker settled for the `for` statement `statement`.
    pub(crate) fn recorded_iteration_plan(&self, statement: usize) -> Option<&IterationPlan> {
        self.iteration_plans.get(&statement)
    }

    /// Settles every walk through an iterator once every class of the program
    /// is known: a noted iterator class stops being proof when a subclass of
    /// the walked class overrides `iterator()` to return something else, and
    /// the loop then holds the iterator as the `Iterator` trait, whose `next`
    /// it now calls through the trait. A loop whose second variable read that
    /// class's `Entries` value is refused.
    pub(crate) fn settle_iteration_plans(&mut self) {
        for walked in std::mem::take(&mut self.protocol_loops) {
            let Some(IterationPlan::Protocol(walk)) = self.iteration_plans.get(&walked.statement)
            else {
                continue;
            };
            if !walk.iterator_is_class || !self.iterator_overridden_below(&walk.class) {
                continue;
            }
            let Some(unproven) = self.protocol_walk_through_trait(&walk.class, &walked.iterable)
            else {
                continue;
            };
            if let Some(second) = &walked.second {
                self.refuse_second_loop_variable(second, &walked.iterable, &unproven.iterator);
            }
            if let TypeKind::Custom(_, arguments) = &unproven.iterator.kind {
                let arguments = arguments.clone();
                let called = (ITERATOR_TRAIT_NAME, NEXT_METHOD_NAME);
                self.record_trait_method_call_by(
                    &walked.writer,
                    called,
                    arguments.as_deref(),
                    walked.span,
                );
            }
            self.iteration_plans
                .insert(walked.statement, IterationPlan::Protocol(unproven));
        }
    }

    /// Whether some subclass of `class` overrides `iterator()` with a body
    /// not noted to return the class `class`'s own `iterator()` returns.
    fn iterator_overridden_below(&self, class: &str) -> bool {
        let definitions = &self.type_table.global_type_definitions;
        let noted = |owner: &str| {
            let key = (owner.to_string(), ITERATOR_METHOD_NAME.to_string());
            match self.returned_classes.get(&key) {
                Some(ReturnedClass::Only(ty)) => Some(&ty.kind),
                Some(ReturnedClass::Several) | None => None,
            }
        };
        let Some((owner, _)) = class_method_declaration(class, ITERATOR_METHOD_NAME, definitions)
        else {
            return false;
        };
        let expected = noted(owner);
        definitions.iter().any(|(name, definition)| {
            let TypeDefinition::Class(subclass) = definition else {
                return false;
            };
            name != class
                && subclass.methods.contains_key(ITERATOR_METHOD_NAME)
                && class_ancestry(name, definitions).any(|(ancestor, _)| ancestor == class)
                && (expected.is_none() || noted(name) != expected)
        })
    }

    /// How a `for` loop walks a value of type `iterable`, or `None` when the
    /// type is neither a built-in sequence nor a class reaching `Iterable`.
    pub(crate) fn iteration_plan(&self, iterable: &Type) -> Option<IterationPlan> {
        if let TypeKind::Tuple(_) = &iterable.kind {
            return Some(IterationPlan::Indexed(PositionalAccess::Language));
        }
        let class = super::named_class(&iterable.kind)?;
        if is_language_indexed(class) {
            return Some(IterationPlan::Indexed(PositionalAccess::Language));
        }
        let definitions = &self.type_table.global_type_definitions;
        let Some(TypeDefinition::Class(_)) = definitions.get(class) else {
            return None;
        };
        if class_implements_trait(class, INDEXED_TRAIT_NAME, definitions) {
            let class = class.to_string();
            return Some(IterationPlan::Indexed(PositionalAccess::Methods { class }));
        }
        if !class_implements_trait(class, ITERABLE_TRAIT_NAME, definitions) {
            return None;
        }
        self.protocol_walk(class, iterable)
            .map(IterationPlan::Protocol)
    }

    /// How an assertion failure shows a value of type `shown` by its
    /// elements, or `None` when the value keeps another form; `resources`
    /// answers which types are resources.
    ///
    /// A class declaring no fields, whose field-by-field form would show
    /// nothing but its name, is shown by what its iterator hands out when a
    /// `for` loop over it would walk that iterator. The walk is the one such a
    /// loop settles on: through the `Iterator` trait when a subclass of the
    /// class overrides `iterator()` to return another class. A class with
    /// fields keeps its fields form, which shows what its own equality reads,
    /// and so does a class whose iterator hands out a resource: an iterator
    /// lends what it hands out, and a resource lent out of the value walked
    /// cannot be kept, so a loop over it is refused as well.
    pub fn rendered_walk(&self, shown: &Type, resources: &ResourceTypes) -> Option<RenderedWalk> {
        self.walk_shown_by_iterator(shown)
            .filter(|rendered| !rendered.hands_out_a_resource(resources))
    }

    /// [`Self::rendered_walk`] before asking whether the walk hands out a
    /// resource.
    pub(crate) fn walk_shown_by_iterator(&self, shown: &Type) -> Option<RenderedWalk> {
        let TypeKind::Custom(class, _) = &shown.kind else {
            return None;
        };
        let Some(TypeDefinition::Class(definition)) =
            self.type_table.global_type_definitions.get(class)
        else {
            return None;
        };
        if !definition.fields.is_empty() {
            return None;
        }
        let IterationPlan::Protocol(walk) = self.iteration_plan(shown)? else {
            return None;
        };
        let walk = if walk.iterator_is_class && self.iterator_overridden_below(&walk.class) {
            self.protocol_walk_through_trait(&walk.class, shown)?
        } else {
            walk
        };
        let element = self.iterable_element_type(shown)?;
        Some(RenderedWalk { walk, element })
    }

    /// The walk through the iterator `class`'s `iterator()` hands out, for a
    /// value of type `iterable`.
    fn protocol_walk(&self, class: &str, iterable: &Type) -> Option<ProtocolWalk> {
        let Some(concrete) = self.returned_iterator_class(class, iterable) else {
            return self.protocol_walk_through_trait(class, iterable);
        };
        Some(ProtocolWalk {
            class: class.to_string(),
            iterator_is_class: true,
            entries: self.entries_value(&concrete),
            iterator: concrete,
        })
    }

    /// The walk through `class`'s iterator held as the `Iterator` trait at
    /// `iterable`'s element type, when the class behind it is not known.
    fn protocol_walk_through_trait(&self, class: &str, iterable: &Type) -> Option<ProtocolWalk> {
        let element = self.iterable_element_type(iterable)?;
        Some(ProtocolWalk {
            class: class.to_string(),
            iterator: make_type(TypeKind::Custom(
                ITERATOR_TRAIT_NAME.to_string(),
                Some(type_arguments([element])),
            )),
            iterator_is_class: false,
            entries: None,
        })
    }

    /// The class the `iterator()` body a loop over `iterable` calls returns,
    /// at `iterable`'s arguments, when every value that body returns is an
    /// instance of one class.
    fn returned_iterator_class(&self, class: &str, iterable: &Type) -> Option<Type> {
        let definitions = &self.type_table.global_type_definitions;
        let (owner, _) = class_method_declaration(class, ITERATOR_METHOD_NAME, definitions)?;
        let key = (owner.to_string(), ITERATOR_METHOD_NAME.to_string());
        let ReturnedClass::Only(returned) = self.returned_classes.get(&key)? else {
            return None;
        };
        let substitution =
            self.ancestor_substitution(class, &self.argument_types(iterable), owner)?;
        Some(self.substitute_type(returned, &substitution))
    }

    /// The type of `Entries.value()` on an iterator of class type `iterator`,
    /// when the class implements `Entries`.
    fn entries_value(&self, iterator: &Type) -> Option<Type> {
        let TypeKind::Custom(class, _) = &iterator.kind else {
            return None;
        };
        let arguments = self.argument_types(iterator);
        self.trait_argument_of_instantiation(class, &arguments, ENTRIES_TRAIT_NAME)
    }

    /// The type arguments `ty` is written with, each as a substitution holds
    /// it: a type as itself, a value argument as the value marker, so a
    /// clause spelling the parameter (`Array<int, Size>`) is read at the
    /// value `ty` gives it.
    pub(crate) fn argument_types(&self, ty: &Type) -> Vec<Type> {
        let TypeKind::Custom(_, Some(arguments)) = &ty.kind else {
            return Vec::new();
        };
        (arguments.iter())
            .map(|argument| self.pinned_argument(argument))
            .collect()
    }

    /// Notes the type of a value the method being checked returns, when the
    /// method is declared to return a trait and the `return` is its own rather
    /// than a lambda's inside it.
    pub(crate) fn note_returned_value(&mut self, value: &Type, context: &Context) {
        let Some(frame) = &self.returning_method else {
            return;
        };
        if context.return_types.len() != frame.depth {
            return;
        }
        let declared_trait = context.return_types.last().is_some_and(|declared| {
            matches!(&declared.kind, TypeKind::Custom(name, _)
                if matches!(self.type_table.global_type_definitions.get(name), Some(TypeDefinition::Trait(_))))
        });
        if !declared_trait {
            return;
        }
        let key = (frame.owner.clone(), frame.method.clone());
        let is_class = matches!(&value.kind, TypeKind::Custom(name, _)
            if matches!(self.type_table.global_type_definitions.get(name), Some(TypeDefinition::Class(_))));
        let noted = match self.returned_classes.get(&key) {
            None if is_class => ReturnedClass::Only(value.clone()),
            Some(ReturnedClass::Only(earlier)) if is_class && earlier.kind == value.kind => return,
            None | Some(ReturnedClass::Only(_) | ReturnedClass::Several) => ReturnedClass::Several,
        };
        self.returned_classes.insert(key, noted);
    }

    /// Notes the value a block body ends on, which the method returns.
    pub(crate) fn note_tail_value(&mut self, tail: &crate::ast::Statement, context: &Context) {
        let crate::ast::StatementKind::Expression(expr) = &tail.node else {
            return;
        };
        if let Some(value) = self.type_table.types.get(&expr.id).cloned() {
            self.note_returned_value(&value, context);
        }
    }

    /// Refuses a loop walking an iterator in device code: a kernel has no heap
    /// to hold the iterator in, so only a sequence read by position can be
    /// walked there.
    pub(crate) fn refuse_device_protocol_loop(
        &mut self,
        iterable_type: &Type,
        context: &Context,
        span: Span,
    ) {
        if !context.in_gpu_function && context.gpu_for_depth == 0 {
            return;
        }
        self.report_error_with_help(
            DiagnosticCode::TarGpuIncompatibleSignature,
            format!(
                "a loop over '{}' walks its iterator, which device code cannot run: a kernel has \
                 no heap to hold the iterator in",
                spelled(iterable_type)
            ),
            span,
            "loop over an array or a list, which device code reads by position, or walk the \
             collection on the host and pass the result in"
                .to_string(),
        );
    }
}

/// Whether the language indexes values of the class `name` itself: a list,
/// an array or a tuple, whose length and elements a loop reads in place.
fn is_language_indexed(name: &str) -> bool {
    matches!(
        BuiltinCollectionKind::from_name(name),
        Some(BuiltinCollectionKind::List | BuiltinCollectionKind::Array)
    ) || name == TUPLE_TYPE_NAME
}

/// The noted classes, keyed by the owner and name of the method returning
/// them.
pub(crate) type ReturnedClasses = HashMap<(String, String), ReturnedClass>;

/// The plan of each `for` statement over a value walked by position or
/// through an iterator, keyed by the statement.
pub(crate) type IterationPlans = HashMap<usize, IterationPlan>;

#[cfg(test)]
mod tests {
    use super::IterationPlan;
    use crate::ast::factory::make_type;
    use crate::ast::type_arguments::value_argument;
    use crate::ast::types::TypeKind;
    use crate::type_checker::loop_places::tests::checked;

    /// The iterator, and the type of its `Entries` value, a loop over
    /// `class` at the value argument `value` walks in `source`, rendered.
    fn rendered_walk(source: &str, class: &str, value: i128) -> Option<(String, Option<String>)> {
        let result = checked(source);
        let iterable = make_type(TypeKind::Custom(
            class.to_string(),
            Some(vec![value_argument(value)]),
        ));
        let IterationPlan::Protocol(walk) = result.type_checker.iteration_plan(&iterable)? else {
            return None;
        };
        let entries = walk.entries.as_ref().map(ToString::to_string);
        Some((walk.iterator.to_string(), entries))
    }

    #[test]
    fn a_subclass_at_a_value_argument_walks_its_base_iterator_at_the_value() {
        let source = "use system.ops\nuse system.collections.list\n\n\
                      class Bag<T> implements Iterable<T>\n    var items [T]\n    \
                      public fn iterator() Iterator<T>\n        \
                      return BagIterator<T>(self.items)\n\n\
                      class BagIterator<T> implements Iterator<T>\n    var items [T]\n    \
                      public fn next() T?\n        return None\n\n\
                      class Ring<Size> extends Bag<Array<int, Size>>\n";
        assert_eq!(
            rendered_walk(source, "Ring", 3),
            Some(("BagIterator<Array(int, 3)>".to_string(), None))
        );
    }

    #[test]
    fn an_iterator_at_a_value_argument_gives_entries_at_the_value() {
        let source = "use system.ops\n\n\
                      class Windows<Size> implements Iterable<int>\n    var row Array<int, Size>\n    \
                      public fn iterator() Iterator<int>\n        \
                      return WindowIterator<Size>(self.row)\n\n\
                      class WindowIterator<Size> implements Iterator<int>, \
                      Entries<Array<int, Size>>\n    var row Array<int, Size>\n    \
                      public fn next() int?\n        return None\n    \
                      public fn value() Array<int, Size>?\n        return None\n";
        let walk = rendered_walk(source, "Windows", 2);
        let entries = walk.and_then(|(_, entries)| entries);
        assert_eq!(entries, Some("Array(int, 2)".to_string()));
    }
}
