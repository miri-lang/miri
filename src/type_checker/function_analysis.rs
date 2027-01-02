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
use crate::diagnostics::DiagnosticCode;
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
    /// it, or of the lambda literal a `let` of a body binds to the name;
    /// `None` for a top-level function.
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
    /// Every identifier expression, by id, in kernel code or in a closure or
    /// a function a body declares, that resolved to a `const` a body around
    /// it declares, with that declaration. Code running on the device reads
    /// the value it stands for, as it does a module-level one, rather than
    /// being passed the local of the body declaring it.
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
    /// Every identifier expression, by id, that reads a `let` a lambda
    /// literal is bound to ([`SymbolInfo::bound_lambda`]), with the function
    /// that literal is: declared, as one a body declares is, in the module
    /// writing it, under the name of the binding, by the literal. Host code
    /// calls the closure the binding holds; device code calls the function
    /// ([`FunctionAnalysis::device_callee`]).
    pub(crate) lambda_callees: HashMap<usize, DeclaredFunction>,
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
    /// Each function a body declares, a lambda bound by `let` included, that
    /// reads a binding of the bodies around it, with the first such binding
    /// by name. Device code cannot call one: it runs on the device, where
    /// those bindings are not.
    pub(crate) nested_captures: HashMap<DeclaredFunction, NestedCapture>,
    /// Each function, top-level or declared in a body, that reads other
    /// functions: those of the module, those the bodies around it declare
    /// and those its own body declares, in order. Reading one captures
    /// nothing: device code calls the function itself, so a group of them
    /// none of which captures a binding runs on the device together.
    pub(crate) function_reads: HashMap<DeclaredFunction, Vec<DeclaredFunction>>,
    /// Each function a body declares that device code calls, by the id of
    /// its declaring statement, or of the literal for a lambda bound by
    /// `let`: lowering compiles it as a function of its own, as a top-level
    /// one is, which every body calls directly.
    pub(crate) device_nested_functions: HashMap<usize, DeclaredFunction>,
    /// Why a kernel cannot call what the callee expression, by id, names,
    /// for a call a `forall` of a function makes that runs on the host: the
    /// loop is a kernel only in a copy of the function compiled for the
    /// device buffers it is handed, and lowering that copy refuses the call.
    pub(crate) launch_refusals: HashMap<usize, DeviceRefusal>,
}

/// Why device code cannot make a call.
#[derive(Debug, Clone)]
pub struct DeviceRefusal {
    pub code: DiagnosticCode,
    pub message: String,
    pub help: Option<String>,
}

impl DeviceRefusal {
    /// A call through the function value the binding `name` holds as
    /// `holder` says.
    pub(crate) fn of_function_value(name: &str, holder: FunctionValueHolder) -> Self {
        Self {
            code: DiagnosticCode::TarGpuCodeRestriction,
            message: format!(
                "a kernel cannot call through {}: the function it calls must be known at compile \
                 time",
                holder.spelled(name)
            ),
            help: Some(holder.repair(name)),
        }
    }
}

/// A binding of the bodies around a function a body declares that the
/// function reads.
#[derive(Debug, Clone)]
pub(crate) struct NestedCapture {
    /// The binding's name.
    pub(crate) name: String,
    /// How the binding holds a function value, when it does: no parameter of
    /// a function device code calls can take one.
    pub(crate) function_value: Option<FunctionValueHolder>,
}

/// How a binding holds a function value no kernel can call through, because
/// the value is not one function known before the program runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FunctionValueHolder {
    /// A `var`, which another function may be assigned to.
    Var,
    /// A `let` holding a value other than a lambda literal.
    Let,
    /// A parameter, which each call passes its own function.
    Parameter,
    /// Any other binding: a loop's, a pattern's, or one of a module, whose
    /// top-level statements never run.
    Other,
}

impl FunctionValueHolder {
    /// How `info`, a binding, holds a function value, when it holds one no
    /// kernel can call through. A function's own declaration holds none, and
    /// a lambda literal bound by `let` is one a kernel calls.
    pub(crate) fn of(info: &SymbolInfo) -> Option<Self> {
        if !info.holds_function_value() || info.bound_lambda.is_some() {
            return None;
        }
        Some(if info.is_parameter {
            Self::Parameter
        } else if info.mutable {
            Self::Var
        } else if info.declaration_keyword_start.is_some() && !info.module_scope {
            Self::Let
        } else {
            Self::Other
        })
    }

    /// The binding `name`, as the code spells its declaration.
    pub(crate) fn spelled(self, name: &str) -> String {
        match self {
            Self::Var => format!("'var {name}'"),
            Self::Let => format!("'let {name}'"),
            Self::Parameter => format!("the parameter '{name}'"),
            Self::Other => format!("'{name}'"),
        }
    }

    /// The repair for device code reaching the function value `name` holds.
    pub(crate) fn repair(self, name: &str) -> String {
        match self {
            Self::Var => format!("declare '{name}' with `let`, or as a function"),
            Self::Let => format!(
                "bind '{name}' to a lambda written in the `let` itself, or declare it as a function"
            ),
            Self::Parameter => format!(
                "call a function, or a lambda bound with `let`, by its own name instead of \
                 through '{name}'"
            ),
            Self::Other => format!("declare '{name}' as a function"),
        }
    }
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
            lambda_callees: HashMap::new(),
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
            launch_refusals: HashMap::new(),
        }
    }

    /// The function device code reading the identifier expression `expr_id`
    /// calls: the one it resolved to, or the lambda literal the `let` it
    /// reads is bound to.
    pub(crate) fn device_callee(&self, expr_id: usize) -> Option<&DeclaredFunction> {
        (self.declared_callees.get(&expr_id)).or_else(|| self.lambda_callees.get(&expr_id))
    }
}
