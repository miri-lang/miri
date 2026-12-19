// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The place each `for` loop's bindings name.
//!
//! A loop by position over a list or an array held in a place binds its
//! element binding to the element slot the loop is at: in `for e in es`,
//! `e` is `es[i]`. A loop over a map held in a place binds its value binding
//! to the entry under the key it is at: in `for k, v in m`, `v` is `m[k]`.
//! A key, a set element, a slot of a tuple, the position a loop counts, and
//! whatever a loop over a value that is no place hands out — a call's
//! result, an `Indexed` class's `element_at`, an iterator's `next` — are
//! values of their own, which no write reaches back from.
//!
//! The place a loop walks is read off its iterable as `writable_place` reads
//! a written path, without reporting anything: the binding it starts at, of
//! whatever kind, and the field and element steps taken from it. When that
//! binding is itself a loop's binding, the place nests in the outer loop's:
//! in `for row in grid: for cell in row`, `cell` is `grid[i][j]`
//! ([`LoopPlaces::resolve`]). Each loop's place is recorded against the
//! `for` statement, decided once as the statement is checked.

use std::collections::HashMap;

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::place_path::path_links;
use crate::ast::statement::BindingResidency;
use crate::ast::types::{BuiltinCollectionKind, Type};
use crate::type_checker::context::{Context, ForVariable, LoopVariable, SymbolInfo};
use crate::type_checker::iteration_plan::{IterationPlan, PositionalAccess};
use crate::type_checker::use_after_move::walked_value;
use crate::type_checker::writable_places::{
    binding_writability, ImmutableBinding, PlaceStep, Refusal, WritableBinding,
};
use crate::type_checker::TypeChecker;

/// The place every `for` statement of a program walks, by statement id.
#[derive(Debug, Default)]
pub struct LoopPlaces {
    places: HashMap<usize, LoopPlace>,
}

/// What the bindings of one `for` loop name.
#[derive(Debug, Clone, PartialEq)]
pub enum LoopPlace {
    /// A loop by position over the list or array this place names: the
    /// element binding is the element slot the loop is at.
    Addressable(IteratedPlace),
    /// A loop over the map this place names: the value binding is the entry
    /// under the key the loop is at.
    MapValue(IteratedPlace),
    /// No binding of the loop is a place, for this reason.
    NotAddressable(NotAddressable),
}

/// The place a loop walks: the binding it starts at and the steps taken
/// from it, the step nearest the root first.
#[derive(Debug, Clone, PartialEq)]
pub struct IteratedPlace {
    pub root: IteratedRoot,
    pub steps: Vec<PlaceStep>,
}

/// The binding a place a loop walks starts at.
#[derive(Debug, Clone, PartialEq)]
pub struct IteratedRoot {
    /// The binding's name, `self` for a method's receiver.
    pub name: String,
    pub kind: RootKind,
    /// The id of the identifier expression naming the binding.
    pub expression: usize,
}

/// What kind of binding a place a loop walks starts at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootKind {
    /// A `var` the scope owns.
    Var,
    /// An `out` parameter.
    OutParameter,
    /// A method's own receiver.
    Receiver,
    /// A binding declared with `let`, or bound by a pattern.
    Let,
    /// A parameter the caller lends.
    LentParameter,
    /// A constant.
    Constant,
    /// A binding an enclosing loop declares, whose own place this one
    /// nests in.
    LoopVariable(ForVariable),
}

/// Why a loop's binding names no place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotAddressable {
    /// The loop walks values computed as it goes, held in no binding and
    /// no path of fields and elements from one: a literal, a call's
    /// result, a range, an entry of a map.
    Expression,
    /// The loop walks an `Indexed` class, which hands out each element
    /// through `element_at`.
    IndexedClass,
    /// The loop walks the iterator its value hands out.
    Iterator,
    /// The loop walks a set, whose elements are never written in place.
    SetElement,
    /// The binding is a map loop's key, which is never written in place.
    MapKey,
    /// The loop walks a tuple, whose slots are fixed when it is built.
    TupleSlot,
    /// The binding is the position a loop by position counts.
    Position,
    /// The loop runs in device code, or walks a binding held in device
    /// memory from the host.
    Device,
}

/// The place a loop binding names, followed through every enclosing loop
/// over a loop binding to the binding the outermost loop walks.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedPlace {
    /// The binding the place starts at; never a loop's binding.
    pub root: IteratedRoot,
    /// Every step from the root, an element or entry step for each loop.
    pub steps: Vec<PlaceStep>,
    /// The loop variables the place goes through, outermost first.
    pub loops: Vec<ForVariable>,
}

impl LoopPlaces {
    /// Records the place the `for` statement `statement` walks.
    pub(crate) fn record(&mut self, statement: usize, place: LoopPlace) {
        self.places.insert(statement, place);
    }

    /// The place the `for` statement `statement` walks.
    pub fn place(&self, statement: usize) -> Option<&LoopPlace> {
        self.places.get(&statement)
    }

    /// The place the loop variable `variable` is, with the step from the
    /// walked place to it, or why it is none.
    pub fn binding(
        &self,
        variable: ForVariable,
    ) -> Result<(&IteratedPlace, PlaceStep), NotAddressable> {
        let Some(place) = self.place(variable.statement) else {
            return Err(NotAddressable::Expression);
        };
        match (place, variable.position) {
            (LoopPlace::Addressable(walked), 0) => Ok((walked, PlaceStep::Element)),
            (LoopPlace::Addressable(_), _) => Err(NotAddressable::Position),
            (LoopPlace::MapValue(walked), 1) => Ok((walked, PlaceStep::Entry)),
            (LoopPlace::MapValue(_), _) => Err(NotAddressable::MapKey),
            (LoopPlace::NotAddressable(reason), _) => Err(*reason),
        }
    }

    /// The place the loop variable `variable` is, nested in the place of
    /// each enclosing loop whose binding the walked place starts at; `None`
    /// when it or an enclosing loop's binding is no place.
    pub fn resolve(&self, variable: ForVariable) -> Option<ResolvedPlace> {
        let (walked, step) = self.binding(variable).ok()?;
        let mut resolved = match walked.root.kind {
            RootKind::LoopVariable(outer) => {
                let mut resolved = self.resolve(outer)?;
                resolved.steps.extend_from_slice(&walked.steps);
                resolved
            }
            RootKind::Var
            | RootKind::OutParameter
            | RootKind::Receiver
            | RootKind::Let
            | RootKind::LentParameter
            | RootKind::Constant => ResolvedPlace {
                root: walked.root.clone(),
                steps: walked.steps.clone(),
                loops: Vec::new(),
            },
        };
        resolved.steps.push(step);
        resolved.loops.push(variable);
        Some(resolved)
    }
}

impl TypeChecker {
    /// The place the bindings of a `for` loop over `iterable`, of type
    /// `iterable_type` and walked by `plan`, name, decided without reporting
    /// anything.
    pub(crate) fn loop_place(
        &self,
        iterable: &Expression,
        iterable_type: &Type,
        plan: Option<&IterationPlan>,
        context: &Context,
    ) -> LoopPlace {
        if context.is_device_code() {
            return LoopPlace::NotAddressable(NotAddressable::Device);
        }
        let place = |kind: fn(IteratedPlace) -> LoopPlace| {
            (self.iterated_place(iterable, context)).map_or_else(LoopPlace::NotAddressable, kind)
        };
        if iterable_type.kind.is_tuple() {
            return LoopPlace::NotAddressable(NotAddressable::TupleSlot);
        }
        match (iterable_type.kind.as_builtin_collection(), plan) {
            (Some(BuiltinCollectionKind::List | BuiltinCollectionKind::Array), _) => {
                place(LoopPlace::Addressable)
            }
            (Some(BuiltinCollectionKind::Map), _) => place(LoopPlace::MapValue),
            (Some(BuiltinCollectionKind::Set), _) => {
                LoopPlace::NotAddressable(NotAddressable::SetElement)
            }
            (None, Some(IterationPlan::Indexed(PositionalAccess::Methods { .. }))) => {
                LoopPlace::NotAddressable(NotAddressable::IndexedClass)
            }
            (None, Some(IterationPlan::Protocol(_))) => {
                LoopPlace::NotAddressable(NotAddressable::Iterator)
            }
            (None, Some(IterationPlan::Indexed(PositionalAccess::Language)) | None) => {
                LoopPlace::NotAddressable(NotAddressable::Expression)
            }
        }
    }

    /// The place `iterable` names, whatever binding it starts at, or why it
    /// names none.
    fn iterated_place(
        &self,
        iterable: &Expression,
        context: &Context,
    ) -> Result<IteratedPlace, NotAddressable> {
        let (root, links) = path_links(walked_value(iterable));
        let root = iterated_root(root, context)?;
        let steps = (links.iter())
            .map(|link| match self.place_step(link, context) {
                Ok(step) => Ok(step),
                Err(refusal) => refused_step(refusal),
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(IteratedPlace { root, steps })
    }
}

/// The step a write refused at `refusal` still takes as part of a place a
/// loop walks: a field its class declares with `let` is a field of the place
/// all the same, while an entry, a tuple slot and what is no place end it.
fn refused_step(refusal: Refusal<'_>) -> Result<PlaceStep, NotAddressable> {
    match refusal {
        Refusal::ImmutableField(_) => Ok(PlaceStep::Field),
        Refusal::TupleSlot(_) => Err(NotAddressable::TupleSlot),
        Refusal::DeviceResident(_) => Err(NotAddressable::Device),
        Refusal::NotAPlace | Refusal::Entry(_) | Refusal::ImmutableRoot(..) => {
            Err(NotAddressable::Expression)
        }
    }
}

/// The binding the place starting at `root` starts at, of whatever kind.
fn iterated_root(root: &Expression, context: &Context) -> Result<IteratedRoot, NotAddressable> {
    let ExpressionKind::Identifier(name, _) = &root.node else {
        return Err(NotAddressable::Expression);
    };
    let kind = if name == "self" {
        RootKind::Receiver
    } else {
        let info = context
            .resolve_info(name)
            .ok_or(NotAddressable::Expression)?;
        if matches!(info.residency, BindingResidency::Gpu) {
            return Err(NotAddressable::Device);
        }
        root_kind(info)
    };
    Ok(IteratedRoot {
        name: name.clone(),
        kind,
        expression: root.id,
    })
}

/// What kind of binding `info` describes, as the root of a place a loop
/// walks: an enclosing `for` loop's immutable binding, else the kind
/// [`binding_writability`] gives it.
fn root_kind(info: &SymbolInfo) -> RootKind {
    if let (Some(LoopVariable::For(variable)), false) = (info.loop_variable, info.mutable) {
        return RootKind::LoopVariable(variable);
    }
    match binding_writability(info) {
        Ok(WritableBinding::Var) => RootKind::Var,
        Ok(WritableBinding::OutParameter) => RootKind::OutParameter,
        Err(ImmutableBinding::Constant) => RootKind::Constant,
        Err(ImmutableBinding::LentParameter) => RootKind::LentParameter,
        Err(ImmutableBinding::Let | ImmutableBinding::LoopBinding) => RootKind::Let,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    //! The place each loop of a small program walks, decided by the type
    //! checker against the standard library.

    use super::*;
    use crate::ast::statement::{Statement, StatementKind};
    use crate::pipeline::{Pipeline, PipelineResult};

    pub(crate) fn checked(source: &str) -> PipelineResult {
        match Pipeline::new().frontend(source) {
            Ok(result) => result,
            Err(error) => panic!("the fixture should type-check: {error:?}"),
        }
    }

    /// The id of every `for` statement `statements` declare, at any depth
    /// of functions, methods, blocks and loops, in source order.
    pub(crate) fn for_statements(statements: &[Statement], found: &mut Vec<usize>) {
        for statement in statements {
            let nested: &[Statement] = match &statement.node {
                StatementKind::For(_, _, body) => {
                    found.push(statement.id);
                    std::slice::from_ref(&**body)
                }
                StatementKind::FunctionDeclaration(declaration) => {
                    (declaration.body.as_deref()).map_or(&[], std::slice::from_ref)
                }
                StatementKind::Block(statements) => statements,
                StatementKind::Class(class) => &class.body,
                StatementKind::Expression(_)
                | StatementKind::Variable(..)
                | StatementKind::If(..)
                | StatementKind::While(..)
                | StatementKind::Forall { .. }
                | StatementKind::GpuFrame(..)
                | StatementKind::GpuFrameBlock(_)
                | StatementKind::Return(_)
                | StatementKind::Empty
                | StatementKind::Break
                | StatementKind::Continue
                | StatementKind::Use(..)
                | StatementKind::Type(..)
                | StatementKind::Struct(..)
                | StatementKind::Enum(..)
                | StatementKind::Trait(..)
                | StatementKind::RuntimeFunctionDeclaration(..)
                | StatementKind::IntrinsicFunctionDeclaration(..) => &[],
            };
            for_statements(nested, found);
        }
    }

    /// The root of `place` and its steps, as a short phrase.
    fn spelled(place: &IteratedPlace) -> String {
        let steps: String = (place.steps.iter())
            .map(|step| match step {
                PlaceStep::Field => ".f",
                PlaceStep::Element => "[i]",
                PlaceStep::Entry => "[k]",
            })
            .collect();
        format!("{:?} {}{steps}", place.root.kind, place.root.name)
    }

    /// What each loop of `source` walks, as a short phrase, in source order.
    fn loop_places(source: &str) -> Vec<String> {
        let result = checked(source);
        let mut statements = Vec::new();
        for_statements(&result.ast.body, &mut statements);
        let places = &result.type_checker.loop_places;
        (statements.into_iter())
            .map(|statement| match places.place(statement) {
                Some(LoopPlace::Addressable(place)) => format!("element of {}", spelled(place)),
                Some(LoopPlace::MapValue(place)) => format!("value of {}", spelled(place)),
                Some(LoopPlace::NotAddressable(reason)) => format!("{reason:?}"),
                None => "unrecorded".to_string(),
            })
            .collect()
    }

    #[test]
    fn a_loop_over_a_list_held_in_a_binding_walks_its_elements_whatever_the_binding() {
        let source = r#"
use system.collections.list

const C = [[1]]

class Holder
    var rows [[int]]
    fn walk() int
        var n = 0
        for row in self.rows
            n += row.length()
        return n

fn walk(lent [[int]], written out [[int]]) int
    var n = 0
    var mine = List([List([1])])
    let fixed = List([List([1])])
    for a in mine
        n += a.length()
    for b in fixed
        n += b.length()
    for c in C
        n += c.length()
    for d in lent
        n += d.length()
    for e in written
        n += e.length()
    for f in mine[0]
        n += f
    return n

fn main()
    var w = List([List([1])])
    walk(List([List([1])]), w)
    Holder(rows: List([List([1])])).walk()
"#;
        assert_eq!(
            loop_places(source),
            [
                "element of Receiver self.f",
                "element of Var mine",
                "element of Let fixed",
                "element of Constant C",
                "element of LentParameter lent",
                "element of OutParameter written",
                "element of Var mine[i]",
            ]
        );
    }

    #[test]
    fn a_nested_loop_walks_a_place_inside_the_outer_loops_binding() {
        let source = r#"
use system.collections.list

fn main()
    var grid = List([List([1, 2])])
    var n = 0
    for row in grid
        for cell in row
            n += cell
    println(f"{n}")
"#;
        let result = checked(source);
        let mut statements = Vec::new();
        for_statements(&result.ast.body, &mut statements);
        let places = &result.type_checker.loop_places;
        let [outer, inner] = statements[..] else {
            panic!("the fixture has two loops: {statements:?}");
        };
        let outer_variable = ForVariable {
            statement: outer,
            position: 0,
        };
        let Some(LoopPlace::Addressable(walked)) = places.place(inner) else {
            panic!("the inner loop walks a place");
        };
        assert_eq!(walked.root.kind, RootKind::LoopVariable(outer_variable));
        let inner_variable = ForVariable {
            statement: inner,
            position: 0,
        };
        let Some(resolved) = places.resolve(inner_variable) else {
            panic!("the inner binding resolves to the grid");
        };
        assert_eq!(resolved.root.name, "grid");
        assert_eq!(resolved.root.kind, RootKind::Var);
        assert_eq!(resolved.steps, [PlaceStep::Element, PlaceStep::Element]);
        assert_eq!(resolved.loops, [outer_variable, inner_variable]);
    }

    #[test]
    fn a_map_loop_walks_its_entries_and_nothing_else_is_a_place() {
        let source = r#"
use system.collections.list
use system.collections.queryable

class Box implements Indexed<int>
    fn length() int
        return 1
    fn element_at(index int) int
        return index

class Source implements Iterable<int>
    public fn iterator() Iterator<int>
        return Once()

class Once implements Iterator<int>
    public fn next() int?
        return None

fn make() [[int]]
    return List([List([1])])

fn main()
    var n = 0
    var m = {"a": List([1])}
    for k, v in m
        n += v.length()
    let s = {1, 2}
    for x in s
        n += x
    let t = (1, 2)
    for y in t
        n += y
    for z in make()
        n += z.length()
    for w in Box()
        n += w
    let r = 0..2
    for q in r
        n += q
    let source = Source()
    for p in source
        n += p
    println(f"{n}")
"#;
        assert_eq!(
            loop_places(source),
            [
                "value of Var m",
                "SetElement",
                "TupleSlot",
                "Expression",
                "IndexedClass",
                "Expression",
                "Iterator",
            ]
        );
    }

    #[test]
    fn a_map_loops_key_and_a_loops_position_name_no_place() {
        let source = r#"
use system.collections.list

fn main()
    var n = 0
    var m = {"a": 1}
    for k, v in m
        n += v
    var xs = List([1])
    for x, i in xs
        n += x + i
    println(f"{n}")
"#;
        let result = checked(source);
        let mut statements = Vec::new();
        for_statements(&result.ast.body, &mut statements);
        let places = &result.type_checker.loop_places;
        let binding = |statement, position| {
            (places.binding(ForVariable {
                statement,
                position,
            }))
            .map(|(_, step)| step)
        };
        assert_eq!(binding(statements[0], 0), Err(NotAddressable::MapKey));
        assert_eq!(binding(statements[0], 1), Ok(PlaceStep::Entry));
        assert_eq!(binding(statements[1], 0), Ok(PlaceStep::Element));
        assert_eq!(binding(statements[1], 1), Err(NotAddressable::Position));
    }
}
