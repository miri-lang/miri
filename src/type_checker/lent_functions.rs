// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The function-typed parameters a method lends its arguments through,
//! inferred from the method's body.
//!
//! A call through a function value owns every resource argument it is
//! handed, as the value's body may keep any of them. A method whose body
//! calls its function-typed parameter `f` with a value it does not own
//! whole — an element of its receiver, a `for` binding, a borrowed place,
//! or a local bound to one ([`super::place_reads`]) — lends `f` the
//! argument at that position: the method still holds the value after the
//! call, so `f` may only read it. Every call through `f` then lends that
//! position, and a caller may pass for `f` only a function keeping nothing
//! there; that is checked where the method is called. A position the body
//! hands `f` only values it owns keeps owning them. The body handing `f` to
//! another method's lending parameter, or to a runtime entry point that
//! calls it with what its container holds, lends what that callee lends.
//! A `let` naming `f`, directly or through another such `let`, is `f`: a
//! call through it, or handing it on, is one through `f`, and naming it
//! other than as a callee is naming `f`. Which binding a read names is what
//! name resolution found ([`ReadBinding`]), so a `let` shadowing `f` holds
//! its own value, and a `var` naming `f` is a use of `f` like any other.
//!
//! A method with no body owns every argument. A method implementing a
//! declaration — an abstract one, a trait's default, a base class's —
//! lends only where that declaration lends, since a caller holding the
//! declared type is checked against the declaration.
//!
//! The same walk of each body works out whether the method hands back a
//! place of its receiver ([`super::returned_places`]) and whether it takes a
//! value out of it ([`super::emptying_methods`]), all three to one fixpoint.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::ast::captures::{collect_free_identifiers, collect_lambda_captures};
use crate::ast::expression::{Expression, ExpressionKind, LambdaData};
use crate::ast::pattern::MatchBranch;
use crate::ast::statement::{
    FunctionDeclarationData, Statement, StatementKind, VariableDeclaration,
    VariableDeclarationType, RECEIVER_PARAM_NAME,
};
use crate::ast::types::{FunctionTypeData, TypeKind};
use crate::runtime_effects::RuntimeEffects;

use super::context::{
    class_ancestry, inherited_trait_requirement, resolve_method_source, trait_lineage,
    MethodSource, ReadBinding, TypeDefinition,
};
use super::emptying_methods::{
    emptied_at, emptied_by, is_rooted_at_receiver, parameter_named, Emptied, EmptyingMethods,
};
use super::escape_analysis::{collect_pattern_bindings, returned_tails, FunctionId};
use super::place_reads::{
    is_spelled_under, place_spelling, BorrowedPlace, PlaceBindings, PlaceFacts,
};
use super::returned_places::{receiver_type_name, Handed, Returned, ReturnedPlaces};
use super::type_identities::DeclaredNames;
use super::use_after_move::walked_value;

/// How a call through a lending parameter treats the argument at one
/// position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Lending {
    /// The position is lent wherever the method is called.
    Always,
    /// The position is lent where the receiver's class gives one of the
    /// abstract methods named a body handing back a place of its receiver:
    /// the body hands the position what that method returns on `self`.
    WhereReturned(BTreeSet<String>),
}

/// The positions, among its arguments, a call through one function-typed
/// parameter lends.
pub(crate) type LentArguments = BTreeMap<usize, Lending>;

/// The lending function-typed parameters of one method, by name.
pub(crate) type LentParameters = BTreeMap<String, LentArguments>;

/// The lending parameters of every method of the program and its modules
/// that has any, keyed as the method's escape summary is.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct LendingMethods {
    methods: HashMap<FunctionId, LentParameters>,
    /// The positions each method's body may treat as lent: those lent
    /// wherever it is called, and those lent where a class settles it when
    /// every class running the body settles it so.
    in_body: HashMap<FunctionId, HashMap<String, BTreeSet<usize>>>,
    /// Every method with a body, with the function-typed parameters its
    /// body uses other than as the callee of a direct call or an argument
    /// handed on to a method: stored, returned, handed anywhere else, or
    /// named inside a lambda or a nested function.
    bodies: HashMap<FunctionId, BTreeSet<String>>,
    /// The methods each method's body hands a function-typed parameter on
    /// to, by the parameter's name ([`HandedOn`]).
    handed_on: HashMap<FunctionId, HandOns>,
    /// The argument positions a call through each function-typed parameter
    /// lends at run time, by the declaration at the root of the method's
    /// hierarchy and the parameter's position ([`Self::lent_at_run_time`]).
    run_time: HashMap<FunctionId, RunTimeLending>,
}

/// The argument positions a call through each function-typed parameter of
/// one method lends at run time, by the parameter's position among the
/// method's declared parameters.
pub(crate) type RunTimeLending = BTreeMap<usize, BTreeSet<usize>>;

/// A method a body hands one of its function-typed parameters on to: the
/// type named by the receiver it is called on, the method, and the position
/// the parameter is handed at among the method's declared parameters.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct HandedOn {
    receiver: String,
    method: String,
    position: usize,
}

/// The methods one body hands each of its function-typed parameters on to,
/// by the parameter's name.
type HandOns = BTreeMap<String, BTreeSet<HandedOn>>;

/// A function-typed parameter of a method, by the method and the
/// parameter's name.
type ParameterOf = (FunctionId, String);

/// What inferring lending reads of the checked program.
pub(crate) struct LendingFacts<'a> {
    pub place: PlaceFacts<'a>,
    pub effects: &'a RuntimeEffects,
    pub names: DeclaredNames<'a>,
    /// The functions handing back the value of a place they put a new one
    /// in, with the position of the place ([`super::place_reads::replacing_calls`]).
    pub replacing: &'a HashMap<String, usize>,
    /// The identity of the enum `T?` spells, whose methods a value of
    /// optional type reaches.
    pub optional: Option<&'a str>,
    /// The binding each identifier names, as name resolution found it.
    pub reads: &'a HashMap<usize, ReadBinding>,
}

/// What inferring lending works out: the methods handing back a place of
/// their receiver, those taking a value out of it, and the lending
/// parameters.
pub(crate) type Inferred = (ReturnedPlaces, EmptyingMethods, LendingMethods);

/// One lending parameter of a method, as a call site reads it.
pub(crate) struct LendingParameter<'m> {
    /// Its position among the method's declared parameters.
    pub position: usize,
    pub name: &'m str,
    /// The argument positions a call through it lends.
    pub lent: BTreeSet<usize>,
}

impl LendingMethods {
    /// The methods handing back a place of their receiver, those taking a
    /// value out of it ([`super::emptying_methods`]), and the lending
    /// parameters, of the method bodies among `statements`, the program's
    /// and every module's top level, worked out together to a fixpoint: one
    /// walk of each body reads the tables as the previous round left them.
    pub(crate) fn infer<'s>(
        statements: impl Iterator<Item = &'s Statement> + Clone,
        facts: &LendingFacts<'_>,
    ) -> Inferred {
        let mut inferred = Inferred::default();
        loop {
            let (returned, emptying, table) = &inferred;
            let round = LendingFacts {
                place: PlaceFacts {
                    returned,
                    emptying,
                    ..facts.place
                },
                ..*facts
            };
            let mut next = Inferred::default();
            for statement in statements.clone() {
                table.collect_declared(statement, &round, &mut next);
            }
            if next == inferred {
                break;
            }
            inferred = next;
        }
        let (returned, emptying, mut table) = inferred;
        let definitions = facts.place.type_definitions;
        table.cap_implementations(definitions);
        table.in_body = table.settled_in_bodies(definitions, &returned);
        table.run_time = table.settled_at_run_time(definitions);
        (returned, emptying, table)
    }

    /// The argument positions a call through each function-typed parameter
    /// of `method`, declared on `owner`, lends at run time, by the
    /// parameter's position.
    ///
    /// A call through a parameter lends at run time only where every body
    /// a call of the method may run agrees: each one the hierarchy rooted
    /// at the method's top declaration holds, the root's own, every copy of
    /// a default and every override, lends the position, and uses the
    /// parameter only as the callee of a direct call or as an argument
    /// handed on to a method whose own parameter there lends, at run time,
    /// exactly what this one does. The body and every call reaching it,
    /// directly or through a vtable slot, read this one answer: a call
    /// through the parameter lends those positions, and the function handed
    /// for it owns none of them, so handing it on needs no adapter. A
    /// parameter the body stores, names inside a closure, or hands anywhere
    /// else keeps its type's convention, since the function may be called
    /// where nothing lends.
    pub(crate) fn lent_at_run_time(
        &self,
        definitions: &HashMap<String, TypeDefinition>,
        (owner, method): (&str, &str),
    ) -> RunTimeLending {
        run_time_of(&self.run_time, definitions, (owner, method))
    }

    /// [`Self::lent_at_run_time`] of `method` called on a receiver of the
    /// type named `receiver`: the declaration is the body the receiver's
    /// type runs, a trait's default included, or the declaration the
    /// receiver's type names where it runs none.
    pub(crate) fn lent_on_receiver(
        &self,
        definitions: &HashMap<String, TypeDefinition>,
        receiver: &str,
        method: &str,
    ) -> RunTimeLending {
        let owner = owner_running(definitions, receiver, method);
        self.lent_at_run_time(definitions, (owner, method))
    }

    /// [`Self::lent_at_run_time`] for every hierarchy.
    ///
    /// A parameter handed on lends what the method it is handed to lends
    /// there, which is that method's own answer, so the answers are
    /// narrowed to a fixpoint ([`Self::narrowed_at_run_time`]): a chain of
    /// methods handing a function on settles from the one calling it, and a
    /// method handing its parameter back to itself lends what its own calls
    /// lend. A parameter that then lends other positions than a method it
    /// is handed to would need an adapter funding a copy there, so it lends
    /// nothing, and the answers are narrowed again without it; parameters
    /// are only ever added to those that lend nothing, so this ends.
    fn settled_at_run_time(
        &self,
        definitions: &HashMap<String, TypeDefinition>,
    ) -> HashMap<FunctionId, RunTimeLending> {
        let mut unlent = HashSet::new();
        loop {
            let settled = self.narrowed_at_run_time(definitions, &unlent);
            let before = unlent.len();
            unlent.extend(self.mismatched_hand_ons(definitions, &settled));
            if unlent.len() == before {
                return settled;
            }
        }
    }

    /// The run-time answers narrowed from what each body lends through the
    /// parameters it uses only as a callee or hands on, each round reading
    /// the previous round's answers for the methods parameters are handed
    /// on to, until a round narrows nothing; the parameters `unlent` lend
    /// nothing. Each round's answers lie within the previous round's, since
    /// an answer only narrows what another answer it reads leaves out, so
    /// this ends.
    fn narrowed_at_run_time(
        &self,
        definitions: &HashMap<String, TypeDefinition>,
        unlent: &HashSet<ParameterOf>,
    ) -> HashMap<FunctionId, RunTimeLending> {
        let mut settled = self.run_time_round(definitions, (None, unlent));
        loop {
            let next = self.run_time_round(definitions, (Some(&settled), unlent));
            if next == settled {
                return settled;
            }
            settled = next;
        }
    }

    /// One round of [`Self::narrowed_at_run_time`]: the positions each
    /// body lends of its own, intersected over the bodies sharing a root.
    fn run_time_round(
        &self,
        definitions: &HashMap<String, TypeDefinition>,
        known: (
            Option<&HashMap<FunctionId, RunTimeLending>>,
            &HashSet<ParameterOf>,
        ),
    ) -> HashMap<FunctionId, RunTimeLending> {
        let mut by_root: HashMap<FunctionId, RunTimeLending> = HashMap::new();
        let mut seen: HashSet<FunctionId> = HashSet::new();
        for (body, escaped) in &self.bodies {
            let own = self.lent_by_body(definitions, (body, escaped), known);
            let root = root_declaration(definitions, body.clone());
            if seen.insert(root.clone()) {
                by_root.insert(root, own);
            } else if let Some(agreed) = by_root.get_mut(&root) {
                *agreed = shared_lending(agreed, &own);
            }
        }
        by_root.retain(|_, lending| !lending.is_empty());
        by_root
    }

    /// The positions `body` lends through each function-typed parameter it
    /// uses only as a callee or hands on to a method, by the parameter's
    /// position: those it lends in the body that every method it is handed
    /// on to lends there, by the answers `settled` so far, or every one it
    /// lends in the body before any answer is known. The parameters
    /// `unlent` lend nothing.
    fn lent_by_body(
        &self,
        definitions: &HashMap<String, TypeDefinition>,
        (body, escaped): (&FunctionId, &BTreeSet<String>),
        (settled, unlent): (
            Option<&HashMap<FunctionId, RunTimeLending>>,
            &HashSet<ParameterOf>,
        ),
    ) -> RunTimeLending {
        let handed_on = self.handed_on.get(body);
        (self.in_body.get(body).into_iter().flatten())
            .filter(|(name, _)| !escaped.contains(*name))
            .filter(|(name, _)| !unlent.contains(&(body.clone(), (*name).clone())))
            .filter_map(|(name, lent)| {
                let targets = handed_on.and_then(|handed_on| handed_on.get(name));
                let lent: BTreeSet<usize> =
                    (targets.into_iter().flatten()).fold(lent.clone(), |lent, target| {
                        let Some(settled) = settled else {
                            return lent;
                        };
                        let there = lent_where_handed(settled, definitions, target);
                        lent.intersection(&there).copied().collect()
                    });
                let position = parameter_position(definitions, body, name)?;
                (!lent.is_empty()).then_some((position, lent))
            })
            .collect()
    }

    /// Each function-typed parameter that lends, by the answers `settled`,
    /// other positions than a method it is handed on to lends there.
    fn mismatched_hand_ons(
        &self,
        definitions: &HashMap<String, TypeDefinition>,
        settled: &HashMap<FunctionId, RunTimeLending>,
    ) -> Vec<ParameterOf> {
        let mut mismatched = Vec::new();
        for (body, handed_on) in &self.handed_on {
            let root = root_declaration(definitions, body.clone());
            let lending = settled.get(&root);
            for (name, targets) in handed_on {
                let lent = parameter_position(definitions, body, name)
                    .and_then(|position| lending?.get(&position));
                let Some(lent) = lent else {
                    continue;
                };
                let differs =
                    |target: &HandedOn| lent_where_handed(settled, definitions, target) != *lent;
                if targets.iter().any(differs) {
                    mismatched.push((body.clone(), name.clone()));
                }
            }
        }
        mismatched
    }

    /// The positions each lending parameter of the method `function` lends,
    /// inside its body: a call through it there keeps no argument at one.
    pub(crate) fn lent_in_body(&self, function: &FunctionId) -> HashMap<String, BTreeSet<usize>> {
        self.in_body.get(function).cloned().unwrap_or_default()
    }

    /// Every position of each lending parameter of `function`, however it
    /// lends.
    fn lent_positions(&self, function: &FunctionId) -> HashMap<String, BTreeSet<usize>> {
        (self.methods.get(function).into_iter().flatten())
            .map(|(name, lent)| (name.clone(), lent.keys().copied().collect()))
            .collect()
    }

    /// The positions each method's body may treat as lent
    /// ([`Self::lent_in_body`]). A position lent where a class settles it
    /// is lent in the body only when every class running the body settles
    /// it as lent: elsewhere a caller may hand a function keeping it, and
    /// the body is one for every class.
    fn settled_in_bodies(
        &self,
        definitions: &HashMap<String, TypeDefinition>,
        returned: &ReturnedPlaces,
    ) -> HashMap<FunctionId, HashMap<String, BTreeSet<usize>>> {
        (self.methods.iter())
            .map(|(function, parameters)| {
                let lent = (parameters.iter())
                    .map(|(name, arguments)| {
                        let positions = (arguments.iter())
                            .filter(|(_, lending)| match lending {
                                Lending::Always => true,
                                Lending::WhereReturned(methods) => {
                                    every_class_lends(definitions, returned, function, methods)
                                }
                            })
                            .map(|(position, _)| *position)
                            .collect();
                        (name.clone(), positions)
                    })
                    .collect();
                (function.clone(), lent)
            })
            .collect()
    }

    /// The lending parameters of `method` called on a receiver read at the
    /// type named `type_name`: those of the declaration the receiver's type
    /// reaches, each position lent where the receiver's class settles it.
    pub(crate) fn lending_at<'d>(
        &self,
        place: &PlaceFacts<'d>,
        (type_name, method): (&str, &str),
    ) -> Vec<LendingParameter<'d>> {
        let definitions = place.type_definitions;
        let Some((owner, info)) = declaration_reached(definitions, type_name, method) else {
            return Vec::new();
        };
        let Some(lent) = self.methods.get(&FunctionId::method(owner, method)) else {
            return Vec::new();
        };
        let is_lent_here = |lending: &Lending| match lending {
            Lending::Always => true,
            Lending::WhereReturned(methods) => {
                let returned = (place.returned).any_at(definitions, type_name, methods);
                settles_as_lent(returned, definitions, type_name)
            }
        };
        (info.params.iter().enumerate())
            .filter_map(|(position, (name, _))| {
                let arguments = lent.get(name)?;
                let lent: BTreeSet<usize> = (arguments.iter())
                    .filter(|(_, lending)| is_lent_here(lending))
                    .map(|(position, _)| *position)
                    .collect();
                Some(LendingParameter {
                    position,
                    name: name.as_str(),
                    lent,
                })
            })
            .collect()
    }

    /// Adds to `next` the lending parameters of each method among the
    /// declarations `statement` holds, reading this table for the methods
    /// their bodies hand a function-typed parameter on to.
    fn collect_declared(
        &self,
        statement: &Statement,
        facts: &LendingFacts<'_>,
        next: &mut Inferred,
    ) {
        let (name, methods) = match &statement.node {
            StatementKind::Class(class) => (class.name.as_ref(), class.body.as_slice()),
            StatementKind::Struct(name, _, _, methods, _, _)
            | StatementKind::Enum(name, _, _, methods, _, _)
            | StatementKind::Trait(name, _, _, methods, _, _) => {
                (name.as_ref(), methods.as_slice())
            }
            StatementKind::Block(inner) => {
                for statement in inner {
                    self.collect_declared(statement, facts, next);
                }
                return;
            }
            StatementKind::Empty
            | StatementKind::Break
            | StatementKind::Continue
            | StatementKind::Expression(_)
            | StatementKind::Variable(..)
            | StatementKind::If(..)
            | StatementKind::While(..)
            | StatementKind::For(..)
            | StatementKind::Forall { .. }
            | StatementKind::GpuFrame(..)
            | StatementKind::GpuFrameBlock(_)
            | StatementKind::FunctionDeclaration(_)
            | StatementKind::Return(_)
            | StatementKind::Use(..)
            | StatementKind::Type(..)
            | StatementKind::RuntimeFunctionDeclaration(..)
            | StatementKind::IntrinsicFunctionDeclaration(..) => return,
        };
        let Some(owner) = facts.names.declared(name) else {
            return;
        };
        for member in methods {
            let StatementKind::FunctionDeclaration(decl) = &member.node else {
                continue;
            };
            let walked = BodyWalk::walk(decl.as_ref(), facts, self);
            if let Some(handed) = walked.handed {
                next.0.insert((owner, &decl.name), handed);
            }
            if let Some(emptied) = walked.emptied {
                next.1.insert((owner, &decl.name), emptied);
            }
            if !walked.lent.is_empty() {
                (next.2.methods).insert(FunctionId::method(owner, &decl.name), walked.lent);
            }
            if let Some(escaped) = walked.escaped {
                (next.2.bodies).insert(FunctionId::method(owner, &decl.name), escaped);
            }
            if !walked.handed_on.is_empty() {
                let function = FunctionId::method(owner, &decl.name);
                (next.2.handed_on).insert(function, walked.handed_on);
            }
        }
    }

    /// Narrows each method implementing a declaration to the positions
    /// that declaration lends, until none narrows further.
    fn cap_implementations(&mut self, definitions: &HashMap<String, TypeDefinition>) {
        loop {
            let mut narrowed = false;
            let keys: Vec<FunctionId> = self.methods.keys().cloned().collect();
            for key in keys {
                let FunctionId::Method { owner, method } = &key else {
                    continue;
                };
                let Some(declared) = implemented_declaration(definitions, owner, method) else {
                    continue;
                };
                let allowed = self.lent_positions(&declared);
                let Some(lent) = self.methods.get_mut(&key) else {
                    continue;
                };
                narrowed |= narrow_to(lent, &allowed);
            }
            self.methods.retain(|_, lent| !lent.is_empty());
            if !narrowed {
                return;
            }
        }
    }
}

/// Keeps in `lent` only the positions `allowed` holds for each parameter;
/// whether any was dropped.
fn narrow_to(lent: &mut LentParameters, allowed: &HashMap<String, BTreeSet<usize>>) -> bool {
    let mut narrowed = false;
    for (name, arguments) in lent.iter_mut() {
        let before = arguments.len();
        let kept = allowed.get(name);
        arguments.retain(|position, _| kept.is_some_and(|kept| kept.contains(position)));
        narrowed |= arguments.len() != before;
    }
    lent.retain(|_, arguments| !arguments.is_empty());
    narrowed
}

/// The run-time answer in `run_time` for `method` declared on `owner`:
/// the answer of the declaration at the root of its hierarchy.
fn run_time_of(
    run_time: &HashMap<FunctionId, RunTimeLending>,
    definitions: &HashMap<String, TypeDefinition>,
    (owner, method): (&str, &str),
) -> RunTimeLending {
    let root = root_declaration(definitions, FunctionId::method(owner, method));
    run_time.get(&root).cloned().unwrap_or_default()
}

/// The type declaring the body a call of `method` on a receiver of the type
/// named `receiver` runs, a trait's default included, or `receiver` where
/// it runs none.
fn owner_running<'d>(
    definitions: &'d HashMap<String, TypeDefinition>,
    receiver: &'d str,
    method: &str,
) -> &'d str {
    match resolve_method_source(definitions, receiver, method) {
        Some(MethodSource::Declared { class, .. }) => class,
        Some(MethodSource::Default(default)) => default.trait_name,
        Some(MethodSource::AbstractOnly { .. }) | None => receiver,
    }
}

/// The positions the method `target` names lends, by the answers in
/// `run_time`, through its parameter a function is handed on to.
fn lent_where_handed(
    run_time: &HashMap<FunctionId, RunTimeLending>,
    definitions: &HashMap<String, TypeDefinition>,
    target: &HandedOn,
) -> BTreeSet<usize> {
    let method = target.method.as_str();
    let owner = owner_running(definitions, &target.receiver, method);
    let mut lending = run_time_of(run_time, definitions, (owner, method));
    lending.remove(&target.position).unwrap_or_default()
}

/// The positions both `a` and `b` lend, by parameter.
fn shared_lending(a: &RunTimeLending, b: &RunTimeLending) -> RunTimeLending {
    (a.iter())
        .filter_map(|(position, lent)| {
            let shared: BTreeSet<usize> = lent.intersection(b.get(position)?).copied().collect();
            (!shared.is_empty()).then_some((*position, shared))
        })
        .collect()
}

/// The declaration at the top of the hierarchy `function` belongs to: the
/// one it implements, followed up until one implements nothing.
fn root_declaration(
    definitions: &HashMap<String, TypeDefinition>,
    function: FunctionId,
) -> FunctionId {
    let mut current = function;
    let mut seen = HashSet::new();
    while seen.insert(current.clone()) {
        let FunctionId::Method { owner, method } = &current else {
            break;
        };
        match implemented_declaration(definitions, owner, method) {
            Some(declared) => current = declared,
            None => break,
        }
    }
    current
}

/// The position of the parameter `name` among those the method `function`
/// declares.
fn parameter_position(
    definitions: &HashMap<String, TypeDefinition>,
    function: &FunctionId,
    name: &str,
) -> Option<usize> {
    let FunctionId::Method { owner, method } = function else {
        return None;
    };
    let info = definitions.get(owner)?.methods()?.get(method)?;
    info.params.iter().position(|(param, _)| param == name)
}

/// The declaration a method `method` of the type `owner` implements: the
/// nearest base class's, or a trait's the type or a parent trait lists.
/// `None` for a method implementing nothing. An abstract declaration lends
/// nothing, as it has no entry in the table.
fn implemented_declaration(
    definitions: &HashMap<String, TypeDefinition>,
    owner: &str,
    method: &str,
) -> Option<FunctionId> {
    let found = match definitions.get(owner)? {
        TypeDefinition::Class(_) => (class_ancestry(owner, definitions).skip(1))
            .find_map(|(class, def)| def.methods.get(method).map(|_| class))
            .or_else(|| {
                inherited_trait_requirement(definitions, owner, method)
                    .map(|requirement| requirement.trait_name)
            }),
        TypeDefinition::Trait(_) => (trait_lineage(definitions, owner).skip(1))
            .find_map(|(name, def)| def.methods.get(method).map(|_| name)),
        TypeDefinition::Struct(_)
        | TypeDefinition::Enum(_)
        | TypeDefinition::Generic(_)
        | TypeDefinition::Alias(_) => None,
    }?;
    Some(FunctionId::method(found, method))
}

/// The declaration a call of `method` on a receiver read at the type named
/// `type_name` is checked against: the body the class reaches, the trait's
/// own declaration for a receiver held at a trait, and the type's own
/// method otherwise. An abstract declaration reached lends nothing.
fn declaration_reached<'d>(
    definitions: &'d HashMap<String, TypeDefinition>,
    type_name: &str,
    method: &str,
) -> Option<(&'d str, &'d super::context::MethodInfo)> {
    let (owner, info) = match definitions.get_key_value(type_name)? {
        (_, TypeDefinition::Class(_)) => {
            match resolve_method_source(definitions, type_name, method)? {
                MethodSource::Declared { class, info } => (class, info),
                MethodSource::Default(default) => (default.trait_name, default.info),
                MethodSource::AbstractOnly { .. } => return None,
            }
        }
        (_, TypeDefinition::Trait(_)) => trait_lineage(definitions, type_name)
            .find_map(|(owner, def)| def.methods.get(method).map(|info| (owner, info)))?,
        (name, TypeDefinition::Struct(_) | TypeDefinition::Enum(_)) => (
            name.as_str(),
            definitions.get(type_name)?.methods()?.get(method)?,
        ),
        (_, TypeDefinition::Generic(_) | TypeDefinition::Alias(_)) => return None,
    };
    (!info.is_abstract).then_some((owner, info))
}

/// Whether the receiver's type, named `type_name`, settles a
/// [`Lending::WhereReturned`] position as lent, `returned` being whether the
/// body it reaches hands back a place: a class whose body does lends, and
/// one whose body does not owns. A receiver held at a trait or an abstract
/// class reaches bodies of either kind, so it lends.
fn settles_as_lent(
    returned: Option<Returned>,
    definitions: &HashMap<String, TypeDefinition>,
    type_name: &str,
) -> bool {
    let is_concrete_class = matches!(definitions.get(type_name),
        Some(TypeDefinition::Class(class)) if !class.is_abstract);
    returned.is_some() || !is_concrete_class
}

/// Whether every concrete class running the body of `function` gives one
/// of `methods` a body handing back a place of its receiver.
fn every_class_lends(
    definitions: &HashMap<String, TypeDefinition>,
    returned: &ReturnedPlaces,
    function: &FunctionId,
    methods: &BTreeSet<String>,
) -> bool {
    (classes_running(definitions, function))
        .all(|class| returned.any_at(definitions, class, methods).is_some())
}

/// Whether some concrete class running the body of `function` gives one of
/// `methods` a body handing back a place of its receiver; true for a body
/// that is no method, whose classes are not known.
pub(crate) fn some_class_hands_back(
    definitions: &HashMap<String, TypeDefinition>,
    returned: &ReturnedPlaces,
    function: Option<&FunctionId>,
    methods: &BTreeSet<String>,
) -> bool {
    let Some(function) = function.filter(|function| matches!(function, FunctionId::Method { .. }))
    else {
        return true;
    };
    (classes_running(definitions, function))
        .any(|class| returned.any_at(definitions, class, methods).is_some())
}

/// The concrete classes whose call of the method `function` runs its body.
fn classes_running<'d>(
    definitions: &'d HashMap<String, TypeDefinition>,
    function: &'d FunctionId,
) -> impl Iterator<Item = &'d str> {
    let (owner, method) = match function {
        FunctionId::Method { owner, method } => (Some(owner.as_str()), method.as_str()),
        FunctionId::Free(_) | FunctionId::Declared(_) => (None, ""),
    };
    (definitions.iter())
        .filter(|(_, definition)| {
            matches!(definition, TypeDefinition::Class(class) if !class.is_abstract)
        })
        .filter(move |(class, _)| {
            owner.is_some_and(|owner| {
                declaration_reached(definitions, class, method).is_some_and(|(body, _)| body == owner)
            })
        })
        .map(|(class, _)| class.as_str())
}

/// What the walk of one method body infers.
struct Walked {
    lent: LentParameters,
    /// The function-typed parameters the body uses other than as the
    /// callee of a direct call or an argument handed on to a method; `None`
    /// for a method with no body.
    escaped: Option<BTreeSet<String>>,
    /// The methods the body hands each function-typed parameter on to.
    handed_on: HandOns,
    /// When a value the body returns is borrowed from a place of `self`.
    handed: Option<Handed>,
    /// What a value the body returns is taken out of `self` as.
    emptied: Option<Emptied>,
}

/// A binding read out of an element of a place, at an index or key a
/// binding no write reaches carries: a parameter or a `let`.
#[derive(Debug, Clone)]
struct ElementRead {
    /// The place whose element it is, as the program writes it.
    container: String,
    /// The binding carrying the index or key.
    index: String,
    /// What taking the element out takes out of the receiver, when the
    /// place is one of `self` and the index a parameter.
    emptied: Option<Emptied>,
    /// Whether a runtime entry point has since taken the element out.
    taken: bool,
}

/// Whether the places spelled `a` and `b` overlap: one is the other, or a
/// field or an element of it.
fn overlaps(a: &str, b: &str) -> bool {
    is_spelled_under(a, b) || is_spelled_under(b, a)
}

/// The walk of one method body inferring its lending parameters, whether
/// it hands back a place of its receiver, and whether it takes a value out
/// of it.
struct BodyWalk<'w> {
    facts: &'w LendingFacts<'w>,
    table: &'w LendingMethods,
    /// The bindings read out of a place, in the scope walked.
    bindings: PlaceBindings,
    /// The method's function-typed parameters no binding of the scope
    /// walked shadows, each with how many arguments a call through it
    /// takes.
    lendable: HashMap<String, usize>,
    /// The positions each function-typed parameter of the method declares
    /// `out`: a call through it takes the argument's place and restores it,
    /// so the position is neither owned nor lent.
    written: HashMap<String, BTreeSet<usize>>,
    /// Each `let` naming a lendable parameter, directly or through another
    /// such `let`, by where its statement starts ([`ReadBinding::Let`]),
    /// with the parameter and its arity: a call through it is a call
    /// through the parameter.
    aliases: HashMap<usize, (String, usize)>,
    /// The names of [`Self::aliases`] no binding of the scope walked
    /// shadows, each with the parameter it names: a closure capturing one,
    /// or a nested function naming one, names the parameter.
    aliased: HashMap<String, String>,
    /// The lendable parameters the body names other than as the callee of
    /// a direct call or an argument handed on to a method.
    escaped: BTreeSet<String>,
    /// The methods the body hands each lendable parameter on to.
    handed_on: HandOns,
    found: LentParameters,
    /// The ids of the values the body ends on and so returns.
    tails: HashSet<usize>,
    /// When a value the body returns is borrowed from a place of `self`.
    handed: Option<Handed>,
    /// The method's parameters no binding of the scope walked shadows,
    /// which an element taken out may be indexed by.
    params: HashSet<String>,
    /// The parameters and `let` bindings no binding of the scope walked
    /// shadows: an index one of them carries names the same element at
    /// every point of the body.
    fixed: HashSet<String>,
    /// The bindings of the scope walked read out of an element of a place.
    element_reads: HashMap<String, ElementRead>,
    /// Every place the body assigns, in the order walked, with the place
    /// the value assigned to a binding is borrowed from.
    assigned: Vec<(String, Option<BorrowedPlace>)>,
    /// What the values the body returns are taken out of `self` as: `None`
    /// when none is, `Some(None)` when two return paths disagree.
    emptied: Option<Option<Emptied>>,
}

impl<'w> BodyWalk<'w> {
    /// The lending parameters of the method `decl`, reading `table` for the
    /// methods its body hands one on to, when the body hands back a place of
    /// its receiver, and what it takes out of it.
    fn walk(
        decl: &FunctionDeclarationData,
        facts: &'w LendingFacts<'w>,
        table: &'w LendingMethods,
    ) -> Walked {
        let Some(body) = decl.body.as_deref() else {
            return Walked {
                lent: LentParameters::new(),
                escaped: None,
                handed_on: HandOns::new(),
                handed: None,
                emptied: None,
            };
        };
        let params: HashSet<String> = (decl.params.iter())
            .filter(|param| !param.is_out)
            .map(|param| param.name.clone())
            .collect();
        let lendable = (decl.params.iter())
            .filter(|param| !param.is_out)
            .filter_map(|param| Some((param.name.clone(), function_arity(&param.typ)?)))
            .collect::<HashMap<_, _>>();
        let written = (decl.params.iter())
            .map(|param| (param.name.clone(), out_positions(&param.typ)))
            .collect();
        let tails = (returned_tails(decl.return_type.as_deref(), body).iter())
            .map(|tail| tail.id)
            .collect();
        let mut walk = BodyWalk {
            facts,
            table,
            bindings: PlaceBindings::default(),
            lendable,
            written,
            aliases: HashMap::new(),
            aliased: HashMap::new(),
            escaped: BTreeSet::new(),
            handed_on: HandOns::new(),
            found: LentParameters::new(),
            tails,
            handed: None,
            fixed: params.clone(),
            params,
            element_reads: HashMap::new(),
            assigned: Vec::new(),
            emptied: None,
        };
        walk.statement(body);
        Walked {
            lent: walk.found,
            escaped: Some(walk.escaped),
            handed_on: walk.handed_on,
            handed: walk.handed,
            emptied: walk.emptied.flatten(),
        }
    }

    /// Records the body returning `value`: a value borrowed from a place of
    /// `self` hands that place back, at every class or at those the place
    /// depends on.
    fn returns(&mut self, value: &Expression) {
        if let Some(emptied) = self.taken_out(value) {
            self.emptied = match self.emptied.take() {
                None => Some(Some(emptied)),
                Some(Some(before)) if before == emptied => Some(Some(before)),
                Some(_) => Some(None),
            };
        }
        let Some(place) = self.facts.place.borrowed_place(value, &self.bindings) else {
            return;
        };
        if !place.is_rooted_at(RECEIVER_PARAM_NAME) {
            return;
        }
        let handed = match place.per_copy() {
            Some(methods) => Handed::AnyOf(methods.clone()),
            None => Handed::Always,
        };
        self.handed = Some(match self.handed.take() {
            Some(before) => before.join(handed),
            None => handed,
        });
    }

    /// Records the argument at `position` of a call through the lending
    /// parameter `parameter` as lent, `lending` as the value handed there
    /// settles it. Lending is decided per argument position: a position
    /// some call hands a borrowed place lends at every call, and one only
    /// ever handed owned values owns. A position lent wherever the method
    /// is called outranks one lent where a class settles it.
    fn record(&mut self, parameter: &str, position: usize, lending: Lending) {
        if (self.written.get(parameter)).is_some_and(|outs| outs.contains(&position)) {
            return;
        }
        let arguments = self.found.entry(parameter.to_string()).or_default();
        match arguments.get(&position) {
            Some(Lending::Always) => {}
            Some(Lending::WhereReturned(_)) | None => {
                arguments.insert(position, lending);
            }
        }
    }

    /// Runs `walk` in a scope of its own: what it binds and shadows ends
    /// with it.
    ///
    /// An assignment the scope makes to a binding of an enclosing scope
    /// outlives it: what the binding was read out of is no longer known to
    /// be what it holds, and a place assigned to it stays one it may hold.
    fn scoped(&mut self, walk: impl FnOnce(&mut Self)) {
        let mark = self.bindings.mark();
        let lendable = self.lendable.clone();
        let aliased = self.aliased.clone();
        let params = self.params.clone();
        let fixed = self.fixed.clone();
        let element_reads = self.element_reads.clone();
        let assigned_before = self.assigned.len();
        walk(self);
        self.lendable = lendable;
        self.aliased = aliased;
        self.params = params;
        self.fixed = fixed;
        self.element_reads = element_reads;
        self.bindings.restore(mark);
        let assigned = self.assigned.split_off(assigned_before);
        for (written, place) in &assigned {
            self.forget_reads_of(written);
            if let Some(place) = place {
                self.bindings.bind_borrowed(written, place.clone());
            }
        }
        self.assigned.extend(assigned);
    }

    /// Records the body storing `stored` into `target`: a binding assigned
    /// holds `stored`, borrowed when `stored` is, and no element read before
    /// is known to be where it was. `None` stores a value of the binding's
    /// own: the result of the operator call a compound assignment makes.
    fn assigns(&mut self, target: &Expression, stored: Option<&Expression>) {
        let Some(written) = place_spelling(target) else {
            return;
        };
        self.forget_reads_of(&written);
        let place = if let ExpressionKind::Identifier(name, _) = &target.node {
            let place =
                stored.and_then(|value| self.facts.place.borrowed_place(value, &self.bindings));
            match &place {
                Some(place) => self.bindings.bind_borrowed(name, place.clone()),
                None => self.bindings.forget(name),
            }
            place
        } else {
            None
        };
        self.assigned.push((written, place));
    }

    /// Forgets every element read the write of the place spelled `written`
    /// reaches: the binding written, and a read of a place it overlaps.
    fn forget_reads_of(&mut self, written: &str) {
        self.element_reads.retain(|name, read| {
            name != written && read.index != written && !overlaps(&read.container, written)
        });
    }

    /// `name` bound afresh in the scope walked: to `place` when it is read
    /// out of one, and never a lending parameter.
    fn bind(&mut self, name: &str, place: Option<BorrowedPlace>) {
        self.lendable.remove(name);
        self.aliased.remove(name);
        self.params.remove(name);
        self.fixed.remove(name);
        self.element_reads.remove(name);
        match place {
            Some(place) => self.bindings.bind_borrowed(name, place),
            None => self.bindings.forget(name),
        }
    }

    /// Walks the declaration `decl`, made by a statement starting at
    /// `start` when it binds one name alone, binding its name to what its
    /// initializer is read out of. A `let` naming a lendable parameter is
    /// one of [`Self::aliases`], and naming the parameter there is no use
    /// of it other than as a callee.
    fn declare(&mut self, decl: &VariableDeclaration, start: Option<usize>) {
        let initializer = decl.initializer.as_deref();
        let alias = start.zip(self.aliased_parameter(decl));
        if alias.is_none() {
            initializer
                .into_iter()
                .for_each(|value| self.expression(value));
        }
        let place =
            initializer.and_then(|value| self.facts.place.borrowed_place(value, &self.bindings));
        self.bind(&decl.name, place);
        if let Some((start, (parameter, arity))) = alias {
            self.aliased.insert(decl.name.clone(), parameter.clone());
            self.aliases.insert(start, (parameter, arity));
        }
        if matches!(
            decl.declaration_type,
            VariableDeclarationType::Immutable | VariableDeclarationType::Constant
        ) {
            self.fixed.insert(decl.name.clone());
        }
        if let Some(read) = initializer.and_then(|value| self.element_read(value)) {
            self.element_reads.insert(decl.name.clone(), read);
        }
    }

    fn statement(&mut self, statement: &Statement) {
        match &statement.node {
            StatementKind::Expression(value) => self.expression(value),
            StatementKind::Return(Some(value)) => {
                self.expression(value);
                self.returns(value);
            }
            StatementKind::Block(inner) => {
                self.scoped(|walk| inner.iter().for_each(|s| walk.statement(s)))
            }
            StatementKind::Variable(decls, _) => {
                let start = (decls.len() == 1).then_some(statement.span.start);
                decls.iter().for_each(|decl| self.declare(decl, start))
            }
            StatementKind::If(condition, then, else_, _) => {
                self.expression(condition);
                self.scoped(|walk| walk.statement(then));
                if let Some(else_) = else_ {
                    self.scoped(|walk| walk.statement(else_));
                }
            }
            StatementKind::While(condition, body, _) => {
                self.expression(condition);
                self.scoped(|walk| walk.statement(body));
            }
            StatementKind::For(decls, walked, body) => {
                self.expression(walked);
                let element = self.facts.place.loop_element(walked_value(walked));
                self.scoped(|walk| {
                    decls
                        .iter()
                        .for_each(|decl| walk.bind(&decl.name, element.clone()));
                    walk.statement(body);
                });
            }
            StatementKind::Forall {
                vars: decls,
                iterable: walked,
                body,
                ..
            }
            | StatementKind::GpuFrame(decls, walked, body) => {
                self.expression(walked);
                self.scoped(|walk| {
                    decls.iter().for_each(|decl| walk.bind(&decl.name, None));
                    walk.statement(body);
                });
            }
            StatementKind::GpuFrameBlock(inner) => self.statement(inner),
            StatementKind::FunctionDeclaration(nested) => {
                if let Some(body) = nested.body.as_deref() {
                    for named in collect_free_identifiers(body) {
                        self.names(&named);
                    }
                }
            }
            StatementKind::Return(None)
            | StatementKind::Empty
            | StatementKind::Break
            | StatementKind::Continue
            | StatementKind::Use(..)
            | StatementKind::Type(..)
            | StatementKind::RuntimeFunctionDeclaration(..)
            | StatementKind::IntrinsicFunctionDeclaration(..)
            | StatementKind::Class(_)
            | StatementKind::Struct(..)
            | StatementKind::Enum(..)
            | StatementKind::Trait(..) => {}
        }
    }

    fn expression(&mut self, expr: &Expression) {
        if self.tails.contains(&expr.id) {
            self.returns(expr);
        }
        match &expr.node {
            ExpressionKind::Call(callee, args) => self.call(callee, args),
            ExpressionKind::Lambda(lambda) => self.lambda(lambda),
            ExpressionKind::Match(scrutinee, branches) => {
                self.match_expression(scrutinee, branches)
            }
            ExpressionKind::Block(statements, value) => self.scoped(|walk| {
                statements
                    .iter()
                    .for_each(|statement| walk.statement(statement));
                walk.expression(value);
            }),
            ExpressionKind::Binary(left, _, right)
            | ExpressionKind::Logical(left, _, right)
            | ExpressionKind::Index(left, right)
            | ExpressionKind::Cast(left, right)
            | ExpressionKind::StructMember(left, right) => {
                self.expression(left);
                self.expression(right);
            }
            ExpressionKind::Unary(_, inner)
            | ExpressionKind::Guard(_, inner)
            | ExpressionKind::NamedArgument(_, inner)
            | ExpressionKind::Member(inner, _) => self.expression(inner),
            ExpressionKind::Assignment(target, op, value) => {
                self.expression(target.expression());
                self.expression(value);
                let stored = op.binary_op().is_none().then_some(value.as_ref());
                self.assigns(target.expression(), stored);
            }
            // NOTE: the condition runs first but is walked after `then`, so
            // a resource the `then` branch replaces with a borrowed one
            // counts as borrowed in the condition too, and a function that
            // could keep it is refused. Walking the condition first is safe
            // only once a loop body is walked until its bindings settle: a
            // later pass of a loop does hand the condition what the branch
            // stored.
            ExpressionKind::Conditional(then, condition, else_, _) => {
                self.expression(then);
                self.expression(condition);
                else_.iter().for_each(|else_| self.expression(else_));
            }
            ExpressionKind::Range(start, end, _) => {
                self.expression(start);
                end.iter().for_each(|end| self.expression(end));
            }
            ExpressionKind::EnumValue(_, values)
            | ExpressionKind::List(values)
            | ExpressionKind::Tuple(values)
            | ExpressionKind::Set(values)
            | ExpressionKind::FormattedString(values, _) => {
                values.iter().for_each(|v| self.expression(v))
            }
            ExpressionKind::Array(values, size) => {
                values.iter().for_each(|value| self.expression(value));
                self.expression(size);
            }
            ExpressionKind::Map(entries) => entries.iter().for_each(|(key, value)| {
                self.expression(key);
                self.expression(value);
            }),
            ExpressionKind::Identifier(..) => self.reads(expr),
            ExpressionKind::Literal(_)
            | ExpressionKind::ImportPath(..)
            | ExpressionKind::Type(..)
            | ExpressionKind::GenericType(..)
            | ExpressionKind::TypeDeclaration(..)
            | ExpressionKind::Super => {}
        }
    }

    /// Records the body naming `name` other than as the callee of a direct
    /// call, where only the name is known (a closure's capture, a nested
    /// function's free name): a lendable parameter named so, itself or
    /// through one of [`Self::aliased`], escapes.
    fn names(&mut self, name: &str) {
        if self.lendable.contains_key(name) {
            self.escaped.insert(name.to_string());
        } else if let Some(parameter) = self.aliased.get(name) {
            self.escaped.insert(parameter.clone());
        }
    }

    /// Records the body reading the identifier `read` other than as the
    /// callee of a direct call: the lendable parameter it names, itself or
    /// through a `let` naming it ([`Self::lent_through`]), escapes.
    fn reads(&mut self, read: &Expression) {
        if let Some((parameter, _)) = self.lent_through(read) {
            self.escaped.insert(parameter);
        }
    }

    /// The lendable parameter, with its arity, a call through the
    /// identifier `read` calls: the parameter it spells where no binding of
    /// the scope walked shadows it, or the parameter the `let` it names,
    /// as name resolution found the read, is one of [`Self::aliases`] for.
    fn lent_through(&self, read: &Expression) -> Option<(String, usize)> {
        let ExpressionKind::Identifier(name, _) = &read.node else {
            return None;
        };
        if let Some(&arity) = self.lendable.get(name) {
            return Some((name.clone(), arity));
        }
        match self.facts.reads.get(&read.id)? {
            ReadBinding::Let(start) => self.aliases.get(start).cloned(),
            ReadBinding::Argument | ReadBinding::Local | ReadBinding::Module => None,
        }
    }

    /// The lendable parameter, with its arity, the declaration `decl`
    /// names when it is a `let` binding one name to the parameter or to
    /// one of [`Self::aliases`].
    fn aliased_parameter(&self, decl: &VariableDeclaration) -> Option<(String, usize)> {
        let is_let = decl.declaration_type == VariableDeclarationType::Immutable;
        if !is_let || decl.destructures() {
            return None;
        }
        self.lent_through(decl.initializer.as_deref()?)
    }

    /// Walks a lambda's body, whose parameters shadow the method's. A
    /// lendable parameter the lambda captures escapes: a call through it
    /// from the lambda's body follows the value's own convention.
    fn lambda(&mut self, lambda: &LambdaData) {
        for captured in collect_lambda_captures(lambda) {
            self.names(&captured);
        }
        self.scoped(|walk| {
            lambda
                .params
                .iter()
                .for_each(|param| walk.bind(&param.name, None));
            walk.statement(&lambda.body);
        });
    }

    /// Walks a `match`, each arm binding its patterns' names out of what
    /// the scrutinee is read out of.
    fn match_expression(&mut self, scrutinee: &Expression, branches: &[MatchBranch]) {
        self.expression(scrutinee);
        let origin = (self.facts.place).scrutinee_origin(scrutinee, &self.bindings, |_| false);
        for branch in branches {
            self.scoped(|walk| {
                let mut names = std::collections::HashSet::new();
                branch
                    .patterns
                    .iter()
                    .for_each(|pattern| collect_pattern_bindings(pattern, &mut names));
                names.iter().for_each(|name| {
                    walk.lendable.remove(name);
                    walk.aliased.remove(name);
                });
                walk.bindings.bind_arm(&names, &origin);
                branch.guard.iter().for_each(|guard| walk.expression(guard));
                walk.statement(&branch.body);
            });
        }
    }

    /// Walks a call: one through a lending parameter records each argument
    /// position it hands a borrowed place, and one handed a lending
    /// parameter records what the callee lends through it, and the method
    /// it is handed on to when the callee is one ([`Self::handed_on_to`]).
    fn call(&mut self, callee: &Expression, args: &[Expression]) {
        let through = self.lent_through(callee);
        if through.is_none() {
            self.expression(callee);
        }
        for (position, arg) in args.iter().enumerate() {
            match self.handed_on_to(callee, args, position) {
                Some((parameter, target)) => {
                    self.handed_on.entry(parameter).or_default().insert(target);
                }
                None => self.expression(arg),
            }
        }
        if let Some((parameter, _)) = &through {
            self.record_borrowed_arguments(parameter, args);
        }
        if let ExpressionKind::Identifier(name, _) = &callee.node {
            self.forget_taken_out(name, args);
        }
        for (position, arg) in args.iter().enumerate() {
            let Some((parameter, arity)) = self.lent_through(argument_value(arg)) else {
                continue;
            };
            for lent in self.handed_on_lends(callee, position, arity) {
                self.record(&parameter, lent, Lending::Always);
            }
        }
    }

    /// Records the runtime entry point `entry`, called with `args`, taking
    /// elements out of a collection ([`crate::runtime_effects::Removal`]):
    /// every element when it names none, else the one its index or key
    /// selects. A binding read out of an element taken out holds its own
    /// and is taken out of the collection. An index or key is the same as
    /// the one a binding was read at only when it is the same parameter or
    /// `let`; any other expression may select another element, so a binding
    /// read before stays borrowed. An entry point writing a collection and
    /// taking nothing out (a sort, a reverse) leaves every element where it
    /// was.
    fn forget_taken_out(&mut self, entry: &str, args: &[Expression]) {
        let Some(removal) = (self.facts.effects.get(entry)).and_then(|effect| effect.removes)
        else {
            return;
        };
        let argument = |at: usize| args.get(at).map(argument_value);
        let Some(container) = argument(removal.container).and_then(place_spelling) else {
            return;
        };
        let Some(selector) = removal.index else {
            self.bindings.forget_rooted_at(&container);
            let reads = self.element_reads.values_mut();
            reads
                .filter(|read| read.container == container)
                .for_each(|read| read.taken = true);
            return;
        };
        let Some(index) = argument(selector).and_then(|arg| parameter_named(arg, &self.fixed))
        else {
            return;
        };
        let taken: Vec<String> = (self.element_reads.iter_mut())
            .filter(|(_, read)| read.container == container && read.index == index)
            .map(|(name, read)| {
                read.taken = true;
                name.clone()
            })
            .collect();
        for name in taken {
            self.bindings.forget(&name);
        }
    }

    /// What reading `value` into a binding reads out of a place: an element
    /// at an index a parameter or a `let` carries.
    fn element_read(&self, value: &Expression) -> Option<ElementRead> {
        let ExpressionKind::Index(container, index) = &value.node else {
            return None;
        };
        Some(ElementRead {
            container: place_spelling(container)?,
            index: parameter_named(index, &self.fixed)?.to_string(),
            emptied: emptied_at(value, &self.params),
            taken: false,
        })
    }

    /// What the body returning `value` takes out of `self`: a binding read
    /// out of an element of it a runtime entry point has taken out, what a
    /// replacing call hands back of a place of it, the element a runtime
    /// entry point takes out of it and hands back, or what an emptying
    /// method called on a place of it hands back.
    fn taken_out(&self, value: &Expression) -> Option<Emptied> {
        if let ExpressionKind::Identifier(name, _) = &value.node {
            let read = self.element_reads.get(name)?;
            return read.emptied.clone().filter(|_| read.taken);
        }
        let ExpressionKind::Call(callee, args) = &value.node else {
            return None;
        };
        if let ExpressionKind::Identifier(function, _) = &callee.node {
            if let Some(&at) = self.facts.replacing.get(function) {
                return emptied_at(argument_value(args.get(at)?), &self.params);
            }
            return self.element_handed_back_by(function, args);
        }
        let ExpressionKind::Member(receiver, method) = &callee.node else {
            return None;
        };
        let ExpressionKind::Identifier(method, _) = &method.node else {
            return None;
        };
        self.emptied_through(receiver, method, args)
    }

    /// What the runtime entry point `entry`, called with `args`, hands back
    /// of `self`: the element at the index a parameter carries, when the
    /// entry point takes that element out of the receiver and returns it.
    fn element_handed_back_by(&self, entry: &str, args: &[Expression]) -> Option<Emptied> {
        let effect = self.facts.effects.get(entry)?;
        let removal = effect.removes.filter(|_| effect.returns_element_value())?;
        let container = argument_value(args.get(removal.container)?);
        let index = argument_value(args.get(removal.index?)?);
        let index =
            parameter_named(index, &self.params).filter(|_| is_rooted_at_receiver(container))?;
        Some(Emptied::Element {
            index: index.to_string(),
        })
    }

    /// What the call of `method` on `receiver` with `args` takes out of
    /// `self`, when the method empties its receiver and `receiver` is a
    /// place of `self`.
    fn emptied_through(
        &self,
        receiver: &Expression,
        method: &str,
        args: &[Expression],
    ) -> Option<Emptied> {
        let place = &self.facts.place;
        let ty = place.types.get(&receiver.id)?;
        let type_name = if let TypeKind::Option(_) = ty.kind {
            self.facts.optional
        } else {
            receiver_type_name(ty)
        }?;
        let (owner, info) = declaration_reached(place.type_definitions, type_name, method)?;
        match emptied_by(place.emptying, (owner, method), info)? {
            Emptied::Receiver => emptied_at(receiver, &self.params),
            Emptied::Element { index } => {
                let at = (info.params.iter()).position(|(name, _)| name == index)?;
                let index = parameter_named(argument_value(args.get(at)?), &self.params)?;
                is_rooted_at_receiver(receiver).then(|| Emptied::Element {
                    index: index.to_string(),
                })
            }
            Emptied::Field { .. } => None,
        }
    }

    /// Records each position of a call through the lending parameter
    /// `parameter` that `args` hands a value borrowed from a place.
    fn record_borrowed_arguments(&mut self, parameter: &str, args: &[Expression]) {
        for (position, arg) in args.iter().enumerate() {
            let place = (self.facts.place).borrowed_place(argument_value(arg), &self.bindings);
            if let Some(place) = place {
                self.record(parameter, position, lending_of(&place));
            }
        }
    }

    /// The argument positions of a function value, taking `arity`
    /// arguments, that the call to `callee` handing it at `position` lends:
    /// those a method's lending parameter there lends, or every one for a
    /// runtime entry point calling it with what its container holds.
    fn handed_on_lends(&self, callee: &Expression, position: usize, arity: usize) -> Vec<usize> {
        if let ExpressionKind::Identifier(name, _) = &callee.node {
            let calls_it = (self.facts.effects.get(name))
                .is_some_and(|effect| effect.closure_contract(position).is_some());
            return if calls_it {
                (0..arity).collect()
            } else {
                Vec::new()
            };
        }
        let Some((type_name, method)) = self.method_called(callee) else {
            return Vec::new();
        };
        (self
            .table
            .lending_at(&self.facts.place, (type_name, method))
            .into_iter())
        .filter(|parameter| parameter.position == position)
        .flat_map(|parameter| parameter.lent)
        .collect()
    }

    /// The type named by the receiver, and the method, a call to `callee`
    /// names when it calls a method.
    fn method_called<'e>(&self, callee: &'e Expression) -> Option<(&'w str, &'e str)> {
        let ExpressionKind::Member(receiver, method) = &callee.node else {
            return None;
        };
        let ExpressionKind::Identifier(method, _) = &method.node else {
            return None;
        };
        let type_name = (self.facts.place.types.get(&receiver.id)).and_then(receiver_type_name)?;
        Some((type_name, method))
    }

    /// The lendable parameter the argument at `position` of a call to
    /// `callee`, with `args`, hands on, with the method it is handed to: the
    /// parameter, or a `let` naming it, passed to a method by position in a
    /// call naming none of its arguments, so the position is the one the
    /// method declares. Whether the parameter lends there is the method's
    /// own run-time answer ([`LendingMethods::settled_at_run_time`]).
    fn handed_on_to(
        &self,
        callee: &Expression,
        args: &[Expression],
        position: usize,
    ) -> Option<(String, HandedOn)> {
        let is_named = |arg: &Expression| matches!(arg.node, ExpressionKind::NamedArgument(..));
        if args.iter().any(is_named) {
            return None;
        }
        let (parameter, _) = self.lent_through(args.get(position)?)?;
        let (receiver, method) = self.method_called(callee)?;
        let target = HandedOn {
            receiver: receiver.to_string(),
            method: method.to_string(),
            position,
        };
        Some((parameter, target))
    }
}

/// How a position handed the value read out of `place` lends.
fn lending_of(place: &BorrowedPlace) -> Lending {
    match place {
        BorrowedPlace::Returned {
            per_copy: Some(methods),
            ..
        } => Lending::WhereReturned(methods.clone()),
        BorrowedPlace::Payload { of, .. } => lending_of(of),
        BorrowedPlace::Returned { per_copy: None, .. }
        | BorrowedPlace::Optional { .. }
        | BorrowedPlace::Element { .. }
        | BorrowedPlace::LoopElement { .. }
        | BorrowedPlace::OutParameter { .. }
        | BorrowedPlace::RestoredReceiver => Lending::Always,
    }
}

/// How many arguments a call through a parameter of the written type `typ`
/// takes, when it is a function.
fn function_arity(typ: &Expression) -> Option<usize> {
    written_function(typ).map(|function| function.params.len())
}

/// The positions the written type `typ` declares `out`, when it is a
/// function's.
fn out_positions(typ: &Expression) -> BTreeSet<usize> {
    (written_function(typ).into_iter())
        .flat_map(|function| function.params.iter().enumerate())
        .filter(|(_, param)| param.is_out)
        .map(|(position, _)| position)
        .collect()
}

/// The function type `typ` writes, `None` when it writes another.
fn written_function(typ: &Expression) -> Option<&FunctionTypeData> {
    let ExpressionKind::Type(ty, _) = &typ.node else {
        return None;
    };
    let TypeKind::Function(function) = &ty.kind else {
        return None;
    };
    Some(function)
}

/// The value an argument passes: a named argument's value, or the argument.
fn argument_value(arg: &Expression) -> &Expression {
    if let ExpressionKind::NamedArgument(_, value) = &arg.node {
        return value;
    }
    arg
}
