// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! No value whose release may run a `drop` hook is live across a call that
//! may end the process.
//!
//! `exit` ends the process without running a hook, so a resource the calling
//! frame still owns at a call that may reach it ([`super::ending_calls`])
//! would never run its own. Such a call is refused, naming the binding and
//! the calls leading to the end of the process, with the repairs that
//! compile: release the value with `drop()` before the call, or return the
//! exit code from `main`. A frame above the caller is held to the same rule
//! at its own call, which may end the process too. A value whose release
//! runs no hook is not refused: nothing can observe that it is not released.
//!
//! A value is live from the binding that owns it (a `let` or `var` whose
//! value is its own rather than read out of a place, a parameter the body
//! owns, the value a `match` or a `for` loop builds to read) until the
//! consumption check records it consumed ([`ConsumedArguments`]): handed to a
//! keeper, moved into another binding, released with `drop()`. A value
//! consumed on some paths only is still live on the others, so paths join by
//! union. A binding ends with its block, on every way out of it: a `break`
//! or `continue` leaves the blocks of the loop's body, so what they bind is
//! not live after the loop or on its next pass. A loop's body is walked
//! until the values live at its head hold still, and only the last pass
//! refuses: the values live at each point on it are every value live there
//! on any pass, so each is refused once at each call.
//!
//! A value a statement builds only to read is a temporary of the frame,
//! released where the statement ends: an argument or a receiver the call
//! lends, and a value read through (`Log(..).buf`). An argument the call
//! keeps is the frame's only until the call takes it over
//! ([`ConsumedArguments::hands_over_temporary`]); whether its hook runs
//! before an exit is then the callee's own question. An operand an operator
//! builds (`make() == other`) is held the same way, but only until the
//! operator answers: it is released there, before the rest of the statement
//! runs. A value an f-string formats is released once it is formatted,
//! before the next element runs, so it is never live across one. A loop's
//! condition is released on each pass before the body runs; an `if`
//! statement's lives to the end of the whole statement, as any statement's
//! temporary does.
//!
//! A closure the frame keeps takes over each such value it captures
//! ([`ConsumedArguments::captured_by`]) and holds it until the closure is
//! released: a closure bound straight to a `let` or `var` lives to the end of
//! that binding's block, and one stored anywhere else (a field, a list, a
//! keeper) to the end of the body. A closure has no `drop()`, so the refusal
//! names the value and the closure holding it, and offers the repairs that
//! compile: create and use the closure in a function that returns before the
//! call, lend it straight to the call that runs it, or return the exit code
//! from `main`.
//!
//! A body compiled once per copy, a generic function or a method of a
//! generic class, is walked once: a value it owns whose type names a type
//! parameter open in the body (`T`, `T?`, `Holder<T>`) is a resource only at
//! the copies binding the parameter to one, so its refusal is decided per
//! copy ([`OpenResource`]) and names the first copy refused. So is a call
//! that may end the process only at some copies, a method called on a value
//! of a type parameter, directly or through a body the call binds it for
//! ([`EndingCalls::open_calls_of`]): it is refused at the first copy whose
//! type has a method that may, naming that copy.
//!
//! A method the runtime calls back while it holds values of the program
//! (`clone`, `compare`, `equals`, `hash` on an element, a `drop` hook while a
//! value is released) may not end the process at all: the frame above it is
//! the runtime's, which no refusal can reach. It is refused where it is
//! declared. Such a method of a generic class that may end the process only
//! through a method of a type parameter, called directly or through a body
//! the method binds it for, is refused at the first instance whose type
//! there has a method that may, naming that instance.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::ast::expression::{Expression, ExpressionKind, LambdaData};
use crate::ast::operator::BinaryOp;
use crate::ast::place_path::place_operands;
use crate::ast::statement::{
    Statement, StatementKind, VariableDeclaration, WhileStatementType, DROP_HOOK_NAME,
};
use crate::ast::types::Type;
use crate::ast::Parameter;
use crate::diagnostics::DiagnosticCode;
use crate::error::diagnostic::RelatedNote;
use crate::error::syntax::Span;
use crate::error::type_error::{TypeError, TypeErrorKind};

use super::call_targets::{captured_bindings, named_argument, names_body_binding, written_callee};
use super::context::TypeDefinition;
use super::diagnostics::spelled;
use super::ending_calls::{Body, CallFacts, CallSite, Ending, EndingCalls, Judged, Payloads};
use super::kept_parameters::KeptParameters;
use super::open_consumption::{copy_types, Copies, KnownCopy, OpenBody, OpenResource};
use super::resolve_type_name;
use super::thunk_methods::ThunkBodies;
use super::use_after_move::{ConsumedArguments, Reachability};
use super::utils::ResourceTypes;

/// What the refusal reads of the checked program.
pub(crate) struct ExitFacts<'a> {
    pub(crate) calls: &'a EndingCalls,
    pub(crate) call_facts: CallFacts<'a>,
    pub(crate) consumed: &'a ConsumedArguments,
    pub(crate) types: &'a HashMap<usize, Type>,
    pub(crate) type_definitions: &'a HashMap<String, TypeDefinition>,
    pub(crate) resources: &'a ResourceTypes,
    pub(crate) kept: &'a KeptParameters,
    pub(crate) flow: &'a dyn Reachability,
    /// The copies of each body compiled once per copy the type checker
    /// knows.
    pub(crate) copies: &'a Copies<'a>,
}

/// A value the frame owns, live on some path into the point walked.
#[derive(Debug, Clone)]
struct Live {
    /// The binding, or how a diagnostic names a temporary.
    name: String,
    /// Its type, as Miri spells it.
    spelled: String,
    /// Where it is bound: what identifies it.
    bound_at: Span,
    /// The block depth binding it.
    depth: usize,
    /// How long it lives when it is a value the frame builds to read
    /// rather than a binding.
    temporary: Option<Temporary>,
    /// At which copies of the body releasing it runs a hook.
    held: Held,
    /// The closure holding it, when one the frame created took it over.
    holder: Option<Holder>,
}

/// A value the frame builds to read, which no binding names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Temporary {
    /// The value a `match` or a `for` loop reads, released where it ends.
    Read,
    /// An operand a statement builds, released where the statement ends.
    Statement,
    /// An operand an operator builds, released once the operator answers.
    Operand,
}

/// How a diagnostic names a temporary operand of a statement.
const STATEMENT_TEMPORARY: &str = "the temporary value this statement builds";

/// A closure the frame created that holds a value it took over: releasing
/// the closure releases the value.
#[derive(Debug, Clone)]
struct Holder {
    /// The binding the closure is bound to when it is bound straight to one.
    binding: Option<String>,
    /// Where the closure is created: what identifies it.
    created_at: Span,
}

impl Live {
    /// Whether `other` is this value, held the same way.
    fn is(&self, other: &Live) -> bool {
        let created_at = |live: &Live| live.holder.as_ref().map(|holder| holder.created_at);
        self.bound_at == other.bound_at && created_at(self) == created_at(other)
    }

    /// Whether this is the value the binding `name` owns itself, rather than
    /// a temporary or a value a closure took over from it.
    fn owned_as(&self, name: &str) -> bool {
        self.name == name && self.temporary.is_none() && self.holder.is_none()
    }
}

/// At which copies of a body releasing a value runs a hook.
#[derive(Debug, Clone)]
enum Held {
    /// At every copy: its type is a resource as the body reads it.
    Always,
    /// At the copies binding a type parameter open in the body so that its
    /// type, as the body reads it, is one.
    AtCopies(Type),
}

/// What walking a body refused: each value refused at every copy of it, and
/// each refused only at the copies reading its type as a resource.
#[derive(Default)]
pub(crate) struct ExitRefusals {
    pub(crate) closed: Vec<TypeError>,
    pub(crate) open: Vec<OpenResource>,
}

/// The live values on each path into a point, joined; `None` where no path
/// reaches it.
type State = Option<Vec<Live>>;

/// The states the jumps of the loop being walked carry.
struct LoopJumps {
    /// The block depth of the loop statement: a jump leaves every block
    /// deeper than it, releasing what they bind.
    depth: usize,
    breaks: Vec<Vec<Live>>,
    continues: Vec<Vec<Live>>,
}

impl LoopJumps {
    /// No jumps yet, of a loop whose statement is at block depth `depth`.
    fn at(depth: usize) -> Self {
        LoopJumps {
            depth,
            breaks: Vec::new(),
            continues: Vec::new(),
        }
    }
}

/// One frame walked: its live values and what it refused.
struct Frame<'f, 'b> {
    facts: &'f ExitFacts<'f>,
    judged: Judged<'b>,
    /// The body compiled once per copy this frame is part of, if any.
    open: Option<&'f OpenBody>,
    live: State,
    declared: Vec<Live>,
    depth: usize,
    loops: Vec<LoopJumps>,
    /// Each lambda the frame creates, with the names around it it captures
    /// and the payload reads of the frame's body, which it reads too.
    lambdas: Vec<(&'b LambdaData, HashSet<String>, Rc<Payloads<'b>>)>,
    /// Where each temporary operand of the statements being walked is built,
    /// innermost statement last.
    statement_temporaries: Vec<Span>,
    /// How many loops around the point walked are on a pass that only finds
    /// the values live at their head: such a pass records nothing.
    probing: usize,
    refusals: ExitRefusals,
}

/// How many passes over a loop's body find the values live at its head.
const LOOP_PASSES: usize = 2;

/// Every refusal of a value live across a call that may end the process in
/// `body`, and in each lambda it creates, which is a frame of its own.
pub(crate) fn refusals_in(body: &Body<'_>, facts: &ExitFacts<'_>) -> ExitRefusals {
    let Some(statements) = body.decl.body.as_deref() else {
        return ExitRefusals::default();
    };
    if body.decl.properties.is_gpu {
        return ExitRefusals::default();
    }
    let open = open_body(body, facts.type_definitions);
    let judged = Judged::of(body.decl.explicit_params(), statements);
    let mut frame = Frame::new(facts, judged, open.as_ref());
    frame.own_parameters(body);
    frame.statement(statements);
    let mut refusals = std::mem::take(&mut frame.refusals);
    let mut lambdas = std::mem::take(&mut frame.lambdas);
    while let Some((lambda, captured, payloads)) = lambdas.pop() {
        let reads = facts.call_facts.reads;
        let bound = |read: (&str, &Expression)| {
            names_body_binding(reads, read, |name| captured.contains(name))
        };
        let mut judged = Judged::of_lambda(lambda, &bound);
        judged.inherit_payloads(payloads);
        let mut inner = Frame::new(facts, judged, open.as_ref());
        inner.statement(&lambda.body);
        refusals.closed.append(&mut inner.refusals.closed);
        refusals.open.append(&mut inner.refusals.open);
        lambdas.append(&mut inner.lambdas);
    }
    refusals
}

/// The body compiled once per copy `body` is: a trait's default, once per
/// class inheriting it; a method of a generic type, once per instance; a
/// function or a method declaring type parameters of its own, once per set
/// of types the program reaches it at. `None` for a body compiled once.
fn open_body(body: &Body<'_>, definitions: &HashMap<String, TypeDefinition>) -> Option<OpenBody> {
    let method = body.decl.name.as_str();
    let owner = body.owner.as_deref().and_then(|owner| {
        if let Some(TypeDefinition::Trait(_)) = definitions.get(owner) {
            let (trait_name, method) = (owner.to_string(), method.to_string());
            return Some(OpenBody::Default { trait_name, method });
        }
        OpenBody::of_generic_owner((owner, method), definitions)
    });
    OpenBody::of_declaration(&body.id, body.decl, owner)
}

/// The refusal of `body` when the runtime calls it back and it may end the
/// process: one a container's thunk calls, or a `drop` hook. A body compiled
/// once per instance that may end the process only through a method of one
/// of its type parameters is refused at the first instance at which it may
/// ([`callback_refusal_at_copies`]).
pub(crate) fn callback_refusal(
    body: &Body<'_>,
    facts: &ExitFacts<'_>,
    thunks: &ThunkBodies,
) -> Option<TypeError> {
    let owner = body.owner.as_deref()?;
    let method = body.decl.name.as_str();
    let is_hook = method == DROP_HOOK_NAME;
    if !is_hook && !thunks.contains(owner, method) {
        return None;
    }
    let span = body.statement.span;
    let refusal = |path: &str| {
        if is_hook {
            hook_refusal(owner, path, span)
        } else {
            thunk_refusal((owner, method), path, span)
        }
    };
    match facts.calls.ending(&body.id) {
        Some(ending) => Some(refusal(&rendered_path(facts.calls, ending))),
        None => callback_refusal_at_copies(body, facts, &refusal),
    }
}

/// The refusal `refusal` writes of a method the runtime calls back, compiled
/// once per instance of a generic class, that may end the process only
/// through a method of one of its type parameters
/// ([`EndingCalls::open_calls`]): at the first instance whose type there has
/// a method that may, naming that instance.
fn callback_refusal_at_copies(
    body: &Body<'_>,
    facts: &ExitFacts<'_>,
    refusal: &dyn Fn(&str) -> TypeError,
) -> Option<TypeError> {
    let open = open_body(body, facts.type_definitions)?;
    let mut judged = Judged::of(body.decl.explicit_params(), body.decl.body.as_deref()?);
    let (calls, span) = (facts.calls, body.statement.span);
    calls.open_calls(&body.id).find_map(|call| {
        (copy_types(&open, &call.parameter, facts.copies).into_iter()).find_map(|copy| {
            let called = (&copy.ty, call.method.as_str());
            let ending = calls.method_ending(called, span, facts.call_facts, &mut judged)?;
            let error = refusal(&rendered_path(calls, &ending));
            Some(ending_at_copy(error, &copy.ty))
        })
    })
}

/// The refusal of the method `method` of `owner` a container's thunk calls
/// back, which may end the process along `path`.
fn thunk_refusal((owner, method): (&str, &str), path: &str, span: Span) -> TypeError {
    let shown = super::diagnostics::shown_type_name(owner);
    let message = format!(
        "'{shown}.{method}' may end the process: {path}. The runtime calls '{method}' back on \
         elements it holds, and no hook of a value it or its callers hold would run"
    );
    let help = format!(
        "make '{method}' answer without ending the process, and end it, if it must, where the \
         program reads the answer"
    );
    coded(message, help, span)
}

/// The refusal of the `drop` hook of `owner`, which may end the process
/// along `path`.
fn hook_refusal(owner: &str, path: &str, span: Span) -> TypeError {
    let shown = super::diagnostics::shown_type_name(owner);
    let message = format!(
        "the `drop` hook of '{shown}' may end the process: {path}. A hook runs while a value is \
         released, and the hooks of every value still live would never run"
    );
    let help = "report the failure from the code that releases the value, and let the hook only \
                release what the value holds";
    coded(message, help.to_string(), span)
}

/// The path from `ending` to the end of the process, as a diagnostic shows it.
fn rendered_path(calls: &EndingCalls, ending: &Ending) -> String {
    let steps = calls.path(ending);
    let shown: Vec<String> = steps.iter().map(|step| format!("`{step}`")).collect();
    format!(
        "it reaches {}, which ends the process",
        shown.join(", then ")
    )
}

fn coded(message: String, help: String, span: Span) -> TypeError {
    TypeError {
        kind: TypeErrorKind::Coded {
            code: DiagnosticCode::OwnResourceLiveAcrossExit,
            message,
            help: Some(help),
            expected: None,
            actual: None,
        },
        span,
        source_override: None,
        repair: None,
        related: Vec::new(),
    }
}

/// The union of the values live on each of two paths.
fn join(left: State, right: State) -> State {
    match (left, right) {
        (None, other) | (other, None) => other,
        (Some(mut left), Some(right)) => {
            for live in right {
                if !left.iter().any(|known| known.is(&live)) {
                    left.push(live);
                }
            }
            Some(left)
        }
    }
}

impl<'f, 'b> Frame<'f, 'b> {
    fn new(facts: &'f ExitFacts<'f>, judged: Judged<'b>, open: Option<&'f OpenBody>) -> Self {
        Frame {
            facts,
            judged,
            open,
            live: Some(Vec::new()),
            declared: Vec::new(),
            depth: 0,
            loops: Vec::new(),
            lambdas: Vec::new(),
            statement_temporaries: Vec::new(),
            probing: 0,
            refusals: ExitRefusals::default(),
        }
    }

    /// Whether the point walked is on the last pass of every loop around
    /// it, where what it refuses and the closures it creates are recorded.
    fn records(&self) -> bool {
        self.probing == 0
    }

    /// At which copies of the body releasing a value of `ty` runs a hook;
    /// `None` when it runs none at any.
    fn held(&self, ty: &Type) -> Option<Held> {
        let resources = self.facts.resources;
        if resources.holds(&ty.kind) {
            return Some(Held::Always);
        }
        let open = self.open?;
        let at_some_copy = |name: &str| open.opens(name).then_some(true);
        resources
            .holds_given(&ty.kind, &at_some_copy)
            .then(|| Held::AtCopies(ty.clone()))
    }

    /// Makes live each parameter `body` owns: a resource it keeps. A
    /// generic function's copies each own what it keeps where their types
    /// make it a resource ([`Held::AtCopies`]).
    fn own_parameters(&mut self, body: &Body<'_>) {
        let kept = self.facts.kept;
        let owned: Vec<bool> = match &body.owner {
            Some(owner) => {
                let declaration = kept.method_declaration(owner, &body.decl.name);
                let operands = declaration.map_or(&[][..], |id| kept.kept_by_method(id));
                let skip = usize::from(body.decl.declares_receiver());
                operands.iter().skip(skip).copied().collect()
            }
            None => match kept.of_declaration(body.statement.id) {
                [] => kept.kept_by_generic_function(body.statement.id).to_vec(),
                owned => owned.to_vec(),
            },
        };
        let params = body.decl.explicit_params().iter().zip(owned);
        for (param, _) in params.filter(|(_, owned)| *owned) {
            self.bind_parameter(param);
        }
    }

    fn bind_parameter(&mut self, param: &Parameter) {
        if let Some(ty) = resolve_type_name(&param.typ) {
            self.bind(&param.name, &ty, param.name_span, None);
        }
    }

    /// Makes live the value of `ty` bound at `bound_at`, when releasing it
    /// may run a hook at some copy of the body.
    fn bind(&mut self, name: &str, ty: &Type, bound_at: Span, temporary: Option<Temporary>) {
        let Some(held) = self.held(ty) else {
            return;
        };
        let live = Live {
            name: name.to_string(),
            spelled: spelled(ty),
            bound_at,
            depth: self.depth,
            temporary,
            held,
            holder: None,
        };
        if temporary.is_none() {
            self.declared.push(live.clone());
        }
        if let Some(state) = &mut self.live {
            state.push(live);
        }
    }

    /// Ends the value most recently bound as `name`, which a consuming site
    /// gave up.
    fn end(&mut self, name: &str) {
        if let Some(state) = &mut self.live {
            if let Some(index) = state.iter().rposition(|l| l.owned_as(name)) {
                state.remove(index);
            }
        }
    }

    fn end_temporary(&mut self, bound_at: Span) {
        if let Some(state) = &mut self.live {
            state.retain(|live| !(live.temporary.is_some() && live.bound_at == bound_at));
        }
    }

    /// Makes live, until the statement ends, the value `operand` builds
    /// when releasing it may run a hook.
    fn hold_operand(&mut self, operand: &Expression) {
        let Some(ty) = self.builds_a_resource(operand) else {
            return;
        };
        let temporary = Some(Temporary::Statement);
        self.bind(STATEMENT_TEMPORARY, &ty, operand.span, temporary);
        self.statement_temporaries.push(operand.span);
    }

    /// Releases each temporary operand built since `mark`.
    fn end_statement_temporaries(&mut self, mark: usize) {
        let ended = self.statement_temporaries.split_off(mark);
        for bound_at in ended {
            self.end_temporary(bound_at);
        }
    }

    /// Hands each value the kept closure `lambda` takes over to it
    /// ([`ConsumedArguments::captured_by`]): the closure holds the value from
    /// here for as long as the closure lives. A closure bound straight to a
    /// name lives to the end of that binding's block ([`Self::bind_closure`]);
    /// one stored anywhere else, or handed to a keeper, to the end of the
    /// body. A value of an open type is held at the copies taking it over,
    /// those reading it as a resource.
    fn hand_captures_to(&mut self, lambda: &Expression) {
        let taken = self.facts.consumed.captured_by(lambda, |_| true);
        let Some(state) = &mut self.live else {
            return;
        };
        for name in taken {
            let Some(index) = state.iter().rposition(|live| live.owned_as(&name)) else {
                continue;
            };
            let mut live = state.remove(index);
            live.holder = Some(Holder {
                binding: None,
                created_at: lambda.span,
            });
            live.depth = 0;
            if !state.iter().any(|known| known.is(&live)) {
                state.push(live);
            }
        }
    }

    /// Makes `name`, bound here to the closure created at `created_at`, the
    /// holder of each value the closure took over, which lives as long as
    /// the binding does.
    fn bind_closure(&mut self, created_at: Span, name: &str) {
        let depth = self.depth;
        for live in self.live.iter_mut().flatten() {
            let held = live.holder.as_mut();
            if let Some(holder) = held.filter(|holder| holder.created_at == created_at) {
                holder.binding = Some(name.to_string());
                live.depth = depth;
            }
        }
    }

    /// Walks `statement`, whose temporary operands end with it.
    fn statement(&mut self, statement: &'b Statement) {
        if self.live.is_none() {
            return;
        }
        let mark = self.statement_temporaries.len();
        self.statement_kind(statement);
        self.end_statement_temporaries(mark);
    }

    fn statement_kind(&mut self, statement: &'b Statement) {
        match &statement.node {
            StatementKind::Block(statements) => self.block(statements),
            StatementKind::Expression(expr) => self.expression(expr),
            StatementKind::Variable(decls, _) => decls.iter().for_each(|d| self.variable(d)),
            StatementKind::Return(value) => {
                if let Some(value) = value {
                    self.expression(value);
                }
                self.live = None;
            }
            StatementKind::If(cond, then, otherwise, _) => {
                self.expression(cond);
                let start = self.live.clone();
                self.statement(then);
                let after_then = std::mem::replace(&mut self.live, start);
                if let Some(otherwise) = otherwise {
                    self.statement(otherwise);
                }
                let after_else = self.live.take();
                self.live = join(after_then, after_else);
            }
            StatementKind::While(cond, body, kind) => self.while_loop(cond, body, kind),
            StatementKind::For(_, iter, body) => self.for_loop(statement, iter, body),
            StatementKind::Break => self.jump(|jumps, state| jumps.breaks.push(state)),
            StatementKind::Continue => self.jump(|jumps, state| jumps.continues.push(state)),
            StatementKind::GpuFrame(_, iter, _) => self.expression(iter),
            StatementKind::Forall { iterable, .. } => self.expression(iterable),
            StatementKind::GpuFrameBlock(_)
            | StatementKind::FunctionDeclaration(_)
            | StatementKind::Empty
            | StatementKind::Use(..)
            | StatementKind::Type(..)
            | StatementKind::Class(_)
            | StatementKind::Struct(..)
            | StatementKind::Trait(..)
            | StatementKind::Enum(..)
            | StatementKind::RuntimeFunctionDeclaration(..)
            | StatementKind::IntrinsicFunctionDeclaration(..) => {}
        }
    }

    /// The condition of a loop, whose temporary operands are released on
    /// each pass before the body runs.
    fn condition(&mut self, cond: &'b Expression) {
        let mark = self.statement_temporaries.len();
        self.expression(cond);
        self.end_statement_temporaries(mark);
    }

    fn block(&mut self, statements: &'b [Statement]) {
        self.depth += 1;
        for statement in statements {
            self.statement(statement);
            if self.facts.flow.never_finishes(statement) {
                self.live = None;
            }
        }
        self.depth -= 1;
        let depth = self.depth;
        if let Some(state) = &mut self.live {
            state.retain(|live| live.depth <= depth);
        }
        self.declared.retain(|live| live.depth <= depth);
    }

    /// A `break` or `continue`: it leaves the blocks of the loop's body, so
    /// what they bind is released before the state it carries arrives.
    fn jump(&mut self, record: impl FnOnce(&mut LoopJumps, Vec<Live>)) {
        if let (Some(jumps), Some(mut state)) = (self.loops.last_mut(), self.live.take()) {
            state.retain(|live| live.depth <= jumps.depth);
            record(jumps, state);
        }
    }

    fn variable(&mut self, decl: &'b VariableDeclaration) {
        let Some(init) = decl.initializer.as_deref() else {
            return;
        };
        self.expression(init);
        if let ExpressionKind::Lambda(_) = &init.node {
            self.bind_closure(init.span, &decl.name);
        }
        if decl.destructures() || !self.owns_value_of(init) {
            return;
        }
        if let Some(ty) = self.facts.types.get(&init.id) {
            self.bind(&decl.name, ty, decl.name_span, None);
        }
    }

    /// Whether a binding initialized with `value` owns it: a value read out
    /// of a place, or a binding read and not moved, is a borrow. A binding
    /// of an open type moved where it is a resource owns it at those copies.
    fn owns_value_of(&self, value: &Expression) -> bool {
        let read_out_of_a_place = matches!(
            &value.node,
            ExpressionKind::Identifier(..) | ExpressionKind::Member(..) | ExpressionKind::Index(..)
        );
        let consumed = self.facts.consumed;
        !read_out_of_a_place || consumed.consumes(value) || consumed.consumes_if_handed_on(value)
    }

    /// Whether `value` builds a value of its own, which a temporary holds.
    fn builds_a_resource(&self, value: &Expression) -> Option<Type> {
        let builds = !matches!(
            value.node,
            ExpressionKind::Identifier(..) | ExpressionKind::Member(..) | ExpressionKind::Index(..)
        );
        let ty = self.facts.types.get(&value.id)?;
        (builds && self.held(ty).is_some()).then(|| ty.clone())
    }

    fn while_loop(&mut self, cond: &'b Expression, body: &'b Statement, kind: &WhileStatementType) {
        self.loops.push(LoopJumps::at(self.depth));
        let entry = self.live.clone();
        let tests_first = matches!(kind, WhileStatementType::While | WhileStatementType::Until);
        let head = self.loop_head(&entry, |frame| {
            if tests_first {
                frame.condition(cond);
            }
            frame.statement(body);
            if !tests_first && !matches!(kind, WhileStatementType::Forever) {
                frame.condition(cond);
            }
        });
        let jumps = self.loops.pop().unwrap_or(LoopJumps::at(self.depth));
        let leaves = if matches!(kind, WhileStatementType::Forever) {
            None
        } else {
            head
        };
        self.live = (jumps.breaks.into_iter()).fold(leaves, |state, b| join(state, Some(b)));
    }

    fn for_loop(&mut self, statement: &'b Statement, iter: &'b Expression, body: &'b Statement) {
        self.expression(iter);
        self.call_site(CallSite::Loop(statement, iter), iter.span);
        let walked = self.builds_a_resource(iter);
        if let Some(ty) = &walked {
            let temporary = Some(Temporary::Read);
            self.bind("the value this `for` loop walks", ty, iter.span, temporary);
        }
        self.loops.push(LoopJumps::at(self.depth));
        let entry = self.live.clone();
        let head = self.loop_head(&entry, |frame| frame.statement(body));
        let jumps = self.loops.pop().unwrap_or(LoopJumps::at(self.depth));
        self.live = (jumps.breaks.into_iter()).fold(head, |state, b| join(state, Some(b)));
        if walked.is_some() {
            self.end_temporary(iter.span);
        }
    }

    /// The values live at the head of the loop being walked, entered with
    /// `entry`: each pass walks the loop once with `walk_pass` from the head
    /// the last one found, and every pass but the last only finds it.
    fn loop_head(&mut self, entry: &State, mut walk_pass: impl FnMut(&mut Self)) -> State {
        let mut head = entry.clone();
        for pass in 1..=LOOP_PASSES {
            let probing = usize::from(pass < LOOP_PASSES);
            self.probing += probing;
            self.live = head;
            walk_pass(self);
            self.probing -= probing;
            let continues = self
                .loops
                .last_mut()
                .map(|j| std::mem::take(&mut j.continues));
            let mut next = join(entry.clone(), self.live.take());
            for state in continues.into_iter().flatten() {
                next = join(next, Some(state));
            }
            head = next;
        }
        head
    }

    fn expression(&mut self, expr: &'b Expression) {
        if self.live.is_none() {
            return;
        }
        match &expr.node {
            ExpressionKind::Identifier(name, _) => self.identifier(expr, name),
            ExpressionKind::Call(callee, args) => self.call(expr, callee, args),
            ExpressionKind::Binary(left, op, right) => self.operator(expr, (left, *op, right)),
            ExpressionKind::Assignment(target, op, value) => {
                self.assignment(expr, (target.expression(), op.binary_op(), value))
            }
            ExpressionKind::Logical(left, _, right) => {
                self.expression(left);
                let start = self.live.clone();
                self.expression(right);
                self.live = join(start, self.live.take());
            }
            ExpressionKind::Conditional(then, cond, otherwise, _) => {
                self.conditional(cond, then, otherwise.as_deref())
            }
            ExpressionKind::Match(subject, branches) => self.match_expression(subject, branches),
            ExpressionKind::Block(statements, value) => self.block_expression(statements, value),
            ExpressionKind::Lambda(lambda) => {
                self.hand_captures_to(expr);
                if !self.records() {
                    return;
                }
                let facts = self.facts.call_facts;
                let captured =
                    captured_bindings(lambda, &|read| facts.is_bound(&self.judged, read));
                self.lambdas
                    .push((lambda, captured, self.judged.payloads()));
            }
            ExpressionKind::Index(left, right) => {
                self.expression(left);
                self.hold_operand(left);
                self.expression(right);
            }
            ExpressionKind::Member(inner, _) => {
                self.expression(inner);
                self.hold_operand(inner);
            }
            ExpressionKind::Unary(_, inner)
            | ExpressionKind::Guard(_, inner)
            | ExpressionKind::NamedArgument(_, inner)
            | ExpressionKind::Cast(inner, _) => self.expression(inner),
            ExpressionKind::List(elements)
            | ExpressionKind::Set(elements)
            | ExpressionKind::Tuple(elements)
            | ExpressionKind::Array(elements, _)
            | ExpressionKind::EnumValue(_, elements)
            | ExpressionKind::FormattedString(elements, _) => {
                elements.iter().for_each(|e| self.expression(e))
            }
            ExpressionKind::Map(pairs) => {
                for (key, value) in pairs {
                    self.expression(key);
                    self.expression(value);
                }
            }
            ExpressionKind::Range(start, end, _) => {
                self.expression(start);
                if let Some(end) = end {
                    self.expression(end);
                }
            }
            ExpressionKind::Literal(_)
            | ExpressionKind::Type(..)
            | ExpressionKind::GenericType(..)
            | ExpressionKind::TypeDeclaration(..)
            | ExpressionKind::StructMember(..)
            | ExpressionKind::ImportPath(..)
            | ExpressionKind::Super => {}
        }
    }

    /// A read of the binding `name`: a read that consumes it ends it.
    fn identifier(&mut self, expr: &'b Expression, name: &str) {
        let consumed = self.facts.consumed;
        if consumed.consumes(expr)
            || consumed.drops_owned_binding(expr)
            || consumed.consumes_if_handed_on(expr)
        {
            self.end(name);
        }
    }

    /// An assignment to `target`, compound with `operator` when it is one,
    /// of `value`: the value first, then the place, then the rebinding.
    fn assignment(
        &mut self,
        expr: &'b Expression,
        (target, operator, value): (&'b Expression, Option<BinaryOp>, &'b Expression),
    ) {
        self.expression(value);
        for operand in place_operands(target) {
            self.expression(operand);
        }
        if let Some(operator) = operator {
            self.call_site(CallSite::Operator(target, operator, value), expr.span);
        }
        self.rebind(target);
    }

    /// `then if cond else otherwise`: the two values join.
    fn conditional(
        &mut self,
        cond: &'b Expression,
        then: &'b Expression,
        otherwise: Option<&'b Expression>,
    ) {
        self.expression(cond);
        let start = self.live.clone();
        self.expression(then);
        let after_then = std::mem::replace(&mut self.live, start);
        if let Some(otherwise) = otherwise {
            self.expression(otherwise);
        }
        self.live = join(after_then, self.live.take());
    }

    /// A block valued by `value`: what it binds ends with it.
    fn block_expression(&mut self, statements: &'b [Statement], value: &'b Expression) {
        self.depth += 1;
        statements.iter().for_each(|s| self.statement(s));
        self.expression(value);
        self.depth -= 1;
        let depth = self.depth;
        if let Some(state) = &mut self.live {
            state.retain(|live| live.depth <= depth);
        }
    }

    /// A call: a callee computing the function value it runs first, then its
    /// receiver and arguments in order, each value one of them builds held
    /// from there, then the call, which takes over each it keeps; each it
    /// lends lives on to the end of the statement.
    fn call(&mut self, call: &'b Expression, callee: &'b Expression, args: &'b [Expression]) {
        let written = written_callee(callee);
        let receiver = if let ExpressionKind::Member(receiver, _) = &written.node {
            Some(receiver.as_ref())
        } else {
            self.computed_callee(written);
            None
        };
        let values = args
            .iter()
            .map(|arg| named_argument(arg).map_or(arg, |(_, v)| v));
        let operands: Vec<&'b Expression> = receiver.into_iter().chain(values).collect();
        for &operand in &operands {
            self.expression(operand);
            self.hold_operand(operand);
        }
        let consumed = self.facts.consumed;
        for operand in operands.iter().filter(|o| consumed.hands_over_temporary(o)) {
            self.end_temporary(operand.span);
        }
        self.call_site(CallSite::Call(call, callee, args), call.span);
    }

    /// A callee other than a method's: one computing the function value the
    /// call runs makes its calls before the call's operands are walked. A
    /// callee naming a function or a binding computes nothing.
    fn computed_callee(&mut self, callee: &'b Expression) {
        if !matches!(callee.node, ExpressionKind::Identifier(..)) {
            self.expression(callee);
        }
    }

    /// `left op right`: each operand in order, each value one of them builds
    /// held from there, then the method the operator calls, which takes over
    /// each it keeps; each it lends is released once the operator answers.
    fn operator(
        &mut self,
        expr: &'b Expression,
        (left, op, right): (&'b Expression, BinaryOp, &'b Expression),
    ) {
        let mut built = Vec::new();
        for operand in [left, right] {
            self.expression(operand);
            if let Some(ty) = self.builds_a_resource(operand) {
                let temporary = Some(Temporary::Operand);
                self.bind(STATEMENT_TEMPORARY, &ty, operand.span, temporary);
                built.push(operand);
            }
        }
        let consumed = self.facts.consumed;
        for operand in built.iter().filter(|o| consumed.hands_over_temporary(o)) {
            self.end_temporary(operand.span);
        }
        self.call_site(CallSite::Operator(left, op, right), expr.span);
        for operand in built {
            self.end_temporary(operand.span);
        }
    }

    /// Gives the binding an assignment writes whole its value again, when a
    /// consuming site ended it.
    fn rebind(&mut self, target: &Expression) {
        let ExpressionKind::Identifier(name, _) = &target.node else {
            return;
        };
        let Some(declared) = self
            .declared
            .iter()
            .rev()
            .find(|l| &l.name == name)
            .cloned()
        else {
            return;
        };
        if let Some(state) = &mut self.live {
            if !state.iter().any(|live| live.is(&declared)) {
                state.push(declared);
            }
        }
    }

    fn match_expression(
        &mut self,
        subject: &'b Expression,
        branches: &'b [crate::ast::pattern::MatchBranch],
    ) {
        self.expression(subject);
        let matched = self.builds_a_resource(subject);
        if let Some(ty) = &matched {
            let temporary = Some(Temporary::Read);
            self.bind("the value this `match` reads", ty, subject.span, temporary);
        }
        let start = self.live.clone();
        let mut joined: State = None;
        for branch in branches {
            self.live = start.clone();
            if let Some(guard) = &branch.guard {
                self.expression(guard);
            }
            self.statement(&branch.body);
            if self.facts.flow.never_finishes(&branch.body) {
                self.live = None;
            }
            joined = join(joined, self.live.take());
        }
        self.live = if branches.is_empty() { start } else { joined };
        if matched.is_some() {
            self.end_temporary(subject.span);
        }
    }

    /// Refuses each value live at `site` when the call may end the process.
    /// Only the last pass of each loop around `site` refuses ([`Self::records`]).
    fn call_site(&mut self, site: CallSite<'b>, span: Span) {
        let Some(state) = self.live.as_ref().filter(|_| self.records()) else {
            return;
        };
        if state.is_empty() {
            return;
        }
        let facts = self.facts;
        let Some(ending) = facts
            .calls
            .ending_of(site, facts.call_facts, &mut self.judged)
        else {
            self.refuse_at_copies(site, span);
            return;
        };
        let path = rendered_path(facts.calls, &ending);
        let live = self.live.clone().unwrap_or_default();
        for value in live {
            let error = live_refusal(&value, &path, span);
            match (value.held, self.open) {
                (Held::AtCopies(ty), Some(body)) => self.refusals.open.push(OpenResource {
                    error,
                    body: body.clone(),
                    ty,
                    bound_at: value.bound_at,
                }),
                (Held::Always, _) | (Held::AtCopies(_), None) => self.refusals.closed.push(error),
            }
        }
    }
}

impl Frame<'_, '_> {
    /// Refuses each value live at `site` at the first copy of the body at
    /// which the call may end the process through a method of a type
    /// parameter ([`EndingCalls::open_calls_of`]) and releasing the value
    /// runs a hook, naming that copy.
    fn refuse_at_copies(&mut self, site: CallSite<'_>, span: Span) {
        let facts = self.facts;
        let calls = (facts.calls).open_calls_of(site, facts.call_facts, &self.judged);
        let Some(body) = self.open.filter(|_| !calls.is_empty()) else {
            return;
        };
        for call in calls {
            for copy in copy_types(body, &call.parameter, facts.copies) {
                let called = (&copy.ty, call.method.as_str());
                let ending =
                    (facts.calls).method_ending(called, span, facts.call_facts, &mut self.judged);
                let Some(ending) = ending else {
                    continue;
                };
                let path = rendered_path(facts.calls, &ending);
                let live = self.live.iter().flatten();
                let refused: Vec<TypeError> = (live
                    .filter(|value| self.is_held_at(value, (&call.parameter, &copy))))
                .map(|value| ending_at_copy(live_refusal(value, &path, span), &copy.ty))
                .collect();
                if !refused.is_empty() {
                    self.refusals.closed.extend(refused);
                    return;
                }
            }
        }
    }

    /// Whether releasing `value` runs a hook at `copy`, which binds the open
    /// `parameter` to its type: at every copy, or, for a value of an open
    /// type, where that copy's bindings make its type a resource.
    fn is_held_at(&self, value: &Live, (parameter, copy): (&str, &KnownCopy<'_>)) -> bool {
        let Held::AtCopies(ty) = &value.held else {
            return true;
        };
        let resources = self.facts.resources;
        let bound = |name: &str| {
            let ty = if name == parameter {
                Some(&copy.ty)
            } else {
                copy.reached.and_then(|reached| reached.bound(name))
            };
            ty.map(|ty| resources.holds(&ty.kind))
        };
        resources.holds_given(&ty.kind, &bound)
    }
}

/// `error` with the copy of its body it is refused at, binding a type
/// parameter to `copy`, named after its message.
fn ending_at_copy(mut error: TypeError, copy: &Type) -> TypeError {
    if let TypeErrorKind::Coded { message, .. } = &mut error.kind {
        message.push_str(&format!(
            "\n  note: the body is compiled at `{}`, where the call may end the process",
            spelled(copy)
        ));
    }
    error
}

fn live_refusal(value: &Live, path: &str, span: Span) -> TypeError {
    if let Some(holder) = &value.holder {
        return held_refusal(value, holder, path, span);
    }
    let Live { name, spelled, .. } = value;
    // Each help is written out whole so the explain page's shapes match the
    // source. A value of a type parameter has no `drop()` in the generic body:
    // a function taking it over releases it there.
    let help = match (value.temporary.is_some(), &value.held) {
        (true, Held::Always) => {
            "bind the value to a name and release it with `drop()` before the call, or return \
             the exit code from `main` (`fn main() int`, then `return code`) so its hook runs"
                .to_string()
        }
        (true, Held::AtCopies(_)) => {
            "return the exit code from `main` (`fn main() int`, then `return code`) so its hook \
             runs"
                .to_string()
        }
        (false, Held::Always) => format!(
            "release '{name}' before the call with `{name}.drop()`, or return the exit code \
             from `main` (`fn main() int`, then `return code`) so its hook runs"
        ),
        (false, Held::AtCopies(_)) => format!(
            "hand '{name}' to a function that takes it over before the call, or return the exit \
             code from `main` (`fn main() int`, then `return code`) so its hook runs"
        ),
    };
    let subject = if value.temporary.is_some() {
        name.clone()
    } else {
        format!("'{name}'")
    };
    let message = format!(
        "{subject} is live across a call that may end the process, and releasing its type \
         '{spelled}' runs a `drop` hook that would never run: {path}"
    );
    let mut error = coded(message, help, span);
    let released = match value.temporary {
        Some(Temporary::Statement) => Some("where the statement ends"),
        Some(Temporary::Operand) => Some("once the operator answers"),
        Some(Temporary::Read) | None => None,
    };
    if let Some(released) = released {
        let note = format!("the temporary value is built here, and released {released}");
        error.related.push(RelatedNote::at(note, value.bound_at));
    }
    error
}

/// The refusal of `value`, which the closure `holder` took over, live across
/// a call that may end the process with the closure.
fn held_refusal(value: &Live, holder: &Holder, path: &str, span: Span) -> TypeError {
    let Live { name, spelled, .. } = value;
    // A closure has no `drop()`: it is released where the block of the
    // binding holding it ends, or where the function creating it returns.
    // Each help is written out whole so the explain page's shapes match the
    // source; a value of a type parameter has no `drop()` in the generic body.
    let (closure, help) = match (&holder.binding, &value.held) {
        (Some(closure), Held::Always) => (
            format!("the closure '{closure}'"),
            format!(
                "create and use '{closure}' in a function that returns before the call, or \
                 pass the closure straight to the call that runs it and release '{name}' with \
                 `{name}.drop()` before this one, or return the exit code from `main` \
                 (`fn main() int`, then `return code`) so its hook runs"
            ),
        ),
        (Some(closure), Held::AtCopies(_)) => (
            format!("the closure '{closure}'"),
            format!(
                "create and use '{closure}' in a function that returns before the call, or \
                 return the exit code from `main` (`fn main() int`, then `return code`) so its \
                 hook runs"
            ),
        ),
        (None, Held::Always | Held::AtCopies(_)) => (
            "a closure".to_string(),
            "create and use the closure in a function that returns before the call, or return \
             the exit code from `main` (`fn main() int`, then `return code`) so its hook runs"
                .to_string(),
        ),
    };
    let message = format!(
        "'{name}' is held by {closure} that captured it, live across a call that may end the \
         process, and releasing its type '{spelled}' runs a `drop` hook that would never run: \
         {path}"
    );
    let mut error = coded(message, help, span);
    let note = format!("the closure holding '{name}' is created here");
    error.related.push(RelatedNote::at(note, holder.created_at));
    error
}
