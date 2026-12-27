// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The function symbols a class's dispatch resolves to where no MIR call spells
//! them: the slots of its vtable, the drop hook releasing it runs, the `clone`
//! a container copies it through and the methods a container asks of its
//! elements. Codegen emits those references and the pipeline compiles every
//! body they name, so both read them from here.
//!
//! A vtable belongs to one instantiation of a class: the one a constructor
//! builds the instance at, which [`VtableInstance`] names. Its slots name what
//! a static call on that instantiation names, so a call through a trait
//! receiver reaches the body compiled at the instance's own type arguments.
//!
//! Which body a class runs for a method — its chain's or a trait default's —
//! is [`resolve_method_source`]'s to say, in the type checker's layer: static
//! dispatch, vtable slots, the drop hook and the per-class copies the pipeline
//! lowers all map its answer to a symbol here. A container's equality thunk
//! does not yet: it asks only the class chain for `equals`, so an `equals` a
//! class inherits from a trait default is not what a set or map matches by.

use super::method_dispatch::{instantiated_callee, resolve_inherited_method};
use crate::ast::statement::DROP_HOOK_NAME;
use crate::ast::types::{Type, CLONE_METHOD_NAME};
use crate::mir::symbol::Symbol;
use crate::type_checker::context::{
    class_ancestry, resolve_method_source, MethodSource, TraitDefault, TypeDefinition,
};
use crate::type_checker::thunk_methods::{thunk_body, ThunkQuestion};
use crate::type_checker::utils::has_drop_hook;
pub use crate::type_checker::vtable_selectors::collect_vtable_methods;
use crate::type_checker::vtable_selectors::{class_fills, trait_hierarchy, DispatchTable};
use crate::type_checker::TypeChecker;
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};

pub(crate) use crate::mir::dispatch::constructed_class;
pub use crate::mir::dispatch::{
    constructed_vtable_symbols, VtableInstance, VtableLayout, ELEMENT_METHOD_NAMES,
};

/// The substitution the copy of `method_name` compiled under `class_name` for
/// one instantiation reads its body through, given the class's own parameters
/// at that instantiation.
///
/// A method the class declares reads `class_substitution` as it is. A body it
/// inherits — a trait default, or one an abstract ancestor declares — is
/// written in the parameters of the type declaring it, so it reads those laid
/// over `class_substitution` at what the chain pins them to, as
/// [`TypeChecker::inherited_body_substitution`] states.
pub fn instantiation_substitution<'s>(
    type_checker: &TypeChecker,
    class_name: &str,
    method_name: &str,
    class_substitution: &'s HashMap<String, Type>,
) -> Cow<'s, HashMap<String, Type>> {
    let type_defs = type_checker.type_definitions();
    let declaring = match resolve_method_source(type_defs, class_name, method_name) {
        Some(MethodSource::Declared { class, .. }) => class,
        Some(MethodSource::Default(default)) => default.trait_name,
        Some(MethodSource::AbstractOnly { .. }) | None => class_name,
    };
    if declaring == class_name {
        return Cow::Borrowed(class_substitution);
    }
    Cow::Owned(type_checker.inherited_body_substitution(class_name, declaring, class_substitution))
}

/// The class whose `implements` list supplies the default a `class_name`
/// receiver runs for `method_name`, with the trait declaring it, or `None`
/// when a class in the chain gives the method its body or nothing does.
fn inherited_default<'td>(
    type_defs: &'td HashMap<String, TypeDefinition>,
    class_name: &str,
    method_name: &str,
) -> Option<TraitDefault<'td>> {
    match resolve_method_source(type_defs, class_name, method_name)? {
        MethodSource::Default(default) => Some(default),
        MethodSource::Declared { .. } | MethodSource::AbstractOnly { .. } => None,
    }
}

/// Every method whose shared body can be compiled under `class_name`'s own
/// name: the ones it or an ancestor declares — an abstract ancestor's are
/// re-lowered per concrete class — and the trait defaults it inherits.
pub fn methods_compiled_under<'td>(
    type_defs: &'td HashMap<String, TypeDefinition>,
    class_name: &str,
) -> impl Iterator<Item = &'td str> {
    let declared = class_ancestry(class_name, type_defs)
        .flat_map(|(_, class)| class.methods.keys().map(String::as_str));
    let defaulted = inherited_trait_defaults(type_defs, class_name)
        .into_iter()
        .map(|(method, _)| method);
    declared.chain(defaulted)
}

/// Every method a trait anywhere in `class_name`'s chain gives a default body
/// that no class in the chain gives a body, each paired with the trait
/// [`resolve_method_source`] chooses, sorted by method name.
pub fn inherited_trait_defaults<'td>(
    type_defs: &'td HashMap<String, TypeDefinition>,
    class_name: &str,
) -> Vec<(&'td str, &'td str)> {
    let traits = class_ancestry(class_name, type_defs).flat_map(|(_, class)| class.traits.iter());
    defaulted_method_names(type_defs, traits)
        .into_iter()
        .filter_map(|method| {
            inherited_default(type_defs, class_name, method)
                .map(|default| (method, default.trait_name))
        })
        .collect()
}

/// Every default [`inherited_trait_defaults`] lists for `class_name` that the
/// class's own trait clauses supply rather than a base's, or that is
/// generated over the class's own fields, sorted by method name. These are
/// the defaults compiled under the class's own name per instantiation; one a
/// class in the chain gives a body is not among them.
pub fn own_trait_defaults<'td>(
    type_defs: &'td HashMap<String, TypeDefinition>,
    class_name: &str,
) -> Vec<(&'td str, &'td str)> {
    let Some(TypeDefinition::Class(_)) = type_defs.get(class_name) else {
        return Vec::new();
    };
    let traits = class_ancestry(class_name, type_defs).flat_map(|(_, class)| class.traits.iter());
    defaulted_method_names(type_defs, traits)
        .into_iter()
        .filter_map(|method| {
            inherited_default(type_defs, class_name, method)
                .filter(|default| default.owner(class_name) == class_name)
                .map(|default| (method, default.trait_name))
        })
        .collect()
}

/// The names of every default body `traits` and their parent traits declare.
fn defaulted_method_names<'td>(
    type_defs: &'td HashMap<String, TypeDefinition>,
    traits: impl Iterator<Item = &'td String>,
) -> BTreeSet<&'td str> {
    trait_hierarchy(type_defs, traits.map(String::as_str))
        .flat_map(|(_, trait_def)| trait_def.methods.iter())
        .filter(|(_, method)| !method.is_abstract)
        .map(|(name, _)| name.as_str())
        .collect()
}

/// The slots of an instance's vtable. They name what a static call on the
/// instantiation names, which only method dispatch can resolve, so they are
/// answered here rather than where [`VtableInstance`] is defined.
impl VtableInstance {
    /// Every method this vtable has a slot for, with the symbol the slot names
    /// when it is filled, in the order [`collect_vtable_methods`] lists them.
    pub fn slot_targets<'td>(
        &self,
        type_defs: &'td HashMap<String, TypeDefinition>,
    ) -> Vec<(&'td str, Option<Symbol>)> {
        collect_vtable_methods(self.class(), type_defs)
            .into_iter()
            .map(|method| (method, self.slot_target(method, type_defs)))
            .collect()
    }

    /// Every method this vtable stands for ([`class_fills`]), with the
    /// symbol its slots name when they are filled and the number of every
    /// slot of `layout` it fills with that body: one per hierarchy the class
    /// reaches the method through.
    pub fn filled_slots<'td>(
        &self,
        layout: &VtableLayout,
        type_checker: &'td TypeChecker,
    ) -> Vec<(&'td str, Option<Symbol>, Vec<usize>)> {
        let type_defs = type_checker.type_definitions();
        let is_overridden = |method: &str| type_checker.dispatch_table.is_overridden(method);
        (class_fills(self.class(), type_defs, &is_overridden).into_iter())
            .map(|(method, roots)| {
                let slots = (roots.into_iter())
                    .filter_map(|root| layout.slot(root, method))
                    .collect();
                (method, self.slot_target(method, type_defs), slots)
            })
            .collect()
    }

    /// The symbol this vtable's slot for `method_name` names: the body a
    /// static call on the instantiation names where one is compiled per
    /// instantiation, else what [`resolve_vtable_method`] resolves for the
    /// class. `None` when nothing in the chain gives the method a body.
    fn slot_target(
        &self,
        method_name: &str,
        type_defs: &HashMap<String, TypeDefinition>,
    ) -> Option<Symbol> {
        instantiated_callee(type_defs, self.class(), self.args(), method_name)
            .map(|callee| callee.symbol)
            .or_else(|| resolve_vtable_method(self.class(), method_name, type_defs))
    }
}

/// The slot of `layout` a call to `method_name` through a `receiver` — a
/// trait, an abstract class, or a class a subclass overrides the method
/// below — reads, with the root of the hierarchy numbering it, or `None`
/// when the receiver dispatches no such method and the call is static. Which
/// hierarchy's slot that is, the type checker decides once for the program
/// ([`DispatchTable::dispatched_root`]): the one lookup both a call's slot
/// number and its convention are read from.
pub fn vtable_slot_index<'c>(
    layout: &VtableLayout,
    dispatch: &'c DispatchTable,
    receiver: &str,
    method_name: &str,
) -> Option<(usize, &'c str)> {
    let root = dispatch.dispatched_root(receiver, method_name)?;
    Some((layout.slot(root, method_name)?, root))
}

/// The symbol the slot for `method_name` names in `class_name`'s vtable where
/// no per-instantiation body applies: the nearest class in its chain that
/// gives the method a body, else the trait default [`resolve_method_source`]
/// chooses.
///
/// A default a class without type parameters of its own inherits resolves to
/// the class's own copy, `"{class_name}_{method_name}"`: the pipeline lowers
/// one for every concrete class whose chain gives the method no body — an
/// abstract declaration included — typed at what its clauses pin the trait's
/// parameters to, and a static call on the class names the same body. A
/// generic class reaches this only through its bare vtable; its own copy there
/// leaves its parameters open, so its slot names the trait's shared
/// `"{Trait}_{method_name}"`.
///
/// A generic class's bare slots are what an instance runs when its arguments
/// could not be spelled where it was built, as [`VtableInstance::of`] lists.
/// The shared body they name reads a type parameter as an unmanaged word, so a
/// default
/// that overwrites a managed `T` local double-frees it: a construction inside
/// a body shared by every instantiation of its enclosing declaration is not
/// specialized per instantiation, and neither is its instance's vtable.
// Note: Generic class instantiations inside generic bodies rely on monomorphized body
// compilation to ensure concrete type argument bindings for vtable methods and trait defaults.
pub fn resolve_vtable_method(
    class_name: &str,
    method_name: &str,
    type_defs: &HashMap<String, TypeDefinition>,
) -> Option<Symbol> {
    let owner = match resolve_method_source(type_defs, class_name, method_name)? {
        MethodSource::Declared { class, .. } => class,
        MethodSource::Default(default) if is_generic_class(type_defs, class_name) => {
            default.trait_name
        }
        MethodSource::Default(_) => class_name,
        MethodSource::AbstractOnly { .. } => return None,
    };
    Some(Symbol::method(owner, &[], method_name, &[]))
}

/// Whether `class_name` registers a class declaring type parameters.
fn is_generic_class(type_defs: &HashMap<String, TypeDefinition>, class_name: &str) -> bool {
    matches!(
        type_defs.get(class_name),
        Some(TypeDefinition::Class(class)) if class.generics.is_some()
    )
}

/// The symbol of the body a call to `method_name` on a `type_name` receiver
/// names, resolved as static dispatch resolves it, or `None` when nothing in
/// the type's chain declares the method.
pub fn inherited_method_symbol(
    type_defs: &HashMap<String, TypeDefinition>,
    type_name: &str,
    method_name: &str,
) -> Option<Symbol> {
    resolve_inherited_method(type_defs, type_name, method_name)
        .map(|(owner, _)| Symbol::method(&owner, &[], method_name, &[]))
}

/// The symbol a call to `method_name` on a `type_name` receiver names:
/// [`inherited_method_symbol`] where the chain declares the method, else the
/// type's own `"{type_name}_{method_name}"`.
pub fn method_symbol(
    type_defs: &HashMap<String, TypeDefinition>,
    type_name: &str,
    method_name: &str,
) -> Symbol {
    inherited_method_symbol(type_defs, type_name, method_name)
        .unwrap_or_else(|| Symbol::method(type_name, &[], method_name, &[]))
}

/// The symbol of the drop hook releasing a `type_name` value runs, or `None`
/// when the type has none. A class reaches the hook its chain declares or
/// inherits from a trait; a struct names its own.
pub fn drop_hook_symbol(
    type_name: &str,
    type_defs: &HashMap<String, TypeDefinition>,
) -> Option<Symbol> {
    if !has_drop_hook(type_name, type_defs) {
        return None;
    }
    Some(method_symbol(type_defs, type_name, DROP_HOOK_NAME))
}

/// The symbol of the drop hook releasing a `type_name` value at `args` runs:
/// the hook compiled for that instantiation where one is, the way
/// [`crate::mir::type_facts::TypeFacts::element_method_symbol`] names an
/// element's method, else [`drop_hook_symbol`]. A generic type's shared hook
/// reads its parameters open, so it is not the instantiation's hook.
pub fn instantiated_drop_hook_symbol(
    type_name: &str,
    args: Option<&[Type]>,
    type_defs: &HashMap<String, TypeDefinition>,
) -> Option<Symbol> {
    let shared = drop_hook_symbol(type_name, type_defs)?;
    let instantiated = args
        .and_then(|args| instantiated_callee(type_defs, type_name, args, DROP_HOOK_NAME))
        .map(|callee| callee.symbol);
    Some(instantiated.unwrap_or(shared))
}

/// The symbol of the `clone` a copy of a `type_name` element calls.
pub fn clone_method_symbol(type_name: &str, type_defs: &HashMap<String, TypeDefinition>) -> Symbol {
    method_symbol(type_defs, type_name, CLONE_METHOD_NAME)
}

/// Whether the thunk of `type_name` at `args` runs the shared body of
/// `method_name`, the one reading the type's parameters open: no body of the
/// method is compiled for that instantiation ([`instantiated_callee`]), so the
/// thunk calls the one static dispatch names. The one judge of which
/// instance's drop thunk runs the shared drop hook and which instance's
/// element thunk calls a shared element method.
pub fn instance_runs_shared_body(
    type_defs: &HashMap<String, TypeDefinition>,
    type_name: &str,
    args: &[Type],
    method_name: &str,
) -> bool {
    let shared = method_symbol(type_defs, type_name, method_name);
    instantiated_callee(type_defs, type_name, args, method_name)
        .is_none_or(|callee| callee.symbol == shared)
}

/// Every function symbol codegen names without a MIR call carrying it: the
/// drop hook of every class and every enum, which the type's shared drop
/// thunk runs where its arguments are still open (an instantiation's own
/// thunk runs the hook compiled for it), and, for every class, the body each
/// runtime thunk calls
/// to copy, order, match or hash its elements, which the type checker
/// answers ([`thunk_body`]) for the thunks and the ownership verdict alike.
/// A vtable slot is named only where a reached body constructs an instance
/// and a reached virtual call reads it, so
/// [`super::vtable_demand::VtableDemand`] reads those off the lowered bodies.
/// Of these, a generic class's shared bodies are compiled only where they
/// run ([`open_synthesized_bodies`]).
pub fn synthesized_references(type_defs: &HashMap<String, TypeDefinition>) -> HashSet<Symbol> {
    (type_defs.iter())
        .flat_map(|(type_name, definition)| synthesized_bodies(type_name, definition, type_defs))
        .map(|body| body.symbol)
        .collect()
}

/// A body codegen names outside any MIR call for values of `class`: the drop
/// hook releasing one runs, or the method a runtime thunk asks of one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SynthesizedBody {
    pub class: String,
    /// The method the body is: [`DROP_HOOK_NAME`] or a
    /// [`ThunkQuestion::method_name`].
    pub method: &'static str,
    pub symbol: Symbol,
}

/// The bodies codegen names outside any MIR call for values of the type
/// `type_name`: its drop hook, and, for a class, the body each runtime thunk
/// asks of its elements ([`thunk_body`]).
fn synthesized_bodies(
    type_name: &str,
    definition: &TypeDefinition,
    type_defs: &HashMap<String, TypeDefinition>,
) -> Vec<SynthesizedBody> {
    let thunk_methods: &[ThunkQuestion] = match definition {
        TypeDefinition::Class(_) => &ThunkQuestion::ALL,
        TypeDefinition::Enum(_) => &[],
        TypeDefinition::Struct(_)
        | TypeDefinition::Trait(_)
        | TypeDefinition::Alias(_)
        | TypeDefinition::Generic(_) => return Vec::new(),
    };
    let hook = drop_hook_symbol(type_name, type_defs).map(|symbol| (DROP_HOOK_NAME, symbol));
    let thunk_bodies = (thunk_methods.iter())
        .filter(|&&question| thunk_body(type_name, question, type_defs).is_some())
        .map(|question| {
            let method = question.method_name();
            (method, method_symbol(type_defs, type_name, method))
        });
    (hook.into_iter().chain(thunk_bodies))
        .map(|(method, symbol)| SynthesizedBody {
            class: type_name.to_string(),
            method,
            symbol,
        })
        .collect()
}

/// The bodies a generic class's shared thunks run: its shared drop hook and
/// the shared bodies its element thunks call, each reading the class's
/// parameters open, as does every body it calls. Each instance runs the
/// bodies compiled for it, so one of these runs only where a value is held at
/// arguments naming no instance, or at an instance compiling no body of that
/// method ([`crate::mir::type_facts::SharedDropReach`]), and is compiled only
/// there. A body a type declaring no parameters names as well is not among
/// them.
pub fn open_synthesized_bodies(
    type_defs: &HashMap<String, TypeDefinition>,
) -> Vec<SynthesizedBody> {
    let is_generic_class = |definition: &TypeDefinition| match definition {
        TypeDefinition::Class(class_def) => class_def.generics.is_some(),
        TypeDefinition::Struct(_)
        | TypeDefinition::Enum(_)
        | TypeDefinition::Trait(_)
        | TypeDefinition::Alias(_)
        | TypeDefinition::Generic(_) => false,
    };
    let bodies_where = |is_open: bool| {
        (type_defs.iter())
            .filter(move |(_, definition)| is_generic_class(definition) == is_open)
            .flat_map(|(type_name, definition)| {
                synthesized_bodies(type_name, definition, type_defs)
            })
    };
    let closed: HashSet<Symbol> = bodies_where(false).map(|body| body.symbol).collect();
    bodies_where(true)
        .filter(|body| !closed.contains(&body.symbol))
        .collect()
}

/// The shared drop hook of each generic class, with the class: of
/// [`open_synthesized_bodies`], the drop hooks.
pub fn open_drop_hooks(type_defs: &HashMap<String, TypeDefinition>) -> Vec<(String, Symbol)> {
    (open_synthesized_bodies(type_defs).into_iter())
        .filter(|body| body.method == DROP_HOOK_NAME)
        .map(|body| (body.class, body.symbol))
        .collect()
}
