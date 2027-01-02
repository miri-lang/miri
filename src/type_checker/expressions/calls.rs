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

use crate::ast::factory as ast_factory;
use crate::ast::factory::make_type;
use crate::ast::formatter::expression_text;
use crate::ast::gpu_wire::{device_aggregate, is_device_lane_vector};
use crate::ast::math_intrinsic::MathIntrinsic;
use crate::ast::type_arguments::{rewritten, TypeArgKind, ValueArg};
use crate::ast::types::{
    is_gpu_context_type, shuffle_offset_past_every_subgroup, vec_type_dim, BuiltinCollectionKind,
    Type, TypeKind, MAX_SUBGROUP_LANES,
};
use crate::ast::*;
use crate::diagnostics::DiagnosticCode;
use crate::diagnostics::RepairRequest;
use crate::error::syntax::Span;
use crate::type_checker::binding_refinement::PlaceUse;
use crate::type_checker::call_instantiation::{type_arguments_noun, GenericCall, ParameterBound};
use crate::type_checker::context::{
    resolve_method_source, Context, MethodSource, PassBody, TypeDefinition,
};
use crate::type_checker::diagnostics::spelled;
use crate::type_checker::expressions::collections::value_spelling;
use crate::type_checker::field_bindings::group_fields;
use crate::type_checker::function_analysis::{DeviceRefusal, FunctionValueHolder, NestedCapture};
use crate::type_checker::instantiation_limits::instantiation_argument;
use crate::type_checker::instantiation_requirements::{free_function_owner, GenericBodyId};
use crate::type_checker::launch_rules::called_kernel;
use crate::type_checker::open_slots::OpenSlots;
use crate::type_checker::statements::declarations::field_initialization::must_be_set;
use crate::type_checker::type_mismatch::{worded_sides, MismatchExtras, TypeSides};
use crate::type_checker::utils::is_zero_fillable_element;
use crate::type_checker::vector_reads::{self, widening_past_its_fields};
use crate::type_checker::DeclaredFunction;
use crate::type_checker::{CalleeKind, TypeChecker};
use std::collections::{BTreeSet, HashMap};

mod argument_guards;
pub(crate) use argument_guards::written_constant;
mod argument_literals;
mod componentwise_math;
mod device_callees;
mod device_exchange;
mod out_arguments;
mod out_marks;
mod struct_type_arguments;

pub(in crate::type_checker::expressions) use argument_literals::leaves_its_elements_to_the_declaration;
use argument_literals::ArgumentSlot;
pub(crate) use device_callees::DeviceCallee;
pub(crate) use out_arguments::lends_holder_of_taken;
use out_arguments::CallPlaces;
use out_marks::parameter_label;

/// A call's arguments once inferred: the positional ones in the order they
/// are written, and the named ones by name with the span each is written at.
type InferredArguments<'a> = (
    Vec<(&'a Expression, Type)>,
    HashMap<String, (&'a Expression, Type, Span)>,
);

impl TypeChecker {
    /// Infers the return type of a function or constructor call, then marks
    /// the call checked in the record of `out` arguments: every argument it
    /// binds to an `out` parameter is recorded by then.
    pub(crate) fn infer_call(
        &mut self,
        func: &Expression,
        args: &CallArguments,
        span: Span,
        context: &mut Context,
        call_id: usize,
    ) -> Type {
        self.note_launched_kernel_call(func, context);
        let result = self.infer_call_and_arguments(func, args, span, context, call_id);
        self.out_arguments.mark_checked(call_id);
        if !matches!(result.kind, TypeKind::Error) {
            self.refuse_undeclared_out_marks(func, args, call_id);
        }
        result
    }

    /// Infers the return type of a function or constructor call.
    ///
    /// Handles positional and named arguments, generic type inference,
    /// struct/class constructors via `Meta` types, and argument validation.
    fn infer_call_and_arguments(
        &mut self,
        func: &Expression,
        args: &CallArguments,
        span: Span,
        context: &mut Context,
        call_id: usize,
    ) -> Type {
        if let ExpressionKind::Member(receiver, _) = &func.node {
            self.note_receiver_field(receiver, context);
        }

        // `g.slice(range)` on a gpu-resident binding is a partial readback, not a
        // normal method call — recognize it before member resolution (which would
        // reject `slice` as an unknown Array method).
        if let Some(slice_ty) = self.try_infer_gpu_slice_call(func, args, span, context) {
            return slice_ty;
        }

        // Method-form calls on a gpu-resident receiver in host context
        // (`g.element_at(i)`, `g.contains(x)`, `g.set(i, v)`, ...) would dispatch
        // to CPU class methods against the stale host copy, silently returning or
        // writing wrong data. Reject every buffer-touching method here, mirroring
        // the index-form gate in `infer_index`; only the sanctioned readback
        // methods (`length`/`slice`/`reduce`) are allowed through.
        if let Some(result) = self.reject_gpu_resident_method_call(func, span, context) {
            return result;
        }

        // Set call_site_arity when func is a member access, bare or with type
        // arguments written after it (`b.make<String>()`): it tells member
        // inference the member is called, not read as a value, and sharpens
        // its suggestions.
        let is_member_callee = match &func.node {
            ExpressionKind::Member(..) => true,
            ExpressionKind::GenericType(base, _, _)
            | ExpressionKind::TypeDeclaration(base, _, _, _) => {
                matches!(base.node, ExpressionKind::Member(..))
            }
            _ => false,
        };
        let prev_arity = if is_member_callee {
            self.call_site_arity.replace(args.len())
        } else {
            None
        };

        // A call may write its type arguments out — `f<int>(x)`. That spelling
        // parses as a generic type reference wrapping the name, and inferred as
        // written it is a type, which makes the call look like a construction:
        // no function is resolved, so nothing records which instantiation the
        // call reaches and it falls through to the shared body.
        let callee = self.called_function_expression(func, context);
        let func = callee.expression;
        // The name a call calls: the identifier itself, or the member named
        // after a module alias (`m.f`).
        let called_name = match &func.node {
            ExpressionKind::Member(_, property) => property.id,
            _ => func.id,
        };
        let outer_callee = self.callee_expr_id.replace(called_name);
        let func_type = self.infer_expression(func, context);
        self.callee_expr_id = outer_callee;

        // Restore call_site_arity after member-access inference completes.
        // Use prev_arity to handle nested cases correctly.
        self.call_site_arity = prev_arity;

        // Compile-time bounds checking for methods marked with @index_bounds_check.
        // Must run AFTER infer_expression to avoid re-inferring module alias receivers.
        self.check_method_index_bounds(func, args, span, context);

        // Process arguments. A literal among them is built at the type the
        // call declares for it: the collection a constructor builds, the
        // payload a variant constructor stores it at, or the parameter it is
        // passed for.
        let literals = self.argument_literals(callee, &func_type, context);
        let outer_literal = context.declared_literal.take();
        let (positional_args, named_args) = self.infer_call_arguments(args, &literals, context);
        context.declared_literal = outer_literal;

        if !context.in_gpu_function {
            if self.exchanges_its_arguments(func) {
                if self.refuse_device_exchange(args, context) {
                    return make_type(TypeKind::Error);
                }
            } else {
                self.reject_gpu_resident_call_args(func, args, context);
            }
        }
        self.check_launch_call(func, args, context);
        self.refuse_unlaunched_kernel_call(func, args, (call_id, span), context);

        let callable = matches!(func_type.kind, TypeKind::Function(_) | TypeKind::Meta(_));

        let result_type = self.infer_call_dispatch(
            &func_type,
            callee,
            args,
            &positional_args,
            named_args,
            span,
            context,
            call_id,
        );
        let compared = positional_args.iter().map(|(_, ty)| ty);
        self.record_rendered_walks(called_name, compared, span, context);
        let compared = positional_args.iter().map(|(_, ty)| ty);
        self.refuse_uncomparable_assertion(called_name, compared, span, context);

        // Warn when the call target is deprecated. A class instantiation is a
        // call whose target resolves to a meta type, so this covers construction
        // of a deprecated class as well as a call to a deprecated function.
        if callable {
            let declared = (Self::call_func_name(func))
                .filter(|_| called_function_value(func, context).is_none());
            if let Some(name) = declared {
                self.warn_if_deprecated(name, span);
            }
        }

        if context.in_gpu_function && callable {
            self.check_gpu_call_types(func, &positional_args, call_id, context);
        } else if callable && context.enclosing_pass_body() == Some(PassBody::Forall) {
            self.note_launched_callee(func, call_id, context);
        }
        self.record_elements_cloned(&result_type, span, context);

        if context.in_gpu_function {
            self.reject_optional_result_in_device_code(func, &result_type, span);
            return self.narrow_gpu_math_result(func, &positional_args, result_type);
        }

        result_type
    }

    /// Infer each of a call's `args`, a literal among them built at the type
    /// `literals` declares for its position, and sort them into the
    /// positional ones in order and the named ones by name.
    ///
    /// A literal passed where the callee declares a type parameter is
    /// inferred last, at the type the other arguments bind that parameter
    /// to, so the order the arguments are written in does not decide it.
    fn infer_call_arguments<'a>(
        &mut self,
        args: &'a [Expression],
        literals: &argument_literals::ArgumentLiterals<'_>,
        context: &mut Context,
    ) -> InferredArguments<'a> {
        let mut positional_args = Vec::with_capacity(args.len());
        let mut named_args = HashMap::with_capacity(args.len());
        for arg in args {
            match &arg.node {
                ExpressionKind::NamedArgument(name, value) => {
                    if named_args.contains_key(name) {
                        self.report_error(
                            DiagnosticCode::TypArgumentCountMismatch,
                            format!("Duplicate argument '{}'", name),
                            arg.span,
                        );
                    } else {
                        let slot = ArgumentSlot::Named(name);
                        let ty = self.infer_argument_unless_waiting(value, literals, slot, context);
                        named_args.insert(name.clone(), (value.as_ref(), ty, arg.span));
                    }
                }
                _ => {
                    if !named_args.is_empty() {
                        self.report_error(
                            DiagnosticCode::TypArgumentOrderError,
                            "Positional arguments cannot follow named arguments".to_string(),
                            arg.span,
                        );
                    }
                    let slot = ArgumentSlot::Positional(positional_args.len());
                    let ty = self.infer_argument_unless_waiting(arg, literals, slot, context);
                    positional_args.push((arg, ty));
                }
            }
        }
        context.declared_literal = None;
        self.infer_waiting_arguments(
            args,
            literals,
            &mut positional_args,
            &mut named_args,
            context,
        );
        let settled = |ty: Option<Type>| ty.unwrap_or_else(|| make_type(TypeKind::Error));
        let positional_args = (positional_args.into_iter())
            .map(|(value, ty)| (value, settled(ty)))
            .collect();
        let named_args = (named_args.into_iter())
            .map(|(name, (value, ty, span))| (name, (value, settled(ty), span)))
            .collect();
        (positional_args, named_args)
    }

    /// Infer each argument left `None` because it waits for the others, in
    /// the order `args` writes them, at the type the others bind its
    /// parameter to.
    fn infer_waiting_arguments<'a>(
        &mut self,
        args: &'a [Expression],
        literals: &argument_literals::ArgumentLiterals<'_>,
        positional_args: &mut [(&'a Expression, Option<Type>)],
        named_args: &mut HashMap<String, (&'a Expression, Option<Type>, Span)>,
        context: &mut Context,
    ) {
        let waiting = positional_args.iter().any(|(_, ty)| ty.is_none())
            || named_args.values().any(|(_, ty, _)| ty.is_none());
        if !waiting {
            return;
        }
        let bound = self.bound_by_inferred_arguments(literals, positional_args, named_args);
        for (position, (value, ty)) in positional_args.iter_mut().enumerate() {
            if ty.is_none() {
                let slot = ArgumentSlot::Positional(position);
                let declared = self.declared_once_bound(literals, slot, &bound, context);
                *ty = Some(self.infer_expression_at(value, declared, context));
            }
        }
        for arg in args {
            let ExpressionKind::NamedArgument(name, _) = &arg.node else {
                continue;
            };
            let Some((value, ty @ None, _)) = named_args.get_mut(name) else {
                continue;
            };
            let slot = ArgumentSlot::Named(name);
            let declared = self.declared_once_bound(literals, slot, &bound, context);
            *ty = Some(self.infer_expression_at(value, declared, context));
        }
    }

    /// Infer `value`, written at `slot`, at the type `literals` declares for
    /// it — unless it is a literal waiting for the call's other arguments to
    /// bind the type parameter its parameter names, which is left `None`.
    fn infer_argument_unless_waiting(
        &mut self,
        value: &Expression,
        literals: &argument_literals::ArgumentLiterals<'_>,
        slot: ArgumentSlot<'_>,
        context: &mut Context,
    ) -> Option<Type> {
        if literals.waits_for_binding(slot) && self.waits_for_the_other_arguments(value, context) {
            return None;
        }
        context.declared_literal = literals.at(slot);
        Some(self.infer_expression(value, context))
    }

    /// The positions of the parameters a method's `attribute` names, in the
    /// order its argument lists them (`@index_range_check("start, end")`), or
    /// None when the method carries no such marker.
    ///
    /// Borrows the type definition rather than cloning it: the definition owns
    /// the class's whole method table, and this is consulted per method call.
    fn attribute_param_positions(
        &self,
        (type_name, reads_a_value): (&str, bool),
        method_name: &str,
        attribute: &str,
        context: &Context,
    ) -> Option<Vec<usize>> {
        // Read through the definition the call itself resolved the method
        // in: a value's own, imported or not.
        let definition = self.member_definition(type_name, reads_a_value, context)?;
        let TypeDefinition::Class(class_def) = definition else {
            return None;
        };
        let method_info = class_def.methods.get(method_name)?;
        let named = method_info
            .attributes
            .iter()
            .find(|attr| attr.name == attribute)?
            .argument
            .as_deref()?;
        named
            .split(',')
            .map(|param| {
                method_info
                    .params
                    .iter()
                    .position(|(name, _)| name == param.trim())
            })
            .collect()
    }

    /// Rejects a call inside device code whose result is an optional value.
    ///
    /// The device has no tagged-union representation, so an optional cannot be
    /// lowered for it. Catching the call here reports the offending source line;
    /// left to the backend it surfaces instead as an internal error naming a MIR
    /// aggregate kind, which says nothing about the program that caused it.
    fn reject_optional_result_in_device_code(
        &mut self,
        func: &Expression,
        result_type: &Type,
        span: Span,
    ) {
        if !matches!(result_type.kind, TypeKind::Option(_)) {
            return;
        }
        let target = Self::call_func_name(func).unwrap_or("this call");
        self.report_error_with_help(
            DiagnosticCode::TarGpuCodeRestriction,
            format!(
                "'{target}' returns an optional value, which cannot be represented in device code"
            ),
            span,
            "compute the value on the host and pass the result into the kernel, or call a form \
             that returns a plain value"
                .to_string(),
        );
    }

    /// Extracts the bare function name from a call target that is either a
    /// direct identifier (`abs`) or a module member (`M.abs`).
    /// The body a call through `func` answers the requirements of: the free
    /// function the name resolved to where it was written — bare, through a
    /// module alias (`C.lt`) or under an import alias (`{lt as L}`) — keyed by
    /// the module declaring it and the name it is declared under. A method's
    /// requirements are keyed by the type that declares it and answered where
    /// the receiver's type arguments are known, and a local holding a function
    /// value names no declaration; neither has a body here.
    fn free_function_body(&self, func: &Expression) -> Option<GenericBodyId> {
        let named = if let ExpressionKind::Member(_, member) = &func.node {
            member.as_ref()
        } else {
            func
        };
        let declared = self.declared_callee(named.id)?;
        Some((free_function_owner(&declared.module), declared.name.clone()))
    }

    /// The body a call through `func`, a method read off a receiver of a
    /// class, enum or trait type, answers the requirements of: the type
    /// declaring the body the receiver runs, paired with the method's name.
    /// Only a generic call asks, so the requirements answered are those of the
    /// method's own type parameters; its owner's are answered through the
    /// receiver. `None` for any other callee, and for a receiver of a type
    /// parameter.
    fn method_body(&self, func: &Expression) -> Option<GenericBodyId> {
        let ExpressionKind::Member(receiver, member) = &func.node else {
            return None;
        };
        let ExpressionKind::Identifier(method, _) = &member.node else {
            return None;
        };
        let TypeKind::Custom(type_name, _) = &self.get_type(receiver.id)?.kind else {
            return None;
        };
        let definitions = &self.type_table.global_type_definitions;
        let declaring = match definitions.get(type_name)? {
            TypeDefinition::Class(_) => {
                match resolve_method_source(definitions, type_name, method)? {
                    MethodSource::Declared { class, .. }
                    | MethodSource::AbstractOnly { class, .. } => class,
                    MethodSource::Default(default) => default.trait_name,
                }
            }
            TypeDefinition::Enum(_) | TypeDefinition::Trait(_) => type_name.as_str(),
            TypeDefinition::Struct(_) | TypeDefinition::Generic(_) | TypeDefinition::Alias(_) => {
                return None
            }
        };
        Some((declaring.to_string(), method.clone()))
    }

    /// What the receiver of the method call `func` binds the parameters of
    /// `body`'s declaring type to, as the receiver's own call to the method
    /// pins them ([`Self::bodies_run_for`]): so the site the call's own type
    /// parameters are pinned at names the whole copy the call reaches, the
    /// owner's arguments included. Empty for a call with no receiver.
    fn receiver_bound(&self, func: &Expression, body: &GenericBodyId) -> HashMap<String, Type> {
        let ExpressionKind::Member(receiver, _) = &func.node else {
            return HashMap::new();
        };
        let Some(receiver_type) = self.get_type(receiver.id) else {
            return HashMap::new();
        };
        let TypeKind::Custom(type_name, arguments) = &receiver_type.kind else {
            return HashMap::new();
        };
        let definitions = &self.type_table.global_type_definitions;
        let parameters = (definitions.get(type_name))
            .and_then(TypeDefinition::generics)
            .unwrap_or_default();
        let substitution: HashMap<String, Type> = (parameters.iter())
            .zip(arguments.iter().flatten())
            .filter_map(|(parameter, argument)| {
                Some((parameter.name.clone(), instantiation_argument(argument)?))
            })
            .collect();
        (self.bodies_run_for(type_name, &body.1, &substitution, receiver_type))
            .into_iter()
            .find_map(|(run, pins)| (run == *body).then_some(pins))
            .unwrap_or_default()
    }

    fn call_func_name(func: &Expression) -> Option<&str> {
        match &func.node {
            ExpressionKind::Identifier(name, _) => Some(name.as_str()),
            ExpressionKind::Member(_, func_expr) => match &func_expr.node {
                ExpressionKind::Identifier(func_name, _) => Some(func_name.as_str()),
                _ => None,
            },
            _ => None,
        }
    }

    /// The math intrinsic a call to `func` lowers to, decided exactly as MIR
    /// lowering decides it: the callee — a bare name, or a member of a module
    /// alias (`M.abs`) — must be declared `intrinsic` and carry the name of a
    /// [`MathIntrinsic`]. The declaration decides, not the module that holds
    /// it, so a plain function that shares an intrinsic's name keeps its own
    /// signature and a user module's `intrinsic fn` types like the standard
    /// library's.
    fn math_intrinsic_callee(&self, func: &Expression) -> Option<MathIntrinsic> {
        let callee = if let ExpressionKind::Member(obj, prop) = &func.node {
            if !self.read_as_module_alias(obj) {
                return None;
            }
            &**prop
        } else {
            func
        };
        let ExpressionKind::Identifier(name, _) = &callee.node else {
            return None;
        };
        (self.callee_kind(callee.id) == CalleeKind::Intrinsic)
            .then(|| MathIntrinsic::from_name(name))
            .flatten()
    }

    /// Inside a GPU kernel, a math intrinsic declared to return `float` (f64)
    /// narrows to f32 when any argument is f32. WGSL on Metal has no enable
    /// directive for 64-bit scalars, so an un-narrowed f64 result forces
    /// `SHADER_F64` and mismatches the surrounding f32 storage. Recording the
    /// narrowed type here (not only at MIR lowering) lets nested intrinsics
    /// such as `log2(log2(x))` observe an f32 argument for the outer call.
    /// Mirrors the arg scan in `mir::lowering::helpers::gpu_math_return_type`.
    fn narrow_gpu_math_result(
        &self,
        func: &Expression,
        positional_args: &[(&Expression, Type)],
        result: Type,
    ) -> Type {
        if !matches!(result.kind, TypeKind::Float | TypeKind::F64) {
            return result;
        }
        if self.math_intrinsic_callee(func).is_none() {
            return result;
        }
        if positional_args
            .iter()
            .any(|(_, ty)| ty.kind == TypeKind::F32)
        {
            return Type::new(TypeKind::F32, result.span);
        }
        result
    }

    /// The expression a call targets, with a written-out generic spelling of a
    /// function name unwrapped to the name, and the type arguments it writes.
    ///
    /// Only a name that is a function is unwrapped. `List<int>()` wraps a type,
    /// and there the spelling really is what is being constructed.
    fn called_function_expression<'e>(
        &self,
        func: &'e Expression,
        context: &Context,
    ) -> CalledFunction<'e> {
        let unwrapped = CalledFunction {
            expression: func,
            type_arguments: None,
        };
        let (base, type_arguments) = if let ExpressionKind::GenericType(base, _, _) = &func.node {
            (base, None)
        } else if let ExpressionKind::TypeDeclaration(base, arguments, _, _) = &func.node {
            (base, arguments.as_deref())
        } else {
            return unwrapped;
        };
        // A method call writing explicit type arguments — `obj.f<T>()` — calls
        // the member, and its written arguments bind the method's own
        // parameters as a generic function's do.
        let Some(name) = self.function_name_written(base, context) else {
            return match (&base.node, type_arguments) {
                (ExpressionKind::Member(..), Some(_)) => CalledFunction {
                    expression: base,
                    type_arguments,
                },
                _ => unwrapped,
            };
        };
        let names_a_function = self
            .type_table
            .global_scope
            .get(name)
            .is_some_and(|info| matches!(info.ty.kind, TypeKind::Function(_)));
        if !names_a_function {
            return unwrapped;
        }
        CalledFunction {
            expression: base,
            type_arguments,
        }
    }

    /// The name a callee written as `name` or as `Alias.name` — a function
    /// reached through a module alias — spells.
    fn function_name_written<'e>(
        &self,
        callee: &'e Expression,
        context: &Context,
    ) -> Option<&'e str> {
        if let ExpressionKind::Identifier(name, _) = &callee.node {
            return Some(name);
        }
        let ExpressionKind::Member(owner, member) = &callee.node else {
            return None;
        };
        let ExpressionKind::Identifier(alias, _) = &owner.node else {
            return None;
        };
        let ExpressionKind::Identifier(name, _) = &member.node else {
            return None;
        };
        self.module_alias_in_scope(alias, context)
            .map(|_| name.as_str())
    }

    /// Dispatches to function or constructor call based on the function type.
    #[allow(clippy::too_many_arguments)]
    fn infer_call_dispatch<'e>(
        &mut self,
        func_type: &Type,
        callee: CalledFunction<'e>,
        written: &'e CallArguments,
        positional_args: &[(&'e Expression, Type)],
        named_args: HashMap<String, (&Expression, Type, Span)>,
        span: Span,
        context: &mut Context,
        call_id: usize,
    ) -> Type {
        let func = callee.expression;
        if let Some(return_type) = self.try_infer_builtin_call(func, positional_args, span, context)
        {
            return return_type;
        }

        match &func_type.kind {
            TypeKind::Function(func_data) => {
                let site = CallSite {
                    written,
                    positional_args,
                    named_args,
                    span,
                    call_id,
                    out_taker: self.out_taker(func),
                    callee: func,
                    receiver: called_receiver(func),
                };
                self.infer_function_type_call(func_data, callee, site, context)
            }
            TypeKind::Meta(inner_type) => {
                let site = CallSite {
                    written,
                    positional_args,
                    named_args,
                    span,
                    call_id,
                    out_taker: OutTaker::Lowered,
                    callee: func,
                    receiver: None,
                };
                self.infer_constructor_call(inner_type, site, context)
            }
            _ if matches!(func_type.kind, TypeKind::Error) => make_type(TypeKind::Error),
            _ => {
                self.report_error(
                    DiagnosticCode::TypNotCallable,
                    format!("Expression is not callable: {}", spelled(func_type)),
                    func.span,
                );
                make_type(TypeKind::Error)
            }
        }
    }

    /// The result type of a call to a builtin whose type depends on its
    /// arguments: a math, warp, vector or atomic one. `None` for any other.
    fn try_infer_builtin_call(
        &mut self,
        func: &Expression,
        positional_args: &[(&Expression, Type)],
        span: Span,
        context: &mut Context,
    ) -> Option<Type> {
        if let Some(return_type) =
            self.try_infer_componentwise_math_call(func, positional_args, span)
        {
            return Some(return_type);
        }

        // Check for math intrinsics with numeric polymorphism (abs, min, max).
        // These accept both int and float arguments, with return type matching the first arg.
        if let Some(return_type) =
            self.try_infer_polymorphic_math_call(func, positional_args, span, context)
        {
            return Some(return_type);
        }

        // Validate warp shuffle_down compile-time offset BEFORE type inference.
        // This ensures the offset guard is not bypassed by an early return.
        if self.try_validate_warp_shuffle_down(func, positional_args, span) {
            // Validation errors already reported; continue to type inference.
        }

        // Check for warp shuffle_down polymorphism: return type matches first argument.
        if let Some(return_type) = self.try_infer_warp_shuffle_down_call(func, positional_args) {
            return Some(return_type);
        }

        // Check for vector builtin functions (dot, length, normalize, cross, reflect, mix).
        if let Some(return_type) = self.try_infer_vector_builtin_call(func, positional_args, span) {
            return Some(return_type);
        }

        // Check for GPU atomic operations (atomic_add, atomic_sub, etc.).
        self.try_infer_atomic_builtin_call(func, positional_args, span)
    }

    /// Infer a call to a value of function type: bind the callee's type
    /// parameters from the arguments the call writes and passes, then settle
    /// which instantiation it reaches.
    fn infer_function_type_call(
        &mut self,
        func_data: &crate::ast::types::FunctionTypeData,
        callee: CalledFunction<'_>,
        site: CallSite<'_, '_>,
        context: &mut Context,
    ) -> Type {
        let func = callee.expression;
        let Some(mut generic_map) =
            self.explicit_type_arguments(func_data, callee, site.span, context)
        else {
            return make_type(TypeKind::Error);
        };
        let named: Vec<(String, &Expression, Type)> = site
            .named_args
            .iter()
            .map(|(name, (value, ty, _))| (name.clone(), *value, ty.clone()))
            .collect();
        let (span, call_id, positional_args) = (site.span, site.call_id, site.positional_args);
        let (declared_return, bounds) =
            self.infer_function_call(func_data, site, &mut generic_map, context);
        let result = match generic_parameter_names(func_data) {
            Some(parameters) if self.constructs_a_variant(func, context) => self
                .record_variant_constructor_call(
                    call_id,
                    &parameters,
                    &declared_return,
                    &generic_map,
                ),
            Some(parameters) => {
                let body = (self.free_function_body(func)).or_else(|| self.method_body(func));
                let receiver_bound = (body.as_ref())
                    .map(|body| self.receiver_bound(func, body))
                    .unwrap_or_default();
                let call = GenericCall {
                    callee: Self::call_func_name(func).map(str::to_string),
                    body,
                    receiver_bound,
                    parameters,
                    bounds,
                    declared_return,
                    bound: generic_map,
                    span,
                };
                self.instantiate_generic_call(call_id, call, context)
            }
            None => declared_return,
        };
        self.record_elements_used_by_call(func, positional_args, context);
        self.refuse_receiver_slots_bound(func, func_data, positional_args, &named, context);
        result
    }

    /// Refuse a method call that stores a value binding a slot its receiver's
    /// type leaves unbound: `xs.push(make())` on a `List<E<String, B>>` built
    /// from `[E.L(s)]`. The method's parameter takes the receiver's element
    /// type, slot included, and the value it is handed was laid out at the
    /// argument the slot never chose (see
    /// [`Self::inference_slots_bound_by`]).
    fn refuse_receiver_slots_bound(
        &mut self,
        func: &Expression,
        func_data: &crate::ast::types::FunctionTypeData,
        positional_args: &[(&Expression, Type)],
        named_args: &[(String, &Expression, Type)],
        context: &mut Context,
    ) {
        // Only a receiver's type can hold a slot: a callee reached by name
        // declares its parameters in types its own generics bind, and a
        // written type cannot name a parameter nothing declares.
        let ExpressionKind::Member(receiver, _) = &func.node else {
            return;
        };
        let Some(receiver_ty) = self.get_type(receiver.id).cloned() else {
            return;
        };
        if OpenSlots::of(&receiver_ty, context).len() == 0 {
            return;
        }
        let slots = self.inference_slots_of(&receiver_ty, context);
        let named = named_args.iter().filter_map(|(name, value, ty)| {
            let param = func_data.params.iter().find(|param| &param.name == name)?;
            Some((param, (*value, ty.clone())))
        });
        let positional = func_data
            .params
            .iter()
            .zip(positional_args.iter().map(|(arg, ty)| (*arg, ty.clone())));
        let arguments: Vec<_> = positional.chain(named).collect();
        for (param, (arg, arg_ty)) in arguments {
            let arg_ty = &arg_ty;
            let param_ty = self.resolve_type_expression(&param.typ, context);
            let stored = PlaceUse::Stored(Some(arg));
            if self.refine_binding_to_hold(receiver, &param_ty, arg_ty, stored, context) {
                continue;
            }
            let binds_a_receiver_slot = self
                .inference_slots_bound_by(&param_ty, arg_ty, context)
                .iter()
                .any(|slot| slots.contains(slot));
            if binds_a_receiver_slot {
                self.refuse_binding_an_inference_slot(
                    &param_ty,
                    arg_ty,
                    &format!("argument '{}'", param.name),
                    arg.span,
                    context,
                );
            }
        }
    }

    /// Detects polymorphic math intrinsics (abs, min, max) and infers their return type
    /// based on the first argument's numeric type, bypassing the float-only stdlib signature.
    /// Returns `Some(return_type)` if this is a detected intrinsic, `None` otherwise.
    // TODO: the builtins typed at their arguments (`abs`, `min`, `max`, the
    // vector builtins, warp shuffles, atomics) are checked against the
    // positional arguments only, so `max(b: 1, a: 5)` is refused as a call
    // with no arguments. Binding the named ones to the intrinsic's declared
    // parameters before these checks would accept them; lowering already
    // binds by name.
    fn try_infer_polymorphic_math_call(
        &mut self,
        func: &Expression,
        positional_args: &[(&Expression, Type)],
        span: Span,
        context: &Context,
    ) -> Option<Type> {
        // Only Abs, Min and Max are typed at their argument; bind the intrinsic
        // once and validate its arity in the exhaustive match below.
        let intrinsic = match self.math_intrinsic_callee(func) {
            Some(m @ (MathIntrinsic::Abs | MathIntrinsic::Min | MathIntrinsic::Max)) => m,
            _ => return None,
        };
        let func_name = Self::call_func_name(func)?;

        // Validate arity before type checking. The binding above admits only
        // Abs, Min and Max, so the catch-all arm below is never taken.
        match intrinsic {
            MathIntrinsic::Abs => {
                if positional_args.len() != 1 {
                    self.report_error(
                        DiagnosticCode::TypVectorBuiltin,
                        format!(
                            "abs expects exactly one argument, but got {}",
                            positional_args.len()
                        ),
                        span,
                    );
                    return Some(make_type(TypeKind::Error));
                }
            }
            MathIntrinsic::Min | MathIntrinsic::Max => {
                if positional_args.len() != 2 {
                    self.report_error(
                        DiagnosticCode::TypArgumentCountMismatch,
                        format!(
                            "{} expects exactly two arguments, but got {}",
                            func_name,
                            positional_args.len()
                        ),
                        span,
                    );
                    return Some(make_type(TypeKind::Error));
                }
            }
            // Other intrinsics are filtered out by the guard above.
            _ => return None,
        }

        // All args must be numeric (int or float). Return type matches the first arg.
        let first_arg_type = positional_args.first().map(|(_, ty)| ty)?;

        if !self.is_numeric_type(&first_arg_type.kind) {
            self.report_type_mismatch(
                DiagnosticCode::TypTypeMismatch,
                format!(
                    "Type '{}' is not numeric: {} only accepts int or float arguments",
                    spelled(first_arg_type),
                    func_name
                ),
                span,
                TypeSides::wanting("a numeric type", first_arg_type),
                format!(
                    "pass {func_name} a number; convert text with `.to_int()` or `.to_float()`"
                ),
            );
            return Some(make_type(TypeKind::Error));
        }

        // The arguments are combined as an operator combines its operands: a
        // number literal takes the other arguments' type, and numbers of
        // different types meet at the type that holds every value of each.
        let anchor = positional_args
            .iter()
            .find(|(arg, _)| !super::binary::is_number_literal(arg))
            .map_or_else(|| first_arg_type.clone(), |(_, ty)| ty.clone());
        let mut combined: Option<Type> = None;
        for (arg_expr, arg_type) in positional_args {
            let arg_type = self
                .number_at_width(arg_expr, &anchor, arg_type, context)
                .unwrap_or_else(|| arg_type.clone());
            let next = match &combined {
                None => Some(arg_type.clone()),
                Some(so_far) => {
                    crate::ast::types::common_numeric_type(&so_far.kind, &arg_type.kind)
                        .map(|kind| Type::new(kind, so_far.span))
                }
            };
            let Some(next) = next else {
                let so_far = combined.as_ref().unwrap_or(first_arg_type);
                self.report_type_mismatch(
                    DiagnosticCode::TypTypeMismatch,
                    format!(
                        "Type mismatch in {}: no number type holds every value of both '{}' \
                         and '{}'; convert one argument with `as`",
                        func_name,
                        spelled(so_far),
                        spelled(&arg_type)
                    ),
                    arg_expr.span,
                    TypeSides::of(so_far, &arg_type),
                    format!("convert this argument with `as {}`", spelled(so_far)),
                );
                return Some(make_type(TypeKind::Error));
            };
            combined = Some(next);
        }
        Some(combined.unwrap_or_else(|| first_arg_type.clone()))
    }

    /// Detects vector builtin functions (dot, length, normalize, cross, reflect, mix)
    /// and infers their return type based on argument types.
    /// Returns `Some(return_type)` if this is a detected builtin, `None` otherwise.
    fn extract_vec_elem_type(&self, vec_args: Option<&Vec<TypeArgument>>) -> Option<Type> {
        vec_args
            .and_then(|args| args.first())
            .and_then(|elem_expr| {
                if let TypeArgKind::Type(ty, _) = &elem_expr.node {
                    Some((**ty).clone())
                } else {
                    None
                }
            })
    }

    fn infer_vec_dot(
        &mut self,
        positional_args: &[(&Expression, Type)],
        first_arg_type: &Type,
        vec_args: Option<&Vec<TypeArgument>>,
        span: Span,
    ) -> Option<Type> {
        if positional_args.len() != 2 {
            self.report_error(
                DiagnosticCode::TypVectorBuiltin,
                format!(
                    "dot expects exactly two arguments, but got {}",
                    positional_args.len()
                ),
                span,
            );
            return Some(make_type(TypeKind::Error));
        }

        let elem_type = self.extract_vec_elem_type(vec_args)?;
        if !matches!(elem_type.kind, TypeKind::F32) {
            self.report_error(
                DiagnosticCode::TypVectorBuiltin,
                format!(
                    "dot expects vector with f32 elements, got {}",
                    spelled(first_arg_type)
                ),
                span,
            );
            return Some(make_type(TypeKind::Error));
        }

        let second_arg_type = positional_args.get(1).map(|(_, ty)| ty)?;
        if second_arg_type != first_arg_type {
            self.report_error(
                DiagnosticCode::TypVectorBuiltin,
                format!(
                    "dot expects both vector arguments to have the same type, got {} and {}",
                    spelled(first_arg_type),
                    spelled(second_arg_type)
                ),
                span,
            );
            return Some(make_type(TypeKind::Error));
        }

        Some(elem_type)
    }

    fn infer_vec_length(
        &mut self,
        positional_args: &[(&Expression, Type)],
        first_arg_type: &Type,
        vec_args: Option<&Vec<TypeArgument>>,
        span: Span,
    ) -> Option<Type> {
        if positional_args.len() != 1 {
            self.report_error(
                DiagnosticCode::TypVectorBuiltin,
                format!(
                    "length expects exactly one argument, but got {}",
                    positional_args.len()
                ),
                span,
            );
            return Some(make_type(TypeKind::Error));
        }

        let elem_type = self.extract_vec_elem_type(vec_args)?;
        if !matches!(elem_type.kind, TypeKind::F32) {
            self.report_error(
                DiagnosticCode::TypVectorBuiltin,
                format!(
                    "length expects vector with f32 elements, got {}",
                    spelled(first_arg_type)
                ),
                span,
            );
            return Some(make_type(TypeKind::Error));
        }

        Some(elem_type)
    }

    fn infer_vec_normalize(
        &mut self,
        positional_args: &[(&Expression, Type)],
        first_arg_type: &Type,
        vec_args: Option<&Vec<TypeArgument>>,
        span: Span,
    ) -> Option<Type> {
        if positional_args.len() != 1 {
            self.report_error(
                DiagnosticCode::TypVectorBuiltin,
                format!(
                    "normalize expects exactly one argument, but got {}",
                    positional_args.len()
                ),
                span,
            );
            return Some(make_type(TypeKind::Error));
        }

        let elem_type = self.extract_vec_elem_type(vec_args)?;
        if !matches!(elem_type.kind, TypeKind::F32) {
            self.report_error(
                DiagnosticCode::TypVectorBuiltin,
                format!(
                    "normalize expects vector with f32 elements, got {}",
                    spelled(first_arg_type)
                ),
                span,
            );
            return Some(make_type(TypeKind::Error));
        }

        Some(first_arg_type.clone())
    }

    fn infer_vec_cross(
        &mut self,
        positional_args: &[(&Expression, Type)],
        first_arg_type: &Type,
        vec_dimension: u8,
        span: Span,
    ) -> Option<Type> {
        if positional_args.len() != 2 {
            self.report_error(
                DiagnosticCode::TypVectorBuiltin,
                format!(
                    "cross expects exactly two arguments, but got {}",
                    positional_args.len()
                ),
                span,
            );
            return Some(make_type(TypeKind::Error));
        }

        if vec_dimension != 3 {
            self.report_error(
                DiagnosticCode::TypVectorBuiltin,
                format!(
                    "cross expects Vec3 arguments, got {}",
                    spelled(first_arg_type)
                ),
                span,
            );
            return Some(make_type(TypeKind::Error));
        }

        Some(first_arg_type.clone())
    }

    fn infer_vec_reflect(
        &mut self,
        positional_args: &[(&Expression, Type)],
        first_arg_type: &Type,
        vec_args: Option<&Vec<TypeArgument>>,
        span: Span,
    ) -> Option<Type> {
        if positional_args.len() != 2 {
            self.report_error(
                DiagnosticCode::TypVectorBuiltin,
                format!(
                    "reflect expects exactly two arguments, but got {}",
                    positional_args.len()
                ),
                span,
            );
            return Some(make_type(TypeKind::Error));
        }

        let elem_type = self.extract_vec_elem_type(vec_args)?;
        if !matches!(elem_type.kind, TypeKind::F32) {
            self.report_error(
                DiagnosticCode::TypVectorBuiltin,
                format!(
                    "reflect expects vector with f32 elements, got {}",
                    spelled(first_arg_type)
                ),
                span,
            );
            return Some(make_type(TypeKind::Error));
        }

        let second_arg_type = positional_args.get(1).map(|(_, ty)| ty)?;
        if second_arg_type != first_arg_type {
            self.report_error(
                DiagnosticCode::TypVectorBuiltin,
                format!(
                    "reflect expects both vector arguments to have the same type, got {} and {}",
                    spelled(first_arg_type),
                    spelled(second_arg_type)
                ),
                span,
            );
            return Some(make_type(TypeKind::Error));
        }

        Some(first_arg_type.clone())
    }

    fn infer_vec_mix(
        &mut self,
        positional_args: &[(&Expression, Type)],
        first_arg_type: &Type,
        vec_args: Option<&Vec<TypeArgument>>,
        span: Span,
    ) -> Option<Type> {
        if positional_args.len() != 3 {
            self.report_error(
                DiagnosticCode::TypVectorBuiltin,
                format!(
                    "mix expects exactly three arguments, but got {}",
                    positional_args.len()
                ),
                span,
            );
            return Some(make_type(TypeKind::Error));
        }

        let elem_type = self.extract_vec_elem_type(vec_args)?;
        if !matches!(elem_type.kind, TypeKind::F32) {
            self.report_error(
                DiagnosticCode::TypVectorBuiltin,
                format!(
                    "mix expects vector with f32 elements, got {}",
                    spelled(first_arg_type)
                ),
                span,
            );
            return Some(make_type(TypeKind::Error));
        }

        let second_arg_type = positional_args.get(1).map(|(_, ty)| ty)?;
        if second_arg_type != first_arg_type {
            self.report_error(
                DiagnosticCode::TypVectorBuiltin,
                format!(
                    "mix expects both vector arguments to have the same type, got {} and {}",
                    spelled(first_arg_type),
                    spelled(second_arg_type)
                ),
                span,
            );
            return Some(make_type(TypeKind::Error));
        }

        let weight_type = positional_args.get(2).map(|(_, ty)| ty)?;
        if !self.check_vector_partner(
            componentwise_math::PartnerRole::MixWeight,
            weight_type,
            first_arg_type,
            span,
        ) {
            return Some(make_type(TypeKind::Error));
        }

        Some(first_arg_type.clone())
    }

    /// Handles polymorphic typing for `kernel.warp.shuffle_down(value: T, offset: Int) -> T`.
    /// Returns Some(value_type) if this is a shuffle_down call, None otherwise.
    /// The return type equals the value argument's type (int, f32, etc.).
    fn try_infer_warp_shuffle_down_call(
        &mut self,
        func: &Expression,
        positional_args: &[(&Expression, Type)],
    ) -> Option<Type> {
        // Check if func is `kernel.warp.shuffle_down`.
        let ExpressionKind::Member(obj, prop) = &func.node else {
            return None;
        };
        let ExpressionKind::Member(kernel_expr, warp_expr) = &obj.node else {
            return None;
        };
        let ExpressionKind::Identifier(kernel_name, _) = &kernel_expr.node else {
            return None;
        };
        if kernel_name != crate::ast::types::KERNEL_CONTEXT_IDENT
            && kernel_name != crate::ast::types::GPU_CONTEXT_DEPRECATED_IDENT
        {
            return None;
        }
        let ExpressionKind::Identifier(warp_name, _) = &warp_expr.node else {
            return None;
        };
        if warp_name != "warp" {
            return None;
        }
        let ExpressionKind::Identifier(prop_name, _) = &prop.node else {
            return None;
        };
        if prop_name != "shuffle_down" {
            return None;
        }

        // This IS a warp shuffle_down call. Return the type of the first argument.
        // The second argument validation happens in try_validate_warp_shuffle_down.
        if positional_args.is_empty() {
            return Some(make_type(TypeKind::Error));
        }

        Some(positional_args[0].1.clone())
    }

    fn try_infer_vector_builtin_call(
        &mut self,
        func: &Expression,
        positional_args: &[(&Expression, Type)],
        span: Span,
    ) -> Option<Type> {
        // Extract the function name from direct identifier or module member access.
        let func_name = match &func.node {
            ExpressionKind::Identifier(name, _) => Some(name.as_str()),
            ExpressionKind::Member(_module_expr, func_expr) => {
                if let ExpressionKind::Identifier(func_name, _) = &func_expr.node {
                    Some(func_name.as_str())
                } else {
                    None
                }
            }
            _ => None,
        }?;

        // Check if the first argument is a vector type (Vec2, Vec3, Vec4).
        // Vector builtins dispatch on the first argument's type, not by name alone.
        // Only the compiler's own vector, written with its component, has the
        // builtins: a program's own `Vec3` keeps its own functions.
        let first_arg_type = positional_args.first().map(|(_, ty)| ty)?;
        let vec_dimension = vec_type_dim(&first_arg_type.kind)?;
        let vec_args = match &first_arg_type.kind {
            TypeKind::Custom(_, args) => args.as_ref(),
            _ => return None,
        };

        match func_name {
            "dot" => self.infer_vec_dot(positional_args, first_arg_type, vec_args, span),
            "length" => self.infer_vec_length(positional_args, first_arg_type, vec_args, span),
            "normalize" => {
                self.infer_vec_normalize(positional_args, first_arg_type, vec_args, span)
            }
            "cross" => self.infer_vec_cross(positional_args, first_arg_type, vec_dimension, span),
            "reflect" => self.infer_vec_reflect(positional_args, first_arg_type, vec_args, span),
            "mix" => self.infer_vec_mix(positional_args, first_arg_type, vec_args, span),
            _ => None,
        }
    }

    fn try_infer_atomic_builtin_call(
        &mut self,
        func: &Expression,
        positional_args: &[(&Expression, Type)],
        span: Span,
    ) -> Option<Type> {
        // Extract the function name from direct identifier only (no module member access).
        let func_name = match &func.node {
            ExpressionKind::Identifier(name, _) => Some(name.as_str()),
            _ => None,
        }?;

        // Every atomic operation returns the old buffer element, which has the
        // type of the value argument (arg 2); `compare_exchange` takes one
        // more argument than the rest.
        let op = crate::gpu_target::GpuAtomicOp::from_builtin_name(func_name)?;
        if positional_args.len() < op.operand_count() {
            return None;
        }
        self.check_atomic_buffer(func_name, &positional_args[0], span);
        Some(positional_args[2].1.clone())
    }

    /// Refuses an atomic operation whose buffer is not `Array<Atomic<i32|u32>, N>`.
    /// A buffer whose type is not known yet is left to the instantiation that
    /// settles it.
    fn check_atomic_buffer(
        &mut self,
        builtin: &str,
        (buffer, ty): &(&Expression, Type),
        span: Span,
    ) {
        if crate::ast::types::is_atomic_integer_buffer(&ty.kind)
            || crate::ast::types::is_unresolved(&ty.kind)
            || matches!(ty.kind, TypeKind::Generic(..))
        {
            return;
        }
        let refusal =
            crate::type_checker::atomic_buffers::atomic_buffer_mismatch(builtin, buffer, ty);
        self.report_type_mismatch(
            DiagnosticCode::TypAtomicBufferTypeMismatch,
            refusal.message,
            span,
            TypeSides {
                expected: refusal.expected,
                found: refusal.found,
            },
            refusal.help,
        );
    }

    /// Validates `kernel.warp.shuffle_down(value, offset)` arguments at compile time.
    /// Returns true if this IS a warp shuffle_down call (whether validation passes or fails).
    /// Reports errors for non-literal offsets or offsets outside [0, 128].
    fn try_validate_warp_shuffle_down(
        &mut self,
        func: &Expression,
        positional_args: &[(&Expression, Type)],
        span: Span,
    ) -> bool {
        // Check if func is `kernel.warp.shuffle_down` (Member(Member(...), Identifier)).
        let ExpressionKind::Member(obj, prop) = &func.node else {
            return false;
        };
        let ExpressionKind::Member(kernel_expr, warp_expr) = &obj.node else {
            return false;
        };
        let ExpressionKind::Identifier(kernel_name, _) = &kernel_expr.node else {
            return false;
        };
        if kernel_name != crate::ast::types::KERNEL_CONTEXT_IDENT
            && kernel_name != crate::ast::types::GPU_CONTEXT_DEPRECATED_IDENT
        {
            return false;
        }
        let ExpressionKind::Identifier(warp_name, _) = &warp_expr.node else {
            return false;
        };
        if warp_name != "warp" {
            return false;
        }
        let ExpressionKind::Identifier(prop_name, _) = &prop.node else {
            return false;
        };
        if prop_name != "shuffle_down" {
            return false;
        }

        // This IS a warp shuffle_down call. Validate the offset argument (arg1).
        if positional_args.len() < 2 {
            self.report_error(
                DiagnosticCode::TypArgumentCountMismatch,
                "shuffle_down requires 2 arguments (value, offset)".to_string(),
                span,
            );
            return true;
        }

        let offset_expr = positional_args[1].0;
        let offset_span = offset_expr.span;

        // Offset MUST be a compile-time integer literal.
        match &offset_expr.node {
            ExpressionKind::Literal(crate::ast::literal::Literal::Integer(lit_val)) => {
                let offset_i128 = lit_val.to_i128();
                if !(0..MAX_SUBGROUP_LANES).contains(&offset_i128) {
                    self.report_error(
                        DiagnosticCode::TarShuffleOffsetTooLarge,
                        shuffle_offset_past_every_subgroup(offset_i128),
                        offset_span,
                    );
                }
            }
            _ => {
                self.report_error(
                    DiagnosticCode::TarShuffleOffsetTooLarge,
                    "shuffle offset must be a compile-time literal".to_string(),
                    offset_span,
                );
            }
        }

        true
    }

    /// Checks GPU compatibility of call arguments and the function itself.
    /// Validates that the callee is GPU-compatible (scalar or vector
    /// parameters and return, no host-only intrinsics in body, no recursion).
    fn check_gpu_call_types(
        &mut self,
        func: &Expression,
        positional_args: &[(&Expression, Type)],
        call_id: usize,
        context: &Context,
    ) {
        // Check argument types
        for (arg, arg_type) in positional_args {
            // A gpu-resident struct whose fields are buffers crosses as its
            // fields, each captured and checked as a binding of its own.
            let is_field_group = if let ExpressionKind::Identifier(name, None) = &arg.node {
                self.names_field_group(name, context)
            } else {
                false
            };
            if matches!(arg_type.kind, TypeKind::Error) || is_field_group {
                continue;
            }
            if !self.holds_on_device(&arg_type.kind) {
                self.report_error(DiagnosticCode::TarGpuIncompatibleSignature,
                    format!(
                        "Type '{}' is not GPU-compatible: only numbers, booleans, vectors, GPU types and the structs, tuples and payload-free enums made of them may cross a call boundary inside {}",
                        spelled(arg_type),
                        context.device_code_name()
                    ),
                    arg.span,
                );
            }
        }

        // Check callee definition
        self.validate_gpu_callee(func, positional_args, call_id, context);
    }

    /// Validates that a callee, a function or a method, is GPU-compatible.
    /// A GPU-callable callee must have:
    /// - Only scalar or device-lane vector parameter types, `out` ones
    ///   included, or a buffer read in place, and such a return type or none
    /// - A body that only calls other GPU-compatible functions or GPU/math intrinsics
    /// - No direct or indirect recursion
    ///
    /// A generic callee is checked at the instantiation `call_id` reaches: its
    /// signature is read with the call's type arguments in place of its own
    /// parameters, which are not in scope here.
    fn validate_gpu_callee(
        &mut self,
        func: &Expression,
        positional_args: &[(&Expression, Type)],
        call_id: usize,
        context: &Context,
    ) {
        if let Some((name, holder)) = uncallable_function_value(func, context) {
            self.refuse_device_call_of_function_value(name, holder, func.span);
            return;
        }
        let Some((func_name, func_data)) = self.device_callee_signature(func, context) else {
            return;
        };
        let instantiation: Option<HashMap<String, Type>> = func_data
            .generics
            .as_ref()
            .is_some_and(|generics| !generics.is_empty())
            .then(|| {
                self.call_generic_mappings
                    .get(&call_id)
                    .map(|mapping| mapping.iter().cloned().collect())
                    .unwrap_or_default()
            });

        let callee = (func_name.as_str(), func.span);
        let buffers: Vec<bool> = (positional_args.iter())
            .map(|(arg, _)| self.names_device_buffer(arg, context))
            .collect();
        let instantiation = instantiation.as_ref();
        if !self.is_gpu_callee_signature(callee, &func_data, instantiation, &buffers, context) {
            return;
        }

        // The bodies the call runs (host-only calls, recursion) are judged
        // once every body is checked: the callee may be declared later.
        let callee = DeviceCallee::new(func, self.current_source(), None);
        self.device_callees.insert(call_id, callee);
    }

    /// Refuses a call device code makes at `span` through the function value
    /// the binding `name` holds as `holder` says: the function it runs is
    /// known only once the program runs, and a kernel is compiled with every
    /// function it calls.
    fn refuse_device_call_of_function_value(
        &mut self,
        name: &str,
        holder: FunctionValueHolder,
        span: Span,
    ) {
        let DeviceRefusal {
            code,
            message,
            help,
        } = DeviceRefusal::of_function_value(name, holder);
        self.report_error_with_help(code, message, span, help.unwrap_or_default());
    }

    /// Notes the call `call_id` the `forall` body being checked, which runs
    /// on the host, makes of `func`. Handed a device buffer, the function
    /// holding the loop is compiled once more with the loop as a kernel, which
    /// calls `func` on the device: what a kernel's call is refused for is kept
    /// for that copy, where there is one
    /// ([`FunctionAnalysis::launch_refusals`]).
    ///
    /// [`FunctionAnalysis::launch_refusals`]: crate::type_checker::function_analysis::FunctionAnalysis::launch_refusals
    fn note_launched_callee(&mut self, func: &Expression, call_id: usize, context: &Context) {
        let (None, Some(launcher)) = (&context.current_class, &context.current_function) else {
            return;
        };
        if let Some((name, holder)) = uncallable_function_value(func, context) {
            let refusal = DeviceRefusal::of_function_value(name, holder);
            (self.fn_analysis.launch_refusals).insert(func.id, refusal);
            return;
        }
        let Some((_, signature)) = self.device_callee_signature(func, context) else {
            return;
        };
        if !self.crosses_device_call(&signature, context) {
            return;
        }
        let launcher = self.declared_here(launcher);
        let callee = DeviceCallee::new(func, self.current_source(), Some(launcher));
        self.device_callees.insert(call_id, callee);
    }

    /// Whether every value a call of a function of the signature `signature`
    /// passes and returns is one device code holds or a buffer it reads, and
    /// the function declares no type parameter.
    fn crosses_device_call(
        &mut self,
        signature: &crate::ast::types::FunctionTypeData,
        context: &Context,
    ) -> bool {
        let is_generic = (signature.generics.as_ref()).is_some_and(|generics| !generics.is_empty());
        let crosses_back = match &signature.return_type {
            None => true,
            Some(written) => {
                let ty = self.gpu_callee_type(written, None, context);
                matches!(ty.kind, TypeKind::Void) || self.is_gpu_call_value(&ty.kind)
            }
        };
        !is_generic
            && crosses_back
            && signature.params.iter().all(|param| {
                let ty = self.gpu_callee_type(&param.typ, None, context);
                self.is_gpu_call_value(&ty.kind)
                    || crate::type_checker::utils::is_gpu_buffer_type(&ty.kind)
            })
    }

    /// How a refusal names the callee `func` device code calls, with the
    /// signature the call reads it at: a method read off its receiver, a
    /// value or a type, at the signature its receiver gives it, named as
    /// written (`P.norm`); else a function, by the name it is written under,
    /// resolved in scope. `None` for an intrinsic, a variant a call builds,
    /// and a callee with no signature to read.
    fn device_callee_signature(
        &self,
        func: &Expression,
        context: &Context,
    ) -> Option<(String, crate::ast::types::FunctionTypeData)> {
        if let ExpressionKind::Member(receiver, member) = &func.node {
            if self.fn_analysis.variant_callees.contains_key(&member.id) {
                return None;
            }
            let reads_a_method = (self.get_type(receiver.id))
                .is_some_and(|receiver| !matches!(receiver.kind, TypeKind::Identifier));
            if reads_a_method {
                let TypeKind::Function(func_data) = &self.get_type(func.id)?.kind else {
                    return None;
                };
                return Some((expression_text(func), func_data.as_ref().clone()));
            }
        }
        let func_name = Self::call_func_name(func)?;
        let info = context.resolve_info(func_name)?;
        if info.is_intrinsic {
            return None;
        }
        let TypeKind::Function(func_data) = &info.ty.kind else {
            return None;
        };
        Some((func_name.to_string(), func_data.as_ref().clone()))
    }

    /// Whether the signature of `func_data`, the callee `func_name` a call at
    /// `span` pulls onto the device, is one device code can call, reporting
    /// the first part that is not: every parameter, `out` ones included,
    /// takes a GPU scalar or a vector of a device lane type, or, never `out`,
    /// reads in place a buffer the call passes, which `buffers` says of each
    /// positional argument; and the callee returns one or nothing.
    fn is_gpu_callee_signature(
        &mut self,
        (func_name, span): (&str, Span),
        func_data: &crate::ast::types::FunctionTypeData,
        instantiation: Option<&HashMap<String, Type>>,
        buffers: &[bool],
        context: &Context,
    ) -> bool {
        // Validate return type is a GPU-compatible scalar or vector, or none: a helper
        // that returns nothing is called for what it writes through its
        // `out` parameters.
        if let Some(ret_type_expr) = &func_data.return_type {
            let ret_type = self.gpu_callee_type(ret_type_expr, instantiation, context);
            let is_void = matches!(ret_type.kind, TypeKind::Void);
            if !is_void && !self.is_gpu_call_value(&ret_type.kind) {
                self.report_error(
                    DiagnosticCode::TarGpuIncompatibleSignature,
                    format!(
                        "Function '{}' returns '{}' which is not GPU-compatible",
                        func_name,
                        spelled(&ret_type)
                    ),
                    span,
                );
                return false;
            }
        }

        // Validate parameter types: an `out` parameter is copied in and
        // stored back at the call, so it takes a scalar or vector like any other.
        for (position, param) in func_data.params.iter().enumerate() {
            let param_type = self.gpu_callee_type(&param.typ, instantiation, context);

            // A launch context is the device's to provide: code reads it,
            // and no call writes one.
            if param.is_out && is_gpu_context_type(&param_type.kind) {
                self.report_error_with_help(
                    DiagnosticCode::TypFunctionSignature,
                    format!(
                        "'out' parameter '{}' of '{}' has type '{}', a launch context device code only reads: no call writes one",
                        param.name, func_name, spelled(&param_type)
                    ),
                    span,
                    format!(
                        "drop 'out' from '{}' and return what the function computes, or write it through an 'out' parameter of a scalar type",
                        param.name
                    ),
                );
                return false;
            }

            // A buffer the kernel binds is lent to the copy of the callee
            // compiled for it, which reads it in place; an array the kernel
            // holds itself crosses no call.
            if crate::type_checker::utils::is_gpu_buffer_type(&param_type.kind) {
                if param.is_out {
                    self.refuse_out_buffer_parameter(func_name, &param.name, span);
                    return false;
                }
                if buffers.get(position).copied().unwrap_or(false) {
                    continue;
                }
            }

            // A gpu-resident struct whose fields are buffers is handed as its
            // fields, each read in place as a buffer handed alone is.
            let definitions = &self.type_table.global_type_definitions;
            let holds_buffer_fields = group_fields(&param_type.kind, definitions).is_some();
            if holds_buffer_fields && buffers.get(position).copied().unwrap_or(false) {
                if param.is_out {
                    self.refuse_out_buffer_parameter(func_name, &param.name, span);
                    return false;
                }
                continue;
            }

            // Reject non-scalar parameter types (arrays, lists, etc.)
            if !self.is_gpu_call_value(&param_type.kind) {
                self.report_error(
                    DiagnosticCode::TarGpuIncompatibleSignature,
                    format!(
                        "Function '{}' parameter '{}' has type '{}' which is not GPU-compatible",
                        func_name,
                        param.name,
                        spelled(&param_type)
                    ),
                    span,
                );
                return false;
            }
        }
        true
    }

    /// The type a GPU callee's signature writes as `written`: resolved in the
    /// caller's scope for a plain function, and for a generic one read with the
    /// type arguments of the instantiation the call reaches in place of the
    /// callee's own parameters.
    fn gpu_callee_type(
        &mut self,
        written: &Expression,
        instantiation: Option<&HashMap<String, Type>>,
        context: &Context,
    ) -> Type {
        match instantiation {
            None => self.resolve_type_expression(written, context),
            Some(mapping) => self
                .extract_type_from_expression(written)
                .map(|declared| self.substitute_type(&declared, mapping))
                .unwrap_or_else(|_| make_type(TypeKind::Error)),
        }
    }

    /// Scans a statement tree for calls to host-only intrinsics.
    fn scan_for_host_calls(&self, stmt: &crate::ast::Statement, found: &mut bool) {
        use crate::ast::StatementKind;

        match &stmt.node {
            StatementKind::Expression(expr) => self.scan_expr_for_host_calls(expr, found),
            StatementKind::Block(stmts) => {
                for s in stmts {
                    self.scan_for_host_calls(s, found);
                }
            }
            StatementKind::If(cond, then_block, else_block, _) => {
                self.scan_expr_for_host_calls(cond, found);
                self.scan_for_host_calls(then_block, found);
                if let Some(eb) = else_block {
                    self.scan_for_host_calls(eb, found);
                }
            }
            StatementKind::While(cond, body, _) => {
                self.scan_expr_for_host_calls(cond, found);
                self.scan_for_host_calls(body, found);
            }
            StatementKind::For(_, iterable, body) => {
                self.scan_expr_for_host_calls(iterable, found);
                self.scan_for_host_calls(body, found);
            }
            StatementKind::Forall { iterable, body, .. } => {
                self.scan_expr_for_host_calls(iterable, found);
                self.scan_for_host_calls(body, found);
            }
            StatementKind::Return(Some(expr)) => self.scan_expr_for_host_calls(expr, found),
            StatementKind::Variable(decls, _) => {
                for decl in decls {
                    if let Some(init) = &decl.initializer {
                        self.scan_expr_for_host_calls(init, found);
                    }
                }
            }
            _ => {}
        }
    }

    /// Recursively scans expressions for host-only calls.
    fn scan_expr_for_host_calls(&self, expr: &crate::ast::Expression, found: &mut bool) {
        use crate::ast::ExpressionKind;

        match &expr.node {
            ExpressionKind::Call(func_expr, args) => {
                if let ExpressionKind::Identifier(name, _) = &func_expr.node {
                    if self.is_host_intrinsic(name) {
                        *found = true;
                        return;
                    }
                }
                for arg in args {
                    self.scan_expr_for_host_calls(arg, found);
                }
                self.scan_expr_for_host_calls(func_expr, found);
            }
            ExpressionKind::Binary(left, _, right) => {
                self.scan_expr_for_host_calls(left, found);
                self.scan_expr_for_host_calls(right, found);
            }
            ExpressionKind::Logical(left, _, right) => {
                self.scan_expr_for_host_calls(left, found);
                self.scan_expr_for_host_calls(right, found);
            }
            ExpressionKind::Unary(_, expr) => self.scan_expr_for_host_calls(expr, found),
            ExpressionKind::Conditional(cond, then_expr, else_expr, _) => {
                self.scan_expr_for_host_calls(cond, found);
                self.scan_expr_for_host_calls(then_expr, found);
                if let Some(ee) = else_expr {
                    self.scan_expr_for_host_calls(ee, found);
                }
            }
            ExpressionKind::Index(expr, index) => {
                self.scan_expr_for_host_calls(expr, found);
                self.scan_expr_for_host_calls(index, found);
            }
            ExpressionKind::Member(expr, _) => self.scan_expr_for_host_calls(expr, found),
            ExpressionKind::List(elements) | ExpressionKind::Array(elements, _) => {
                for e in elements {
                    self.scan_expr_for_host_calls(e, found);
                }
            }
            ExpressionKind::Map(pairs) => {
                for (k, v) in pairs {
                    self.scan_expr_for_host_calls(k, found);
                    self.scan_expr_for_host_calls(v, found);
                }
            }
            ExpressionKind::Tuple(elements) | ExpressionKind::Set(elements) => {
                for e in elements {
                    self.scan_expr_for_host_calls(e, found);
                }
            }
            ExpressionKind::Lambda(boxed) => {
                self.scan_for_host_calls(&boxed.body, found);
            }
            _ => {}
        }
    }

    /// Checks if a function name is a host-only intrinsic.
    fn is_host_intrinsic(&self, name: &str) -> bool {
        matches!(
            name,
            "println" | "print" | "printf" | "eprintln" | "eprint" | "input" | "readln"
        )
    }

    /// Checks if a type crosses a device call by value (not an array or
    /// collection): numeric primitives, booleans, error, generic parameters,
    /// the GPU builtin types, vectors of a device lane type, and the structs,
    /// tuples and enums device code holds by value.
    fn is_gpu_call_value(&self, kind: &TypeKind) -> bool {
        match kind {
            TypeKind::Int
            | TypeKind::I8
            | TypeKind::I16
            | TypeKind::I32
            | TypeKind::I64
            | TypeKind::I128
            | TypeKind::U8
            | TypeKind::U16
            | TypeKind::U32
            | TypeKind::U64
            | TypeKind::U128
            | TypeKind::Float
            | TypeKind::F16
            | TypeKind::F32
            | TypeKind::F64
            | TypeKind::Boolean
            | TypeKind::Error => true,

            // A `void` value has no WGSL scalar representation: no parameter
            // holds one. A helper returning nothing is accepted where its
            // return type is read, not here.
            TypeKind::Void => false,

            // Generic parameters and GPU builtins are OK
            TypeKind::Generic(_, _) => true,
            // A GPU builtin type, a vector of a device lane type, or a struct
            // or enum of the program's own device code holds, each of which
            // device code passes and returns by value; not Array/List/etc.
            TypeKind::Custom(..) => {
                is_gpu_context_type(kind)
                    || is_device_lane_vector(kind)
                    || device_aggregate(kind, self.type_definitions()).is_some()
            }
            // A tuple of device members, passed by value as its struct.
            TypeKind::Tuple(_) => device_aggregate(kind, self.type_definitions()).is_some(),

            // Arrays, collections, strings, etc. are NOT scalar
            TypeKind::Array(_, _)
            | TypeKind::String
            | TypeKind::List(_)
            | TypeKind::Map(_, _)
            | TypeKind::Set(_)
            | TypeKind::OneOf(_)
            | TypeKind::Result(_, _)
            | TypeKind::Future(_)
            | TypeKind::Option(_)
            | TypeKind::Linear(_)
            | TypeKind::Meta(_)
            | TypeKind::RawPtr
            | TypeKind::Identifier
            | TypeKind::Function(_) => false,
        }
    }

    /// Recognizes `g.slice(range)` on a gpu-resident array binding and types it
    /// as a partial readback: a host `List<T>` holding the `range`-selected
    /// elements. The gpu binding is not consumed (a slice is a copy, like a full
    /// `let h = g` readback). Per-element cross-reads are forbidden; slice
    /// is the sanctioned bulk peek.
    ///
    /// Returns `Some(result_type)` when the call is a gpu slice (including the
    /// `Error` type on a bad range so the caller stops), `None` otherwise.
    fn try_infer_gpu_slice_call(
        &mut self,
        func: &Expression,
        args: &[Expression],
        span: Span,
        context: &mut Context,
    ) -> Option<Type> {
        if context.in_gpu_function {
            return None;
        }
        let ExpressionKind::Member(recv, method) = &func.node else {
            return None;
        };
        let ExpressionKind::Identifier(method_name, _) = &method.node else {
            return None;
        };
        if method_name != "slice" || args.len() != 1 {
            return None;
        }
        // Only a gpu-resident receiver routes to slice readback.
        self.gpu_resident_identifier(recv, context)?;

        let recv_type = self.infer_expression(recv, context);
        let TypeKind::Custom(cname, Some(cargs)) = &recv_type.kind else {
            return None;
        };
        if BuiltinCollectionKind::from_name(cname.as_str()) != Some(BuiltinCollectionKind::Array) {
            return None;
        }
        let elem_type_expr = cargs.first()?.clone();
        let array_size = cargs
            .get(1)
            .and_then(|size| Self::try_eval_const_argument(size, None));

        // Record the argument's type for downstream passes, then require a range.
        let range = &args[0];
        let _ = self.infer_expression(range, context);
        if !matches!(&range.node, ExpressionKind::Range(_, Some(_), _)) {
            self.report_error(
                DiagnosticCode::TypSliceOperation,
                "slice expects a bounded range argument, e.g. 'g.slice(0..10)'".to_string(),
                span,
            );
            return Some(make_type(TypeKind::Error));
        }

        self.check_slice_bounds_for_array(array_size, range, span, context);

        Some(make_type(TypeKind::Custom(
            BuiltinCollectionKind::List.name().to_string(),
            Some(vec![elem_type_expr]),
        )))
    }

    /// Rejects a method-form call on a gpu-resident receiver from host context
    /// unless the method is a sanctioned readback (`length`/`slice`/`reduce`).
    ///
    /// Returns `Some(Error)` when the call is rejected (the caller stops), `None`
    /// when the call is not a gated gpu-resident method and normal inference
    /// should proceed. `slice` never reaches here — `try_infer_gpu_slice_call`
    /// intercepts it earlier — but stays whitelisted so the two paths agree.
    fn reject_gpu_resident_method_call(
        &mut self,
        func: &Expression,
        span: Span,
        context: &mut Context,
    ) -> Option<Type> {
        if context.in_gpu_function {
            return None;
        }
        let ExpressionKind::Member(recv, method) = &func.node else {
            return None;
        };
        let ExpressionKind::Identifier(method_name, _) = &method.node else {
            return None;
        };
        let name = self.gpu_resident_identifier(recv, context)?.to_string();
        if Self::is_sanctioned_gpu_host_method(method_name) {
            return None;
        }
        self.report_error_with_help(
            DiagnosticCode::TarGpuResidencyViolation,
            format!(
                "cannot call method '{method_name}' on gpu-resident '{name}' from host context; \
                 a buffer-touching method would require a readback"
            ),
            span,
            format!(
                "copy '{name}' to host first, then call the method on the host copy: \
                 'let h = {name}' then 'h.{method_name}(...)'"
            ),
        );
        Some(make_type(TypeKind::Error))
    }

    /// Checks if a method call has the @index_bounds_check attribute and validates
    /// the specified index argument against the receiver's statically-known size.
    ///
    /// The receiver's type must already have been computed by a prior
    /// `infer_expression(func)` call, which records it in the type table. Re-inferring
    /// the receiver here would report a spurious "undefined type" for a module alias,
    /// whose resolution only happens at the full member-expression level.
    fn check_method_index_bounds(
        &mut self,
        func: &Expression,
        args: &[Expression],
        span: Span,
        context: &mut Context,
    ) {
        let ExpressionKind::Member(recv, method) = &func.node else {
            return;
        };
        let ExpressionKind::Identifier(method_name, _) = &method.node else {
            return;
        };

        // Only a constant index can be judged here, and most calls pass none.
        // Testing that first keeps the type resolution below off the common path:
        // this runs for every method call in the program.
        if !args
            .iter()
            .any(|arg| Self::try_eval_const_int_with_context(arg, context).is_some())
        {
            return;
        }

        let Some(recv_type) = self.type_table.types.get(&recv.id).cloned() else {
            return;
        };
        let recv_type = self
            .receiver_at_declaring_bound(&recv_type, method_name)
            .unwrap_or(recv_type);
        let (type_name_opt, _type_args) =
            self.extract_member_type_and_args(&recv_type, span, context);

        let type_name = match type_name_opt {
            Some(n) => n,
            None => return,
        };

        let size_val = Self::static_receiver_size(recv, &recv_type, context);
        let reads_a_value = !matches!(recv_type.kind, TypeKind::Meta(_));
        let index_bounds = crate::ast::INDEX_BOUNDS_CHECK_ATTRIBUTE;
        if let Some(positions) = self.attribute_param_positions(
            (&type_name, reads_a_value),
            method_name,
            index_bounds,
            context,
        ) {
            if let Some(index_arg) = positions.first().and_then(|&at| args.get(at)) {
                self.validate_const_index_against_size(index_arg, size_val, context);
            }
        }
        let index_range = crate::ast::INDEX_RANGE_CHECK_ATTRIBUTE;
        if let Some(positions) = self.attribute_param_positions(
            (&type_name, reads_a_value),
            method_name,
            index_range,
            context,
        ) {
            if let [start, end] = positions.as_slice() {
                if let (Some(start), Some(end)) = (args.get(*start), args.get(*end)) {
                    self.validate_const_range_against_size(start, end, size_val, context);
                }
            }
        }
    }

    /// The receiver's size when it is known before the program runs: an
    /// `Array`'s declared length, a tuple's arity, or the character count of a
    /// string whose text is a constant.
    fn static_receiver_size(
        recv: &Expression,
        recv_type: &Type,
        context: &Context,
    ) -> Option<i128> {
        match &recv_type.kind {
            TypeKind::Custom(cname, Some(cargs))
                if BuiltinCollectionKind::from_name(cname.as_str())
                    == Some(BuiltinCollectionKind::Array) =>
            {
                cargs
                    .get(1)
                    .and_then(|size| Self::try_eval_const_argument(size, None))
            }
            TypeKind::Tuple(elements) => Some(elements.len() as i128),
            _ => Self::constant_text(recv, context).map(|text| text.chars().count() as i128),
        }
    }

    /// The text of a string literal, or of an immutable binding whose
    /// initializer folded to one.
    fn constant_text(expr: &Expression, context: &Context) -> Option<String> {
        match &expr.node {
            ExpressionKind::Literal(Literal::String(text)) => Some(text.clone()),
            ExpressionKind::Identifier(name, _) => {
                let info = context.resolve_info(name)?;
                if info.mutable && !info.is_constant {
                    return None;
                }
                match &info.value {
                    Some(Literal::String(text)) => Some(text.clone()),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Refuses a constant `[start, end)` range that cannot lie inside a
    /// receiver of `size_val` elements: a negative start, an end before its
    /// start, or an end past the size. A bound that is not a constant is left
    /// to the runtime, which traps on the same conditions.
    fn validate_const_range_against_size(
        &mut self,
        start: &Expression,
        end: &Expression,
        size_val: Option<i128>,
        context: &Context,
    ) {
        let start_val = Self::try_eval_const_int_with_context(start, context);
        let end_val = Self::try_eval_const_int_with_context(end, context);
        let refusal = match (start_val, end_val, size_val) {
            (Some(s), _, _) if s < 0 => {
                Some((start.span, format!("Range start {} is negative", s)))
            }
            (Some(s), Some(e), _) if e < s => Some((
                end.span,
                format!("Range end {} is before its start {}", e, s),
            )),
            (_, Some(e), Some(size)) if e > size => Some((
                end.span,
                format!("Range out of bounds: end {} but the length is {}", e, size),
            )),
            (Some(s), _, Some(size)) if s > size => Some((
                start.span,
                format!(
                    "Range out of bounds: start {} but the length is {}",
                    s, size
                ),
            )),
            _ => None,
        };
        if let Some((span, message)) = refusal {
            self.report_error(DiagnosticCode::TypIndexOperation, message, span);
        }
    }

    /// Validates gpu-resident arguments against function residency.
    /// GPU functions and PolymorphicSafe functions accept gpu-resident args.
    /// HostOnly functions (and host intrinsics) reject them.
    fn reject_gpu_resident_call_args(
        &mut self,
        func: &Expression,
        args: &[Expression],
        context: &Context,
    ) {
        let callee_name = match &func.node {
            ExpressionKind::Identifier(name, _) => Some(name.as_str()),
            _ => None,
        };

        if called_kernel(func, context).is_some() {
            return;
        }

        // Host intrinsics are inherently HostOnly and must reject gpu-resident args
        let is_host_intrinsic_call = callee_name
            .map(|name| self.is_host_intrinsic(name))
            .unwrap_or(false);

        if is_host_intrinsic_call {
            let callee = match &func.node {
                ExpressionKind::Identifier(name, _) => name.clone(),
                _ => "this host function".to_string(),
            };

            for arg in args {
                let value = match &arg.node {
                    ExpressionKind::NamedArgument(_, inner) => inner.as_ref(),
                    _ => arg,
                };
                let Some(arg_name) = self.gpu_resident_identifier(value, context) else {
                    continue;
                };

                self.report_error(
                    DiagnosticCode::TarGpuResidencyViolation,
                    format!(
                        "cannot pass gpu-resident '{}' to host function '{}'",
                        arg_name, callee
                    ),
                    arg.span,
                );
            }
            return;
        }

        // For user-defined functions, check the computed residency verdict
        let callee_residency = self.callee_residency(func);

        let callee = match &func.node {
            ExpressionKind::Identifier(name, _) => name.clone(),
            _ => "this function".to_string(),
        };

        for arg in args {
            let value = match &arg.node {
                ExpressionKind::NamedArgument(_, inner) => inner.as_ref(),
                _ => arg,
            };
            let Some(arg_name) = self.gpu_resident_identifier(value, context) else {
                continue;
            };

            match callee_residency {
                Some(crate::type_checker::FnResidency::PolymorphicSafe) => {
                    // Allow polymorphic-safe functions to accept gpu-resident args
                    continue;
                }
                Some(crate::type_checker::FnResidency::GpuLaunchSafe) => {
                    // Allow launch-safe functions to accept gpu-resident args
                    // (they have buffer-touching only in forall bodies)
                    continue;
                }
                Some(crate::type_checker::FnResidency::HostOnly) => {
                    self.report_error(DiagnosticCode::TarGpuResidencyViolation,
                        format!(
                            "cannot pass gpu-resident '{}' to host-only function '{}' (buffer-touching or host-forcing operations)",
                            arg_name, callee
                        ),
                        arg.span,
                    );
                }
                None => {
                    // Residency unknown: buffer-touching operations need device-handle ABI
                    self.report_error(DiagnosticCode::TarGpuResidencyViolation,
                        format!(
                            "passing gpu-resident '{}' to function '{}' that indexes, calls methods on, forwards, or returns the array is not yet supported (requires device-handle argument passing)",
                            arg_name, callee
                        ),
                        arg.span,
                    );
                }
            }
        }
    }

    /// Check a call's arguments against the callee's parameters, binding the
    /// callee's type parameters into `generic_map` from them, and return the
    /// callee's declared return type and the bounds it declares on its type
    /// parameters, both spelled in its own type parameters.
    fn infer_function_call(
        &mut self,
        func_data: &crate::ast::types::FunctionTypeData,
        site: CallSite<'_, '_>,
        generic_map: &mut HashMap<String, Type>,
        context: &mut Context,
    ) -> (Type, Vec<ParameterBound>) {
        if let Some(gens) = &func_data.generics {
            context.enter_scope();
            self.reading_declared_signature(site.span, |checker| {
                checker.define_generics(gens, context)
            });
        }
        let parameters_site = site.out_site();
        let mut named_args = site.named_args;
        self.validate_function_parameters(
            func_data,
            site.positional_args,
            &mut named_args,
            generic_map,
            parameters_site,
            context,
        );
        let return_type = self.declared_return_type(func_data, site.span, context);
        let bounds = declared_bounds(func_data, context);
        if func_data.generics.is_some() {
            context.exit_scope();
        }
        (return_type, bounds)
    }
    /// Whether `func` names a variant constructor — the built-in `Some`, `Ok`
    /// and `Err`, or a variant reached through its enum — which wraps its
    /// arguments and compiles no body of its own.
    pub(crate) fn constructs_a_variant(&self, func: &Expression, context: &Context) -> bool {
        matches!(
            self.fn_analysis.callee_kinds.get(&func.id),
            Some(CalleeKind::VariantConstructor)
        ) || self.is_variant_constructor(func, context)
    }

    /// The callee's type parameters bound to the type arguments the call
    /// writes out — `make<String>()` — resolved in the caller's scope, so a
    /// parameter of the calling body pins the callee to that parameter.
    /// `None` when the call writes a different number than the callee
    /// declares, which is reported.
    fn explicit_type_arguments(
        &mut self,
        func_data: &crate::ast::types::FunctionTypeData,
        callee: CalledFunction<'_>,
        span: Span,
        context: &mut Context,
    ) -> Option<HashMap<String, Type>> {
        let Some(written) = callee.type_arguments else {
            return Some(HashMap::new());
        };
        let parameters = generic_parameter_names(func_data).unwrap_or_default();
        if written.len() != parameters.len() {
            let noun = type_arguments_noun(parameters.len());
            let expects = format!("expects {} {noun}, got {}", parameters.len(), written.len());
            let message = match Self::call_func_name(callee.expression) {
                Some(name) => format!("'{name}' {expects}"),
                None => format!("The called function {expects}"),
            };
            self.report_error(DiagnosticCode::TypGenericArgumentCount, message, span);
            return None;
        }
        // An argument that folds to an integer — `fill<4>(b)`, or a `const` —
        // is a value for a value-generic parameter, as `Array<int, 4>` writes
        // one; anything else is a type.
        Some(
            parameters
                .into_iter()
                .zip(written)
                .map(|(name, argument)| {
                    let bound = match Self::try_eval_const_int_with_context(argument, context) {
                        Some(value) => {
                            crate::type_checker::generics::value_generic_marker_type(IdNode::new(
                                argument.id,
                                TypeArgKind::Value(ValueArg::Int(value)),
                                argument.span,
                            ))
                        }
                        None => self.resolve_type_expression(argument, context),
                    };
                    (name, bound)
                })
                .collect(),
        )
    }

    fn validate_function_parameters<'e>(
        &mut self,
        func_data: &crate::ast::types::FunctionTypeData,
        positional_args: &[(&'e Expression, Type)],
        named_args: &mut HashMap<String, (&'e Expression, Type, Span)>,
        generic_map: &mut std::collections::HashMap<String, Type>,
        site: OutSite<'e>,
        context: &mut Context,
    ) {
        let span = site.span;
        if func_data.generics.is_some() {
            self.bind_generics_from_arguments(func_data, positional_args, named_args, generic_map);
        }
        let mut pos_iter = positional_args.iter();
        let mut places = CallPlaces::default();

        for (position, param) in func_data.params.iter().enumerate() {
            let param_label = parameter_label(&param.name, position);
            let param_type = self.reading_declared_signature(span, |checker| {
                checker.resolve_type_expression(&param.typ, context)
            });

            let written_at = Some(positional_args.len() - pos_iter.len());
            let (arg_expr, arg_type, written_at) = if let Some((expr, ty)) = pos_iter.next() {
                (Some(*expr), Some(ty.clone()), written_at)
            } else if let Some((expr, ty, _)) = named_args.remove(&param.name) {
                (Some(expr), Some(ty), None)
            } else {
                (None, None, None)
            };

            if let Some(arg_type) = arg_type {
                if func_data.generics.is_some() {
                    self.infer_generic_types(&param_type, &arg_type, generic_map);
                }

                let concrete_param_type = if func_data.generics.is_some() {
                    self.substitute_type(&param_type, generic_map)
                } else {
                    param_type.clone()
                };

                // The parameter declares a width, so a literal argument takes it
                // before the two are compared. An `out` argument is a variable
                // rather than a literal, so it never narrows.
                let arg_type = if param.is_out {
                    arg_type
                } else {
                    arg_expr
                        .and_then(|e| {
                            self.build_at_declared(e, &arg_type, &concrete_param_type, context)
                        })
                        .unwrap_or(arg_type)
                };

                if param.is_out {
                    self.validate_out_parameter(
                        &param_label,
                        arg_expr.map(|value| OutArgument { value, written_at }),
                        (&concrete_param_type, &arg_type),
                        site,
                        &mut places,
                        context,
                    );
                } else {
                    let passed = (&concrete_param_type, arg_type);
                    self.check_argument(&param_label, passed, arg_expr, site, context);
                }
                if let (false, Some(arg)) = (param.is_out, arg_expr) {
                    places.lend(arg);
                    self.refuse_constant_outside_guard(param, arg, context);
                }

                if let Some(arg_e) = arg_expr {
                    self.validate_parameter_residency_annotation(param, arg_e, context);
                }
            } else if param.default_value.is_none() {
                self.report_error(
                    DiagnosticCode::TypArgumentCountMismatch,
                    format!("Missing argument for parameter {param_label}"),
                    span,
                );
            }
        }

        if pos_iter.next().is_some() {
            let message = format!(
                "Too many positional arguments: expected {}, got {}",
                func_data.params.len(),
                positional_args.len()
            );
            match surplus_argument_range(positional_args, func_data.params.len()) {
                Some((start, end)) => self.report_error_with_repair(
                    DiagnosticCode::TypArgumentCountMismatch,
                    message,
                    span,
                    RepairRequest::DropExtraArguments { start, end },
                ),
                None => self.report_error(DiagnosticCode::TypArgumentCountMismatch, message, span),
            }
        }

        for (name, (_, _, span)) in named_args.drain() {
            let is_param = func_data.params.iter().any(|param| param.name == name);
            self.report_error(
                DiagnosticCode::TypArgumentCountMismatch,
                leftover_named_argument_message(&name, is_param),
                span,
            );
        }
        self.refuse_lent_holders(&places, site.receiver);
    }

    /// Bind the callee's type parameters from every argument the call passes
    /// before any argument is checked, so the order the arguments are written
    /// in does not decide what binds: `apply(fn(x int) int: x + 1, 3)` binds
    /// `T` from the lambda as `apply(3, ..)` does from the value.
    ///
    /// A parameter type written inside a function type — the `T` of
    /// `f fn(x T) U` — reads back as a plain name, so each of the callee's
    /// parameters is first marked as one throughout the parameter's type; a
    /// function-typed argument then binds them from its own parameters and
    /// result.
    ///
    /// An argument whose type leaves part of itself open — `Result.Err(e)`,
    /// `None`, a payload-free `Maybe.Nothing` — binds a parameter only when
    /// no other argument does, so `same(Result.Err(e), r)` binds `T` from `r`
    /// as `same(r, Result.Err(e))` does, and the variant is built at it.
    fn bind_generics_from_arguments(
        &self,
        func_data: &crate::ast::types::FunctionTypeData,
        positional_args: &[(&Expression, Type)],
        named_args: &HashMap<String, (&Expression, Type, Span)>,
        generic_map: &mut HashMap<String, Type>,
    ) {
        let arguments = arguments_by_parameter(func_data, positional_args, named_args, Some);
        self.bind_generics_from_pairs(func_data, arguments, generic_map);
    }

    /// Bind the type parameters of `func_data` from `arguments`, each of its
    /// parameters paired with the value passed for it and its type; see
    /// [`Self::bind_generics_from_arguments`] for the order they bind in.
    fn bind_generics_from_pairs(
        &self,
        func_data: &crate::ast::types::FunctionTypeData,
        arguments: Vec<(&Parameter, &Expression, &Type)>,
        generic_map: &mut HashMap<String, Type>,
    ) {
        let marked: HashMap<String, Type> = generic_parameter_names(func_data)
            .unwrap_or_default()
            .into_iter()
            .filter(|name| !generic_map.contains_key(name))
            .map(|name| {
                let parameter = TypeKind::Generic(name.clone(), crate::ast::bounds::Bounds::none());
                (name, make_type(parameter))
            })
            .collect();
        // A number literal binds a parameter only when no other argument
        // does, so `mix(0.0, 1.0, t)` takes `t`'s width as `0.0 + t` does.
        let (open, closed): (Vec<_>, Vec<_>) = arguments
            .into_iter()
            .partition(|(_, _, argument)| self.leaves_its_type_open(argument));
        let (literals, values): (Vec<_>, Vec<_>) = closed
            .into_iter()
            .partition(|(_, value, _)| super::binary::is_number_literal(value));
        for (param, _, argument) in values.into_iter().chain(literals).chain(open) {
            let Ok(written) = self.extract_type_from_expression(&param.typ) else {
                continue;
            };
            let parameter_type = self.substitute_type(&written, &marked);
            self.infer_generic_types(&parameter_type, argument, generic_map);
            self.bind_value_generics(&written, argument, &marked, generic_map);
        }
    }

    /// Bind each value-generic parameter in `marked` that `parameter` writes
    /// as a collection's or class's argument — the `Size` of
    /// `Array<int, Size>` — to the value `argument` holds in the same slot:
    /// the `4` of `Array<int, 4>`, as the `3` of `Array<T, 3>` binds a
    /// class's. A slot holding a type binds nothing here.
    fn bind_value_generics(
        &self,
        parameter: &Type,
        argument: &Type,
        marked: &HashMap<String, Type>,
        generic_map: &mut HashMap<String, Type>,
    ) {
        let (Some(written), Some(passed)) = (
            generic_slots(&parameter.kind),
            generic_slots(&argument.kind),
        ) else {
            return;
        };
        if written.len() != passed.len() {
            return;
        }
        for (slot, value) in written.iter().zip(passed.iter()) {
            let named = match &slot.node {
                TypeArgKind::Value(ValueArg::Name(name)) => Some(name),
                TypeArgKind::Value(
                    ValueArg::Int(_) | ValueArg::Binary(..) | ValueArg::OutOfRange { .. },
                )
                | TypeArgKind::Type(..) => None,
            };
            if let Some(name) = named.filter(|name| marked.contains_key(name.as_str())) {
                let is_value = self.extract_type_from_argument(value).is_err();
                if is_value && !generic_map.contains_key(name) {
                    generic_map.insert(
                        name.clone(),
                        crate::type_checker::generics::value_generic_marker_type((*value).clone()),
                    );
                }
                continue;
            }
            if let (Ok(inner), Ok(inner_arg)) = (
                self.extract_type_from_argument(slot),
                self.extract_type_from_argument(value),
            ) {
                self.bind_value_generics(&inner, &inner_arg, marked, generic_map);
            }
        }
    }

    /// Check the argument `arg_expr` against the parameter `param_label`, with
    /// `passed` holding the parameter's type and the argument's. One the
    /// receiver's type refuses only because the receiver was written holding
    /// nothing but `None` (`xs.push(Some(1))` after `var xs = List([None])`)
    /// names that type instead.
    fn check_argument(
        &mut self,
        param_label: &str,
        passed: (&Type, Type),
        arg_expr: Option<&Expression>,
        site: OutSite<'_>,
        context: &mut Context,
    ) {
        let (param_type, arg_type) = (passed.0, &passed.1);
        if self.accepts_value_at(param_type, arg_type, arg_expr, context) {
            return;
        }
        let names_receiver = site.receiver.zip(arg_expr).is_some_and(|(receiver, arg)| {
            let stored = PlaceUse::Stored(Some(arg));
            self.refine_binding_to_hold(receiver, param_type, arg_type, stored, context)
        });
        if !names_receiver {
            self.report_argument_mismatch(param_label, passed, arg_expr, site.span);
        }
    }

    /// Report the argument `arg_expr` refused for the parameter `param_label`,
    /// with `mismatch` holding the parameter's type and the argument's, read
    /// again in case storing it bound a call the argument is.
    fn report_argument_mismatch(
        &mut self,
        param_label: &str,
        mismatch: (&Type, Type),
        arg_expr: Option<&Expression>,
        span: Span,
    ) {
        let (expected, arg_type) = mismatch;
        let arg_type = match arg_expr {
            Some(expr) => self.settled_value_type(expr, arg_type),
            None => arg_type,
        };
        let worded = worded_sides(expected, &arg_type);
        let message = format!(
            "Type mismatch for argument {param_label}: expected {}, got {}",
            worded.expected, worded.found
        );
        match arg_expr {
            Some(value) => self.report_mismatch_at(message, value, (expected, &arg_type)),
            None => {
                let help = self.conversion_help(expected, &arg_type);
                self.report_type_mismatch(
                    DiagnosticCode::TypTypeMismatch,
                    message,
                    span,
                    TypeSides::of(expected, &arg_type),
                    help,
                );
            }
        }
    }

    /// Runs `read` with the visibility gate lifted, for reading a part of a
    /// callee's declaration: its type parameters' bounds, its parameter types
    /// or its return type.
    ///
    /// The callee declared these types, not the caller. Resolving them under
    /// the caller's import list would reject a type the caller never names —
    /// `use m.{f}` imports `f`, and `f`'s signature is read on behalf of the
    /// module that wrote it. What the caller writes itself stays gated.
    ///
    /// A type the callee's module keeps private is refused at `call_site`,
    /// where the caller receives it, not where the callee's module wrote it.
    pub(crate) fn reading_declared_signature<T>(
        &mut self,
        call_site: Span,
        read: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let previous = std::mem::replace(&mut self.resolving_declared_signature, true);
        let previous_site = self.declared_signature_site.replace(call_site);
        let result = read(self);
        self.resolving_declared_signature = previous;
        self.declared_signature_site = previous_site;
        result
    }

    fn declared_return_type(
        &mut self,
        func_data: &crate::ast::types::FunctionTypeData,
        call_site: Span,
        context: &mut Context,
    ) -> Type {
        if let Some(rt_expr) = &func_data.return_type {
            self.reading_declared_signature(call_site, |checker| {
                checker.resolve_type_expression(rt_expr, context)
            })
        } else {
            ast_factory::make_type(TypeKind::Void)
        }
    }

    fn validate_parameter_residency_annotation(
        &mut self,
        param: &Parameter,
        arg_expr: &Expression,
        context: &Context,
    ) {
        if let Some(residency) = param.residency {
            let arg_residency = self.infer_expression_residency(arg_expr, context);

            match (residency, arg_residency) {
                (
                    crate::ast::statement::BindingResidency::Host,
                    Some(crate::ast::statement::BindingResidency::Gpu),
                ) => {
                    let arg_name = self.gpu_resident_identifier(arg_expr, context);
                    if let Some(name) = arg_name {
                        self.report_error(DiagnosticCode::TarGpuResidencyViolation,
                            format!(
                                "parameter '{}' is explicitly marked 'host' but received gpu-resident '{}'",
                                param.name, name
                            ),
                            arg_expr.span,
                        );
                    }
                }
                (
                    crate::ast::statement::BindingResidency::Gpu,
                    Some(crate::ast::statement::BindingResidency::Host),
                ) => {
                    self.report_error(DiagnosticCode::TypFunctionSignature,
                        format!(
                            "parameter '{}' is explicitly marked 'gpu' but received host-resident argument",
                            param.name
                        ),
                        arg_expr.span,
                    );
                }
                _ => {}
            }
        }
    }

    fn infer_expression_residency(
        &self,
        expr: &Expression,
        context: &Context,
    ) -> Option<crate::ast::statement::BindingResidency> {
        if self.gpu_resident_identifier(expr, context).is_some() {
            Some(crate::ast::statement::BindingResidency::Gpu)
        } else {
            Some(crate::ast::statement::BindingResidency::Host)
        }
    }

    /// State the ordering a call needs of the elements it sorts, against the
    /// body that writes the call.
    ///
    /// Only a call written as a bare name carries this: the intrinsics that
    /// order a container's elements are declared as free functions, and the
    /// container they are handed is their first argument.
    fn record_elements_used_by_call(
        &mut self,
        func: &Expression,
        positional_args: &[(&Expression, Type)],
        context: &Context,
    ) {
        let ExpressionKind::Identifier(callee, _) = &func.node else {
            return;
        };
        let Some((_, container_ty)) = positional_args.first() else {
            return;
        };
        self.record_elements_a_call_uses(callee, container_ty, context);
    }

    fn validate_out_parameter<'e>(
        &mut self,
        param_label: &str,
        argument: Option<OutArgument<'e>>,
        (param_type, arg_type): (&Type, &Type),
        site: OutSite<'e>,
        places: &mut CallPlaces<'e>,
        context: &Context,
    ) {
        if let Some(argument) = argument {
            let arg = argument.value;
            self.out_arguments.record(site.call_id, arg.id);
            let out_site = OutSite {
                span: arg.span,
                ..site
            };
            let is_kept =
                self.validate_out_argument_place(param_label, arg, places, out_site, context);
            if is_kept {
                self.require_out_mark(param_label, argument, site);
            }
        }
        let value = argument.map(|argument| argument.value);
        let agrees = self.out_types_agree(param_type, arg_type, context)
            // A binding whose type a value left open takes the parameter's,
            // and the body is checked again with it there.
            || value.is_some_and(|value| {
                let read = PlaceUse::Read;
                self.refine_binding_to_hold(value, arg_type, param_type, read, context)
            });
        if !agrees {
            self.refuse_out_argument_type(param_label, (param_type, arg_type), value, site.span);
        }
    }

    /// Whether an argument of `arg` can be bound to an `out` parameter of
    /// `param`: exactly the same type, since the callee writes through it. Two
    /// arrays agree when their elements do and their sizes fold to the same
    /// number, so `Array<int, N>` with `const N = 4` agrees with `Array<int, 4>`.
    pub(crate) fn out_types_agree(&self, param: &Type, arg: &Type, context: &Context) -> bool {
        if param == arg {
            return true;
        }
        let (Some((param_element, param_size)), Some((arg_element, arg_size))) = (
            crate::ast::types::array_element_and_size(&param.kind),
            crate::ast::types::array_element_and_size(&arg.kind),
        ) else {
            return false;
        };
        let size = |arg| Self::try_eval_const_argument(arg, Some(context));
        param_element == arg_element
            && size(param_size).is_some()
            && size(param_size) == size(arg_size)
    }

    /// Who a call to `func` hands its `out` arguments to.
    fn out_taker(&self, func: &Expression) -> OutTaker {
        let named = match &func.node {
            ExpressionKind::Member(_, member) => member.id,
            _ => func.id,
        };
        let kind = (self.fn_analysis.callee_kinds.get(&func.id))
            .or_else(|| self.fn_analysis.callee_kinds.get(&named));
        match kind {
            Some(CalleeKind::Runtime | CalleeKind::Intrinsic) => OutTaker::Builtin,
            Some(CalleeKind::Program | CalleeKind::VariantConstructor) | None => OutTaker::Lowered,
        }
    }

    /// Refuses the argument `arg_expr`, whose type does not agree with the
    /// `out` parameter `param_label` (see [`Self::out_types_agree`]), pointing
    /// at the use its binding took that type from when it was written without
    /// one.
    fn refuse_out_argument_type(
        &mut self,
        param_label: &str,
        (param_type, arg_type): (&Type, &Type),
        arg_expr: Option<&Expression>,
        span: Span,
    ) {
        if matches!(param_type.kind, TypeKind::Error) || matches!(arg_type.kind, TypeKind::Error) {
            return;
        }
        let named = arg_expr.and_then(|arg| self.disagreeing_use_help(arg, param_type));
        let (help, related) = match named {
            Some((help, note)) => (help, vec![note]),
            None => {
                let help = format!(
                    "an `out` parameter is written through, so pass a variable declared exactly \
                     `{}`",
                    spelled(param_type)
                );
                (help, Vec::new())
            }
        };
        let worded = worded_sides(param_type, arg_type);
        self.push_type_mismatch(
            DiagnosticCode::TypTypeMismatch,
            format!(
                "Type mismatch for argument {param_label}: expected {}, got {}",
                worded.expected, worded.found
            ),
            arg_expr.map_or(span, |arg| arg.span),
            TypeSides::of(param_type, arg_type),
            help,
            MismatchExtras {
                repair: None,
                related,
            },
        );
    }

    fn infer_constructor_call(
        &mut self,
        inner_type: &Type,
        site: CallSite<'_, '_>,
        context: &mut Context,
    ) -> Type {
        let out_site = site.out_site();
        let CallSite {
            positional_args,
            mut named_args,
            span,
            ..
        } = site;
        if let TypeKind::Custom(name, type_args) = &inner_type.kind {
            let type_def = self.resolve_visible_type(name, context).cloned();

            if let Some(TypeDefinition::Class(def)) = &type_def {
                if def.is_abstract {
                    self.report_error(DiagnosticCode::TypClassDefinition,
                        format!(
                            "Cannot instantiate abstract class '{}'. Abstract classes cannot be instantiated directly.",
                            crate::type_checker::diagnostics::shown_type_name(name)
                        ),
                        span,
                    );
                    return make_type(TypeKind::Error);
                }

                if let Some(ty) =
                    self.try_infer_list_constructor(name, type_args, positional_args, span, context)
                {
                    self.record_builtin_collection_instantiation(&ty);
                    return ty;
                }

                if let Some(ty) =
                    self.try_infer_map_constructor(name, type_args, positional_args, span, context)
                {
                    self.record_builtin_collection_instantiation(&ty);
                    return ty;
                }

                if let Some(ty) =
                    self.try_infer_set_constructor(name, type_args, positional_args, span, context)
                {
                    self.record_builtin_collection_instantiation(&ty);
                    return ty;
                }

                if let Some(ty) = self.try_infer_array_constructor(
                    name,
                    type_args,
                    positional_args,
                    span,
                    context,
                ) {
                    self.record_builtin_collection_instantiation(&ty);
                    return ty;
                }

                self.validate_class_generics(def, name, type_args, span, context);

                if def.generics.is_some() {
                    if let Some(args) = type_args {
                        match self.resolve_type_arg_tuple(args, context) {
                            Some(resolved) => {
                                self.record_class_built_in_body(name, &resolved, span, context);
                                self.record_generic_class_instantiation(name, resolved);
                            }
                            None => self.record_class_computed_in_body(name, args, span, context),
                        }
                    }
                }
                self.record_construction_sites(name, type_args.as_deref(), span, context);

                let init_method = (self.find_init_method(def))
                    .map(|(declaring, init)| (declaring.to_string(), init.clone()));

                if let Some(init_method) = init_method {
                    self.validate_class_init_args(
                        def,
                        &init_method,
                        positional_args,
                        &mut named_args,
                        type_args,
                        out_site,
                        context,
                    );
                } else {
                    // No init method anywhere in the chain → MIR maps each
                    // constructor argument directly onto a declared field
                    // (`lower_class_constructor`). The type checker must
                    // gate the same field/arg pairing here; otherwise a
                    // layout-incompatible argument (e.g. `List<F32>` flowing
                    // into a `List<float>` field) reaches codegen unchecked
                    // and reads garbage at run time.
                    self.validate_class_field_args(
                        def,
                        positional_args,
                        &mut named_args,
                        type_args,
                        span,
                        context,
                    );
                }

                return make_type(TypeKind::Custom(name.clone(), type_args.clone()));
            }

            if let Some(TypeDefinition::Struct(def)) = type_def {
                return self.infer_struct_constructor(
                    def,
                    name,
                    type_args,
                    positional_args,
                    named_args,
                    span,
                    context,
                );
            }

            // A constructor-shaped call on a `Custom` type with no visible
            // definition is most often a stdlib collection used without its
            // module (e.g. `Array<int, 3>(..)`); surface the import hint.
            if self.report_hidden_type_import_hint(name, span) {
                return make_type(TypeKind::Error);
            }
        }
        self.report_error(
            DiagnosticCode::TypNotCallable,
            format!("Type '{}' is not callable", spelled(inner_type)),
            span,
        );
        make_type(TypeKind::Error)
    }

    /// Record a builtin collection constructor's element types as a generic-class
    /// instantiation.
    ///
    /// A collection constructor resolves to `Custom("List", [T])` and returns
    /// before the generic-class recording path runs. Without this the
    /// collection's Miri-defined methods (`remove_at`, `pop`) are lowered only
    /// once, with the element falling back to pointer width, so any element type
    /// other than a pointer-width integer declares a signature that conflicts
    /// with the single generic body.
    fn record_builtin_collection_instantiation(&mut self, ty: &Type) {
        let TypeKind::Custom(name, Some(args)) = &ty.kind else {
            return;
        };
        if BuiltinCollectionKind::from_name(name).is_none() {
            return;
        }
        let name = name.clone();
        let args = args.clone();
        let mut resolved = Vec::with_capacity(args.len());
        for arg in &args {
            let Ok(concrete) = self.extract_type_from_argument(arg) else {
                return;
            };
            resolved.push(concrete);
        }
        if !resolved.iter().all(type_arg_is_concrete) {
            return;
        }
        self.record_generic_class_instantiation(&name, resolved);
    }

    fn try_infer_list_constructor(
        &mut self,
        name: &str,
        type_args: &Option<Vec<TypeArgument>>,
        positional_args: &[(&Expression, Type)],
        span: Span,
        context: &mut Context,
    ) -> Option<Type> {
        if BuiltinCollectionKind::from_name(name) != Some(BuiltinCollectionKind::List) {
            return None;
        }
        if let Some((_, argument)) = positional_args.first() {
            self.record_list_argument_copied(argument, span, context);
        }

        if let Some(args) = type_args {
            if args.len() != 1 {
                self.report_error(
                    DiagnosticCode::TypGenericArgumentCount,
                    format!(
                        "Class 'List<T>' expects 1 generic argument, got {}",
                        args.len()
                    ),
                    span,
                );
                return Some(make_type(TypeKind::Error));
            }
            let elem_type = self.resolve_type_argument(&args[0], context);
            if let Some((arg_expr, arg_type)) = positional_args.first() {
                if !self.list_argument_fits_written_element(
                    &elem_type, arg_expr, arg_type, span, context,
                ) {
                    return Some(make_type(TypeKind::Error));
                }
            }
            return Some(make_type(TypeKind::Custom(
                BuiltinCollectionKind::List.name().to_string(),
                Some(vec![self.create_type_argument(elem_type)]),
            )));
        }

        if let Some((_, arg_type)) = positional_args.first() {
            let Some(elem_expr) = sequence_element_expression(arg_type) else {
                self.report_error(DiagnosticCode::TypBuiltinConstructor,
                    format!(
                        "List(...) expects an array or list argument, got '{}'. Use 'List<T>()' for an empty list or 'List([...])' to convert an array",
                        spelled(arg_type)
                    ),
                    span,
                );
                return Some(make_type(TypeKind::Error));
            };
            let elem_type = self.resolve_type_argument(elem_expr, context);
            return Some(make_type(TypeKind::Custom(
                BuiltinCollectionKind::List.name().to_string(),
                Some(vec![self.create_type_argument(elem_type)]),
            )));
        }

        self.report_error(
            DiagnosticCode::TypGenericArgumentCount,
            "Cannot instantiate generic class 'List<T>' without explicit type arguments"
                .to_string(),
            span,
        );
        Some(make_type(TypeKind::Error))
    }

    /// Whether a `List<T>(arg)` argument is a sequence whose elements a list of
    /// `T` can copy.
    ///
    /// Lowering hands the argument straight to the list-copy runtime routines,
    /// which read it as a sequence header and copy element words at the stride
    /// of `T`. A scalar, a set, or a sequence of another element type is read
    /// as something it is not — a wild read, not a conversion — so the shape is
    /// a type error rather than a coercion.
    fn sequence_argument_fits_element(
        &self,
        elem_type: &Type,
        arg_expr: &Expression,
        arg_type: &Type,
        context: &Context,
    ) -> bool {
        // A prior diagnostic already named the real problem; adding a second
        // one here would bury it.
        if matches!(arg_type.kind, TypeKind::Error) {
            return true;
        }
        let Some(actual_elem) = sequence_element_expression(arg_type) else {
            return false;
        };
        let Ok(actual_elem_type) = self.extract_type_from_argument(actual_elem) else {
            return false;
        };
        if matches!(arg_expr.node, ExpressionKind::Array(_, _)) {
            // The literal's elements are materialized for this list, so an
            // untyped literal still adapts to the written element type
            // (`List<u8>([200, 7])`, `List<f32>([1.5])`).
            return self.are_compatible(elem_type, &actual_elem_type, context);
        }
        // A sequence that already exists has its elements laid out at its own
        // element width. Copying them word for word into an element of another
        // width reads garbage — two `i32` elements arrive as one `int` — so
        // integer widening, which is sound for a scalar, is not sound here.
        let host_bits = |ty: &Type| crate::ast::types::integer_sign_and_bits(&ty.kind, false);
        if let (Some((_, declared_width)), Some((_, actual_width))) =
            (host_bits(elem_type), host_bits(&actual_elem_type))
        {
            if declared_width != actual_width {
                return false;
            }
        }
        let declared_elem = self.create_type_argument(elem_type.clone());
        self.check_inner_type_compatible(&declared_elem, actual_elem, context)
    }

    /// Whether `arg` is a map literal whose keys and values can be the entries
    /// of a `Map<k_type, v_type>`.
    ///
    /// Mirrors [`Self::sequence_argument_fits_element`] for the two-slot case.
    /// An empty literal leaves both open, so it agrees with any.
    fn map_argument_fits_entries(
        &self,
        k_type: &Type,
        v_type: &Type,
        arg_expr: &Expression,
        arg_type: &Type,
        context: &Context,
    ) -> bool {
        // A prior diagnostic already named the real problem.
        if matches!(arg_type.kind, TypeKind::Error) {
            return true;
        }
        if !matches!(&arg_expr.node, ExpressionKind::Map(_)) {
            return false;
        }
        let TypeKind::Custom(name, Some(cargs)) = &arg_type.kind else {
            return false;
        };
        if BuiltinCollectionKind::from_name(name.as_str()) != Some(BuiltinCollectionKind::Map)
            || cargs.len() != 2
        {
            return false;
        }
        let declared = [k_type, v_type];
        for (slot, written) in cargs.iter().enumerate() {
            let declared_slot = self.create_type_argument(declared[slot].clone());
            if !self.check_inner_type_compatible(&declared_slot, written, context) {
                return false;
            }
        }
        true
    }

    fn try_infer_map_constructor(
        &mut self,
        name: &str,
        type_args: &Option<Vec<TypeArgument>>,
        positional_args: &[(&Expression, Type)],
        span: Span,
        context: &mut Context,
    ) -> Option<Type> {
        if BuiltinCollectionKind::from_name(name) != Some(BuiltinCollectionKind::Map) {
            return None;
        }

        if let Some(args) = type_args {
            if args.len() == 2 {
                let k_type = self.resolve_type_argument(&args[0], context);
                let v_type = self.resolve_type_argument(&args[1], context);
                // As for a set: the type arguments say what the map holds, not
                // whether the argument is something it can be built from.
                if let Some((arg_expr, arg_type)) = positional_args.first() {
                    if !self
                        .map_argument_fits_entries(&k_type, &v_type, arg_expr, arg_type, context)
                    {
                        self.report_error(
                            DiagnosticCode::TypBuiltinConstructor,
                            format!(
                                "Map<{0}, {1}>(...) expects a map literal of '{0}' to '{1}', got '{2}'. Use 'Map<{0}, {1}>()' for an empty map",
                                spelled(&k_type),
                                spelled(&v_type),
                                spelled(arg_type)
                            ),
                            span,
                        );
                        return Some(make_type(TypeKind::Error));
                    }
                }
                return Some(make_type(TypeKind::Custom(
                    BuiltinCollectionKind::Map.name().to_string(),
                    Some(vec![
                        self.create_type_argument(k_type),
                        self.create_type_argument(v_type),
                    ]),
                )));
            } else {
                self.report_error(
                    DiagnosticCode::TypGenericArgumentCount,
                    format!(
                        "Class 'Map<K, V>' expects 2 generic arguments, got {}",
                        args.len()
                    ),
                    span,
                );
                return Some(make_type(TypeKind::Error));
            }
        }

        if let Some((arg_expr, arg_type)) = positional_args.first() {
            if !matches!(&arg_expr.node, ExpressionKind::Map(_)) {
                self.report_error(DiagnosticCode::TypBuiltinConstructor,
                    "Map(...) only accepts a map literal argument like '{\"key\": value}'. Use 'Map<K, V>()' for an empty map".to_string(),
                    span,
                );
                return Some(make_type(TypeKind::Error));
            }
            if let TypeKind::Custom(cname, Some(cargs)) = &arg_type.kind {
                if BuiltinCollectionKind::from_name(cname.as_str())
                    == Some(BuiltinCollectionKind::Map)
                    && cargs.len() == 2
                {
                    return Some(make_type(TypeKind::Custom(
                        BuiltinCollectionKind::Map.name().to_string(),
                        Some(cargs.clone()),
                    )));
                }
            }
        }

        self.report_error(
            DiagnosticCode::TypGenericArgumentCount,
            "Cannot instantiate generic class 'Map<K, V>' without explicit type arguments"
                .to_string(),
            span,
        );
        Some(make_type(TypeKind::Error))
    }

    /// Whether `arg` is a set literal whose elements can be the elements of a
    /// `Set<elem_type>`.
    ///
    /// A set has its own element extraction rather than the sequence one, which
    /// answers for lists and arrays only — a list constructor refuses a set
    /// argument, and sharing the extraction would quietly accept it.
    fn set_argument_fits_element(
        &self,
        elem_type: &Type,
        arg_expr: &Expression,
        arg_type: &Type,
        context: &Context,
    ) -> bool {
        // A prior diagnostic already named the real problem.
        if matches!(arg_type.kind, TypeKind::Error) {
            return true;
        }
        // An empty brace literal names no elements, so it reads as an empty map
        // and is equally the contents of an empty set. `Set<T>({})` is written
        // that way and has always meant the empty set.
        if let ExpressionKind::Map(pairs) = &arg_expr.node {
            return pairs.is_empty();
        }
        if !matches!(&arg_expr.node, ExpressionKind::Set(_)) {
            return false;
        }
        let written = match &arg_type.kind {
            TypeKind::Set(inner) => inner.as_ref(),
            TypeKind::Custom(name, Some(args))
                if BuiltinCollectionKind::from_name(name.as_str())
                    == Some(BuiltinCollectionKind::Set) =>
            {
                match args.first() {
                    Some(first) => first,
                    None => return false,
                }
            }
            _ => return false,
        };
        let declared = self.create_type_argument(elem_type.clone());
        self.check_inner_type_compatible(&declared, written, context)
    }

    /// Whether `arg_expr`, typed `arg_type`, the argument of a `List<T>(..)`
    /// written with element type `elem_type`, can build the list, each refusal
    /// reported: a literal's elements are settled at the element type, and the
    /// first one that cannot be is refused at that element.
    fn list_argument_fits_written_element(
        &mut self,
        elem_type: &Type,
        arg_expr: &Expression,
        arg_type: &Type,
        span: Span,
        context: &mut Context,
    ) -> bool {
        // The type argument is the declared element width, so the
        // literals written in the argument take it — otherwise each
        // keeps the default `int` and fills only part of a wider slot.
        self.widen_sequence_argument_elements(arg_expr, arg_type, elem_type, context);
        self.narrow_sequence_argument_elements(arg_expr, arg_type, elem_type, context);
        if let Err(refused) = self.settle_literal_elements(arg_expr, elem_type, context) {
            self.refuse_constructor_element(
                &format!(
                    "List<{0}>(...) expects an array or list of '{0}'",
                    spelled(elem_type)
                ),
                refused,
            );
            return false;
        }
        // A literal argument is recorded at the element type once its
        // elements fit there, so it is judged at what it is built as.
        let arg_type = self
            .get_type(arg_expr.id)
            .cloned()
            .unwrap_or(arg_type.clone());
        if !self.sequence_argument_fits_element(elem_type, arg_expr, &arg_type, context) {
            self.report_error(
                DiagnosticCode::TypBuiltinConstructor,
                format!(
                    "List<{0}>(...) expects an array or list of '{0}', got '{1}'. Use 'List<{0}>()' for an empty list",
                    spelled(elem_type), spelled(&arg_type)
                ),
                span,
            );
            return false;
        }
        true
    }

    /// Whether `arg_expr`, typed `arg_type`, the argument of a `Set<T>(..)`
    /// written with element type `elem_type`, can build the set, each refusal
    /// reported as [`Self::list_argument_fits_written_element`] reports it.
    fn set_argument_fits_written_element(
        &mut self,
        elem_type: &Type,
        arg_expr: &Expression,
        arg_type: &Type,
        span: Span,
        context: &mut Context,
    ) -> bool {
        if let Err(refused) = self.settle_literal_elements(arg_expr, elem_type, context) {
            self.refuse_constructor_element(
                &format!(
                    "Set<{0}>(...) expects a set literal of '{0}'",
                    spelled(elem_type)
                ),
                refused,
            );
            return false;
        }
        if !self.set_argument_fits_element(elem_type, arg_expr, arg_type, context) {
            self.report_error(
                DiagnosticCode::TypBuiltinConstructor,
                format!(
                    "Set<{0}>(...) expects a set literal of '{0}', got '{1}'. Use 'Set<{0}>()' for an empty set",
                    spelled(elem_type), spelled(arg_type)
                ),
                span,
            );
            return false;
        }
        true
    }

    /// Refuses `refused`, one element of a collection constructor's literal
    /// argument that cannot be built at the element type the constructor
    /// was written with, at that element; `expectation` says what the
    /// constructor takes.
    fn refuse_constructor_element(&mut self, expectation: &str, refused: &Expression) {
        let message = match self.get_type(refused.id) {
            Some(found) => format!(
                "{expectation}, but this element is '{}'",
                value_spelling(found)
            ),
            None => expectation.to_string(),
        };
        self.report_error(DiagnosticCode::TypBuiltinConstructor, message, refused.span);
    }

    fn try_infer_set_constructor(
        &mut self,
        name: &str,
        type_args: &Option<Vec<TypeArgument>>,
        positional_args: &[(&Expression, Type)],
        span: Span,
        context: &mut Context,
    ) -> Option<Type> {
        if BuiltinCollectionKind::from_name(name) != Some(BuiltinCollectionKind::Set) {
            return None;
        }

        if let Some(args) = type_args {
            if args.len() == 1 {
                let elem_type = self.resolve_type_argument(&args[0], context);
                // Writing the element type does not excuse the argument from
                // being one the set can be built from: lowering reads it only
                // when it is a set literal, and drops anything else silently.
                if let Some((arg_expr, arg_type)) = positional_args.first() {
                    if !self.set_argument_fits_written_element(
                        &elem_type, arg_expr, arg_type, span, context,
                    ) {
                        return Some(make_type(TypeKind::Error));
                    }
                }
                return Some(make_type(TypeKind::Custom(
                    BuiltinCollectionKind::Set.name().to_string(),
                    Some(vec![self.create_type_argument(elem_type)]),
                )));
            } else {
                self.report_error(
                    DiagnosticCode::TypGenericArgumentCount,
                    format!(
                        "Class 'Set<T>' expects 1 generic argument, got {}",
                        args.len()
                    ),
                    span,
                );
                return Some(make_type(TypeKind::Error));
            }
        }

        if let Some((arg_expr, arg_type)) = positional_args.first() {
            if !matches!(&arg_expr.node, ExpressionKind::Set(_)) {
                self.report_error(DiagnosticCode::TypBuiltinConstructor,
                    "Set(...) only accepts a set literal argument like '{1, 2, 3}'. Use 'Set<T>()' for an empty set".to_string(),
                    span,
                );
                return Some(make_type(TypeKind::Error));
            }
            if let TypeKind::Custom(cname, Some(cargs)) = &arg_type.kind {
                if BuiltinCollectionKind::from_name(cname.as_str())
                    == Some(BuiltinCollectionKind::Set)
                    && !cargs.is_empty()
                {
                    return Some(make_type(TypeKind::Custom(
                        BuiltinCollectionKind::Set.name().to_string(),
                        Some(cargs.clone()),
                    )));
                }
            }
        }

        self.report_error(
            DiagnosticCode::TypGenericArgumentCount,
            "Cannot instantiate generic class 'Set<T>' without explicit type arguments".to_string(),
            span,
        );
        Some(make_type(TypeKind::Error))
    }

    fn validate_class_generics(
        &mut self,
        def: &crate::type_checker::context::ClassDefinition,
        name: &str,
        type_args: &Option<Vec<TypeArgument>>,
        span: Span,
        context: &Context,
    ) {
        if let Some(generics) = &def.generics {
            let generic_names: Vec<String> = generics.iter().map(|g| g.name.clone()).collect();
            let signature = format!("{}<{}>", name, generic_names.join(", "));

            if let Some(args) = type_args {
                if generics.len() != args.len() {
                    self.report_error(
                        DiagnosticCode::TypGenericArgumentCount,
                        format!(
                            "Class '{}' expects {} generic arguments, got {}",
                            signature,
                            generics.len(),
                            args.len()
                        ),
                        span,
                    );
                } else {
                    // Each argument meets the bound its parameter declares, as
                    // one written in an annotation must: `A<int>` for
                    // `class A<X implements Named>` is refused here, before a
                    // body is compiled at a type the bound excludes.
                    self.validate_generics(type_args, &def.generics, context, span);
                }
            } else {
                self.report_error(
                    DiagnosticCode::TypGenericArgumentCount,
                    format!(
                        "Cannot instantiate generic class '{}' without explicit type arguments",
                        signature
                    ),
                    span,
                );
            }
        } else if type_args.is_some() {
            self.report_error(
                DiagnosticCode::TypGenericArgumentCount,
                format!("Class '{}' does not take generic arguments", name),
                span,
            );
        }
    }

    /// The `init` this class declares, or the nearest one it inherits, with
    /// the name of the class that declares it.
    fn find_init_method<'d>(
        &'d self,
        def: &'d crate::type_checker::context::ClassDefinition,
    ) -> Option<(&'d str, &'d crate::type_checker::context::MethodInfo)> {
        self.constructed_ancestry(def)
            .find_map(|(declaring, class)| Some((declaring, class.methods.get("init")?)))
    }

    /// The `init` constructing a value of `constructed` runs; `None` when
    /// that is no class, or a class no `init` is declared for.
    pub(crate) fn init_of(
        &self,
        constructed: &Type,
    ) -> Option<&crate::type_checker::context::MethodInfo> {
        let TypeKind::Custom(name, _) = &constructed.kind else {
            return None;
        };
        let definition = self.type_table.global_type_definitions.get(name)?;
        let TypeDefinition::Class(def) = definition else {
            return None;
        };
        self.find_init_method(def).map(|(_, init)| init)
    }

    /// `def` followed by every class it extends, nearest first, each with the
    /// name it is declared under.
    fn constructed_ancestry<'d>(
        &'d self,
        def: &'d crate::type_checker::context::ClassDefinition,
    ) -> impl Iterator<Item = (&'d str, &'d crate::type_checker::context::ClassDefinition)> {
        let definitions = &self.type_table.global_type_definitions;
        std::iter::once((def.name.as_str(), def)).chain(
            def.base_class
                .iter()
                .flat_map(|base| crate::type_checker::context::class_ancestry(base, definitions)),
        )
    }

    /// The class's own parameters bound to the type arguments a constructor
    /// call writes, a value generic's argument as its marker.
    fn constructor_substitution(
        &mut self,
        def: &crate::type_checker::context::ClassDefinition,
        type_args: &Option<Vec<TypeArgument>>,
        context: &mut Context,
    ) -> HashMap<String, Type> {
        let (Some(generics), Some(targs)) = (&def.generics, type_args) else {
            return HashMap::new();
        };
        generics
            .iter()
            .zip(targs.iter())
            .map(|(g, ta)| {
                let arg_ty = if self.extract_type_from_argument(ta).is_ok() {
                    self.resolve_type_argument(ta, context)
                } else {
                    crate::type_checker::generics::value_generic_marker_type(ta.clone())
                };
                (g.name.clone(), arg_ty)
            })
            .collect()
    }

    /// Every field an instance of `def` holds, root class first as
    /// [`collect_class_fields_all`] lists them, each at the type a constructor
    /// writing `substitution` for `def`'s own parameters fills it at.
    ///
    /// A field is written in the parameters of the class declaring it, so it
    /// is read through what the `extends` clauses bind those to — the
    /// substitution a copy of that class's body reads
    /// ([`TypeChecker::inherited_body_substitution`]) — never through `def`'s
    /// own parameter names, which may mean something else in the parent.
    ///
    /// [`collect_class_fields_all`]: crate::type_checker::context::collect_class_fields_all
    fn constructor_field_types(
        &self,
        def: &crate::type_checker::context::ClassDefinition,
        substitution: &HashMap<String, Type>,
    ) -> Vec<(String, crate::type_checker::context::FieldInfo, Type)> {
        let ancestry: Vec<_> = self.constructed_ancestry(def).collect();
        ancestry
            .into_iter()
            .rev()
            .flat_map(|(declaring, class)| {
                let declared_in =
                    self.inherited_body_substitution(&def.name, declaring, substitution);
                class
                    .fields
                    .iter()
                    .map(|(name, field)| {
                        let ty = self.substitute_type(&field.ty, &declared_in);
                        (name.clone(), field.clone(), ty)
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    /// Mirrors `lower_class_constructor`'s positional/named arg mapping for
    /// classes whose declaration has no `init` method: each constructor
    /// argument feeds directly into a declared field (walking the inheritance
    /// chain as [`Self::constructor_field_types`] reads it). Each field is
    /// compared at the type `type_args` give it through the `extends` clauses
    /// (e.g. `data: List<T>` becomes `List<float>` when the instantiation is
    /// `Wrap<float>`).
    fn validate_class_field_args(
        &mut self,
        def: &crate::type_checker::context::ClassDefinition,
        positional_args: &[(&Expression, Type)],
        named_args: &mut HashMap<String, (&Expression, Type, Span)>,
        type_args: &Option<Vec<TypeArgument>>,
        span: Span,
        context: &mut Context,
    ) {
        let substitution = self.constructor_substitution(def, type_args, context);
        let all_fields = self.constructor_field_types(def, &substitution);

        let mut pos_iter = positional_args.iter();
        let mut unset = BTreeSet::new();

        for (field_name, field_info, concrete_field_type) in &all_fields {
            let (arg_expr, arg_type) = if let Some((expr, ty)) = pos_iter.next() {
                (Some(*expr), Some(ty.clone()))
            } else if let Some((expr, ty, _)) = named_args.remove(field_name.as_str()) {
                (Some(expr), Some(ty))
            } else {
                // A field left out starts at its initializer or at `None`;
                // one with neither has no value to start at.
                if must_be_set(field_info) {
                    unset.insert(field_name.clone());
                }
                continue;
            };

            if let Some(arg_type) = arg_type {
                if matches!(arg_type.kind, TypeKind::Error)
                    || matches!(concrete_field_type.kind, TypeKind::Error)
                {
                    continue;
                }
                // The field declares a width, so a literal initializer takes it.
                let arg_type = arg_expr
                    .and_then(|e| {
                        self.build_at_declared(e, &arg_type, concrete_field_type, context)
                    })
                    .unwrap_or(arg_type);
                if !self.accepts_value_at(concrete_field_type, &arg_type, arg_expr, context) {
                    let help = self.conversion_help(concrete_field_type, &arg_type);
                    let worded = worded_sides(concrete_field_type, &arg_type);
                    self.report_type_mismatch(
                        DiagnosticCode::TypTypeMismatch,
                        format!(
                            "Type mismatch for field '{}': expected {}, got {}",
                            field_name, worded.expected, worded.found
                        ),
                        arg_expr.map(|e| e.span).unwrap_or(span),
                        TypeSides::of(concrete_field_type, &arg_type),
                        help,
                    );
                }
            }
        }

        self.refuse_call_leaving_fields_out(&def.name, unset, span);

        if pos_iter.next().is_some() {
            self.report_error(
                DiagnosticCode::TypBuiltinConstructor,
                format!(
                    "Too many arguments for '{}' constructor: expected {}, got {}",
                    def.name,
                    all_fields.len(),
                    positional_args.len()
                ),
                span,
            );
        }

        for (arg_name, (_, _, arg_span)) in named_args.drain() {
            self.report_error(
                DiagnosticCode::TypArgumentCountMismatch,
                format!("Unknown argument '{}'", arg_name),
                arg_span,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn validate_class_init_args<'e>(
        &mut self,
        def: &crate::type_checker::context::ClassDefinition,
        (declaring, init_method): &(String, crate::type_checker::context::MethodInfo),
        positional_args: &[(&'e Expression, Type)],
        named_args: &mut HashMap<String, (&'e Expression, Type, Span)>,
        type_args: &Option<Vec<TypeArgument>>,
        site: OutSite<'e>,
        context: &mut Context,
    ) {
        // The parameters are written in the declaring class's own, which the
        // `extends` clauses bind; a copy of the body reads them the same way.
        let substitution = self.constructor_substitution(def, type_args, context);
        let substitution = self.inherited_body_substitution(&def.name, declaring, &substitution);
        let mut pos_iter = positional_args.iter();
        let mut places = CallPlaces::default();
        let span = site.span;

        for (position, (param_name, param_type)) in init_method.params.iter().enumerate() {
            let concrete_param_type = self.substitute_type(param_type, &substitution);

            let argument = match pos_iter.next() {
                Some((value, ty)) => Some((*value, ty.clone(), Some(position))),
                None => (named_args.remove(param_name)).map(|(value, ty, _)| (value, ty, None)),
            };
            let Some((value, arg_type, written_at)) = argument else {
                self.report_error(
                    DiagnosticCode::TypArgumentCountMismatch,
                    format!("Missing argument for parameter '{}'", param_name),
                    span,
                );
                continue;
            };
            if init_method.is_param_out(position) {
                self.validate_out_parameter(
                    &parameter_label(param_name, position),
                    Some(OutArgument { value, written_at }),
                    (&concrete_param_type, &arg_type),
                    site,
                    &mut places,
                    context,
                );
                continue;
            }
            places.lend(value);
            self.validate_lent_init_argument(
                param_name,
                (value, arg_type),
                &concrete_param_type,
                context,
            );
        }

        if pos_iter.next().is_some() {
            self.report_error(
                DiagnosticCode::TypBuiltinConstructor,
                format!(
                    "Too many arguments for '{}' constructor: expected {}, got {}",
                    def.name,
                    init_method.params.len(),
                    positional_args.len()
                ),
                span,
            );
        }

        for (arg_name, (_, _, arg_span)) in named_args.drain() {
            let is_param = init_method.params.iter().any(|(name, _)| *name == arg_name);
            self.report_error(
                DiagnosticCode::TypArgumentCountMismatch,
                leftover_named_argument_message(&arg_name, is_param),
                arg_span,
            );
        }
        self.refuse_lent_holders(&places, None);
    }

    /// Refuses `value`, of type `arg_type`, lent to the parameter
    /// `param_name` of an `init`, when it is no value of `declared`.
    fn validate_lent_init_argument(
        &mut self,
        param_name: &str,
        (value, arg_type): (&Expression, Type),
        declared: &Type,
        context: &mut Context,
    ) {
        // A field's declared width narrows its literal initializer, the same
        // way a function parameter's does.
        let arg_type = self
            .build_at_declared(value, &arg_type, declared, context)
            .unwrap_or(arg_type);
        if self.accepts_value_at(declared, &arg_type, Some(value), context) {
            return;
        }
        let help = self.conversion_help(declared, &arg_type);
        let worded = worded_sides(declared, &arg_type);
        self.report_type_mismatch(
            DiagnosticCode::TypTypeMismatch,
            format!(
                "Type mismatch for argument '{}': expected {}, got {}",
                param_name, worded.expected, worded.found
            ),
            value.span,
            TypeSides::of(declared, &arg_type),
            help,
        );
    }

    /// Refuses a construction of the struct `name`, defined `def`, written
    /// with more `positional_args` than it has fields; a widening one's
    /// leading vector fills `leading_width` of them.
    fn refuse_positional_past_the_fields(
        &mut self,
        name: &str,
        def: &crate::type_checker::context::StructDefinition,
        positional_args: &[(&Expression, Type)],
        leading_width: Option<usize>,
        span: Span,
    ) {
        let message = match (leading_width, positional_args.first()) {
            (Some(width), Some((_, first))) => {
                widening_past_its_fields(name, (width, first), positional_args.len() - 1)
            }
            (None, _) | (_, None) => format!(
                "Too many positional arguments for struct constructor: expected {}, got {}",
                def.fields.len(),
                positional_args.len()
            ),
        };
        self.report_error(DiagnosticCode::TypBuiltinConstructor, message, span);
    }

    #[allow(clippy::too_many_arguments)]
    fn infer_struct_constructor(
        &mut self,
        def: crate::type_checker::context::StructDefinition,
        name: &str,
        type_args: &Option<Vec<TypeArgument>>,
        positional_args: &[(&Expression, Type)],
        mut named_args: HashMap<String, (&Expression, Type, Span)>,
        span: Span,
        context: &mut Context,
    ) -> Type {
        // Type arguments written on the construction answer to the struct's
        // parameters as they do in an annotation: their count, and the bound
        // each parameter declares. A count that does not match leaves no
        // instantiation to build.
        if type_args.is_some() && !self.validate_generics(type_args, &def.generics, context, span) {
            return make_type(TypeKind::Error);
        }

        let leading = (positional_args.first())
            .and_then(|(_, first)| vector_reads::widening(name, &def, &first.kind));
        let leading_width = leading.as_ref().map(|leading| leading.width);
        let (fields, too_many_positional) = struct_type_arguments::paired_field_arguments(
            &def,
            positional_args,
            &mut named_args,
            leading,
        );
        let generic_map = self.bound_struct_parameters(&def, name, type_args, &fields, context);
        for field in &fields {
            self.check_struct_field_argument(
                field,
                def.generics.is_some(),
                &generic_map,
                span,
                context,
            );
        }

        if too_many_positional {
            self.refuse_positional_past_the_fields(
                name,
                &def,
                positional_args,
                leading_width,
                span,
            );
        }

        for (field_name, (_, _, arg_span)) in named_args {
            self.report_error(
                DiagnosticCode::TypFieldNotFound,
                format!("Unknown field '{}'", field_name),
                arg_span,
            );
        }

        let generic_args = def.generics.as_ref().map(|gens| {
            gens.iter()
                .map(|g| {
                    generic_map
                        .get(&g.name)
                        .cloned()
                        .unwrap_or(make_type(TypeKind::Error))
                })
                .map(|t| self.create_type_argument(t))
                .collect()
        });

        // A component can reach a vector without ever being written — inferred
        // from the arguments, as `Vec2('a', 'b')` infers `String` — so the
        // constructor asks the same question the written spelling is asked.
        self.validate_vector_component(name, generic_args.as_deref(), span);

        make_type(TypeKind::Custom(name.to_string(), generic_args))
    }

    fn try_infer_array_constructor(
        &mut self,
        name: &str,
        type_args: &Option<Vec<TypeArgument>>,
        positional_args: &[(&Expression, Type)],
        span: Span,
        context: &mut Context,
    ) -> Option<Type> {
        if BuiltinCollectionKind::from_name(name) != Some(BuiltinCollectionKind::Array) {
            return None;
        }

        if let Some(args) = type_args {
            if args.len() == 2 {
                let elem_type = self.resolve_type_argument(&args[0], context);
                let size_expr = args[1].clone();
                // A size refused where it was written is not refused again.
                if crate::type_checker::utils::is_error_argument(&size_expr) {
                    return Some(make_type(TypeKind::Error));
                }

                // Validate that the size expression is a compile-time constant,
                // resolving named `const`s (`Array<T, SIZE>()`) and arithmetic
                // over them (`Array<T, W * W>()`). Fold it to a literal so the
                // context-free const-eval in MIR lowering sees an integer.
                let Some(size_value) =
                    TypeChecker::try_eval_const_argument(&size_expr, Some(context))
                else {
                    self.report_error(DiagnosticCode::TypBuiltinConstructor,
                        "Array<T, N>() requires a compile-time constant size; use integer literals or simple arithmetic like '4 * 4'".to_string(),
                        size_expr.span,
                    );
                    return Some(make_type(TypeKind::Error));
                };
                let size_expr =
                    rewritten(&size_expr, TypeArgKind::Value(ValueArg::Int(size_value)));

                // The constructor takes either nothing, leaving every element at
                // its default, or one argument per element. Any other count was
                // accepted here and refused only once MIR lowering was reached,
                // which reported it as an internal failure of the compiler
                // rather than as something the source got wrong.
                let array_type = make_type(TypeKind::Custom(
                    BuiltinCollectionKind::Array.name().to_string(),
                    Some(vec![
                        self.create_type_argument(elem_type.clone()),
                        size_expr,
                    ]),
                ));
                let written = positional_args.len();
                if written == 0 {
                    if self.refuse_unusable_array_element(
                        &elem_type,
                        &array_type,
                        args[0].span,
                        context,
                    ) {
                        return Some(make_type(TypeKind::Error));
                    }
                } else if self.refuse_unsupported_vector_component(&elem_type, args[0].span) {
                    return Some(make_type(TypeKind::Error));
                }
                if written != 0 && written as i128 != size_value {
                    self.report_error(
                        DiagnosticCode::TypBuiltinConstructor,
                        format!(
                            "Array<{0}, {1}>(...) takes either no argument or exactly {1} of them, got {2}. Use 'Array<{0}, {1}>()' for an array of defaults",
                            spelled(&elem_type), size_value, written
                        ),
                        span,
                    );
                    return Some(make_type(TypeKind::Error));
                }
                self.check_array_constructor_elements(&elem_type, positional_args, context);

                return Some(array_type);
            } else {
                self.report_error(
                    DiagnosticCode::TypGenericArgumentCount,
                    format!(
                        "Class 'Array<T, N>' expects 2 generic arguments, got {}",
                        args.len()
                    ),
                    span,
                );
                return Some(make_type(TypeKind::Error));
            }
        }

        // Array() with no arguments but explicit type args should have been caught above.
        // If we get here with positional args, it's an error.
        if !positional_args.is_empty() {
            self.report_error(DiagnosticCode::TypBuiltinConstructor,
                "Array(...) with a positional argument is not supported. Use Array<T, N>() with explicit type arguments for a sized array, or use an array literal like [1, 2, 3]".to_string(),
                span,
            );
            return Some(make_type(TypeKind::Error));
        }

        self.report_error(
            DiagnosticCode::TypGenericArgumentCount,
            "Cannot instantiate generic class 'Array<T, N>' without explicit type arguments"
                .to_string(),
            span,
        );
        Some(make_type(TypeKind::Error))
    }

    /// Check each element written into `Array<T, N>(e1, …, eN)` against `T`.
    ///
    /// Every element is a write into a slot of type `T`, so a literal takes that
    /// width the way an argument takes its parameter's, and anything else must
    /// be compatible with `T`.
    fn check_array_constructor_elements(
        &mut self,
        elem_type: &Type,
        positional_args: &[(&Expression, Type)],
        context: &mut Context,
    ) {
        for (arg, arg_type) in positional_args {
            if matches!(arg_type.kind, TypeKind::Error) {
                continue;
            }
            let arg_type = self
                .build_at_declared(arg, arg_type, elem_type, context)
                .unwrap_or_else(|| arg_type.clone());
            if !self.accepts_value_at(elem_type, &arg_type, Some(arg), context) {
                let arg_type = self.settled_value_type(arg, arg_type);
                let help = self.conversion_help(elem_type, &arg_type);
                let worded = worded_sides(elem_type, &arg_type);
                self.report_type_mismatch(
                    DiagnosticCode::TypTypeMismatch,
                    format!(
                        "Type mismatch for array element: expected {}, got {}",
                        worded.expected, worded.found
                    ),
                    arg.span,
                    TypeSides::of(elem_type, &arg_type),
                    help,
                );
            }
        }
    }

    /// Refuses the `array` of `elem_type` an `Array<T, N>()` cannot hand back,
    /// and answers whether it did. `span` covers the element type as the
    /// reader wrote it.
    ///
    /// The refusals are ordered by how much they tell the reader. A vector
    /// only fails to be zero-fillable when its component is one no collection
    /// lays out inline, and that component is what has to change, so it is named
    /// rather than the element's whole spelling. An array made gpu-resident
    /// whose zeroed elements are invalid is refused first when no device holds
    /// it, as its literal is, since building it from a literal repairs nothing;
    /// the zeroed elements are the reason only for an array a device could
    /// hold. A zero-fillable array is left to the binding's own residency
    /// check.
    fn refuse_unusable_array_element(
        &mut self,
        elem_type: &Type,
        array: &Type,
        span: Span,
        context: &Context,
    ) -> bool {
        if self.refuse_unsupported_vector_component(elem_type, span) {
            return true;
        }
        if is_zero_fillable_element(&elem_type.kind, self.layout_scope()) {
            return false;
        }
        if context.in_gpu_resident_initializer && self.refuse_unresident_type(array, span) {
            return true;
        }
        self.report_error(
            DiagnosticCode::TypBuiltinConstructor,
            format!(
                "Array<T, N>() allocates its elements zeroed, which is not a valid '{}'; build the array from a literal instead",
                spelled(elem_type)
            ),
            span,
        );
        true
    }
}

/// Whether a resolved type argument names no generic parameter, directly or
/// nested inside a container.
///
/// Only a fully concrete tuple describes an instantiation the program actually
/// asked for; one still carrying a parameter comes from a generic body being
/// checked in its own terms. A value argument is concrete once it is a folded
/// integer, the only value an instantiation records
/// ([`crate::type_checker::generics::value_generic_slot`]): the `3` in
/// `Array<int, 3>` is, a `Size` or a `Size + 1` still to be bound is not.
pub(crate) fn type_arg_is_concrete(ty: &Type) -> bool {
    match &ty.kind {
        TypeKind::Generic(_, _) => false,
        TypeKind::Custom(_, Some(args)) | TypeKind::Tuple(args) => {
            args.iter().all(|arg| match &arg.node {
                TypeArgKind::Type(inner, _) => type_arg_is_concrete(inner),
                TypeArgKind::Value(ValueArg::Int(_)) => true,
                TypeArgKind::Value(
                    ValueArg::Name(_) | ValueArg::Binary(..) | ValueArg::OutOfRange { .. },
                ) => false,
            })
        }
        TypeKind::Option(inner) => type_arg_is_concrete(inner),
        _ => true,
    }
}

/// The element type expression of an `Array<T, N>` or a `List<T>`, in either
/// the `Custom` spelling a constructor produces or the native spelling a
/// written type carries.
///
/// These are exactly the two shapes MIR's sequence lowering knows how to copy
/// element-wise, so the type checker recognizes the same pair.
fn sequence_element_expression(ty: &Type) -> Option<&TypeArgument> {
    match &ty.kind {
        TypeKind::List(inner) | TypeKind::Array(inner, _) => Some(inner),
        TypeKind::Custom(name, Some(args))
            if matches!(
                BuiltinCollectionKind::from_name(name.as_str()),
                Some(BuiltinCollectionKind::List | BuiltinCollectionKind::Array)
            ) =>
        {
            args.first()
        }
        _ => None,
    }
}

/// The byte range covering the positional arguments past `declared`.
///
/// When the callee declares at least one parameter the range opens at the end
/// of the last argument it does declare, so deleting it also removes the comma
/// separating the two. When the callee declares none the range opens at the
/// first argument instead, leaving the parentheses untouched.
fn surplus_argument_range(
    positional_args: &[(&Expression, Type)],
    declared: usize,
) -> Option<(usize, usize)> {
    let last_extra = positional_args.last()?.0.span.end;
    let start = match declared {
        0 => positional_args.first()?.0.span.start,
        _ => positional_args.get(declared.checked_sub(1)?)?.0.span.end,
    };
    if start >= last_extra {
        return None;
    }
    Some((start, last_extra))
}

/// The function a call targets and the type arguments the call writes out
/// for it (`make<String>()`), if any.
#[derive(Clone, Copy)]
struct CalledFunction<'e> {
    expression: &'e Expression,
    type_arguments: Option<&'e [Expression]>,
}

/// The arguments of one call, as the call site checks them.
struct CallSite<'a, 'e> {
    /// The arguments as the call writes them, with its `out` marks.
    written: &'e CallArguments,
    positional_args: &'a [(&'e Expression, Type)],
    named_args: HashMap<String, (&'e Expression, Type, Span)>,
    span: Span,
    call_id: usize,
    out_taker: OutTaker,
    /// What the call calls.
    callee: &'e Expression,
    /// The value a method call is made on, which the call lends beside its
    /// arguments.
    receiver: Option<&'e Expression>,
}

impl<'e> CallSite<'_, 'e> {
    /// Where the call's `out` arguments are written and who takes them.
    fn out_site(&self) -> OutSite<'e> {
        OutSite {
            span: self.span,
            call_id: self.call_id,
            taker: self.out_taker,
            callee: self.callee,
            written: self.written,
            receiver: self.receiver,
        }
    }
}

/// The value the method `func` names is called on: `h` in `h.update(…)`;
/// `None` for a callee that is no member.
fn called_receiver(func: &Expression) -> Option<&Expression> {
    let ExpressionKind::Member(receiver, _) = &func.node else {
        return None;
    };
    Some(receiver)
}

/// Where a call's arguments, or one `out` argument, are written, who the
/// call hands its `out` arguments to, and the receiver it lends beside them
/// when it calls a method.
#[derive(Clone, Copy)]
struct OutSite<'e> {
    span: Span,
    /// The id of the call expression the arguments are written in.
    call_id: usize,
    taker: OutTaker,
    /// What the call calls.
    callee: &'e Expression,
    /// The call's arguments as written, with its `out` marks.
    written: &'e CallArguments,
    receiver: Option<&'e Expression>,
}

/// An argument handed to an `out` parameter.
#[derive(Clone, Copy)]
struct OutArgument<'e> {
    /// The value handed over; for a named argument, the one it names.
    value: &'e Expression,
    /// The position it is written at, `None` for a named argument.
    written_at: Option<usize>,
}

/// Who a call hands its `out` arguments to, as far as which places it may
/// take.
#[derive(Clone, Copy)]
enum OutTaker {
    /// A function, a method or a function value this compilation lowers,
    /// which takes a field or an element by the address of its slot.
    Lowered,
    /// A runtime entry point or a compiler intrinsic, which takes only a
    /// whole variable.
    Builtin,
}

/// The bounds `func_data` declares on its type parameters, read while its
/// parameters are the scope in `context`.
fn declared_bounds(
    func_data: &crate::ast::types::FunctionTypeData,
    context: &Context,
) -> Vec<ParameterBound> {
    generic_parameter_names(func_data)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|parameter| {
            let Some(TypeDefinition::Generic(definition)) =
                context.resolve_type_definition(&parameter)
            else {
                return None;
            };
            if definition.bounds.is_empty() {
                return None;
            }
            Some(ParameterBound {
                parameter,
                bounds: definition.bounds.clone(),
            })
        })
        .collect()
}

/// The type parameters a function declares, in order, or `None` for a
/// function that declares none.
pub(crate) fn generic_parameter_names(
    func_data: &crate::ast::types::FunctionTypeData,
) -> Option<Vec<String>> {
    let generics = func_data.generics.as_ref()?;
    Some(
        generics
            .iter()
            .filter_map(|generic| {
                let ExpressionKind::GenericType(name, _, _) = &generic.node else {
                    return None;
                };
                let ExpressionKind::Identifier(name, _) = &name.node else {
                    return None;
                };
                Some(name.clone())
            })
            .collect(),
    )
}

/// The name of the binding holding the function value the callee `func`
/// calls; `None` when it calls a declared function, or is no bare name.
fn called_function_value<'e>(func: &'e Expression, context: &Context) -> Option<&'e str> {
    let ExpressionKind::Identifier(name, _) = &func.node else {
        return None;
    };
    (context.resolve_info(name)?.holds_function_value()).then_some(name.as_str())
}

/// The name of the binding the callee `func` calls a function value through
/// and how it holds the value, when it is one no kernel can call through.
fn uncallable_function_value<'e>(
    func: &'e Expression,
    context: &Context,
) -> Option<(&'e str, FunctionValueHolder)> {
    let name = called_function_value(func, context)?;
    let holder = FunctionValueHolder::of(context.resolve_info(name)?)?;
    Some((name, holder))
}

/// The message and the repair refusing device code's call to the callee
/// `name` names, because `member`, the callee itself when `is_callee` says
/// so or a function of its group, reads the binding `captured` of the body
/// declaring it.
fn nested_capture_refusal(
    name: &str,
    member: &DeclaredFunction,
    is_callee: bool,
    captured: &NestedCapture,
) -> (String, String) {
    let (holder, read) = (&member.name, &captured.name);
    let reader = if is_callee {
        format!("'{name}' reads")
    } else {
        format!("'{name}' uses '{holder}', which reads")
    };
    let message = format!(
        "{reader} '{read}' from the body declaring it, and device code cannot call a function \
         that captures a binding: the bindings of that body are not on the device"
    );
    let help = match captured.function_value {
        Some(value) => value.repair(read),
        None => {
            format!("pass '{read}' to '{holder}' as a parameter, and hand it the value at the call")
        }
    };
    (message, help)
}

/// The message for a named argument no parameter was left to take: either the
/// parameter it names was already bound by a positional argument, or no
/// parameter carries the name at all.
fn leftover_named_argument_message(name: &str, names_a_parameter: bool) -> String {
    if names_a_parameter {
        format!("Argument '{name}' is already given positionally")
    } else {
        format!("Unknown argument '{name}'")
    }
}

/// Each argument a call passes, positional or named, beside the parameter it
/// is passed for and the type `type_of` reads for it, in the order the callee
/// declares its parameters. An argument `type_of` reads no type for is left
/// out, still holding its position.
fn arguments_by_parameter<'a, T>(
    func_data: &'a crate::ast::types::FunctionTypeData,
    positional_args: &'a [(&'a Expression, T)],
    named_args: &'a HashMap<String, (&'a Expression, T, Span)>,
    type_of: impl Fn(&'a T) -> Option<&'a Type>,
) -> Vec<(&'a Parameter, &'a Expression, &'a Type)> {
    let mut positional = positional_args.iter();
    func_data
        .params
        .iter()
        .filter_map(|param| {
            let (value, ty) = positional
                .next()
                .map(|(value, ty)| (*value, ty))
                .or_else(|| {
                    named_args
                        .get(&param.name)
                        .map(|(value, ty, _)| (*value, ty))
                })?;
            Some((param, value, type_of(ty)?))
        })
        .collect()
}

/// The argument slots of an array or a class type, in order: an array's
/// element and size, or a class's type arguments.
fn generic_slots(kind: &TypeKind) -> Option<Vec<&TypeArgument>> {
    if let Some((element, size)) = crate::ast::types::array_element_and_size(kind) {
        return Some(vec![element, size]);
    }
    match kind {
        TypeKind::Custom(_, Some(args)) => Some(args.iter().collect()),
        _ => None,
    }
}
