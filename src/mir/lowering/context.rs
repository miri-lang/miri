// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use super::compilation_ids::{new_shared_compilation_ids, SharedCompilationIds};
use crate::ast::expression::Expression;
use crate::ast::type_arguments::TypeArgument;
use crate::ast::types::{Type, TypeKind};
use crate::diagnostics::DiagnosticCode;
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::compiler_intrinsics::compiler_intrinsic;
use crate::mir::declaration::Declaration;
use crate::mir::lambda::LambdaInfo;
use crate::mir::module::Import;
use crate::mir::place::{Local, Place};
use crate::mir::symbol::{ClosureKind, InstantiationKey, RuntimeCallee, Symbol};
use crate::mir::{
    BasicBlock, BasicBlockData, Body, ExecutionModel, LocalDecl, Operand, StatementKind, Terminator,
};
use crate::type_checker::{CalleeKind, DeclaredFunction};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::expression::identifier_expr::module_binding_without_value;
use super::expression::unshare::ElementPath;
use super::interrupted_evaluations::{Evaluation, InterruptedEvaluation};

/// What a name the body mentions resolves to while it is lowered.
#[derive(Debug, Clone)]
pub(crate) enum NameBinding {
    /// A binding held in a local of its own.
    Local(Local),
    /// The binding of a `for` loop whose body writes through it: it has no
    /// local, and every mention of it reads or writes the element slot the
    /// loop is at.
    ElementSlot(ElementPath),
}

/// The names in sight at a point of the body, each with what it resolves to.
pub(crate) type NameMap = HashMap<Rc<str>, NameBinding>;

/// The point of a body a scope opened at, which every path through the scope
/// passes.
#[derive(Debug, Clone, Copy)]
struct ScopeOpening {
    /// The block being lowered then.
    block: BasicBlock,
    /// How many statements that block already held.
    statement: usize,
    /// How many locals the body already had: a later one was declared inside
    /// the scope.
    locals: usize,
}

impl ScopeOpening {
    /// The point after everything lowered into `block` of `body` so far.
    fn at_end_of(body: &Body, block: BasicBlock) -> Self {
        Self {
            block,
            statement: (body.basic_blocks.get(block.0)).map_or(0, |data| data.statements.len()),
            locals: body.local_decls.len(),
        }
    }
}

/// Tracks variables introduced in a single scope level.
/// When a scope is exited, these bindings are removed from the name map,
/// and any shadowed names are restored.
#[derive(Debug, Clone)]
pub struct ScopeData {
    /// Every binding this scope declared, with the local it declared. A `let`
    /// may redeclare a name its own scope already bound, so a name can appear
    /// here more than once, each time with its own local; the scope releases
    /// each of those locals, not whatever the name resolves to when it ends.
    pub introduced: Vec<(Rc<str>, Local)>,
    /// The binding each name had when this scope began, for the names the
    /// scope rebinds, restored when it ends.
    pub(crate) shadowed: NameMap,
    /// Every name this scope bound to an element slot rather than a local:
    /// a part of a destructured loop variable, unbound when the scope ends.
    slot_names: Vec<Rc<str>>,
    /// Unnamed locals this scope releases alongside its bindings. A temp holds
    /// a value no name refers to, so nothing else can release it; giving the
    /// scope that job is what makes it survive an early exit, where only the
    /// scope walk runs.
    pub owned_temps: Vec<Local>,
    /// Where in the body this scope opened.
    opening: ScopeOpening,
}

impl ScopeData {
    fn new(opening: ScopeOpening) -> Self {
        Self {
            // Most scopes introduce only a few variables
            introduced: Vec::with_capacity(4),
            shadowed: HashMap::with_capacity(4),
            slot_names: Vec::new(),
            owned_temps: Vec::new(),
            opening,
        }
    }
}

#[derive(Debug, Clone)]
pub struct LoopContext {
    pub break_target: BasicBlock,
    pub continue_target: BasicBlock,
    /// Number of scope-stack frames active when `enter_loop` was called.
    /// Used by `emit_break_cleanup` to know which scopes are "inside" the loop.
    pub scope_depth: usize,
}

/// One index's pass of a host `forall`, while its body is lowered.
#[derive(Debug, Clone, Copy)]
pub struct PassContext {
    /// Where the pass ends: the block that steps to the next index.
    pub end: BasicBlock,
    /// Number of scope-stack frames active when the pass was entered: a
    /// `return` in the body releases what the frames above them hold.
    pub scope_depth: usize,
}

pub struct LoweringContext<'a> {
    pub body: Body,
    /// What each name in sight resolves to; read through
    /// [`Self::resolve_name`].
    variable_map: NameMap,
    pub current_block: BasicBlock,
    pub type_checker: &'a crate::type_checker::TypeChecker,
    /// Stack of scopes for tracking variable visibility
    pub scope_stack: Vec<ScopeData>,
    /// Pool of reusable scopes to reduce allocations
    pub scope_pool: Vec<ScopeData>,
    /// Stack of loops for tracking break/continue targets
    pub loop_stack: Vec<LoopContext>,
    /// Each enclosing host `forall` pass, innermost last.
    passes: Vec<PassContext>,
    /// The types whose values a failing assertion's message is being rendered
    /// at, outermost first. A type met again inside its own rendering is shown
    /// as `…` there, so a type that holds itself is rendered to a bound, not
    /// expanded without end.
    pub rendered_types: Vec<TypeKind>,
    /// Temps that hold a value another local owns and must therefore never be
    /// released. A coercion re-spelling a live value's type produces one.
    pub borrowed_temps: std::collections::HashSet<Local>,
    /// Temps an innermost scope holds for the statement being lowered rather
    /// than for the scope: each is released where its statement ends
    /// ([`Self::register_statement_temp`]).
    statement_temps: Vec<Local>,
    /// The expression being lowered, until a statement inside it interrupts
    /// it.
    evaluation: Option<Evaluation>,
    /// The expressions statements inside them interrupted, outermost first:
    /// an exit releases what each it leaves still holds.
    interrupted: Vec<InterruptedEvaluation>,
    /// The environment pointer a nested function's name resolves to inside its
    /// own body, mapped to the function's type. The pointer is the function's
    /// closure, borrowed; reading it as a value, or capturing it, must take its
    /// own reference.
    pub self_references: HashMap<Local, Type>,
    /// Lambda bodies collected during lowering
    pub lambda_bodies: Vec<LambdaInfo>,
    /// What the body being lowered asks the pipeline to lower or settle next;
    /// handed over beside the body once it is lowered.
    pub requests: crate::mir::lowering::requests::LoweringRequests,
    /// Type declarations collected during lowering
    pub declarations: Vec<Declaration>,
    /// Imports collected during lowering
    pub imports: Vec<Import>,
    /// Whether this is a release build (e.g. strip debug names)
    pub is_release: bool,
    /// Source text of the file being lowered, used to convert byte spans into
    /// human-readable line numbers for diagnostics emitted at run time
    /// (e.g. assertion failure messages).
    pub source: Option<&'a str>,
    /// Absolute or relative path of the source file being lowered.
    pub source_path: Option<&'a str>,
    /// Substitution map from the class's generic parameters (`T`, …) to the
    /// concrete instantiation types, when lowering a monomorphized generic-class
    /// method. Empty for ordinary (non-monomorphized) lowering. Used to resolve
    /// a `T`-typed intrinsic element read (e.g. `self.items.element_at(0)`) to
    /// the instantiation's concrete type instead of the pointer-width fallback.
    pub generic_subs: HashMap<String, Type>,
    /// Type that the `Self` keyword names inside the body being lowered: the
    /// enclosing class when lowering a class method, `None` for a free
    /// function. `Self` is absent from `type_definitions`, so a declared type
    /// that still spells it resolves to no layout at all and reads fields at
    /// the wrong offsets; consult this before a declared type becomes a local.
    pub self_type: Option<Type>,
    /// The substitution reading `Self` as the class `self_type` names, built
    /// once per body by [`Self::set_self_type`]; empty outside a class body.
    self_pin: HashMap<String, Type>,
    /// Whether the body is a trait default lowered for the class `self_type`
    /// names. Its types were checked with `Self` a parameter of the trait, so
    /// a generic class it spells at `Self` is an instantiation the checker
    /// never registered.
    pub lowers_trait_default: bool,
    /// Whether the body is device code: a kernel's, or a function a body
    /// declares lowered as a function of its own because device code calls
    /// it. Every function it reads is one device code reaches, lowered as a
    /// function of its own where it is declared; a function it declares and
    /// never reads lowers to nothing.
    pub lowers_device_code: bool,

    /// The gpu-resident parameters this body was specialized for, as argument
    /// position and device handle.
    ///
    /// A `GpuLaunchSafe` function is lowered once per residency pattern its
    /// callers use, and each lowering emits the closures written in its body
    /// again. Those copies are otherwise indistinguishable — a specialization
    /// is a free function and substitutes no generic — so this is the axis that
    /// tells their symbols apart.
    pub residency_handles: Vec<(usize, crate::mir::body::DeviceHandleId)>,
    /// Per-compilation allocator of deterministic kernel-name indices. Shared
    /// across every body lowered in one compilation (and inherited by nested
    /// lambda/block contexts) so kernel names are unique within the build and
    /// stable across builds. Defaults to a private allocator; the compilation
    /// driver injects the shared one via [`LoweringContext::use_compilation_ids`].
    pub compilation_ids: SharedCompilationIds,
    /// The operands the type checker holds that this body has lowered
    /// through [`super::sequencing::hold`]; see
    /// [`super::sequencing::check_every_hold_lowered`].
    pub held_reads: super::sequencing::HeldReads,
    /// The binding each argument the type checker records as consumed was
    /// read from where it was lowered, by the argument's expression id: the
    /// site consuming it ends exactly that binding
    /// ([`super::variable::consumed_read`]).
    pub(crate) consumed_reads: HashMap<usize, super::variable::ConsumedRead>,
    /// The slot each variable held by path keeps its values of its own in,
    /// by the variable's local ([`super::held_by_path`]).
    pub(crate) owner_slots: HashMap<Local, Local>,
    /// The slot each temporary holding a branching value keeps the value
    /// built on one of its paths in, by the temporary's local
    /// ([`super::fresh_value_slots`]).
    pub(crate) fresh_value_slots: HashMap<Local, Local>,
    /// The index in the scope stack of the scope around each `match` whose
    /// arms store their values into a local, by that local
    /// ([`Self::lend_to_value`]).
    value_scopes: HashMap<Local, usize>,
    /// The locals a branch stored a resource into that a place keeps holding:
    /// each names the resource while the place's owner lives.
    pub(crate) lent_branch_values: HashSet<Local>,
    /// The argument positions the function each argument a call hands a
    /// lending function-typed parameter is lent, by the argument's
    /// expression id
    /// ([`crate::type_checker::TypeChecker::parameters_lent_at_run_time`]).
    /// The lowering building that function's closure — a lambda's body, a
    /// function reference's forwarding thunk — takes the entry out and owns
    /// none of those positions; an entry left in place makes the call adapt
    /// the function instead.
    pub(crate) lent_values: HashMap<usize, std::collections::BTreeSet<usize>>,
    /// While a keeper call hands over matched payloads, the subjects the
    /// takes out of them left to end, once each, when every payload of the
    /// call is out (`kept_parameters::hand_over_matched_payloads`); `None`
    /// anywhere else, where a take ends its subject itself.
    pub(crate) deferred_subject_ends: Option<Vec<Local>>,
    /// The locals each `match` holds its scrutinee in, by the scrutinee's
    /// expression id: a keeper taking a payload of a scrutinee the scope owns
    /// ends them where the payload is handed over
    /// ([`super::kept_parameters::hand_over_kept_arguments`]).
    pub(crate) matched_scrutinees: HashMap<usize, Vec<Local>>,
    /// The place each payload binding of a `Some(..)` or enum variant
    /// pattern was bound out of, by the binding's local: its subject's
    /// payload, `o.0` or `e.1`. The local a pattern nested in a payload
    /// reads it into (`E.A(Some(r))`) is one too. A keeper taking the binding is handed the
    /// subject's own reference, or the payload taken out of the block the
    /// subject holds ([`super::kept_parameters::hand_over_kept_arguments`]).
    pub(crate) bound_payloads: HashMap<Local, Place>,
    /// Each name an arm's alternatives bind (`E.A(r) | E.B(r)`), by the
    /// arm's local, with the tag telling which alternative matched and each
    /// alternative's own binding: a keeper taking the name is handed the
    /// payload taken out of the subject at the place the alternative that
    /// matched read it ([`super::kept_parameters::hand_over_kept_arguments`]).
    pub(crate) alternative_payloads:
        HashMap<Local, super::expression::match_nested::AlternativePayloads>,
}

/// A source file as lowering reads spans against it: the number the body
/// records, the path diagnostics name and the text lines are counted in.
#[derive(Debug, Clone, Copy)]
pub struct SourceFile<'a> {
    pub id: Option<crate::error::SourceId>,
    pub path: Option<&'a str>,
    pub text: Option<&'a str>,
}

impl<'a> SourceFile<'a> {
    /// The program's own file.
    fn of_program(checker: &'a crate::type_checker::TypeChecker) -> Self {
        Self {
            id: Some(crate::error::SourceId::PROGRAM),
            path: checker.entry_source_path.as_deref(),
            text: checker.entry_source.as_deref(),
        }
    }

    /// The file an imported module was read from.
    fn of_module(module: &'a crate::type_checker::ModuleSource) -> Self {
        Self {
            id: Some(module.id),
            path: Some(&module.path),
            text: Some(&module.text),
        }
    }
}

impl<'a> LoweringContext<'a> {
    /// The runtime entry point a loaded `runtime` declaration exports as
    /// `name`, carrying what that declaration states it does.
    ///
    /// # Errors
    ///
    /// An internal compiler error when no loaded declaration exports `name`,
    /// or when the compiler's own table also lists it: lowering calls a
    /// declared entry point only from a module the program reaches, and an
    /// entry point is described in exactly one place.
    pub fn declared_runtime(&self, name: &str, span: Span) -> Result<RuntimeCallee, LoweringError> {
        let declared = self.type_checker.runtime_effects.get(name);
        match (declared, compiler_intrinsic(name)) {
            (Some(effect), None) => Ok(RuntimeCallee::new(name, Rc::clone(effect))),
            (Some(_), Some(_)) => Err(LoweringError::internal(
                DiagnosticCode::MirValidationFailed,
                format!("the runtime entry point `{name}` is both declared and called only by the compiler"),
                span,
            )),
            (None, Some(_)) | (None, None) => Err(LoweringError::internal(
                DiagnosticCode::MirValidationFailed,
                format!("no loaded `runtime` declaration states what `{name}` does"),
                span,
            )),
        }
    }

    /// The operand naming the declared runtime entry point `name`; see
    /// [`LoweringContext::declared_runtime`].
    pub fn declared_runtime_operand(
        &self,
        name: &str,
        span: Span,
    ) -> Result<Operand, LoweringError> {
        Ok(Operand::runtime(self.declared_runtime(name, span)?, span))
    }

    /// Allocates the next device handle of this compilation.
    ///
    /// Drawn from the shared per-compilation allocator so that repeated
    /// compilations of the same source in one process assign the same handles.
    pub fn fresh_device_handle(&mut self) -> crate::mir::body::DeviceHandleId {
        crate::mir::body::DeviceHandleId(self.compilation_ids.borrow_mut().fresh_device_handle())
    }

    pub fn new(
        mut body: Body,
        type_checker: &'a crate::type_checker::TypeChecker,
        is_release: bool,
    ) -> Self {
        // Reference counting reads the program's type table, shared by every body.
        body.rc_classifier =
            crate::mir::rc::RcClassifier::new(type_checker.shared_type_definitions());
        body.resource_types = type_checker.shared_resource_types();

        let is_kernel = body.execution_model == ExecutionModel::GpuKernel;
        let source = type_checker.entry_source.as_deref();
        let source_path = type_checker.entry_source_path.as_deref();
        let opening = ScopeOpening::at_end_of(&body, BasicBlock(0));
        let mut ctx = Self {
            body,
            variable_map: HashMap::new(),
            current_block: BasicBlock(0),
            type_checker,
            // Start with a root scope
            scope_stack: vec![ScopeData::new(opening)],
            scope_pool: Vec::with_capacity(8), // Pool for reusing scopes
            loop_stack: Vec::new(),
            passes: Vec::new(),
            rendered_types: Vec::new(),
            borrowed_temps: std::collections::HashSet::new(),
            statement_temps: Vec::new(),
            evaluation: None,
            interrupted: Vec::new(),
            self_references: HashMap::new(),
            lambda_bodies: Vec::new(),
            requests: Default::default(),
            declarations: Vec::new(),
            imports: Vec::new(),
            is_release,
            source,
            source_path,
            generic_subs: HashMap::new(),
            self_type: None,
            self_pin: HashMap::new(),
            lowers_trait_default: false,
            lowers_device_code: is_kernel,
            residency_handles: Vec::new(),
            compilation_ids: new_shared_compilation_ids(),
            held_reads: super::sequencing::HeldReads::default(),
            consumed_reads: HashMap::new(),
            owner_slots: HashMap::new(),
            fresh_value_slots: HashMap::new(),
            value_scopes: HashMap::new(),
            lent_branch_values: HashSet::new(),
            lent_values: HashMap::new(),
            deferred_subject_ends: None,
            matched_scrutinees: HashMap::new(),
            bound_payloads: HashMap::new(),
            alternative_payloads: HashMap::new(),
        };
        // Create the first basic block
        ctx.body.basic_blocks.push(BasicBlockData::new(None));
        ctx
    }

    /// A context lowering the device body `kernel` of a kernel written inside
    /// the body `parent` lowers.
    ///
    /// The kernel's statements are written in the parent's scope, so they read
    /// their types at the instantiation the parent is lowered at: a binding
    /// declared `T` inside a `forall` in a generic function is typed at the
    /// instantiation, not at the parameter, which no device type represents.
    pub fn for_kernel(kernel: Body, parent: &LoweringContext<'a>) -> Self {
        let mut ctx = Self::new(kernel, parent.type_checker, parent.is_release);
        ctx.read_source_like(parent);
        ctx.generic_subs = parent.generic_subs.clone();
        ctx.inherit_self_type(parent);
        ctx.held_reads = parent.held_reads.for_kernel();
        ctx
    }

    /// Reads the body's types and values at the instantiation `parent`, the
    /// body it is written in, is lowered at, leaving open exactly what
    /// `parent` leaves open.
    pub fn inherit_instantiation(&mut self, parent: &LoweringContext<'a>) {
        self.generic_subs = parent.generic_subs.clone();
        // Inside a trait default it reads `Self` as the class the default is
        // lowered for, as the enclosing body does.
        self.inherit_self_type(parent);
        // It lays out a value of an open parameter as the enclosing body
        // does: the signature that body declares a closure at, `fn() U?`, is
        // read against the same parameters the closure's own body is.
        let generics = &parent.body.generics;
        self.body.generics.type_params = generics.type_params.clone();
        self.body.generics.open_params = generics.open_params.clone();
        self.body.generics.bound_params = generics.bound_params.clone();
    }

    /// The type the type checker recorded for an expression, with `Self` and
    /// the active instantiation substitution applied.
    ///
    /// A body lowered for one instantiation of a generic class re-uses types the
    /// type checker recorded once, generically. Read raw, those types still name
    /// the generic parameter, which codegen resolves to the pointer-width
    /// fallback and so addresses a concrete element at the wrong width. Outside a
    /// monomorphized body `generic_subs` is empty and this is the recorded type
    /// unchanged.
    pub fn recorded_type(&self, expr_id: usize) -> Option<Type> {
        let ty = self.type_checker.get_type(expr_id)?;
        Some(self.instantiated_type(ty))
    }

    /// `ty`, a type read from the type checker or the source, read at the
    /// body's instantiation: `Self` and the active substitution applied.
    ///
    /// A type is read at the instance exactly once, where it is read; a type
    /// already read there must not pass through again, since nothing in it
    /// tells a parameter from a program type spelled with the same name.
    pub fn instantiated_type(&self, ty: &Type) -> Type {
        super::apply_generic_sub(&self.resolve_self_in(ty), &self.generic_subs)
    }

    /// How a call through `callee` is compiled, as the declaration the type
    /// checker resolved it to where it was written says.
    pub fn callee_kind(&self, callee: &Expression) -> CalleeKind {
        self.type_checker.callee_kind(callee.id)
    }

    /// The function a call through `callee`, written as `written`, reaches:
    /// the declaration the type checker resolved it to where it was written,
    /// in whichever module declares it.
    ///
    /// Every reference to a function this compilation lowers is resolved
    /// where it is written, so a reference with no recorded declaration was
    /// never checked; guessing a module for it would link some other function
    /// of that name, so it is refused as an internal error instead. A
    /// module-level binding holding a function value declares none, and is
    /// refused as any read of a binding with no compile-time value is. In
    /// device code, a callee the type checker found no kernel can call is
    /// refused as it says.
    pub fn declared_callee(
        &self,
        callee: &Expression,
        written: &str,
    ) -> Result<&'a DeclaredFunction, LoweringError> {
        let refusal =
            (self.type_checker.launch_refusal(callee.id)).filter(|_| self.lowers_device_code);
        if let Some(refusal) = refusal {
            return Err(LoweringError::coded(
                refusal.code,
                refusal.message.clone(),
                callee.span,
                refusal.help.clone(),
            ));
        }
        self.type_checker.device_callee(callee.id).ok_or_else(|| {
            if self.type_checker.module_binding(callee.id).is_some() {
                return module_binding_without_value(written, callee);
            }
            LoweringError::internal(
                crate::diagnostics::DiagnosticCode::MirUndefinedVariable,
                format!("no declaration was resolved for the function `{written}` where it is referenced"),
                callee.span,
            )
        })
    }

    /// The type arguments the type checker inferred for a call to a generic
    /// function or method, each read at the body's instantiation
    /// ([`Self::instantiated_type`]).
    ///
    /// A call written inside a generic body is inferred once, against that
    /// body's own parameters, so read raw it pins its callee to the caller's
    /// parameter rather than to the type the caller was instantiated at. A
    /// trait default is likewise checked once, with `Self` a parameter of the
    /// trait, so a call handing it `self` pins the callee to `Self` until the
    /// copy reads it as the class it is lowered for. Either way the callee
    /// would otherwise be named, and compiled, for a type no value has.
    pub fn instantiated_call_mapping(&self, call_id: usize) -> Option<Vec<(String, Type)>> {
        let mapping = self.type_checker.call_generic_mappings.get(&call_id)?;
        let read = mapping
            .iter()
            .map(|(name, ty)| (name.clone(), self.instantiated_type(ty)));
        Some(read.collect())
    }

    /// The type a parameter the callee of a generic call declares is passed
    /// at: its written type with `Self` resolved and the callee's own
    /// parameters read at the instantiation `callee_subs` the call reaches.
    ///
    /// The caller's substitution is already applied to `callee_subs`; applying
    /// it to the written type would read the callee's parameters as the
    /// caller's wherever the two share a name.
    pub fn callee_parameter_type(
        &self,
        expr: &Expression,
        callee_subs: &HashMap<String, Type>,
    ) -> Type {
        let named = super::resolve_type(self.type_checker, expr);
        let instantiated = super::apply_generic_sub(&self.resolve_self_in(&named), callee_subs);
        super::variable::canonical_declared_type(self.type_checker, &instantiated)
    }

    /// The type a written type expression names, with `Self` and the active
    /// instantiation substitution both resolved.
    ///
    /// A declared parameter type is written once for the generic class and reused
    /// by every instantiation, so read raw it still spells the class's type
    /// parameter. A temp declared at that spelling is an unknown named type, which
    /// counts as managed wherever the enclosing body no longer lists the parameter
    /// as generic, so reference counting inserts a release for what may be a plain
    /// integer — and one the callee's own claim on the value already accounts for.
    pub fn resolved_type(&self, expr: &Expression) -> Type {
        self.instantiated_type(&super::resolve_type(self.type_checker, expr))
    }

    /// [`Self::resolved_type`] for a type argument.
    pub fn resolved_argument_type(&self, arg: &TypeArgument) -> Type {
        self.instantiated_type(&super::helpers::resolve_argument_type(
            self.type_checker,
            arg,
        ))
    }

    /// [`Self::resolved_type`] for a written declaration, in canonical form.
    ///
    /// A declared `Option<String?>` otherwise stays a named type with an
    /// argument: a value converted to it is not boxed as `Some`, and a temp
    /// declared at it is released as a plain class, leaving the optional it
    /// carries unreleased.
    pub fn declared_type(&self, expr: &Expression) -> Type {
        super::variable::canonical_declared_type(self.type_checker, &self.resolved_type(expr))
    }

    /// The symbol a body lowered out of this one — a lambda, a nested
    /// function, a function-reference thunk — is emitted under.
    ///
    /// `base` is unique to the AST node, but one written body is lowered more
    /// than once: a generic declaration is lowered shared and again per
    /// instantiation, and a trait's default method is lowered again for every
    /// class that implements it. Each lowering emits the body's closures anew,
    /// and those copies differ — in the types they are instantiated at, or in
    /// the class `self` names — so they must not claim one symbol.
    ///
    /// The closure written as `kind` at the AST node `id` is named by the
    /// receiver, then the substitution ordered by parameter name, so the
    /// symbol stays stable across builds; then by the residency this body is
    /// specialized for, the same suffix the specialized function itself
    /// carries.
    pub fn closure_symbol(&self, kind: ClosureKind, id: usize) -> Symbol {
        Symbol::closure(kind, id, self.instantiation_types())
            .with_residency(&self.residency_handles)
    }

    /// The symbol `function` is compiled under where this body names it: one
    /// a body declares is lowered again with each lowering of that body, so
    /// it is named by the types this body, written in the same one, is
    /// lowered at; any other function has one body.
    pub fn function_symbol(&self, function: &DeclaredFunction) -> Symbol {
        Symbol::declared(function, self.instantiation_types())
    }

    /// The types this body is lowered at: the receiver, then the substitution
    /// ordered by parameter name, so the order is stable across builds.
    fn instantiation_types(&self) -> Vec<&Type> {
        let mut substitution: Vec<(&String, &Type)> = self.generic_subs.iter().collect();
        substitution.sort_unstable_by(|a, b| a.0.cmp(b.0));
        self.self_type
            .iter()
            .chain(substitution.into_iter().map(|(_, ty)| ty))
            .collect()
    }

    /// Resolve `Self` in `ty` against the class this body is lowered for.
    ///
    /// A trait default is checked once with `Self` a parameter of the trait,
    /// and lowered once per implementing class, so every type its body records
    /// reads `Self` as that class here. Returns `ty` unchanged outside a class
    /// body, where `Self` is not a legal spelling and the type checker has
    /// already rejected it.
    pub fn resolve_self_in(&self, ty: &Type) -> Type {
        if self.self_pin.is_empty() || !super::spells_self(ty) {
            return ty.clone();
        }
        super::apply_generic_sub(ty, &self.self_pin)
    }

    /// Lower this body for `self_type`, the class it belongs to, with `Self`
    /// read as `reads_self_as`: the same class, at its own open parameters
    /// when `self_type` names a generic class bare.
    pub fn set_self_type(&mut self, self_type: Type, reads_self_as: &Type) {
        self.self_pin = super::self_substitution(reads_self_as);
        self.self_type = Some(self_type);
    }

    /// Read `Self` as `parent` does: a closure or a kernel written inside a
    /// body is lowered for the class that body is.
    pub fn inherit_self_type(&mut self, parent: &LoweringContext<'_>) {
        self.self_type = parent.self_type.clone();
        self.self_pin = parent.self_pin.clone();
        self.lowers_trait_default = parent.lowers_trait_default;
    }

    /// Share `namer` with this context so kernel names are allocated from the
    /// compilation-wide sequence. Called by the compilation driver for each
    /// top-level body, and by nested lambda/block lowering to inherit the
    /// parent's allocator.
    pub fn use_compilation_ids(&mut self, namer: SharedCompilationIds) {
        self.compilation_ids = namer;
    }

    /// The vtable slot numbering this compilation's virtual calls index by.
    pub fn vtable_layout(&self) -> Rc<super::dispatch_symbols::VtableLayout> {
        self.compilation_ids
            .borrow_mut()
            .vtable_layout(self.type_checker.type_definitions())
    }

    /// Allocate (or reuse) the deterministic, compilation-local kernel-name
    /// index for the kernel-bearing AST node `ast_id` as this body lowers it:
    /// each instantiation of a generic body gets its own kernel, and the
    /// residency specializations of one body share theirs.
    pub fn kernel_index(&self, ast_id: usize) -> usize {
        let instantiation = InstantiationKey::of(self.instantiation_types());
        self.compilation_ids
            .borrow_mut()
            .index_for(ast_id, &instantiation)
    }

    /// Read spans against the file that declares `declaration`, so a
    /// location baked into the body — an assertion's line, a runtime error's
    /// place — names that file and line, and the body records which file
    /// that is.
    ///
    /// A declaration the type checker recorded in no file is refused: its
    /// spans would be read against a file they do not index.
    pub fn read_source_of(
        &mut self,
        declaration: &crate::ast::statement::Statement,
    ) -> Result<(), LoweringError> {
        let source = self.declaring_file(declaration)?;
        self.read_source_file(source);
        Ok(())
    }

    /// The file the type checker recorded `declaration` in.
    fn declaring_file(
        &self,
        declaration: &crate::ast::statement::Statement,
    ) -> Result<SourceFile<'a>, LoweringError> {
        let checker = self.type_checker;
        if let Some(module) = checker.declaration_module_source(declaration.id) {
            return Ok(SourceFile::of_module(module));
        }
        if checker.declares_in_program(declaration.id) {
            return Ok(SourceFile::of_program(checker));
        }
        Err(LoweringError::internal(
            crate::diagnostics::DiagnosticCode::MirValidationFailed,
            format!(
                "the declaration of statement {} was recorded in no source file",
                declaration.id
            ),
            declaration.span,
        ))
    }

    /// The file a module declaring something is written in, or `None` for a
    /// module this compilation did not load.
    pub fn module_file(&self, module: &crate::type_checker::ModuleId) -> Option<SourceFile<'a>> {
        match module {
            crate::type_checker::ModuleId::Program => {
                Some(SourceFile::of_program(self.type_checker))
            }
            crate::type_checker::ModuleId::Imported(_) => self
                .type_checker
                .module_source(module)
                .map(SourceFile::of_module),
        }
    }

    /// The file this context reads spans against.
    pub fn source_file(&self) -> SourceFile<'a> {
        SourceFile {
            id: self.body.source,
            path: self.source_path,
            text: self.source,
        }
    }

    /// Read spans against `source` from here on, returning the file they
    /// were read against before.
    pub fn read_source_file(&mut self, source: SourceFile<'a>) -> SourceFile<'a> {
        let previous = self.source_file();
        self.body.source = source.id;
        self.source_path = source.path;
        self.source = source.text;
        previous
    }

    /// Read spans against the file `parent` reads them against: a closure, a
    /// function-reference thunk or a kernel written inside a body is written
    /// in that body's file.
    pub fn read_source_like(&mut self, parent: &LoweringContext<'a>) {
        self.read_source_file(parent.source_file());
    }

    /// Compute a 1-based line number for the given byte offset within
    /// `self.source`. Returns `0` if no source is attached or the offset
    /// is out of range.
    pub fn line_of(&self, byte_offset: usize) -> usize {
        let Some(src) = self.source else {
            return 0;
        };
        if byte_offset > src.len() {
            return 0;
        }
        src.as_bytes()[..byte_offset]
            .iter()
            .filter(|&&b| b == b'\n')
            .count()
            + 1
    }

    /// Compute a 1-indexed column number (in bytes from line start) for the given
    /// byte offset within `self.source`. Returns `0` if no source is attached or
    /// the offset is out of range. The column is counted in bytes, not characters,
    /// so multi-byte UTF-8 sequences count as multiple columns.
    ///
    /// This matches the convention used by `JsonDiagnostic.column` — 1-indexed,
    /// byte-based column numbers in source.
    pub fn column_of(&self, byte_offset: usize) -> usize {
        let Some(src) = self.source else {
            return 0;
        };
        if byte_offset > src.len() {
            return 0;
        }

        // Find the start of the line containing this offset
        let line_start = src.as_bytes()[..byte_offset]
            .iter()
            .rposition(|&b| b == b'\n')
            .map(|pos| pos + 1)
            .unwrap_or(0);

        // Column is offset from the line start, 1-indexed
        (byte_offset - line_start) + 1
    }

    /// Enter a new loop context
    pub fn enter_loop(&mut self, break_target: BasicBlock, continue_target: BasicBlock) {
        let scope_depth = self.scope_stack.len();
        self.loop_stack.push(LoopContext {
            break_target,
            continue_target,
            scope_depth,
        });
    }

    /// Exit the current loop context
    pub fn exit_loop(&mut self) {
        self.loop_stack.pop();
    }

    /// Enter a host `forall` pass, whose body a `return` ends by going on to
    /// `end`. It is no loop: the type checker refuses a `break` or `continue`
    /// written directly in it.
    pub fn enter_pass(&mut self, end: BasicBlock) {
        let scope_depth = self.scope_stack.len();
        self.passes.push(PassContext { end, scope_depth });
    }

    /// Exit the pass [`Self::enter_pass`] entered.
    pub fn exit_pass(&mut self) {
        self.passes.pop();
    }

    /// The host `forall` pass a `return` written here ends, if one encloses
    /// it.
    pub fn enclosing_pass(&self) -> Option<PassContext> {
        self.passes.last().copied()
    }

    /// Enter a new scope. Variables declared in this scope will be tracked
    /// and removed when pop_scope is called.
    pub fn push_scope(&mut self) {
        let opening = ScopeOpening::at_end_of(&self.body, self.current_block);
        if let Some(mut scope) = self.scope_pool.pop() {
            // Reused scope should be empty but have capacity
            scope.opening = opening;
            self.scope_stack.push(scope);
        } else {
            self.scope_stack.push(ScopeData::new(opening));
        }
    }

    /// Exit the current scope. Removes variables introduced in this scope
    /// and restores any shadowed variables.
    pub fn pop_scope(&mut self, span: Span) {
        if let Some(mut scope) = self.scope_stack.pop() {
            // Only emit StorageDead if the current block is not yet terminated.
            // When a `return` statement sets the terminator first (via
            // `emit_return_cleanup`), the subsequent `pop_scope` from the
            // enclosing `lower_as_return` Block handler must not re-emit
            // StorageDead for variables that were already cleaned up.
            let block_is_live = self.body.basic_blocks[self.current_block.0]
                .terminator
                .is_none();

            // Unbind and end every local this scope declared.
            for (name, local) in scope.introduced.iter().rev() {
                self.variable_map.remove(name);
                if block_is_live {
                    self.push_statement(crate::mir::Statement {
                        kind: StatementKind::storage_dead(Place::new(*local)),
                        span,
                    });
                }
            }

            let owned_temps = std::mem::take(&mut scope.owned_temps);
            if block_is_live {
                for local in owned_temps.into_iter().rev() {
                    self.emit_managed_temp_dead(local, span);
                }
            }

            for name in scope.slot_names.drain(..) {
                self.variable_map.remove(&name);
            }

            // Restore shadowed variables
            for (name, binding) in scope.shadowed.drain() {
                self.variable_map.insert(name, binding);
            }

            // Clear introduced for reuse (without shrinking capacity)
            scope.introduced.clear();
            // shadowed is already cleared by drain()

            // Return to pool
            self.scope_pool.push(scope);
        }
    }

    /// Whether an enclosing scope already owns `local`'s release.
    ///
    /// A value copied for a call is registered with the scope that encloses the
    /// call, because the copy outlives the argument list when the callee keeps it.
    /// Dropping it at the call site as well releases it twice on the same path.
    pub fn is_owned_by_a_scope(&self, local: Local) -> bool {
        self.scope_stack
            .iter()
            .any(|scope| scope.owned_temps.contains(&local))
    }

    /// Record that `local` holds a value another local owns, so nothing may
    /// release it. A coercion that only re-spells a type produces one of these:
    /// the value behind it is still the source's to release.
    pub fn mark_borrowed_temp(&mut self, local: Local) {
        self.borrowed_temps.insert(local);
    }

    /// Whether `local` is a temp the expression lowered after `watermark` holds
    /// a reference of its own in: created at or after the mark, and not a
    /// borrow of a value another local owns. A temp an enclosing scope owns
    /// still qualifies; that scope, not the expression, releases it.
    pub fn is_expression_temp(&self, local: Local, watermark: usize) -> bool {
        local.0 >= watermark && !self.borrowed_temps.contains(&local)
    }

    /// Whether the expression lowered after `watermark` is what releases
    /// `local`: a temp it holds a reference in that no enclosing scope has
    /// taken over. A named binding, a parameter, a borrow and a scope-owned
    /// temp are released by their owner, however the expression read them.
    pub fn is_released_by_expression(&self, local: Local, watermark: usize) -> bool {
        self.is_expression_temp(local, watermark) && !self.is_owned_by_a_scope(local)
    }

    /// Hand a temp to the innermost scope, which releases it on every exit
    /// path — falling out of the scope, `return`, `break`, or `continue`.
    ///
    /// Without an enclosing scope the temp has no owner and is left alone, the
    /// same way a temp behaves everywhere else in lowering.
    ///
    /// The scope ends the temp on every path, and a path may never have built
    /// it: the right operand of an `and` is skipped, a conditional takes its
    /// other branch. So a temp built past the block the scope opened in starts
    /// its storage where the scope opens, holding nothing, and drop
    /// elaboration releases it only on the paths that built it
    /// ([`crate::mir::drop_elaboration`]).
    pub fn register_scope_temp(&mut self, local: Local) {
        if let Some(innermost) = self.scope_stack.len().checked_sub(1) {
            self.register_temp_at(innermost, local);
        }
    }

    /// Hand a temp to the statement being lowered, which releases it where
    /// it ends ([`Self::release_statement_temps`]), after everything the
    /// statement does with what the temp holds, the store included.
    ///
    /// The innermost scope holds it meanwhile, as it holds any temp
    /// ([`Self::register_scope_temp`]), so an exit out of the middle of the
    /// statement still releases it.
    pub fn register_statement_temp(&mut self, local: Local) {
        if !self.scope_stack.is_empty() {
            self.register_scope_temp(local);
            self.statement_temps.push(local);
        }
    }

    /// Where the temps of a statement about to be lowered begin
    /// ([`Self::register_statement_temp`]).
    pub fn statement_temps_mark(&self) -> usize {
        self.statement_temps.len()
    }

    /// Release each temp the statement lowered since `mark` handed to itself,
    /// newest first, now that the statement ends. A temp handed to a scope
    /// the statement opened and closed was released when that scope ended,
    /// and is left alone; when an exit ended the current block, the exit
    /// released every temp on its way out, so nothing more is emitted.
    pub fn release_statement_temps(&mut self, mark: usize, span: Span) {
        let temps = self
            .statement_temps
            .split_off(mark.min(self.statement_temps.len()));
        let block_is_live = self.body.basic_blocks[self.current_block.0]
            .terminator
            .is_none();
        for local in temps.into_iter().rev() {
            let Some(scope) = self.scope_stack.last_mut() else {
                return;
            };
            let Some(position) = scope.owned_temps.iter().rposition(|&temp| temp == local) else {
                continue;
            };
            scope.owned_temps.remove(position);
            if block_is_live {
                self.emit_managed_temp_dead(local, span);
            }
        }
    }

    /// Leave each temp the statement lowered since `mark` handed to itself
    /// with the scope holding it, which releases it where the scope ends: a
    /// binding the statement stores borrows what it holds.
    pub fn keep_statement_temps(&mut self, mark: usize) {
        self.statement_temps.truncate(mark);
    }

    /// Note that an expression is about to be lowered. Answers whether no
    /// other expression of its statement encloses it: the one to close with
    /// [`Self::end_evaluation`].
    pub(crate) fn begin_evaluation(&mut self) -> bool {
        if self.evaluation.is_some() {
            return false;
        }
        let scope = self.scope_depth();
        self.evaluation = Some(Evaluation::beginning_in(
            &self.body,
            self.current_block,
            scope,
        ));
        true
    }

    /// Note that the expression [`Self::begin_evaluation`] opened is lowered.
    pub(crate) fn end_evaluation(&mut self) {
        self.evaluation = None;
    }

    /// Lower a statement with `lower`, interrupting the expression it stands
    /// in, if any: an exit inside the statement leaves that expression half
    /// evaluated, and releases what it holds there
    /// ([`super::interrupted_evaluations`]).
    pub(super) fn interrupting_evaluation<T>(&mut self, lower: impl FnOnce(&mut Self) -> T) -> T {
        let Some(evaluation) = self.evaluation.take() else {
            return lower(self);
        };
        let interrupted = InterruptedEvaluation::of(evaluation, &self.body);
        self.interrupted.push(interrupted);
        let lowered = lower(self);
        self.interrupted.pop();
        self.evaluation = Some(evaluation);
        lowered
    }

    /// Hand a temp to the open scope at `index` in the scope stack
    /// ([`Self::register_scope_temp`]).
    fn register_temp_at(&mut self, index: usize, local: Local) {
        let scope = &mut self.scope_stack[index];
        scope.owned_temps.push(local);
        let opening = scope.opening;
        let built_on_every_path = opening.block == self.current_block;
        if !built_on_every_path && local.0 >= opening.locals && self.body.holds_counted_local(local)
        {
            self.start_storage_at(index, local);
        }
    }

    /// Record that the arms of a `match` about to be lowered store their
    /// values into `holder`, which is read in the scope at `around` in the
    /// scope stack, the one around the `match`. Returns whether the `match` is
    /// the one to close it ([`Self::close_value_scope`]): one that is itself an
    /// arm's value, storing into the same local, is read around the outer one.
    pub(crate) fn open_value_scope(&mut self, holder: Local, around: usize) -> bool {
        let is_outermost = !self.value_scopes.contains_key(&holder);
        if is_outermost {
            self.value_scopes.insert(holder, around);
        }
        is_outermost
    }

    /// The `match` storing into `holder` is lowered: a later one storing into
    /// the same local is read in a scope of its own.
    pub(crate) fn close_value_scope(&mut self, holder: Local) {
        self.value_scopes.remove(&holder);
    }

    /// Keep alive what a value stored into `holder` is lent by: each temp the
    /// innermost scope took over since `watermark`, while the value was
    /// lowered.
    ///
    /// An arm of a `match` has a scope of its own, which ends before the
    /// value is read, so the scope around the `match` takes the temps over.
    /// A value stored into anything else is read in the scope that has them.
    pub(crate) fn lend_to_value(&mut self, holder: Local, watermark: usize) {
        let Some(&around) = self.value_scopes.get(&holder) else {
            return;
        };
        let innermost = self.scope_depth();
        if around >= innermost {
            return;
        }
        let scope = &mut self.scope_stack[innermost];
        let opening = scope.opening;
        let (kept, lent): (Vec<_>, Vec<_>) =
            (scope.owned_temps.drain(..)).partition(|temp| temp.0 < watermark);
        scope.owned_temps = kept;
        for temp in lent {
            let started = StatementKind::StorageLive(Place::new(temp));
            (self.body.basic_blocks[opening.block.0].statements)
                .retain(|statement| statement.kind != started);
            self.register_temp_at(around, temp);
        }
    }

    /// Start `local`'s storage where the scope at `index` opened, ahead of
    /// everything it lowered there. Each scope inside it opened later in the
    /// same block moves by the statement inserted.
    fn start_storage_at(&mut self, index: usize, local: Local) {
        let opening = self.scope_stack[index].opening;
        for inner in &mut self.scope_stack[index + 1..] {
            if inner.opening.block == opening.block {
                inner.opening.statement += 1;
            }
        }
        let span = self.body.local_decls[local.0].span;
        self.body.basic_blocks[opening.block.0].statements.insert(
            opening.statement,
            crate::mir::Statement {
                kind: StatementKind::StorageLive(Place::new(local)),
                span,
            },
        );
    }

    /// Emit `StorageDead` for a temp whose type RC insertion reference-counts.
    ///
    /// An unmanaged temp needs no release, and marking one dead only adds a
    /// statement no pass reads.
    pub(crate) fn emit_managed_temp_dead(&mut self, local: Local, span: Span) {
        let kind = self.body.local_decls[local.0].ty.kind.clone();
        if self.holds_counted(&kind) {
            self.push_statement(crate::mir::Statement {
                kind: StatementKind::storage_dead(Place::new(local)),
                span,
            });
            super::fresh_value_slots::end_fresh_value_slot(self, local, span);
        }
    }

    /// Whether `expr` reads a resource at the body's instantiation.
    pub(crate) fn reads_a_resource(&self, expr: &crate::ast::expression::Expression) -> bool {
        self.recorded_type(expr.id)
            .is_some_and(|ty| self.type_checker.resource_types().holds(&ty.kind))
    }

    /// Returns the current scope depth (0 = root scope)
    pub fn scope_depth(&self) -> usize {
        self.scope_stack.len().saturating_sub(1)
    }

    /// Emit `StorageDead` for every named local in every scope, from innermost
    /// to outermost, without modifying the scope stack or `variable_map`.
    ///
    /// Used before a `return` terminator so that managed locals live in
    /// enclosing scopes receive `StorageDead` (and thus an RC insertion `DecRef`) on
    /// early-return paths.  The scope stack is intentionally left intact so
    /// that the AST lowering loop for the enclosing block can continue
    /// resolving variables (the current basic block will be dead after Return,
    /// but the MIR lowering loop still runs over remaining AST statements).
    pub fn emit_return_cleanup(&mut self, span: Span) {
        self.emit_scope_exit_drops(0, span);
    }

    /// Emits `StorageDead` for all named locals introduced in scopes that were
    /// opened *after* the current loop was entered (i.e., scopes at indices
    /// `loop_scope_depth..`).
    ///
    /// Called before `break` and `continue` terminators to ensure managed
    /// locals created inside a loop body (e.g. in match branches) receive a
    /// `DecRef` via RC insertion even when control exits the scope early without
    /// the normal `pop_scope` path running.
    pub fn emit_break_cleanup(&mut self, loop_scope_depth: usize, span: Span) {
        self.emit_scope_exit_drops(loop_scope_depth, span);
    }

    /// Emit `StorageDead` for everything the scopes at `outermost..` hold,
    /// innermost scope first, leaving the scope stack and `variable_map`
    /// untouched: in each scope what the statement being left holds, which
    /// ends with it, then the scope's named locals, and last the temps the
    /// scopes hold for those to borrow from.
    fn emit_scope_exit_drops(&mut self, outermost: usize, span: Span) {
        let innermost_first = (outermost..self.scope_stack.len()).rev();
        for index in innermost_first.clone() {
            for local in self.statement_holders(index) {
                self.emit_managed_temp_dead(local, span);
            }
            let introduced = self.scope_stack[index].introduced.iter().rev();
            let named: Vec<Local> = introduced.map(|(_, local)| *local).collect();
            for local in named {
                self.push_statement(crate::mir::Statement {
                    kind: StatementKind::storage_dead(Place::new(local)),
                    span,
                });
            }
        }
        for index in innermost_first {
            for local in self.scope_holders(index) {
                self.emit_managed_temp_dead(local, span);
            }
        }
    }

    /// The temps the statements being lowered in the scope at `index` hold,
    /// newest first: those handed to a statement
    /// ([`Self::register_statement_temp`]), and those an expression a
    /// statement inside it interrupted holds.
    fn statement_holders(&self, index: usize) -> Vec<Local> {
        let handed = &self.scope_stack[index].owned_temps;
        let mut holders: Vec<Local> = (handed.iter().copied())
            .filter(|temp| self.statement_temps.contains(temp))
            .collect();
        for interrupted in &self.interrupted {
            if interrupted.scope() == index {
                let held = interrupted.held_at(&self.body, self.current_block, |local| {
                    self.is_held_by_expression(local)
                });
                holders.extend(held);
            }
        }
        holders.sort_unstable_by(|left, right| right.cmp(left));
        holders
    }

    /// The temps the scope at `index` holds for itself, newest first.
    fn scope_holders(&self, index: usize) -> Vec<Local> {
        (self.scope_stack[index].owned_temps.iter().rev().copied())
            .filter(|temp| !self.statement_temps.contains(temp))
            .collect()
    }

    /// Whether `local`, created while an expression was lowered, is a temp
    /// the expression itself releases. A slot beside a branching value ends
    /// with the temp holding that value.
    fn is_held_by_expression(&self, local: Local) -> bool {
        let declaration = &self.body.local_decls[local.0];
        !declaration.is_user_variable
            && declaration.holds_for.is_none()
            && self.is_released_by_expression(local, 0)
            && self.body.holds_counted_local(local)
    }

    pub fn push_local(&mut self, name: String, ty: Type, span: Span) -> Local {
        let local = self.alloc_local(name.clone(), ty, span);
        self.bind_local_name(name, local);
        local
    }

    /// Allocate a user local and mark its storage live, but do **not** yet make
    /// its name resolvable in `variable_map`. Name binding is deferred to
    /// [`bind_local_name`] so that a shadowing declaration's initializer
    /// (`let x = x + 1`) still resolves the name to the *outer* binding rather
    /// than the not-yet-assigned local it introduces.
    ///
    /// Emits no name-dependent MIR beyond `StorageLive`, so the instruction
    /// stream is identical to the combined [`push_local`].
    pub fn alloc_local(&mut self, name: String, ty: Type, span: Span) -> Local {
        let mut decl = self.self_resolved_local_decl(ty, span);
        let name_rc: Rc<str> = Rc::from(name);

        if !self.is_release {
            decl.name = Some(name_rc.clone());
        }

        decl.is_user_variable = true;
        let local = self.body.new_local(decl);

        // Track in current scope so scope exit removes it (and restores any
        // shadowed binding recorded later by `bind_local_name`).
        if let Some(scope) = self.scope_stack.last_mut() {
            scope.introduced.push((name_rc, local));
        }

        // Emit StorageLive for the new local
        self.push_statement(crate::mir::Statement {
            kind: StatementKind::StorageLive(Place::new(local)),
            span,
        });

        local
    }

    /// Make `name` resolve to `local`, recording any binding it shadows so the
    /// previous one is restored on scope exit. Deferred from [`alloc_local`];
    /// emits no MIR.
    pub fn bind_local_name(&mut self, name: String, local: Local) {
        self.rebind(Rc::from(name), local);
    }

    /// Makes `name` name the element slot `slot` until the innermost scope
    /// ends, which gives `name` back what it named before: a part of a
    /// destructured loop variable bound to the slot its loop is at.
    pub(crate) fn bind_slot_name(&mut self, name: &str, slot: ElementPath) {
        let name: Rc<str> = Rc::from(name);
        let previous = (self.variable_map).insert(name.clone(), NameBinding::ElementSlot(slot));
        let Some(scope) = self.scope_stack.last_mut() else {
            return;
        };
        let declared_here = scope.slot_names.contains(&name)
            || matches!(&previous, Some(NameBinding::Local(previous))
                if scope.introduced.iter().any(|(_, own)| own == previous));
        if let (Some(previous), false) = (previous, declared_here) {
            scope.shadowed.entry(name.clone()).or_insert(previous);
        }
        scope.slot_names.push(name);
    }

    /// What `name` resolves to here: a local, or the element slot a loop
    /// writing through its binding is at; `None` when nothing binds it.
    pub(crate) fn resolve_name(&self, name: &str) -> Option<&NameBinding> {
        self.variable_map.get(name)
    }

    /// The local holding the body's allocator. A loop binding named
    /// `allocator` hides it, as any binding of that name does.
    pub(crate) fn allocator_local(&self) -> Option<Local> {
        match self.resolve_name("allocator")? {
            NameBinding::Local(local) => Some(*local),
            NameBinding::ElementSlot(_) => None,
        }
    }

    /// The local holding a method's receiver, `self`; `None` outside a
    /// method. `self` is never a loop's binding, so it is never a slot.
    pub(crate) fn receiver_local(&self) -> Option<Local> {
        match self.resolve_name(crate::ast::statement::RECEIVER_PARAM_NAME)? {
            NameBinding::Local(local) => Some(*local),
            NameBinding::ElementSlot(_) => None,
        }
    }

    /// Every name in sight with what it resolves to, in no order.
    pub(crate) fn named_bindings(&self) -> impl Iterator<Item = (&Rc<str>, &NameBinding)> {
        self.variable_map.iter()
    }

    /// Makes `name` resolve to `binding` until [`Self::restore_name`] gives
    /// it back what it resolved to before, which this answers. Records
    /// nothing in any scope: the caller restores the name itself, after
    /// every scope it opened in between has ended.
    pub(crate) fn shadow_name(
        &mut self,
        name: Rc<str>,
        binding: NameBinding,
    ) -> Option<NameBinding> {
        self.variable_map.insert(name, binding)
    }

    /// Gives `name` back `previous`, what it resolved to before
    /// [`Self::shadow_name`], or unbinds it when it resolved to nothing.
    pub(crate) fn restore_name(&mut self, name: Rc<str>, previous: Option<NameBinding>) {
        match previous {
            Some(previous) => self.variable_map.insert(name, previous),
            None => self.variable_map.remove(&name),
        };
    }

    /// Ends the binding of `name` without restoring any it shadowed, for a
    /// loop's per-pass bindings once the loop is done.
    pub(crate) fn unbind_name(&mut self, name: &str) {
        self.variable_map.remove(name);
    }

    /// Replaces every name in sight with `names`, answering the names it
    /// replaced, for code lowered against names of its own (a parameter's
    /// default) that hands them back afterwards.
    pub(crate) fn replace_names(&mut self, names: NameMap) -> NameMap {
        std::mem::replace(&mut self.variable_map, names)
    }

    /// Make `name` resolve to `local`, remembering in the innermost scope the
    /// binding `name` had when that scope began, so ending the scope restores
    /// it.
    ///
    /// Only the first rebinding in a scope records anything, and only when the
    /// binding it replaces came from outside the scope: a `let` redeclaring a
    /// name its own scope bound replaces a binding the scope ends itself, and
    /// recording that one would bring it back once the scope is gone.
    fn rebind(&mut self, name: Rc<str>, local: Local) {
        let previous = self
            .variable_map
            .insert(name.clone(), NameBinding::Local(local));
        let (Some(previous), Some(scope)) = (previous, self.scope_stack.last_mut()) else {
            return;
        };
        let declared_here = match &previous {
            NameBinding::Local(previous) => scope.introduced.iter().any(|(_, own)| own == previous),
            NameBinding::ElementSlot(_) => scope.slot_names.contains(&name),
        };
        if !declared_here {
            scope.shadowed.entry(name).or_insert(previous);
        }
    }

    /// Starts a fresh binding of the variable `old` is, live from here, for
    /// an assignment that binds the variable afresh: a local declared as
    /// `old` is, taking `old`'s place among the bindings of the innermost
    /// scope, so every exit from the scope ends it where it would have ended
    /// `old`. `None` when `old` is not a host binding that scope declared.
    pub fn start_rebinding(&mut self, old: Local, span: Span) -> Option<Local> {
        let decl = &self.body.local_decls[old.0];
        let is_host_binding = decl.is_user_variable
            && decl.device_handle.is_none()
            && decl.residency == crate::mir::body::BindingResidency::Host
            && !self.body.captures.env_capture_locals.contains(&old);
        let scope = self.scope_stack.last()?;
        let position = (scope.introduced.iter()).position(|(_, local)| *local == old)?;
        if !is_host_binding {
            return None;
        }
        let fresh = self.body.new_local(decl.clone());
        let scope = self.scope_stack.last_mut()?;
        scope.introduced[position].1 = fresh;
        self.push_statement(crate::mir::Statement {
            kind: StatementKind::StorageLive(Place::new(fresh)),
            span,
        });
        Some(fresh)
    }

    /// Ends `old`, the binding [`Self::start_rebinding`] replaced with
    /// `fresh`, releasing what it holds, and makes its name resolve to
    /// `fresh`.
    pub fn end_rebinding(&mut self, old: Local, fresh: Local, span: Span) {
        self.push_statement(crate::mir::Statement {
            kind: StatementKind::storage_dead(Place::new(old)),
            span,
        });
        for binding in self.variable_map.values_mut() {
            match binding {
                NameBinding::Local(local) if *local == old => *local = fresh,
                NameBinding::Local(_) | NameBinding::ElementSlot(_) => {}
            }
        }
    }

    /// Register a function parameter (similar to push_local but no StorageLive)
    pub fn push_param(&mut self, name: String, ty: Type, span: Span) -> Local {
        let mut decl = self.self_resolved_local_decl(ty, span);
        let name_rc: Rc<str> = Rc::from(name);

        if !self.is_release {
            decl.name = Some(name_rc.clone());
        }

        decl.is_user_variable = true;
        let local = self.body.new_local(decl);

        if let Some(scope) = self.scope_stack.last_mut() {
            scope.introduced.push((name_rc.clone(), local));
        }
        self.rebind(name_rc, local);
        // implicit StorageLive: parameters are live upon entry

        local
    }

    pub fn push_temp(&mut self, ty: Type, span: Span) -> Local {
        let decl = self.self_resolved_local_decl(ty, span);
        self.body.new_local(decl)
    }

    /// A new temp of type `ty` counting the passes of a loop that writes the
    /// elements of the place it walks, marked so on its declaration
    /// ([`LocalDecl::is_walking_index`]).
    pub fn push_walking_index(&mut self, ty: Type, span: Span) -> Local {
        let mut decl = self.self_resolved_local_decl(ty, span);
        decl.is_walking_index = true;
        self.body.new_local(decl)
    }

    /// A declaration for a local of type `ty`, with `Self` read as the class
    /// this body is lowered for.
    ///
    /// Every caller hands in a type already read at the body's instantiation
    /// ([`Self::instantiated_type`]), so the substitution is not applied
    /// again: nothing in a type tells a parameter from a program type spelled
    /// with the same name, and a second reading would turn a program class `K`
    /// held by a `Map<String, K>` into the map's `String`. A caller that
    /// hands in a type still naming the body's parameters is refused by the
    /// verifier (`verify_bound_names`), which finds the local declared at a
    /// parameter the instance does not leave open.
    fn self_resolved_local_decl(&self, ty: Type, span: Span) -> LocalDecl {
        LocalDecl::new(self.resolve_self_in(&ty), span)
    }

    /// Whether a value of `kind` holds a reference of its own, which its copy
    /// takes and its end releases ([`Body::holds_counted`]).
    pub fn holds_counted(&self, kind: &crate::ast::types::TypeKind) -> bool {
        self.body.holds_counted(kind)
    }

    /// Whether a value of `kind` is one word naming a counted block
    /// ([`Body::is_block`]).
    pub fn is_block(&self, kind: &crate::ast::types::TypeKind) -> bool {
        self.body.is_block(kind)
    }

    /// Emits `StorageDead` for `local` if it was created at or after `watermark`
    /// and its type is reference-counted.
    ///
    /// A temp an enclosing scope has taken responsibility for is left alone — the
    /// copy made for a by-value struct argument or an array element is one, and
    /// releasing it here as well releases the same value twice on one path.
    ///
    /// Used to release temporary locals that were created during expression
    /// lowering and are no longer needed after a call or aggregate assignment.
    /// The RC insertion pass will later insert `DecRef` before this statement.
    pub fn emit_temp_drop(
        &mut self,
        local: crate::mir::Local,
        watermark: usize,
        span: crate::error::syntax::Span,
    ) {
        if !self.is_released_by_expression(local, watermark) {
            return;
        }
        let kind = self.body.local_decls[local.0].ty.kind.clone();
        if self.holds_counted(&kind) {
            self.push_statement(crate::mir::Statement {
                kind: StatementKind::storage_dead(Place::new(local)),
                span,
            });
            super::fresh_value_slots::end_fresh_value_slot(self, local, span);
        }
    }

    pub fn push_statement(&mut self, statement: crate::mir::Statement) {
        let block = &mut self.body.basic_blocks[self.current_block.0];
        block.statements.push(statement);
    }

    pub fn new_basic_block(&mut self) -> BasicBlock {
        let block = BasicBlockData::new(None);
        self.body.basic_blocks.push(block);
        BasicBlock(self.body.basic_blocks.len() - 1)
    }

    pub fn set_current_block(&mut self, block: BasicBlock) {
        self.current_block = block;
    }

    /// Move to a fresh block when the current one already ends in a
    /// terminator.
    ///
    /// Source written after a `return`, `break` or `continue` is unreachable.
    /// Lowered into the terminated block, its statements would run before that
    /// terminator, and a terminator of its own would replace it: a second
    /// `return` would override the first. A fresh block has no predecessor,
    /// so what lands in it stays dead.
    pub fn leave_terminated_block(&mut self) {
        if self.body.basic_blocks[self.current_block.0]
            .terminator
            .is_some()
        {
            let unreachable = self.new_basic_block();
            self.set_current_block(unreachable);
        }
    }

    /// End the current block with `terminator`. Every terminator lowering
    /// emits passes through here, so a call to a runtime entry point gets
    /// the argument modes its declaration states
    /// ([`Terminator::with_declared_modes`]) whatever site built it.
    pub fn set_terminator(&mut self, terminator: Terminator) {
        let block = &mut self.body.basic_blocks[self.current_block.0];
        block.terminator = Some(terminator.with_declared_modes());
    }
}

#[cfg(test)]
mod source_tests {
    use super::LoweringContext;
    use crate::ast::statement::{Statement, StatementKind, StatementTrivia};
    use crate::error::syntax::Span;
    use crate::mir::{Body, ExecutionModel};
    use crate::type_checker::TypeChecker;

    #[test]
    fn a_declaration_recorded_in_no_file_is_refused() {
        let checker = TypeChecker::new();
        let body = Body::new(0, Span::default(), ExecutionModel::Cpu);
        let mut ctx = LoweringContext::new(body, &checker, false);
        let unrecorded = Statement {
            id: usize::MAX,
            node: StatementKind::Break,
            span: Span::new(3, 8),
            trivia: StatementTrivia::default(),
        };
        let refusal = ctx.read_source_of(&unrecorded).err().map(|e| e.to_string());
        assert!(
            refusal
                .as_deref()
                .is_some_and(|message| message.contains("recorded in no source file")),
            "{refusal:?}"
        );
        assert_eq!(ctx.body.source, None);
    }
}
