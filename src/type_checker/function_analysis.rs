// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Function metadata tracking for type checking.
//!
//! This module provides the [`FunctionAnalysis`] struct, which encapsulates
//! function bodies, parameter residency information, and GPU callability analysis
//! that were previously directly on [`TypeChecker`].
//!
//! [`TypeChecker`]: super::TypeChecker

use super::context::{FunctionSite, SymbolInfo};
use super::module_loader::PROGRAM_MODULE;
use super::place_key::ConstantIndexes;
use super::FnResidency;
use crate::ast::Statement;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// How a call to a name is compiled, as the declaration the name resolved to
/// where it was written says — never as the name is spelled, since a program
/// may declare a function under any name a runtime export or an intrinsic has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalleeKind {
    /// A function the runtime library exports, declared with `runtime`.
    Runtime,
    /// A declaration made `intrinsic`, whose meaning the compiler supplies;
    /// its name says which intrinsic it is.
    Intrinsic,
    /// A function this compilation lowers, or a name that is no function.
    Program,
    /// A built-in variant constructor — `Some`, `Ok`, `Err` — which wraps its
    /// argument and calls nothing. No declaration is one, so [`CalleeKind::of`]
    /// never answers it; the identifier is recorded where it is resolved.
    VariantConstructor,
}

impl CalleeKind {
    /// The kind of callee the declaration `info` declares.
    pub(crate) fn of(info: &SymbolInfo) -> Self {
        if info.is_runtime {
            CalleeKind::Runtime
        } else if info.is_intrinsic {
            CalleeKind::Intrinsic
        } else {
            CalleeKind::Program
        }
    }
}

/// Which source file a declaration is made in: the program's own file, or a
/// module a `use` loaded. The program's file is told apart by how it was
/// loaded, never by a name, so a module a `use` names `Main` — or anything
/// else — is never taken for it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ModuleId {
    /// The program's own file, which no `use` names.
    Program,
    /// A module a `use` loaded, by the identifiers of the path it named the
    /// module by: `["local", "geometry", "shapes"]`, `["system", "math"]`.
    Imported(Vec<String>),
}

impl ModuleId {
    /// The module a `use` loaded as `path`: `system.math`.
    pub(crate) fn imported(path: &str) -> Self {
        ModuleId::Imported(path.split('.').map(str::to_string).collect())
    }

    /// The module declarations made while checking under the module name
    /// `module` belong to. The program's file is checked under a name no
    /// `use` path can spell, and every loaded module under the path its
    /// `use` wrote.
    pub(crate) fn checked_as(module: &str) -> Self {
        if module == PROGRAM_MODULE {
            ModuleId::Program
        } else {
            Self::imported(module)
        }
    }

    /// The identifiers of the path a `use` names this module by; none for
    /// the program's own file.
    pub fn path(&self) -> &[String] {
        match self {
            ModuleId::Program => &[],
            ModuleId::Imported(path) => path,
        }
    }
}

/// A function as its declaration identifies it: the module that declares
/// it, the name it is declared under there and, for one a body declares,
/// that declaration. Two modules may each declare a function of one name, as
/// may two bodies, and a body may declare one of a top-level function's name;
/// each is its own function.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DeclaredFunction {
    /// The module the function is declared in.
    pub module: ModuleId,
    /// The name the function is declared under, which an import alias does
    /// not change.
    pub name: String,
    /// The id of the statement declaring the function when a body declares
    /// it; `None` for a top-level function.
    pub nested: Option<usize>,
}

impl DeclaredFunction {
    /// The function a name written as `written` resolved to, `info` being
    /// the declaration it resolved to; `None` when that declares no function.
    /// A binding holding a function value is one such: it shares nothing with
    /// a function of its name but the name.
    pub(crate) fn resolved(written: &str, info: &SymbolInfo) -> Option<Self> {
        let nested = match info.declares_function? {
            FunctionSite::TopLevel => None,
            FunctionSite::Body(statement) => Some(statement),
        };
        Some(Self {
            module: ModuleId::checked_as(&info.module),
            name: info.original_name.as_deref().unwrap_or(written).to_string(),
            nested,
        })
    }
}

/// The declaration a module-level `const` or `let` read as a value resolved
/// to: the module it is declared in, so two modules' bindings of one name are
/// two bindings, and the name written there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeclaredBinding {
    /// The module the binding is declared in, as the module loader names it.
    pub(crate) module: String,
    /// The name the binding is declared under, which an import alias does
    /// not change.
    pub(crate) name: String,
}

impl DeclaredBinding {
    /// The binding a name written as `written` resolved to, `info` being the
    /// declaration it resolved to; `None` when that is no module-level value.
    pub(crate) fn resolved(written: &str, info: &SymbolInfo) -> Option<Self> {
        info.module_scope.then(|| Self {
            module: info.module.clone(),
            name: info.original_name.as_deref().unwrap_or(written).to_string(),
        })
    }
}

/// Function metadata tracking for GPU analysis and call site validation.
///
/// This struct encapsulates all function-metadata fields that were previously
/// directly on [`TypeChecker`], providing better separation of concerns.
///
/// [`TypeChecker`]: super::TypeChecker
#[derive(Debug)]
pub(crate) struct FunctionAnalysis {
    /// Each user-defined function's body, for GPU callability analysis. Keyed
    /// by declaration, so two modules' functions of one name keep their own.
    /// A method is no [`DeclaredFunction`]: no method's facts are recorded in
    /// this table or the others keyed by one.
    pub(crate) function_bodies: HashMap<DeclaredFunction, Rc<Statement>>,
    /// Each function's parameters' `is_out` flags. Populated during function
    /// declaration checking; used in GPU kernel launch to determine which
    /// buffers are writable.
    pub(crate) function_out_params: HashMap<DeclaredFunction, Vec<bool>>,
    /// The functions declared `@diverges`, which never return to their caller.
    pub(crate) diverging_functions: HashSet<DeclaredFunction>,
    /// The functions declared `@exchanges`, which exchange the values of
    /// their two `out` parameters.
    pub(crate) exchanging_functions: HashSet<DeclaredFunction>,
    /// The callee identifiers that name a function in `diverging_functions`.
    pub(crate) diverging_callees: HashSet<usize>,
    /// The functions declared `@must_use`, whose result every caller reads.
    pub(crate) must_use_functions: HashSet<DeclaredFunction>,
    /// The callee identifiers that name a function in `must_use_functions`.
    pub(crate) must_use_callees: HashSet<usize>,
    /// The classes whose `init` uses `self` for something other than its
    /// fields, so that a class extending one may have an override of its own
    /// run before its constructor is done.
    pub(crate) constructors_using_self: HashSet<String>,
    /// Computed residency verdict for each function (HostOnly or PolymorphicSafe).
    /// Populated during function declaration checking; used at call sites to
    /// determine if gpu-resident args are allowed.
    pub(crate) fn_residencies: HashMap<DeclaredFunction, FnResidency>,
    /// Every identifier expression, by id, that resolved in its scope to a
    /// declaration made `runtime` or `intrinsic` — including one a module body
    /// reaches that the program's own imports leave out of its scope — or to a
    /// built-in variant constructor. Every other expression names a
    /// [`CalleeKind::Program`] callee.
    pub(crate) callee_kinds: HashMap<usize, CalleeKind>,
    /// Every identifier expression, by id, that resolved where it was written
    /// to a module-level `const` or `let`, a function value's included, with the
    /// declaration it resolved to. A later stage reads the binding through it,
    /// never by looking the name up in the program's own scope, which holds
    /// none of what a module sees and may hold another binding of that name.
    pub(crate) module_bindings: HashMap<usize, DeclaredBinding>,
    /// Every identifier expression in kernel code, by id, that resolved to a
    /// `const` a function declares, with that declaration. The kernel reads
    /// the value it stands for, as it does a module-level one, rather than
    /// being passed the launching function's local.
    pub(crate) kernel_constants: HashMap<usize, SymbolInfo>,
    /// The integer each range bound of a parallel loop or frame repeat folds to, by expression id.
    pub(crate) constant_bounds: HashMap<usize, i128>,
    /// The constant each index of a list or an array is, when it is one.
    pub(crate) constant_indexes: ConstantIndexes,
    /// Every callee expression, by id, that names an enum variant built by a
    /// call (`Shape.Circle`, `Option<int>.Some`, a bare `Some`): the enum's
    /// identity and the variant. The id is the one a call marks as its callee,
    /// the member's own for `Type.Variant`.
    pub(crate) variant_callees: HashMap<usize, (String, String)>,
    /// Every identifier expression, by id, that resolved in its scope to a
    /// [`CalleeKind::Program`] function, with the declaration it resolved to.
    pub(crate) declared_callees: HashMap<usize, DeclaredFunction>,
    /// The name each identifier expression that resolved to an `intrinsic`
    /// declaration was declared under, by id. It differs from the written
    /// name when the intrinsic was imported under an alias.
    pub(crate) intrinsic_names: HashMap<usize, String>,
    /// The same for each identifier expression that resolved to a `runtime`
    /// declaration: the name the runtime library exports it under.
    pub(crate) runtime_names: HashMap<usize, String>,
    /// The module of every top-level function declaration, by statement id,
    /// that a module the program imports declares.
    pub(crate) declaring_modules: HashMap<usize, ModuleId>,
    /// Each function a body declares that reads a binding of the bodies
    /// around it, with the first such binding by name. Device code cannot
    /// call one: it runs on the device, where those bindings are not.
    pub(crate) nested_captures: HashMap<DeclaredFunction, NestedCapture>,
    /// Each function, top-level or declared in a body, that reads other
    /// functions: those of the module, those the bodies around it declare
    /// and those its own body declares, in order. Reading one captures
    /// nothing: device code calls the function itself, so a group of them
    /// none of which captures a binding runs on the device together.
    pub(crate) function_reads: HashMap<DeclaredFunction, Vec<DeclaredFunction>>,
    /// Each function a body declares that device code calls, by the id of
    /// its declaring statement: lowering compiles it as a function of its
    /// own, as a top-level one is, which every body calls directly.
    pub(crate) device_nested_functions: HashMap<usize, DeclaredFunction>,
}

/// A binding of the bodies around a function a body declares that the
/// function reads.
#[derive(Debug, Clone)]
pub(crate) struct NestedCapture {
    /// The binding's name.
    pub(crate) name: String,
    /// Whether the binding holds a function, which no parameter of a function
    /// device code calls can take.
    pub(crate) is_function: bool,
}

impl FunctionAnalysis {
    /// Creates a new function analysis tracker.
    pub(crate) fn new() -> Self {
        Self {
            function_bodies: HashMap::new(),
            function_out_params: HashMap::new(),
            diverging_functions: HashSet::new(),
            exchanging_functions: HashSet::new(),
            diverging_callees: HashSet::new(),
            must_use_functions: HashSet::new(),
            must_use_callees: HashSet::new(),
            constructors_using_self: HashSet::new(),
            fn_residencies: HashMap::new(),
            callee_kinds: HashMap::new(),
            variant_callees: HashMap::new(),
            declared_callees: HashMap::new(),
            intrinsic_names: HashMap::new(),
            runtime_names: HashMap::new(),
            module_bindings: HashMap::new(),
            kernel_constants: HashMap::new(),
            constant_bounds: HashMap::new(),
            constant_indexes: ConstantIndexes::default(),
            declaring_modules: HashMap::new(),
            nested_captures: HashMap::new(),
            function_reads: HashMap::new(),
            device_nested_functions: HashMap::new(),
        }
    }
}
