// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Type checker module for Miri.
//!
//! This module is responsible for validating the type safety of Miri programs.
//! It performs type inference, checks type compatibility, validates operations,
//! and ensures that all assignments and function calls use compatible types.
//!
//! # Module Structure
//!
//! ## Core Modules
//! - [`context`] - Type checking context (scopes, symbols, type definitions)
//! - [`expressions`] - Expression type inference
//! - [`statements`] - Statement type checking
//!
//! ## Support Modules
//! - [`builtins`] - Built-in types and functions (String, Dim3, Future, print)
//! - [`call_instantiation`] - Which instantiation of a generic function a call reaches
//! - [`compatibility`] - Type compatibility and subtyping checks
//! - [`generics`] - Generic type inference and substitution
//! - [`operators`] - Binary and unary operator type validation
//! - [`utils`] - Type predicates, visibility, and error reporting
//! - [`value_class`] - Which values are scalars, bitwise values, words or managed

use crate::ast::bounds::Bounds;
use crate::ast::factory::make_type;
use crate::ast::types::Type;
use crate::ast::*;
use crate::error::syntax::Span;
use crate::error::type_error::TypeError;
use crate::type_checker::context::{GenericDefinition, MethodInfo};
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;

pub(crate) mod atomic_buffers;
pub(crate) mod attributes;
mod binding_refinement;
mod bound_list;

use crate::type_checker::attributes::Deprecation;
pub mod builtins;
pub(crate) mod call_instantiation;
pub(crate) mod call_targets;
pub(crate) mod class_equality;
mod compared_assertions;
mod compatibility;
mod compiled_instances;
mod constant_arithmetic;
mod derived_conformance;
pub mod element_layout;
mod ending_calls;
pub use compiled_instances::CompiledInstance;
pub use reached_instantiations::{CopyOwner, ReachedCopy, ReachedProgram};
pub mod context;
pub(crate) mod diagnostics;
pub mod escape_analysis;
pub mod expressions;
pub(crate) mod field_bindings;
pub(crate) mod float_literal_ranges;
pub(crate) mod float_literals;
mod format_specs;
mod function_analysis;
pub use function_analysis::{CalleeKind, DeclaredFunction, ModuleId};
pub mod body_writes;
pub mod copy_judgement;
mod copy_trait;
pub(crate) mod emptying_methods;
pub(crate) mod generics;
pub(crate) mod gpu_buffer_init;
mod gpu_integer_width;
pub(crate) mod hand_off_keeps;
pub(crate) mod held_sources;
mod hidden_types;
mod hook_receivers;
pub(crate) mod hygiene;
pub mod instantiation_limits;
pub(crate) mod instantiation_requirements;
pub(crate) mod int_literals;
pub(crate) mod iteration_plan;
pub mod kept_parameters;
pub(crate) mod launch_rules;
pub(crate) mod lent_functions;
pub mod literal_hooks;
mod live_across_exit;
pub(crate) mod loop_facts;
pub(crate) mod loop_places;
pub(crate) mod member_hints;
pub(crate) mod module_loader;
mod module_scope;
mod must_use_calls;
mod operators;
pub mod optional_enum;
mod payload_places;
pub(crate) mod place_key;
mod place_reads;
pub use iteration_plan::{IterationPlan, PositionalAccess, ProtocolWalk, RenderedWalk};
pub(crate) use operators::{is_ordering_op, named_class, ValueOrdering, ValueStepping};
pub(crate) mod lent_results;
pub mod open_consumption;
mod open_slots;
pub mod out_positions;
pub(crate) mod pattern_coverage;
mod reached_instantiations;
mod reference_cycles;
pub mod reference_sharing;
mod rendered_walks;
pub mod resource_types;
pub(crate) mod returned_places;
pub(crate) mod runtime_settled;
pub mod slot_conventions;
mod source_arithmetic;
pub mod statements;
pub(crate) mod substitution;
pub mod thunk_methods;
pub(crate) mod trait_self;
mod type_identities;
pub(crate) mod type_mismatch;
pub(crate) mod type_set_shorthand;
mod type_table;
pub mod use_after_move;
mod used_methods;
pub mod utils;
pub mod value_class;
mod value_demand;
pub(crate) mod vector_reads;
pub(crate) mod vtable_selectors;
pub(crate) mod writable_places;
mod written_branches;

use context::{Context, FunctionSite, SymbolInfo, TypeDefinition};
use diagnostics::DiagnosticCollector;
use escape_analysis::{EscapeSummary, FunctionId};
use function_analysis::{DeclaredBinding, FunctionAnalysis};
use hand_off_keeps::TypeBindings;
pub use module_loader::ModuleSource;
use module_loader::{ModuleLoader, PROGRAM_MODULE};
use type_table::TypeTable;
use value_class::{CountedAggregates, LayoutScope};
pub use vtable_selectors::DispatchTable;

pub use gpu_buffer_init::GpuBufferInit;

/// Extracts a `Type` from an AST type expression without a full `TypeChecker`.
///
/// This is used by the pipeline to translate runtime function parameter/return
/// types (which are always simple, non-generic types like `Int`, `Bool`,
/// `RawPtr`) into `Type` objects suitable for codegen translation.
///
/// Returns `None` if the expression is not a type expression.
pub fn resolve_type_name(expr: &Expression) -> Option<Type> {
    match &expr.node {
        ExpressionKind::Type(ty, _) => Some(*ty.clone()),
        _ => None,
    }
}

/// The program's top-level statements, a top-level block's own statements
/// standing in for the block.
fn top_level_statements(program: &Program) -> impl Iterator<Item = &Statement> + Clone {
    program.body.iter().flat_map(|statement| {
        if let StatementKind::Block(stmts) = &statement.node {
            stmts.as_slice()
        } else {
            std::slice::from_ref(statement)
        }
    })
}

/// The type parameters `generics` declares, by name, with no bounds: what a
/// type shell records before every type its bounds may name is registered.
fn unbounded_parameters(generics: &[Expression]) -> Vec<GenericDefinition> {
    generics
        .iter()
        .filter_map(|generic| {
            let ExpressionKind::GenericType(name_expr, _, _) = &generic.node else {
                return None;
            };
            let ExpressionKind::Identifier(name, _) = &name_expr.node else {
                return None;
            };
            Some(GenericDefinition {
                name: name.clone(),
                bounds: Bounds::default(),
            })
        })
        .collect()
}

/// Residency verdict for a function: whether it can safely accept gpu-resident args.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FnResidency {
    /// Function body contains host-forcing operations (println, element access).
    HostOnly,
    /// Function body only performs buffer-untouching ops (length on fixed arrays).
    PolymorphicSafe,
    /// Function body performs buffer access only inside forall bodies (device-context).
    /// Can accept gpu-resident args via device-handle ABI and is launch-safe.
    GpuLaunchSafe,
}

/// The TypeChecker struct is responsible for validating the type safety of the program.
/// It traverses the AST, infers types for expressions, and ensures that operations
/// and assignments are performed on compatible types.
#[derive(Debug)]
pub struct TypeChecker {
    /// Internal type-state management (types, definitions, hierarchy, visibility).
    pub(crate) type_table: TypeTable,
    /// Collects type errors, warnings, and deduplication state.
    pub diagnostics: DiagnosticCollector,
    /// Module loading state, visibility tracking, and metadata.
    pub(crate) modules: ModuleLoader,
    /// Function metadata: bodies, out-parameter flags, and residency analysis.
    pub(crate) fn_analysis: FunctionAnalysis,
    /// AST statements collected from imported modules.
    /// These need to be included in MIR lowering and codegen.
    pub imported_statements: Vec<Statement>,
    /// The class each `iterator()` declared to return a trait hands back,
    /// which a `for` loop's iteration plan reads; see [`iteration_plan`].
    pub(crate) returned_classes: iteration_plan::ReturnedClasses,
    /// The `iterator()` whose returned values are being noted, while its body
    /// is checked.
    pub(crate) returning_method: Option<iteration_plan::ReturningMethod>,
    /// How each `for` statement walks its value, settled once every class is
    /// known and read by lowering; see [`iteration_plan`].
    pub(crate) iteration_plans: iteration_plan::IterationPlans,
    /// The loops walking an iterator, held until their plans are settled.
    pub(crate) protocol_loops: Vec<iteration_plan::ProtocolLoop>,
    /// The place each `for` loop walks, the mentions of its binding and
    /// whether it binds its element slot; see [`loop_facts`].
    pub(crate) loops: loop_facts::LoopFacts,
    /// The scope declaring the binding each identifier names, by the
    /// identifier's id, recorded as names are resolved
    /// ([`context::Context::declaring_scope`]). Two names spelled alike that
    /// answer different scopes name different bindings, but two that answer
    /// the same scope may not name the same one: a `let` may redeclare a
    /// name in its own scope, and a function body's top level shares its
    /// parameters' scope, so a parameter and a `let` redeclaring it answer
    /// one scope. The scope tells a binding apart only where no declaration
    /// can enter the scope between the two names, such as inside the body
    /// of a loop, which opens its own scope once its iterable is resolved.
    pub(crate) binding_scopes: HashMap<usize, usize>,
    /// The scope each closure's body opens, by the closure's id: a read in
    /// the body names a binding the closure captures exactly when the
    /// binding's scope in [`Self::binding_scopes`] is older
    /// ([`context::Context::enter_capturing_body`]).
    pub(crate) closure_scopes: HashMap<usize, usize>,
    /// The binding each identifier resolved to a declaration names, by the
    /// identifier's id, recorded as names are resolved: a read spelled like
    /// a parameter, or a function, but naming a local is the local's.
    pub(crate) read_bindings: HashMap<usize, context::ReadBinding>,
    /// The methods that write their receiver, so a call of one on a value
    /// another binding shares copies it first; see [`body_writes`].
    pub receiver_writes: body_writes::ReceiverWrites,
    /// The methods handing back a place of their receiver; see
    /// [`returned_places`].
    pub(crate) returned_places: returned_places::ReturnedPlaces,
    /// The methods taking a value out of their receiver; see
    /// [`emptying_methods`].
    pub(crate) emptying_methods: emptying_methods::EmptyingMethods,
    /// The function-typed parameters each method lends its arguments
    /// through; see [`lent_functions`].
    pub(crate) lending_methods: lent_functions::LendingMethods,
    /// The methods whose result is a borrow of their receiver at run time
    /// ([`lent_results`]).
    pub(crate) lent_results: lent_results::LentResults,
    /// The parameters each body writes, so lowering binds a copy of each on
    /// entry; see [`body_writes`].
    pub parameter_writes: body_writes::ParameterWrites,
    /// Each mention of a binding a closure or nested function captures,
    /// recorded as bindings are resolved; see [`body_writes`].
    pub captured_mentions: body_writes::CapturedMentions,
    /// Every mention of a constant, recorded as names are resolved, which
    /// the refusal of a method call writing a constant reads.
    pub constant_mentions: body_writes::ConstantMentions,
    /// Every mention of a parameter declared without `out`, in every body
    /// checked.
    pub lent_mentions: body_writes::LentMentions,
    /// The matches whose arms name a constant, each such name replaced by
    /// the constant's value once every body is checked; see
    /// [`expressions::constant_patterns`].
    pub(crate) compared_constants: expressions::constant_patterns::ComparedConstants,
    /// The renames of refused bindings, waiting for their reads.
    pub(crate) binding_renames: statements::binding_names::BindingRenames,
    /// Every mention of a payload slot naming a place reached from a
    /// method's receiver, recorded as names are resolved, which the
    /// receiver-write inference reads.
    pub(crate) receiver_slots: body_writes::ReceiverSlotMentions,
    /// The operands lowering reads into a temporary as they are evaluated,
    /// because a later operand of the same sequence may write them; see
    /// [`body_writes`].
    pub held_operands: body_writes::HeldOperands,
    /// The call arguments the use-after-move pass found consumed, whose
    /// caller's reference lowering releases at the call; see
    /// [`use_after_move::ConsumedArguments`].
    pub consumed_arguments: use_after_move::ConsumedArguments,
    /// The call arguments bound to an `out` parameter, which every walk of
    /// the places a parallel pass writes reads; see
    /// [`out_positions::OutArguments`].
    pub out_arguments: out_positions::OutArguments,
    /// The resource parameters each function owns, which both sides of a
    /// call read; see [`kept_parameters::KeptParameters`].
    pub kept_parameters: kept_parameters::KeptParameters,
    /// The bodies a container's runtime thunk calls, which the ownership
    /// verdict refuses to let keep a value and the pipeline emits for the
    /// thunk; see [`thunk_methods::ThunkBodies`].
    pub thunk_bodies: thunk_methods::ThunkBodies,
    /// The positions each vtable slot owns, which every call through the
    /// slot and every body filling it read; see
    /// [`slot_conventions::SlotConventions`].
    pub slot_conventions: slot_conventions::SlotConventions,
    /// Which slot each call through a vtable reads, and which methods some
    /// class overrides; see [`vtable_selectors::DispatchTable`].
    pub dispatch_table: vtable_selectors::DispatchTable,
    /// What each declared runtime entry point does to its arguments and its
    /// result, as its `runtime` declaration states.
    pub runtime_effects: crate::runtime_effects::RuntimeEffects,
    /// The accesses each `gpu fn` makes to the buffers it may write, by name,
    /// proven apart at each of its launches.
    pub(crate) kernel_accesses: HashMap<String, statements::gpu_concurrent_write::KernelAccesses>,
    /// Each launch of a `gpu fn`, proven once every body is checked.
    pub(crate) kernel_launches: Vec<statements::gpu_concurrent_write::KernelLaunch>,
    /// Each kernel's race walk, by the id of its body, made once every
    /// function body is checked, since a function it calls may be declared
    /// after it.
    pub(crate) pending_walks: BTreeMap<usize, statements::gpu_concurrent_write::PendingWalk>,
    /// Each `gpu frame` pass whose only writes could be calls handing a
    /// buffer to a function, by the id of its body, judged once every
    /// function body is checked.
    pub(crate) pending_frame_writes:
        BTreeMap<usize, statements::frame_pass_writes::PendingFrameWrites>,
    /// Each `gpu frame` naming buffers as the web driver used to pair them and
    /// exchanging none of them, by the id of its first pass, judged once every
    /// function body is checked.
    pub(crate) pending_frame_pairs: BTreeMap<usize, statements::frame_swaps::PendingFramePairs>,
    /// Each call device code makes of a program function, by the id of the
    /// call, whose body is validated as device code once every function body
    /// is checked.
    pub(crate) device_callees: BTreeMap<usize, expressions::calls::DeviceCallee>,
    /// Maps call expression IDs to their inferred generic type arguments (in declaration order).
    /// Populated when a generic function is called so MIR lowering can mangle the call target.
    pub call_generic_mappings: HashMap<usize, Vec<(String, Type)>>,
    /// Generic calls whose type parameters are not all bound yet, waiting for
    /// the location their result goes into — see [`call_instantiation`].
    pub(crate) open_generic_calls: call_instantiation::OpenGenericCalls,
    /// What each body requires of its own generic parameters, keyed by the
    /// declaration that stated it. Recorded while the generic body is checked
    /// and answered at every site that pins the parameter — see
    /// [`instantiation_requirements`].
    pub(crate) instantiation_requirements: instantiation_requirements::InstantiationRequirements,
    /// Every site that pins a generic body's parameters, recorded during the
    /// body pass and answered once all requirements are known.
    pub(crate) pinning_sites: Vec<instantiation_requirements::PinningSite>,
    /// Every class instance converted to a trait, whose methods a call
    /// through that trait reaches; see [`used_methods`].
    pub(crate) trait_conversions: Vec<used_methods::TraitConversion>,
    /// Every method called through a receiver whose type is a trait.
    pub(crate) trait_method_calls: Vec<used_methods::TraitMethodCall>,
    /// The program's global scope, kept once the check completes so a
    /// compiled instance is answered where every site was; see
    /// [`compiled_instances`].
    pub(crate) global_scope: Option<compiled_instances::GlobalScope>,
    /// Source text of the entry-point file, populated by the pipeline right
    /// before MIR lowering. Used by lowering passes (notably the testing
    /// intrinsic lowering) to convert byte spans into human-readable line
    /// numbers in runtime diagnostic messages.
    pub entry_source: Option<std::rc::Rc<str>>,
    /// Source path of the entry-point file. See [`entry_source`].
    pub entry_source_path: Option<std::rc::Rc<str>>,
    /// The statement declaring the synthetic `main` a script's top-level
    /// statements were wrapped in, whose body keeps the rules of top-level
    /// code; `None` for a program that wrote its own `main`.
    pub(crate) script_main: Option<usize>,
    /// The bindings the script's top-level code declares, and the reads of
    /// them by functions that cannot see them; empty for a program that wrote
    /// its own `main`.
    pub(crate) script_bindings: statements::script_bindings::ScriptBindings,
    /// The bindings at the top level of imported modules, refused once the
    /// program's resources are known when one holds a resource.
    pub(crate) module_bindings: statements::module_resources::ModuleBindings,
    /// Initial host data for `gpu` buffers bound to compile-time constant
    /// literals, keyed by where the binding's name is written (two functions
    /// may each declare a buffer of the same name). Populated at the end of
    /// [`check`] and consumed by the web-gpu bundle emitter.
    pub gpu_buffer_inits: HashMap<Span, GpuBufferInit>,
    /// Distinct resolved type-argument tuples each generic class is instantiated
    /// with, keyed by class name (e.g. `"Box"` → `[[int], [float]]`). Populated
    /// at constructor inference so a later monomorphization pass can emit one
    /// specialized body per instantiation without re-walking the AST. Tuples are
    /// deduplicated by their type kinds (source spans are ignored).
    pub generic_class_instantiations: HashMap<String, Vec<Vec<Type>>>,
    /// The generic classes each generic body builds from its own parameters;
    /// see [`reached_instantiations`].
    pub(crate) classes_built_in_bodies: reached_instantiations::BuiltInBodies,
    /// Those classes at every type the program reaches the body building
    /// them at, which ownership is decided over beside
    /// `generic_class_instantiations` and lowering never reads; see
    /// [`reached_instantiations`].
    pub(crate) reached_class_instantiations: utils::Instantiations,
    /// Every generic body the program reaches, at each set of types it is
    /// reached at, and whether each slot body a reached call reads is
    /// compiled; see [`Self::reached_program`].
    pub(crate) reached_bodies: reached_instantiations::ReachedBodies,
    /// Expression ids of integer literals that appear directly under a unary
    /// negation. `i64::MIN` can only be written as `-9223372036854775808`, whose
    /// bare operand (2^63) is one past `i64::MAX`; that magnitude is in range
    /// only in this negated position, so its literal range check is relaxed.
    pub(crate) negated_int_literals: HashSet<usize>,
    /// Integer literals held until the type they were written into is known. A
    /// literal is inferred before the declaration, argument, field, element,
    /// assignment or return that records its width is resolved, so the bound
    /// cannot be applied where the check runs; these are judged once the bodies
    /// are checked.
    pub(crate) deferred_int_literal_ranges:
        Vec<crate::type_checker::expressions::literals::DeferredIntLiteralRange>,
    /// Kernel-code integer literals past `i32::MAX`, held until their recorded
    /// type decides which 32-bit device lane (signed or unsigned) bounds them.
    pub(crate) deferred_gpu_int_literal_ranges:
        Vec<crate::type_checker::expressions::literals::DeferredIntLiteralRange>,
    /// Float literals past the largest `f32`, held until the width each is
    /// stored at is final.
    pub(crate) held_float_literals: Vec<float_literal_ranges::HeldFloatLiteral>,
    /// Integer operations on compile-time values, held until the type each
    /// computes at is final, and refused when their result leaves it.
    pub(crate) held_constant_arithmetic: Vec<constant_arithmetic::HeldConstantArithmetic>,
    /// The source each held literal is reported in, shared between the
    /// literals of one module.
    pub(crate) held_literal_sources: held_sources::HeldSources,
    /// Names of top-level (`module scope`) `const`/`let`/`var` bindings already
    /// registered by the declaration-collection pass. Function bodies checked
    /// earlier in source order resolve these through the shared context, so a
    /// forward reference (`fn f(): return G` before `const G = ...`) type-checks.
    /// A binding in this set is re-registered without a fresh shadow check when
    /// the body pass revisits its declaration, since that is the same binding,
    /// not a redeclaration.
    pub(crate) hoisted_top_level: HashSet<String>,
    /// When true, [`report_error`](Self::report_error) and its siblings drop the
    /// diagnostic instead of recording it. Set only while the declaration-collection
    /// pass hoists a top-level binding or provisionally declares a class, both of
    /// which are fully re-checked (and their diagnostics emitted) later; suppressing
    /// here avoids duplicate or premature errors from that speculative first pass.
    pub(crate) suppress_diagnostics: bool,
    /// Set while a value returned at a written `Self` is judged: it reaches
    /// the caller at the receiver's own class, so it hands no trait value on.
    pub(crate) returning_at_written_self: bool,
    /// The refined types of local bindings a later store bound an open type
    /// argument of, and whether the body being checked needs another pass.
    pub(crate) binding_refinements: binding_refinement::BindingRefinements,
    /// When true, a `Custom` type name that is not visible in the importing
    /// scope still resolves from `global_type_definitions`.
    ///
    /// Set only while reading a *callee's declared* signature. Such a type was
    /// written by the module that declares the callee, not by the caller, so
    /// gating it on what the caller imported is wrong: a selective import like
    /// `use system.json.{Json}` would otherwise fail to resolve the `JsonError`
    /// in `Json.parse`'s declared `Result<Json, JsonError>`, even though the
    /// caller never names that type. User-written type expressions keep the
    /// visibility gate, so an unimported name is still rejected where the author
    /// actually wrote it.
    pub(crate) resolving_declared_signature: bool,
    /// Where the call whose callee's declared signature is being read is
    /// written, while one is.
    pub(crate) declared_signature_site: Option<Span>,
    /// Maps the name of each `@deprecated` declaration to what it is and why it
    /// was deprecated. Populated during declaration collection so that use
    /// sites — a call, an instantiation, an enum-variant reference — can emit
    /// warnings.
    pub(crate) deprecated_declarations: HashMap<String, Deprecation>,
    /// The argument count at a method call site, used only for arity-aware
    /// member suggestions. Set temporarily in `infer_call` when the function
    /// being called is a member access (`Member(..)` expression), then consumed
    /// (via `take()`) at the start of member-access inference. This ensures
    /// arity information is only visible when inferring the receiver's members,
    /// not during sub-expression inference (preventing leakage from nested calls).
    /// Diagnostic-only: does not affect what resolves or compiles.
    pub(crate) call_site_arity: Option<usize>,
    /// The expression a call being inferred calls, by id. A generic function
    /// named there is instantiated by the call; named anywhere else it is a
    /// value no call instantiates, which is refused.
    pub(crate) callee_expr_id: Option<usize>,
    /// The `gpu fn` calls, by id, whose kernel the expression around them
    /// takes: the receiver of a `.launch(...)` and a binding's initializer.
    /// Noted before the call is inferred; any other host call of a `gpu fn`
    /// is refused.
    pub(crate) held_kernel_calls: HashSet<usize>,
    /// The expression whose type a member access is reading its member off,
    /// while it is being inferred: `self` there is a receiver, not a value
    /// handed on.
    pub(crate) member_receiver_expr_id: Option<usize>,
    /// Whether the member access being resolved reads its member off a
    /// parameter of the function being checked.
    pub(crate) member_receiver_is_parameter: bool,
    /// Where to report a type the compiler resolved on the reader's behalf.
    ///
    /// A callee's declared type reaches the caller as an expression the
    /// compiler built, not one anybody wrote, so it carries no source range.
    /// A diagnostic left to speak for such a node renders at the file's first
    /// byte — pointing at whatever happens to sit on line 1 instead of at the
    /// expression that needed the type. Set for the length of one such
    /// resolution by `resolve_type_argument_at`.
    pub(crate) synthesized_type_use_site: Option<Span>,
    /// Whether the type expression about to be resolved may be a type set.
    ///
    /// A set (`f32 or float`) bounds a type parameter and is never the type of
    /// a value, so only the two places that write one — a type parameter's
    /// `is` bound and a `type` declaration's target — set this, for the one
    /// resolution that follows. Every other resolution refuses a set.
    pub(crate) type_set_allowed: bool,
    /// The public type-set names each module file declares, read once per
    /// file by the signature shorthand (see [`type_set_shorthand`]).
    pub(crate) type_set_exports: HashMap<std::path::PathBuf, Vec<String>>,
    /// How the program holds an aggregate with a counted member: the one
    /// place the choice is made for every stage reading this check.
    pub(crate) counted_aggregates: CountedAggregates,
    /// A shared copy of the global type definitions, taken the first time a
    /// later stage asks for one and dropped whenever a definition changes, so
    /// every body lowered from one finished check reads one table without
    /// copying it.
    pub(crate) shared_type_definitions: OnceCell<Rc<HashMap<String, TypeDefinition>>>,
    /// Which named types are resources, decided once over the settled
    /// definitions and dropped with [`Self::shared_type_definitions`], with
    /// the generic class instantiations they were decided over.
    pub(crate) resource_types: OnceCell<(utils::Instantiations, Rc<utils::ResourceTypes>)>,
}

impl Default for TypeChecker {
    fn default() -> Self {
        Self::new()
    }
}

impl TypeChecker {
    /// Creates a new type checker with built-in types and functions pre-loaded.
    ///
    /// The type checker is initialized with:
    /// - Built-in types: `String`, `Dim3`, `GpuContext`, `Kernel`, `Future<T>`
    /// - Built-in functions: `print<T>`
    pub fn new() -> Self {
        let (global_scope, global_type_definitions) = builtins::initialize_builtins();
        Self {
            type_table: TypeTable::new(global_scope, global_type_definitions),
            diagnostics: DiagnosticCollector::new(),
            modules: ModuleLoader::new(),
            fn_analysis: FunctionAnalysis::new(),
            imported_statements: Vec::new(),
            returned_classes: HashMap::new(),
            returning_method: None,
            iteration_plans: HashMap::new(),
            protocol_loops: Vec::new(),
            loops: loop_facts::LoopFacts::default(),
            binding_scopes: HashMap::new(),
            closure_scopes: HashMap::new(),
            read_bindings: HashMap::new(),
            receiver_writes: body_writes::ReceiverWrites::default(),
            returned_places: returned_places::ReturnedPlaces::default(),
            emptying_methods: emptying_methods::EmptyingMethods::default(),
            lending_methods: lent_functions::LendingMethods::default(),
            lent_results: lent_results::LentResults::default(),
            parameter_writes: body_writes::ParameterWrites::default(),
            captured_mentions: body_writes::CapturedMentions::default(),
            constant_mentions: body_writes::ConstantMentions::default(),
            lent_mentions: body_writes::LentMentions::default(),
            compared_constants: expressions::constant_patterns::ComparedConstants::default(),
            binding_renames: statements::binding_names::BindingRenames::default(),
            receiver_slots: body_writes::ReceiverSlotMentions::default(),
            held_operands: body_writes::HeldOperands::default(),
            consumed_arguments: use_after_move::ConsumedArguments::default(),
            out_arguments: out_positions::OutArguments::default(),
            kept_parameters: kept_parameters::KeptParameters::default(),
            thunk_bodies: thunk_methods::ThunkBodies::default(),
            slot_conventions: slot_conventions::SlotConventions::default(),
            dispatch_table: vtable_selectors::DispatchTable::default(),
            runtime_effects: HashMap::new(),
            kernel_accesses: HashMap::new(),
            kernel_launches: Vec::new(),
            pending_walks: BTreeMap::new(),
            pending_frame_writes: BTreeMap::new(),
            pending_frame_pairs: BTreeMap::new(),
            device_callees: BTreeMap::new(),
            call_generic_mappings: HashMap::new(),
            open_generic_calls: call_instantiation::OpenGenericCalls::default(),
            instantiation_requirements: HashMap::new(),
            pinning_sites: Vec::new(),
            trait_conversions: Vec::new(),
            trait_method_calls: Vec::new(),
            global_scope: None,
            entry_source: None,
            entry_source_path: None,
            script_main: None,
            script_bindings: Default::default(),
            module_bindings: Default::default(),
            gpu_buffer_inits: HashMap::new(),
            generic_class_instantiations: HashMap::new(),
            classes_built_in_bodies: HashMap::new(),
            reached_class_instantiations: HashMap::new(),
            reached_bodies: reached_instantiations::ReachedBodies::default(),
            negated_int_literals: HashSet::new(),
            deferred_int_literal_ranges: Vec::new(),
            deferred_gpu_int_literal_ranges: Vec::new(),
            held_float_literals: Vec::new(),
            held_constant_arithmetic: Vec::new(),
            held_literal_sources: held_sources::HeldSources::default(),
            hoisted_top_level: HashSet::new(),
            suppress_diagnostics: false,
            returning_at_written_self: false,
            binding_refinements: binding_refinement::BindingRefinements::default(),
            resolving_declared_signature: false,
            declared_signature_site: None,
            deprecated_declarations: HashMap::new(),
            call_site_arity: None,
            callee_expr_id: None,
            held_kernel_calls: HashSet::new(),
            member_receiver_expr_id: None,
            member_receiver_is_parameter: false,
            synthesized_type_use_site: None,
            type_set_allowed: false,
            type_set_exports: HashMap::new(),
            counted_aggregates: CountedAggregates::SHIPPED,
            shared_type_definitions: OnceCell::new(),
            resource_types: OnceCell::new(),
        }
    }

    /// Read the body of the function statement `id` declares as the top-level
    /// code of a script, which the pipeline wrapped in it.
    pub fn read_as_script(&mut self, id: Option<usize>) {
        self.script_main = id;
    }

    /// Creates a new type checker with a known source-file directory.
    ///
    /// The directory is used to resolve `local.*` module imports relative to
    /// the project root (i.e. the directory that contains the entry-point file).
    pub fn with_source_dir(source_dir: PathBuf) -> Self {
        let mut tc = Self::new();
        tc.modules.source_dir = Some(source_dir);
        tc
    }

    /// Sets the current module name for scoping declarations.
    pub fn set_current_module(&mut self, name: String) {
        self.modules.current_module = name;
    }

    /// Returns the inferred type for a given expression ID.
    pub fn get_type(&self, id: usize) -> Option<&Type> {
        self.type_table.types.get(&id)
    }

    /// Every type the checker inferred for an expression, in no fixed order.
    ///
    /// A type a program reaches but never writes down — the `List<W>` an
    /// `Array<W, 3>.reversed()` hands back — appears only here, so the
    /// monomorphization registry is completed from this.
    pub fn inferred_types(&self) -> impl Iterator<Item = &Type> {
        self.type_table.types.values()
    }

    /// Returns the type of a global variable by name.
    pub fn get_variable_type(&self, name: &str) -> Option<&Type> {
        self.type_table.global_scope.get(name).map(|info| &info.ty)
    }

    /// Returns the module name where the given variable/function is defined.
    pub fn get_variable_module(&self, name: &str) -> Option<&str> {
        self.type_table
            .global_scope
            .get(name)
            .map(|info| info.module.as_str())
    }

    /// Returns whether a global variable is a constant.
    pub fn is_constant(&self, name: &str) -> bool {
        self.type_table
            .global_scope
            .get(name)
            .map(|info| info.is_constant)
            .unwrap_or(false)
    }

    /// How a call through the identifier expression `expr_id` is compiled,
    /// as the declaration it resolved to where it was written says.
    pub fn callee_kind(&self, expr_id: usize) -> CalleeKind {
        self.fn_analysis
            .callee_kinds
            .get(&expr_id)
            .copied()
            .unwrap_or(CalleeKind::Program)
    }

    /// The name the intrinsic the identifier expression `expr_id` resolved to
    /// was declared under, which an alias it was imported by does not change.
    pub fn intrinsic_name(&self, expr_id: usize) -> Option<&str> {
        self.fn_analysis
            .intrinsic_names
            .get(&expr_id)
            .map(String::as_str)
    }

    /// The name the runtime library exports the `runtime` function the
    /// identifier expression `expr_id` resolved to under, whatever name an
    /// import in that or any other module gives it.
    pub fn runtime_name(&self, expr_id: usize) -> Option<&str> {
        self.fn_analysis
            .runtime_names
            .get(&expr_id)
            .map(String::as_str)
    }

    /// The function the identifier expression `expr_id` resolved to where it
    /// was written, when that is a function this compilation lowers.
    pub fn declared_callee(&self, expr_id: usize) -> Option<&DeclaredFunction> {
        self.fn_analysis.declared_callees.get(&expr_id)
    }

    /// The function the statement `statement` declares in a body, when
    /// device code calls it and so it is compiled as a function of its own.
    pub fn device_nested_function(&self, statement: usize) -> Option<&DeclaredFunction> {
        self.fn_analysis.device_nested_functions.get(&statement)
    }

    /// Which parameters the function the callee expression `expr_id` names
    /// owns ([`kept_parameters::KeptParameters`]); empty when it names none
    /// or the function owns none.
    pub fn kept_parameters_of_callee(&self, expr_id: usize) -> &[bool] {
        self.declared_callee(expr_id)
            .map_or(&[], |function| self.kept_parameters.of(function))
    }

    /// Which parameters the top-level function or method `statement_id`
    /// declares owns, in the order a call passes its operands, a method's
    /// receiver first; empty when it owns none.
    pub fn kept_parameters_of_declaration(&self, statement_id: usize) -> &[bool] {
        self.kept_parameters.of_declaration(statement_id)
    }

    /// Which parameters the copy of the top-level function the statement
    /// `declaration` declares owns, compiled with its parameters at
    /// `param_types` and its type parameters bound as `bindings`, in
    /// parameter order ([`kept_parameters::owned_at`]): a function that is
    /// not generic owns what it owns at every call, and a generic one what
    /// it keeps at the copy ([`Self::kept_at_copy`]) and the copy's types
    /// hand on. Empty when it owns none.
    pub fn kept_parameters_of_function_at<'t>(
        &self,
        declaration: usize,
        param_types: impl ExactSizeIterator<Item = &'t Type>,
        bindings: &TypeBindings,
    ) -> Vec<bool> {
        let owned = self.kept_parameters.of_declaration(declaration);
        if !owned.is_empty() {
            return owned.to_vec();
        }
        let kept = self.kept_parameters.kept_by_generic_function(declaration);
        self.owned_by_copy((declaration, kept), param_types, bindings)
    }

    /// Which parameters the copy of the function the callee expression
    /// `expr_id` names owns, compiled with its parameters at `param_types`
    /// and its type parameters bound as `bindings`
    /// ([`Self::kept_parameters_of_function_at`]); empty when it names none
    /// or the copy owns none.
    pub fn kept_parameters_of_callee_at<'t>(
        &self,
        expr_id: usize,
        param_types: impl ExactSizeIterator<Item = &'t Type>,
        bindings: &TypeBindings,
    ) -> Vec<bool> {
        (self.declared_callee(expr_id))
            .and_then(|function| self.kept_parameters.declaration_of(function))
            .map_or_else(Vec::new, |declaration| {
                self.kept_parameters_of_function_at(declaration, param_types, bindings)
            })
    }

    /// Which parameters the body an `owner` receiver runs for `method` owns,
    /// compiled with its operands at `operand_types` and its type parameters,
    /// its class's included, bound as `bindings`, in the order a call passes
    /// them, the receiver first ([`kept_parameters::owned_at`]); empty when
    /// it owns none. `owner` is the class the body is compiled for, or the
    /// trait whose shared default it is.
    pub fn kept_parameters_of_method_at<'t>(
        &self,
        (owner, method): (&str, &str),
        operand_types: impl ExactSizeIterator<Item = &'t Type>,
        bindings: &TypeBindings,
    ) -> Vec<bool> {
        let definitions = &self.type_table.global_type_definitions;
        kept_parameters::method_run_by(&self.kept_parameters, definitions, (owner, method))
            .map_or_else(Vec::new, |(declaration, _)| {
                self.kept_parameters_of_method_declaration(declaration, operand_types, bindings)
            })
    }

    /// Which parameters the copy of the method the statement `declaration`
    /// declares owns, compiled with its operands at `operand_types` and its
    /// type parameters bound as `bindings`, the receiver first
    /// ([`kept_parameters::owned_at`]); empty when it owns none.
    pub fn kept_parameters_of_method_declaration<'t>(
        &self,
        declaration: usize,
        operand_types: impl ExactSizeIterator<Item = &'t Type>,
        bindings: &TypeBindings,
    ) -> Vec<bool> {
        let kept = self.kept_parameters.kept_by_method(declaration);
        self.owned_by_copy((declaration, kept), operand_types, bindings)
    }

    /// Which positions the copy of the body `declaration`, keeping `kept`
    /// at every copy, owns, compiled with its operands at `operand_types`
    /// and its type parameters bound as `bindings`: each it keeps at the
    /// copy ([`Self::kept_at_copy`]) whose type hands its reference on.
    fn owned_by_copy<'t>(
        &self,
        (declaration, kept): (usize, &[bool]),
        operand_types: impl ExactSizeIterator<Item = &'t Type>,
        bindings: &TypeBindings,
    ) -> Vec<bool> {
        let definitions = &self.type_table.global_type_definitions;
        let resources = self.resource_types();
        let kept = self.kept_at_copy((declaration, kept), operand_types.len(), bindings);
        kept_parameters::owned_at(&kept, operand_types.map(|ty| &ty.kind), |kind| {
            utils::hands_on_a_reference(kind, definitions, resources)
        })
    }

    /// Which of its `len` positions the copy of the body `declaration`
    /// binding its type parameters as `bindings` keeps: each one `kept`
    /// marks, and each it hands to a method of a type parameter the copy
    /// binds to a type whose method keeps it
    /// ([`kept_parameters::ConditionalKeep`], [`hand_off_keeps::keeps_at`]).
    fn kept_at_copy(
        &self,
        (declaration, kept): (usize, &[bool]),
        len: usize,
        bindings: &TypeBindings,
    ) -> Vec<bool> {
        let mut at_copy: Vec<bool> = (0..len).map(|at| kept.get(at) == Some(&true)).collect();
        let conditional = self.kept_parameters.conditional_keeps(declaration);
        let Some(scope) = self
            .global_scope
            .as_ref()
            .filter(|_| !conditional.is_empty())
        else {
            return at_copy;
        };
        let definitions = &self.type_table.global_type_definitions;
        let summaries = &scope.0.escape_summaries;
        for keep in conditional {
            let Some(bound) = bindings.get(&keep.type_parameter) else {
                continue;
            };
            let called = (keep.method.as_str(), keep.operand);
            if hand_off_keeps::keeps_at(bound, called, definitions, summaries) {
                if let Some(slot) = at_copy.get_mut(keep.position) {
                    *slot = true;
                }
            }
        }
        at_copy
    }

    /// Which parameters the body an `owner` receiver runs for `method` owns
    /// at the types it declares: the receiver at `owner` named bare and each
    /// parameter as written, the body a generic owner shares among its
    /// instantiations ([`Self::kept_parameters_of_method_at`]).
    pub fn kept_parameters_of_method(&self, owner: &str, method: &str) -> Vec<bool> {
        let definitions = &self.type_table.global_type_definitions;
        let Some((declaration, info)) =
            kept_parameters::method_run_by(&self.kept_parameters, definitions, (owner, method))
        else {
            return Vec::new();
        };
        let receiver =
            (!info.is_static).then(|| make_type(TypeKind::Custom(owner.to_string(), None)));
        let params = info.params.iter().map(|(_, ty)| ty);
        let operands: Vec<&Type> = receiver.iter().chain(params).collect();
        let unbound = TypeBindings::new();
        self.kept_parameters_of_method_declaration(declaration, operands.into_iter(), &unbound)
    }

    /// Whether the site `expr` consumes the binding it names, in the copy of
    /// its body being lowered for `lowered_for` (the class, or the trait of
    /// a shared default; `None` outside a type's body), which reads a type
    /// the type checker records at `at_copy`: a resource the consumption
    /// check consumed, or a value of an open type, or one handed to a method
    /// of an open type, it consumes at each copy reading it as one
    /// ([`open_consumption::hands_on_at_copy`]) and, handed to a method of
    /// an open type, keeping it there ([`Self::keeps_in_copy`]).
    pub fn consumes_in_copy(
        &self,
        expr: &Expression,
        at_copy: impl Fn(&Type) -> Type,
        lowered_for: Option<&Type>,
    ) -> bool {
        if self.consumed_arguments.consumes(expr) {
            return true;
        }
        let copy_type = self.get_type(expr.id).map(&at_copy);
        self.consumed_arguments.consumes_if_handed_on(expr)
            && self.hands_on_in_copy(copy_type.as_ref(), lowered_for)
            && self.keeps_in_copy(expr, copy_type.as_ref(), at_copy)
    }

    /// Whether the method of an open type the open site `expr` hands its
    /// value to keeps it at a copy reading the value at `copy_type`, the
    /// method read on that type, or, for a value handed as an argument, on
    /// its receiver's type read at the copy by `at_copy`
    /// ([`hand_off_keeps::keeps_at`]); `true` for a site handing it to no
    /// such method.
    fn keeps_in_copy(
        &self,
        expr: &Expression,
        copy_type: Option<&Type>,
        at_copy: impl Fn(&Type) -> Type,
    ) -> bool {
        let Some(hand_off) = self.consumed_arguments.open_hand_off(expr) else {
            return true;
        };
        let receiver = (hand_off.argument_of.as_ref()).map(|argument| at_copy(&argument.receiver));
        let (Some(ty), Some(scope)) = (receiver.as_ref().or(copy_type), self.global_scope.as_ref())
        else {
            return false;
        };
        let called = (hand_off.method.as_str(), hand_off.operand);
        let definitions = &self.type_table.global_type_definitions;
        hand_off_keeps::keeps_at(ty, called, definitions, &scope.0.escape_summaries)
    }

    /// The scrutinee expression a keeper taking the payload binding
    /// `argument` ends: one the scope owns, which the hand-over consumes
    /// ([`use_after_move::ConsumedArguments::ended_scrutinee`]).
    pub fn ended_scrutinee(&self, argument: &Expression) -> Option<usize> {
        self.consumed_arguments.ended_scrutinee(argument)
    }

    /// Whether a keeper taking a payload bound out of the scrutinee
    /// `subject` ends it ([`use_after_move::ConsumedArguments::is_ended_scrutinee`]).
    pub fn is_ended_scrutinee(&self, subject: &Expression) -> bool {
        self.consumed_arguments.is_ended_scrutinee(subject)
    }

    /// Whether `receiver.drop()` releases a variable that owns its value
    /// ([`use_after_move::ConsumedArguments::drops_owned_binding`]).
    pub fn drops_owned_binding(&self, receiver: &Expression) -> bool {
        self.consumed_arguments.drops_owned_binding(receiver)
    }

    /// Whether the assignment `assignment` binds the variable it writes
    /// afresh ([`use_after_move::ConsumedArguments::rebinds_variable`]).
    pub fn rebinds_variable(&self, assignment: &Expression) -> bool {
        self.consumed_arguments.rebinds_variable(assignment)
    }

    /// Whether the variable the name at `name_span` declares borrows on some
    /// paths and holds a value of its own on others
    /// ([`use_after_move::ConsumedArguments::holds_by_path`]).
    pub fn holds_by_path(&self, name_span: crate::error::syntax::Span) -> bool {
        self.consumed_arguments.holds_by_path(name_span)
    }

    /// Whether a call of `method` on a receiver of type `receiver_ty` returns
    /// a borrow of the receiver, which keeps owning the result
    /// ([`lent_results`]): the body it reaches funds no reference for it,
    /// and the caller reads it as a borrowed entry of the receiver. The one
    /// answer both the body and every direct call of it read; never true for
    /// a method a call may reach through a vtable.
    pub fn lends_result(&self, receiver_ty: &Type, method: &str) -> bool {
        let Some(owner) = self.method_owner(receiver_ty) else {
            return false;
        };
        let Some(owner) = self.body_owner(&owner, method) else {
            return false;
        };
        let through_vtable = (self.dispatch_table.receivers_reading(method))
            .any(|receiver| self.body_owner(receiver, method).as_deref() == Some(owner.as_str()));
        !through_vtable && self.lent_results.contains(&owner, method)
    }

    /// The type declaring the body a call of `method` on a receiver of the
    /// type named `receiver` runs: the nearest class of its chain giving the
    /// method a body, or the type itself when it is no class. `None` when the
    /// body is a trait's default, or only abstract declarations exist.
    fn body_owner(&self, receiver: &str, method: &str) -> Option<String> {
        let definitions = &self.type_table.global_type_definitions;
        match context::resolve_method_source(definitions, receiver, method) {
            Some(context::MethodSource::Declared { class, .. }) => Some(class.to_string()),
            Some(
                context::MethodSource::Default(_) | context::MethodSource::AbstractOnly { .. },
            ) => None,
            None => (!matches!(definitions.get(receiver), Some(TypeDefinition::Trait(_))))
                .then(|| receiver.to_string()),
        }
    }

    /// Whether the closure `lambda`, lent to a call, borrows the resources it
    /// captures ([`use_after_move::ConsumedArguments::lends_captures`]).
    pub fn lends_captures(&self, lambda: &Expression) -> bool {
        self.consumed_arguments.lends_captures(lambda)
    }

    /// Whether `value`, a conditional, a match or a block, lends a place on
    /// one path and builds a value of its own on another, in the copy of its
    /// body `consumes_here` reads ([`Self::consumes_in_copy`])
    /// ([`use_after_move::ConsumedArguments::lends_beside_a_fresh_value`]).
    pub fn lends_beside_a_fresh_value(
        &self,
        value: &Expression,
        consumes_here: impl Fn(&Expression) -> bool,
    ) -> bool {
        (self.consumed_arguments).lends_beside_a_fresh_value(value, consumes_here)
    }

    /// Whether `value`, one value a branch ends on, builds a value of its
    /// own ([`use_after_move::builds_a_value`]).
    pub fn builds_a_value(value: &Expression) -> bool {
        use_after_move::builds_a_value(value)
    }

    /// Whether `value`, a definition of a variable held by path, binds a
    /// borrow of a place ([`use_after_move::ConsumedArguments::defines_a_borrow`]).
    pub fn defines_a_borrow(&self, value: &Expression) -> bool {
        self.consumed_arguments.defines_a_borrow(value)
    }

    /// Whether `argument` is handed to a call through a lending parameter,
    /// which reads it only
    /// ([`use_after_move::ConsumedArguments::is_lent_argument`]).
    pub fn is_lent_argument(&self, argument: &Expression) -> bool {
        self.consumed_arguments.is_lent_argument(argument)
    }

    /// Whether a keeper handed `argument` is handed a copy it funds while
    /// its holder keeps its own
    /// ([`use_after_move::ConsumedArguments::is_funded_copy`]).
    pub fn is_funded_copy(&self, argument: &Expression) -> bool {
        self.consumed_arguments.is_funded_copy(argument)
    }

    /// The bindings the kept closure `lambda` takes over in the copy of its
    /// body being lowered for `lowered_for`: each resource it captures, and
    /// each value of an open type it captures where the copy reads it as
    /// one, `copy_type_of` giving the type the copy reads an expression at
    /// ([`use_after_move::ConsumedArguments::captured_by`]).
    pub fn captures_taken_in_copy(
        &self,
        lambda: &Expression,
        copy_type_of: impl Fn(usize) -> Option<Type>,
        lowered_for: Option<&Type>,
    ) -> Vec<String> {
        (self.consumed_arguments).captured_by(lambda, |site| {
            self.hands_on_in_copy(copy_type_of(site).as_ref(), lowered_for)
        })
    }

    /// Whether consuming a value the copy of a body lowered for
    /// `lowered_for` reads at `copy_type` hands its reference on there
    /// ([`open_consumption::hands_on_at_copy`]).
    fn hands_on_in_copy(&self, copy_type: Option<&Type>, lowered_for: Option<&Type>) -> bool {
        let definitions = &self.type_table.global_type_definitions;
        let shared_default = open_consumption::shared_default_of(lowered_for, definitions);
        copy_type.is_some_and(|ty| {
            let resources = self.resource_types();
            open_consumption::hands_on_at_copy(&ty.kind, definitions, resources, shared_default)
        })
    }

    /// Which positions the vtable slot of `selector` numbered under `root`
    /// owns, in operand order, the receiver first; empty when it owns none
    /// ([`slot_conventions::SlotConventions`]).
    pub fn slot_convention(&self, root: &str, selector: &str) -> &[bool] {
        self.slot_conventions.of(root, selector)
    }

    /// The argument positions a call through each function-typed parameter
    /// of `method`, called on a receiver of the type named `receiver`, lends
    /// at run time, by the parameter's position among the method's declared
    /// parameters ([`lent_functions::LendingMethods::lent_on_receiver`]):
    /// the one answer every body of the method's hierarchy and every call
    /// reaching one read.
    pub fn parameters_lent_at_run_time(
        &self,
        receiver: &str,
        method: &str,
    ) -> lent_functions::RunTimeLending {
        let definitions = &self.type_table.global_type_definitions;
        (self.lending_methods).lent_on_receiver(definitions, receiver, method)
    }

    /// The function value the local read `read` holds there, as the escape
    /// walk found it ([`escape_analysis::HeldFunctions`]); `None` before the
    /// program is checked, and for a read holding no value the walk knows.
    pub(crate) fn held_function(&self, read: usize) -> Option<&escape_analysis::FunctionValue> {
        let scope = self.global_scope.as_ref()?;
        scope.0.held_functions.held_at(read)
    }

    /// The argument positions the lambda literal `literal` is built lent,
    /// owning none of them: every read of the local holding it is passed
    /// to a lending parameter lending those positions
    /// ([`escape_analysis::HeldFunctions::lent_lambda`]).
    pub(crate) fn lent_lambda(&self, literal: usize) -> Option<&BTreeSet<usize>> {
        let scope = self.global_scope.as_ref()?;
        scope.0.held_functions.lent_lambda(literal)
    }

    /// Which argument positions a call through a function value of the type
    /// `function` owns ([`kept_parameters::function_value_convention`]).
    pub fn function_value_convention(&self, function: &FunctionTypeData) -> Vec<bool> {
        kept_parameters::function_value_convention(
            function,
            &self.type_table.global_type_definitions,
            self.resource_types(),
        )
    }

    /// The module the top-level function declaration `statement_id` is
    /// written in: the module a `use` loaded it from, or the program's own
    /// file. `None` for a statement the type checker never recorded, for
    /// which no module is guessed.
    pub fn declaring_module(&self, statement_id: usize) -> Option<&ModuleId> {
        self.fn_analysis.declaring_modules.get(&statement_id)
    }

    /// The imported file that declares the function `statement_id`. `None`
    /// for the program's own functions, whose spans index the program's file.
    pub fn declaration_module_source(&self, statement_id: usize) -> Option<&ModuleSource> {
        self.modules
            .declaration_sources
            .get(&statement_id)
            .map(AsRef::as_ref)
    }

    /// The (file_path, source_text) of the imported file that declares the
    /// function `statement_id`, as [`Self::declaration_module_source`] finds it.
    pub fn declaration_source(&self, statement_id: usize) -> Option<(String, String)> {
        self.declaration_module_source(statement_id)
            .map(|source| (source.path.clone(), source.text.clone()))
    }

    /// The (file_path, source_text) of the imported file `statement`, one of
    /// its top-level statements, was loaded from; `None` for one of the
    /// program's own.
    pub(crate) fn statement_source(&self, statement: &Statement) -> Option<(String, String)> {
        let at = (self.imported_statements.iter()).position(|own| std::ptr::eq(own, statement))?;
        (self.modules.imported_bodies.iter())
            .find(|(_, statements)| statements.contains(&at))
            .map(|(source, _)| (source.path.clone(), source.text.clone()))
    }

    /// The module declaring `statement`, a top-level statement: the imported
    /// one it was loaded from, or the program's own file.
    pub(crate) fn statement_module(&self, statement: &Statement) -> ModuleId {
        (self.imported_statements.iter())
            .position(|own| std::ptr::eq(own, statement))
            .and_then(|at| {
                (self.modules.imported_bodies.iter())
                    .find(|(_, statements)| statements.contains(&at))
            })
            .map_or(ModuleId::Program, |(source, _)| source.module.clone())
    }

    /// The file the module `module` was loaded from, when it is an imported
    /// module this check loaded.
    pub fn module_source(&self, module: &ModuleId) -> Option<&ModuleSource> {
        self.modules
            .imported_sources
            .iter()
            .map(AsRef::as_ref)
            .find(|source| source.module == *module)
    }

    /// Whether the program's own file declares the function `statement_id`:
    /// a function or method written there, or the `main` a script's
    /// top-level statements were wrapped in.
    pub fn declares_in_program(&self, statement_id: usize) -> bool {
        self.modules.program_declarations.contains(&statement_id)
            || self.script_main == Some(statement_id)
    }

    /// Every imported module's file, in [`crate::error::SourceId`] order from 1.
    pub fn imported_sources(&self) -> impl Iterator<Item = &ModuleSource> {
        self.modules.imported_sources.iter().map(AsRef::as_ref)
    }

    /// The module-level `const` or `let` the identifier expression `expr_id`
    /// resolved to where it was written, in whichever module declares it;
    /// `None` when it names anything else.
    pub fn module_binding(&self, expr_id: usize) -> Option<&SymbolInfo> {
        let DeclaredBinding { module, name } = self.fn_analysis.module_bindings.get(&expr_id)?;
        let declared = if module == PROGRAM_MODULE {
            self.type_table.global_scope.get(name)
        } else {
            (self.modules.module_symbols.get(module)).and_then(|symbols| symbols.get(name))
        };
        declared.filter(|info| info.module == *module)
    }

    /// The integer the range bound `expr_id` of a parallel loop or of a `gpu
    /// frame` repeat folds to from literals and `const`s where it is written;
    /// `None` when the program supplies its value when it runs.
    pub fn constant_bound(&self, expr_id: usize) -> Option<i128> {
        self.fn_analysis.constant_bounds.get(&expr_id).copied()
    }

    /// The `const` of the launching function the identifier expression
    /// `expr_id`, written in kernel code, resolved to; `None` when it names
    /// anything else.
    pub fn kernel_constant(&self, expr_id: usize) -> Option<&SymbolInfo> {
        self.fn_analysis.kernel_constants.get(&expr_id)
    }

    /// Record the declaration `info` the identifier expression `expr_id`,
    /// written as `written`, resolved to: the function or built-in it calls,
    /// or the module-level binding it reads.
    pub(crate) fn record_declaration(&mut self, expr_id: usize, written: &str, info: &SymbolInfo) {
        if self.is_declared_diverging(written, info) {
            self.fn_analysis.diverging_callees.insert(expr_id);
        }
        match CalleeKind::of(info) {
            CalleeKind::Program => {
                if let Some(declared) = DeclaredFunction::resolved(written, info) {
                    self.fn_analysis.declared_callees.insert(expr_id, declared);
                } else if let Some(binding) = DeclaredBinding::resolved(written, info) {
                    self.fn_analysis.module_bindings.insert(expr_id, binding);
                }
            }
            CalleeKind::Intrinsic => {
                let declared = info.original_name.as_deref().unwrap_or(written);
                self.fn_analysis
                    .intrinsic_names
                    .insert(expr_id, declared.to_string());
                self.fn_analysis
                    .callee_kinds
                    .insert(expr_id, CalleeKind::Intrinsic);
            }
            CalleeKind::Runtime => {
                let declared = info.original_name.as_deref().unwrap_or(written);
                self.fn_analysis
                    .runtime_names
                    .insert(expr_id, declared.to_string());
                self.fn_analysis
                    .callee_kinds
                    .insert(expr_id, CalleeKind::Runtime);
            }
            CalleeKind::VariantConstructor => {
                self.fn_analysis
                    .callee_kinds
                    .insert(expr_id, CalleeKind::VariantConstructor);
            }
        }
    }

    /// Returns the global type definitions.
    pub fn type_definitions(&self) -> &HashMap<String, TypeDefinition> {
        &self.type_table.global_type_definitions
    }

    /// Hold the program's counted aggregates as `aggregates` says. Set before
    /// anything is checked: a layout read earlier would be another program's.
    pub fn with_counted_aggregates(mut self, aggregates: CountedAggregates) -> Self {
        self.counted_aggregates = aggregates;
        self
    }

    /// What a type written where no parameter is open is laid out against.
    pub fn layout_scope(&self) -> LayoutScope<'_> {
        LayoutScope::closed(self.type_definitions(), self.counted_aggregates)
    }

    /// The global type definitions as one shared table, copied once per state
    /// of the table rather than once per reader.
    pub fn shared_type_definitions(&self) -> Rc<HashMap<String, TypeDefinition>> {
        Rc::clone(
            self.shared_type_definitions
                .get_or_init(|| Rc::new(self.type_table.global_type_definitions.clone())),
        )
    }

    /// Forgets the shared copy of the global type definitions, which a change
    /// to any of them makes stale.
    pub(crate) fn invalidate_shared_type_definitions(&mut self) {
        self.shared_type_definitions.take();
        self.resource_types.take();
    }

    /// The types that are resources ([`utils::ResourceTypes`]), decided the
    /// first time a stage asks and again after any definition changes. The
    /// first stage to ask runs once the bodies are checked and the bodies
    /// they reach followed ([`reached_instantiations`]), so the generic class
    /// instantiations a trait's or a base's answer reads are every one the
    /// program's bodies build, whichever body builds it.
    pub(crate) fn resource_types(&self) -> &utils::ResourceTypes {
        &self.decided_resource_types().1
    }

    /// [`Self::resource_types`] as one shared table, which every body lowered
    /// from this check reads without copying it.
    pub fn shared_resource_types(&self) -> Rc<utils::ResourceTypes> {
        Rc::clone(&self.decided_resource_types().1)
    }

    /// The generic class instantiations every ownership decision read
    /// whether a type is a resource over: the instances of the reached
    /// program ([`Self::reached_program`]). Lowering adds instantiations it
    /// derives to [`Self::generic_class_instantiations`] afterwards, so a
    /// check rebuilding those answers reads this set to agree with them.
    pub fn ownership_instantiations(&self) -> &utils::Instantiations {
        self.reached_program().instances()
    }

    /// What the program reaches, as the type checker decided it once the
    /// bodies were checked: the instances ownership is decided over, those
    /// the program's bodies build, a generic body's at each type the program
    /// reaches it at; every generic body at each set of types it is reached
    /// at; and whether each slot body a reached call reads is compiled
    /// ([`reached_instantiations`]).
    pub fn reached_program(&self) -> ReachedProgram<'_> {
        ReachedProgram::new(
            &self.decided_resource_types().0,
            &self.reached_bodies,
            self.type_definitions(),
        )
    }

    fn decided_resource_types(&self) -> &(utils::Instantiations, Rc<utils::ResourceTypes>) {
        self.resource_types.get_or_init(|| {
            let mut instantiations = self.generic_class_instantiations.clone();
            for (class, tuples) in &self.reached_class_instantiations {
                for arguments in tuples {
                    utils::add_instantiation(&mut instantiations, class, arguments.clone());
                }
            }
            let resources =
                utils::ResourceTypes::of(&self.type_table.global_type_definitions, &instantiations);
            (instantiations, Rc::new(resources))
        })
    }

    /// Returns the current module name.
    pub fn current_module(&self) -> &str {
        &self.modules.current_module
    }

    /// The declaration a call's callee expression resolved to: a bare name, or
    /// a member read through a module alias (`M.f`).
    pub fn declaration_called_by(&self, callee: &Expression) -> Option<&DeclaredFunction> {
        match &callee.node {
            ExpressionKind::Identifier(..) => self.declared_callee(callee.id),
            ExpressionKind::Member(_, member) => self.declared_callee(member.id),
            _ => None,
        }
    }

    /// The residency verdict of the function `callee` names.
    pub fn callee_residency(&self, callee: &Expression) -> Option<FnResidency> {
        let declared = self.declaration_called_by(callee)?;
        self.fn_analysis.fn_residencies.get(declared).copied()
    }

    /// The out-parameter flags of the function `callee` names.
    pub fn callee_out_params(&self, callee: &Expression) -> Option<&Vec<bool>> {
        let declared = self.declaration_called_by(callee)?;
        self.fn_analysis.function_out_params.get(declared)
    }

    /// Whether a call of `method` on a receiver of type `receiver_ty` takes
    /// the receiver's place and restores it
    /// ([`body_writes::ReceiverWrites::replaces_receiver`]). Only an enum's
    /// method restores its receiver, and an enum neither extends nor is
    /// extended, so the receiver's [`method_owner`](Self::method_owner) names
    /// the one body every call reaches.
    pub fn restores_receiver(&self, receiver_ty: &Type, method: &str) -> bool {
        self.method_owner(receiver_ty)
            .is_some_and(|owner| self.receiver_writes.replaces_receiver(&owner, method))
    }

    /// The name of the declaration whose methods a receiver of type
    /// `receiver_ty` calls: its class, struct or enum, the enum marked
    /// `@optional` for an optional, the built-in class of a string, a tuple
    /// or a collection. `None` for a type that declares no methods.
    pub fn method_owner(&self, receiver_ty: &Type) -> Option<String> {
        match &receiver_ty.kind {
            TypeKind::Option(_) => self.optional_enum().map(|optional| optional.name.clone()),
            TypeKind::String => Some(types::STRING_TYPE_NAME.to_string()),
            TypeKind::Tuple(_) => Some(types::TUPLE_TYPE_NAME.to_string()),
            TypeKind::Custom(name, _) => Some(name.clone()),
            kind => kind.as_builtin_collection().map(|b| b.name().to_string()),
        }
    }

    /// Whether `info`, the declaration `written` resolved to, is `@diverges`.
    fn is_declared_diverging(&self, written: &str, info: &SymbolInfo) -> bool {
        let diverging = &self.fn_analysis.diverging_functions;
        !diverging.is_empty()
            && DeclaredFunction::resolved(written, info)
                .is_some_and(|declared| diverging.contains(&declared))
    }

    /// Records the function `declared` as one that never returns, when its
    /// `attributes` say so.
    pub(crate) fn note_diverging_declaration(
        &mut self,
        declared: DeclaredFunction,
        attributes: &[Attribute],
    ) {
        if attributes::has_attribute(attributes, DIVERGES_ATTRIBUTE) {
            self.fn_analysis.diverging_functions.insert(declared);
        }
    }

    /// Records the function `declared` as one that exchanges the values of
    /// its two `out` parameters, when its `attributes` say so.
    pub(crate) fn note_exchanging_declaration(
        &mut self,
        declared: DeclaredFunction,
        attributes: &[Attribute],
    ) {
        if attributes::has_attribute(attributes, EXCHANGES_ATTRIBUTE) {
            self.fn_analysis.exchanging_functions.insert(declared);
        }
    }

    /// The one answer to whether a call through `callee` can come back: its
    /// declaration says, and a name that shadows it is a different declaration.
    pub(crate) fn callee_never_returns(&self, callee: &Expression) -> bool {
        let named = if let ExpressionKind::Member(_, member) = &callee.node {
            member.id
        } else {
            callee.id
        };
        self.fn_analysis.diverging_callees.contains(&named)
    }

    /// The function a top-level declaration named `name` in the module being
    /// checked is.
    pub(crate) fn declared_here(&self, name: &str) -> DeclaredFunction {
        self.declared_in_module(name, None)
    }

    /// The function a declaration named `name` in the module being checked
    /// is: the top-level one, or the one the statement `nested` of a body
    /// declares.
    pub(crate) fn declared_in_module(&self, name: &str, nested: Option<usize>) -> DeclaredFunction {
        DeclaredFunction {
            module: ModuleId::checked_as(&self.modules.current_module),
            name: name.to_string(),
            nested,
        }
    }

    /// Returns the type-checking warnings.
    pub fn warnings(&self) -> &[crate::error::diagnostic::Diagnostic] {
        &self.diagnostics.warnings
    }

    /// Records a warning raised outside the checking passes.
    ///
    /// The pipeline uses this for a warning about the program as a whole that
    /// only `run` and `build` should raise, so it travels with the rest rather
    /// than through a channel of its own.
    pub fn record_warning(&mut self, warning: crate::error::diagnostic::Diagnostic) {
        self.diagnostics.push_warning(warning);
    }

    /// Walk the inheritance chain to find a static method, avoiding ClassDefinition clones.
    ///
    /// Returns `Some((defining_class_name, method_info))` if found, `None` otherwise.
    /// Only clones the single `MethodInfo` found, never the entire class chain.
    /// For most use cases, use the default resolver; for visibility-checked access, pass a custom resolver.
    pub(crate) fn find_static_method_in_chain(
        &self,
        class_name: &str,
        method_name: &str,
    ) -> Option<(String, MethodInfo)> {
        self.find_static_method_in_chain_with_resolver(class_name, method_name, &|name| {
            self.type_table.global_type_definitions.get(name).cloned()
        })
    }

    /// Walk the inheritance chain to find a static method using a custom type resolver.
    ///
    /// The `resolver` function is called with each class name in the chain to resolve
    /// its TypeDefinition. This allows both direct lookups and visibility-checked lookups.
    /// Only clones the single `MethodInfo` found, never the entire class chain.
    pub(crate) fn find_static_method_in_chain_with_resolver<F>(
        &self,
        class_name: &str,
        method_name: &str,
        resolver: &F,
    ) -> Option<(String, MethodInfo)>
    where
        F: Fn(&str) -> Option<TypeDefinition>,
    {
        let mut current_class_name = class_name.to_string();

        loop {
            if let Some(TypeDefinition::Class(class_def)) = resolver(&current_class_name) {
                if let Some(method_info) = class_def.methods.get(method_name) {
                    return Some((current_class_name, method_info.clone()));
                }

                // Move to base class if it exists
                if let Some(base_name) = &class_def.base_class {
                    current_class_name = base_name.clone();
                } else {
                    return None;
                }
            } else {
                return None;
            }
        }
    }

    /// Main entry point for type checking a program.
    pub fn check(&mut self, program: &mut Program) -> Result<(), Vec<TypeError>> {
        self.desugar_type_set_parameters(program);
        let mut context = Context::new();
        self.load_prelude(&mut context);

        self.record_declaring_modules(ModuleId::Program, program);
        self.record_program_declarations(program);
        self.run_pass_collect_type_shells(program);
        self.load_shadowable_prelude(&mut context);
        self.load_regex_prelude_for(&program.body, &mut context);
        self.run_pass_collect_type_aliases(program, &mut context);
        self.run_pass_collect_declarations(program, &mut context);
        self.check_top_level_shape(program);
        self.collect_script_bindings(program);
        self.run_pass_check_bodies(program, &mut context);
        self.attach_binding_renames();
        self.write_constant_patterns(program);
        let program = &*program;
        self.judge_kernel_code(program);
        self.report_script_bindings_read_by_functions();
        self.settle_iteration_plans();
        self.report_deferred_int_literal_ranges();
        self.report_deferred_gpu_int_literal_ranges();
        self.report_float_literal_ranges();
        self.report_constant_overflows();
        self.answer_pinning_sites(&context);
        self.report_module_bindings_holding_resources();
        let binds_out = |callee: &Expression, arguments: &[Expression], index: usize| {
            body_writes::binds_out_parameter(self, callee, arguments, index)
        };
        let bodies = body_writes::MethodBodies::of(
            top_level_statements(program).chain(&self.imported_statements),
            |name| self.type_identity_named_by(name).map(str::to_string),
            &body_writes::Callees {
                runtime: &self.runtime_effects,
                binds_out: &binds_out,
            },
            (&self.loops, &self.receiver_slots),
        );
        self.receiver_writes = body_writes::ReceiverWrites::of_bodies(&bodies);
        let value_writers = bodies.settle_value_writers(self);
        let stated_writes = bodies.settle_stated_writes(self);
        self.receiver_writes.add_value_writers(value_writers);
        self.receiver_writes.add_stated_writes(stated_writes);
        self.report_unrestorable_replacements();
        self.infer_lending(program);
        self.run_pass_escape_summaries(program, &mut context);
        self.record_class_equalities();
        self.run_pass_kept_parameters(program, &context);
        self.run_pass_use_after_move(program, &context);
        self.refuse_resources_live_across_exits(program, &context);
        self.check_hygiene(program);
        let writes = body_writes::analyse(
            top_level_statements(program).chain(&self.imported_statements),
            self,
            &context,
        );
        self.parameter_writes = writes.parameters;
        self.held_operands = writes.held;
        self.loops.writes = writes.loops;
        self.report_lost_capture_writes(writes.lost_captures);
        self.report_constant_writes(writes.constants);
        self.report_loop_refusals(writes.loop_refusals);
        self.report_lent_receiver_holders(writes.lent_holders);
        self.report_lent_writes(writes.lent_writes);
        self.global_scope = Some(compiled_instances::GlobalScope(context));

        if self.diagnostics.is_empty() {
            self.collect_gpu_buffer_initializers(program);
            Ok(())
        } else {
            Err(self.diagnostics.clone_errors())
        }
    }

    fn run_pass_collect_type_shells(&mut self, program: &Program) {
        self.collect_type_shells(top_level_statements(program));
    }

    fn run_pass_collect_type_aliases(&mut self, program: &Program, context: &mut Context) {
        for statement in &program.body {
            self.collect_type_aliases_in(statement, context);
        }
    }

    /// Registers the aliases a top-level statement, or a block of them,
    /// declares whose targets already resolve.
    pub(crate) fn collect_type_aliases_in(&mut self, statement: &Statement, context: &mut Context) {
        let statements = if let StatementKind::Block(stmts) = &statement.node {
            stmts.as_slice()
        } else {
            std::slice::from_ref(statement)
        };
        for stmt in statements {
            if let StatementKind::Type(exprs, _) = &stmt.node {
                self.collect_type_aliases(exprs, context);
            }
        }
    }

    fn run_pass_collect_declarations(&mut self, program: &Program, context: &mut Context) {
        for statement in &program.body {
            if let StatementKind::Block(stmts) = &statement.node {
                for stmt in stmts {
                    self.collect_declaration(stmt, context);
                }
            } else {
                self.collect_declaration(statement, context);
            }
        }
    }

    /// Judges kernel code by the bodies of the functions it calls, once
    /// every body is checked: a function a kernel calls may be declared
    /// after the function holding the kernel, in the program or in the
    /// module declaring both. Each function device code calls is validated
    /// as device code, each kernel's accesses are walked into the functions
    /// it hands a buffer to, each frame pass is judged by the writes those
    /// functions make, each frame by the buffers it reads from the last one, and each launch of a `gpu fn` is proven apart.
    fn judge_kernel_code(&mut self, program: &Program) {
        self.validate_device_callees(program);
        self.make_pending_walks();
        self.judge_pending_frame_writes();
        self.judge_pending_frame_pairs();
        self.refuse_racing_launches();
    }

    fn run_pass_check_bodies(&mut self, program: &Program, context: &mut Context) {
        let defined = self.define_types(top_level_statements(program), context);
        self.check_iterator_bodies(top_level_statements(program), &defined, context);
        for statement in top_level_statements(program) {
            self.check_statement_after_definitions(statement, &defined, context);
        }
        self.check_class_fields_are_set(top_level_statements(program), &defined);
        // A call opened outside any statement — an initializer the hoisting
        // pass checked and the body pass never reached again — is refused
        // here rather than lowered at no instantiation.
        self.refuse_open_generic_calls_since(0);
    }

    /// Works out which methods hand back a place of their receiver
    /// ([`returned_places`]), which take a value out of it
    /// ([`emptying_methods`]), and which function-typed parameters each
    /// method lends its arguments through ([`lent_functions`]), over the
    /// program's declarations and every module's.
    fn infer_lending(&mut self, program: &Program) {
        let statements = || top_level_statements(program).chain(&self.imported_statements);
        let (returned, emptying) = Default::default();
        let replacing =
            place_reads::replacing_calls(self.module_bodies(program), &self.runtime_effects);
        let facts = lent_functions::LendingFacts {
            place: place_reads::PlaceFacts {
                types: &self.type_table.types,
                type_definitions: &self.type_table.global_type_definitions,
                emptying: &emptying,
                returned: &returned,
                effects: &self.runtime_effects,
            },
            effects: &self.runtime_effects,
            names: self.declared_names(),
            replacing: &replacing,
            optional: self.optional_enum().map(|optional| optional.name.as_str()),
            reads: &self.read_bindings,
            flow: self,
        };
        let (returned, emptying, lending) =
            lent_functions::LendingMethods::infer(statements(), &facts);
        self.returned_places = returned;
        self.emptying_methods = emptying;
        self.lending_methods = lending;
        self.lent_results = lent_results::LentResults::of(
            statements(),
            (&self.declared_names(), &self.runtime_effects),
        );
    }

    fn run_pass_escape_summaries(&mut self, program: &Program, context: &mut Context) {
        if !self.diagnostics.is_empty() {
            return;
        }
        (context.escape_summaries, context.held_functions) =
            escape_analysis::compute_escape_summaries(
                &program.body,
                &self.imported_statements,
                &self.program_facts(),
                escape_analysis::runtime_escape_summaries(&self.runtime_effects),
            );
    }

    /// The facts the escape summaries are computed against, and the
    /// consumption check reads.
    fn program_facts(&self) -> escape_analysis::ProgramFacts<'_> {
        escape_analysis::ProgramFacts {
            types: &self.type_table.types,
            type_defs: &self.type_table.global_type_definitions,
            resources: self.resource_types(),
            callees: &self.fn_analysis.declared_callees,
            modules: &self.fn_analysis.declaring_modules,
            names: self.declared_names(),
            returned: &self.returned_places,
            emptying: &self.emptying_methods,
            lending: &self.lending_methods,
            iteration_plans: &self.iteration_plans,
            call_mappings: &self.call_generic_mappings,
            reads: &self.read_bindings,
        }
    }

    /// Records which arguments and reads consume a resource, over the
    /// program's bodies and every imported module's, and refuses each use
    /// after one.
    ///
    /// An imported module is checked as the program is, its statements
    /// together: a callee keeping a resource owns it wherever it is
    /// declared, and lowering hands an owned value on by `move` only where
    /// its consumption is recorded. A refusal in a module is rendered
    /// against the module's file; its warnings are not reported, as no
    /// hygiene note is on an imported file.
    ///
    /// The standard library is checked as any module is: a use after an
    /// open site (a value of the class's `T`, a default's `Self`) is refused
    /// at the copies the program reaches ([`open_consumption`]). Each copy a
    /// body makes of an element through a `runtime` entry point declared
    /// `@clones` or `@copies` is judged at those copies too
    /// ([`copy_judgement`]), refused where the program reaches it at a
    /// resource with no `clone`.
    fn run_pass_use_after_move(&mut self, program: &Program, context: &Context) {
        if !self.diagnostics.is_empty() {
            return;
        }
        let repairs = self.place_repairs(program);
        let (mut findings, mut copies) = (self.use_after_move_checker(context))
            .with_place_repairs(&repairs)
            .check_program(program);
        let summaries = &context.escape_summaries;
        let known = self.known_copies(summaries);
        let warnings_at_copies: Vec<_> = (std::mem::take(&mut findings.open_warnings).into_iter())
            .filter(|open| open_consumption::holds_at_a_known_copy(&open.body, &open.ty, &known))
            .map(|open| open.warning)
            .collect();
        self.diagnostics
            .extend_warnings(std::mem::take(&mut findings.warnings));
        self.diagnostics.extend_warnings(warnings_at_copies);
        self.record_consumption(findings, None, summaries);
        let imported: Vec<_> = (self.modules.imported_bodies.iter())
            .map(|(file, statements)| {
                let statements = self.imported_statements.get(statements.clone());
                let (findings, mut file_copies) = (self.use_after_move_checker(context))
                    .with_place_repairs(&repairs)
                    .check_statements(statements.unwrap_or_default());
                for copy in &mut file_copies {
                    copy.file = Some(file.path.clone());
                }
                let is_refused = !findings.errors.is_empty() || !findings.open_refusals.is_empty();
                let source = is_refused.then(|| (file.path.clone(), file.text.clone()));
                (findings, file_copies, source)
            })
            .collect();
        for (findings, mut file_copies, source) in imported {
            copies.append(&mut file_copies);
            self.record_consumption(findings, source, summaries);
        }
        let source_of = |path: &str| {
            (self.modules.imported_bodies.iter())
                .find(|(file, _)| file.path == path)
                .map(|(file, _)| file.text.as_str())
        };
        let known = self.known_copies(summaries);
        let refusals = copy_judgement::refusals_at_known_copies(&copies, &known, source_of);
        self.diagnostics.extend_errors(refusals);
    }

    /// Infers which calls may end the process ([`ending_calls`]), over the
    /// program's bodies and every imported module's, and refuses each value
    /// whose release may run a hook live across one, and each method the
    /// runtime calls back that may end the process ([`live_across_exit`]).
    fn refuse_resources_live_across_exits(&mut self, program: &Program, context: &Context) {
        if !self.diagnostics.is_empty() {
            return;
        }
        let facts = self.program_facts();
        let mut bodies = Vec::new();
        ending_calls::collect_bodies(
            top_level_statements(program).chain(&self.imported_statements),
            &facts,
            &mut bodies,
        );
        let resolver = call_targets::CallResolver {
            types: &self.type_table.types,
            type_defs: &self.type_table.global_type_definitions,
            callees: &self.fn_analysis.declared_callees,
            bodies: call_targets::KnownBodies::Summarized(&context.escape_summaries),
        };
        let stores = ending_calls::field_stores(
            &bodies,
            resolver,
            (&self.out_arguments, &self.read_bindings),
        );
        let writers = ending_calls::writer_payloads(&bodies, resolver);
        let call_facts = ending_calls::CallFacts {
            resolver,
            runtime: &self.runtime_effects,
            plans: &self.iteration_plans,
            stores: &stores,
            held: &context.held_functions,
            reads: &self.read_bindings,
            mappings: &self.call_generic_mappings,
            writers: &writers,
        };
        let calls = ending_calls::EndingCalls::infer(&bodies, call_facts);
        let copies = self.known_copies(&context.escape_summaries);
        let exit_facts = live_across_exit::ExitFacts {
            calls: &calls,
            call_facts,
            consumed: &self.consumed_arguments,
            types: &self.type_table.types,
            type_definitions: &self.type_table.global_type_definitions,
            resources: self.resource_types(),
            kept: &self.kept_parameters,
            flow: &*self,
            copies: &copies,
        };
        let mut refusals = Vec::new();
        let mut open_refusals = Vec::new();
        for body in &bodies {
            let found = live_across_exit::refusals_in(body, &exit_facts);
            let callback =
                live_across_exit::callback_refusal(body, &exit_facts, &self.thunk_bodies);
            let source = self.declaration_source(body.declaration);
            let open = found.open.into_iter().map(|mut refusal| {
                refusal.error.source_override.clone_from(&source);
                refusal
            });
            open_refusals.extend(open);
            refusals.extend(found.closed.into_iter().chain(callback).map(|mut error| {
                error.source_override.clone_from(&source);
                error
            }));
        }
        refusals.extend(open_consumption::resource_refusals_at_copies(
            open_refusals,
            &copies,
        ));
        self.diagnostics.extend_errors(refusals);
    }

    /// The copies of the program's bodies compiled once per copy that the
    /// type checker knows ([`open_consumption::copy_types`]).
    fn known_copies<'s>(
        &'s self,
        summaries: &'s HashMap<FunctionId, EscapeSummary>,
    ) -> open_consumption::Copies<'s> {
        open_consumption::Copies {
            type_definitions: &self.type_table.global_type_definitions,
            resources: self.resource_types(),
            reached: self.reached_program().copies(),
            summaries,
        }
    }

    /// The spellings a refusal of handing a value out of a place names its
    /// repair in, found among the declarations of `program` and of every
    /// module it loads ([`place_reads::PlaceRepairs::declared`]).
    fn place_repairs(&self, program: &Program) -> place_reads::PlaceRepairs {
        place_reads::PlaceRepairs::declared(
            self.module_bodies(program),
            (
                self.optional_enum(),
                &self.type_table.global_type_definitions,
                &self.emptying_methods,
            ),
            (&self.runtime_effects, &self.fn_analysis.declaring_modules),
        )
    }

    /// The top-level statements of `program` and of every module it loads,
    /// one slice per module.
    fn module_bodies<'s>(&'s self, program: &'s Program) -> impl Iterator<Item = &'s [Statement]> {
        let imported = (self.modules.imported_bodies.iter())
            .filter_map(|(_, statements)| self.imported_statements.get(statements.clone()));
        std::iter::once(program.body.as_slice()).chain(imported)
    }

    /// The consumption check over the checked program's facts.
    fn use_after_move_checker<'a>(
        &'a self,
        context: &'a Context,
    ) -> use_after_move::UseAfterMoveChecker<'a> {
        use_after_move::UseAfterMoveChecker::new(
            self,
            (
                &self.type_table.types,
                &self.type_table.global_type_definitions,
            ),
            &context.escape_summaries,
            (
                &self.fn_analysis.declared_callees,
                &self.fn_analysis.declaring_modules,
            ),
            use_after_move::VtableCalls {
                dispatch: &self.dispatch_table,
                conventions: &self.slot_conventions,
                restored: &self.receiver_writes,
            },
            (self.resource_types(), &self.runtime_effects),
            (
                self.program_facts(),
                use_after_move::CaptureScopes {
                    reads: &self.binding_scopes,
                    closures: &self.closure_scopes,
                },
                &self.fn_analysis.constant_indexes,
            ),
        )
        .with_iteration_plans(&self.iteration_plans)
        .with_out_arguments(&self.out_arguments)
        .with_held_functions(&context.held_functions)
    }

    /// Keeps what the consumption check found in one file, or one
    /// declaration of an imported file: its consumed arguments, and its
    /// refusals, each rendered against `source` when the file is imported.
    /// Its warnings are the caller's to report.
    fn record_consumption(
        &mut self,
        findings: use_after_move::UseAfterMoveFindings,
        source: Option<(String, String)>,
        summaries: &HashMap<FunctionId, EscapeSummary>,
    ) {
        let use_after_move::UseAfterMoveFindings {
            mut errors,
            consumed_arguments,
            mut open_refusals,
            warnings: _,
            open_warnings: _,
        } = findings;
        let refused =
            (errors.iter_mut()).chain(open_refusals.iter_mut().map(|open| &mut open.error));
        for error in refused.filter(|error| error.source_override.is_none()) {
            error.source_override.clone_from(&source);
        }
        self.diagnostics.extend_errors(errors);
        self.consumed_arguments.extend(consumed_arguments);
        let refusals =
            open_consumption::refusals_at_copies(open_refusals, &self.known_copies(summaries));
        self.diagnostics.extend_errors(refusals);
    }

    /// Decides which resource parameters each top-level function and method
    /// owns ([`kept_parameters`]), the program's and every imported
    /// module's, from the converged escape summaries, then which slot each
    /// call through a vtable reads ([`vtable_selectors::DispatchTable`]) and
    /// which positions each slot owns ([`slot_conventions`]), which the
    /// consumption check reads.
    ///
    /// Where a function is declared does not change what it owns: the
    /// consumption check walks imported bodies as it walks the program's,
    /// so an owned parameter of either is handed on by `move`. A program
    /// already refused decides nothing:
    /// its escape summaries and types may be incomplete, and no MIR is
    /// lowered from it.
    fn run_pass_kept_parameters(&mut self, program: &Program, context: &Context) {
        if !self.diagnostics.is_empty() {
            return;
        }
        self.thunk_bodies =
            thunk_methods::ThunkBodies::of(&self.type_table.global_type_definitions);
        let repairs = self.place_repairs(program);
        let type_definitions = &self.type_table.global_type_definitions;
        let facts = kept_parameters::KeepFacts {
            restored: &self.receiver_writes,
            type_definitions,
            resources: self.resource_types(),
            escape_summaries: &context.escape_summaries,
            modules: &self.fn_analysis.declaring_modules,
            names: self.declared_names(),
            repairs: &repairs,
            reached: self.reached_program().copies(),
        };
        let decision = kept_parameters::decide_kept_parameters(
            top_level_statements(program).chain(&self.imported_statements),
            (&facts, &self.thunk_bodies),
        );
        self.kept_parameters = decision.kept;
        let refusals = (decision.refusals.into_iter())
            .map(|(declaration, mut error)| {
                error.source_override = self.declaration_source(declaration);
                error
            })
            .collect();
        self.diagnostics.extend_errors(refusals);
        let open_refusals = (decision.open_refusals.into_iter())
            .map(|(declaration, mut refusal)| {
                refusal.error.source_override = self.declaration_source(declaration);
                refusal
            })
            .collect();
        let copies = open_consumption::Copies {
            type_definitions,
            resources: self.resource_types(),
            reached: self.reached_program().copies(),
            summaries: &context.escape_summaries,
        };
        let refusals = open_consumption::refusals_at_copies(open_refusals, &copies);
        self.diagnostics.extend_errors(refusals);
        self.dispatch_table = vtable_selectors::DispatchTable::of(type_definitions);
        self.slot_conventions = slot_conventions::decide_slot_conventions(
            type_definitions,
            &self.dispatch_table,
            &self.kept_parameters,
            self.resource_types(),
        );
    }

    /// Registers every class, trait, struct and enum among `statements` as
    /// an empty shell, then resolves the bounds of each shell's type
    /// parameters. Runs before `collect_declaration` so that signatures can
    /// resolve forward references to types declared later in the same module
    /// (or in a module that recursively imports us back); a bound is read
    /// only once every shell is registered, so it may name a later type too.
    pub(crate) fn collect_type_shells<'a>(
        &mut self,
        statements: impl Iterator<Item = &'a Statement>,
    ) {
        let shells: Vec<(String, &[Expression])> = statements
            .filter_map(|statement| self.collect_type_shell(statement))
            .collect();
        for (name, generics) in shells {
            self.resolve_shell_bounds(&name, generics);
        }
    }

    /// Registers the type `statement` declares as a shell whose type
    /// parameters carry no bounds yet, and returns the registered name with
    /// the written parameter list when the shell declares parameters.
    fn collect_type_shell<'a>(
        &mut self,
        statement: &'a Statement,
    ) -> Option<(String, &'a [Expression])> {
        match &statement.node {
            StatementKind::Class(class_data) => self
                .shell_class(class_data)
                .zip(class_data.generics.as_deref()),
            StatementKind::Trait(name_expr, generics_expr, _, _, visibility, _) => self
                .shell_trait(name_expr, generics_expr.as_deref(), visibility)
                .zip(generics_expr.as_deref()),
            StatementKind::Struct(name_expr, generics_expr, _, _, visibility, _) => self
                .shell_struct(name_expr, generics_expr.as_deref(), visibility)
                .zip(generics_expr.as_deref()),
            StatementKind::Enum(name_expr, generics_expr, _, _, visibility, _) => self
                .shell_enum(name_expr, generics_expr.as_deref(), visibility)
                .zip(generics_expr.as_deref()),
            _ => None,
        }
    }

    /// Gives the shell registered as `name` the type parameters `generics`
    /// declares, each bound resolved.
    fn resolve_shell_bounds(&mut self, name: &str, generics: &[Expression]) {
        let mut context = Context::new();
        let resolved = Some(self.extract_generic_definitions(generics, &mut context));
        match self.type_table.global_type_definitions.get_mut(name) {
            Some(TypeDefinition::Class(definition)) => definition.generics = resolved,
            Some(TypeDefinition::Trait(definition)) => definition.generics = resolved,
            Some(TypeDefinition::Struct(definition)) => definition.generics = resolved,
            Some(TypeDefinition::Enum(definition)) => definition.generics = resolved,
            Some(TypeDefinition::Generic(_) | TypeDefinition::Alias(_)) | None => {}
        }
        self.invalidate_shared_type_definitions();
    }

    fn shell_class(&mut self, class_data: &crate::ast::statement::ClassData) -> Option<String> {
        let name = self.register_declared_identity(&class_data.name, &class_data.visibility)?;
        if self.type_table.global_type_definitions.contains_key(&name) {
            return None;
        }
        let generics = class_data.generics.as_deref().map(unbounded_parameters);
        let base_class_name: Option<String> = class_data
            .base_class
            .as_ref()
            .and_then(|b| self.extract_type_identity(b).ok().map(String::from));
        let trait_names: Vec<String> = class_data
            .traits
            .iter()
            .filter_map(|t| self.extract_type_identity(t).ok().map(String::from))
            .collect();
        self.register_type_definition(
            name.clone(),
            TypeDefinition::Class(context::ClassDefinition {
                name: name.clone(),
                generics,
                base_class: base_class_name,
                base_class_args: None,
                traits: trait_names,
                trait_args: HashMap::new(),
                fields: Vec::new(),
                methods: BTreeMap::new(),
                module: self.modules.current_module.clone(),
                is_abstract: class_data.is_abstract,
                runtime_settled_methods: std::collections::BTreeSet::new(),
                has_equality: false,
            }),
        );
        self.modules.pre_registered_types.insert(name.clone());
        Some(name)
    }

    fn shell_trait(
        &mut self,
        name_expr: &Expression,
        generics_expr: Option<&[Expression]>,
        visibility: &MemberVisibility,
    ) -> Option<String> {
        let name_str = self.register_declared_identity(name_expr, visibility)?;
        if self
            .type_table
            .global_type_definitions
            .contains_key(&name_str)
        {
            return None;
        }
        let generics = generics_expr.map(unbounded_parameters);
        self.register_type_definition(
            name_str.clone(),
            TypeDefinition::Trait(context::TraitDefinition {
                name: name_str.clone(),
                generics,
                parent_traits: vec![],
                parent_trait_args: BTreeMap::new(),
                methods: BTreeMap::new(),
                module: self.modules.current_module.clone(),
                is_copy_trait: false,
                generated_defaults: BTreeSet::new(),
            }),
        );
        self.modules.pre_registered_types.insert(name_str.clone());
        Some(name_str)
    }

    fn shell_struct(
        &mut self,
        name_expr: &Expression,
        generics_expr: Option<&[Expression]>,
        visibility: &MemberVisibility,
    ) -> Option<String> {
        let name = self.register_declared_identity(name_expr, visibility)?;
        if self.type_table.global_type_definitions.contains_key(&name) {
            return None;
        }
        let generics = generics_expr.map(unbounded_parameters);
        self.register_type_definition(
            name.clone(),
            TypeDefinition::Struct(context::StructDefinition {
                fields: vec![],
                generics,
                module: self.modules.current_module.clone(),
            }),
        );
        self.modules.pre_registered_types.insert(name.clone());
        Some(name)
    }

    fn shell_enum(
        &mut self,
        name_expr: &Expression,
        generics_expr: Option<&[Expression]>,
        visibility: &MemberVisibility,
    ) -> Option<String> {
        let name = self.register_declared_identity(name_expr, visibility)?;
        if self.type_table.global_type_definitions.contains_key(&name) {
            return None;
        }
        let generics = generics_expr.map(unbounded_parameters);
        self.register_type_definition(
            name.clone(),
            TypeDefinition::Enum(context::EnumDefinition {
                variants: BTreeMap::new(),
                declared_order: Vec::new(),
                generics,
                methods: BTreeMap::new(),
                module: self.modules.current_module.clone(),
                must_use: false,
                non_exhaustive: false,
            }),
        );
        self.modules.pre_registered_types.insert(name.clone());
        Some(name)
    }

    /// Preliminary pass to register declarations without checking their bodies.
    fn collect_declaration(&mut self, statement: &Statement, context: &mut Context) {
        match &statement.node {
            StatementKind::FunctionDeclaration(decl) => {
                self.collect_function_decl(decl, context);
            }
            StatementKind::IntrinsicFunctionDeclaration(
                name,
                generics,
                params,
                return_type,
                visibility,
            ) => {
                self.collect_intrinsic_decl(
                    name,
                    generics,
                    params,
                    return_type,
                    visibility,
                    context,
                );
            }
            StatementKind::Class(class_data) => self.collect_class_decl(class_data, context),
            StatementKind::Struct(..) | StatementKind::Enum(..) | StatementKind::Trait(..) => {
                self.collect_type_shells(std::iter::once(statement));
            }
            StatementKind::Use(path_expr, alias) => {
                self.check_use(path_expr, alias, context);
            }
            StatementKind::Variable(decls, visibility) => {
                self.collect_variable_decl(decls, visibility, context, statement.span);
            }
            StatementKind::Type(exprs, _) => self.collect_type_aliases(exprs, context),
            _ => {}
        }
    }

    /// Hoists top-level `const`/`let`/`var` bindings so a function body checked
    /// earlier in source order can resolve them (e.g. `Array<T, SIZE>()` or a
    /// bare `return G` referencing a const declared further down the module).
    ///
    /// The shadow diagnostics run here, in source order, against any pre-existing
    /// binding (prelude, imports, or an earlier top-level declaration). The first
    /// occurrence of each name is then registered with diagnostics suppressed —
    /// its initializer is fully re-checked in the body pass, which owns the real
    /// error reporting. A repeated name is left registered under its first
    /// declaration; the body pass skips its shadow check via [`hoisted_top_level`].
    fn collect_variable_decl(
        &mut self,
        decls: &[crate::ast::statement::VariableDeclaration],
        visibility: &MemberVisibility,
        context: &mut Context,
        span: Span,
    ) {
        for decl in decls {
            let is_mutable = matches!(
                decl.declaration_type,
                crate::ast::statement::VariableDeclarationType::Mutable
                    | crate::ast::statement::VariableDeclarationType::Unmarked
            );
            let is_constant = matches!(
                decl.declaration_type,
                crate::ast::statement::VariableDeclarationType::Constant
            );
            let first_occurrence = self.hoisted_top_level.insert(decl.name.clone());
            self.check_declared_name(decl, (is_mutable, is_constant), context, span);
            if !first_occurrence {
                continue;
            }
            let prev = self.suppress_diagnostics;
            self.suppress_diagnostics = true;
            self.register_variable_decl(decl, visibility, context, span, None);
            self.suppress_diagnostics = prev;
        }
    }

    fn collect_function_decl(
        &mut self,
        decl: &crate::ast::statement::FunctionDeclarationData,
        context: &mut Context,
    ) {
        let func_type = make_type(TypeKind::Function(Box::new(FunctionTypeData {
            generics: decl.generics.clone(),
            params: decl.params.to_vec(),
            return_type: decl.return_type.clone(),
        })));

        let declared = SymbolInfo::new_function(
            func_type,
            decl.properties.visibility.clone(),
            self.modules.current_module.clone(),
            FunctionSite::TopLevel,
        );

        if context.scopes.len() == 1 {
            self.type_table
                .global_scope
                .insert(decl.name.clone(), declared.clone());
        }

        self.note_diverging_declaration(self.declared_here(&decl.name), &decl.attributes);
        self.note_exchanging_declaration(self.declared_here(&decl.name), &decl.attributes);
        self.note_must_use_declaration(self.declared_here(&decl.name), &decl.attributes);
        context.define(decl.name.clone(), declared);
    }

    fn collect_intrinsic_decl(
        &mut self,
        name: &str,
        generics: &Option<Vec<Expression>>,
        params: &[crate::ast::Parameter],
        return_type: &Option<Box<Expression>>,
        visibility: &MemberVisibility,
        context: &mut Context,
    ) {
        let func_type = make_type(TypeKind::Function(Box::new(FunctionTypeData {
            generics: generics.clone(),
            params: params.to_vec(),
            return_type: return_type.clone(),
        })));

        if context.scopes.len() == 1 {
            self.type_table.global_scope.insert(
                name.to_string(),
                SymbolInfo::new_intrinsic(
                    func_type.clone(),
                    visibility.clone(),
                    self.modules.current_module.clone(),
                ),
            );
        }

        context.define(
            name.to_string(),
            SymbolInfo::new_intrinsic(
                func_type,
                visibility.clone(),
                self.modules.current_module.clone(),
            ),
        );
    }

    fn collect_class_decl(
        &mut self,
        class_data: &crate::ast::statement::ClassData,
        context: &mut Context,
    ) {
        let Some(name) = self.register_declared_identity(&class_data.name, &class_data.visibility)
        else {
            return;
        };
        let is_pre_shell = self.modules.pre_registered_types.contains(&name)
            && matches!(
                self.type_table.global_type_definitions.get(&name),
                Some(TypeDefinition::Class(c)) if c.methods.is_empty()
            );
        if self.type_table.global_type_definitions.contains_key(&name) && !is_pre_shell {
            return;
        }
        // This is a provisional declaration, made so a module importing this
        // one back sees the methods before the class is defined. A signature
        // may name a type the declaring module has yet to import, so nothing
        // is reported here: `define_class` resolves every member again, with
        // the module's imports in scope, and reports what still fails.
        let prev = std::mem::replace(&mut self.suppress_diagnostics, true);
        self.collect_provisional_class(name, class_data, context);
        self.suppress_diagnostics = prev;
    }

    fn collect_provisional_class(
        &mut self,
        name: String,
        class_data: &crate::ast::statement::ClassData,
        context: &mut Context,
    ) {
        let generics = class_data
            .generics
            .as_ref()
            .map(|gens| self.extract_generic_definitions(gens, context));
        let base_class_name: Option<String> = class_data
            .base_class
            .as_ref()
            .and_then(|b| self.extract_type_identity(b).ok().map(String::from));
        let trait_names: Vec<String> = class_data
            .traits
            .iter()
            .filter_map(|t| self.extract_type_identity(t).ok().map(String::from))
            .collect();

        self.register_class_shell(&name, &generics, &base_class_name, &trait_names, class_data);

        let (methods, base_direct_args) =
            self.scan_class_body(&name, base_class_name.as_deref(), class_data, context);

        self.register_type_definition(
            name.clone(),
            TypeDefinition::Class(context::ClassDefinition {
                name,
                generics,
                base_class: base_class_name,
                base_class_args: base_direct_args,
                traits: trait_names,
                trait_args: HashMap::new(),
                fields: Vec::new(),
                methods,
                module: self.modules.current_module.clone(),
                is_abstract: class_data.is_abstract,
                runtime_settled_methods: std::collections::BTreeSet::new(),
                has_equality: false,
            }),
        );
    }

    fn register_class_shell(
        &mut self,
        name: &str,
        generics: &Option<Vec<context::GenericDefinition>>,
        base_class_name: &Option<String>,
        trait_names: &[String],
        class_data: &crate::ast::statement::ClassData,
    ) {
        self.register_type_definition(
            name.to_string(),
            TypeDefinition::Class(context::ClassDefinition {
                name: name.to_string(),
                generics: generics.clone(),
                base_class: base_class_name.clone(),
                base_class_args: None,
                traits: trait_names.to_vec(),
                trait_args: HashMap::new(),
                fields: Vec::new(),
                methods: BTreeMap::new(),
                module: self.modules.current_module.clone(),
                is_abstract: class_data.is_abstract,
                runtime_settled_methods: std::collections::BTreeSet::new(),
                has_equality: false,
            }),
        );
        self.modules.pre_registered_types.insert(name.to_string());
    }

    fn scan_class_body(
        &mut self,
        name: &str,
        base_class_name: Option<&str>,
        class_data: &crate::ast::statement::ClassData,
        context: &mut Context,
    ) -> (
        BTreeMap<String, context::MethodInfo>,
        Option<Vec<crate::ast::types::Type>>,
    ) {
        context.enter_scope();
        if let Some(gens) = &class_data.generics {
            self.define_generics(gens, context);
        }
        let class_type = self.type_at_own_parameters(name, class_data.generics.as_deref(), context);
        context.enter_class(
            name.to_string(),
            base_class_name.map(String::from),
            class_type,
        );

        let base_direct_args = class_data.base_class.as_ref().and_then(|be| {
            if let ExpressionKind::TypeDeclaration(_, Some(args), _, _) = &be.node {
                Some(
                    args.iter()
                        .map(|arg| self.resolve_type_expression(arg, context))
                        .collect::<Vec<_>>(),
                )
            } else {
                None
            }
        });

        let methods = self.collect_class_method_signatures(&class_data.body, context);
        context.exit_class();
        context.exit_scope();
        (methods, base_direct_args)
    }

    fn collect_class_method_signatures(
        &mut self,
        body: &[Statement],
        context: &mut Context,
    ) -> BTreeMap<String, context::MethodInfo> {
        let mut methods = BTreeMap::new();
        for stmt in body {
            let StatementKind::FunctionDeclaration(decl) = &stmt.node else {
                continue;
            };
            let (generics, (params, return_ty)) =
                self.with_member_generics(decl.generics.as_deref(), context, |checker, context| {
                    checker.resolve_member_signature(decl, context)
                });
            let is_out_flags: Vec<bool> = decl.explicit_params().iter().map(|p| p.is_out).collect();
            let is_abstract = decl.body.as_ref().is_none_or(|b| {
                matches!(&b.node, StatementKind::Empty)
                    || matches!(&b.node, StatementKind::Block(stmts) if stmts.is_empty())
            });
            methods.insert(
                decl.name.clone(),
                context::MethodInfo {
                    generics,
                    params,
                    is_out_flags,
                    guards: decl.explicit_param_guards(),
                    return_type: return_ty,
                    visibility: decl.properties.visibility.clone(),
                    is_constructor: decl.name == "init",
                    is_abstract,
                    is_static: false,
                    attributes: decl.attributes.clone(),
                },
            );
        }
        methods
    }
}
