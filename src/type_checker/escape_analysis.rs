// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Escape summary data structures for escape-based use-after-move inference
//! on managed types.
//!
//! A function's escape summary answers the question: *which of my managed-type
//! parameters outlive the call?*  A parameter "escapes" if it is returned,
//! stored into a heap field, captured into a returned closure, or passed to
//! another function that escapes it. A parameter bound whole to a local
//! (`let b = t`, `b = t`, or a payload matched out of it) is kept as well:
//! the local is its holder from then on, so a resource bound that way is the
//! function's own, as one it stores is. A call the compiler makes where the
//! program wrote none is a call like a written one: `x + y` passes its
//! operands to the method the operator runs, a `for` loop walking a value
//! through its iterator passes the value to its `iterator()`, and one
//! stepping through a range it writes passes the start to `successor()`,
//! each read through [`super::call_targets`].
//!
//! # Structure
//!
//! [`EscapeSummary`] bundles three axes:
//!
//! - **`direct_escapes`** — parameter indices that unconditionally escape.
//! - **`conditional_escapes`** — parameters that escape *iff* a fn-typed
//!   parameter has a specific callee-parameter in its own escape set (the
//!   higher-order case).
//! - **`return_aliases`** — parameters whose heap is aliased by the return
//!   value.  At a call site, if the return value itself escapes,
//!   these parameters are also treated as escaping.
//!
//! # Key used in [`super::context::Context::escape_summaries`]
//!
//! Functions are keyed by a [`FunctionId`]: a free function by its name
//! (`save`), a method by the type that declares it together with its name
//! (`Cache` and `store`). The two parts of a method key stay apart, so a
//! method `c` of a type `A_b` and a method `b_c` of a type `A` never share a
//! summary.
//!
//! # Runtime entry points
//!
//! A `runtime "core" fn` declaration has no body to analyse; its summary is
//! read off what the declaration states ([`runtime_escape_summaries`]): the
//! elements it stores escape, and nothing else it is handed does.
//!
//! # Generics strategy
//!
//! Escape analysis runs at type-check time, **pre-monomorphization**, and
//! treats every generic parameter as a typed unknown:
//!
//! - **Managed-bounded or unbounded generics** (`T`, `T extends ManagedClass`,
//!   `T implements SomeTrait`) flow through the same managed-type pathway as
//!   concrete heap types — escape summaries are computed once on the generic
//!   form and apply to every monomorphization.
//! - **Resource-bounded generics** (`T extends ResourceClass` where the bound
//!   class itself defines `fn drop`) inherit the strict-consume rule from
//!   the bound; no escape analysis applies.  This bifurcation is implemented
//!   by [`super::utils::ResourceTypes::holds`], which descends into a
//!   generic parameter's constraint when classifying it.
//!
//! No per-monomorphization re-analysis is required.  Monomorphization
//! specialises *types*, not the call graph; escape rules are structural, so a
//! parameter that escapes for the generic form escapes for every
//! monomorphization, and a parameter that does not escape for the generic
//! form does not escape for any monomorphization.
//!
//! One call breaks that: a method called on a value of one of the body's
//! type parameters (`item.stash(x)` with `item T`, `T implements Stash`)
//! runs the method of whichever type a copy binds `T` to, so no one body
//! answers what it keeps. The walk records each parameter such a call is
//! handed, with the method and the operand position
//! ([`ParameterMethodHandOff`]), and a reader that needs the answer at one
//! copy reads it from the method the bound type runs.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;
use std::rc::Rc;

use crate::ast::captures::{
    collect_free_identifiers, collect_lambda_capture_reads, collect_lambda_captures,
};
use crate::ast::expression::{
    bind_arguments_to_parameters, Expression, ExpressionKind, LambdaData, LeftHandSideExpression,
};
use crate::ast::operator::{AssignmentOp, BinaryOp};
use crate::ast::pattern::Pattern;
use crate::ast::place_path::place_operands;
use crate::ast::statement::{Statement, StatementKind, RECEIVER_PARAM_NAME};
use crate::ast::types::{BuiltinCollectionKind, Type, TypeKind, SUCCESSOR_METHOD_NAME};
use crate::ast::Parameter;
use crate::error::syntax::Span;
use crate::runtime_effects::RuntimeEffects;

use super::call_targets::{
    callee_name, captured_bindings, constructor_init, method_call_target, names_body_binding,
    stepped_range_start, written_callee, CallResolver, CallTarget, KnownBodies, MethodTargets,
    ValueTarget, UNNAMED_FUNCTION,
};
use super::context::{ReadBinding, TypeDefinition};
use super::function_analysis::{DeclaredFunction, ModuleId};
use super::hand_off_keeps::{self, call_bindings, hand_off_at, init_summary_at_call, HandOffAt};
use super::iteration_plan::IterationPlans;
use super::lent_functions::LendingMethods;
use super::returned_places::ReturnedPlaces;
use super::statements::returns::collect_tail_statements;
use super::type_identities::DeclaredNames;
use super::utils::{Instantiations, ResourceTypes};
use super::value_class::holds_no_reference;
use super::TypeChecker;

/// Zero-based index of a parameter in a function's parameter list.
pub type ParamIndex = usize;

/// The locals a body has bound so far, each with the parameters it may name.
type Locals = HashMap<String, BTreeSet<ParamIndex>>;

/// The body a call through a local holding a function value runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FunctionValue {
    /// A function named as the value, with the identifier naming it, which
    /// lowering builds the value from where a local holding it is passed.
    Named(FunctionId, Rc<Expression>),
    /// A lambda literal, shared by every scope the local is in force in.
    Lambda(Rc<HeldLambda>),
    /// A value the walk cannot resolve to one body: one the function was
    /// handed, read out of a place, returned by a call, or a reassigned
    /// `var`. A call through it may keep every argument.
    Opaque,
    /// A function-typed parameter the body lends the arguments at these
    /// positions through ([`super::lent_functions`]): a call through it
    /// keeps none of them, whatever body the caller passed, as the caller is
    /// refused passing one that keeps; it may keep every other argument.
    Lent(BTreeSet<ParamIndex>),
}

/// The locals a body has bound to a function value, by name.
type FunctionValues = HashMap<String, FunctionValue>;

/// A lambda literal a local holds: the literal, by its expression id, its
/// body, the names of the body creating it that it captures, and its
/// body's escape summary.
#[derive(Debug, Clone)]
pub(crate) struct HeldLambda {
    pub(crate) literal: usize,
    pub(crate) lambda: LambdaData,
    pub(crate) captured: HashSet<String>,
    pub(crate) summary: EscapeSummary,
}

/// Two held lambdas are one when they are one literal.
impl PartialEq for HeldLambda {
    fn eq(&self, other: &Self) -> bool {
        self.literal == other.literal
    }
}

impl Eq for HeldLambda {}

/// What the escape walk found of the function values the locals of the
/// program's bodies hold where they are read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct HeldFunctions {
    /// The function value each read of a local holding one holds there, by
    /// the read's expression id: what a call through the local there runs,
    /// and what a function passed as the local there is.
    reads: HashMap<usize, FunctionValue>,
    /// The lambda literals built lent, by the literal's expression id, each
    /// with the argument positions it is lent ([`FunctionReads::lent_lambdas`]).
    lent_lambdas: HashMap<usize, BTreeSet<ParamIndex>>,
    /// The local reads holding a lambda not built lent that are passed to a
    /// lending parameter ([`FunctionReads::adapted_reads`]).
    adapted: HashSet<usize>,
}

impl HeldFunctions {
    /// What the walks of the bodies found, each body's `FunctionReads`.
    fn settled(bodies: impl IntoIterator<Item = FunctionReads>) -> Self {
        let mut held = Self::default();
        for body in bodies {
            let lent_lambdas = body.lent_lambdas();
            held.adapted.extend(body.adapted_reads(&lent_lambdas));
            held.lent_lambdas.extend(lent_lambdas);
            held.reads.extend(body.held);
        }
        held
    }

    /// The function value the local read `read` holds there, when the walk
    /// knows it holds one.
    pub(crate) fn held_at(&self, read: usize) -> Option<&FunctionValue> {
        self.reads.get(&read)
    }

    /// The argument positions the lambda literal `literal` is built lent,
    /// when it is built lent any.
    pub(crate) fn lent_lambda(&self, literal: usize) -> Option<&BTreeSet<ParamIndex>> {
        self.lent_lambdas.get(&literal)
    }

    /// Whether the local read `read` holds a lambda that is not built lent
    /// and is passed to a lending parameter: the lambda owns a position the
    /// call lends, so the call could hand it only a copy funded for it.
    pub(crate) fn is_adapted(&self, read: usize) -> bool {
        self.adapted.contains(&read)
    }
}

/// What the walk of one body finds of the function values its locals hold.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct FunctionReads {
    /// The function value each read of a local holding one holds there.
    held: HashMap<usize, FunctionValue>,
    /// The local reads passed straight to a lending parameter of a method,
    /// each with the argument positions the parameter lends at run time
    /// ([`super::lent_functions::LendingMethods::lent_on_receiver`]).
    lent: HashMap<usize, BTreeSet<ParamIndex>>,
    /// The lambda literals a local holds that a closure or a nested
    /// function captures, or that a rebound local held.
    escaped: HashSet<usize>,
}

impl FunctionReads {
    /// Records that the read `read` of a local holds `value`, the function
    /// value the local holds where it is read, or none. A later pass over a
    /// loop's body overrides what an earlier one recorded.
    fn hold(&mut self, read: &Expression, value: Option<&FunctionValue>) {
        match value {
            Some(value) => self.held.insert(read.id, value.clone()),
            None => self.held.remove(&read.id),
        };
    }

    /// Records that the local holding `value` is captured or rebound: a
    /// lambda literal it holds is reached other than through a read.
    fn escape(&mut self, value: Option<&FunctionValue>) {
        if let Some(FunctionValue::Lambda(held)) = value {
            self.escaped.insert(held.literal);
        }
    }

    /// Takes in what the walk of a lambda's body, `inner`, found: the
    /// lambda's body is part of the body creating it.
    fn absorb(&mut self, inner: FunctionReads) {
        self.held.extend(inner.held);
        self.lent.extend(inner.lent);
        self.escaped.extend(inner.escaped);
    }

    /// The lambda literals built lent, each with the positions it is lent:
    /// a literal a local holds whose every read is passed straight to a
    /// lending parameter, every one lending the same positions, and that is
    /// neither captured nor held by a local rebound. Every call reaching
    /// such a lambda lends those positions, so it is built owning none of
    /// them, as a lambda written at the lending parameter is.
    fn lent_lambdas(&self) -> HashMap<usize, BTreeSet<ParamIndex>> {
        let mut found: HashMap<usize, Option<&BTreeSet<ParamIndex>>> = HashMap::new();
        for (read, value) in &self.held {
            let FunctionValue::Lambda(held) = value else {
                continue;
            };
            let lent = self
                .lent
                .get(read)
                .filter(|_| !self.escaped.contains(&held.literal));
            let agreed = found.entry(held.literal).or_insert(lent);
            if *agreed != lent {
                *agreed = None;
            }
        }
        (found.into_iter())
            .filter_map(|(literal, lent)| Some((literal, lent?.clone())))
            .collect()
    }

    /// The reads passed to a lending parameter holding a lambda that is
    /// not among `lent_lambdas`, the lambdas built lent.
    fn adapted_reads<'r>(
        &'r self,
        lent_lambdas: &'r HashMap<usize, BTreeSet<ParamIndex>>,
    ) -> impl Iterator<Item = usize> + 'r {
        (self.held.iter())
            .filter(|(read, value)| {
                let is_built_owning = matches!(value,
                    FunctionValue::Lambda(held) if !lent_lambdas.contains_key(&held.literal));
                is_built_owning && self.lent.contains_key(read)
            })
            .map(|(read, _)| *read)
    }
}

/// The function an escape summary describes: the key of
/// [`super::context::Context::escape_summaries`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FunctionId {
    /// A free function — or a runtime function, whose summary its declaration
    /// states — by its declared name.
    Free(String),
    /// A function a module declares, by its declaration: two modules may each
    /// declare a function of one name, and they are two functions.
    Declared(DeclaredFunction),
    /// A method, by the type that declares it and its own name.
    Method { owner: String, method: String },
}

impl FunctionId {
    /// The free function `name`.
    pub fn free(name: &str) -> Self {
        Self::Free(name.to_string())
    }

    /// The method `method` declared by `owner`.
    pub fn method(owner: &str, method: &str) -> Self {
        Self::Method {
            owner: owner.to_string(),
            method: method.to_string(),
        }
    }

    /// The name its declaration gives it.
    pub(crate) fn name(&self) -> &str {
        match self {
            Self::Free(name) => name,
            Self::Declared(declared) => &declared.name,
            Self::Method { method, .. } => method,
        }
    }
}

/// How a diagnostic names the function: a free function by its name, a method
/// as the source spells a call to it, `{owner}.{method}`.
impl fmt::Display for FunctionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FunctionId::Free(name) => f.write_str(name),
            FunctionId::Declared(declared) => f.write_str(&declared.name),
            FunctionId::Method { owner, method } => write!(f, "{owner}.{method}"),
        }
    }
}

/// Describes a single conditional escape: parameter `param` escapes iff the
/// fn-typed parameter at `via_fn_param` has `callee_param` in its own escape
/// set at the call site where it is resolved.
///
/// Read as: *"my parameter `param` escapes through whichever function is
/// passed as argument `via_fn_param`, specifically through that function's
/// parameter slot `callee_param`."*
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConditionalEscape {
    /// Which managed-type parameter of this function flows through a fn-typed arg.
    pub param: ParamIndex,
    /// Which fn-typed parameter carries the escape (index into the same param list).
    pub via_fn_param: ParamIndex,
    /// Which parameter slot of the fn-typed callee `param` is bound to.
    pub callee_param: ParamIndex,
}

/// A parameter handed to a method called on a value of one of the body's
/// type parameters. Which body the call runs is decided by the type a copy
/// binds that parameter to, so whether the call keeps the parameter is
/// answered at each copy, by what that type's method keeps at `operand`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParameterMethodHandOff {
    /// The parameter handed on.
    pub param: ParamIndex,
    /// The type parameter the call's receiver is a value of, as the body
    /// declares it.
    pub type_parameter: String,
    /// The method called.
    pub method: String,
    /// The position the parameter is handed at, in the order a call passes
    /// its operands, the receiver first.
    pub operand: usize,
    /// The call, when it is written in the file the program being checked
    /// is.
    pub span: Option<Span>,
}

/// How a diagnostic names a call that keeps the operand it is handed: the
/// function or method the call names, and, when the call goes through a
/// slot that may run another body, the bodies it may run that keep the
/// operand ([`super::call_targets::MethodTargets::label`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallLabel {
    pub callee: FunctionId,
    pub keepers: Vec<FunctionId>,
}

impl CallLabel {
    /// A call of the one body `callee`.
    pub fn body(callee: FunctionId) -> Self {
        Self {
            callee,
            keepers: Vec::new(),
        }
    }

    /// The body named beside the slot: the first that keeps the operand,
    /// unless it is the body the slot is named by.
    pub fn keeper(&self) -> Option<&FunctionId> {
        self.keepers
            .first()
            .filter(|keeper| **keeper != self.callee)
    }

    /// The bodies a "consumed because" chain goes on into: every body that
    /// keeps the operand, or the one the call names.
    pub fn followed(&self) -> &[FunctionId] {
        match self.keepers.as_slice() {
            [] => std::slice::from_ref(&self.callee),
            keepers => keepers,
        }
    }
}

/// `Shape.area`, or `Shape.area (Circle.area keeps its argument)` for a slot
/// whose keeping body is another.
impl fmt::Display for CallLabel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.keeper() {
            Some(keeper) => write!(f, "{} ({keeper} keeps its argument)", self.callee),
            None => self.callee.fmt(f),
        }
    }
}

/// What a hop through a call names at each position the call hands an
/// operand: a function, named alike at every position, or a method, named
/// by the position ([`MethodTargets::label`]).
enum HopCallee<'t> {
    Function(FunctionId),
    Method(&'t MethodTargets<'t>),
}

impl HopCallee<'_> {
    /// How the hop handing the operand at `position` names the call.
    fn label(&self, position: usize, summaries: &HashMap<FunctionId, EscapeSummary>) -> CallLabel {
        match self {
            HopCallee::Function(function) => CallLabel::body(function.clone()),
            HopCallee::Method(method) => method.label(position, summaries),
        }
    }
}

/// What a function does with a parameter it keeps, at the first place its
/// body keeps it: one step of the "consumed because" chain a use-after-move
/// report shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EscapeNextHop {
    /// The parameter is passed to `callee` at `param_slot`, which keeps that
    /// slot. Following the summary of each body the label follows continues
    /// the chain.
    Call {
        callee: CallLabel,
        param_slot: usize,
    },
    /// The parameter is the value the function returns.
    Return,
    /// The parameter is part of an aggregate, a constructed value or a variant
    /// the function returns.
    ReturnAggregate,
    /// The parameter is stored into the field `field`.
    FieldStore { field: String },
    /// The parameter is stored into an element.
    ElementStore,
    /// The parameter is part of a value the function builds and holds.
    Built,
    /// The parameter, or a payload matched out of it, is bound whole to the
    /// local `name`, which holds it from then on.
    Bound { name: String },
    /// The parameter is captured by a closure, which takes what it captures
    /// when it is created; `returned` when the function returns the closure.
    ClosureCapture { returned: bool },
    /// The parameter is passed to the function value `fn_name`, which this
    /// body cannot see into.
    DynamicFn { fn_name: String },
}

/// Where a function keeps one of its parameters: the step it takes, and the
/// place in the source that takes it, when that place is in the file the
/// program being checked is written in (a report can point only into its own
/// file).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeepSite {
    pub hop: EscapeNextHop,
    pub span: Option<Span>,
}

/// Escape summary for a single function.
///
/// Computed bottom-up over the call graph by the escape analysis pass
/// (`src/type_checker/escape_analysis.rs`).  A runtime entry point's summary
/// is read off its declaration ([`runtime_escape_summaries`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EscapeSummary {
    /// Parameters that unconditionally escape (returned, stored, captured,
    /// or passed to a definitely-escaping callee).
    pub direct_escapes: BTreeSet<ParamIndex>,
    /// Parameters whose escape depends on a fn-typed argument.
    pub conditional_escapes: Vec<ConditionalEscape>,
    /// Parameters aliased by the return value — if the caller lets the return
    /// value escape, these params escape too.
    pub return_aliases: BTreeSet<ParamIndex>,
    /// For each param in `direct_escapes`, the first place the body keeps
    /// it, recorded by the same walk that finds the keep.
    pub escape_next_hops: HashMap<ParamIndex, KeepSite>,
    /// The parameters this body hands to a method of one of its type
    /// parameters, whose keeping each copy answers. A joined summary does
    /// not carry them: each names a parameter of its own body.
    pub parameter_method_hand_offs: Vec<ParameterMethodHandOff>,
}

impl EscapeSummary {
    /// Returns `true` if the summary is conservative-empty (nothing escapes).
    pub fn is_empty(&self) -> bool {
        self.direct_escapes.is_empty()
            && self.conditional_escapes.is_empty()
            && self.return_aliases.is_empty()
    }

    /// Returns `true` if parameter `p` unconditionally escapes.
    pub fn directly_escapes(&self, p: ParamIndex) -> bool {
        self.direct_escapes.contains(&p)
    }
}

/// Per-function contribution computed by [`analyze_return_value`] when walking a
/// `return` expression: which parameters escape via the return value, split into
/// direct-consume and return-alias axes.
///
/// Parameter `p` "escapes via return" iff a value `v` is part of
/// the return expression's value and `v` either *is* `p` or aliases `p`'s heap.
/// The two axes capture the same value-flow phenomenon from two angles:
///
/// - `direct_escapes` — `p` is consumed at this function's call site (the
///   caller cannot use `p` again).  This contributes to
///   the overall summary's `direct_escapes`.
/// - `return_aliases` — the return value's heap aliases `p`'s heap; a caller
///   that lets this function's return escape must also treat `p` as escaping.
///   This populates the summary's `return_aliases`.
///
/// The two sets are not redundant: a parameter consumed by a callee inside the
/// return expression (`return f(p)` where `f` consumes its param 0) is in
/// `direct_escapes` but not in `return_aliases` — `f`'s sink retains `p`, but
/// the value flowing into our return is `f`'s independent return value, which
/// does not alias `p`'s heap.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReturnFlow {
    /// Parameters that the return expression consumes — directly returned,
    /// indirectly aliased through a managed projection, or passed to a callee
    /// whose summary marks the parameter as escaping.
    pub direct_escapes: BTreeSet<ParamIndex>,
    /// Parameters whose heap is aliased by the return value (a caller storing
    /// the return value also retains these parameters).
    pub return_aliases: BTreeSet<ParamIndex>,
    /// For each parameter in `direct_escapes`, the first place it is kept.
    pub kept_at: BTreeMap<ParamIndex, KeepSite>,
    /// The parameters handed to a method of one of the body's type
    /// parameters ([`ParameterMethodHandOff`]).
    pub hand_offs: Vec<ParameterMethodHandOff>,
    /// The function value each local read holds there ([`FunctionReads`]).
    function_reads: FunctionReads,
}

impl ReturnFlow {
    /// Records that `param` is kept, at `site` unless an earlier place
    /// already keeps it.
    fn keep(&mut self, param: ParamIndex, site: impl FnOnce() -> KeepSite) {
        self.direct_escapes.insert(param);
        self.kept_at.entry(param).or_insert_with(site);
    }

    /// Records `hand_off`, unless a pass over a loop body already did.
    fn hand_off(&mut self, hand_off: ParameterMethodHandOff) {
        if !self.hand_offs.contains(&hand_off) {
            self.hand_offs.push(hand_off);
        }
    }

    /// Records that the read `read` of a local holds `value`
    /// ([`FunctionReads::hold`]).
    fn hold(&mut self, read: &Expression, value: Option<&FunctionValue>) {
        self.function_reads.hold(read, value);
    }

    /// Records every parameter `held` keeps as kept here too, without the
    /// return aliases `held` saw.
    fn keep_all(&mut self, held: ReturnFlow) {
        for (param, site) in held.kept_at {
            self.keep(param, || site);
        }
    }
}

/// Computes a `ReturnFlow` for a function's return expression.
///
/// This implements the value-flow rule used when
/// determining whether a parameter belongs in the function's
/// [`EscapeSummary::direct_escapes`] (and, as a separate axis, its
/// [`EscapeSummary::return_aliases`]).
///
/// # Arguments
///
/// - `return_expr` — the expression being returned (the operand of the
///   `return` statement, or a function body's tail expression).
/// - `params` — the function's parameter list, used to map identifiers in the
///   return expression back to parameter indices.
/// - `types` — the type-checker's per-expression type map; used to classify
///   intermediate expressions as managed (heap, alias-creating) vs auto-copy
///   (primitive, value-copy at every step).
/// - `type_definitions` — the program's types, against which the value-class
///   authority ([`holding`]) decides how each expression's value is held.
/// - `escape_summaries` — known callee summaries (FFI sidecar entries plus any
///   summaries already computed for callees in the current SCC).
///   Looked up by free-function name and `ClassName_method` for direct method
///   calls.
///
/// # Rule cases
///
/// 1. `return p` → both sets contain `p`.
/// 2. Aggregate construction (`return [p]`, `Pair(p, q)`, `{k: p}`,
///    `Some(p)`) → recurse into each element with the same alias context;
///    every flowed-into managed param is added to both sets.
/// 3. `return p[i]` — index expression's *result type* decides:
///    - Managed element type → `return_aliases` contains `p`, and
///      `direct_escapes` does **not**: what reaches the return is the element,
///      so the caller keeps `p` and goes on using it, while a caller that lets
///      the return escape must still treat `p` as escaping.
///    - Auto-copy element type → neither set contains `p` (indexing copies).
/// 4. `return p.field` — same split based on the member access's result type.
///    This is what lets a class compose two of its own reads: a getter that
///    returns a field does not consume the object it read it from.
/// 5. `return f(p)` where `f`'s param 0 ∈ `direct_escapes` → `p` ∈
///    `direct_escapes` of the caller (consumed via `f`'s sink chain), but only
///    in `return_aliases` if rule 7 also applies.
/// 6. `return f(p)` where `f`'s param 0 escapes neither directly nor via
///    return alias → `p` ∈ neither set.
/// 7. `return f(p)` where `f`'s `return_aliases` ∋ 0 → `p` ∈ both sets (the
///    call's return value aliases `p`'s heap, so our return aliases `p` too).
///
/// # Out of scope
///
/// This analyzer handles the core value-flow rule for return expressions.
/// Field-store side effects, closure-capture into a returned closure, and
/// transitive call passing independent of the return position are handled
/// elsewhere in the escape analysis pass.
pub fn analyze_return_value(
    return_expr: &Expression,
    params: &[Parameter],
    types: &HashMap<usize, Type>,
    type_definitions: &HashMap<String, TypeDefinition>,
    escape_summaries: &HashMap<FunctionId, EscapeSummary>,
) -> ReturnFlow {
    let callees = HashMap::new();
    let summaries = (escape_summaries, &callees);
    analyze_kept_value(return_expr, params, (types, type_definitions), summaries)
}

/// [`analyze_return_value`] of `value`, a free function call in it read at
/// the function the type checker resolved it to (`callees`), where that
/// function is known by its declaration rather than its name.
pub(crate) fn analyze_kept_value(
    value: &Expression,
    params: &[Parameter],
    (types, type_definitions): (&HashMap<usize, Type>, &HashMap<String, TypeDefinition>),
    (escape_summaries, callees): (
        &HashMap<FunctionId, EscapeSummary>,
        &HashMap<usize, DeclaredFunction>,
    ),
) -> ReturnFlow {
    let resources = ResourceTypes::of(type_definitions, &Instantiations::new());
    let analyzer = ReturnFlowAnalyzer {
        params,
        locals: &HashMap::new(),
        function_values: &HashMap::new(),
        callees,
        reads: &HashMap::new(),
        types,
        type_definitions,
        resources: &resources,
        escape_summaries,
        keeping: Keeping::Returned,
        at: None,
        wrapped: Cell::new(false),
        captured: Cell::new(false),
    };
    let mut flow = ReturnFlow::default();
    analyzer.classify(value, true, &mut flow);
    flow
}

/// What keeps a parameter the value-flow rule finds in a value: the function
/// returning the value, the place the value is stored into, or the local
/// bound to it, which holds a binding it takes whole and none it reads a part
/// of.
#[derive(Clone)]
enum Keeping {
    Returned,
    Stored(EscapeNextHop),
    Bound(EscapeNextHop),
}

struct ReturnFlowAnalyzer<'a> {
    params: &'a [Parameter],
    /// The locals in scope, each with the parameters it may name.
    locals: &'a Locals,
    /// The locals in scope holding a function value, with the body a call
    /// through each runs.
    function_values: &'a FunctionValues,
    /// The function each free-function callee resolved to.
    callees: &'a HashMap<usize, DeclaredFunction>,
    /// The binding each identifier names ([`names_body_binding`]).
    reads: &'a HashMap<usize, ReadBinding>,
    types: &'a HashMap<usize, Type>,
    type_definitions: &'a HashMap<String, TypeDefinition>,
    /// The types that are resources, decided over `type_definitions`.
    resources: &'a ResourceTypes,
    escape_summaries: &'a HashMap<FunctionId, EscapeSummary>,
    /// What keeps a parameter found in the value classified.
    keeping: Keeping,
    /// The place in the source that keeps it, when a report can point there.
    at: Option<Span>,
    /// Whether the value being classified is part of an aggregate, a
    /// constructed value or a variant rather than the whole value.
    wrapped: Cell<bool>,
    /// Whether the value being classified is captured by a closure.
    captured: Cell<bool>,
}

impl<'a> ReturnFlowAnalyzer<'a> {
    /// The step that keeps a parameter found where the classification is.
    fn hop(&self) -> EscapeNextHop {
        if self.captured.get() {
            let returned = matches!(self.keeping, Keeping::Returned);
            return EscapeNextHop::ClosureCapture { returned };
        }
        match &self.keeping {
            Keeping::Returned if self.wrapped.get() => EscapeNextHop::ReturnAggregate,
            Keeping::Returned => EscapeNextHop::Return,
            Keeping::Stored(hop) | Keeping::Bound(hop) => hop.clone(),
        }
    }

    /// Whether a part read out of a binding — a managed field or element —
    /// is the binding's for what keeps the value: a value returned or stored
    /// keeps the binding it reads a part of, a local bound to the value
    /// holds only the part.
    fn keeps_through_parts(&self) -> bool {
        !matches!(self.keeping, Keeping::Bound(_))
    }

    /// `hop`, taken at the place this classification is for.
    fn site(&self, hop: EscapeNextHop) -> KeepSite {
        KeepSite { hop, span: self.at }
    }

    /// Runs `inner` with `flag` set, restoring it after.
    fn flagged(flag: &Cell<bool>, inner: impl FnOnce()) {
        let was = flag.replace(true);
        inner();
        flag.set(was);
    }
    /// Walks `expr` recording escape flow into `flow`.
    ///
    /// `aliases_return` is the alias-context: `true` iff this expression's
    /// value is part of the return value's heap-alias structure (i.e.,
    /// returning this expression directly would mean returning the param it
    /// references).  It is propagated AND'd with managed-ness at each
    /// projection step (`Index`/`Member`), and AND'd with the callee's
    /// `return_aliases` membership at call boundaries.
    fn classify(&self, expr: &Expression, aliases_return: bool, flow: &mut ReturnFlow) {
        match &expr.node {
            ExpressionKind::Identifier(name, _) => {
                flow.hold(expr, self.held_by((name, expr)));
                self.classify_identifier(name, aliases_return, expr, flow);
            }
            ExpressionKind::List(elems)
            | ExpressionKind::Tuple(elems)
            | ExpressionKind::Set(elems)
            | ExpressionKind::Array(elems, _)
            | ExpressionKind::EnumValue(_, elems) => {
                Self::flagged(&self.wrapped, || {
                    self.classify_elements(elems, aliases_return, flow)
                });
            }
            ExpressionKind::Map(pairs) => {
                Self::flagged(&self.wrapped, || {
                    self.classify_map(pairs, aliases_return, flow)
                });
            }
            ExpressionKind::Index(obj, idx_expr) => {
                self.classify_index(obj, idx_expr, aliases_return, expr, flow);
            }
            ExpressionKind::Member(obj, _) => {
                self.classify_member(obj, aliases_return, expr, flow);
            }
            ExpressionKind::Call(callee, args) => {
                self.classify_call(callee, args, aliases_return, flow);
            }
            ExpressionKind::NamedArgument(_, val) => {
                self.classify(val, aliases_return, flow);
            }
            ExpressionKind::Conditional(then_expr, cond_expr, else_expr, _) => {
                self.classify_conditional(then_expr, cond_expr, else_expr, aliases_return, flow);
            }
            ExpressionKind::Block(_, final_expr) => {
                self.classify(final_expr, aliases_return, flow);
            }
            ExpressionKind::Match(scrutinee, branches) => {
                self.classify_match(scrutinee, branches, aliases_return, flow);
            }
            ExpressionKind::Binary(l, op, r) => {
                self.classify_operator((l, op, r), aliases_return, flow);
            }
            ExpressionKind::Logical(l, _, r) => self.classify_binary_logical(l, r, flow),
            ExpressionKind::Unary(_, e) | ExpressionKind::Guard(_, e) => {
                self.classify(e, false, flow);
            }
            ExpressionKind::Range(start, end, _) => {
                Self::flagged(&self.wrapped, || {
                    self.classify_range(start, end, aliases_return, flow)
                });
            }
            ExpressionKind::FormattedString(parts, _) => {
                self.classify_formatted_string(parts, flow);
            }
            ExpressionKind::Assignment(_, _, rhs) => self.classify(rhs, aliases_return, flow),
            ExpressionKind::Lambda(lambda_data) => {
                if aliases_return {
                    Self::flagged(&self.captured, || self.classify_captures(lambda_data, flow));
                }
            }
            ExpressionKind::Cast(value_expr, _target_type_expr) => {
                self.classify(value_expr, aliases_return, flow);
            }
            // `super` is the receiver, read at its base class.
            ExpressionKind::Super => {
                self.classify_identifier(RECEIVER_PARAM_NAME, aliases_return, expr, flow);
            }
            ExpressionKind::Literal(_)
            | ExpressionKind::Type(_, _)
            | ExpressionKind::GenericType(_, _, _)
            | ExpressionKind::TypeDeclaration(_, _, _, _)
            | ExpressionKind::StructMember(_, _)
            | ExpressionKind::ImportPath(_, _) => {}
        }
    }

    fn classify_identifier(
        &self,
        name: &str,
        aliases_return: bool,
        expr: &Expression,
        flow: &mut ReturnFlow,
    ) {
        if aliases_return && self.is_managed_expr(expr) {
            for idx in self.param_indices(name) {
                flow.keep(idx, || self.site(self.hop()));
                flow.return_aliases.insert(idx);
            }
        }
    }

    fn classify_elements(&self, elems: &[Expression], aliases_return: bool, flow: &mut ReturnFlow) {
        for e in elems {
            self.classify(e, aliases_return, flow);
        }
    }

    fn classify_map(
        &self,
        pairs: &[(Expression, Expression)],
        aliases_return: bool,
        flow: &mut ReturnFlow,
    ) {
        for (k, v) in pairs {
            self.classify(k, aliases_return, flow);
            self.classify(v, aliases_return, flow);
        }
    }

    /// Record a parameter that reaches the return only *through a projection* —
    /// one of its fields or elements — rather than as the whole value.
    ///
    /// Such a parameter is aliased by the return without being consumed by it:
    /// the value handed back is part of the parameter's heap, so a caller that
    /// lets it escape must treat the parameter as escaping too, but the
    /// parameter itself is untouched and stays usable. Reference counting gives
    /// the projection its own reference, so it outliving the parameter is sound.
    ///
    /// Answers whether it recorded anything, so the caller knows not to walk the
    /// base a second time as a whole value — which is what would consume it.
    fn record_projected_param(&self, obj: &Expression, flow: &mut ReturnFlow) -> bool {
        let ExpressionKind::Identifier(name, _) = &obj.node else {
            return false;
        };
        let mut named = self.param_indices(name).peekable();
        if named.peek().is_none() || !self.is_managed_expr(obj) {
            return false;
        }
        flow.return_aliases.extend(named);
        true
    }

    fn classify_index(
        &self,
        obj: &Expression,
        idx_expr: &Expression,
        aliases_return: bool,
        expr: &Expression,
        flow: &mut ReturnFlow,
    ) {
        let alias_through =
            aliases_return && self.keeps_through_parts() && self.is_managed_expr(expr);
        self.classify(idx_expr, false, flow);
        if alias_through && self.record_projected_param(obj, flow) {
            return;
        }
        self.classify(obj, alias_through, flow);
    }

    fn classify_member(
        &self,
        obj: &Expression,
        aliases_return: bool,
        expr: &Expression,
        flow: &mut ReturnFlow,
    ) {
        let alias_through =
            aliases_return && self.keeps_through_parts() && self.is_managed_expr(expr);
        if alias_through && self.record_projected_param(obj, flow) {
            return;
        }
        self.classify(obj, alias_through, flow);
    }

    fn classify_conditional(
        &self,
        then_expr: &Expression,
        cond_expr: &Expression,
        else_expr: &Option<Box<Expression>>,
        aliases_return: bool,
        flow: &mut ReturnFlow,
    ) {
        self.classify(cond_expr, false, flow);
        self.classify(then_expr, aliases_return, flow);
        if let Some(e) = else_expr {
            self.classify(e, aliases_return, flow);
        }
    }

    fn classify_match(
        &self,
        scrutinee: &Expression,
        branches: &[crate::ast::MatchBranch],
        aliases_return: bool,
        flow: &mut ReturnFlow,
    ) {
        self.classify(scrutinee, false, flow);
        let named: BTreeSet<ParamIndex> = match named_binding(scrutinee) {
            Some(name) => self.param_indices(name).collect(),
            None => BTreeSet::new(),
        };
        for branch in branches {
            let mut bound = HashSet::new();
            for pattern in &branch.patterns {
                collect_pattern_bindings(pattern, &mut bound);
            }
            let mut locals = self.locals.clone();
            locals.extend(bound.iter().map(|name| (name.clone(), named.clone())));
            let mut values = self.function_values.clone();
            values.extend(bound.into_iter().map(|name| (name, FunctionValue::Opaque)));
            let arm = self.holding(&locals, &values);
            if let Some(guard) = &branch.guard {
                arm.classify(guard, false, flow);
            }
            arm.classify_stmt_for_value(&branch.body, aliases_return, flow);
        }
    }

    /// This analyzer in a match arm, whose patterns bind names of their own:
    /// with `locals` the locals in scope, a payload bound out of a binding
    /// naming what the binding names, and `function_values` the locals
    /// holding a function value.
    fn holding<'b>(
        &'b self,
        locals: &'b Locals,
        function_values: &'b FunctionValues,
    ) -> ReturnFlowAnalyzer<'b> {
        ReturnFlowAnalyzer {
            locals,
            function_values,
            keeping: self.keeping.clone(),
            wrapped: Cell::new(self.wrapped.get()),
            captured: Cell::new(self.captured.get()),
            ..*self
        }
    }

    fn classify_binary_logical(&self, l: &Expression, r: &Expression, flow: &mut ReturnFlow) {
        self.classify(l, false, flow);
        self.classify(r, false, flow);
    }

    /// An operator is the method call it stands for
    /// ([`CallResolver::operator`]), on a trait default's `self` the one the
    /// written call on it makes: each operand is classified as the argument
    /// at its position is, under the summary that call reaches
    /// ([`Self::method_call_summary`]). An operator calling no method whose
    /// summary is known only reads its operands.
    fn classify_operator(
        &self,
        written: (&Expression, &BinaryOp, &Expression),
        aliases_return: bool,
        flow: &mut ReturnFlow,
    ) {
        let (left, _, right) = written;
        let call = self.resolver().operator(written);
        let called = call.and_then(|call| {
            let summary = self.method_call_summary(call.operands[0], &call.method)?;
            Some((call, summary))
        });
        let Some((call, summary)) = called else {
            return self.classify_binary_logical(left, right, flow);
        };
        let callee = HopCallee::Method(&call.method);
        let operands = call.operands.into_iter().enumerate();
        self.apply_summary_to_positions(operands, &summary, &callee, aliases_return, flow);
    }

    /// A range's bounds are the fields of the `Range` struct it builds, so a
    /// range follows the rule a struct constructor's arguments do: each bound
    /// is part of the value built, and `xs..xs` agrees with
    /// `Range(start: xs, end: xs, ...)`. A call only ever consumes a
    /// resource, so a collection bound stays the caller's.
    fn classify_range(
        &self,
        start: &Expression,
        end: &Option<Box<Expression>>,
        aliases_return: bool,
        flow: &mut ReturnFlow,
    ) {
        self.classify(start, aliases_return, flow);
        if let Some(e) = end {
            self.classify(e, aliases_return, flow);
        }
    }

    fn classify_formatted_string(&self, parts: &[Expression], flow: &mut ReturnFlow) {
        for p in parts {
            self.classify(p, false, flow);
        }
    }

    /// Pulls a value-producing expression out of a match-branch body and
    /// classifies it.  Branch bodies are statements; the value-producing form
    /// is either an `Expression` or a `Block` with a trailing expression.
    fn classify_stmt_for_value(
        &self,
        stmt: &crate::ast::Statement,
        aliases_return: bool,
        flow: &mut ReturnFlow,
    ) {
        match &stmt.node {
            StatementKind::Expression(e) => self.classify(e, aliases_return, flow),
            StatementKind::Block(stmts) => {
                if let Some(last) = stmts.last() {
                    self.classify_stmt_for_value(last, aliases_return, flow);
                }
            }
            StatementKind::Return(Some(e)) => self.classify(e, aliases_return, flow),
            _ => {}
        }
    }

    /// Classifies each read of an enclosing binding in a lambda's body, the
    /// receiver read through `super` among them, as the closure capturing
    /// it ([`collect_lambda_capture_reads`]): a closure returned or kept
    /// holds every managed parameter its body reads, and the parameter
    /// escapes the enclosing function.
    fn classify_captures(&self, lambda: &LambdaData, flow: &mut ReturnFlow) {
        for (name, read) in collect_lambda_capture_reads(lambda) {
            self.classify_identifier(name, true, read, flow);
        }
    }

    fn classify_call(
        &self,
        callee: &Expression,
        args: &[Expression],
        aliases_return: bool,
        flow: &mut ReturnFlow,
    ) {
        let target = self.target(callee);
        let summary_owned = self.summary(&target, callee);
        let summary = summary_owned.as_ref();

        // Method call: receiver is summary param 0, args shift by 1.
        // Free function call, one a module alias reaches too: arg i is
        // summary param i.
        let receiver = target.handed_receiver(callee);

        // A place handed `out` to a function value is the caller's again once
        // the call returns, whichever body the value holds, so neither the
        // value nor the call's result keeps it: a body that would is refused.
        let callee_type = self.types.get(&callee.id);
        let is_restored = |at: usize| binds_out_position(callee_type, args, at);

        if let (Some(s), Some(named)) = (summary, self.hop_callee(&target)) {
            let called = self.called_value(&target);
            if let Some(called) = &called {
                self.keep_handed_to_value((callee, args), called, flow);
            }
            let positions = (receiver.into_iter().chain(args).enumerate())
                .filter(|(at, _)| called.is_none() || !is_restored(*at));
            self.apply_summary_to_positions(positions, s, &named, aliases_return, flow);
        } else if let Some(called) = self.called_value(&target) {
            // A call through a function value reaches a function this body
            // cannot see: its result may be any argument it is not lent.
            self.keep_handed_to_value((callee, args), &called, flow);
            for (position, arg) in args.iter().enumerate() {
                let aliases = aliases_return && !called.borrows(position, callee_type, args);
                self.classify(arg, aliases, flow);
            }
        } else if let Some(kept) = self.arguments_built_value_keeps(callee, args) {
            // The value a constructor builds holds every argument it keeps,
            // as a returned tuple holds its elements; one it lends is only
            // read.
            for (arg, keeps) in args.iter().zip(kept) {
                if keeps {
                    Self::flagged(&self.wrapped, || self.classify(arg, aliases_return, flow));
                } else {
                    self.classify(arg, false, flow);
                }
            }
        } else {
            // No summary available — this analyzer alone cannot decide whether
            // the call propagates flow.  For value-flow purposes, we
            // recurse without propagating alias context: nested patterns
            // inside arg expressions still get classified, but we make no
            // claim about the call's own return value.
            if let Some(obj) = receiver {
                self.classify(obj, false, flow);
            }
            for arg in args {
                self.classify(arg, false, flow);
            }
        }
    }

    /// Applies the escape summary of `callee` to each operand among
    /// `positions` a call of it passes, each with its position, the receiver
    /// first.
    fn apply_summary_to_positions<'e>(
        &self,
        positions: impl IntoIterator<Item = (ParamIndex, &'e Expression)>,
        summary: &EscapeSummary,
        callee: &HopCallee<'_>,
        aliases_return: bool,
        flow: &mut ReturnFlow,
    ) {
        for (slot, passed) in positions {
            let hop = EscapeNextHop::Call {
                callee: callee.label(slot, self.escape_summaries),
                param_slot: slot,
            };
            self.apply_summary_for_arg(passed, slot, summary, hop, aliases_return, flow);
        }
    }

    /// Applies a callee's escape summary to one argument expression.
    fn apply_summary_for_arg(
        &self,
        arg: &Expression,
        summary_idx: ParamIndex,
        summary: &EscapeSummary,
        hop: EscapeNextHop,
        aliases_return: bool,
        flow: &mut ReturnFlow,
    ) {
        // Rule 5: callee consumes this slot — mark the leaf identifier (if
        // a managed param) as direct_escape regardless of return-alias state.
        if summary.direct_escapes.contains(&summary_idx) {
            self.consume_leaf_identifier(arg, hop, flow);
        }

        // Rule 7: the call's return value aliases this slot's heap.  If our
        // return position aliases the call's return, then the slot's argument
        // also flows into our return alias chain.
        let arg_aliases_return = aliases_return && summary.return_aliases.contains(&summary_idx);

        // Rule 6 falls out: if neither direct_escapes nor return_aliases
        // matches this slot, the recursive call below uses
        // arg_aliases_return = false, contributing nothing.
        self.classify(arg, arg_aliases_return, flow);
    }

    /// Keeps every argument a call through the function value `called`
    /// hands over by its slot, all but the positions it is lent and those
    /// its type declares `out`, which the caller has back after the call. A
    /// call through a function value owns what it is handed, whichever body
    /// the value holds, and that body only decides what the call's result
    /// may alias.
    fn keep_handed_to_value(
        &self,
        (callee, args): (&Expression, &[Expression]),
        called: &CalledParameter<'_>,
        flow: &mut ReturnFlow,
    ) {
        let callee_type = self.types.get(&callee.id);
        let handed =
            (args.iter().enumerate()).filter(|&(at, _)| !called.borrows(at, callee_type, args));
        for (_, arg) in handed {
            let hop = EscapeNextHop::DynamicFn {
                fn_name: called.name.to_string(),
            };
            self.consume_leaf_identifier(arg, hop, flow);
        }
    }

    /// If `arg` (or its `NamedArgument` wrapper) is a leaf identifier referring
    /// to a managed-typed parameter, or `super`, which is the receiver,
    /// records that parameter as kept by `hop`.
    fn consume_leaf_identifier(&self, arg: &Expression, hop: EscapeNextHop, flow: &mut ReturnFlow) {
        for idx in self.handed_params(arg) {
            flow.keep(idx, || self.site(hop.clone()));
        }
    }

    /// The parameters `arg` hands a callee whole: those it names when it is
    /// a leaf binding (or its `NamedArgument` wrapper), or `super`, of a type
    /// held by reference; none for any other argument.
    fn handed_params(&self, arg: &Expression) -> Vec<ParamIndex> {
        let inner = argument_value(arg);
        match named_binding(inner) {
            Some(name) if self.is_managed_expr(inner) => self.param_indices(name).collect(),
            Some(_) | None => Vec::new(),
        }
    }

    /// The arguments a call building a value keeps
    /// ([`arguments_built_value_keeps`]), or `None` when it builds none.
    fn arguments_built_value_keeps(
        &self,
        callee: &Expression,
        args: &[Expression],
    ) -> Option<Vec<bool>> {
        let facts = (self.types, self.type_definitions);
        arguments_built_value_keeps(callee, args, facts, self.escape_summaries)
    }

    /// The call resolver, reading the bodies summarised so far.
    fn resolver(&self) -> CallResolver<'a> {
        CallResolver {
            types: self.types,
            type_defs: self.type_definitions,
            callees: self.callees,
            bodies: KnownBodies::Summarized(self.escape_summaries),
        }
    }

    /// Whether the identifier `read`, spelled `name`, names a binding of
    /// this body or one around it, which shadows a function so named
    /// ([`names_body_binding`]).
    fn is_bound(&self, read: (&str, &Expression)) -> bool {
        names_body_binding(self.reads, read, |name| self.binds(name))
    }

    /// Whether this body binds `name` where the walk is: a parameter, a
    /// local, or a local holding a function value.
    fn binds(&self, name: &str) -> bool {
        self.function_values.contains_key(name)
            || self.locals.contains_key(name)
            || self.params.iter().any(|param| param.name == name)
    }

    /// The function value the local the identifier `read` names holds where
    /// it is read: none for a read naming a declaration at module scope
    /// ([`Self::is_bound`]).
    fn held_by(&self, read: (&str, &Expression)) -> Option<&'a FunctionValue> {
        let function_values = self.function_values;
        self.is_bound(read)
            .then(|| function_values.get(read.0))
            .flatten()
    }

    /// The bodies a call of `callee` may run ([`CallResolver::call`]).
    fn target<'e>(&self, callee: &'e Expression) -> CallTarget<'e>
    where
        'a: 'e,
    {
        let read = written_callee(callee);
        self.resolver()
            .call(callee, |name| self.is_bound((name, read)))
    }

    /// What a hop through a call to `target` names: a function as it
    /// resolved, one a local holds by its name, and a method by the
    /// position it is handed an operand at ([`HopCallee`]); `None` for a
    /// call naming no body.
    fn hop_callee<'t>(&self, target: &'t CallTarget<'_>) -> Option<HopCallee<'t>> {
        let function = match target {
            CallTarget::Function(function) => function.clone(),
            CallTarget::Bound(name) => match self.function_values.get(*name) {
                Some(FunctionValue::Named(function, _)) => function.clone(),
                Some(
                    FunctionValue::Lambda(..) | FunctionValue::Opaque | FunctionValue::Lent(_),
                )
                | None => FunctionId::free(name),
            },
            CallTarget::Method(method) => return Some(HopCallee::Method(method)),
            CallTarget::ParameterMethod(..)
            | CallTarget::Field(_)
            | CallTarget::Opaque
            | CallTarget::Unnamed => return None,
        };
        Some(HopCallee::Function(function))
    }

    /// The zero-based indices of the parameters `name` may denote: a local in
    /// scope denotes the parameters it may have been bound from, none for a
    /// local shadowing a parameter; any other name denotes the parameter it
    /// spells, if any.  `self` is index 0 for methods (mirroring the mangling
    /// convention used elsewhere); free functions use the explicit parameter
    /// list.
    fn param_indices<'s>(&'s self, name: &str) -> impl Iterator<Item = ParamIndex> + 's {
        let local = self.locals.get(name);
        let param = local
            .is_none()
            .then(|| self.params.iter().position(|p| p.name == name))
            .flatten();
        local.into_iter().flatten().copied().chain(param)
    }

    /// The function value a call to `target` runs: one of this function's
    /// parameters, a value the caller supplied, a local holding a value,
    /// whether or not the walk can resolve it to one body, a value a field
    /// holds, which a local read out of the field would hold as one the walk
    /// cannot resolve, or a value an expression computes. The call owns, by
    /// the value's slot, every argument but those the body lends through a
    /// lending parameter ([`FunctionValue::Lent`]).
    fn called_value<'e>(&self, target: &CallTarget<'e>) -> Option<CalledParameter<'e>> {
        let name = match target {
            CallTarget::Bound(name) => *name,
            CallTarget::Field(name) => {
                return Some(CalledParameter {
                    name,
                    lent: BTreeSet::new(),
                })
            }
            CallTarget::Opaque => {
                return Some(CalledParameter {
                    name: UNNAMED_FUNCTION,
                    lent: BTreeSet::new(),
                })
            }
            CallTarget::Function(_)
            | CallTarget::Method(_)
            | CallTarget::ParameterMethod(..)
            | CallTarget::Unnamed => return None,
        };
        let is_called = match self.function_values.get(name) {
            Some(FunctionValue::Lent(lent)) => {
                return Some(CalledParameter {
                    name,
                    lent: lent.clone(),
                })
            }
            Some(FunctionValue::Named(..) | FunctionValue::Lambda(..) | FunctionValue::Opaque) => {
                true
            }
            None => self.param_indices(name).next().is_some(),
        };
        is_called.then(|| CalledParameter {
            name,
            lent: BTreeSet::new(),
        })
    }

    /// Whether a caller can tell whether `expr` is kept: its value may hold a
    /// reference ([`Holding::holds_no_reference`] says it may: a counted
    /// value, or a type parameter left open), it is a resource, or it is a
    /// closure, whose environment is counted though the language copies the
    /// closure itself. A value that holds no reference (a scalar, a value held
    /// as its bytes) is copied bytes that cannot alias another heap; a
    /// resource is tracked whatever its layout, because its hook runs once
    /// and the caller must know whether the callee now owns it.
    ///
    /// [`Holding::holds_no_reference`]: super::value_class::Holding::holds_no_reference
    fn is_managed_expr(&self, expr: &Expression) -> bool {
        match self.types.get(&expr.id) {
            Some(ty) => {
                matches!(ty.kind, TypeKind::Function(_))
                    || !holds_no_reference(&ty.kind, self.type_definitions)
                    || self.resources.holds(&ty.kind)
            }
            None => false,
        }
    }

    /// The escape summary of what a call of `callee` to `target` runs: a
    /// function's, a lambda's a local holds, or the one a method call
    /// reaches ([`Self::method_call_summary`]); `None` for a body this walk
    /// cannot see.
    fn summary(&self, target: &CallTarget<'_>, callee: &Expression) -> Option<EscapeSummary> {
        match target {
            CallTarget::Function(function) => self.escape_summaries.get(function).cloned(),
            CallTarget::Bound(name) => match self.function_values.get(*name)? {
                FunctionValue::Named(function, _) => self.escape_summaries.get(function).cloned(),
                FunctionValue::Lambda(held) => Some(held.summary.clone()),
                FunctionValue::Opaque | FunctionValue::Lent(_) => None,
            },
            CallTarget::Method(method) => {
                let ExpressionKind::Member(receiver, _) = &written_callee(callee).node else {
                    return None;
                };
                self.method_call_summary(receiver, method)
            }
            CallTarget::ParameterMethod(..)
            | CallTarget::Field(_)
            | CallTarget::Opaque
            | CallTarget::Unnamed => None,
        }
    }

    /// The summary a call of `method` on `receiver` reaches: what every body
    /// it may run keeps ([`joined_summary`]).
    ///
    /// A call on a trait's own `Self`, in a default, keeps what every body
    /// it may reach keeps, but whether its result is a place of the receiver
    /// is each class's answer (an abstract getter one class gives a place of
    /// `self` and another a value it builds), so the walk reads only what the
    /// call keeps and takes its result for a value of its own.
    fn method_call_summary(
        &self,
        receiver: &Expression,
        method: &MethodTargets<'_>,
    ) -> Option<EscapeSummary> {
        let summary = joined_summary(&method.bodies, self.escape_summaries)?;
        let is_on_self = (self.types.get(&receiver.id))
            .is_some_and(|ty| crate::ast::types::is_trait_self(&ty.kind));
        if !is_on_self {
            return Some(summary);
        }
        Some(EscapeSummary {
            direct_escapes: summary.direct_escapes,
            escape_next_hops: summary.escape_next_hops,
            ..EscapeSummary::default()
        })
    }
}

/// The binding `expr` names: a variable or parameter by its name, and
/// `super`, which is the receiver.
pub(crate) fn named_binding(expr: &Expression) -> Option<&str> {
    if let ExpressionKind::Identifier(name, _) = &expr.node {
        return Some(name);
    }
    matches!(expr.node, ExpressionKind::Super).then_some(RECEIVER_PARAM_NAME)
}

/// The escape summary of every runtime entry point `effects` describes, as
/// its record states it: a stored element escapes into the collection that
/// keeps it, and nothing else an entry point is handed outlives the call —
/// it is read, written in place, or a closure the runtime calls and drops.
pub fn runtime_escape_summaries(effects: &RuntimeEffects) -> HashMap<FunctionId, EscapeSummary> {
    (effects.iter())
        .map(|(name, effect)| {
            let summary = EscapeSummary {
                direct_escapes: effect.stored_positions().into_iter().collect(),
                ..EscapeSummary::default()
            };
            (FunctionId::free(name), summary)
        })
        .collect()
}

/// What a call that may run any of `bodies` keeps: the one body's summary,
/// or, for a call through a trait or a class with subclasses, the union of
/// every body's. `None` when no body has a summary, which a call site reads
/// as a callee whose body it cannot see.
pub(crate) fn joined_summary(
    bodies: &[FunctionId],
    summaries: &HashMap<FunctionId, EscapeSummary>,
) -> Option<EscapeSummary> {
    if let [only] = bodies {
        return summaries.get(only).cloned();
    }
    let mut joined: Option<EscapeSummary> = None;
    for summary in bodies.iter().filter_map(|body| summaries.get(body)) {
        let into = joined.get_or_insert_with(EscapeSummary::default);
        into.direct_escapes.extend(&summary.direct_escapes);
        into.return_aliases.extend(&summary.return_aliases);
        let conditional = summary.conditional_escapes.iter().cloned();
        into.conditional_escapes.extend(conditional);
    }
    joined
}

/// The arguments a call building a value keeps, one flag per argument as
/// written, or `None` when the call builds no value
/// ([`call_builds_a_value`]). Escape analysis and the use-after-move check
/// both ask this.
///
/// A field constructor and a variant hold every argument, so building one
/// keeps each argument, wherever the value goes. A class running an `init`
/// is called like a method: the instance is the receiver, and the call keeps
/// the arguments that `init` keeps, as its escape summary says at the types
/// the call binds ([`init_summary_at_call`]), and lends the rest. While that
/// summary is unknown it keeps every argument.
pub(crate) fn arguments_built_value_keeps(
    callee: &Expression,
    args: &[Expression],
    (types, type_defs): (&HashMap<usize, Type>, &HashMap<String, TypeDefinition>),
    summaries: &HashMap<FunctionId, EscapeSummary>,
) -> Option<Vec<bool>> {
    if !call_builds_a_value(callee, args, (types, type_defs)) {
        return None;
    }
    let init_keeps = constructor_init(callee, type_defs).and_then(|(init, params)| {
        let summary = summaries.get(&init)?;
        let summary = init_summary_at_call(summary, callee, (types, type_defs), summaries);
        let kept = (init_parameter_positions(args, params))
            .map(|position| position.is_none_or(|position| summary.directly_escapes(position + 1)));
        Some(kept.collect())
    });
    Some(init_keeps.unwrap_or_else(|| vec![true; args.len()]))
}

/// The argument of a constructor call passing `args` that fills the `init`
/// parameter at `parameter` of `params`, named or positional.
pub(crate) fn init_operand<'e>(
    args: &'e [Expression],
    params: &[(String, Type)],
    parameter: usize,
) -> Option<&'e Expression> {
    let mut passed = args.iter().zip(init_parameter_positions(args, params));
    passed.find_map(|(arg, at)| (at == Some(parameter)).then_some(arg))
}

/// The index of the parameter of the `init` declaring `params` that each
/// argument of a constructor call, in the order written, is passed to: a
/// named argument's by its name, any other the next unnamed one's; `None`
/// for a name the `init` does not declare.
fn init_parameter_positions<'a>(
    args: &'a [Expression],
    params: &'a [(String, Type)],
) -> impl Iterator<Item = Option<usize>> + 'a {
    let mut positional = 0..;
    args.iter().map(move |arg| {
        if let ExpressionKind::NamedArgument(name, _) = &arg.node {
            params.iter().position(|(param, _)| param == name)
        } else {
            positional.next()
        }
    })
}

/// Whether a call to `callee` with `args` builds a value out of its
/// arguments: a struct or class constructor, an enum variant, or a builtin
/// variant constructor.
///
/// `List(source)` handed a list or an array is no such call: it copies the
/// source's elements into a list of its own, as the source's `clone()` does,
/// and only reads the source, which stays its holder's.
fn call_builds_a_value(
    callee: &Expression,
    args: &[Expression],
    (types, type_defs): (&HashMap<usize, Type>, &HashMap<String, TypeDefinition>),
) -> bool {
    !copies_a_collection(callee, args, types) && builds_from_arguments(callee, type_defs)
}

/// Whether `callee`, called with `args`, is the list constructor handed one
/// list or array to copy: the call only reads its argument.
pub(crate) fn copies_a_collection(
    callee: &Expression,
    args: &[Expression],
    types: &HashMap<usize, Type>,
) -> bool {
    let ExpressionKind::Identifier(name, _) = &callee.node else {
        return false;
    };
    let [source] = args else {
        return false;
    };
    let is_sequence = (types.get(&source.id)).is_some_and(|ty| {
        matches!(
            ty.kind.as_builtin_collection(),
            Some(BuiltinCollectionKind::List | BuiltinCollectionKind::Array)
        )
    });
    BuiltinCollectionKind::from_name(name) == Some(BuiltinCollectionKind::List) && is_sequence
}

/// Whether `callee` names a constructor of a value holding its arguments,
/// in either spelling [`callee_name`] reads.
fn builds_from_arguments(callee: &Expression, type_defs: &HashMap<String, TypeDefinition>) -> bool {
    if let Some(name) = callee_name(callee) {
        return TypeChecker::is_builtin_variant_constructor(name)
            || matches!(
                type_defs.get(name),
                Some(TypeDefinition::Struct(_) | TypeDefinition::Class(_))
            );
    }
    if let ExpressionKind::Member(owner, _) = &callee.node {
        return matches!(&owner.node, ExpressionKind::Identifier(name, _)
            if matches!(type_defs.get(name), Some(TypeDefinition::Enum(_))));
    }
    false
}

/// Captures a function's parameter list (with `self` at index 0 for methods)
/// and a reference to its body.
struct FunctionDef<'a> {
    params: Vec<Parameter>,
    body: &'a Statement,
    /// The tail expressions the body ends on that it returns
    /// ([`returned_tails`]).
    tails: Vec<&'a Expression>,
    /// Whether the body is written in the file of the program being checked.
    located: bool,
    /// The function-typed parameters the body lends arguments through, each
    /// with the positions it lends ([`super::lent_functions`]).
    lent: HashMap<String, BTreeSet<ParamIndex>>,
}

/// Computes escape summaries for every user-defined function in `stmts`,
/// merges them with the runtime entry points' `runtime_summaries`, and returns the combined
/// map, with the function value each read of a local in those bodies holds
/// ([`HeldFunctions`]).  Analysis is bottom-up over the call graph (Tarjan
/// SCC + fixpoint within each SCC).
///
/// Only user functions whose bodies are visible in `program` or `imported`
/// are analysed; a place a body in `program` keeps a parameter carries its
/// location, which a report on the program can point at. A runtime
/// declaration is represented by its summary in `runtime_summaries`.
pub(crate) fn compute_escape_summaries<'a>(
    program: impl IntoIterator<Item = &'a Statement>,
    imported: impl IntoIterator<Item = &'a Statement>,
    facts: &ProgramFacts<'_>,
    runtime_summaries: HashMap<FunctionId, EscapeSummary>,
) -> (HashMap<FunctionId, EscapeSummary>, HeldFunctions) {
    let mut summaries = runtime_summaries;
    let mut reads: HashMap<FunctionId, FunctionReads> = HashMap::new();

    // Step 1: collect all user function definitions.
    let mut fn_defs: HashMap<FunctionId, FunctionDef<'_>> = HashMap::new();
    collect_function_defs(program, &mut fn_defs, None, facts, true);
    collect_function_defs(imported, &mut fn_defs, None, facts, false);

    if fn_defs.is_empty() {
        return (summaries, HeldFunctions::default());
    }

    // Step 2: build a call graph over known user functions.
    let call_graph = build_call_graph(&fn_defs, facts);

    // Step 3: Tarjan SCC — returns SCCs with leaf SCCs first (bottom-up order).
    let fn_ids: Vec<FunctionId> = fn_defs.keys().cloned().collect();
    let sccs = tarjan_sccs(&fn_ids, &call_graph);

    // Step 4: process each SCC in order, fixpointing within the SCC.
    for scc in &sccs {
        loop {
            let mut changed = false;
            for fn_id in scc {
                let Some(def) = fn_defs.get(fn_id) else {
                    continue;
                };
                let (new_summary, found) = compute_one_summary(def, facts, &summaries);
                // The last pass over a body walks it against the settled
                // summaries, so what it finds of its locals is the answer.
                reads.insert(fn_id.clone(), found);
                // An empty summary is stored too: "keeps nothing" is a fact a
                // caller reads, and only a function with no summary at all is
                // one the caller cannot see into.
                if summaries.get(fn_id) != Some(&new_summary) {
                    summaries.insert(fn_id.clone(), new_summary);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
    }

    (summaries, HeldFunctions::settled(reads.into_values()))
}

/// Collects every function body in `stmts`: a free function under the
/// declaration it is ([`FunctionId::Declared`]), and a method — a trait's
/// default included — under the identity of the type that declares it.
fn collect_function_defs<'a>(
    stmts: impl IntoIterator<Item = &'a Statement>,
    fn_defs: &mut HashMap<FunctionId, FunctionDef<'a>>,
    class_name: Option<&str>,
    facts: &ProgramFacts<'_>,
    located: bool,
) {
    let modules = facts.modules;
    for stmt in stmts {
        match &stmt.node {
            StatementKind::FunctionDeclaration(decl) => {
                let Some(body) = decl.body.as_deref() else {
                    continue;
                };
                let fn_id = match (class_name, modules.get(&stmt.id)) {
                    (Some(cls), _) => FunctionId::method(cls, &decl.name),
                    (None, Some(module)) => FunctionId::Declared(DeclaredFunction {
                        module: module.clone(),
                        name: decl.name.clone(),
                        nested: None,
                    }),
                    (None, None) => FunctionId::free(&decl.name),
                };
                let params = match class_name {
                    Some(_) => {
                        let mut p = vec![synthetic_self_param()];
                        p.extend_from_slice(decl.explicit_params());
                        p
                    }
                    None => decl.params.clone(),
                };
                let tails = returned_tails(decl.return_type.as_deref(), body);
                let lent = facts.lending.lent_in_body(&fn_id);
                fn_defs.insert(
                    fn_id,
                    FunctionDef {
                        params,
                        body,
                        tails,
                        located,
                        lent,
                    },
                );
            }
            StatementKind::Class(cd) => {
                if let Some(cls) = facts.names.declared(&cd.name) {
                    collect_function_defs(&cd.body, fn_defs, Some(cls), facts, located);
                }
            }
            StatementKind::Struct(name_expr, _, _, methods, _, _)
            | StatementKind::Trait(name_expr, _, _, methods, _, _)
            | StatementKind::Enum(name_expr, _, _, methods, _, _) => {
                if let Some(s) = facts.names.declared(name_expr) {
                    collect_function_defs(methods, fn_defs, Some(s), facts, located);
                }
            }
            StatementKind::Block(stmts) => {
                collect_function_defs(stmts, fn_defs, class_name, facts, located);
            }
            _ => {}
        }
    }
}

/// Creates a synthetic `self` parameter used as index-0 in method param lists.
fn synthetic_self_param() -> Parameter {
    use crate::ast::factory::{expr_with_span, make_type};
    Parameter {
        name_span: Default::default(),
        name: "self".to_string(),
        typ: Box::new(expr_with_span(
            ExpressionKind::Type(Box::new(make_type(TypeKind::Void)), false),
            Span::new(0, 0),
        )),
        guard: None,
        default_value: None,
        is_out: false,
        residency: None,
    }
}

/// What the call-graph walk reads: the type of each receiver, the type
/// definitions a method call is resolved through, and the functions whose
/// bodies are analysed.
struct CallGraphScope<'a> {
    types: &'a HashMap<usize, Type>,
    type_defs: &'a HashMap<String, TypeDefinition>,
    callees: &'a HashMap<usize, DeclaredFunction>,
    known: HashSet<&'a FunctionId>,
    /// How each `for` statement walks its value, by statement id.
    plans: &'a IterationPlans,
    /// The type arguments each call to a generic body binds, by call id.
    call_mappings: &'a HashMap<usize, Vec<(String, Type)>>,
}

impl CallGraphScope<'_> {
    /// The call resolver, reading the bodies the walk analyses.
    fn resolver(&self) -> CallResolver<'_> {
        CallResolver {
            types: self.types,
            type_defs: self.type_defs,
            callees: self.callees,
            bodies: KnownBodies::Analysed(&self.known),
        }
    }
}

/// Builds a call graph over the known user function IDs.  An edge `f → g`
/// exists when function `f`'s body contains a call that resolves to `g`.
/// Only edges to other user functions (present in `fn_defs`) are recorded;
/// edges to FFI or unknown functions are not needed here (their summaries are
/// already in the `summaries` map and consulted directly during summary
/// computation).
fn build_call_graph<'a>(
    fn_defs: &HashMap<FunctionId, FunctionDef<'a>>,
    facts: &ProgramFacts<'_>,
) -> HashMap<FunctionId, Vec<FunctionId>> {
    let scope = CallGraphScope {
        types: facts.types,
        type_defs: facts.type_defs,
        callees: facts.callees,
        known: fn_defs.keys().collect(),
        plans: facts.iteration_plans,
        call_mappings: facts.call_mappings,
    };
    let mut graph: HashMap<FunctionId, Vec<FunctionId>> = HashMap::new();

    for (fn_id, def) in fn_defs {
        let mut callees: Vec<FunctionId> = Vec::new();
        collect_callees_from_stmt(def.body, &scope, &mut callees);
        // Deduplicate (a callee may appear multiple times).
        callees.sort_unstable();
        callees.dedup();
        graph.insert(fn_id.clone(), callees);
    }

    graph
}

fn collect_callees_from_stmt(
    stmt: &Statement,
    scope: &CallGraphScope<'_>,
    out: &mut Vec<FunctionId>,
) {
    match &stmt.node {
        StatementKind::Block(stmts) => {
            for s in stmts {
                collect_callees_from_stmt(s, scope, out);
            }
        }
        StatementKind::Expression(e) => {
            collect_callees_from_expr(e, scope, out);
        }
        StatementKind::Return(Some(e)) => {
            collect_callees_from_expr(e, scope, out);
        }
        StatementKind::Variable(decls, _) => {
            for d in decls {
                if let Some(init) = &d.initializer {
                    collect_callees_from_expr(init, scope, out);
                }
            }
        }
        StatementKind::If(cond, then, else_, _) => {
            collect_callees_from_expr(cond, scope, out);
            collect_callees_from_stmt(then, scope, out);
            if let Some(e) = else_ {
                collect_callees_from_stmt(e, scope, out);
            }
        }
        StatementKind::While(cond, body, _) => {
            collect_callees_from_expr(cond, scope, out);
            collect_callees_from_stmt(body, scope, out);
        }
        StatementKind::For(_, iter, body) => {
            let plan = scope.plans.get(&stmt.id);
            out.extend(scope.resolver().loop_bodies(plan, iter));
            collect_callees_from_expr(iter, scope, out);
            collect_callees_from_stmt(body, scope, out);
        }
        StatementKind::GpuFrame(_, iter, body) => {
            collect_callees_from_expr(iter, scope, out);
            collect_callees_from_stmt(body, scope, out);
        }
        StatementKind::Forall {
            iterable: iter,
            body,
            ..
        } => {
            collect_callees_from_expr(iter, scope, out);
            collect_callees_from_stmt(body, scope, out);
        }
        StatementKind::GpuFrameBlock(body) => {
            collect_callees_from_stmt(body, scope, out);
        }
        StatementKind::FunctionDeclaration(_)
        | StatementKind::Empty
        | StatementKind::Break
        | StatementKind::Continue
        | StatementKind::Return(None)
        | StatementKind::Use(_, _)
        | StatementKind::Type(_, _)
        | StatementKind::Enum(..)
        | StatementKind::Struct(..)
        | StatementKind::Class(_)
        | StatementKind::Trait(..)
        | StatementKind::RuntimeFunctionDeclaration(..)
        | StatementKind::IntrinsicFunctionDeclaration(..) => {}
    }
}

fn collect_callees_from_expr(
    expr: &Expression,
    scope: &CallGraphScope<'_>,
    out: &mut Vec<FunctionId>,
) {
    match &expr.node {
        ExpressionKind::Call(callee, args) => {
            collect_callees_call((expr.id, callee), args, scope, out);
        }
        ExpressionKind::Binary(l, op, r) => collect_callees_operator((l, op, r), scope, out),
        ExpressionKind::Logical(l, _, r) => {
            collect_callees_from_expr(l, scope, out);
            collect_callees_from_expr(r, scope, out);
        }
        ExpressionKind::Assignment(l, op, r) => collect_callees_assignment(l, *op, r, scope, out),
        ExpressionKind::Unary(_, e)
        | ExpressionKind::Guard(_, e)
        | ExpressionKind::Member(e, _)
        | ExpressionKind::NamedArgument(_, e)
        | ExpressionKind::Cast(e, _) => collect_callees_from_expr(e, scope, out),
        ExpressionKind::Index(obj, idx) => {
            collect_callees_from_expr(obj, scope, out);
            collect_callees_from_expr(idx, scope, out);
        }
        ExpressionKind::Conditional(then, cond, else_, _) => {
            collect_callees_from_expr(cond, scope, out);
            collect_callees_from_expr(then, scope, out);
            if let Some(e) = else_ {
                collect_callees_from_expr(e, scope, out);
            }
        }
        ExpressionKind::Block(stmts, e) => {
            for s in stmts {
                collect_callees_from_stmt(s, scope, out);
            }
            collect_callees_from_expr(e, scope, out);
        }
        ExpressionKind::Match(sc, branches) => {
            collect_callees_from_expr(sc, scope, out);
            for b in branches {
                if let Some(g) = &b.guard {
                    collect_callees_from_expr(g, scope, out);
                }
                collect_callees_from_stmt(&b.body, scope, out);
            }
        }
        ExpressionKind::List(elems)
        | ExpressionKind::Set(elems)
        | ExpressionKind::Tuple(elems)
        | ExpressionKind::Array(elems, _)
        | ExpressionKind::EnumValue(_, elems)
        | ExpressionKind::FormattedString(elems, _) => {
            collect_callees_from_elems(elems, scope, out);
        }
        ExpressionKind::Map(pairs) => {
            collect_callees_from_pairs(pairs, scope, out);
        }
        ExpressionKind::Range(start, end_, _) => {
            collect_callees_from_expr(start, scope, out);
            if let Some(e) = end_ {
                collect_callees_from_expr(e, scope, out);
            }
        }
        // A lambda's body is summarized where a local holding it is called.
        ExpressionKind::Lambda(lambda) => collect_callees_from_stmt(&lambda.body, scope, out),
        // A function named as a value runs where a call through it does.
        ExpressionKind::Identifier(name, _) => collect_named_callee(expr, name, scope, out),
        ExpressionKind::Literal(_)
        | ExpressionKind::Type(_, _)
        | ExpressionKind::GenericType(_, _, _)
        | ExpressionKind::TypeDeclaration(_, _, _, _)
        | ExpressionKind::StructMember(_, _)
        | ExpressionKind::ImportPath(_, _)
        | ExpressionKind::Super => {}
    }
}

/// Records the calls the assignment `lhs op rhs` makes: a compound one's
/// operator method ([`collect_operator_bodies`]), and those reaching the
/// place it writes ([`place_operands`]) and making its value.
fn collect_callees_assignment(
    lhs: &LeftHandSideExpression,
    op: AssignmentOp,
    rhs: &Expression,
    scope: &CallGraphScope<'_>,
    out: &mut Vec<FunctionId>,
) {
    if let Some(operator) = op.binary_op() {
        collect_operator_bodies((lhs.expression(), &operator, rhs), scope, out);
    }
    for operand in place_operands(lhs.expression()) {
        collect_callees_from_expr(operand, scope, out);
    }
    collect_callees_from_expr(rhs, scope, out);
}

/// Records the bodies the method `left op right` calls may run
/// ([`collect_operator_bodies`]), and the calls its operands make.
fn collect_callees_operator(
    written: (&Expression, &BinaryOp, &Expression),
    scope: &CallGraphScope<'_>,
    out: &mut Vec<FunctionId>,
) {
    collect_operator_bodies(written, scope, out);
    collect_callees_from_expr(written.0, scope, out);
    collect_callees_from_expr(written.2, scope, out);
}

/// Records the bodies the method `left op right` calls may run
/// ([`CallResolver::operator`]).
fn collect_operator_bodies(
    written: (&Expression, &BinaryOp, &Expression),
    scope: &CallGraphScope<'_>,
    out: &mut Vec<FunctionId>,
) {
    let operator = scope.resolver().operator(written);
    out.extend(operator.into_iter().flat_map(|call| call.method.bodies));
}

/// Records the function `name`, written as `expr`, resolved to, and the
/// `init` a class constructor runs, when it is one whose body is analysed.
fn collect_named_callee(
    expr: &Expression,
    name: &str,
    scope: &CallGraphScope<'_>,
    out: &mut Vec<FunctionId>,
) {
    let id = scope.resolver().function_named(expr, name);
    if scope.known.contains(&id) {
        out.push(id);
    }
    // A class constructor runs its `init`, whose summary says what the call
    // keeps ([`arguments_built_value_keeps`]).
    let init = constructor_init(expr, scope.type_defs).map(|(init, _)| init);
    out.extend(init.filter(|init| scope.known.contains(init)));
}

fn collect_callees_from_elems(
    elems: &[Expression],
    scope: &CallGraphScope<'_>,
    out: &mut Vec<FunctionId>,
) {
    for e in elems {
        collect_callees_from_expr(e, scope, out);
    }
}

fn collect_callees_from_pairs(
    pairs: &[(Expression, Expression)],
    scope: &CallGraphScope<'_>,
    out: &mut Vec<FunctionId>,
) {
    for (k, v) in pairs {
        collect_callees_from_expr(k, scope, out);
        collect_callees_from_expr(v, scope, out);
    }
}

/// The bodies the call `call_id` through `callee` may run, those a value of
/// a type it binds may run ([`collect_bound_type_bodies`]), and those the
/// calls its operands make may run.
fn collect_callees_call(
    (call_id, callee): (usize, &Expression),
    args: &[Expression],
    scope: &CallGraphScope<'_>,
    out: &mut Vec<FunctionId>,
) {
    collect_bound_type_bodies(call_id, callee, scope, out);
    let named = written_callee(callee);
    match &named.node {
        ExpressionKind::Identifier(name, _) => collect_named_callee(named, name, scope, out),
        ExpressionKind::Member(obj, method_expr) => {
            if let Some(method) = scope.resolver().method_call(obj, method_expr) {
                out.extend(method.bodies);
            }
            collect_callees_from_expr(obj, scope, out);
        }
        _ => {
            collect_callees_from_expr(callee, scope, out);
        }
    }
    for a in args {
        collect_callees_from_expr(a, scope, out);
    }
}

/// Every body a value of a type the call `call_id` binds may run for a
/// method its type declares. The body the call runs may hand an argument to
/// any method of a type parameter, and what the call keeps there is read off
/// the bound type's method ([`hand_off_keeps`]), so that method's summary is
/// computed before the caller's.
fn collect_bound_type_bodies(
    call_id: usize,
    callee: &Expression,
    scope: &CallGraphScope<'_>,
    out: &mut Vec<FunctionId>,
) {
    let facts = (scope.types, scope.type_defs);
    let bindings = call_bindings(call_id, callee, facts, scope.call_mappings);
    let resolver = scope.resolver();
    for bound in bindings.values() {
        let TypeKind::Custom(type_name, _) = &bound.kind else {
            continue;
        };
        for method in declared_method_names(type_name, scope.type_defs) {
            out.extend(resolver.method_on(type_name, method).bodies);
        }
    }
}

/// The names of the methods the type `type_name` declares.
fn declared_method_names<'d>(
    type_name: &str,
    type_defs: &'d HashMap<String, TypeDefinition>,
) -> Vec<&'d str> {
    let methods = match type_defs.get(type_name) {
        Some(TypeDefinition::Class(class)) => &class.methods,
        Some(TypeDefinition::Trait(definition)) => &definition.methods,
        Some(TypeDefinition::Enum(definition)) => &definition.methods,
        Some(TypeDefinition::Struct(_) | TypeDefinition::Generic(_) | TypeDefinition::Alias(_))
        | None => return Vec::new(),
    };
    methods.keys().map(String::as_str).collect()
}

/// Returns SCCs in topological order with leaf SCCs (no outgoing cross-SCC
/// edges) first.  This is the natural output order of Tarjan's algorithm.
fn tarjan_sccs(
    nodes: &[FunctionId],
    edges: &HashMap<FunctionId, Vec<FunctionId>>,
) -> Vec<Vec<FunctionId>> {
    let mut index = 0usize;
    let mut stack: Vec<FunctionId> = Vec::new();
    let mut on_stack: HashSet<FunctionId> = HashSet::new();
    let mut indices: HashMap<FunctionId, usize> = HashMap::new();
    let mut lowlinks: HashMap<FunctionId, usize> = HashMap::new();
    let mut sccs: Vec<Vec<FunctionId>> = Vec::new();

    for node in nodes {
        if !indices.contains_key(node) {
            tarjan_visit(
                node,
                edges,
                &mut index,
                &mut stack,
                &mut on_stack,
                &mut indices,
                &mut lowlinks,
                &mut sccs,
            );
        }
    }

    sccs
}

#[allow(clippy::too_many_arguments)]
fn tarjan_visit(
    v: &FunctionId,
    edges: &HashMap<FunctionId, Vec<FunctionId>>,
    index: &mut usize,
    stack: &mut Vec<FunctionId>,
    on_stack: &mut HashSet<FunctionId>,
    indices: &mut HashMap<FunctionId, usize>,
    lowlinks: &mut HashMap<FunctionId, usize>,
    sccs: &mut Vec<Vec<FunctionId>>,
) {
    indices.insert(v.clone(), *index);
    lowlinks.insert(v.clone(), *index);
    *index += 1;
    stack.push(v.clone());
    on_stack.insert(v.clone());

    let neighbors: Vec<FunctionId> = edges.get(v).cloned().unwrap_or_default();
    for w in &neighbors {
        if !indices.contains_key(w) {
            tarjan_visit(w, edges, index, stack, on_stack, indices, lowlinks, sccs);
            let w_low = lowlinks.get(w).copied();
            if let (Some(w_low), Some(v_low)) = (w_low, lowlinks.get_mut(v)) {
                *v_low = (*v_low).min(w_low);
            }
        } else if on_stack.contains(w) {
            let w_idx = indices.get(w).copied();
            if let (Some(w_idx), Some(v_low)) = (w_idx, lowlinks.get_mut(v)) {
                *v_low = (*v_low).min(w_idx);
            }
        }
    }

    if lowlinks.get(v) == indices.get(v) {
        let mut scc = Vec::new();
        while let Some(w) = stack.pop() {
            on_stack.remove(&w);
            let done = w == *v;
            scc.push(w);
            if done {
                break;
            }
        }
        sccs.push(scc);
    }
}

/// Computes the escape summary for a single function given the current state of
/// the summaries map (which may contain partial results for the same SCC).
///
/// A parameter escapes when the function keeps it, whichever way that is
/// spelled: it reaches the value the function returns (after `return`, or as
/// the tail expression a body declared to return a value ends on), it is
/// stored into a field or an element, or it is passed to a parameter the next
/// callee keeps.
///
/// Answers the summary with what the walk found of the function values the
/// body's locals hold.
fn compute_one_summary(
    def: &FunctionDef<'_>,
    facts: &ProgramFacts<'_>,
    summaries: &HashMap<FunctionId, EscapeSummary>,
) -> (EscapeSummary, FunctionReads) {
    let lent =
        (def.lent.iter()).map(|(name, lent)| (name.clone(), FunctionValue::Lent(lent.clone())));
    let mut flow = walk_body(def, facts, summaries, LocalScopes::holding(lent.collect()));
    let reads = std::mem::take(&mut flow.function_reads);
    (summary_of(flow), reads)
}

/// The escape summary of the lambda literal `lambda` handed to a call, its
/// parameters numbered from 0: each name in `enclosing`, a binding of the
/// scope creating it, holds a value whose body cannot be seen.
pub(crate) fn lambda_summary(
    lambda: &LambdaData,
    enclosing: impl IntoIterator<Item = String>,
    facts: &ProgramFacts<'_>,
    summaries: &HashMap<FunctionId, EscapeSummary>,
) -> EscapeSummary {
    let body = ClosureBody {
        params: &lambda.params,
        return_type: lambda.return_type.as_deref(),
        body: &lambda.body,
    };
    closure_summary(body, enclosing, facts, summaries)
}

/// The body of a closure: a lambda literal's, or that of a function declared
/// inside another.
#[derive(Clone, Copy)]
pub(crate) struct ClosureBody<'a> {
    pub(crate) params: &'a [Parameter],
    pub(crate) return_type: Option<&'a Expression>,
    pub(crate) body: &'a Statement,
}

/// The escape summary of `closure`, as [`lambda_summary`] computes a lambda
/// literal's, each place it keeps a parameter at recorded with its location.
pub(crate) fn closure_summary(
    closure: ClosureBody<'_>,
    enclosing: impl IntoIterator<Item = String>,
    facts: &ProgramFacts<'_>,
    summaries: &HashMap<FunctionId, EscapeSummary>,
) -> EscapeSummary {
    let def = FunctionDef {
        params: closure.params.to_vec(),
        body: closure.body,
        tails: returned_tails(closure.return_type, closure.body),
        located: true,
        lent: HashMap::new(),
    };
    let held = (enclosing.into_iter()).map(|name| (name, FunctionValue::Opaque));
    summary_of(walk_body(
        &def,
        facts,
        summaries,
        LocalScopes::holding(held.collect()),
    ))
}

/// What the walk of the body `def` describes, started with the locals
/// `scopes` holds in force, finds.
fn walk_body(
    def: &FunctionDef<'_>,
    facts: &ProgramFacts<'_>,
    summaries: &HashMap<FunctionId, EscapeSummary>,
    scopes: LocalScopes,
) -> ReturnFlow {
    let mut walk = EscapeWalk {
        params: &def.params,
        facts,
        summaries,
        tails: def.tails.iter().map(|tail| tail.id).collect(),
        scopes,
        located: def.located,
    };
    let mut flow = ReturnFlow::default();
    walk.statement(def.body, &mut flow);
    flow
}

/// The escape summary of a body whose walk found `flow`.
fn summary_of(flow: ReturnFlow) -> EscapeSummary {
    EscapeSummary {
        direct_escapes: flow.direct_escapes,
        conditional_escapes: vec![],
        return_aliases: flow.return_aliases,
        escape_next_hops: flow.kept_at.into_iter().collect(),
        parameter_method_hand_offs: flow.hand_offs,
    }
}

/// The values a function returns without `return`: the tail expressions its
/// body ends on, when its declaration names a return type
/// (`collect_tail_statements` decides tail position for the type checker
/// too). Escape analysis and the use-after-move check both read a function's
/// returned values here.
pub(crate) fn returned_tails<'b>(
    return_type: Option<&Expression>,
    body: &'b Statement,
) -> Vec<&'b Expression> {
    if !declares_a_value(return_type) {
        return Vec::new();
    }
    let mut tails = Vec::new();
    collect_tail_statements(body, &mut tails);
    (tails.into_iter())
        .filter_map(|tail| {
            if let StatementKind::Expression(value) = &tail.node {
                Some(value)
            } else {
                None
            }
        })
        .collect()
}

/// Whether a declaration's written return type names a value: a function
/// declared without one, or as returning `void`, ends on nothing it returns.
fn declares_a_value(return_type: Option<&Expression>) -> bool {
    return_type.is_some_and(|written| {
        !matches!(&written.node, ExpressionKind::Type(ty, _) if matches!(ty.kind, TypeKind::Void))
    })
}

/// What every summary of one program is computed against.
pub(crate) struct ProgramFacts<'a> {
    /// The type of every expression, by id.
    pub(crate) types: &'a HashMap<usize, Type>,
    /// Every type the program and its modules declare.
    pub(crate) type_defs: &'a HashMap<String, TypeDefinition>,
    /// The types that are resources, decided over `type_defs` at the
    /// program's instantiations.
    pub(crate) resources: &'a ResourceTypes,
    /// The function each free-function callee resolved to, by callee id.
    pub(crate) callees: &'a HashMap<usize, DeclaredFunction>,
    /// The module each top-level function declaration is made in, by
    /// statement id.
    pub(crate) modules: &'a HashMap<usize, ModuleId>,
    /// The identity each type declaration registers its type under, which
    /// a method's summary is keyed by.
    pub(crate) names: DeclaredNames<'a>,
    /// The methods handing back a place of their receiver.
    pub(crate) returned: &'a ReturnedPlaces,
    /// The methods taking a value out of their receiver.
    pub(crate) emptying: &'a super::emptying_methods::EmptyingMethods,
    /// The function-typed parameters each method lends its arguments
    /// through.
    pub(crate) lending: &'a LendingMethods,
    /// How each `for` statement walks its value, by statement id.
    pub(crate) iteration_plans: &'a IterationPlans,
    /// The type arguments each call to a generic body binds, by call id.
    pub(crate) call_mappings: &'a HashMap<usize, Vec<(String, Type)>>,
    /// The binding each identifier names, by the read's id
    /// ([`names_body_binding`]).
    pub(crate) reads: &'a HashMap<usize, ReadBinding>,
}

/// The function value a call is made through: a function-typed parameter,
/// a local holding a function value, a field holding one, or one an
/// expression computes.
pub(crate) struct CalledParameter<'e> {
    pub(crate) name: &'e str,
    /// The argument positions the body lends through it.
    pub(crate) lent: BTreeSet<ParamIndex>,
}

impl CalledParameter<'_> {
    /// Whether a call on `args` through the value, of type `callee`, leaves
    /// its caller the argument at `position`: one the body lends through the
    /// value, or one the type takes `out`, which no body may keep.
    fn borrows(&self, position: ParamIndex, callee: Option<&Type>, args: &[Expression]) -> bool {
        self.lent.contains(&position) || binds_out_position(callee, args, position)
    }
}

/// Whether the argument written `at`th of a call through a function value of
/// type `callee` binds a parameter that type declares `out`: the caller's
/// place, taken for the call and restored after it, so no body the value holds
/// keeps what it names.
pub(crate) fn binds_out_position(callee: Option<&Type>, args: &[Expression], at: usize) -> bool {
    let Some(TypeKind::Function(function)) = callee.map(|ty| &ty.kind) else {
        return false;
    };
    let names: Vec<&str> = (function.params.iter())
        .map(|param| param.name.as_str())
        .collect();
    (bind_arguments_to_parameters(args, &names).get(at))
        .and_then(|&(position, _)| function.params.get(position))
        .is_some_and(|param| param.is_out)
}

/// The locals of a body, by scope: a name declared in a scope is dropped when
/// the scope ends, and a local of an enclosing scope rebound inside it may
/// name, after it, what it named before or what it was rebound to.
#[derive(Default)]
struct LocalScopes {
    locals: Locals,
    /// The locals holding a function value, each with the body a call
    /// through it runs.
    function_values: FunctionValues,
    /// For each open scope, the locals in force where it opened and the
    /// names it declares.
    open: Vec<(Locals, FunctionValues, HashSet<String>)>,
}

impl LocalScopes {
    /// The scopes of a body that starts with the function values `held`
    /// in force, which a lambda's body reads from the scope creating it.
    fn holding(function_values: FunctionValues) -> Self {
        Self {
            function_values,
            ..Self::default()
        }
    }

    fn enter(&mut self) {
        let opened = (self.locals.clone(), self.function_values.clone());
        self.open.push((opened.0, opened.1, HashSet::new()));
    }

    /// Ends the innermost scope. A local of an enclosing scope holding a
    /// function value the scope rebound holds, after it, a value the walk
    /// cannot resolve to one body.
    fn exit(&mut self) {
        let Some((mut outer, mut outer_values, declared)) = self.open.pop() else {
            return;
        };
        for (name, named) in std::mem::take(&mut self.locals) {
            if declared.contains(&name) {
                continue;
            }
            if let Some(before) = outer.get_mut(&name) {
                before.extend(named);
            }
        }
        for (name, value) in std::mem::take(&mut self.function_values) {
            let is_outer = outer.contains_key(&name) || outer_values.contains_key(&name);
            if declared.contains(&name) || !is_outer || outer_values.get(&name) == Some(&value) {
                continue;
            }
            outer_values.insert(name, FunctionValue::Opaque);
        }
        self.locals = outer;
        self.function_values = outer_values;
    }

    /// Declares `name` in the innermost scope, naming `named`, and holding
    /// the function value `value`, if it holds one.
    fn declare(&mut self, name: &str, named: BTreeSet<ParamIndex>, value: Option<FunctionValue>) {
        if let Some((_, _, declared)) = self.open.last_mut() {
            declared.insert(name.to_string());
        }
        self.locals.insert(name.to_string(), named);
        match value {
            Some(value) => self.function_values.insert(name.to_string(), value),
            None => self.function_values.remove(name),
        };
    }

    /// Rebinds the local `name`, which names `named` from here on. A
    /// rebound local holds no one body a call through it runs, whether or
    /// not it was declared with a value. Answers the function value it held
    /// before.
    fn rebind(&mut self, name: &str, named: BTreeSet<ParamIndex>) -> Option<FunctionValue> {
        let current = self.locals.get_mut(name)?;
        *current = named;
        (self.function_values).insert(name.to_string(), FunctionValue::Opaque)
    }

    /// What the locals name and hold where the walk is.
    fn snapshot(&self) -> (Locals, FunctionValues) {
        (self.locals.clone(), self.function_values.clone())
    }
}

/// One function body's walk for the places its parameters escape to.
struct EscapeWalk<'a> {
    params: &'a [Parameter],
    facts: &'a ProgramFacts<'a>,
    summaries: &'a HashMap<FunctionId, EscapeSummary>,
    /// The ids of the tail expressions the function returns.
    tails: HashSet<usize>,
    scopes: LocalScopes,
    /// Whether the body is written in the file the program being checked is,
    /// so a report can point at the places it keeps a parameter.
    located: bool,
}

impl<'a> EscapeWalk<'a> {
    /// The value-flow rule for an expression the function hands back.
    fn analyzer(&self) -> ReturnFlowAnalyzer<'_> {
        self.analyzer_at(Keeping::Returned, None)
    }

    /// The value-flow rule for a value `keeping` keeps, at `span`.
    fn analyzer_at(&self, keeping: Keeping, span: Option<Span>) -> ReturnFlowAnalyzer<'_> {
        ReturnFlowAnalyzer {
            params: self.params,
            locals: &self.scopes.locals,
            function_values: &self.scopes.function_values,
            callees: self.facts.callees,
            reads: self.facts.reads,
            types: self.facts.types,
            type_definitions: self.facts.type_defs,
            resources: self.facts.resources,
            escape_summaries: self.summaries,
            keeping,
            at: span.filter(|_| self.located),
            wrapped: Cell::new(false),
            captured: Cell::new(false),
        }
    }

    /// The parameters the local `name` bound to `value` names: those the
    /// value may be — through a conditional, a match, a block, a cast or a
    /// call handing an argument back — by the rule [`Self::naming_analyzer`]
    /// chooses.
    fn named_by(&self, value: &Expression, name: &str) -> BTreeSet<ParamIndex> {
        let mut flow = ReturnFlow::default();
        self.naming_analyzer(value, name)
            .classify(value, true, &mut flow);
        flow.return_aliases
    }

    /// The value-flow rule that finds the bindings a local `name` bound to
    /// `value` names. A part read out of a binding (`t.name`) is a value of
    /// its own, so a local holding one names only the bindings it takes
    /// whole — unless the part holds a resource, which a place it is read
    /// out of keeps funding while the local holds it.
    fn naming_analyzer(&self, value: &Expression, name: &str) -> ReturnFlowAnalyzer<'_> {
        let holds_a_resource = (self.facts.types.get(&value.id))
            .is_some_and(|ty| self.facts.resources.holds(&ty.kind));
        if holds_a_resource {
            return self.analyzer();
        }
        let hop = EscapeNextHop::Bound {
            name: name.to_string(),
        };
        self.analyzer_at(Keeping::Bound(hop), None)
    }

    /// The body a call through a local bound to `value` runs, when `value`
    /// is a function value ([`CallResolver::value`]): what a local it names
    /// holds, a function it names, a lambda literal, or one the walk cannot
    /// resolve to one body ([`FunctionValue::Opaque`]). A parameter, or a
    /// local holding no known function, is a value the caller supplied.
    ///
    /// What the walk of a lambda literal's body finds of the function
    /// values its reads hold is recorded in `flow`, the body creating it.
    fn function_value(&self, value: &Expression, flow: &mut ReturnFlow) -> Option<FunctionValue> {
        let ty = self.facts.types.get(&value.id)?;
        if !matches!(ty.kind, TypeKind::Function(_)) {
            return None;
        }
        let analyzer = self.analyzer();
        let held = match analyzer
            .resolver()
            .value(value, |name| analyzer.is_bound((name, value)))
        {
            ValueTarget::Bound(name) => {
                (self.scopes.function_values.get(name).cloned()).unwrap_or(FunctionValue::Opaque)
            }
            ValueTarget::Function(function) => self.known_function(function, value),
            ValueTarget::Lambda(lambda) => {
                let (summary, reads) = self.lambda_summary(lambda);
                flow.function_reads.absorb(reads);
                FunctionValue::Lambda(Rc::new(HeldLambda {
                    literal: value.id,
                    lambda: lambda.clone(),
                    captured: captured_bindings(lambda, &|read| analyzer.is_bound(read)),
                    summary,
                }))
            }
            ValueTarget::Opaque => FunctionValue::Opaque,
        };
        Some(held)
    }

    /// The function value `named` names, `function`: the function, when it
    /// is one the program declares or one with a summary; otherwise a value
    /// whose body the walk cannot see.
    fn known_function(&self, function: FunctionId, named: &Expression) -> FunctionValue {
        let is_known =
            matches!(function, FunctionId::Declared(_)) || self.summaries.contains_key(&function);
        if is_known {
            FunctionValue::Named(function, Rc::new(named.clone()))
        } else {
            FunctionValue::Opaque
        }
    }

    /// The escape summary of the lambda literal `lambda`'s body, its
    /// parameters numbered from 0. A name its body calls that it does not
    /// bind is read in the scope creating it: a function value a local
    /// there holds runs what the local holds, and any other local or
    /// parameter there is a value this walk cannot see into.
    ///
    /// Answers the summary with what the walk of the body found of the
    /// function values its reads hold, captured locals included: a closure
    /// holds a copy of each value it captures, taken where it is created.
    fn lambda_summary(&self, lambda: &LambdaData) -> (EscapeSummary, FunctionReads) {
        let enclosing = (self.params.iter().map(|param| param.name.as_str()))
            .chain(self.scopes.locals.keys().map(String::as_str))
            .map(|name| (name.to_string(), FunctionValue::Opaque));
        let mut held: FunctionValues = enclosing.collect();
        held.extend(self.scopes.function_values.clone());
        for param in &lambda.params {
            held.remove(&param.name);
        }
        let def = FunctionDef {
            params: lambda.params.clone(),
            body: &lambda.body,
            tails: returned_tails(lambda.return_type.as_deref(), &lambda.body),
            located: self.located,
            lent: HashMap::new(),
        };
        let mut flow = walk_body(&def, self.facts, self.summaries, LocalScopes::holding(held));
        let reads = std::mem::take(&mut flow.function_reads);
        (summary_of(flow), reads)
    }

    /// Records every parameter the `value` returned at `span` holds.
    fn returned(&self, value: &Expression, span: Span, flow: &mut ReturnFlow) {
        (self.analyzer_at(Keeping::Returned, Some(span))).classify(value, true, flow);
    }

    /// Records every parameter the `value` stored at `span` holds: the place
    /// it is stored in keeps it, by `hop`. A store is not the return value, so
    /// it aliases nothing the caller receives.
    fn stored(&self, value: &Expression, hop: EscapeNextHop, span: Span, flow: &mut ReturnFlow) {
        let mut held = ReturnFlow::default();
        (self.analyzer_at(Keeping::Stored(hop), Some(span))).classify(value, true, &mut held);
        flow.keep_all(held);
    }

    /// Records every parameter the local `name`, given `value` at `span`,
    /// holds: each binding `value` may be — a parameter, a local naming one,
    /// a payload matched out of one — through a conditional, a match, a
    /// block, a cast or a call handing an argument back, which the local
    /// takes whole. A part read out of a binding (`t.name`) is a value of
    /// its own, and keeps nothing.
    fn bound(&self, value: &Expression, name: &str, span: Span, flow: &mut ReturnFlow) {
        let hop = EscapeNextHop::Bound {
            name: name.to_string(),
        };
        let mut held = ReturnFlow::default();
        (self.analyzer_at(Keeping::Bound(hop), Some(span))).classify(value, true, &mut held);
        flow.keep_all(held);
    }

    fn statement(&mut self, stmt: &Statement, flow: &mut ReturnFlow) {
        match &stmt.node {
            StatementKind::Return(Some(e)) => {
                self.returned(e, stmt.span, flow);
                self.expression(e, flow);
            }
            StatementKind::Block(stmts) => self.scoped(|walk| walk.statements(stmts, flow)),
            StatementKind::Expression(e) => {
                if self.tails.contains(&e.id) {
                    self.returned(e, e.span, flow);
                }
                self.expression(e, flow);
            }
            StatementKind::Variable(decls, _) => {
                for decl in decls {
                    let init = decl.initializer.as_ref();
                    let named = init.map(|init| {
                        self.expression(init, flow);
                        self.bound(init, &decl.name, stmt.span, flow);
                        self.named_by(init, &decl.name)
                    });
                    let value = init.and_then(|init| self.function_value(init, flow));
                    self.scopes
                        .declare(&decl.name, named.unwrap_or_default(), value);
                }
            }
            StatementKind::If(cond, then, else_, _) => {
                self.expression(cond, flow);
                self.statement(then, flow);
                if let Some(e) = else_ {
                    self.statement(e, flow);
                }
            }
            StatementKind::While(cond, body, _) => {
                self.looped(HashSet::new(), flow, |walk, flow| {
                    walk.expression(cond, flow);
                    walk.statement(body, flow);
                })
            }
            StatementKind::For(decls, iter, body) => {
                self.expression(iter, flow);
                self.keep_walked(stmt.id, iter, flow);
                self.keep_stepped_start(iter, flow);
                let names = decls.iter().map(|decl| decl.name.clone()).collect();
                self.looped(names, flow, |walk, flow| walk.statement(body, flow));
            }
            StatementKind::GpuFrame(decls, iter, body)
            | StatementKind::Forall {
                vars: decls,
                iterable: iter,
                body,
                ..
            } => {
                self.expression(iter, flow);
                let names = decls.iter().map(|decl| decl.name.clone()).collect();
                self.looped(names, flow, |walk, flow| walk.statement(body, flow));
            }
            StatementKind::GpuFrameBlock(block) => self.statement(block, flow),
            StatementKind::FunctionDeclaration(nested) => {
                if let Some(body) = nested.body.as_deref() {
                    self.capture(collect_free_identifiers(body), flow);
                }
            }
            StatementKind::Return(None)
            | StatementKind::Break
            | StatementKind::Continue
            | StatementKind::Empty
            | StatementKind::Use(_, _)
            | StatementKind::Type(_, _)
            | StatementKind::Enum(..)
            | StatementKind::Struct(..)
            | StatementKind::Class(_)
            | StatementKind::Trait(..)
            | StatementKind::RuntimeFunctionDeclaration(..)
            | StatementKind::IntrinsicFunctionDeclaration(..) => {}
        }
    }

    fn statements(&mut self, stmts: &[Statement], flow: &mut ReturnFlow) {
        for s in stmts {
            self.statement(s, flow);
        }
    }

    /// Walks a loop body, binding `names`, until a pass rebinds no local to
    /// a parameter it did not already name: each pass starts with the locals
    /// the last one may have left. The names a local may hold only grow and
    /// are bounded by the parameters, so the walk ends.
    fn looped(
        &mut self,
        names: HashSet<String>,
        flow: &mut ReturnFlow,
        mut pass: impl FnMut(&mut Self, &mut ReturnFlow),
    ) {
        loop {
            let before = self.scopes.snapshot();
            self.scoped_with(names.clone(), |walk| pass(walk, flow));
            if self.scopes.snapshot() == before {
                return;
            }
        }
    }

    /// Walks `inner` in a scope of its own.
    fn scoped(&mut self, inner: impl FnOnce(&mut Self)) {
        self.scoped_with(HashSet::new(), inner);
    }

    /// Walks `inner` in a scope of its own that binds `names`, each naming
    /// no parameter: a binding of a parameter's name hides the parameter.
    /// A name a pattern or a loop binds holds a value read out of another,
    /// so a call through one that is a function value cannot be resolved to
    /// one body ([`FunctionValue::Opaque`]).
    fn scoped_with(&mut self, names: HashSet<String>, inner: impl FnOnce(&mut Self)) {
        self.scoped_naming(names, &BTreeSet::new(), inner);
    }

    /// [`Self::scoped_with`], each of `names` naming the parameters `named`.
    fn scoped_naming(
        &mut self,
        names: HashSet<String>,
        named: &BTreeSet<ParamIndex>,
        inner: impl FnOnce(&mut Self),
    ) {
        self.scopes.enter();
        for name in &names {
            let value = Some(FunctionValue::Opaque);
            self.scopes.declare(name, named.clone(), value);
        }
        inner(self);
        self.scopes.exit();
    }

    /// Walks an expression for the calls that keep a parameter, the stores
    /// that hold one and the values built of one. A value the function hands
    /// back, after `return` or as a tail, is walked here as any other is,
    /// beside [`Self::returned`], which records only what handing it back
    /// keeps; a parameter both find is recorded once, at the first place.
    fn expression(&mut self, expr: &Expression, flow: &mut ReturnFlow) {
        match &expr.node {
            ExpressionKind::Call(callee, args) => {
                self.call((expr.id, callee), args, expr.span, flow)
            }
            ExpressionKind::Assignment(lhs, op, rhs) => {
                self.assignment(lhs, *op, rhs, expr.span, flow)
            }
            ExpressionKind::Binary(l, op, r) => {
                self.keep_operands((l, op, r), expr.span, flow);
                self.expression(l, flow);
                self.expression(r, flow);
            }
            ExpressionKind::Logical(l, _, r) => {
                self.expression(l, flow);
                self.expression(r, flow);
            }
            ExpressionKind::Unary(_, e)
            | ExpressionKind::Guard(_, e)
            | ExpressionKind::Member(e, _)
            | ExpressionKind::NamedArgument(_, e)
            | ExpressionKind::Cast(e, _) => self.expression(e, flow),
            ExpressionKind::Index(obj, idx) => {
                self.expression(obj, flow);
                self.expression(idx, flow);
            }
            ExpressionKind::Conditional(then, cond, else_, _) => {
                self.expression(cond, flow);
                self.expression(then, flow);
                self.optional(else_.as_deref(), flow);
            }
            ExpressionKind::Range(start, end, _) => {
                self.expression(start, flow);
                self.optional(end.as_deref(), flow);
            }
            ExpressionKind::Block(stmts, last) => self.scoped(|walk| {
                walk.statements(stmts, flow);
                walk.expression(last, flow);
            }),
            ExpressionKind::Match(scrutinee, branches) => {
                self.match_arms(scrutinee, branches, flow)
            }
            ExpressionKind::FormattedString(elems, _) => self.each(elems, flow),
            ExpressionKind::List(elems)
            | ExpressionKind::Set(elems)
            | ExpressionKind::Tuple(elems)
            | ExpressionKind::Array(elems, _)
            | ExpressionKind::EnumValue(_, elems) => {
                self.stored(expr, EscapeNextHop::Built, expr.span, flow);
                self.each(elems, flow);
            }
            ExpressionKind::Map(pairs) => {
                self.stored(expr, EscapeNextHop::Built, expr.span, flow);
                for (k, v) in pairs {
                    self.expression(k, flow);
                    self.expression(v, flow);
                }
            }
            // A closure holds what it captures, wherever it goes.
            ExpressionKind::Lambda(lambda) => {
                self.capture(collect_lambda_captures(lambda), flow);
                self.stored(expr, EscapeNextHop::Built, expr.span, flow)
            }
            ExpressionKind::Identifier(name, _) => {
                flow.hold(expr, self.analyzer().held_by((name, expr)))
            }
            ExpressionKind::Literal(_)
            | ExpressionKind::Type(_, _)
            | ExpressionKind::GenericType(_, _, _)
            | ExpressionKind::TypeDeclaration(_, _, _, _)
            | ExpressionKind::StructMember(_, _)
            | ExpressionKind::ImportPath(_, _)
            | ExpressionKind::Super => {}
        }
    }

    fn optional(&mut self, expr: Option<&Expression>, flow: &mut ReturnFlow) {
        if let Some(e) = expr {
            self.expression(e, flow);
        }
    }

    fn each(&mut self, exprs: &[Expression], flow: &mut ReturnFlow) {
        for e in exprs {
            self.expression(e, flow);
        }
    }

    /// Each arm is a scope binding what its patterns bind. A payload bound
    /// out of a binding is part of it, so it names what the binding names:
    /// a body keeping the payload keeps the parameter it was matched out of.
    fn match_arms(
        &mut self,
        scrutinee: &Expression,
        branches: &[crate::ast::MatchBranch],
        flow: &mut ReturnFlow,
    ) {
        self.expression(scrutinee, flow);
        let named = match named_binding(scrutinee) {
            Some(name) => self.named_by(scrutinee, name),
            None => BTreeSet::new(),
        };
        for branch in branches {
            let mut names = HashSet::new();
            for pattern in &branch.patterns {
                collect_pattern_bindings(pattern, &mut names);
            }
            self.scoped_naming(names, &named, |walk| {
                walk.optional(branch.guard.as_deref(), flow);
                walk.statement(&branch.body, flow);
            });
        }
    }

    /// A parameter passed at a position the callee keeps is kept: a free
    /// function's or a method's, as its summary says, a function value's a
    /// local holds, as the summary of the body it runs says, and every
    /// position of a call through a function value this body cannot see
    /// into. A method's receiver is position 0 of its summary, `super`
    /// included. A closure passed straight to a call is lent to it unless
    /// the call keeps it.
    fn call(
        &mut self,
        (call_id, callee): (usize, &Expression),
        args: &[Expression],
        span: Span,
        flow: &mut ReturnFlow,
    ) {
        self.keep_passed((call_id, callee), args, span, flow);
        self.expression(callee, flow);
        for arg in args {
            if let ExpressionKind::Lambda(lambda) = &argument_value(arg).node {
                self.capture(collect_lambda_captures(lambda), flow);
            } else {
                self.expression(arg, flow);
            }
        }
        self.record_lent_reads(callee, args, flow);
    }

    /// Records each local read `args` passes straight to a lending
    /// parameter of the method `callee` calls, with the positions that
    /// parameter lends at run time, which lowering reads at the call too
    /// ([`super::TypeChecker::parameters_lent_at_run_time`]). A call naming
    /// an argument records none: its arguments need not stand in parameter
    /// order.
    fn record_lent_reads(&self, callee: &Expression, args: &[Expression], flow: &mut ReturnFlow) {
        let ExpressionKind::Member(receiver, method) = &written_callee(callee).node else {
            return;
        };
        let Some((type_name, method)) = method_call_target(receiver, method, self.facts.types)
        else {
            return;
        };
        let is_named = |arg: &Expression| matches!(arg.node, ExpressionKind::NamedArgument(..));
        if args.iter().any(is_named) {
            return;
        }
        let lending =
            (self.facts.lending).lent_on_receiver(self.facts.type_defs, type_name, method);
        for (position, lent) in lending {
            let read = args.get(position);
            if let Some(read) =
                read.filter(|arg| matches!(arg.node, ExpressionKind::Identifier(..)))
            {
                flow.function_reads.lent.insert(read.id, lent);
            }
        }
    }

    /// Records that a closure or a nested function capturing the names
    /// `captured` holds a copy of each lambda a local among them holds.
    fn capture(&self, captured: HashSet<String>, flow: &mut ReturnFlow) {
        for name in &captured {
            flow.function_reads
                .escape(self.scopes.function_values.get(name));
        }
    }

    /// Records what each position the callee keeps holds, at the call's
    /// `span`, read at the types the call `call_id` binds
    /// ([`Self::summary_at_call`]); the value a constructor builds holds
    /// what it keeps, and a hand-off of its `init` the call binds to a type
    /// parameter of this body is this body's own
    /// ([`Self::relay_init_hand_offs`]).
    fn keep_passed(
        &self,
        (call_id, callee): (usize, &Expression),
        args: &[Expression],
        span: Span,
        flow: &mut ReturnFlow,
    ) {
        let analyzer = self.analyzer();
        if let Some(kept) = analyzer.arguments_built_value_keeps(callee, args) {
            for (arg, _) in args.iter().zip(kept).filter(|(_, keeps)| *keeps) {
                self.stored(arg, EscapeNextHop::Built, span, flow);
            }
            self.relay_init_hand_offs(callee, args, span, flow);
            return;
        }
        let target = analyzer.target(callee);
        if let Some(called) = analyzer.called_value(&target) {
            let hop = EscapeNextHop::DynamicFn {
                fn_name: called.name.to_string(),
            };
            let callee_type = self.facts.types.get(&callee.id);
            let kept =
                (args.iter().enumerate()).filter(|&(at, _)| !called.borrows(at, callee_type, args));
            for (_, arg) in kept {
                self.stored(arg, hop.clone(), span, flow);
            }
            return;
        }
        let receiver = target.handed_receiver(callee);
        let positions: Vec<&Expression> = receiver.into_iter().chain(args).collect();
        if let CallTarget::ParameterMethod(type_parameter, method) = target {
            self.hand_operands_on((type_parameter, method), &positions, span, flow);
            return;
        }
        let (Some(hop_callee), Some(summary)) = (
            analyzer.hop_callee(&target),
            analyzer.summary(&target, callee),
        ) else {
            return;
        };
        let call = (call_id, callee, positions.as_slice());
        let summary = self.summary_at_call(summary, call, span, flow);
        self.keep_positions(positions, (&hop_callee, &summary), span, flow);
    }

    /// `summary`, of the body the call `call_id` through `callee` runs, at
    /// the types the call binds ([`hand_off_keeps::summary_at_call`]). A
    /// hand-off the call binds to a type parameter of this body is this
    /// body's own, of each parameter the operand at its position names, at
    /// the call's `span` ([`Self::relay_hand_offs`]). `positions` are the
    /// call's operands, the receiver first.
    fn summary_at_call(
        &self,
        summary: EscapeSummary,
        (call_id, callee, positions): (usize, &Expression, &[&Expression]),
        span: Span,
        flow: &mut ReturnFlow,
    ) -> EscapeSummary {
        if summary.parameter_method_hand_offs.is_empty() {
            return summary;
        }
        let facts = (self.facts.types, self.facts.type_defs);
        let bindings = call_bindings(call_id, callee, facts, self.facts.call_mappings);
        let operand = |position: usize| positions.get(position).copied();
        self.relay_hand_offs(&summary, &bindings, operand, span, flow);
        let resolver = self.analyzer().resolver();
        hand_off_keeps::summary_at_call(summary, &bindings, &resolver, self.summaries)
    }

    /// Records each hand-off of the `init` a constructor call through
    /// `callee` runs that the call binds to a type parameter of this body as
    /// this body's own ([`Self::relay_hand_offs`]), at the types the built
    /// class gives the class declaring that `init`
    /// ([`hand_off_keeps::constructor_bindings`]), the ones the arguments it
    /// keeps were read at. The instance is the `init`'s position 0, so an
    /// argument passed to its parameter `i` is at position `i + 1`.
    fn relay_init_hand_offs(
        &self,
        callee: &Expression,
        args: &[Expression],
        span: Span,
        flow: &mut ReturnFlow,
    ) {
        let type_defs = self.facts.type_defs;
        let Some((init, params)) = constructor_init(callee, type_defs) else {
            return;
        };
        let Some(summary) = self.summaries.get(&init) else {
            return;
        };
        if summary.parameter_method_hand_offs.is_empty() {
            return;
        }
        let built = hand_off_keeps::constructor_bindings(callee, (self.facts.types, type_defs));
        let bindings = built.unwrap_or_default();
        let operand = |position: usize| init_operand(args, params, position.checked_sub(1)?);
        self.relay_hand_offs(summary, &bindings, operand, span, flow);
    }

    /// Records each hand-off of `summary` that a call binding `bindings`
    /// binds to a type parameter of this body as this body's own, of each
    /// parameter the operand `operand` gives at its position names, at the
    /// call's `span` ([`HandOffAt::Relayed`]).
    fn relay_hand_offs<'e>(
        &self,
        summary: &EscapeSummary,
        bindings: &hand_off_keeps::TypeBindings,
        operand: impl Fn(usize) -> Option<&'e Expression>,
        span: Span,
        flow: &mut ReturnFlow,
    ) {
        let analyzer = self.analyzer();
        let resolver = analyzer.resolver();
        for hand_off in &summary.parameter_method_hand_offs {
            let at = hand_off_at(hand_off, bindings, &resolver, self.summaries);
            let (HandOffAt::Relayed(type_parameter), Some(passed)) = (at, operand(hand_off.param))
            else {
                continue;
            };
            for param in analyzer.handed_params(passed) {
                flow.hand_off(ParameterMethodHandOff {
                    param,
                    type_parameter: type_parameter.clone(),
                    method: hand_off.method.clone(),
                    operand: hand_off.operand,
                    span: self.located.then_some(span),
                });
            }
        }
    }

    /// Records what each operand of `left op right` the method the operator
    /// calls keeps holds ([`CallResolver::operator`]), at the operator's
    /// `span`, as the written call does.
    fn keep_operands(
        &self,
        written: (&Expression, &BinaryOp, &Expression),
        span: Span,
        flow: &mut ReturnFlow,
    ) {
        let resolver = self.analyzer().resolver();
        let Some(call) = resolver.operator(written) else {
            if let Some((called, operands)) = resolver.parameter_operator(written) {
                self.hand_operands_on(called, &operands, span, flow);
            }
            return;
        };
        let Some(summary) = joined_summary(&call.method.bodies, self.summaries) else {
            return;
        };
        let callee = HopCallee::Method(&call.method);
        self.keep_positions(call.operands, (&callee, &summary), span, flow);
    }

    /// Records the value the `for` statement `statement` walks as held when
    /// the `iterator()` the loop calls on it keeps its receiver
    /// ([`CallResolver::loop_iterator`]), as `iterable.iterator()` written
    /// would, or when the `length()` or `element_at()` a loop walking it by
    /// position calls on it does ([`CallResolver::loop_positional`]).
    fn keep_walked(&self, statement: usize, iter: &Expression, flow: &mut ReturnFlow) {
        let plan = self.facts.iteration_plans.get(&statement);
        let resolver = self.analyzer().resolver();
        let walked = resolver.loop_iterator(plan, iter);
        self.keep_loop_receiver(walked, iter.span, flow);
        for called in resolver.loop_positional(plan, iter).into_iter().flatten() {
            self.keep_loop_receiver(Some(called), iter.span, flow);
        }
    }

    /// Records the start of the range a `for` statement writes, `iter`, as
    /// held when the `successor()` the loop calls on its variable keeps its
    /// receiver ([`CallResolver::range_successor`]), as `start.successor()`
    /// written would. A start of one of the body's type parameters is
    /// handed to that parameter's `successor()` as its receiver, as the
    /// written call is ([`Self::hand_operands_on`]).
    fn keep_stepped_start(&self, iter: &Expression, flow: &mut ReturnFlow) {
        let Some(start) = stepped_range_start(iter) else {
            return;
        };
        if let Some(TypeKind::Generic(type_parameter, _)) =
            self.facts.types.get(&start.id).map(|ty| &ty.kind)
        {
            let called = (type_parameter.as_str(), SUCCESSOR_METHOD_NAME);
            self.hand_operands_on(called, &[start], iter.span, flow);
            return;
        }
        let stepped = self.analyzer().resolver().range_successor(iter);
        self.keep_loop_receiver(stepped, iter.span, flow);
    }

    /// Records what the receiver of a call a loop makes, `called`, holds
    /// when the method keeps its receiver, at the loop header's `span`.
    fn keep_loop_receiver(
        &self,
        called: Option<(MethodTargets<'_>, &Expression)>,
        span: Span,
        flow: &mut ReturnFlow,
    ) {
        let Some((method, receiver)) = called else {
            return;
        };
        let Some(summary) = joined_summary(&method.bodies, self.summaries) else {
            return;
        };
        let callee = HopCallee::Method(&method);
        self.keep_positions([receiver], (&callee, &summary), span, flow);
    }

    /// Records what each operand a call to `callee` passes holds, in
    /// position order with the receiver first, where `summary` keeps the
    /// position: the call keeps it, at `span`.
    fn keep_positions<'e>(
        &self,
        positions: impl IntoIterator<Item = &'e Expression>,
        (callee, summary): (&HopCallee<'_>, &EscapeSummary),
        span: Span,
        flow: &mut ReturnFlow,
    ) {
        let positions = positions.into_iter().enumerate();
        for (slot, passed) in positions.filter(|(slot, _)| summary.directly_escapes(*slot)) {
            let hop = EscapeNextHop::Call {
                callee: callee.label(slot, self.summaries),
                param_slot: slot,
            };
            self.stored(passed, hop, span, flow);
        }
    }

    /// Records each parameter a call of `method` on a value of the body's
    /// type parameter `type_parameter` is handed, at the operand position it
    /// is handed at, at `span` ([`ParameterMethodHandOff`]). `positions` are
    /// the call's operands, the receiver first.
    fn hand_operands_on(
        &self,
        (type_parameter, method): (&str, &str),
        positions: &[&Expression],
        span: Span,
        flow: &mut ReturnFlow,
    ) {
        let analyzer = self.analyzer();
        for (operand, passed) in positions.iter().enumerate() {
            for param in analyzer.handed_params(passed) {
                flow.hand_off(ParameterMethodHandOff {
                    param,
                    type_parameter: type_parameter.to_string(),
                    method: method.to_string(),
                    operand,
                    span: self.located.then_some(span),
                });
            }
        }
    }

    /// The assignment `lhs op rhs`: a plain or a compound store, then what
    /// reaching the place it writes computes, as lowering evaluates them
    /// after the value: a call in `xs[f(p)] = v` keeps what `f` keeps, as
    /// written anywhere else ([`place_operands`]).
    fn assignment(
        &mut self,
        lhs: &LeftHandSideExpression,
        op: AssignmentOp,
        rhs: &Expression,
        span: Span,
        flow: &mut ReturnFlow,
    ) {
        match op.binary_op() {
            Some(operator) => self.compound_assignment(lhs, &operator, rhs, span, flow),
            None => self.plain_assignment(lhs, rhs, span, flow),
        }
        for operand in place_operands(lhs.expression()) {
            self.expression(operand, flow);
        }
    }

    /// A value assigned into a field or an element is held by the place it
    /// is stored in. A local assigned a new value names what that value
    /// names from then on, and holds it when the value is a binding, as a
    /// local declared with it does.
    ///
    /// The store is recorded before the value's own parts are walked, so it
    /// is the first place a parameter stored whole is kept.
    fn plain_assignment(
        &mut self,
        lhs: &LeftHandSideExpression,
        rhs: &Expression,
        span: Span,
        flow: &mut ReturnFlow,
    ) {
        match lhs {
            LeftHandSideExpression::Member(member) => {
                self.stored(rhs, stored_field(member), span, flow);
            }
            LeftHandSideExpression::Index(_) => {
                self.stored(rhs, EscapeNextHop::ElementStore, span, flow);
            }
            LeftHandSideExpression::Identifier(_) => {}
        }
        self.expression(rhs, flow);
        if let LeftHandSideExpression::Identifier(target) = lhs {
            if let ExpressionKind::Identifier(name, _) = &target.node {
                self.bound(rhs, name, span, flow);
                let named = self.named_by(rhs, name);
                let held = self.scopes.rebind(name, named);
                flow.function_reads.escape(held.as_ref());
            }
        }
    }
}

impl EscapeWalk<'_> {
    /// `target op= value` stores what `target op value` makes into the
    /// target: the operator's method call keeps what its summary keeps, as
    /// the written operator's does ([`Self::keep_operands`]), and the value
    /// the call hands back is held by the target, a field or an element, as
    /// a value assigned there is, or named by the local the target is.
    fn compound_assignment(
        &mut self,
        lhs: &LeftHandSideExpression,
        operator: &BinaryOp,
        value: &Expression,
        span: Span,
        flow: &mut ReturnFlow,
    ) {
        let target = lhs.expression();
        let written = (target, operator, value);
        self.keep_operands(written, span, flow);
        self.expression(value, flow);
        let hop = match lhs {
            LeftHandSideExpression::Member(member) => stored_field(member),
            LeftHandSideExpression::Index(_) => EscapeNextHop::ElementStore,
            LeftHandSideExpression::Identifier(_) => {
                let ExpressionKind::Identifier(name, _) = &target.node else {
                    return;
                };
                let hop = EscapeNextHop::Bound { name: name.clone() };
                self.combined(written, Keeping::Bound(hop), span, flow);
                let named = self.named_by_combination(written, name);
                let held = self.scopes.rebind(name, named);
                return flow.function_reads.escape(held.as_ref());
            }
        };
        self.combined(written, Keeping::Stored(hop), span, flow);
    }

    /// Records every parameter the value `written` makes, an operator's
    /// method call, holds once `keeping` keeps it at `span`
    /// ([`ReturnFlowAnalyzer::classify_operator`]).
    fn combined(
        &self,
        written: (&Expression, &BinaryOp, &Expression),
        keeping: Keeping,
        span: Span,
        flow: &mut ReturnFlow,
    ) {
        let mut held = ReturnFlow::default();
        (self.analyzer_at(keeping, Some(span))).classify_operator(written, true, &mut held);
        flow.keep_all(held);
    }

    /// The bindings the local `name` names once it holds the value
    /// `written` makes, as [`Self::named_by`] finds for a written value.
    fn named_by_combination(
        &self,
        written: (&Expression, &BinaryOp, &Expression),
        name: &str,
    ) -> BTreeSet<ParamIndex> {
        let mut flow = ReturnFlow::default();
        (self.naming_analyzer(written.0, name)).classify_operator(written, true, &mut flow);
        flow.return_aliases
    }
}

/// The step a store into the member `member` takes: into a named field, or,
/// for a member written any other way, into an element.
fn stored_field(member: &Expression) -> EscapeNextHop {
    if let ExpressionKind::Member(_, field) = &member.node {
        if let ExpressionKind::Identifier(name, _) = &field.node {
            return EscapeNextHop::FieldStore {
                field: name.clone(),
            };
        }
    }
    EscapeNextHop::ElementStore
}

/// The value an argument passes, past the name it is passed under.
fn argument_value(arg: &Expression) -> &Expression {
    if let ExpressionKind::NamedArgument(_, value) = &arg.node {
        value
    } else {
        arg
    }
}

/// Adds every name `pattern` binds to `out`: an identifier, and the names
/// inside a tuple, a variant's payload or a qualified pattern.
pub(crate) fn collect_pattern_bindings(pattern: &Pattern, out: &mut HashSet<String>) {
    match pattern {
        Pattern::Identifier(name) | Pattern::PlaceBinding(name) => {
            out.insert(name.clone());
        }
        Pattern::Tuple(parts) | Pattern::EnumVariant(_, parts) => {
            for part in parts {
                collect_pattern_bindings(part, out);
            }
        }
        Pattern::Member(inner, _) => collect_pattern_bindings(inner, out),
        Pattern::Literal(_) | Pattern::Regex(_) | Pattern::Default => {}
    }
}
