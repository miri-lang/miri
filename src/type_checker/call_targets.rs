// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Which bodies a call runs: the one answer the ownership passes read a
//! call's target by. The escape walk reads it to find what a call keeps and
//! to order the bodies it summarises, and the use-after-move check reads it
//! to find what a call consumes. A new way a call reaches a body is a new
//! case here, never a second answer at a consumer.
//!
//! By the way its callee is written, a call runs ([`CallTarget`]):
//!
//! - a function it names: the declaration the type checker resolved the name
//!   to, or a runtime entry point, which the type checker knows by name,
//!   written bare or after the module alias reaching it (`P.exit`);
//! - the function value a name the calling body binds holds, which only that
//!   body's scope knows;
//! - a method ([`MethodTargets`]): through `super`, the one body the base
//!   class runs; on a struct or an enum, the type's own; on a class, the body
//!   of the receiver's class or of any class extending it; on a trait, each
//!   implementor's body; a static method written after its type
//!   (`Util.stop`), the type's own, its summary numbering the receiver's
//!   slot as any method's does;
//! - a method on a value of one of the calling body's type parameters: the
//!   body of whichever type a copy of the calling body binds the parameter
//!   to, which the copy answers;
//! - the function value a field of the receiver holds: any of the values the
//!   program stores into that field ([`FieldStores`]), in a constructor, an
//!   assignment or the field's declared initializer, of the class declaring
//!   it or of any class extending it: a function, a lambda, the value a
//!   `let` binding a name once gives it, what another such field holds, or,
//!   for a parameter an `init` stores, what each call running the `init`
//!   hands there ([`InitRelays`]). A field of an optional function type holds
//!   the payload of each `Some(..)` stored into it, and `None` adds nothing;
//!   a match binding its payload holds what the field does;
//! - the function value an expression computes: any of the values its shape
//!   shows it may compute ([`CallResolver::computed_values`]), else a value
//!   whose body no pass can see (an element of a list a binding holds, a
//!   call's result, a match). Every callee that may compute a function value
//!   is one, whatever its shape: only a callee that can never hold one
//!   names no body.
//!
//! A call the compiler makes where the program wrote none is a method call
//! like a written one, resolved here too: an operator runs the method its
//! receiver's type answers it with ([`CallResolver::operator`]), a `for`
//! loop walking a value through its iterator runs the value's `iterator()`
//! ([`CallResolver::loop_iterator`]), a `for` loop walking a class by
//! position runs its `length` and `element_at`
//! ([`CallResolver::loop_positional`]), and a `for` loop stepping through a
//! range it writes runs `successor()` on the variable the range's start
//! begins as ([`CallResolver::range_successor`]).
//!
//! A value handed where a function is expected names its body the same way
//! ([`ValueTarget`]): a function, a lambda literal, a binding, or a value
//! whose body cannot be seen.

use std::collections::{HashMap, HashSet};

use crate::ast::expression::{Expression, ExpressionKind, LambdaData, RangeExpressionType};
use crate::ast::implicit_methods::{
    operator_method_name, INIT_METHOD_NAME, MEMBERSHIP_METHOD_NAME,
};
use crate::ast::literal::Literal;
use crate::ast::operator::BinaryOp;
use crate::ast::types::{
    Type, TypeKind, ITERATOR_METHOD_NAME, POSITIONAL_METHOD_NAMES, SUCCESSOR_METHOD_NAME,
};

use crate::ast::captures::collect_lambda_capture_reads;
use crate::ast::gpu_writes::OutArgumentQuery;

use super::context::{
    class_ancestry, class_implements_trait, collect_class_fields_all, resolve_method_source,
    MethodSource, ReadBinding, TypeDefinition,
};
use super::escape_analysis::{CallLabel, EscapeSummary, FunctionId};
use super::function_analysis::DeclaredFunction;
use super::iteration_plan::{IterationPlan, PositionalAccess};
use super::use_after_move::walked_value;
use super::TypeChecker;

/// How a diagnostic names a function value an expression computes, which has
/// no name of its own.
pub(crate) const UNNAMED_FUNCTION: &str = "<function>";

/// The start of the range `iter` a `for` loop writes in its header and steps
/// through: the loop's variable holds it until the first step hands it to
/// `successor()` as its receiver. Only the start is ever stepped from; each
/// later receiver is a value an earlier `successor()` returned. `None` for a
/// loop over anything else.
pub(crate) fn stepped_range_start(iter: &Expression) -> Option<&Expression> {
    let ExpressionKind::Range(start, Some(_), kind) = &iter.node else {
        return None;
    };
    match kind {
        RangeExpressionType::Exclusive | RangeExpressionType::Inclusive => Some(start),
        RangeExpressionType::IterableObject => None,
    }
}

/// The bodies that exist to be run: the ones whose escape summary is known
/// so far, or the ones the escape walk analyses.
#[derive(Clone, Copy)]
pub(crate) enum KnownBodies<'a> {
    Summarized(&'a HashMap<FunctionId, EscapeSummary>),
    Analysed(&'a HashSet<&'a FunctionId>),
}

impl KnownBodies<'_> {
    /// Whether `body` is one that exists to be run.
    fn contains(&self, body: &FunctionId) -> bool {
        match self {
            KnownBodies::Summarized(summaries) => summaries.contains_key(body),
            KnownBodies::Analysed(known) => known.contains(body),
        }
    }
}

/// What the resolver reads: the type of each expression, the type table a
/// method is looked up in, the function each named callee resolved to, and
/// the bodies that exist to be run.
#[derive(Clone, Copy)]
pub(crate) struct CallResolver<'a> {
    pub(crate) types: &'a HashMap<usize, Type>,
    pub(crate) type_defs: &'a HashMap<String, TypeDefinition>,
    pub(crate) callees: &'a HashMap<usize, DeclaredFunction>,
    pub(crate) bodies: KnownBodies<'a>,
}

/// The bodies a call may run, by the way its callee is written.
pub(crate) enum CallTarget<'e> {
    /// A function the callee names, by its summary key.
    Function(FunctionId),
    /// The function value the name, which the calling body binds, holds.
    Bound(&'e str),
    /// A method, with every body it may run.
    Method(MethodTargets<'e>),
    /// A method, by its name, on a value of the type parameter, by its name,
    /// of the calling body: each copy of the body runs the method of the
    /// type it binds the parameter to.
    ParameterMethod(&'e str, &'e str),
    /// The function value the field, by its name, of the receiver holds: a
    /// value read out of a place, whose body no pass can see.
    Field(&'e str),
    /// The function value an expression computes, read through
    /// [`CallResolver::computed_values`] where its shape shows the values,
    /// else one whose body no pass can see. The answer for every callee
    /// shape that may compute a function value.
    Opaque,
    /// A callee naming no body: a method on a receiver of no named type, a
    /// variant built by a call, or an expression that can never be a
    /// function value (a literal, a collection, a guard, an assignment, a
    /// type).
    Unnamed,
}

impl CallTarget<'_> {
    /// Whether a call to this target hands its receiver as its first
    /// operand: a method's does, a static method's included, whose receiver
    /// names its type; a function reached through a module alias
    /// (`P.exit(3)`) has none, and a function value read out of a field or a
    /// tuple is handed only the arguments.
    fn hands_receiver(&self) -> bool {
        match self {
            CallTarget::Method(_) | CallTarget::ParameterMethod(..) => true,
            CallTarget::Function(_)
            | CallTarget::Bound(_)
            | CallTarget::Field(_)
            | CallTarget::Opaque
            | CallTarget::Unnamed => false,
        }
    }

    /// The receiver a call of `callee` to this target hands as its first
    /// operand, the arguments following it ([`Self::hands_receiver`]).
    pub(crate) fn handed_receiver<'c>(&self, callee: &'c Expression) -> Option<&'c Expression> {
        let ExpressionKind::Member(receiver, _) = &written_callee(callee).node else {
            return None;
        };
        self.hands_receiver().then_some(receiver)
    }
}

/// The body a value handed where a function is expected runs.
pub(crate) enum ValueTarget<'e> {
    /// A function the value names, by its summary key.
    Function(FunctionId),
    /// A lambda literal, whose body is the value's.
    Lambda(&'e LambdaData),
    /// The function value the name, which the body handing it binds, holds.
    Bound(&'e str),
    /// A value whose body cannot be seen.
    Opaque,
}

/// How a method call picks the body it runs.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dispatch {
    /// Through `super`: the one body the base class runs.
    Super,
    /// On a struct, an enum or a type the table does not define, or a
    /// static method written after its type: the type's own body.
    Static,
    /// On a class: the body of the receiver's class or of any class
    /// extending it.
    Class,
    /// On a trait, or a trait's own `Self` in one of its defaults: the body
    /// each implementor runs.
    Trait,
}

/// A method call: the named type its receiver was checked at, the method's
/// name, how it picks its body, and every body it may run that exists.
pub(crate) struct MethodTargets<'e> {
    pub(crate) type_name: &'e str,
    pub(crate) method: &'e str,
    pub(crate) dispatch: Dispatch,
    pub(crate) bodies: Vec<FunctionId>,
}

impl MethodTargets<'_> {
    /// The method as the receiver's type declares it.
    pub(crate) fn declared(&self) -> FunctionId {
        FunctionId::method(self.type_name, self.method)
    }

    /// How a diagnostic names this call keeping the operand it hands at
    /// `position`, the receiver first: the one answer for both the step of
    /// a "consumed because" chain and what a refusal says consumed the
    /// operand. The one body the call runs, when it runs one; otherwise the
    /// slot, the method as the receiver's type declares it, with every body
    /// it may run that keeps the operand, as `summaries` say, the first of
    /// them named beside it.
    pub(crate) fn label(
        &self,
        position: usize,
        summaries: &HashMap<FunctionId, EscapeSummary>,
    ) -> CallLabel {
        match self.bodies.as_slice() {
            [only] if self.dispatch != Dispatch::Trait => CallLabel::body(only.clone()),
            bodies => CallLabel {
                callee: self.declared(),
                keepers: (bodies.iter())
                    .filter(|body| {
                        (summaries.get(body))
                            .is_some_and(|summary| summary.directly_escapes(position))
                    })
                    .cloned()
                    .collect(),
            },
        }
    }

    /// Whether the call reads a vtable slot to pick its body: every method
    /// call but one through `super`, which names one body. Whether the
    /// receiver's type has a slot for the method is the dispatch table's.
    pub(crate) fn may_dispatch(&self) -> bool {
        self.dispatch != Dispatch::Super
    }
}

/// The method call an operator stands for: the bodies it may run, and its
/// operands in the order the call passes them, the receiver first.
pub(crate) struct OperatorCall<'e> {
    pub(crate) method: MethodTargets<'e>,
    pub(crate) operands: [&'e Expression; 2],
}

impl<'a> CallResolver<'a> {
    /// The bodies a call of `callee` may run. `is_bound` says which names the
    /// calling body binds, a parameter or a local, which shadow a function
    /// of the same name. The type arguments a callee is written with
    /// (`keep<Node>(n)`, [`written_callee`]) name nothing else.
    pub(crate) fn call<'e>(
        &self,
        callee: &'e Expression,
        is_bound: impl Fn(&str) -> bool,
    ) -> CallTarget<'e>
    where
        'a: 'e,
    {
        let named = written_callee(callee);
        match &named.node {
            ExpressionKind::Identifier(name, _) if is_bound(name) => CallTarget::Bound(name),
            ExpressionKind::Identifier(name, _) => {
                CallTarget::Function(self.function_named(named, name))
            }
            ExpressionKind::Member(_, member) if tuple_position(member).is_some() => {
                CallTarget::Opaque
            }
            ExpressionKind::Member(receiver, member) => self.member_call(receiver, member),
            ExpressionKind::Conditional(..)
            | ExpressionKind::Match(..)
            | ExpressionKind::Block(..)
            | ExpressionKind::Call(..)
            | ExpressionKind::Lambda(_)
            | ExpressionKind::Index(..)
            | ExpressionKind::Binary(..)
            | ExpressionKind::Logical(..)
            | ExpressionKind::Unary(..)
            | ExpressionKind::Cast(..) => CallTarget::Opaque,
            ExpressionKind::Literal(_)
            | ExpressionKind::Guard(..)
            | ExpressionKind::Assignment(..)
            | ExpressionKind::NamedArgument(..)
            | ExpressionKind::List(_)
            | ExpressionKind::Set(_)
            | ExpressionKind::Tuple(_)
            | ExpressionKind::Array(..)
            | ExpressionKind::EnumValue(..)
            | ExpressionKind::FormattedString(..)
            | ExpressionKind::Map(_)
            | ExpressionKind::Range(..)
            | ExpressionKind::Type(..)
            | ExpressionKind::GenericType(..)
            | ExpressionKind::TypeDeclaration(..)
            | ExpressionKind::StructMember(..)
            | ExpressionKind::ImportPath(..)
            | ExpressionKind::Super => CallTarget::Unnamed,
        }
    }

    /// The bodies a call of `receiver.member` may run: a function a module
    /// alias reaches ([`Self::aliased_function`]), the function value a
    /// field of the receiver holds, a method of the receiver's named type, a
    /// static method of the type it names ([`Self::static_method_call`]), or
    /// a method of the calling body's type parameter.
    fn member_call<'e>(&self, receiver: &'e Expression, member: &'e Expression) -> CallTarget<'e>
    where
        'a: 'e,
    {
        if let Some(function) = self.aliased_function(receiver, member) {
            return CallTarget::Function(function);
        }
        if let Some(field) = self.field_called(receiver, member) {
            return CallTarget::Field(field);
        }
        let method = (self.method_call(receiver, member))
            .or_else(|| self.static_method_call(receiver, member));
        if let Some(method) = method {
            return CallTarget::Method(method);
        }
        match parameter_method_target(receiver, member, self.types) {
            Some((parameter, method)) => CallTarget::ParameterMethod(parameter, method),
            None => CallTarget::Unnamed,
        }
    }

    /// The function `receiver.member(...)` calls when the receiver is a
    /// module alias, the one receiver typed as an identifier: the function
    /// the type checker resolved the member to ([`Self::function_named`]).
    fn aliased_function(&self, receiver: &Expression, member: &Expression) -> Option<FunctionId> {
        let ExpressionKind::Identifier(name, _) = &member.node else {
            return None;
        };
        let TypeKind::Identifier = &self.types.get(&receiver.id)?.kind else {
            return None;
        };
        Some(self.function_named(member, name))
    }

    /// The body a call of `member` on `receiver`, a type rather than a
    /// value, runs: the static method the type declares, or inherits, so
    /// named. `None` for a call on a value, and for a variant a call builds,
    /// which runs no body.
    fn static_method_call<'e>(
        &self,
        receiver: &Expression,
        member: &'e Expression,
    ) -> Option<MethodTargets<'e>>
    where
        'a: 'e,
    {
        let ExpressionKind::Identifier(method, _) = &member.node else {
            return None;
        };
        let TypeKind::Meta(named) = &self.types.get(&receiver.id)?.kind else {
            return None;
        };
        let TypeKind::Custom(type_name, _) = &named.kind else {
            return None;
        };
        let body = self.method_by_owner(type_name, method)?;
        Some(MethodTargets {
            type_name,
            method,
            dispatch: Dispatch::Static,
            bodies: vec![body],
        })
    }

    /// The body the value `value`, handed where a function is expected,
    /// runs. `is_bound` says which names the body handing it binds.
    pub(crate) fn value<'e>(
        &self,
        value: &'e Expression,
        is_bound: impl Fn(&str) -> bool,
    ) -> ValueTarget<'e> {
        match &value.node {
            ExpressionKind::Identifier(name, _) if is_bound(name) => ValueTarget::Bound(name),
            ExpressionKind::Identifier(name, _) => {
                ValueTarget::Function(self.function_named(value, name))
            }
            ExpressionKind::Lambda(lambda) => ValueTarget::Lambda(lambda),
            ExpressionKind::Literal(_)
            | ExpressionKind::Binary(..)
            | ExpressionKind::Logical(..)
            | ExpressionKind::Unary(..)
            | ExpressionKind::Guard(..)
            | ExpressionKind::Assignment(..)
            | ExpressionKind::NamedArgument(..)
            | ExpressionKind::Cast(..)
            | ExpressionKind::Call(..)
            | ExpressionKind::Member(..)
            | ExpressionKind::Index(..)
            | ExpressionKind::Conditional(..)
            | ExpressionKind::Match(..)
            | ExpressionKind::Block(..)
            | ExpressionKind::List(_)
            | ExpressionKind::Set(_)
            | ExpressionKind::Tuple(_)
            | ExpressionKind::Array(..)
            | ExpressionKind::EnumValue(..)
            | ExpressionKind::FormattedString(..)
            | ExpressionKind::Map(_)
            | ExpressionKind::Range(..)
            | ExpressionKind::Type(..)
            | ExpressionKind::GenericType(..)
            | ExpressionKind::TypeDeclaration(..)
            | ExpressionKind::StructMember(..)
            | ExpressionKind::ImportPath(..)
            | ExpressionKind::Super => ValueTarget::Opaque,
        }
    }

    /// The values the function value `value` computes may be, where its
    /// shape shows them, each a function value of its own: either branch of
    /// a conditional, the value a block's last line computes, the left
    /// optional's payload or the right side of `??`, any element of a list
    /// written in place and indexed there. An absent optional holds no
    /// function and `Some(..)` holds its payload, as the left side of `??`
    /// reads them. `is_bound` says which reads name a binding of the body
    /// computing it ([`names_body_binding`]).
    /// `None` for a value whose functions no pass can see: an element of a
    /// list a binding holds, which may have been given any function since,
    /// a call's result, a match.
    pub(crate) fn computed_values<'e>(
        &self,
        value: &'e Expression,
        is_bound: impl Fn((&str, &Expression)) -> bool,
    ) -> Option<Vec<&'e Expression>> {
        if let ExpressionKind::Literal(Literal::None) = &value.node {
            return Some(Vec::new());
        }
        if let ExpressionKind::Conditional(then, _, otherwise, _) = &value.node {
            return Some(
                std::iter::once(then.as_ref())
                    .chain(otherwise.as_deref())
                    .collect(),
            );
        }
        if let ExpressionKind::Block(_, last) = &value.node {
            return Some(vec![last]);
        }
        if let ExpressionKind::Logical(left, BinaryOp::NullCoalesce, right) = &value.node {
            return Some(vec![left, right]);
        }
        if let ExpressionKind::Index(listed, _) = &value.node {
            let (ExpressionKind::List(elements) | ExpressionKind::Array(elements, _)) =
                &listed.node
            else {
                return None;
            };
            return Some(elements.iter().collect());
        }
        let payload = self.present_payload(value, &is_bound)?;
        Some(vec![payload])
    }

    /// The bodies the program declares that a call to `target` through
    /// `callee` runs: a function's, with the `init` a constructor runs
    /// ([`Self::function_bodies`]), or a method's.
    pub(crate) fn target_bodies(
        &self,
        target: CallTarget<'_>,
        callee: &Expression,
    ) -> Vec<FunctionId> {
        match target {
            CallTarget::Function(function) => self.function_bodies(function, callee),
            CallTarget::Method(method) => method.bodies,
            CallTarget::ParameterMethod(..)
            | CallTarget::Bound(_)
            | CallTarget::Field(_)
            | CallTarget::Opaque
            | CallTarget::Unnamed => Vec::new(),
        }
    }

    /// The bodies a call of `function` through `callee` runs: the function,
    /// and, when it builds a class declaring one, the `init` it runs
    /// ([`constructor_init`]).
    pub(crate) fn function_bodies(
        &self,
        function: FunctionId,
        callee: &Expression,
    ) -> Vec<FunctionId> {
        let init = constructor_init(written_callee(callee), self.type_defs);
        std::iter::once(function)
            .chain(init.map(|(init, _)| init))
            .collect()
    }

    /// The summary key of the function the name `name`, written as `named`,
    /// resolved to where it is written; for a runtime entry point, which the
    /// type checker identifies by name alone, its name.
    pub(crate) fn function_named(&self, named: &Expression, name: &str) -> FunctionId {
        self.callees.get(&named.id).map_or_else(
            || FunctionId::free(name),
            |declared| FunctionId::Declared(declared.clone()),
        )
    }

    /// The field `member` names when `receiver.member(...)` calls the
    /// function value a field of the receiver holds rather than a method:
    /// the receiver's class, or a class it extends, declares a field so
    /// named and runs no method of that name, or its struct declares one.
    fn field_called<'e>(&self, receiver: &Expression, member: &'e Expression) -> Option<&'e str>
    where
        'a: 'e,
    {
        let (type_name, name) = method_call_target(receiver, member, self.types)?;
        let is_field = match self.type_defs.get(type_name)? {
            TypeDefinition::Class(class) => {
                resolve_method_source(self.type_defs, type_name, name).is_none()
                    && (collect_class_fields_all(class, self.type_defs).iter())
                        .any(|(field, _)| *field == name)
            }
            TypeDefinition::Struct(definition) => {
                definition.fields.iter().any(|(field, _, _)| field == name)
            }
            TypeDefinition::Enum(_)
            | TypeDefinition::Trait(_)
            | TypeDefinition::Generic(_)
            | TypeDefinition::Alias(_) => false,
        };
        is_field.then_some(name)
    }

    /// The field `place`, written `receiver.field`, reads a function value,
    /// or an optional one, out of, by its name, and what the program stores
    /// into it: `None` for the stores when no store into it was seen. `None`
    /// when `place` reads no field of a function type or an optional one.
    pub(crate) fn field_read<'s, 'e, 'p>(
        &self,
        stores: &'s FieldStores<'e>,
        place: &'p Expression,
    ) -> Option<(&'p str, Option<&'s StoredValues<'e>>)>
    where
        'a: 'p,
    {
        let ExpressionKind::Member(receiver, member) = &place.node else {
            return None;
        };
        let name = self.field_called(receiver, member)?;
        let slot = self.field_slot(receiver, name)?;
        Some((name, stores.slots.get(&slot)))
    }

    /// The stores every field initializer the type table declares makes.
    pub(crate) fn declared_field_stores(&self) -> FieldStores<'a> {
        let mut stores = FieldStores::default();
        for (class_name, definition) in self.type_defs {
            let TypeDefinition::Class(class) = definition else {
                continue;
            };
            for (field, info) in &class.fields {
                if let (Some(value), true) = (&info.initializer, holds_function(&info.ty)) {
                    let slot = (class_name.clone(), field.clone());
                    self.store(stores.slot(slot), value, &DeclarationScope);
                }
            }
        }
        stores
    }

    /// The value every field the type table declares one for starts at
    /// (`FieldInfo::initializer`), run at each construction setting no
    /// other.
    pub(crate) fn field_initializers(&self) -> impl Iterator<Item = &'a Expression> {
        let classes = self
            .type_defs
            .values()
            .filter_map(|definition| match definition {
                TypeDefinition::Class(class) => Some(class),
                TypeDefinition::Struct(_)
                | TypeDefinition::Enum(_)
                | TypeDefinition::Trait(_)
                | TypeDefinition::Generic(_)
                | TypeDefinition::Alias(_) => None,
            });
        let fields = classes.flat_map(|class| class.fields.iter().map(|(_, info)| info));
        fields.filter_map(|info| info.initializer.as_deref())
    }

    /// The declared initializer, with its field's name, of each field a
    /// construction of the class `callee` names, handed `args`, leaves to
    /// one: every field when the construction runs an `init`, else each
    /// field no argument sets, by position or by name, inherited fields
    /// first. Empty for a call building no class.
    pub(crate) fn constructed_initializers(
        &self,
        callee: &Expression,
        args: &[Expression],
    ) -> Vec<(&'a str, &'a Expression)> {
        let Some(TypeDefinition::Class(class)) =
            callee_name(callee).and_then(|name| self.type_defs.get(name))
        else {
            return Vec::new();
        };
        let runs_init = constructor_init(callee, self.type_defs).is_some();
        let positional = args
            .iter()
            .filter(|arg| named_argument(arg).is_none())
            .count();
        let is_set = |position: usize, field: &str| {
            !runs_init
                && (position < positional
                    || (args.iter().filter_map(named_argument)).any(|(name, _)| name == field))
        };
        (collect_class_fields_all(class, self.type_defs).into_iter())
            .enumerate()
            .filter(|&(position, (field, _))| !is_set(position, field))
            .filter_map(|(_, (field, info))| Some((field, info.initializer.as_deref()?)))
            .collect()
    }

    /// The slot of the field `place`, written `receiver.field`, names, when
    /// it is a field of a function type or an optional one.
    pub(crate) fn place_slot(&self, place: &Expression) -> Option<FieldSlot> {
        let ExpressionKind::Member(receiver, member) = &place.node else {
            return None;
        };
        let name = self.field_called(receiver, member)?;
        self.field_slot(receiver, name)
    }

    /// Records the store into `slot` of `value`, written in `scope`; of a
    /// value no pass can see for `None`.
    pub(crate) fn record<'e>(
        &self,
        stores: &mut FieldStores<'e>,
        (slot, value): (FieldSlot, Option<&'e Expression>),
        scope: &dyn StoringScope<'e>,
    ) {
        let stored = stores.slot(slot);
        match value {
            Some(value) => self.store(stored, value, scope),
            None => stored.unseen = true,
        }
    }

    /// Records the stores the call `call` with `args` makes through `out`:
    /// a field handed to an `out` parameter is written with a value no pass
    /// can see.
    pub(crate) fn record_out_stores(
        &self,
        stores: &mut FieldStores<'_>,
        (call, args): (&Expression, &[Expression]),
        outs: &dyn OutArgumentQuery,
    ) {
        let written = (args.iter().map(named_value)).filter(|arg| outs.binds_out(call, arg));
        for slot in written.filter_map(|arg| self.place_slot(arg)) {
            stores.slot(slot).unseen = true;
        }
    }

    /// Each store into a field of function type a call of `callee` with
    /// `args` makes, by the slot and the value stored, `None` for one no
    /// pass can see: a constructor building its instance field by field
    /// stores each argument into its field, and a body relaying one of its
    /// parameters ([`InitRelays`]) stores the argument handed there into
    /// each field it relays it to, or, where the call hands none and the
    /// parameter takes its default, a value read where no store sees it.
    /// `is_bound` says which names the calling body binds.
    pub(crate) fn call_stores<'e>(
        &self,
        (callee, args): (&'e Expression, &'e [Expression]),
        is_bound: &dyn Fn(&str) -> bool,
        relays: &InitRelays<'_>,
    ) -> Vec<(FieldSlot, Option<&'e Expression>)> {
        let mut stores = self.constructed_stores(callee, args);
        let bodies = self.target_bodies(self.call(callee, is_bound), callee);
        for relay in bodies.iter().flat_map(|body| relays.of(body)) {
            let value = argument_for(args, (relay.position, Some(relay.parameter)));
            stores.push((relay.slot.clone(), value));
        }
        stores
    }

    /// Each store a constructor building its instance field by field makes
    /// of one of `args` into a field of function type.
    fn constructed_stores<'e>(
        &self,
        callee: &Expression,
        args: &'e [Expression],
    ) -> Vec<(FieldSlot, Option<&'e Expression>)> {
        let Some(fields) = self.constructed_fields(callee) else {
            return Vec::new();
        };
        let positional = args.iter().filter(|arg| named_argument(arg).is_none());
        let by_position = fields.iter().zip(positional);
        let by_name = args
            .iter()
            .filter_map(named_argument)
            .filter_map(|(name, value)| {
                let field = fields.iter().find(|(_, field)| field == name)?;
                Some((field, value))
            });
        (by_position.chain(by_name))
            .map(|((owner, field), value)| ((owner.to_string(), field.to_string()), Some(value)))
            .collect()
    }

    /// The parameter of the body `scope` a store of `value` there takes
    /// its value from, when the body relays its parameters
    /// ([`StoringScope::relayed_parameter`]): by its position and name.
    pub(crate) fn relayed_store<'e>(
        &self,
        value: &'e Expression,
        scope: &dyn StoringScope<'e>,
    ) -> Option<(usize, &'e str)> {
        match self.stored_value(value, scope, &mut Vec::new()) {
            Stored::Relayed(position, parameter) => Some((position, parameter)),
            Stored::Seen(_) | Stored::Copied(_) | Stored::Absent | Stored::Unseen => None,
        }
    }

    /// Adds `value`, written in `scope`, to what `stored` may hold.
    fn store<'e>(
        &self,
        stored: &mut StoredValues<'e>,
        value: &'e Expression,
        scope: &dyn StoringScope<'e>,
    ) {
        match self.stored_value(value, scope, &mut stored.assumed) {
            Stored::Seen(value) => stored.values.push(value),
            Stored::Copied(slot) => stored.copies.push(slot),
            // Each call running the body stores what it hands there.
            Stored::Relayed(..) | Stored::Absent => {}
            Stored::Unseen => stored.unseen = true,
        }
    }

    /// What storing `value`, written in `scope`, stores: a function or a
    /// lambda, what another field of function type holds, a parameter the
    /// body relays, the value a `let` binding a name once gives it,
    /// followed through each such `let` once, the payload `Some(..)` wraps,
    /// no function for an absent value, or a value no pass can see. Each
    /// read the answer takes to name its `let` or its parameter is added to
    /// `assumed`.
    fn stored_value<'e>(
        &self,
        value: &'e Expression,
        scope: &dyn StoringScope<'e>,
        assumed: &mut Vec<AssumedRead>,
    ) -> Stored<'e> {
        let mut value = value;
        let mut followed = HashSet::new();
        loop {
            if let ExpressionKind::Literal(Literal::None) = value.node {
                return Stored::Absent;
            }
            if let Some(payload) = self.present_payload(value, &|read| scope.binds(read)) {
                value = payload;
                continue;
            }
            if let Some(slot) = self.place_slot(value) {
                return Stored::Copied(slot);
            }
            let name = match self.value(value, |name| scope.binds((name, value))) {
                ValueTarget::Function(function) => {
                    return Stored::Seen(StoredValue::Function(function))
                }
                ValueTarget::Lambda(lambda) => {
                    let captured = captured_bindings(lambda, &|read| scope.binds(read));
                    return Stored::Seen(StoredValue::Lambda(lambda, captured));
                }
                ValueTarget::Opaque => return Stored::Unseen,
                ValueTarget::Bound(name) => name,
            };
            if let Some(parameter) = scope.relayed_parameter((name, value)) {
                assumed.push(AssumedRead::Argument(value.id));
                return Stored::Relayed(parameter.0, parameter.1);
            }
            let bound = scope
                .let_value((name, value))
                .filter(|(start, _)| followed.insert(*start));
            let Some((start, bound)) = bound else {
                return Stored::Unseen;
            };
            assumed.push(AssumedRead::Let(value.id, start));
            value = bound;
        }
    }

    /// The payload `value` wraps when it builds an optional with its present
    /// variant (`Some(f)`): a call of the builtin variant constructor, which
    /// neither a binding of the body writing it the callee names (`binds`)
    /// nor a function the program declares spelled alike shadows, building
    /// an optional.
    fn present_payload<'e>(
        &self,
        value: &'e Expression,
        binds: &dyn Fn((&str, &Expression)) -> bool,
    ) -> Option<&'e Expression> {
        let ExpressionKind::Call(callee, args) = &value.node else {
            return None;
        };
        let (name, [payload]) = (callee_name(callee)?, args.as_slice()) else {
            return None;
        };
        let is_constructor = TypeChecker::is_builtin_variant_constructor(name)
            && !binds((name, written_callee(callee)))
            && !self.callees.contains_key(&written_callee(callee).id);
        let builds_optional =
            (self.types.get(&value.id)).is_some_and(|ty| matches!(ty.kind, TypeKind::Option(_)));
        (is_constructor && builds_optional).then(|| named_value(payload))
    }

    /// The slot of the field `name` of the receiver's type, when it is of a
    /// function type or an optional one: the class declaring it, the
    /// receiver's own or one it extends, or the receiver's struct.
    fn field_slot(&self, receiver: &Expression, name: &str) -> Option<FieldSlot> {
        let ty = self.types.get(&receiver.id)?;
        let TypeKind::Custom(type_name, _) = &ty.kind else {
            return None;
        };
        let owner = match self.type_defs.get(type_name.as_str())? {
            TypeDefinition::Class(_) => class_ancestry(type_name, self.type_defs)
                .find(|(_, class)| {
                    (class.fields.iter())
                        .any(|(field, info)| field == name && holds_function(&info.ty))
                })
                .map(|(owner, _)| owner)?,
            TypeDefinition::Struct(definition) => {
                let declares = (definition.fields.iter())
                    .any(|(field, ty, _)| field == name && holds_function(ty));
                declares.then_some(type_name.as_str())?
            }
            TypeDefinition::Enum(_)
            | TypeDefinition::Trait(_)
            | TypeDefinition::Generic(_)
            | TypeDefinition::Alias(_) => return None,
        };
        Some((owner.to_string(), name.to_string()))
    }

    /// The fields of function type a call of `callee` sets from its
    /// arguments, each with the type declaring it, in the order positional
    /// arguments fill them: a class building its instance field by field,
    /// root class first, or a struct. `None` for any other callee; a class
    /// with an `init` stores what its `init` body stores, and what each
    /// construction hands a parameter the `init` relays ([`InitRelays`]).
    fn constructed_fields(&self, callee: &Expression) -> Option<Vec<(&'a str, &'a str)>> {
        let name = callee_name(callee)?;
        let (type_name, definition) = self.type_defs.get_key_value(name)?;
        match definition {
            TypeDefinition::Class(_) if constructor_init(callee, self.type_defs).is_none() => {
                let mut chain: Vec<_> = class_ancestry(type_name, self.type_defs).collect();
                chain.reverse();
                let fields = chain.into_iter().flat_map(|(owner, class)| {
                    (class.fields.iter()).map(move |(field, info)| (owner, field, &info.ty))
                });
                Some(
                    fields
                        .map(|(owner, field, _)| (owner, field.as_str()))
                        .collect(),
                )
            }
            TypeDefinition::Struct(definition) => {
                let fields = definition.fields.iter();
                Some(
                    fields
                        .map(|(field, _, _)| (type_name.as_str(), field.as_str()))
                        .collect(),
                )
            }
            TypeDefinition::Class(_)
            | TypeDefinition::Enum(_)
            | TypeDefinition::Trait(_)
            | TypeDefinition::Generic(_)
            | TypeDefinition::Alias(_) => None,
        }
    }

    /// The bodies a written call of `method` on `receiver` may run, when the
    /// receiver is of a named type, or a trait's own `Self` in one of its
    /// defaults; through `super`, the one body the base class runs.
    pub(crate) fn method_call<'e>(
        &self,
        receiver: &'e Expression,
        method: &'e Expression,
    ) -> Option<MethodTargets<'e>>
    where
        'a: 'e,
    {
        let (type_name, method) = method_call_target(receiver, method, self.types)?;
        if !matches!(receiver.node, ExpressionKind::Super) {
            return Some(self.method_on(type_name, method));
        }
        Some(MethodTargets {
            type_name,
            method,
            dispatch: Dispatch::Super,
            bodies: self
                .method_by_owner(type_name, method)
                .into_iter()
                .collect(),
        })
    }

    /// The method call `left op right` stands for ([`operator_call`]), when
    /// its receiver is of a named type, or a trait's own `Self` in one of its
    /// defaults ([`receiver_type_name`]): the bodies the written call of the
    /// method on the receiver may run ([`Self::method_on`]), since lowering
    /// reaches the method as that call does, through its vtable slot when a
    /// class below the receiver's overrides it, and each copy of a default
    /// reaches its own class's method.
    pub(crate) fn operator<'e>(
        &self,
        (left, op, right): (&'e Expression, &BinaryOp, &'e Expression),
    ) -> Option<OperatorCall<'e>>
    where
        'a: 'e,
    {
        let (method, operands) = operator_call(left, op, right)?;
        let type_name = receiver_type_name(self.types.get(&operands[0].id)?)?;
        let method = self.method_on(type_name, method);
        Some(OperatorCall { method, operands })
    }

    /// The type parameter and the method the call `left op right` stands
    /// for names ([`operator_call`]), with its operands in call order, the
    /// receiver first, when the receiver is a value of one of the calling
    /// body's type parameters other than a trait's own `Self`, as
    /// [`parameter_method_target`] reads a written call: the method each
    /// copy of the body runs is its type argument's.
    pub(crate) fn parameter_operator<'e>(
        &self,
        (left, op, right): (&'e Expression, &BinaryOp, &'e Expression),
    ) -> Option<((&'a str, &'static str), [&'e Expression; 2])> {
        let (method, operands) = operator_call(left, op, right)?;
        let ty = self.types.get(&operands[0].id)?;
        let TypeKind::Generic(parameter, _) = &ty.kind else {
            return None;
        };
        let is_trait_self = super::trait_self::self_trait_name(ty).is_some();
        (!is_trait_self).then_some(((parameter.as_str(), method), operands))
    }

    /// The `iterator()` call a `for` loop walking `iter` as `plan` says makes
    /// on the value it walks, which is that call's receiver: the bodies it
    /// may run, as a written `iterable.iterator()` does. `None` for a loop
    /// walking by position, which calls no `iterator()`, or over a value of
    /// no named type.
    pub(crate) fn loop_iterator<'e>(
        &self,
        plan: Option<&IterationPlan>,
        iter: &'e Expression,
    ) -> Option<(MethodTargets<'e>, &'e Expression)>
    where
        'a: 'e,
    {
        let Some(IterationPlan::Protocol(_)) = plan else {
            return None;
        };
        let iterable = walked_value(iter);
        let Some(TypeKind::Custom(type_name, _)) = self.types.get(&iterable.id).map(|ty| &ty.kind)
        else {
            return None;
        };
        Some((self.method_on(type_name, ITERATOR_METHOD_NAME), iterable))
    }

    /// The `length()` and `element_at()` calls a `for` loop walking `iter`
    /// by position as `plan` says makes on the value it walks, which is each
    /// call's receiver: the bodies each may run, as a written
    /// `iterable.length()` and `iterable.element_at(i)` do, since lowering
    /// reaches each as that call does, through its vtable slot when a class
    /// below the receiver's overrides it. `None` for a loop walking any other
    /// way, or over a value of no named type.
    pub(crate) fn loop_positional<'e>(
        &self,
        plan: Option<&IterationPlan>,
        iter: &'e Expression,
    ) -> Option<[(MethodTargets<'e>, &'e Expression); 2]>
    where
        'a: 'e,
    {
        let Some(IterationPlan::Indexed(PositionalAccess::Methods { .. })) = plan else {
            return None;
        };
        let iterable = walked_value(iter);
        let Some(TypeKind::Custom(type_name, _)) = self.types.get(&iterable.id).map(|ty| &ty.kind)
        else {
            return None;
        };
        Some(POSITIONAL_METHOD_NAMES.map(|method| (self.method_on(type_name, method), iterable)))
    }

    /// Every body a call a `for` loop walking `iter` as `plan` says makes in
    /// its header may run: its `iterator()` ([`Self::loop_iterator`]), its
    /// `length()` and `element_at()` ([`Self::loop_positional`]), or its
    /// `successor()` ([`Self::range_successor`]).
    pub(crate) fn loop_bodies(
        &self,
        plan: Option<&IterationPlan>,
        iter: &Expression,
    ) -> Vec<FunctionId> {
        let iterator = self.loop_iterator(plan, iter);
        let positional = self.loop_positional(plan, iter).into_iter().flatten();
        let successor = self.range_successor(iter);
        (iterator.into_iter().chain(positional).chain(successor))
            .flat_map(|(method, _)| method.bodies)
            .collect()
    }

    /// The `successor()` call a `for` loop stepping through the range `iter`
    /// writes in its header makes on its variable, which holds the range's
    /// start until the first step hands it to that call as its receiver
    /// ([`stepped_range_start`]): the bodies it may run, as a written
    /// `start.successor()` does, and the start. `None` for a loop over
    /// anything else, or a range of values of no named type, which the
    /// machine steps, which step through no body the program declares, or,
    /// of a type parameter, which step through the body each copy binds.
    pub(crate) fn range_successor<'e>(
        &self,
        iter: &'e Expression,
    ) -> Option<(MethodTargets<'e>, &'e Expression)>
    where
        'a: 'e,
    {
        let start = stepped_range_start(iter)?;
        let Some(TypeKind::Custom(type_name, _)) = self.types.get(&start.id).map(|ty| &ty.kind)
        else {
            return None;
        };
        Some((self.method_on(type_name, SUCCESSOR_METHOD_NAME), start))
    }

    /// The bodies a call of `method` on a value of the type `type_name` may
    /// run: a struct's or an enum's own; for a class, the body it runs and
    /// the body every concrete class extending it runs, since the receiver
    /// may be any of them; for a trait, the body each concrete implementor
    /// runs.
    pub(crate) fn method_on<'e>(&self, type_name: &'e str, method: &'e str) -> MethodTargets<'e> {
        let (dispatch, bodies) = match self.type_defs.get(type_name) {
            Some(TypeDefinition::Trait(_)) => {
                (Dispatch::Trait, self.implementor_bodies(type_name, method))
            }
            Some(TypeDefinition::Class(_)) => {
                (Dispatch::Class, self.implementor_bodies(type_name, method))
            }
            Some(TypeDefinition::Struct(_)) | Some(TypeDefinition::Enum(_)) | None => {
                let own = self.method_by_owner(type_name, method);
                (Dispatch::Static, own.into_iter().collect())
            }
            Some(TypeDefinition::Generic(_)) | Some(TypeDefinition::Alias(_)) => {
                (Dispatch::Static, Vec::new())
            }
        };
        MethodTargets {
            type_name,
            method,
            dispatch,
            bodies,
        }
    }

    /// The body a receiver of the type `type_name` itself runs for `method`:
    /// for a class, the body [`resolve_method_source`] resolves it to — the
    /// nearest class's own, or the trait default it inherits — and a
    /// struct's or an enum's own otherwise. `None` when that body is not one
    /// that exists to be run.
    pub(crate) fn method_by_owner(&self, type_name: &str, method: &str) -> Option<FunctionId> {
        let owner = match self.type_defs.get(type_name) {
            Some(TypeDefinition::Class(_)) => {
                match resolve_method_source(self.type_defs, type_name, method)? {
                    MethodSource::Declared { class, .. } => FunctionId::method(class, method),
                    MethodSource::Default(default) => {
                        FunctionId::method(default.trait_name, method)
                    }
                    MethodSource::AbstractOnly { .. } => return None,
                }
            }
            Some(TypeDefinition::Struct(_))
            | Some(TypeDefinition::Enum(_))
            | Some(TypeDefinition::Trait(_))
            | Some(TypeDefinition::Generic(_))
            | Some(TypeDefinition::Alias(_))
            | None => FunctionId::method(type_name, method),
        };
        self.bodies.contains(&owner).then_some(owner)
    }

    /// The body each concrete class implementing the trait, or extending the
    /// class, `parent` runs for `method`.
    ///
    /// Membership is the shared answer, which walks a class's whole ancestry
    /// and every trait each step of it extends: leaving out one implementor
    /// while finding another would report as absent an escape the class the
    /// call dispatches to has.
    fn implementor_bodies(&self, parent: &str, method: &str) -> Vec<FunctionId> {
        let type_defs = self.type_defs;
        let mut targets: Vec<FunctionId> = (type_defs.iter())
            .filter(|(class_name, td)| {
                matches!(td, TypeDefinition::Class(cd) if !cd.is_abstract)
                    && (class_implements_trait(class_name, parent, type_defs)
                        || class_extends(class_name, parent, type_defs))
            })
            .filter_map(|(class_name, _)| self.method_by_owner(class_name, method))
            .collect();
        targets.sort_unstable();
        targets.dedup();
        targets
    }
}

/// The receiver's declared type and the method's name of a method call, when
/// the receiver is of a named type, or a trait's own `Self` in one of its
/// defaults, which reaches the method the trait declares.
pub(crate) fn method_call_target<'e>(
    receiver: &Expression,
    method: &'e Expression,
    types: &'e HashMap<usize, Type>,
) -> Option<(&'e str, &'e str)> {
    let ExpressionKind::Identifier(method_name, _) = &method.node else {
        return None;
    };
    let type_name = receiver_type_name(types.get(&receiver.id)?)?;
    Some((type_name, method_name))
}

/// The name of the type whose method a call on a receiver of the type
/// `receiver` reaches: its own, when it is a named type, or a trait's own
/// `Self` in one of its defaults, the trait's.
fn receiver_type_name(receiver: &Type) -> Option<&str> {
    if let TypeKind::Custom(type_name, _) = &receiver.kind {
        return Some(type_name);
    }
    super::trait_self::self_trait_name(receiver)
}

/// The name of the type parameter a method call's receiver is a value of,
/// and the method's name, when the receiver is of one of the calling body's
/// type parameters other than a trait's own `Self`, which reaches the method
/// the trait declares ([`method_call_target`]).
pub(crate) fn parameter_method_target<'e>(
    receiver: &Expression,
    method: &'e Expression,
    types: &'e HashMap<usize, Type>,
) -> Option<(&'e str, &'e str)> {
    let ExpressionKind::Identifier(method_name, _) = &method.node else {
        return None;
    };
    let receiver_ty = types.get(&receiver.id)?;
    let TypeKind::Generic(parameter, _) = &receiver_ty.kind else {
        return None;
    };
    let is_trait_self = super::trait_self::self_trait_name(receiver_ty).is_some();
    (!is_trait_self).then_some((parameter.as_str(), method_name.as_str()))
}

/// The method `left op right` calls and its operands in call order, the
/// receiver first: `left.method(right)` for an operator dispatching to a
/// method, and `right.contains(left)` for `in`.
pub(crate) fn operator_call<'e>(
    left: &'e Expression,
    op: &BinaryOp,
    right: &'e Expression,
) -> Option<(&'static str, [&'e Expression; 2])> {
    if matches!(op, BinaryOp::In) {
        return Some((MEMBERSHIP_METHOD_NAME, [right, left]));
    }
    let method = operator_method_name(op)?;
    Some((method, [left, right]))
}

/// The `init` a call of the class `callee` names runs, its own or the
/// nearest one it inherits, with the parameters it declares; `None` for a
/// call building no class or a class building its instance field by field.
pub(crate) fn constructor_init<'d>(
    callee: &Expression,
    type_defs: &'d HashMap<String, TypeDefinition>,
) -> Option<(FunctionId, &'d [(String, Type)])> {
    let name = callee_name(callee)?;
    let Some(TypeDefinition::Class(_)) = type_defs.get(name) else {
        return None;
    };
    match resolve_method_source(type_defs, name, INIT_METHOD_NAME)? {
        MethodSource::Declared { class, info } => {
            Some((FunctionId::method(class, INIT_METHOD_NAME), &info.params))
        }
        MethodSource::Default(_) | MethodSource::AbstractOnly { .. } => None,
    }
}

/// The position of the tuple element `member` names in `tuple.member`, when
/// it names one: a member written as a number reads an element of a tuple,
/// never a field or a method.
pub(crate) fn tuple_position(member: &Expression) -> Option<usize> {
    let ExpressionKind::Literal(Literal::Integer(position)) = &member.node else {
        return None;
    };
    Some(position.to_usize())
}

/// The callee a call writes, without the type arguments written after it:
/// `Box<Node>(v: n)`, the only spelling a generic class accepts, parses as a
/// generic type reference wrapping the name `Box`, and calls what that name
/// does; so does a generic function's, `ident<Node>(b)`. Any other callee is
/// itself.
pub(crate) fn written_callee(callee: &Expression) -> &Expression {
    match &callee.node {
        ExpressionKind::GenericType(base, _, _)
        | ExpressionKind::TypeDeclaration(base, _, _, _) => base,
        _ => callee,
    }
}

/// A field a function value is stored in: the type declaring it, and the
/// field's name. A field a generic class declares is one slot over every
/// instantiation of the class.
pub(crate) type FieldSlot = (String, String);

/// Every function value the program stores into a field of function type, by
/// the slot it is stored in: the bodies a call through that field may run.
/// Built once over the program's bodies ([`CallResolver::declared_field_stores`]
/// and the `record*` methods), and read through
/// [`CallResolver::field_read`] and [`FieldStores::reached`].
#[derive(Default)]
pub(crate) struct FieldStores<'e> {
    slots: HashMap<FieldSlot, StoredValues<'e>>,
}

/// What a field may hold: each value stored into it whose body can be seen,
/// each other field whose value is copied into it, whether some value
/// stored into it has a body no pass can see (a parameter, a `var`, a
/// computed value, a write through `out`), and the reads its stores take to
/// name the binding they follow.
#[derive(Default)]
pub(crate) struct StoredValues<'e> {
    values: Vec<StoredValue<'e>>,
    copies: Vec<FieldSlot>,
    unseen: bool,
    assumed: Vec<AssumedRead>,
}

impl StoredValues<'_> {
    /// Whether every value stored here has a body some pass can see, as
    /// `reads` resolve the reads its stores assume.
    fn is_seen(&self, reads: &HashMap<usize, ReadBinding>) -> bool {
        !self.unseen && self.assumed.iter().all(|read| read.holds(reads))
    }
}

/// A function value stored into a field whose body can be seen.
pub(crate) enum StoredValue<'e> {
    /// A function the value names, by its summary key.
    Function(FunctionId),
    /// A lambda literal, with the names of the storing body it captures,
    /// which its body calls as function values rather than functions.
    Lambda(&'e LambdaData, HashSet<String>),
}

/// What a store stores ([`CallResolver::stored_value`]).
enum Stored<'e> {
    /// A function value whose body can be seen.
    Seen(StoredValue<'e>),
    /// What the field of function type in the slot holds.
    Copied(FieldSlot),
    /// The parameter, by its position and name, the storing body relays.
    Relayed(usize, &'e str),
    /// An absent optional, which holds no function.
    Absent,
    /// A value whose body no pass can see.
    Unseen,
}

/// A read a store took to name the binding it follows, by the read's id,
/// before name resolution answered: the store holds only where name
/// resolution agrees.
#[derive(Clone, Copy)]
enum AssumedRead {
    /// The read names the `let` whose statement starts there, as
    /// [`StoringScope::let_value`] answered; a read name resolution left
    /// unresolved is taken at its spelling.
    Let(usize, usize),
    /// The read names the storing body's parameter, never a local, an
    /// `out` parameter or a match binding spelled alike.
    Argument(usize),
}

impl AssumedRead {
    fn holds(self, reads: &HashMap<usize, ReadBinding>) -> bool {
        match self {
            AssumedRead::Let(read, start) => names_let(reads, read, start),
            AssumedRead::Argument(read) => names_argument(reads, read),
        }
    }
}

/// Whether the read `read` names the `let` whose statement starts at
/// `start`, as name resolution found it; a read it left unresolved is
/// taken at its spelling, which names that `let`.
pub(crate) fn names_let(reads: &HashMap<usize, ReadBinding>, read: usize, start: usize) -> bool {
    match reads.get(&read) {
        Some(&ReadBinding::Let(at)) => at == start,
        Some(ReadBinding::Argument | ReadBinding::Local | ReadBinding::Module) => false,
        None => true,
    }
}

/// Whether the read `read` names a parameter holding its caller's
/// argument, as name resolution found it: never a local, an `out`
/// parameter or a match binding spelled alike.
pub(crate) fn names_argument(reads: &HashMap<usize, ReadBinding>, read: usize) -> bool {
    reads.get(&read) == Some(&ReadBinding::Argument)
}

/// Whether the read `read` names a binding declared in a body other than a
/// parameter or a `let` binding one name, as name resolution found it: a
/// match binding is one, never a `let`, a parameter or a module-level
/// declaration spelled alike.
pub(crate) fn names_local(reads: &HashMap<usize, ReadBinding>, read: usize) -> bool {
    reads.get(&read) == Some(&ReadBinding::Local)
}

/// Whether the identifier `read`, spelled `name`, names a binding declared
/// in a body (a parameter, a `let`, any other local) rather than a
/// declaration at module scope, as name resolution found it: a match
/// binding or a `let` in another block spelled alike is not the binding the
/// read names. A read it did not resolve (`self`, a built-in) is taken at
/// its spelling, as `spelled` says.
pub(crate) fn names_body_binding(
    reads: &HashMap<usize, ReadBinding>,
    (name, read): (&str, &Expression),
    spelled: impl FnOnce(&str) -> bool,
) -> bool {
    match reads.get(&read.id) {
        Some(ReadBinding::Argument | ReadBinding::Let(_) | ReadBinding::Local) => true,
        Some(ReadBinding::Module) => false,
        None => spelled(name),
    }
}

/// The names of the bodies around `lambda` it reads: each read
/// [`collect_lambda_capture_reads`] finds that `binds` says names a binding
/// of the body writing it ([`names_body_binding`]).
pub(crate) fn captured_bindings(
    lambda: &LambdaData,
    binds: &dyn Fn((&str, &Expression)) -> bool,
) -> HashSet<String> {
    (collect_lambda_capture_reads(lambda).into_iter())
        .filter(|&read| binds(read))
        .map(|(name, _)| name.to_string())
        .collect()
}

/// The body a value stored into a field is written in, as the store reads
/// the value there.
pub(crate) trait StoringScope<'e> {
    /// Whether the identifier `read` names a binding of the body, itself or
    /// around it ([`names_body_binding`]).
    fn binds(&self, read: (&str, &Expression)) -> bool;
    /// The value the `let` the identifier `read` names gives it, as name
    /// resolution found the read, with where its statement starts.
    fn let_value(&self, read: (&str, &Expression)) -> Option<(usize, &'e Expression)>;
    /// The parameter the identifier `read` names, as name resolution found
    /// it, by its position and name, when the body relays its parameters
    /// ([`InitRelays`]): a store of one takes what each call running the
    /// body hands there.
    fn relayed_parameter(&self, read: (&str, &Expression)) -> Option<(usize, &'e str)>;
}

/// The scope a field's declared initializer is stored from as a whole,
/// where no name a statement nested in it binds is in scope.
struct DeclarationScope;

impl<'e> StoringScope<'e> for DeclarationScope {
    fn binds(&self, _: (&str, &Expression)) -> bool {
        false
    }

    fn let_value(&self, _: (&str, &Expression)) -> Option<(usize, &'e Expression)> {
        None
    }

    fn relayed_parameter(&self, _: (&str, &Expression)) -> Option<(usize, &'e str)> {
        None
    }
}

/// What each constructor's `init` stores of its own parameters, by the
/// `init`: a call running it, a construction or `super.init(...)`, stores
/// the argument it hands a relayed parameter into each field it is relayed
/// to ([`CallResolver::call_stores`]).
#[derive(Default)]
pub(crate) struct InitRelays<'e> {
    relays: HashMap<FunctionId, Vec<Relay<'e>>>,
}

/// One parameter an `init` stores into a field, by its position and name.
#[derive(PartialEq)]
struct Relay<'e> {
    position: usize,
    parameter: &'e str,
    slot: FieldSlot,
}

impl<'e> InitRelays<'e> {
    /// Records that `init` stores its parameter at `position`, named
    /// `parameter`, into `slot`; whether that is new.
    pub(crate) fn add(
        &mut self,
        init: &FunctionId,
        (position, parameter): (usize, &'e str),
        slot: FieldSlot,
    ) -> bool {
        let relay = Relay {
            position,
            parameter,
            slot,
        };
        let relays = self.relays.entry(init.clone()).or_default();
        let is_new = !relays.contains(&relay);
        if is_new {
            relays.push(relay);
        }
        is_new
    }

    fn of(&self, body: &FunctionId) -> impl Iterator<Item = &Relay<'e>> {
        self.relays.get(body).into_iter().flatten()
    }
}

impl<'e> FieldStores<'e> {
    fn slot(&mut self, slot: FieldSlot) -> &mut StoredValues<'e> {
        self.slots.entry(slot).or_default()
    }

    /// Every value `stored` may hold, its own and, through each field
    /// copied into it, that field's, as `reads` resolve the reads its
    /// stores assume: `None` when one of them has a body no pass can see,
    /// or a field copied into it was given no value any store sees.
    pub(crate) fn reached<'s>(
        &'s self,
        stored: &'s StoredValues<'e>,
        reads: &HashMap<usize, ReadBinding>,
    ) -> Option<Vec<&'s StoredValue<'e>>> {
        let mut values = Vec::new();
        let mut followed = HashSet::new();
        let mut pending = vec![stored];
        while let Some(stored) = pending.pop() {
            if !stored.is_seen(reads) {
                return None;
            }
            values.extend(&stored.values);
            for slot in stored.copies.iter().filter(|slot| followed.insert(*slot)) {
                pending.push(self.slots.get(slot)?);
            }
        }
        Some(values)
    }
}

/// Whether `ty` is a function type: a field of one holds a function value.
fn is_function(ty: &Type) -> bool {
    matches!(ty.kind, TypeKind::Function(_))
}

/// Whether `ty` is a function type or an optional one: a field of either
/// holds the function values stored into it, the latter each inside a
/// `Some(..)`.
fn holds_function(ty: &Type) -> bool {
    let TypeKind::Option(payload) = &ty.kind else {
        return is_function(ty);
    };
    is_function(payload)
}

/// The name and value of `arg` when it is written `name: value`.
pub(crate) fn named_argument(arg: &Expression) -> Option<(&String, &Expression)> {
    if let ExpressionKind::NamedArgument(name, value) = &arg.node {
        return Some((name, value));
    }
    None
}

/// The argument of `args` a call binds to the parameter at `position`,
/// named `parameter` when its name is known: the one naming it, or the one
/// written at that position.
pub(crate) fn argument_for<'e>(
    args: &'e [Expression],
    (position, parameter): (usize, Option<&str>),
) -> Option<&'e Expression> {
    let by_name = args.iter().find_map(|arg| {
        let (name, value) = named_argument(arg)?;
        (Some(name.as_str()) == parameter).then_some(value)
    });
    by_name.or_else(|| args.get(position).map(named_value))
}

/// The value `arg` hands: the value a named argument names, else `arg`.
fn named_value(arg: &Expression) -> &Expression {
    named_argument(arg).map_or(arg, |(_, value)| value)
}

/// The name a call's callee spells, bare (`Node(1)`) or with type arguments
/// written after it ([`written_callee`]); `None` for a callee naming nothing,
/// such as a method.
pub(crate) fn callee_name(callee: &Expression) -> Option<&str> {
    let ExpressionKind::Identifier(name, _) = &written_callee(callee).node else {
        return None;
    };
    Some(name)
}

/// Whether `ancestor` is `class_name` or on its base-class chain.
fn class_extends(
    class_name: &str,
    ancestor: &str,
    type_defs: &HashMap<String, TypeDefinition>,
) -> bool {
    let mut current = class_name;
    loop {
        if current == ancestor {
            return true;
        }
        match type_defs.get(current) {
            Some(TypeDefinition::Class(cd)) => match &cd.base_class {
                Some(base) => current = base.as_str(),
                None => return false,
            },
            Some(TypeDefinition::Struct(_))
            | Some(TypeDefinition::Enum(_))
            | Some(TypeDefinition::Generic(_))
            | Some(TypeDefinition::Alias(_))
            | Some(TypeDefinition::Trait(_))
            | None => return false,
        }
    }
}
