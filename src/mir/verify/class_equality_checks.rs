// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The rule that an `equals` never reads its argument as a class the
//! argument may not be an instance of.
//!
//! A class may write `equals(other Self)` below a class whose `equals` takes
//! a wider class, and its body reads the argument as an instance of its own
//! class. A call that can run such a body on an argument held at a wider
//! class reads, when the argument is an instance of another class, fields
//! the argument does not have. So every such call must sit where only the
//! true edge of `same_class` of its receiver and argument reaches it: the
//! two are then instances of one class, the class whose body runs, and every
//! `equals` a class runs reads its argument as that class or one it extends.
//!
//! What each class's `equals` reads its argument as comes from the type
//! table alone ([`EqualityParameters`]): the body the class resolves
//! ([`resolve_method_source`]) and the class its one parameter names, a
//! trait's `Self` standing for the class the body is compiled for. A direct
//! call runs the body its symbol's class resolves; a call through the
//! `equals` slot runs the body of any class at or below the receiver's
//! static class. Nothing is read from the pass that lowered the comparison.
//!
//! A value the call passes in place of a compared one — `copy = x` after
//! the comparison, the copy then passed — is followed back to it, provided
//! the copy is written once on the way and neither compared value is written
//! between the comparison and the call. A call whose receiver's class cannot
//! be read is refused: which body it runs cannot be told. A call on a
//! receiver held at a type parameter sits in a body shared by every
//! instantiation, run only on instances built at open arguments, which no
//! running body builds ([`is_open_parameter`]); it is not judged.

use std::collections::HashMap;

use super::{local_display_name, VerificationViolation};
use crate::ast::types::{is_trait_self, BuiltinCollectionKind, Type, TypeKind, EQUALS_METHOD_NAME};
use crate::mir::analysis::dominators::DominatorTree;
use crate::mir::analysis::loops::predecessors;
use crate::mir::dispatch::VtableLayout;
use crate::mir::place_type::PlaceTypes;
use crate::mir::rvalue::Rvalue;
use crate::mir::statement::StatementKind;
use crate::mir::{
    BasicBlock, Body, Discriminant, Local, Operand, Place, Statement, TerminatorKind,
};
use crate::type_checker::context::{
    class_implements_trait, class_is_or_extends, resolve_method_source, MethodSource,
    TypeDefinition,
};

type TypeDefinitions = HashMap<String, TypeDefinition>;

/// How many copies of a compared value are followed back to it.
const COPY_CHAIN_LIMIT: usize = 8;

/// Every call in `body` that can run an `equals` reading its argument as a
/// class narrower than the one the argument is held at, where no runtime
/// class comparison of its receiver and argument guards it, and every call
/// of an `equals` whose receiver's class cannot be read.
pub fn verify_class_equality_checks(
    body: &Body,
    parameters: &EqualityParameters,
    layout: &VtableLayout,
) -> Vec<VerificationViolation> {
    let calls = equality_calls(body, layout);
    if calls.is_empty() {
        return Vec::new();
    }
    let types = PlaceTypes::of(body);
    let guards = ClassChecks::of(body);
    (calls.iter())
        .filter_map(|call| match parameters.judge(&types, call) {
            Judgement::Safe => None,
            Judgement::Unreadable(local, message) => Some((local, message)),
            Judgement::Unchecked(places, message) => {
                (!guards.guards(call.block, places)).then_some((places.0.local, message))
            }
        })
        .map(|(local, message)| VerificationViolation {
            local,
            local_name: local_display_name(body, local),
            message,
        })
        .collect()
}

/// The class each class's `equals` reads its argument as, read from the
/// type table: the one answer the rule judges every call of an `equals` by.
pub struct EqualityParameters<'d> {
    definitions: &'d TypeDefinitions,
    read_as: HashMap<&'d str, &'d str>,
}

impl<'d> EqualityParameters<'d> {
    /// What the `equals` of every class of `definitions` reads its argument
    /// as, for each class running an instance `equals` whose first parameter
    /// is a class.
    pub fn of(definitions: &'d TypeDefinitions) -> Self {
        let read_as = (definitions.iter())
            .filter_map(|(name, definition)| match definition {
                TypeDefinition::Class(_) => Some((name.as_str(), read_as(name, definitions)?)),
                TypeDefinition::Struct(_)
                | TypeDefinition::Enum(_)
                | TypeDefinition::Trait(_)
                | TypeDefinition::Generic(_)
                | TypeDefinition::Alias(_) => None,
            })
            .collect();
        Self {
            definitions,
            read_as,
        }
    }

    /// Whether `call` needs a runtime class comparison before it runs, and
    /// which two places it must compare.
    fn judge<'b>(&self, types: &PlaceTypes, call: &EqualityCall<'b>) -> Judgement<'b> {
        let read_as = match self.bodies_run(types, call) {
            Ok(read_as) => read_as,
            Err(judgement) => return judgement,
        };
        let Some(argument) = call.args.get(1) else {
            return Judgement::Safe;
        };
        if read_as.is_empty() || self.is_held_within(types, argument, &read_as) {
            return Judgement::Safe;
        }
        let receiver = call.args.first().and_then(Operand::place);
        let (Some(receiver), Some(argument)) = (receiver, argument.place()) else {
            let local = receiver.map_or(Local(0), |receiver| receiver.local);
            let message = format!(
                "`equals` reading its argument as `{}` is called with an operand held in no \
                 place, which no runtime class comparison can guard",
                read_as.join("`, `")
            );
            return Judgement::Unreadable(local, message);
        };
        let held_at = types.declared(argument).map(|ty| ty.kind.to_string());
        let message = format!(
            "`equals` on {receiver} may run a body reading its argument {argument} as `{}`, but \
             {argument} is held at `{}` and no `same_class` of {receiver} and {argument} guards \
             the call: an argument of another runtime class would be read past its fields",
            read_as.join("`, `"),
            held_at.as_deref().unwrap_or("an unreadable type"),
        );
        Judgement::Unchecked((receiver, argument), message)
    }

    /// What every body `call` may run reads its argument as, or the
    /// judgement of a call whose receiver's class cannot be read.
    fn bodies_run<'b>(
        &self,
        types: &PlaceTypes,
        call: &EqualityCall<'b>,
    ) -> Result<Vec<&'d str>, Judgement<'b>> {
        match call.callee {
            Callee::Body(owner) => Ok(self.read_as.get(owner).copied().into_iter().collect()),
            Callee::Slot => {
                let receiver = call.args.first().and_then(Operand::place);
                let ty = receiver.and_then(|receiver| types.declared(receiver));
                if ty.as_ref().is_some_and(|ty| is_open_parameter(&ty.kind)) {
                    return Ok(Vec::new());
                }
                let held_at = (ty.as_ref())
                    .and_then(|ty| held_class(&ty.kind))
                    .and_then(|name| self.definitions.get_key_value(name));
                held_at
                    .and_then(|(name, definition)| self.below(name, definition))
                    .ok_or_else(|| unreadable_receiver(receiver, ty.as_ref()))
            }
        }
    }

    /// What the `equals` of every class an instance held at `name` may be
    /// reads its argument as; `None` when `name` is neither class nor trait.
    fn below(&self, name: &str, definition: &TypeDefinition) -> Option<Vec<&'d str>> {
        let is_below: &dyn Fn(&str) -> bool = match definition {
            TypeDefinition::Class(_) => &|class| class_is_or_extends(class, name, self.definitions),
            TypeDefinition::Trait(_) => {
                &|class| class_implements_trait(class, name, self.definitions)
            }
            TypeDefinition::Struct(_)
            | TypeDefinition::Enum(_)
            | TypeDefinition::Generic(_)
            | TypeDefinition::Alias(_) => return None,
        };
        let mut read_as: Vec<&str> = (self.read_as.iter())
            .filter(|&(&class, _)| self.is_instantiable(class) && is_below(class))
            .map(|(_, &parameter)| parameter)
            .collect();
        read_as.sort_unstable();
        read_as.dedup();
        Some(read_as)
    }

    /// Whether the class `class` has instances of its own.
    fn is_instantiable(&self, class: &str) -> bool {
        matches!(self.definitions.get(class), Some(TypeDefinition::Class(definition)) if !definition.is_abstract)
    }

    /// Whether `argument` is held at a class that is, or extends, every
    /// class in `read_as`.
    fn is_held_within(&self, types: &PlaceTypes, argument: &Operand, read_as: &[&str]) -> bool {
        let held_at = argument.place().and_then(|place| types.declared(place));
        let Some(class) = held_at.as_ref().and_then(|ty| held_class(&ty.kind)) else {
            return false;
        };
        (read_as.iter()).all(|parameter| class_is_or_extends(class, parameter, self.definitions))
    }
}

/// The class the `equals` the class `class` runs reads its argument as:
/// the class its first parameter names, a trait's `Self` standing for the
/// class the body is compiled for. `None` when the class runs no instance
/// `equals` or its first parameter is no class.
fn read_as<'d>(class: &'d str, definitions: &'d TypeDefinitions) -> Option<&'d str> {
    let (owner, info) = match resolve_method_source(definitions, class, EQUALS_METHOD_NAME)? {
        MethodSource::Declared { class, info } => (class, info),
        MethodSource::Default(default) => (default.owner(class), default.info),
        MethodSource::AbstractOnly { .. } => return None,
    };
    let (_, parameter) = info.params.first().filter(|_| !info.is_static)?;
    if is_trait_self(&parameter.kind) {
        return Some(owner);
    }
    let (name, definition) = definitions.get_key_value(held_class(&parameter.kind)?)?;
    matches!(definition, TypeDefinition::Class(_)).then_some(name.as_str())
}

/// Whether a value of `kind` is held at a type parameter no instantiation
/// binds: the receiver of a call in a body shared by every instantiation.
/// No class instance reaches such a call. The only shared bodies are a
/// built-in collection's, and a class argument gets a body of its own for
/// each, since it is represented unlike the open parameter's uncounted word
/// (`represents_an_argument_differently` in
/// `crate::mir::lowering::method_dispatch`), except a body the runtime
/// settles, which calls no method on a value of a type parameter.
fn is_open_parameter(kind: &TypeKind) -> bool {
    matches!(kind, TypeKind::Generic(..))
}

/// The name of the type a value of `kind` is an instance of, when that is a
/// declared type: a class, trait or built-in collection.
fn held_class(kind: &TypeKind) -> Option<&str> {
    if let TypeKind::Custom(name, _) = kind {
        return Some(name);
    }
    kind.as_builtin_collection()
        .map(BuiltinCollectionKind::name)
}

/// The judgement of a call through the `equals` slot on `receiver`, held at
/// `ty`, which names no class or trait.
fn unreadable_receiver<'b>(receiver: Option<&Place>, ty: Option<&Type>) -> Judgement<'b> {
    let shown = receiver.map_or_else(
        || "an operand held in no place".to_string(),
        Place::to_string,
    );
    let held_at = ty.map_or_else(
        || "an unreadable type".to_string(),
        |ty| format!("`{}`", ty.kind),
    );
    Judgement::Unreadable(
        receiver.map_or(Local(0), |receiver| receiver.local),
        format!(
            "`equals` is called through its vtable slot on {shown}, held at {held_at}, which \
             names no class or trait: which `equals` runs, and what it reads its argument as, \
             cannot be told"
        ),
    )
}

/// What the rule finds of one call of an `equals`.
enum Judgement<'b> {
    /// Every body the call may run reads its argument as a class it is held
    /// at or below.
    Safe,
    /// A body the call may run reads its argument as a narrower class: the
    /// call needs a runtime class comparison of the two places.
    Unchecked((&'b Place, &'b Place), String),
    /// Which body the call runs cannot be told.
    Unreadable(Local, String),
}

/// One call of a method named `equals`: the block it ends, what it calls,
/// and the operands it passes, the receiver first.
struct EqualityCall<'b> {
    block: BasicBlock,
    callee: Callee<'b>,
    args: &'b [Operand],
}

/// The body a call of an `equals` runs.
enum Callee<'b> {
    /// The `equals` the type named resolves: a direct call.
    Body(&'b str),
    /// The `equals` of the receiver's runtime class: a call through its
    /// vtable slot.
    Slot,
}

/// Every call in `body` of a method named `equals`, direct or through the
/// slot `layout` numbers for one.
fn equality_calls<'b>(body: &'b Body, layout: &VtableLayout) -> Vec<EqualityCall<'b>> {
    (body.basic_blocks.iter().enumerate())
        .filter_map(|(index, block)| {
            let (callee, args) = match &block.terminator.as_ref()?.kind {
                TerminatorKind::Call { func, args, .. } => {
                    let (owner, method) = func.called_symbol()?.method_owner()?;
                    (method == EQUALS_METHOD_NAME).then_some((Callee::Body(owner), args))?
                }
                TerminatorKind::VirtualCall {
                    vtable_slot, args, ..
                } => {
                    let (_, method) = layout.key(*vtable_slot)?;
                    (method == EQUALS_METHOD_NAME).then_some((Callee::Slot, args))?
                }
                TerminatorKind::GpuLaunch { .. }
                | TerminatorKind::Goto { .. }
                | TerminatorKind::SwitchInt { .. }
                | TerminatorKind::Return
                | TerminatorKind::Unreachable => return None,
            };
            Some(EqualityCall {
                block: BasicBlock(index),
                callee,
                args,
            })
        })
        .collect()
}

/// The runtime class comparisons of one body, each with the block only its
/// true edge enters, collected once and asked of every call.
struct ClassChecks<'b> {
    body: &'b Body,
    dominators: DominatorTree,
    predecessors: Vec<Vec<usize>>,
    checks: Vec<ClassCheck<'b>>,
}

/// A switch on `same_class(left, right)` whose true edge alone enters
/// `on_true`.
struct ClassCheck<'b> {
    on_true: BasicBlock,
    compared: (&'b Place, &'b Place),
}

impl<'b> ClassChecks<'b> {
    fn of(body: &'b Body) -> Self {
        let predecessors = predecessors(body);
        let checks = (body.basic_blocks.iter())
            .filter_map(|block| {
                let TerminatorKind::SwitchInt {
                    discr: Operand::Copy(verdict) | Operand::Move(verdict),
                    targets,
                    otherwise,
                } = &block.terminator.as_ref()?.kind
                else {
                    return None;
                };
                let &(_, on_true) = (targets.iter()).find(|(value, target)| {
                    *value == Discriminant::bool_true() && target != otherwise
                })?;
                let is_only_entry = predecessors
                    .get(on_true.0)
                    .is_some_and(|from| from.len() == 1);
                let compared = same_class_verdict(&block.statements, verdict)?;
                is_only_entry.then_some(ClassCheck { on_true, compared })
            })
            .collect();
        Self {
            body,
            dominators: DominatorTree::compute(body),
            predecessors,
            checks,
        }
    }

    /// Whether a runtime class comparison of `receiver` and `argument`, in
    /// either order, guards the call ending `call_block`.
    fn guards(&self, call_block: BasicBlock, (receiver, argument): (&Place, &Place)) -> bool {
        (self.checks.iter()).any(|check| {
            if !self.dominators.dominates(check.on_true, call_block) {
                return false;
            }
            let path = Path::between(self, check.on_true, call_block);
            let (left, right) = check.compared;
            let is_unwritten = !path.writes(left.local) && !path.writes(right.local);
            let sources = (path.source(receiver, 0), path.source(argument, 0));
            is_unwritten
                && matches!(sources, (Some(r), Some(a)) if (r, a) == (left, right) || (a, r) == (left, right))
        })
    }
}

/// The places `same_class` compares, when the last write of `verdict` among
/// `statements` is one and neither place is written after it.
fn same_class_verdict<'b>(
    statements: &'b [Statement],
    verdict: &Place,
) -> Option<(&'b Place, &'b Place)> {
    let position = statements
        .iter()
        .rposition(|statement| statement.written_place() == Some(verdict))?;
    let (Some(statement), after) = (statements.get(position), statements.get(position + 1..)?)
    else {
        return None;
    };
    let (StatementKind::Assign(_, Rvalue::SameClass(left, right))
    | StatementKind::Reassign(_, Rvalue::SameClass(left, right))) = &statement.kind
    else {
        return None;
    };
    let is_unwritten = (after.iter()).all(|statement| {
        !ends_or_writes(statement, left.local) && !ends_or_writes(statement, right.local)
    });
    is_unwritten.then_some((left, right))
}

/// Whether `statement` writes the local `local`, or any part of it, or ends
/// its storage.
fn ends_or_writes(statement: &Statement, local: Local) -> bool {
    match &statement.kind {
        StatementKind::Assign(place, _) | StatementKind::Reassign(place, _) => place.local == local,
        StatementKind::StorageDead(place, _) | StatementKind::Dealloc(place) => {
            place.local == local
        }
        StatementKind::StorageLive(_)
        | StatementKind::IncRef(_)
        | StatementKind::DecRef(_)
        | StatementKind::ReadHeader(_)
        | StatementKind::Nop => false,
    }
}

/// The blocks a run passes from the true edge of a comparison to a call it
/// dominates: every block the comparison's target dominates from which the
/// call is reached without leaving them, by block index.
struct Path<'a, 'b> {
    checks: &'a ClassChecks<'b>,
    call_block: BasicBlock,
    blocks: Vec<usize>,
}

impl<'a, 'b> Path<'a, 'b> {
    fn between(checks: &'a ClassChecks<'b>, on_true: BasicBlock, call_block: BasicBlock) -> Self {
        let mut seen = vec![false; checks.body.basic_blocks.len()];
        let mut pending = vec![call_block.0];
        let mut blocks = Vec::new();
        while let Some(block) = pending.pop() {
            let is_inside = checks.dominators.dominates(on_true, BasicBlock(block));
            if !is_inside || seen.get(block) != Some(&false) {
                continue;
            }
            seen[block] = true;
            blocks.push(block);
            if block != on_true.0 {
                pending.extend(checks.predecessors.get(block).into_iter().flatten());
            }
        }
        Self {
            checks,
            call_block,
            blocks,
        }
    }

    /// Every statement on the path writing `local` or ending it, and every
    /// call on it storing into `local`, as the statement or `None`.
    fn writes_of(
        &self,
        local: Local,
    ) -> impl Iterator<Item = Option<(BasicBlock, &'b Statement)>> + '_ {
        let basic_blocks = &self.checks.body.basic_blocks;
        (self.blocks.iter()).flat_map(move |&index| {
            let block = basic_blocks.get(index);
            let statements = (block.into_iter())
                .flat_map(|block| &block.statements)
                .filter(move |statement| ends_or_writes(statement, local))
                .map(move |statement| Some((BasicBlock(index), statement)));
            let stores = (block
                .and_then(|block| block.terminator.as_ref())
                .into_iter())
            .flat_map(|terminator| terminator.written_places())
            .filter(move |place| place.local == local)
            .map(|_| None);
            statements.chain(stores)
        })
    }

    fn writes(&self, local: Local) -> bool {
        self.writes_of(local).next().is_some()
    }

    /// The compared value `place` holds at the call: the place itself when
    /// the path does not write it, else the value a copy written once on the
    /// path, before the call on every run, reads. `None` when it cannot be
    /// told.
    fn source(&self, place: &'b Place, depth: usize) -> Option<&'b Place> {
        let mut writes = self.writes_of(place.local);
        let Some(first) = writes.next() else {
            return Some(place);
        };
        let (Some((block, statement)), None) = (first, writes.next()) else {
            return None;
        };
        let (StatementKind::Assign(
            written,
            Rvalue::Use(Operand::Copy(read) | Operand::Move(read)),
        )
        | StatementKind::Reassign(
            written,
            Rvalue::Use(Operand::Copy(read) | Operand::Move(read)),
        )) = &statement.kind
        else {
            return None;
        };
        let is_whole_copy = written == place && place.projection.is_empty();
        let precedes_call = self.checks.dominators.dominates(block, self.call_block);
        (is_whole_copy && precedes_call && depth < COPY_CHAIN_LIMIT)
            .then(|| self.source(read, depth + 1))
            .flatten()
    }
}
