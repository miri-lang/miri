// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Which calls may end the process: the one answer to "may this call end
//! the process without running a `drop` hook".
//!
//! A `runtime` declaration whose entry point ends the process because the
//! program chose to says so, `@diverges("exit")`; a trap
//! (`@diverges("trap")`) is a failure, not a path the program chose, and is
//! no seed. A body may end the process when a call it makes may
//! ([`EndingCalls::infer`], a fixpoint over every body of the program and of
//! the modules it loads):
//!
//! - a call naming a function, a constructor or a method may when a body it
//!   may run may: through a trait or a class, any body filling the slot
//!   ([`CallResolver`]); a function a module alias reaches or a static
//!   method is named like any other; so may a call running a parameter's
//!   default value, which it does where it hands no argument there, and a
//!   construction running a field's declared initializer, which it does
//!   for every field when it runs an `init`, else for each field the
//!   arguments it hands do not set
//!   ([`CallResolver::constructed_initializers`]);
//! - a call of a method on a value of one of the body's type parameters, or
//!   of a body doing so with a type parameter of this one (a function, a
//!   method, or the `init` a constructor runs), makes the body end the
//!   process exactly where the type a caller binds the parameter to has a
//!   method that may ([`OpenCall`], [`EndingCalls::open_calls_of`]),
//!   as a parameter a body hands to such a method is kept exactly where the
//!   bound type's method keeps it. Each copy of the body answers for its
//!   own type, and so does each call binding the parameter;
//! - a call through a local holding a lambda or a named function where it
//!   is read may when that body may: what the escape walk found the read
//!   holds ([`HeldFunctions`]), or, in a body that walk does not see, the
//!   value the `let` the read names gives it, one in a match arm or a block
//!   expression included ([`KnownLets`]); a call through a field
//!   may when one
//!   of the values the program stores into the field may
//!   ([`FieldStores`]), and so may a call through a `let` binding the
//!   field's value, and through a match binding of the payload of a field
//!   of an optional function type, `Some(f)`, read where the arm binds it or
//!   in a lambda written there, stored into a field or not
//!   ([`Judged::matched_field`]); a call through an element
//!   of a tuple may when the
//!   value written at that position of the tuple a `let` binds, or of one
//!   written in place, may ([`Judged::element_value`]); a call through a
//!   value an expression computes, whatever its shape, may when one of the
//!   values the shape shows it may compute may
//!   ([`CallResolver::computed_values`]): either branch of a conditional, a
//!   block's last line, either side of `??`, an element of a list written in
//!   place; a lambda called where it is written may when its body may; the
//!   calls the callee itself makes are judged as any other. A call through a
//!   function value whose body cannot be seen (a `var`, a field given such a
//!   value, an element of a list a binding holds, a call's result, a match)
//!   is assumed to;
//! - a call through one of the body's own function-typed parameters, or
//!   through a local a `let` binds to one (directly or through another such
//!   local), makes the body end the process exactly where the function a
//!   caller hands it there may ([`EndingCalls::through`]), as a parameter a
//!   body lends through is kept exactly where the argument keeps it. So does
//!   such a call a lambda the body creates makes while the body runs, the
//!   lambda reading the parameter itself or through a lambda around it
//!   ([`Enclosing`]). Which
//!   binding a read names is what the type checker resolved it to
//!   ([`ReadBinding`]), never its spelling: a local spelled like a parameter
//!   it shadows, or like a function, is judged by its own value, a match
//!   binding spelled like a `let` elsewhere in the body is not that `let`,
//!   and an `out` parameter, holding what the body writes into it, is a
//!   value no pass follows rather than its caller's argument. A
//!   runtime entry point calling the closure it is handed is such a body. A
//!   function named as a value, or a lambda, handed there may end the
//!   process when its own body may.
//!
//! The answer is read by the refusal of a resource live across such a call
//! ([`super::live_across_exit`]) and of a method the runtime calls back that
//! may end the process.

use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use crate::ast::captures::collect_branch_binding_reads;
use crate::ast::expression::{Expression, ExpressionKind, LambdaData};
use crate::ast::gpu_writes::OutArgumentQuery;
use crate::ast::implicit_methods::INIT_METHOD_NAME;
use crate::ast::operator::BinaryOp;
use crate::ast::pattern::{MatchBranch, Pattern};
use crate::ast::place_path::place_operands;
use crate::ast::statement::{
    FunctionDeclarationData, Statement, StatementKind, VariableDeclaration, VariableDeclarationType,
};
use crate::ast::Parameter;
use crate::error::syntax::Span;
use crate::runtime_effects::{Divergence, RuntimeEffects};

use super::call_targets::{
    argument_for, callee_name, captured_bindings, names_argument, names_body_binding, names_local,
    tuple_position, written_callee, CallResolver, CallTarget, FieldSlot, FieldStores, InitRelays,
    StoredValue, StoredValues, StoringScope, ValueTarget,
};
use super::context::ReadBinding;
use super::escape_analysis::{FunctionId, FunctionValue, HeldFunctions, ProgramFacts};
use super::function_analysis::DeclaredFunction;
use super::hand_off_keeps::call_bindings;
use super::iteration_plan::IterationPlans;
use crate::ast::types::{Type, TypeKind};

/// The call by which a body, or a call site, may end the process: what it
/// calls, as a diagnostic names it, where, and the body it continues into
/// when that body is one of the program's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Ending {
    pub(crate) step: String,
    pub(crate) span: Span,
    pub(crate) next: Option<FunctionId>,
}

impl Ending {
    fn named(step: String, span: Span, next: Option<FunctionId>) -> Self {
        Ending { step, span, next }
    }
}

/// One body of the program: the identity a call names it by, its
/// declaration, and the statements declaring it.
pub(crate) struct Body<'a> {
    pub(crate) id: FunctionId,
    pub(crate) decl: &'a FunctionDeclarationData,
    pub(crate) statement: &'a Statement,
    /// The top-level statement declaring the body, or the type declaring it.
    pub(crate) declaration: usize,
    /// The type declaring the body, when it is a method.
    pub(crate) owner: Option<String>,
}

impl Body<'_> {
    /// Whether the body is a class's `init`, whose stores of one of its own
    /// parameters take what each call running it hands there.
    fn relays_parameters(&self) -> bool {
        self.owner.is_some() && self.decl.name == INIT_METHOD_NAME
    }
}

/// Every body that may end the process, the function-typed parameters
/// through which each other body may, and the methods of its type
/// parameters through which it may.
#[derive(Debug, Default)]
pub(crate) struct EndingCalls {
    ends: HashMap<FunctionId, Ending>,
    through: HashMap<FunctionId, BTreeSet<usize>>,
    open: HashMap<FunctionId, BTreeSet<OpenCall>>,
    params: HashMap<FunctionId, Vec<String>>,
    /// What each parameter's default value may end the process through, by
    /// its body and position: run by a call handing no argument there.
    defaults: HashMap<FunctionId, BTreeMap<usize, DefaultEnding>>,
    /// The call by which each field's declared initializer may end the
    /// process, by the initializer's id: run by a construction leaving the
    /// field to it.
    initializers: HashMap<usize, Ending>,
    /// The lambdas stored into a field whose judgement is under way, by
    /// their body's statement id ([`Self::stored_lambda_ending`]).
    judging: RefCell<HashSet<usize>>,
}

/// What running a parameter's default value may end the process through:
/// a call it makes, and the body's parameters it calls through, by
/// position, which end it where the arguments handed there do.
#[derive(Debug, Default)]
struct DefaultEnding {
    ending: Option<Ending>,
    through: BTreeSet<usize>,
}

/// A call a body makes of a method, by its name, on a value of one of its
/// type parameters, by the parameter's name: it may end the process at the
/// copies, and the calls, binding the parameter to a type whose method may.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct OpenCall {
    pub(crate) parameter: String,
    pub(crate) method: String,
}

/// What judging a call reads: the resolver, the runtime declarations, how
/// each `for` statement walks its value, what the program stores into each
/// field of function type, the function value each local read holds, the
/// binding each identifier names, and the type arguments the type checker
/// inferred for each call of a generic body.
#[derive(Clone, Copy)]
pub(crate) struct CallFacts<'a> {
    pub(crate) resolver: CallResolver<'a>,
    pub(crate) runtime: &'a RuntimeEffects,
    pub(crate) plans: &'a IterationPlans,
    pub(crate) stores: &'a FieldStores<'a>,
    pub(crate) held: &'a HeldFunctions,
    pub(crate) reads: &'a HashMap<usize, ReadBinding>,
    pub(crate) mappings: &'a HashMap<usize, Vec<(String, Type)>>,
    /// The payload reads of the body writing each lambda
    /// ([`writer_payloads`]).
    pub(crate) writers: &'a WriterPayloads<'a>,
}

impl CallFacts<'_> {
    /// Whether the identifier `read`, spelled `name` in the body `judged`,
    /// names a binding of that body or one around it rather than a
    /// declaration at module scope: as name resolution found it, or, for a
    /// read it did not resolve, as the body spells its bindings.
    pub(crate) fn is_bound(&self, judged: &Judged<'_>, read: (&str, &Expression)) -> bool {
        names_body_binding(self.reads, read, |name| judged.binds(name))
    }
}

/// What a call site is, by the way the program writes it.
#[derive(Clone, Copy)]
pub(crate) enum CallSite<'e> {
    /// A written call.
    Call(&'e Expression, &'e Expression, &'e [Expression]),
    /// An operator, which runs the method its receiver's type answers it with.
    Operator(&'e Expression, BinaryOp, &'e Expression),
    /// The calls a `for` loop makes in its header: `iterator()`,
    /// `successor()`, or a positional walk's `length()` and `element_at()`.
    Loop(&'e Statement, &'e Expression),
    /// An assignment of the value to the place, which calls nothing but may
    /// store a function value into a field.
    Store(&'e Expression, &'e Expression),
    /// A match of the subject against the arms, which calls nothing but may
    /// bind the payload of a field holding a function value, or name it as
    /// a place a write through the binding stores into.
    Match(&'e Expression, &'e [MatchBranch]),
    /// A lambda literal, whose body runs where it is called.
    Lambda(&'e LambdaData),
}

/// The body being judged: the names it binds, and its own parameters,
/// through which a call may end it where its caller's argument does.
pub(crate) struct Judged<'b> {
    pub(crate) bound: HashSet<&'b str>,
    pub(crate) params: Vec<&'b str>,
    /// The `let`s binding one name to a value whose body can be seen: a call
    /// through one runs that body, where the escape walk recorded nothing
    /// for the read ([`HeldFunctions`]).
    known: KnownLets<'b>,
    /// For a lambda's body, the names of the body around it it calls, which
    /// it reaches as function values rather than as functions.
    captured: HashSet<String>,
    /// The parameters a call through which was found, by position.
    pub(crate) through: BTreeSet<usize>,
    /// What the body is written as.
    written: Written<'b>,
    /// The body as a lambda written in it sees it, once one asks.
    around: OnceCell<Rc<Enclosing<'b>>>,
    /// The matched place each read of a match binding of a payload names,
    /// its own and the body's writing it, once one asks
    /// ([`Self::matched_field`]).
    payloads: OnceCell<Rc<Payloads<'b>>>,
    /// For a lambda's body, the payload reads of the body writing it: a
    /// read of a match binding the lambda captures names the binding of
    /// the arm it is written in.
    inherited: Option<Rc<Payloads<'b>>>,
    /// For a lambda's body judged where the bodies around it are running,
    /// those bodies, innermost first.
    enclosing: Option<Rc<Enclosing<'b>>>,
    /// The calls found through a parameter of a body around this one, each
    /// by that body's statement id and the parameter's position.
    relayed: Vec<(usize, usize)>,
}

/// What a judged body is written as.
#[derive(Clone, Copy)]
enum Written<'b> {
    /// A body's statement.
    Body(&'b Statement),
    /// A value run outside any body: a field's declared initializer.
    Value(&'b Expression),
}

impl<'b> Written<'b> {
    /// The id a call through a parameter of the body names it by.
    fn id(self) -> usize {
        match self {
            Written::Body(statement) => statement.id,
            Written::Value(value) => value.id,
        }
    }

    /// Reports every call site the body makes to `visit`.
    fn each_call_site(self, visit: &mut dyn FnMut(CallSite<'b>)) {
        match self {
            Written::Body(statement) => each_call_site(statement, visit),
            Written::Value(value) => each_expression_call(value, visit),
        }
    }
}

/// The matched place each read of a match binding of a payload names, by
/// the read's id ([`Judged::matched_field`]).
pub(crate) type Payloads<'b> = HashMap<usize, &'b Expression>;

/// The payload reads of the body writing each lambda, by the lambda body's
/// statement id ([`writer_payloads`]).
pub(crate) type WriterPayloads<'b> = HashMap<usize, Rc<Payloads<'b>>>;

/// The payload reads a match `written` makes names, the reads in the
/// lambdas its arms write included, beside `inherited`, those of the body
/// writing it when it is a lambda's ([`Judged::payloads`]).
fn payloads_of<'b>(written: Written<'b>, inherited: Option<&Payloads<'b>>) -> Payloads<'b> {
    let mut payloads = inherited.cloned().unwrap_or_default();
    written.each_call_site(&mut |site| {
        if let CallSite::Match(subject, branches) = site {
            let bound = branches.iter().flat_map(payload_binding_reads);
            payloads.extend(bound.map(|read| (read.id, subject)));
        }
    });
    payloads
}

/// The payload reads of the body writing each lambda among `bodies` and the
/// field initializers, by the lambda body's statement id: a lambda stored
/// into a field is judged where the field is called, away from its writer,
/// and reads a match binding it captures as the arm it is written in binds
/// it ([`EndingCalls::stored_lambda_ending`]).
pub(crate) fn writer_payloads<'a>(
    bodies: &[Body<'a>],
    resolver: CallResolver<'a>,
) -> WriterPayloads<'a> {
    let mut writers = HashMap::new();
    for initializer in resolver.field_initializers() {
        record_writer_payloads(Written::Value(initializer), None, &mut writers);
    }
    for statements in bodies.iter().filter_map(|body| body.decl.body.as_deref()) {
        record_writer_payloads(Written::Body(statements), None, &mut writers);
    }
    writers
}

/// Records `written`'s payload reads, beside `inherited`, for each lambda it
/// writes, and those of each lambda for the lambdas it writes in turn.
fn record_writer_payloads<'a>(
    written: Written<'a>,
    inherited: Option<&Payloads<'a>>,
    writers: &mut WriterPayloads<'a>,
) {
    let mut lambdas = Vec::new();
    written.each_call_site(&mut |site| {
        if let CallSite::Lambda(lambda) = site {
            lambdas.push(lambda);
        }
    });
    if lambdas.is_empty() {
        return;
    }
    let payloads = Rc::new(payloads_of(written, inherited));
    for lambda in lambdas {
        writers.insert(lambda.body.id, Rc::clone(&payloads));
        record_writer_payloads(Written::Body(&lambda.body), Some(&payloads), writers);
    }
}

/// A body around a lambda being judged, running while the lambda runs: a
/// call through one of its parameters the lambda reads makes this body end
/// the process where its caller's argument does.
struct Enclosing<'b> {
    /// The body's statement id, which a call through its parameter names.
    body: usize,
    /// The lambdas the body writes itself, each by its body's statement id.
    writes: HashSet<usize>,
    params: Vec<String>,
    /// The body's payload reads, which a lambda it writes reads too.
    payloads: Rc<Payloads<'b>>,
    /// The body around this one, when it is a lambda's.
    outer: Option<Rc<Enclosing<'b>>>,
}

impl<'b> Judged<'b> {
    /// The body of `params` and `statement`, binding every name it declares.
    pub(crate) fn of(params: &'b [Parameter], statement: &'b Statement) -> Self {
        let mut bindings = Bindings::default();
        for param in params {
            bindings.add(&param.name, None);
        }
        bound_names(statement, &mut bindings);
        Judged::written(Written::Body(statement), params, bindings)
    }

    /// The field initializer `value`, run at a construction, binding each
    /// name a statement nested in it declares, as a block-valued `if`
    /// branch's do ([`expression_bound_names`]).
    fn of_initializer(value: &'b Expression) -> Self {
        let mut bindings = Bindings::default();
        expression_bound_names(value, &mut bindings);
        Judged::written(Written::Value(value), &[], bindings)
    }

    fn written(written: Written<'b>, params: &'b [Parameter], bindings: Bindings<'b>) -> Self {
        Judged {
            bound: bindings.count.keys().copied().collect(),
            params: params.iter().map(|p| p.name.as_str()).collect(),
            known: bindings.known(),
            captured: HashSet::new(),
            through: BTreeSet::new(),
            written,
            around: OnceCell::new(),
            payloads: OnceCell::new(),
            inherited: None,
            enclosing: None,
            relayed: Vec::new(),
        }
    }

    /// The body of `lambda`, written in a body whose bindings `enclosing`
    /// says which reads name ([`Self::inside`]).
    pub(crate) fn of_lambda(
        lambda: &'b LambdaData,
        enclosing: &dyn Fn((&str, &Expression)) -> bool,
    ) -> Self {
        Judged::inside(lambda, None, enclosing)
    }

    /// The body of `lambda`, run while the bodies `enclosing` names run, the
    /// innermost of which writes it. It captures each read `bound` says
    /// names a binding of the body writing it ([`captured_bindings`]).
    fn inside(
        lambda: &'b LambdaData,
        enclosing: Option<Rc<Enclosing<'b>>>,
        bound: &dyn Fn((&str, &Expression)) -> bool,
    ) -> Self {
        let mut judged = Judged::of(&lambda.params, &lambda.body);
        judged.captured = captured_bindings(lambda, bound);
        judged.inherited = enclosing.as_ref().map(|writer| Rc::clone(&writer.payloads));
        judged.enclosing = enclosing;
        judged
    }

    /// Takes the payload reads of the body writing this lambda's
    /// ([`Self::payloads`]), before any is asked for.
    pub(crate) fn inherit_payloads(&mut self, payloads: Rc<Payloads<'b>>) {
        self.inherited = Some(payloads);
    }

    /// This body, as a lambda written in it and run while it runs sees it.
    fn around(&self) -> Rc<Enclosing<'b>> {
        let around = self.around.get_or_init(|| {
            let mut writes = HashSet::new();
            self.written.each_call_site(&mut |site| {
                if let CallSite::Lambda(lambda) = site {
                    writes.insert(lambda.body.id);
                }
            });
            Rc::new(Enclosing {
                body: self.written.id(),
                writes,
                params: self.params.iter().map(|param| param.to_string()).collect(),
                payloads: self.payloads(),
                outer: self.enclosing.clone(),
            })
        });
        Rc::clone(around)
    }

    /// The body writing `lambda` among this one and the bodies around it,
    /// running while it runs: none when the lambda is written elsewhere.
    fn writer_of(&self, lambda: &LambdaData) -> Option<Rc<Enclosing<'b>>> {
        let mut around = Some(self.around());
        while let Some(body) = around {
            if body.writes.contains(&lambda.body.id) {
                return Some(body);
            }
            around = body.outer.clone();
        }
        None
    }

    /// Records the call through the identifier `read`, spelled `name`, when
    /// it names a parameter of one of [`Self::enclosing`]: a parameter, as
    /// name resolution found the read, that this body does not declare. The
    /// innermost body declaring one so spelled is the one the read names.
    fn relay(
        &mut self,
        (name, read): (&str, &Expression),
        reads: &HashMap<usize, ReadBinding>,
    ) -> bool {
        if !names_argument(reads, read.id) || self.params.contains(&name) {
            return false;
        }
        let mut around = self.enclosing.as_deref();
        while let Some(body) = around {
            if let Some(position) = body.params.iter().position(|param| param == name) {
                self.relayed.push((body.body, position));
                return true;
            }
            around = body.outer.as_deref();
        }
        false
    }

    /// Takes the calls through a parameter of a body around it that a
    /// lambda judged while this body runs found: one of this body's own is a
    /// call through it.
    fn collect(&mut self, relayed: Vec<(usize, usize)>) {
        for (body, position) in relayed {
            if body == self.written.id() {
                self.through.insert(position);
            } else {
                self.relayed.push((body, position));
            }
        }
    }

    /// Whether the body binds `name`, itself or, for a lambda, around it.
    pub(crate) fn binds(&self, name: &str) -> bool {
        self.bound.contains(name) || self.captured.contains(name)
    }

    /// The position of the parameter the identifier `read`, spelled `name`,
    /// names: none when it names a local shadowing the parameter, or an
    /// `out` parameter, which holds what the body writes into it rather
    /// than its caller's argument, as name resolution found the read.
    fn param_position(
        &self,
        (name, read): (&str, &Expression),
        reads: &HashMap<usize, ReadBinding>,
    ) -> Option<usize> {
        let position = self.params.iter().position(|param| *param == name)?;
        names_argument(reads, read.id).then_some(position)
    }

    /// The value the `let` the identifier `read`, spelled `name`, names
    /// binds, when it is one of [`Self::known`] ([`KnownLets::value`]).
    fn known_value(
        &self,
        (name, read): (&str, &Expression),
        reads: &HashMap<usize, ReadBinding>,
    ) -> Option<&'b Expression> {
        let (_, value) = self.known.value((name, read), reads)?;
        Some(value)
    }

    /// The place whose payload the identifier `read` reads, when it names
    /// the binding an arm of a match on that place binds the payload of a
    /// variant to, as `Some(f)` does, a copy no write reaches: in this body,
    /// or, for a lambda's, in the body writing it, whose arm the lambda
    /// captures the binding from. A read under a binding the arm declares
    /// again, spelled alike, or one name resolution found naming a `let`, a
    /// parameter or a module-level declaration ([`names_local`]), names
    /// none.
    fn matched_field(
        &self,
        read: &Expression,
        reads: &HashMap<usize, ReadBinding>,
    ) -> Option<&'b Expression> {
        let place = self.payloads().get(&read.id).copied()?;
        names_local(reads, read.id).then_some(place)
    }

    /// The matched place each read of a match binding of a payload names,
    /// by the read's id: in a match this body makes, the reads in the
    /// lambdas its arms write included, and those the body writing it
    /// found ([`Self::inherit_payloads`]).
    pub(crate) fn payloads(&self) -> Rc<Payloads<'b>> {
        let payloads = (self.payloads)
            .get_or_init(|| Rc::new(payloads_of(self.written, self.inherited.as_deref())));
        Rc::clone(payloads)
    }

    /// The value the tuple element `place`, written `tuple.n`, holds where
    /// the body can see it: the one written at that position of a tuple
    /// written in place, of the tuple a [`Self::known`] `let` binds, or of a
    /// tuple nested in either. A tuple a `let` binds never changes, since
    /// nothing assigns through a `let` and a tuple has no method that
    /// writes. Each `let` is followed once, so a cycle of them ends.
    fn element_value<'e>(
        &self,
        place: &'e Expression,
        reads: &HashMap<usize, ReadBinding>,
    ) -> Option<&'e Expression>
    where
        'b: 'e,
    {
        let ExpressionKind::Member(tuple, member) = &place.node else {
            return None;
        };
        let mut positions = vec![tuple_position(member)?];
        let mut value: &'e Expression = tuple;
        let mut hops = 0..=self.known.len();
        while let Some(&position) = positions.last() {
            value = if let ExpressionKind::Tuple(elements) = &value.node {
                positions.pop();
                elements.get(position)?
            } else if let ExpressionKind::Member(tuple, member) = &value.node {
                positions.push(tuple_position(member)?);
                tuple
            } else if let ExpressionKind::Identifier(name, _) = &value.node {
                hops.next()?;
                self.known_value((name, value), reads)?
            } else {
                return None;
            };
        }
        Some(value)
    }
}

impl EndingCalls {
    /// What every one of `bodies` may end the process through, to a fixpoint.
    pub(crate) fn infer(bodies: &[Body<'_>], facts: CallFacts<'_>) -> Self {
        let mut calls = EndingCalls::default();
        for body in bodies {
            let names = body.decl.explicit_params().iter().map(|p| p.name.clone());
            calls.params.insert(body.id.clone(), names.collect());
        }
        let mut changed = true;
        while changed {
            changed = calls.judge_initializers(facts);
            for body in bodies.iter().filter(|body| !body.decl.properties.is_gpu) {
                changed |= calls.judge_body(body, facts);
            }
        }
        calls
    }

    /// Judges `body` again; whether what it may end the process through grew.
    fn judge_body(&mut self, body: &Body<'_>, facts: CallFacts<'_>) -> bool {
        let Some(statements) = body.decl.body.as_deref() else {
            return false;
        };
        let mut judged = Judged::of(body.decl.explicit_params(), statements);
        let mut first = None;
        let mut open = Vec::new();
        each_call_site(statements, &mut |site| {
            let ending = self.ending_of(site, facts, &mut judged);
            if first.is_none() {
                first = ending;
            }
            open.extend(self.open_calls_of(site, facts, &judged));
        });
        let mut grew = self.judge_defaults(body, statements, facts);
        if let (Some(ending), false) = (first, self.ends.contains_key(&body.id)) {
            self.ends.insert(body.id.clone(), ending);
            grew = true;
        }
        let through = self.through.entry(body.id.clone()).or_default();
        let before = through.len();
        through.extend(judged.through);
        grew |= through.len() > before;
        let calls = self.open.entry(body.id.clone()).or_default();
        let before = calls.len();
        calls.extend(open);
        grew || calls.len() > before
    }

    /// Judges the default values of `body`'s parameters again, each read
    /// where the body's own names are; whether what one may end the process
    /// through grew.
    fn judge_defaults(
        &mut self,
        body: &Body<'_>,
        statements: &Statement,
        facts: CallFacts<'_>,
    ) -> bool {
        let params = body.decl.explicit_params();
        let mut grew = false;
        for (position, param) in params.iter().enumerate() {
            let Some(value) = param.default_value.as_deref() else {
                continue;
            };
            let mut judged = Judged::of(params, statements);
            let ending = self.value_run_ending(value, facts, &mut judged);
            let defaults = self.defaults.entry(body.id.clone()).or_default();
            let found = defaults.entry(position).or_default();
            if let (Some(ending), None) = (ending, &found.ending) {
                let step = format!(
                    "{}, whose default for '{}' calls {}",
                    body.id, param.name, ending.step
                );
                found.ending = Some(Ending::named(step, ending.span, ending.next));
                grew = true;
            }
            let before = found.through.len();
            found.through.extend(judged.through);
            grew |= found.through.len() > before;
        }
        grew
    }

    /// Judges every field's declared initializer not yet found to end the
    /// process again; whether one more may.
    fn judge_initializers(&mut self, facts: CallFacts<'_>) -> bool {
        let mut grew = false;
        for value in facts.resolver.field_initializers() {
            if self.initializers.contains_key(&value.id) {
                continue;
            }
            let mut judged = Judged::of_initializer(value);
            if let Some(ending) = self.value_run_ending(value, facts, &mut judged) {
                self.initializers.insert(value.id, ending);
                grew = true;
            }
        }
        grew
    }

    /// The first call by which running `value`, written in the body
    /// `judged`, may end the process.
    fn value_run_ending(
        &self,
        value: &Expression,
        facts: CallFacts<'_>,
        judged: &mut Judged<'_>,
    ) -> Option<Ending> {
        let mut first = None;
        each_expression_call(value, &mut |site| {
            let ending = self.ending_of(site, facts, judged);
            first = first.take().or(ending);
        });
        first
    }

    /// The calls of a method of one of the type parameters of the body
    /// `judged` that `site`, made in it, makes ([`OpenCall`]): a method
    /// called on a value of one, and each such call of a body it calls,
    /// whose parameter the call binds to one of this body's.
    pub(crate) fn open_calls_of(
        &self,
        site: CallSite<'_>,
        facts: CallFacts<'_>,
        judged: &Judged<'_>,
    ) -> Vec<OpenCall> {
        let CallSite::Call(call, callee, _) = site else {
            return Vec::new();
        };
        let read = written_callee(callee);
        match (facts.resolver).call(callee, |name| facts.is_bound(judged, (name, read))) {
            CallTarget::ParameterMethod(parameter, method) => vec![OpenCall {
                parameter: parameter.to_string(),
                method: method.to_string(),
            }],
            target => {
                let bodies = facts.resolver.target_bodies(target, callee);
                (self.bound_open_calls(&bodies, (call, callee), facts))
                    .filter_map(|(_, bound, call)| {
                        let TypeKind::Generic(parameter, _) = &bound.kind else {
                            return None;
                        };
                        let parameter = parameter.clone();
                        Some(OpenCall { parameter, ..call })
                    })
                    .collect()
            }
        }
    }

    /// Each call of a method of a type parameter one of `bodies` makes, with
    /// the body making it and the type the call `call` of `callee` binds
    /// that parameter to; a parameter the call binds to no type is left
    /// out, as a hand-off to a method of it is lent there.
    fn bound_open_calls<'s>(
        &'s self,
        bodies: &'s [FunctionId],
        (call, callee): (&Expression, &Expression),
        facts: CallFacts<'_>,
    ) -> impl Iterator<Item = (&'s FunctionId, Type, OpenCall)> + 's {
        let mut open = (bodies.iter())
            .filter_map(|body| Some((body, self.open.get(body)?)))
            .peekable();
        let resolver = facts.resolver;
        let bindings = match open.peek() {
            Some(_) => call_bindings(
                call.id,
                callee,
                (resolver.types, resolver.type_defs),
                facts.mappings,
            ),
            None => HashMap::new(),
        };
        open.flat_map(|(body, calls)| calls.iter().map(move |open_call| (body, open_call)))
            .filter_map(move |(body, open_call)| {
                let bound = bindings.get(&open_call.parameter)?.clone();
                Some((body, bound, open_call.clone()))
            })
    }

    /// The call by which a call of `method` on a value of the type `bound`,
    /// at `span`, may end the process: as each body the method may run on
    /// it does ([`CallResolver::method_on`]). `None` for a type no method is
    /// read on.
    pub(crate) fn method_ending(
        &self,
        (bound, method): (&Type, &str),
        span: Span,
        facts: CallFacts<'_>,
        judged: &mut Judged<'_>,
    ) -> Option<Ending> {
        let TypeKind::Custom(type_name, _) = &bound.kind else {
            return None;
        };
        let bodies = facts.resolver.method_on(type_name, method).bodies;
        self.bodies_ending(&bodies, span, (&[], facts, judged))
    }

    /// The calls of a method of one of its type parameters the body
    /// `function` makes, directly or through a body it binds the parameter
    /// for ([`OpenCall`]).
    pub(crate) fn open_calls(&self, function: &FunctionId) -> impl Iterator<Item = &OpenCall> {
        self.open.get(function).into_iter().flatten()
    }

    /// The call by which the body `function` may end the process.
    pub(crate) fn ending(&self, function: &FunctionId) -> Option<&Ending> {
        self.ends.get(function)
    }

    /// Each step from `ending` to the end of the process, in call order.
    pub(crate) fn path(&self, ending: &Ending) -> Vec<String> {
        let mut steps = vec![ending.step.clone()];
        let mut seen = HashSet::new();
        let mut next = ending.next.clone();
        while let Some(function) = next.filter(|function| seen.insert(function.clone())) {
            let Some(step) = self.ends.get(&function) else {
                break;
            };
            steps.push(step.step.clone());
            next = step.next.clone();
        }
        steps
    }

    /// The call by which `site`, made in the body `judged`, may end the
    /// process; a call through one of that body's parameters is recorded in
    /// it instead.
    pub(crate) fn ending_of(
        &self,
        site: CallSite<'_>,
        facts: CallFacts<'_>,
        judged: &mut Judged<'_>,
    ) -> Option<Ending> {
        match site {
            CallSite::Call(call, callee, args) => {
                self.call_ending((call, callee, args), facts, judged)
            }
            CallSite::Operator(left, op, right) => {
                let operator = facts.resolver.operator((left, &op, right))?;
                let span = left.span;
                self.bodies_ending(&operator.method.bodies, span, (&[], facts, judged))
            }
            CallSite::Loop(statement, iter) => {
                let plan = facts.plans.get(&statement.id);
                let bodies = facts.resolver.loop_bodies(plan, iter);
                self.bodies_ending(&bodies, iter.span, (&[], facts, judged))
            }
            CallSite::Store(..) | CallSite::Match(..) | CallSite::Lambda(_) => None,
        }
    }

    fn call_ending(
        &self,
        (call, callee, args): (&Expression, &Expression, &[Expression]),
        facts: CallFacts<'_>,
        judged: &mut Judged<'_>,
    ) -> Option<Ending> {
        let span = call.span;
        let read = written_callee(callee);
        let target = (facts.resolver).call(callee, |name| facts.is_bound(judged, (name, read)));
        match target {
            CallTarget::Function(function) => {
                let bodies = facts.resolver.function_bodies(function, callee);
                (self.bodies_ending(&bodies, span, (args, facts, judged)))
                    .or_else(|| self.initializer_ending((callee, args), span, facts))
                    .or_else(|| self.open_ending(&bodies, (call, callee), facts, judged))
            }
            CallTarget::Method(method) => {
                (self.bodies_ending(&method.bodies, span, (args, facts, judged)))
                    .or_else(|| self.open_ending(&method.bodies, (call, callee), facts, judged))
            }
            // Each copy of the body, and each call of it, answers for the
            // type it binds the parameter to (`open_calls_of`).
            CallTarget::ParameterMethod(..) => None,
            CallTarget::Bound(name) => {
                self.bound_ending((name, written_callee(callee)), span, facts, judged)
            }
            CallTarget::Field(name) => {
                let read = facts
                    .resolver
                    .field_read(facts.stores, written_callee(callee));
                self.field_ending((name, read.and_then(|(_, stored)| stored)), span, facts)
            }
            CallTarget::Opaque => self.value_ending_at(written_callee(callee), span, facts, judged),
            CallTarget::Unnamed => None,
        }
    }

    /// The call by which a field initializer the construction `callee`,
    /// handed `args`, runs may end the process
    /// ([`CallResolver::constructed_initializers`]).
    fn initializer_ending(
        &self,
        (callee, args): (&Expression, &[Expression]),
        span: Span,
        facts: CallFacts<'_>,
    ) -> Option<Ending> {
        let fields = facts.resolver.constructed_initializers(callee, args);
        let class = callee_name(callee).unwrap_or_default();
        fields.into_iter().find_map(|(field, value)| {
            let ending = self.initializers.get(&value.id)?;
            let step = format!(
                "{class}, whose initializer of '{field}' calls {}",
                ending.step
            );
            Some(Ending::named(step, span, ending.next.clone()))
        })
    }

    /// The call by which the call `call` of `callee`, running one of
    /// `bodies`, may end the process through a method of a type parameter
    /// one of them calls, at the type the call binds the parameter to.
    fn open_ending(
        &self,
        bodies: &[FunctionId],
        (call, callee): (&Expression, &Expression),
        facts: CallFacts<'_>,
        judged: &mut Judged<'_>,
    ) -> Option<Ending> {
        (self.bound_open_calls(bodies, (call, callee), facts)).find_map(|(body, ty, open_call)| {
            let called = (&ty, open_call.method.as_str());
            let ending = self.method_ending(called, call.span, facts, judged)?;
            let step = format!("{body}, which calls {}", ending.step);
            Some(Ending::named(step, call.span, ending.next))
        })
    }

    /// The call by which running one of `bodies`, handed `args`, may end the
    /// process.
    fn bodies_ending(
        &self,
        bodies: &[FunctionId],
        span: Span,
        (args, facts, judged): (&[Expression], CallFacts<'_>, &mut Judged<'_>),
    ) -> Option<Ending> {
        let mut found = None;
        for body in bodies {
            let ending = self.body_ending(body, span, (args, facts, judged));
            found = found.or(ending);
        }
        found
    }

    fn body_ending(
        &self,
        body: &FunctionId,
        span: Span,
        (args, facts, judged): (&[Expression], CallFacts<'_>, &mut Judged<'_>),
    ) -> Option<Ending> {
        let step = body.to_string();
        if let FunctionId::Free(name) = body {
            if let Some(effect) = facts.runtime.get(name) {
                if effect.diverges == Some(Divergence::Exit) {
                    return Some(Ending::named(step, span, None));
                }
                let closures = (0..effect.params.len())
                    .filter(|&position| effect.closure_contract(position).is_some());
                return self.handed_ending(closures, (body, span, args), facts, judged);
            }
        }
        if self.ends.contains_key(body) {
            return Some(Ending::named(step, span, Some(body.clone())));
        }
        if let Some(ending) = self.default_ending(body, span, (args, facts, judged)) {
            return Some(ending);
        }
        let through = self.through.get(body).into_iter().flatten().copied();
        let through: Vec<usize> = through.collect();
        self.handed_ending(through.into_iter(), (body, span, args), facts, judged)
    }

    /// The call by which the default value of a parameter of `body` a call
    /// handing `args` hands nothing may end the process: a call it makes, or
    /// one through a parameter of `body` it reads, handed a function that
    /// may.
    fn default_ending(
        &self,
        body: &FunctionId,
        span: Span,
        (args, facts, judged): (&[Expression], CallFacts<'_>, &mut Judged<'_>),
    ) -> Option<Ending> {
        let defaults = self.defaults.get(body)?.iter();
        let run =
            defaults.filter(|&(&position, _)| self.argument_at(body, position, args).is_none());
        let mut found = None;
        for (_, default) in run {
            let ending = (default.ending.as_ref())
                .map(|ending| Ending::named(ending.step.clone(), span, ending.next.clone()));
            let through = default.through.iter().copied();
            let handed = self.handed_ending(through, (body, span, args), facts, judged);
            found = found.or(ending).or(handed);
        }
        found
    }

    /// The call by which a function handed to `body` at one of `positions`
    /// may end the process.
    fn handed_ending(
        &self,
        positions: impl Iterator<Item = usize>,
        (body, span, args): (&FunctionId, Span, &[Expression]),
        facts: CallFacts<'_>,
        judged: &mut Judged<'_>,
    ) -> Option<Ending> {
        let mut found = None;
        for position in positions {
            let Some(arg) = self.argument_at(body, position, args) else {
                continue;
            };
            if let Some(value) = self.value_ending(arg, facts, judged) {
                let step = format!("{body}, handed {}", value.step);
                found = found.or(Some(Ending::named(step, span, value.next)));
            }
        }
        found
    }

    /// The argument of `args` a call of `body` binds to the parameter at
    /// `position`: named, or written at that position.
    fn argument_at<'e>(
        &self,
        body: &FunctionId,
        position: usize,
        args: &'e [Expression],
    ) -> Option<&'e Expression> {
        let named = self.params.get(body).and_then(|names| names.get(position));
        argument_for(args, (position, named.map(String::as_str)))
    }

    /// The call by which the function value `value` may end the process when
    /// it is called.
    fn value_ending(
        &self,
        value: &Expression,
        facts: CallFacts<'_>,
        judged: &mut Judged<'_>,
    ) -> Option<Ending> {
        self.value_ending_at(value, value.span, facts, judged)
    }

    /// The call by which the function value `value` may end the process when
    /// a call at `span` runs it.
    fn value_ending_at(
        &self,
        value: &Expression,
        span: Span,
        facts: CallFacts<'_>,
        judged: &mut Judged<'_>,
    ) -> Option<Ending> {
        if let Some(read) = facts.resolver.field_read(facts.stores, value) {
            return self.field_ending(read, span, facts);
        }
        match (facts.resolver).value(value, |name| facts.is_bound(judged, (name, value))) {
            ValueTarget::Function(function) => self.named_ending(function, span, facts),
            ValueTarget::Lambda(lambda) => self.written_lambda_ending(lambda, facts, judged),
            ValueTarget::Bound(name) => self.bound_ending((name, value), span, facts, judged),
            ValueTarget::Opaque => self.computed_ending(value, span, facts, judged),
        }
    }

    /// The call by which calling the function value `value` computes, at
    /// `span`, may end the process: as the value written at a tuple's
    /// position does, where the body can see it ([`Judged::element_value`]),
    /// or as one of the values its shape shows it may compute does
    /// ([`Self::computed_values_ending`]); else assumed to.
    fn computed_ending(
        &self,
        value: &Expression,
        span: Span,
        facts: CallFacts<'_>,
        judged: &mut Judged<'_>,
    ) -> Option<Ending> {
        if let Some(element) = judged.element_value(value, facts.reads) {
            return self.value_ending_at(element, span, facts, judged);
        }
        (self.computed_values_ending(value, span, facts, judged))
            .unwrap_or_else(|| Some(function_value("", span)))
    }

    /// The call by which calling one of the values the function value
    /// `value` computes may end the process, where its shape shows them
    /// ([`CallResolver::computed_values`]): `None` where it does not,
    /// `Some(None)` when none of them may. Each is judged, as each body a
    /// call may run is.
    fn computed_values_ending(
        &self,
        value: &Expression,
        span: Span,
        facts: CallFacts<'_>,
        judged: &mut Judged<'_>,
    ) -> Option<Option<Ending>> {
        let values =
            (facts.resolver).computed_values(value, |read| facts.is_bound(judged, read))?;
        let mut found = None;
        for value in values {
            let ending = self.value_ending_at(value, span, facts, judged);
            found = found.or(ending);
        }
        Some(found)
    }

    /// The call by which calling the function value the body `judged` binds
    /// to `name`, read at `read`, may end the process: where its caller's
    /// argument does, for a read naming a parameter (not a local spelled
    /// like one, [`Judged::param_position`]) of the body or of one around it
    /// running while it runs ([`Judged::relay`]); as the body the value names does,
    /// for a read the escape walk found holding one ([`Self::held_ending`])
    /// or else a `let` binding one whose body can be seen, itself or as an
    /// element of a tuple ([`Judged::element_value`]); as the local or
    /// parameter it names does, for a `let` binding another; as the field
    /// does, for a `let` binding a field's value, and for a match binding of
    /// the payload of a field read in the arm or in a lambda written there
    /// ([`Judged::matched_field`]); else assumed to. Each `let` is followed
    /// once, so a cycle of them ends.
    fn bound_ending(
        &self,
        (name, read): (&str, &Expression),
        span: Span,
        facts: CallFacts<'_>,
        judged: &mut Judged<'_>,
    ) -> Option<Ending> {
        let mut hop = (name, read);
        for _ in 0..=judged.known.len() {
            if let Some(position) = judged.param_position(hop, facts.reads) {
                judged.through.insert(position);
                return None;
            }
            if judged.relay(hop, facts.reads) {
                return None;
            }
            if let Some(held) = self.held_ending(hop.1, span, facts, judged) {
                return held;
            }
            if let Some(place) = judged.matched_field(hop.1, facts.reads) {
                let read = facts.resolver.field_read(facts.stores, place);
                let Some((field, stored)) = read else {
                    break;
                };
                return self.field_ending((field, stored), span, facts);
            }
            let Some(value) = judged.known_value(hop, facts.reads) else {
                break;
            };
            let value = judged.element_value(value, facts.reads).unwrap_or(value);
            if let Some(read) = facts.resolver.field_read(facts.stores, value) {
                return self.field_ending(read, span, facts);
            }
            match (facts.resolver).value(value, |n| facts.is_bound(judged, (n, value))) {
                ValueTarget::Lambda(lambda) => {
                    return self.written_lambda_ending(lambda, facts, judged)
                }
                ValueTarget::Function(function) => return self.named_ending(function, span, facts),
                ValueTarget::Bound(aliased) => hop = (aliased, value),
                ValueTarget::Opaque => {
                    if let Some(computed) = self.computed_values_ending(value, span, facts, judged)
                    {
                        return computed;
                    }
                    break;
                }
            }
        }
        Some(function_value(name, span))
    }

    /// The call by which calling what the local read `read` holds there may
    /// end the process, when the escape walk found it holds a named
    /// function or a lambda literal ([`HeldFunctions::held_at`]): `None`
    /// when it found neither, `Some(None)` when that body may not end it.
    /// A lambda's body reads what it captures in the body creating it, the
    /// body `judged` or one around it ([`Judged::writer_of`]).
    fn held_ending(
        &self,
        read: &Expression,
        span: Span,
        facts: CallFacts<'_>,
        judged: &mut Judged<'_>,
    ) -> Option<Option<Ending>> {
        match facts.held.held_at(read.id)? {
            FunctionValue::Named(function, _) => {
                Some(self.named_ending(function.clone(), span, facts))
            }
            FunctionValue::Lambda(held) => {
                let writer = judged.writer_of(&held.lambda);
                let captured = |n: &str| held.captured.contains(n);
                let bound =
                    |read: (&str, &Expression)| names_body_binding(facts.reads, read, captured);
                let inner = Judged::inside(&held.lambda, writer, &bound);
                Some(self.nested_lambda_ending(&held.lambda, inner, facts, judged))
            }
            FunctionValue::Opaque | FunctionValue::Lent(_) => None,
        }
    }

    /// The call by which calling the function `function`, named as a value,
    /// may end the process.
    fn named_ending(
        &self,
        function: FunctionId,
        span: Span,
        facts: CallFacts<'_>,
    ) -> Option<Ending> {
        let exits = (facts.runtime.get(function_name(&function)))
            .is_some_and(|effect| effect.diverges == Some(Divergence::Exit));
        let through = (self.through.get(&function)).is_some_and(|set| !set.is_empty());
        (exits || through || self.ends.contains_key(&function))
            .then(|| Ending::named(function.to_string(), span, Some(function)))
    }

    /// The call by which calling the field `name` may end the process: one
    /// of the values `stored` into it, or into a field copied into it, may
    /// ([`FieldStores::reached`]), or one of them has a body no pass can see.
    fn field_ending(
        &self,
        (name, stored): (&str, Option<&StoredValues<'_>>),
        span: Span,
        facts: CallFacts<'_>,
    ) -> Option<Ending> {
        let reached = stored.and_then(|stored| facts.stores.reached(stored, facts.reads));
        let Some(values) = reached else {
            return Some(function_value(name, span));
        };
        let held = values.into_iter().find_map(|value| match value {
            StoredValue::Function(function) => self.named_ending(function.clone(), span, facts),
            StoredValue::Lambda(lambda, captured) => {
                self.stored_lambda_ending(lambda, captured, facts)
            }
        })?;
        let step = format!("{}, held by the field '{name}'", held.step);
        Some(Ending::named(step, span, held.next))
    }

    /// The call by which `lambda`, stored into a field and capturing the
    /// names `captured` of the body writing it, may end the process where
    /// the field is called: a match binding it captures read as the arm it
    /// is written in binds it ([`writer_payloads`]). A lambda reached again
    /// while it is being judged, through a field it calls that holds it,
    /// runs a body whose calls that judgement finds, so it adds none.
    fn stored_lambda_ending(
        &self,
        lambda: &LambdaData,
        captured: &HashSet<String>,
        facts: CallFacts<'_>,
    ) -> Option<Ending> {
        if !self.judging.borrow_mut().insert(lambda.body.id) {
            return None;
        }
        let bound = |read: (&str, &Expression)| {
            names_body_binding(facts.reads, read, |n| captured.contains(n))
        };
        let mut inner = Judged::of_lambda(lambda, &bound);
        if let Some(payloads) = facts.writers.get(&lambda.body.id) {
            inner.inherit_payloads(Rc::clone(payloads));
        }
        let ending = self.lambda_ending(lambda, inner, facts).0;
        self.judging.borrow_mut().remove(&lambda.body.id);
        ending
    }

    /// The call by which `lambda`, written in the body `judged` and run while
    /// it runs, may end the process.
    fn written_lambda_ending(
        &self,
        lambda: &LambdaData,
        facts: CallFacts<'_>,
        judged: &mut Judged<'_>,
    ) -> Option<Ending> {
        let bound = |read: (&str, &Expression)| facts.is_bound(judged, read);
        let inner = Judged::inside(lambda, Some(judged.around()), &bound);
        self.nested_lambda_ending(lambda, inner, facts, judged)
    }

    /// The call by which `lambda`, judged as `inner` and run while the body
    /// `judged` runs, may end the process; `judged` takes the calls it makes
    /// through a parameter of a body around it.
    fn nested_lambda_ending(
        &self,
        lambda: &LambdaData,
        inner: Judged<'_>,
        facts: CallFacts<'_>,
        judged: &mut Judged<'_>,
    ) -> Option<Ending> {
        let (ending, relayed) = self.lambda_ending(lambda, inner, facts);
        judged.collect(relayed);
        ending
    }

    /// The call by which the body of `lambda`, judged as `judged`, may end
    /// the process, a call through one of its own parameters taken as one
    /// that may; and the calls it makes through a parameter of a body around
    /// it ([`Judged::relay`]).
    fn lambda_ending(
        &self,
        lambda: &LambdaData,
        mut judged: Judged<'_>,
        facts: CallFacts<'_>,
    ) -> (Option<Ending>, Vec<(usize, usize)>) {
        let mut found = None;
        each_call_site(&lambda.body, &mut |site| {
            let ending = self.ending_of(site, facts, &mut judged);
            found = found.clone().or(ending);
        });
        let through = judged.through.first().map(|&position| {
            let name = judged.params.get(position).copied().unwrap_or_default();
            function_value(name, lambda.body.span)
        });
        let ending = found.or(through).map(|ending| {
            Ending::named(
                format!("a function that calls {}", ending.step),
                ending.span,
                ending.next,
            )
        });
        (ending, judged.relayed)
    }
}

/// Each read in `branch` of the name its one pattern binds to the payload of
/// a variant (`Some(f)`) as a copy, naming that binding: none for an arm
/// binding its names `var`, whose binding a write may change.
fn payload_binding_reads(branch: &MatchBranch) -> Vec<&Expression> {
    let [Pattern::EnumVariant(_, payload)] = branch.patterns.as_slice() else {
        return Vec::new();
    };
    let ([Pattern::Identifier(name)], false) = (payload.as_slice(), branch.is_mutable) else {
        return Vec::new();
    };
    (collect_branch_binding_reads(branch).into_iter())
        .filter(|(read, _)| *read == name.as_str())
        .map(|(_, read)| read)
        .collect()
}

/// Whether `pattern` binds a name written `var`, a place of the matched
/// value, at any depth.
fn binds_place(pattern: &Pattern) -> bool {
    match pattern {
        Pattern::PlaceBinding(_) => true,
        Pattern::EnumVariant(_, parts) | Pattern::Tuple(parts) => parts.iter().any(binds_place),
        Pattern::Literal(_)
        | Pattern::Identifier(_)
        | Pattern::Regex(_)
        | Pattern::Default
        | Pattern::Member(..) => false,
    }
}

/// The ending of a call through a function value no pass can see into,
/// named `name` when it is one.
fn function_value(name: &str, span: Span) -> Ending {
    let step = if name.is_empty() {
        "a function value".to_string()
    } else {
        format!("the function value '{name}'")
    };
    Ending::named(step, span, None)
}

/// The name a runtime entry point is known by.
fn function_name(function: &FunctionId) -> &str {
    match function {
        FunctionId::Free(name) => name,
        FunctionId::Declared(DeclaredFunction { name, .. }) => name,
        FunctionId::Method { method, .. } => method,
    }
}

/// What the program stores into each field of function type, over every one
/// of `bodies`, the default values of their parameters, every field's
/// declared initializer and the lambdas each creates, each value read in the
/// scope it is written in; `outs` says which arguments a call writes through
/// `out`, and `reads` which binding each identifier names.
pub(crate) fn field_stores<'a>(
    bodies: &[Body<'a>],
    resolver: CallResolver<'a>,
    (outs, reads): (&dyn OutArgumentQuery, &HashMap<usize, ReadBinding>),
) -> FieldStores<'a> {
    let relays = init_relays(bodies, (resolver, reads));
    let mut stores = resolver.declared_field_stores();
    let facts = StoreFacts {
        resolver,
        outs,
        relays: &relays,
        reads,
    };
    for initializer in resolver.field_initializers() {
        let judged = Judged::of_initializer(initializer);
        let scope = StoringBody::relaying_nothing(&judged, reads);
        let sites = |visit: &mut dyn FnMut(CallSite<'a>)| each_expression_call(initializer, visit);
        record_stores(&sites, &scope, facts, &mut stores);
    }
    for body in bodies {
        if let Some(statements) = body.decl.body.as_deref() {
            let judged = Judged::of(body.decl.explicit_params(), statements);
            let scope = StoringBody::of(body, &judged, reads);
            let sites =
                |visit: &mut dyn FnMut(CallSite<'a>)| each_body_site(body, statements, visit);
            record_stores(&sites, &scope, facts, &mut stores);
        }
    }
    stores
}

/// A walk reporting each of some call sites to the visitor it is handed.
type SiteWalk<'s, 'a> = dyn Fn(&mut dyn FnMut(CallSite<'a>)) + 's;

/// What recording the stores into fields of function type reads: which
/// arguments a call writes through `out`, what each `init` relays of its
/// parameters, and which binding each identifier names.
#[derive(Clone, Copy)]
struct StoreFacts<'f, 'a> {
    resolver: CallResolver<'a>,
    outs: &'f dyn OutArgumentQuery,
    relays: &'f InitRelays<'a>,
    reads: &'f HashMap<usize, ReadBinding>,
}

/// Records the stores each of `sites`, written in `scope`, makes, and those
/// of the lambdas they create.
fn record_stores<'a>(
    sites: &SiteWalk<'_, 'a>,
    scope: &dyn StoringScope<'a>,
    facts: StoreFacts<'_, 'a>,
    stores: &mut FieldStores<'a>,
) {
    let (resolver, mut lambdas) = (facts.resolver, Vec::new());
    sites(&mut |site| {
        match site {
            CallSite::Call(call, _, args) => {
                resolver.record_out_stores(stores, (call, args), facts.outs)
            }
            CallSite::Lambda(lambda) => lambdas.push(lambda),
            CallSite::Store(..)
            | CallSite::Match(..)
            | CallSite::Operator(..)
            | CallSite::Loop(..) => {}
        }
        for store in site_stores(site, scope, resolver, facts.relays) {
            resolver.record(stores, store, scope);
        }
    });
    for lambda in lambdas {
        let inner = Judged::of_lambda(lambda, &|read| scope.binds(read));
        let sites = |visit: &mut dyn FnMut(CallSite<'a>)| each_call_site(&lambda.body, visit);
        let scope = StoringBody::relaying_nothing(&inner, facts.reads);
        record_stores(&sites, &scope, facts, stores);
    }
}

/// [`each_call_site`] for `body`'s `statements`, and for the default value
/// of each of its parameters, which a call handing no argument there runs.
fn each_body_site<'a>(
    body: &Body<'a>,
    statements: &'a Statement,
    visit: &mut dyn FnMut(CallSite<'a>),
) {
    each_call_site(statements, visit);
    let params = body.decl.explicit_params().iter();
    let defaults = params.filter_map(|param| param.default_value.as_deref());
    defaults.for_each(|value| each_expression_call(value, visit));
}

/// What each constructor's `init` among `bodies` stores of its own
/// parameters ([`InitRelays`]), to a fixpoint: an `init` handing one of its
/// parameters to a call running another `init` relays it into each field
/// that one relays the argument to.
fn init_relays<'a>(
    bodies: &[Body<'a>],
    (resolver, reads): (CallResolver<'a>, &HashMap<usize, ReadBinding>),
) -> InitRelays<'a> {
    let inits: Vec<_> = (bodies.iter())
        .filter(|body| body.relays_parameters())
        .filter_map(|body| {
            let statements = body.decl.body.as_deref()?;
            Some((
                body,
                statements,
                Judged::of(body.decl.explicit_params(), statements),
            ))
        })
        .collect();
    let mut relays = InitRelays::default();
    let mut grew = true;
    while grew {
        grew = false;
        for (body, statements, judged) in &inits {
            let scope = StoringBody::of(body, judged, reads);
            let mut found = Vec::new();
            each_body_site(body, statements, &mut |site| {
                for (slot, value) in site_stores(site, &scope, resolver, &relays) {
                    let parameter = value.and_then(|value| resolver.relayed_store(value, &scope));
                    found.extend(parameter.map(|parameter| (parameter, slot)));
                }
            });
            for (parameter, slot) in found {
                grew |= relays.add(&body.id, parameter, slot);
            }
        }
    }
    relays
}

/// Each store into a field of function type `site`, written in `scope`,
/// makes, by the slot and the value stored ([`CallResolver::call_stores`]):
/// a call runs the body its callee names as `scope` reads it, never a
/// binding elsewhere spelled alike.
fn site_stores<'a>(
    site: CallSite<'a>,
    scope: &dyn StoringScope<'a>,
    resolver: CallResolver<'a>,
    relays: &InitRelays<'_>,
) -> Vec<(FieldSlot, Option<&'a Expression>)> {
    match site {
        CallSite::Call(_, callee, args) => {
            let read = written_callee(callee);
            resolver.call_stores((callee, args), &|name| scope.binds((name, read)), relays)
        }
        CallSite::Store(place, value) => {
            let slot = resolver.place_slot(place);
            slot.map(|slot| (slot, Some(value))).into_iter().collect()
        }
        // A payload bound as a place, `Some(var f)`, is the field's own: a
        // write through it stores a value no pass follows.
        CallSite::Match(subject, branches) => {
            let binds_place =
                (branches.iter().flat_map(|branch| &branch.patterns)).any(binds_place);
            let slot = resolver.place_slot(subject).filter(|_| binds_place);
            slot.map(|slot| (slot, None)).into_iter().collect()
        }
        CallSite::Operator(..) | CallSite::Loop(..) | CallSite::Lambda(_) => Vec::new(),
    }
}

/// A body as the stores it writes read their values ([`StoringScope`]):
/// a constructor's `init` relays its own parameters ([`InitRelays`]), and
/// a read names the binding name resolution found it naming (`reads`).
struct StoringBody<'j, 'b> {
    judged: &'j Judged<'b>,
    relays_parameters: bool,
    reads: &'j HashMap<usize, ReadBinding>,
}

impl<'j, 'b> StoringBody<'j, 'b> {
    fn of(body: &Body<'_>, judged: &'j Judged<'b>, reads: &'j HashMap<usize, ReadBinding>) -> Self {
        let relays_parameters = body.relays_parameters();
        StoringBody {
            judged,
            relays_parameters,
            reads,
        }
    }

    /// A body relaying none of its parameters: a lambda's, or a field
    /// initializer's, which has none.
    fn relaying_nothing(judged: &'j Judged<'b>, reads: &'j HashMap<usize, ReadBinding>) -> Self {
        StoringBody {
            judged,
            relays_parameters: false,
            reads,
        }
    }
}

impl<'b> StoringScope<'b> for StoringBody<'_, 'b> {
    fn binds(&self, read: (&str, &Expression)) -> bool {
        names_body_binding(self.reads, read, |name| self.judged.binds(name))
    }

    fn let_value(&self, read: (&str, &Expression)) -> Option<(usize, &'b Expression)> {
        self.judged.known.value(read, self.reads)
    }

    fn relayed_parameter(&self, read: (&str, &Expression)) -> Option<(usize, &'b str)> {
        let judged = self.relays_parameters.then_some(self.judged)?;
        let position = judged.param_position(read, self.reads)?;
        Some((position, judged.params[position]))
    }
}

/// Every body among `statements` (the program's, or one module's), each
/// under the identity a call names it by.
pub(crate) fn collect_bodies<'a>(
    statements: impl IntoIterator<Item = &'a Statement>,
    facts: &ProgramFacts<'_>,
    bodies: &mut Vec<Body<'a>>,
) {
    for statement in statements {
        collect_statement_bodies(statement, (statement.id, None), facts, bodies);
    }
}

fn collect_statement_bodies<'a>(
    statement: &'a Statement,
    (declaration, owner): (usize, Option<&str>),
    facts: &ProgramFacts<'_>,
    bodies: &mut Vec<Body<'a>>,
) {
    match &statement.node {
        StatementKind::FunctionDeclaration(decl) => {
            let id = match (owner, facts.modules.get(&statement.id)) {
                (Some(owner), _) => FunctionId::method(owner, &decl.name),
                (None, Some(module)) => FunctionId::Declared(DeclaredFunction {
                    module: module.clone(),
                    name: decl.name.clone(),
                    nested: None,
                }),
                (None, None) => FunctionId::free(&decl.name),
            };
            bodies.push(Body {
                id,
                decl,
                statement,
                declaration,
                owner: owner.map(str::to_string),
            });
        }
        StatementKind::Class(class) => {
            if let Some(owner) = facts.names.declared(&class.name) {
                for member in &class.body {
                    collect_statement_bodies(member, (declaration, Some(owner)), facts, bodies);
                }
            }
        }
        StatementKind::Struct(name, _, _, methods, _, _)
        | StatementKind::Trait(name, _, _, methods, _, _)
        | StatementKind::Enum(name, _, _, methods, _, _) => {
            if let Some(owner) = facts.names.declared(name) {
                for member in methods {
                    collect_statement_bodies(member, (declaration, Some(owner)), facts, bodies);
                }
            }
        }
        StatementKind::Block(statements) => {
            for inner in statements {
                collect_statement_bodies(inner, (inner.id, owner), facts, bodies);
            }
        }
        StatementKind::Empty
        | StatementKind::Expression(_)
        | StatementKind::Variable(..)
        | StatementKind::If(..)
        | StatementKind::While(..)
        | StatementKind::For(..)
        | StatementKind::GpuFrame(..)
        | StatementKind::GpuFrameBlock(_)
        | StatementKind::Forall { .. }
        | StatementKind::Return(_)
        | StatementKind::Break
        | StatementKind::Continue
        | StatementKind::Use(..)
        | StatementKind::Type(..)
        | StatementKind::RuntimeFunctionDeclaration(..)
        | StatementKind::IntrinsicFunctionDeclaration(..) => {}
    }
}

/// Every name a body binds, how many times, and the value each `let`
/// binding one name gives it, by the name and where the `let` statement
/// starts: none for a name and start two bindings share.
#[derive(Default)]
struct Bindings<'s> {
    count: HashMap<&'s str, usize>,
    values: HashMap<(&'s str, usize), Option<&'s Expression>>,
}

impl<'s> Bindings<'s> {
    fn add(&mut self, name: &'s str, value: Option<(usize, &'s Expression)>) {
        *self.count.entry(name).or_default() += 1;
        if let Some((start, value)) = value {
            (self.values.entry((name, start)))
                .and_modify(|held| *held = None)
                .or_insert(Some(value));
        }
    }

    /// Adds the names `decl`, made by a statement starting at `start`, binds.
    fn declaration(&mut self, decl: &'s VariableDeclaration, start: usize) {
        let fixed = decl.declaration_type == VariableDeclarationType::Immutable;
        let value = (decl.initializer.as_deref()).filter(|_| fixed && !decl.destructures());
        for (name, _) in decl.bound_names() {
            self.add(name, value.map(|value| (start, value)));
        }
    }

    /// The `let`s with a value, and those binding a name bound exactly once.
    fn known(self) -> KnownLets<'s> {
        let values: HashMap<_, _> = (self.values.into_iter())
            .filter_map(|(key, value)| Some((key, value?)))
            .collect();
        let unique = (values.keys())
            .filter(|(name, _)| self.count.get(name) == Some(&1))
            .map(|&(name, start)| (name, start))
            .collect();
        KnownLets { values, unique }
    }
}

/// The `let`s of a body binding one name to a value whose body can be seen.
struct KnownLets<'s> {
    /// Each one's value, by the name and where its statement starts.
    values: HashMap<(&'s str, usize), &'s Expression>,
    /// Where the one that binds each name the body binds exactly once starts.
    unique: HashMap<&'s str, usize>,
}

impl<'s> KnownLets<'s> {
    fn len(&self) -> usize {
        self.values.len()
    }

    /// The value the `let` the identifier `read`, spelled `name`, names
    /// binds, with where its statement starts: the one name resolution
    /// found it naming, which another `let` spelled alike, in another arm
    /// or block, leaves as it is; or, for a read it did not resolve, the one
    /// binding of a name the body binds once. A read it found naming
    /// another binding (a parameter, a match or loop binding, a `var`)
    /// names none.
    fn value(
        &self,
        (name, read): (&str, &Expression),
        reads: &HashMap<usize, ReadBinding>,
    ) -> Option<(usize, &'s Expression)> {
        let start = match reads.get(&read.id) {
            Some(&ReadBinding::Let(start)) => start,
            Some(ReadBinding::Argument | ReadBinding::Local | ReadBinding::Module) => return None,
            None => *self.unique.get(name)?,
        };
        Some((start, *self.values.get(&(name, start))?))
    }
}

/// Adds every name `statement` binds, at any depth, to `bound`: a local, a
/// loop variable, one a statement nested in an expression binds
/// ([`expression_bound_names`]). A lambda's own names are its body's.
fn bound_names<'s>(statement: &'s Statement, bound: &mut Bindings<'s>) {
    match &statement.node {
        StatementKind::Variable(decls, _) => {
            let start = statement.span.start;
            for decl in decls {
                bound.declaration(decl, start);
                if let Some(initializer) = decl.initializer.as_deref() {
                    expression_bound_names(initializer, bound);
                }
            }
        }
        StatementKind::For(decls, iter, body) => {
            for decl in decls {
                for (name, _) in decl.bound_names() {
                    bound.add(name, None);
                }
            }
            expression_bound_names(iter, bound);
            bound_names(body, bound);
        }
        StatementKind::Block(statements) => {
            statements
                .iter()
                .for_each(|inner| bound_names(inner, bound));
        }
        StatementKind::If(cond, then, otherwise, _) => {
            expression_bound_names(cond, bound);
            bound_names(then, bound);
            if let Some(otherwise) = otherwise {
                bound_names(otherwise, bound);
            }
        }
        StatementKind::While(cond, body, _) => {
            expression_bound_names(cond, bound);
            bound_names(body, bound);
        }
        StatementKind::Expression(expr) => expression_bound_names(expr, bound),
        StatementKind::Return(Some(expr)) => expression_bound_names(expr, bound),
        StatementKind::FunctionDeclaration(decl) => bound.add(&decl.name, None),
        StatementKind::Empty
        | StatementKind::Return(None)
        | StatementKind::GpuFrame(..)
        | StatementKind::GpuFrameBlock(_)
        | StatementKind::Forall { .. }
        | StatementKind::Break
        | StatementKind::Continue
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

/// Adds every name a statement nested in `expr` binds to `bound`: one a
/// match arm's body or guard binds, or a block expression's statements, as
/// a block-valued `if` branch's do. Each statement is reached once, so a
/// name is counted once for each binding of it. A lambda's own names are
/// its body's.
fn expression_bound_names<'s>(expr: &'s Expression, bound: &mut Bindings<'s>) {
    fn each<'s>(exprs: &'s [Expression], bound: &mut Bindings<'s>) {
        exprs.iter().for_each(|e| expression_bound_names(e, bound))
    }
    match &expr.node {
        ExpressionKind::Block(statements, value) => {
            statements.iter().for_each(|s| bound_names(s, bound));
            expression_bound_names(value, bound);
        }
        ExpressionKind::Match(subject, branches) => {
            expression_bound_names(subject, bound);
            for branch in branches {
                if let Some(guard) = &branch.guard {
                    expression_bound_names(guard, bound);
                }
                bound_names(&branch.body, bound);
            }
        }
        ExpressionKind::Call(callee, args) => {
            expression_bound_names(callee, bound);
            each(args, bound);
        }
        ExpressionKind::Binary(left, _, right)
        | ExpressionKind::Logical(left, _, right)
        | ExpressionKind::Index(left, right) => each_pair(left, right, bound),
        ExpressionKind::Assignment(target, _, value) => {
            each_pair(target.expression(), value, bound)
        }
        ExpressionKind::Unary(_, inner)
        | ExpressionKind::Guard(_, inner)
        | ExpressionKind::Member(inner, _)
        | ExpressionKind::NamedArgument(_, inner)
        | ExpressionKind::Cast(inner, _) => expression_bound_names(inner, bound),
        ExpressionKind::Conditional(then, cond, otherwise, _) => {
            each_pair(cond, then, bound);
            otherwise
                .iter()
                .for_each(|e| expression_bound_names(e, bound));
        }
        ExpressionKind::Range(start, end, _) => {
            expression_bound_names(start, bound);
            end.iter().for_each(|e| expression_bound_names(e, bound));
        }
        ExpressionKind::List(elements)
        | ExpressionKind::Set(elements)
        | ExpressionKind::Tuple(elements)
        | ExpressionKind::Array(elements, _)
        | ExpressionKind::EnumValue(_, elements)
        | ExpressionKind::FormattedString(elements, _) => each(elements, bound),
        ExpressionKind::Map(pairs) => (pairs.iter()).for_each(|(k, v)| each_pair(k, v, bound)),
        ExpressionKind::Lambda(_)
        | ExpressionKind::Identifier(..)
        | ExpressionKind::Literal(_)
        | ExpressionKind::Type(..)
        | ExpressionKind::GenericType(..)
        | ExpressionKind::TypeDeclaration(..)
        | ExpressionKind::StructMember(..)
        | ExpressionKind::ImportPath(..)
        | ExpressionKind::Super => {}
    }
}

/// [`expression_bound_names`] for `first`, then `second`.
fn each_pair<'s>(first: &'s Expression, second: &'s Expression, bound: &mut Bindings<'s>) {
    expression_bound_names(first, bound);
    expression_bound_names(second, bound);
}

/// Reports every call site `statement` makes to `visit`, in no particular
/// order. A lambda's body and a nested function's run where they are
/// called, so neither is walked.
pub(crate) fn each_call_site<'e>(statement: &'e Statement, visit: &mut dyn FnMut(CallSite<'e>)) {
    match &statement.node {
        StatementKind::Block(statements) => {
            statements
                .iter()
                .for_each(|inner| each_call_site(inner, visit));
        }
        StatementKind::Expression(expr) => each_expression_call(expr, visit),
        StatementKind::Return(Some(expr)) => each_expression_call(expr, visit),
        StatementKind::Variable(decls, _) => {
            let initializers = decls.iter().filter_map(|decl| decl.initializer.as_deref());
            initializers.for_each(|init| each_expression_call(init, visit));
        }
        StatementKind::If(cond, then, otherwise, _) => {
            each_expression_call(cond, visit);
            each_call_site(then, visit);
            if let Some(otherwise) = otherwise {
                each_call_site(otherwise, visit);
            }
        }
        StatementKind::While(cond, body, _) => {
            each_expression_call(cond, visit);
            each_call_site(body, visit);
        }
        StatementKind::For(_, iter, body) => {
            visit(CallSite::Loop(statement, iter));
            each_expression_call(iter, visit);
            each_call_site(body, visit);
        }
        StatementKind::GpuFrame(..)
        | StatementKind::GpuFrameBlock(_)
        | StatementKind::Forall { .. }
        | StatementKind::FunctionDeclaration(_)
        | StatementKind::Empty
        | StatementKind::Return(None)
        | StatementKind::Break
        | StatementKind::Continue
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

/// [`each_call_site`] for an assignment to `target`, compound with
/// `operator` when it is one, of `value`.
fn each_assignment_call<'e>(
    (target, operator, value): (&'e Expression, Option<BinaryOp>, &'e Expression),
    visit: &mut dyn FnMut(CallSite<'e>),
) {
    visit(CallSite::Store(target, value));
    if let Some(operator) = operator {
        visit(CallSite::Operator(target, operator, value));
    }
    place_operands(target).for_each(|operand| each_expression_call(operand, visit));
    each_expression_call(value, visit);
}

/// [`each_call_site`] for the guards and bodies of a match's `branches`.
fn each_branch_call<'e>(branches: &'e [MatchBranch], visit: &mut dyn FnMut(CallSite<'e>)) {
    for branch in branches {
        if let Some(guard) = &branch.guard {
            each_expression_call(guard, visit);
        }
        each_call_site(&branch.body, visit);
    }
}

/// [`each_call_site`] for an expression. A call's callee is walked whole:
/// the receiver of a method, and each call a callee computing the function
/// value makes before the call runs it.
fn each_expression_call<'e>(expr: &'e Expression, visit: &mut dyn FnMut(CallSite<'e>)) {
    fn each<'e>(exprs: &'e [Expression], visit: &mut dyn FnMut(CallSite<'e>)) {
        exprs.iter().for_each(|e| each_expression_call(e, visit))
    }
    match &expr.node {
        ExpressionKind::Call(callee, args) => {
            visit(CallSite::Call(expr, callee, args));
            each_expression_call(written_callee(callee), visit);
            each(args, visit);
        }
        ExpressionKind::Binary(left, op, right) => {
            visit(CallSite::Operator(left, *op, right));
            each_expression_call(left, visit);
            each_expression_call(right, visit);
        }
        ExpressionKind::Assignment(target, op, value) => {
            each_assignment_call((target.expression(), op.binary_op(), value), visit)
        }
        ExpressionKind::Logical(left, _, right) | ExpressionKind::Index(left, right) => {
            each_expression_call(left, visit);
            each_expression_call(right, visit);
        }
        ExpressionKind::Unary(_, inner)
        | ExpressionKind::Guard(_, inner)
        | ExpressionKind::Member(inner, _)
        | ExpressionKind::NamedArgument(_, inner)
        | ExpressionKind::Cast(inner, _) => each_expression_call(inner, visit),
        ExpressionKind::Conditional(then, cond, otherwise, _) => {
            each_expression_call(cond, visit);
            each_expression_call(then, visit);
            if let Some(otherwise) = otherwise {
                each_expression_call(otherwise, visit);
            }
        }
        ExpressionKind::Block(statements, value) => {
            statements.iter().for_each(|s| each_call_site(s, visit));
            each_expression_call(value, visit);
        }
        ExpressionKind::Match(subject, branches) => {
            visit(CallSite::Match(subject, branches));
            each_expression_call(subject, visit);
            each_branch_call(branches, visit);
        }
        ExpressionKind::List(elements)
        | ExpressionKind::Set(elements)
        | ExpressionKind::Tuple(elements)
        | ExpressionKind::Array(elements, _)
        | ExpressionKind::EnumValue(_, elements)
        | ExpressionKind::FormattedString(elements, _) => each(elements, visit),
        ExpressionKind::Map(pairs) => {
            for (key, value) in pairs {
                each_expression_call(key, visit);
                each_expression_call(value, visit);
            }
        }
        ExpressionKind::Range(start, end, _) => {
            each_expression_call(start, visit);
            if let Some(end) = end {
                each_expression_call(end, visit);
            }
        }
        ExpressionKind::Lambda(lambda) => visit(CallSite::Lambda(lambda)),
        ExpressionKind::Identifier(..)
        | ExpressionKind::Literal(_)
        | ExpressionKind::Type(..)
        | ExpressionKind::GenericType(..)
        | ExpressionKind::TypeDeclaration(..)
        | ExpressionKind::StructMember(..)
        | ExpressionKind::ImportPath(..)
        | ExpressionKind::Super => {}
    }
}
