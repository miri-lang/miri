// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Use-after-move analysis for the Miri type checker.
//!
//! Tracks which variables have been "consumed" and emits a compile-time error
//! if a consumed variable is subsequently accessed. Only a resource (a value
//! whose release may run a `drop` hook) is ever consumed, and only by:
//! - a call whose callee keeps it, as the callee's escape summary says; a
//!   callee with no summary (a function value) is assumed to keep it; a call
//!   through a vtable slot keeps what the slot owns
//!   ([`super::slot_conventions`]);
//! - an assignment to another binding, a `return`, or `value.drop()`.
//!
//! Every other value is lent to a call and stays the caller's, at the top
//! level of a file as inside a function: the rule does not depend on scope.
//!
//! In a body compiled once per copy — a trait's default, a method of a
//! generic class — a value of an open type (`Self`, the class's `T`) is a
//! resource at some copies only. Its consuming sites are recorded once, as
//! consumed where the value is a resource, and a use after one is refused at
//! the copies reading it as one ([`super::open_consumption`]).

use crate::ast::expression::{ExpressionKind, LeftHandSideExpression};
use crate::ast::literal::Literal;
use crate::ast::place_path::place_operands;
use crate::ast::statement::{
    BindingResidency, StatementKind, WhileStatementType, DROP_HOOK_NAME, RECEIVER_PARAM_NAME,
};
use crate::ast::types::{Type, TypeKind, SUCCESSOR_METHOD_NAME};
use crate::ast::*;
use crate::diagnostics::DiagnosticCode;
use crate::error::diagnostic::{Diagnostic, RelatedNote, Severity};
use crate::error::syntax::Span;
use crate::error::type_error::{TypeError, TypeErrorKind};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use super::body_writes::ReceiverWrites;
use super::call_targets::{
    callee_name, stepped_range_start, written_callee, CallResolver, CallTarget, KnownBodies,
    MethodTargets, OperatorCall, UNNAMED_FUNCTION,
};
use super::context::TypeDefinition;
use super::copy_judgement::OpenCopy;
use super::escape_analysis::{
    arguments_built_value_keeps, binds_out_position, collect_pattern_bindings, copies_a_collection,
    joined_summary, named_binding, returned_tails, CallLabel, EscapeNextHop, EscapeSummary,
    FunctionId, FunctionValue, HeldFunctions, KeepSite, ProgramFacts,
};
use super::function_analysis::DeclaredFunction;
use super::hand_off_keeps::{self, call_bindings};
use super::instantiation_limits::spelled_type;
use super::iteration_plan::IterationPlans;
use super::lent_functions::some_class_hands_back;
use super::open_consumption::{OpenBody, OpenHandOff, OpenRefusal};
use super::out_positions::OutArguments;
use super::place_key::ConstantIndexes;
use super::place_reads::{
    handed_out_of_a_place, is_spelled_under, place_spelling, value_spelling, BorrowedPlace,
    PlaceBindings, PlaceFacts, PlaceRepairs, ScrutineeOrigin,
};
use super::slot_conventions::SlotConventions;
use super::type_identities::DeclaredNames;
use super::utils::{hands_on_a_reference, runs_drop_hook, ResourceTypes};
use super::vtable_selectors::DispatchTable;
use super::ModuleId;
use crate::ast::captures::collect_lambda_captures;
use held_by_path::Holding;
use loop_holdings::PathState;

mod closure_out_places;
mod copy_sites;
mod held_by_path;
mod kept_defaults;
mod kept_range_bounds;
mod lending;
mod lent_captures;
mod loop_holdings;
mod matched_writes;
mod parameter_method_arguments;
mod stored_branches;

/// Why `value.drop()` is refused on a receiver the scope does not own.
pub(crate) const BORROWED_DROP_MESSAGE: &str = "drop() can only release a value this scope owns";

/// How to release a value whose drop hook was called on a borrowed receiver.
pub(crate) const BORROWED_DROP_HELP: &str =
    "call drop() on the local variable that owns the value, or let its owner release it";

/// A resource a block declares a binding of its own for, as the scope-exit
/// warning names it.
struct ScopeResource {
    name: String,
    /// Its type as Miri spells it (`Conn`, `T`, `(Conn, int)`).
    spelled: String,
    span: Span,
    /// Whether its type declares a `drop` the warning can offer to call.
    has_drop_method: bool,
    /// The body compiled once per copy declaring it and its type, when the
    /// type names a type parameter of that body and holds a resource only at
    /// the copies binding the parameter to one; `None` when it holds one at
    /// every copy.
    held_at_copies: Option<(OpenBody, Type)>,
}

/// A scope-exit warning for a binding whose type is a resource only at
/// some copies of the body compiled once per copy that declares it: given
/// when a copy the program reaches binds the body's type parameters so that
/// the type holds a resource ([`super::open_consumption::holds_at_a_known_copy`]).
#[derive(Debug)]
pub struct OpenWarning {
    pub warning: Diagnostic,
    pub body: OpenBody,
    /// The binding's type, as the body reads it.
    pub ty: Type,
}

/// The scope-exit warning for `resource`, which its scope ends without
/// consuming.
fn unconsumed_warning(resource: &ScopeResource) -> Diagnostic {
    // A list, set, map, tuple or array holding a resource has no `drop` of
    // its own to call.
    let help = if resource.has_drop_method {
        "pass the resource to a consuming function or call its drop method"
    } else {
        "pass the resource to a consuming function"
    };
    Diagnostic {
        severity: Severity::Warning,
        code: Some("MER_OWN_001"),
        title: "resource not consumed at scope exit".to_string(),
        message: format!(
            "resource '{}' of type '{}' was not consumed before scope exit",
            resource.name, resource.spelled
        ),
        span: Some(resource.span),
        help: Some(help.to_string()),
        notes: Vec::new(),
        source_override: None,
        expected: None,
        actual: None,
        repair: None,
    }
}

/// How many type constructors deep a warning spells a type: all of them, so
/// the type is shown as written, never elided.
const WHOLE_TYPE: usize = usize::MAX;

/// Whether `callee` names a GPU atomic built-in (`atomic_add`, …), which the
/// compiler lowers itself rather than calling a declared function.
fn is_gpu_atomic_builtin(callee: &Expression) -> bool {
    matches!(
        &callee.node,
        ExpressionKind::Identifier(name, _)
            if crate::gpu_target::GpuAtomicOp::from_builtin_name(name).is_some()
    )
}

/// What a consumed argument was handed to.
#[derive(Clone)]
enum Sink {
    /// A function, whose escape summary can explain why the argument escapes.
    Function(FunctionId),
    /// A method call, named by the bodies it may run that keep the argument
    /// ([`MethodTargets::label`]), whose summaries explain why it escapes.
    Method(CallLabel),
    /// A function value only known at run time, which has no summary.
    DynamicFn(String),
}

/// Whether the program reads the value an expression gives back.
#[derive(Clone, Copy)]
enum ValueUse {
    /// The value is read, as an operand or what a function returns.
    Read,
    /// The expression stands as a statement of its own, its value unused.
    Discarded,
}

/// A literal whose elements are places: a resource binding written as one
/// of them moves into the literal.
#[derive(Clone, Copy)]
enum StoringLiteral {
    Array,
    Tuple,
    Set,
    Map,
}

impl StoringLiteral {
    /// How a diagnostic names the literal.
    fn spelling(self) -> &'static str {
        match self {
            StoringLiteral::Array => "array literal",
            StoringLiteral::Tuple => "tuple literal",
            StoringLiteral::Set => "set literal",
            StoringLiteral::Map => "map literal",
        }
    }

    /// How a diagnostic names one of the places the literal stores.
    fn slot(self) -> &'static str {
        match self {
            StoringLiteral::Array | StoringLiteral::Tuple | StoringLiteral::Set => "element",
            StoringLiteral::Map => "entry",
        }
    }
}

/// How a diagnostic names what consumed the argument.
impl std::fmt::Display for Sink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Sink::Function(function) => function.fmt(f),
            Sink::Method(label) => label.fmt(f),
            Sink::DynamicFn(name) => write!(f, "dynamic fn '{name}'"),
        }
    }
}

/// How a refusal names the keeper `sink`.
fn keeper_name(sink: &Sink) -> String {
    match sink {
        Sink::Function(function) => format!("'{function}'"),
        Sink::Method(label) => format!("'{label}'"),
        Sink::DynamicFn(_) => sink.to_string(),
    }
}

/// The expressions that consume the binding they name and hand its reference
/// on: an argument a call keeps (a method's receiver included), and the
/// initializer of a binding a resource moves into. Each is recorded by the
/// expression naming the binding, and only when its type runs a drop hook of
/// its own: a value held at a trait is shared rather than moved, so consuming
/// it hands nothing on.
///
/// The one answer to "does consuming this binding release its reference
/// here": MIR lowering reads it to release the binding where it is consumed,
/// rather than where its scope ends. Lowering adds one rule of its own: a
/// parameter's reference is its caller's, so consuming a parameter releases
/// nothing in the callee.
#[derive(Debug, Default)]
pub struct ConsumedArguments {
    expressions: HashSet<usize>,
    /// The expressions that consume the binding they name where the value
    /// is a resource, naming a value of an open type in a body compiled per
    /// copy ([`super::open_consumption`]).
    open_expressions: HashSet<usize>,
    /// The open sites some path reaches a use of the binding from: refused
    /// at every copy the type checker sees reading the value as a resource,
    /// and kept a funded copy at every other, so no copy reads a value it
    /// moved.
    open_expressions_used_after: HashSet<usize>,
    /// The open sites handing their value to a method of its type, which
    /// consume it only at the copies whose type's method keeps it there
    /// ([`OpenHandOff`]).
    open_hand_offs: HashMap<usize, OpenHandOff>,
    /// Each value a branching argument ends on that names the binding an
    /// earlier value of the same argument names, by its expression, with
    /// that earlier value's (`k.stash(t if c else t)`): the binding is handed
    /// once, on whichever path runs, so both read the one hand-off recorded.
    shared_hand_offs: HashMap<usize, usize>,
    /// The bindings each kept closure takes over, by the closure's expression.
    captures: HashMap<usize, Vec<TakenCapture>>,
    /// Each payload binding a keeper takes, by the expression naming it,
    /// with the scrutinee expression the scope owns that it was bound out
    /// of: the hand-over ends the scrutinee, so the keeper holds the
    /// payload's only reference.
    payload_handovers: HashMap<usize, usize>,
    /// The subject expression of each inner `match` on a payload binding of
    /// an owned scrutinee that a hand-over consumes with it
    /// ([`super::place_reads::Rematched`]).
    rematched_subjects: HashSet<usize>,
    /// Each resource handed to a keeper that the call copies and funds while
    /// its holder keeps its own: a plain resource field, an element of a
    /// collection offering no way to take one out, a binding whose
    /// consumption hands on no reference of its own. MIR lowering funds no
    /// other resource at a position that keeps it.
    funded_copies: HashSet<usize>,
    /// Each value an argument or a receiver builds at a position its call
    /// keeps, which the call takes over ([`super::live_across_exit`]).
    handed_temporaries: HashSet<usize>,
    /// Each argument a call through a lending parameter is handed
    /// ([`super::lent_functions`]): the function value owns it, and reads
    /// it only, so the call hands over a copy it funds.
    lent_arguments: HashSet<usize>,
    /// The receiver of each `value.drop()` naming a variable that owns its
    /// value, rather than borrowing one read out of a place
    /// ([`super::place_reads::PlaceFacts::binds_a_borrow`]): the call
    /// consumes the variable, and MIR lowering releases it there.
    dropped_bindings: HashSet<usize>,
    /// Each assignment, a statement of the block declaring the resource
    /// variable it writes, that gives the variable a value while it borrows
    /// one read out of a place, or gives it such a value: MIR lowering binds
    /// the variable afresh there, so a borrow and a value of its own are
    /// never one binding.
    rebound_variables: HashSet<usize>,
    /// The variables held by path ([`held_by_path::HeldByPath`]).
    held_by_path: held_by_path::HeldByPath,
    /// The closures, by expression, lent to a call that borrow the resources
    /// they capture ([`lent_captures`]).
    lent_closures: HashSet<usize>,
}

impl ConsumedArguments {
    /// Whether the call `argument` is passed to consumes the binding it names.
    pub fn consumes(&self, argument: &Expression) -> bool {
        self.expressions.contains(&self.hand_off_site(argument))
    }

    /// The expression whose hand-off `argument` makes: the earlier value of
    /// a branching argument naming the same binding (`shared_hand_offs`),
    /// and otherwise `argument` itself.
    fn hand_off_site(&self, argument: &Expression) -> usize {
        (self.shared_hand_offs.get(&argument.id)).map_or(argument.id, |&site| site)
    }

    /// Whether `argument` names a value of an open type that the site
    /// consumes at each copy of the body reading it as a resource
    /// ([`super::open_consumption::hands_on_at_copy`]).
    pub fn consumes_if_handed_on(&self, argument: &Expression) -> bool {
        let site = self.hand_off_site(argument);
        self.open_expressions.contains(&site) && self.moves_at_open_site(site)
    }

    /// The method of its type the open site `argument` hands its value to,
    /// which consumes it only at the copies whose type's method keeps it
    /// ([`OpenHandOff`]); `None` for a site consuming it at every copy
    /// reading it as a resource.
    pub fn open_hand_off(&self, argument: &Expression) -> Option<&OpenHandOff> {
        self.open_hand_offs.get(&self.hand_off_site(argument))
    }

    /// Whether the open site `site` hands its value on at a copy reading it
    /// as a resource: no path reaches a use of the binding from it.
    fn moves_at_open_site(&self, site: usize) -> bool {
        !self.open_expressions_used_after.contains(&site)
    }

    /// The bindings the closure `lambda` creates takes over from the scope
    /// creating it, when it is kept: each resource it captures, and each
    /// value of an open type it captures at an open site that hands it on
    /// at this copy, `hands_on_at_site` reading the site at the copy's type.
    pub fn captured_by(
        &self,
        lambda: &Expression,
        hands_on_at_site: impl Fn(usize) -> bool,
    ) -> Vec<String> {
        let taken = self.captures.get(&lambda.id).into_iter().flatten();
        taken
            .filter(|capture| {
                capture
                    .open_site
                    .is_none_or(|site| self.moves_at_open_site(site) && hands_on_at_site(site))
            })
            .map(|capture| capture.name.clone())
            .collect()
    }

    /// The scrutinee expression the hand-over of the payload binding
    /// `argument` names ends, when the scrutinee is the scope's own.
    pub fn ended_scrutinee(&self, argument: &Expression) -> Option<usize> {
        self.payload_handovers
            .get(&self.hand_off_site(argument))
            .copied()
    }

    /// Whether a keeper taking a payload bound out of the scrutinee
    /// `subject` ends it, the scrutinee being the scope's own or a payload
    /// binding of one matched again on the way to the payload.
    pub fn is_ended_scrutinee(&self, subject: &Expression) -> bool {
        self.rematched_subjects.contains(&subject.id)
            || (self.payload_handovers.values()).any(|&ended| ended == subject.id)
    }

    /// Whether a keeper is handed a funded copy of the resource `argument`
    /// while its holder keeps its own.
    pub fn is_funded_copy(&self, argument: &Expression) -> bool {
        self.funded_copies.contains(&argument.id)
    }

    /// Whether the call `argument` is passed to takes over the value it
    /// builds, rather than lending it: the calling frame holds a value it
    /// builds only until a call keeping it, and one the call lends until
    /// the statement ends. A value of an open type is taken over at each copy
    /// reading it as a resource, where the body keeps its position.
    pub fn hands_over_temporary(&self, argument: &Expression) -> bool {
        self.handed_temporaries.contains(&argument.id)
    }

    /// Whether `argument` is handed to a call through a lending parameter,
    /// which reads it only.
    pub fn is_lent_argument(&self, argument: &Expression) -> bool {
        self.lent_arguments.contains(&argument.id)
    }

    /// Whether `receiver.drop()` releases a variable that owns its value.
    pub fn drops_owned_binding(&self, receiver: &Expression) -> bool {
        self.dropped_bindings.contains(&receiver.id)
    }

    /// Whether the assignment `assignment` binds the variable it writes
    /// afresh, ending the binding it replaces.
    pub fn rebinds_variable(&self, assignment: &Expression) -> bool {
        self.rebound_variables.contains(&assignment.id)
    }

    /// Whether the variable the name at `name_span` declares borrows on some
    /// paths and holds a value of its own on others ([`held_by_path`]).
    pub fn holds_by_path(&self, name_span: Span) -> bool {
        self.held_by_path.declarations.contains(&name_span)
    }

    /// Whether the closure `lambda`, lent to a call, borrows the resources it
    /// captures rather than holding counts of its own ([`lent_captures`]).
    pub fn lends_captures(&self, lambda: &Expression) -> bool {
        self.lent_closures.contains(&lambda.id)
    }

    /// Whether `value`, a conditional, a match or a block, lends a place on
    /// the path that reads it and builds a value of its own on another
    /// (`look(t if c else Token(6))`): one temporary holding either would
    /// own what it is lent, so the value built lives in a slot beside it. A
    /// value a keeper is handed is the keeper's own whole, on every path.
    /// `consumes_here` answers whether the copy of the body read consumes
    /// the binding a branch names: one handed to a method of an open type is
    /// consumed only at the copies whose method keeps it, and lent at every
    /// other ([`OpenHandOff`]).
    pub fn lends_beside_a_fresh_value(
        &self,
        value: &Expression,
        consumes_here: impl Fn(&Expression) -> bool,
    ) -> bool {
        if self.funded_copies.contains(&value.id) {
            return false;
        }
        let mut leaves = Vec::new();
        stored_branches::branch_leaves(value, &mut leaves);
        let lends = |leaf: &&Expression| reads_a_place(leaf) && !consumes_here(leaf);
        leaves.iter().any(lends) && leaves.iter().any(|leaf| builds_a_value(leaf))
    }

    /// Whether `value`, a definition of a variable held by path, binds it to
    /// a borrow of a place rather than a value of its own.
    pub fn defines_a_borrow(&self, value: &Expression) -> bool {
        self.held_by_path.borrowed_definitions.contains(&value.id)
    }

    /// Add every argument `other` records.
    pub fn extend(&mut self, other: ConsumedArguments) {
        self.payload_handovers.extend(other.payload_handovers);
        self.rematched_subjects.extend(other.rematched_subjects);
        self.funded_copies.extend(other.funded_copies);
        self.handed_temporaries.extend(other.handed_temporaries);
        self.lent_arguments.extend(other.lent_arguments);
        self.dropped_bindings.extend(other.dropped_bindings);
        self.rebound_variables.extend(other.rebound_variables);
        self.lent_closures.extend(other.lent_closures);
        let held_by_path = other.held_by_path;
        (self.held_by_path.declarations).extend(held_by_path.declarations);
        (self.held_by_path.borrowed_definitions).extend(held_by_path.borrowed_definitions);
        self.expressions.extend(other.expressions);
        self.open_expressions.extend(other.open_expressions);
        self.open_expressions_used_after
            .extend(other.open_expressions_used_after);
        self.open_hand_offs.extend(other.open_hand_offs);
        self.shared_hand_offs.extend(other.shared_hand_offs);
        self.captures.extend(other.captures);
    }
}

/// A binding a kept closure takes over from the scope creating it.
#[derive(Debug)]
struct TakenCapture {
    name: String,
    /// The open site the closure's body first reads it at, when its type is
    /// open in a body compiled per copy: taken over only at the copies
    /// reading it as a resource, as a store of it is
    /// ([`ConsumedArguments::consumes_if_handed_on`]).
    open_site: Option<usize>,
}

/// What the analysis finds in a program.
pub struct UseAfterMoveFindings {
    pub errors: Vec<TypeError>,
    pub warnings: Vec<Diagnostic>,
    pub consumed_arguments: ConsumedArguments,
    /// Each use after a value of an open type was consumed, refused only at
    /// the copies reading it as a resource
    /// ([`super::open_consumption::refusals_at_copies`]).
    pub open_refusals: Vec<OpenRefusal>,
    /// Each scope-exit warning given only at the copies of its body reading
    /// the binding as a resource.
    pub open_warnings: Vec<OpenWarning>,
}

/// The resources consumed on some path into a point, each with what
/// consumed it.
type Consumed = HashMap<String, ConsumedInfo>;

/// For each name a scope binds afresh, what the binding it shadows had
/// consumed when the scope bound it: the scope restores it when it ends.
type Shadowed = HashMap<String, Option<ConsumedInfo>>;

/// For each variable a scope declares a name shadowing, what it held when
/// the scope bound that name: past that point the name is the scope's own.
type HeldWhenShadowed = HashMap<String, Option<Holding>>;

/// The control-flow question the analysis asks of the type checker: whether
/// any path reaches the point after a statement or an expression.
pub trait Reachability {
    /// Whether control can never reach the end of `stmt`.
    fn never_finishes(&self, stmt: &Statement) -> bool;
    /// Whether control can never reach the end of `expr`.
    fn never_ends(&self, expr: &Expression) -> bool;
}

impl Reachability for super::TypeChecker {
    fn never_finishes(&self, stmt: &Statement) -> bool {
        self.statement_never_finishes(stmt)
    }

    fn never_ends(&self, expr: &Expression) -> bool {
        self.expression_never_ends(expr, true)
    }
}

/// What the passes of the loop being analysed carry to its jumps: the state
/// at each `break`, which reaches the code after the loop, and at each
/// `continue`, which reaches the next pass. A `return` in the body of a
/// `forall` or `gpu frame` ends its index's pass, so it reaches the next pass
/// too.
struct LoopExits {
    breaks: Vec<PathState>,
    continues: Vec<PathState>,
    return_ends_pass: bool,
    /// The variables in force where the loop is entered, by the span each
    /// is declared by: a jump records what these hold.
    entered_with: HashMap<String, Span>,
}

/// What one pass of a loop runs: a condition before the body (`while`), the
/// body, and a condition after it (`do … while`). A `for` has neither: its
/// iterable is evaluated once, before the first pass.
#[derive(Clone, Copy)]
struct LoopPass<'e> {
    leading: Option<&'e Expression>,
    body: &'e Statement,
    trailing: Option<&'e Expression>,
    /// Whether a `return` in the body ends the pass, as it does in a `forall`
    /// or `gpu frame` body, rather than leaving the function.
    return_ends_pass: bool,
}

/// Where one pass of a loop goes: the state it starts the next pass in, if
/// any path goes on, and the state on each path that leaves the loop.
struct PassOutcome {
    next: Option<PathState>,
    leaves: Vec<PathState>,
}

/// Add to `into` every resource `from` consumed: consumed on some path is
/// consumed after the paths meet.
fn merge_consumed(into: &mut Consumed, from: Consumed) {
    for (name, info) in from {
        into.entry(name).or_insert(info);
    }
}

/// [`merge_consumed`] from a state the caller keeps, copying only what
/// `into` lacks.
fn merge_consumed_from(into: &mut Consumed, from: &Consumed) {
    for (name, info) in from {
        if !into.contains_key(name) {
            into.insert(name.clone(), info.clone());
        }
    }
}

/// The state where the paths of `arms` meet: what any arm that reaches the
/// join consumed. An arm that never finishes reaches no join, and when no
/// arm does, the code after it is unreachable and keeps `before`.
fn join_arms(before: &Consumed, arms: impl IntoIterator<Item = (Consumed, bool)>) -> Consumed {
    let mut reaching = arms
        .into_iter()
        .filter_map(|(state, finishes)| finishes.then_some(state));
    let Some(mut joined) = reaching.next() else {
        return before.clone();
    };
    for state in reaching {
        merge_consumed(&mut joined, state);
    }
    joined
}

/// Remember, the first time `name` is bound afresh in a scope, what the
/// binding it shadows had consumed, and bind it unconsumed in `state`.
fn shadow(shadowed: &mut Shadowed, name: &str, state: &mut Consumed) {
    let outer = state.remove(name);
    if !shadowed.contains_key(name) {
        shadowed.insert(name.to_string(), outer);
    }
}

/// The scope that bound `shadowed` ends: each name names the outer binding
/// again, consumed or not as that one was.
fn restore_shadowed(state: &mut Consumed, shadowed: Shadowed) {
    for (name, outer) in shadowed {
        match outer {
            Some(info) => state.insert(name, info),
            None => state.remove(name.as_str()),
        };
    }
}

/// What identifies a reported error, so a loop's second pass reports only
/// what its first did not.
fn error_key(error: &TypeError) -> (Span, Option<DiagnosticCode>) {
    let code = if let TypeErrorKind::Coded { code, .. } = &error.kind {
        Some(*code)
    } else {
        None
    };
    (error.span, code)
}

#[derive(Clone)]
struct ConsumedInfo {
    by_fn: String,
    at_span: Span,
    /// The "consumed because" chain, one note per step, each at the line
    /// that takes it when the report's file shows it; empty when no chain
    /// was computed.
    chain: Vec<RelatedNote>,
    /// The open site that consumed the value, when it was consumed as a
    /// value of an open type ([`super::open_consumption`]): a use after it
    /// is refused only at copies reading it as a resource.
    open: Option<OpenSite>,
    /// How a write to, or a move of, the matched value ended this payload
    /// binding, when that ended it rather than a consumption
    /// ([`matched_writes`]): a later use is refused only where it reads a
    /// resource or names the payload in place.
    ended: Option<matched_writes::Ending>,
}

/// A site consuming a value of an open type: the parameter the value's type
/// is, and the expression naming it.
#[derive(Clone, Debug)]
struct OpenSite {
    parameter: String,
    expression: usize,
}

/// What a call through a vtable hands over: which slot it reads, decided
/// from the type table ([`DispatchTable`]), and which positions that slot
/// owns ([`SlotConventions`]); beside it, the static calls that take their
/// receiver's place and restore it, which hand the receiver over to no one
/// ([`ReceiverWrites::replaces_receiver`]).
#[derive(Clone, Copy)]
pub struct VtableCalls<'a> {
    pub dispatch: &'a DispatchTable,
    pub conventions: &'a SlotConventions,
    pub restored: &'a ReceiverWrites,
}

impl<'a> VtableCalls<'a> {
    /// The positions a call to `method_name` on a `receiver` hands over
    /// through its slot, or `None` when the call is static.
    fn convention(&self, receiver: &str, method_name: &str) -> Option<&'a [bool]> {
        let root = self.dispatch.dispatched_root(receiver, method_name)?;
        Some(self.conventions.of(root, method_name))
    }
}

pub struct UseAfterMoveChecker<'a> {
    /// Answers whether control can reach the end of a statement or an
    /// expression.
    flow: &'a dyn Reachability,
    types: &'a HashMap<usize, Type>,
    type_definitions: &'a HashMap<String, TypeDefinition>,
    /// Escape summaries keyed by [`FunctionId`]: a free function by name, a
    /// method by its declaring type and name.
    /// Pre-populated with FFI summaries; user-method summaries added during analysis.
    escape_summaries: &'a HashMap<FunctionId, EscapeSummary>,
    /// The function each free-function callee resolved to, by callee id: a
    /// free function's summary is its declaration's, never its name's.
    callees: &'a HashMap<usize, DeclaredFunction>,
    /// Which slot a call through a vtable reads and the positions it owns,
    /// which a call through the slot consumes.
    vtable_calls: VtableCalls<'a>,
    /// The named types that are resources, decided once for the program.
    resources: &'a ResourceTypes,
    /// How each `for` statement walks its value, by the statement's id.
    iteration_plans: Option<&'a IterationPlans>,
    /// The identity each type declaration registers its type under, which
    /// an open body is named by; read off the written name when absent.
    names: DeclaredNames<'a>,
    /// The facts the escape summaries were computed against.
    facts: ProgramFacts<'a>,
    errors: Vec<TypeError>,
    warnings: Vec<Diagnostic>,
    /// Names currently bound as parameters or `let`/`var` locals.  Used to
    /// distinguish a literal callee identifier (a free function declared at
    /// module scope — never re-bound, so absent here) from a dynamic fn-value
    /// bound to a name (let-bound, parameter, re-assigned).  A `Call` whose
    /// callee identifier is in this set is a dynamic call and consumes every
    /// managed-typed argument.
    ///
    /// The set is snapshotted on entry to a function body and restored on exit
    /// so an inner function does not see its caller's bindings.
    fn_bindings: HashSet<String>,
    /// Names currently bound as gpu-resident locals (`gpu let` / `gpu var`).
    /// A gpu binding owns a device buffer and is linear per residency.
    /// `gpu let b = a` where `a` is gpu-resident is a move that consumes `a`,
    /// whereas a cross-residency `let h = a` is a copy. Snapshotted and
    /// restored alongside `fn_bindings`.
    gpu_bindings: HashSet<String>,
    /// Names bound by a `let`/`var` of the function being analysed and not
    /// shadowed by a parameter, loop variable, match binding or lambda
    /// parameter, each with whether it owns the value it holds or borrows
    /// one read out of a place ([`PlaceFacts::binds_a_borrow`]). Only an
    /// owned value belongs to the scope that names it, so only it may be
    /// released early with `value.drop()`. A lambda body starts empty: what
    /// it captures belongs to the scope that declared it.
    declared_locals: HashMap<String, Holding>,
    /// The declarations and definitions of the variables in `declared_locals`.
    holdings: held_by_path::PathHoldings,
    /// For each call being checked, innermost last, the scrutinees whose
    /// payloads it hands to keepers: two payloads of one go out together.
    call_handovers: Vec<HashSet<String>>,
    /// Every argument a call consumed, by the expression naming it.
    consumed_arguments: ConsumedArguments,
    /// The jumps of each loop enclosing the point analysed, innermost last;
    /// a function or lambda body starts with none.
    loop_exits: Vec<LoopExits>,
    /// Whether the pass being analysed re-checks a loop body from the state
    /// its next pass starts in. A loop inside such a pass runs once from
    /// that state: its own loop-carried uses were checked when the enclosing
    /// loop's first pass reached it, so re-checking them again would cost
    /// a walk for every combination of passes of the loops around it.
    rechecking: bool,
    /// The closures whose bodies enclose the point analysed, innermost last:
    /// what each captures, and the resources among them it was seen to read.
    closures: Vec<ClosureCaptures>,
    /// The resources a closure passed straight to a call captured, by the
    /// closure's expression: the call consumes them only if it keeps the
    /// closure, and lends them otherwise.
    lent_closures: HashMap<usize, Vec<Capture>>,
    /// The writes the closures around the expression analysed make of values
    /// reached from outside them, while a `match` arm is entered.
    closure_writes: Vec<matched_writes::ClosureWrite<'a>>,
    /// The expressions the function being analysed returns without `return`
    /// ([`returned_tails`]), by id.
    tail_values: HashSet<usize>,
    /// Branch values of stored conditionals, matches and blocks ([`stored_branches`]).
    stored_branches: stored_branches::StoredBranches,
    /// The body being analysed when it is compiled once per copy, whose
    /// values of an open type are consumed per copy.
    open_body: Option<OpenBody>,
    /// Each use after a value of an open type was consumed.
    open_refusals: Vec<OpenRefusal>,
    /// Each scope-exit warning a copy of the body decides.
    open_warnings: Vec<OpenWarning>,
    /// The bindings of the scope analysed read out of a place.
    places: PlaceBindings,
    /// The spellings a refusal of handing a value out of a place names its
    /// repair in.
    repairs: Option<&'a PlaceRepairs>,
    /// The module declaring each top-level function, by statement id.
    modules: &'a HashMap<usize, ModuleId>,
    /// The function-typed parameters the method being analysed lends
    /// arguments through ([`super::lent_functions`]), each with the
    /// positions it lends: a call through one consumes nothing it is handed
    /// there.
    lent_functions: HashMap<String, BTreeSet<usize>>,
    /// What each runtime entry point does to its arguments, by name: a call
    /// to one storing a copy of an element is a copy of it.
    runtime_effects: &'a crate::runtime_effects::RuntimeEffects,
    /// Each copy a body compiled once per copy makes of a value of its
    /// open type parameter.
    open_copies: Vec<OpenCopy>,
    /// The method whose body is being checked, when it is one.
    current_method: Option<FunctionId>,
    /// The `match` arms whose bodies enclose the point analysed, outermost
    /// first, each with the place its subject reads and the names it binds.
    matched_arms: Vec<matched_writes::MatchedArm>,
    /// The element binding of each `for` loop enclosing the point analysed
    /// whose walked value is a place, outermost first, with the element
    /// slot it names, so a write through either reaches a `match` on the
    /// other.
    loop_elements: Vec<matched_writes::LoopElement>,
    /// Which arguments of each checked call bind an `out` parameter.
    out_arguments: Option<&'a OutArguments>,
    constant_indexes: &'a ConstantIndexes,
    /// The function value each read of a local holds where it is read, as
    /// the escape walk found it.
    held_functions: Option<&'a HeldFunctions>,
    /// Where each read's binding and each closure's body are declared.
    capture_scopes: CaptureScopes<'a>,
}

/// What the checker reads of the program's declared functions: the function
/// each free-function callee resolved to, by callee id, and the module
/// declaring each top-level function, by statement id.
pub(crate) type DeclaredFunctions<'a> = (
    &'a HashMap<usize, DeclaredFunction>,
    &'a HashMap<usize, ModuleId>,
);

/// A resource a closure captures, or a value whose type is open in a body
/// compiled per copy.
struct Capture {
    name: String,
    /// Where the closure's body first reads it.
    span: Span,
    /// The expression that first read is.
    expression: usize,
    /// Whether taking it over hands its reference on (see
    /// `hands_on_its_reference`).
    hands_on: bool,
    /// The open parameter its type is, when it is a value of an open type
    /// ([`OpenBody::parameter_of`]).
    open: Option<String>,
}

/// Where name resolution found each read's binding and each closure's body
/// declared, as scope identities, which grow as scopes open: a read in a
/// closure's body names a binding the closure captures exactly when the
/// binding's scope is older than the body's.
#[derive(Clone, Copy)]
pub(crate) struct CaptureScopes<'a> {
    /// The scope declaring the binding each identifier names, by its id.
    pub(crate) reads: &'a HashMap<usize, usize>,
    /// The scope each closure's body opens, by the closure's id.
    pub(crate) closures: &'a HashMap<usize, usize>,
}

/// What one closure captures from the scope that creates it.
struct ClosureCaptures {
    /// The scope the closure's body opens, when name resolution saw it.
    body_scope: Option<usize>,
    /// Whether its body reads the receiver, which no scope declares, as
    /// `self` or through `super`.
    reads_receiver: bool,
    /// The captured resources.
    resources: Vec<Capture>,
}

impl ClosureCaptures {
    /// Whether the read `read` of `name` in the closure's body names a
    /// binding of the scope creating the closure, the reads in closures
    /// nested in its body included: judged by the binding the read names,
    /// so a local of the body, or a name a match arm binds, spelled like a
    /// capture is none. A read of the receiver, `self` or `super`, is one
    /// where the body reads it at all; a read whose binding or body was
    /// never resolved is taken as a capture.
    fn reads_from_outside(&self, name: &str, read: usize, scopes: CaptureScopes) -> bool {
        if name == RECEIVER_PARAM_NAME {
            return self.reads_receiver;
        }
        let declared = scopes.reads.get(&read);
        match (declared, self.body_scope) {
            (Some(&declared), Some(body)) => declared < body,
            _ => true,
        }
    }
}

impl<'a> UseAfterMoveChecker<'a> {
    pub(crate) fn new(
        flow: &'a dyn Reachability,
        (types, type_definitions): (
            &'a HashMap<usize, Type>,
            &'a HashMap<String, TypeDefinition>,
        ),
        escape_summaries: &'a HashMap<FunctionId, EscapeSummary>,
        (callees, modules): DeclaredFunctions<'a>,
        vtable_calls: VtableCalls<'a>,
        (resources, runtime_effects): (
            &'a ResourceTypes,
            &'a crate::runtime_effects::RuntimeEffects,
        ),
        (facts, capture_scopes, constant_indexes): (
            ProgramFacts<'a>,
            CaptureScopes<'a>,
            &'a ConstantIndexes,
        ),
    ) -> Self {
        Self {
            flow,
            types,
            type_definitions,
            escape_summaries,
            callees,
            vtable_calls,
            resources,
            iteration_plans: None,
            names: facts.names,
            facts,
            errors: vec![],
            warnings: vec![],
            fn_bindings: HashSet::new(),
            gpu_bindings: HashSet::new(),
            declared_locals: HashMap::new(),
            holdings: held_by_path::PathHoldings::default(),
            call_handovers: Vec::new(),
            consumed_arguments: ConsumedArguments::default(),
            loop_exits: Vec::new(),
            rechecking: false,
            closures: Vec::new(),
            lent_closures: HashMap::new(),
            closure_writes: Vec::new(),
            tail_values: HashSet::new(),
            stored_branches: HashMap::new(),
            open_body: None,
            open_refusals: Vec::new(),
            open_warnings: Vec::new(),
            current_method: None,
            matched_arms: Vec::new(),
            loop_elements: Vec::new(),
            out_arguments: None,
            constant_indexes,
            held_functions: None,
            capture_scopes,
            places: PlaceBindings::default(),
            repairs: None,
            modules,
            lent_functions: HashMap::new(),
            runtime_effects,
            open_copies: Vec::new(),
        }
    }

    /// Runs the analysis on a complete program and returns what it found.
    /// This checker reading how each `for` statement walks its value from
    /// `plans`, so a loop calling an `iterator()` that keeps its receiver
    /// consumes the value it walks.
    pub(crate) fn with_iteration_plans(mut self, plans: &'a IterationPlans) -> Self {
        self.iteration_plans = Some(plans);
        self
    }

    /// The checker reading which arguments bind an `out` parameter from
    /// `outs`, so a call handing the matched value `out` ends its payload
    /// bindings.
    pub(crate) fn with_out_arguments(mut self, outs: &'a OutArguments) -> Self {
        self.out_arguments = Some(outs);
        self
    }

    /// The checker reading the function value each read of a local holds
    /// from `held`, so a local passed where a function is judged is the
    /// function it holds there.
    pub(crate) fn with_held_functions(mut self, held: &'a HeldFunctions) -> Self {
        self.held_functions = Some(held);
        self
    }

    /// The checker spelling each refusal's repair as `repairs` found
    /// declared.
    pub(crate) fn with_place_repairs(mut self, repairs: &'a PlaceRepairs) -> Self {
        self.repairs = Some(repairs);
        self
    }

    /// The identity the type declaration named by `name` registers its type
    /// under.
    fn declared_name<'e>(&self, name: &'e Expression) -> Option<&'e str>
    where
        'a: 'e,
    {
        self.names.declared(name)
    }

    pub fn check_program(self, program: &Program) -> (UseAfterMoveFindings, Vec<OpenCopy>) {
        self.check_statements(&program.body)
    }

    /// Runs the analysis on `statements`, the top level of a file or one
    /// declaration of it, and returns what it found, and beside it each copy
    /// a body compiled once per copy makes of a value of its open type
    /// parameter, to be judged at the copies of that body the type checker
    /// knows ([`super::copy_judgement`]).
    pub fn check_statements(
        mut self,
        statements: &[Statement],
    ) -> (UseAfterMoveFindings, Vec<OpenCopy>) {
        let mut consumed: HashMap<String, ConsumedInfo> = HashMap::new();
        self.check_block((statements, None), &mut consumed);
        let findings = UseAfterMoveFindings {
            errors: self.errors,
            warnings: self.warnings,
            consumed_arguments: self.consumed_arguments,
            open_refusals: self.open_refusals,
            open_warnings: self.open_warnings,
        };
        (findings, self.open_copies)
    }

    fn check_stmt(&mut self, stmt: &Statement, consumed: &mut HashMap<String, ConsumedInfo>) {
        match &stmt.node {
            StatementKind::FunctionDeclaration(decl) => self.check_function(stmt.id, decl),
            StatementKind::Block(stmts) => self.check_block((stmts, None), consumed),
            StatementKind::Expression(expr) => self.check_expression_stmt(expr, consumed),
            StatementKind::Variable(decls, _) => self.check_variable_stmt(decls, consumed),
            StatementKind::Return(expr) => {
                if let Some(e) = expr {
                    self.mark_stored_branches(e, ("return", true));
                    self.check_expr(e, consumed);
                    self.consume_returned_resource(e, consumed);
                }
                self.note_pass_return(consumed);
            }
            StatementKind::If(cond, then, else_, _) => {
                self.check_if_stmt(cond, then, else_.as_deref(), consumed);
            }
            StatementKind::While(cond, body, kind) => {
                self.check_while_stmt(cond, body, kind, consumed);
            }
            StatementKind::For(decls, iter, body) => {
                self.check_expr(iter, consumed);
                self.consume_walked_iterable(stmt.id, iter, consumed);
                self.consume_stepped_start(iter, consumed);
                if let Some(variable) = decls.first() {
                    self.refuse_kept_range_bounds(iter, &variable.name);
                }
                let walked = self.place_facts().loop_element(walked_value(iter));
                let enclosing = self.enter_loop_element(decls, iter);
                self.check_for_stmt(decls, (body, false), consumed, walked);
                self.loop_elements.truncate(enclosing);
            }
            StatementKind::GpuFrame(decls, iter, body) => {
                self.check_expr(iter, consumed);
                self.check_for_stmt(decls, (body, true), consumed, None);
            }
            StatementKind::Forall {
                vars: decls,
                iterable: iter,
                body,
                ..
            } => {
                self.check_expr(iter, consumed);
                self.check_for_stmt(decls, (body, true), consumed, None);
            }
            StatementKind::GpuFrameBlock(block) => {
                self.check_stmt(block, consumed);
            }
            StatementKind::Class(class_data) => {
                let owner = self.declared_name(&class_data.name);
                let definitions = self.type_definitions;
                let open = |method: &str| OpenBody::of_generic_owner((owner?, method), definitions);
                self.check_open_method_bodies((owner, &class_data.body), open);
            }
            StatementKind::Trait(name, _, _, methods, _, _) => {
                self.check_trait_methods(name, methods)
            }
            StatementKind::Struct(name, _, _, methods, _, _)
            | StatementKind::Enum(name, _, _, methods, _, _) => {
                self.check_open_method_bodies((self.declared_name(name), methods), |_| None);
            }
            StatementKind::Break => self.note_loop_exit(consumed, |exits| &mut exits.breaks),
            StatementKind::Continue => self.note_loop_exit(consumed, |exits| &mut exits.continues),
            StatementKind::Empty
            | StatementKind::Use(_, _)
            | StatementKind::Type(_, _)
            | StatementKind::RuntimeFunctionDeclaration(..)
            | StatementKind::IntrinsicFunctionDeclaration(_, _, _, _, _) => {}
        }
    }

    /// Checks an expression statement: a discarded assignment, or a value the
    /// body returns as its tail, which the return consumes.
    fn check_expression_stmt(
        &mut self,
        expr: &Expression,
        consumed: &mut HashMap<String, ConsumedInfo>,
    ) {
        let is_returned = self.tail_values.contains(&expr.id);
        if is_returned {
            self.mark_stored_branches(expr, ("return", true));
        }
        match &expr.node {
            ExpressionKind::Assignment(..) if !is_returned => {
                self.check_assignment_expr(expr, ValueUse::Discarded, consumed)
            }
            _ => self.check_expr(expr, consumed),
        }
        if is_returned {
            self.consume_returned_resource(expr, consumed);
        }
    }

    /// Analyses the methods of the trait named by `name`, each default
    /// compiled once per class inheriting it.
    fn check_trait_methods(&mut self, name: &Expression, methods: &[Statement]) {
        let trait_name = self.declared_name(name);
        self.check_open_method_bodies((trait_name, methods), |method| {
            let trait_name = trait_name?.to_string();
            let method = method.to_string();
            Some(OpenBody::Default { trait_name, method })
        });
    }

    /// Analyses the function `decl`, declared by the statement `statement`:
    /// a top-level one declaring type parameters of its own as a body
    /// compiled once per set of types the program reaches it at.
    ///
    /// Every top-level function's module is recorded before any body is
    /// checked, so a statement missing from `modules` is a function declared
    /// inside another body. Such a function is never generic, as one is
    /// refused where it is declared, so it is analysed as part of the
    /// enclosing body, reading that body's open parameters.
    fn check_function(
        &mut self,
        statement: usize,
        decl: &crate::ast::statement::FunctionDeclarationData,
    ) {
        let Some(module) = self.modules.get(&statement) else {
            self.refuse_places_a_nested_function_keeps(decl);
            self.check_fn_decl(decl, HashMap::new());
            return;
        };
        let function = FunctionId::Declared(DeclaredFunction {
            module: module.clone(),
            name: decl.name.clone(),
            nested: None,
        });
        let open = OpenBody::of_declaration(&function, decl, None);
        let outer = std::mem::replace(&mut self.open_body, open);
        self.check_fn_decl(decl, HashMap::new());
        self.open_body = outer;
    }

    /// Analyses each method of a type declaration, declared as `owner`, as a
    /// function body, each as the body `open` names for it when it is
    /// compiled once per copy, and one declaring type parameters of its own
    /// as compiled once per set of types the program reaches it at. A
    /// method's receiver is a parameter like any other, so `self` is never
    /// owned there.
    fn check_open_method_bodies(
        &mut self,
        (owner, members): (Option<&str>, &[Statement]),
        open: impl Fn(&str) -> Option<OpenBody>,
    ) {
        for member in members {
            if let StatementKind::FunctionDeclaration(decl) = &member.node {
                let mut body = open(&decl.name);
                let mut lent = HashMap::new();
                let mut current = None;
                if let Some(owner) = owner {
                    let method = FunctionId::method(owner, &decl.name);
                    body = OpenBody::of_declaration(&method, decl, body);
                    lent = self.facts.lending.lent_in_body(&method);
                    current = Some(method);
                }
                let outer = std::mem::replace(&mut self.open_body, body);
                let outer_method = std::mem::replace(&mut self.current_method, current);
                self.check_fn_decl(decl, lent);
                self.current_method = outer_method;
                self.open_body = outer;
            }
        }
    }

    /// Analyses the body of `decl`, which lends arguments through the
    /// function-typed parameters `lent` names.
    fn check_fn_decl(
        &mut self,
        decl: &crate::ast::statement::FunctionDeclarationData,
        lent: HashMap<String, BTreeSet<usize>>,
    ) {
        let Some(body) = &decl.body else { return };
        let prev_bindings = std::mem::take(&mut self.fn_bindings);
        let prev_gpu = std::mem::take(&mut self.gpu_bindings);
        let prev_declared = std::mem::take(&mut self.declared_locals);
        let prev_declarations = std::mem::take(&mut self.holdings.declarations);
        let prev_definitions = std::mem::take(&mut self.holdings.definitions);
        let prev_places = std::mem::take(&mut self.places);
        let prev_closures = std::mem::take(&mut self.closures);
        let prev_lent = std::mem::replace(&mut self.lent_functions, lent);
        let tails = returned_tails(decl.return_type.as_deref(), body);
        let prev_tails = std::mem::replace(
            &mut self.tail_values,
            tails.iter().map(|tail| tail.id).collect(),
        );
        for p in &decl.params {
            self.fn_bindings.insert(p.name.clone());
        }
        let prev_loops = std::mem::take(&mut self.loop_exits);
        let mut fn_consumed: HashMap<String, ConsumedInfo> = HashMap::new();
        self.check_stmt(body, &mut fn_consumed);
        let definitions = std::mem::replace(&mut self.holdings.definitions, prev_definitions);
        self.settle_held_by_path(definitions);
        self.holdings.declarations = prev_declarations;
        self.closures = prev_closures;
        self.lent_functions = prev_lent;
        self.tail_values = prev_tails;
        self.loop_exits = prev_loops;
        self.fn_bindings = prev_bindings;
        self.gpu_bindings = prev_gpu;
        self.declared_locals = prev_declared;
        self.places = prev_places;
    }

    /// A resource returned by name, after `return` or as a tail value the
    /// body ends on, moves to the caller, which owns it from then on, so the
    /// scope it was declared in ends without it — as it does for one assigned
    /// to another binding.
    fn consume_returned_resource(
        &mut self,
        returned: &Expression,
        consumed: &mut HashMap<String, ConsumedInfo>,
    ) {
        let ExpressionKind::Identifier(name, _) = &returned.node else {
            return;
        };
        if self.refuses_an_open_capture(name, returned) {
            return;
        }
        let is_resource = self
            .types
            .get(&returned.id)
            .is_some_and(|ty| self.resources.holds(&ty.kind));
        if is_resource && !self.gives_away_a_capture(name, (returned.id, returned.span)) {
            consumed.insert(
                name.clone(),
                ConsumedInfo {
                    ended: None,
                    by_fn: "return".to_string(),
                    at_span: returned.span,
                    chain: vec![],
                    open: None,
                },
            );
            if self.hands_on_its_reference(returned) {
                self.end_owned_scrutinee(name, returned, "return", consumed);
            }
            // A payload binding returned hands the caller its optional's own
            // reference, so lowering reads it as a consumed binding.
            if (self.consumed_arguments.payload_handovers).contains_key(&returned.id) {
                self.consumed_arguments.expressions.insert(returned.id);
            }
        }
    }

    /// Check each declaration's initializer, then bind its name afresh: the
    /// new binding is not consumed.
    fn check_variable_stmt(
        &mut self,
        decls: &[crate::ast::statement::VariableDeclaration],
        consumed: &mut Consumed,
    ) {
        for decl in decls {
            self.check_initializer(decl, consumed);
            consumed.remove(decl.name.as_str());
            self.bind_declared_name(decl);
        }
    }

    /// Check `decl`'s initializer; one that names a resource, or a gpu
    /// binding bound to another gpu binding, moves it to the new binding. A
    /// payload binding so moved ends the scrutinee it was matched out of,
    /// whose own reference the new binding takes.
    fn check_initializer(
        &mut self,
        decl: &crate::ast::statement::VariableDeclaration,
        consumed: &mut Consumed,
    ) {
        let Some(init) = &decl.initializer else {
            return;
        };
        if decl.residency != BindingResidency::Gpu {
            let by_fn = format!("assignment to '{}'", decl.name);
            self.mark_stored_branches(init, (&by_fn, true));
        }
        self.check_expr(init, consumed);
        if decl.residency != BindingResidency::Gpu {
            let by_fn = format!("assignment to '{}'", decl.name);
            self.end_slots_moved_by(init, &by_fn, consumed);
        }
        let ExpressionKind::Identifier(src, _) = &init.node else {
            return;
        };
        let gpu_move = decl.residency == BindingResidency::Gpu && self.gpu_bindings.contains(src);
        if !gpu_move && self.names_a_borrow(init) {
            return;
        }
        if !gpu_move && self.refuses_an_open_capture(src, init) {
            return;
        }
        if let Some(parameter) = self.open_parameter(init).filter(|_| !gpu_move) {
            let by_fn = format!("assignment to '{}'", decl.name);
            self.consume_open_binding((src, init), (by_fn, parameter), true, consumed);
            return;
        }
        if !gpu_move && !self.is_resource_expr(init) {
            return;
        }
        if !gpu_move && self.gives_away_a_capture(src, (init.id, init.span)) {
            return;
        }
        let by_fn = if gpu_move {
            format!("move to gpu binding '{}'", decl.name)
        } else {
            format!("assignment to '{}'", decl.name)
        };
        let info = ConsumedInfo {
            ended: None,
            by_fn,
            at_span: init.span,
            chain: vec![],
            open: None,
        };
        consumed.insert(src.clone(), info);
        if self.hands_on_its_reference(init) {
            self.consumed_arguments.expressions.insert(init.id);
            if !gpu_move {
                let by_fn = format!("assignment to '{}'", decl.name);
                self.end_owned_scrutinee(src, init, &by_fn, consumed);
            }
        }
    }

    /// Record `decl`'s name as a binding of the scope being analysed.
    fn bind_declared_name(&mut self, decl: &crate::ast::statement::VariableDeclaration) {
        if decl.residency == BindingResidency::Gpu {
            self.gpu_bindings.insert(decl.name.clone());
        }
        self.fn_bindings.insert(decl.name.clone());
        self.lent_functions.remove(&decl.name);
        self.forget_matched_binding(&decl.name);
        self.shadow_holding(&decl.name);
        (self.holdings.declarations).insert(decl.name.clone(), decl.name_span);
        self.bind_held_value(&decl.name, decl.initializer.as_deref(), None);
    }

    /// Records what the variable `name` of the scope's own holds once
    /// `value` is bound to it: a value of its own, or one borrowed from the
    /// place `value` reads ([`PlaceFacts::binds_a_borrow`]). A declaration
    /// with no value holds nothing until an assignment records it again.
    /// The value is recorded as a definition of the variable, made by
    /// `assignment` or by its declaration ([`held_by_path`]).
    fn bind_held_value(
        &mut self,
        name: &str,
        value: Option<&Expression>,
        assignment: Option<usize>,
    ) {
        let facts = self.place_facts();
        let borrowed = value.and_then(|value| facts.borrowed_place(value, &self.places));
        let borrows = value.is_some_and(|value| facts.binds_a_borrow(value, &self.places));
        if let Some(value) = value {
            self.record_definition(name, value, (borrows, assignment));
        }
        self.bind_holding(name, borrowed, borrows);
    }

    /// Records the variable `name` of the scope's own holding the result of
    /// the operator call the compound assignment `assignment` to `target`
    /// stores: a value the method makes, which the variable owns whatever
    /// its operands borrow. It is recorded as a definition of the variable
    /// ([`held_by_path`]), its type the target's.
    fn bind_operator_result(&mut self, name: &str, target: &Expression, assignment: usize) {
        self.record_definition(name, target, (false, Some(assignment)));
        self.bind_holding(name, None, false);
    }

    /// Records the variable `name` holding a value borrowed from `borrowed`,
    /// or read out of a place still holding it when `borrows`, or else a
    /// value of its own.
    fn bind_holding(&mut self, name: &str, borrowed: Option<BorrowedPlace>, borrows: bool) {
        let holding = match (borrowed, borrows) {
            (Some(place), _) => Holding::Borrows(Some(Rc::new(place))),
            (None, true) => Holding::Borrows(None),
            (None, false) => Holding::Owns,
        };
        holding.bind(name, &mut self.places);
        self.declared_locals.insert(name.to_string(), holding);
    }

    fn check_if_stmt(
        &mut self,
        cond: &Expression,
        then: &Statement,
        else_: Option<&Statement>,
        consumed: &mut HashMap<String, ConsumedInfo>,
    ) {
        self.check_expr(cond, consumed);
        let before = self.declared_locals.clone();
        let mut then_consumed = consumed.clone();
        self.check_stmt(then, &mut then_consumed);
        let then_exit = self.branch_exit(is_block(then), self.finishes(then));
        self.hold(before.clone());
        let mut else_consumed = consumed.clone();
        let else_exit = match else_ {
            Some(e) => {
                self.check_stmt(e, &mut else_consumed);
                self.branch_exit(is_block(e), self.finishes(e))
            }
            None => (before.clone(), true),
        };
        self.join_branch_exits(before, &[then_exit, else_exit]);
        let arms = [
            (then_consumed, self.finishes(then)),
            (else_consumed, else_.is_none_or(|e| self.finishes(e))),
        ];
        *consumed = join_arms(consumed, arms);
    }

    /// Whether control can reach the end of `stmt`.
    fn finishes(&self, stmt: &Statement) -> bool {
        !self.flow.never_finishes(stmt)
    }

    /// Record the state at a `break` or `continue` with the innermost loop.
    fn note_loop_exit(
        &mut self,
        consumed: &Consumed,
        jumps: impl FnOnce(&mut LoopExits) -> &mut Vec<PathState>,
    ) {
        let Some(mut exits) = self.loop_exits.pop() else {
            return;
        };
        let state = self.jump_state(&exits.entered_with, consumed);
        jumps(&mut exits).push(state);
        self.loop_exits.push(exits);
    }

    /// Record the state at a `return` with the innermost pass body it ends, if
    /// one encloses it: the next index's pass starts from there.
    fn note_pass_return(&mut self, consumed: &Consumed) {
        let Some(pass) = self
            .loop_exits
            .iter()
            .rposition(|exits| exits.return_ends_pass)
        else {
            return;
        };
        let state = self.jump_state(&self.loop_exits[pass].entered_with, consumed);
        self.loop_exits[pass].continues.push(state);
    }

    /// A `while` or `until` tests its condition before every pass, a
    /// `do … while` after every pass.
    fn check_while_stmt(
        &mut self,
        cond: &Expression,
        body: &Statement,
        kind: &WhileStatementType,
        consumed: &mut Consumed,
    ) {
        let pass = match kind {
            WhileStatementType::While | WhileStatementType::Until | WhileStatementType::Forever => {
                LoopPass {
                    leading: Some(cond),
                    body,
                    trailing: None,
                    return_ends_pass: false,
                }
            }
            WhileStatementType::DoWhile | WhileStatementType::DoUntil => LoopPass {
                leading: None,
                body,
                trailing: Some(cond),
                return_ends_pass: false,
            },
        };
        self.check_loop(pass, &HashSet::new(), consumed);
    }

    /// Check one pass of a loop, then the next pass again from the state it
    /// starts in: what the first pass consumed on every path that goes on,
    /// the end of the body, a `continue`, or a `return` that ends a pass body
    /// for its index. A resource the loop consumes and uses again is used
    /// after it was consumed on the pass before. A pass that leaves the loop
    /// (`break`, any other `return`) right after consuming starts no next
    /// pass.
    ///
    /// What each variable holds where a pass starts is settled first, over
    /// every pass ([`Self::settle_holdings_over_passes`]): one body reads
    /// them all, so a variable any pass leaves borrowing borrows from the
    /// first pass on.
    ///
    /// After the loop, what was consumed on any path out of it is consumed:
    /// a failed condition, the end of a pass that goes on, or a `break`.
    /// Only the second pass's new use-after-consume errors are kept; anything
    /// else it reports the first pass already did.
    fn check_loop(
        &mut self,
        pass: LoopPass<'_>,
        loop_variables: &HashSet<String>,
        consumed: &mut Consumed,
    ) {
        self.settle_holdings_over_passes(pass, consumed);
        let entered_holding = self.declared_locals.clone();
        let before = std::mem::take(consumed);
        let mut declared: Vec<String> = loop_variables.iter().cloned().collect();
        names_declared_in(pass.body, &mut declared);
        declared.retain(|name| !before.contains_key(name));
        let PassOutcome { mut next, leaves } = self.check_pass(pass, before.clone());
        if let Some(next) = next.as_mut() {
            forget_names(&mut next.consumed, &declared);
            let consumes_more =
                (next.consumed.keys()).any(|name| !before.contains_key(name.as_str()));
            if !self.rechecking && consumes_more {
                let mut entry = next.consumed.clone();
                merge_consumed_from(&mut entry, &before);
                self.hold(entered_holding.clone());
                self.check_next_pass(pass, entry);
            }
        }
        let mut after = PathState {
            consumed: before,
            holdings: entered_holding,
        };
        for state in leaves.into_iter().chain(next) {
            after.join(state);
        }
        forget_names(&mut after.consumed, &declared);
        (after.holdings).retain(|name, _| self.declared_locals.contains_key(name));
        self.hold(after.holdings);
        *consumed = after.consumed;
    }

    /// Check one pass of a loop from `state`: the leading condition, the
    /// body, and, on the paths that go on, the trailing condition.
    fn check_pass(&mut self, pass: LoopPass<'_>, mut state: Consumed) -> PassOutcome {
        let mut leaves = Vec::new();
        if let Some(test) = pass.leading {
            self.check_expr(test, &mut state);
            leaves.push(PathState {
                consumed: state.clone(),
                holdings: self.declared_locals.clone(),
            });
        }
        self.loop_exits.push(LoopExits {
            breaks: Vec::new(),
            continues: Vec::new(),
            return_ends_pass: pass.return_ends_pass,
            entered_with: self.holdings.declarations.clone(),
        });
        self.check_stmt(pass.body, &mut state);
        let (holdings, finishes) = self.branch_exit(is_block(pass.body), self.finishes(pass.body));
        let (breaks, mut going_on) = (self.loop_exits.pop())
            .map_or_else(Default::default, |exits| (exits.breaks, exits.continues));
        leaves.extend(breaks);
        if finishes {
            going_on.push(PathState {
                consumed: state,
                holdings,
            });
        }
        let mut next = going_on.into_iter().reduce(|mut joined, state| {
            joined.join(state);
            joined
        });
        if let (Some(test), Some(next)) = (pass.trailing, next.as_mut()) {
            self.hold_also(&next.holdings);
            self.check_expr(test, &mut next.consumed);
            next.holdings = self.declared_locals.clone();
            leaves.push(next.clone());
        }
        PassOutcome { next, leaves }
    }

    /// Check `pass` once more from `entry`, the state a second pass starts
    /// in, keeping only the use-after-consume errors the first pass did not
    /// report and none of its warnings.
    fn check_next_pass(&mut self, pass: LoopPass<'_>, entry: Consumed) {
        let (errors_before, warnings_before) = (self.errors.len(), self.warnings.len());
        let rechecking = std::mem::replace(&mut self.rechecking, true);
        self.check_pass(pass, entry);
        self.rechecking = rechecking;
        self.warnings.truncate(warnings_before);
        let mut seen: HashSet<_> = self.errors[..errors_before].iter().map(error_key).collect();
        let new_errors: Vec<TypeError> = self
            .errors
            .drain(errors_before..)
            .filter(|error| seen.insert(error_key(error)))
            .collect();
        self.errors.extend(new_errors);
    }

    /// Consumes the value the `for` statement `statement` walks when the
    /// loop hands it to an `iterator()` that keeps it, as the written call
    /// `iterable.iterator()` does: the loop is a call to the body, or the
    /// vtable slot, the value's type dispatches `iterator()` to.
    fn consume_walked_iterable(
        &mut self,
        statement: usize,
        iter: &Expression,
        consumed: &mut Consumed,
    ) {
        let plan = self.iteration_plans.and_then(|plans| plans.get(&statement));
        let walked = self.resolver().loop_iterator(plan, iter);
        self.consume_loop_receiver(walked, consumed);
    }

    /// Consumes the start of the range a `for` statement writes, `iter`,
    /// when the loop hands it to a `successor()` that keeps its receiver, as
    /// the written call `start.successor()` does
    /// ([`CallResolver::range_successor`]). A start of an open type is
    /// handed to the `successor()` each copy's type runs
    /// ([`Self::hand_open_start_to_successor`]).
    fn consume_stepped_start(&mut self, iter: &Expression, consumed: &mut Consumed) {
        match self.resolver().range_successor(iter) {
            Some(stepped) => self.consume_loop_receiver(Some(stepped), consumed),
            None => self.hand_open_start_to_successor(iter, consumed),
        }
    }

    /// Consumes the binding the start of the range a `for` statement writes,
    /// `iter`, names, when it is a value of an open type, at the copies
    /// whose type's `successor()` keeps its receiver ([`OpenHandOff`]): an
    /// open site, refused after and moved per copy as any open site is.
    fn hand_open_start_to_successor(&mut self, iter: &Expression, consumed: &mut Consumed) {
        let Some(start) = stepped_range_start(iter) else {
            return;
        };
        self.hand_open_value(start, (SUCCESSOR_METHOD_NAME, 0), consumed);
    }

    /// Consumes the binding `value` names, when it is a value of an open
    /// type handed to `method` of that type at `operand`, the receiver
    /// first, at the copies whose type's `method` keeps what it is handed
    /// there ([`OpenHandOff`]): an open site, refused after and moved per
    /// copy as any open site is. A value borrowed from a place, an element
    /// or a local reading one, is refused at those copies instead, as the
    /// same hand-over at a known keeper is
    /// ([`Self::refuses_a_borrowed_place`]).
    fn hand_open_value(
        &mut self,
        value: &Expression,
        (method, operand): (&str, usize),
        consumed: &mut Consumed,
    ) {
        let Some(parameter) = self.open_parameter(value) else {
            return;
        };
        let hand_off = OpenHandOff {
            method: method.to_string(),
            operand,
            argument_of: None,
        };
        let sink = Sink::Function(FunctionId::method(&parameter, method));
        if self.refuses_a_borrowed_place(value, &sink, Some(hand_off.clone())) {
            return;
        }
        let Some(name) = named_binding(value) else {
            return;
        };
        if consumed.contains_key(name) {
            return;
        }
        (self.consumed_arguments.open_hand_offs).insert(value.id, hand_off);
        let by_fn = format!("{parameter}.{method}");
        self.consume_open_value((name, value), (by_fn, parameter), consumed);
    }

    /// Consumes the receiver of a call a loop makes, `called`, when the body
    /// or the vtable slot the call reaches keeps it.
    fn consume_loop_receiver(
        &mut self,
        called: Option<(MethodTargets<'_>, &Expression)>,
        consumed: &mut Consumed,
    ) {
        let Some((method, receiver)) = called else {
            return;
        };
        let Some(summary) = self.receiver_call_summary(&method) else {
            return;
        };
        if summary.directly_escapes(0) {
            let sink = Sink::Method(self.method_sink(&method, 0));
            self.consume_resource_arg(receiver, &sink, 0, consumed);
        }
    }

    /// Checks a loop's body, whose bindings are each an element of the
    /// collection walked, borrowed from `walked` when it is a place, or an
    /// index of a `forall` or `gpu frame`, whose pass a `return` ends.
    fn check_for_stmt(
        &mut self,
        decls: &[crate::ast::statement::VariableDeclaration],
        (body, return_ends_pass): (&Statement, bool),
        consumed: &mut Consumed,
        walked: Option<super::place_reads::BorrowedPlace>,
    ) {
        let prev_bindings = self.fn_bindings.clone();
        let prev_gpu = self.gpu_bindings.clone();
        let prev_declared = self.declared_locals.clone();
        let prev_declarations = self.holdings.declarations.clone();
        let places_mark = self.places.mark();
        let prev_lent = self.lent_functions.clone();
        for d in decls {
            self.lent_functions.remove(&d.name);
            self.fn_bindings.insert(d.name.clone());
            self.shadow_holding(&d.name);
            self.declared_locals.remove(d.name.as_str());
            self.holdings.declarations.remove(d.name.as_str());
            match &walked {
                Some(place) => self.places.bind_borrowed(&d.name, place.clone()),
                None => self.places.forget(&d.name),
            }
        }
        let loop_variables: HashSet<String> = decls.iter().map(|d| d.name.clone()).collect();
        let mut shadowed = Shadowed::new();
        for name in &loop_variables {
            shadow(&mut shadowed, name, consumed);
        }
        let pass = LoopPass {
            leading: None,
            body,
            trailing: None,
            return_ends_pass,
        };
        self.check_loop(pass, &loop_variables, consumed);
        restore_shadowed(consumed, shadowed);
        self.lent_functions = prev_lent;
        self.fn_bindings = prev_bindings;
        self.gpu_bindings = prev_gpu;
        let held_when_shadowed = (loop_variables.iter())
            .map(|name| (name.clone(), prev_declared.get(name).cloned()))
            .collect();
        self.holdings.declarations = prev_declarations;
        self.places.restore(places_mark);
        self.join_declared_locals(prev_declared, &held_when_shadowed);
    }

    /// Processes a block's statement list with scope-exit warning for unconsumed resource vars.
    ///
    /// Variables declared at THIS block level (direct `StatementKind::Variable` stmts) are
    /// tracked. If a resource-typed variable is still live at the end of the block, a W0004
    /// warning is emitted — the drop hook still runs via RC. When the block ends, a name it
    /// declared names the binding it shadowed again, consumed or not as that one was.
    /// A block-valued branch's final `value` is read inside the block, before it ends.
    fn check_block(
        &mut self,
        (stmts, value): (&[Statement], Option<&Expression>),
        consumed: &mut Consumed,
    ) {
        // A local declared in this block stops naming an owned value when the
        // block ends, and a name it shadowed names the outer binding again.
        let prev_declared = self.declared_locals.clone();
        let prev_declarations = self.holdings.declarations.clone();
        let places_mark = self.places.mark();
        let mut scope_resources: Vec<ScopeResource> = Vec::new();
        let mut shadowed = Shadowed::new();
        let mut held_when_shadowed = HeldWhenShadowed::new();
        let mut declared_here = HashSet::new();
        for s in stmts {
            let StatementKind::Variable(decls, _) = &s.node else {
                self.check_block_statement(s, &declared_here, consumed);
                continue;
            };
            for decl in decls {
                self.check_initializer(decl, consumed);
                shadow(&mut shadowed, &decl.name, consumed);
                if prev_declared.contains_key(&decl.name) {
                    let held = self.declared_locals.get(&decl.name).cloned();
                    held_when_shadowed.entry(decl.name.clone()).or_insert(held);
                }
                self.bind_declared_name(decl);
                declared_here.insert(decl.name.clone());
            }
            scope_resources.extend(self.declared_resources(decls, s.span));
        }
        if let Some(value) = value {
            self.check_expr(value, consumed);
        }
        self.holdings.declarations = prev_declarations;
        self.places.restore(places_mark);
        self.join_declared_locals(prev_declared, &held_when_shadowed);
        self.warn_unconsumed_resources(&scope_resources, consumed);
        restore_shadowed(consumed, shadowed);
    }

    /// Checks `stmt`, a statement of a block that declared `declared_here`.
    /// An assignment giving one of those variables, a resource, a value
    /// while it borrows one, or a borrowed value, is recorded as binding it
    /// afresh ([`ConsumedArguments::rebinds_variable`]): it sits in the
    /// block of the variable's own declaration, so every later read of the
    /// variable reads what the assignment gives it.
    fn check_block_statement(
        &mut self,
        stmt: &Statement,
        declared_here: &HashSet<String>,
        consumed: &mut Consumed,
    ) {
        let rebinding = self.rebound_variable(stmt, declared_here);
        let borrowed_before = rebinding.is_some_and(|(_, name)| self.borrows(name));
        self.check_stmt(stmt, consumed);
        let Some((assignment, name)) = rebinding else {
            return;
        };
        if borrowed_before || self.borrows(name) {
            (self.consumed_arguments.rebound_variables).insert(assignment);
        }
    }

    /// The assignment `stmt` is and the variable it writes, when it gives a
    /// whole variable of `declared_here` on the host a resource other than
    /// its own value: a plain one's right-hand side, or the result of the
    /// operator call a compound one stores, a value the method makes.
    // An assignment in a nested block (`var y = l[0]`, then
    // `if c: y = Handle(9)`) is not a rebinding: after the block the name
    // reaches either value. Such a variable is held by path
    // ([`held_by_path`]), and none of its assignments is split.
    fn rebound_variable<'s>(
        &self,
        stmt: &'s Statement,
        declared_here: &HashSet<String>,
    ) -> Option<(usize, &'s str)> {
        let StatementKind::Expression(expr) = &stmt.node else {
            return None;
        };
        let ExpressionKind::Assignment(lhs, op, rhs) = &expr.node else {
            return None;
        };
        let LeftHandSideExpression::Identifier(_) = lhs.as_ref() else {
            return None;
        };
        let target = lhs.expression();
        let name = named_binding(target)?;
        let gives_another_resource = match op.binary_op() {
            Some(_) => self.is_resource_expr(target),
            None => named_binding(rhs) != Some(name) && self.is_resource_expr(rhs),
        };
        let is_own_resource = declared_here.contains(name)
            && !self.gpu_bindings.contains(name)
            && !self.tail_values.contains(&expr.id)
            && gives_another_resource;
        is_own_resource.then_some((expr.id, name))
    }

    /// The resources `decls` declare a binding of their own for, each with
    /// its type as Miri spells it (`Conn`, `T`, `(Conn, int)`) and `span`: a
    /// binding borrowing its value leaves releasing it to the place it was
    /// read out of, as `let a = t.0` borrows the element `t` keeps and
    /// releases. A destructuring binding hands its tuple's elements to its
    /// parts, which declare the resources among them. In a body compiled
    /// once per copy, a type naming one of the body's type parameters may be
    /// a resource at some copies only ([`Self::held_at_copies`]).
    fn declared_resources(
        &self,
        decls: &[crate::ast::statement::VariableDeclaration],
        span: Span,
    ) -> Vec<ScopeResource> {
        decls
            .iter()
            .filter(|decl| !decl.destructures())
            .filter_map(|decl| {
                let init = decl.initializer.as_ref()?;
                let ty = self.types.get(&init.id)?;
                let borrows = self.borrows(&decl.name);
                let held_at_copies = self.held_at_copies(ty)?;
                if borrows {
                    return None;
                }
                Some(ScopeResource {
                    name: decl.name.clone(),
                    spelled: spelled_type(ty, WHOLE_TYPE),
                    span,
                    has_drop_method: runs_drop_hook(&ty.kind, self.type_definitions),
                    held_at_copies,
                })
            })
            .collect()
    }

    /// At which copies of the body analysed a value of `ty` holds a
    /// resource: `Some(None)` at every copy, `Some(Some((body, ty)))` only at
    /// the copies of `body` binding a type parameter `ty` names so that it
    /// is one, and `None` at none. Outside a body compiled once per copy, a
    /// type holds one at its single copy or at none. A bound of an open
    /// parameter does not decide it: the type each copy binds the parameter
    /// to does.
    fn held_at_copies(&self, ty: &Type) -> Option<Option<(OpenBody, Type)>> {
        let Some(open) = &self.open_body else {
            return self.resources.holds(&ty.kind).then_some(None);
        };
        let held_where = |is_resource: bool| {
            let parameter = |name: &str| open.opens(name).then_some(is_resource);
            self.resources.holds_given(&ty.kind, &parameter)
        };
        if held_where(false) {
            return Some(None);
        }
        held_where(true).then(|| Some((open.clone(), ty.clone())))
    }

    /// Warn for each resource of `scope_resources` its scope ends without
    /// consuming: at once for one held at every copy of the body, and, for
    /// one held only at some copies, when a copy the program reaches holds
    /// it ([`OpenWarning`]).
    fn warn_unconsumed_resources(
        &mut self,
        scope_resources: &[ScopeResource],
        consumed: &Consumed,
    ) {
        let unconsumed = (scope_resources.iter())
            .filter(|resource| !consumed.contains_key(resource.name.as_str()));
        for resource in unconsumed {
            let warning = unconsumed_warning(resource);
            match &resource.held_at_copies {
                Some((body, ty)) => self.open_warnings.push(OpenWarning {
                    warning,
                    body: body.clone(),
                    ty: ty.clone(),
                }),
                None => self.warnings.push(warning),
            }
        }
    }

    /// A use of the binding `name`, written `expr`: refused after a
    /// consumption, or, for a payload binding a write to or a move of its
    /// matched value ended, where it reads a resource or names the payload
    /// in place.
    fn check_name_use(&mut self, name: &str, expr: &Expression, consumed: &Consumed) {
        self.note_capture(name, expr);
        let ended = (consumed.get(name)).filter(|info| info.ended.is_some());
        match ended.cloned() {
            Some(info) => self.refuse_use_after_matched_write((name, expr), &info),
            None => self.report_use_after_consume(name, expr.span, consumed),
        }
    }

    fn check_expr(&mut self, expr: &Expression, consumed: &mut HashMap<String, ConsumedInfo>) {
        match &expr.node {
            ExpressionKind::Identifier(name, _) => {
                self.check_name_use(name, expr, consumed);
                self.consume_stored_branch(expr, consumed);
            }
            // `super` is a read of the receiver.
            ExpressionKind::Super => {
                self.note_capture(RECEIVER_PARAM_NAME, expr);
                self.report_use_after_consume(RECEIVER_PARAM_NAME, expr.span, consumed)
            }
            ExpressionKind::Call(callee, args) => {
                let written_before = self.closure_writes.len();
                self.call_handovers.push(HashSet::new());
                self.check_call_expr((expr.id, callee), args, consumed);
                self.call_handovers.pop();
                let call = (callee.as_ref(), args.as_slice(), written_before);
                self.end_bindings_written_by_call(expr, call, consumed);
            }
            ExpressionKind::Member(e, _)
            | ExpressionKind::Unary(_, e)
            | ExpressionKind::Guard(_, e)
            | ExpressionKind::NamedArgument(_, e)
            | ExpressionKind::Cast(e, _) => self.check_expr(e, consumed),
            ExpressionKind::Binary(l, op, r) => {
                self.check_expr(l, consumed);
                self.check_expr(r, consumed);
                self.consume_operator_operands((l, op, r), consumed);
            }
            ExpressionKind::Logical(l, _, r) | ExpressionKind::Index(l, r) => {
                self.check_expr(l, consumed);
                self.check_expr(r, consumed);
            }
            ExpressionKind::Assignment(..) => {
                self.check_assignment_expr(expr, ValueUse::Read, consumed);
            }
            ExpressionKind::Conditional(then, cond, else_, _) => {
                self.check_conditional_expr(then, cond, else_.as_deref(), consumed)
            }
            ExpressionKind::Range(start, end_, _) => {
                self.check_expr(start, consumed);
                if let Some(e) = end_ {
                    self.check_expr(e, consumed);
                }
            }
            // A list literal is built only by the compiler, never parsed from
            // source (`[a]` is an array literal), so its elements are read.
            ExpressionKind::FormattedString(parts, _) | ExpressionKind::List(parts) => {
                self.check_each(parts, consumed)
            }
            ExpressionKind::Array(elems, _) => {
                self.check_each(elems, consumed);
                self.consume_literal_elements(StoringLiteral::Array, elems, consumed);
            }
            ExpressionKind::Tuple(elems) => {
                self.check_each(elems, consumed);
                self.consume_literal_elements(StoringLiteral::Tuple, elems, consumed);
            }
            ExpressionKind::Set(elems) => {
                self.check_each(elems, consumed);
                self.consume_literal_elements(StoringLiteral::Set, elems, consumed);
            }
            ExpressionKind::Map(pairs) => {
                let entries = pairs.iter().flat_map(|(k, v)| [k, v]);
                for part in entries.clone() {
                    self.check_expr(part, consumed);
                }
                self.consume_literal_elements(StoringLiteral::Map, entries, consumed);
            }
            ExpressionKind::Match(scrutinee, branches) => {
                self.check_match_expr(scrutinee, branches, consumed);
            }
            ExpressionKind::EnumValue(name, values) => {
                self.check_expr(name, consumed);
                self.check_each(values, consumed);
            }
            ExpressionKind::Lambda(lambda) => {
                self.refuse_ended_captures((expr, lambda), consumed);
                self.refuse_places_a_lambda_keeps(lambda);
                let captured = self.check_lambda_expr(expr.id, lambda);
                self.consume_captures(expr.id, &captured, consumed);
            }
            ExpressionKind::Block(stmts, final_expr) => {
                self.check_block((stmts, Some(final_expr)), consumed)
            }
            ExpressionKind::Literal(_)
            | ExpressionKind::Type(_, _)
            | ExpressionKind::GenericType(_, _, _)
            | ExpressionKind::TypeDeclaration(_, _, _, _)
            | ExpressionKind::StructMember(_, _)
            | ExpressionKind::ImportPath(_, _) => {}
        }
    }

    /// `then if cond else else_`: the condition runs first, then one branch,
    /// and what either branch consumed is consumed after it.
    fn check_conditional_expr(
        &mut self,
        then: &Expression,
        cond: &Expression,
        else_: Option<&Expression>,
        consumed: &mut Consumed,
    ) {
        self.check_expr(cond, consumed);
        let then_ends = !self.flow.never_ends(then);
        let else_ends = else_.is_none_or(|e| !self.flow.never_ends(e));
        let before = self.declared_locals.clone();
        let mut then_consumed = consumed.clone();
        self.check_expr(then, &mut then_consumed);
        let then_exit = self.branch_exit(is_block_value(then), then_ends);
        self.hold(before.clone());
        let mut else_consumed = consumed.clone();
        let else_exit = match else_ {
            Some(e) => {
                self.check_expr(e, &mut else_consumed);
                self.branch_exit(is_block_value(e), else_ends)
            }
            None => (before.clone(), true),
        };
        self.join_branch_exits(before, &[then_exit, else_exit]);
        *consumed = join_arms(
            consumed,
            [(then_consumed, then_ends), (else_consumed, else_ends)],
        );
    }

    fn check_each(&mut self, exprs: &[Expression], consumed: &mut HashMap<String, ConsumedInfo>) {
        for e in exprs {
            self.check_expr(e, consumed);
        }
    }

    /// The assignment `lhs = rhs`, whose own value `value_use` says is read
    /// or discarded.
    /// A payload binding the store hands on, into a variable, a field or an
    /// element, ends its matched scrutinee only where the assignment's value
    /// is discarded: the store then takes the scrutinee's own reference,
    /// which leaves no value for the assignment to give back; the type
    /// checker refuses reading the value of an assignment at all. A
    /// compound `lhs op= rhs` stores the result of the operator's method
    /// call, which keeps its operands as `lhs op rhs` does
    /// ([`Self::consume_compound_operands`]). What reaching the target
    /// computes is checked between the value and the store
    /// ([`Self::check_target_operands`]).
    fn check_assignment_expr(
        &mut self,
        assignment: &Expression,
        value_use: ValueUse,
        consumed: &mut HashMap<String, ConsumedInfo>,
    ) {
        let ExpressionKind::Assignment(lhs, op, rhs) = &assignment.node else {
            return;
        };
        let target = lhs.expression();
        let rebound = match lhs.as_ref() {
            LeftHandSideExpression::Identifier(_) => named_binding(target),
            LeftHandSideExpression::Member(_) | LeftHandSideExpression::Index(_) => None,
        };
        match op.binary_op() {
            Some(operator) => {
                self.check_expr(rhs, consumed);
                self.consume_compound_operands((target, &operator, rhs), consumed);
            }
            None => {
                let ends_scrutinee = matches!(value_use, ValueUse::Discarded);
                let by_fn = format!("assignment to '{}'", value_spelling(target));
                self.mark_stored_branches(rhs, (&by_fn, ends_scrutinee));
                self.check_expr(rhs, consumed);
                self.check_target_operands(target, consumed);
                self.consume_assigned_value(rebound, rhs, (&by_fn, ends_scrutinee), consumed);
            }
        }
        if let Some(name) = rebound {
            self.refuse_assignment_through_ended_place(target, consumed);
            self.rebind_assigned_variable(name, assignment, consumed);
        }
        self.end_bindings_assigned(target, consumed);
    }

    /// Records what the variable `name` holds once the assignment
    /// `assignment` stores into it: the right-hand side of a plain
    /// assignment ([`Self::bind_held_value`]), and the operator's result for
    /// a compound one, which is the variable's own however its operands are
    /// held ([`Self::bind_operator_result`]). A variable of an enclosing
    /// scope is bound to no place.
    fn rebind_assigned_variable(
        &mut self,
        name: &str,
        assignment: &Expression,
        consumed: &mut Consumed,
    ) {
        consumed.remove(name);
        let ExpressionKind::Assignment(lhs, op, rhs) = &assignment.node else {
            return;
        };
        if !self.declared_locals.contains_key(name) {
            self.places.forget(name);
            return;
        }
        match op.binary_op() {
            Some(_) => self.bind_operator_result(name, lhs.expression(), assignment.id),
            None => self.bind_held_value(name, Some(rhs), Some(assignment.id)),
        }
    }

    /// Moves the resource binding `value` names into the target of a plain
    /// assignment, spelled `by_fn`, unless the target is the variable
    /// `rebound` and `value` is that variable again, or a variable borrowing
    /// its value out of a place, which moves nothing.
    fn consume_assigned_value(
        &mut self,
        rebound: Option<&str>,
        value: &Expression,
        (by_fn, ends_scrutinee): (&str, bool),
        consumed: &mut Consumed,
    ) {
        let rebinds_own_variable =
            rebound.is_some_and(|name| self.declared_locals.contains_key(name));
        let moves_nothing = rebinds_own_variable && self.names_a_borrow(value);
        if !moves_nothing && (rebound.is_none() || rebound != named_binding(value)) {
            self.consume_stored_binding((by_fn, ends_scrutinee), value, consumed);
        }
    }

    /// Marks each resource binding a `literal`'s element (a map literal's
    /// key or value) names moved into the literal: an element is a place, so
    /// writing a resource there moves it as storing it in any other place
    /// does. A payload binding so written ends its matched scrutinee, whose
    /// own reference the literal takes.
    /// A resource written as two elements would have two holders, and is
    /// refused at the second.
    fn consume_literal_elements<'e>(
        &mut self,
        literal: StoringLiteral,
        elements: impl IntoIterator<Item = &'e Expression> + Clone,
        consumed: &mut Consumed,
    ) {
        let consumed_before: HashSet<String> = consumed.keys().cloned().collect();
        for element in elements.clone() {
            self.consume_stored_binding((literal.spelling(), true), element, consumed);
        }
        let refusal = |name: &str, span| written_again_error(literal, name, span);
        self.refuse_a_resource_kept_twice(elements, refusal, (&consumed_before, consumed));
    }

    /// Marks the resource binding `value` names moved into the place a store,
    /// spelled `by_fn`, writes it to, and records it for lowering to end
    /// where it is stored: a resource has one owner, so storing it in a
    /// variable, a field or an element moves it there. When
    /// `ends_scrutinee`, a payload binding stored ends the scrutinee it was
    /// matched out of ([`Self::end_owned_scrutinee`]), and the store takes
    /// the scrutinee's own reference. A value of an open type the scope owns
    /// is consumed at an open site ([`Self::consume_open_binding`]), moved at
    /// each copy reading it as a resource.
    fn consume_stored_binding(
        &mut self,
        (by_fn, ends_scrutinee): (&str, bool),
        value: &Expression,
        consumed: &mut Consumed,
    ) {
        self.end_slots_moved_by(value, by_fn, consumed);
        let Some(src) = named_binding(value) else {
            return;
        };
        if self.refuses_an_open_capture(src, value) {
            return;
        }
        let open = self
            .open_parameter(value)
            .filter(|_| !self.names_a_borrow(value));
        if let Some(parameter) = open {
            let site = (by_fn.to_string(), parameter);
            self.consume_open_binding((src, value), site, ends_scrutinee, consumed);
            return;
        }
        if !self.is_resource_expr(value) || self.gives_away_a_capture(src, (value.id, value.span)) {
            return;
        }
        let info = ConsumedInfo {
            ended: None,
            by_fn: by_fn.to_string(),
            at_span: value.span,
            chain: vec![],
            open: None,
        };
        consumed.insert(src.to_string(), info);
        if self.hands_on_its_reference(value) {
            self.consumed_arguments.expressions.insert(value.id);
            if ends_scrutinee {
                self.end_owned_scrutinee(src, value, by_fn, consumed);
            }
        }
    }

    /// Refuses each payload binding the closure `lambda`, created at
    /// `created`, captures after a write to or a move of its matched value
    /// ended it: a closure holds a copy of what it captures, taken where it
    /// is created, so the capture is a read there. Its body is checked on
    /// its own, where the enclosing scope's endings are not seen.
    fn refuse_ended_captures(
        &mut self,
        (created, lambda): (&Expression, &crate::ast::expression::LambdaData),
        consumed: &Consumed,
    ) {
        let mut captured: Vec<String> = collect_lambda_captures(lambda).into_iter().collect();
        captured.sort();
        for name in captured {
            let ended = consumed.get(&name).filter(|info| info.ended.is_some());
            if let Some(info) = ended.cloned() {
                self.refuse_use_after_matched_write((&name, created), &info);
            }
        }
    }

    /// Checks the body of the closure `id`, which does not own what it
    /// captures, and returns the resources it captures.
    fn check_lambda_expr(
        &mut self,
        id: usize,
        lambda: &crate::ast::expression::LambdaData,
    ) -> Vec<Capture> {
        let body_scope = self.capture_scopes.closures.get(&id);
        self.closures.push(ClosureCaptures {
            body_scope: body_scope.copied(),
            reads_receiver: collect_lambda_captures(lambda).contains(RECEIVER_PARAM_NAME),
            resources: Vec::new(),
        });
        let prev_bindings = self.fn_bindings.clone();
        let prev_declared = std::mem::take(&mut self.declared_locals);
        let prev_declarations = std::mem::take(&mut self.holdings.declarations);
        let places_mark = self.places.mark();
        let prev_lent = self.lent_functions.clone();
        for p in &lambda.params {
            self.fn_bindings.insert(p.name.clone());
            self.places.forget(&p.name);
            self.lent_functions.remove(&p.name);
        }
        let prev_loops = std::mem::take(&mut self.loop_exits);
        let mut lambda_consumed = HashMap::new();
        self.check_stmt(&lambda.body, &mut lambda_consumed);
        self.lent_functions = prev_lent;
        self.loop_exits = prev_loops;
        self.fn_bindings = prev_bindings;
        self.declared_locals = prev_declared;
        self.holdings.declarations = prev_declarations;
        self.places.restore(places_mark);
        self.closures
            .pop()
            .map_or_else(Vec::new, |closure| closure.resources)
    }

    /// Records `name`, read at `expr`, as a resource each enclosing closure
    /// captures whose body reads it from the scope that creates the closure:
    /// a closure nested in another is built from the outer one's
    /// environment, so a read in the nested one is a capture of both.
    fn note_capture(&mut self, name: &str, expr: &Expression) {
        if self.closures.is_empty() {
            return;
        }
        let open = self.open_parameter(expr);
        if open.is_none() && !self.is_resource_expr(expr) {
            return;
        }
        let hands_on = self.hands_on_its_reference(expr);
        let scopes = self.capture_scopes;
        for closure in &mut self.closures {
            let first_read = !closure.resources.iter().any(|seen| seen.name == name);
            if first_read && closure.reads_from_outside(name, expr.id, scopes) {
                closure.resources.push(Capture {
                    name: name.to_string(),
                    span: expr.span,
                    expression: expr.id,
                    hands_on,
                    open: open.clone(),
                });
            }
        }
    }

    /// A kept closure holds what it captures, so creating it consumes each
    /// captured resource; capturing one already consumed is a use of it.
    /// Records each one the closure `lambda` takes over for lowering, which
    /// ends the binding where the closure is created. A value of an open type
    /// is consumed at an open site, the read the capture is first made at,
    /// and so taken over only at the copies reading it as a resource. A
    /// capture of the closure creating this one is refused, a value of an
    /// open type only at the copies reading it as a resource.
    fn consume_captures(&mut self, lambda: usize, captured: &[Capture], consumed: &mut Consumed) {
        for capture in captured {
            let read = (capture.expression, capture.span);
            if self.refuses_an_open_capture_at(&capture.name, read, capture.open.as_deref())
                || self.gives_away_a_capture(&capture.name, read)
            {
                continue;
            }
            if consumed.contains_key(&capture.name) {
                self.report_use_after_consume(&capture.name, capture.span, consumed);
                continue;
            }
            let open = (capture.open.clone()).map(|parameter| OpenSite {
                parameter,
                expression: capture.expression,
            });
            let hands_on = capture.hands_on && !self.borrows(&capture.name);
            if hands_on || open.is_some() {
                let taken = self.consumed_arguments.captures.entry(lambda).or_default();
                taken.push(TakenCapture {
                    name: capture.name.clone(),
                    open_site: open.as_ref().map(|site| site.expression),
                });
            }
            consumed.insert(
                capture.name.clone(),
                ConsumedInfo {
                    ended: None,
                    by_fn: "a closure that captures it".to_string(),
                    at_span: capture.span,
                    chain: vec![],
                    open,
                },
            );
        }
    }

    /// Whether the read `read` of `name` names a capture of the closure
    /// whose body is analysed.
    fn reads_a_capture(&self, name: &str, read: usize) -> bool {
        (self.closures.last())
            .is_some_and(|closure| closure.reads_from_outside(name, read, self.capture_scopes))
    }

    /// Refuses handing on `name`, read at `read`, when the read names a
    /// capture of the closure whose body is analysed: the closure does not
    /// own what it captures, so it cannot keep, move, return or capture it
    /// into a closure it keeps.
    fn gives_away_a_capture(&mut self, name: &str, (read, span): (usize, Span)) -> bool {
        let captured = self.reads_a_capture(name, read);
        if captured {
            self.errors.push(given_away_capture_error(name, span));
        }
        captured
    }

    /// Refuses handing on `name`, which `expr` names as a value of an open
    /// type, when it is a capture of the closure whose body is analysed: at
    /// each copy reading the value as a resource, as
    /// [`Self::gives_away_a_capture`] refuses a resource. The site consumes
    /// nothing, so no copy moves the capture. Whether it was refused.
    fn refuses_an_open_capture(&mut self, name: &str, expr: &Expression) -> bool {
        let parameter = self.open_parameter(expr);
        self.refuses_an_open_capture_at(name, (expr.id, expr.span), parameter.as_deref())
    }

    /// [`Self::refuses_an_open_capture`] for `name`, read at `read` as a
    /// value of the open type `parameter` when it is one: a capture a
    /// nested closure takes over records the parameter where its body first
    /// reads it.
    fn refuses_an_open_capture_at(
        &mut self,
        name: &str,
        (read, span): (usize, Span),
        parameter: Option<&str>,
    ) -> bool {
        let captured = self.reads_a_capture(name, read);
        let (Some(parameter), Some(body)) = (parameter.filter(|_| captured), &self.open_body)
        else {
            return false;
        };
        self.open_refusals.push(OpenRefusal {
            error: given_away_capture_error(name, span),
            body: body.clone(),
            parameter: parameter.to_string(),
            handed_to: None,
        });
        true
    }

    fn report_use_after_consume(
        &mut self,
        name: &str,
        span: Span,
        consumed: &HashMap<String, ConsumedInfo>,
    ) {
        if let Some(info) = consumed.get(name).filter(|i| i.ended.is_none()) {
            let error = TypeError {
                kind: TypeErrorKind::Coded {
                    code: DiagnosticCode::OwnUseOfMovedValue,
                    message: format!(
                        "'{}' was consumed by '{}' and cannot be used again\n  fix: use '{}' before the call that keeps it, or pass it to a function that only reads it",
                        name, info.by_fn, name
                    ),
                    help: None,
                    expected: None,
                    actual: None,
                },
                span,
                source_override: None,
                repair: None,
                related: info.chain.clone(),
            };
            self.refuse(error, info);
        }
    }

    /// Reports `error`, a use of a binding after `info` consumed it: for the
    /// program, or, when it consumed a value of an open type, at each copy
    /// reading it as a resource; the consuming site then keeps a funded copy
    /// at every copy, the ones built where the type checker does not see
    /// them included.
    fn refuse(&mut self, error: TypeError, info: &ConsumedInfo) {
        match (&info.open, &self.open_body) {
            (Some(site), Some(body)) => {
                self.consumed_arguments
                    .open_expressions_used_after
                    .insert(site.expression);
                let handed_to =
                    (self.consumed_arguments.open_hand_offs.get(&site.expression)).cloned();
                self.open_refusals.push(OpenRefusal {
                    error,
                    body: body.clone(),
                    parameter: site.parameter.clone(),
                    handed_to,
                });
            }
            (Some(_), None) | (None, _) => self.errors.push(error),
        }
    }

    /// The open parameter the value `expr` names is, in the body being
    /// analysed, when that body is compiled per copy
    /// ([`OpenBody::parameter_of`]).
    fn open_parameter(&self, expr: &Expression) -> Option<String> {
        let ty = self.types.get(&expr.id)?;
        (self.open_body.as_ref())?.parameter_of(&ty.kind, self.type_definitions)
    }

    /// Marks the binding `name`, which `expr` names as a value of the open
    /// type `parameter`, consumed by `by_fn`, and records the site so each
    /// copy reading the value as a resource consumes it there.
    fn consume_open_value(
        &mut self,
        (name, expr): (&str, &Expression),
        (by_fn, parameter): (String, String),
        consumed: &mut Consumed,
    ) {
        self.consumed_arguments.open_expressions.insert(expr.id);
        let info = ConsumedInfo {
            ended: None,
            by_fn,
            at_span: expr.span,
            chain: Vec::new(),
            open: Some(OpenSite {
                parameter,
                expression: expr.id,
            }),
        };
        consumed.insert(name.to_string(), info);
    }

    /// Consumes the binding `name`, which `expr` names as a value of the
    /// open type `parameter`, at an open site of `by_fn`
    /// ([`Self::consume_open_value`]). When `ends_scrutinee`, a payload a
    /// pattern bound out of a matched value the scope owns takes that value
    /// with it at the copies reading the payload as a resource
    /// ([`Self::end_owned_scrutinee_at`]), as the same site written at a
    /// resource type does, so the copy hands on the matched value's own
    /// reference rather than a retained copy beside it.
    fn consume_open_binding(
        &mut self,
        (name, expr): (&str, &Expression),
        (by_fn, parameter): (String, String),
        ends_scrutinee: bool,
        consumed: &mut Consumed,
    ) {
        let site = OpenSite {
            parameter: parameter.clone(),
            expression: expr.id,
        };
        self.consume_open_value((name, expr), (by_fn.clone(), parameter), consumed);
        if ends_scrutinee {
            self.end_owned_scrutinee_at((name, expr), &by_fn, Some(site), consumed);
        }
    }

    /// Each arm starts from the state after the scrutinee. A name an arm's
    /// pattern binds is the arm's own: unconsumed while the arm runs, and
    /// naming the outer binding again, consumed or not as it was, after it.
    fn check_match_expr(
        &mut self,
        scrutinee: &Expression,
        branches: &[crate::ast::pattern::MatchBranch],
        consumed: &mut Consumed,
    ) {
        self.check_expr(scrutinee, consumed);
        let is_bound = |name: &str| self.fn_bindings.contains(name);
        let origin = (self.place_facts()).scrutinee_origin(scrutinee, &self.places, is_bound);
        let before = self.declared_locals.clone();
        let mut exits = Vec::with_capacity(branches.len());
        let mut arms: Vec<(Consumed, bool)> = Vec::with_capacity(branches.len());
        for branch in branches {
            self.hold(before.clone());
            let arm = self.check_match_arm((scrutinee, branch), &origin, consumed);
            exits.push(self.branch_exit(true, arm.1));
            arms.push(arm);
        }
        self.join_branch_exits(before, &exits);
        *consumed = join_arms(consumed, arms);
    }

    /// Check one arm of a match over `subject` from `before`, returning the
    /// state at its end and whether control reaches it.
    fn check_match_arm(
        &mut self,
        (subject, branch): (&Expression, &crate::ast::pattern::MatchBranch),
        origin: &ScrutineeOrigin,
        before: &Consumed,
    ) -> (Consumed, bool) {
        let mut arm_consumed = before.clone();
        let prev_bindings = self.fn_bindings.clone();
        let prev_declared = self.declared_locals.clone();
        let places_mark = self.places.mark();
        let mut arm_bindings = HashSet::new();
        for pat in &branch.patterns {
            collect_pattern_bindings(pat, &mut arm_bindings);
        }
        let held_when_shadowed: HeldWhenShadowed = (arm_bindings.iter())
            .map(|name| (name.clone(), prev_declared.get(name).cloned()))
            .collect();
        let mut shadowed = Shadowed::new();
        for name in &arm_bindings {
            shadow(&mut shadowed, name, &mut arm_consumed);
            self.shadow_holding(name);
        }
        (self.declared_locals).retain(|name, _| !arm_bindings.contains(name));
        let prev_declarations = self.holdings.declarations.clone();
        (self.holdings.declarations).retain(|name, _| !arm_bindings.contains(name));
        self.places.bind_arm(&arm_bindings, origin);
        let prev_lent = self.lent_functions.clone();
        self.lent_functions
            .retain(|name, _| !arm_bindings.contains(name));
        let entered = self.enter_matched_arm((subject, branch), &arm_bindings);
        self.fn_bindings.extend(arm_bindings);
        if let Some(guard) = &branch.guard {
            self.check_expr(guard, &mut arm_consumed);
        }
        self.check_stmt(&branch.body, &mut arm_consumed);
        if is_block(&branch.body) {
            let (left, _) = self.branch_exit(true, true);
            self.hold_also(&left);
        }
        if entered {
            self.matched_arms.pop();
        }
        self.lent_functions = prev_lent;
        self.fn_bindings = prev_bindings;
        self.holdings.declarations = prev_declarations;
        self.places.restore(places_mark);
        self.join_declared_locals(prev_declared, &held_when_shadowed);
        restore_shadowed(&mut arm_consumed, shadowed);
        (arm_consumed, self.finishes(&branch.body))
    }

    /// The call resolver, reading the bodies with a summary.
    fn resolver(&self) -> CallResolver<'a> {
        CallResolver {
            types: self.types,
            type_defs: self.type_definitions,
            callees: self.callees,
            bodies: KnownBodies::Summarized(self.escape_summaries),
        }
    }

    /// The bodies a call of `callee` may run ([`CallResolver::call`]): a
    /// name this body binds holds a function value.
    fn call_target<'e>(&self, callee: &'e Expression) -> CallTarget<'e>
    where
        'a: 'e,
    {
        self.resolver()
            .call(callee, |name| self.fn_bindings.contains(name))
    }

    /// The escape summary of the bodies the method `method` a call names may
    /// run, or, for a call naming no method, of the function `target`
    /// names, each at the types the call `call_id` through `callee` binds
    /// ([`Self::summary_at_call`]).
    fn call_summaries(
        &self,
        (method, target): (Option<&MethodTargets<'_>>, &CallTarget<'_>),
        call: (usize, &Expression),
    ) -> (Option<EscapeSummary>, Option<EscapeSummary>) {
        let method_summary = method.and_then(|method| self.method_call_summary(method));
        let free_fn_summary = (method_summary.is_none())
            .then(|| self.free_function_summary(target))
            .flatten();
        let at_call = |summary| self.summary_at_call(summary, call);
        (method_summary.map(at_call), free_fn_summary.map(at_call))
    }

    /// `summary`, of the body the call `call_id` through `callee` runs, at
    /// the types the call binds: a parameter the body hands to a method of
    /// one of its type parameters is kept where the bound type's method
    /// keeps it ([`hand_off_keeps::summary_at_call`]).
    fn summary_at_call(
        &self,
        summary: EscapeSummary,
        (call_id, callee): (usize, &Expression),
    ) -> EscapeSummary {
        if summary.parameter_method_hand_offs.is_empty() {
            return summary;
        }
        let facts = (self.types, self.type_definitions);
        let bindings = call_bindings(call_id, callee, facts, self.facts.call_mappings);
        let summaries = self.escape_summaries;
        hand_off_keeps::summary_at_call(summary, &bindings, &self.resolver(), summaries)
    }

    /// The escape summary of the function a call to `target` names; `None`
    /// for a call through a function value this body binds, or of no
    /// function.
    fn free_function_summary(&self, target: &CallTarget<'_>) -> Option<EscapeSummary> {
        let CallTarget::Function(function) = target else {
            return None;
        };
        self.escape_summaries.get(function).cloned()
    }

    fn check_call_expr(
        &mut self,
        (call_id, callee): (usize, &Expression),
        args: &[Expression],
        consumed: &mut HashMap<String, ConsumedInfo>,
    ) {
        if let Some(receiver) = self.drop_hook_receiver(callee, args) {
            self.check_drop_hook_call(receiver, consumed);
            return;
        }
        let fn_name = self.extract_callee_name(callee);
        let target = self.call_target(callee);
        let method = match &target {
            CallTarget::Method(method) => Some(method),
            CallTarget::Function(_)
            | CallTarget::ParameterMethod(..)
            | CallTarget::Bound(_)
            | CallTarget::Field(_)
            | CallTarget::Opaque
            | CallTarget::Unnamed => None,
        };
        let (method_summary, free_fn_summary) =
            self.call_summaries((method, &target), (call_id, callee));

        let has_no_summary = method_summary.is_none() && free_fn_summary.is_none();
        let is_dynamic_fn = has_no_summary && calls_unseen_value(&target);
        let lent_here = (self.lent_positions_called(callee)).filter(|_| is_dynamic_fn);

        self.check_expr(callee, consumed);
        for arg in args {
            self.check_argument(arg, consumed);
        }
        self.record_lent_closures(args);

        self.refuse_keepers_handed_to_lenders(callee, args);
        self.record_element_copies(callee, args);
        // A GPU atomic built-in writes through the buffer it is handed and
        // keeps nothing, so the buffer stays usable after the call.
        if has_no_summary && is_gpu_atomic_builtin(callee) {
            return;
        }

        let consumed_before: HashSet<String> = consumed.keys().cloned().collect();
        if let Some(lent) = lent_here {
            self.consume_through_lending_parameter((callee, &fn_name, &lent), args, consumed);
            self.forget_lent_closures(args, &consumed_before, consumed);
            let passed = args.iter().flat_map(passed_bindings);
            self.refuse_a_kept_resource_passed_again(passed, &fn_name, &consumed_before, consumed);
            return;
        }
        let summaries = (method_summary.as_ref(), free_fn_summary.as_ref());
        self.refuse_kept_defaults((callee, args, &fn_name), summaries);
        let called = (summaries.0.or(summaries.1), summaries.0.is_some());
        let relayed = self.relayed_operands((call_id, callee), args, called);
        self.consume_call_arguments(
            callee,
            args,
            &fn_name,
            (method_summary, method, free_fn_summary),
            is_dynamic_fn,
            consumed,
        );
        let relay_sink = Sink::Function(self.named_callee(callee, &fn_name));
        self.hand_relayed_operands(relayed, &relay_sink, consumed);
        self.forget_lent_closures(args, &consumed_before, consumed);
        let receiver = match &written_callee(callee).node {
            ExpressionKind::Member(object, _) => Some(object.as_ref()),
            _ => None,
        };
        let passed = receiver
            .into_iter()
            .chain(args.iter().flat_map(passed_bindings));
        self.refuse_a_kept_resource_passed_again(passed, &fn_name, &consumed_before, consumed);
    }

    /// Consumes each operand of `left op right` that the method the operator
    /// dispatches to keeps, as the written call it stands for does
    /// ([`CallResolver::operator`]): `left.method(right)`, or
    /// `right.contains(left)` for `in`.
    fn consume_operator_operands(
        &mut self,
        written: (&Expression, &BinaryOp, &Expression),
        consumed: &mut Consumed,
    ) {
        self.consume_operator_call(written, OperatorReceiver::Lent, consumed);
    }

    /// Consumes each operand of the compound assignment `target op= value`
    /// that the method its operator calls keeps, as `target op value` does
    /// ([`Self::consume_operator_operands`]), but the target: the assignment
    /// stores the call's result back into it, so a value the method keeps as
    /// its receiver has the result as its one holder, and the call is handed
    /// a copy it funds. What reaching the target computes runs first
    /// ([`Self::check_target_operands`]).
    fn consume_compound_operands(
        &mut self,
        written: (&Expression, &BinaryOp, &Expression),
        consumed: &mut Consumed,
    ) {
        self.check_target_operands(written.0, consumed);
        self.consume_operator_call(written, OperatorReceiver::Replaced, consumed);
    }

    /// Checks what reaching the place `target` an assignment writes
    /// computes, `f(p)` in `xs[f(p)] = v` ([`place_operands`]), as lowering
    /// evaluates it: after the value and before the store or the operator
    /// call that consumes it. A call there consumes what it keeps, and a
    /// read of the stored resource, `c.id` in `m[c.id] = c`, sees it before
    /// the store takes it.
    fn check_target_operands(&mut self, target: &Expression, consumed: &mut Consumed) {
        for operand in place_operands(target) {
            self.check_expr(operand, consumed);
        }
    }

    /// Consumes each operand the method call `left op right` stands for
    /// keeps, its receiver as `receiver` says, and refuses one resource
    /// passed to two positions that keep it, as a written call does. A call
    /// on a value of one of the body's type parameters keeps an operand only
    /// at the copies whose type's method keeps it
    /// ([`Self::hand_operands_to_parameter_operator`]).
    fn consume_operator_call(
        &mut self,
        written: (&Expression, &BinaryOp, &Expression),
        receiver: OperatorReceiver,
        consumed: &mut Consumed,
    ) {
        let Some((call, summary)) = self.operator_call(written) else {
            self.hand_operands_to_parameter_operator(written, receiver, consumed);
            return;
        };
        let consumed_before: HashSet<String> = consumed.keys().cloned().collect();
        let kept = (call.operands.into_iter().enumerate())
            .filter(|&(position, _)| summary.directly_escapes(position));
        let mut kept_replaced = None;
        for (position, operand) in kept {
            let is_replaced = position == 0 && receiver == OperatorReceiver::Replaced;
            if !is_replaced {
                let sink = Sink::Method(self.method_sink(&call.method, position));
                self.consume_resource_arg(operand, &sink, position, consumed);
            } else if self.is_resource_expr(operand) {
                self.consumed_arguments.funded_copies.insert(operand.id);
                kept_replaced = Some(operand);
            }
        }
        let fn_name = self.method_sink(&call.method, 0).callee.to_string();
        let kept_now = (&consumed_before, &*consumed);
        if let Some(kept_receiver) = kept_replaced {
            let [_, argument] = call.operands;
            self.refuse_a_replaced_receiver_passed_again(
                kept_receiver,
                argument,
                (&fn_name, call.method.method),
                kept_now,
            );
        }
        self.refuse_a_kept_resource_passed_again(
            call.operands,
            &fn_name,
            &consumed_before,
            consumed,
        );
    }

    /// Refuses `argument` naming the binding `receiver` names, the receiver a
    /// compound assignment's store replaces that the method keeps, `a` in
    /// `a += a`: the call holds the receiver while it is lent the same value
    /// as its argument, as in `a + a`, whatever the store does once it
    /// returns. An argument the call keeps too is refused as a resource kept
    /// twice ([`Self::refuse_a_resource_kept_twice`]). `method` is the one
    /// the call reaches, `fn_name` its label; a receiver of a type open in the
    /// body is refused at the copies whose `method` keeps it
    /// ([`Self::refuse_at_copies_keeping_the_receiver`]).
    fn refuse_a_replaced_receiver_passed_again(
        &mut self,
        receiver: &Expression,
        argument: &Expression,
        (fn_name, method): (&str, &str),
        (consumed_before, consumed): (&HashSet<String>, &HashMap<String, ConsumedInfo>),
    ) {
        let Some(name) = named_binding(receiver) else {
            return;
        };
        let is_kept_as_argument = consumed.contains_key(name) && !consumed_before.contains(name);
        if named_binding(argument) != Some(name) || is_kept_as_argument {
            return;
        }
        let error = passed_again_error(name, fn_name, argument.span);
        match self.open_parameter(receiver) {
            Some(parameter) => {
                self.refuse_at_copies_keeping_the_receiver(error, (parameter, method))
            }
            None => self.errors.push(error),
        }
    }

    /// The method call `left op right` stands for
    /// ([`CallResolver::operator`]), on a trait default's `self` the one the
    /// written call on it makes, and the escape summary of the bodies it may
    /// run, when both are known.
    fn operator_call<'e>(
        &self,
        written: (&'e Expression, &BinaryOp, &'e Expression),
    ) -> Option<(OperatorCall<'e>, EscapeSummary)>
    where
        'a: 'e,
    {
        let call = self.resolver().operator(written)?;
        let summary = joined_summary(&call.method.bodies, self.escape_summaries)?;
        Some((call, summary))
    }

    /// Checks one argument. A closure passed straight to the call lends what it
    /// captures until the call is seen to keep it.
    fn check_argument(&mut self, arg: &Expression, consumed: &mut Consumed) {
        let value = argument_value(arg);
        if let ExpressionKind::Lambda(lambda) = &value.node {
            self.refuse_ended_captures((value, lambda), consumed);
            let captured = self.check_lambda_expr(value.id, lambda);
            for capture in &captured {
                self.report_use_after_consume(&capture.name, capture.span, consumed);
            }
            self.lent_closures.insert(value.id, captured);
        } else {
            self.check_expr(arg, consumed);
        }
    }

    /// Consumes every resource argument the callee keeps, as its escape
    /// summary says, or every one when the checker cannot see the callee.
    fn consume_call_arguments(
        &mut self,
        callee: &Expression,
        args: &[Expression],
        fn_name: &str,
        summaries: (
            Option<EscapeSummary>,
            Option<&MethodTargets<'_>>,
            Option<EscapeSummary>,
        ),
        is_dynamic_fn: bool,
        consumed: &mut HashMap<String, ConsumedInfo>,
    ) {
        let (method_summary, method, free_fn_summary) = summaries;
        let params: Vec<Parameter> = self
            .types
            .get(&callee.id)
            .and_then(|ty| {
                if let TypeKind::Function(fd) = &ty.kind {
                    Some(fd.params.clone())
                } else {
                    None
                }
            })
            .unwrap_or_default();

        let named_sink = || Sink::Function(self.named_callee(callee, fn_name));
        if let Some(summary) = method_summary {
            let call = (callee, args, params.as_slice());
            self.consume_method_arguments(call, (method, fn_name), &summary, consumed);
        } else if let Some(summary) = free_fn_summary {
            let sink = named_sink();
            let sink_at = |_: &Self, _| sink.clone();
            self.apply_summary_to_args(args, &params, &summary, &sink_at, consumed, false);
        } else if copies_a_collection(callee, args, self.types) {
            // A list built from a list or an array copies its elements and
            // only reads the source, which stays its holder's.
        } else if let Some(kept) = arguments_built_value_keeps(
            callee,
            args,
            (self.types, self.type_definitions),
            self.escape_summaries,
        ) {
            // The value a constructor builds holds every argument it keeps;
            // one its `init` only reads is lent.
            let sink = named_sink();
            for (position, arg) in args.iter().enumerate() {
                if kept.get(position) == Some(&true) {
                    self.consume_resource_arg(arg, &sink, position, consumed);
                }
            }
        } else {
            // A callee whose body the checker cannot see is assumed to keep
            // every resource it is handed; a method of one of the body's type
            // parameters keeps an argument only at the copies whose type's
            // method keeps it.
            let sink = if is_dynamic_fn {
                Sink::DynamicFn(fn_name.to_string())
            } else {
                named_sink()
            };
            match self.parameter_method_call(callee) {
                Some(called) => {
                    let passed = (args, params.as_slice());
                    let handed =
                        self.hand_arguments_to_parameter_method(called, passed, &sink, consumed);
                    self.hand_receiver_to_parameter_method(
                        called,
                        (args, &handed),
                        &sink,
                        consumed,
                    );
                }
                None => self.consume_resource_args(args, &params, &sink, consumed),
            }
        }
    }

    /// Consumes the receiver and each argument of the method call `callee`
    /// with `args` that `summary` keeps, each named by the label the call's
    /// targets, `method`, give its position, or by `fn_name` when the call
    /// names no method.
    fn consume_method_arguments(
        &mut self,
        (callee, args, params): (&Expression, &[Expression], &[Parameter]),
        (method, fn_name): (Option<&MethodTargets<'_>>, &str),
        summary: &EscapeSummary,
        consumed: &mut Consumed,
    ) {
        let sink_at = |this: &Self, position| match method {
            Some(method) => Sink::Method(this.method_sink(method, position)),
            None => Sink::Function(this.named_callee(callee, fn_name)),
        };
        if summary.directly_escapes(0) {
            if let ExpressionKind::Member(receiver, _) = &written_callee(callee).node {
                let sink = sink_at(self, 0);
                self.consume_resource_arg(receiver, &sink, 0, consumed);
            }
        }
        self.apply_summary_to_args(args, params, summary, &sink_at, consumed, true);
    }

    /// Refuses a resource this call consumes that the call is also handed at
    /// another position, kept or lent. A resource has one owner, so the call
    /// cannot keep it twice, and it cannot lend a view of the value it keeps.
    /// Reported at the second position it is passed at.
    fn refuse_a_kept_resource_passed_again<'e>(
        &mut self,
        operands: impl IntoIterator<Item = &'e Expression>,
        fn_name: &str,
        consumed_before: &HashSet<String>,
        consumed: &HashMap<String, ConsumedInfo>,
    ) {
        let operands: Vec<&Expression> = operands.into_iter().collect();
        let refusal = |name: &str, span| passed_again_error(name, fn_name, span);
        let kept = (consumed_before, consumed);
        self.refuse_a_resource_kept_twice(operands.iter().copied(), refusal, kept);
        self.refuse_a_resource_lent_out_of_a_kept_one(&operands, fn_name, kept);
    }

    /// Refuses a resource read out of a binding this call keeps, handed to
    /// the same call at another position (`walk(a, a.next)`). The callee owns
    /// the binding and may release what it holds while the read is still
    /// lent to it, and a second reference of its own would give the resource
    /// a second holder.
    fn refuse_a_resource_lent_out_of_a_kept_one(
        &mut self,
        operands: &[&Expression],
        fn_name: &str,
        (consumed_before, consumed): (&HashSet<String>, &HashMap<String, ConsumedInfo>),
    ) {
        let kept_whole = operands.iter().filter_map(|operand| {
            let ExpressionKind::Identifier(name, _) = &operand.node else {
                return None;
            };
            let info = consumed
                .get(name)
                .filter(|_| !consumed_before.contains(name))?;
            Some((name.as_str(), info))
        });
        let kept_whole: Vec<(&str, &ConsumedInfo)> = kept_whole.collect();
        for passed in operands {
            let Some(spelled) = place_spelling(passed) else {
                continue;
            };
            let inside = kept_whole
                .iter()
                .find(|(root, _)| spelled.as_str() != *root && is_spelled_under(&spelled, root));
            if let Some(&(root, info)) = inside.filter(|_| self.is_resource_expr(passed)) {
                let error = lent_out_of_a_kept_error((&spelled, root), fn_name, passed.span);
                self.refuse(error, info);
            }
        }
    }

    /// Refuses, with `refusal`, a resource one site consumes that the site
    /// is also handed at another of its `operands`; `consumed_before` is what
    /// was consumed before the site. Reported at the second operand naming
    /// it.
    fn refuse_a_resource_kept_twice<'e>(
        &mut self,
        operands: impl IntoIterator<Item = &'e Expression>,
        refusal: impl Fn(&str, Span) -> TypeError,
        (consumed_before, consumed): (&HashSet<String>, &HashMap<String, ConsumedInfo>),
    ) {
        let mut seen: HashSet<&str> = HashSet::new();
        for passed in operands {
            let ExpressionKind::Identifier(name, _) = &passed.node else {
                continue;
            };
            let kept_here = consumed
                .get(name)
                .filter(|_| !consumed_before.contains(name));
            if let Some(info) = kept_here.filter(|_| !seen.insert(name.as_str())) {
                self.refuse(refusal(name, passed.span), info);
            }
        }
    }

    /// The receiver of `receiver.drop()` when the call names the drop hook of
    /// the receiver's type, rather than an ordinary method that happens to be
    /// called `drop`.
    fn drop_hook_receiver<'e>(
        &self,
        callee: &'e Expression,
        args: &[Expression],
    ) -> Option<&'e Expression> {
        let ExpressionKind::Member(receiver, method) = &callee.node else {
            return None;
        };
        let ExpressionKind::Identifier(method_name, _) = &method.node else {
            return None;
        };
        let receiver_ty = self.types.get(&receiver.id)?;
        (method_name == DROP_HOOK_NAME
            && args.is_empty()
            && runs_drop_hook(&receiver_ty.kind, self.type_definitions))
        .then_some(receiver.as_ref())
    }

    /// `value.drop()` runs the hook and releases the value on the spot, which is
    /// sound only for a value this scope owns: a local it declared to a value
    /// of its own, which the call then consumes, or a call result nothing
    /// else holds. Any other receiver — a binding read out of a place among
    /// them — is still held by someone who will release it again, and is
    /// refused with the repair taking it out of its place where one exists.
    fn check_drop_hook_call(
        &mut self,
        receiver: &Expression,
        consumed: &mut HashMap<String, ConsumedInfo>,
    ) {
        self.check_expr(receiver, consumed);
        if matches!(receiver.node, ExpressionKind::Call(_, _)) {
            return;
        }
        if let ExpressionKind::Identifier(name, _) = &receiver.node {
            if matches!(self.declared_locals.get(name), Some(Holding::Owns)) {
                self.consumed_arguments.dropped_bindings.insert(receiver.id);
                consumed
                    .entry(name.clone())
                    .or_insert_with(|| ConsumedInfo {
                        ended: None,
                        by_fn: DROP_HOOK_NAME.to_string(),
                        at_span: receiver.span,
                        chain: vec![],
                        open: None,
                    });
                return;
            }
        }
        let taking_out = (self.place_facts().borrowed_place(receiver, &self.places))
            .zip(self.repairs)
            .and_then(|(place, repairs)| place.repair(repairs));
        self.errors.push(TypeError {
            kind: TypeErrorKind::Coded {
                code: DiagnosticCode::OwnDropOfBorrowedValue,
                message: BORROWED_DROP_MESSAGE.to_string(),
                help: Some(taking_out.unwrap_or_else(|| BORROWED_DROP_HELP.to_string())),
                expected: None,
                actual: None,
            },
            span: receiver.span,
            source_override: None,
            repair: None,
            related: Vec::new(),
        });
    }

    // TODO: read which parameter an argument binds, and whether it is `out`,
    // from `bind_arguments_to_parameters`, as `body_writes` does. This
    // classifier counts a positional argument after a named one at the next
    // positional slot, where the binding keeps its written position, so the
    // two disagree on such a call.
    fn arg_classify(arg: &Expression, params: &[Parameter], pos_idx: &mut usize) -> (bool, usize) {
        match &arg.node {
            ExpressionKind::NamedArgument(name, _) => {
                let out = params
                    .iter()
                    .find(|p| &p.name == name)
                    .is_some_and(|p| p.is_out);
                let idx = params
                    .iter()
                    .position(|p| &p.name == name)
                    .unwrap_or(usize::MAX);
                (out, idx)
            }
            _ => {
                let out = params.get(*pos_idx).is_some_and(|p| p.is_out);
                let idx = *pos_idx;
                *pos_idx += 1;
                (out, idx)
            }
        }
    }

    fn apply_summary_to_args(
        &mut self,
        args: &[Expression],
        params: &[Parameter],
        summary: &EscapeSummary,
        sink_at: &dyn Fn(&Self, usize) -> Sink,
        consumed: &mut HashMap<String, ConsumedInfo>,
        has_self_offset: bool,
    ) {
        let mut pos_idx = 0usize;
        for arg in args {
            let (is_out, mut idx) = Self::arg_classify(arg, params, &mut pos_idx);
            if has_self_offset && idx != usize::MAX {
                idx += 1;
            }
            if !is_out && summary.directly_escapes(idx) {
                let sink = sink_at(self, idx);
                self.consume_resource_arg(arg, &sink, idx, consumed);
            }
        }
    }

    fn consume_resource_args(
        &mut self,
        args: &[Expression],
        params: &[Parameter],
        sink: &Sink,
        consumed: &mut HashMap<String, ConsumedInfo>,
    ) {
        let mut pos_idx = 0usize;
        for arg in args {
            let (is_out, idx) = Self::arg_classify(arg, params, &mut pos_idx);
            let param_idx = if idx == usize::MAX { 0 } else { idx };
            if !is_out {
                self.consume_resource_arg(arg, sink, param_idx, consumed);
            }
        }
    }

    /// Whether `expr` is a resource, the only kind of value a call consumes:
    /// every other value is lent and stays the caller's.
    fn is_resource_expr(&self, expr: &Expression) -> bool {
        self.types
            .get(&expr.id)
            .is_some_and(|ty| self.resources.holds(&ty.kind))
    }

    /// Whether consuming the binding `expr` names hands its reference on
    /// ([`hands_on_a_reference`]). A variable borrowing its value, on every
    /// path or on some, has none of its own to hand on: what it reads is
    /// released by the place holding it, or by the slot its values of its own
    /// are kept in ([`held_by_path`]).
    fn hands_on_its_reference(&self, expr: &Expression) -> bool {
        let handed =
            |ty: &Type| hands_on_a_reference(&ty.kind, self.type_definitions, self.resources);
        self.types.get(&expr.id).is_some_and(handed) && !self.names_a_borrow(expr)
    }

    /// Whether `expr` names a variable of the scope's own that borrows its
    /// value out of a place: binding it to another variable gives that one
    /// the same borrow and moves nothing, the place still releasing it.
    fn names_a_borrow(&self, expr: &Expression) -> bool {
        named_binding(expr).is_some_and(|name| self.borrows(name))
    }

    /// Marks the variable `arg` names consumed by `sink` when it is a resource,
    /// and records the argument for lowering; any other value is lent and
    /// stays usable.
    ///
    /// `callee_param_idx` is used for chain lookup when `sink` is a known callee name.
    fn consume_resource_arg(
        &mut self,
        arg: &Expression,
        sink: &Sink,
        callee_param_idx: usize,
        consumed: &mut HashMap<String, ConsumedInfo>,
    ) {
        let value = argument_value(arg);
        if let Some(captured) = self.lent_closures.remove(&value.id) {
            (self.consumed_arguments.lent_closures).remove(&value.id);
            self.consume_captures(value.id, &captured, consumed);
            return;
        }
        if self.refuses_a_borrowed_place(value, sink, None) {
            return;
        }
        if builds_a_value(value) {
            self.consumed_arguments.handed_temporaries.insert(value.id);
        }
        self.end_slots_moved_by(value, &sink.to_string(), consumed);
        self.consume_named_resource(value, sink, callee_param_idx, consumed);
        self.consume_kept_branch_values(value, sink, callee_param_idx, consumed);
        let is_moved = self.consumed_arguments.expressions.contains(&value.id);
        if !is_moved && self.is_resource_expr(value) {
            self.consumed_arguments.funded_copies.insert(value.id);
        }
    }

    /// Consumes each binding a branch value of `value` names, when `value`
    /// is a conditional, a match or a block handed to a position `sink`
    /// keeps: the branch that reads a binding hands it to the callee on its
    /// own path, as `let` does ([`Self::mark_stored_branches`]), and MIR
    /// lowering ends it there ([`store_branch_value`]). A binding two branches
    /// name is handed once, on whichever path runs
    /// ([`Self::shares_an_earlier_hand_off`]). A variable borrowing its value
    /// out of a place moves nothing.
    ///
    /// [`store_branch_value`]: crate::mir::lowering::variable::store_branch_value
    fn consume_kept_branch_values(
        &mut self,
        value: &Expression,
        sink: &Sink,
        callee_param_idx: usize,
        consumed: &mut Consumed,
    ) {
        let mut leaves = Vec::new();
        stored_branches::branch_values(value, &mut leaves);
        let mut earlier = Vec::new();
        for leaf in leaves {
            if !self.names_a_borrow(leaf) && !self.shares_an_earlier_hand_off(leaf, &mut earlier) {
                self.end_slots_moved_by(leaf, &sink.to_string(), consumed);
                self.consume_named_resource(leaf, sink, callee_param_idx, consumed);
            }
        }
    }

    /// Ends the payload slots a move of `value`, a resource, by `by_fn`
    /// reaches ([`Self::end_slots_moved`]); a value no resource, or a
    /// variable borrowing its value out of a place, moves nothing.
    fn end_slots_moved_by(&mut self, value: &Expression, by_fn: &str, consumed: &mut Consumed) {
        if self.is_resource_expr(value) && !self.names_a_borrow(value) {
            self.end_slots_moved(value, by_fn, consumed);
        }
    }

    /// Marks the binding `value` names consumed by `sink` when it is a
    /// resource, and records it for lowering to move when consuming it hands
    /// its reference on. A value of an open type is consumed at an open site
    /// ([`Self::consume_open_binding`]).
    fn consume_named_resource(
        &mut self,
        value: &Expression,
        sink: &Sink,
        callee_param_idx: usize,
        consumed: &mut Consumed,
    ) {
        let Some(name) = named_binding(value) else {
            return;
        };
        let (name, ident_expr) = (name.to_string(), value);
        if consumed.contains_key(name.as_str()) {
            return;
        }
        if self.refuses_an_open_capture(&name, ident_expr) {
            return;
        }
        if let Some(parameter) = self.open_parameter(ident_expr) {
            let site = (sink.to_string(), parameter);
            self.consume_open_binding((&name, ident_expr), site, true, consumed);
            return;
        }
        if !self.is_resource_expr(ident_expr) {
            return;
        }
        if self.gives_away_a_capture(&name, (ident_expr.id, ident_expr.span)) {
            return;
        }
        if self.hands_on_its_reference(ident_expr) {
            self.consumed_arguments.expressions.insert(ident_expr.id);
            self.end_owned_scrutinee(&name, ident_expr, &sink.to_string(), consumed);
        }
        let chain = self.build_chain(sink, callee_param_idx);
        consumed.insert(
            name,
            ConsumedInfo {
                ended: None,
                by_fn: sink.to_string(),
                at_span: ident_expr.span,
                chain,
                open: None,
            },
        );
    }

    /// What classifying a read reads of the checked program.
    fn place_facts(&self) -> PlaceFacts<'a> {
        PlaceFacts {
            types: self.types,
            type_definitions: self.type_definitions,
            emptying: self.facts.emptying,
            returned: self.facts.returned,
            effects: self.runtime_effects,
        }
    }

    /// Refuses handing `value` to `sink`, a position keeping it, when it is
    /// a resource borrowed from a place ([`super::place_reads`]); in a body
    /// compiled per copy, a value of an open type is refused at each copy
    /// reading it as a resource, and, when `handed_to` names the method of
    /// an open type it is handed to, only at the copies whose method keeps
    /// it. Records a plain resource field, or an element no repair can take
    /// out, as a copy the call funds. Whether the hand-over was refused.
    fn refuses_a_borrowed_place(
        &mut self,
        value: &Expression,
        sink: &Sink,
        handed_to: Option<OpenHandOff>,
    ) -> bool {
        let open = self.open_parameter(value);
        if open.is_none() && !self.is_resource_expr(value) {
            return false;
        }
        // TODO: a plain resource field handed to a keeper is still a funded
        // copy (two holders); refusing it needs `out` on a place path so the
        // repair `replace(out h.f, new)` compiles. An element of a collection
        // offering no way to take one out is funded the same way until that
        // repair compiles for it.
        let Some(error) = self.handed_out_of_a_place_refusal(value, sink) else {
            return false;
        };
        let Some(parameter) = open else {
            self.errors.push(error);
            return true;
        };
        if let Some(body) = self.open_body.clone() {
            self.open_refusals.push(OpenRefusal {
                error,
                body,
                parameter,
                handed_to,
            });
        }
        true
    }

    /// The refusal of handing `value` to `sink`, a position keeping it, when
    /// it is borrowed from a place ([`super::place_reads`]), with the repair
    /// that compiles for that place. A value whose place depends on the class
    /// running the body is borrowed when some class running it hands back a
    /// place: the body is checked once for every one of them.
    fn handed_out_of_a_place_refusal(&self, value: &Expression, sink: &Sink) -> Option<TypeError> {
        let place = (self.place_facts().borrowed_place(value, &self.places))
            .filter(|place| self.is_borrowed_at_some_class(place))?;
        let spelled = value_spelling(value);
        let repairs = self.repairs.unwrap_or(&NO_REPAIRS);
        let keeper = keeper_name(sink);
        Some(handed_out_of_a_place(
            &spelled,
            &place,
            (&keeper, repairs),
            value.span,
        ))
    }

    /// Whether `place` is borrowed at some class running the body checked:
    /// at every class when it does not depend on the class.
    fn is_borrowed_at_some_class(&self, place: &super::place_reads::BorrowedPlace) -> bool {
        place.per_copy().is_none_or(|methods| {
            some_class_hands_back(
                self.type_definitions,
                self.facts.returned,
                self.current_method.as_ref(),
                methods,
            )
        })
    }

    /// When `name`, which `value` reads, is a payload the scope's own
    /// scrutinee bound and `by_fn` keeps it, consumes the scrutinee too, and
    /// every payload binding of it matched again on the way to `name`, and
    /// records the hand-over for lowering, which ends them there. A
    /// scrutinee an earlier hand-over consumed on this path is ended
    /// already.
    fn end_owned_scrutinee(
        &mut self,
        name: &str,
        value: &Expression,
        by_fn: &str,
        consumed: &mut Consumed,
    ) {
        self.end_owned_scrutinee_at((name, value), by_fn, None, consumed);
    }

    /// [`Self::end_owned_scrutinee`], the hand-over made at the open site
    /// `open` when it consumes the payload only at some copies of the body
    /// ([`OpenHandOff`]): the scrutinee, and every payload binding matched
    /// again on the way, are consumed at those copies alone.
    fn end_owned_scrutinee_at(
        &mut self,
        (name, value): (&str, &Expression),
        by_fn: &str,
        open: Option<OpenSite>,
        consumed: &mut Consumed,
    ) {
        let Some(owner) = self.places.payload_owner(name) else {
            return;
        };
        let handed_in_this_call =
            (self.call_handovers.last()).is_some_and(|handed| handed.contains(&owner.key));
        if consumed.contains_key(&owner.key) && !handed_in_this_call {
            return;
        }
        if let Some(handed) = self.call_handovers.last_mut() {
            handed.insert(owner.key.clone());
        }
        (self.consumed_arguments.payload_handovers).insert(value.id, owner.expression);
        let info = ConsumedInfo {
            ended: None,
            by_fn: by_fn.to_string(),
            at_span: value.span,
            chain: Vec::new(),
            open,
        };
        for rematched in &owner.rematched {
            (self.consumed_arguments.rematched_subjects).insert(rematched.subject);
            consumed.insert(rematched.name.clone(), info.clone());
        }
        consumed.insert(owner.key.clone(), info);
    }

    /// The function a call names: the declaration a free-function callee
    /// resolved to, and otherwise the name it is written as.
    fn named_callee(&self, callee: &Expression, name: &str) -> FunctionId {
        self.resolver().function_named(callee, name)
    }

    /// Handles the arguments of a call through `name`, a parameter lending
    /// the positions `lent`: each lent resource is a copy the call funds
    /// while its holder keeps its own, as the function value owns what it
    /// is handed and only reads it; each other argument is consumed, as by
    /// any call through a function value, but one handed to a position its
    /// type declares `out`, which the caller has back after the call.
    fn consume_through_lending_parameter(
        &mut self,
        (callee, name, lent): (&Expression, &str, &BTreeSet<usize>),
        args: &[Expression],
        consumed: &mut Consumed,
    ) {
        let sink = Sink::DynamicFn(name.to_string());
        let callee_type = self.types.get(&callee.id);
        for (position, arg) in args.iter().enumerate() {
            if binds_out_position(callee_type, args, position) {
                continue;
            }
            if !lent.contains(&position) {
                self.consume_resource_arg(arg, &sink, position, consumed);
                continue;
            }
            let value = argument_value(arg);
            self.consumed_arguments.lent_arguments.insert(value.id);
            if self.is_resource_expr(value) {
                self.consumed_arguments.funded_copies.insert(value.id);
            }
        }
    }

    /// The positions a call through `callee` lends: those of the
    /// function-typed parameter it names, when the method being analysed
    /// lends arguments through it, or of the one the local it names holds
    /// there, as the escape walk found it ([`FunctionValue::Lent`]), as a
    /// `let` naming the parameter does.
    fn lent_positions_called(&self, callee: &Expression) -> Option<BTreeSet<usize>> {
        let ExpressionKind::Identifier(name, _) = &callee.node else {
            return None;
        };
        if let Some(lent) = self.lent_functions.get(name.as_str()) {
            return Some(lent.clone());
        }
        match self.held_functions?.held_at(callee.id)? {
            FunctionValue::Lent(lent) => Some(lent.clone()),
            FunctionValue::Named(..) | FunctionValue::Lambda(..) | FunctionValue::Opaque => None,
        }
    }

    /// The "consumed because" chain of `sink` keeping its parameter
    /// `param_idx` ([`consumed_because_chain`]), through every body a method
    /// call's label follows. Empty for a dynamic function value, which has
    /// no summary.
    fn build_chain(&self, sink: &Sink, param_idx: usize) -> Vec<RelatedNote> {
        match sink {
            Sink::Function(callee_fn) => {
                consumed_because_chain(self.escape_summaries, callee_fn, param_idx)
            }
            Sink::Method(label) => {
                keeping_chain(self.escape_summaries, label.followed(), param_idx)
            }
            Sink::DynamicFn(_) => Vec::new(),
        }
    }

    fn extract_callee_name(&self, callee: &Expression) -> String {
        if let Some(name) = callee_name(callee) {
            return name.to_string();
        }
        match &written_callee(callee).node {
            ExpressionKind::Member(_, method) => {
                if let ExpressionKind::Identifier(name, _) = &method.node {
                    name.clone()
                } else {
                    "<method>".to_string()
                }
            }
            _ => UNNAMED_FUNCTION.to_string(),
        }
    }

    /// What a call to `method` keeping the operand at `position` is named
    /// by in a report, and the bodies its "consumed because" chain follows:
    /// the label the call's targets give it ([`MethodTargets::label`]).
    fn method_sink(&self, method: &MethodTargets<'_>, position: usize) -> CallLabel {
        method.label(position, self.escape_summaries)
    }

    /// What a written call to `method` keeps: the positions the vtable slot
    /// it dispatches through owns, or what every body it may run keeps
    /// ([`joined_summary`]); a static call taking its receiver's place and
    /// restoring it hands the receiver to no one.
    fn method_call_summary(&self, method: &MethodTargets<'_>) -> Option<EscapeSummary> {
        let restored = self.vtable_calls.restored;
        let is_restored = self.slot_convention(method).is_none()
            && restored.replaces_receiver(method.type_name, method.method);
        if !is_restored {
            return self.receiver_call_summary(method);
        }
        let mut summary = joined_summary(&method.bodies, self.escape_summaries)?;
        summary.direct_escapes.remove(&0);
        Some(summary)
    }

    /// What a call the compiler makes to `method` keeps: the positions the
    /// vtable slot it dispatches through owns, as a written call on the
    /// value does, or what the bodies it may run keep.
    fn receiver_call_summary(&self, method: &MethodTargets<'_>) -> Option<EscapeSummary> {
        let summary = joined_summary(&method.bodies, self.escape_summaries);
        match self.slot_convention(method) {
            Some(convention) => Some(slot_summary(summary.unwrap_or_default(), convention)),
            None => summary,
        }
    }

    /// The positions the vtable slot a call to `method` reads owns, when it
    /// reads one: its receiver's type dispatches the method through a vtable
    /// ([`VtableCalls::convention`]), and the call may dispatch, which one
    /// through `super`, naming one body, does not.
    fn slot_convention(&self, method: &MethodTargets<'_>) -> Option<&'a [bool]> {
        (method.may_dispatch())
            .then(|| (self.vtable_calls).convention(method.type_name, method.method))
            .flatten()
    }

    /// The receiver's declared type and the method's name of a method-call
    /// callee, when the receiver is of a named type.
    fn method_call_target<'e>(&'e self, callee: &'e Expression) -> Option<(&'e str, &'e str)> {
        let ExpressionKind::Member(obj_expr, method_expr) = &written_callee(callee).node else {
            return None;
        };
        super::call_targets::method_call_target(obj_expr, method_expr, self.types)
    }
}

/// The repairs a checker given none names: none.
static NO_REPAIRS: PlaceRepairs = PlaceRepairs {
    optional: None,
    emptying_optional: None,
    replacing: None,
    copy_trait: None,
};

/// Whether a call to `target` runs a function value whose body the checker
/// cannot see: one the calling body binds, one a field holds, or one an
/// expression computes.
fn calls_unseen_value(target: &CallTarget<'_>) -> bool {
    match target {
        CallTarget::Bound(_) | CallTarget::Field(_) | CallTarget::Opaque => true,
        CallTarget::Function(_)
        | CallTarget::Method(_)
        | CallTarget::ParameterMethod(..)
        | CallTarget::Unnamed => false,
    }
}

/// What the method call an operator stands for does with its receiver once
/// it returns.
#[derive(Clone, Copy, PartialEq, Eq)]
enum OperatorReceiver {
    /// The receiver is an operand like any other, which the method's keeping
    /// consumes (`x + y`).
    Lent,
    /// The call's result is stored back into the receiver, which the store
    /// replaces (`x += y`).
    Replaced,
}

/// `summary` with the parameters it keeps replaced by the positions a vtable
/// slot owns, `convention`, in operand order with the receiver first: what a
/// call through the slot consumes, whichever body answers it.
fn slot_summary(mut summary: EscapeSummary, convention: &[bool]) -> EscapeSummary {
    summary.direct_escapes = (convention.iter().enumerate())
        .filter(|(_, is_owned)| **is_owned)
        .map(|(position, _)| position)
        .collect();
    summary
}

/// The value a `for` loop's iterable expression walks: the value itself,
/// which the parser may wrap as an iterable-object range.
pub(crate) fn walked_value(iter: &Expression) -> &Expression {
    if let ExpressionKind::Range(value, _, RangeExpressionType::IterableObject) = &iter.node {
        return value;
    }
    iter
}

/// Drop from `state` every name in `names`, bound afresh where they are
/// declared and so never consumed outside it.
fn forget_names(state: &mut Consumed, names: &[String]) {
    for name in names {
        state.remove(name);
    }
}

/// Whether `statement` holds a `return`, which leaves every loop around it.
pub(crate) fn contains_return(statement: &Statement) -> bool {
    match &statement.node {
        StatementKind::Return(_) => true,
        StatementKind::Block(statements) => statements.iter().any(contains_return),
        StatementKind::If(_, then, else_, _) => {
            contains_return(then) || else_.as_deref().is_some_and(contains_return)
        }
        StatementKind::While(_, inner, _) | StatementKind::For(_, _, inner) => {
            contains_return(inner)
        }
        _ => false,
    }
}

/// Every name a `let`/`var` or a loop in `statement` declares, nested blocks
/// included.
fn names_declared_in(statement: &Statement, declared: &mut Vec<String>) {
    match &statement.node {
        StatementKind::Variable(decls, _) => declared.extend(decls.iter().map(|d| d.name.clone())),
        StatementKind::Block(statements) => {
            for inner in statements {
                names_declared_in(inner, declared);
            }
        }
        StatementKind::If(_, then, else_, _) => {
            names_declared_in(then, declared);
            if let Some(else_) = else_ {
                names_declared_in(else_, declared);
            }
        }
        StatementKind::While(_, inner, _) => names_declared_in(inner, declared),
        StatementKind::For(decls, _, inner) => {
            declared.extend(decls.iter().map(|d| d.name.clone()));
            names_declared_in(inner, declared);
        }
        _ => {}
    }
}

/// Whether `value`, one value a branch ends on, builds a value of its own
/// rather than reading a place or naming the absent value: what reads a
/// binding, a field or an element holds no value of its own until copied.
pub(crate) fn builds_a_value(value: &Expression) -> bool {
    let is_absent = matches!(value.node, ExpressionKind::Literal(Literal::None));
    !reads_a_place(value) && !is_absent
}

/// Whether `value` reads a binding, a field or an element, which holds no
/// value of its own until copied.
fn reads_a_place(value: &Expression) -> bool {
    named_binding(value).is_some()
        || matches!(
            value.node,
            ExpressionKind::Member(..) | ExpressionKind::Index(..)
        )
}

/// What the argument `arg` hands its call: its value, or, when the value
/// branches, each binding a branch names, once. A binding two arguments of
/// one call may each hand a keeper is refused, whichever path each takes.
fn passed_bindings(arg: &Expression) -> Vec<&Expression> {
    let value = argument_value(arg);
    let mut leaves = Vec::new();
    stored_branches::branch_values(value, &mut leaves);
    if leaves.is_empty() {
        return vec![value];
    }
    let mut named = HashSet::new();
    leaves.retain(|leaf| named_binding(leaf).is_some_and(|name| named.insert(name)));
    leaves
}

/// The value an argument passes: a named argument's value, or the argument.
fn argument_value(arg: &Expression) -> &Expression {
    match &arg.node {
        ExpressionKind::NamedArgument(_, value) => value,
        _ => arg,
    }
}

/// The refusal of a resource handed to one call at a position the call keeps
/// and at another.
fn passed_again_error(name: &str, fn_name: &str, span: Span) -> TypeError {
    TypeError {
        kind: TypeErrorKind::Coded {
            code: DiagnosticCode::OwnUseOfMovedValue,
            message: format!(
                "'{name}' is passed to '{fn_name}' more than once, and '{fn_name}' keeps it: a resource has one owner\n  fix: pass '{name}' once, and read what the other argument needs from it before the call"
            ),
            help: None,
            expected: None,
            actual: None,
        },
        span,
        source_override: None,
        repair: None,
        related: Vec::new(),
    }
}

/// The refusal of `spelled`, a resource read out of `root`, lent to the call
/// to `fn_name` that keeps `root`.
fn lent_out_of_a_kept_error((spelled, root): (&str, &str), fn_name: &str, span: Span) -> TypeError {
    TypeError {
        kind: TypeErrorKind::Coded {
            code: DiagnosticCode::OwnUseOfMovedValue,
            message: format!(
                "'{spelled}' is read out of '{root}', which '{fn_name}' keeps: the call owns '{root}' and may release '{spelled}' while it is still handed to it\n  fix: pass '{root}' alone, and read what '{fn_name}' needs from '{spelled}' before the call"
            ),
            help: None,
            expected: None,
            actual: None,
        },
        span,
        source_override: None,
        repair: None,
        related: Vec::new(),
    }
}

/// The refusal of a resource written as two elements of one `literal`.
fn written_again_error(literal: StoringLiteral, name: &str, span: Span) -> TypeError {
    let (spelling, slot) = (literal.spelling(), literal.slot());
    TypeError {
        kind: TypeErrorKind::Coded {
            code: DiagnosticCode::OwnUseOfMovedValue,
            message: format!(
                "'{name}' is written into the {spelling} more than once, and each {slot} keeps it: a resource has one owner\n  fix: write '{name}' into the literal once, and build the other {slot} as a value of its own"
            ),
            help: None,
            expected: None,
            actual: None,
        },
        span,
        source_override: None,
        repair: None,
        related: Vec::new(),
    }
}

/// The refusal of a closure body handing on a resource it captures.
fn given_away_capture_error(name: &str, span: Span) -> TypeError {
    TypeError {
        kind: TypeErrorKind::Coded {
            code: DiagnosticCode::OwnDropOfBorrowedValue,
            message: format!(
                "'{name}' is captured by the closure, and the closure does not own it: it cannot be kept, moved, returned or dropped here"
            ),
            help: Some(format!(
                "pass '{name}' to the closure as a parameter, or hand it on outside the closure"
            )),
            expected: None,
            actual: None,
        },
        span,
        source_override: None,
        repair: None,
        related: Vec::new(),
    }
}

/// The "consumed because" chain of `function` keeping its parameter
/// `param`, read off `escape_next_hops` through the escape summaries: one
/// note per step, at the place that takes it ([`keeping_chain`]).
pub(crate) fn consumed_because_chain(
    summaries: &HashMap<FunctionId, EscapeSummary>,
    function: &FunctionId,
    param: usize,
) -> Vec<RelatedNote> {
    keeping_chain(summaries, std::slice::from_ref(function), param)
}

/// The "consumed because" chain of each of `bodies` keeping its parameter
/// `param`, one after another: one note per step, at the place that takes
/// it.
///
/// Follows hops until reaching a sink or a function with no hop data, a
/// call through a slot going on into every body it may run that keeps the
/// argument, each step named once; empty when no body records a place
/// keeping `param`.
pub(crate) fn keeping_chain(
    summaries: &HashMap<FunctionId, EscapeSummary>,
    bodies: &[FunctionId],
    param: usize,
) -> Vec<RelatedNote> {
    let mut notes = Vec::new();
    let mut pending: Vec<(FunctionId, usize)> = bodies
        .iter()
        .rev()
        .map(|body| (body.clone(), param))
        .collect();
    let mut visited = HashSet::new();
    while let Some(current) = pending.pop() {
        if !visited.insert(current.clone()) {
            continue;
        }
        let (current_fn, current_param) = &current;
        let Some(site) = (summaries.get(current_fn))
            .and_then(|summary| summary.escape_next_hops.get(current_param))
        else {
            continue;
        };
        notes.push(because_note(current_fn, site));
        if let EscapeNextHop::Call { callee, param_slot } = &site.hop {
            let next = callee.followed().iter().rev();
            pending.extend(next.map(|body| (body.clone(), *param_slot)));
        }
    }
    notes
}

/// One step of a "consumed because" chain: `function` keeps what it is
/// handed at `site`.
pub(crate) fn because_note(function: &FunctionId, site: &KeepSite) -> RelatedNote {
    RelatedNote {
        message: format!("consumed because {function} \u{2192} {}", step(&site.hop)),
        span: site.span,
    }
}

/// What one step of a "consumed because" chain says the function does.
fn step(hop: &EscapeNextHop) -> String {
    match hop {
        EscapeNextHop::Call { callee, .. } => match callee.keeper() {
            Some(_) => format!("calls {callee}"),
            None => format!("calls {callee} (passes its argument)"),
        },
        EscapeNextHop::Return => "returns its argument (escape sink)".to_string(),
        EscapeNextHop::ReturnAggregate => {
            "returns its argument in an aggregate (escape sink)".to_string()
        }
        EscapeNextHop::FieldStore { field } => {
            format!("stores its argument into field '{field}' (escape sink)")
        }
        EscapeNextHop::ElementStore => {
            "stores its argument into an element (escape sink)".to_string()
        }
        EscapeNextHop::Built => "builds a value that holds its argument (escape sink)".to_string(),
        EscapeNextHop::Bound { name } => {
            format!("binds its argument to the local '{name}' (escape sink)")
        }
        EscapeNextHop::ClosureCapture { returned: true } => {
            "captures its argument in a returned closure (escape sink)".to_string()
        }
        EscapeNextHop::ClosureCapture { returned: false } => {
            "captures its argument in a closure (escape sink)".to_string()
        }
        EscapeNextHop::DynamicFn { fn_name } => {
            format!("passes its argument to dynamic fn '{fn_name}' (escape sink)")
        }
    }
}

/// Whether `stmt` is a block, whose own scope joins what it leaves the
/// variables holding when it ends.
fn is_block(stmt: &Statement) -> bool {
    matches!(stmt.node, StatementKind::Block(_))
}

/// Whether `value` is a block ending on a value, which opens a scope.
fn is_block_value(value: &Expression) -> bool {
    matches!(value.node, ExpressionKind::Block(..))
}
