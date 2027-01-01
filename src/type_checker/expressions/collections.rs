// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Expression type inference for the type checker.
//!
//! This module implements type inference for all expression kinds in Miri.
//! The main entry point is [`TypeChecker::infer_expression`], which dispatches
//! to specialized inference methods based on the expression kind.
//!
//! # Supported Expressions
//!
//! ## Literals
//! - Integer, float, string, boolean, and none literals
//!
//! ## Operators
//! - Binary: arithmetic (`+`, `-`, `*`, `/`, `%`), comparison (`<`, `>`, `==`, etc.)
//! - Logical: `and`, `or`
//! - Unary: `-`, `+`, `not`, `~`, `await`
//!
//! ## Collections
//! - Lists: `[1, 2, 3]` → `List<int>`
//! - Maps: `{"a": 1}` → `Map<string, int>`
//! - Sets: `{1, 2, 3}` → `Set<int>`
//! - Tuples: `(1, "a")` → `(int, string)`
//! - Ranges: `1..10` → `Range<int>`
//!
//! ## Access
//! - Member access: `obj.field`
//! - Index access: `list[0]`, `map["key"]`
//!
//! ## Functions
//! - Function calls with generic type inference
//! - Lambda expressions with type inference
//! - Method calls on objects
//!
//! ## Control Flow
//! - Conditional expressions: `x if cond else y`
//! - Match expressions with pattern matching
//!
//! ## Types
//! - Struct instantiation: `Point { x: 1, y: 2 }`
//! - Enum variant construction: `Ok(value)`, `Err(error)`
//! - Generic type instantiation

use crate::ast::factory::{make_type, type_list, type_map, type_open_argument, type_set};
use crate::ast::type_arguments::{value_argument, written_argument, TypeArgKind, TypeArgument};
use crate::ast::types::{is_open_argument, BuiltinCollectionKind, Type, TypeKind};
use crate::ast::*;
use crate::diagnostics::DiagnosticCode;
use crate::type_checker::binding_refinement::PlaceUse;
use crate::type_checker::call_instantiation::is_inference_slot;
use crate::type_checker::context::Context;
use crate::type_checker::diagnostics::spelled;
use crate::type_checker::expressions::calls::generic_parameter_names;
use crate::type_checker::expressions::position_joins::JoinedPart;
use crate::type_checker::float_literals::is_float_width;
use crate::type_checker::int_literals::is_integer_width;
use crate::type_checker::open_slots::OpenSlots;
use crate::type_checker::type_mismatch::TypeSides;
use crate::type_checker::utils::MatchedBy;
use crate::type_checker::TypeChecker;

impl TypeChecker {
    /// Infer a collection or tuple literal with `infer`, handing it the type
    /// it is declared to be and taking that type away from every expression
    /// it is made of: each of its parts is handed the type declared for it.
    /// Where an optional is declared, the literal is the bare value the
    /// optional wraps, so it is built at the payload.
    pub(crate) fn with_declared_literal(
        &mut self,
        context: &mut Context,
        infer: impl FnOnce(&mut Self, Option<&Type>, &mut Context) -> Type,
    ) -> Type {
        let declared = context.declared_literal.take();
        let built = declared.as_ref().map(without_optional_layers);
        let ty = infer(self, built, context);
        context.declared_literal = declared;
        ty
    }

    pub(crate) fn infer_list(
        &mut self,
        elements: &[Expression],
        declared: Option<&Type>,
        context: &mut Context,
    ) -> Type {
        if elements.is_empty() {
            return type_list(type_open_argument("T"));
        }

        let elements_ref: Vec<&Expression> = elements.iter().collect();
        let declared_element = declared.and_then(|declared| self.sequence_element_type(declared));
        let Some(element_type) = self.join_literal_elements(
            &elements_ref,
            declared_element.as_ref(),
            "Array elements must have the same type",
            context,
        ) else {
            return make_type(TypeKind::Error);
        };

        let list = make_type(TypeKind::Custom(
            BuiltinCollectionKind::List.name().to_string(),
            Some(vec![self.create_type_argument(element_type)]),
        ));
        self.record_elements_cloned(&list, elements[0].span, context);
        list
    }

    /// Whether a value of `actual`, written as `expr`, may be stored where
    /// `expected` is declared — and, when it may, settle it at `expected`.
    ///
    /// This is the one check every typed location runs its value through: a
    /// call's argument against its parameter, a constructor's against its
    /// field, a returned value against the return type, an initializer against
    /// its declared type, an assigned value against its target.
    ///
    /// A value a variant constructor builds binds only the arguments its
    /// payload names — `E.L(s)` is an `E<String, B>` — and is laid out without
    /// the rest. Stored where an `E<String, i128>` is declared, it has to be
    /// built at that type's wider payload slots, or every read and release
    /// through the location lands at the wrong offset. So the value, and each
    /// branch or element it is made of, is recorded at the expected type.
    pub(crate) fn accepts_value_at(
        &mut self,
        expected: &Type,
        actual: &Type,
        expr: Option<&Expression>,
        context: &mut Context,
    ) -> bool {
        // A generic call left open binds its parameters from the location
        // first, so it is judged at the type it will be built at.
        let bound_actual = expr
            .filter(|expr| self.open_generic_calls.contains(expr.id))
            .and_then(|expr| {
                self.bind_open_call_from_expected(expr.id, expected, context);
                self.get_type(expr.id).cloned()
            });
        let actual = bound_actual.as_ref().unwrap_or(actual);
        if !self.are_compatible(expected, actual, context) {
            if let Some(fits) =
                expr.and_then(|expr| self.literal_fits(expected, actual, expr, context))
            {
                return fits;
            }
            if let Some(fits) = expr
                .and_then(|expr| self.lambda_result_discarded_at(expected, actual, expr, context))
            {
                return fits;
            }
            if let Some(expr) = expr.filter(|expr| {
                self.build_at_declared(expr, actual, expected, context)
                    .is_some_and(|built| self.are_compatible(expected, &built, context))
            }) {
                self.settle_value_at(expr, expected, context);
                return true;
            }
            // A binding holding a `None` nothing named is read here where one
            // is: `let xs = [None]` handed on as an `[int?; 1]`.
            if expr.is_some_and(|expr| {
                self.refine_binding_to_hold(expr, actual, expected, PlaceUse::Read, context)
            }) {
                return true;
            }
            if let Some(expr) = expr.filter(|expr| self.open_generic_calls.contains(expr.id)) {
                self.note_open_call_mismatch(expr.id, expected);
            }
            return false;
        }
        if let Some(expr) = expr {
            self.settle_value_at(expr, expected, context);
        }
        true
    }

    /// Settle `expr` at `expected` and report each value it reads that was
    /// built elsewhere at a layout `expected` does not hold, unless it reads a
    /// local binding written without a type, which is refined to hold
    /// `expected` instead.
    pub(crate) fn settle_value_at(
        &mut self,
        expr: &Expression,
        expected: &Type,
        context: &Context,
    ) {
        let mut built_elsewhere = Vec::new();
        self.settle_at_expected(expr, expected, context, &mut built_elsewhere);
        for (read, read_type) in built_elsewhere {
            if self.refine_binding_to_hold(read, &read_type, expected, PlaceUse::Read, context) {
                continue;
            }
            let unbound = self.inference_slots_bound_by(&read_type, expected, context);
            // A `None` read where an optional is expected is absent at any
            // payload, so one no use can name is read as it is.
            if unbound.is_empty() {
                continue;
            }
            let unbound = (unbound.iter())
                .map(|slot| crate::ast::types::parameter_written_as(slot))
                .collect::<Vec<_>>()
                .join("`, `");
            let (read_type, expected) = (spelled(&read_type), spelled(expected));
            self.report_error(
                DiagnosticCode::TypTypeInference,
                format!(
                    "Cannot use a value of type {read_type} where {expected} is expected: \
                     its type leaves `{unbound}` unbound, so it was built at a layout that \
                     does not hold what {expected} does. Declare the type where the value \
                     is first written, with `{unbound}` filled in"
                ),
                read.span,
            );
        }
    }

    /// Whether the collection literal `expr`, inferred as `actual`, which the
    /// collection rules alone refuse at `expected`, may be built there — and,
    /// when it may, record it at that type. `None` when `expr` is no
    /// non-empty collection literal or `expected` no built-in collection.
    ///
    /// A collection's element types are invariant, but a literal is built
    /// here, not handed on: it is laid out at the declared element types, so
    /// `let m {String: int?} = {"a": 1}` stores each value where an `int?` is
    /// read. Its own shape (kind, size) must still match, and each element
    /// must be one [`Self::literal_element_fits`] lets it hold.
    fn literal_fits(
        &mut self,
        expected: &Type,
        actual: &Type,
        expr: &Expression,
        context: &mut Context,
    ) -> Option<bool> {
        if let (ExpressionKind::Tuple(values), TypeKind::Tuple(declared)) =
            (&expr.node, &expected.kind)
        {
            return Some(self.tuple_literal_fits(expected, declared, values, expr, context));
        }
        let (element_count, values) = literal_values(expr)?;
        let TypeKind::Custom(expected_name, Some(expected_args)) = &expected.kind else {
            return None;
        };
        BuiltinCollectionKind::from_name(expected_name)?;
        let TypeKind::Custom(actual_name, Some(actual_args)) = &actual.kind else {
            return None;
        };
        let built = literal_built_at(actual_name, actual_args, expected_args, element_count);
        if !self.are_compatible(expected, &built, context) {
            return Some(false);
        }
        let element_types = expected_args
            .iter()
            .take(element_count)
            .map(|arg| self.extract_type_from_argument(arg).ok())
            .collect::<Option<Vec<Type>>>()?;
        for (value, position) in values {
            let element_type = element_types.get(position)?;
            if !self.literal_element_fits(element_type, value, context) {
                return Some(false);
            }
        }
        self.type_table.types.insert(expr.id, built);
        Some(true)
    }

    /// The type `expr`, a variant constructor inferred as `actual`, is built at
    /// where `expected` is declared, when the two differ only in scalar type
    /// arguments that `actual` took from a literal payload.
    ///
    /// `E.R(5, s)` is inferred `E<String, int>`: the literal's own type is the
    /// argument. Built where an `E<String, i128>` is declared, the literal is
    /// written at the declared width, as a literal is wherever it is stored. A
    /// payload read from elsewhere (`E.R(n, s)` with `n` an `int`) is already
    /// laid out at its own width, so its argument must agree exactly.
    ///
    /// `Some(E.R(9, s))` where an `E<String, i128>?` is declared widens through
    /// the optional to the constructor it wraps. A number at a payload declared
    /// optional takes the width the optional wraps: `Result.Ok(5)` where a
    /// `Result<i8?, String>` is declared writes the `5` as an `i8`, and so
    /// does `Result.Ok(Some(5))`: a variant built in the payload from numbers
    /// written in the source is laid out where it is stored, as a number is.
    ///
    /// TODO: a bare variant where an optional of it is declared widens
    /// nothing: `Result.Ok(5)` where a `Result<i8, String>?` is declared is
    /// refused.
    pub(super) fn literal_payloads_widen_to(
        &self,
        expected: &Type,
        actual: &Type,
        expr: &Expression,
        context: &Context,
    ) -> Option<Type> {
        let ExpressionKind::Call(callee, arguments) = &expr.node else {
            return None;
        };
        if !self.constructs_a_variant(callee, context) {
            return None;
        }
        if let (TypeKind::Option(actual_payload), TypeKind::Option(expected_payload)) =
            (&actual.kind, &expected.kind)
        {
            let [payload] = arguments.as_slice() else {
                return None;
            };
            // `Some(7)` where an `i32?` is declared: the number is written at
            // the payload's type, as it would be stored bare. Whether a
            // literal fits that width is the held range check's to report,
            // naming the width, so `Some(300)` where an `i8?` is declared is
            // out of range for `i8`, as a bare `300` is; an untyped `const`
            // or arithmetic takes the width only when its value fits.
            let same_family = Self::is_float_kind(&actual_payload.kind)
                == Self::is_float_kind(&expected_payload.kind);
            if self.is_written_number_at(payload, &expected_payload.kind, context)
                && same_family
                && crate::ast::types::scalar_width(&expected_payload.kind).is_some()
            {
                return Some(Type::new(
                    TypeKind::Option(Box::new(expected_payload.as_ref().clone())),
                    actual.span,
                ));
            }
            let widened =
                self.literal_payloads_widen_to(expected_payload, actual_payload, payload, context)?;
            return Some(Type::new(TypeKind::Option(Box::new(widened)), actual.span));
        }
        let widened =
            self.variant_built_from_held_payloads(callee, arguments, expected, context)?;
        (widened != *actual && self.are_compatible(expected, &widened, context)).then_some(widened)
    }

    /// The value the variant `callee` builds from `arguments` where `expected`
    /// is declared, its type parameters bound by what each argument holds at
    /// its payload position there ([`Self::payload_held_at`]). `None` when
    /// `expected` is not a value this variant builds.
    fn variant_built_from_held_payloads(
        &self,
        callee: &Expression,
        arguments: &[Expression],
        expected: &Type,
        context: &Context,
    ) -> Option<Type> {
        let payloads = self.variant_payloads_at(callee, expected, context)?;
        let TypeKind::Function(signature) = &self.get_type(callee.id)?.kind else {
            return None;
        };
        let returned = self
            .extract_type_from_expression(signature.return_type.as_ref()?)
            .ok()?;
        let mut bindings = std::collections::HashMap::new();
        for ((param, argument), payload) in signature.params.iter().zip(arguments).zip(&payloads) {
            let held = self.payload_held_at(argument, payload, context)?;
            let written = self.extract_type_from_expression(&param.typ).ok()?;
            self.infer_generic_types(&written, &held, &mut bindings);
        }
        let parameters = generic_parameter_names(signature).unwrap_or_default();
        Some(self.built_variant_type(&parameters, &returned, bindings))
    }

    /// The type `argument` holds stored at `payload`: a number written in the
    /// source takes the payload's width, a variant built there from such
    /// numbers is widened to it (`Some(5)` at an `i8?` is an `i8?`), a value
    /// stored at a trait it meets is converted to it on the way in, as one
    /// stored anywhere a trait is declared is, and any other value was built
    /// elsewhere at its own type (`Some(n)` with `n` an `int` is an `int?`).
    fn payload_held_at(
        &self,
        argument: &Expression,
        payload: &Type,
        context: &Context,
    ) -> Option<Type> {
        let value = match &argument.node {
            ExpressionKind::NamedArgument(_, value) => value.as_ref(),
            _ => argument,
        };
        let own = self.get_type(value.id)?.clone();
        if self.written_number_takes_width(value, &own, without_optional_layers(payload), context)
            || self.converts_to_trait(&own, payload, context)
        {
            return Some(payload.clone());
        }
        if let ExpressionKind::Call(inner, _) = &value.node {
            if self.constructs_a_variant(inner, context) {
                let stored = with_optional_depth(payload, optional_depth(&own));
                return Some(
                    self.literal_payloads_widen_to(stored, &own, value, context)
                        .unwrap_or(own),
                );
            }
        }
        Some(own)
    }

    /// Whether a value of `own` stored where `declared`, a trait, is declared
    /// is converted to it: `own` meets the trait and is not it already.
    fn converts_to_trait(&self, own: &Type, declared: &Type, context: &Context) -> bool {
        let TypeKind::Custom(name, _) = &declared.kind else {
            return false;
        };
        let definition = context
            .resolve_type_definition(name)
            .or_else(|| self.type_table.global_type_definitions.get(name));
        matches!(
            definition,
            Some(crate::type_checker::context::TypeDefinition::Trait(_))
        ) && own.kind != declared.kind
            && self.are_compatible(declared, own, context)
    }

    /// Record `expr`, a constructor [`Self::literal_payloads_widen_to`] widened,
    /// at `widened`, the constructor an optional wraps at its payload type, and
    /// each number literal among a variant's arguments at the payload type its
    /// position takes at `widened` (`E.R(<i128 max>, s)` where an
    /// `E<String, i128>` is declared writes the number as an `i128`): lowering
    /// lays a variant and a literal out at the type recorded for them, and the
    /// held range check judges a literal at its own.
    pub(super) fn record_widened_payloads(
        &mut self,
        expr: &Expression,
        widened: Type,
        context: &Context,
    ) {
        if let ExpressionKind::Call(callee, arguments) = &expr.node {
            if let (TypeKind::Option(payload_type), [payload]) =
                (&widened.kind, arguments.as_slice())
            {
                self.record_widened_payloads(payload, payload_type.as_ref().clone(), context);
            } else {
                self.record_literal_payloads(callee, arguments, &widened, context);
            }
        } else if self.is_written_number_at(expr, &without_optional_layers(&widened).kind, context)
        {
            // A signed number is recorded through its sign, so the held range
            // check judges `-129` in `Some(-129)` at the width, not at `int`;
            // arithmetic is recorded operand by operand.
            if let Some(own) = self.get_type(expr.id).cloned() {
                self.record_literal_at_width(expr, &own, &widened, context);
            }
        }
        self.type_table.types.insert(expr.id, widened);
    }

    /// Record each number literal among `arguments`, the payload of the
    /// variant `callee` builds at `built`, at the width its position takes,
    /// and each variant built there at the payload type, with as many
    /// optional layers as it builds itself (a `Some(5)` stored where an `i8?`
    /// is declared is an `i8?`).
    fn record_literal_payloads(
        &mut self,
        callee: &Expression,
        arguments: &[Expression],
        built: &Type,
        context: &Context,
    ) {
        let payloads = self.variant_payloads_at(callee, built, context);
        for (argument, payload) in arguments.iter().zip(payloads.unwrap_or_default()) {
            let Some(ty) = self.get_type(argument.id).cloned() else {
                continue;
            };
            if self.written_number_takes_width(
                argument,
                &ty,
                without_optional_layers(&payload),
                context,
            ) {
                self.record_literal_at_width(argument, &ty, &payload, context);
            } else if matches!(&argument.node, ExpressionKind::Call(inner, _)
                if self.constructs_a_variant(inner, context))
            {
                let stored = with_optional_depth(&payload, optional_depth(&ty)).clone();
                self.record_widened_payloads(argument, stored, context);
            }
        }
    }

    /// Whether the tuple literal `expr`, with elements `values`, may be built
    /// at `expected`, whose elements are `declared`: each element is accepted
    /// at its declared type as a value stored into a typed location is, and
    /// is converted there when the tuple is built. When every one is, the
    /// literal is recorded at `expected`, which is the layout lowering builds
    /// it at. A tuple *value* read from elsewhere is not converted, so it has
    /// to agree with the declared tuple exactly.
    fn tuple_literal_fits(
        &mut self,
        expected: &Type,
        declared: &[TypeArgument],
        values: &[Expression],
        expr: &Expression,
        context: &mut Context,
    ) -> bool {
        if declared.len() != values.len() {
            return false;
        }
        for (value, declared_element) in values.iter().zip(declared) {
            let Ok(element) = self.extract_type_from_argument(declared_element) else {
                return false;
            };
            let Some(value_type) = self.get_type(value.id).cloned() else {
                return false;
            };
            if !self.accepts_value_at(&element, &value_type, Some(value), context) {
                return false;
            }
        }
        self.type_table.types.insert(expr.id, expected.clone());
        true
    }

    /// Settles each element of the literal `expr` — a list, array or set
    /// literal handed to a collection constructor — at `element`, the
    /// element type the constructor was written with, and records the
    /// literal at that element type; or the first element that may not be
    /// built there, settling nothing after it. Anything that is no such
    /// literal is left as it is.
    pub(crate) fn settle_literal_elements<'e>(
        &mut self,
        expr: &'e Expression,
        element: &Type,
        context: &mut Context,
    ) -> Result<(), &'e Expression> {
        let (ExpressionKind::List(elements)
        | ExpressionKind::Array(elements, _)
        | ExpressionKind::Set(elements)) = &expr.node
        else {
            return Ok(());
        };
        for value in elements {
            if !self.literal_element_fits(element, value, context) {
                return Err(value);
            }
        }
        let Some(TypeKind::Custom(name, Some(arguments))) =
            self.get_type(expr.id).map(|recorded| recorded.kind.clone())
        else {
            return Ok(());
        };
        let mut arguments = arguments;
        if let Some(first) = arguments.first_mut() {
            *first = self.create_type_argument(element.clone());
            // Every element was accepted at `element`, so the literal is
            // built at it, a scalar argument it took from its literals
            // included, not only an argument it left open.
            let settled = make_type(TypeKind::Custom(name, Some(arguments)));
            self.type_table.types.insert(expr.id, settled);
        }
        Ok(())
    }

    /// Whether `value`, one element of a literal being built where `element`
    /// is the declared element type, may be stored there.
    ///
    /// Only an element that builds its own value where it is written takes
    /// the declared type the way a typed location does; a value read from
    /// elsewhere (a binding, a field, a call's fixed result) is already laid
    /// out at its own type, so it is stored as it is or wrapped as `Some`,
    /// never converted otherwise (see [`Self::element_holder_of`]).
    fn literal_element_fits(
        &mut self,
        element: &Type,
        value: &Expression,
        context: &mut Context,
    ) -> bool {
        let Some(value_type) = self.get_type(value.id).cloned() else {
            return false;
        };
        if self.builds_in_place(value, context) {
            return self.accepts_value_at(element, &value_type, Some(value), context);
        }
        let Some(holder) = self
            .element_holder_of(element, &value_type, context)
            .cloned()
        else {
            return false;
        };
        self.settle_value_at(value, &holder, context);
        true
    }

    /// The layer of `element`, a literal's element type, that holds a value
    /// of `value_type` read from elsewhere as it is: `element` itself where
    /// the two agree exactly (or the value is an instance of a class
    /// `element` names as its base, both one pointer), else, where `element`
    /// is an optional, the layer its payload holds it at, the value stored
    /// wrapped in `Some` once per layer taken off, as it would be stored in
    /// a typed place. `None` where no layer holds it: an `int` is never laid
    /// out as an `i8`, nor a `List<i8>` as a `List<int>`.
    pub(super) fn element_holder_of<'t>(
        &self,
        element: &'t Type,
        value_type: &Type,
        context: &Context,
    ) -> Option<&'t Type> {
        let mut holder = element;
        loop {
            if self.type_arguments_agree(holder, value_type, context)
                || self.is_base_class_instance(holder, value_type, context)
            {
                return Some(holder);
            }
            let TypeKind::Option(payload) = &holder.kind else {
                return None;
            };
            holder = payload;
        }
    }

    /// Whether `value` builds its value where it is written, at whatever type
    /// the location declares: a literal (negated or not), a collection,
    /// tuple or enum literal made of such, a variant constructor, or a
    /// generic call whose parameters the location still binds.
    pub(super) fn builds_in_place(&self, value: &Expression, context: &Context) -> bool {
        match &value.node {
            ExpressionKind::Literal(..)
            | ExpressionKind::List(..)
            | ExpressionKind::Array(..)
            | ExpressionKind::Set(..)
            | ExpressionKind::Map(..)
            | ExpressionKind::EnumValue(..) => true,
            ExpressionKind::Unary(_, operand) => {
                matches!(operand.node, ExpressionKind::Literal(..))
            }
            ExpressionKind::Tuple(elements) => elements
                .iter()
                .all(|element| self.builds_in_place(element, context)),
            ExpressionKind::Call(callee, _) => {
                self.open_generic_calls.contains(value.id)
                    || self.constructs_a_variant(callee, context)
            }
            ExpressionKind::Identifier(..)
            | ExpressionKind::Member(..)
            | ExpressionKind::Index(..)
            | ExpressionKind::Binary(..)
            | ExpressionKind::Logical(..)
            | ExpressionKind::Assignment(..)
            | ExpressionKind::Range(..)
            | ExpressionKind::Guard(..)
            | ExpressionKind::Conditional(..)
            | ExpressionKind::Match(..)
            | ExpressionKind::Block(..)
            | ExpressionKind::Type(..)
            | ExpressionKind::GenericType(..)
            | ExpressionKind::ImportPath(..)
            | ExpressionKind::TypeDeclaration(..)
            | ExpressionKind::StructMember(..)
            | ExpressionKind::Lambda(..)
            | ExpressionKind::FormattedString(..)
            | ExpressionKind::NamedArgument(..)
            | ExpressionKind::Super
            | ExpressionKind::Cast(..) => false,
        }
    }

    /// Whether `value` is an instance of a class `element` names a base
    /// class of, at the arguments `element` spells.
    fn is_base_class_instance(&self, element: &Type, value: &Type, context: &Context) -> bool {
        let is_class = |ty: &Type| {
            matches!(&ty.kind, TypeKind::Custom(name, _) if matches!(
                context
                    .resolve_type_definition(name)
                    .or_else(|| self.type_definitions().get(name.as_str())),
                Some(crate::type_checker::context::TypeDefinition::Class(_))
            ))
        };
        is_class(element) && is_class(value) && self.are_compatible(element, value, context)
    }

    /// Record `expr`, and every branch or literal element it is made of, at
    /// `expected` wherever it left open an argument `expected` binds.
    ///
    /// Only an expression that builds its value — a variant constructor, a
    /// literal, a built-in collection built from one, a generic call whose
    /// parameters are still open — is recorded again: its value is laid out
    /// at the recorded type. One that reads a value built elsewhere (a
    /// binding, a field, another call's result) keeps its type, which is the
    /// layout that value already has.
    fn settle_at_expected<'e>(
        &mut self,
        expr: &'e Expression,
        expected: &Type,
        context: &Context,
        built_elsewhere: &mut Vec<(&'e Expression, Type)>,
    ) {
        // A branching expression converts nothing itself: each branch it
        // yields is settled below, and records the conversion at its own span.
        let yields_a_branch = matches!(
            expr.node,
            ExpressionKind::Conditional(..) | ExpressionKind::Match(..) | ExpressionKind::Block(..)
        );
        if let Some(actual) = self.get_type(expr.id).cloned().filter(|_| !yields_a_branch) {
            self.record_trait_conversion(expected, &actual, expr.span, context);
        }
        // A value stored where an optional is declared is wrapped on the way
        // (`let o E<String, i128>? = E.L(s)`): it is built at the payload type.
        if let TypeKind::Option(inner) = &expected.kind {
            let is_wrapped = self
                .get_type(expr.id)
                .is_some_and(|actual| !matches!(actual.kind, TypeKind::Option(_)));
            if is_wrapped {
                return self.settle_at_expected(expr, inner, context, built_elsewhere);
            }
        }
        match &expr.node {
            ExpressionKind::Tuple(..)
            | ExpressionKind::List(..)
            | ExpressionKind::Array(..)
            | ExpressionKind::Set(..) => {
                self.settle_elements_at_expected(expr, expected, context, built_elsewhere)
            }
            ExpressionKind::Conditional(..)
            | ExpressionKind::Match(..)
            | ExpressionKind::Block(..) => {
                self.settle_branches_at_expected(expr, expected, context, built_elsewhere)
            }
            ExpressionKind::Map(entries) => {
                self.settle_entries_at_expected(expr, entries, expected, context, built_elsewhere)
            }
            ExpressionKind::EnumValue(..) => {
                self.record_joined_type(expr, expected, context);
            }
            ExpressionKind::Call(..) => {
                self.settle_call_at_expected(expr, expected, context, built_elsewhere)
            }
            ExpressionKind::Member(..) if self.is_payload_less_variant(expr, expected, context) => {
                self.record_settled_type(expr, expected.clone(), context);
            }
            // A `None` is built at the optional it is stored as, when that
            // type is one this scope can spell: a parameter type read from a
            // callee's declaration (an inherited field's `U?`) is not.
            ExpressionKind::Literal(Literal::None)
                if self.names_only_types_in_scope(expected, context) =>
            {
                self.decide_open_nones(expr, expected)
            }
            ExpressionKind::Identifier(..)
            | ExpressionKind::Member(..)
            | ExpressionKind::Index(..) => {
                self.note_built_elsewhere(expr, expected, context, built_elsewhere)
            }
            ExpressionKind::Literal(..) | ExpressionKind::Unary(..) => {
                self.settle_number_at_expected(expr, expected, context)
            }
            ExpressionKind::Type(..)
            | ExpressionKind::GenericType(..)
            | ExpressionKind::Binary(..)
            | ExpressionKind::Logical(..)
            | ExpressionKind::Assignment(..)
            | ExpressionKind::Range(..)
            | ExpressionKind::Guard(..)
            | ExpressionKind::ImportPath(..)
            | ExpressionKind::TypeDeclaration(..)
            | ExpressionKind::StructMember(..)
            | ExpressionKind::Lambda(..)
            | ExpressionKind::FormattedString(..)
            | ExpressionKind::NamedArgument(..)
            | ExpressionKind::Super
            | ExpressionKind::Cast(..) => {}
        }
    }

    /// [`Self::settle_at_expected`] for `expr` when it is a number written
    /// in the source: it is written at the width `expected` gives it, as it
    /// is wherever it is stored, so `Some(<i128 min>)` where an `i128?` is
    /// declared holds the number whole, and its range is judged at `i128`.
    /// Anything else of its kind reads a value already built, and is left as
    /// it is.
    fn settle_number_at_expected(&mut self, expr: &Expression, expected: &Type, context: &Context) {
        let Some(own) = self.get_type(expr.id).cloned() else {
            return;
        };
        if self.written_number_takes_width(expr, &own, expected, context) {
            self.record_literal_at_width(expr, &own, expected, context);
        }
    }

    /// [`Self::settle_at_expected`] for the tuple or collection literal
    /// `expr`: each element is settled at the element type `expected` gives
    /// it.
    fn settle_elements_at_expected<'e>(
        &mut self,
        expr: &'e Expression,
        expected: &Type,
        context: &Context,
        built_elsewhere: &mut Vec<(&'e Expression, Type)>,
    ) {
        self.record_joined_type(expr, expected, context);
        if let ExpressionKind::Tuple(elements) = &expr.node {
            let TypeKind::Tuple(element_types) = &expected.kind else {
                return;
            };
            for (value, element_type) in elements.iter().zip(element_types) {
                if let Ok(element_type) = self.extract_type_from_argument(element_type) {
                    self.settle_at_expected(value, &element_type, context, built_elsewhere);
                }
            }
            return;
        }
        let (ExpressionKind::List(elements)
        | ExpressionKind::Array(elements, _)
        | ExpressionKind::Set(elements)) = &expr.node
        else {
            return;
        };
        let Some(element) = self.literal_element_type(expected) else {
            return;
        };
        for value in elements {
            self.settle_at_expected(value, &element, context, built_elsewhere);
        }
    }

    /// [`Self::settle_at_expected`] for the map literal `expr`: each key and
    /// each value of `entries` is settled at the type `expected` gives it.
    fn settle_entries_at_expected<'e>(
        &mut self,
        expr: &Expression,
        entries: &'e [(Expression, Expression)],
        expected: &Type,
        context: &Context,
        built_elsewhere: &mut Vec<(&'e Expression, Type)>,
    ) {
        self.record_joined_type(expr, expected, context);
        let Some((key_type, value_type)) = self.map_entry_types(expected) else {
            return;
        };
        for (key, value) in entries {
            self.settle_at_expected(key, &key_type, context, built_elsewhere);
            self.settle_at_expected(value, &value_type, context, built_elsewhere);
        }
    }

    /// [`Self::settle_at_expected`] for the conditional, match or block
    /// `expr`: each branch it can yield is settled at `expected`.
    fn settle_branches_at_expected<'e>(
        &mut self,
        expr: &'e Expression,
        expected: &Type,
        context: &Context,
        built_elsewhere: &mut Vec<(&'e Expression, Type)>,
    ) {
        self.record_joined_type(expr, expected, context);
        if let ExpressionKind::Conditional(then_expr, _, else_expr, _) = &expr.node {
            self.settle_at_expected(then_expr, expected, context, built_elsewhere);
            if let Some(else_expr) = else_expr {
                self.settle_at_expected(else_expr, expected, context, built_elsewhere);
            }
        } else if let ExpressionKind::Match(_, branches) = &expr.node {
            for branch in branches {
                for value in super::types::yielded_expressions(&branch.body) {
                    self.settle_at_expected(value, expected, context, built_elsewhere);
                }
            }
        } else if let ExpressionKind::Block(_, value) = &expr.node {
            self.settle_at_expected(value, expected, context, built_elsewhere);
        }
    }

    /// [`Self::settle_at_expected`] for the call `expr`.
    ///
    /// A built-in collection constructed from a literal (`List([..])`) holds
    /// the literal's elements at its own element type; a variant constructor
    /// and the built-in optional constructor build their payload at the
    /// expected payload; a generic call left open takes its unbound
    /// parameters from `expected`. Any other call reads a value already built.
    fn settle_call_at_expected<'e>(
        &mut self,
        expr: &'e Expression,
        expected: &Type,
        context: &Context,
        built_elsewhere: &mut Vec<(&'e Expression, Type)>,
    ) {
        let ExpressionKind::Call(callee, args) = &expr.node else {
            return;
        };
        if self.names_a_collection(callee, expected) {
            self.record_joined_type(expr, expected, context);
            for arg in args {
                let arg_expected = self.source_collection_at(arg, expected);
                let arg_expected = arg_expected.as_ref().unwrap_or(expected);
                self.settle_at_expected(arg, arg_expected, context, built_elsewhere);
            }
        } else if self.is_variant_constructor(callee, context) {
            self.record_joined_type(expr, expected, context);
            let payloads = self.variant_payloads_at(callee, expected, context);
            for (arg, payload) in args.iter().zip(payloads.unwrap_or_default()) {
                self.settle_at_expected(arg, &payload, context, built_elsewhere);
            }
        } else if self.builds_an_optional(expr, callee) {
            self.record_joined_type(expr, expected, context);
            self.record_widened_optional(expr, expected);
            if let (TypeKind::Option(inner), [arg]) = (&expected.kind, args.as_slice()) {
                self.settle_at_expected(arg, inner, context, built_elsewhere);
            }
        } else if self.open_generic_calls.contains(expr.id) {
            self.bind_open_call_from_expected(expr.id, expected, context);
        } else if self.names_a_bare_variant(callee) {
            self.record_joined_type(expr, expected, context);
        } else {
            // TODO: a generic call whose parameter was bound to an argument
            // leaving its own arguments open (`id({})`, `id(Result.Ok(5))`)
            // lands here and is refused at a declared type. Binding the
            // parameter from `expected` and settling the argument at it would
            // accept the call.
            self.note_built_elsewhere(expr, expected, context, built_elsewhere);
        }
    }

    /// The type the collection `source` a constructor of `collection` is
    /// built from holds once its elements are settled at `collection`'s
    /// element type: `[make()]` handed to a `List<Box<String>>` is an
    /// `Array<Box<String>, 1>`. `None` when `source` is not a collection, or
    /// `collection` names no element type.
    fn source_collection_at(&self, source: &Expression, collection: &Type) -> Option<Type> {
        let element = self.literal_element_type(collection)?;
        let recorded = self.get_type(source.id)?;
        let TypeKind::Custom(name, Some(args)) = &recorded.kind else {
            return None;
        };
        BuiltinCollectionKind::from_name(name)?;
        let (first, rest) = args.split_first()?;
        let held = self.extract_type_from_argument(first).ok()?;
        let filled = fill_open_arguments(&held, &element);
        let mut settled_args = vec![self.create_type_argument(filled)];
        settled_args.extend(rest.iter().cloned());
        Some(Type::new(
            TypeKind::Custom(name.clone(), Some(settled_args)),
            recorded.span,
        ))
    }

    /// Note `expr`, which reads a value already built at its own type, when
    /// that type leaves open an argument `expected` binds: the value cannot
    /// be widened now, so the read is reported.
    fn note_built_elsewhere<'e>(
        &self,
        expr: &'e Expression,
        expected: &Type,
        context: &Context,
        built_elsewhere: &mut Vec<(&'e Expression, Type)>,
    ) {
        let Some(actual) = self.get_type(expr.id).cloned() else {
            return;
        };
        if OpenSlots::of(&actual, context).is_named_by(expected, context) {
            built_elsewhere.push((expr, actual));
        }
    }

    /// Whether `call` is the built-in variant constructor that builds an
    /// optional, read from the callee fact the checker recorded — a user
    /// binding of the same name records no such fact.
    /// Record `Some(value)` at `expected` when both are optionals of numbers
    /// of different widths (`Some(b)` with `b i8` where `i64?` is declared).
    /// The optional is then built at the declared payload type, which is what
    /// lowering widens the value to; left at its own, the box would hold the
    /// narrow payload and be read back at the wider width.
    fn record_widened_optional(&mut self, expr: &Expression, expected: &Type) {
        let TypeKind::Option(declared) = &expected.kind else {
            return;
        };
        let Some(TypeKind::Option(built)) = self.get_type(expr.id).map(|ty| &ty.kind) else {
            return;
        };
        let widens = declared.kind != built.kind
            && self.is_numeric_type(&declared.kind)
            && self.is_numeric_type(&built.kind);
        if widens {
            self.type_table.types.insert(expr.id, expected.clone());
        }
    }

    /// Whether `expr` is a variant of a generic enum carrying no payload
    /// (`Holder.Nothing`), which leaves every argument open, written where
    /// `expected` names an instantiation of that enum. Nothing in the variant
    /// says what its arguments are, so the location's are its own.
    fn is_payload_less_variant(
        &self,
        expr: &Expression,
        expected: &Type,
        context: &Context,
    ) -> bool {
        if !self.is_variant_constructor(expr, context) {
            return false;
        }
        let Some(TypeKind::Custom(built, _)) = self.get_type(expr.id).map(|ty| &ty.kind) else {
            return false;
        };
        matches!(&expected.kind, TypeKind::Custom(name, Some(_)) if name == built)
    }

    /// Whether `callee` is a variant constructor written bare (`Ok`, `Err`),
    /// whose call is built at the type the location it is stored at names,
    /// as the qualified `Result.Ok(..)` is.
    fn names_a_bare_variant(&self, callee: &Expression) -> bool {
        matches!(callee.node, ExpressionKind::Identifier(..))
            && matches!(
                self.fn_analysis.callee_kinds.get(&callee.id),
                Some(crate::type_checker::CalleeKind::VariantConstructor)
            )
    }

    fn builds_an_optional(&self, call: &Expression, callee: &Expression) -> bool {
        matches!(
            self.fn_analysis.callee_kinds.get(&callee.id),
            Some(crate::type_checker::CalleeKind::VariantConstructor)
        ) && self
            .get_type(call.id)
            .is_some_and(|ty| matches!(ty.kind, TypeKind::Option(_)))
    }

    /// Whether `callee` names a variant of an enum (`E.L`), whose call builds
    /// the enum value at the type recorded for the call.
    pub(crate) fn is_variant_constructor(&self, callee: &Expression, context: &Context) -> bool {
        let ExpressionKind::Member(owner, _) = &callee.node else {
            return false;
        };
        let ExpressionKind::Identifier(name, _) = &owner.node else {
            return false;
        };
        matches!(
            context
                .resolve_type_definition(name)
                .or_else(|| self.type_definitions().get(name)),
            Some(crate::type_checker::context::TypeDefinition::Enum(_))
        )
    }

    /// Whether `callee` constructs the built-in collection `collection` is an
    /// instance of — the constructor that takes its elements as a literal.
    fn names_a_collection(&self, callee: &Expression, collection: &Type) -> bool {
        let (ExpressionKind::Identifier(called, _), TypeKind::Custom(name, _)) =
            (&callee.node, &collection.kind)
        else {
            return false;
        };
        called == name && BuiltinCollectionKind::from_name(name).is_some()
    }

    /// The element type a list, array or set literal of type `collection`
    /// holds, or `None` when `collection` is not one.
    fn literal_element_type(&self, collection: &Type) -> Option<Type> {
        let TypeKind::Custom(name, Some(args)) = &collection.kind else {
            return None;
        };
        BuiltinCollectionKind::from_name(name)?;
        self.extract_type_from_argument(args.first()?).ok()
    }

    /// Record `joined` as the type of `expr` — one branch of a conditional or
    /// match, or one element of a literal — when it left open an argument a
    /// sibling bound.
    ///
    /// The value is built at the type recorded for it, and the expression
    /// holding it reads it at the joined type: an `E.L(s)` built as an
    /// `E<String, B>` beside an `E<String, i128>` has to be laid out at the
    /// wider payload slots too, or a read through the joined type lands at the
    /// wrong offset.
    pub(crate) fn record_joined_type(
        &mut self,
        expr: &Expression,
        joined: &Type,
        context: &Context,
    ) {
        let Some(recorded) = self.get_type(expr.id) else {
            return;
        };
        let refined = fill_open_arguments(recorded, joined);
        if refined != *recorded {
            self.record_settled_type(expr, refined, context);
        }
    }

    /// Record `settled` as the type of `expr`, whose own type left an
    /// argument open that the location it is stored at names. A class
    /// instance only the settled type spells (the `Array<Slot<T>, 1>` of
    /// `List([Slot.Empty])` in a body declaring `T`) is one the body holds
    /// from here on.
    fn record_settled_type(&mut self, expr: &Expression, settled: Type, context: &Context) {
        self.record_classes_held_in_body(&settled, expr.span, context);
        self.type_table.types.insert(expr.id, settled);
    }

    /// Infers the type of an array literal expression (`[1, 2, 3]`).
    ///
    /// All elements must have the same type. Returns `Array(element_type, size)`.
    pub(crate) fn infer_array(
        &mut self,
        elements: &[Expression],
        size: &Expression,
        declared: Option<&Type>,
        context: &mut Context,
    ) -> Type {
        // The parser writes a literal's size as the count of its elements.
        let size = written_argument(size.clone())
            .unwrap_or_else(|_| value_argument(elements.len() as i128));
        if elements.is_empty() {
            let element = self.create_type_argument(type_open_argument("T"));
            return make_type(TypeKind::Custom(
                BuiltinCollectionKind::Array.name().to_string(),
                Some(vec![element, size]),
            ));
        }

        let elements_ref: Vec<&Expression> = elements.iter().collect();
        let declared_element = declared.and_then(|declared| self.sequence_element_type(declared));
        let Some(element_type) = self.join_literal_elements(
            &elements_ref,
            declared_element.as_ref(),
            "Array elements must have the same type",
            context,
        ) else {
            return make_type(TypeKind::Error);
        };

        let array = make_type(TypeKind::Custom(
            BuiltinCollectionKind::Array.name().to_string(),
            Some(vec![self.create_type_argument(element_type), size]),
        ));
        self.record_elements_cloned(&array, elements[0].span, context);
        array
    }

    /// Infers the type of a map literal (`{"a": 1}`).
    ///
    /// An empty one names neither its key nor its value, so it leaves both
    /// open, as an empty array leaves its element: the location it is stored
    /// at chooses them, and with them the width of the slots the map is built
    /// with and how it matches and releases an entry.
    pub(crate) fn infer_map(
        &mut self,
        entries: &[(Expression, Expression)],
        declared: Option<&Type>,
        context: &mut Context,
    ) -> Type {
        if entries.is_empty() {
            return type_map(type_open_argument("K"), type_open_argument("V"));
        }

        let first_key = &entries[0].0;
        let keys: Vec<&Expression> = entries.iter().map(|(key, _)| key).collect();
        let values: Vec<&Expression> = entries.iter().map(|(_, value)| value).collect();
        let (declared_key, declared_value) = declared
            .and_then(|declared| self.map_entry_types(declared))
            .unzip();
        let key_type = self.join_literal_elements(
            &keys,
            declared_key.as_ref(),
            "Map keys must have the same type",
            context,
        );
        let val_type = self.join_literal_elements(
            &values,
            declared_value.as_ref(),
            "Map values must have the same type",
            context,
        );
        let (Some(key_type), Some(val_type)) = (key_type, val_type) else {
            return make_type(TypeKind::Error);
        };
        self.record_element_matching(&key_type, first_key.span, context);

        let map = make_type(TypeKind::Custom(
            BuiltinCollectionKind::Map.name().to_string(),
            Some(vec![
                self.create_type_argument(key_type),
                self.create_type_argument(val_type),
            ]),
        ));
        self.record_elements_cloned(&map, first_key.span, context);
        map
    }

    pub(crate) fn infer_set(
        &mut self,
        elements: &[Expression],
        declared: Option<&Type>,
        context: &mut Context,
    ) -> Type {
        if elements.is_empty() {
            return type_set(type_open_argument("T"));
        }

        let elements_ref: Vec<&Expression> = elements.iter().collect();
        let declared_element = declared.and_then(|declared| self.sequence_element_type(declared));
        let Some(first_type) = self.join_literal_elements(
            &elements_ref,
            declared_element.as_ref(),
            "Set elements must have the same type",
            context,
        ) else {
            return make_type(TypeKind::Error);
        };

        // The elements join at an optional when any one is (`{7, Some(2)}`);
        // the refusal points at that one.
        let optional_element = (elements.iter())
            .find(|element| {
                (self.get_type(element.id)).is_some_and(|ty| matches!(ty.kind, TypeKind::Option(_)))
            })
            .unwrap_or(&elements[0]);
        self.refuse_optional_member(MatchedBy::SetElement, &first_type, optional_element.span);

        self.record_element_matching(&first_type, elements[0].span, context);

        let set = make_type(TypeKind::Custom(
            BuiltinCollectionKind::Set.name().to_string(),
            Some(vec![self.create_type_argument(first_type)]),
        ));
        self.record_elements_cloned(&set, elements[0].span, context);
        set
    }

    /// The type every element of one literal (a list, array or set's
    /// elements, or a map's keys or its values) is built at, where `declared`
    /// is the element type the literal is declared to hold: that optional
    /// when the elements are bare values and optionals of its payload (see
    /// [`Self::lift_to_declared_optional`]), else the first element's type,
    /// with each argument and each bare `None` it leaves open filled from a
    /// later element, and every element recorded at it. Each element is
    /// itself built at `declared`. Elements that agree on no type among
    /// themselves are held at `declared` where it holds each of them (two
    /// subclasses where their base is declared), else at their position-wise
    /// join where nothing is declared. `None` once an element is refused,
    /// with `mismatch`, as a type the first is not.
    ///
    /// Typed from its first element alone, a literal mixing `E.L(s)` (an
    /// `E<String, B>`) with an `E<String, i128>` would lay the second out at
    /// the first's widths.
    fn join_literal_elements(
        &mut self,
        elements: &[&Expression],
        declared: Option<&Type>,
        mismatch: &str,
        context: &mut Context,
    ) -> Option<Type> {
        let mut types: Vec<Type> = elements
            .iter()
            .map(|element| self.infer_declared_part(element, declared, context))
            .collect();
        if let Some(declared) = declared {
            self.settle_literal_widths(elements, &mut types, declared, context);
            if let Some(lifted) =
                self.lift_to_declared_optional(elements, &types, declared, context)
            {
                return Some(lifted);
            }
        }
        match self.join_element_types(elements, &types, declared, context) {
            Ok(joined) => {
                self.record_joined_values(elements, &joined, context);
                Some(joined)
            }
            Err(mismatches) => {
                let parts: Vec<JoinedPart<'_>> = (elements.iter().zip(&types))
                    .map(|(element, ty)| (Some(*element), ty))
                    .collect();
                let held = match declared {
                    Some(declared) => {
                        (self.hold_parts_at(&parts, declared, context)).then(|| declared.clone())
                    }
                    None => self.hold_at_position_join(&parts, context),
                };
                if let Some(joined) = held {
                    self.record_joined_values(elements, &joined, context);
                    return Some(joined);
                }
                let refused = Refusal {
                    elements,
                    types: &types,
                    mismatch,
                };
                self.refuse_literal_elements(&refused, declared, mismatches, context);
                None
            }
        }
    }

    /// Record each number written in the source among `parts`, typed `types`,
    /// at the width of `declared`, the non-optional type declared for each, as
    /// a literal is wherever it is stored, so the parts are joined at the
    /// width the source declared: `[1]` where `[i8; 1]` is declared is an
    /// `Array<i8, 1>` beside its siblings, not an `Array<int, 1>`. An optional `declared` is
    /// [`Self::lift_to_declared_optional`]'s.
    fn settle_literal_widths(
        &mut self,
        parts: &[&Expression],
        types: &mut [Type],
        declared: &Type,
        context: &Context,
    ) {
        if matches!(declared.kind, TypeKind::Option(_)) {
            return;
        }
        for (part, ty) in parts.iter().zip(types.iter_mut()) {
            if self.written_number_takes_width(part, ty, declared, context) {
                self.record_literal_at_width(part, ty, declared, context);
                if let Some(settled) = self.get_type(part.id) {
                    *ty = settled.clone();
                }
            }
        }
    }

    /// Refuses the elements of one literal its join refused, `mismatches`.
    /// Where a type was declared for them, the first element it cannot hold
    /// is refused against that declaration, and the repair is to the element,
    /// never a declaration of the type it happens to have. Otherwise each is
    /// refused as a type the first is not.
    fn refuse_literal_elements(
        &mut self,
        refused: &Refusal<'_>,
        declared: Option<&Type>,
        mismatches: Vec<ElementMismatch>,
        context: &Context,
    ) {
        if let Some(declared) = declared {
            if self.refuse_part_against_declaration(refused, declared, context) {
                return;
            }
        }
        for mismatch in mismatches {
            let element = refused.elements[mismatch.position];
            self.report_type_mismatch(
                DiagnosticCode::TypCollectionElementType,
                format!(
                    "{}: the first is `{}`, but this one is `{}`",
                    refused.mismatch,
                    value_spelling(&mismatch.reference),
                    value_spelling(&mismatch.found)
                ),
                element.span,
                TypeSides::of(&mismatch.reference, &mismatch.found),
                self.literal_element_help(
                    &mismatch.reference,
                    &mismatch.found,
                    mismatch.nones_settle,
                ),
            );
        }
    }

    /// Refuses the first of the refused parts that `declared` cannot hold
    /// (see [`Self::part_fits_declared`]), naming the declaration. Whether
    /// one was refused.
    fn refuse_part_against_declaration(
        &mut self,
        refused: &Refusal<'_>,
        declared: &Type,
        context: &Context,
    ) -> bool {
        let Some((part, ty)) = (refused.elements.iter().zip(refused.types))
            .find(|(part, ty)| !self.part_fits_declared(part, ty, declared, context))
        else {
            return false;
        };
        self.report_type_mismatch(
            DiagnosticCode::TypCollectionElementType,
            format!(
                "{}: they are declared `{}`, but this one is `{}`",
                refused.mismatch,
                value_spelling(declared),
                value_spelling(ty)
            ),
            part.span,
            TypeSides::of(declared, ty),
            self.declared_element_help(declared, ty),
        );
        true
    }

    /// The type the elements of one literal, typed `types`, are built at, or
    /// each element that is a type the first is not.
    ///
    /// A bare `None` an element builds in place, itself or nested in an inner
    /// literal (`[[None], [Some(1)]]`), is open: the first sibling naming an
    /// optional at its position decides it, before or after it. A `None` held
    /// by a value built elsewhere (`let a = [None]`) was laid out as a `void?`
    /// already, so its type is compared as it is.
    ///
    /// Where no type is `declared` and the first element's type does not
    /// hold the others, the first type among them that does is the type they
    /// are joined at: `[7, Some(2)]` holds `int?` as `[Some(2), 7]` does, and
    /// `[b, a]` holds the base class `A` as `[a, b]` does.
    /// Where none does, the caller tries their position-wise join (see
    /// [`Self::hold_at_position_join`]) before refusing each element as a
    /// type the first is not.
    fn join_element_types(
        &self,
        elements: &[&Expression],
        types: &[Type],
        declared: Option<&Type>,
        context: &Context,
    ) -> Result<Type, Vec<ElementMismatch>> {
        if types.is_empty() {
            return Err(Vec::new());
        }
        let from_first = self.join_elements_at(0, elements, types, context);
        if from_first.is_ok() || declared.is_some() {
            return from_first;
        }
        (holder_candidates(types).into_iter())
            .filter(|holder| *holder != 0)
            .map(|holder| self.join_elements_at(holder, elements, types, context))
            .find(Result::is_ok)
            .unwrap_or(from_first)
    }

    /// The elements, typed `types`, joined at the type of the one at
    /// `holder`, or each element that is a type it is not.
    fn join_elements_at(
        &self,
        holder: usize,
        elements: &[&Expression],
        types: &[Type],
        context: &Context,
    ) -> Result<Type, Vec<ElementMismatch>> {
        let holder_type = &types[holder];
        let holder_settles = self.settles_its_nones(elements[holder]);
        let reference = if holder_settles {
            (types.iter().enumerate())
                .filter(|(position, _)| *position != holder)
                .fold(holder_type.clone(), |decided, (_, ty)| {
                    fill_open_nones(&decided, ty)
                })
        } else {
            holder_type.clone()
        };
        let mut joined = reference.clone();
        let mut mismatches = Vec::new();
        let others =
            (elements.iter().zip(types).enumerate()).filter(|(position, _)| *position != holder);
        for (position, (element, next_type)) in others {
            let next_settles = self.settles_its_nones(element);
            let compared = if next_settles {
                fill_open_nones(next_type, &reference)
            } else {
                next_type.clone()
            };
            if !self.are_compatible(&reference, &compared, context) {
                mismatches.push(ElementMismatch {
                    position,
                    reference: reference.clone(),
                    found: next_type.clone(),
                    nones_settle: (holder_settles || !holds_bare_none(holder_type))
                        && (next_settles || !holds_bare_none(next_type)),
                });
            }
            joined = fill_open_arguments(&joined, &compared);
        }
        if mismatches.is_empty() {
            Ok(joined)
        } else {
            Err(mismatches)
        }
    }

    /// Records each of `values` — the elements of one literal, or the values
    /// the branches of one `if` or `match` yield — at the `joined` type they
    /// agree on. A bare `None` one builds in place is built at the optional
    /// its siblings decide, as one a declared element type lifts is: typed
    /// alone, it would be laid out and released as a `void?`.
    pub(crate) fn record_joined_values(
        &mut self,
        values: &[&Expression],
        joined: &Type,
        context: &Context,
    ) {
        for element in values {
            self.join_named_slots(element, joined, context);
            self.record_joined_type(element, joined, context);
            if self.settles_its_nones(element) {
                self.decide_open_nones(element, joined);
            }
        }
    }

    /// Settles `value`, which reads a binding, at the type its siblings and
    /// it `joined` at, where that names a slot the binding left open: the
    /// value was laid out without it, so the binding is refined to hold it.
    fn join_named_slots(&mut self, value: &Expression, joined: &Type, context: &Context) {
        let reads_a_place = matches!(
            value.node,
            ExpressionKind::Identifier(..) | ExpressionKind::Member(..) | ExpressionKind::Index(..)
        ) && !self.is_variant_constructor(value, context);
        let names_a_slot = reads_a_place
            && (self.get_type(value.id))
                .is_some_and(|own| OpenSlots::of(own, context).is_named_by(joined, context));
        if names_a_slot {
            self.settle_value_at(value, joined, context);
        }
    }

    /// Whether every bare `None` the type of `expr` holds is one `expr`
    /// builds in place, so the optional a sibling names may decide it: a
    /// `None` itself (or a value typed as one, as a bare `None` is), or a
    /// collection or tuple literal, or a `Some(..)`, each of whose values
    /// either settles its own or holds none.
    fn settles_its_nones(&self, expr: &Expression) -> bool {
        if matches!(expr.node, ExpressionKind::Literal(Literal::None))
            || self.get_type(expr.id).is_some_and(is_bare_none)
        {
            return true;
        }
        let parts: Vec<&Expression> = match (&expr.node, literal_values(expr)) {
            (ExpressionKind::Tuple(values), _) => values.iter().collect(),
            (ExpressionKind::Call(callee, args), _) if self.builds_an_optional(expr, callee) => {
                args.iter().collect()
            }
            (_, Some((_, values))) => values.into_iter().map(|(value, _)| value).collect(),
            (_, None) => return false,
        };
        parts.into_iter().all(|part| {
            self.settles_its_nones(part) || !self.get_type(part.id).is_some_and(holds_bare_none)
        })
    }

    /// Record `expr`, whose bare `None`s it builds in place, at `decided`
    /// wherever `decided` names the optional one of them stands for — `expr`
    /// itself and each value of the collection or tuple literals and the
    /// `Some(..)`s it is made of, down to the `None`s.
    fn decide_open_nones(&mut self, expr: &Expression, decided: &Type) {
        let Some(recorded) = self.get_type(expr.id) else {
            return;
        };
        let filled = fill_open_nones(recorded, decided);
        if filled != *recorded {
            self.type_table.types.insert(expr.id, filled.clone());
        }
        if let (ExpressionKind::Call(callee, args), TypeKind::Option(payload)) =
            (&expr.node, &filled.kind)
        {
            if let ([value], true) = (args.as_slice(), self.builds_an_optional(expr, callee)) {
                self.decide_open_nones(value, payload);
            }
            return;
        }
        let mut held: Vec<(&Expression, &TypeArgument)> = Vec::new();
        if let (ExpressionKind::Tuple(values), TypeKind::Tuple(parts)) = (&expr.node, &filled.kind)
        {
            held.extend(values.iter().zip(parts));
        } else if let (Some((_, values)), TypeKind::Custom(_, Some(arguments))) =
            (literal_values(expr), &filled.kind)
        {
            held.extend(
                (values.into_iter())
                    .filter_map(|(value, position)| Some((value, arguments.get(position)?))),
            );
        }
        for (value, argument) in held {
            if let Ok(held_type) = self.extract_type_from_argument(argument) {
                self.decide_open_nones(value, &held_type);
            }
        }
    }

    /// Infer `part`, one element, key, value or tuple position of a literal,
    /// where `declared` is the type declared for it.
    fn infer_declared_part(
        &mut self,
        part: &Expression,
        declared: Option<&Type>,
        context: &mut Context,
    ) -> Type {
        self.infer_expression_at(part, declared.cloned(), context)
    }

    /// The optional `declared` names, when the parts of one literal (a list,
    /// array or set's elements, a map's keys or values, or a single tuple
    /// position), typed `types`, are each one [`Self::part_fits_declared`]
    /// lets it hold, and one at least is a bare value or a bare `None`
    /// (`[1, None, 3]` where `[int?; 3]` is declared). Each part is recorded
    /// by [`Self::record_lifted_part`]. `None` when `declared` is no
    /// optional, nothing needs lifting, or a part does not fit.
    fn lift_to_declared_optional(
        &mut self,
        parts: &[&Expression],
        types: &[Type],
        declared: &Type,
        context: &Context,
    ) -> Option<Type> {
        if !matches!(declared.kind, TypeKind::Option(_)) {
            return None;
        }
        // Every part is built at the declared optional, so one read from
        // elsewhere at a narrower optional (`[k, k]` with `k` an `i8?` where
        // `[int?; 2]` is declared) is converted as a bare value is lifted.
        let lifts = types.iter().any(|ty| ty.kind != declared.kind);
        let every_fits = (parts.iter().zip(types))
            .all(|(part, ty)| self.part_fits_declared(part, ty, declared, context));
        if !(lifts && every_fits) {
            return None;
        }
        for (part, ty) in parts.iter().zip(types) {
            self.record_lifted_part(part, ty, declared, context);
        }
        Some(declared.clone())
    }

    /// The type `part`, typed `ty`, is held at where `declared` is: the
    /// payload when `declared` is an optional and the part is a bare value,
    /// which is stored wrapped in `Some`; else `declared` itself.
    pub(super) fn lifted_part_holder<'a>(ty: &Type, declared: &'a Type) -> &'a Type {
        if let TypeKind::Option(payload) = &declared.kind {
            if !matches!(ty.kind, TypeKind::Option(_)) {
                return payload;
            }
        }
        declared
    }

    /// Whether `part`, typed `ty`, may be held where `declared` is: a bare
    /// `None` where an optional is, or a value of [`Self::lifted_part_holder`]
    /// judged as a value stored anywhere is — a number written in the source
    /// at the holder's width (`1` where an `i8?` is declared), a variant
    /// constructor at the type arguments the holder spells (`Some(4)` where an
    /// `i8?` is declared).
    pub(crate) fn part_fits_declared(
        &self,
        part: &Expression,
        ty: &Type,
        declared: &Type,
        context: &Context,
    ) -> bool {
        let holder = Self::lifted_part_holder(ty, declared);
        (is_bare_none(ty) && matches!(declared.kind, TypeKind::Option(_)))
            || self.are_compatible(holder, ty, context)
            || self.written_number_takes_width(part, ty, holder, context)
            || (self.literal_payloads_widen_to(holder, ty, part, context)).is_some()
    }

    /// Record `part`, typed `ty`, which [`Self::part_fits_declared`] lets the
    /// optional `declared` hold, at the type it is built at: an optional
    /// part built in place, a `None` above all, at `declared`; a number
    /// written in the source at its holder's width; a variant constructor at
    /// its holder's arguments. An optional read from elsewhere keeps its own
    /// type, so a narrower one is converted where it is stored. Any other
    /// bare part keeps its own type and is stored wrapped in `Some`.
    pub(super) fn record_lifted_part(
        &mut self,
        part: &Expression,
        ty: &Type,
        declared: &Type,
        context: &Context,
    ) {
        let holder = Self::lifted_part_holder(ty, declared);
        if is_bare_none(ty) || self.are_compatible(holder, ty, context) {
            let is_built_here = is_bare_none(ty) || self.builds_in_place(part, context);
            if matches!(ty.kind, TypeKind::Option(_)) && is_built_here {
                self.type_table.types.insert(part.id, declared.clone());
            }
        } else if self.written_number_takes_width(part, ty, holder, context) {
            self.record_literal_at_width(part, ty, holder, context);
        } else if let Some(widened) = self.literal_payloads_widen_to(holder, ty, part, context) {
            self.record_widened_payloads(part, widened, context);
        }
    }

    /// Whether `part`, typed `ty`, is a number written in the source that
    /// takes the width of `payload` when stored there: a whole number at an
    /// integer payload, a fraction at a float one. Whether a literal's value
    /// fits the width is the range check's to report, naming the width, as
    /// for a literal stored anywhere else; an untyped `const` or arithmetic
    /// of written numbers takes the width only when its value fits
    /// ([`Self::is_written_number_at`]).
    pub(super) fn written_number_takes_width(
        &self,
        part: &Expression,
        ty: &Type,
        payload: &Type,
        context: &Context,
    ) -> bool {
        self.is_written_number_at(part, &payload.kind, context)
            && ty.kind != payload.kind
            && (is_integer_width(&ty.kind) && is_integer_width(&payload.kind)
                || is_float_width(&ty.kind) && is_float_width(&payload.kind))
    }

    /// Record `part`, a number written in the source typed `ty` that
    /// [`Self::written_number_takes_width`] lets `payload` hold, at the
    /// payload's width.
    pub(super) fn record_literal_at_width(
        &mut self,
        part: &Expression,
        ty: &Type,
        payload: &Type,
        context: &Context,
    ) -> Option<Type> {
        self.widen_int_literals(part, payload, ty, context)
            .or_else(|| self.narrow_float_literals(part, payload, ty, context))
    }

    /// Infer a tuple literal where `declared` is the type it is declared to
    /// be: each position is built at the type declared for it, and a bare
    /// value or `None` at a position declared optional is lifted to it.
    pub(crate) fn infer_tuple(
        &mut self,
        elements: &[Expression],
        declared: Option<&Type>,
        context: &mut Context,
    ) -> Type {
        let tuple_parts = declared.and_then(|declared| {
            let TypeKind::Tuple(parts) = &declared.kind else {
                return None;
            };
            (parts.len() == elements.len()).then_some(parts)
        });
        let declared_parts: Vec<Option<Type>> = tuple_parts.map_or_else(
            || vec![None; elements.len()],
            |parts| {
                parts
                    .iter()
                    .map(|part| self.extract_type_from_argument(part).ok())
                    .collect()
            },
        );
        let mut element_types = Vec::with_capacity(elements.len());
        for (element, declared_part) in elements.iter().zip(&declared_parts) {
            let declared_part = declared_part.as_ref();
            let ty = self.infer_declared_part(element, declared_part, context);
            let ty = declared_part
                .and_then(|part| {
                    let types = std::slice::from_ref(&ty);
                    self.lift_to_declared_optional(&[element], types, part, context)
                })
                .unwrap_or(ty);
            element_types.push(self.create_type_argument(ty));
        }
        make_type(TypeKind::Tuple(element_types))
    }

    /// The key and value types of a map type, in either spelling, or `None`
    /// for any other type.
    fn map_entry_types(&self, map: &Type) -> Option<(Type, Type)> {
        let (key, value) = if let TypeKind::Map(key, value) = &map.kind {
            (key.as_ref(), value.as_ref())
        } else {
            let TypeKind::Custom(name, Some(arguments)) = &map.kind else {
                return None;
            };
            if BuiltinCollectionKind::from_name(name) != Some(BuiltinCollectionKind::Map) {
                return None;
            }
            let [key, value] = arguments.as_slice() else {
                return None;
            };
            (key, value)
        };
        Some((
            self.extract_type_from_argument(key).ok()?,
            self.extract_type_from_argument(value).ok()?,
        ))
    }
}

/// The elements of one literal its join refused: the elements, their
/// types, and the refusal's opening words (`Array elements must have the same
/// type`).
struct Refusal<'a> {
    elements: &'a [&'a Expression],
    types: &'a [Type],
    mismatch: &'a str,
}

/// One element of a literal that is a type the first is not: its position,
/// the type the elements before it were joined at, its own type, and whether
/// every `None` either holds is one its own literal builds.
struct ElementMismatch {
    position: usize,
    reference: Type,
    found: Type,
    nones_settle: bool,
}

/// Whether `ty` is the type of a bare `None`: an optional whose payload no
/// value has named yet, which any later optional element of the same literal
/// decides.
pub(crate) fn is_bare_none(ty: &Type) -> bool {
    matches!(&ty.kind, TypeKind::Option(inner) if matches!(inner.kind, TypeKind::Void))
}

/// The position of each value among `types` whose type may hold the
/// others, in order: the first of each distinct type, never a bare `None`,
/// which names no payload. With nothing declared, a later value's type
/// decides the type the values agree on wherever it holds the earlier ones:
/// an optional beside a bare value of its payload, a base class beside its
/// subclass, a wider number beside a narrower one.
pub(crate) fn holder_candidates<'t>(types: impl IntoIterator<Item = &'t Type>) -> Vec<usize> {
    let mut seen: Vec<&TypeKind> = Vec::new();
    let mut candidates = Vec::new();
    for (position, ty) in types.into_iter().enumerate() {
        if !is_bare_none(ty) && !seen.contains(&&ty.kind) {
            seen.push(&ty.kind);
            candidates.push(position);
        }
    }
    candidates
}

/// How the type of a value (a literal's element, a branch) reads in a
/// refusal: a bare `None` as the author wrote it, never as the `void?` it is
/// typed internally.
pub(crate) fn value_spelling(ty: &Type) -> String {
    if is_bare_none(ty) {
        "None".to_string()
    } else {
        spelled(ty)
    }
}

/// `known` with each type argument it leaves open filled from `other`, the
/// type of a later element of the same literal.
///
/// A variant constructor fixes only the arguments its payload names:
/// `Result.Err(s)` is a `Result<T, String>` and `Result.Ok(s)` a
/// `Result<String, E>`. A literal holding both holds `Result<String, String>`,
/// and every layer that releases or compares its elements must see that type,
/// not whichever argument the first element happened to leave open.
///
/// Only an argument spelled as one nothing named yet is filled, and never by
/// another such one. A parameter the enclosing body declares stands for the
/// body's own type argument: filled from a sibling, an identifier typed `T`
/// in a shared body would be recorded as whatever its first caller passes.
pub(crate) fn fill_open_arguments(known: &Type, other: &Type) -> Type {
    fill_slots(known, other, &|known, other| {
        let TypeKind::Generic(name, _) = &known.kind else {
            return None;
        };
        let other_is_unnamed =
            matches!(&other.kind, TypeKind::Generic(other, _) if is_unnamed(other));
        let takes_other = is_unnamed(name) && !other_is_unnamed;
        Some(if takes_other { other } else { known }.clone())
    })
}

/// Whether the type parameter `name` is spelled as one nothing named yet: an
/// argument a value left open, or a slot of a generic call.
pub(crate) fn is_unnamed(name: &str) -> bool {
    is_open_argument(name) || is_inference_slot(name)
}

/// The type a value declared `declared` has once every optional it is wrapped
/// in is taken off: `int` for an `int??`.
pub(crate) fn without_optional_layers(declared: &Type) -> &Type {
    let mut payload = declared;
    while let TypeKind::Option(inner) = &payload.kind {
        payload = inner;
    }
    payload
}

/// How many optional layers `ty` spells around its payload: 0 for `int`, 1
/// for `int?`.
pub(super) fn optional_depth(ty: &Type) -> usize {
    let mut depth = 0;
    let mut payload = ty;
    while let TypeKind::Option(inner) = &payload.kind {
        depth += 1;
        payload = inner;
    }
    depth
}

/// `ty` with its outer optional layers taken off until `depth` are left:
/// what a value building `depth` layers itself is stored as.
fn with_optional_depth(ty: &Type, depth: usize) -> &Type {
    let mut stored = ty;
    for _ in depth..optional_depth(ty) {
        if let TypeKind::Option(inner) = &stored.kind {
            stored = inner;
        }
    }
    stored
}

/// `known` with each bare `None` it holds (a `void?` at any depth) taking the
/// optional `other` names at the same position: `Array<void?, 1>` beside an
/// `Array<int?, 1>` is an `Array<int?, 1>`.
pub(crate) fn fill_open_nones(known: &Type, other: &Type) -> Type {
    fill_slots(known, other, &|known, other| {
        (is_bare_none(known) && matches!(other.kind, TypeKind::Option(_))).then(|| other.clone())
    })
}

/// `with_none` with each bare `None` it holds made the optional of what
/// `other` holds at the same position, an optional or not: the element type a
/// literal mixing the two would be declared with.
pub(crate) fn optional_where_none(with_none: &Type, other: &Type) -> Type {
    fill_slots(with_none, other, &|known, other| {
        is_bare_none(known).then(|| {
            if matches!(other.kind, TypeKind::Option(_)) {
                other.clone()
            } else {
                Type::new(TypeKind::Option(Box::new(other.clone())), known.span)
            }
        })
    })
}

/// Whether `ty` holds a bare `None` (`void?`) at any position a type argument
/// is filled at.
pub(crate) fn holds_bare_none(ty: &Type) -> bool {
    let found = std::cell::Cell::new(false);
    fill_slots(ty, ty, &|known, _| {
        found.set(found.get() || is_bare_none(known));
        None
    });
    found.get()
}

/// `known` with every position `slot` fills taken from it, walked in step
/// with `other`, the type of a sibling of the same shape. `slot` answers for
/// one pair of types, `None` to look inside them.
fn fill_slots(known: &Type, other: &Type, slot: &dyn Fn(&Type, &Type) -> Option<Type>) -> Type {
    if let Some(filled) = slot(known, other) {
        return filled;
    }
    let fill = |known: &Type, other: &Type| fill_slots(known, other, slot);
    let fill_one = |known: &TypeArgument, other: &TypeArgument| fill_slot(known, other, slot);
    let fill_all = |known: &[TypeArgument], other: &[TypeArgument]| -> Vec<TypeArgument> {
        known
            .iter()
            .zip(other)
            .map(|(known, other)| fill_one(known, other))
            .collect()
    };
    let kind = match (&known.kind, &other.kind) {
        (TypeKind::Custom(name, Some(args)), TypeKind::Custom(other_name, Some(other_args)))
            if name == other_name && args.len() == other_args.len() =>
        {
            TypeKind::Custom(name.clone(), Some(fill_all(args, other_args)))
        }
        (TypeKind::Option(inner), TypeKind::Option(other_inner)) => {
            TypeKind::Option(Box::new(fill(inner, other_inner)))
        }
        (TypeKind::Tuple(parts), TypeKind::Tuple(other_parts))
            if parts.len() == other_parts.len() =>
        {
            TypeKind::Tuple(fill_all(parts, other_parts))
        }
        (TypeKind::List(element), TypeKind::List(other_element)) => {
            TypeKind::List(Box::new(fill_one(element, other_element)))
        }
        (TypeKind::Set(element), TypeKind::Set(other_element)) => {
            TypeKind::Set(Box::new(fill_one(element, other_element)))
        }
        (TypeKind::Map(key, value), TypeKind::Map(other_key, other_value)) => TypeKind::Map(
            Box::new(fill_one(key, other_key)),
            Box::new(fill_one(value, other_value)),
        ),
        (TypeKind::Result(ok, err), TypeKind::Result(other_ok, other_err)) => TypeKind::Result(
            Box::new(fill_one(ok, other_ok)),
            Box::new(fill_one(err, other_err)),
        ),
        // Every other pairing either names no argument to fill or is two
        // different types, which the element compatibility check reports.
        (known_kind, _) => known_kind.clone(),
    };
    Type::new(kind, known.span)
}

/// A type argument written as an expression, filled like [`fill_slots`]; a
/// value argument (an array's size) is kept.
fn fill_slot(
    known: &TypeArgument,
    other: &TypeArgument,
    slot: &dyn Fn(&Type, &Type) -> Option<Type>,
) -> TypeArgument {
    let (TypeArgKind::Type(known_ty, nullable), TypeArgKind::Type(other_ty, _)) =
        (&known.node, &other.node)
    else {
        return known.clone();
    };
    let mut filled = known.clone();
    filled.node = TypeArgKind::Type(Box::new(fill_slots(known_ty, other_ty, slot)), *nullable);
    filled
}

/// The collection type a literal of `name` typed with `actual` arguments is
/// built at where `expected` arguments are declared: its first
/// `element_count` arguments, the element types (a map's key and value), are
/// the declared ones, and the rest (an array's size) are its own, so a
/// literal of another shape stays one.
pub(super) fn literal_built_at(
    name: &str,
    actual: &[TypeArgument],
    expected: &[TypeArgument],
    element_count: usize,
) -> Type {
    let mut built = actual.to_vec();
    for (built, declared) in built.iter_mut().zip(expected).take(element_count) {
        *built = declared.clone();
    }
    make_type(TypeKind::Custom(name.to_string(), Some(built)))
}

/// The values a non-empty collection literal holds, each with the position of
/// the collection type argument it is stored at, and how many such arguments
/// the literal fills: one element type, or a key type and a value type.
pub(crate) fn literal_values(expr: &Expression) -> Option<(usize, Vec<(&Expression, usize)>)> {
    if let ExpressionKind::Map(entries) = &expr.node {
        let values: Vec<(&Expression, usize)> = entries
            .iter()
            .flat_map(|(key, value)| [(key, 0), (value, 1)])
            .collect();
        return (!values.is_empty()).then_some((2, values));
    }
    let (ExpressionKind::List(elements)
    | ExpressionKind::Array(elements, _)
    | ExpressionKind::Set(elements)) = &expr.node
    else {
        return None;
    };
    let values: Vec<(&Expression, usize)> = elements.iter().map(|value| (value, 0)).collect();
    (!values.is_empty()).then_some((1, values))
}
