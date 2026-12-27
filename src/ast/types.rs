// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use crate::ast::bounds::Bounds;
use crate::ast::common::Parameter;
use crate::ast::expression::Expression;
use crate::ast::literal::{FloatLiteral, IntegerLiteral, Literal};
pub use crate::ast::type_arguments::TypeArgument;
use crate::ast::type_arguments::{argument_type, TypeArgKind};
use crate::error::syntax::Span;
use std::fmt;

/// Identifies a built-in collection type canonically.
///
/// Used to key the constructor dispatch table in
/// `mir::lowering::constructors::COLLECTION_CTORS`. Prefer
/// `TypeKind::as_builtin_collection()` over matching on raw class-name strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BuiltinCollectionKind {
    Array,
    List,
    Map,
    Set,
}

// TODO: the ordering, operator, equality and hashing traits below are still
// found by their names, while the copy trait is found by its `@copy_trait`
// marker. So a program's own trait that shares one of these names is taken
// for the standard library's. Missing: a marker for each on its
// standard-library declaration, recorded on the trait's definition.

/// Canonical name of the built-in `Comparable` trait, which a type implements
/// to say how its values sort.
///
/// Centralized so the type checker's ordering gate, the operator lowering
/// that calls the method, and the element comparator codegen registers all
/// name one trait.
pub const ORDERING_TRAIT_NAME: &str = "Comparable";

/// The trait whose `concat` answers `+`.
pub const ADDING_TRAIT_NAME: &str = "Addable";

/// The trait whose `repeat` answers `*`.
pub const REPEATING_TRAIT_NAME: &str = "Multiplicable";

/// The trait whose `equals` answers `==` and `!=`.
pub const EQUALITY_TRAIT_NAME: &str = "Equatable";

/// The trait whose `hash` places a value in a Set or a Map consistently with
/// its `equals`.
pub const HASHING_TRAIT_NAME: &str = "Hashable";

/// The method [`HASHING_TRAIT_NAME`] declares. Every type `==` compares
/// structurally answers it too, with a hash derived from the same parts.
pub const HASH_METHOD_NAME: &str = "hash";

/// The method [`ORDERING_TRAIT_NAME`] declares: it answers which of two values
/// sorts first, as a negative, zero or positive number.
pub const ORDERING_METHOD_NAME: &str = "compare";

/// The trait a type implements so `for x in a..b` can step through a range of
/// its values. It extends [`ORDERING_TRAIT_NAME`]: the loop asks the order to
/// know when it has reached the end, and [`SUCCESSOR_METHOD_NAME`] for the
/// value after the current one.
pub const STEPPING_TRAIT_NAME: &str = "Steppable";

/// The method [`STEPPING_TRAIT_NAME`] declares for the value one step after
/// the receiver.
pub const SUCCESSOR_METHOD_NAME: &str = "successor";

/// The method [`STEPPING_TRAIT_NAME`] declares for whether the receiver is a
/// value a range of its type can start or end at. A loop asks it of both
/// bounds before its first pass.
pub const STEPPABLE_METHOD_NAME: &str = "steppable";

/// The methods a `for` loop runs on a range's values when it steps through
/// them with the values' own methods: the order, the step, and whether a
/// bound can be stepped.
pub const STEPPING_METHOD_NAMES: [&str; 3] = [
    ORDERING_METHOD_NAME,
    SUCCESSOR_METHOD_NAME,
    STEPPABLE_METHOD_NAME,
];

/// Canonical name of the stdlib `Accelerable` capability trait.
///
/// The residency gate dispatches on this trait to decide whether a type may
/// back a `gpu let` / `gpu var` binding — it never matches a GPU-eligible type
/// name. Centralized so the gate and any future marshalling registry share one
/// spelling.
pub const ACCELERABLE_TRAIT_NAME: &str = "Accelerable";

/// Canonical name of the stdlib `Iterable<T>` trait.
///
/// Centralized so the for-loop type checker and MIR lowering share one
/// spelling for the trait name. Used to recognize both built-in iterables
/// (String, Range) and user-defined classes that implement the trait.
pub const ITERABLE_TRAIT_NAME: &str = "Iterable";

/// Canonical name of the stdlib `Indexed<T>` trait: a sequence read by
/// position, which a `for` loop walks from index 0 while the index is below
/// its `length()`, reading each element with `element_at`.
pub const INDEXED_TRAIT_NAME: &str = "Indexed";

/// Canonical name of the stdlib `Iterator<T>` trait: what an `Iterable`
/// value's `iterator()` is declared to return, handing out one element per
/// `next()`.
pub const ITERATOR_TRAIT_NAME: &str = "Iterator";

/// Canonical name of the stdlib `Entries<V>` trait: an iterator that has a
/// value for the element its `next` last returned, which a `for` loop's
/// second variable reads.
pub const ENTRIES_TRAIT_NAME: &str = "Entries";

/// The method an `Iterable` value hands out its iterator through.
pub const ITERATOR_METHOD_NAME: &str = "iterator";

/// The method an iterator hands out its next element through, `None` once
/// every element has been handed out.
pub const NEXT_METHOD_NAME: &str = "next";

/// The method an `Entries` iterator hands out the value of the element its
/// `next` last returned through.
pub const ENTRY_VALUE_METHOD_NAME: &str = "value";

/// The method an `Indexed` sequence reports how many elements it has through.
pub const LENGTH_METHOD_NAME: &str = "length";

/// The method an `Indexed` sequence reads the element at an index through.
pub const ELEMENT_AT_METHOD_NAME: &str = "element_at";

/// The methods an `Indexed` sequence is read by position through.
pub const POSITIONAL_METHOD_NAMES: [&str; 2] = [LENGTH_METHOD_NAME, ELEMENT_AT_METHOD_NAME];

/// Canonical class name for the built-in `Result<T, E>` sum type.
///
/// `TypeKind::Result(ok, err)` is normalized to
/// `TypeKind::Custom(RESULT_TYPE_NAME, [ok, err])` by `resolve_type_kind` in
/// the type checker; the factory uses the same name when producing already-
/// normalized Result types. Centralized here to keep the spelling in one place.
pub const RESULT_TYPE_NAME: &str = "Result";

/// Canonical class name for homogeneous tuples (`system.collections.tuple`).
///
/// A tuple's type is [`TypeKind::Tuple`]; the type checker gives a tuple whose
/// elements share one type the methods of `Tuple<T, Size>`, reached as
/// `TypeKind::Custom(TUPLE_TYPE_NAME, [elem_ty, length])`. Use
/// [`TypeKind::is_tuple`] to recognize both forms instead of string-matching
/// on this constant.
pub const TUPLE_TYPE_NAME: &str = "Tuple";

/// Canonical class name for the built-in `String` type when referred to by
/// class-method dispatch (e.g. `String_length`). The primitive form is
/// [`TypeKind::String`]; this constant is used for symbol mangling and
/// stdlib method-registry lookups.
pub const STRING_TYPE_NAME: &str = "String";

/// Name under which a value generic travels inside a type-substitution map.
///
/// A class may declare a parameter that stands for a value rather than a type
/// (`class Wrap<T, Size>`), and substitution carries one map. Wrapping the
/// value's expression as `Custom(VALUE_GENERIC_MARKER, [expr])` lets it ride in
/// that map without a second one threaded through every caller.
///
/// It names no type a reader can write, so it is never shown: a type carrying
/// one renders the value it stands for, and resolution returns it unchanged
/// rather than looking the name up.
pub const VALUE_GENERIC_MARKER: &str = "__value_generic__";

/// Maximum byte size for a type to qualify as auto-copy.
/// Types with all primitive/auto-copy fields and total size <= this are auto-copy.
pub const AUTO_COPY_MAX_SIZE: usize = 128;

/// Canonical method name a type defines to supply its own equality.
///
/// `==` and `!=` dispatch to this method when the receiver's type declares it,
/// in place of the comparison derived from the type's shape. Naming the method
/// rather than the trait that declares it is what keeps the compiler
/// independent of the standard library: a type opts in by defining the method,
/// not by being a type the compiler knows. Centralized so the type checker's
/// comparability rule and the lowering that dispatches agree on one spelling —
/// if they disagreed, a type could be judged comparable and then not dispatch.
pub const EQUALS_METHOD_NAME: &str = "equals";

/// The method a container's copy of a class element calls.
pub const CLONE_METHOD_NAME: &str = "clone";

/// Canonical spelling of the `Self` type keyword.
///
/// Inside a class or an enum, `Self` is that type. Inside a trait it is the
/// class implementing the trait: a type parameter every trait declares
/// without writing it, bounded by the trait, resolved as
/// `Generic("Self", implements <trait>)`. It is a keyword rather than a
/// declared type, so it never appears in `type_definitions`. Centralized so
/// that substitution and the reserved-name checks share one spelling.
pub const SELF_TYPE_NAME: &str = "Self";

/// Whether `kind` is a trait's `Self`, the type parameter standing for the
/// class implementing the trait.
pub fn is_trait_self(kind: &TypeKind) -> bool {
    matches!(kind, TypeKind::Generic(name, _) if name == SELF_TYPE_NAME)
}

/// The spelling a variant constructor gives a type parameter of its enum that
/// its payload leaves unbound: `Result.Err("x")` is a `Result<'T, String>`.
///
/// The parameter stands for a type the location the value is stored at
/// chooses. The leading quote makes it a spelling no identifier can take, so a
/// parameter of the same name that a calling body or a generic callee declares
/// never captures it.
pub fn open_argument_name(parameter: &str) -> String {
    format!("'{parameter}")
}

/// Whether `name` is the spelling [`open_argument_name`] gives an argument a
/// value leaves open.
pub fn is_open_argument(name: &str) -> bool {
    name.starts_with('\'')
}

/// The parameter `name` stands for, as a program writes it: `T` for the open
/// argument `'T` (see [`open_argument_name`]), and any other name unchanged.
pub fn parameter_written_as(name: &str) -> &str {
    name.strip_prefix('\'').unwrap_or(name)
}

/// Whether the type expression `expr` is written `Self`.
pub fn is_written_self(expr: &crate::ast::expression::Expression) -> bool {
    use crate::ast::expression::ExpressionKind;
    match &expr.node {
        ExpressionKind::Type(ty, _) => {
            matches!(&ty.kind, TypeKind::Custom(name, None) if name == SELF_TYPE_NAME)
        }
        ExpressionKind::Identifier(name, _) => name == SELF_TYPE_NAME,
        _ => false,
    }
}

/// Canonical name for the built-in `Linear<T>` ownership wrapper type.
///
/// `TypeKind::Linear(t)` is created by `resolve_builtin_type_alias` when
/// dispatching on the name "Linear". Centralized so type dispatch and
/// ownership checking share one spelling instead of scattering `"Linear"`
/// string literals across the compiler.
pub const LINEAR_TYPE_NAME: &str = "Linear";

/// The name binding range syntax to the struct it builds.
///
/// `a..b` and `a..=b` build a `Range<T>`, the generic struct the reserved
/// prelude declares (`system.range`). The compiler knows the struct by this
/// name. The positions and
/// types of its fields come from the declaration; their names are fixed by
/// the constants below, which range syntax fills.
pub const RANGE_TYPE_NAME: &str = "Range";

/// The field of `Range<T>` holding the first value a range covers.
pub const RANGE_START_FIELD: &str = "start";
/// The field of `Range<T>` holding the value a range stops at.
pub const RANGE_END_FIELD: &str = "end";
/// The field of `Range<T>` saying whether the range covers its end.
pub const RANGE_INCLUSIVE_FIELD: &str = "inclusive";

/// Whether `name` is the name range syntax binds to.
///
/// Every stage asks these helpers rather than comparing names, so the
/// spelling lives here alone.
pub fn is_range_type_name(name: &str) -> bool {
    name == RANGE_TYPE_NAME
}

/// The element type expression of `kind` when it is `Range<T>`.
pub fn range_element_expression(kind: &TypeKind) -> Option<&TypeArgument> {
    let TypeKind::Custom(name, Some(args)) = kind else {
        return None;
    };
    (name == RANGE_TYPE_NAME).then(|| args.first())?
}

/// The range type `Range<T>` over the element type expression `element`.
pub fn range_type_kind(element: TypeArgument) -> TypeKind {
    TypeKind::Custom(RANGE_TYPE_NAME.to_string(), Some(vec![element]))
}

/// Lowercase collection-type aliases accepted by `resolve_builtin_type_alias`
/// alongside the capitalized canonical names. Centralized here so alias
/// dispatch shares one spelling instead of scattering string literals through
/// the type checker.
pub const LIST_LOWERCASE_ALIAS: &str = "list";
pub const SET_LOWERCASE_ALIAS: &str = "set";

/// Canonical class name for the compiler-builtin `Dim3` struct used in GPU
/// kernel context fields.
pub const DIM3_TYPE_NAME: &str = "Dim3";

/// Canonical class name for the compiler-builtin `Vec2<T>` generic vector type.
pub const VEC2_TYPE_NAME: &str = "Vec2";

/// Canonical class name for the compiler-builtin `Vec3<T>` generic vector type.
pub const VEC3_TYPE_NAME: &str = "Vec3";

/// Canonical class name for the compiler-builtin `Vec4<T>` generic vector type.
pub const VEC4_TYPE_NAME: &str = "Vec4";

/// Canonical class name for the compiler-builtin `Atomic<T>` generic atomic type.
/// Used to recognize atomic values in GPU kernels (GPU-only; CPU references are errors).
pub const ATOMIC_TYPE_NAME: &str = "Atomic";

/// Canonical class name for the compiler-builtin `GpuContext` struct made
/// available inside `gpu fn` bodies.
pub const GPU_CONTEXT_TYPE_NAME: &str = "GpuContext";

/// Canonical class name for the compiler-builtin `WarpContext` struct containing
/// subgroup (warp) operations (size, lane_id, shuffle_down).
pub const WARP_CONTEXT_TYPE_NAME: &str = "WarpContext";

/// The most lanes a subgroup has on any device WebGPU runs on. A shuffle
/// offset must be below it, or no lane is that far down from another.
pub const MAX_SUBGROUP_LANES: i128 = 128;

/// The refusal of `kernel.warp.shuffle_down` by `offset`, which is negative or
/// reaches past every subgroup.
pub fn shuffle_offset_past_every_subgroup(offset: i128) -> String {
    format!(
        "shuffle offset {offset} is outside the largest subgroup a device has: an offset runs \
         from 0 to {}",
        MAX_SUBGROUP_LANES - 1
    )
}

/// Canonical class name for the opaque `Kernel` handle returned by `gpu fn`s.
pub const KERNEL_TYPE_NAME: &str = "Kernel";

/// Canonical implicit identifier bound to the kernel context inside `gpu fn`
/// bodies. Exposes `thread_idx` / `block_idx` / `block_dim` / `grid_dim` /
/// `global_idx`.
pub const KERNEL_CONTEXT_IDENT: &str = "kernel";

/// Deprecated spelling of [`KERNEL_CONTEXT_IDENT`]. Still bound for one release
/// so existing kernels keep compiling; every use emits a rename diagnostic.
pub const GPU_CONTEXT_DEPRECATED_IDENT: &str = "gpu_context";

/// Canonical class name for the compiler-builtin `FrameInput` struct made
/// available inside `gpu frame` bodies. Exposes per-frame host input read
/// from a uniform block written by the host each frame.
pub const FRAME_INPUT_TYPE_NAME: &str = "FrameInput";

/// Canonical implicit identifier bound to the per-frame input context inside
/// a `gpu frame` body. Exposes `time`/`dt`/`index`/`mouse_x`/`mouse_y`/
/// `mouse_down`/`drag_dx`/`drag_dy`/`wheel`/`clicked`/`double_clicked`/
/// `move_x`/`move_y`.
pub const FRAME_INPUT_IDENT: &str = "frame";

/// Descriptor for a single frame input field.
#[derive(Debug, Clone, Copy)]
pub struct FrameInputFieldDef {
    pub name: &'static str,
    pub kind: FrameFieldKind,
}

/// Discriminates the wire type of a frame input field in the uniform buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameFieldKind {
    F32,
    Int,
    Bool,
}

/// Canonical descriptor of the frame input fields, ordered as they appear
/// in the uniform block (offsets from 0, one 4-byte slot each). Single source of truth for:
/// - Type checker builtin FrameInput struct field definitions
/// - MIR lowering parameter registration (f0..fN)
/// - WGSL manifest emission (buffer layout)
pub const FRAME_INPUT_FIELDS: &[FrameInputFieldDef] = &[
    FrameInputFieldDef {
        name: "time",
        kind: FrameFieldKind::F32,
    },
    FrameInputFieldDef {
        name: "dt",
        kind: FrameFieldKind::F32,
    },
    FrameInputFieldDef {
        name: "index",
        kind: FrameFieldKind::Int,
    },
    FrameInputFieldDef {
        name: "mouse_x",
        kind: FrameFieldKind::F32,
    },
    FrameInputFieldDef {
        name: "mouse_y",
        kind: FrameFieldKind::F32,
    },
    FrameInputFieldDef {
        name: "mouse_down",
        kind: FrameFieldKind::Bool,
    },
    FrameInputFieldDef {
        name: "drag_dx",
        kind: FrameFieldKind::F32,
    },
    FrameInputFieldDef {
        name: "drag_dy",
        kind: FrameFieldKind::F32,
    },
    FrameInputFieldDef {
        name: "wheel",
        kind: FrameFieldKind::F32,
    },
    FrameInputFieldDef {
        name: "clicked",
        kind: FrameFieldKind::Bool,
    },
    FrameInputFieldDef {
        name: "double_clicked",
        kind: FrameFieldKind::Bool,
    },
    // Per-frame pointer displacement in normalized canvas units, reported on any
    // pointer move (hover or drag) and cleared each frame — unlike `drag_*`,
    // which only accumulate while a button is held. Lets a demo react to a bare
    // hover (e.g. the fluid injects dye where the pointer sweeps).
    FrameInputFieldDef {
        name: "move_x",
        kind: FrameFieldKind::F32,
    },
    FrameInputFieldDef {
        name: "move_y",
        kind: FrameFieldKind::F32,
    },
    // True whenever the pointer is over the canvas, whether or not a button is
    // held — set on pointer enter/move, cleared on leave. Lets a demo react to a
    // bare hover (e.g. a particle field that swirls toward the cursor) instead of
    // gating interaction on a held click via `mouse_down`.
    FrameInputFieldDef {
        name: "hovering",
        kind: FrameFieldKind::Bool,
    },
];

/// The two key sets a `gpu frame` pass asks about, each a method of the frame
/// taking a variant of the enum marked `@frame_key`. A pass that asks about
/// either carries both after [`FRAME_INPUT_FIELDS`], as 32-bit words of bits
/// numbered by the variants' positions: the held words first, then the
/// pressed ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameKeySet {
    /// `frame.key_down(k)`: the key is held.
    Down,
    /// `frame.key_pressed(k)`: the key went down since the previous frame.
    Pressed,
}

impl FrameKeySet {
    /// Both sets, in the order their words follow the frame inputs.
    pub const ALL: [FrameKeySet; 2] = [FrameKeySet::Down, FrameKeySet::Pressed];

    /// The frame method asking about this set.
    pub fn method_name(self) -> &'static str {
        match self {
            FrameKeySet::Down => "key_down",
            FrameKeySet::Pressed => "key_pressed",
        }
    }

    /// The set the frame method `name` asks about, if it asks about one.
    pub fn from_method_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|set| set.method_name() == name)
    }

    /// The name word `word` of this set goes by in the frame's input layout
    /// (`key_down0`, `key_pressed1`).
    pub fn word_name(self, word: u32) -> String {
        format!("{}{word}", self.method_name())
    }

    /// The reserved variable_map key the kernel parameter carrying word
    /// `word` of this set is bound under; like [`frame_input_param_key`], no
    /// Miri identifier can spell it.
    pub fn word_param_key(self, word: u32) -> String {
        format!("$frame${}", self.word_name(word))
    }
}

/// How many 32-bit words each key set takes for an enum of `variants` keys.
pub fn frame_key_words(variants: usize) -> u32 {
    u32::try_from(variants.div_ceil(32)).unwrap_or(u32::MAX)
}

/// Returns the reserved variable_map key for frame input parameter `idx`.
/// Uses a prefix that cannot be a valid Miri identifier (contains `$`) to prevent
/// collision with user-captured variables.
pub fn frame_input_param_key(idx: usize) -> String {
    format!("$frame${}", idx)
}

impl BuiltinCollectionKind {
    /// Returns the `BuiltinCollectionKind` for a class name, or `None` if the
    /// name does not match a built-in collection.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "Array" => Some(Self::Array),
            "List" => Some(Self::List),
            "Map" => Some(Self::Map),
            "Set" => Some(Self::Set),
            _ => None,
        }
    }

    /// Returns the canonical class name for this built-in collection kind.
    ///
    /// This is the reverse of [`from_name`]: the returned string is the single
    /// authoritative spelling used everywhere the compiler needs the class name
    /// as a string (e.g. for method-dispatch mangling or registry look-ups).
    pub fn name(self) -> &'static str {
        match self {
            Self::Array => "Array",
            Self::List => "List",
            Self::Map => "Map",
            Self::Set => "Set",
        }
    }
}

/// Canonical mapping from a primitive type's source spelling to its `TypeKind`.
///
/// This is the single source of truth for the primitive-name table shared by
/// the parser (`type_name_to_type`), collection element-type resolution
/// (`resolve_element_type_kind`), and GPU buffer-init scalar inference. Any
/// caller that needs "does this identifier name a primitive scalar/string type"
/// routes here rather than re-listing the names.
pub fn primitive_type_kind(name: &str) -> Option<TypeKind> {
    let kind = match name {
        "int" => TypeKind::Int,
        "i8" => TypeKind::I8,
        "i16" => TypeKind::I16,
        "i32" => TypeKind::I32,
        "i64" => TypeKind::I64,
        "i128" => TypeKind::I128,
        "u8" => TypeKind::U8,
        "u16" => TypeKind::U16,
        "u32" => TypeKind::U32,
        "u64" => TypeKind::U64,
        "u128" => TypeKind::U128,
        "float" => TypeKind::Float,
        "f16" => TypeKind::F16,
        "f32" => TypeKind::F32,
        "f64" => TypeKind::F64,
        "bool" => TypeKind::Boolean,
        "RawPtr" => TypeKind::RawPtr,
        n if n == STRING_TYPE_NAME => TypeKind::String,
        _ => return None,
    };
    Some(kind)
}

/// The kind of type a type argument names: the type it was written as, or a
/// primitive a bare name spells.
///
/// Used to validate collection element types without requiring a full type
/// resolution pass. Returns `None` for any other value.
pub fn resolve_element_type_kind(argument: &TypeArgument) -> Option<TypeKind> {
    match &argument.node {
        TypeArgKind::Type(inner, _) => Some(inner.kind.clone()),
        TypeArgKind::Value(crate::ast::type_arguments::ValueArg::Name(name)) => {
            primitive_type_kind(name)
        }
        TypeArgKind::Value(_) => None,
    }
}

/// Data for a function type, boxed to reduce `TypeKind` enum size.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FunctionTypeData {
    pub generics: Option<Vec<Expression>>,
    pub params: Vec<Parameter>,
    pub return_type: Option<Box<Expression>>,
}

/// Represents a type expression
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Type {
    pub kind: TypeKind,
    pub span: Span,
}

impl Type {
    pub fn new(kind: TypeKind, span: Span) -> Self {
        Self { kind, span }
    }

    /// Returns true if this type has Copy semantics (can be duplicated without invalidating source).
    /// Primitive types (integers, floats, booleans) are Copy.
    /// Complex types (strings, lists, maps, custom types) require Move.
    pub fn is_copy(&self) -> bool {
        self.kind.is_copy()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TypeKind {
    /// System-dependent arbitrary precision integer (int32 or int64).
    Int,
    /// 8-bit signed integer.
    I8,
    /// 16-bit signed integer.
    I16,
    /// 32-bit signed integer.
    I32,
    /// 64-bit signed integer.
    I64,
    /// 128-bit signed integer.
    I128,
    /// 8-bit unsigned integer.
    U8,
    /// 16-bit unsigned integer.
    U16,
    /// 32-bit unsigned integer.
    U32,
    /// 64-bit unsigned integer.
    U64,
    /// 128-bit unsigned integer.
    U128,
    /// Arbitrary precision float.
    Float,
    /// 16-bit floating point.
    ///
    /// Storage/arithmetic scalar for GPU kernels only (WGSL `f16`). There is no
    /// CPU representation: the Cranelift backend has no `f16`, so a half-precision
    /// value never materializes on the host path — it exists solely as a
    /// device-buffer element and kernel-body scalar.
    F16,
    /// 32-bit floating point.
    F32,
    /// 64-bit floating point.
    F64,
    /// String type.
    ///
    /// Displayed as `"String"` (capital) to match the canonical stdlib class
    /// spelling used in type-checker error messages and MIR dispatch.
    String,
    /// Boolean type.
    Boolean,
    /// Identifier type (internal, used for function/type references in MIR).
    Identifier,
    /// Raw pointer type (platform-width, opaque).
    ///
    /// Used in runtime/intrinsic function declarations and private class
    /// fields for type-erased FFI. Maps to the target's pointer width
    /// (e.g., I64 on 64-bit, I32 on 32-bit).
    RawPtr,
    /// List type (e.g., `[i32]`).
    ///
    /// **Parser-only variant.** Normalized to `TypeKind::Custom("List", [T])`
    /// by [`crate::ast::normalize`] before any downstream compiler phase sees it.
    List(Box<TypeArgument>),
    /// Array type (e.g., `[i32; 4]`).
    ///
    /// **Parser-only variant.** Normalized to `TypeKind::Custom("Array", [T, N])`
    /// by [`crate::ast::normalize`] before any downstream compiler phase sees it.
    Array(Box<TypeArgument>, Box<TypeArgument>),
    /// Map type (e.g., `{string: i32}`).
    ///
    /// **Parser-only variant.** Normalized to `TypeKind::Custom("Map", [K, V])`
    /// by [`crate::ast::normalize`] before any downstream compiler phase sees it.
    Map(Box<TypeArgument>, Box<TypeArgument>),
    /// Tuple type (e.g., `(i32, string)`).
    Tuple(Vec<TypeArgument>),
    /// Set type (e.g., `{i32}`).
    ///
    /// **Parser-only variant.** Normalized to `TypeKind::Custom("Set", [T])`
    /// by [`crate::ast::normalize`] before any downstream compiler phase sees it.
    Set(Box<TypeArgument>),
    /// Result type (e.g., `result<i32, string>`).
    Result(Box<TypeArgument>, Box<TypeArgument>),
    /// Future type (e.g., `future<i32>`).
    Future(Box<TypeArgument>),
    /// Function type (e.g., `fn<T>(x int) float`). Boxed to reduce enum size.
    Function(Box<FunctionTypeData>),

    /// A type parameter, with the bounds it declares (e.g., `T implements
    /// Comparable and Hashable`).
    Generic(String, Bounds),

    /// Custom type (e.g., struct name).
    Custom(String, Option<Vec<TypeArgument>>),
    /// Metatype (type of a type).
    Meta(Box<Type>),
    /// An optional: `T?`, which is the standard library's enum marked
    /// `@optional`, written short. Every spelling of it (`T?`, `Option<T>`)
    /// is this one variant once the type checker has resolved it; the
    /// marked declaration supplies its members and variants, and its layout
    /// is decided by the payload.
    Option(Box<Type>),
    /// Void type.
    Void,
    /// Error type (for type checking).
    Error,
    /// Linear type wrapper (explicit ownership).
    Linear(Box<Type>),
    /// A type set (e.g., `f32 or float`): any one of its member types.
    ///
    /// A set is a bound, never the type of a value. It is written as the
    /// target of a `type` declaration (`type Real is f32 or float`) or after
    /// `is` in a type parameter (`<T is f32 or float>`), and a type parameter
    /// bounded by it is bound to exactly one member at each call. The type
    /// checker refuses it in every value position, so no later phase sees it.
    OneOf(Vec<TypeArgument>),
}

/// Represents a type declaration kind
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TypeDeclarationKind {
    None,
    Is,
    Extends,
    Implements,
    Includes,
}

impl TypeKind {
    /// Returns true if this type kind has Copy semantics.
    /// Primitive types (integers, floats, booleans, void) are Copy.
    /// Complex types (strings, lists, maps, custom types) require Move.
    pub fn is_copy(&self) -> bool {
        match self {
            // Primitives are Copy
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
            | TypeKind::Void
            | TypeKind::Error => true,
            // Linear types are never Copy
            TypeKind::Linear(_) => false,
            // Complex types require Move
            TypeKind::String
            | TypeKind::List(_)
            | TypeKind::Array(_, _)
            | TypeKind::Map(_, _)
            | TypeKind::Set(_)
            | TypeKind::Result(_, _)
            | TypeKind::Future(_)
            | TypeKind::Function(_)
            | TypeKind::Generic(_, _)
            | TypeKind::OneOf(_)
            | TypeKind::Custom(_, _)
            | TypeKind::Meta(_) => false,
            // Option: inherits from inner type
            TypeKind::Option(inner) => inner.kind.is_copy(),
            // Without resolved element types we cannot prove Copy for a tuple,
            // so default to Move. RC insertion then inserts the IncRef/DecRef pair;
            // callers with resolved element types can override per-element.
            TypeKind::Tuple(_) => false,
        }
    }

    /// Returns true for either the canonical heterogeneous tuple
    /// (`TypeKind::Tuple(...)`) or the post-normalization homogeneous form
    /// (`TypeKind::Custom(TUPLE_TYPE_NAME, ...)`). Centralizing this check
    /// keeps the `"Tuple"` spelling out of downstream dispatch logic.
    pub fn is_tuple(&self) -> bool {
        match self {
            TypeKind::Tuple(_) => true,
            TypeKind::Custom(name, _) => name == TUPLE_TYPE_NAME,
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
            | TypeKind::String
            | TypeKind::Boolean
            | TypeKind::Identifier
            | TypeKind::RawPtr
            | TypeKind::List(_)
            | TypeKind::Array(_, _)
            | TypeKind::Map(_, _)
            | TypeKind::Set(_)
            | TypeKind::Result(_, _)
            | TypeKind::Future(_)
            | TypeKind::Function(_)
            | TypeKind::Generic(_, _)
            | TypeKind::OneOf(_)
            | TypeKind::Meta(_)
            | TypeKind::Option(_)
            | TypeKind::Linear(_)
            | TypeKind::Void
            | TypeKind::Error => false,
        }
    }

    /// The element type of a sequence, for either the canonical variant
    /// (`TypeKind::List(...)`) or a class reference (`TypeKind::Custom("List",
    /// Some([...]))`). `None` for every other type, and for a collection written
    /// without its type argument — the unresolved self-reference a stdlib class
    /// body uses, which names no element.
    pub fn sequence_element_kind(&self) -> Option<&TypeKind> {
        let element = match self {
            TypeKind::List(expr) | TypeKind::Array(expr, _) => expr,
            TypeKind::Custom(name, Some(args)) => match BuiltinCollectionKind::from_name(name) {
                Some(BuiltinCollectionKind::List | BuiltinCollectionKind::Array) => args.first()?,
                Some(BuiltinCollectionKind::Map | BuiltinCollectionKind::Set) | None => {
                    return None
                }
            },
            TypeKind::Custom(_, None)
            | TypeKind::Map(_, _)
            | TypeKind::Set(_)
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
            | TypeKind::String
            | TypeKind::Boolean
            | TypeKind::Identifier
            | TypeKind::RawPtr
            | TypeKind::Tuple(_)
            | TypeKind::OneOf(_)
            | TypeKind::Result(_, _)
            | TypeKind::Future(_)
            | TypeKind::Function(_)
            | TypeKind::Generic(_, _)
            | TypeKind::Meta(_)
            | TypeKind::Option(_)
            | TypeKind::Linear(_)
            | TypeKind::Void
            | TypeKind::Error => return None,
        };
        Some(&crate::ast::type_arguments::argument_type(element)?.kind)
    }

    /// [`TypeKind::sequence_element_kind`], to rewrite in place.
    pub fn sequence_element_kind_mut(&mut self) -> Option<&mut TypeKind> {
        self.sequence_element_kind()?;
        let element = if let TypeKind::List(element) | TypeKind::Array(element, _) = self {
            element
        } else if let TypeKind::Custom(_, Some(arguments)) = self {
            arguments.first_mut()?
        } else {
            return None;
        };
        Some(&mut crate::ast::type_arguments::argument_type_mut(element)?.kind)
    }

    /// Returns the `BuiltinCollectionKind` if this type is a built-in collection,
    /// for either the canonical variant (`TypeKind::List(...)`) or a class reference
    /// (`TypeKind::Custom("List", ...)`).  Returns `None` for all other types.
    pub fn as_builtin_collection(&self) -> Option<BuiltinCollectionKind> {
        match self {
            TypeKind::Array(_, _) => Some(BuiltinCollectionKind::Array),
            TypeKind::List(_) => Some(BuiltinCollectionKind::List),
            TypeKind::Map(_, _) => Some(BuiltinCollectionKind::Map),
            TypeKind::Set(_) => Some(BuiltinCollectionKind::Set),
            TypeKind::Custom(name, _) => BuiltinCollectionKind::from_name(name),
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
            | TypeKind::String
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
            | TypeKind::Linear(_)
            | TypeKind::Void
            | TypeKind::Error => None,
        }
    }
}

/// The compiler's internal rendering of a type (`List(int)`), which MIR text,
/// snapshots and symbol tables read. A message to a reader spells a type as a
/// program writes it, through [`crate::ast::formatter::types::type_text`].
impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.kind)
    }
}

impl fmt::Display for TypeKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TypeKind::Int => f.write_str("int"),
            TypeKind::I8 => f.write_str("i8"),
            TypeKind::I16 => f.write_str("i16"),
            TypeKind::I32 => f.write_str("i32"),
            TypeKind::I64 => f.write_str("i64"),
            TypeKind::I128 => f.write_str("i128"),
            TypeKind::U8 => f.write_str("u8"),
            TypeKind::U16 => f.write_str("u16"),
            TypeKind::U32 => f.write_str("u32"),
            TypeKind::U64 => f.write_str("u64"),
            TypeKind::U128 => f.write_str("u128"),
            TypeKind::Float => f.write_str("float"),
            TypeKind::F16 => f.write_str("f16"),
            TypeKind::F32 => f.write_str("f32"),
            TypeKind::F64 => f.write_str("f64"),
            TypeKind::String => f.write_str("String"),
            TypeKind::Boolean => f.write_str("bool"),
            TypeKind::Identifier => f.write_str("identifier"),
            TypeKind::RawPtr => f.write_str("RawPtr"),
            TypeKind::Void => f.write_str("void"),
            TypeKind::Error => f.write_str("error"),
            TypeKind::List(inner) => write!(f, "List({})", inner.node),
            TypeKind::Array(inner, size) => write!(f, "Array({}, {})", inner.node, size.node),
            TypeKind::Map(k, v) => write!(f, "Map({}, {})", k.node, v.node),
            TypeKind::Set(inner) => write!(f, "Set({})", inner.node),
            TypeKind::Result(ok, err) => write!(f, "Result({}, {})", ok.node, err.node),
            TypeKind::Future(inner) => write!(f, "Future({})", inner.node),
            TypeKind::Meta(inner) => write!(f, "meta({})", inner),
            TypeKind::Option(inner) => write!(f, "{}?", inner),
            TypeKind::Linear(inner) => write!(f, "linear({})", inner),
            TypeKind::Generic(name, _) => f.write_str(parameter_written_as(name)),
            TypeKind::Tuple(elements) => fmt_tuple(f, elements),
            TypeKind::OneOf(members) => fmt_one_of(f, members),
            TypeKind::Function(func) => fmt_function(f, func),
            TypeKind::Custom(name, args) => fmt_custom(f, name, args.as_deref()),
        }
    }
}

fn fmt_tuple(f: &mut fmt::Formatter<'_>, elements: &[TypeArgument]) -> fmt::Result {
    f.write_str("Tuple(")?;
    if let Some((first, rest)) = elements.split_first() {
        write!(f, "{}", first.node)?;
        for e in rest {
            write!(f, ", {}", e.node)?;
        }
    }
    f.write_str(")")
}

/// `A or B or C`: a type set spelled as it is written.
fn fmt_one_of(f: &mut fmt::Formatter<'_>, members: &[TypeArgument]) -> fmt::Result {
    if let Some((first, rest)) = members.split_first() {
        write!(f, "{}", first.node)?;
        for member in rest {
            write!(f, " or {}", member.node)?;
        }
    }
    Ok(())
}

fn fmt_function(f: &mut fmt::Formatter<'_>, func: &FunctionTypeData) -> fmt::Result {
    f.write_str("Function(")?;
    if let Some((first, rest)) = func.params.split_first() {
        write!(f, "{}", first.typ.node)?;
        for p in rest {
            write!(f, ", {}", p.typ.node)?;
        }
    }
    f.write_str(")")?;
    if let Some(ret) = &func.return_type {
        write!(f, " -> {}", ret.node)?;
    }
    Ok(())
}

fn fmt_custom(
    f: &mut fmt::Formatter<'_>,
    name: &str,
    args: Option<&[TypeArgument]>,
) -> fmt::Result {
    // A value generic stands for the value it wraps, and its marker names no
    // type anyone wrote. Showing the marker would put a compiler-internal name
    // in front of a reader who asked about their own `Wrap<int, 3>`.
    if name == VALUE_GENERIC_MARKER {
        if let Some([value]) = args {
            return write!(f, "{}", value.node);
        }
    }
    // A type another module keeps private is shown by the name its
    // declaration writes, which is the name the reader knows it by.
    f.write_str(crate::ast::type_identity::source_name(name))?;
    let Some(args) = args else { return Ok(()) };
    let (open, close) = if BuiltinCollectionKind::from_name(name).is_some() {
        ('(', ')')
    } else {
        ('<', '>')
    };
    write!(f, "{}", open)?;
    if let Some((first, rest)) = args.split_first() {
        write!(f, "{}", first.node)?;
        for arg in rest {
            write!(f, ", {}", arg.node)?;
        }
    }
    write!(f, "{}", close)
}

/// Returns the dimension (2, 3, or 4) of a compiler-known vector type name,
/// or `None` if the name is not a vector type.
///
/// Used to canonically recognize Vec2, Vec3, and Vec4 without string literals
/// scattered across the compiler. The constants [`VEC2_TYPE_NAME`], [`VEC3_TYPE_NAME`],
/// and [`VEC4_TYPE_NAME`] are the single source of truth.
pub fn vec_dim(name: &str) -> Option<u8> {
    match name {
        VEC2_TYPE_NAME => Some(2),
        VEC3_TYPE_NAME => Some(3),
        VEC4_TYPE_NAME => Some(4),
        _ => None,
    }
}

/// Returns the dimension (2, 3, or 4) of a compiler-known vector type as
/// written, or `None` when the type is not one.
///
/// A compiler-known vector is generic over its component and is always written
/// with it (`Vec2<f32>`): the component decides the type's width, so a spelling
/// that omits it names nothing the compiler can lay out as a vector. A
/// declaration that reuses one of these names for an ordinary type therefore
/// keeps ordinary struct behavior — laid out from its own fields — instead of
/// silently inheriting vector treatment.
pub fn vec_type_dim(kind: &TypeKind) -> Option<u8> {
    let TypeKind::Custom(name, type_args) = kind else {
        return None;
    };
    written_vec_dim(name, type_args.as_deref())
}

/// [`vec_type_dim`] for a type written as `name` with `type_args`.
pub fn written_vec_dim(name: &str, type_args: Option<&[TypeArgument]>) -> Option<u8> {
    if !names_a_component(type_args) {
        return None;
    }
    vec_dim(name)
}

/// Whether a type-argument list opens with a type — the form a compiler-known
/// inline value type is always written in. A value-generic argument carries a
/// literal instead and names no component.
fn names_a_component(type_args: Option<&[TypeArgument]>) -> bool {
    matches!(
        type_args.and_then(|args| args.first()).map(|arg| &arg.node),
        Some(TypeArgKind::Type(_, _))
    )
}

/// Whether `kind` is one of the compiler's GPU launch-context types (`Dim3`,
/// `GpuContext`, `Kernel`, `FrameInput`), which device code reads and the
/// device provides.
pub fn is_gpu_context_type(kind: &TypeKind) -> bool {
    let TypeKind::Custom(name, _) = kind else {
        return false;
    };
    [
        DIM3_TYPE_NAME,
        GPU_CONTEXT_TYPE_NAME,
        KERNEL_TYPE_NAME,
        FRAME_INPUT_TYPE_NAME,
    ]
    .contains(&name.as_str())
}

/// Returns `Some(&T)` if `args` represents a single-parameter generic list for
/// `Atomic<T>`, or `None` otherwise. Used to extract the inner type from
/// `TypeKind::Custom(ATOMIC_TYPE_NAME, args)`.
pub fn atomic_inner_type(args: &[Type]) -> Option<&Type> {
    if args.len() == 1 {
        Some(&args[0])
    } else {
        None
    }
}

/// Whether `scalar` can be a vector's component.
///
/// A component is a scalar four or eight bytes wide: the four-byte kinds
/// (`f32`/`i32`/`u32`) are the ones a GPU holds, and the eight-byte kinds are
/// accepted on the host. `int` and `float`, the kinds a component gets when
/// its width is inferred rather than written (`Vec3(1.0, 2.0, 3.0)` is a
/// `Vec3<float>`), are among them. How a vector of a component is laid out is
/// decided by the value-class authority (`type_checker::value_class`); the
/// type checker refuses any other component where it is written — see
/// [`VECTOR_COMPONENT_TYPE_NAMES`] for the message that names the set.
pub fn is_vector_component(scalar: &TypeKind) -> bool {
    matches!(
        scalar,
        TypeKind::F32
            | TypeKind::I32
            | TypeKind::U32
            | TypeKind::F64
            | TypeKind::I64
            | TypeKind::U64
            | TypeKind::Float
            | TypeKind::Int
    )
}

/// The component types a vector may be written at, widest use first, as the
/// refusal diagnostic lists them.
///
/// [`is_vector_component`] is the authority; this is its prose. A unit test
/// holds the two together, so a component gaining a place without gaining a
/// name here fails the build.
pub const VECTOR_COMPONENT_TYPE_NAMES: &str = "f32, i32, u32, f64, i64, u64, int, float";

/// Byte width of a 128-bit scalar, the one scalar too wide for a value word.
pub const WIDE_SCALAR_BYTES: i64 = 16;

/// Byte width of a value word: a pointer, a reference, or an element whose
/// type is still a type parameter.
pub const VALUE_WORD_BYTES: i64 = 8;

/// The type an `Atomic<T>` wraps, which is what it occupies in a collection.
pub fn atomic_inner_kind(kind: &TypeKind) -> Option<&TypeKind> {
    let TypeKind::Custom(name, Some(args)) = kind else {
        return None;
    };
    if name != ATOMIC_TYPE_NAME || args.len() != 1 {
        return None;
    }
    argument_type(&args[0]).map(|inner| &inner.kind)
}

/// The element type and the written size of an `Array<E, N>` type, in either
/// its normalized `Custom` form or the `Array(E, N)` form the parser builds.
pub fn array_element_and_size(kind: &TypeKind) -> Option<(&TypeArgument, &TypeArgument)> {
    match kind {
        TypeKind::Array(element, size) => Some((element, size)),
        TypeKind::Custom(name, Some(args))
            if BuiltinCollectionKind::from_name(name) == Some(BuiltinCollectionKind::Array)
                && args.len() == 2 =>
        {
            Some((&args[0], &args[1]))
        }
        _ => None,
    }
}

/// Whether `a` and `b` are one type, wherever and however each was written.
///
/// Where a type was written is not what it is: spans and node ids are not
/// compared. A built-in collection written as its own constructor
/// (`[int; 3]`, the form the parser builds) is the class it names
/// (`Array<int, 3>`, the form normalization gives it), and a type written
/// with a nullable mark (`T?`) is the optional of that type. Everything else
/// must match as written: `float` is not `f64`, and `[int; 2]` is not
/// `[int; 3]`.
///
/// Whether two types share one representation at run time is a coarser
/// question, which MIR lowering answers by the representation itself.
pub fn is_same_type(a: &Type, b: &Type) -> bool {
    is_same_kind(&a.kind, &b.kind)
}

fn is_same_kind(a: &TypeKind, b: &TypeKind) -> bool {
    match (collection_arguments(a), collection_arguments(b)) {
        (Some((left, left_args)), Some((right, right_args))) => {
            return left == right && are_same_arguments(left_args, right_args)
        }
        (Some(_), None) | (None, Some(_)) => return false,
        (None, None) => {}
    }
    match a {
        TypeKind::Option(x) => matches!(b, TypeKind::Option(y) if is_same_type(x, y)),
        TypeKind::Meta(x) => matches!(b, TypeKind::Meta(y) if is_same_type(x, y)),
        TypeKind::Linear(x) => matches!(b, TypeKind::Linear(y) if is_same_type(x, y)),
        TypeKind::Tuple(x) => matches!(b, TypeKind::Tuple(y) if are_same_arguments(x, y)),
        TypeKind::OneOf(x) => matches!(b, TypeKind::OneOf(y) if are_same_arguments(x, y)),
        TypeKind::Future(x) => matches!(b, TypeKind::Future(y) if is_same_argument(x, y)),
        TypeKind::Result(x_ok, x_err) => matches!(b, TypeKind::Result(y_ok, y_err)
            if is_same_argument(x_ok, y_ok) && is_same_argument(x_err, y_err)),
        TypeKind::Custom(x_name, x_args) => matches!(b, TypeKind::Custom(y_name, y_args)
            if x_name == y_name && are_same_optional_arguments(x_args, y_args)),
        TypeKind::Generic(x_name, x_bounds) => matches!(b, TypeKind::Generic(y_name, y_bounds)
            if x_name == y_name && are_same_bounds(x_bounds, y_bounds)),
        TypeKind::Function(x) => matches!(b, TypeKind::Function(y) if is_same_function(x, y)),
        // A collection's constructor is always read as the class it names.
        TypeKind::List(_) | TypeKind::Set(_) | TypeKind::Array(..) | TypeKind::Map(..) => false,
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
        | TypeKind::String
        | TypeKind::Boolean
        | TypeKind::Identifier
        | TypeKind::RawPtr
        | TypeKind::Void
        | TypeKind::Error => a == b,
    }
}

/// The built-in collection `kind` is and its arguments, in either spelling;
/// `None` for any other type, and for a collection's class named with no
/// arguments, which only a class of that name spelled bare is.
fn collection_arguments(
    kind: &TypeKind,
) -> Option<(BuiltinCollectionKind, impl Iterator<Item = &TypeArgument>)> {
    let collection = kind.as_builtin_collection()?;
    let (first, second, rest): (_, _, &[TypeArgument]) = if let TypeKind::Custom(_, args) = kind {
        (None, None, args.as_deref()?)
    } else if let TypeKind::Array(x, y) | TypeKind::Map(x, y) = kind {
        (Some(&**x), Some(&**y), &[])
    } else if let TypeKind::List(x) | TypeKind::Set(x) = kind {
        (Some(&**x), None, &[])
    } else {
        return None;
    };
    Some((collection, first.into_iter().chain(second).chain(rest)))
}

/// Whether two argument lists are as long as each other and the same type or
/// value at every position.
fn are_same_arguments<'t>(
    left: impl IntoIterator<Item = &'t TypeArgument>,
    right: impl IntoIterator<Item = &'t TypeArgument>,
) -> bool {
    let (mut left, mut right) = (left.into_iter(), right.into_iter());
    loop {
        match (left.next(), right.next()) {
            (Some(x), Some(y)) if is_same_argument(x, y) => {}
            (None, None) => return true,
            (Some(_), Some(_)) | (Some(_), None) | (None, Some(_)) => return false,
        }
    }
}

fn are_same_optional_arguments(
    left: &Option<Vec<TypeArgument>>,
    right: &Option<Vec<TypeArgument>>,
) -> bool {
    match (left, right) {
        (Some(x), Some(y)) => are_same_arguments(x, y),
        (None, None) => true,
        (Some(_), None) | (None, Some(_)) => false,
    }
}

fn is_same_argument(a: &TypeArgument, b: &TypeArgument) -> bool {
    match (&a.node, &b.node) {
        (TypeArgKind::Type(x, x_marked), TypeArgKind::Type(y, y_marked)) => {
            is_same_marked_type((x, *x_marked), (y, *y_marked))
        }
        (TypeArgKind::Value(x), TypeArgKind::Value(y)) => x == y,
        (TypeArgKind::Type(..), TypeArgKind::Value(_))
        | (TypeArgKind::Value(_), TypeArgKind::Type(..)) => false,
    }
}

/// Whether two written types, each with whether it carries a nullable mark,
/// are one type: a marked type is the optional of the type it marks.
fn is_same_marked_type((a, a_marked): (&Type, bool), (b, b_marked): (&Type, bool)) -> bool {
    match (a_marked, b_marked) {
        (false, false) | (true, true) => is_same_type(a, b),
        (true, false) => matches!(&b.kind, TypeKind::Option(inner) if is_same_type(a, inner)),
        (false, true) => matches!(&a.kind, TypeKind::Option(inner) if is_same_type(inner, b)),
    }
}

fn are_same_bounds(a: &Bounds, b: &Bounds) -> bool {
    a.len() == b.len()
        && (a.iter().zip(b.iter())).all(|(x, y)| x.kind == y.kind && is_same_type(&x.ty, &y.ty))
}

/// Whether two closure types declare the same type parameters, take the same
/// parameters and return the same type.
fn is_same_function(a: &FunctionTypeData, b: &FunctionTypeData) -> bool {
    let same_generics = match (&a.generics, &b.generics) {
        (Some(x), Some(y)) => are_same_expressions(x, y),
        (None, None) => true,
        (Some(_), None) | (None, Some(_)) => false,
    };
    let same_return = match (&a.return_type, &b.return_type) {
        (Some(x), Some(y)) => is_same_written_type(x, y),
        (None, None) => true,
        (Some(_), None) | (None, Some(_)) => false,
    };
    same_generics
        && same_return
        && a.params.len() == b.params.len()
        && (a.params.iter().zip(&b.params)).all(|(x, y)| is_same_parameter(x, y))
}

fn is_same_parameter(a: &Parameter, b: &Parameter) -> bool {
    a.name == b.name
        && a.is_out == b.is_out
        && a.residency == b.residency
        && a.guard == b.guard
        && a.default_value == b.default_value
        && is_same_written_type(&a.typ, &b.typ)
}

fn are_same_expressions(a: &[Expression], b: &[Expression]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| is_same_written_type(x, y))
}

/// Whether two expressions a closure type holds — a written type, or a type
/// parameter it declares with its bounds — are one; any other expression is
/// compared as written.
fn is_same_written_type(a: &Expression, b: &Expression) -> bool {
    use crate::ast::expression::ExpressionKind;
    if let (ExpressionKind::Type(x, x_marked), ExpressionKind::Type(y, y_marked)) =
        (&a.node, &b.node)
    {
        return is_same_marked_type((x, *x_marked), (y, *y_marked));
    }
    if let (
        ExpressionKind::GenericType(x_name, x_bounds, x_kind),
        ExpressionKind::GenericType(y_name, y_bounds, y_kind),
    ) = (&a.node, &b.node)
    {
        return x_name.node == y_name.node
            && x_kind == y_kind
            && are_same_expressions(x_bounds, y_bounds);
    }
    a == b
}

/// True when `kind` is the error type or is built from one: a type the
/// checker could not resolve, already reported where it was written. A check
/// that rejects a type for what it holds says nothing useful about one whose
/// element is unknown, so it stays quiet rather than report the same missing
/// name again under another code.
pub fn is_unresolved(kind: &TypeKind) -> bool {
    let written = |argument: &TypeArgument| {
        argument_type(argument).is_some_and(|inner| is_unresolved(&inner.kind))
    };
    match kind {
        TypeKind::Error => true,
        TypeKind::List(element) => written(element),
        TypeKind::Array(element, _) => written(element),
        TypeKind::Map(key, value) => written(key) || written(value),
        TypeKind::Tuple(elements) => elements.iter().any(written),
        TypeKind::Custom(_, Some(args)) => args.iter().any(written),
        _ => false,
    }
}

/// The integer type each element of an atomic buffer `kind` holds: `i32` for
/// `Array<Atomic<i32>, N>`. A readback of the buffer indexes as that type.
pub fn atomic_buffer_element(kind: &TypeKind) -> Option<&TypeKind> {
    let (element, _) = array_element_and_size(kind)?;
    atomic_inner_kind(&argument_type(element)?.kind)
}

/// True if `kind` is `Array<Atomic<i32>, N>` or `Array<Atomic<u32>, N>`: the
/// only buffers an atomic operation can act on, since GPU atomics hold 32-bit
/// integers only.
pub fn is_atomic_integer_buffer(kind: &TypeKind) -> bool {
    let Some((element, _)) = array_element_and_size(kind) else {
        return false;
    };
    let Some(element) = argument_type(element) else {
        return false;
    };
    matches!(
        atomic_inner_kind(&element.kind),
        Some(TypeKind::I32 | TypeKind::U32)
    )
}

/// The exact byte width of a scalar value, or `None` for a type that is not a
/// scalar held by value.
///
/// Every width in the compiler is read from here or from the element-layout
/// authority in the type checker, which is built on it; nowhere else spells a
/// scalar's size.
pub fn scalar_width(kind: &TypeKind) -> Option<i64> {
    let bytes = match kind {
        TypeKind::I8 | TypeKind::U8 | TypeKind::Boolean => 1,
        TypeKind::I16 | TypeKind::U16 | TypeKind::F16 => 2,
        TypeKind::I32 | TypeKind::U32 | TypeKind::F32 => 4,
        TypeKind::Int | TypeKind::I64 | TypeKind::U64 | TypeKind::Float | TypeKind::F64 => {
            VALUE_WORD_BYTES
        }
        TypeKind::I128 | TypeKind::U128 => WIDE_SCALAR_BYTES,
        _ => return None,
    };
    Some(bytes)
}

/// Whether `kind` is an integer type, signed or unsigned.
pub fn is_integer(kind: &TypeKind) -> bool {
    numeric_range(kind).is_some_and(|(is_float, ..)| !is_float)
}

/// The bits a slot of the scalar type `kind` holds the number or boolean
/// `literal` in, at the slot's host width ([`scalar_width`]): its low bytes,
/// little-endian, are the slot's. `None` when the slot cannot hold the
/// literal exactly: a literal of another kind, an integer whose value the
/// width does not hold, a float that is finite but not at the width.
///
/// An integer slot holds a value that reads back from its bits as written,
/// and an unsigned slot also holds a negative literal that is the bit
/// pattern of its width, as a hexadecimal mask written past the signed range
/// is read (`0xFFFF_FFFF_FFFF_FFFF` is `-1`).
///
/// TODO: an `f16` slot holds no literal here: nothing on the host converts a
/// float literal to half-precision bits, so a constant array of `f16` is
/// built where it is read.
pub fn scalar_bits(kind: &TypeKind, literal: &Literal) -> Option<u128> {
    match literal {
        Literal::Integer(value) => integer_bits(kind, value),
        Literal::Float(value) => float_bits(kind, value),
        Literal::Boolean(value) => matches!(kind, TypeKind::Boolean).then_some(u128::from(*value)),
        Literal::String(_) | Literal::Identifier(_) | Literal::Regex(_) | Literal::None => None,
    }
}

/// The two's-complement bits of `value` in an integer slot of type `kind`,
/// when the slot's width holds it.
fn integer_bits(kind: &TypeKind, value: &IntegerLiteral) -> Option<u128> {
    let (Some((false, is_signed, ..)), Some(bytes)) = (numeric_range(kind), scalar_width(kind))
    else {
        return None;
    };
    let bits = u32::try_from(bytes * 8).ok()?;
    if let Some(above) = value.above_i128() {
        return (!is_signed && bits == 128).then_some(above);
    }
    let value = value.to_i128();
    let fits = bits >= 128 || {
        let half = 1i128 << (bits - 1);
        let end = if is_signed { half } else { 2 * half };
        (-half..end).contains(&value)
    };
    fits.then_some(value as u128)
}

/// The bits of `value` in a float slot of type `kind`: an `f32` holds a
/// value that stays finite at its width, `float` and `f64` hold any.
fn float_bits(kind: &TypeKind, value: &FloatLiteral) -> Option<u128> {
    let value = match value {
        FloatLiteral::F32(bits) => f64::from(f32::from_bits(*bits)),
        FloatLiteral::F64(bits) => f64::from_bits(*bits),
    };
    if matches!(kind, TypeKind::Float | TypeKind::F64) {
        return Some(u128::from(value.to_bits()));
    }
    let narrowed = value as f32;
    (matches!(kind, TypeKind::F32) && (narrowed.is_finite() || !value.is_finite()))
        .then_some(u128::from(narrowed.to_bits()))
}

/// The range of values a number type holds on every target: whether it is a
/// float, whether it is signed, and the fewest and most bits it may have.
/// `int` and `float` are 64 bits on the host and 32 on a GPU, so a type holds
/// all of theirs only when it holds 64 bits' worth.
fn numeric_range(kind: &TypeKind) -> Option<(bool, bool, u32, u32)> {
    let range = match kind {
        TypeKind::Int => (false, true, 32, 64),
        TypeKind::Float => (true, true, 32, 64),
        TypeKind::I8 => (false, true, 8, 8),
        TypeKind::I16 => (false, true, 16, 16),
        TypeKind::I32 => (false, true, 32, 32),
        TypeKind::I64 => (false, true, 64, 64),
        TypeKind::I128 => (false, true, 128, 128),
        TypeKind::U8 => (false, false, 8, 8),
        TypeKind::U16 => (false, false, 16, 16),
        TypeKind::U32 => (false, false, 32, 32),
        TypeKind::U64 => (false, false, 64, 64),
        TypeKind::U128 => (false, false, 128, 128),
        TypeKind::F16 => (true, true, 16, 16),
        TypeKind::F32 => (true, true, 32, 32),
        TypeKind::F64 => (true, true, 64, 64),
        _ => return None,
    };
    Some(range)
}

/// Whether the integer type `kind` is signed, and the bits it computes at:
/// on a GPU when `on_device`, where `int` is 32 bits, else on the host.
/// `None` for a type that is not an integer.
pub fn integer_sign_and_bits(kind: &TypeKind, on_device: bool) -> Option<(bool, u32)> {
    let (float, signed, fewest, most) = numeric_range(kind)?;
    (!float).then_some((signed, if on_device { fewest } else { most }))
}

/// Whether every value of `narrower` is a value of `wider` on every target.
pub fn holds_every_value_of(wider: &TypeKind, narrower: &TypeKind) -> bool {
    if wider == narrower {
        return numeric_range(wider).is_some();
    }
    let (Some((w_float, w_signed, w_min, _)), Some((n_float, n_signed, _, n_max))) =
        (numeric_range(wider), numeric_range(narrower))
    else {
        return false;
    };
    if w_float != n_float {
        return false;
    }
    match (w_signed, n_signed) {
        (true, true) | (false, false) => w_min >= n_max,
        // A signed type holds an unsigned one only with a bit to spare for
        // the sign.
        (true, false) => w_min > n_max,
        (false, true) => false,
    }
}

/// Whether a number of `kind` is signed; `None` for anything else.
pub fn is_signed_number(kind: &TypeKind) -> Option<bool> {
    numeric_range(kind).map(|(_, signed, _, _)| signed)
}

/// The type arithmetic between a `left` and a `right` number computes at: the
/// narrower of the two types that holds every value of both, on every target,
/// or the narrowest signed type wider than both when neither does (`u32` and
/// `i32` compute at `i64`). `None` when the two are an integer and a float, or
/// when no type holds both (`u128` and `i128`).
pub fn common_numeric_type(left: &TypeKind, right: &TypeKind) -> Option<TypeKind> {
    if left == right {
        return numeric_range(left).map(|_| left.clone());
    }
    let (left_float, ..) = numeric_range(left)?;
    let (right_float, ..) = numeric_range(right)?;
    if left_float != right_float {
        return None;
    }
    let ladder: &[TypeKind] = if left_float {
        &[TypeKind::F32, TypeKind::F64]
    } else {
        &[TypeKind::I16, TypeKind::I32, TypeKind::I64, TypeKind::I128]
    };
    // Perf: Iterate over references `[left, right]` and `ladder` rather than cloning them
    // on every binary operator type check, cloning only the winning candidate at the end.
    [left, right]
        .into_iter()
        .chain(ladder.iter())
        .find(|candidate| {
            holds_every_value_of(candidate, left) && holds_every_value_of(candidate, right)
        })
        .cloned()
}

/// Maps a Miri type kind to its WGSL scalar type name.
///
/// This is the single source of truth for the Miri → WGSL scalar mapping,
/// ensuring consistency across the pipeline (web manifest generation) and
/// codegen (WGSL type emission). The mapping respects Miri's type narrowing:
/// - Narrower integer types map to i32/u32 (WGSL minimum widths)
/// - Miri's defaults (`int`, `float`) marshal to the browser-portable widths,
///   since a value crossing to the device is bound by what the device has: the
///   host keeps i64/f64 and narrows on upload. A width the source asked for by
///   name is never silently changed, so explicit `i64`/`f64` map to themselves
///   and are gated host-side instead.
///
/// # Returns
/// A static string slice (never allocates) naming the WGSL scalar, or `None`
/// if the type is not a scalar (collections, tuples, etc.).
pub fn wgsl_scalar_name(kind: &TypeKind) -> Option<&'static str> {
    match kind {
        TypeKind::I32 | TypeKind::I8 | TypeKind::I16 => Some("i32"),
        TypeKind::U32 | TypeKind::U8 | TypeKind::U16 => Some("u32"),
        TypeKind::F16 => Some("f16"),
        TypeKind::F32 => Some("f32"),
        TypeKind::Int => Some("i32"),   // Browser-portable: no i64
        TypeKind::Float => Some("f32"), // Browser-portable: no f64
        TypeKind::I64 => Some("i64"),   // Explicit i64 still uses i64
        TypeKind::U64 => Some("u64"),
        TypeKind::F64 => Some("f64"), // Explicit f64 still uses f64
        _ => None,
    }
}

impl fmt::Display for TypeDeclarationKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TypeDeclarationKind::None => write!(f, ""),
            TypeDeclarationKind::Is => write!(f, "is"),
            TypeDeclarationKind::Extends => write!(f, "extends"),
            TypeDeclarationKind::Implements => write!(f, "implements"),
            TypeDeclarationKind::Includes => write!(f, "includes"),
        }
    }
}
