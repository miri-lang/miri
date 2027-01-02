// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The names compiled bodies and data are emitted under.
//!
//! A [`Symbol`] records *what* a name stands for — a function of some module
//! at some type arguments, a method of some owner, a closure lowered out of a
//! body, a GPU kernel, a per-type function codegen emits for the runtime to
//! call through, a datum beside a kernel or a string literal — and
//! [`Symbol::link_name`] is the one place that spells it. MIR lowering and
//! codegen both compose names through it.
//!
//! # The link-name grammar
//!
//! ```text
//! link name   := "main" | c-name | compiler-datum | miri-symbol
//! miri-symbol := root [ "." residency ] "." definition
//! root        := "miri" ( "$" identifier )*             the module declaring a function,
//!                                                       or keeping an owner private
//! residency   := "$gpu" ( "$p" position "h" handle )+
//! definition  := item                                  a function
//!              | "$decl" id "." item                   a function a body declares
//!              | item "." item                         a method of an owner
//!              | item ".$vtable"                       a vtable
//!              | item ".$" thunk                       a type's drop, decref, clone, compare or equals
//!              | "$" thunk "." encoding                the same for a structural type
//!              | closure                               a closure's body
//!              | closure ".$" thunk                    the same for a closure's environment,
//!                                                       under the closure's own residency
//!              | "$trampoline" ( "$" passing )* "." result
//!                                                      a closure trampoline
//! closure     := "$lambda" id args                     a lambda
//!              | "$fnref" id args "." target           the thunk of a function reference
//!              | "$nested" id args "." identifier      a nested function
//! item        := identifier args
//! args        := ( "$" token )*
//! passing     := word | "addr"
//! result      := word | "void"
//! word        := "i8" | "i16" | "i32" | "i64" | "i128" | "f32" | "f64" | "ptr"
//! ```
//!
//! For example `miri.pick$int` is `pick<int>` and `miri.pick__int` a function
//! written `pick__int`; `miri.$decl12.pick` is the `pick` statement 12
//! declares in a body, which device code calls directly; `miri.Pick._int` is
//! a static method `_int` of `Pick`;
//! `miri.A_b.c` and `miri.A.b_c` are the methods of `A_b` and `A`;
//! `miri.W$int.$drop` and `miri.W__int.$drop` drop a `W<int>` and a `W__int`.
//!
//! The root names the module a top-level function is declared in, one `$`
//! segment per identifier of the path a `use` names that module by: the
//! program's own file adds none, so its `helper` is `miri.helper`, while the
//! `helper` of `local.shapes.circle` is `miri$local$shapes$circle.helper` and
//! the `lattice_unit` of `system.math` is `miri$system$math.lattice_unit`. Two
//! modules may each declare a function of one name, and a call runs the one
//! its name resolved to where the call is written. A type a module keeps
//! private is identified by that module's path and its name
//! (`local.shapes.Helper`, see [`crate::ast::type_identity`]), and its
//! methods, vtable and thunks put the module in the root the same way: the
//! `v` of that `Helper` is `miri$local$shapes.Helper.v`, so two modules may
//! each keep a private type of one name. Every other definition — any other
//! type, its methods and thunks, a closure — is linked under the bare `miri`
//! root: the other type names are one namespace across modules, and a closure
//! is named by the AST node it is written at, which no other node shares.
//!
//! The program's entry point is `main` and a `runtime` function is its C name,
//! verbatim, because code outside this compilation calls them by those names.
//! GPU kernels, the data emitted beside them and string literals keep the
//! compiler's own fixed spellings (`miri_gpu_forall_0`,
//! `__miri_kernel_…_wgsl`, `.miri_str_0_bytes`), which carry no identifier a
//! program wrote.
//!
//! # Why distinct symbols never share a link name
//!
//! An identifier is `[A-Za-z_][A-Za-z0-9_]*`, and a type argument's token is
//! made of `[A-Za-z0-9_-]` only (see [`type_kind_to_mangle_str`], under which
//! two different types never share a token — except the types it has no name
//! for, which all spell [`token::UNSPELLABLE_TYPE_TOKEN`] and are therefore
//! never linked: see [`Symbol::has_an_unnameable_argument`]). Neither contains `.` or `$`, so
//! within a Miri symbol every `.` ends a segment and every `$` starts an
//! argument token or a marker the compiler synthesizes — and a marker can never
//! be mistaken for an identifier, which never starts with `$`. Reading a
//! Miri symbol left to right therefore recovers the symbol: the root, which
//! ends at the first `.` and whose `$` segments, each an identifier of a module
//! path, name the module declaring a function; an optional residency segment
//! (the only segment after the root that starts with `$gpu`); then a
//! definition whose first segment says which kind it is — an identifier for a
//! function, a method, a vtable or a declared type's thunk, told apart by what
//! follows its first `.`; a `$` marker for the rest, each of which either ends
//! there or takes the whole remainder as the one name it carries. Only a
//! function's root and the root of a module-private type's method, vtable or
//! thunk carry module segments. Those name the type in a segment of their own
//! after the root and something after it, where a function's name is the one
//! segment there, so a function of module `a` (`miri$a.b`) is never the
//! method `b` of a type `a` (`miri.a.b`) or anything of a type `b` module `a`
//! keeps private (`miri$a.b.c`), a function of the program is never one of a
//! module (`miri.b`), and a module path is never read as a function named
//! after one of its segments (`miri$a$b.c` against `miri$a.b`). A function a
//! body declares puts the marker segment of its declaring statement before
//! its name (`miri$a.$decl12.b`), so it is never the top-level function of its
//! name, nor a function another statement declares. The identity
//! a private type takes as an argument is spelled by a token of its own (see
//! [`type_kind_to_mangle_str`]), which holds no `.`. Every Miri symbol contains a `.`, and neither `main`
//! nor a C name does, so no definition can be linked under the name of the
//! entry point or of a function the runtime library or the C library exports.
//!
//! Two symbols are still compared as values, never through their link names:
//! [`SymbolTable`] refuses a second symbol that spells a name already claimed,
//! as a guard over this grammar rather than a rule a program can meet, and
//! refuses outright a symbol carrying an argument with no name.
//!
//! Type arguments are held as the tokens [`type_kind_to_mangle_str`] gives
//! them, so a symbol is hashable and comparable without comparing [`Type`]s.
//! Two different nameable types never compare equal; two symbols differing
//! only in unnameable arguments do, which is why such a symbol is refused
//! rather than claimed.
//!
//! This guarantee covers link names only. The identifier-only spelling a
//! WGSL module declares a body under ([`Symbol::wgsl_name`]) is not injective,
//! so the bodies GPU code reaches are claimed a second time under that
//! spelling, in a table of their own.

mod structural;
mod table;
pub(crate) mod text;
pub(crate) mod token;
mod trampoline;
mod wgsl;
mod written;

pub use structural::structural_thunk_encoding;
pub use table::{Claim, ClaimRefusal, Namespace, SymbolCollision, SymbolTable};
pub use trampoline::{TrampolineArgument, TrampolineShape, TrampolineWord};

use std::borrow::Cow;
use std::fmt::{self, Write};
use std::rc::Rc;

use crate::ast::type_identity;
use crate::ast::types::{Type, TypeKind};
use crate::mir::body::DeviceHandleId;
use crate::runtime_effects::RuntimeEffect;
use crate::type_checker::{DeclaredFunction, ModuleId};
use token::type_kind_to_mangle_str;

/// One type argument's token, as [`type_kind_to_mangle_str`] spells it.
type Token = Cow<'static, str>;

/// The first segment of every symbol a Miri definition is linked under.
const ROOT: &str = "miri";

/// Ends each segment of a Miri symbol.
const SEGMENT_SEPARATOR: char = '.';

/// Starts each argument token of a segment and each marker the compiler
/// synthesizes; no identifier or token contains it.
const MARKER: char = '$';

/// Marks the segment naming a specialization's gpu-resident buffers.
const RESIDENCY_MARKER: &str = "gpu";

/// Marks a class's virtual-dispatch table.
const VTABLE_MARKER: &str = "vtable";

/// Marks a lambda's body.
const LAMBDA_MARKER: &str = "lambda";

/// Marks the thunk a reference to a named function is called through.
const FUNCTION_REFERENCE_MARKER: &str = "fnref";

/// Marks a function declared inside another body.
const NESTED_FUNCTION_MARKER: &str = "nested";

/// Marks the function a body declares, compiled as a function of its own
/// rather than as the closure the body builds over it.
const DECLARED_IN_BODY_MARKER: &str = "decl";

/// Marks the adapter a runtime closure slot calls a closure through.
const SLOT_ADAPTER_MARKER: &str = "adapter";

/// Marks the adapter a vtable slot reaches a body owning fewer parameters
/// than the slot hands through.
const OWNING_ADAPTER_MARKER: &str = "owns";

/// Marks the trampoline a runtime function calls a closure through.
const TRAMPOLINE_MARKER: &str = "trampoline";

/// The name the program's entry point is linked under.
const ENTRY_NAME: &str = "main";

/// What a lowered body a closure value points at was written as.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ClosureKind {
    /// A lambda expression.
    Lambda,
    /// The thunk a reference to a named function is called through; carries
    /// the link name of the function it forwards to.
    FunctionReference(String),
    /// A function declared inside another body; carries its declared name.
    NestedFunction(String),
    /// The adapter a runtime function calls the closure handed at argument
    /// `position` of a call through: it lends every argument, and hands the
    /// closure a reference of its own wherever the closure owns one.
    SlotAdapter { position: usize },
}

/// The construct a GPU kernel is compiled from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GpuKernelKind {
    /// The body of a `forall` loop.
    Forall,
    /// The fold of a gpu-resident array's `reduce`.
    Reduce,
    /// One pass of a frame statement; every pass of one statement shares the
    /// statement's index.
    FramePass { pass: usize },
}

/// A function codegen emits for one type, which a release site or the runtime
/// library calls through.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ThunkKind {
    /// Runs the type's drop hook, releases its managed fields and frees it.
    Drop,
    /// Releases one reference to a value, dropping it when that was the last.
    Decref,
    /// Copies a value through the type's `clone`.
    Clone,
    /// Orders two elements through the type's `compare`.
    Compare,
    /// Matches two elements through the type's `equals`.
    Equals,
    /// Hashes an element consistently with its `equals`.
    Hash,
}

/// A datum emitted beside a GPU kernel for the host to launch it by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KernelDatum {
    /// The kernel's WGSL source.
    Wgsl,
    /// The kernel's entry-point name.
    Name,
}

/// One of the two data a string literal is emitted as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StringLiteralPart {
    /// The literal's bytes.
    Bytes,
    /// The immortal string object pointing at those bytes.
    Object,
}

/// One of the two data a constant table is emitted as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConstantTablePart {
    /// The immortal array object: its count word, then its header.
    Header,
    /// The elements the header's data word points at.
    Elements,
}

/// A runtime entry point a call names, with the record of what it does to
/// its arguments and its result.
///
/// Every stage that reasons about a runtime call reads the record from here,
/// so no stage recognises an entry point by its name. Two callees with one
/// name carry one record: the name selects the record when the callee is
/// built.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RuntimeCallee {
    name: String,
    effect: Rc<RuntimeEffect>,
}

impl RuntimeCallee {
    /// The entry point the runtime library exports under the C name `name`,
    /// doing what `effect` records.
    pub fn new(name: &str, effect: Rc<RuntimeEffect>) -> Self {
        RuntimeCallee {
            name: name.to_string(),
            effect,
        }
    }

    /// The C name the entry point is exported under.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// What the entry point does to its arguments and its result.
    pub fn effect(&self) -> &RuntimeEffect {
        &self.effect
    }
}

/// A compiled body or datum, identified by what it stands for.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Symbol {
    kind: SymbolKind,
    residency: Vec<(usize, DeviceHandleId)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum SymbolKind {
    Function {
        module: ModuleId,
        name: String,
        args: Vec<Token>,
        /// The id of the statement declaring the function when a body
        /// declares it; `None` for a top-level function.
        nested: Option<usize>,
    },
    Method {
        owner: String,
        owner_args: Vec<Token>,
        method: String,
        method_args: Vec<Token>,
    },
    Vtable {
        class: String,
        args: Vec<Token>,
    },
    Closure {
        kind: ClosureKind,
        id: usize,
        context_args: Vec<Token>,
    },
    GpuKernel {
        kind: GpuKernelKind,
        index: usize,
    },
    Runtime(RuntimeCallee),
    Entry,
    TypeThunk {
        kind: ThunkKind,
        subject: ThunkSubject,
    },
    ClosureTrampoline(TrampolineShape),
    KernelDatum {
        kernel: String,
        datum: KernelDatum,
    },
    StringLiteral {
        index: usize,
        part: StringLiteralPart,
    },
    ConstantTable {
        index: usize,
        part: ConstantTablePart,
    },
    SlotAdapter {
        target: Box<Symbol>,
        owned: Vec<bool>,
    },
}

/// A generic type at some type arguments, as two of its instantiations are
/// told apart: by its name and the token each argument is spelled by in the
/// symbols of the bodies instantiated for it. Ordered, so instantiations
/// discovered in no fixed order can be put in one.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TypeInstance {
    name: String,
    args: Vec<Token>,
}

impl TypeInstance {
    /// The type `name` instantiated at `args`.
    pub fn new<'t>(name: &str, args: impl IntoIterator<Item = &'t Type>) -> Self {
        Self {
            name: name.to_string(),
            args: tokens(args),
        }
    }
}

/// The type a [`ThunkKind`] function is emitted for.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum ThunkSubject {
    /// A declared type, at its type arguments when it is generic.
    Named { name: String, args: Vec<Token> },
    /// A tuple, option or function value, which has no declaration to name and
    /// is identified by the encoding of its structure codegen gives it.
    Structural(String),
    /// The environment of the closure this symbol names: the captures a value
    /// of it holds.
    Environment(Box<Symbol>),
}

impl Symbol {
    /// The function `name` declared at the top level of `module`,
    /// instantiated at `args` when it is generic.
    pub fn function<'t>(
        module: &ModuleId,
        name: &str,
        args: impl IntoIterator<Item = &'t Type>,
    ) -> Self {
        Self::of(SymbolKind::Function {
            module: module.clone(),
            name: name.to_string(),
            args: tokens(args),
            nested: None,
        })
    }

    /// The non-generic function `module` declares at the top level as
    /// `name`: the entry point when that is the program's own `main`.
    pub fn declared_function(module: &ModuleId, name: &str) -> Self {
        if *module == ModuleId::Program && name == ENTRY_NAME {
            Self::entry()
        } else {
            Self::function(module, name, &[])
        }
    }

    /// The non-generic function `function` names: one a module declares at
    /// its top level, as [`Self::declared_function`] names it, or one a body
    /// declares, told apart from every other function of its name by the
    /// statement declaring it and by `context_args`, the types the body
    /// declaring it is lowered at. The latter is the function itself, called
    /// directly, not the closure its body builds over it.
    pub fn declared<'t>(
        function: &DeclaredFunction,
        context_args: impl IntoIterator<Item = &'t Type>,
    ) -> Self {
        let Some(statement) = function.nested else {
            return Self::declared_function(&function.module, &function.name);
        };
        Self::of(SymbolKind::Function {
            module: function.module.clone(),
            name: function.name.clone(),
            args: tokens(context_args),
            nested: Some(statement),
        })
    }

    /// The method `method` of `owner`, with the owner's type arguments and the
    /// method's own.
    pub fn method<'o, 'm>(
        owner: &str,
        owner_args: impl IntoIterator<Item = &'o Type>,
        method: &str,
        method_args: impl IntoIterator<Item = &'m Type>,
    ) -> Self {
        Self::of(SymbolKind::Method {
            owner: owner.to_string(),
            owner_args: tokens(owner_args),
            method: method.to_string(),
            method_args: tokens(method_args),
        })
    }

    /// The virtual-dispatch table of `class` at the instantiation `args`.
    pub fn vtable<'t>(class: &str, args: impl IntoIterator<Item = &'t Type>) -> Self {
        Self::of(SymbolKind::Vtable {
            class: class.to_string(),
            args: tokens(args),
        })
    }

    /// A body lowered out of another one, identified by the AST node `id` it
    /// was written at and the types the enclosing lowering was at: its
    /// receiver first, then its substitution in a stable order.
    pub fn closure<'t>(
        kind: ClosureKind,
        id: usize,
        context_args: impl IntoIterator<Item = &'t Type>,
    ) -> Self {
        Self::of(SymbolKind::Closure {
            kind,
            id,
            context_args: tokens(context_args),
        })
    }

    /// The `index`-th GPU kernel of its compilation.
    pub fn gpu_kernel(kind: GpuKernelKind, index: usize) -> Self {
        Self::of(SymbolKind::GpuKernel { kind, index })
    }

    /// A function the runtime library exports, with what it does to its
    /// arguments.
    pub fn runtime(callee: RuntimeCallee) -> Self {
        Self::of(SymbolKind::Runtime(callee))
    }

    /// The program's entry point.
    pub fn entry() -> Self {
        Self::of(SymbolKind::Entry)
    }

    /// The `kind` function emitted for the declared type `type_name`,
    /// instantiated at `args` when it is generic. An open argument nested
    /// inside an argument is spelled by the parameter it stands for
    /// ([`token::thunk_argument_token`]), so the thunks of two instances
    /// differing beside it are two symbols.
    pub fn type_thunk<'t>(
        kind: ThunkKind,
        type_name: &str,
        args: impl IntoIterator<Item = &'t Type>,
    ) -> Self {
        Self::of(SymbolKind::TypeThunk {
            kind,
            subject: ThunkSubject::Named {
                name: type_name.to_string(),
                args: thunk_tokens(args),
            },
        })
    }

    /// The `kind` function emitted for a structural type — a tuple, an option
    /// or a function value — identified by `encoding`, the spelling
    /// [`structural_thunk_encoding`] gives its structure.
    ///
    /// TODO: the subject is stored as an already-formatted string, and codegen
    /// still passes strings it got back from the encoder. The subject should
    /// carry the type and be encoded only when the link name is written.
    pub fn structural_thunk(kind: ThunkKind, encoding: impl Into<String>) -> Self {
        Self::of(SymbolKind::TypeThunk {
            kind,
            subject: ThunkSubject::Structural(encoding.into()),
        })
    }

    /// The `kind` function emitted for the environment of the closure
    /// `closure`: the captures a value of it holds. It carries the closure's
    /// residency segment, so the environments of two specializations of one
    /// closure are two functions.
    pub fn environment_thunk(kind: ThunkKind, closure: &Symbol) -> Self {
        Self::of(SymbolKind::TypeThunk {
            kind,
            subject: ThunkSubject::Environment(Box::new(closure.clone())),
        })
        .with_residency(&closure.residency)
    }

    /// The adapter a vtable slot owning the positions `owned`, in operand
    /// order, reaches the body `target` through when the body owns fewer:
    /// it takes what the slot hands, calls `target` with the body's own
    /// convention, and releases what the body did not keep.
    pub fn slot_adapter(target: &Symbol, owned: &[bool]) -> Self {
        Self::of(SymbolKind::SlotAdapter {
            target: Box::new(target.clone()),
            owned: owned.to_vec(),
        })
    }

    /// The body a vtable slot adapter calls, with the positions the adapter
    /// owns; `None` for any other symbol.
    pub fn slot_adapter_target(&self) -> Option<(&Symbol, &[bool])> {
        match &self.kind {
            SymbolKind::SlotAdapter { target, owned } => Some((target, owned)),
            SymbolKind::Function { .. }
            | SymbolKind::Method { .. }
            | SymbolKind::Vtable { .. }
            | SymbolKind::Closure { .. }
            | SymbolKind::GpuKernel { .. }
            | SymbolKind::Runtime(_)
            | SymbolKind::Entry
            | SymbolKind::TypeThunk { .. }
            | SymbolKind::ClosureTrampoline(_)
            | SymbolKind::KernelDatum { .. }
            | SymbolKind::StringLiteral { .. }
            | SymbolKind::ConstantTable { .. } => None,
        }
    }

    /// The trampoline a runtime function calls a closure of the shape
    /// `shape` through.
    pub fn closure_trampoline(shape: TrampolineShape) -> Self {
        Self::of(SymbolKind::ClosureTrampoline(shape))
    }

    /// The shape of the closure trampoline this symbol names; `None` for any
    /// other symbol.
    pub fn trampoline_shape(&self) -> Option<&TrampolineShape> {
        match &self.kind {
            SymbolKind::ClosureTrampoline(shape) => Some(shape),
            SymbolKind::Function { .. }
            | SymbolKind::Method { .. }
            | SymbolKind::Vtable { .. }
            | SymbolKind::Closure { .. }
            | SymbolKind::GpuKernel { .. }
            | SymbolKind::Runtime(_)
            | SymbolKind::Entry
            | SymbolKind::TypeThunk { .. }
            | SymbolKind::KernelDatum { .. }
            | SymbolKind::StringLiteral { .. }
            | SymbolKind::ConstantTable { .. }
            | SymbolKind::SlotAdapter { .. } => None,
        }
    }

    /// The `datum` emitted for the GPU kernel whose WGSL entry point is
    /// `kernel`.
    pub fn kernel_datum(kernel: &str, datum: KernelDatum) -> Self {
        Self::of(SymbolKind::KernelDatum {
            kernel: kernel.to_string(),
            datum,
        })
    }

    /// The `part` of the `index`-th distinct string literal of a module.
    pub fn string_literal(index: usize, part: StringLiteralPart) -> Self {
        Self::of(SymbolKind::StringLiteral { index, part })
    }

    /// The `part` of the `index`-th distinct constant table of a module.
    pub fn constant_table(index: usize, part: ConstantTablePart) -> Self {
        Self::of(SymbolKind::ConstantTable { index, part })
    }

    /// This symbol specialized for the gpu-resident buffers `handles` passes:
    /// each entry is an argument position and the device handle it carries.
    pub fn with_residency(mut self, handles: &[(usize, DeviceHandleId)]) -> Self {
        self.residency.extend_from_slice(handles);
        self
    }

    /// The method this symbol names when it is a method of `owner` at the
    /// type arguments `owner_args`.
    pub fn method_of<'t>(
        &self,
        owner: &str,
        owner_args: impl IntoIterator<Item = &'t Type>,
    ) -> Option<&str> {
        let SymbolKind::Method {
            owner: own,
            owner_args: own_args,
            method,
            ..
        } = &self.kind
        else {
            return None;
        };
        (own == owner && *own_args == tokens(owner_args)).then_some(method.as_str())
    }

    /// Whether one of this symbol's type arguments has no name of its own:
    /// every type the token grammar cannot name spells alike, so such a symbol
    /// stands for every instantiation at any of them and names none.
    pub fn has_an_unnameable_argument(&self) -> bool {
        let unnameable = |args: &[Token]| {
            args.iter()
                .any(|token| token == token::UNSPELLABLE_TYPE_TOKEN)
        };
        match &self.kind {
            SymbolKind::Function { args, .. }
            | SymbolKind::Vtable { args, .. }
            | SymbolKind::TypeThunk {
                subject: ThunkSubject::Named { args, .. },
                ..
            } => unnameable(args),
            SymbolKind::Method {
                owner_args,
                method_args,
                ..
            } => unnameable(owner_args) || unnameable(method_args),
            SymbolKind::Closure { context_args, .. } => unnameable(context_args),
            SymbolKind::TypeThunk {
                subject: ThunkSubject::Environment(closure),
                ..
            } => closure.has_an_unnameable_argument(),
            SymbolKind::SlotAdapter { target, .. } => target.has_an_unnameable_argument(),
            SymbolKind::TypeThunk {
                subject: ThunkSubject::Structural(_),
                ..
            }
            | SymbolKind::GpuKernel { .. }
            | SymbolKind::Runtime(_)
            | SymbolKind::Entry
            | SymbolKind::ClosureTrampoline(_)
            | SymbolKind::KernelDatum { .. }
            | SymbolKind::StringLiteral { .. }
            | SymbolKind::ConstantTable { .. } => false,
        }
    }

    /// Whether this symbol names a function the program declares — at the top
    /// level, at its type arguments when it has any, or in a body, called
    /// directly — and not a method, a closure,
    /// the entry point, a compiler-synthesized body or a copy specialized for
    /// the gpu-resident buffers a call passes.
    pub fn is_plain_function(&self) -> bool {
        matches!(self.kind, SymbolKind::Function { .. }) && self.residency.is_empty()
    }

    /// Whether this symbol names a method of a type the program declares or
    /// instantiates, whose first parameter is its receiver when it has one.
    pub fn is_method(&self) -> bool {
        matches!(self.kind, SymbolKind::Method { .. })
    }

    /// The type owning the method this symbol names, and the method's name,
    /// whatever instantiation or residency it is compiled for; `None` for
    /// any other symbol.
    pub fn method_owner(&self) -> Option<(&str, &str)> {
        let SymbolKind::Method { owner, method, .. } = &self.kind else {
            return None;
        };
        Some((owner, method))
    }

    /// Whether this symbol names a copy of a generic method, compiled at type
    /// arguments of the method's own.
    pub fn is_generic_method_copy(&self) -> bool {
        matches!(&self.kind, SymbolKind::Method { method_args, .. } if !method_args.is_empty())
    }

    /// The name of the method this symbol names, when it names one compiled
    /// for no gpu-resident buffers a call passes; `None` for any other symbol.
    pub fn plain_method_name(&self) -> Option<&str> {
        match &self.kind {
            SymbolKind::Method { method, .. } if self.residency.is_empty() => Some(method),
            SymbolKind::Method { .. }
            | SymbolKind::Function { .. }
            | SymbolKind::Vtable { .. }
            | SymbolKind::Closure { .. }
            | SymbolKind::GpuKernel { .. }
            | SymbolKind::Runtime(_)
            | SymbolKind::Entry
            | SymbolKind::TypeThunk { .. }
            | SymbolKind::ClosureTrampoline(_)
            | SymbolKind::KernelDatum { .. }
            | SymbolKind::StringLiteral { .. }
            | SymbolKind::ConstantTable { .. }
            | SymbolKind::SlotAdapter { .. } => None,
        }
    }

    /// Whether the runtime library, not this compilation, provides the body.
    pub fn is_runtime(&self) -> bool {
        matches!(self.kind, SymbolKind::Runtime(_))
    }

    /// The C name of a function the runtime library exports; `None` for any
    /// other symbol.
    pub fn runtime_name(&self) -> Option<&str> {
        match &self.kind {
            SymbolKind::Runtime(callee) => Some(&callee.name),
            SymbolKind::Function { .. }
            | SymbolKind::Method { .. }
            | SymbolKind::Vtable { .. }
            | SymbolKind::Closure { .. }
            | SymbolKind::GpuKernel { .. }
            | SymbolKind::Entry
            | SymbolKind::TypeThunk { .. }
            | SymbolKind::ClosureTrampoline(_)
            | SymbolKind::KernelDatum { .. }
            | SymbolKind::StringLiteral { .. }
            | SymbolKind::ConstantTable { .. }
            | SymbolKind::SlotAdapter { .. } => None,
        }
    }

    /// What the runtime function this symbol names does; `None` for any
    /// other symbol.
    pub fn runtime_effect(&self) -> Option<&RuntimeEffect> {
        let SymbolKind::Runtime(callee) = &self.kind else {
            return None;
        };
        Some(callee.effect())
    }

    /// The name the linker knows this symbol by.
    pub fn link_name(&self) -> String {
        // Pre-allocate a reasonable capacity (64 bytes) to prevent intermediate
        // heap reallocations during Display formatting of symbol names on hot lowering paths.
        let mut name = String::with_capacity(64);
        let _ = write!(name, "{}", self);
        name
    }

    /// The name a WGSL module declares this symbol under, spelled with
    /// identifier characters only. A compiler-emitted kernel's entry point is
    /// spelled exactly as the host names it when it launches it.
    pub fn wgsl_name(&self) -> String {
        wgsl::Wgsl(self).to_string()
    }

    /// The identifiers of the module a top-level function is declared in, or
    /// that keeps the type a method, vtable or thunk belongs to private; none
    /// for every other symbol.
    fn module(&self) -> impl Iterator<Item = &str> {
        let (function_module, type_owner) = self.module_parts();
        function_module
            .iter()
            .map(String::as_str)
            .chain(type_owner.into_iter().flat_map(type_identity::module_path))
    }

    /// The module path a top-level function is declared in, and the type
    /// whose module keeps a method, vtable or thunk private; an adapter's
    /// are its target's.
    fn module_parts(&self) -> (&[String], Option<&str>) {
        match &self.kind {
            SymbolKind::SlotAdapter { target, .. } => target.module_parts(),
            SymbolKind::Function { module, .. } => (module.path(), None),
            SymbolKind::Method { owner: name, .. }
            | SymbolKind::Vtable { class: name, .. }
            | SymbolKind::TypeThunk {
                subject: ThunkSubject::Named { name, .. },
                ..
            } => (&[], Some(name)),
            SymbolKind::Closure { .. }
            | SymbolKind::GpuKernel { .. }
            | SymbolKind::Runtime(_)
            | SymbolKind::Entry
            | SymbolKind::TypeThunk {
                subject: ThunkSubject::Structural(_) | ThunkSubject::Environment(_),
                ..
            }
            | SymbolKind::ClosureTrampoline(_)
            | SymbolKind::KernelDatum { .. }
            | SymbolKind::StringLiteral { .. }
            | SymbolKind::ConstantTable { .. } => (&[], None),
        }
    }

    fn of(kind: SymbolKind) -> Self {
        Self {
            kind,
            residency: Vec::new(),
        }
    }
}

impl fmt::Display for Symbol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            SymbolKind::Runtime(callee) => f.write_str(&callee.name),
            SymbolKind::Entry => f.write_str(ENTRY_NAME),
            SymbolKind::GpuKernel { .. }
            | SymbolKind::KernelDatum { .. }
            | SymbolKind::StringLiteral { .. }
            | SymbolKind::ConstantTable { .. } => wgsl::write_kind(f, &self.kind),
            SymbolKind::Function { .. }
            | SymbolKind::Method { .. }
            | SymbolKind::Vtable { .. }
            | SymbolKind::Closure { .. }
            | SymbolKind::TypeThunk { .. }
            | SymbolKind::ClosureTrampoline(_)
            | SymbolKind::SlotAdapter { .. } => {
                write_root(f, self.module())?;
                write_residency(f, &self.residency)?;
                f.write_char(SEGMENT_SEPARATOR)?;
                write_definition(f, &self.kind)
            }
        }
    }
}

/// The first segment of a Miri symbol: `miri`, then each identifier of the
/// module a function is declared in, or that keeps the type a definition
/// belongs to private: `miri$local$shapes`.
fn write_root<'m>(
    f: &mut fmt::Formatter<'_>,
    module: impl Iterator<Item = &'m str>,
) -> fmt::Result {
    f.write_str(ROOT)?;
    write_arguments(f, module)
}

/// The segments after the root of a symbol for something the program defines
/// or the compiler synthesizes from one.
fn write_definition(f: &mut fmt::Formatter<'_>, kind: &SymbolKind) -> fmt::Result {
    match kind {
        SymbolKind::Function {
            name, args, nested, ..
        } => {
            if let Some(statement) = nested {
                write!(
                    f,
                    "{MARKER}{DECLARED_IN_BODY_MARKER}{statement}{SEGMENT_SEPARATOR}"
                )?;
            }
            write_item(f, name, args)
        }
        SymbolKind::Method {
            owner,
            owner_args,
            method,
            method_args,
        } => {
            write_type_item(f, owner, owner_args)?;
            f.write_char(SEGMENT_SEPARATOR)?;
            write_item(f, method, method_args)
        }
        SymbolKind::Vtable { class, args } => {
            write_type_item(f, class, args)?;
            write_marker_segment(f, VTABLE_MARKER)
        }
        SymbolKind::Closure {
            kind,
            id,
            context_args,
        } => write_closure(f, kind, *id, context_args),
        SymbolKind::TypeThunk { kind, subject } => write_thunk(f, *kind, subject),
        SymbolKind::ClosureTrampoline(shape) => {
            write!(f, "{MARKER}{TRAMPOLINE_MARKER}")?;
            shape.write_tokens(f, "$", ".")
        }
        SymbolKind::SlotAdapter { target, owned } => {
            write_definition(f, &target.kind)?;
            write_marker_segment(f, OWNING_ADAPTER_MARKER)?;
            write_arguments(
                f,
                owned.iter().map(|&is_owned| owned_position_token(is_owned)),
            )
        }
        SymbolKind::Runtime(_)
        | SymbolKind::Entry
        | SymbolKind::GpuKernel { .. }
        | SymbolKind::KernelDatum { .. }
        | SymbolKind::StringLiteral { .. }
        | SymbolKind::ConstantTable { .. } => wgsl::write_kind(f, kind),
    }
}

/// A declared type's name, without the module path the root already carries,
/// followed by each of its argument tokens.
fn write_type_item(f: &mut fmt::Formatter<'_>, identity: &str, args: &[Token]) -> fmt::Result {
    write_item(f, type_identity::source_name(identity), args)
}

/// An identifier followed by each of its argument tokens: `pick$int$String`.
fn write_item(f: &mut fmt::Formatter<'_>, name: &str, args: &[Token]) -> fmt::Result {
    f.write_str(name)?;
    write_arguments(f, args)
}

/// A trailing segment the compiler synthesizes: `.$vtable`, `.$drop`.
fn write_marker_segment(f: &mut fmt::Formatter<'_>, marker: &str) -> fmt::Result {
    write!(f, "{SEGMENT_SEPARATOR}{MARKER}{marker}")
}

fn write_closure(
    f: &mut fmt::Formatter<'_>,
    kind: &ClosureKind,
    id: usize,
    context_args: &[Token],
) -> fmt::Result {
    let marker = match kind {
        ClosureKind::Lambda => LAMBDA_MARKER,
        ClosureKind::FunctionReference(_) => FUNCTION_REFERENCE_MARKER,
        ClosureKind::NestedFunction(_) => NESTED_FUNCTION_MARKER,
        ClosureKind::SlotAdapter { .. } => SLOT_ADAPTER_MARKER,
    };
    write!(f, "{MARKER}{marker}{id}")?;
    write_arguments(f, context_args)?;
    match kind {
        ClosureKind::Lambda => Ok(()),
        ClosureKind::FunctionReference(name) | ClosureKind::NestedFunction(name) => {
            write!(f, "{SEGMENT_SEPARATOR}{name}")
        }
        ClosureKind::SlotAdapter { position } => write!(f, "{SEGMENT_SEPARATOR}{position}"),
    }
}

/// The token an adapter's symbol spells one position with: `1` where it
/// owns the position, `0` where it lends it.
pub(super) fn owned_position_token(is_owned: bool) -> &'static str {
    if is_owned {
        "1"
    } else {
        "0"
    }
}

fn write_thunk(f: &mut fmt::Formatter<'_>, kind: ThunkKind, subject: &ThunkSubject) -> fmt::Result {
    match subject {
        ThunkSubject::Named { name, args } => {
            write_type_item(f, name, args)?;
            write_marker_segment(f, thunk_marker(kind))
        }
        ThunkSubject::Structural(encoding) => write!(
            f,
            "{MARKER}{}{SEGMENT_SEPARATOR}{encoding}",
            thunk_marker(kind)
        ),
        ThunkSubject::Environment(closure) => {
            write_definition(f, &closure.kind)?;
            write_marker_segment(f, thunk_marker(kind))
        }
    }
}

fn thunk_marker(kind: ThunkKind) -> &'static str {
    match kind {
        ThunkKind::Drop => "drop",
        ThunkKind::Decref => "decref",
        ThunkKind::Clone => crate::ast::implicit_methods::CLONE_METHOD_NAME,
        ThunkKind::Compare => crate::ast::implicit_methods::ORDERING_METHOD_NAME,
        ThunkKind::Equals => crate::ast::implicit_methods::EQUALS_METHOD_NAME,
        ThunkKind::Hash => crate::ast::types::HASH_METHOD_NAME,
    }
}

/// Each of `segments` after a `$`: a definition's argument tokens, or the
/// identifiers of the module a root names.
fn write_arguments<S: AsRef<str>>(
    f: &mut fmt::Formatter<'_>,
    segments: impl IntoIterator<Item = S>,
) -> fmt::Result {
    segments.into_iter().try_for_each(|segment| {
        f.write_char(MARKER)?;
        f.write_str(segment.as_ref())
    })
}

/// The segment naming the gpu-resident buffers a specialization is for, right
/// after the root: `miri.$gpu$p0h1.scale`. Each gpu-resident argument
/// contributes its position and device handle, so distinct buffers specialize
/// to distinct bodies and one buffer reused across calls maps to one.
///
/// It precedes the definition rather than following it because some
/// definitions end in a name the symbol only carries — the target of a
/// function reference, the function a nested closure is declared as — and a
/// suffix after one of those could be read as part of it.
fn write_residency(
    f: &mut fmt::Formatter<'_>,
    residency: &[(usize, DeviceHandleId)],
) -> fmt::Result {
    if residency.is_empty() {
        return Ok(());
    }
    write!(f, "{SEGMENT_SEPARATOR}{MARKER}{RESIDENCY_MARKER}")?;
    residency
        .iter()
        .try_for_each(|(position, handle)| write!(f, "{MARKER}p{position}h{}", handle.0))
}

/// The types a body is lowered at — its receiver, then its substitution in a
/// stable order — spelled as the tokens a symbol's arguments are.
///
/// A body written once is lowered once per instantiation, and what it lowers
/// out of itself differs between those lowerings wherever they differ in
/// these types. Two lowerings share a key exactly where a symbol built from
/// the same types would be shared.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct InstantiationKey(Vec<Token>);

impl InstantiationKey {
    /// The key of a lowering at `types`, in the order given.
    pub fn of<'t>(types: impl IntoIterator<Item = &'t Type>) -> Self {
        Self(tokens(types))
    }
}

fn thunk_tokens<'t>(types: impl IntoIterator<Item = &'t Type>) -> Vec<Token> {
    spelled_tokens(types, token::thunk_argument_token)
}

fn tokens<'t>(types: impl IntoIterator<Item = &'t Type>) -> Vec<Token> {
    spelled_tokens(types, type_kind_to_mangle_str)
}

/// The token `spell` gives each of `types`, in order.
fn spelled_tokens<'t>(
    types: impl IntoIterator<Item = &'t Type>,
    spell: for<'k> fn(&'k TypeKind) -> Cow<'k, str>,
) -> Vec<Token> {
    types
        .into_iter()
        .map(|ty| Cow::Owned(spell(&ty.kind).into_owned()))
        .collect()
}
