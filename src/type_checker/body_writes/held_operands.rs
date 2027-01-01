// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Which operands lowering reads into a temporary the moment they are
//! evaluated.
//!
//! Operands are evaluated left to right, and each yields its value at the
//! moment it is evaluated. An operand that names a place — a binding, or a
//! field or an element reached from one — is lowered as that place, and the
//! place is read where the expression that evaluates it runs: a call after
//! every argument, an operator after its right side. A later operand that
//! writes the place in between would change the earlier value. Reading every
//! such place into a temporary would cost a copy in every call, so lowering
//! reads only the operands held here (`mir::lowering::sequencing`): a place
//! some later operand of the same sequence may write.
//!
//! A later operand may write an earlier one's place when it
//! - hands a binding the place is read through — its root, or a binding an
//!   index along it names — to an `out` parameter, of the same call or of a
//!   call inside it,
//! - assigns such a binding, or through it,
//! - calls a method that writes such a binding's collection receiver, or
//!   hands the binding to a runtime entry point that writes it in place, the
//!   writes [`super::ParameterWrites`] reads off a body, or
//! - runs a call other than an intrinsic or a variant constructor, an
//!   operator a class answers, or an assignment of any kind, when the place
//!   is reached through a value that may be shared by reference
//!   ([`crate::type_checker::reference_sharing`]): code that holds another
//!   reference to the object can write it. Such a place need not start at a
//!   binding: a field of a call's result, or of a conditional's, is one too.
//!
//! A call writes the operands it is handed to write when it runs, after
//! every operand is evaluated, so such a write reaches each other operand of
//! the same call, written before it or after it: `bump(out a, a)` with
//! `bump(xs out [int], ys [int])` holds the second `a`.
//!
//! An assignment evaluates its value first, then the indexes its target names,
//! then stores. Its value is held when one of those indexes may write the place
//! it names, or when the store itself changes that place
//! ([`super::stored_over`]): `n = n.kids[0]` releases the node the value is
//! read out of, and `x = next[x]` moves the index it is read at. The target's
//! indexes are never held against its value. A compound assignment `x op= y`
//! evaluates `y`, then its target's indexes, then reads the target and calls
//! the operator, and stores what the call makes: the call reads `y` before
//! the store, so the store holds nothing, and only a target index writing
//! `y`'s place does.
//!
//! The indexes along a written path — an assignment's target, a writing
//! method's receiver, an argument the call writes — run left to right before
//! the write, and each names the slot it held when it ran. They are a
//! sequence of their own: an index is held when a later index of the same
//! path may write it, so `a[j][bump(j)] = 4` stores into the row `j` named
//! before `bump` ran. Only the index is held, never a value along the path,
//! so the write still lands in the collection the path names.
//!
//! What a later operand runs in a closure it builds is not followed, since
//! a closure captures the values it reads; nor is a global a called function
//! writes, since only what the operands themselves name is followed.
//!
//! An operand the call it is passed to writes — an `out` argument, an
//! argument a runtime entry point writes in place, or the receiver of a
//! method that writes it — is the place itself and is never held. Nor is a
//! step of a path a call writes (a writing method's receiver, an argument a
//! runtime entry point writes in place) a sequence of its own: holding a
//! value along it would redirect the write into a copy; only the path's
//! indexes are, among themselves. A list,
//! set or map literal stores each element as it is evaluated, so it holds
//! nothing either.
//!
//! Each body is walked once. The walk lays every expression's records out
//! as a run of positions, so whether a run of later operands writes a
//! binding, runs code or assigns is a search in a list sorted by position:
//! every sequence costs its own operands, however deeply it nests.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use super::parameters::{is_written, writes_argument, writes_receiver};
use super::stored_over::store_reaches;
use super::ReceiverWrites;
use super::{
    argument_value, binding_name, unlabelled, BodyWrites, Extent, Mention, Recorded, Role,
};
use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::place_path::{path_links, path_root, PathLink};
use crate::ast::statement::Statement;
use crate::ast::types::Type;
use crate::error::syntax::Span;
use crate::type_checker::reference_sharing::{sharing, Sharing};
use crate::type_checker::{CalleeKind, TypeChecker};

/// The operands of every body of a program that lowering reads into a
/// temporary as they are evaluated.
#[derive(Debug, Default)]
pub struct HeldOperands {
    /// The id of each held operand, any named-argument label taken off.
    held: HashSet<usize>,
    /// The held operands of each function and closure body, by the id of
    /// the body's statement, outside any closure or function it declares.
    by_body: HashMap<usize, Vec<HeldOperand>>,
}

/// An operand lowering reads into a temporary as it is evaluated.
#[derive(Debug, Clone, Copy)]
pub struct HeldOperand {
    /// The operand's id, any named-argument label taken off.
    pub id: usize,
    pub span: Span,
}

impl HeldOperands {
    /// Whether lowering reads `operand` into a temporary the moment it is
    /// evaluated, because a later operand of the same sequence may write it.
    pub fn holds(&self, operand: &Expression) -> bool {
        !self.held.is_empty() && self.held.contains(&unlabelled(operand).id)
    }

    /// The operands of the function or closure body `body` that are held,
    /// outside any closure or function it declares.
    pub fn held_in(&self, body: &Statement) -> &[HeldOperand] {
        self.by_body.get(&body.id).map_or(&[], Vec::as_slice)
    }

    /// Records the held operands of the body `writes` walked.
    pub(super) fn record(&mut self, writes: &BodyWrites, checker: &TypeChecker) {
        if writes.sequences.is_empty() {
            return;
        }
        let index = WriteIndex::of(writes, checker);
        for sequence in &writes.sequences {
            if let Some(target) = assignment_target(sequence.expression) {
                self.path_indexes(target, sequence.owner, writes, &index, checker);
            }
            if !index.written_steps.contains(&address(sequence.expression)) {
                self.sequence(*sequence, writes, &index, checker);
            }
        }
        for written in &index.written_paths {
            self.path_indexes(written.expression, written.owner, writes, &index, checker);
        }
    }

    /// Holds each place operand of `sequence` a later operand may write,
    /// gathering what the later operands do from the last one leftwards.
    fn sequence(
        &mut self,
        sequence: Recorded,
        writes: &BodyWrites,
        index: &WriteIndex,
        checker: &TypeChecker,
    ) {
        let operands = SequenceOperand::of_sequence(sequence.expression, checker);
        let target = target_storing_an_operand(sequence.expression);
        self.operands(&operands, target, sequence.owner, writes, index, checker);
    }

    /// Holds each index along the written path `top` that a later index of
    /// the same path may write: the path's indexes run left to right, before
    /// the write, and each names the slot it held when it ran. The path
    /// itself is never held, so the write still lands where the path leads.
    fn path_indexes(
        &mut self,
        top: &Expression,
        owner: usize,
        writes: &BodyWrites,
        index: &WriteIndex,
        checker: &TypeChecker,
    ) {
        let (_, links) = path_links(top);
        let indexes: Vec<_> = (links.iter())
            .filter_map(|link| match link {
                PathLink::Index(_, index, _) => {
                    Some(SequenceOperand::of(Slot::Element(index), checker))
                }
                PathLink::Member(..) => None,
            })
            .collect();
        if indexes.len() > 1 {
            self.operands(&indexes, None, owner, writes, index, checker);
        }
    }

    /// Holds each place among `operands`, evaluated in order in the body
    /// `owner`, that a later one may write, or that the call they are handed
    /// to or the store into `target` writes.
    fn operands(
        &mut self,
        operands: &[SequenceOperand],
        target: Option<&Expression>,
        owner: usize,
        writes: &BodyWrites,
        index: &WriteIndex,
        checker: &TypeChecker,
    ) {
        let written_by_the_call = bindings_the_call_writes(operands);
        let mut later = Later::default();
        for (position, operand) in operands.iter().enumerate().rev() {
            if let Some(next) = operands.get(position + 1) {
                later.join(next, writes.extents.get(&address(next.value)), index);
            }
            let Some(path) = PlacePath::of(operand, checker) else {
                continue;
            };
            let written_when_called =
                (path.bindings.iter()).any(|name| written_by_the_call.contains(name));
            let written_by_the_store = target.is_some_and(|target| {
                store_reaches(target, operand.value, |holder| is_shared(checker, holder))
            });
            if written_when_called || written_by_the_store || later.may_write(&path, owner, index) {
                self.hold(operand.value, owner);
            }
        }
    }

    fn hold(&mut self, value: &Expression, owner: usize) {
        if self.held.insert(value.id) {
            (self.by_body.entry(owner).or_default()).push(HeldOperand {
                id: value.id,
                span: value.span,
            });
        }
    }
}

/// What the mentions and effects of one body do, by position, so a run of
/// positions is searched rather than walked.
struct WriteIndex<'b> {
    /// The positions of the mentions writing their binding, by the body
    /// they run in and the binding's name.
    writing: HashMap<(usize, &'b str), Vec<usize>>,
    /// The positions of the mentions an assignment targets, by body.
    assigned: HashMap<usize, Vec<usize>>,
    /// The positions of the effects that may run code, by body.
    running: HashMap<usize, Vec<usize>>,
    /// The position of each mention, by its expression's address.
    positions: HashMap<*const Expression, usize>,
    /// Every step of a path a call writes.
    written_steps: HashSet<*const Expression>,
    /// Every path a call writes, beyond the bare binding: a writing method's
    /// receiver, an argument the call writes.
    written_paths: Vec<Recorded<'b>>,
}

impl<'b> WriteIndex<'b> {
    fn of(writes: &BodyWrites<'b>, checker: &TypeChecker) -> Self {
        let mut index = Self {
            writing: HashMap::new(),
            assigned: HashMap::new(),
            running: HashMap::new(),
            positions: HashMap::new(),
            written_steps: HashSet::new(),
            written_paths: Vec::new(),
        };
        for (position, mention) in writes.mentions.iter().enumerate() {
            index.mention(position, mention, checker);
        }
        for (position, effect) in writes.effects.iter().enumerate() {
            if runs_code(checker, effect.expression) {
                index
                    .running
                    .entry(effect.owner)
                    .or_default()
                    .push(position);
            }
        }
        index
    }

    fn mention(&mut self, position: usize, mention: &Mention<'b>, checker: &TypeChecker) {
        self.positions.insert(address(mention.expression), position);
        if matches!(mention.role, Some(Role::Assigned { .. })) {
            self.assigned
                .entry(mention.owner)
                .or_default()
                .push(position);
        }
        if !is_written(checker, mention) {
            return;
        }
        (self
            .writing
            .entry((mention.owner, mention.name()))
            .or_default())
        .push(position);
        let top = match mention.role {
            Some(Role::Receiver { object, .. }) => object,
            Some(Role::Argument {
                arguments, index, ..
            }) => argument_value(&arguments[index]).0,
            Some(Role::Assigned { .. }) | None => return,
        };
        let (_, links) = path_links(top);
        (self.written_steps).extend(links.iter().map(|link| address(link.place())));
        if !links.is_empty() {
            self.written_paths.push(Recorded {
                expression: top,
                owner: mention.owner,
            });
        }
    }
}

/// What the operands after the one being judged do, gathered from the last
/// one leftwards.
#[derive(Default)]
struct Later<'b> {
    /// The bindings a later operand is handed to its call to write.
    written_by_call: HashSet<&'b str>,
    /// The mentions that are a later argument's own root: their role is in
    /// the sequence's own call, which `written_by_call` reads.
    own_roots: HashSet<usize>,
    /// The positions the later operands' mentions lie at.
    mentions: Option<Range<usize>>,
    /// The positions the later operands' effects lie at.
    effects: Option<Range<usize>>,
}

impl<'b> Later<'b> {
    /// Adds `operand`, whose records lie at `extent`, before the operands
    /// gathered so far.
    fn join(&mut self, operand: &SequenceOperand<'b>, extent: Option<&Extent>, index: &WriteIndex) {
        if operand.is_written_by_call {
            self.written_by_call
                .extend(binding_name(path_root(operand.value)));
        }
        let root = operand.argument_root.map(address);
        self.own_roots
            .extend(root.and_then(|root| index.positions.get(&root)));
        if let Some(extent) = extent {
            widen(&mut self.mentions, &extent.mentions);
            widen(&mut self.effects, &extent.effects);
        }
    }

    /// Whether the operands gathered may write the place `path` reads,
    /// judged in the body `owner`.
    fn may_write(&self, path: &PlacePath, owner: usize, index: &WriteIndex) -> bool {
        let mentions = self.mentions.clone().unwrap_or_default();
        let writes_binding = path.bindings.iter().any(|&name| {
            self.written_by_call.contains(name)
                || (index.writing.get(&(owner, name))).is_some_and(|positions| {
                    lying_in(positions, &mentions).any(|p| !self.own_roots.contains(&p))
                })
        });
        writes_binding
            || path.through_reference
                && (lies_in(index.running.get(&owner), self.effects.as_ref())
                    || lies_in(index.assigned.get(&owner), Some(&mentions)))
    }
}

/// The bindings a call writes through the operands it is handed to write.
/// The call writes them when it runs, after every operand is evaluated, so
/// they are written after each operand of the call, before or after them in
/// the order written: `bump(out a, a)` with `bump(xs out [int], ys [int])` must
/// still hand `ys` the list `a` held before the call.
fn bindings_the_call_writes<'e>(operands: &[SequenceOperand<'e>]) -> HashSet<&'e str> {
    (operands.iter())
        .filter(|operand| operand.is_written_by_call)
        .filter_map(|operand| binding_name(path_root(operand.value)))
        .collect()
}

/// The place `sequence` stores into once it has evaluated its operands, when it
/// is an assignment.
fn assignment_target(sequence: &Expression) -> Option<&Expression> {
    let ExpressionKind::Assignment(target, _, _) = &sequence.node else {
        return None;
    };
    Some(target.expression())
}

/// The place `sequence` stores its value into, when it is an assignment
/// storing that value: a plain one. A compound assignment stores the result
/// of its operator call, which reads the value before the store runs, so
/// the store never changes what the value reads: `i += xs[i]` holds no more
/// than `i = i + xs[i]` does.
fn target_storing_an_operand(sequence: &Expression) -> Option<&Expression> {
    let ExpressionKind::Assignment(target, op, value) = &sequence.node else {
        return None;
    };
    op.stored_operand(value).map(|_| target.expression())
}

/// Stretches `range` to start where `earlier` does, an operand evaluated
/// before every one it covers.
fn widen(range: &mut Option<Range<usize>>, earlier: &Range<usize>) {
    match range {
        Some(range) => range.start = earlier.start,
        None => *range = Some(earlier.clone()),
    }
}

/// The positions of the sorted `positions` that lie in `range`.
fn lying_in<'p>(positions: &'p [usize], range: &Range<usize>) -> impl Iterator<Item = usize> + 'p {
    let first = positions.partition_point(|&p| p < range.start);
    let end = range.end;
    positions[first..]
        .iter()
        .copied()
        .take_while(move |&p| p < end)
}

/// Whether any of the sorted `positions` lies in `range`.
fn lies_in(positions: Option<&Vec<usize>>, range: Option<&Range<usize>>) -> bool {
    match (positions, range) {
        (Some(positions), Some(range)) => lying_in(positions, range).next().is_some(),
        (Some(_) | None, Some(_) | None) => false,
    }
}

/// Where one operand of a sequence stands in it.
pub(super) enum Slot<'e> {
    /// The receiver `object` of a call of `method`.
    Receiver {
        object: &'e Expression,
        method: &'e Expression,
    },
    /// The argument written `index`th of a call of `callee`.
    Argument {
        callee: &'e Expression,
        arguments: &'e [Expression],
        index: usize,
    },
    /// An operator's side, an indexed value or its index, a range's bound,
    /// an element of an array, tuple or variant literal, an assignment's
    /// value.
    Element(&'e Expression),
    /// An index along the place an assignment writes, never held against the
    /// assignment's value. Among the path's own indexes it may be held, by the
    /// path's own sequence ([`HeldOperands::path_indexes`]).
    TargetIndex(&'e Expression),
}

/// The operands `sequence` evaluates, in order: a method call's receiver
/// before its arguments, an operator's left side before its right, an
/// indexed value before its index, a range's start before its end, an
/// assignment's value before the indexes of its target. Empty
/// when `sequence` evaluates no operands one after another — a list, set or
/// map literal among them, which stores each element as it is evaluated.
pub(super) fn sequence_slots(sequence: &Expression) -> Vec<Slot<'_>> {
    match &sequence.node {
        ExpressionKind::Call(callee, arguments) => {
            let receiver = if let ExpressionKind::Member(object, method) = &callee.node {
                Some(Slot::Receiver { object, method })
            } else {
                None
            };
            let arguments = (0..arguments.len()).map(|index| Slot::Argument {
                callee,
                arguments,
                index,
            });
            receiver.into_iter().chain(arguments).collect()
        }
        ExpressionKind::Binary(left, _, right) | ExpressionKind::Index(left, right) => {
            vec![Slot::Element(left), Slot::Element(right)]
        }
        ExpressionKind::Range(start, end, _) => std::iter::once(&**start)
            .chain(end.as_deref())
            .map(Slot::Element)
            .collect(),
        ExpressionKind::Assignment(target, _, value) => {
            let (_, steps) = path_links(target.expression());
            let indexes = steps.into_iter().filter_map(|step| match step {
                PathLink::Index(_, index, _) => Some(Slot::TargetIndex(index)),
                PathLink::Member(..) => None,
            });
            std::iter::once(Slot::Element(value))
                .chain(indexes)
                .collect()
        }
        ExpressionKind::Tuple(elements)
        | ExpressionKind::EnumValue(_, elements)
        | ExpressionKind::Array(elements, _) => elements.iter().map(Slot::Element).collect(),
        ExpressionKind::List(..)
        | ExpressionKind::Set(..)
        | ExpressionKind::Map(..)
        | ExpressionKind::Identifier(..)
        | ExpressionKind::Super
        | ExpressionKind::Member(..)
        | ExpressionKind::StructMember(..)
        | ExpressionKind::Logical(..)
        | ExpressionKind::FormattedString(..)
        | ExpressionKind::Unary(..)
        | ExpressionKind::Guard(..)
        | ExpressionKind::NamedArgument(..)
        | ExpressionKind::Cast(..)
        | ExpressionKind::Conditional(..)
        | ExpressionKind::Block(..)
        | ExpressionKind::Match(..)
        | ExpressionKind::Lambda(..)
        | ExpressionKind::Literal(_)
        | ExpressionKind::ImportPath(..)
        | ExpressionKind::Type(..)
        | ExpressionKind::GenericType(..)
        | ExpressionKind::TypeDeclaration(..) => Vec::new(),
    }
}

/// One operand of a sequence, in the order it is evaluated.
struct SequenceOperand<'e> {
    /// The expression evaluated, any named-argument label taken off.
    value: &'e Expression,
    /// Whether the call it is handed to writes it: an `out` argument, an
    /// argument a runtime entry point writes in place, or the receiver of a
    /// method that writes its receiver.
    is_written_by_call: bool,
    /// Whether the operand is an index of the place the sequence writes,
    /// never held against the sequence's other operands
    /// ([`Slot::TargetIndex`]).
    is_target_index: bool,
    /// For an argument, the root of the path it hands on, whose role is in
    /// the call the operand belongs to.
    argument_root: Option<&'e Expression>,
}

impl<'e> SequenceOperand<'e> {
    fn of_sequence(sequence: &'e Expression, checker: &TypeChecker) -> Vec<Self> {
        (sequence_slots(sequence).into_iter())
            .map(|slot| Self::of(slot, checker))
            .collect()
    }

    fn of(slot: Slot<'e>, checker: &TypeChecker) -> Self {
        match slot {
            Slot::Receiver { object, method } => Self {
                value: object,
                is_written_by_call: writes_receiver(
                    checker,
                    object,
                    method,
                    ReceiverWrites::may_write_block,
                ),
                is_target_index: false,
                argument_root: None,
            },
            Slot::Argument {
                callee,
                arguments,
                index,
            } => {
                let (handed, through_cast) = argument_value(&arguments[index]);
                Self {
                    value: unlabelled(&arguments[index]),
                    is_written_by_call: writes_argument(
                        checker,
                        callee,
                        arguments,
                        index,
                        through_cast,
                    ),
                    is_target_index: false,
                    argument_root: Some(path_root(handed)),
                }
            }
            Slot::Element(value) => Self {
                value: unlabelled(value),
                is_written_by_call: false,
                is_target_index: false,
                argument_root: None,
            },
            Slot::TargetIndex(index) => Self {
                value: index,
                is_written_by_call: false,
                is_target_index: true,
                argument_root: None,
            },
        }
    }
}

/// The bindings a place operand is read through, and whether it is reached
/// through a value that may be shared by reference.
#[derive(Default)]
struct PlacePath<'e> {
    /// The path's root, when a binding, and every binding an index along it
    /// names.
    bindings: Vec<&'e str>,
    /// Whether some value the path steps into may be a reference.
    through_reference: bool,
}

impl<'e> PlacePath<'e> {
    /// The path `operand` reads, when it is a place the evaluation of the
    /// sequence reads later; `None` for any other operand.
    fn of(operand: &SequenceOperand<'e>, checker: &TypeChecker) -> Option<Self> {
        if operand.is_written_by_call || operand.is_target_index {
            return None;
        }
        let mut path = Self::default();
        path.step(operand.value, checker).then_some(path)
    }

    /// Adds the bindings `expression` is read through; false when it is no
    /// place.
    fn step(&mut self, expression: &'e Expression, checker: &TypeChecker) -> bool {
        if let Some(name) = binding_name(expression) {
            self.bindings.push(name);
            return true;
        }
        if let ExpressionKind::Member(object, _) = &expression.node {
            return self.step_into(object, checker);
        }
        if let ExpressionKind::Index(object, index) = &expression.node {
            // An index that is itself a place is read with the element.
            self.step(index, checker);
            return self.step_into(object, checker);
        }
        // A value no binding holds is a place only once the path has
        // stepped through a reference into it: an object other code can
        // reach and write.
        self.through_reference
    }

    /// Steps into a field or an element of `object`.
    fn step_into(&mut self, object: &'e Expression, checker: &TypeChecker) -> bool {
        self.through_reference |= is_shared(checker, object);
        self.step(object, checker)
    }
}

/// Whether the call or operator `effect` may run code that writes an object
/// through a reference: any call but an intrinsic or a variant constructor,
/// and an operator the left operand's type may answer with a method.
fn runs_code(checker: &TypeChecker, effect: &Expression) -> bool {
    if let ExpressionKind::Binary(left, op, _) = &effect.node {
        return (checker.get_type(left.id))
            .is_some_and(|ty| checker.operator_may_run_method(ty, op));
    }
    let ExpressionKind::Call(callee, _) = &effect.node else {
        return false;
    };
    let is_pure = matches!(&callee.node, ExpressionKind::Identifier(..))
        && matches!(
            checker.callee_kind(callee.id),
            CalleeKind::Intrinsic | CalleeKind::VariantConstructor
        );
    !is_pure
}

/// Whether a value of `ty` may be a reference to an object other code can
/// write.
fn may_be_reference(checker: &TypeChecker, ty: &Type) -> bool {
    sharing(&ty.kind, checker.type_definitions()) != Sharing::Value
}

/// Whether the value of `expression` may be such a reference.
fn is_shared(checker: &TypeChecker, expression: &Expression) -> bool {
    (checker.get_type(expression.id)).is_some_and(|ty| may_be_reference(checker, ty))
}

fn address(expression: &Expression) -> *const Expression {
    expression
}
