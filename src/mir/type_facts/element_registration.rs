// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! What a container of one element type registers with the runtime: the
//! callback releasing an element, the one copying it for a copy of the
//! container, how a list or an array orders its elements, and how a set
//! matches its elements or a map its keys.
//!
//! The runtime knows an element only by the bytes of its slot, so each of
//! these is a function it is handed, or a kind word telling it how to read
//! those bytes. This is the one plan of them. A backend hands each planned
//! function's address to the runtime setter for it; a constant table carries
//! each as a relocation in its header; the reference interpreter hands a
//! function that re-enters it and does what [`CallbackBody`] says, or, for a
//! walk over a layout, the same walk compiled from the same layout. A copy of a
//! container takes the callbacks its source holds, so every engine has to
//! register the same ones.

use super::{
    held_value_layout, holding, is_unresolved_element, slot_release, CopiedCollection, ElementCopy,
    ElementIdentity, ElementQuestion, EqualityThunks, FloatWidth, Holding, SlotRelease, TypeFacts,
    ValueLayout,
};
use crate::abi::layout as abi;
use crate::ast::type_arguments::TypeArguments;
use crate::ast::types::{BuiltinCollectionKind, TypeKind, ATOMIC_TYPE_NAME, CLONE_METHOD_NAME};
use crate::mir::option_layout::{LayoutScope, OptionalLayers};
use crate::mir::symbol::{Symbol, ThunkKind};
use crate::runtime_fns::rt;
use std::collections::HashSet;

/// How a container calls one of its element callbacks: what it hands the
/// callback and what it reads back, which fixes the callback's signature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CallbackRole {
    /// Handed the address of an element's slot, whose element it releases;
    /// answers nothing.
    Drop,
    /// Handed the address of a slot holding the bits of an element, which it
    /// replaces by a copy of that element; answers nothing.
    Clone,
    /// Handed two elements; answers their order as a pointer-sized word.
    Compare,
    /// Handed two elements; answers whether they match, as a byte.
    Equals,
    /// Handed an element; answers its hash as a 64-bit integer.
    Hash,
}

/// What a container reads back from a callback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CallbackAnswer {
    Nothing,
    /// A pointer-sized word.
    Word,
    /// A byte.
    Byte,
    /// A 64-bit integer.
    Int64,
}

impl CallbackRole {
    /// How many words the container hands the callback: a slot's address for a
    /// release and a copy, an element for a question.
    pub fn arity(self) -> usize {
        match self {
            CallbackRole::Drop | CallbackRole::Clone | CallbackRole::Hash => 1,
            CallbackRole::Compare | CallbackRole::Equals => 2,
        }
    }

    /// What the container reads back from the callback.
    pub fn answer(self) -> CallbackAnswer {
        match self {
            CallbackRole::Drop | CallbackRole::Clone => CallbackAnswer::Nothing,
            CallbackRole::Compare => CallbackAnswer::Word,
            CallbackRole::Equals => CallbackAnswer::Byte,
            CallbackRole::Hash => CallbackAnswer::Int64,
        }
    }
}

/// What a callback does with the words it is handed. A release and a copy are
/// handed the address of a slot and read the element there themselves: a null
/// one has nothing to release or copy.
#[derive(Debug, Clone, PartialEq)]
pub enum CallbackBody {
    /// Releases what the slot holds of the element, by the release plan of
    /// its type: one reference to the block its word names, or each counted
    /// member of the bytes of a value held as them.
    Release,
    /// Retains each counted member of the bytes the slot holds, by the
    /// release plan of their type. A copy of the container has copied the
    /// bytes, so every block they name has one more holder.
    Retain,
    /// Copies an inner collection in its slot through this runtime entry
    /// point, which copies each of its own elements through the callbacks it
    /// holds.
    RuntimeCopy(&'static str),
    /// Copies the element through this `clone` body of its class, whose answer
    /// goes into the slot.
    Clone(Symbol),
    /// Asks the element's own method `body`, with the two elements as its
    /// receiver and argument; a null element is answered without calling it
    /// (a null first when ordering, two nulls alone matching). A method
    /// `withheld` at the element's instance has no body: the runtime trap
    /// reporting it runs instead.
    Method { body: Symbol, withheld: bool },
    /// Calls this body, which lowering synthesized for the element type, with
    /// the elements as its arguments.
    Lowered(Symbol),
    /// The walk over the element's bytes, laid out as this, which no body
    /// spells: an optional held as its bytes, matched field by field. Every
    /// engine compiles it from this layout with the backend's one emitter of
    /// it, so the runtime is handed the same walk whichever engine runs.
    Structural(ValueLayout),
}

/// One function a container's callback word holds: the name it is linked
/// under, how the container calls it, and what it does.
#[derive(Debug, Clone, PartialEq)]
pub struct ElementCallback {
    pub link_name: String,
    pub role: CallbackRole,
    pub body: CallbackBody,
}

impl ElementCallback {
    fn new(link_name: impl Into<String>, role: CallbackRole, body: CallbackBody) -> Self {
        Self {
            link_name: link_name.into(),
            role,
            body,
        }
    }
}

/// How a list or an array orders its elements: the order kind its sort reads
/// an element's bytes by, `None` for the runtime's signed default, and the
/// comparator it calls instead, when the element has one.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ElementOrder {
    pub kind: Option<i64>,
    pub compare: Option<ElementCallback>,
}

impl ElementOrder {
    /// The order-kind word a header holds: the planned kind, or the signed
    /// default a container starts with.
    pub fn kind_word(&self) -> u64 {
        self.kind
            .map_or(abi::BY_SIGNED_VALUE as u64, |kind| kind as u64)
    }
}

/// Every callback a list or an array of one element type carries; `None`
/// where the element needs none.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ElementCallbacks {
    pub drop: Option<ElementCallback>,
    pub clone: Option<ElementCallback>,
    pub order: ElementOrder,
}

/// How a set matches its elements, or a map its keys, of one type: the
/// `equals` callback and the `hash` consistent with it, registered first,
/// then the element kind word, when the runtime's byte default does not
/// already say it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ElementMatching {
    pub equals: Option<ElementCallback>,
    pub hash: Option<ElementCallback>,
    pub kind: Option<i64>,
}

/// The shape of an element type that picks the runtime's release helper for
/// it. A built-in collection is one shape whichever way it is spelled.
#[derive(Debug, Clone, Copy)]
pub enum ElementShape<'a> {
    /// A string, released by `miri_rt_string_decref_element`.
    String,
    /// A built-in collection, released by the matching
    /// `miri_rt_{kind}_decref_element` helper.
    Builtin(BuiltinCollectionKind),
    /// A class of the program, released through its decref thunk.
    UserClass(&'a str),
    /// Anything else: a scalar, which is released as nothing, or a
    /// structural value, whose release comes from its kind, not its shape.
    Other,
}

/// The shape of an element of `kind`.
pub fn element_shape(kind: &TypeKind) -> ElementShape<'_> {
    match kind {
        TypeKind::String => ElementShape::String,
        TypeKind::List(_) => ElementShape::Builtin(BuiltinCollectionKind::List),
        TypeKind::Array(_, _) => ElementShape::Builtin(BuiltinCollectionKind::Array),
        TypeKind::Set(_) => ElementShape::Builtin(BuiltinCollectionKind::Set),
        TypeKind::Map(_, _) => ElementShape::Builtin(BuiltinCollectionKind::Map),
        TypeKind::Custom(name, _) => {
            // `Atomic<scalar>` is stored as its scalar and carries no
            // callback.
            if name == ATOMIC_TYPE_NAME {
                return ElementShape::Other;
            }
            match BuiltinCollectionKind::from_name(name) {
                Some(builtin) => ElementShape::Builtin(builtin),
                None => ElementShape::UserClass(name),
            }
        }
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
        | TypeKind::Identifier
        | TypeKind::RawPtr
        | TypeKind::Tuple(_)
        | TypeKind::Result(_, _)
        | TypeKind::Future(_)
        | TypeKind::Function(_)
        | TypeKind::Generic(_, _)
        | TypeKind::OneOf(_)
        | TypeKind::Meta(_)
        | TypeKind::Option(_)
        | TypeKind::Void
        | TypeKind::Error
        | TypeKind::Linear(_) => ElementShape::Other,
    }
}

/// The parameters the code registering a container leaves open, and those
/// its substitution bound: what a class element's decref thunk is chosen by.
#[derive(Clone, Copy)]
pub struct RegisteringCode<'a> {
    pub open: &'a HashSet<String>,
    pub bound: &'a HashSet<String>,
}

impl TypeFacts {
    /// Every callback a list or an array of `kind` carries, registered by
    /// `code`. A bare generic parameter has no concrete type here and so no
    /// function to name: it carries none, and its instantiation carries the
    /// real ones.
    pub fn element_callbacks(
        &self,
        kind: &TypeKind,
        code: RegisteringCode<'_>,
    ) -> Result<ElementCallbacks, String> {
        if is_unresolved_element(kind, self.definitions()) {
            return Ok(ElementCallbacks::default());
        }
        Ok(ElementCallbacks {
            drop: self.element_drop_callback(kind, code)?,
            clone: self.element_clone_callback(kind, code)?,
            order: self.element_order(kind, code.open),
        })
    }

    /// The function releasing one element of `kind`, or `None` when the
    /// element holds no reference to release.
    ///
    /// An element held as its bytes is released through the thunk of its own
    /// type too: the thunk is handed the slot, and the type decides whether it
    /// holds a word or counted members.
    ///
    /// A recorded instantiation of a generic class (`Box<String>`) routes to
    /// its per-instantiation decref thunk, so the concrete counted field is
    /// released. A structural element (a tuple, an optional, a function
    /// value) routes to the thunk made for its structure, since it has no
    /// declaration to name. A string or a built-in collection routes to the
    /// runtime's helper for its shape.
    pub fn element_drop_callback(
        &self,
        kind: &TypeKind,
        code: RegisteringCode<'_>,
    ) -> Result<Option<ElementCallback>, String> {
        match holding(kind, self.scope(code.open)) {
            Holding::Bitwise(_) => return Ok(None),
            Holding::Nothing | Holding::Open | Holding::Block | Holding::Inline(_) => {}
        }
        let release = |name: String| {
            Some(ElementCallback::new(
                name,
                CallbackRole::Drop,
                CallbackBody::Release,
            ))
        };
        if let Some(thunk) = Symbol::structural_thunk_of(ThunkKind::Decref, kind) {
            return Ok(release(thunk.link_name()));
        }
        let helper = match element_shape(kind) {
            ElementShape::UserClass(class) => {
                return self.class_drop_callback(class, kind, code).map(release)
            }
            ElementShape::String => rt::STRING_DECREF_ELEMENT,
            ElementShape::Builtin(BuiltinCollectionKind::List) => rt::LIST_DECREF_ELEMENT,
            ElementShape::Builtin(BuiltinCollectionKind::Array) => rt::ARRAY_DECREF_ELEMENT,
            ElementShape::Builtin(BuiltinCollectionKind::Set) => rt::SET_DECREF_ELEMENT,
            ElementShape::Builtin(BuiltinCollectionKind::Map) => rt::MAP_DECREF_ELEMENT,
            ElementShape::Other => return Ok(None),
        };
        Ok(release(helper.to_string()))
    }

    /// The link name of the decref thunk releasing an element of the class
    /// `class`, at the instantiation `kind` spells.
    fn class_drop_callback(
        &self,
        class: &str,
        kind: &TypeKind,
        code: RegisteringCode<'_>,
    ) -> Result<String, String> {
        // Every registration site screens an unresolved element first. One
        // that did not would name a release helper for a parameter with no
        // concrete type, a symbol defined nowhere, and turn a compile into a
        // link failure reporting a mangled name instead of the program.
        if is_unresolved_element(kind, self.definitions()) {
            return Err(format!(
                "refusing to register a release helper named for the unresolved generic \
                 parameter '{class}': the registration site must skip an element whose type is \
                 not yet concrete, as the others do"
            ));
        }
        let symbol = self.instantiated_thunk(ThunkKind::Decref, class, kind, code)?;
        Ok(symbol.link_name())
    }

    /// The `thunk` of the declared type `name` at the instantiation `kind`
    /// spells, or the shared one where its drop thunk is.
    fn instantiated_thunk(
        &self,
        thunk: ThunkKind,
        name: &str,
        kind: &TypeKind,
        code: RegisteringCode<'_>,
    ) -> Result<Symbol, String> {
        let drop = self
            .drop_thunk(name, custom_type_args(kind), code.open, code.bound)
            .map_err(|refusal| refusal.0)?;
        let arguments = drop.per_instantiation();
        Ok(Symbol::type_thunk(thunk, name, arguments.iter().flatten()))
    }

    /// The function copying one element of `kind` for a copy of its
    /// container, as [`TypeFacts::element_copy`] plans it: a class's clone
    /// thunk, the runtime's copy of an inner list, set or map, or `None`, so
    /// the copy shares the element.
    ///
    /// A recorded instantiation of a generic class is cloned through the
    /// `clone` compiled for its concrete type, and one whose `clone` lowering
    /// withheld keeps the default path too: nothing that runs copies it.
    ///
    /// The runtime shares an element by retaining the one word its slot
    /// holds, which an element held as its bytes with counted members has
    /// not, so such an element always registers the callback retaining them.
    pub fn element_clone_callback(
        &self,
        kind: &TypeKind,
        code: RegisteringCode<'_>,
    ) -> Result<Option<ElementCallback>, String> {
        match slot_release(kind, self.scope(code.open)) {
            SlotRelease::Members => self.members_clone_callback(kind, code).map(Some),
            SlotRelease::Word | SlotRelease::Nothing => Ok(self.word_clone_callback(kind)),
        }
    }

    /// The callback retaining the counted members of an element of `kind`
    /// held as its bytes, known by the clone thunk of its type.
    fn members_clone_callback(
        &self,
        kind: &TypeKind,
        code: RegisteringCode<'_>,
    ) -> Result<ElementCallback, String> {
        let thunk = match (Symbol::structural_thunk_of(ThunkKind::Clone, kind), kind) {
            (Some(thunk), _) => thunk,
            (None, TypeKind::Custom(name, _)) => {
                self.instantiated_thunk(ThunkKind::Clone, name, kind, code)?
            }
            (None, _) => {
                return Err(format!(
                    "a `{kind}` held as its bytes has no name for the thunk copying it"
                ))
            }
        };
        Ok(ElementCallback::new(
            thunk.link_name(),
            CallbackRole::Clone,
            CallbackBody::Retain,
        ))
    }

    /// The function copying one element of `kind` held as a word; see
    /// [`Self::element_clone_callback`].
    fn word_clone_callback(&self, kind: &TypeKind) -> Option<ElementCallback> {
        let name = match self.element_copy(kind) {
            ElementCopy::Shared => return None,
            ElementCopy::Collection(collection) => {
                let copy = runtime_collection_copy(collection);
                let body = CallbackBody::RuntimeCopy(copy);
                return Some(ElementCallback::new(copy, CallbackRole::Clone, body));
            }
            ElementCopy::Class(name) => name,
        };
        let recorded = self.element_method_instantiation(name, custom_type_args(kind));
        let clone = self.element_method_symbol(name, CLONE_METHOD_NAME, recorded.as_deref());
        // Invariant: a withheld `clone` is never one a reached copy calls.
        // The type checker pins an element class's `clone` wherever the
        // program builds a collection of it or copies one, so a `clone` whose
        // obligations fail at the instance is refused there, and the copy
        // judgement has already accepted only what the thunk copies.
        if self.is_withheld(&clone) {
            return None;
        }
        let thunk = Symbol::type_thunk(ThunkKind::Clone, name, recorded.iter().flatten());
        let body = CallbackBody::Clone(clone);
        Some(ElementCallback::new(
            thunk.link_name(),
            CallbackRole::Clone,
            body,
        ))
    }

    /// How a list or an array orders its elements of `kind`, in code leaving
    /// `open` unbound: a class, string or ordered tuple through its own
    /// `compare`, an unsigned integer or a float by the value its bytes hold,
    /// anything else by the runtime's signed reading of those bytes.
    ///
    /// An element held as its bytes, such as a tuple, has no word for a
    /// comparator to be handed, so its comparator is handed its slot's
    /// address, as a set's equality callback is.
    pub fn element_order(&self, kind: &TypeKind, open: &HashSet<String>) -> ElementOrder {
        let compare = self
            .element_method_thunk(ElementQuestion::Compare, kind)
            .map(|thunk| {
                let body = self.element_method_body(ElementQuestion::Compare, kind, &thunk);
                ElementCallback::new(thunk.link_name(), CallbackRole::Compare, body)
            });
        let held_inline = held_value_layout(kind, self.scope(open)).is_some();
        let kind = if compare.is_some() && held_inline {
            let by_value = element_order_kind(kind).unwrap_or(abi::BY_SIGNED_VALUE as i64);
            Some(by_slot_address(by_value))
        } else {
            element_order_kind(kind)
        };
        ElementOrder { kind, compare }
    }

    /// How a set matches two elements, or a map two keys, of `kind`, in code
    /// leaving `open` unbound, on a target whose pointer is `pointer` bytes;
    /// `None` when nothing is registered: an unresolved element, or one
    /// nothing `==` compares.
    ///
    /// An optional element is none of the rules itself (its bytes are the
    /// address of its `Some` box, or the payload's own pointer, null when
    /// absent), so it registers the rule of the value it wraps, with how many
    /// boxes the runtime opens to reach that value, whether the innermost
    /// layer is such a pointer, and how wide the value is. A rule is
    /// registered only where it is the one `==` applies; an element whose
    /// equality is a walk over fields keeps the byte rule rather than being
    /// matched half-right.
    ///
    /// It is registered before the first element is stored, since the
    /// runtime places each element by the hash of the rule in force when it
    /// arrives.
    pub fn element_matching(
        &self,
        kind: &TypeKind,
        open: &HashSet<String>,
        pointer: u32,
    ) -> Result<Option<ElementMatching>, String> {
        if is_unresolved_element(kind, self.definitions()) {
            return Ok(None);
        }
        let scope = self.scope(open);
        let layers = OptionalLayers::of(kind, scope);
        let value_kind = layers.matched_kind(kind).ok_or_else(|| {
            format!(
                "a set or map element of `{kind}` boxes an optional held as its bytes, which no \
                 element rule can match"
            )
        })?;
        // An element held as its bytes whole is matched through its own
        // callbacks; no optional layer is left for the runtime to open.
        let wrapping = (layers.inline == 0).then_some(&layers);
        let mut matching = ElementMatching::default();
        let base = match self.element_identity(value_kind, open) {
            ElementIdentity::Unregistered => return Ok(None),
            ElementIdentity::Bytes => abi::BY_BYTES as i64,
            ElementIdentity::StringContent => abi::BY_STRING_CONTENT as i64,
            ElementIdentity::Float(width) => float_kind(width),
            ElementIdentity::FieldWise { thunks, layout } => {
                self.match_through(&mut matching, value_kind, &thunks, Some(layout.as_ref()));
                abi::BY_BYTES as i64
            }
            ElementIdentity::Equals(thunks) => {
                self.match_through(&mut matching, value_kind, &thunks, None);
                abi::BY_BYTES as i64
            }
        };
        let held = held_value_layout(value_kind, scope);
        matching.kind = matching_kind(base, wrapping, held.as_ref(), pointer);
        Ok(Some(matching))
    }

    /// Fills `matching` with the `equals` callback `thunks` names for an
    /// element of `kind`, and the `hash` consistent with it; both walks over
    /// the element's bytes when it is `walked`, laid out as that.
    fn match_through(
        &self,
        matching: &mut ElementMatching,
        kind: &TypeKind,
        thunks: &EqualityThunks,
        walked: Option<&ValueLayout>,
    ) {
        let equals = match walked {
            Some(layout) => CallbackBody::Structural(layout.clone()),
            None => self.element_method_body(ElementQuestion::Equals, kind, &thunks.equals),
        };
        matching.equals = Some(ElementCallback::new(
            thunks.equals.link_name(),
            CallbackRole::Equals,
            equals,
        ));
        matching.hash = thunks.hash.as_ref().map(|hash| {
            let body = match walked {
                Some(layout) => CallbackBody::Structural(layout.clone()),
                None => CallbackBody::Lowered(hash.clone()),
            };
            ElementCallback::new(hash.link_name(), CallbackRole::Hash, body)
        });
    }

    fn scope<'s>(&'s self, open: &'s HashSet<String>) -> LayoutScope<'s> {
        self.layout_scope().opening(open)
    }
}

/// The element kind word registering the rule `base` for a value wrapped in
/// the optional layers `wrapping` holds as words (none when the element is
/// matched whole), or `None` when there is nothing to register: an
/// unwrapped value matched by its bytes is what every container starts at,
/// and an equality callback settles matching on its own.
///
/// A value held as its bytes, laid out as `held`, has no word for a callback
/// to be handed, so its callbacks are handed its address.
fn matching_kind(
    base: i64,
    wrapping: Option<&OptionalLayers<'_>>,
    held: Option<&ValueLayout>,
    pointer: u32,
) -> Option<i64> {
    let base = match held {
        Some(_) => by_slot_address(base),
        None => base,
    };
    let Some(layers) = wrapping.filter(|layers| layers.is_optional()) else {
        return (base != abi::BY_BYTES as i64).then_some(base);
    };
    let value_size = match held {
        Some(layout) => layout.size,
        None => super::payload_layout::word_of(&layers.value).bytes(pointer),
    };
    optional_element_kind(base, layers, value_size)
}

/// The kind word matching a float of `width` by the number it holds.
fn float_kind(width: FloatWidth) -> i64 {
    match width {
        FloatWidth::F16 => abi::BY_F16_VALUE as i64,
        FloatWidth::F32 => abi::BY_F32_VALUE as i64,
        FloatWidth::F64 => abi::BY_F64_VALUE as i64,
    }
}

/// The runtime entry point copying a `collection` held as an element in its
/// slot, which copies each of its own elements through the callback it was built with.
fn runtime_collection_copy(collection: CopiedCollection) -> &'static str {
    match collection {
        CopiedCollection::List => rt::LIST_CLONE_ELEMENT,
        CopiedCollection::Map => rt::MAP_CLONE_ELEMENT,
        CopiedCollection::Set => rt::SET_CLONE_ELEMENT,
    }
}

/// The type arguments of a custom element type, or `None` for any other
/// kind.
fn custom_type_args(kind: &TypeKind) -> Option<&TypeArguments> {
    if let TypeKind::Custom(_, args) = kind {
        args.as_deref()
    } else {
        None
    }
}

/// The widest boxed value an element kind word can state, which is the
/// widest value held as its bytes.
const MAX_OPTIONAL_VALUE_SIZE: u32 = crate::ast::types::AUTO_COPY_MAX_SIZE as u32;

/// `kind`, with the element's callbacks handed the address its value
/// resolves to, as an element held inline as its bytes needs.
pub fn by_slot_address(kind: i64) -> i64 {
    abi::by_slot_address(kind as usize) as i64
}

/// The element kind registering `rule` for the value reached by opening the
/// `layers` of an optional element, the last box holding `value_size` bytes.
///
/// `None` when the word cannot say it: no optional to open, a boxed depth
/// past what the field holds, or a value of an unstatable width. Declining
/// leaves the container matching such an element by its bytes; a truncated
/// depth would instead open the wrong number of boxes and read a pointer as
/// a value.
pub fn optional_element_kind(
    rule: i64,
    layers: &OptionalLayers<'_>,
    value_size: u32,
) -> Option<i64> {
    // An inline layer has no box to open: an optional held as its bytes is
    // matched through its own callbacks, not described here.
    if !layers.is_optional() || layers.inline > 0 || layers.boxed > abi::MAX_OPTIONAL_DEPTH {
        return None;
    }
    if value_size == 0 || value_size > MAX_OPTIONAL_VALUE_SIZE {
        return None;
    }
    let kind = abi::through_optionals(
        rule as usize,
        layers.boxed,
        value_size as usize,
        layers.innermost_nullable_pointer,
    );
    Some(kind as i64)
}

/// The order kind a list or array of `kind` registers so its bytes sort by
/// value, or `None` when the runtime's signed default already does (signed
/// integers, booleans) or the element carries no value in its bytes.
pub fn element_order_kind(kind: &TypeKind) -> Option<i64> {
    match kind {
        TypeKind::U8 | TypeKind::U16 | TypeKind::U32 | TypeKind::U64 | TypeKind::U128 => {
            Some(abi::BY_UNSIGNED_VALUE as i64)
        }
        TypeKind::Float | TypeKind::F16 | TypeKind::F32 | TypeKind::F64 => {
            Some(abi::BY_FLOAT_VALUE as i64)
        }
        TypeKind::Int
        | TypeKind::I8
        | TypeKind::I16
        | TypeKind::I32
        | TypeKind::I64
        | TypeKind::I128
        | TypeKind::Boolean
        | TypeKind::String
        | TypeKind::Identifier
        | TypeKind::RawPtr
        | TypeKind::List(_)
        | TypeKind::Array(_, _)
        | TypeKind::Set(_)
        | TypeKind::Map(_, _)
        | TypeKind::Tuple(_)
        | TypeKind::OneOf(_)
        | TypeKind::Custom(_, _)
        | TypeKind::Result(_, _)
        | TypeKind::Future(_)
        | TypeKind::Function(_)
        | TypeKind::Generic(_, _)
        | TypeKind::Meta(_)
        | TypeKind::Option(_)
        | TypeKind::Void
        | TypeKind::Error
        | TypeKind::Linear(_) => None,
    }
}
