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

use crate::ast::bounds::{Bound, Bounds};
use crate::ast::factory as ast_factory;
use crate::ast::factory::{make_type, type_open_argument};
use crate::ast::type_arguments::{value_argument, TypeArgKind, TypeArgument};
use crate::ast::types::{
    is_unresolved, written_vec_dim, BuiltinCollectionKind, Type, TypeKind, HASH_METHOD_NAME,
    RESULT_TYPE_NAME, STRING_TYPE_NAME, TUPLE_TYPE_NAME, WARP_CONTEXT_TYPE_NAME,
};
use crate::ast::*;
use crate::diagnostics::repair::RepairRequest;
use crate::diagnostics::DiagnosticCode;
use crate::error::format::find_best_match;
use crate::error::syntax::Span;
use crate::type_checker::context::{
    inherited_trait_default, inherited_trait_requirement, ClassDefinition, Context, TypeDefinition,
};
use crate::type_checker::diagnostics::spelled;
use crate::type_checker::expressions::identifiers::declares_type_parameters;
use crate::type_checker::generics::value_generic_marker_type;
use crate::type_checker::instantiation_requirements::pins_of;
use crate::type_checker::iteration_plan::IterationPlan;
use crate::type_checker::member_hints::{self, MemberCandidate};
use crate::type_checker::reached_instantiations::Naming;
use crate::type_checker::statements::declarations::generic_method_rules::DEVICE_GENERIC_METHOD_HELP;
use crate::type_checker::substitution::{apply_generic_sub, names_an_unpinned_parameter};
use crate::type_checker::type_mismatch::TypeSides;
use crate::type_checker::utils::{tuple_class_arguments, uniform_element_type};
use crate::type_checker::vector_reads::{leading_vector_read, vector_members_help};
use crate::type_checker::TypeChecker;
use std::collections::HashMap;

/// The member a class member access names: the receiver's class and type
/// arguments, the member's name, and where the access is written.
struct MemberLookup<'a> {
    name: &'a str,
    prop_name: &'a str,
    type_args: &'a Option<Vec<TypeArgument>>,
    span: Span,
}

impl TypeChecker {
    /// Infers the type of an index access expression (`obj[index]`).
    ///
    /// Supports list, map, tuple, string, and array indexing, as well as
    /// range-based slicing for lists, strings, and homogeneous tuples.
    pub(crate) fn infer_index(
        &mut self,
        obj: &Expression,
        index: &Expression,
        span: Span,
        context: &mut Context,
    ) -> Type {
        let obj_type = self.infer_expression(obj, context);

        if matches!(obj_type.kind, TypeKind::Error) {
            return make_type(TypeKind::Error);
        }

        if !context.in_gpu_function {
            if let Some(name) = self.gpu_resident_identifier(obj, context) {
                let name = name.to_string();
                // The index is checked all the same: a read in it is a defect
                // of its own, which copying `name` to the host does not repair.
                self.infer_expression(index, context);
                self.report_error_with_help(
                    DiagnosticCode::TarGpuResidencyViolation,
                    format!(
                        "cannot read element of gpu-resident '{name}' from host context; \
                         a per-element read would require a readback"
                    ),
                    span,
                    format!(
                        "copy '{name}' to host first, then index the host copy: \
                         'let h = {name}' then 'let v = h[0]'"
                    ),
                );
                return make_type(TypeKind::Error);
            }
        }

        let index_type = self.infer_expression(index, context);
        if is_indexed_by_key(&obj_type) {
            return self.infer_index_regular(&obj_type, index, &index_type, span, context);
        }

        // A range indexing anything but a map slices it.
        if let TypeKind::Custom(name, args) = &index_type.kind {
            if crate::ast::types::is_range_type_name(name) {
                // Ensure range is of integer type
                if let Some(args) = args {
                    if args.len() == 1 {
                        let range_inner = self.resolve_type_argument(&args[0], context);
                        if !matches!(range_inner.kind, TypeKind::Int)
                            && !is_unresolved(&range_inner.kind)
                        {
                            self.report_error(
                                DiagnosticCode::TypSliceOperation,
                                "Slice range must be of integer type".to_string(),
                                index.span,
                            );
                            return make_type(TypeKind::Error);
                        }
                    }
                }

                return self.infer_index_with_range(&obj_type, index, span, context);
            }
        }

        self.infer_index_regular(&obj_type, index, &index_type, span, context)
    }

    fn infer_index_with_range(
        &mut self,
        obj_type: &Type,
        index: &Expression,
        span: Span,
        context: &mut Context,
    ) -> Type {
        match obj_type.kind {
            TypeKind::String => make_type(TypeKind::String),
            TypeKind::List(_) | TypeKind::Array(_, _) => {
                unreachable!("collection types are normalized to Custom before this point")
            }
            TypeKind::Custom(ref cname, ref cargs)
                if matches!(
                    BuiltinCollectionKind::from_name(cname.as_str()),
                    Some(BuiltinCollectionKind::List)
                ) =>
            {
                make_type(TypeKind::Custom(cname.clone(), cargs.clone()))
            }
            TypeKind::Custom(ref cname, ref cargs)
                if BuiltinCollectionKind::from_name(cname.as_str())
                    == Some(BuiltinCollectionKind::Array) =>
            {
                self.infer_index_with_range_array(cname, cargs, index, span, context)
            }
            TypeKind::Tuple(ref elements) => {
                self.infer_index_with_range_tuple(elements, span, context)
            }
            _ => {
                self.report_error(
                    DiagnosticCode::TypSliceOperation,
                    format!("Type {} is not sliceable", spelled(obj_type)),
                    span,
                );
                make_type(TypeKind::Error)
            }
        }
    }

    fn infer_index_with_range_array(
        &mut self,
        cname: &str,
        cargs: &Option<Vec<TypeArgument>>,
        index: &Expression,
        span: Span,
        context: &mut Context,
    ) -> Type {
        let inner = match cargs.as_deref() {
            Some([i, ..]) => i.clone(),
            _ => return make_type(TypeKind::Error),
        };
        let size_expr_opt = match cargs.as_deref() {
            Some([_, s, ..]) => Some(s.clone()),
            _ => None,
        };
        if let Some(size_expr) = size_expr_opt {
            let array_size = Self::try_eval_const_argument(&size_expr, None);
            self.check_slice_bounds_for_array(array_size, index, span, context);
            if let ExpressionKind::Range(start, end, range_type) = &index.node {
                let start_val = Self::try_eval_const_int_with_context(start, context);
                let end_val = end
                    .as_ref()
                    .and_then(|e| Self::try_eval_const_int_with_context(e, context));
                if let (Some(s), Some(e)) = (start_val, end_val) {
                    let slice_size = match range_type {
                        RangeExpressionType::Exclusive => e - s,
                        RangeExpressionType::Inclusive => e - s + 1,
                        _ => e - s,
                    };
                    let new_size = value_argument(slice_size);
                    return make_type(TypeKind::Custom(
                        BuiltinCollectionKind::Array.name().to_string(),
                        Some(vec![inner, new_size]),
                    ));
                }
            }
            return make_type(TypeKind::Custom(
                cname.to_string(),
                Some(vec![inner, size_expr]),
            ));
        }
        make_type(TypeKind::Custom(cname.to_string(), cargs.clone()))
    }

    fn infer_index_with_range_tuple(
        &mut self,
        elements: &[TypeArgument],
        span: Span,
        context: &mut Context,
    ) -> Type {
        if elements.is_empty() {
            return make_type(TypeKind::Custom(
                BuiltinCollectionKind::List.name().to_string(),
                Some(vec![self.create_type_argument(make_type(TypeKind::Void))]),
            ));
        }
        let element_types: Vec<Type> = elements
            .iter()
            .map(|element| self.resolve_type_argument(element, context))
            .collect();
        if let Some(first) = uniform_element_type(&element_types) {
            make_type(TypeKind::Custom(
                BuiltinCollectionKind::List.name().to_string(),
                Some(vec![self.create_type_argument(first.clone())]),
            ))
        } else {
            self.report_error(
                DiagnosticCode::TypSliceOperation,
                "Cannot slice heterogeneous tuple".to_string(),
                span,
            );
            make_type(TypeKind::Error)
        }
    }

    pub(crate) fn check_slice_bounds_for_array(
        &mut self,
        array_size: Option<i128>,
        index: &Expression,
        span: Span,
        context: &mut Context,
    ) {
        let ExpressionKind::Range(start, end, _range_type) = &index.node else {
            return;
        };

        if let Some(size) = array_size {
            self.check_slice_start_bounds(start, size, context);
            if let Some(end_expr) = end {
                self.check_slice_end_bounds(end_expr, size, context);
            }
        }

        if let Some(end_expr) = end {
            self.check_slice_range_order(start, end_expr, span, context);
        }
    }

    /// Validates the start index of a slice against the array size.
    fn check_slice_start_bounds(&mut self, start: &Expression, size: i128, context: &mut Context) {
        if let Some(start_val) = Self::try_eval_const_int_with_context(start, context) {
            if start_val < 0 {
                self.report_error(
                    DiagnosticCode::TypIndexOperation,
                    "Slice start index must be a non-negative integer".to_string(),
                    start.span,
                );
            } else if start_val > size {
                self.report_error(
                    DiagnosticCode::TypIndexOperation,
                    format!(
                        "Slice start index out of bounds: index {} but array has {} elements",
                        start_val, size
                    ),
                    start.span,
                );
            }
        }
    }

    /// Validates the end index of a slice against the array size.
    fn check_slice_end_bounds(&mut self, end_expr: &Expression, size: i128, context: &mut Context) {
        if let Some(end_val) = Self::try_eval_const_int_with_context(end_expr, context) {
            if end_val < 0 {
                self.report_error(
                    DiagnosticCode::TypIndexOperation,
                    "Slice end index must be a non-negative integer".to_string(),
                    end_expr.span,
                );
            } else if end_val > size {
                self.report_error(
                    DiagnosticCode::TypIndexOperation,
                    format!(
                        "Slice end index out of bounds: index {} but array has {} elements",
                        end_val, size
                    ),
                    end_expr.span,
                );
            }
        }
    }

    /// Validates that the slice start is not greater than the end.
    fn check_slice_range_order(
        &mut self,
        start: &Expression,
        end_expr: &Expression,
        span: Span,
        context: &mut Context,
    ) {
        if let (Some(s), Some(e)) = (
            Self::try_eval_const_int_with_context(start, context),
            Self::try_eval_const_int_with_context(end_expr, context),
        ) {
            if s > e {
                self.report_error(
                    DiagnosticCode::TypSliceOperation,
                    format!(
                        "Slice start index ({}) is greater than end index ({})",
                        s, e
                    ),
                    span,
                );
            }
        }
    }

    fn infer_index_regular(
        &mut self,
        obj_type: &Type,
        index: &Expression,
        index_type: &Type,
        span: Span,
        context: &mut Context,
    ) -> Type {
        match obj_type.kind {
            TypeKind::Array(_, _) | TypeKind::List(_) | TypeKind::Map(_, _) => {
                unreachable!("collection types are normalized to Custom before this point")
            }
            TypeKind::Custom(ref name, ref args)
                if matches!(
                    BuiltinCollectionKind::from_name(name.as_str()),
                    Some(BuiltinCollectionKind::Array | BuiltinCollectionKind::List)
                ) || name == "Tuple" =>
            {
                self.infer_index_array_list_tuple(name, args, index, index_type, span, context)
            }
            TypeKind::Custom(ref name, ref args)
                if BuiltinCollectionKind::from_name(name.as_str())
                    == Some(BuiltinCollectionKind::Map) =>
            {
                self.record_keyed_lookup(obj_type, span, context);
                self.infer_index_map(args, index, index_type, context)
            }
            TypeKind::Tuple(ref element_type_exprs) => {
                self.infer_index_tuple_hetero(element_type_exprs, index, index_type, span, context)
            }
            TypeKind::String => {
                if !matches!(index_type.kind, TypeKind::Int) && !is_unresolved(&index_type.kind) {
                    self.report_error(
                        DiagnosticCode::TypIndexOperation,
                        "String index must be an integer".to_string(),
                        index.span,
                    );
                    return make_type(TypeKind::Error);
                }
                make_type(TypeKind::String)
            }
            TypeKind::Error => make_type(TypeKind::Error),
            _ => {
                self.report_error(
                    DiagnosticCode::TypIndexOperation,
                    format!("Type {} is not indexable", spelled(obj_type)),
                    span,
                );
                make_type(TypeKind::Error)
            }
        }
    }

    fn infer_index_array_list_tuple(
        &mut self,
        name: &str,
        args: &Option<Vec<TypeArgument>>,
        index: &Expression,
        index_type: &Type,
        span: Span,
        context: &mut Context,
    ) -> Type {
        // An index is an `int`, or an integer whose every value an `int` holds
        // on every target, converted to one. An index an error already
        // reported left unknown is not refused a second time.
        if !crate::ast::types::holds_every_value_of(&TypeKind::Int, &index_type.kind)
            && !is_unresolved(&index_type.kind)
        {
            self.report_error(
                DiagnosticCode::TypIndexOperation,
                format!("{} index must be an integer", name),
                index.span,
            );
            return make_type(TypeKind::Error);
        }

        if BuiltinCollectionKind::from_name(name) == Some(BuiltinCollectionKind::Array) {
            if let Err(result_type) = self.validate_array_bounds(index, args, context) {
                return result_type;
            }
        }

        self.resolve_collection_element_type(args, span, context)
    }

    /// Shared validator for compile-time index bounds checking.
    /// Checks if a const-evaluated index is in range for a static-size collection.
    /// Called by both index expressions and method calls with @index_bounds_check.
    /// Returns true if the check passed (or cannot be checked), false on error.
    pub(crate) fn validate_const_index_against_size(
        &mut self,
        index_expr: &Expression,
        size_val: Option<i128>,
        context: &mut Context,
    ) -> bool {
        let Some(idx_val) = Self::try_eval_const_int_with_context(index_expr, context) else {
            return true;
        };

        if idx_val < 0 {
            self.report_error(
                DiagnosticCode::TypIndexOperation,
                "Index must be a non-negative integer".to_string(),
                index_expr.span,
            );
            return false;
        }

        let Some(size) = size_val else {
            return true;
        };

        let idx = idx_val as usize;
        let sz = size as usize;
        if idx >= sz {
            self.report_error(
                DiagnosticCode::TypIndexOperation,
                format!(
                    "Index out of bounds: index {} but collection has {} elements",
                    idx, sz
                ),
                index_expr.span,
            );
            return false;
        }

        true
    }

    /// Validates array index bounds. Returns Err with element type on success or error type on failure.
    fn validate_array_bounds(
        &mut self,
        index: &Expression,
        args: &Option<Vec<TypeArgument>>,
        context: &mut Context,
    ) -> Result<(), Type> {
        let size_expr = args.as_deref().and_then(|a| a.get(1));
        let size_val = size_expr.and_then(|size| Self::try_eval_const_argument(size, None));

        if !self.validate_const_index_against_size(index, size_val, context) {
            return Err(make_type(TypeKind::Error));
        }

        Ok(())
    }

    /// Resolves the element type of a collection.
    /// If the element type is Atomic<T>, unwraps it to T.
    ///
    /// `use_site` is the expression asking for the element: the element type of
    /// a collection a callee returned is an expression the compiler built, so a
    /// report about it has no source range of its own to render at.
    fn resolve_collection_element_type(
        &mut self,
        args: &Option<Vec<TypeArgument>>,
        use_site: Span,
        context: &mut Context,
    ) -> Type {
        let elem_type = if let Some(args) = args {
            if let Some(inner_type_expr) = args.first() {
                self.resolve_type_argument_at(inner_type_expr, use_site, context)
            } else {
                if let Some(TypeDefinition::Generic(g)) = context.resolve_type_definition("T") {
                    make_type(TypeKind::Generic(g.name.clone(), g.bounds.clone()))
                } else {
                    make_type(TypeKind::Generic(
                        "T".to_string(),
                        crate::ast::bounds::Bounds::none(),
                    ))
                }
            }
        } else {
            if let Some(TypeDefinition::Generic(g)) = context.resolve_type_definition("T") {
                make_type(TypeKind::Generic(g.name.clone(), g.bounds.clone()))
            } else {
                make_type(TypeKind::Generic(
                    "T".to_string(),
                    crate::ast::bounds::Bounds::none(),
                ))
            }
        };

        // Unwrap Atomic<T> to T: reading an atomic buffer element yields the inner scalar
        if let TypeKind::Custom(name, Some(inner_args)) = &elem_type.kind {
            if name == crate::ast::types::ATOMIC_TYPE_NAME && !inner_args.is_empty() {
                if let Some(inner_expr) = inner_args.first() {
                    if let TypeArgKind::Type(inner_ty, _) = &inner_expr.node {
                        return Type::new(inner_ty.kind.clone(), elem_type.span);
                    }
                }
            }
        }

        elem_type
    }

    fn infer_index_map(
        &mut self,
        args: &Option<Vec<TypeArgument>>,
        index: &Expression,
        index_type: &Type,
        context: &mut Context,
    ) -> Type {
        if let Some(args) = args {
            if args.len() >= 2 {
                let key_type = self.resolve_type_argument(&args[0], context);
                // A number written as the key takes the key type, as it would
                // stored anywhere else.
                let index_type = &self
                    .number_stored_at_width(index, &key_type, index_type, context)
                    .unwrap_or_else(|| index_type.clone());
                if !self.are_compatible(&key_type, index_type, context) {
                    let help = self.conversion_help(&key_type, index_type);
                    self.report_type_mismatch(
                        DiagnosticCode::TypCollectionElementType,
                        format!(
                            "Invalid map key type: the map is keyed by `{}`, but this key is `{}`",
                            spelled(&key_type),
                            spelled(index_type)
                        ),
                        index.span,
                        TypeSides::of(&key_type, index_type),
                        help,
                    );
                    return make_type(TypeKind::Error);
                }
                return self.resolve_type_argument(&args[1], context);
            }
        }
        if let Some(TypeDefinition::Generic(g)) = context.resolve_type_definition("V") {
            make_type(TypeKind::Generic(g.name.clone(), g.bounds.clone()))
        } else {
            make_type(TypeKind::Generic(
                "V".to_string(),
                crate::ast::bounds::Bounds::none(),
            ))
        }
    }

    fn infer_index_tuple_hetero(
        &mut self,
        element_type_exprs: &[TypeArgument],
        index: &Expression,
        index_type: &Type,
        span: Span,
        context: &mut Context,
    ) -> Type {
        let is_homogeneous = if element_type_exprs.is_empty() {
            true
        } else {
            let resolved_types: Vec<Type> = element_type_exprs
                .iter()
                .map(|t| self.resolve_type_argument(t, context))
                .collect();
            uniform_element_type(&resolved_types).is_some()
        };

        if is_homogeneous {
            self.infer_index_tuple_homogeneous(element_type_exprs, index, index_type, span, context)
        } else if let ExpressionKind::Literal(Literal::Integer(val)) = &index.node {
            let idx = val.to_usize();

            if idx < element_type_exprs.len() {
                self.resolve_type_argument(&element_type_exprs[idx], context)
            } else {
                self.report_error(
                    DiagnosticCode::TypIndexOperation,
                    "Tuple index out of bounds".to_string(),
                    span,
                );
                make_type(TypeKind::Error)
            }
        } else if is_unresolved(&index_type.kind) {
            make_type(TypeKind::Error)
        } else {
            self.report_error(
                DiagnosticCode::TypIndexOperation,
                "Tuple index must be an integer literal for heterogeneous tuples".to_string(),
                index.span,
            );
            make_type(TypeKind::Error)
        }
    }

    /// The element of a tuple whose elements share one type, at `index`: any
    /// integer reads it, and a literal past the end is refused.
    fn infer_index_tuple_homogeneous(
        &mut self,
        element_type_exprs: &[TypeArgument],
        index: &Expression,
        index_type: &Type,
        span: Span,
        context: &mut Context,
    ) -> Type {
        if !matches!(index_type.kind, TypeKind::Int) && !is_unresolved(&index_type.kind) {
            self.report_error(
                DiagnosticCode::TypIndexOperation,
                "Tuple index must be an integer".to_string(),
                index.span,
            );
            return make_type(TypeKind::Error);
        }
        if element_type_exprs.is_empty() {
            self.report_error(
                DiagnosticCode::TypIndexOperation,
                "Tuple index out of bounds (empty tuple)".to_string(),
                span,
            );
            return make_type(TypeKind::Error);
        }

        if let ExpressionKind::Literal(Literal::Integer(val)) = &index.node {
            let idx = val.to_usize();
            if idx >= element_type_exprs.len() {
                self.report_error(
                    DiagnosticCode::TypIndexOperation,
                    "Tuple index out of bounds".to_string(),
                    span,
                );
                return make_type(TypeKind::Error);
            }
        }

        self.resolve_type_argument(&element_type_exprs[0], context)
    }

    /// Inside a `gpu fn`, rejects member access on a receiver whose type is
    /// not GPU-compatible (e.g. `"hello".length()`, `some_struct().field`).
    ///
    /// `Meta(_)` receivers are intentionally skipped: a type-as-value
    /// (`SomeEnum.Variant`, `String.from(...)`) carries the type itself, not
    /// a runtime value, so it cannot leak a forbidden allocation. The actual
    /// dispatched-to call is still validated through the normal call-arg /
    /// var-decl / discarded-expression checks. An element of a gpu-resident
    /// buffer of structs is judged where the buffer is declared
    /// ([`Self::is_declared_buffer_element`]), so it is not refused again here.
    fn check_gpu_member_receiver(&mut self, obj: &Expression, obj_type: &Type, context: &Context) {
        if !context.in_gpu_function {
            return;
        }
        if matches!(obj_type.kind, TypeKind::Error | TypeKind::Meta(_)) {
            return;
        }
        if self.holds_on_device(&obj_type.kind)
            || self.is_declared_buffer_element(obj, &obj_type.kind, context)
            || self.is_field_group_receiver(obj, context)
        {
            return;
        }
        let span = obj.span;
        self.report_error(DiagnosticCode::TarGpuIncompatibleSignature,
            format!(
                "Receiver of type '{}' is not GPU-compatible: only numbers, booleans, vectors, GPU types and the structs, tuples and payload-free enums made of them may appear as a member-access receiver inside {}",
                spelled(obj_type),
                context.device_code_name()
            ),
            span,
        );
    }

    /// Whether `obj` names a gpu-resident struct or class binding, whose
    /// fields a kernel reads as bindings of their own; the capture check
    /// refuses it read any other way.
    fn is_field_group_receiver(&self, obj: &Expression, context: &Context) -> bool {
        matches!(&obj.node, ExpressionKind::Identifier(name, None) if self.names_field_group(name, context))
    }

    /// Infers the type of a member access expression (`obj.prop`).
    ///
    /// Handles tuple indexing, struct/class field access, enum variant access,
    /// option/result built-in methods, and inheritance chain lookup.
    /// The type of the member `prop` of `obj`, refused where it names a type
    /// another module keeps private: such a type never leaves its module,
    /// whether a field holds it or a method hands it back.
    pub(crate) fn infer_member(
        &mut self,
        obj: &Expression,
        prop: &Expression,
        span: Span,
        context: &mut Context,
    ) -> Type {
        let member = self.infer_member_type(obj, prop, span, context);
        self.refuse_hidden_private_type(member, span)
    }

    fn infer_member_type(
        &mut self,
        obj: &Expression,
        prop: &Expression,
        span: Span,
        context: &mut Context,
    ) -> Type {
        // Consume call_site_arity at entry (diagnostic-only, prevents leakage to nested calls).
        let call_arity = self.call_site_arity.take();

        if let ExpressionKind::Identifier(alias_name, _) = &obj.node {
            if let Some(module_path) = self.module_alias_in_scope(alias_name, context) {
                return self.infer_member_module_alias(
                    alias_name,
                    &module_path,
                    obj,
                    prop,
                    span,
                    context,
                );
            }
        }

        let outer_receiver = self.member_receiver_expr_id.replace(obj.id);
        let obj_type = self.infer_expression(obj, context);
        self.member_receiver_expr_id = outer_receiver;

        if matches!(obj_type.kind, TypeKind::Error) {
            return make_type(TypeKind::Error);
        }

        self.check_gpu_member_receiver(obj, &obj_type, context);

        if let TypeKind::Tuple(element_types) = &obj_type.kind {
            if let ExpressionKind::Literal(Literal::Integer(val)) = &prop.node {
                let idx = val.to_usize();
                if idx < element_types.len() {
                    return self.resolve_type_argument(&element_types[idx], context);
                } else {
                    self.report_error(
                        DiagnosticCode::TypIndexOperation,
                        "Tuple index out of bounds".to_string(),
                        span,
                    );
                    return make_type(TypeKind::Error);
                }
            }
        }

        let prop_name = if let ExpressionKind::Identifier(name, _) = &prop.node {
            name
        } else {
            self.report_error(
                DiagnosticCode::TypFieldNotFound,
                "Member property must be an identifier".to_string(),
                prop.span,
            );
            return make_type(TypeKind::Error);
        };

        let is_parameter = self.names_a_parameter(obj, context);
        let outer_is_parameter =
            std::mem::replace(&mut self.member_receiver_is_parameter, is_parameter);
        let member = self.infer_member_dispatch(&obj_type, prop_name, span, context, call_arity);
        self.member_receiver_is_parameter = outer_is_parameter;
        if call_arity.is_none() && self.member_is_a_method(&obj_type, prop_name) {
            self.report_method_used_as_value(prop_name, span);
            return make_type(TypeKind::Error);
        }
        if let Some(enum_name) = self.payload_variant_owner(&obj_type, prop_name) {
            if call_arity.is_none() {
                self.report_variant_used_as_value(&enum_name, prop_name, span);
                return make_type(TypeKind::Error);
            }
            self.fn_analysis
                .variant_callees
                .insert(prop.id, (enum_name, prop_name.clone()));
        }
        member
    }

    /// The enum and variant the callee expression `callee_id` was resolved
    /// to, when it names a variant built by a call.
    pub fn variant_callee(&self, callee_id: usize) -> Option<(&str, &str)> {
        let (enum_name, variant) = self.fn_analysis.variant_callees.get(&callee_id)?;
        Some((enum_name, variant))
    }

    /// The enum `obj_type` names when it is an enum type and `prop_name` is
    /// one of its variants that carries a payload: a variant built by a call.
    fn payload_variant_owner(&self, obj_type: &Type, prop_name: &str) -> Option<String> {
        let TypeKind::Meta(inner) = &obj_type.kind else {
            return None;
        };
        let TypeKind::Custom(name, _) = &inner.kind else {
            return None;
        };
        let Some(TypeDefinition::Enum(definition)) =
            self.type_table.global_type_definitions.get(name)
        else {
            return None;
        };
        let carries_payload = (definition.variants.get(prop_name))
            .is_some_and(|payloads| !payloads.is_empty())
            && !definition.has_unresolved_payload(prop_name);
        carries_payload.then(|| name.clone())
    }

    /// Refuse a variant carrying a payload read as a value: it builds a value
    /// only when called with that payload.
    pub(crate) fn report_variant_used_as_value(
        &mut self,
        enum_name: &str,
        variant: &str,
        span: Span,
    ) {
        let shown = crate::type_checker::diagnostics::shown_type_name(enum_name);
        self.report_error_with_help(
            DiagnosticCode::TypMethodUsedAsValue,
            format!(
                "the variant `{shown}.{variant}` is read as a value, but a variant carrying a \
                 payload can only be called"
            ),
            span,
            format!(
                "call it with its payload, `{shown}.{variant}(x)`, or wrap that call in a \
                 lambda to hand it on as a value"
            ),
        );
    }

    /// Whether `prop_name` read off a value of `obj_type` names a method — of
    /// the class's chain or a trait it implements, of a trait, of an enum, of
    /// the library class behind a string, a tuple, a collection or an
    /// optional, or of a bound of a type parameter, a trait's `Self`
    /// included — rather than a field.
    fn member_is_a_method(&self, obj_type: &Type, prop_name: &str) -> bool {
        use crate::type_checker::context::{class_method_declaration, collect_class_fields_all};
        if let TypeKind::Generic(_, bounds) = &obj_type.kind {
            return bounds
                .iter()
                .any(|bound| self.member_is_a_method(&bound.ty, prop_name));
        }
        let Some(owner) = self.method_owner(obj_type) else {
            return false;
        };
        let name = owner.as_str();
        let defs = &self.type_table.global_type_definitions;
        match defs.get(name) {
            Some(TypeDefinition::Class(class_def)) => {
                let is_field = collect_class_fields_all(class_def, defs)
                    .iter()
                    .any(|(field, _)| *field == prop_name);
                !is_field
                    && (class_method_declaration(name, prop_name, defs).is_some()
                        || class_def
                            .traits
                            .iter()
                            .any(|trait_name| self.trait_declares(trait_name, prop_name)))
            }
            Some(TypeDefinition::Trait(_)) => self.trait_declares(name, prop_name),
            Some(TypeDefinition::Enum(enum_def)) => enum_def.methods.contains_key(prop_name),
            Some(
                TypeDefinition::Struct(_) | TypeDefinition::Generic(_) | TypeDefinition::Alias(_),
            )
            | None => false,
        }
    }

    /// A receiver typed as a parameter with several bounds, read as a
    /// parameter of the one bound that declares `member`, so the member is
    /// looked up, typed and dispatched through that bound. `None` for every
    /// other receiver, which is read as it is.
    pub(crate) fn receiver_at_declaring_bound(
        &self,
        receiver: &Type,
        member: &str,
    ) -> Option<Type> {
        let TypeKind::Generic(name, bounds) = &receiver.kind else {
            return None;
        };
        if bounds.len() < 2 {
            return None;
        }
        let declaring = self.bound_declaring(bounds, member)?;
        Some(Type::new(
            TypeKind::Generic(
                name.clone(),
                Bounds::one(declaring.kind, declaring.ty.clone()),
            ),
            receiver.span,
        ))
    }

    /// Refuse `member` read on a parameter with several bounds when none of
    /// them declares it, naming every bound, since no one bound is the place
    /// it is missing from. Whether it refused.
    fn refuse_member_no_bound_declares(
        &mut self,
        receiver: &Type,
        member: &str,
        span: Span,
    ) -> bool {
        let TypeKind::Generic(name, bounds) = &receiver.kind else {
            return false;
        };
        if bounds.len() < 2 || bounds.entail(|bound| self.declares_member(&bound.ty, member)) {
            return false;
        }
        let named = bounds
            .iter()
            .map(|bound| format!("`{}`", spelled(&bound.ty)))
            .collect::<Vec<_>>()
            .join(", ");
        self.report_error_with_help(
            DiagnosticCode::TypFieldNotFound,
            format!("no bound of `{name}` declares `{member}`: `{name} {bounds}`"),
            span,
            format!(
                "use a member one of {named} declares, or add a bound that declares `{member}`"
            ),
        );
        true
    }

    /// The bound of `bounds` that declares `member`: the first that does, or
    /// the first of all when none does, so the member is reported missing
    /// from it. `None` only for a parameter with no bound.
    pub(crate) fn bound_declaring<'b>(
        &self,
        bounds: &'b Bounds,
        member: &str,
    ) -> Option<&'b Bound> {
        bounds
            .declaring(|bound| self.declares_member(bound, member))
            .or_else(|| bounds.iter().next())
    }

    /// Whether the type `ty` names declares `member`, as a method of its own,
    /// of a trait it implements or extends, or as a field.
    fn declares_member(&self, ty: &Type, member: &str) -> bool {
        use crate::type_checker::context::collect_class_fields_all;
        let TypeKind::Custom(name, _) = &ty.kind else {
            return false;
        };
        let defs = &self.type_table.global_type_definitions;
        let is_field = match defs.get(name) {
            Some(TypeDefinition::Class(class_def)) => collect_class_fields_all(class_def, defs)
                .iter()
                .any(|(field, _)| *field == member),
            Some(TypeDefinition::Struct(struct_def)) => struct_def
                .fields
                .iter()
                .any(|(field, _, _)| field == member),
            Some(
                TypeDefinition::Trait(_)
                | TypeDefinition::Enum(_)
                | TypeDefinition::Generic(_)
                | TypeDefinition::Alias(_),
            )
            | None => false,
        };
        is_field || self.member_is_a_method(ty, member)
    }

    /// Whether the trait `trait_name`, or a trait it extends, declares
    /// `method_name`.
    fn trait_declares(&self, trait_name: &str, method_name: &str) -> bool {
        let defs = &self.type_table.global_type_definitions;
        let mut pending = vec![trait_name.to_string()];
        let mut seen = std::collections::HashSet::new();
        while let Some(current) = pending.pop() {
            if !seen.insert(current.clone()) {
                continue;
            }
            if let Some(TypeDefinition::Trait(trait_def)) = defs.get(&current) {
                if trait_def.methods.contains_key(method_name) {
                    return true;
                }
                pending.extend(trait_def.parent_traits.iter().cloned());
            }
        }
        false
    }

    /// Refuse a method read as a value: it is a call waiting for its
    /// receiver, and nothing binds the receiver to it.
    fn report_method_used_as_value(&mut self, method: &str, span: Span) {
        self.report_error_with_help(
            DiagnosticCode::TypMethodUsedAsValue,
            format!("the method `{method}` is read as a value, but a method can only be called"),
            span,
            METHOD_VALUE_HELP.to_string(),
        );
    }

    /// Whether `expr` names a parameter of the function being checked, other
    /// than `self`, and not a local declared over it.
    fn names_a_parameter(&self, expr: &Expression, context: &Context) -> bool {
        let ExpressionKind::Identifier(name, _) = &expr.node else {
            return false;
        };
        name != "self"
            && context
                .resolve_info(name)
                .is_some_and(|info| info.is_parameter)
    }

    /// The member a value of `obj_type` answers without reading a
    /// declaration: a derived `hash` or operator method, or the error for a
    /// member none of a parameter's several bounds declares. `None` when the
    /// member is read from a declaration.
    fn member_without_declaration(
        &mut self,
        obj_type: &Type,
        prop_name: &str,
        span: Span,
        context: &Context,
    ) -> Option<Type> {
        if prop_name == HASH_METHOD_NAME {
            if let Some(member) = self.derived_hash_member(obj_type, span, context) {
                return Some(member);
            }
        }
        if let Some(member) = self.derived_member_type(obj_type, prop_name, context) {
            return Some(member);
        }
        self.refuse_member_no_bound_declares(obj_type, prop_name, span)
            .then(|| make_type(TypeKind::Error))
    }

    fn infer_member_dispatch(
        &mut self,
        obj_type: &Type,
        prop_name: &str,
        span: Span,
        context: &mut Context,
        call_arity: Option<usize>,
    ) -> Type {
        if let Some(member) = self.member_without_declaration(obj_type, prop_name, span, context) {
            return member;
        }
        let receiver = obj_type;
        let narrowed = self.receiver_at_declaring_bound(receiver, prop_name);
        let obj_type = narrowed.as_ref().unwrap_or(receiver);
        let (type_name, type_args) = self.extract_member_type_and_args(obj_type, span, context);
        self.record_parameter_method_requirement(obj_type, prop_name, context);

        if let Some(name) = &type_name {
            if name == "Kernel" && prop_name == "launch" {
                return self.infer_member_kernel_launch();
            }

            if name == crate::ast::types::GPU_CONTEXT_TYPE_NAME && prop_name == "barrier" {
                return self.infer_member_kernel_barrier();
            }

            if name == WARP_CONTEXT_TYPE_NAME && prop_name == "shuffle_down" {
                return self.infer_member_warp_shuffle_down();
            }

            if let Some(result) = self.dispatch_type_definition_member(
                (name, prop_name),
                (obj_type, receiver),
                &type_args,
                span,
                context,
                call_arity,
            ) {
                if self
                    .refuses_generic_method_through_trait_value(receiver, prop_name, &result, span)
                    || self.refuses_generic_method_in_device_code(prop_name, &result, span, context)
                {
                    return make_type(TypeKind::Error);
                }
                if is_generic_method(&result) {
                    self.record_generic_method_call_requirement(obj_type, prop_name, context);
                }
                return result;
            }
        }

        match &obj_type.kind {
            TypeKind::Meta(inner_type) => {
                self.infer_member_meta(inner_type, prop_name, span, context)
            }
            _ if self.is_numeric(obj_type) || matches!(obj_type.kind, TypeKind::Boolean) => {
                // A number or a boolean has no fields, and no methods besides
                // the ones its operators answer: text is built from one by
                // interpolating it, the way `+` on text says too.
                self.report_error_with_help(
                    DiagnosticCode::TypFieldNotFound,
                    format!("Type '{}' does not have members", spelled(obj_type)),
                    span,
                    format!(
                        "a '{}' has no fields, and no methods besides the ones its \
                         operators answer; to turn it into text, interpolate it in an \
                         f-string, e.g. f\"{{x}}\"",
                        spelled(obj_type)
                    ),
                );
                make_type(TypeKind::Error)
            }
            _ => {
                self.report_error(
                    DiagnosticCode::TypFieldNotFound,
                    format!("Type '{}' does not have members", spelled(obj_type)),
                    span,
                );
                make_type(TypeKind::Error)
            }
        }
    }

    /// Refuses `member`, the generic method `method` read off `receiver`, a
    /// value of a trait type; whether it refused. Such a value is called
    /// through its vtable, and no vtable slot holds a body for every type
    /// argument. A receiver of a type parameter, `self` in a trait's default
    /// included, names the type the call is compiled for, and is accepted.
    fn refuses_generic_method_through_trait_value(
        &mut self,
        receiver: &Type,
        method: &str,
        member: &Type,
        span: Span,
    ) -> bool {
        let TypeKind::Function(function) = &member.kind else {
            return false;
        };
        if function.generics.is_none() {
            return false;
        }
        let Some(trait_name) = self.trait_value_name(receiver) else {
            return false;
        };
        let shown = crate::type_checker::diagnostics::shown_type_name(trait_name);
        self.report_error_with_help(
            DiagnosticCode::TypGenericMethodThroughTraitValue,
            format!(
                "the generic method `{method}` is called through a value of the trait \
                 `{shown}`, which has no body for every type argument"
            ),
            span,
            format!(
                "take the value as `<G implements {shown}>` so each call is compiled for its type"
            ),
        );
        true
    }

    /// Refuses `member`, the method `method` read in device code, when it
    /// declares type parameters of its own; whether it refused. A generic
    /// method is compiled on the host, once per type argument its calls
    /// bind.
    fn refuses_generic_method_in_device_code(
        &mut self,
        method: &str,
        member: &Type,
        span: Span,
        context: &Context,
    ) -> bool {
        let TypeKind::Function(function) = &member.kind else {
            return false;
        };
        if !context.in_gpu_function || function.generics.is_none() {
            return false;
        }
        self.report_error_with_help(
            DiagnosticCode::TarGpuCodeRestriction,
            format!(
                "the generic method `{method}` is called in device code, which compiles no \
                 copy per type argument"
            ),
            span,
            DEVICE_GENERIC_METHOD_HELP.to_string(),
        );
        true
    }

    /// The `hash()` a value of `obj_type` answers without declaring one: the
    /// hash derived from the parts `==` compares. `None` when the type declares
    /// its own, which is read like any other method.
    ///
    /// A value whose type spells a type parameter is answered where the
    /// parameter is pinned; one whose type writes `equals` without `hash` is
    /// refused, since no derived hash could agree with that equality, and so
    /// is one whose type holds itself, which a derived hash has no end to walk.
    fn derived_hash_member(
        &mut self,
        obj_type: &Type,
        span: Span,
        context: &Context,
    ) -> Option<Type> {
        if self.declares_hash_member(obj_type) {
            return None;
        }
        if !self.record_hash_requirement(obj_type, context) {
            if let Some(lacking) = self.type_lacking_hash(obj_type) {
                self.report_error_with_help(
                    lacking.code(),
                    lacking.message(),
                    span,
                    lacking.help(),
                );
                return Some(make_type(TypeKind::Error));
            }
        }
        Some(make_type(TypeKind::Function(Box::new(FunctionTypeData {
            generics: None,
            params: vec![],
            return_type: Some(Box::new(crate::ast::factory::type_expr_non_null(
                make_type(TypeKind::Int),
            ))),
        }))))
    }

    /// Whether a value of `obj_type` reads `hash` as a method its type, or
    /// the trait bounding it, declares.
    fn declares_hash_member(&self, obj_type: &Type) -> bool {
        match &obj_type.kind {
            TypeKind::Custom(name, _) => {
                self.type_declares_method(name, HASH_METHOD_NAME)
                    || self.trait_declares(name, HASH_METHOD_NAME)
            }
            TypeKind::Generic(_, bounds) => {
                bounds.entail(|bound| self.declares_hash_member(&bound.ty))
            }
            TypeKind::String => self.type_declares_method(STRING_TYPE_NAME, HASH_METHOD_NAME),
            TypeKind::List(_) => {
                self.type_declares_method(BuiltinCollectionKind::List.name(), HASH_METHOD_NAME)
            }
            TypeKind::Array(_, _) => {
                self.type_declares_method(BuiltinCollectionKind::Array.name(), HASH_METHOD_NAME)
            }
            _ => false,
        }
    }

    /// The definition a member of `type_name` is read through.
    ///
    /// Importing a type is what lets a file write its name; a value of it
    /// the file was handed (`let f = make(); f.v`), or one a literal built, is
    /// read through its own definition whether or not the name is imported
    /// here, as in Rust, Swift and TypeScript. Visibility of each member is
    /// still checked by the caller. `reads_a_value` is false when the type is
    /// named itself (`Tuple.of(..)`), which needs the name to be visible.
    pub(crate) fn member_definition<'a>(
        &'a self,
        type_name: &str,
        reads_a_value: bool,
        context: &'a Context,
    ) -> Option<&'a TypeDefinition> {
        self.resolve_visible_type(type_name, context).or_else(|| {
            if reads_a_value || BuiltinCollectionKind::from_name(type_name).is_some() {
                self.type_table.global_type_definitions.get(type_name)
            } else {
                None
            }
        })
    }

    /// Dispatches member access to the appropriate type definition handler with arity awareness.
    /// Returns Some with the result type, or None if no definition was found.
    #[allow(clippy::too_many_arguments)]
    ///
    /// `obj_type` is the receiver read at the type declaring the member;
    /// `receiver` is the receiver as written, which a trait's `Self` is read
    /// at.
    fn dispatch_type_definition_member(
        &mut self,
        (type_name, prop_name): (&str, &str),
        (obj_type, receiver): (&Type, &Type),
        type_args: &Option<Vec<TypeArgument>>,
        span: Span,
        context: &mut Context,
        call_arity: Option<usize>,
    ) -> Option<Type> {
        let reads_a_value = !matches!(obj_type.kind, TypeKind::Meta(_));
        let def_opt = self
            .member_definition(type_name, reads_a_value, context)
            .cloned();

        match def_opt {
            Some(TypeDefinition::Struct(def)) => Some(
                self.leading_read_type(obj_type, prop_name, reads_a_value)
                    .unwrap_or_else(|| {
                        self.infer_member_struct(
                            &def, type_name, prop_name, type_args, span, context,
                        )
                    }),
            ),
            Some(TypeDefinition::Class(def)) => Some(self.infer_member_class(
                &def,
                (type_name, prop_name),
                (type_args, receiver),
                span,
                context,
                call_arity,
            )),
            Some(TypeDefinition::Trait(trait_def)) => Some(self.infer_member_trait(
                (type_name, &trait_def),
                prop_name,
                (type_args, receiver),
                span,
                context,
            )),
            Some(TypeDefinition::Enum(enum_def)) => Some(self.infer_member_enum(
                (&enum_def, type_name, prop_name),
                (obj_type, type_args),
                span,
                context,
            )),
            Some(TypeDefinition::Generic(_)) | Some(TypeDefinition::Alias(_)) => None,
            None => {
                let modules = Self::modules_declaring_type(type_name);
                if !modules.is_empty() {
                    self.report_error_with_help(
                        DiagnosticCode::TypFieldNotFound,
                        format!("Type '{}' does not have members", spelled(obj_type)),
                        span,
                        format!(
                            "Consider importing '{}' to use {} methods",
                            modules[0], type_name
                        ),
                    );
                } else {
                    self.report_error(
                        DiagnosticCode::TypFieldNotFound,
                        format!("Type '{}' does not have members", spelled(obj_type)),
                        span,
                    );
                }
                Some(make_type(TypeKind::Error))
            }
        }
    }

    /// The module path `name` aliases, when it names a module alias rather
    /// than a binding: a local or parameter of the same name shadows the
    /// alias, as any inner name shadows an outer one.
    pub(crate) fn module_alias_in_scope(&self, name: &str, context: &Context) -> Option<String> {
        if context.resolve_info(name).is_some() {
            return None;
        }
        self.modules.aliased_module(name).map(str::to_string)
    }

    /// Whether the checked expression `obj` was read as a module alias. The
    /// decision is [`Self::module_alias_in_scope`]'s, made where the member
    /// access was checked, which records the alias itself as an identifier; a
    /// binding shadowing the alias is recorded at its own type instead. Every
    /// later reader — the checker's own and MIR lowering — asks here rather
    /// than looking the name up again, where the binding is no longer in scope.
    pub fn read_as_module_alias(&self, obj: &Expression) -> bool {
        let ExpressionKind::Identifier(name, _) = &obj.node else {
            return false;
        };
        self.modules.is_alias_in_any_module(name)
            && matches!(
                self.get_type(obj.id).map(|ty| &ty.kind),
                Some(TypeKind::Identifier)
            )
    }

    fn infer_member_module_alias(
        &mut self,
        _alias_name: &str,
        module_path: &str,
        obj: &Expression,
        prop: &Expression,
        span: Span,
        _context: &mut Context,
    ) -> Type {
        let prop_name = if let ExpressionKind::Identifier(name, _) = &prop.node {
            name.clone()
        } else {
            self.report_error(
                DiagnosticCode::TypFieldNotFound,
                "Member property must be an identifier".to_string(),
                prop.span,
            );
            return make_type(TypeKind::Error);
        };

        self.type_table
            .types
            .insert(obj.id, make_type(TypeKind::Identifier));

        // The module's own declaration first: the unqualified name may belong
        // to the program or to another import.
        let declared_by_module = self
            .modules
            .module_symbols
            .get(module_path)
            .and_then(|symbols| symbols.get(prop_name.as_str()))
            .cloned();
        if let Some(info) = declared_by_module.or_else(|| {
            self.type_table
                .global_scope
                .get(prop_name.as_str())
                .cloned()
        }) {
            self.record_declaration(prop.id, &prop_name, &info);
            self.note_must_use_callee(prop.id, &prop_name, &info);
            if declares_type_parameters(&info) && self.callee_expr_id != Some(prop.id) {
                self.refuse_generic_function_value(&prop_name, span);
                return make_type(TypeKind::Error);
            }
            if !self.check_visibility(&info.visibility, &info.module) {
                self.report_error(
                    DiagnosticCode::TypNameNotVisible,
                    format!("'{}' is not visible", prop_name),
                    span,
                );
                return make_type(TypeKind::Error);
            }
            return info.ty.clone();
        }

        self.report_error(
            DiagnosticCode::TypUndefinedName,
            format!("'{}' is not defined in module '{}'", prop_name, module_path),
            span,
        );
        make_type(TypeKind::Error)
    }

    pub(crate) fn extract_member_type_and_args(
        &mut self,
        obj_type: &Type,
        span: Span,
        context: &mut Context,
    ) -> (Option<String>, Option<Vec<TypeArgument>>) {
        match &obj_type.kind {
            TypeKind::String => (Some(STRING_TYPE_NAME.to_string()), None),
            TypeKind::List(elem) => (
                Some(BuiltinCollectionKind::List.name().to_string()),
                Some(vec![*elem.clone()]),
            ),
            TypeKind::Map(k, v) => (
                Some(BuiltinCollectionKind::Map.name().to_string()),
                Some(vec![*k.clone(), *v.clone()]),
            ),
            TypeKind::Set(elem) => (
                Some(BuiltinCollectionKind::Set.name().to_string()),
                Some(vec![*elem.clone()]),
            ),
            TypeKind::Array(elem, size) => (
                Some(BuiltinCollectionKind::Array.name().to_string()),
                Some(vec![*elem.clone(), *size.clone()]),
            ),
            TypeKind::Tuple(element_type_exprs) => {
                self.extract_tuple_member_type(element_type_exprs, span, context)
            }
            TypeKind::Custom(name, args) => (Some(name.clone()), args.clone()),
            TypeKind::Result(ok, err) => (
                Some(RESULT_TYPE_NAME.to_string()),
                Some(vec![*ok.clone(), *err.clone()]),
            ),
            TypeKind::Option(payload) => self.extract_optional_member_type(payload, span, context),
            TypeKind::Generic(_, bounds) if !bounds.is_empty() => {
                bounds.only().map_or((None, None), |bound| {
                    self.extract_constrained_generic_member_type(&bound.ty)
                })
            }
            TypeKind::Generic(name, _) => {
                self.report_error(
                    DiagnosticCode::TypGenericTypeStructure,
                    format!(
                        "Generic type '{}' without constraints has no known members",
                        name
                    ),
                    span,
                );
                (None, None)
            }
            _ => (None, None),
        }
    }

    /// Extracts member type info from a tuple type whose member is read at
    /// `span`.
    fn extract_tuple_member_type(
        &mut self,
        element_type_exprs: &[TypeArgument],
        span: Span,
        context: &mut Context,
    ) -> (Option<String>, Option<Vec<TypeArgument>>) {
        if element_type_exprs.is_empty() {
            return (None, None);
        }

        let resolved_types: Vec<Type> = element_type_exprs
            .iter()
            .map(|t| self.resolve_type_argument(t, context))
            .collect();
        let Some(first_type) = uniform_element_type(&resolved_types) else {
            return (None, None);
        };
        let [element, length] = tuple_class_arguments(
            self.create_type_argument(first_type.clone()),
            resolved_types.len(),
        );
        // The tuple class's methods are compiled per element type and length
        // like any generic class's, so the instantiation a call reaches is
        // recorded. A tuple's type does not spell its class, so one whose
        // element is a parameter of the body reading it is recorded for that
        // body, to be reached at each type the body is.
        let instance = [
            first_type.clone(),
            value_generic_marker_type(length.clone()),
        ];
        self.record_class_named_in_body((TUPLE_TYPE_NAME, &instance, Naming::Held), span, context);
        self.record_generic_class_instantiation(TUPLE_TYPE_NAME, instance.to_vec());
        (
            Some(TUPLE_TYPE_NAME.to_string()),
            Some(vec![element, length]),
        )
    }

    /// The owner and type arguments a member of the optional `payload?` is
    /// read on: the enum `T?` spells, at the payload. An optional's type does
    /// not spell that enum, so the instantiation a call reaches is recorded
    /// here, as a tuple's is, for its methods to be compiled at it. With no
    /// enum declared `@optional`, an optional has no members.
    fn extract_optional_member_type(
        &mut self,
        payload: &Type,
        span: Span,
        context: &Context,
    ) -> (Option<String>, Option<Vec<TypeArgument>>) {
        let Some(name) = self.optional_enum().map(|optional| optional.name.clone()) else {
            return (None, None);
        };
        let instance = [payload.clone()];
        self.record_class_named_in_body((&name, &instance, Naming::Held), span, context);
        self.record_generic_class_instantiation(&name, instance.to_vec());
        (
            Some(name),
            Some(vec![self.create_type_argument(payload.clone())]),
        )
    }

    /// Extracts member type from a constrained generic.
    fn extract_constrained_generic_member_type(
        &self,
        constraint: &Type,
    ) -> (Option<String>, Option<Vec<TypeArgument>>) {
        match &constraint.kind {
            TypeKind::Custom(name, args) => (Some(name.clone()), args.clone()),
            _ => (None, None),
        }
    }

    /// `kernel.barrier` is a zero-argument workgroup synchronization call. It
    /// types as a function taking no parameters and returning `void`, so
    /// `kernel.barrier()` checks like any other call and yields a void result.
    fn infer_member_kernel_barrier(&mut self) -> Type {
        ast_factory::make_type(TypeKind::Function(Box::new(FunctionTypeData {
            generics: None,
            params: vec![],
            return_type: Some(Box::new(ast_factory::type_expr_non_null(
                ast_factory::make_type(TypeKind::Void),
            ))),
        })))
    }

    fn infer_member_warp_shuffle_down(&mut self) -> Type {
        // shuffle_down(v: T, n: Int) -> T where T is a numeric type (int, i32, f32, etc.)
        // Return a marker function type; the actual polymorphic return type is inferred
        // in calls.rs::infer_function_call for warp shuffle_down calls.
        let int_type = ast_factory::make_type(TypeKind::Int);
        ast_factory::make_type(TypeKind::Function(Box::new(FunctionTypeData {
            generics: None,
            params: vec![
                Parameter {
                    name_span: Default::default(),
                    name: "value".to_string(),
                    typ: Box::new(ast_factory::type_expr_non_null(int_type.clone())),
                    guard: None,
                    default_value: None,
                    is_out: false,
                    residency: None,
                },
                Parameter {
                    name_span: Default::default(),
                    name: "offset".to_string(),
                    typ: Box::new(ast_factory::type_expr_non_null(int_type)),
                    guard: None,
                    default_value: None,
                    is_out: false,
                    residency: None,
                },
            ],
            return_type: Some(Box::new(ast_factory::type_expr_non_null(
                ast_factory::make_type(TypeKind::Int),
            ))),
        })))
    }

    fn infer_member_kernel_launch(&mut self) -> Type {
        let dim3_type = ast_factory::make_type(TypeKind::Custom("Dim3".to_string(), None));
        let dim3_expr = Box::new(ast_factory::type_expr_non_null(dim3_type.clone()));

        let future_void_type = ast_factory::make_type(TypeKind::Custom(
            "Future".to_string(),
            Some(vec![crate::ast::type_arguments::type_argument(
                ast_factory::make_type(TypeKind::Void),
            )]),
        ));

        ast_factory::make_type(TypeKind::Function(Box::new(FunctionTypeData {
            generics: None,
            params: vec![
                Parameter {
                    name_span: Default::default(),
                    name: "grid".to_string(),
                    typ: dim3_expr.clone(),
                    guard: None,
                    default_value: None,
                    is_out: false,
                    residency: None,
                },
                Parameter {
                    name_span: Default::default(),
                    name: "block".to_string(),
                    typ: dim3_expr,
                    guard: None,
                    default_value: None,
                    is_out: false,
                    residency: None,
                },
            ],
            return_type: Some(Box::new(ast_factory::type_expr_non_null(future_void_type))),
        })))
    }

    /// The shorter vector the leading read `prop_name` of a value of
    /// `obj_type` gives ([`leading_vector_read`]): `v.xyz` of a `Vec4<f32>`
    /// is a `Vec3<f32>`. `None` for a read of the type itself, or of any
    /// other member.
    fn leading_read_type(
        &self,
        obj_type: &Type,
        prop_name: &str,
        reads_a_value: bool,
    ) -> Option<Type> {
        if !reads_a_value {
            return None;
        }
        let definitions = &self.type_table.global_type_definitions;
        leading_vector_read(&obj_type.kind, prop_name, definitions).map(|read| make_type(read.ty))
    }

    fn infer_member_struct(
        &mut self,
        def: &crate::type_checker::context::StructDefinition,
        type_name: &str,
        prop_name: &str,
        type_args: &Option<Vec<TypeArgument>>,
        span: Span,
        _context: &mut Context,
    ) -> Type {
        if let Some((_, field_type, visibility)) =
            def.fields.iter().find(|(n, _, _)| n == prop_name)
        {
            if !self.check_visibility(visibility, &def.module) {
                self.report_error(
                    DiagnosticCode::TypNameNotVisible,
                    format!("Field '{}' is not visible", prop_name),
                    span,
                );
                return make_type(TypeKind::Error);
            }

            if let Some(generics) = &def.generics {
                if let Some(type_args) = type_args {
                    if generics.len() == type_args.len() {
                        let mut mapping = HashMap::new();
                        for (param, arg_expr) in generics.iter().zip(type_args.iter()) {
                            let arg_type = self
                                .extract_type_from_argument(arg_expr)
                                .unwrap_or(make_type(TypeKind::Error));
                            mapping.insert(param.name.clone(), arg_type);
                        }
                        return self.substitute_type(field_type, &mapping);
                    }
                }
            }

            return field_type.clone();
        }

        self.report_struct_field_not_found(def, type_name, prop_name, type_args, span);
        make_type(TypeKind::Error)
    }

    /// Refuses `prop_name`, which no field of the struct `type_name`,
    /// defined `def`, is. A compiler-known vector's refusal says what it
    /// reads ([`vector_members_help`]) rather than offering the nearest
    /// field, which a swizzle would be renamed into at another type.
    fn report_struct_field_not_found(
        &mut self,
        def: &crate::type_checker::context::StructDefinition,
        type_name: &str,
        prop_name: &str,
        type_args: &Option<Vec<TypeArgument>>,
        span: Span,
    ) {
        let message = format!(
            "Type '{}' has no field '{}'",
            crate::type_checker::diagnostics::shown_type_name(type_name),
            prop_name
        );
        if written_vec_dim(type_name, type_args.as_deref()).is_some() {
            let help = vector_members_help(def, type_name);
            self.report_error_with_help(DiagnosticCode::TypFieldNotFound, message, span, help);
            return;
        }
        let candidates: Vec<&str> = def.fields.iter().map(|(n, _, _)| n.as_str()).collect();
        if let Some(suggestion) = find_best_match(prop_name, &candidates) {
            self.report_error_with_help_and_optional_repair(
                DiagnosticCode::TypFieldNotFound,
                message,
                span,
                format!("Did you mean '{}'?", suggestion),
                RepairRequest::rename(span.start, span.end, prop_name, &suggestion),
            );
        } else {
            self.report_error(DiagnosticCode::TypFieldNotFound, message, span);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn infer_member_class(
        &mut self,
        def: &crate::type_checker::context::ClassDefinition,
        (name, prop_name): (&str, &str),
        (type_args, self_type): (&Option<Vec<TypeArgument>>, &Type),
        span: Span,
        context: &mut Context,
        call_arity: Option<usize>,
    ) -> Type {
        let pinned = if def.generics.is_some() && type_args.is_some() {
            self.build_class_method_mapping(def, name, type_args)
        } else {
            HashMap::new()
        };
        let receiver = make_type(TypeKind::Custom(name.to_string(), type_args.clone()));
        self.record_receiver_method_sites(name, prop_name, &pinned, &receiver, span, context);
        self.record_trait_method_call_in((name, prop_name), type_args.as_deref(), span, context);
        self.record_self_method_requirement(name, prop_name, context);

        let lookup = MemberLookup {
            name,
            prop_name,
            type_args,
            span,
        };
        if let Some(ty) = self.search_class_hierarchy(def, &lookup, call_arity.is_some(), context) {
            return ty;
        }

        if let Some(ty) =
            self.infer_member_class_trait_fallback((name, prop_name), type_args, self_type, span)
        {
            return ty;
        }

        self.report_class_member_not_found(name, prop_name, type_args, context, span, call_arity)
    }

    /// The type of the member `lookup` names, searched from `def` up its
    /// `extends` chain. A class may keep a field and a method of one name, in
    /// one class or in two along the chain: a member that is called reaches
    /// the method, `x.count()`, and a member read without a call reaches the
    /// field, `x.count`. Each falls back to the other kind when the chain
    /// declares only that one — a call through a field of function type, or
    /// a method read as a value, which the caller refuses.
    fn search_class_hierarchy(
        &mut self,
        def: &ClassDefinition,
        lookup: &MemberLookup,
        called: bool,
        context: &mut Context,
    ) -> Option<Type> {
        let chain = self.class_chain_mappings(def, lookup.name, lookup.type_args, context);
        if called {
            self.lookup_chain_methods(&chain, lookup, context)
                .or_else(|| self.lookup_chain_fields(&chain, lookup, context))
        } else {
            self.lookup_chain_fields(&chain, lookup, context)
                .or_else(|| self.lookup_chain_methods(&chain, lookup, context))
        }
    }

    fn lookup_chain_methods(
        &mut self,
        chain: &[(ClassDefinition, HashMap<String, Type>)],
        lookup: &MemberLookup,
        context: &mut Context,
    ) -> Option<Type> {
        (chain.iter()).find_map(|(class_def, mapping)| {
            self.lookup_class_method(class_def, lookup, mapping, context)
        })
    }

    fn lookup_chain_fields(
        &mut self,
        chain: &[(ClassDefinition, HashMap<String, Type>)],
        lookup: &MemberLookup,
        context: &mut Context,
    ) -> Option<Type> {
        (chain.iter()).find_map(|(class_def, mapping)| {
            self.lookup_class_field(class_def, lookup, mapping, context)
        })
    }

    /// `def` and every class its `extends` chain reaches, nearest first, each
    /// with the binding of its generic parameters the receiver's type
    /// arguments give it. A circular chain, which is refused elsewhere, ends
    /// at the first class it reaches a second time.
    fn class_chain_mappings(
        &mut self,
        def: &ClassDefinition,
        name: &str,
        type_args: &Option<Vec<TypeArgument>>,
        context: &Context,
    ) -> Vec<(ClassDefinition, HashMap<String, Type>)> {
        let mapping = self.build_class_method_mapping(def, name, type_args);
        let mut chain = vec![(def.clone(), mapping)];
        while let Some((child, child_mapping)) = chain.last() {
            let Some(base_def) = self.base_class_definition(child, context) else {
                break;
            };
            if chain.iter().any(|(seen, _)| seen.name == base_def.name) {
                break;
            }
            let mapping = self
                .base_class_mapping(child, &base_def, child_mapping)
                .unwrap_or_else(|| self.build_class_method_mapping(&base_def, name, type_args));
            chain.push((base_def, mapping));
        }
        chain
    }

    fn base_class_definition(
        &self,
        class_def: &ClassDefinition,
        context: &Context,
    ) -> Option<ClassDefinition> {
        let base_class_name = class_def.base_class.as_ref()?;
        let def = context
            .resolve_type_definition(base_class_name)
            .or_else(|| self.type_table.global_type_definitions.get(base_class_name))?;
        let TypeDefinition::Class(c) = def else {
            return None;
        };
        Some(c.clone())
    }

    /// The base class's generic parameters bound to the arguments the child's
    /// `extends` clause gives them, resolved through the child's own bindings.
    ///
    /// `class Child extends Base<String>` binds `Base`'s `T` to `String` though
    /// the child carries no parameter of its own, and `class Child<U> extends
    /// Base<List<U>>` at `U = String` binds it to `List<String>` — so a method
    /// the child inherits returns the type the clause pins rather than the
    /// parameter the parent wrote it against. `None` when the clause names no
    /// arguments, or names a count the parent's parameters do not account for:
    /// there is nothing to bind in either case.
    fn base_class_mapping(
        &self,
        child: &crate::type_checker::context::ClassDefinition,
        base: &crate::type_checker::context::ClassDefinition,
        child_mapping: &std::collections::HashMap<String, Type>,
    ) -> Option<std::collections::HashMap<String, Type>> {
        let declared = child.base_class_args.as_ref()?;
        let generics = base.generics.as_ref()?;
        if declared.len() != generics.len() {
            return None;
        }
        let writer_parameters = child.generics.as_deref().unwrap_or_default();
        Some(
            (generics.iter().zip(declared))
                .filter(|(_, arg)| {
                    !names_an_unpinned_parameter(arg, writer_parameters, child_mapping)
                })
                .map(|(param, arg)| (param.name.clone(), apply_generic_sub(arg, child_mapping)))
                .collect(),
        )
    }

    fn lookup_class_field(
        &mut self,
        search_class_def: &ClassDefinition,
        &MemberLookup {
            name,
            prop_name,
            span,
            ..
        }: &MemberLookup,
        mapping: &HashMap<String, Type>,
        context: &mut Context,
    ) -> Option<Type> {
        search_class_def
            .fields
            .iter()
            .find(|(n, _)| n == prop_name)
            .cloned()
            .map(|(_, field_info)| {
                if !self.check_member_visibility(
                    &field_info.visibility,
                    &search_class_def.name,
                    context.current_class.as_deref(),
                    Some(name),
                ) {
                    self.report_error(
                        DiagnosticCode::TypNameNotVisible,
                        format!(
                            "Field '{}' of class '{}' is {:?} and cannot be accessed from here",
                            prop_name,
                            crate::type_checker::diagnostics::shown_type_name(
                                &search_class_def.name
                            ),
                            field_info.visibility
                        ),
                        span,
                    );
                    make_type(TypeKind::Error)
                } else if mapping.is_empty() {
                    field_info.ty.clone()
                } else {
                    self.substitute_type(&field_info.ty, mapping)
                }
            })
    }

    fn lookup_class_method(
        &mut self,
        search_class_def: &ClassDefinition,
        &MemberLookup {
            name,
            prop_name,
            span,
            ..
        }: &MemberLookup,
        mapping: &HashMap<String, Type>,
        context: &mut Context,
    ) -> Option<Type> {
        search_class_def
            .methods
            .get(prop_name)
            .cloned()
            .map(|method_info| {
                // Reject calling static methods on instances
                if method_info.is_static {
                    self.report_error(DiagnosticCode::TypStaticMethodRestriction,
                        format!(
                            "Static method '{}' cannot be called on an instance. Use '{}.{}()' instead.",
                            prop_name, search_class_def.name, prop_name
                        ),
                        span,
                    );
                    return make_type(TypeKind::Error);
                }

                if !self.check_member_visibility(
                    &method_info.visibility,
                    &search_class_def.name,
                    context.current_class.as_deref(),
                    Some(name),
                ) {
                    self.report_error(DiagnosticCode::TypNameNotVisible,
                        format!(
                            "Method '{}' of class '{}' is {:?} and cannot be accessed from here",
                            prop_name, search_class_def.name, method_info.visibility
                        ),
                        span,
                    );
                    make_type(TypeKind::Error)
                } else {
                    self.build_class_method_type(&method_info, mapping)
                }
            })
    }

    fn build_class_method_mapping(
        &mut self,
        search_class_def: &crate::type_checker::context::ClassDefinition,
        name: &str,
        type_args: &Option<Vec<TypeArgument>>,
    ) -> std::collections::HashMap<String, Type> {
        let mut mapping = std::collections::HashMap::new();
        if let Some(generics) = &search_class_def.generics {
            if let Some(type_args) = type_args {
                if generics.len() == type_args.len() {
                    for (param, arg_expr) in generics.iter().zip(type_args.iter()) {
                        let arg_ty = self.generic_arg_to_mapping_type(arg_expr);
                        mapping.insert(param.name.clone(), arg_ty);
                    }
                } else {
                    let orig_generics_opt = self
                        .type_table
                        .global_type_definitions
                        .get(name)
                        .and_then(|td| {
                            if let TypeDefinition::Class(cd) = td {
                                cd.generics.as_ref()
                            } else {
                                None
                            }
                        })
                        .cloned();
                    if let Some(orig_generics) = orig_generics_opt {
                        for base_generic in generics.iter() {
                            if let Some(idx) = orig_generics
                                .iter()
                                .position(|g| g.name == base_generic.name)
                            {
                                if let Some(arg_expr) = type_args.get(idx) {
                                    let arg_ty = self.generic_arg_to_mapping_type(arg_expr);
                                    mapping.insert(base_generic.name.clone(), arg_ty);
                                }
                            }
                        }
                    }
                }
            }
        }
        mapping
    }

    /// Convert a single generic-instantiation argument expression into the
    /// `Type` that lives in the substitution map. Type arguments come back as
    /// their own `Type`; value arguments (e.g. an integer literal for a
    /// const-size slot) are wrapped in the value-generic marker so that
    /// `substitute_value_generic` can recover the original argument later
    /// when it rewrites size-position names.
    fn generic_arg_to_mapping_type(&self, arg_expr: &TypeArgument) -> Type {
        if let Ok(arg_type) = self.extract_type_from_argument(arg_expr) {
            return arg_type;
        }
        crate::type_checker::generics::value_generic_marker_type(arg_expr.clone())
    }

    #[allow(clippy::too_many_arguments)]
    fn report_class_member_not_found(
        &mut self,
        name: &str,
        prop_name: &str,
        type_args: &Option<Vec<TypeArgument>>,
        context: &mut Context,
        span: Span,
        call_arity: Option<usize>,
    ) -> Type {
        if let Some(help) = self.walk_instead_of_position(name, prop_name, type_args) {
            self.report_error_with_help(
                DiagnosticCode::TypFieldNotFound,
                format!(
                    "Type '{}' has no field or method '{}'",
                    crate::type_checker::diagnostics::shown_type_name(name),
                    prop_name
                ),
                span,
                help,
            );
            return make_type(TypeKind::Error);
        }

        let member_candidates =
            inherited_member_candidates(name, context, &self.type_table.global_type_definitions);

        // Try synonym-based suggestions first (with arity preference if available)
        if let Some(suggestion) =
            member_hints::suggest_member(prop_name, &member_candidates, call_arity)
        {
            self.report_error_with_help_and_optional_repair(
                DiagnosticCode::TypFieldNotFound,
                format!(
                    "Type '{}' has no field or method '{}'",
                    crate::type_checker::diagnostics::shown_type_name(name),
                    prop_name
                ),
                span,
                format!("Did you mean '{}'?", suggestion),
                RepairRequest::rename(span.start, span.end, prop_name, &suggestion),
            );
        } else if let Some(iteration_help) = member_hints::suggest_iteration_help(
            prop_name,
            &member_candidates,
            name,
            self.type_is_iterable(name, context),
        ) {
            let message = format!(
                "Type '{}' has no field or method '{}'",
                crate::type_checker::diagnostics::shown_type_name(name),
                prop_name
            );
            match self.key_accessor_repair(name, prop_name, type_args, span) {
                Some(repair) => self.report_error_with_help_and_repair(
                    DiagnosticCode::TypFieldNotFound,
                    message,
                    span,
                    iteration_help,
                    repair,
                ),
                None => self.report_error_with_help(
                    DiagnosticCode::TypFieldNotFound,
                    message,
                    span,
                    iteration_help,
                ),
            }
        } else {
            self.report_error(
                DiagnosticCode::TypFieldNotFound,
                format!(
                    "Type '{}' has no field or method '{}'",
                    crate::type_checker::diagnostics::shown_type_name(name),
                    prop_name
                ),
                span,
            );
        }
        make_type(TypeKind::Error)
    }

    /// The help for a read by position, `prop_name`, on a receiver a `for`
    /// loop walks through its iterator: its elements have no positions. `None`
    /// for any other member, and for a receiver read by position.
    fn walk_instead_of_position(
        &self,
        name: &str,
        prop_name: &str,
        type_args: &Option<Vec<TypeArgument>>,
    ) -> Option<String> {
        if !member_hints::reads_by_position(prop_name) {
            return None;
        }
        let receiver = make_type(TypeKind::Custom(name.to_string(), type_args.clone()));
        match self.iteration_plan(&receiver)? {
            IterationPlan::Indexed(_) => None,
            IterationPlan::Protocol(walk) => Some(member_hints::walk_instead_of_position_help(
                prop_name,
                crate::type_checker::diagnostics::shown_type_name(name),
                walk.entries.is_some(),
            )),
        }
    }

    /// The repair that replaces a key accessor with iterating the receiver.
    ///
    /// The help offered alongside it applies to any iterable, but deleting the
    /// accessor is only *the same sequence* on a receiver whose own iteration
    /// already yields its keys. That is decided here from the receiver's
    /// structure — two type arguments, the first of which is what iterating it
    /// produces — so a keyed collection is repaired and a list, whose iteration
    /// yields its elements rather than its positions, is not. Nothing about
    /// this test names a library type.
    fn key_accessor_repair(
        &mut self,
        name: &str,
        prop_name: &str,
        type_args: &Option<Vec<TypeArgument>>,
        span: Span,
    ) -> Option<RepairRequest> {
        if prop_name != member_hints::KEY_ACCESSOR {
            return None;
        }
        let args = type_args.as_ref()?;
        let [key_argument, _] = args.as_slice() else {
            return None;
        };
        let key_type = self.extract_type_from_argument(key_argument).ok()?;
        let receiver = make_type(TypeKind::Custom(name.to_string(), Some(args.clone())));
        if self.get_iterable_element_type(&receiver, span).kind != key_type.kind {
            return None;
        }
        Some(RepairRequest::DropIteratorAccessor {
            access_start: span.start,
            access_end: span.end,
            accessor: prop_name.to_string(),
        })
    }

    fn build_class_method_type(
        &mut self,
        method_info: &crate::type_checker::context::MethodInfo,
        mapping: &std::collections::HashMap<String, Type>,
    ) -> Type {
        let params: Vec<Parameter> = method_info
            .params
            .iter()
            .enumerate()
            .map(|(i, (pname, ty))| {
                let substituted_ty = if mapping.is_empty() {
                    ty.clone()
                } else {
                    self.substitute_type(ty, mapping)
                };
                Parameter {
                    name_span: Default::default(),
                    name: pname.clone(),
                    typ: Box::new(self.create_type_expression(substituted_ty)),
                    guard: method_info.param_guard(i),
                    default_value: None,
                    is_out: method_info.is_param_out(i),
                    residency: None,
                }
            })
            .collect();

        let return_type_expr = if matches!(method_info.return_type.kind, TypeKind::Void) {
            None
        } else {
            let substituted_ret = if mapping.is_empty() {
                method_info.return_type.clone()
            } else {
                self.substitute_type(&method_info.return_type, mapping)
            };
            Some(Box::new(self.create_type_expression(substituted_ret)))
        };

        make_type(TypeKind::Function(Box::new(FunctionTypeData {
            generics: self.method_generics(method_info, mapping),
            params,
            return_type: return_type_expr,
        })))
    }

    /// The type parameters `method` declares itself, spelled as a function
    /// type declares them, with their bounds read at the receiver's
    /// `mapping`; `None` for a method that declares none. A call binds them
    /// as it binds a generic function's.
    fn method_generics(
        &self,
        method: &crate::type_checker::context::MethodInfo,
        mapping: &HashMap<String, Type>,
    ) -> Option<Vec<Expression>> {
        if method.generics.is_empty() {
            return None;
        }
        let generics = method
            .generics
            .iter()
            .map(|generic| {
                self.generic_parameter_expression(
                    &crate::type_checker::context::GenericDefinition {
                        name: generic.name.clone(),
                        bounds: generic
                            .bounds
                            .map_types(|bound| self.substitute_type(bound, mapping)),
                    },
                )
            })
            .collect();
        Some(generics)
    }

    /// A class receiver's method a trait default it inherits supplies —
    /// directly, from a parent trait, or through a base class — chosen in the
    /// order [`resolve_method_source`] states and typed at what the clauses
    /// from the receiver up to the declaring trait pin that trait's parameters.
    /// Without a default, the trait's abstract declaration types the call: an
    /// abstract class may leave a trait method to its concrete descendants.
    ///
    /// [`resolve_method_source`]: crate::type_checker::context::resolve_method_source
    fn infer_member_class_trait_fallback(
        &mut self,
        (name, prop_name): (&str, &str),
        type_args: &Option<Vec<TypeArgument>>,
        self_type: &Type,
        span: Span,
    ) -> Option<Type> {
        let definitions = &self.type_table.global_type_definitions;
        let default = inherited_trait_default(definitions, name, prop_name)
            .or_else(|| inherited_trait_requirement(definitions, name, prop_name))?;
        let (trait_name, method_info) = (default.trait_name.to_string(), default.info.clone());
        let receiver_mapping = self.build_receiver_mapping(name, type_args);
        let supertypes = self.declaring_types_above(name, &receiver_mapping);
        let pins = pins_of(&supertypes, &trait_name)
            .cloned()
            .unwrap_or_default();
        let Some(pins) = self.pins_at_receiver(pins, (prop_name, &method_info), self_type, span)
        else {
            return Some(make_type(TypeKind::Error));
        };
        Some(self.build_method_type(&method_info, &pins))
    }

    fn build_receiver_mapping(
        &mut self,
        name: &str,
        type_args: &Option<Vec<TypeArgument>>,
    ) -> std::collections::HashMap<String, Type> {
        let mut m = std::collections::HashMap::new();
        if let Some(orig_generics) =
            self.type_table
                .global_type_definitions
                .get(name)
                .and_then(|td| {
                    if let TypeDefinition::Class(cd) = td {
                        cd.generics.clone()
                    } else {
                        None
                    }
                })
        {
            if let Some(type_args) = type_args {
                for (gen, arg_expr) in orig_generics.iter().zip(type_args.iter()) {
                    let arg_type = self
                        .extract_type_from_argument(arg_expr)
                        .unwrap_or(make_type(TypeKind::Error));
                    m.insert(gen.name.clone(), arg_type);
                }
            }
        }
        m
    }

    /// What a method declared on `declaring` reads its signature through when
    /// called on a `receiver_trait` receiver pinned at `pinned`: the receiver's
    /// own pins, or those the parent-trait clauses carry up to `declaring`.
    fn trait_method_pins(
        &self,
        receiver_trait: &str,
        declaring: &str,
        pinned: HashMap<String, Type>,
    ) -> HashMap<String, Type> {
        if declaring == receiver_trait {
            return pinned;
        }
        let supertypes = self.declaring_types_above(receiver_trait, &pinned);
        pins_of(&supertypes, declaring).cloned().unwrap_or_default()
    }

    fn build_method_type(
        &mut self,
        method_info: &crate::type_checker::context::MethodInfo,
        receiver_mapping: &std::collections::HashMap<String, Type>,
    ) -> Type {
        let substitute = |ty: &Type| -> Type {
            if receiver_mapping.is_empty() {
                ty.clone()
            } else {
                self.substitute_type(ty, receiver_mapping)
            }
        };

        let params: Vec<Parameter> = method_info
            .params
            .iter()
            .enumerate()
            .map(|(i, (pname, ty))| Parameter {
                name_span: Default::default(),
                name: pname.clone(),
                typ: Box::new(self.create_type_expression(substitute(ty))),
                guard: method_info.param_guard(i),
                default_value: None,
                is_out: method_info.is_param_out(i),
                residency: None,
            })
            .collect();

        let return_type_expr = if matches!(method_info.return_type.kind, TypeKind::Void) {
            None
        } else {
            Some(Box::new(self.create_type_expression(substitute(
                &method_info.return_type,
            ))))
        };

        make_type(TypeKind::Function(Box::new(FunctionTypeData {
            generics: self.method_generics(method_info, receiver_mapping),
            params,
            return_type: return_type_expr,
        })))
    }

    fn infer_member_trait(
        &mut self,
        (name, trait_def): (&str, &crate::type_checker::context::TraitDefinition),
        prop_name: &str,
        (type_args, self_type): (&Option<Vec<TypeArgument>>, &Type),
        span: Span,
        context: &mut Context,
    ) -> Type {
        let pinned = self.build_trait_method_mapping(trait_def, type_args);
        self.record_method_pinning_sites(name, prop_name, &pinned, span, context);
        self.record_trait_method_call_in((name, prop_name), type_args.as_deref(), span, context);
        let mut to_check: Vec<String> = vec![name.to_string()];
        let mut visited = std::collections::HashSet::new();
        while let Some(t_name) = to_check.pop() {
            if !visited.insert(t_name.clone()) {
                continue;
            }
            let (method_info, parent_traits) = if t_name == name {
                (
                    trait_def.methods.get(prop_name).cloned(),
                    trait_def.parent_traits.clone(),
                )
            } else {
                match self.type_table.global_type_definitions.get(&t_name) {
                    Some(TypeDefinition::Trait(d)) => {
                        (d.methods.get(prop_name).cloned(), d.parent_traits.clone())
                    }
                    _ => continue,
                }
            };
            if let Some(method_info) = method_info {
                let pins = self.trait_method_pins(name, &t_name, pinned);
                let Some(pins) =
                    self.pins_at_receiver(pins, (prop_name, &method_info), self_type, span)
                else {
                    return make_type(TypeKind::Error);
                };
                return self.build_method_type(&method_info, &pins);
            }
            to_check.extend(parent_traits);
        }

        let all_methods = self.collect_trait_methods_for_access(name);
        if let Some(suggestion) = find_best_match(prop_name, &all_methods) {
            self.report_error_with_help_and_optional_repair(
                DiagnosticCode::TypFieldNotFound,
                format!(
                    "Trait '{}' has no method '{}'",
                    crate::type_checker::diagnostics::shown_type_name(name),
                    prop_name
                ),
                span,
                format!("Did you mean '{}'?", suggestion),
                RepairRequest::rename(span.start, span.end, prop_name, &suggestion),
            );
        } else {
            self.report_error(
                DiagnosticCode::TypFieldNotFound,
                format!(
                    "Trait '{}' has no method '{}'",
                    crate::type_checker::diagnostics::shown_type_name(name),
                    prop_name
                ),
                span,
            );
        }
        make_type(TypeKind::Error)
    }

    /// What a trait-typed receiver's type arguments pin the trait's own
    /// parameters to, e.g. `T` to `Pt` for a receiver of type `Op<Pt>`.
    fn build_trait_method_mapping(
        &mut self,
        trait_def: &crate::type_checker::context::TraitDefinition,
        type_args: &Option<Vec<TypeArgument>>,
    ) -> HashMap<String, Type> {
        let (Some(generics), Some(args)) = (&trait_def.generics, type_args) else {
            return HashMap::new();
        };
        if generics.len() != args.len() {
            return HashMap::new();
        }
        generics
            .iter()
            .zip(args)
            .map(|(param, arg)| (param.name.clone(), self.generic_arg_to_mapping_type(arg)))
            .collect()
    }

    fn collect_trait_methods_for_access(&mut self, name: &str) -> Vec<&str> {
        let mut methods: Vec<&str> = Vec::new();
        let mut all_to_check = vec![name];
        let mut all_visited = std::collections::HashSet::new();
        while let Some(t_name) = all_to_check.pop() {
            if !all_visited.insert(t_name) {
                continue;
            }
            if let Some(TypeDefinition::Trait(td)) =
                self.type_table.global_type_definitions.get(t_name)
            {
                methods.extend(td.methods.keys().map(|s| s.as_str()));
                all_to_check.extend(td.parent_traits.iter().map(|s| s.as_str()));
            }
        }
        methods
    }

    /// Report a member the enum `name` does not declare.
    ///
    /// An optional is read as its payload so often that a member of the
    /// payload asked of the optional is the usual slip, so its report names
    /// the forms that reach the payload.
    fn report_missing_enum_member(
        &mut self,
        name: &str,
        prop_name: &str,
        obj_type: &Type,
        span: Span,
    ) {
        if matches!(obj_type.kind, TypeKind::Option(_)) {
            let shown = spelled(obj_type);
            self.report_error_with_help(
                DiagnosticCode::TypFieldNotFound,
                format!("Type '{shown}' has no member '{prop_name}'"),
                span,
                format!(
                    "the value inside a '{shown}' is read once it is known to be present: \
                     `if let Some(v) = x`, a `match`, or `x ?? fallback`"
                ),
            );
            return;
        }
        self.report_error(
            DiagnosticCode::TypFieldNotFound,
            format!(
                "Enum '{}' has no method '{}'",
                crate::type_checker::diagnostics::shown_type_name(name),
                prop_name
            ),
            span,
        );
    }

    /// The type of the method `prop_name` of the enum `name`, read on a
    /// receiver of `obj_type` whose type arguments are `type_args`: an
    /// optional's are its payload, which its type does not spell as the enum's.
    fn infer_member_enum(
        &mut self,
        (enum_def, name, prop_name): (&crate::type_checker::context::EnumDefinition, &str, &str),
        (obj_type, type_args): (&Type, &Option<Vec<TypeArgument>>),
        span: Span,
        context: &mut Context,
    ) -> Type {
        let Some(method_info) = enum_def.methods.get(prop_name) else {
            self.report_missing_enum_member(name, prop_name, obj_type, span);
            return make_type(TypeKind::Error);
        };
        if !self.enum_method_is_visible(method_info, name, prop_name, span, context) {
            return make_type(TypeKind::Error);
        }

        let generic_mapping = self.build_enum_method_generic_mapping(enum_def, type_args);
        self.record_method_pinning_sites(name, prop_name, &generic_mapping, span, context);

        let params = self.build_enum_method_params(method_info, &generic_mapping);
        let return_type_expr = self.build_enum_method_return_type(method_info, &generic_mapping);

        make_type(TypeKind::Function(Box::new(FunctionTypeData {
            generics: self.method_generics(method_info, &generic_mapping),
            params,
            return_type: return_type_expr,
        })))
    }

    /// Whether the code being checked may call `prop_name` on enum `name`,
    /// reporting the refusal when it may not.
    ///
    /// The rule is a class method's: a `private` method is reachable only from
    /// the enum's own methods, whose bodies are checked inside the enum's scope.
    fn enum_method_is_visible(
        &mut self,
        method_info: &crate::type_checker::context::MethodInfo,
        name: &str,
        prop_name: &str,
        span: Span,
        context: &Context,
    ) -> bool {
        if self.check_member_visibility(
            &method_info.visibility,
            name,
            context.current_class.as_deref(),
            Some(name),
        ) {
            return true;
        }
        self.report_error(
            DiagnosticCode::TypNameNotVisible,
            format!(
                "Method '{}' of enum '{}' is {:?} and cannot be accessed from here",
                prop_name,
                crate::type_checker::diagnostics::shown_type_name(name),
                method_info.visibility
            ),
            span,
        );
        false
    }

    /// Builds a generic type mapping for an enum method.
    fn build_enum_method_generic_mapping(
        &mut self,
        enum_def: &crate::type_checker::context::EnumDefinition,
        type_args: &Option<Vec<crate::ast::TypeArgument>>,
    ) -> HashMap<String, Type> {
        let mut mapping = HashMap::new();
        if let (Some(args), Some(generics)) = (type_args, &enum_def.generics) {
            if generics.len() == args.len() {
                for (param, arg_expr) in generics.iter().zip(args.iter()) {
                    let arg_type = self
                        .extract_type_from_argument(arg_expr)
                        .unwrap_or(make_type(TypeKind::Error));
                    mapping.insert(param.name.clone(), arg_type);
                }
            }
        }
        mapping
    }

    /// Builds parameters for an enum method.
    fn build_enum_method_params(
        &mut self,
        method_info: &crate::type_checker::context::MethodInfo,
        mapping: &HashMap<String, Type>,
    ) -> Vec<Parameter> {
        method_info
            .params
            .iter()
            .enumerate()
            .map(|(i, (pname, ty))| {
                let substituted_ty = if mapping.is_empty() {
                    ty.clone()
                } else {
                    self.substitute_type(ty, mapping)
                };
                Parameter {
                    name_span: Default::default(),
                    name: pname.clone(),
                    typ: Box::new(self.create_type_expression(substituted_ty)),
                    guard: method_info.param_guard(i),
                    default_value: None,
                    is_out: method_info.is_param_out(i),
                    residency: None,
                }
            })
            .collect()
    }

    /// Builds the return type expression for an enum method.
    fn build_enum_method_return_type(
        &mut self,
        method_info: &crate::type_checker::context::MethodInfo,
        mapping: &HashMap<String, Type>,
    ) -> Option<Box<crate::ast::Expression>> {
        if matches!(method_info.return_type.kind, TypeKind::Void) {
            None
        } else {
            let substituted_ret = if mapping.is_empty() {
                method_info.return_type.clone()
            } else {
                self.substitute_type(&method_info.return_type, mapping)
            };
            Some(Box::new(self.create_type_expression(substituted_ret)))
        }
    }

    /// Refuses the static method `method` of the class `class` called through
    /// an instantiation of the class (`Box<int>.seven()`): a static method has
    /// one body whatever the class is instantiated at, so the type arguments
    /// select nothing.
    fn report_static_call_through_instantiation(&mut self, class: &str, method: &str, span: Span) {
        self.report_error_with_help(
            DiagnosticCode::TypStaticMethodRestriction,
            format!(
                "Static method '{method}' is called through an instantiation of '{class}', \
                 but a static method has one body whatever the class is instantiated at"
            ),
            span,
            format!("call it through the class itself: `{class}.{method}()`"),
        );
    }

    fn infer_member_meta(
        &mut self,
        inner_type: &Type,
        prop_name: &str,
        span: Span,
        context: &mut Context,
    ) -> Type {
        let TypeKind::Custom(name, _) = &inner_type.kind else {
            self.report_error(
                DiagnosticCode::TypFieldNotFound,
                format!(
                    "Type '{}' does not have static members",
                    spelled(inner_type)
                ),
                span,
            );
            return make_type(TypeKind::Error);
        };

        let def_opt = self.resolve_visible_type(name, context).cloned();

        if let Some(TypeDefinition::Enum(def)) = &def_opt {
            // First try to resolve as a variant (variants take precedence)
            if def.variants.contains_key(prop_name) {
                // Naming a variant is the use site of an enum, so a deprecated enum
                // warns here rather than at a call.
                self.warn_if_deprecated(name, span);
                return self
                    .infer_member_enum_variant_from_meta(name, prop_name, inner_type, def, span);
            }

            // Then try to resolve as a static method
            if let Some(method_info) = def.methods.get(prop_name) {
                if method_info.is_static {
                    // Check visibility
                    if !self.check_member_visibility(
                        &method_info.visibility,
                        name,
                        context.current_class.as_deref(),
                        None,
                    ) {
                        self.report_error(
                            DiagnosticCode::TypNameNotVisible,
                            format!(
                                "Static method '{}' is {} and cannot be accessed",
                                prop_name,
                                match method_info.visibility {
                                    MemberVisibility::Private => "Private",
                                    MemberVisibility::Protected => "Protected",
                                    _ => "inaccessible",
                                }
                            ),
                            span,
                        );
                        return make_type(TypeKind::Error);
                    }

                    // Build the function type for the static method (no receiver)
                    let params = method_info
                        .params
                        .iter()
                        .map(|(param_name, ty)| Parameter {
                            name_span: Default::default(),
                            name: param_name.clone(),
                            typ: Box::new(self.create_type_expression(ty.clone())),
                            guard: None,
                            default_value: None,
                            is_out: false,
                            residency: None,
                        })
                        .collect();

                    let member = make_type(TypeKind::Function(Box::new(FunctionTypeData {
                        generics: self.method_generics(method_info, &HashMap::new()),
                        params,
                        return_type: Some(Box::new(
                            self.create_type_expression(method_info.return_type.clone()),
                        )),
                    })));
                    if self.refuses_generic_method_in_device_code(prop_name, &member, span, context)
                    {
                        return make_type(TypeKind::Error);
                    }
                    return member;
                }
            }

            // No variant or static method found
            self.warn_if_deprecated(name, span);
            return self
                .infer_member_enum_variant_from_meta(name, prop_name, inner_type, def, span);
        }

        if let Some(TypeDefinition::Class(_)) = &def_opt {
            // Walk the inheritance chain to find the static method using visibility-checked resolution
            let resolver = |name: &str| self.resolve_visible_type(name, context).cloned();
            if let Some((defining_class_name, method_info)) =
                self.find_static_method_in_chain_with_resolver(name, prop_name, &resolver)
            {
                if method_info.is_static {
                    if let TypeKind::Custom(_, Some(args)) = &inner_type.kind {
                        if !args.is_empty() {
                            self.report_static_call_through_instantiation(name, prop_name, span);
                            return make_type(TypeKind::Error);
                        }
                    }
                    // Check visibility
                    if !self.check_member_visibility(
                        &method_info.visibility,
                        &defining_class_name,
                        context.current_class.as_deref(),
                        None, // No receiver object for static method access
                    ) {
                        self.report_error(
                            DiagnosticCode::TypNameNotVisible,
                            format!(
                                "Static method '{}' is {} and cannot be accessed",
                                prop_name,
                                match method_info.visibility {
                                    MemberVisibility::Private => "Private",
                                    MemberVisibility::Protected => "Protected",
                                    _ => "inaccessible",
                                }
                            ),
                            span,
                        );
                        return make_type(TypeKind::Error);
                    }

                    // Build the function type for the static method (no receiver)
                    let params = method_info
                        .params
                        .iter()
                        .map(|(param_name, ty)| Parameter {
                            name_span: Default::default(),
                            name: param_name.clone(),
                            typ: Box::new(self.create_type_expression(ty.clone())),
                            guard: None,
                            default_value: None,
                            is_out: false,
                            residency: None,
                        })
                        .collect();

                    let member = make_type(TypeKind::Function(Box::new(FunctionTypeData {
                        generics: self.method_generics(&method_info, &HashMap::new()),
                        params,
                        return_type: Some(Box::new(
                            self.create_type_expression(method_info.return_type.clone()),
                        )),
                    })));
                    if self.refuses_generic_method_in_device_code(prop_name, &member, span, context)
                    {
                        return make_type(TypeKind::Error);
                    }
                    return member;
                } else {
                    self.report_error(DiagnosticCode::TypNotCallable,
                        format!(
                            "Cannot call instance method '{}' on type (did you mean to create an instance?)",
                            prop_name
                        ),
                        span,
                    );
                    return make_type(TypeKind::Error);
                }
            }
        }

        self.report_error(
            DiagnosticCode::TypFieldNotFound,
            format!("Type '{}' does not have static members", name),
            span,
        );
        make_type(TypeKind::Error)
    }

    /// Handles enum variant access from a meta type.
    fn infer_member_enum_variant_from_meta(
        &mut self,
        enum_name: &str,
        prop_name: &str,
        inner_type: &Type,
        def: &crate::type_checker::context::EnumDefinition,
        span: Span,
    ) -> Type {
        if def.has_unresolved_payload(prop_name) {
            return make_type(TypeKind::Error);
        }
        if let Some(variant_types) = def.variants.get(prop_name) {
            let type_args = if let TypeKind::Custom(_, args) = &inner_type.kind {
                args.clone()
            } else {
                None
            };

            if variant_types.is_empty() && self.is_optional_enum(enum_name) {
                return self.optional_at(type_args.as_deref());
            }
            if variant_types.is_empty() {
                // A payload-less variant carries no value to infer the enum's
                // arguments from, so it leaves each one open, as a variant
                // carrying a payload leaves those its payload does not name.
                let type_args = type_args.or_else(|| self.open_type_arguments(def));
                return make_type(TypeKind::Custom(enum_name.to_string(), type_args));
            }

            let variant_types_clone = variant_types.clone();
            return self.infer_member_enum_variant(
                enum_name,
                &variant_types_clone,
                def,
                &type_args,
            );
        }

        let candidates: Vec<&str> = def.variants.keys().map(|s| s.as_str()).collect();
        if let Some(suggestion) = find_best_match(prop_name, &candidates) {
            self.report_error_with_help_and_optional_repair(
                DiagnosticCode::TypEnumVariant,
                format!(
                    "Enum '{}' has no variant '{}'",
                    crate::type_checker::diagnostics::shown_type_name(enum_name),
                    prop_name
                ),
                span,
                format!("Did you mean '{}'?", suggestion),
                RepairRequest::rename(span.start, span.end, prop_name, &suggestion),
            );
        } else {
            self.report_error(
                DiagnosticCode::TypEnumVariant,
                format!(
                    "Enum '{}' has no variant '{}'",
                    crate::type_checker::diagnostics::shown_type_name(enum_name),
                    prop_name
                ),
                span,
            );
        }
        make_type(TypeKind::Error)
    }

    /// The type arguments of the enum `def` with every one left open, or
    /// `None` for an enum that declares no parameter.
    fn open_type_arguments(
        &self,
        def: &crate::type_checker::context::EnumDefinition,
    ) -> Option<Vec<TypeArgument>> {
        let generics = def.generics.as_ref()?;
        let open = (generics.iter())
            .map(|generic| self.create_type_argument(type_open_argument(&generic.name)));
        Some(open.collect())
    }

    fn infer_member_enum_variant(
        &mut self,
        name: &str,
        variant_types: &[Type],
        def: &crate::type_checker::context::EnumDefinition,
        type_args: &Option<Vec<TypeArgument>>,
    ) -> Type {
        let substituted_variant_types =
            self.substitute_variant_types(variant_types, def, type_args);
        let params = self.build_variant_params(&substituted_variant_types);
        let (fn_generics, return_type_args) = self.build_variant_generics(def, type_args);
        let returned = if self.is_optional_enum(name) {
            self.optional_at(return_type_args.as_deref())
        } else {
            make_type(TypeKind::Custom(name.to_string(), return_type_args))
        };

        make_type(TypeKind::Function(Box::new(FunctionTypeData {
            generics: fn_generics,
            params,
            return_type: Some(Box::new(self.create_type_expression(returned))),
        })))
    }

    /// Whether `enum_name` is the enum marked `@optional`.
    fn is_optional_enum(&self, enum_name: &str) -> bool {
        self.optional_enum()
            .is_some_and(|optional| optional.name == enum_name)
    }

    /// The optional at `type_args`, the one argument the enum marked
    /// `@optional` takes, spelled `T?` as every optional is. A variant reached
    /// with no argument written is the absent placeholder `None` is, which
    /// takes its payload from the place it flows into.
    fn optional_at(&self, type_args: Option<&[TypeArgument]>) -> Type {
        let payload = type_args
            .and_then(<[_]>::first)
            .and_then(|argument| self.extract_type_from_argument(argument).ok())
            .unwrap_or_else(|| make_type(TypeKind::Void));
        make_type(TypeKind::Option(Box::new(payload)))
    }

    fn substitute_variant_types(
        &mut self,
        variant_types: &[Type],
        def: &crate::type_checker::context::EnumDefinition,
        type_args: &Option<Vec<TypeArgument>>,
    ) -> Vec<Type> {
        if let Some(generics) = &def.generics {
            if let Some(args) = type_args {
                if generics.len() == args.len() {
                    let mut mapping = HashMap::new();
                    for (param, arg_expr) in generics.iter().zip(args.iter()) {
                        let arg_type = self
                            .extract_type_from_argument(arg_expr)
                            .unwrap_or(make_type(TypeKind::Error));
                        mapping.insert(param.name.clone(), arg_type);
                    }
                    return variant_types
                        .iter()
                        .map(|t| self.substitute_type(t, &mapping))
                        .collect();
                }
            }
        }
        variant_types.to_vec()
    }

    fn build_variant_params(&self, substituted_variant_types: &[Type]) -> Vec<Parameter> {
        substituted_variant_types
            .iter()
            .enumerate()
            .map(|(i, t)| Parameter {
                name_span: Default::default(),
                name: format!("arg{}", i),
                typ: Box::new(self.create_type_expression(t.clone())),
                guard: None,
                default_value: None,
                is_out: false,
                residency: None,
            })
            .collect()
    }

    /// The declaration of the type parameter `generic`, written back as the
    /// syntax that declares it, its bounds after their shared keyword.
    fn generic_parameter_expression(
        &self,
        generic: &crate::type_checker::context::GenericDefinition,
    ) -> Expression {
        let kind = generic
            .bounds
            .iter()
            .next()
            .map_or(TypeDeclarationKind::None, |bound| bound.kind);
        let written = generic
            .bounds
            .iter()
            .map(|bound| self.create_type_expression(bound.ty.clone()))
            .collect();
        ast_factory::generic_type_expression(ast_factory::identifier(&generic.name), written, kind)
    }

    fn build_variant_generics(
        &self,
        def: &crate::type_checker::context::EnumDefinition,
        type_args: &Option<Vec<TypeArgument>>,
    ) -> (Option<Vec<Expression>>, Option<Vec<TypeArgument>>) {
        if type_args.is_none() {
            if let Some(generics) = &def.generics {
                let gen_exprs: Vec<Expression> = generics
                    .iter()
                    .map(|g| self.generic_parameter_expression(g))
                    .collect();
                let ret_args: Vec<TypeArgument> = generics
                    .iter()
                    .map(|g| {
                        self.create_type_argument(make_type(TypeKind::Generic(
                            g.name.clone(),
                            g.bounds.clone(),
                        )))
                    })
                    .collect();
                return (Some(gen_exprs), Some(ret_args));
            }
        }
        (None, type_args.clone())
    }
}

/// Every field and method reachable on `start`, walking the `extends` chain.
///
/// Taking the definitions as an argument rather than reading them through the
/// checker keeps the borrow to the tables themselves, so the caller can still
/// report a diagnostic while holding the candidates.
fn inherited_member_candidates<'a>(
    start: &'a str,
    context: &'a Context,
    global_definitions: &'a HashMap<String, TypeDefinition>,
) -> Vec<MemberCandidate<'a>> {
    let mut candidates: Vec<MemberCandidate<'a>> = Vec::new();
    let mut class_name = start;
    // A circular `extends` chain is reported before this point, but the report
    // does not stop the walk, so revisiting a class would collect its members
    // forever.
    let mut visited: std::collections::HashSet<&str> = std::collections::HashSet::new();
    while visited.insert(class_name) {
        let definition = context
            .resolve_type_definition(class_name)
            .or_else(|| global_definitions.get(class_name));
        let Some(TypeDefinition::Class(class_definition)) = definition else {
            break;
        };
        for (field_name, _) in &class_definition.fields {
            candidates.push(MemberCandidate::field(field_name));
        }
        for (method_name, method_info) in &class_definition.methods {
            candidates.push(MemberCandidate::method(
                method_name,
                method_info.params.len(),
            ));
        }
        let Some(base_name) = &class_definition.base_class else {
            break;
        };
        class_name = base_name.as_str();
    }
    candidates
}

/// The help a method read as a value is refused with.
const METHOD_VALUE_HELP: &str =
    "call it, or wrap the call in a lambda to hand it on as a value: `fn() int: obj.method()`";

/// True when `obj_type` is a map: it is indexed by its key, whatever the key's
/// type, so a range there names an entry rather than a slice.
pub(crate) fn is_indexed_by_key(obj_type: &Type) -> bool {
    matches!(
        &obj_type.kind,
        TypeKind::Custom(name, _)
            if BuiltinCollectionKind::from_name(name.as_str()) == Some(BuiltinCollectionKind::Map)
    )
}

/// Whether `member` is a method declaring type parameters of its own.
fn is_generic_method(member: &Type) -> bool {
    matches!(
        &member.kind,
        TypeKind::Function(function)
            if function.generics.as_ref().is_some_and(|generics| !generics.is_empty())
    )
}
