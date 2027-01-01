// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Constructor lowering — struct and class constructors.

use crate::ast::expression::Expression;
use crate::ast::node::IdNode;
use crate::ast::type_arguments::TypeArgKind;
use crate::ast::type_arguments::TypeArgument;
use crate::ast::types;
use crate::ast::{BuiltinCollectionKind, ExpressionKind, Type, TypeKind};
use crate::diagnostics::DiagnosticCode;
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::compiler_intrinsics as intrinsics;
use crate::mir::symbol::RuntimeCallee;
use crate::mir::symbol::Symbol;
use crate::mir::{
    AggregateKind, Constant, FilledFields, Local, Operand, Place, Rvalue, StatementKind,
    Terminator, TerminatorKind,
};
use crate::runtime_fns::rt;
use crate::type_checker::context::{
    collect_class_fields_all, resolve_method_source, ClassDefinition, MethodSource,
    StructDefinition,
};
use crate::type_checker::element_layout::element_layout;
use crate::type_checker::hand_off_keeps::declaring_class_bindings;
use crate::type_checker::value_class::LayoutScope;
use crate::type_checker::vector_reads::widening_width;

use super::dispatch::resolve_inherited_method;
use super::dispatch_symbols::instantiation_substitution;
use super::helpers::coerce_rvalue_in;
use super::kept_parameters::{hand_over_kept_arguments, release_after_kept_call, KeptCall};
use super::method_dispatch::{instantiated_callee, InstantiatedCallee};
use super::out_places::{Restores, TakenArguments};
use super::variable::canonical_declared_type;
use super::wrapped_bindings::OwedWraps;
use super::{
    apply_generic_sub, build_class_generic_substitution, lower_expression, monomorphized_arguments,
    LoweringContext,
};
use crate::ast::implicit_methods::INIT_METHOD_NAME;
use crate::mir::ArgMode;
use std::collections::HashMap;

/// Lowers a struct constructor call to an Aggregate rvalue.
pub fn lower_struct_constructor(
    ctx: &mut LoweringContext,
    span: &Span,
    struct_name: &str,
    def: &StructDefinition,
    args: &[Expression],
    type_args: Option<&[TypeArgument]>,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    // A compiler-known vector is written with its component; a program's own
    // struct of the same name is constructed like any other.
    let is_vec = types::written_vec_dim(struct_name, type_args).is_some();
    let arg_watermark = ctx.body.local_decls.len();
    let (positional_args, mut named_args) = partition_constructor_args(ctx, args)?;
    let positional_args = widened_components(ctx, struct_name, def, positional_args, *span);

    // Extract concrete element type for vectors from the type_args
    let concrete_elem_type = if is_vec && !def.fields.is_empty() {
        extract_vec_concrete_elem_type(type_args)
    } else {
        None
    };

    // A field is stored at the type the struct is instantiated with: the
    // declared `U` names the struct's own parameter, and converting an argument
    // to it would turn a float into an integer word or cut a 128-bit value.
    let field_subs = struct_type_arguments(def, type_args);

    // Build operands in field declaration order
    let mut operands = Vec::with_capacity(def.fields.len());
    let mut pos_iter = positional_args.into_iter();
    let mut owed = OwedWraps::default();

    for (field, (field_name, field_ty, _visibility)) in def.fields.iter().enumerate() {
        let (arg, value) = if let Some(arg) = pos_iter.next() {
            arg
        } else if let Some(arg) = named_args.remove(field_name.as_str()) {
            arg
        } else {
            return Err(LoweringError::missing_struct_field(
                field_name.clone(),
                struct_name.to_string(),
                *span,
            ));
        };

        let field_ty = apply_generic_sub(field_ty, &field_subs);
        let at = (field, arg_watermark, *span);
        operands.push(field_operand(
            ctx,
            (arg, Some(value)),
            &field_ty,
            at,
            &mut owed,
        ));
    }
    owed.settle(ctx, operands.iter_mut().map(Some).collect());

    let struct_ty = if is_vec || def.generics.is_none() {
        build_struct_constructor_type(struct_name, is_vec, concrete_elem_type.as_ref(), *span)
    } else {
        // A generic struct is built at the instantiation the call was recorded
        // at: typed bare, its temp is released through the shared thunk,
        // which skips every field written at a parameter.
        Type::new(
            TypeKind::Custom(
                struct_name.to_string(),
                type_args.map(<[TypeArgument]>::to_vec),
            ),
            *span,
        )
    };

    let destination = if let Some(d) = dest {
        d
    } else {
        Place::new(ctx.push_temp(struct_ty.clone(), *span))
    };

    let dest_local = destination.local;

    if is_vec {
        ctx.body.local_decls[dest_local.0].set_ty(struct_ty.clone());
    }

    Ok(store_struct_aggregate(
        ctx,
        destination,
        (struct_ty, operands),
        arg_watermark,
        *span,
    ))
}

/// Stores `operands` into `target` as a struct of `struct_ty`, then releases
/// each temp built since `watermark` to hold a field value: the aggregate has
/// taken its own reference to it. Returns the stored struct.
pub(crate) fn store_struct_aggregate(
    ctx: &mut LoweringContext,
    target: Place,
    (struct_ty, operands): (Type, Vec<Operand>),
    watermark: usize,
    span: Span,
) -> Operand {
    ctx.push_statement(crate::mir::Statement {
        kind: StatementKind::Assign(
            target.clone(),
            Rvalue::Aggregate(AggregateKind::Struct(struct_ty), operands.clone()),
        ),
        span,
    });
    release_field_temps(ctx, &operands, target.local, watermark, span);
    Operand::Copy(target)
}

/// A constructor argument brought to the type of the field it initializes.
///
/// Both sides are compared in canonical form: `Option<int>` and `int?` are one
/// type, and coercing between the two spellings would box the value twice. A
/// value short of an optional layer is wrapped as `Some` into a temp, which
/// retains the payload it reads — as a box holding it, or as the payload's own
/// pointer when the optional is laid out that way; the temp the argument was
/// built in, when this
/// constructor created it, is then released, or it keeps a reference nothing
/// ever gives back.
pub(crate) fn coerce_to_field(
    ctx: &mut LoweringContext,
    (op, op_ty): Argument,
    field_ty: &Type,
    arg_watermark: usize,
    span: Span,
) -> Operand {
    let op_ty = canonical_declared_type(ctx.type_checker, &op_ty);
    let target_ty = canonical_declared_type(ctx.type_checker, field_ty);
    if op_ty.kind == target_ty.kind || super::helpers::spellings_of_one_value(&op_ty, &target_ty) {
        return op;
    }
    let temp = ctx.push_temp(target_ty.clone(), span);
    let rvalue = coerce_rvalue_in(ctx, op.clone(), &op_ty, &target_ty, span);
    ctx.push_statement(crate::mir::Statement {
        kind: StatementKind::Assign(Place::new(temp), rvalue),
        span,
    });
    super::helpers::release_coerced_source(ctx, &op, &op_ty, &target_ty, arg_watermark, span);
    Operand::Copy(Place::new(temp))
}

/// A lowered constructor argument and the type of the value it carries.
///
/// The type is read with the argument, not off the operand afterwards: an
/// argument read in place off another instance's field is a projected place,
/// whose operand type is the instance's own, so an optional field handed on
/// would look like a value that still needs wrapping in `Some`.
pub(crate) type Argument = (Operand, Type);

/// Lowers `value` into an [`Argument`].
pub(crate) fn lower_argument(
    ctx: &mut LoweringContext,
    value: &Expression,
) -> Result<Argument, LoweringError> {
    let op = super::sequencing::lower_operand(ctx, value)?;
    let ty = super::dispatch::argument_type(ctx, &op, value);
    Ok((op, ty))
}

/// A constructor argument, lowered, with the expression it was lowered from.
type WrittenArgument<'a> = (Argument, &'a Expression);

/// Separates positional and named arguments for a constructor call.
fn partition_constructor_args<'a>(
    ctx: &mut LoweringContext,
    args: &'a [Expression],
) -> Result<
    (
        Vec<WrittenArgument<'a>>,
        HashMap<&'a str, WrittenArgument<'a>>,
    ),
    LoweringError,
> {
    let mut positional_args = Vec::with_capacity(args.len());
    let mut named_args = HashMap::with_capacity(args.len());

    for arg in args {
        match &arg.node {
            ExpressionKind::NamedArgument(name, value) => {
                named_args.insert(name.as_str(), (lower_argument(ctx, value)?, &**value));
            }
            _ => positional_args.push((lower_argument(ctx, arg)?, arg)),
        }
    }
    Ok((positional_args, named_args))
}

/// The positional arguments of a construction of the struct `struct_name`,
/// defined `def`, one per field they fill: a widening construction's leading
/// vector stands for its components, each read out of it, so `Vec4(v3, w)`
/// builds the vector from `v3.x`, `v3.y`, `v3.z` and `w`
/// ([`crate::type_checker::vector_reads`]). Any other construction's
/// arguments are returned as they are.
fn widened_components<'a>(
    ctx: &mut LoweringContext,
    struct_name: &str,
    def: &StructDefinition,
    mut positional: Vec<WrittenArgument<'a>>,
    span: Span,
) -> Vec<WrittenArgument<'a>> {
    let Some((width, component_ty)) = (positional.first()).and_then(|((_, first_ty), _)| {
        let width = widening_width(struct_name, def, &first_ty.kind)?;
        let TypeKind::Custom(_, args) = &first_ty.kind else {
            return None;
        };
        Some((width, extract_vec_concrete_elem_type(args.as_deref())?))
    }) else {
        return positional;
    };
    let rest = positional.split_off(1);
    let Some(((leading, _), written)) = positional.pop() else {
        return rest;
    };
    let leading = super::helpers::ensure_place(ctx, leading, span);
    let components = (0..width).map(|index| {
        let mut component = leading.clone();
        component
            .projection
            .push(crate::mir::PlaceElem::Field(index));
        ((Operand::Copy(component), component_ty.clone()), written)
    });
    components.chain(rest).collect()
}

/// A constructor argument brought to the type of the field it initializes
/// ([`coerce_to_field`]), or left bare, the binding's read, when it wraps a
/// binding the constructor consumes, a wrap that waits for every other
/// argument ([`OwedWraps::owe`]). `value` is the expression the argument was
/// lowered from, and `None` for a field's initial value; `span` is the
/// constructor's.
fn field_operand(
    ctx: &mut LoweringContext,
    (arg, value): (Argument, Option<&Expression>),
    field_ty: &Type,
    (field, watermark, span): (usize, usize, Span),
    owed: &mut OwedWraps,
) -> Operand {
    if let Some(value) = value {
        let target = canonical_declared_type(ctx.type_checker, field_ty);
        if owed.owe(ctx, (field, &arg.0, value), &target, watermark) {
            return arg.0;
        }
    }
    coerce_to_field(ctx, arg, field_ty, watermark, span)
}

/// The substitution from a generic struct's parameters to the type arguments a
/// constructor names, or an empty one for a struct that declares none.
fn struct_type_arguments(
    def: &StructDefinition,
    type_args: Option<&[TypeArgument]>,
) -> HashMap<String, Type> {
    let (Some(generics), Some(args)) = (def.generics.as_ref(), type_args) else {
        return HashMap::new();
    };
    generics
        .iter()
        .zip(args)
        .filter_map(|(generic, arg)| match &arg.node {
            TypeArgKind::Type(ty, _) => Some((generic.name.clone(), ty.as_ref().clone())),
            _ => None,
        })
        .collect()
}

/// Extracts concrete element type for vector type instantiation arguments if present.
fn extract_vec_concrete_elem_type(type_args: Option<&[TypeArgument]>) -> Option<Type> {
    if let Some(args) = type_args {
        if let Some(first_arg) = args.first() {
            if let TypeArgKind::Type(elem_ty, _) = &first_arg.node {
                return Some(elem_ty.as_ref().clone());
            }
        }
    }
    None
}

/// Builds the struct Type for a struct constructor result, embedding vector element type if applicable.
fn build_struct_constructor_type(
    struct_name: &str,
    is_vec: bool,
    concrete_elem_type: Option<&Type>,
    span: Span,
) -> Type {
    if is_vec {
        if let Some(concrete_elem) = concrete_elem_type {
            let synthetic_args = vec![IdNode::new(
                0,
                TypeArgKind::Type(Box::new(concrete_elem.clone()), false),
                span,
            )];
            Type::new(
                TypeKind::Custom(struct_name.to_string(), Some(synthetic_args)),
                span,
            )
        } else {
            Type::new(TypeKind::Custom(struct_name.to_string(), None), span)
        }
    } else {
        Type::new(TypeKind::Custom(struct_name.to_string(), None), span)
    }
}

/// Lowers a class constructor call to an Aggregate rvalue,
/// then calls the `init` method if one exists.
///
/// `resolved_ty` is the fully-resolved constructor result type
/// (`Custom(class, Some(args))`) when the call site knows it. For a generic
/// class it drives the field-type substitution so a scalar `T` field
/// (`Box<float>.value`) stores at its concrete width instead of a pointer slot.
pub fn lower_class_constructor(
    ctx: &mut LoweringContext,
    span: &Span,
    class_name: &str,
    def: &ClassDefinition,
    args: &[Expression],
    resolved_ty: Option<&Type>,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    if let Some(ty) = resolved_ty {
        ctx.refuse_unnameable_instance(ty, *span)?;
        ctx.record_class_instantiations(ty);
    }
    let field_subs = build_class_field_substitution(ctx, def, resolved_ty);
    let init_site = class_init(ctx, class_name, def, resolved_ty, &field_subs);

    // Each field is stored at the type the instance reaches it at. An
    // inherited field is written in its declaring ancestor's parameters and
    // bound through the `extends` clauses, which the class's own substitution
    // does not cover: read at the bare ancestor parameter, a value stored
    // into it would be converted to a type it is not, and released twice.
    let instance_args = if let Some(TypeKind::Custom(_, args)) = resolved_ty.map(|ty| &ty.kind) {
        args.as_deref()
    } else {
        None
    };
    let reached = crate::mir::instantiation::field_types(
        ctx.type_checker.type_definitions(),
        class_name,
        instance_args,
    );
    let all_fields: Vec<(String, crate::type_checker::context::FieldInfo)> =
        collect_class_fields_all(def, ctx.type_checker.type_definitions())
            .into_iter()
            .enumerate()
            .map(|(position, (n, f))| {
                let mut fi = f.clone();
                fi.ty = match reached.as_ref().and_then(|types| types.get(position)) {
                    Some(ty) => apply_generic_sub(ty, &ctx.generic_subs),
                    None => apply_generic_sub(&fi.ty, &field_subs),
                };
                (n.to_string(), fi)
            })
            .collect();

    let instance_ty = constructed_instance_type(class_name, resolved_ty, span);
    if let Some(init) = init_site {
        lower_class_with_init(ctx, span, instance_ty, init, &all_fields, args, dest)
    } else {
        lower_class_without_init(ctx, span, instance_ty, &all_fields, args, dest)
    }
}

/// The type a constructed class instance is built at: the resolved constructor
/// type when the call site knows it, so an instance of a generic class keeps
/// its type arguments (`Box<String>`) and is released through the drop function
/// of its own instantiation. Without them an instance that is never bound —
/// `Box<String>(s).get()`, or one passed straight to a call — would be released
/// through the shared drop function, which skips a field typed by the class
/// parameter and leaks it.
fn constructed_instance_type(class_name: &str, resolved_ty: Option<&Type>, span: &Span) -> Type {
    if let Some(ty) = resolved_ty {
        if matches!(&ty.kind, TypeKind::Custom(name, _) if name == class_name) {
            return ty.clone();
        }
    }
    Type::new(TypeKind::Custom(class_name.to_string(), None), *span)
}

/// Build the generic-parameter → concrete-type map for one class instantiation.
///
/// Empty for a non-generic class or when the call site could not resolve the
/// instantiation's type arguments; in that case field types keep their generic
/// spelling and the constructor behaves exactly as before.
fn build_class_field_substitution(
    ctx: &LoweringContext,
    def: &ClassDefinition,
    resolved_ty: Option<&Type>,
) -> HashMap<String, Type> {
    match (def.generics.as_deref(), resolved_ty) {
        (Some(generics), Some(ty)) => {
            build_class_generic_substitution(ctx.type_checker, generics, ty)
        }
        _ => HashMap::new(),
    }
}

/// The `init` body a constructor call runs.
struct ClassInit {
    /// The class the body is compiled for.
    owner: String,
    symbol: Symbol,
    /// Its parameters, at the types the body compiled for the instance
    /// declares them: each argument is brought to that type before the call,
    /// as a plain function call does.
    params: Vec<(String, Type)>,
    /// Which of its parameters are declared `out`, in parameter order.
    outs: Vec<bool>,
}

/// The `init` a constructor of `class_name` at `resolved_ty` runs, resolved as
/// a method call on the instance resolves its callee: a body an abstract
/// ancestor declares is the copy compiled for the class being built, and the
/// parameters of the class declaring it are read at what the `extends`
/// clauses bind them to. `None` when no class in the chain gives an `init` a
/// body: a trait's default is a method, not a constructor, so a class
/// inheriting one is still built field by field. `class_subs` binds the
/// class's own parameters.
fn class_init(
    ctx: &LoweringContext,
    class_name: &str,
    def: &ClassDefinition,
    resolved_ty: Option<&Type>,
    class_subs: &HashMap<String, Type>,
) -> Option<ClassInit> {
    let defs = ctx.type_checker.type_definitions();
    let MethodSource::Declared { .. } = resolve_method_source(defs, class_name, INIT_METHOD_NAME)?
    else {
        return None;
    };
    let (shared_owner, init) = resolve_inherited_method(defs, class_name, INIT_METHOD_NAME)?;
    let (owner, symbol, subs) = match instantiated_init(ctx, def, class_name, resolved_ty) {
        Some(callee) => {
            let subs = instantiation_substitution(
                ctx.type_checker,
                &callee.owner,
                INIT_METHOD_NAME,
                &callee.owner_subs,
            )
            .into_owned();
            (callee.owner, callee.symbol, subs)
        }
        None => {
            let symbol = Symbol::method(&shared_owner, &[], INIT_METHOD_NAME, &[]);
            let subs = instantiation_substitution(
                ctx.type_checker,
                class_name,
                INIT_METHOD_NAME,
                class_subs,
            )
            .into_owned();
            (shared_owner, symbol, subs)
        }
    };
    let outs = (0..init.params.len())
        .map(|position| init.is_param_out(position))
        .collect();
    let params = (init.params.into_iter())
        .map(|(name, ty)| (name, apply_generic_sub(&ty, &subs)))
        .collect();
    Some(ClassInit {
        owner,
        symbol,
        params,
        outs,
    })
}

/// The per-instantiation `init` body a constructor of `class_name` at
/// `resolved_ty` calls: the one a static call on the instance names, so an
/// argument crosses into a body typed at the instance's own arguments — a
/// value-generic instance included — rather than the body shared by every
/// instantiation. A class declaring no parameters is reached at no arguments
/// and still names its generic base's instantiation. `None` when the shared
/// body serves: no generic class declares the `init`, or the arguments have no
/// per-instantiation body.
fn instantiated_init(
    ctx: &LoweringContext,
    def: &ClassDefinition,
    class_name: &str,
    resolved_ty: Option<&Type>,
) -> Option<InstantiatedCallee> {
    let defs = ctx.type_checker.type_definitions();
    let resolved = match &def.generics {
        None => Vec::new(),
        Some(generics) => {
            let TypeKind::Custom(_, Some(arg_exprs)) = &resolved_ty?.kind else {
                return None;
            };
            monomorphized_arguments(arg_exprs, generics.len(), defs)?
        }
    };
    instantiated_callee(
        ctx.type_checker.layout_scope(),
        class_name,
        &resolved,
        INIT_METHOD_NAME,
    )
}

/// The place a constructed class instance is built into: the caller's
/// destination, or a fresh temporary declared at the instance's type.
fn constructed_instance_place(
    ctx: &mut LoweringContext,
    instance_ty: &Type,
    dest: Option<Place>,
    span: &Span,
) -> (Place, Operand) {
    let destination = match dest {
        Some(d) => d,
        None => Place::new(ctx.push_temp(instance_ty.clone(), *span)),
    };
    let result_op = Operand::Copy(destination.clone());
    (destination, result_op)
}

/// Builds an instance of a class that runs `init`: its fields at their
/// declared starting values, then the call to `init` on it. A field or an
/// element an `out` parameter of `init` takes is made the call's own after
/// every other argument, as a method call's is, and what the call left in it
/// is stored back once `init` returns.
fn lower_class_with_init(
    ctx: &mut LoweringContext,
    span: &Span,
    instance_ty: Type,
    init: ClassInit,
    all_fields: &[(String, crate::type_checker::context::FieldInfo)],
    args: &[Expression],
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let field_watermark = ctx.body.local_decls.len();
    let (filled, field_values) = initial_field_values(ctx, all_fields, field_watermark, span)?;

    let (destination, result_op) = constructed_instance_place(ctx, &instance_ty, dest, span);

    let dest_local = destination.local;
    ctx.push_statement(crate::mir::Statement {
        kind: StatementKind::Assign(
            destination.clone(),
            Rvalue::Aggregate(
                AggregateKind::Class(instance_ty, filled),
                field_values.clone(),
            ),
        ),
        span: *span,
    });
    release_field_temps(ctx, &field_values, dest_local, field_watermark, *span);

    let init_arg_watermark = ctx.body.local_decls.len();
    let (mut params, restores) = lower_init_arguments(ctx, &init, args, *span)?;
    let call = InitCall {
        init: &init,
        instance: destination,
        args,
        arg_watermark: init_arg_watermark,
    };
    emit_init_call(ctx, call, &mut params, restores, *span)?;
    Ok(result_op)
}

/// The operands of a constructor's `args` in the order `init` declares its
/// parameters, each brought to its parameter's type, and what is stored back
/// into the places an `out` parameter takes once the call returns.
fn lower_init_arguments(
    ctx: &mut LoweringContext,
    init: &ClassInit,
    args: &[Expression],
    span: Span,
) -> Result<(Vec<Operand>, Restores), LoweringError> {
    let names: Vec<&str> = init.params.iter().map(|(name, _)| name.as_str()).collect();
    let mut slots = Vec::with_capacity(args.len());
    let mut taken = TakenArguments::default();
    let mut owed = OwedWraps::default();
    for (position, value) in crate::ast::expression::bind_arguments_to_parameters(args, &names) {
        let is_out = init.outs.get(position) == Some(&true);
        if taken.take(ctx, (position, is_out), value)? {
            continue;
        }
        let watermark = ctx.body.local_decls.len();
        let op = super::sequencing::lower_operand(ctx, value)?;
        let target = init.params.get(position).filter(|_| !is_out);
        let op = match target {
            Some((_, target)) if owed.owe(ctx, (position, &op, value), target, watermark) => op,
            Some((_, target_ty)) => {
                super::dispatch::coerce_arg_to_declared(ctx, op, value, target_ty, watermark)
            }
            None => op,
        };
        super::dispatch::place_at_parameter(&mut slots, position, op);
    }
    owed.settle(ctx, slots.iter_mut().map(Option::as_mut).collect());
    let restores = taken.make_own(ctx, &mut slots)?;
    let params = super::dispatch::operands_in_parameter_order(slots, span)?;
    Ok((params, restores))
}

/// The call a constructor makes to the `init` its class runs.
struct InitCall<'a> {
    /// The `init` it calls.
    init: &'a ClassInit,
    /// The instance being built, which the call lends `init` as its receiver.
    instance: Place,
    /// The arguments as written.
    args: &'a [Expression],
    /// The first local lowering the arguments made.
    arg_watermark: usize,
}

/// Emits the call to `init`, passing the instance being built and the
/// argument operands `params`, in parameter order. `init` owns each resource
/// parameter it keeps, as any method does; the instance itself is the
/// caller's and always lent. What the call takes over is handed it as a
/// direct call hands it ([`hand_over_kept_arguments`]), and every argument
/// temporary it does not take is released once it returns, after `restores`
/// stores what `init` left in the places it took `out` back into them.
fn emit_init_call(
    ctx: &mut LoweringContext,
    call: InitCall<'_>,
    params: &mut [Operand],
    restores: Restores,
    span: Span,
) -> Result<(), LoweringError> {
    let init = call.init;
    let void_dest = ctx.push_temp(Type::new(TypeKind::Void, span), span);
    let operand_types = std::iter::once(&ctx.body.local_decls[call.instance.local.0].ty)
        .chain(init.params.iter().map(|(_, ty)| ty))
        .cloned()
        .collect::<Vec<_>>();
    let definitions = &ctx.type_checker.type_table.global_type_definitions;
    let bindings = (operand_types.first())
        .map(|instance| declaring_class_bindings(instance, INIT_METHOD_NAME, definitions))
        .unwrap_or_default();
    let kept_all = (ctx.type_checker).kept_parameters_of_method_at(
        (init.owner.as_str(), INIT_METHOD_NAME),
        operand_types.iter(),
        &bindings,
    );
    let kept = kept_all.get(1..).unwrap_or_default();
    let kept_call = KeptCall {
        span,
        receiver: None,
        kept,
        args: call.args,
        arg_watermark: call.arg_watermark,
        destination: void_dest,
    };
    let mut param_modes = if init.outs.contains(&true) {
        (init.outs.iter())
            .map(|is_out| ArgMode::from_out_flag(*is_out))
            .collect()
    } else {
        Vec::new()
    };
    let handed = hand_over_kept_arguments(ctx, &kept_call, params, &mut param_modes)?;
    let arg_locals = super::dispatch::operand_locals(params);

    let mut call_args = vec![Operand::Copy(call.instance)];
    call_args.extend(params.iter().cloned());
    if let Some(alloc_local) = ctx.allocator_local() {
        call_args.push(Operand::Copy(Place::new(alloc_local)));
    }
    let arg_modes = if param_modes.is_empty() {
        Vec::new()
    } else {
        std::iter::once(ArgMode::Borrowed)
            .chain(param_modes)
            .collect()
    };
    let target_bb = ctx.new_basic_block();
    ctx.set_terminator(crate::mir::Terminator::new(
        crate::mir::TerminatorKind::Call {
            func: Operand::function(init.symbol.clone(), span),
            args: call_args,
            arg_modes,
            arg_handles: Vec::new(),
            flags: crate::mir::CallFlags::default(),
            destination: Place::new(void_dest),
            target: Some(target_bb),
        },
        span,
    ));
    ctx.set_current_block(target_bb);
    restores.store_back(ctx)?;
    release_after_kept_call(ctx, &kept_call, &arg_locals, &handed, span);
    Ok(())
}

fn lower_class_without_init(
    ctx: &mut LoweringContext,
    span: &Span,
    instance_ty: Type,
    all_fields: &[(String, crate::type_checker::context::FieldInfo)],
    args: &[Expression],
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let arg_watermark = ctx.body.local_decls.len();
    let (positional_args, mut named_args) = partition_constructor_args(ctx, args)?;

    let mut operands = Vec::with_capacity(all_fields.len());
    let mut pos_iter = positional_args.into_iter();
    let mut owed = OwedWraps::default();

    for (field, (field_name, field_info)) in all_fields.iter().enumerate() {
        let (arg, value) = if let Some((arg, value)) = pos_iter.next() {
            (arg, Some(value))
        } else if let Some((arg, value)) = named_args.remove(field_name.as_str()) {
            (arg, Some(value))
        } else {
            let start = field_initial_value(ctx, field_info, span)?.ok_or_else(|| {
                LoweringError::internal(
                    DiagnosticCode::MirValidationFailed,
                    format!("a constructor call leaves the field '{field_name}' without a value"),
                    *span,
                )
            })?;
            (start, None)
        };

        let at = (field, arg_watermark, *span);
        operands.push(field_operand(
            ctx,
            (arg, value),
            &field_info.ty,
            at,
            &mut owed,
        ));
    }
    owed.settle(ctx, operands.iter_mut().map(Some).collect());

    let (destination, result_op) = constructed_instance_place(ctx, &instance_ty, dest, span);

    let dest_local = destination.local;
    ctx.push_statement(crate::mir::Statement {
        kind: StatementKind::Assign(
            destination,
            Rvalue::Aggregate(
                AggregateKind::Class(instance_ty, FilledFields::All),
                operands.clone(),
            ),
        ),
        span: *span,
    });
    release_field_temps(ctx, &operands, dest_local, arg_watermark, *span);

    Ok(result_op)
}

/// The value a field starts at when the constructor call does not set it: the
/// initializer the class declares for it, evaluated at this construction so
/// every instance gets its own value, or the absent value of an optional.
/// `None` for any other field, which has no value until `init` assigns it.
fn field_initial_value(
    ctx: &mut LoweringContext,
    field: &crate::type_checker::context::FieldInfo,
    span: &Span,
) -> Result<Option<Argument>, LoweringError> {
    if let Some(initializer) = &field.initializer {
        return lower_argument(ctx, initializer).map(Some);
    }
    Ok(absent_field_value(&field.ty, span).map(|op| (op, field.ty.clone())))
}

/// The fields holding a value before `init` runs, and that value brought to
/// each one's type. Temps built for them are numbered from `watermark` on.
fn initial_field_values(
    ctx: &mut LoweringContext,
    all_fields: &[(String, crate::type_checker::context::FieldInfo)],
    watermark: usize,
    span: &Span,
) -> Result<(FilledFields, Vec<Operand>), LoweringError> {
    let mut filled = Vec::new();
    let mut values = Vec::new();
    for (position, (_, field_info)) in all_fields.iter().enumerate() {
        if let Some(arg) = field_initial_value(ctx, field_info, span)? {
            filled.push(position);
            values.push(coerce_to_field(ctx, arg, &field_info.ty, watermark, *span));
        }
    }
    let filled = if filled.len() == all_fields.len() {
        FilledFields::All
    } else {
        FilledFields::Only(filled.into())
    };
    Ok((filled, values))
}

/// Release each temp built since `watermark` to hold a field value, once the
/// aggregate stored into `dest_local` has taken its own reference to it.
fn release_field_temps(
    ctx: &mut LoweringContext,
    operands: &[Operand],
    dest_local: Local,
    watermark: usize,
    span: Span,
) {
    for op in operands {
        if let Operand::Copy(place) | Operand::Move(place) = op {
            if place.local != dest_local {
                ctx.emit_temp_drop(place.local, watermark, span);
            }
        }
    }
}

/// The absent value an optional field of type `ty` starts at, or `None` for
/// any other field: it has no value until one is assigned.
fn absent_field_value(ty: &Type, span: &Span) -> Option<Operand> {
    matches!(ty.kind, TypeKind::Option(_)).then(|| {
        Operand::Constant(Box::new(crate::mir::Constant {
            span: *span,
            ty: ty.clone(),
            literal: crate::ast::literal::Literal::None,
        }))
    })
}

/// Function-pointer type shared by all built-in collection constructor handlers.
///
/// Every handler receives the full call context so the table dispatch site in
/// `dispatch.rs` is a single uniform call regardless of which collection is being
/// constructed.
pub(crate) type CollectionCtorFn = fn(
    ctx: &mut LoweringContext,
    span: &Span,
    call_expr_id: usize,
    args: &[Expression],
    dest: Option<Place>,
) -> Result<Operand, LoweringError>;

/// Maps each built-in collection to its constructor handler.
///
/// Collection constructors legitimately require `sizeof(T)` as a compile-time
/// argument; that value is only available during MIR lowering and cannot be
/// expressed in Miri source code until a `sizeof<T>` built-in is added to the
/// language.  When that built-in exists, each `init()` method can be moved to
/// stdlib and the corresponding entry removed from this table.
///
/// This table exists **solely for constructor dispatch**. Method dispatch for
/// collections goes through normal class method resolution. Adding a new
/// collection type requires: (1) a `.mi` file, (2) a runtime module,
/// (3) constants in `runtime_fns.rs`, and (4) one entry here plus one
/// handler function below.
pub(crate) const COLLECTION_CTORS: &[(BuiltinCollectionKind, CollectionCtorFn)] = &[
    (BuiltinCollectionKind::List, lower_list_constructor),
    (BuiltinCollectionKind::Map, lower_map_constructor),
    (BuiltinCollectionKind::Set, lower_set_constructor),
    (BuiltinCollectionKind::Array, lower_array_constructor),
];

/// Resolves the element type `T` of a `List<T>` or an `Array<T, N>` from its
/// type definition.
fn sequence_elem_kind(ctx: &LoweringContext, sequence_ty: &Type) -> Option<TypeKind> {
    let inner_expr = match &sequence_ty.kind {
        TypeKind::List(inner_expr) | TypeKind::Array(inner_expr, _) => inner_expr.as_ref(),
        TypeKind::Custom(name, Some(args))
            if matches!(
                BuiltinCollectionKind::from_name(name),
                Some(BuiltinCollectionKind::List | BuiltinCollectionKind::Array)
            ) && !args.is_empty() =>
        {
            &args[0]
        }
        _ => return None,
    };
    if let Some(ty) = ctx.type_checker.get_type(inner_expr.id) {
        Some(ty.kind.clone())
    } else {
        infer_type_from_generic_arg(inner_expr, ctx).map(|inferred| inferred.kind)
    }
}

/// Lowers a `List(args)` constructor call.
///
/// Three forms are supported:
/// - `List()` — allocates an empty list with the element stride determined by `T`.
/// - `List(array)` — copies an array into a list; see [`lower_list_from_array`].
/// - `List(list)` — copies a list; see [`lower_list_from_list`].
pub(crate) fn lower_list_constructor(
    ctx: &mut LoweringContext,
    span: &Span,
    call_expr_id: usize,
    args: &[Expression],
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let list_ty = if let Some(call_ty) = ctx.recorded_type(call_expr_id) {
        call_ty
    } else {
        Type::new(TypeKind::Int, *span)
    };

    let (destination, result_op) = if let Some(d) = dest {
        (d.clone(), Operand::Copy(d))
    } else {
        let temp = ctx.push_temp(list_ty.clone(), *span);
        let p = Place::new(temp);
        (p.clone(), Operand::Copy(p))
    };

    let elem_kind = sequence_elem_kind(ctx, &list_ty);
    let elem_size = elem_kind.as_ref().map_or(8, |kind| {
        compute_elem_size_from_type(kind, ctx.body.layout_scope())
    });

    match args {
        [list] if is_list_argument(ctx, list) => {
            lower_list_from_list(ctx, span, list, destination)?;
        }
        [array] => {
            let elem_kind = elem_kind.or_else(|| {
                let array_ty = ctx.recorded_type(array.id)?;
                sequence_elem_kind(ctx, &array_ty)
            });
            let elems_are_managed = elem_kind.is_some_and(|kind| ctx.holds_counted(&kind));
            lower_list_from_array(ctx, span, array, elem_size, elems_are_managed, destination)?;
        }
        _ => emit_empty_list(ctx, span, &list_ty, destination)?,
    }
    Ok(result_op)
}

/// Allocate an empty list of type `list_ty` into `destination`, with slots as
/// wide as its element type.
///
/// The allocation call is also where codegen registers how the list releases,
/// clones and orders its elements, read from the destination's declared type.
pub(crate) fn emit_empty_list(
    ctx: &mut LoweringContext,
    span: &Span,
    list_ty: &Type,
    destination: Place,
) -> Result<(), LoweringError> {
    let elem_size = sequence_elem_kind(ctx, list_ty).as_ref().map_or(8, |kind| {
        compute_elem_size_from_type(kind, ctx.body.layout_scope())
    });
    let size_op = int_constant(elem_size, span);
    let list_new = ctx.declared_runtime(rt::LIST_NEW, *span)?;
    let list_new = Operand::runtime(list_new, *span);
    let args = vec![size_op];
    super::dispatch::emit_call_terminator(
        ctx,
        list_new,
        args,
        Vec::new(),
        Vec::new(),
        destination,
        *span,
    );
    Ok(())
}

/// Lowers `List(array)`: the runtime copies the array's element words into a
/// new list, leaving the array itself untouched.
///
/// The argument may be an array literal, a call result, or a variable the
/// caller keeps reading — so the element type, not the argument's syntax,
/// decides whether the managed-array variant is called, which takes the list's
/// own reference to each element. Only a temporary the argument's lowering
/// created is released afterwards; a local that already existed stays owned by
/// its scope.
fn lower_list_from_array(
    ctx: &mut LoweringContext,
    span: &Span,
    array: &Expression,
    elem_size: i64,
    elems_are_managed: bool,
    destination: Place,
) -> Result<(), LoweringError> {
    // The runtime reads the length from the array header; this word is advisory.
    let literal_len = if let ExpressionKind::Array(elements, _) = &array.node {
        elements.len() as i64
    } else {
        0
    };
    let copy_fn = if elems_are_managed {
        &intrinsics::LIST_NEW_FROM_MANAGED_ARRAY
    } else {
        &intrinsics::LIST_NEW_FROM_RAW
    };
    let trailing_args = vec![
        int_constant(literal_len, span),
        int_constant(elem_size, span),
    ];
    lower_copy_from_source(
        ctx,
        span,
        array,
        copy_fn.callee(),
        trailing_args,
        destination,
    )
}

/// Whether the one argument of `List(...)` is itself a list rather than an
/// array. The two share a constructor but not a runtime header, so each needs
/// its own copy routine.
fn is_list_argument(ctx: &LoweringContext, argument: &Expression) -> bool {
    ctx.recorded_type(argument.id)
        .is_some_and(|ty| ty.kind.as_builtin_collection() == Some(BuiltinCollectionKind::List))
}

/// Lowers `List(list)`: the runtime copies the source list exactly as its
/// `clone()` does, so the two lists grow and shrink independently. The copy
/// keeps the source's element callbacks: managed elements are retained, and
/// elements whose class implements `Cloneable` are cloned. The type checker
/// records the call as running the list's `clone`, so the copy is judged as
/// that call's is.
fn lower_list_from_list(
    ctx: &mut LoweringContext,
    span: &Span,
    list: &Expression,
    destination: Place,
) -> Result<(), LoweringError> {
    let clone_fn = ctx.declared_runtime(rt::LIST_CLONE, *span)?;
    lower_copy_from_source(ctx, span, list, clone_fn, Vec::new(), destination)
}

/// Lowers `source`, then calls the runtime routine `copy_fn` with the
/// source followed by `trailing_args`, storing the new collection into
/// `destination`.
///
/// The routine only reads the source, which may be a variable the caller keeps
/// using. Only a temporary the source's lowering created is released
/// afterwards; a local that already existed stays owned by its scope.
fn lower_copy_from_source(
    ctx: &mut LoweringContext,
    span: &Span,
    source: &Expression,
    copy_fn: RuntimeCallee,
    trailing_args: Vec<Operand>,
    destination: Place,
) -> Result<(), LoweringError> {
    let arg_watermark = ctx.body.local_decls.len();
    let source_op = super::sequencing::lower_operand(ctx, source)?;
    let source_local = match &source_op {
        Operand::Copy(p) | Operand::Move(p) => Some(p.local),
        Operand::Constant(_) | Operand::Function(_) => None,
    };

    let mut args = vec![source_op];
    args.extend(trailing_args);
    let copy_fn = Operand::runtime(copy_fn, *span);
    super::dispatch::emit_call_terminator(
        ctx,
        copy_fn,
        args,
        Vec::new(),
        Vec::new(),
        destination,
        *span,
    );

    if let Some(local) = source_local {
        ctx.emit_temp_drop(local, arg_watermark, *span);
    }
    Ok(())
}

/// An `int` constant operand holding `value`.
pub(super) fn int_constant(value: i64, span: &Span) -> Operand {
    Operand::Constant(Box::new(Constant {
        span: *span,
        ty: Type::new(TypeKind::Int, *span),
        literal: crate::ast::literal::Literal::Integer(crate::ast::literal::IntegerLiteral::I64(
            value,
        )),
    }))
}

/// Lowers a `Map()` / `Map(<map-literal>)` constructor call.
///
/// Two forms are supported:
/// - `Map()` / `Map<K, V>()` — allocates an empty map.
/// - `Map({"a": 1, "b": 2})` — delegates to the map-literal lowering so the
///   resulting map is populated with the literal's entries (RC handled there).
pub(crate) fn lower_map_constructor(
    ctx: &mut LoweringContext,
    span: &Span,
    call_expr_id: usize,
    args: &[Expression],
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    if let Some(arg) = args.first() {
        if matches!(&arg.node, ExpressionKind::Map(_)) {
            return lower_expression(ctx, arg, dest);
        }
    }

    let return_ty = if let Some(call_ty) = ctx.recorded_type(call_expr_id) {
        call_ty
    } else {
        crate::ast::factory::type_map(
            crate::ast::factory::type_void(),
            crate::ast::factory::type_void(),
        )
    };

    let (destination, result_op) = if let Some(d) = dest {
        (d.clone(), Operand::Copy(d))
    } else {
        let temp = ctx.push_temp(return_ty, *span);
        let p = Place::new(temp);
        (p.clone(), Operand::Copy(p))
    };

    ctx.push_statement(crate::mir::Statement {
        kind: StatementKind::Assign(destination, Rvalue::Aggregate(AggregateKind::Map, vec![])),
        span: *span,
    });

    Ok(result_op)
}

/// Lowers a `Set()` / `Set(<set-literal>)` constructor call.
///
/// Two forms are supported:
/// - `Set()` / `Set<T>()` — allocates an empty set.
/// - `Set({1, 2, 3})` — delegates to the set-literal lowering so the resulting
///   set is populated with the literal's elements (RC handled there).
pub(crate) fn lower_set_constructor(
    ctx: &mut LoweringContext,
    span: &Span,
    call_expr_id: usize,
    args: &[Expression],
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    if let Some(arg) = args.first() {
        if matches!(&arg.node, ExpressionKind::Set(_)) {
            return lower_expression(ctx, arg, dest);
        }
    }

    let return_ty = if let Some(call_ty) = ctx.recorded_type(call_expr_id) {
        call_ty
    } else {
        crate::ast::factory::type_set(crate::ast::factory::type_void())
    };

    let (destination, result_op) = if let Some(d) = dest {
        (d.clone(), Operand::Copy(d))
    } else {
        let temp = ctx.push_temp(return_ty, *span);
        let p = Place::new(temp);
        (p.clone(), Operand::Copy(p))
    };

    ctx.push_statement(crate::mir::Statement {
        kind: StatementKind::Assign(destination, Rvalue::Aggregate(AggregateKind::Set, vec![])),
        span: *span,
    });

    Ok(result_op)
}

/// Lowers `Array<T, N>(e1, …, eN)`: the array built from its written
/// elements, the way an array literal is.
///
/// The type checker has already required one argument per element, each
/// compatible with `T`. Each is converted to the element slot's type here, so a
/// value written at a narrower width is stored at `T`'s.
fn lower_array_from_elements(
    ctx: &mut LoweringContext,
    span: &Span,
    array_ty: &Type,
    args: &[Expression],
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let elem_watermark = ctx.body.local_decls.len();
    let ops: Vec<Operand> = args
        .iter()
        .map(|arg| {
            super::dispatch::lower_stored_value(ctx, arg, array_ty, super::dispatch::ELEMENT_SLOT)
                .map(|(op, _)| op)
        })
        .collect::<Result<_, _>>()?;
    let destination = dest.unwrap_or_else(|| Place::new(ctx.push_temp(array_ty.clone(), *span)));
    ctx.push_statement(crate::mir::Statement {
        kind: StatementKind::Assign(
            destination.clone(),
            Rvalue::Aggregate(AggregateKind::Array, ops.clone()),
        ),
        span: *span,
    });
    // The aggregate took its own reference to each managed element, so the
    // temps that built them are released here.
    for op in &ops {
        if let Operand::Copy(p) = op {
            ctx.emit_temp_drop(p.local, elem_watermark, *span);
        }
    }
    Ok(Operand::Copy(destination))
}

/// Lowers an `Array<T, N>()` constructor call with compile-time sized allocation.
///
/// Supports one form:
/// - `Array<T, N>()` where N is a compile-time constant integer expression
///   (integer literals and simple arithmetic like `4 * 4`).
///
/// Error cases:
/// - Non-constant size expressions → compile error
/// - Managed element types → compile error
pub(crate) fn lower_array_constructor(
    ctx: &mut LoweringContext,
    span: &Span,
    call_expr_id: usize,
    args: &[Expression],
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    // Get the inferred type: Custom("Array", Some([elem_expr, size_expr]))
    let array_ty = if let Some(call_ty) = ctx.recorded_type(call_expr_id) {
        call_ty
    } else {
        return Err(LoweringError::unsupported_expression(
            "Unable to infer Array<T, N>() constructor type".to_string(),
            *span,
        ));
    };
    if !args.is_empty() {
        return lower_array_from_elements(ctx, span, &array_ty, args, dest);
    }

    // Extract the size expression from the type generic arguments
    let size_expr = match &array_ty.kind {
        TypeKind::Custom(name, Some(args)) if name == "Array" && args.len() == 2 => args[1].clone(),
        _ => {
            return Err(LoweringError::unsupported_expression(
                "Expected Array<T, N> type in constructor".to_string(),
                *span,
            ));
        }
    };

    // Const-evaluate the size expression. The size is a literal here because the
    // type checker folds a named `const` in the type (`instantiate_generic_type`)
    // before MIR sees it. Top-level `const` bindings are hoisted in the
    // declaration-collection pass, so a const-sized constructor resolves the same
    // whether it appears at module scope or inside a function body declared
    // earlier in source order.
    let size_value = crate::type_checker::TypeChecker::try_eval_const_argument(&size_expr, None)
        .ok_or_else(|| {
            LoweringError::unsupported_expression(
                "Array<T, N>() requires a compile-time constant size".to_string(),
                size_expr.span,
            )
        })?;

    if size_value < 0 {
        return Err(LoweringError::unsupported_expression(
            "Array<T, N>() size must be non-negative".to_string(),
            size_expr.span,
        ));
    }

    let size_value = size_value as i64;

    // Extract element type and compute its size
    let elem_type = match &array_ty.kind {
        TypeKind::Custom(_, Some(args)) if args.len() == 2 => {
            // Try to get the type from type checker first
            if let Some(ty) = ctx.type_checker.get_type(args[0].id) {
                ty.clone()
            } else {
                // Fall back to synthesizing from the expression
                infer_type_from_generic_arg(&args[0], ctx)
                    .unwrap_or_else(|| Type::new(TypeKind::Int, *span))
            }
        }
        _ => Type::new(TypeKind::Int, *span),
    };

    // A managed element is a reference the type checker refuses; reaching here
    // with one is a compiler bug. An element held as its bytes lives in the
    // array's own bytes, so the zeroed storage the runtime hands back is
    // already a valid value of its type.
    if ctx.holds_counted(&elem_type.kind) {
        return Err(LoweringError::unsupported_expression(
            format!(
                "Array<T, N>() with managed element type '{}' should have been rejected at type-check time",
                elem_type
            ),
            *span,
        ));
    }

    let elem_size = compute_elem_size_from_type(&elem_type.kind, ctx.body.layout_scope());

    // Set up the destination
    let (destination, result_op) = if let Some(d) = dest {
        (d.clone(), Operand::Copy(d))
    } else {
        let temp = ctx.push_temp(array_ty.clone(), *span);
        let p = Place::new(temp);
        (p.clone(), Operand::Copy(p))
    };

    // Create operands for the runtime call
    let size_op = Operand::Constant(Box::new(Constant {
        span: *span,
        ty: Type::new(TypeKind::Int, *span),
        literal: crate::ast::literal::Literal::Integer(crate::ast::literal::IntegerLiteral::I64(
            size_value,
        )),
    }));

    let elem_size_op = Operand::Constant(Box::new(Constant {
        span: *span,
        ty: Type::new(TypeKind::Int, *span),
        literal: crate::ast::literal::Literal::Integer(crate::ast::literal::IntegerLiteral::I64(
            elem_size,
        )),
    }));

    let func_op = ctx.declared_runtime_operand(rt::ARRAY_NEW, *span)?;

    let target_bb = ctx.new_basic_block();

    ctx.set_terminator(Terminator::new(
        TerminatorKind::Call {
            func: func_op,
            args: vec![size_op, elem_size_op],
            arg_modes: Vec::new(),
            arg_handles: Vec::new(),
            flags: crate::mir::CallFlags::default(),
            destination: destination.clone(),
            target: Some(target_bb),
        },
        *span,
    ));

    ctx.set_current_block(target_bb);
    Ok(result_op)
}

/// The type a generic argument names, used when the type checker has no
/// stored type for it; `None` for a value.
fn infer_type_from_generic_arg(arg: &TypeArgument, _ctx: &LoweringContext) -> Option<Type> {
    match &arg.node {
        TypeArgKind::Type(inner_ty, _) => Some((**inner_ty).clone()),
        TypeArgKind::Value(_) => None,
    }
}

/// Computes the element size in bytes for a collection element type: the
/// stride [`element_layout`] gives it, read against `scope`.
pub(crate) fn compute_elem_size_from_type(kind: &TypeKind, scope: LayoutScope<'_>) -> i64 {
    element_layout(kind, scope).stride
}
