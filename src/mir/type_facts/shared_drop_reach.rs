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
//! So reading what the compiled bodies hold, closed over what the thunks they
//! reach release, finds every type whose shared thunk can run. A type held at
//! no such arguments anywhere never has its shared thunk run: a class, whose
//! constructor is always given its type arguments, is held so only in a body
//! that itself reads parameters open.
//!
//! The shared drop hook of a generic class reads the class's parameters open
//! as well, and so does every body it calls, whose copies disagree with what
//! each instance keeps. It runs from the shared thunk, or from the thunk of an
//! instantiation that names no hook of its own, so it is compiled only where
//! one of those runs ([`SharedDropReach::runs_shared_hook`]).

use super::drop_instantiations::{declared_member_types, held_types, stored_member_types};
use crate::ast::type_arguments::{type_argument, TypeArgument};
use crate::ast::types::{Type, TypeKind};
use crate::mir::instantiation::instantiation_argument;
use crate::mir::instantiation::shape::{
    constructor_parts, instance_type_depth, is_partially_bound_instantiation,
    with_unbound_arguments_normalized, MAX_INSTANCE_TYPE_DEPTH,
};
use crate::mir::lowering::dispatch_symbols::{drop_hook_symbol, instantiated_drop_hook_symbol};
use crate::mir::symbol::token::MAX_TOKEN_DEPTH;
use crate::mir::symbol::{Symbol, ThunkKind};
use crate::mir::Body;
use crate::type_checker::context::TypeDefinition;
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
/// bodies in rounds records each round's bodies as they come.
#[derive(Debug, Default)]
pub struct SharedDropReach {
    /// The generic types a value is released through the shared thunk of.
    shared: HashSet<String>,
    /// The generic types whose shared hook the thunk of an instantiation
    /// runs, its arguments naming no hook of the instance's own.
    hooked_instances: HashSet<String>,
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
    pub fn new(definitions: &HashMap<String, TypeDefinition>) -> Self {
        let mut reach = Self::default();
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
    /// released at the arguments it is held at.
    pub fn record_body(&mut self, definitions: &HashMap<String, TypeDefinition>, body: &Body) {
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
        let args = with_unbound_arguments_normalized(definitions, name, args);
        if is_partially_bound_instantiation(definitions, name, &args) {
            self.follow(definitions, name, args);
        }
        self.close(definitions);
    }

    /// Whether a value is released through the shared drop thunk of the
    /// generic type `name`.
    pub fn runs_shared_thunk(&self, name: &str) -> bool {
        self.shared.contains(name)
    }

    /// Whether the shared drop hook of the generic type `name` runs: from its
    /// shared thunk, or from the thunk of an instantiation naming no hook of
    /// its own.
    pub fn runs_shared_hook(&self, name: &str) -> bool {
        self.runs_shared_thunk(name) || self.hooked_instances.contains(name)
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
            None if held == Held::Released => self.reach_shared(definitions, name),
            None => {}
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
        let shared_hook = drop_hook_symbol(name, definitions);
        if shared_hook.is_some()
            && instantiated_drop_hook_symbol(name, Some(&args), definitions) == shared_hook
        {
            self.hooked_instances.insert(name.to_string());
        }
        self.pending.push((name.to_string(), args));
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
