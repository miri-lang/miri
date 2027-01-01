// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! What a collection registers with the runtime where it is built: the
//! element plan (`mir::type_facts::element_registration`) read for its
//! element types, each planned function handed to the runtime setter for it
//! as a callback that re-enters the interpreter (`callbacks.rs`), and each
//! kind word handed as it is.
//!
//! The registrations are made where compiled code makes them, in the order
//! it makes them: an empty map or set literal, an array literal, a list a
//! runtime entry point builds (`@allocates`), and a list built from an array
//! literal, whose runtime preset release reads every element as a list. A
//! collection the runtime copies takes its source's callbacks.

use super::machine::{At, Machine, Passed, Trap};
use super::scalar::Value;
use crate::ast::type_arguments::{argument_type, TypeArgument};
use crate::ast::types::{BuiltinCollectionKind, Type, TypeKind};
use crate::mir::place_type::PlaceTypes;
use crate::mir::type_facts::{
    element_shape, ElementCallback, ElementShape, RegisteringCode, TypeFacts,
};
use crate::mir::{Body, Operand, Place};
use crate::runtime_effects::RuntimeEffect;
use crate::runtime_fns::rt;

/// The runtime setters a list's or an array's callbacks are handed to.
struct SequenceSetters {
    drop: &'static str,
    clone: &'static str,
    order_kind: &'static str,
    compare: &'static str,
}

const LIST_SETTERS: SequenceSetters = SequenceSetters {
    drop: rt::LIST_SET_ELEM_DROP_FN,
    clone: rt::LIST_SET_ELEM_CLONE_FN,
    order_kind: rt::LIST_SET_ELEM_ORDER_KIND,
    compare: rt::LIST_SET_ELEM_COMPARE_FN,
};

const ARRAY_SETTERS: SequenceSetters = SequenceSetters {
    drop: rt::ARRAY_SET_ELEM_DROP_FN,
    clone: rt::ARRAY_SET_ELEM_CLONE_FN,
    order_kind: rt::ARRAY_SET_ELEM_ORDER_KIND,
    compare: rt::ARRAY_SET_ELEM_COMPARE_FN,
};

/// The runtime setters through which a set learns how to match, release and
/// copy its elements, or a map its keys.
struct KeyedSetters {
    equals: &'static str,
    hash: &'static str,
    kind: &'static str,
    drop: &'static str,
    clone: &'static str,
}

const SET_SETTERS: KeyedSetters = KeyedSetters {
    equals: rt::SET_SET_ELEM_EQUALS_FN,
    hash: rt::SET_SET_ELEM_HASH_FN,
    kind: rt::SET_SET_ELEM_KIND,
    drop: rt::SET_SET_ELEM_DROP_FN,
    clone: rt::SET_SET_ELEM_CLONE_FN,
};

const MAP_KEY_SETTERS: KeyedSetters = KeyedSetters {
    equals: rt::MAP_SET_KEY_EQUALS_FN,
    hash: rt::MAP_SET_KEY_HASH_FN,
    kind: rt::MAP_SET_KEY_KIND,
    drop: rt::MAP_SET_KEY_DROP_FN,
    clone: rt::MAP_SET_KEY_CLONE_FN,
};

/// The collection a registration is made on, and the code making it.
#[derive(Clone, Copy)]
struct Registering<'p, 'a> {
    container: u64,
    body: &'p Body,
    at: &'a At<'a>,
}

impl<'p> Machine<'p> {
    /// Registers with the empty map or set `container` of type `ty`, built in
    /// `body`, what its declared element types plan, as compiled code does
    /// once the literal is bound.
    pub(super) fn register_keyed(
        &mut self,
        ty: &Type,
        container: u64,
        at: &At,
    ) -> Result<(), Trap> {
        let Some(site) = self.registering(container, at)? else {
            return Ok(());
        };
        let arguments = written_arguments(&ty.kind);
        match ty.kind.as_builtin_collection() {
            Some(BuiltinCollectionKind::Set) => match arguments.first().copied().flatten() {
                Some(element) => self.register_keys(site, element, &SET_SETTERS, true),
                None => Ok(()),
            },
            Some(BuiltinCollectionKind::Map) => self.register_map(site, &arguments),
            Some(BuiltinCollectionKind::List | BuiltinCollectionKind::Array) | None => Ok(()),
        }
    }

    /// Registers with the array `container` of type `ty`, built from its
    /// elements in `body`, what its element type plans.
    pub(super) fn register_array(
        &mut self,
        element: &Type,
        container: u64,
        at: &At,
    ) -> Result<(), Trap> {
        match self.registering(container, at)? {
            Some(site) => self.register_sequence(site, element, &ARRAY_SETTERS),
            None => Ok(()),
        }
    }

    /// Registers with the list the call of `func` with `args` handed back as
    /// `result` into `destination` what its element type plans, when `func`
    /// is a runtime entry point that built it
    /// ([`Self::register_built_list`]).
    pub(super) fn register_runtime_result(
        &mut self,
        body: &Body,
        func: &Operand,
        (args, destination): (&[Operand], &Place),
        result: &Passed,
        at: &At,
    ) -> Result<(), Trap> {
        let Operand::Function(function) = func else {
            return Ok(());
        };
        let (Some(name), Passed::Word(Value::Addr(list))) =
            (function.symbol.runtime_name(), result)
        else {
            return Ok(());
        };
        let Some(ty) = PlaceTypes::of(body).declared(destination) else {
            return Ok(());
        };
        let allocates =
            (function.symbol.runtime_effect()).is_some_and(RuntimeEffect::allocates_collection);
        // The literal's own type answers only where the destination names no
        // element, as compiled code reads it.
        let literal = match args.first() {
            Some(Operand::Copy(place) | Operand::Move(place)) if place.projection.is_empty() => {
                let local = &body.local_decls[place.local.0].ty;
                written_arguments(&local.kind).first().copied().flatten()
            }
            Some(
                Operand::Copy(_) | Operand::Move(_) | Operand::Constant(_) | Operand::Function(_),
            )
            | None => None,
        };
        self.register_built_list((name, allocates), (&ty, literal), *list, at)
    }

    /// Registers with the list `container` the call of the runtime entry
    /// point `name` handed back into a destination of type `ty` what its
    /// element type plans: a list built from an array literal first replaces
    /// its preset release, which reads every element as a list, and a list
    /// any entry point declared to build one (`allocates`) builds is
    /// registered from the element type the call is declared to hand back.
    pub(super) fn register_built_list(
        &mut self,
        (name, allocates): (&str, bool),
        (ty, literal): (&Type, Option<&Type>),
        container: u64,
        at: &At,
    ) -> Result<(), Trap> {
        if ty.kind.as_builtin_collection() != Some(BuiltinCollectionKind::List) {
            return Ok(());
        }
        let Some(site) = self.registering(container, at)? else {
            return Ok(());
        };
        let element = written_arguments(&ty.kind).first().copied().flatten();
        if name == rt::LIST_NEW_FROM_MANAGED_ARRAY {
            if let Some(element) = element.or(literal) {
                self.register_list_literal(site, element)?;
            }
        }
        match element.filter(|_| allocates) {
            Some(element) => self.register_sequence(site, element, &LIST_SETTERS),
            None => Ok(()),
        }
    }

    /// The registration on `container` by the body `at` is in, or `None`
    /// where the container holds no block.
    fn registering<'a>(
        &self,
        container: u64,
        at: &'a At<'a>,
    ) -> Result<Option<Registering<'p, 'a>>, Trap> {
        if container == 0 {
            return Ok(None);
        }
        let body = *(self.bodies.get(at.body_name()))
            .ok_or_else(|| at.fault("a collection registered by a body the program lacks"))?;
        Ok(Some(Registering {
            container,
            body,
            at,
        }))
    }

    /// The type facts the element plan is read from.
    fn element_facts(&self, at: &At) -> Result<&'p TypeFacts, Trap> {
        (self.dispatch).ok_or_else(|| {
            at.unsupported("a collection whose element callbacks are planned by no type facts")
        })
    }

    /// Registers the release, the copy and the order `element` plans on the
    /// list or array of `site`, through `setters`.
    fn register_sequence(
        &mut self,
        site: Registering<'p, '_>,
        element: &Type,
        setters: &SequenceSetters,
    ) -> Result<(), Trap> {
        let facts = self.element_facts(site.at)?;
        let callbacks = (facts.element_callbacks(&element.kind, code_of(site.body)))
            .map_err(|why| site.at.fault(why))?;
        self.hand_callback(site, setters.drop, callbacks.drop.as_ref(), element)?;
        self.hand_callback(site, setters.clone, callbacks.clone.as_ref(), element)?;
        if let Some(kind) = callbacks.order.kind {
            self.hand_word(site, setters.order_kind, kind as u64)?;
        }
        self.hand_callback(
            site,
            setters.compare,
            callbacks.order.compare.as_ref(),
            element,
        )
    }

    /// Replaces the release a list built from an array literal is preset
    /// with, which reads every element as a list, for any element that is
    /// not one; an element whose type plans no release is refused, as
    /// compiled code refuses it rather than free it at the wrong layout.
    fn register_list_literal(
        &mut self,
        site: Registering<'p, '_>,
        element: &Type,
    ) -> Result<(), Trap> {
        let facts = self.element_facts(site.at)?;
        if !matches!(
            element_shape(&element.kind),
            ElementShape::Builtin(BuiltinCollectionKind::List)
        ) {
            let drop = (facts.element_drop_callback(&element.kind, code_of(site.body)))
                .map_err(|why| site.at.fault(why))?
                .ok_or_else(|| {
                    site.at.fault(format!(
                        "a list literal of `{element}` elements has no release function for them"
                    ))
                })?;
            self.hand_callback(site, rt::LIST_SET_ELEM_DROP_FN, Some(&drop), element)?;
        }
        let clone = (facts.element_clone_callback(&element.kind, code_of(site.body)))
            .map_err(|why| site.at.fault(why))?;
        self.hand_callback(site, rt::LIST_SET_ELEM_CLONE_FN, clone.as_ref(), element)?;
        let order = facts.element_order(&element.kind, code_of(site.body).open);
        if let Some(kind) = order.kind {
            self.hand_word(site, rt::LIST_SET_ELEM_ORDER_KIND, kind as u64)?;
        }
        self.hand_callback(
            site,
            rt::LIST_SET_ELEM_COMPARE_FN,
            order.compare.as_ref(),
            element,
        )
    }

    /// Registers what a map's key and value types plan on the map of `site`.
    fn register_map(
        &mut self,
        site: Registering<'p, '_>,
        arguments: &[Option<&Type>],
    ) -> Result<(), Trap> {
        if let Some(key) = arguments.first().copied().flatten() {
            self.register_keys(site, key, &MAP_KEY_SETTERS, false)?;
        }
        let Some(value) = arguments.get(1).copied().flatten() else {
            return Ok(());
        };
        let facts = self.element_facts(site.at)?;
        if crate::mir::type_facts::is_unresolved_element(&value.kind, facts.definitions()) {
            return Ok(());
        }
        let drop = (facts.element_drop_callback(&value.kind, code_of(site.body)))
            .map_err(|why| site.at.fault(why))?;
        self.hand_callback(site, rt::MAP_SET_VAL_DROP_FN, drop.as_ref(), value)?;
        let clone = (facts.element_clone_callback(&value.kind, code_of(site.body)))
            .map_err(|why| site.at.fault(why))?;
        self.hand_callback(site, rt::MAP_SET_VAL_CLONE_FN, clone.as_ref(), value)
    }

    /// Registers how the set or map of `site` matches its elements or keys
    /// of `element`, then their release and copy, through `setters`. A map's
    /// key copy is registered only beside a key release (`copies_unreleased`
    /// false), as compiled code registers it.
    fn register_keys(
        &mut self,
        site: Registering<'p, '_>,
        element: &Type,
        setters: &KeyedSetters,
        copies_unreleased: bool,
    ) -> Result<(), Trap> {
        let facts = self.element_facts(site.at)?;
        let open = code_of(site.body).open;
        let matching = (facts.element_matching(&element.kind, open, super::frame::POINTER))
            .map_err(|why| site.at.fault(why))?;
        if let Some(matching) = matching {
            self.hand_callback(site, setters.equals, matching.equals.as_ref(), element)?;
            self.hand_callback(site, setters.hash, matching.hash.as_ref(), element)?;
            if let Some(kind) = matching.kind {
                self.hand_word(site, setters.kind, kind as u64)?;
            }
        }
        if crate::mir::type_facts::is_unresolved_element(&element.kind, facts.definitions()) {
            return Ok(());
        }
        let drop = (facts.element_drop_callback(&element.kind, code_of(site.body)))
            .map_err(|why| site.at.fault(why))?;
        if drop.is_none() && !copies_unreleased {
            return Ok(());
        }
        self.hand_callback(site, setters.drop, drop.as_ref(), element)?;
        let clone = (facts.element_clone_callback(&element.kind, code_of(site.body)))
            .map_err(|why| site.at.fault(why))?;
        self.hand_callback(site, setters.clone, clone.as_ref(), element)
    }

    /// Hands the callback for `callback` of an element of `element`, when
    /// there is one, to the runtime setter `setter` of the collection of
    /// `site`.
    fn hand_callback(
        &mut self,
        site: Registering<'p, '_>,
        setter: &str,
        callback: Option<&ElementCallback>,
        element: &Type,
    ) -> Result<(), Trap> {
        let Some(callback) = callback else {
            return Ok(());
        };
        let address = self.element_callback_address(callback, element, site.body, site.at)?;
        self.hand_word(site, setter, address)
    }

    /// Hands `word` to the runtime setter `setter` of the collection of
    /// `site`.
    fn hand_word(
        &mut self,
        site: Registering<'p, '_>,
        setter: &str,
        word: u64,
    ) -> Result<(), Trap> {
        self.invoke_words(setter, &[site.container, word], false, site.at)
            .map(|_| ())
    }
}

/// The code in `body`, as the element plan reads it: the parameters the
/// body leaves open, which compiled code registers by too, never a
/// parameter its substitution bound.
fn code_of(body: &Body) -> RegisteringCode<'_> {
    RegisteringCode {
        open: &body.generics.open_params,
        bound: &body.generics.bound_params,
    }
}

/// The types a collection type is written with, in order: a list's, an
/// array's or a set's element, a map's key and value, each the type its
/// argument names whether or not it is marked optional; `None` for an
/// argument that names no type.
fn written_arguments(kind: &TypeKind) -> Vec<Option<&Type>> {
    let arguments: Vec<&TypeArgument> = if let TypeKind::Custom(_, Some(args)) = kind {
        match kind.as_builtin_collection() {
            Some(_) => args.iter().collect(),
            None => Vec::new(),
        }
    } else if let TypeKind::List(element) | TypeKind::Set(element) | TypeKind::Array(element, _) =
        kind
    {
        vec![&**element]
    } else if let TypeKind::Map(key, value) = kind {
        vec![&**key, &**value]
    } else {
        Vec::new()
    };
    arguments.into_iter().map(argument_type).collect()
}
