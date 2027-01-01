// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Which generic types a value of the program is released through the shared
//! drop thunk of, and so which shared drop hooks run.
//!
//! A value of a generic struct, class or enum is released through the drop
//! thunk of the instantiation it is held at ([`super::drop_thunk`]). Only a
//! value held at arguments that name no instantiation — none at all, a
//! parameter of the body holding it, or parameters inference left unbound
//! everywhere — goes through the type's shared thunk, which reads the type's
//! own parameters open. Codegen names that thunk at four kinds of site, and
//! each is a value some code holds:
//!
//! - a release in a compiled body, of a local, a field of one or a value it
//!   builds, held at such arguments;
//! - a collection's release helper, registered where a compiled body holds the
//!   collection, for an element held at such arguments;
//! - the drop slot of a vtable built at arguments with no spelling, which only
//!   a compiled body building the instance at them fills;
//! - a member another drop thunk releases at such arguments: the shared thunk
//!   of a type it reaches, which releases every member as declared, or the
//!   thunk of an instantiation storing a member at a parameter inference left
//!   unbound.
//!
//! An enum is held at nothing but open arguments (`Slot<'T>`) where a variant
//! naming none of them (`Slot.Empty`) gave the value its type, and no use of it
//! named one: the type checker types a value given a payload at the arguments
//! that payload names. So such a value holds a variant built at open arguments,
//! and its shared thunk releases the payloads of those a compiled body builds,
//! and no other.
//!
//! So reading what the compiled bodies hold and build, closed over what the
//! thunks they reach release, finds every type whose shared thunk can run and
//! every member it releases there. A type held at no such arguments anywhere
//! never has its shared thunk run: a class, whose constructor is always given
//! its type arguments, is held so only in a body that itself reads parameters
//! open.
//!
//! The shared drop hook of a generic class reads the class's parameters open
//! as well, and so does every body it calls, whose copies disagree with what
//! each instance keeps. It runs from the shared thunk, or from the thunk of an
//! instantiation that names no hook of its own, so it is compiled only where
//! one of those runs ([`SharedDropReach::runs_shared_hook`]).
//!
//! So do the shared bodies of its `clone`, `compare`, `equals` and `hash`,
//! which a container's thunks call. A container holding elements of the
//! class registers the thunk of their instantiation, which calls the body
//! compiled for it, where the arguments are monomorphizable and the registry
//! records them; elsewhere it registers the class's shared thunk, which calls
//! the shared body ([`super::TypeFacts::element_method_instantiation`]). An
//! element is a value some code holds, so the walk above meets it, and a
//! shared body runs only where a value is held at arguments naming no
//! registered instance, or at an instance compiling no body of that method
//! ([`SharedDropReach::runs_shared_body`]).

use super::drop_instantiations::{
    assignments, declared_member_types, held_types, stored_member_types,
};
use super::element_identity::element_instantiation_arguments;
use crate::ast::statement::DROP_HOOK_NAME;
use crate::ast::type_arguments::{argument_type, type_argument, TypeArgument};
use crate::ast::types::{is_open_argument, Type, TypeKind};
use crate::mir::instantiation::instantiation_argument;
use crate::mir::instantiation::shape::{
    constructor_parts, instance_type_depth, is_partially_bound_instantiation,
    with_unbound_arguments_normalized, MAX_INSTANCE_TYPE_DEPTH,
};
use crate::mir::lowering::dispatch_symbols::{drop_hook_symbol, instance_runs_shared_body};
use crate::mir::symbol::token::MAX_TOKEN_DEPTH;
use crate::mir::symbol::{Symbol, ThunkKind};
use crate::mir::{AggregateKind, Body, Rvalue};
use crate::type_checker::context::TypeDefinition;
use crate::type_checker::thunk_methods::ThunkQuestion;
use crate::type_checker::value_class::{CountedAggregates, LayoutScope};
use std::collections::{HashMap, HashSet};

/// Whether a member is released where it is met.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    /// Held by a compiled body, or stored by a thunk that runs: released at
    /// the arguments it is written with.
    Released,
    /// Declared by a generic type whose shared thunk has not been reached:
    /// only an instantiation it spells out gets a thunk.
    DeclaredOnly,
}

/// The generic types whose shared drop thunk, or shared drop hook, a value of
/// the program can run, gathered from the bodies and instantiations recorded
/// so far. Recording more only adds to the answer, so a caller lowering
/// bodies in rounds records each round's bodies as they come; the one
/// exception is a shared element method a value is held at an unrecorded
/// instance of, which recording that instance takes back. A caller asking
/// before the registry is complete compiles a shared body nothing may call,
/// never misses one that runs.
#[derive(Debug, Clone)]
pub struct SharedDropReach {
    /// How the program holds its counted aggregates.
    aggregates: CountedAggregates,
    /// The generic types a value that may hold any member is released
    /// through the shared thunk of.
    shared: HashSet<String>,
    /// The generic enums a value held at nothing but open arguments is
    /// released through the shared thunk of, which releases the payloads of
    /// the variants a recorded body builds so.
    held_unnamed: HashSet<String>,
    /// The variants of each generic enum a recorded body builds at nothing
    /// but open arguments.
    built_unnamed: HashMap<String, HashSet<String>>,
    /// The generic types whose shared hook the thunk of an instantiation
    /// runs, its arguments naming no hook of the instance's own.
    hooked_instances: HashSet<String>,
    /// The generic classes a value is held at, by the elements a container
    /// of it asks: those whose arguments no element thunk of their own can be
    /// registered at.
    held_open_classes: HashSet<String>,
    /// Each generic class held at arguments an element thunk of their own can
    /// be registered at, by the symbol naming the instantiation, with the
    /// methods whose shared body that thunk calls.
    held_instances: HashMap<String, HashMap<Symbol, Vec<&'static str>>>,
    /// Every instantiation the registry records, by the symbol naming it: an
    /// element thunk of its own is registered only at one of these.
    recorded: HashSet<Symbol>,
    /// Every instantiation whose stored members were followed, by the symbol
    /// of its drop thunk.
    followed: HashSet<Symbol>,
    /// Instantiations found whose stored members are still to be followed.
    pending: Vec<(String, Vec<Type>)>,
}

impl SharedDropReach {
    /// The reach of the program's `definitions` before any body is recorded:
    /// what the thunks of every type declaring no parameters release, and
    /// every instantiation a declared member spells out.
    pub fn new(
        definitions: &HashMap<String, TypeDefinition>,
        aggregates: CountedAggregates,
    ) -> Self {
        let mut reach = Self {
            aggregates,
            shared: HashSet::new(),
            held_unnamed: HashSet::new(),
            built_unnamed: HashMap::new(),
            hooked_instances: HashSet::new(),
            held_open_classes: HashSet::new(),
            held_instances: HashMap::new(),
            recorded: HashSet::new(),
            followed: HashSet::new(),
            pending: Vec::new(),
        };
        for (name, definition) in definitions {
            let held = match definition.generics() {
                Some(_) => Held::DeclaredOnly,
                None => Held::Released,
            };
            for ty in declared_member_types(definitions, name) {
                reach.walk(definitions, &ty, held, 0);
            }
        }
        reach.close(definitions);
        reach
    }

    /// Record `body`, a body the program compiles: every value it holds is
    /// released at the arguments it is held at, and every variant it builds at
    /// nothing but open arguments may be one such a value of its enum holds.
    pub fn record_body(&mut self, definitions: &HashMap<String, TypeDefinition>, body: &Body) {
        for (name, variant) in variants_built_unnamed(body) {
            self.record_built_variant(definitions, name, variant);
        }
        for ty in held_types(body) {
            self.walk(definitions, ty, Held::Released, 0);
        }
        self.close(definitions);
    }

    /// Record `name` at `args`, an instantiation the program emits a drop
    /// thunk for whether or not a body holds it.
    pub fn record_instantiation(
        &mut self,
        definitions: &HashMap<String, TypeDefinition>,
        name: &str,
        args: &[Type],
    ) {
        self.recorded
            .insert(Symbol::type_thunk(ThunkKind::Drop, name, args));
        let args = with_unbound_arguments_normalized(definitions, name, args);
        if is_partially_bound_instantiation(definitions, name, &args) {
            self.follow(definitions, name, args);
        }
        self.close(definitions);
    }

    /// Whether a value is released through the shared drop thunk of the
    /// generic type `name`.
    pub fn runs_shared_thunk(&self, name: &str) -> bool {
        self.shared.contains(name) || self.held_unnamed.contains(name)
    }

    /// Whether the shared drop hook of the generic type `name` runs: from its
    /// shared thunk, or from the thunk of an instantiation naming no hook of
    /// its own.
    pub fn runs_shared_hook(&self, name: &str) -> bool {
        self.runs_shared_thunk(name) || self.hooked_instances.contains(name)
    }

    /// Whether the shared body of `method` of the generic class `name` runs:
    /// the drop hook from a drop thunk ([`Self::runs_shared_hook`]), any other
    /// method from a container's element thunk
    /// ([`Self::runs_shared_element_method`]).
    pub fn runs_shared_body(&self, name: &str, method: &str) -> bool {
        if method == DROP_HOOK_NAME {
            return self.runs_shared_hook(name);
        }
        self.runs_shared_element_method(name, method)
    }

    /// Whether a container's thunk calls the shared body of `method` of the
    /// generic class `name`: a value is held at arguments no element thunk of
    /// their own is registered at, or at an instance compiling no body of
    /// `method`.
    fn runs_shared_element_method(&self, name: &str, method: &str) -> bool {
        let runs_at_instance = |(instance, shared): (&Symbol, &Vec<&str>)| {
            !self.recorded.contains(instance) || shared.contains(&method)
        };
        self.held_open_classes.contains(name)
            || (self.held_instances.get(name))
                .is_some_and(|instances| instances.iter().any(runs_at_instance))
    }

    /// Record every generic type `ty` spells, anywhere inside it, reading an
    /// alias as the type it stands for, as [`super::drop_instantiations`]
    /// walks a held type.
    fn walk(
        &mut self,
        definitions: &HashMap<String, TypeDefinition>,
        ty: &Type,
        held: Held,
        depth: usize,
    ) {
        if depth > MAX_TOKEN_DEPTH {
            return;
        }
        if held == Held::Released {
            self.hold_element(definitions, &ty.kind);
        }
        if let TypeKind::Custom(name, arg_exprs) = &ty.kind {
            match definitions.get(name) {
                Some(TypeDefinition::Alias(alias)) => {
                    self.walk(definitions, &alias.template, held, depth + 1);
                }
                Some(
                    definition @ (TypeDefinition::Struct(_)
                    | TypeDefinition::Class(_)
                    | TypeDefinition::Enum(_)),
                ) if definition.generics().is_some() => {
                    self.reach_instance(definitions, name, arg_exprs.as_deref(), held);
                }
                Some(
                    TypeDefinition::Struct(_)
                    | TypeDefinition::Class(_)
                    | TypeDefinition::Enum(_)
                    | TypeDefinition::Trait(_)
                    | TypeDefinition::Generic(_),
                )
                | None => {}
            }
        }
        for part in constructor_parts(ty).1 {
            self.walk(definitions, &part, held, depth + 1);
        }
    }

    /// Record the generic type `name` held at `arg_exprs`: an instantiation
    /// its own thunk releases, or, where it is released, a value the shared
    /// thunk releases.
    fn reach_instance(
        &mut self,
        definitions: &HashMap<String, TypeDefinition>,
        name: &str,
        arg_exprs: Option<&[TypeArgument]>,
        held: Held,
    ) {
        match instantiation(definitions, name, arg_exprs) {
            Some(args) => self.follow(definitions, name, args),
            None if held == Held::DeclaredOnly => {}
            None if names_no_argument(arg_exprs) && is_generic_enum(definitions, name) => {
                self.reach_shared_unnamed(definitions, name);
            }
            None => self.reach_shared(definitions, name),
        }
    }

    /// Mark the shared thunk of the enum `name` as run by a value held at
    /// nothing but open arguments, and walk the payloads it releases there:
    /// those of every variant a recorded body builds so.
    fn reach_shared_unnamed(&mut self, definitions: &HashMap<String, TypeDefinition>, name: &str) {
        if self.held_unnamed.contains(name) {
            return;
        }
        self.held_unnamed.insert(name.to_string());
        let built: Vec<String> = (self.built_unnamed.get(name).into_iter().flatten())
            .cloned()
            .collect();
        for variant in &built {
            self.release_variant(definitions, name, variant);
        }
    }

    /// Record that a body builds `variant` of the enum `name` at nothing but
    /// open arguments: a value of it held so may now hold it, so where one is,
    /// its payloads are released.
    fn record_built_variant(
        &mut self,
        definitions: &HashMap<String, TypeDefinition>,
        name: &str,
        variant: &str,
    ) {
        let is_known = (self.built_unnamed.get(name)).is_some_and(|built| built.contains(variant));
        if is_known || !is_generic_enum(definitions, name) {
            return;
        }
        (self.built_unnamed.entry(name.to_string()).or_default()).insert(variant.to_string());
        if self.held_unnamed.contains(name) {
            self.release_variant(definitions, name, variant);
        }
    }

    /// Walk the payloads of `variant` of the enum `name`, each at the type
    /// it is declared at, as the shared thunk releases them.
    fn release_variant(
        &mut self,
        definitions: &HashMap<String, TypeDefinition>,
        name: &str,
        variant: &str,
    ) {
        let Some(TypeDefinition::Enum(def)) = definitions.get(name) else {
            return;
        };
        for ty in def.variants.get(variant).into_iter().flatten() {
            self.walk(definitions, ty, Held::Released, 0);
        }
    }

    /// Mark the shared thunk of `name` as run, and walk what it releases: every
    /// member at the type it is declared at.
    fn reach_shared(&mut self, definitions: &HashMap<String, TypeDefinition>, name: &str) {
        if !self.shared.insert(name.to_string()) {
            return;
        }
        for ty in declared_member_types(definitions, name) {
            self.walk(definitions, &ty, Held::Released, 0);
        }
    }

    /// Queue `name` at `args` to have its stored members followed, once per
    /// drop thunk, and note whether its thunk runs the shared hook. An
    /// instantiation nested past the depth any instance may nest to is
    /// refused where the drop thunks are settled, so it is not followed.
    fn follow(
        &mut self,
        definitions: &HashMap<String, TypeDefinition>,
        name: &str,
        args: Vec<Type>,
    ) {
        if instance_type_depth(&args) > MAX_INSTANCE_TYPE_DEPTH {
            return;
        }
        if !self
            .followed
            .insert(Symbol::type_thunk(ThunkKind::Drop, name, &args))
        {
            return;
        }
        if drop_hook_symbol(name, definitions).is_some()
            && instance_runs_shared_body(
                LayoutScope::closed(definitions, self.aggregates),
                name,
                &args,
                DROP_HOOK_NAME,
            )
        {
            self.hooked_instances.insert(name.to_string());
        }
        self.pending.push((name.to_string(), args));
    }

    /// Record a value of `kind` as held, as the element a container of it
    /// asks: a generic class at its arguments, or a built-in collection, whose
    /// elements a container matches through the collection class's shared
    /// thunk.
    fn hold_element(&mut self, definitions: &HashMap<String, TypeDefinition>, kind: &TypeKind) {
        let (name, arg_exprs) = if let TypeKind::Custom(name, arg_exprs) = kind {
            (name.as_str(), arg_exprs.as_deref())
        } else if let Some(collection) = kind.as_builtin_collection() {
            (collection.name(), None)
        } else {
            return;
        };
        let is_generic_class = matches!(
            definitions.get(name),
            Some(TypeDefinition::Class(def)) if def.generics.is_some()
        );
        if !is_generic_class {
            return;
        }
        let Some(args) = element_instantiation_arguments(definitions, name, arg_exprs) else {
            if !self.held_open_classes.contains(name) {
                self.held_open_classes.insert(name.to_string());
            }
            return;
        };
        let instance = Symbol::type_thunk(ThunkKind::Drop, name, &args);
        let is_known = (self.held_instances.get(name))
            .is_some_and(|instances| instances.contains_key(&instance));
        if is_known {
            return;
        }
        let scope = LayoutScope::closed(definitions, self.aggregates);
        let shared = (ThunkQuestion::ALL.into_iter())
            .map(ThunkQuestion::method_name)
            .filter(|method| instance_runs_shared_body(scope, name, &args, method))
            .collect();
        (self.held_instances.entry(name.to_string()).or_default()).insert(instance, shared);
    }

    /// Walk the stored members of every queued instantiation, until a pass
    /// queues nothing new.
    fn close(&mut self, definitions: &HashMap<String, TypeDefinition>) {
        while let Some((name, args)) = self.pending.pop() {
            let arg_exprs: Vec<TypeArgument> = args.into_iter().map(type_argument).collect();
            for member in stored_member_types(definitions, &name, Some(&arg_exprs)) {
                self.walk(definitions, &member, Held::Released, 0);
            }
        }
    }
}

/// Whether `name` is a generic enum, whose value is built from one variant.
fn is_generic_enum(definitions: &HashMap<String, TypeDefinition>, name: &str) -> bool {
    matches!(definitions.get(name), Some(TypeDefinition::Enum(def)) if def.generics.is_some())
}

/// Whether `arg_exprs` are all arguments a value left open (`'T`), so that no
/// use of the value named one.
fn names_no_argument(arg_exprs: Option<&[TypeArgument]>) -> bool {
    let is_unnamed =
        |ty: &Type| matches!(&ty.kind, TypeKind::Generic(name, _) if is_open_argument(name));
    arg_exprs.is_some_and(|arguments| {
        (arguments.iter()).all(|argument| argument_type(argument).is_some_and(is_unnamed))
    })
}

/// Every enum variant `body` builds at nothing but open arguments, by the
/// enum's name and the variant's. A construction carries no arguments of its
/// own, so they are read off the local it is written to whole; one written
/// into a part of a local is taken for one.
fn variants_built_unnamed(body: &Body) -> impl Iterator<Item = (&str, &str)> {
    assignments(body).filter_map(|(place, rvalue)| {
        let Rvalue::Aggregate(AggregateKind::Enum(name, variant), _) = rvalue else {
            return None;
        };
        let held = (place.projection.is_empty())
            .then(|| body.local_decls.get(place.local.0))
            .flatten();
        let names_one = held.is_some_and(|decl| {
            matches!(&decl.ty.kind, TypeKind::Custom(held, arguments)
                if held.as_str() == &**name && !names_no_argument(arguments.as_deref()))
        });
        (!names_one).then_some((&**name, &**variant))
    })
}

/// `arg_exprs` as an instantiation of the generic type `name` that a drop
/// thunk of its own is emitted for, as [`super::drop_instantiations`] admits
/// one; `None` for arguments its shared thunk releases at.
fn instantiation(
    definitions: &HashMap<String, TypeDefinition>,
    name: &str,
    arg_exprs: Option<&[TypeArgument]>,
) -> Option<Vec<Type>> {
    let args: Vec<Type> = (arg_exprs?.iter())
        .map(instantiation_argument)
        .collect::<Option<_>>()?;
    let args = with_unbound_arguments_normalized(definitions, name, &args);
    is_partially_bound_instantiation(definitions, name, &args).then_some(args)
}
