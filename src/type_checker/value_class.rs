// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The value-class authority: whether a value of a type is a scalar, a run of
//! bytes with no managed interior, a run of bytes some of whose members are
//! counted words, a single word whose owner decides its treatment, or a
//! reference-counted allocation.
//!
//! A struct, tuple, optional or enum is a *bitwise value* when every field,
//! element or payload — read at the arguments the type is written with and
//! through every alias — is a scalar or itself a bitwise value, and the whole
//! fits in [`AUTO_COPY_MAX_SIZE`] bytes. Its [`ValueLayout`] places each member
//! at its natural alignment in declaration order, the way a C compiler lays out
//! a struct, and nests a member value's layout inline. An enum is its tag, one
//! word, followed by one column per payload position that every variant
//! storing a field there shares; an enum declaring a drop hook keeps its
//! identity and is never bitwise, nor is one supplying its own `equals`,
//! which a comparison of its bytes would bypass, and neither, for now, is a
//! generic one. A compiler-known vector of a scalar component is a bitwise
//! value too, laid out the way WGSL lays it out (see `vector_layout`), so its
//! bytes on the host and on the device agree.
//!
//! A struct, tuple or optional of the same size bound that holds a counted
//! member (a string, a collection, a closure, a class instance, a block of
//! any kind) is its own counted block or an *inline aggregate*, by the
//! [`CountedAggregates`] the program is compiled under: inline, it is its
//! bytes wherever it lives, and each counted member is one word that carries
//! its own count. A type that holds itself through members held inline has no
//! size of its own, so it is a block under either.
//!
//! Type arguments are never substituted into a rewritten type. A definition's
//! members are read in a frame binding its parameters to the arguments as
//! written, each argument judged in the frame it was written in, so a bare
//! name means what it means where it appears: inside a body, a name the body
//! leaves open is that parameter; inside a definition, a name is either one
//! of the definition's own parameters or a type from the table.

use crate::ast::type_arguments::TypeArgKind;
use crate::ast::type_arguments::TypeArgument;
use crate::ast::types::{
    vec_type_dim, BuiltinCollectionKind, Type, TypeKind, ATOMIC_TYPE_NAME, AUTO_COPY_MAX_SIZE,
    EQUALS_METHOD_NAME,
};
use crate::type_checker::context::{
    EnumDefinition, GenericDefinition, StructDefinition, TypeDefinition,
};
use crate::type_checker::utils::has_drop_hook;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

/// The width of `int` and of every pointer-width word, in bytes: the open
/// parameter's optional holds one beside its tag.
///
/// TODO: this is the 64-bit hosts' pointer width, fixed. A 32-bit target needs
/// the target's width carried in [`LayoutScope`] and read here, so the open
/// parameter's word and the payload codegen stores into it agree.
pub const WORD_BYTES: u32 = 8;

/// How many types one classification may visit, and how deeply it may nest,
/// before it answers `Managed`.
///
/// A struct or enum that holds itself is found by name (see [`Frame`]); these
/// bounds stop the walk over an alias chain that never reaches a definition,
/// the depth before the stack runs out and the visit count before a type that
/// fans out at every level does. A value held as its bytes is at most
/// [`AUTO_COPY_MAX_SIZE`] bytes, so a legitimate one comes nowhere near
/// either.
const VISIT_BUDGET: u32 = 4096;
const DEPTH_LIMIT: u32 = 64;

/// How a struct, tuple or optional with a counted member is held. One answer
/// holds for a whole program: a type has one representation everywhere it
/// lives.
///
/// TODO: this choice is temporary. Every program is compiled under
/// [`CountedAggregates::SHIPPED`] until compiled code, payload enums and
/// recursive fields can hold an inline aggregate; then `Inline` is the only
/// rule and this type goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CountedAggregates {
    /// As one reference-counted block, named by a word.
    Blocks,
    /// As its own bytes, each counted member a word carrying its own count.
    Inline,
}

impl CountedAggregates {
    /// What every program is compiled under unless the compiler is asked for
    /// the other.
    pub const SHIPPED: Self = Self::Blocks;
}

/// What the layout of a type is decided against: the program's type table,
/// how the program holds an aggregate with a counted member, and the type
/// parameters the body being laid out leaves open.
///
/// Inside a generic body a bare name that is one of its parameters means that
/// parameter, even where the program defines a type of the same name, so a
/// standard-library body over `V` is not laid out as the program's own `V`.
#[derive(Debug, Clone, Copy)]
pub struct LayoutScope<'d> {
    pub definitions: &'d HashMap<String, TypeDefinition>,
    pub aggregates: CountedAggregates,
    pub type_params: &'d HashSet<String>,
}

impl<'d> LayoutScope<'d> {
    /// The scope of a body that leaves `type_params` open.
    pub fn new(
        definitions: &'d HashMap<String, TypeDefinition>,
        aggregates: CountedAggregates,
        type_params: &'d HashSet<String>,
    ) -> Self {
        Self {
            definitions,
            aggregates,
            type_params,
        }
    }

    /// The scope of code with no type parameter open.
    pub fn closed(
        definitions: &'d HashMap<String, TypeDefinition>,
        aggregates: CountedAggregates,
    ) -> Self {
        static NO_PARAMETERS: OnceLock<HashSet<String>> = OnceLock::new();
        Self::new(
            definitions,
            aggregates,
            NO_PARAMETERS.get_or_init(HashSet::new),
        )
    }

    /// The same program, read where `type_params` are open instead.
    pub fn opening(self, type_params: &'d HashSet<String>) -> Self {
        Self {
            type_params,
            ..self
        }
    }

    /// Whether the bare name `name` is one of the open type parameters.
    pub fn is_parameter(&self, name: &str) -> bool {
        self.type_params.contains(name)
    }
}

/// A scalar, by its representation; each width is in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScalarKind {
    Signed(u32),
    Unsigned(u32),
    Float(u32),
    Boolean,
}

impl ScalarKind {
    /// The scalar's size in bytes, which is also its alignment.
    pub fn size(self) -> u32 {
        match self {
            ScalarKind::Signed(bytes) | ScalarKind::Unsigned(bytes) | ScalarKind::Float(bytes) => {
                bytes
            }
            ScalarKind::Boolean => 1,
        }
    }
}

/// Why a value is held as one pointer-width word.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WordRole {
    /// A type parameter left open: the instantiation decides what the word
    /// holds, so the word itself is never counted.
    Parameter,
    /// An optional held as its payload's reference-counted pointer, null when
    /// absent. The word is counted like the payload it points at.
    NullablePointer,
    /// A word no reference count is kept for: a raw pointer, an identifier,
    /// and the kinds that name no stored value (a metatype, a type set, the
    /// error type).
    Untracked,
}

/// How a value of a type is represented.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ValueClass {
    /// A single scalar, alias spellings included.
    Scalar(ScalarKind),
    /// A struct, tuple or optional held as bytes with no managed interior.
    Bitwise(ValueLayout),
    /// A struct, tuple or optional held as bytes, at least one member of
    /// which, at any depth, is a [`FieldRepr::Counted`] word.
    Inline(ValueLayout),
    /// One pointer-width word that is neither a scalar nor an allocation of
    /// this type's own.
    Word(WordRole),
    /// A reference-counted allocation, or anything held as one.
    Managed,
}

/// The bytes of a value held as them: its size, its alignment, what kind of value
/// it lays out, and where each member sits, in declaration order.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ValueLayout {
    /// The bytes the value spans. Not always a multiple of `align`: a
    /// `Vec3<f32>` spans twelve bytes aligned to sixteen, and a collection
    /// spaces such values by [`ValueLayout::stride`].
    pub size: u32,
    /// Where the value is placed relative to what holds it: its offset in a
    /// struct, class, tuple or payload, and its spacing in a collection, are
    /// multiples of this. It does not promise the address the bytes end up
    /// at is so aligned, and no reader may assume it.
    pub align: u32,
    pub shape: LayoutShape,
    pub fields: Vec<ValueField>,
}

/// What kind of value a [`ValueLayout`] lays out, which decides how a field
/// projection numbers its members and how two values are compared.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum LayoutShape {
    /// A struct, tuple or range: each member numbered as it is laid out.
    Record,
    /// An optional: its presence tag, then its one member, the payload.
    Optional,
    /// An enum: its tag as member 0, then payload position `k` as member
    /// `k + 1`, each a [`FieldRepr::Overlay`] column.
    ///
    /// `variants` holds, for each variant in discriminant order — the order
    /// the definition keeps its variants in, sorted by name, not the order
    /// they are declared in — which member of each column its fields are:
    /// field `k` of the variant the tag `d` names is member `variants[d][k]`
    /// of column `k + 1`. A column read alone does not say which variant
    /// wrote it; the tag does.
    Enum { variants: Vec<Vec<usize>> },
}

/// One member of a [`ValueLayout`] at its byte offset.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ValueField {
    pub offset: u32,
    pub repr: FieldRepr,
}

/// What a [`ValueField`] holds.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FieldRepr {
    Scalar(ScalarKind),
    /// One word naming a reference-counted block, or null: an optional held
    /// as its payload's pointer is null when absent, and a member moved out of
    /// its aggregate leaves null behind. Every reader of the count skips null.
    Counted,
    /// A value nested inline, its own counted members among its bytes.
    Value(ValueLayout),
    /// An optional's one-byte presence tag: zero when absent.
    OptionTag,
    /// One payload position of an enum: what each variant carrying a field
    /// there stores in it, each distinct member once, in variant order. The
    /// column is as wide and as aligned as the widest member, and never less
    /// than a word, the column a reader of a counted enum loads a word from.
    Overlay(Vec<FieldRepr>),
}

impl FieldRepr {
    /// The bytes this member spans and the alignment it takes.
    pub fn size_and_align(&self) -> (u32, u32) {
        match self {
            FieldRepr::Scalar(scalar) => (scalar.size(), scalar.size()),
            FieldRepr::Counted => (WORD_BYTES, WORD_BYTES),
            FieldRepr::Value(layout) => (layout.size, layout.align),
            FieldRepr::OptionTag => (1, 1),
            FieldRepr::Overlay(members) => members.iter().map(FieldRepr::size_and_align).fold(
                (WORD_BYTES, WORD_BYTES),
                |(size, align), (member_size, member_align)| {
                    (size.max(member_size), align.max(member_align))
                },
            ),
        }
    }
}

/// The value class of `kind`, decided against `scope`.
pub fn value_class(kind: &TypeKind, scope: LayoutScope<'_>) -> ValueClass {
    let mut classifier = Classifier::over(scope);
    classifier
        .classify(kind, Names::Body(scope.type_params))
        .into_class()
}

/// Whether deciding the value class of `kind` against `scope` reads a type
/// parameter left open. One that does is decided by what the parameter is
/// bound to, so its class, and the bytes it spans, may differ between
/// instantiations; one that does not has, at every instantiation, the class
/// it has with its parameters open.
pub fn class_reads_open_parameter(kind: &TypeKind, scope: LayoutScope<'_>) -> bool {
    let mut classifier = Classifier::over(scope);
    classifier.classify(kind, Names::Body(scope.type_params));
    classifier.read_open_parameter
}

/// Whether `kind` is the type an absent value is spelled at before it meets
/// a slot: optionals around nothing (`void?`, `void??`, ...). Such a value is
/// a word — null when absent, otherwise a box around the next layer — however
/// the slot it meets holds its optional; [`value_class`] classifies it so.
pub fn is_absent_placeholder(kind: &TypeKind) -> bool {
    let TypeKind::Option(payload) = kind else {
        return false;
    };
    payload.kind == TypeKind::Void || is_absent_placeholder(&payload.kind)
}

/// The layout a value of `kind` is held in as its own bytes, decided against
/// `scope`, or `None` when it is held as one word.
///
/// This is the one place that decides which values leave the heap. A struct,
/// tuple, optional or enum the authority calls bitwise or inline is held as
/// its bytes: in a frame's stack slot, inline in the class, struct or collection holding
/// it. An optional held so is its presence tag with the payload beside it. A
/// value of no bytes has nothing to hold.
pub fn held_value_layout(kind: &TypeKind, scope: LayoutScope<'_>) -> Option<ValueLayout> {
    holding(kind, scope).into_layout()
}

/// The layout of a value of `kind`, written in code leaving no parameter open,
/// when it is held as bytes none of which is a reference; `None` otherwise.
///
/// Which values are bitwise does not depend on how the program holds its
/// counted aggregates, so this asks for no [`CountedAggregates`]: it is the
/// answer of everything that moves a value's bytes past reference counting,
/// a device buffer and a comparison by bytes among them.
pub fn bitwise_value_layout(
    kind: &TypeKind,
    definitions: &HashMap<String, TypeDefinition>,
) -> Option<ValueLayout> {
    let scope = LayoutScope::closed(definitions, CountedAggregates::SHIPPED);
    holding(kind, scope).into_bitwise_layout()
}

/// Whether a value of `kind`, written in code leaving no parameter open, holds
/// no reference at all ([`Holding::holds_no_reference`]). Like
/// [`bitwise_value_layout`], the same however the program holds its counted
/// aggregates.
pub fn holds_no_reference(kind: &TypeKind, definitions: &HashMap<String, TypeDefinition>) -> bool {
    holding(
        kind,
        LayoutScope::closed(definitions, CountedAggregates::SHIPPED),
    )
    .holds_no_reference()
}

/// How a value of a type is held, as reference counting and layout read it:
/// the one answer to "is a value of this type counted, and how is it laid
/// out", which every other question about counting is read from.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Holding {
    /// No reference at all: a scalar, or a word no count is kept for.
    Nothing,
    /// Not counted here, and not known to hold no reference: a type parameter
    /// left open, whose instantiation decides what it holds, or a kind no
    /// value of which a body counts (`void`, the native `Result` and `Future`
    /// kinds, a `Linear` wrapper).
    Open,
    /// One word naming a reference-counted block: a collection, a string, a
    /// closure, a struct, tuple, class or enum held as its own allocation, an
    /// optional held as its payload's pointer, and a value of no bytes, which
    /// is held as a word.
    Block,
    /// The value's own bytes, inline wherever it lives: in a frame, a field,
    /// an element, a payload or a capture. None of them is a reference.
    Bitwise(ValueLayout),
    /// The value's own bytes, inline wherever it lives, at least one counted
    /// member among them: a copy of the value takes a reference to each, and
    /// its end releases each.
    Inline(ValueLayout),
}

impl Holding {
    /// Whether a value held this way is one word naming a reference-counted
    /// block: the value a header, a uniqueness check and a deallocation are
    /// about.
    pub fn is_block(&self) -> bool {
        match self {
            Holding::Block => true,
            Holding::Nothing | Holding::Open | Holding::Bitwise(_) | Holding::Inline(_) => false,
        }
    }

    /// Whether a value held this way holds a reference of its own: its copy
    /// takes one reference or more, and its end releases as many.
    pub fn holds_counted(&self) -> bool {
        match self {
            Holding::Block | Holding::Inline(_) => true,
            Holding::Nothing | Holding::Open | Holding::Bitwise(_) => false,
        }
    }

    /// Whether a value held this way holds no reference at all: overwriting
    /// it releases nothing, and storing it keeps nothing alive.
    pub fn holds_no_reference(&self) -> bool {
        match self {
            Holding::Nothing | Holding::Bitwise(_) => true,
            Holding::Open | Holding::Block | Holding::Inline(_) => false,
        }
    }

    /// The layout of a value held as its bytes, whatever they hold; `None`
    /// for one held as a word or holding no value.
    pub fn into_layout(self) -> Option<ValueLayout> {
        match self {
            Holding::Bitwise(layout) | Holding::Inline(layout) => Some(layout),
            Holding::Nothing | Holding::Open | Holding::Block => None,
        }
    }

    /// The layout of a value held as bytes none of which is a reference:
    /// what a device may hold, and what may be compared, zeroed or read from
    /// a file as the bytes it is.
    pub fn into_bitwise_layout(self) -> Option<ValueLayout> {
        match self {
            Holding::Bitwise(layout) => Some(layout),
            Holding::Nothing | Holding::Open | Holding::Block | Holding::Inline(_) => None,
        }
    }
}

/// What a slot holding a value releases when its holder discards or replaces
/// the value: the slot of a collection element, an optional's or an enum's
/// payload, a tuple element, a field of a class or struct, or a closure's
/// capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SlotRelease {
    /// Nothing: the value holds no reference, or the slot holds its bytes,
    /// none of which is a counted member.
    Nothing,
    /// The one counted word the slot holds.
    Word,
    /// Each counted member of the value whose bytes the slot holds, in place.
    Members,
}

/// How a value of `kind` is held, decided against `scope`.
pub fn holding(kind: &TypeKind, scope: LayoutScope<'_>) -> Holding {
    if let Some(fixed) = fixed_holding(kind) {
        return fixed;
    }
    match value_class(kind, scope) {
        ValueClass::Scalar(_) | ValueClass::Word(WordRole::Untracked) => Holding::Nothing,
        ValueClass::Word(WordRole::Parameter) => Holding::Open,
        ValueClass::Word(WordRole::NullablePointer) | ValueClass::Managed => Holding::Block,
        ValueClass::Bitwise(layout) if layout.is_held_as_bytes() => Holding::Bitwise(layout),
        ValueClass::Bitwise(_) => Holding::Block,
        ValueClass::Inline(layout) => Holding::Inline(layout),
    }
}

/// What a slot holding a value of `kind`, decided against `scope`, releases
/// when its holder discards or replaces the value.
pub fn slot_release(kind: &TypeKind, scope: LayoutScope<'_>) -> SlotRelease {
    match holding(kind, scope) {
        Holding::Block => SlotRelease::Word,
        Holding::Inline(_) => SlotRelease::Members,
        Holding::Nothing | Holding::Open | Holding::Bitwise(_) => SlotRelease::Nothing,
    }
}

/// The holding of a kind no value of which is counted, whatever its value
/// class: open, since a body never counts one and nothing says it holds no
/// reference. `None` for every other kind, whose value class decides.
///
/// - `void` holds no value.
/// - The native `Result` and `Future` kinds hold none in a body: the type
///   checker spells every `Result` as the `Result` enum, and an `async` call
///   is typed at its result, so a `Future` local is only ever an annotation.
/// - A `Linear` wrapper is used exactly once by the type checker's rule, and
///   no release path counts it.
///
/// `Self` is never asked about: every body reads it as the class it is
/// lowered for, and one that still spells it is refused before codegen.
fn fixed_holding(kind: &TypeKind) -> Option<Holding> {
    match kind {
        TypeKind::Void | TypeKind::Result(_, _) | TypeKind::Future(_) | TypeKind::Linear(_) => {
            Some(Holding::Open)
        }
        TypeKind::Custom(_, _)
        | TypeKind::Int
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
        | TypeKind::String
        | TypeKind::Identifier
        | TypeKind::RawPtr
        | TypeKind::Error
        | TypeKind::OneOf(_)
        | TypeKind::List(_)
        | TypeKind::Array(_, _)
        | TypeKind::Map(_, _)
        | TypeKind::Set(_)
        | TypeKind::Tuple(_)
        | TypeKind::Option(_)
        | TypeKind::Generic(_, _)
        | TypeKind::Function(_)
        | TypeKind::Meta(_) => None,
    }
}

/// A classification on its way out: the public class, or a managed value
/// that is the pointer to its own allocation, or to a box around an optional.
/// The difference decides whether an optional around it can be that pointer,
/// null when absent, and whether an aggregate can hold it as a counted word.
enum Verdict {
    Class(ValueClass),
    Pointer,
    /// An optional whose present value is a counted box: counted like any
    /// block, but null already means absent, so an optional around it is
    /// another box.
    BoxedOptional,
}

impl Verdict {
    fn into_class(self) -> ValueClass {
        match self {
            Verdict::Class(class) => class,
            Verdict::Pointer | Verdict::BoxedOptional => ValueClass::Managed,
        }
    }

    fn managed() -> Self {
        Verdict::Class(ValueClass::Managed)
    }
}

/// How a bare name is read where it is written.
#[derive(Clone, Copy)]
enum Names<'n, 'a> {
    /// In the body being laid out: a name it leaves open is that parameter.
    Body(&'a HashSet<String>),
    /// Inside a definition: its own parameters, bound to their arguments.
    Definition(&'n Frame<'n, 'a>),
}

impl<'n, 'a> Names<'n, 'a> {
    /// `Some` when `name` is a type parameter here, holding its argument
    /// when one was written.
    fn parameter(self, name: &str) -> Option<Option<Argument<'n, 'a>>> {
        match self {
            Names::Body(open) => open.contains(name).then_some(None),
            Names::Definition(frame) => frame
                .bindings
                .iter()
                .find(|binding| binding.parameter == name)
                .map(|binding| binding.argument),
        }
    }
}

/// A definition being read: its parameters bound to their arguments, and the
/// names its mention was written among.
///
/// Following `written_in` from a mention lists the definitions that mention
/// sits inside, so a struct or enum mentioned there by its own name holds
/// itself. An argument is read among the names it was written in, outside the
/// definition it is handed to, so `Pair<Pair<int, int>, int>` holds no cycle
/// while `struct Node: left Box2<Node>` does.
struct Frame<'n, 'a> {
    /// The struct or enum read, or `None` for an alias, which names another
    /// type and holds nothing itself.
    definition: Option<&'a str>,
    bindings: Vec<Binding<'n, 'a>>,
    written_in: Names<'n, 'a>,
}

/// A definition's type parameter and the argument it was written with.
#[derive(Clone, Copy)]
struct Binding<'n, 'a> {
    parameter: &'a str,
    argument: Option<Argument<'n, 'a>>,
}

/// A type as written, with the names it is read in.
#[derive(Clone, Copy)]
struct Argument<'n, 'a> {
    ty: &'a Type,
    is_nullable: bool,
    names: Names<'n, 'a>,
}

impl<'n, 'a> Argument<'n, 'a> {
    /// The argument `expression` spells, or `None` for a value argument.
    fn written(expression: &'a TypeArgument, names: Names<'n, 'a>) -> Option<Self> {
        let TypeArgKind::Type(ty, is_nullable) = &expression.node else {
            return None;
        };
        Some(Self {
            ty,
            is_nullable: *is_nullable,
            names,
        })
    }

    fn plain(ty: &'a Type, names: Names<'n, 'a>) -> Self {
        Self {
            ty,
            is_nullable: false,
            names,
        }
    }
}

/// The frame of `definition`, whose parameters are `generics`, written with
/// `args` in `names`.
fn bind<'n, 'a>(
    definition: Option<&'a str>,
    generics: Option<&'a [GenericDefinition]>,
    args: Option<&'a [TypeArgument]>,
    names: Names<'n, 'a>,
) -> Frame<'n, 'a> {
    let args = args.unwrap_or_default();
    let bindings = generics
        .unwrap_or_default()
        .iter()
        .enumerate()
        .map(|(position, generic)| Binding {
            parameter: generic.name.as_str(),
            argument: args
                .get(position)
                .and_then(|arg| Argument::written(arg, names)),
        })
        .collect();
    Frame {
        definition,
        bindings,
        written_in: names,
    }
}

struct Classifier<'a> {
    definitions: &'a HashMap<String, TypeDefinition>,
    aggregates: CountedAggregates,
    visits_left: u32,
    depth: u32,
    /// Whether a verdict so far was decided by an open parameter's word.
    read_open_parameter: bool,
    /// The structs and enums found to hold themselves through members held
    /// inline, by name. Each is a block at every mention, whichever member of
    /// the cycle the walk entered by.
    recursive: HashSet<&'a str>,
    /// Whether a bound stopped the walk somewhere. A type found past it may be
    /// judged otherwise on its own, so no aggregate around it is laid out
    /// inline.
    gave_up: bool,
}

impl<'a> Classifier<'a> {
    fn over(scope: LayoutScope<'a>) -> Self {
        Self {
            definitions: scope.definitions,
            aggregates: scope.aggregates,
            visits_left: VISIT_BUDGET,
            depth: 0,
            read_open_parameter: false,
            recursive: HashSet::new(),
            gave_up: false,
        }
    }

    /// Whether the struct or enum `name`, mentioned among `names`, holds
    /// itself. A mention inside its own definition closes a cycle, and every
    /// definition between the two is on it.
    fn is_recursive(&mut self, name: &'a str, names: Names<'_, 'a>) -> bool {
        let mut cycle = Vec::new();
        let mut enclosing = names;
        while let Names::Definition(frame) = enclosing {
            cycle.extend(frame.definition);
            if frame.definition == Some(name) {
                self.recursive.extend(cycle);
                return true;
            }
            enclosing = frame.written_in;
        }
        self.recursive.contains(name)
    }

    /// An open parameter's class: one uncounted word, whatever it is bound to.
    fn open_parameter(&mut self) -> Verdict {
        self.read_open_parameter = true;
        Verdict::Class(ValueClass::Word(WordRole::Parameter))
    }

    fn classify(&mut self, kind: &'a TypeKind, names: Names<'_, 'a>) -> Verdict {
        if self.visits_left == 0 || self.depth == DEPTH_LIMIT {
            self.gave_up = true;
            return Verdict::managed();
        }
        self.visits_left -= 1;
        self.depth += 1;
        let verdict = self.classify_kind(kind, names);
        self.depth -= 1;
        verdict
    }

    fn classify_kind(&mut self, kind: &'a TypeKind, names: Names<'_, 'a>) -> Verdict {
        match kind {
            TypeKind::Tuple(elements) => self.classify_tuple(elements, names),
            TypeKind::Option(payload) => self.classify_option(Argument::plain(payload, names)),
            TypeKind::Generic(name, _) => self.classify_parameter(names.parameter(name)),
            TypeKind::Custom(name, args) => self.classify_custom(kind, name, args, names),
            TypeKind::Void => Verdict::Class(ValueClass::Bitwise(ValueLayout::empty())),
            TypeKind::String
            | TypeKind::List(_)
            | TypeKind::Array(_, _)
            | TypeKind::Map(_, _)
            | TypeKind::Set(_)
            | TypeKind::Function(_) => Verdict::Pointer,
            TypeKind::Linear(_) | TypeKind::Result(_, _) | TypeKind::Future(_) => {
                Verdict::managed()
            }
            TypeKind::RawPtr
            | TypeKind::Identifier
            | TypeKind::Meta(_)
            | TypeKind::OneOf(_)
            | TypeKind::Error => Verdict::Class(ValueClass::Word(WordRole::Untracked)),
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
            | TypeKind::Boolean => match scalar_kind(kind) {
                Some(scalar) => Verdict::Class(ValueClass::Scalar(scalar)),
                None => Verdict::managed(),
            },
        }
    }

    fn classify_argument(&mut self, argument: Argument<'_, 'a>) -> Verdict {
        if argument.is_nullable {
            return self.classify_option(Argument {
                is_nullable: false,
                ..argument
            });
        }
        self.classify(&argument.ty.kind, argument.names)
    }

    /// A type parameter: its argument's class, or an open word.
    fn classify_parameter(&mut self, parameter: Option<Option<Argument<'_, 'a>>>) -> Verdict {
        match parameter {
            Some(Some(argument)) => self.classify_argument(argument),
            Some(None) | None => self.open_parameter(),
        }
    }

    fn classify_custom(
        &mut self,
        kind: &'a TypeKind,
        name: &'a str,
        args: &'a Option<Vec<TypeArgument>>,
        names: Names<'_, 'a>,
    ) -> Verdict {
        if args.is_none() {
            if let Some(parameter) = names.parameter(name) {
                return self.classify_parameter(Some(parameter));
            }
        }
        if let Some(dim) = vec_type_dim(kind) {
            return self.classify_vector(dim, args.as_deref(), names);
        }
        if let Some(component) = atomic_component(name, args.as_deref(), names) {
            return self.classify_argument(component);
        }
        if BuiltinCollectionKind::from_name(name).is_some() {
            return collection_verdict();
        }
        self.classify_definition(name, args.as_deref(), names)
    }

    fn classify_definition(
        &mut self,
        name: &'a str,
        args: Option<&'a [TypeArgument]>,
        names: Names<'_, 'a>,
    ) -> Verdict {
        match self.definitions.get(name) {
            Some(TypeDefinition::Struct(definition)) => {
                if self.is_recursive(name, names) {
                    return Verdict::Pointer;
                }
                let frame = bind(Some(name), definition.generics.as_deref(), args, names);
                self.classify_struct(name, definition, &frame)
            }
            Some(TypeDefinition::Enum(definition)) => {
                if has_drop_hook(name, self.definitions)
                    || supplies_own_equality(definition)
                    || is_generic_enum(definition)
                    || self.is_recursive(name, names)
                {
                    return Verdict::Pointer;
                }
                let frame = bind(Some(name), definition.generics.as_deref(), args, names);
                self.classify_enum(definition, &frame)
            }
            Some(TypeDefinition::Alias(alias)) => {
                let frame = bind(None, alias.generics.as_deref(), args, names);
                self.classify(&alias.template.kind, Names::Definition(&frame))
            }
            Some(TypeDefinition::Generic(_)) => self.open_parameter(),
            Some(TypeDefinition::Class(_) | TypeDefinition::Trait(_)) => Verdict::Pointer,
            None => Verdict::managed(),
        }
    }

    /// An enum without a drop hook: bitwise when every payload of every
    /// variant is, laid out as its tag and then one column per payload
    /// position, each overlaying what the variants store there.
    ///
    /// TODO: an enum with a counted payload is a block whichever way a
    /// program holds its counted aggregates. Releasing one in place reads its
    /// tag to tell which members of its columns are words, which no release
    /// plan spells yet.
    fn classify_enum(&mut self, definition: &'a EnumDefinition, frame: &Frame<'_, 'a>) -> Verdict {
        let mut columns: Vec<Vec<FieldRepr>> = Vec::new();
        let mut variants = Vec::with_capacity(definition.variants.len());
        for payloads in definition.variants.values() {
            let mut members = Vec::with_capacity(payloads.len());
            for (position, payload) in payloads.iter().enumerate() {
                let argument = Argument::plain(payload, Names::Definition(frame));
                let Some(repr) = self.bitwise_member_repr(argument) else {
                    return Verdict::Pointer;
                };
                if columns.len() == position {
                    columns.push(Vec::new());
                }
                members.push(overlay_member(&mut columns[position], repr));
            }
            variants.push(members);
        }
        let mut layout = LayoutBuilder::new(LayoutShape::Enum { variants });
        layout.push(FieldRepr::Scalar(ScalarKind::Signed(WORD_BYTES)));
        for members in columns {
            layout.push(FieldRepr::Overlay(members));
        }
        match layout.finish() {
            Some(layout) => Verdict::Class(ValueClass::Bitwise(layout)),
            None => Verdict::Pointer,
        }
    }

    /// How `argument` sits inside an enum's payload column, or `None` when it
    /// holds a counted member or cannot be held as bytes.
    fn bitwise_member_repr(&mut self, argument: Argument<'_, 'a>) -> Option<FieldRepr> {
        self.member_repr(argument)
            .filter(|repr| !repr.holds_counted())
    }

    /// A struct, which is its own block when a member turned out to lead back
    /// to it.
    fn classify_struct(
        &mut self,
        name: &'a str,
        definition: &'a StructDefinition,
        frame: &Frame<'_, 'a>,
    ) -> Verdict {
        let members = definition
            .fields
            .iter()
            .map(|(_, ty, _)| Some(Argument::plain(ty, Names::Definition(frame))))
            .collect();
        let verdict = self.classify_aggregate(members);
        if self.recursive.contains(name) {
            return Verdict::Pointer;
        }
        verdict
    }

    fn classify_tuple(&mut self, elements: &'a [TypeArgument], names: Names<'_, 'a>) -> Verdict {
        let members = elements
            .iter()
            .map(|element| Argument::written(element, names))
            .collect();
        self.classify_aggregate(members)
    }

    /// A struct or tuple: bitwise when every member is, held as the program
    /// holds its counted aggregates when every other member is a counted word
    /// or nests one, and its own allocation otherwise. `None` marks a member
    /// that is not a type.
    fn classify_aggregate(&mut self, members: Vec<Option<Argument<'_, 'a>>>) -> Verdict {
        let mut layout = LayoutBuilder::new(LayoutShape::Record);
        for member in members {
            let Some(repr) = member.and_then(|argument| self.member_repr(argument)) else {
                return Verdict::Pointer;
            };
            layout.push(repr);
        }
        self.held_as_bytes(layout).unwrap_or(Verdict::Pointer)
    }

    /// The class of a struct, tuple or optional laid out as `layout`, or
    /// `None` when it is not held as its bytes: it is past the size bound, or
    /// it holds a counted member found by a walk that stopped short.
    fn held_as_bytes(&self, layout: LayoutBuilder) -> Option<Verdict> {
        let layout = layout.finish()?;
        if !layout.holds_counted() {
            return Some(Verdict::Class(ValueClass::Bitwise(layout)));
        }
        (!self.gave_up).then_some(Verdict::Class(ValueClass::Inline(layout)))
    }

    /// How `argument` sits inside a value held as its bytes, or `None` when
    /// it cannot. A counted word sits inside one where the program holds its
    /// counted aggregates inline.
    ///
    /// TODO: a word no count is kept for (a raw pointer, an open type
    /// parameter) keeps the aggregate around it a block, though nothing but a
    /// member representation for it is missing.
    fn member_repr(&mut self, argument: Argument<'_, 'a>) -> Option<FieldRepr> {
        match self.classify_argument(argument) {
            Verdict::Class(ValueClass::Scalar(scalar)) => Some(FieldRepr::Scalar(scalar)),
            Verdict::Class(ValueClass::Bitwise(layout) | ValueClass::Inline(layout)) => {
                Some(FieldRepr::Value(layout))
            }
            Verdict::Class(ValueClass::Word(WordRole::NullablePointer))
            | Verdict::Pointer
            | Verdict::BoxedOptional => match self.aggregates {
                CountedAggregates::Blocks => None,
                CountedAggregates::Inline => Some(FieldRepr::Counted),
            },
            Verdict::Class(
                ValueClass::Word(WordRole::Parameter | WordRole::Untracked) | ValueClass::Managed,
            ) => None,
        }
    }

    /// A compiler-known vector of `dim` components, held as its components
    /// one after another when its component is a scalar; one whose component
    /// is a parameter left open is a counted struct, as any generic struct
    /// over that parameter is.
    fn classify_vector(
        &mut self,
        dim: u8,
        args: Option<&'a [TypeArgument]>,
        names: Names<'_, 'a>,
    ) -> Verdict {
        let component = args
            .and_then(<[TypeArgument]>::first)
            .and_then(|component| Argument::written(component, names));
        match component.map(|component| self.classify_argument(component)) {
            Some(Verdict::Class(ValueClass::Scalar(scalar))) => {
                Verdict::Class(ValueClass::Bitwise(vector_layout(dim, scalar)))
            }
            Some(Verdict::Class(
                ValueClass::Bitwise(_)
                | ValueClass::Inline(_)
                | ValueClass::Word(_)
                | ValueClass::Managed,
            ))
            | Some(Verdict::Pointer | Verdict::BoxedOptional)
            | None => Verdict::Pointer,
        }
    }

    /// An optional of `payload`: a tag followed by the payload when the
    /// payload is a scalar, a value or an open parameter's word; the payload's
    /// own pointer when it is one; and a boxed layer otherwise — over an
    /// optional held as a pointer, over an untracked word, and over managed
    /// kinds that are no pointer of their own.
    fn classify_option(&mut self, payload: Argument<'_, 'a>) -> Verdict {
        // An optional of nothing is the type an absent value is spelled at
        // before it meets a slot (see [`is_absent_placeholder`]). It keeps the
        // word every optional's slot reads as absent when null, whatever that
        // slot holds.
        if !payload.is_nullable && payload.ty.kind == TypeKind::Void {
            return Verdict::managed();
        }
        let payload_repr = match self.classify_argument(payload) {
            Verdict::Class(ValueClass::Scalar(scalar)) => FieldRepr::Scalar(scalar),
            Verdict::Class(ValueClass::Bitwise(layout) | ValueClass::Inline(layout)) => {
                FieldRepr::Value(layout)
            }
            // An open parameter is one uncounted word, whatever it is bound
            // to: its optional holds that word beside a tag, the way an
            // optional of `int` does.
            Verdict::Class(ValueClass::Word(WordRole::Parameter)) => {
                FieldRepr::Scalar(ScalarKind::Signed(WORD_BYTES))
            }
            Verdict::Pointer => return Verdict::Class(ValueClass::Word(WordRole::NullablePointer)),
            Verdict::Class(ValueClass::Word(WordRole::NullablePointer))
            | Verdict::BoxedOptional => return Verdict::BoxedOptional,
            Verdict::Class(ValueClass::Word(WordRole::Untracked) | ValueClass::Managed) => {
                return Verdict::managed()
            }
        };
        let mut layout = LayoutBuilder::new(LayoutShape::Optional);
        layout.push(FieldRepr::OptionTag);
        layout.push(payload_repr);
        self.held_as_bytes(layout).unwrap_or(Verdict::BoxedOptional)
    }
}

/// The layout of a vector of `dim` components of `component`, as WGSL lays
/// it out: the components one after another, aligned to two components for a
/// `vec2` and to four for a `vec3` or `vec4`. A `vec3` keeps its size of three
/// components, so a member after it fills its fourth slot and a collection
/// strides by [`ValueLayout::stride`], four components. The size is not
/// rounded up to the alignment, which is why this is built directly rather
/// than through [`LayoutBuilder`].
fn vector_layout(dim: u8, component: ScalarKind) -> ValueLayout {
    let bytes = component.size();
    let count = u32::from(dim);
    let aligned_components = if dim == 2 { 2 } else { 4 };
    ValueLayout {
        size: count * bytes,
        align: aligned_components * bytes,
        shape: LayoutShape::Record,
        fields: (0..count)
            .map(|index| ValueField {
                offset: index * bytes,
                repr: FieldRepr::Scalar(component),
            })
            .collect(),
    }
}

/// Whether `definition` declares type parameters.
///
/// TODO: a generic enum stays a counted allocation at every instantiation.
/// Its methods are not lowered at the instantiation their callers hold: a
/// `static fn` returning `Self` is one body shared by every instantiation,
/// whose result leaves the parameter open, and the enum's own name written
/// bare in a method's signature is not substituted with the instantiation the
/// way `Self` is. Holding `E<int>` as its bytes while those bodies hand over
/// a counted `E<T>` would meet one value in two representations. Both
/// lowering seams need the method bodies of a generic enum lowered at each
/// instantiation before this rule can go.
fn is_generic_enum(definition: &EnumDefinition) -> bool {
    definition
        .generics
        .as_ref()
        .is_some_and(|generics| !generics.is_empty())
}

/// Whether `definition` supplies its own `equals`, the method `==` on the
/// enum then calls rather than comparing payloads. Such an enum decides alone what equal means, which a
/// comparison of its bytes would bypass, so it stays counted and every `==`
/// reaching it calls that `equals`.
fn supplies_own_equality(definition: &EnumDefinition) -> bool {
    definition.methods.contains_key(EQUALS_METHOD_NAME)
}

/// The index of `repr` among the members of an enum column, added when no
/// variant stored it there before.
fn overlay_member(column: &mut Vec<FieldRepr>, repr: FieldRepr) -> usize {
    match column.iter().position(|member| *member == repr) {
        Some(index) => index,
        None => {
            column.push(repr);
            column.len() - 1
        }
    }
}

/// A built-in collection is its own counted allocation, named with its type
/// arguments or bare. The bare spelling is the receiver of the collection's
/// shared generic body, which is still the collection: a body that hands
/// `self` on (an iterator holding the set it walks) must retain it, so it is
/// counted like the spelled-out instance.
fn collection_verdict() -> Verdict {
    Verdict::Pointer
}

/// The component of the compiler-known atomic element type, which is held as
/// that component. A user type that only shares the name carries none.
fn atomic_component<'n, 'a>(
    name: &str,
    args: Option<&'a [TypeArgument]>,
    names: Names<'n, 'a>,
) -> Option<Argument<'n, 'a>> {
    if name != ATOMIC_TYPE_NAME {
        return None;
    }
    Argument::written(args?.first()?, names)
}

/// The scalar `kind` is, or `None` for every kind that is not one.
fn scalar_kind(kind: &TypeKind) -> Option<ScalarKind> {
    let scalar = match kind {
        TypeKind::I8 => ScalarKind::Signed(1),
        TypeKind::I16 => ScalarKind::Signed(2),
        TypeKind::I32 => ScalarKind::Signed(4),
        TypeKind::I64 => ScalarKind::Signed(8),
        TypeKind::I128 => ScalarKind::Signed(16),
        TypeKind::Int => ScalarKind::Signed(WORD_BYTES),
        TypeKind::U8 => ScalarKind::Unsigned(1),
        TypeKind::U16 => ScalarKind::Unsigned(2),
        TypeKind::U32 => ScalarKind::Unsigned(4),
        TypeKind::U64 => ScalarKind::Unsigned(8),
        TypeKind::U128 => ScalarKind::Unsigned(16),
        TypeKind::F16 => ScalarKind::Float(2),
        TypeKind::F32 => ScalarKind::Float(4),
        TypeKind::F64 => ScalarKind::Float(8),
        TypeKind::Float => ScalarKind::Float(WORD_BYTES),
        TypeKind::Boolean => ScalarKind::Boolean,
        TypeKind::String
        | TypeKind::Identifier
        | TypeKind::RawPtr
        | TypeKind::List(_)
        | TypeKind::Array(_, _)
        | TypeKind::Map(_, _)
        | TypeKind::Tuple(_)
        | TypeKind::Set(_)
        | TypeKind::Result(_, _)
        | TypeKind::Future(_)
        | TypeKind::Function(_)
        | TypeKind::Generic(_, _)
        | TypeKind::Custom(_, _)
        | TypeKind::Meta(_)
        | TypeKind::Option(_)
        | TypeKind::Void
        | TypeKind::Error
        | TypeKind::Linear(_)
        | TypeKind::OneOf(_) => return None,
    };
    Some(scalar)
}

impl ValueLayout {
    /// Whether a bitwise value laid out this way is held as its bytes rather
    /// than as a word (see [`held_value_layout`]): every one with bytes to
    /// hold.
    pub fn is_held_as_bytes(&self) -> bool {
        self.size > 0
    }

    /// The spacing between consecutive values laid out this way in a
    /// collection: the size rounded up to the alignment. A `Vec3<f32>` spans
    /// twelve bytes and strides by sixteen.
    pub fn stride(&self) -> u32 {
        self.size.next_multiple_of(self.align.max(1))
    }

    /// Whether this is the layout of an optional: its presence tag, then its
    /// payload.
    pub fn is_optional(&self) -> bool {
        self.shape == LayoutShape::Optional
    }

    /// The member a field projection numbered `index` reaches.
    ///
    /// A struct's or tuple's members are numbered as they are laid out, and
    /// so are an enum's: its tag, then its payload columns. An optional's tag
    /// is no member of its own: its one member, numbered 0, is the payload
    /// beside the tag.
    pub fn projected_field(&self, index: usize) -> Option<&ValueField> {
        match self.shape {
            LayoutShape::Optional => (index == 0).then(|| self.fields.get(1)).flatten(),
            LayoutShape::Record | LayoutShape::Enum { .. } => self.fields.get(index),
        }
    }

    /// Where payload field `field` of the variant numbered `variant` of an
    /// enum laid out this way sits, and the member of its column that
    /// variant stores there; `None` for a layout of no enum, or a variant or
    /// field it does not carry.
    pub fn variant_field(&self, variant: usize, field: usize) -> Option<(u32, &FieldRepr)> {
        let LayoutShape::Enum { variants } = &self.shape else {
            return None;
        };
        let member = *variants.get(variant)?.get(field)?;
        let column = self.fields.get(field + 1)?;
        let FieldRepr::Overlay(members) = &column.repr else {
            return None;
        };
        Some((column.offset, members.get(member)?))
    }

    /// Whether two values laid out this way are equal exactly when their
    /// bytes are: no member is a counted word, whose block decides, or a
    /// float, whose `-0.0` and `0.0` are equal and whose NaN equals nothing,
    /// no byte is padding, whose contents are unspecified, and no member is an enum's payload column, whose bytes
    /// past the field its variant wrote are no part of the value.
    pub fn is_compared_by_bytes(&self) -> bool {
        !self.holds_counted()
            && !self.holds_float()
            && !self.holds_overlay()
            && self.member_bytes() == self.size
    }

    /// Whether a counted word appears anywhere in this layout.
    pub fn holds_counted(&self) -> bool {
        self.fields.iter().any(|field| field.repr.holds_counted())
    }

    /// Whether a float appears anywhere in this layout.
    fn holds_float(&self) -> bool {
        self.fields.iter().any(|field| field.repr.holds_float())
    }

    /// Whether an enum payload column appears anywhere in this layout.
    fn holds_overlay(&self) -> bool {
        self.fields.iter().any(|field| field.repr.holds_overlay())
    }

    /// How many of this layout's bytes are members rather than padding.
    fn member_bytes(&self) -> u32 {
        self.fields
            .iter()
            .map(|field| match &field.repr {
                FieldRepr::Value(inner) => inner.member_bytes(),
                FieldRepr::Scalar(_)
                | FieldRepr::Counted
                | FieldRepr::OptionTag
                | FieldRepr::Overlay(_) => field.repr.size_and_align().0,
            })
            .sum()
    }

    /// The layout of a value with no members: nothing to read or write.
    fn empty() -> Self {
        Self {
            size: 0,
            align: 1,
            shape: LayoutShape::Record,
            fields: Vec::new(),
        }
    }
}

impl FieldRepr {
    /// Whether a counted word appears anywhere in this member.
    fn holds_counted(&self) -> bool {
        match self {
            FieldRepr::Counted => true,
            FieldRepr::Value(inner) => inner.holds_counted(),
            FieldRepr::Overlay(members) => members.iter().any(FieldRepr::holds_counted),
            FieldRepr::Scalar(_) | FieldRepr::OptionTag => false,
        }
    }

    /// Whether a float appears anywhere in this member.
    fn holds_float(&self) -> bool {
        match self {
            FieldRepr::Scalar(ScalarKind::Float(_)) => true,
            FieldRepr::Value(inner) => inner.holds_float(),
            FieldRepr::Overlay(members) => members.iter().any(FieldRepr::holds_float),
            FieldRepr::Scalar(
                ScalarKind::Signed(_) | ScalarKind::Unsigned(_) | ScalarKind::Boolean,
            )
            | FieldRepr::Counted
            | FieldRepr::OptionTag => false,
        }
    }

    /// Whether this member is, or nests, an enum payload column.
    fn holds_overlay(&self) -> bool {
        match self {
            FieldRepr::Overlay(_) => true,
            FieldRepr::Value(inner) => inner.holds_overlay(),
            FieldRepr::Scalar(_) | FieldRepr::Counted | FieldRepr::OptionTag => false,
        }
    }
}

/// Places members one after another, each at its natural alignment.
struct LayoutBuilder {
    end: u32,
    align: u32,
    shape: LayoutShape,
    fields: Vec<ValueField>,
}

impl LayoutBuilder {
    /// A builder of a value of `shape` with no members yet.
    fn new(shape: LayoutShape) -> Self {
        let empty = ValueLayout::empty();
        Self {
            end: empty.size,
            align: empty.align,
            shape,
            fields: empty.fields,
        }
    }

    fn push(&mut self, repr: FieldRepr) {
        let (size, align) = repr.size_and_align();
        let offset = align_up(self.end, align);
        self.end = offset.saturating_add(size);
        self.align = self.align.max(align);
        self.fields.push(ValueField { offset, repr });
    }

    /// The finished layout, or `None` past the size limit of a value held as
    /// its bytes.
    fn finish(self) -> Option<ValueLayout> {
        let size = align_up(self.end, self.align);
        let fits = usize::try_from(size).is_ok_and(|size| size <= AUTO_COPY_MAX_SIZE);
        fits.then_some(ValueLayout {
            size,
            align: self.align,
            shape: self.shape,
            fields: self.fields,
        })
    }
}

fn align_up(offset: u32, align: u32) -> u32 {
    offset.div_ceil(align.max(1)).saturating_mul(align.max(1))
}
