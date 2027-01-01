// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The settled facts about a program's types that a backend reads while it
//! emits code: the definition of every named type, the instantiations whose
//! method bodies were lowered, the instantiations a value is released at, the
//! slots each vtable is filled with, the value class a type's values are
//! represented by, the environment of every closure, and the answers the
//! dispatch rules give for a type — its drop hook, its `clone`, the traits it
//! implements and the methods a container asks of its elements.
//!
//! The pipeline builds one [`TypeFacts`] after type checking and lowering have
//! settled every instantiation, and hands it to the backend read-only. A
//! backend asks it rather than reaching into the type checker or MIR lowering,
//! so each rule those layers own is answered by its one implementation.

mod closure_env;
mod drop_instantiations;
mod drop_plan;
mod drop_reach;
mod drop_thunk;
mod element_identity;
mod element_registration;
pub mod payload_layout;
mod release_plan;
mod shared_drop_reach;
pub mod unsharing;

use crate::ast::type_arguments::TypeArgument;
use crate::ast::types::Type;
use crate::mir::dispatch::VtableFills;
use crate::mir::symbol::{Symbol, ThunkKind};
use crate::mir::Body;
use std::collections::{HashMap, HashSet};

pub use crate::type_checker::context::{
    ClassDefinition, EnumDefinition, FieldInfo, GenericDefinition, MethodInfo, StructDefinition,
    TypeDefinition,
};
pub use crate::type_checker::copy_judgement::{CopiedCollection, ElementCopy};
pub use crate::type_checker::value_class::{
    held_value_layout, holding, slot_release, value_class, CountedAggregates, FieldRepr, Holding,
    LayoutScope, LayoutShape, ScalarKind, SlotRelease, ValueClass, ValueField, ValueLayout,
    WORD_BYTES,
};
pub use closure_env::{CaptureHeld, CaptureSlot, ClosureEnv, EnvLayout};
pub use drop_plan::{is_unresolved_element, CountedSlot, DropPlan, DroppedMembers, Release};
pub use drop_reach::DropHookReach;
pub use drop_thunk::{DropThunk, DropThunkRefusal};
pub use element_identity::{
    field_wise_layout, ElementIdentity, ElementQuestion, EqualityThunks, FloatWidth,
};
pub use element_registration::{
    by_slot_address, element_order_kind, element_shape, optional_element_kind, CallbackAnswer,
    CallbackBody, CallbackRole, ElementCallback, ElementCallbacks, ElementMatching, ElementOrder,
    ElementShape, RegisteringCode,
};
pub use release_plan::{release_plan, InlineMember, ReleasePlan, UnresolvedArgument};
pub use shared_drop_reach::SharedDropReach;

/// Why the drop thunks a program needs could not be settled: the
/// instantiations they are emitted for could not be closed, or a closure's
/// environment could not be laid out.
#[derive(Debug, Clone, PartialEq)]
pub enum DropInstantiationRefusal {
    /// `name` at `args` nests its type arguments `depth` constructors deep,
    /// past the depth any instance may nest to: a field that nests its own
    /// type deeper on every instantiation.
    TooDeep {
        name: String,
        args: Vec<Type>,
        depth: usize,
    },
    /// Two instantiations of `name` at types with no name would share the
    /// drop thunk `symbol`, laid out for only one of them.
    Unnameable { name: String, symbol: String },
    /// A closure body's environment, which its drop thunk releases, could not
    /// be laid out, for the reason given. Lowering records every closure
    /// body's symbol and declares every capture, so this is a compiler defect.
    ClosureEnvironment(String),
}

/// Read-only view of the program's types, as settled before code generation.
#[derive(Debug, Clone)]
pub struct TypeFacts {
    definitions: HashMap<String, TypeDefinition>,
    aggregates: CountedAggregates,
    generic_class_instantiations: HashMap<String, Vec<Vec<Type>>>,
    drop_instantiations: HashMap<String, Vec<Vec<Type>>>,
    drop_plans: HashMap<Symbol, DropPlan>,
    /// Which shared thunks of a generic type, and which shared bodies they
    /// run, a value of the program reaches.
    shared_reach: SharedDropReach,
    vtable_fills: VtableFills,
    withheld_methods: HashSet<Symbol>,
    tuple_orders: HashSet<Symbol>,
    closure_envs: HashMap<Symbol, ClosureEnv>,
}

impl TypeFacts {
    /// The facts of a program declaring no type and holding no value, whose
    /// counted aggregates are held as `aggregates` says.
    pub fn empty(aggregates: CountedAggregates) -> Self {
        Self {
            definitions: HashMap::new(),
            aggregates,
            generic_class_instantiations: HashMap::new(),
            drop_instantiations: HashMap::new(),
            drop_plans: HashMap::new(),
            shared_reach: SharedDropReach::new(&HashMap::new(), aggregates),
            vtable_fills: VtableFills::default(),
            withheld_methods: HashSet::new(),
            tuple_orders: HashSet::new(),
            closure_envs: HashMap::new(),
        }
    }

    /// Facts over `definitions`, in a program holding its counted aggregates
    /// as `aggregates` says, where `generic_class_instantiations` lists the
    /// instantiations whose method bodies were lowered, `vtable_fills` the
    /// slots each vtable a reached body builds is filled with, and `bodies`
    /// every body the backend compiles — whose held values decide the
    /// instantiations a drop thunk is emitted for.
    ///
    /// Refused when those instantiations cannot be closed: a field nests its
    /// own type deeper on every instantiation, or two instantiations would
    /// share one drop thunk.
    pub fn new<'b>(
        definitions: HashMap<String, TypeDefinition>,
        aggregates: CountedAggregates,
        generic_class_instantiations: HashMap<String, Vec<Vec<Type>>>,
        vtable_fills: VtableFills,
        bodies: impl IntoIterator<Item = &'b Body>,
    ) -> Result<Self, DropInstantiationRefusal> {
        let bodies: Vec<&Body> = bodies.into_iter().collect();
        let drop_instantiations = drop_instantiations::drop_instantiations(
            &definitions,
            &generic_class_instantiations,
            bodies.iter().copied(),
        )?;
        let scope = LayoutScope::closed(&definitions, aggregates);
        let shared_reach = shared_drop_reach(scope, &generic_class_instantiations, &bodies);
        let drop_plans = drop_plans(scope, &drop_instantiations, &shared_reach);
        Ok(Self {
            definitions,
            aggregates,
            generic_class_instantiations,
            drop_instantiations,
            drop_plans,
            shared_reach,
            vtable_fills,
            withheld_methods: HashSet::new(),
            tuple_orders: HashSet::new(),
            closure_envs: HashMap::new(),
        })
    }

    /// The same facts, with `withheld_methods` the methods lowering withheld
    /// at an instance nothing that runs reaches them at.
    pub fn withholding(mut self, withheld_methods: HashSet<Symbol>) -> Self {
        self.withheld_methods = withheld_methods;
        self
    }

    /// The same facts, with `tuple_orders` the orders lowering synthesized
    /// for the tuples a list or array sorts.
    pub fn sorting_tuples_through(mut self, tuple_orders: HashSet<Symbol>) -> Self {
        self.tuple_orders = tuple_orders;
        self
    }

    /// The same facts, with the environment of every closure one of `bodies`
    /// is the body of.
    pub fn with_closure_envs<'b>(
        mut self,
        bodies: impl IntoIterator<Item = &'b Body>,
    ) -> Result<Self, DropInstantiationRefusal> {
        let reach = drop_reach::HeldReach::new(&self.definitions);
        self.closure_envs = closure_env::closure_envs(bodies, &reach)?;
        Ok(self)
    }

    /// The environment of the closure `closure`: where each capture lives and
    /// what its drop thunk releases. `None` for a closure whose body was not
    /// among the bodies the facts were settled over.
    pub fn closure_env(&self, closure: &Symbol) -> Option<&ClosureEnv> {
        self.closure_envs.get(closure)
    }

    /// The environment `body` opens: that of the closure it records it is the
    /// body of. `None` for a body that is no closure.
    pub fn closure_of_body(&self, body: &Body) -> Option<&ClosureEnv> {
        self.closure_env(body.captures.closure.as_ref()?)
    }

    /// Every closure environment, with the closure it belongs to.
    pub fn closure_envs(&self) -> impl Iterator<Item = (&Symbol, &ClosureEnv)> {
        self.closure_envs.iter()
    }

    /// The definition of every named type, keyed by name.
    pub fn definitions(&self) -> &HashMap<String, TypeDefinition> {
        &self.definitions
    }

    /// What a type written where no parameter is open is laid out against.
    pub fn layout_scope(&self) -> LayoutScope<'_> {
        LayoutScope::closed(&self.definitions, self.aggregates)
    }

    /// The concrete type-argument tuples each generic class's method bodies
    /// were lowered at, keyed by class name.
    pub fn generic_class_instantiations(&self) -> &HashMap<String, Vec<Vec<Type>>> {
        &self.generic_class_instantiations
    }

    /// The type-argument tuples a drop thunk is emitted for, for the generic
    /// type `name`: every instantiation a compiled body holds a value of, and
    /// every one a field or payload of those stores. Empty for a type no value
    /// is released at.
    pub fn drop_instantiations_of(&self, name: &str) -> &[Vec<Type>] {
        self.drop_instantiations
            .get(name)
            .map_or(&[], Vec::as_slice)
    }

    /// Whether a drop thunk is emitted for `name` at `args`, compared by the
    /// symbol both sides name it through.
    pub fn is_drop_instantiation(&self, name: &str, args: &[Type]) -> bool {
        let wanted = Symbol::type_thunk(ThunkKind::Drop, name, args);
        self.drop_instantiations_of(name)
            .iter()
            .any(|tuple| Symbol::type_thunk(ThunkKind::Drop, name, tuple) == wanted)
    }

    /// The plan of the drop thunk of `name` at `args`, or of its shared thunk
    /// for `None`; `None` when the program emits no such thunk.
    pub fn drop_plan(&self, name: &str, args: Option<&[Type]>) -> Option<&DropPlan> {
        let symbol = Symbol::type_thunk(ThunkKind::Drop, name, args.unwrap_or_default());
        self.drop_plans.get(&symbol)
    }

    /// The counted members to release of a `name` value at `args` in place,
    /// in code leaving the parameters `open` unbound — a value no thunk is
    /// emitted for at these arguments.
    pub fn dropped_members_in(
        &self,
        name: &str,
        args: Option<&[Type]>,
        open: &HashSet<String>,
    ) -> DroppedMembers {
        drop_plan::dropped_members_in(self.layout_scope().opening(open), name, args)
    }

    /// The type parameters the drop thunk of `name` at `args` reads its
    /// fields at; see [`DropPlan`].
    pub fn thunk_open_parameters(&self, name: &str, args: Option<&[Type]>) -> HashSet<String> {
        drop_plan::thunk_open_parameters(&self.definitions, name, args)
    }

    /// Which drop thunk releases a `name` value carrying `type_args`, in code
    /// leaving the parameters `open` unbound and whose substitution bound
    /// `bound`; see [`DropThunk`].
    pub fn drop_thunk(
        &self,
        name: &str,
        type_args: Option<&[TypeArgument]>,
        open: &HashSet<String>,
        bound: &HashSet<String>,
    ) -> Result<DropThunk, DropThunkRefusal> {
        drop_thunk::drop_thunk(self, name, type_args, open, bound)
    }

    /// How a value whose static type is `name` is released.
    pub fn release(&self, name: &str) -> Release {
        Release::of(name, &self.definitions)
    }

    /// The name of every type parameter `ty` leaves open, anywhere inside it.
    pub fn open_parameter_names(&self, ty: &Type) -> Vec<String> {
        crate::mir::instantiation::shape::open_parameter_names(ty, &self.definitions)
    }

    /// The filled slots of every vtable a reached body builds. A vtable no fill
    /// names is defined with every slot null.
    pub fn vtable_fills(&self) -> &VtableFills {
        &self.vtable_fills
    }

    /// Whether the shared thunk asking `method` of elements of the class
    /// `name` is emitted: one of a class declaring no parameters always is;
    /// one of a generic class calls the shared body, compiled only where a
    /// value is held at arguments that reach it
    /// ([`SharedDropReach::runs_shared_body`]), so it is emitted only there.
    pub fn has_shared_element_thunk(&self, name: &str, method: &str) -> bool {
        let is_generic_class = matches!(
            self.definitions.get(name),
            Some(TypeDefinition::Class(def)) if def.generics.is_some()
        );
        !is_generic_class || self.shared_reach.runs_shared_body(name, method)
    }

    /// Whether lowering withheld the method body `symbol` names: it compiled
    /// no body for it, so nothing may call or register it.
    pub fn is_withheld(&self, symbol: &Symbol) -> bool {
        self.withheld_methods.contains(symbol)
    }

    /// The type each field of the struct or class `name` is stored at in an
    /// instance carrying `args`, in layout order; `None` when `name` names no
    /// struct or class. Every read of a field type at an instantiation asks
    /// here, so layout, drop and projection agree on what a field holds.
    pub fn field_types(&self, name: &str, args: Option<&[TypeArgument]>) -> Option<Vec<Type>> {
        crate::mir::instantiation::field_types(&self.definitions, name, args)
    }

    /// Whether releasing a `name` value runs a `fn drop(self)` hook, declared
    /// on the type itself, inherited from a base class or supplied by a trait.
    pub fn has_drop_hook(&self, name: &str) -> bool {
        crate::type_checker::utils::has_drop_hook(name, &self.definitions)
    }

    /// The symbol of the drop hook releasing a `name` value runs, or `None`
    /// when the type has none.
    pub fn drop_hook_symbol(&self, name: &str) -> Option<Symbol> {
        crate::mir::lowering::dispatch_symbols::drop_hook_symbol(name, &self.definitions)
    }

    /// The symbol of the `clone` a copy of a `name` element calls.
    pub fn clone_symbol(&self, name: &str) -> Symbol {
        crate::mir::lowering::dispatch_symbols::clone_method_symbol(name, &self.definitions)
    }

    /// Whether the class `name`, or a class it extends, implements
    /// `trait_name`, directly or through a trait that extends it.
    pub fn implements(&self, name: &str, trait_name: &str) -> bool {
        crate::type_checker::context::class_implements_trait(name, trait_name, &self.definitions)
    }

    /// The method `method_name` a call on a `name` receiver reaches along its
    /// class chain or trait hierarchy, as static dispatch resolves it.
    pub fn inherited_method(&self, name: &str, method_name: &str) -> Option<MethodInfo> {
        crate::mir::lowering::method_dispatch::resolve_inherited_method(
            &self.definitions,
            name,
            method_name,
        )
        .map(|(_, method)| method)
    }

    /// The body a `name` receiver runs for `method_name`, in the order
    /// `resolve_method_source` states, paired with the type that writes it:
    /// the class in `name`'s chain declaring it, or the trait supplying it as
    /// a default. None when the method has no body to run.
    pub fn method_body(&self, name: &str, method_name: &str) -> Option<(&str, &MethodInfo)> {
        use crate::type_checker::context::MethodSource;
        match crate::type_checker::context::resolve_method_source(
            &self.definitions,
            name,
            method_name,
        )? {
            MethodSource::Declared { class, info } => Some((class, info)),
            MethodSource::Default(default) => Some((default.trait_name, default.info)),
            MethodSource::AbstractOnly { .. } => None,
        }
    }

    /// The symbol of the body a call to `method_name` on a `name` element
    /// reaches: the body compiled for the instantiation `args` where one is,
    /// else the shared one static dispatch names.
    pub fn element_method_symbol(
        &self,
        name: &str,
        method_name: &str,
        args: Option<&[Type]>,
    ) -> Symbol {
        args.and_then(|args| {
            crate::mir::lowering::method_dispatch::instantiated_callee(
                self.layout_scope(),
                name,
                args,
                method_name,
            )
        })
        .map(|callee| callee.symbol)
        .unwrap_or_else(|| {
            crate::mir::lowering::dispatch_symbols::method_symbol(
                &self.definitions,
                name,
                method_name,
            )
        })
    }
}

/// Which shared drop thunks and hooks a value of the program runs: what
/// `bodies` hold and the drop thunk of every instantiation in `registry`
/// releases.
fn shared_drop_reach(
    scope: LayoutScope<'_>,
    registry: &HashMap<String, Vec<Vec<Type>>>,
    bodies: &[&Body],
) -> SharedDropReach {
    let definitions = scope.definitions;
    let mut reach = SharedDropReach::new(definitions, scope.aggregates);
    for (name, tuples) in registry {
        for args in tuples {
            reach.record_instantiation(definitions, name, args);
        }
    }
    for body in bodies {
        reach.record_body(definitions, body);
    }
    reach
}

/// The plan of every drop thunk the program emits: the shared thunk of every
/// struct, class and enum, and the thunk of every instantiation in the drop
/// set. `shared_reach` says which shared thunks a value runs.
fn drop_plans(
    scope: LayoutScope<'_>,
    drop_instantiations: &HashMap<String, Vec<Vec<Type>>>,
    shared_reach: &SharedDropReach,
) -> HashMap<Symbol, DropPlan> {
    let definitions = scope.definitions;
    let shared = (definitions.iter())
        .filter(|(_, definition)| {
            matches!(
                definition,
                TypeDefinition::Struct(_) | TypeDefinition::Class(_) | TypeDefinition::Enum(_)
            )
        })
        .map(|(name, _)| (name.as_str(), None));
    let instantiated = (drop_instantiations.iter())
        .flat_map(|(name, tuples)| tuples.iter().map(move |args| (name.as_str(), Some(args))));
    let reach = drop_reach::HeldReach::new(definitions);
    shared
        .chain(instantiated)
        .map(|(name, args)| {
            let args = args.map(Vec::as_slice);
            let symbol = Symbol::type_thunk(ThunkKind::Drop, name, args.unwrap_or_default());
            (
                symbol,
                drop_plan::drop_plan(scope, (&reach, shared_reach), name, args),
            )
        })
        .collect()
}

/// What releasing a `name` value at `args` does, read from the program's
/// types alone, as the type's drop thunk does it: the `fn drop(self)` hook it runs
/// first, if the type has one, and the counted members it releases after.
/// The bound a thunk keeps on nested releases is not part of the answer.
pub fn release_steps(
    scope: LayoutScope<'_>,
    name: &str,
    args: Option<&[Type]>,
) -> (Option<Symbol>, DroppedMembers) {
    let open = drop_plan::thunk_open_parameters(scope.definitions, name, args);
    let hook =
        crate::mir::lowering::dispatch_symbols::instantiated_drop_hook_symbol(name, args, scope);
    (
        hook,
        drop_plan::dropped_members_in(scope.opening(&open), name, args),
    )
}
