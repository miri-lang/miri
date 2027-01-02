// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The machine that runs bodies: one frame per call, each step charged to
//! a fuel budget, each fault a [`Trap`] naming where it happened.

use std::collections::HashMap;

use super::boundary::RuntimeCall;
use super::frame::{Frame, POINTER};
use super::heap::{Heap, HeapFault};
use super::math;
use super::places::Held;
use super::runtime_calls::RuntimeCalls;
use super::scalar::{ScalarFault, Value};
use super::values;
use crate::abi::gpu_fault::GpuFault;
use crate::ast::literal::Literal;
use crate::ast::types::{Type, TypeKind};
use crate::error::syntax::Span;
use crate::mir::dispatch::VtableInstance;
use crate::mir::place_type::PlaceTypes;
use crate::mir::type_facts::{slot_release, SlotRelease, TypeFacts};
use crate::mir::{
    AggregateKind, BinOp, Body, Local, Operand, Place, Rvalue, Statement, StatementKind,
    TerminatorKind,
};

/// Why a run stopped short of a value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trap {
    /// A step faulted: the body, block and statement it was at, and why. A
    /// terminator is the statement past the block's last.
    Fault {
        body: String,
        block: usize,
        statement: usize,
        reason: String,
    },
    /// The run spent its fuel.
    OutOfFuel,
    /// A form the interpreter does not run yet.
    Unsupported(String),
}

impl std::fmt::Display for Trap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Trap::Fault {
                body,
                block,
                statement,
                reason,
            } => write!(f, "{body} bb{block}[{statement}]: {reason}"),
            Trap::OutOfFuel => write!(f, "the run spent its fuel"),
            Trap::Unsupported(what) => write!(f, "a form the interpreter does not run yet: {what}"),
        }
    }
}

/// The program's bodies by the name a call names each by, and the fuel a
/// run may spend.
pub struct Machine<'p> {
    pub(super) bodies: HashMap<String, &'p Body>,
    fuel: u64,
    pub(super) heap: Heap,
    pub(super) runtime: Option<Box<dyn RuntimeCalls + 'p>>,
    /// The slots each vtable is filled with, and the methods withheld at an
    /// instance: what a call through a trait or a base class resolves by;
    /// and each closure's environment, which a closure is built, opened and
    /// released by.
    pub(super) dispatch: Option<&'p TypeFacts>,
    /// The type each block an aggregate built was built as, by its payload's
    /// address: what a release through its runtime class releases.
    pub(super) built: HashMap<u64, Type>,
    /// The bodies whose string literals are placed, by address.
    placed: std::collections::HashSet<usize>,
    /// How many releases are nested inside one another now.
    pub(super) release_depth: usize,
    /// The releases deferred past the nesting bound, with the type each
    /// block is released as.
    pub(super) deferred: Vec<(TypeKind, u64)>,
    /// The body each closure's function word names, by that word.
    pub(super) closure_bodies: HashMap<u64, std::rc::Rc<str>>,
    /// Every function the runtime may call back into the machine through.
    pub(super) callbacks: super::callbacks::Callbacks<'p>,
}

/// Where a step is, for a trap to name.
pub(super) struct At<'a> {
    body: &'a str,
    block: usize,
    statement: usize,
}

impl<'a> At<'a> {
    /// The start of the body `body`, before its first step.
    pub(super) fn entry(body: &'a str) -> Self {
        At {
            body,
            block: 0,
            statement: 0,
        }
    }

    /// The name of the body the step is in.
    pub(super) fn body_name(&self) -> &'a str {
        self.body
    }

    /// The block the step is in.
    pub(super) fn block(&self) -> usize {
        self.block
    }

    pub(super) fn fault(&self, reason: impl Into<String>) -> Trap {
        Trap::Fault {
            body: self.body.to_string(),
            block: self.block,
            statement: self.statement,
            reason: reason.into(),
        }
    }

    /// The form `what`, which the interpreter does not run yet, met here.
    pub(super) fn unsupported(&self, what: &str) -> Trap {
        Trap::Unsupported(format!(
            "{what}, at {} bb{}[{}]",
            self.body, self.block, self.statement
        ))
    }
}

/// What a call hands over or back: a value one word holds, or the bytes of a
/// value held as its bytes.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Passed {
    Word(Value),
    Bytes(Vec<u8>),
}

impl<'p> Machine<'p> {
    /// The machine over `bodies`, each named as a call names it, spending at
    /// most `fuel` steps on a run.
    pub fn new(bodies: &'p [(String, Body)], fuel: u64) -> Self {
        Machine {
            bodies: (bodies.iter())
                .map(|(name, body)| (name.clone(), body))
                .collect(),
            fuel,
            heap: Heap::default(),
            runtime: None,
            dispatch: None,
            built: HashMap::new(),
            placed: std::collections::HashSet::new(),
            release_depth: 0,
            deferred: Vec::new(),
            closure_bodies: HashMap::new(),
            callbacks: Default::default(),
        }
    }

    /// How many blocks the runs so far allocated and never freed: a leak
    /// when a run has returned.
    pub fn live_allocations(&self) -> usize {
        self.heap.live_allocations()
    }

    /// The machine reaching the runtime library through `runtime`.
    pub fn with_runtime(mut self, runtime: Box<dyn RuntimeCalls + 'p>) -> Self {
        self.runtime = Some(runtime);
        self
    }

    /// The machine resolving a call through a trait or a base class by the
    /// vtable fills and withheld methods of `facts`, the tables codegen
    /// writes vtables from, and laying out each closure's environment by the
    /// environments `facts` settled, which codegen builds closures by.
    pub fn with_dispatch(mut self, facts: &'p TypeFacts) -> Self {
        self.dispatch = Some(facts);
        self
    }

    /// The value the body `name` returns when called with `args`.
    pub fn run(&mut self, name: &str, args: Vec<Value>) -> Result<Value, Trap> {
        self.install_live_query()?;
        let args = args.into_iter().map(Passed::Word).collect();
        match self.call_body(name, args)?.0 {
            Passed::Word(value) => Ok(value),
            Passed::Bytes(bytes) => Err(Trap::Unsupported(format!(
                "`{name}` returns a value held as its {} bytes",
                bytes.len()
            ))),
        }
    }

    /// Hands the heap the query the runtime's heap guard answers, so a word
    /// the shadow does not know and the guard holds no live block at is no
    /// block. A runtime that keeps no guard hands none, and a word the
    /// shadow does not know is trusted where a block can be.
    fn install_live_query(&mut self) -> Result<(), Trap> {
        let Some(runtime) = self.runtime.as_mut() else {
            return Ok(());
        };
        let query = (runtime.live_block_query())
            .map_err(|why| Trap::Unsupported(format!("the heap guard's query: {why}")))?;
        self.heap.set_live_query(query);
        Ok(())
    }

    /// The number of parameters the body `name` declares.
    pub(super) fn arity(&self, name: &str) -> Option<usize> {
        self.bodies.get(name).map(|body| body.arg_count)
    }

    /// What the body `name` hands back when called with `args`.
    pub(super) fn call_passed(&mut self, name: &str, args: Vec<Passed>) -> Result<Passed, Trap> {
        self.call_body(name, args).map(|(result, _)| result)
    }

    /// Runs the body `name` with `args`, handing back its result and what
    /// its `out` parameters hold when it returns, by position. A closure's
    /// body opens its environment first, as its compiled entry does.
    pub(super) fn call_body(
        &mut self,
        name: &str,
        args: Vec<Passed>,
    ) -> Result<(Passed, Vec<Option<Passed>>), Trap> {
        let body = *(self.bodies.get(name)).ok_or_else(|| {
            Trap::Unsupported(format!(
                "a call of `{name}`, which the program does not hold"
            ))
        })?;
        let at = At::entry(name);
        if args.len() != body.arg_count {
            return Err(at.fault(format!(
                "a call handing {} arguments to a body of {} parameters",
                args.len(),
                body.arg_count
            )));
        }
        self.place_literals(body);
        let mut frame = Frame::new(body);
        for (position, arg) in args.into_iter().enumerate() {
            let parameter = Place::new(Local(position + 1));
            self.hand_over(body, &mut frame, &parameter, arg, &at)?;
        }
        if !body.captures.env_capture_locals.is_empty() {
            self.open_environment(body, &mut frame, &at)?;
        }
        self.run_frame(name, body, &mut frame)?;
        let result = self
            .handed_back(body, &frame, Local(0), &at)?
            .unwrap_or(Passed::Word(Value::Unit));
        let out = (1..=body.arg_count)
            .map(|index| match is_out_parameter(body, Local(index)) {
                true => self.handed_back(body, &frame, Local(index), &at),
                false => Ok(None),
            })
            .collect::<Result<_, _>>()?;
        Ok((result, out))
    }

    /// Places every string literal `body` names, once per body, so any read
    /// of one finds its object.
    // TODO: an object lies on this process's heap, so one placed where a block
    // that left the heap guard's quarantine (256 MB of releases) lay reads to
    // the guard as that block, freed. Placing every body's literals before the
    // run starts closes that.
    fn place_literals(&mut self, body: &Body) {
        if !self.placed.insert(body as *const Body as usize) {
            return;
        }
        for text in string_literals(body) {
            self.heap.string_literal(&text);
        }
    }

    /// Writes `passed` into `place`.
    fn hand_over(
        &self,
        body: &Body,
        frame: &mut Frame,
        place: &Place,
        passed: Passed,
        at: &At,
    ) -> Result<(), Trap> {
        match passed {
            Passed::Word(value) => self.write_place(body, frame, place, value, at),
            Passed::Bytes(bytes) => self.write_bytes(body, frame, place, &bytes, at),
        }
    }

    /// What `local` holds when the frame returns; `None` when it holds no
    /// value.
    fn handed_back(
        &self,
        body: &Body,
        frame: &Frame,
        local: Local,
        at: &At,
    ) -> Result<Option<Passed>, Trap> {
        if !frame.is_written(local) {
            return Ok(None);
        }
        let place = Place::new(local);
        let kind = &body.local_decls[local.0].ty.kind;
        Ok(Some(match body.value_layout(kind) {
            Some(_) => Passed::Bytes(self.place_bytes(body, frame, &place, at)?),
            None => Passed::Word(self.read_place(body, frame, &place, at)?),
        }))
    }

    fn run_frame(&mut self, name: &str, body: &Body, frame: &mut Frame) -> Result<(), Trap> {
        let mut block = 0;
        loop {
            let data = (body.basic_blocks.get(block)).ok_or_else(|| {
                At {
                    body: name,
                    block,
                    statement: 0,
                }
                .fault("a jump to a block the body does not hold")
            })?;
            for (index, statement) in data.statements.iter().enumerate() {
                self.spend()?;
                let at = At {
                    body: name,
                    block,
                    statement: index,
                };
                self.step(body, frame, statement, &at)?;
            }
            self.spend()?;
            let at = At {
                body: name,
                block,
                statement: data.statements.len(),
            };
            let terminator =
                (data.terminator.as_ref()).ok_or_else(|| at.fault("a block with no terminator"))?;
            match self.terminate(body, frame, &terminator.kind, &at)? {
                Next::Block(next) => block = next,
                Next::Return => return Ok(()),
            }
        }
    }

    fn spend(&mut self) -> Result<(), Trap> {
        self.fuel = self.fuel.checked_sub(1).ok_or(Trap::OutOfFuel)?;
        Ok(())
    }

    fn step(
        &mut self,
        body: &Body,
        frame: &mut Frame,
        statement: &Statement,
        at: &At,
    ) -> Result<(), Trap> {
        match &statement.kind {
            StatementKind::Assign(place, rvalue) | StatementKind::Reassign(place, rvalue) => {
                self.assign(body, frame, (place, rvalue), at)
            }
            StatementKind::StorageLive(_) | StatementKind::Nop => Ok(()),
            StatementKind::StorageDead(place, _) => {
                // An `out` parameter is the caller's binding: its storage
                // ending in the callee leaves the value the call hands back.
                if let Some(local) =
                    whole_local(place).filter(|local| !is_out_parameter(body, *local))
                {
                    frame.set_written(local, false);
                }
                Ok(())
            }
            StatementKind::IncRef(place) => {
                if let Some(held) = self.held_inline(body, frame, place, at)? {
                    return self.retain_members(body, &held.ty.kind, held.address, at);
                }
                let address = self.read_address(body, frame, place, at)?;
                self.heap
                    .retain(address)
                    .map_err(|fault| heap_trap(fault, at))
            }
            StatementKind::DecRef(place) => {
                if let Some(held) = self.held_inline(body, frame, place, at)? {
                    return self.release_members(body, &held.ty.kind, held.address, at);
                }
                let address = self.read_address(body, frame, place, at)?;
                if self
                    .heap
                    .release(address)
                    .map_err(|fault| heap_trap(fault, at))?
                {
                    let kind = self.released_as(body, frame, place, address, at)?;
                    self.free(body, &kind, address, at)?;
                }
                Ok(())
            }
            StatementKind::Dealloc(place) => {
                let address = self.read_address(body, frame, place, at)?;
                let kind = self.released_as(body, frame, place, address, at)?;
                self.free(body, &kind, address, at)
            }
            StatementKind::ReadHeader(read) => self.read_header(body, frame, read, at),
        }
    }

    /// Where `place`, whose count a statement changes, is held when it holds
    /// counted members among its bytes; `None` when it names a block.
    fn held_inline(
        &self,
        body: &Body,
        frame: &Frame,
        place: &Place,
        at: &At,
    ) -> Result<Option<Held>, Trap> {
        let held = self.held_for_count(body, frame, place, at)?;
        match slot_release(&held.ty.kind, body.layout_scope()) {
            SlotRelease::Members if frame.is_written(place.local) => Ok(Some(held)),
            SlotRelease::Members => {
                Err(at.fault(format!("a count of {place}, which holds no value")))
            }
            SlotRelease::Word | SlotRelease::Nothing => Ok(None),
        }
    }

    /// `destination = rvalue`: a value held as its bytes is copied or built
    /// in place, any other one computed and stored. An element the write
    /// replaces releases its counted members first, as [`Self::assign_word`]
    /// releases a counted word.
    fn assign(
        &mut self,
        body: &Body,
        frame: &mut Frame,
        (destination, rvalue): (&Place, &Rvalue),
        at: &At,
    ) -> Result<(), Trap> {
        // A destination the place types leave open, an enum's payload field,
        // is written as the value written into it.
        let writer = match rvalue {
            Rvalue::Use(Operand::Copy(source) | Operand::Move(source)) => {
                self.held(body, frame, source, at).ok().map(|held| held.ty)
            }
            Rvalue::Use(Operand::Constant(constant)) => Some(constant.ty.clone()),
            Rvalue::Use(Operand::Function(_))
            | Rvalue::Ref(_)
            | Rvalue::Len(_)
            | Rvalue::SameClass(..)
            | Rvalue::BinaryOp(..)
            | Rvalue::UnaryOp(..)
            | Rvalue::Cast(..)
            | Rvalue::Aggregate(..)
            | Rvalue::GpuIntrinsic(_)
            | Rvalue::MathIntrinsic(..)
            | Rvalue::AtomicOp { .. }
            | Rvalue::ConstantTable(_) => None,
        };
        let held = self.held_as(body, frame, destination, writer.as_ref(), at)?;
        if body.value_layout(&held.ty.kind).is_none() {
            return self.assign_word(body, frame, (destination, rvalue), &held, at);
        }
        if is_element_write(destination) {
            match slot_release(&held.ty.kind, body.layout_scope()) {
                SlotRelease::Members => {
                    self.release_members(body, &held.ty.kind, held.address, at)?
                }
                SlotRelease::Word | SlotRelease::Nothing => {}
            }
        }
        match rvalue {
            Rvalue::Use(operand) if values::is_absent(operand) => {
                self.clear_place(body, frame, (destination, &held))
            }
            Rvalue::Cast(operand, _) => {
                self.cast_whole(body, frame, (destination, &held), operand, at)
            }
            Rvalue::Use(Operand::Copy(source) | Operand::Move(source)) => {
                let bytes = self.place_bytes_as(body, frame, source, Some(&held.ty), at)?;
                self.write_bytes(body, frame, destination, &bytes, at)
            }
            Rvalue::Aggregate(kind, operands) => {
                self.build(body, frame, (destination, &held), (kind, operands), at)
            }
            Rvalue::Use(Operand::Constant(_) | Operand::Function(_))
            | Rvalue::Ref(_)
            | Rvalue::Len(_)
            | Rvalue::SameClass(..)
            | Rvalue::BinaryOp(..)
            | Rvalue::UnaryOp(..)
            | Rvalue::GpuIntrinsic(_)
            | Rvalue::MathIntrinsic(..)
            | Rvalue::AtomicOp { .. }
            | Rvalue::ConstantTable(_) => Err(at.unsupported(&format!(
                "{rvalue} computed into {destination}, which holds a `{}` as its bytes",
                held.ty.kind
            ))),
        }
    }

    /// Writes the value `rvalue` computes into `destination`, a place held as
    /// a word. A counted element the write replaces is released first, as the
    /// compiled index write releases it.
    fn assign_word(
        &mut self,
        body: &Body,
        frame: &mut Frame,
        (destination, rvalue): (&Place, &Rvalue),
        held: &Held,
        at: &At,
    ) -> Result<(), Trap> {
        let value = self.evaluate(body, frame, (rvalue, destination), at)?;
        if is_element_write(destination) && body.is_block(&held.ty.kind) {
            self.release_member(body, &held.ty.kind, held.address, at)?;
        }
        self.write_place_as(body, frame, destination, (value, Some(&held.ty)), at)
    }

    /// The value `rvalue` computes for `destination`.
    ///
    /// A constant stored into a place takes the type of that slot, so a
    /// literal stored into an `f32` or a `u64` is that type's value. An
    /// operand of an operator has the type lowering gave it, as codegen reads
    /// it: an `f64` constant beside an `f32` stays an `f64`, and the two meet
    /// at the wider width.
    fn evaluate(
        &mut self,
        body: &Body,
        frame: &mut Frame,
        (rvalue, destination): (&Rvalue, &Place),
        at: &At,
    ) -> Result<Value, Trap> {
        if let Rvalue::Use(Operand::Constant(constant)) = rvalue {
            if let Literal::String(text) = &constant.literal {
                return Ok(Value::Addr(self.heap.string_literal(text)));
            }
        }
        let frame = &*frame;
        if let Rvalue::Aggregate(kind, operands) = rvalue {
            let destination = (PlaceTypes::of(body).declared(destination))
                .ok_or_else(|| at.fault(format!("{destination} has no type the body can read")))?;
            return self.build_block(body, frame, (kind, operands), &destination, at);
        }
        if let Rvalue::BinaryOp(op @ (BinOp::Eq | BinOp::Ne), a, b) = rvalue {
            let equal = *op == BinOp::Eq;
            if let Some(answer) = self.optional_equality(body, frame, (a, b), equal, at)? {
                return Ok(answer);
            }
        }
        let types = PlaceTypes::of(body);
        let operand = |o: &Operand| self.operand(body, frame, o, at);
        let operand_at = |o: &Operand, slot: Option<Type>| match (o, slot) {
            (Operand::Constant(constant), Some(slot)) => {
                Value::of_literal(&constant.literal, &slot.kind)
                    .map_err(|fault| fault_trap(fault, at))
            }
            (Operand::Copy(place) | Operand::Move(place), slot) => {
                self.read_place_as(body, frame, place, slot.as_ref(), at)
            }
            (Operand::Constant(_) | Operand::Function(_), Some(_) | None) => operand(o),
        };
        let scalar =
            |result: Result<Value, ScalarFault>| result.map_err(|fault| fault_trap(fault, at));
        match rvalue {
            Rvalue::Use(o) => operand_at(o, types.declared(destination)),
            Rvalue::BinaryOp(op, a, b) => {
                let shifts = matches!(op, BinOp::Shl | BinOp::Shr);
                let lhs = operand_at(a, type_beside(&types, a, b))?;
                let beside_a = (!shifts).then(|| type_beside(&types, b, a)).flatten();
                let rhs = operand_at(b, beside_a)?;
                scalar(lhs.binary(*op, rhs))
            }
            Rvalue::UnaryOp(op, a) => {
                scalar(operand_at(a, types.declared(destination))?.unary(*op))
            }
            Rvalue::Cast(o, ty) => scalar(operand(o)?.cast(&ty.kind)),
            Rvalue::Ref(place) => Ok(Value::pointer(self.held(body, frame, place, at)?.address)),
            Rvalue::Len(place) => self.length(body, frame, place, at),
            Rvalue::SameClass(left, right) => self.same_class(body, frame, (left, right), at),
            Rvalue::GpuIntrinsic(_) => Err(at.unsupported("a GPU intrinsic")),
            Rvalue::MathIntrinsic(intrinsic, args) => {
                let beside = (args.iter())
                    .find(|arg| !is_constant(arg))
                    .and_then(|arg| types.operand_type(arg));
                let values = (args.iter())
                    .map(|arg| operand_at(arg, beside.clone()))
                    .collect::<Result<Vec<_>, _>>()?;
                scalar(math::apply(*intrinsic, &values))
            }
            Rvalue::AtomicOp { .. } => Err(at.unsupported("an atomic operation")),
            // TODO: a constant table is an immortal array block. Running it
            // needs what every array needs here first: an array block built
            // through the header layout, and an index projection reading an
            // element through that header (the projection is refused in
            // `places.rs`). Then the table is built once, its count immortal,
            // so a write that skips its copy-on-write traps here too.
            Rvalue::ConstantTable(_) => Err(at.unsupported("a constant table, which is an array")),
            Rvalue::Aggregate(kind, _) => Err(at.unsupported(&format!(
                "a value built from its members in a block of its own ({})",
                aggregate_name(kind)
            ))),
        }
    }

    fn terminate(
        &mut self,
        body: &Body,
        frame: &mut Frame,
        kind: &TerminatorKind,
        at: &At,
    ) -> Result<Next, Trap> {
        match kind {
            TerminatorKind::Goto { target } => Ok(Next::Block(target.0)),
            TerminatorKind::Return => {
                check_result_written(body, frame, at)?;
                Ok(Next::Return)
            }
            TerminatorKind::Unreachable => {
                Err(at.fault("control reached a block marked unreachable"))
            }
            TerminatorKind::SwitchInt {
                discr,
                targets,
                otherwise,
            } => {
                // A match that tests no discriminant, its arms told apart by
                // guards or comparisons alone, lowers to a branch with one way
                // out: nothing of the value is read, whatever its type.
                if targets.is_empty() {
                    return Ok(Next::Block(otherwise.0));
                }
                let value = self.tested(body, frame, discr, at)?;
                let mut target = otherwise.0;
                for (discriminant, block) in targets.iter() {
                    let selected = (value.selects(discriminant.0))
                        .ok_or_else(|| at.fault(format!("a branch on {value:?}")))?;
                    if selected {
                        target = block.0;
                        break;
                    }
                }
                Ok(Next::Block(target))
            }
            TerminatorKind::Call {
                func,
                args,
                destination,
                target,
                arg_modes,
                ..
            } => {
                let result = match super::collections::passes_by_address(func, arg_modes) {
                    true => {
                        self.call_by_address(body, frame, (func, args, arg_modes, destination), at)?
                    }
                    false => self.call(body, frame, (func, args, destination), at)?,
                };
                self.register_runtime_result(body, func, (args, destination), &result, at)?;
                self.hand_over(body, frame, destination, result, at)?;
                target
                    .map(|block| Next::Block(block.0))
                    .ok_or_else(|| at.fault("a call that does not return returned"))
            }
            TerminatorKind::VirtualCall {
                vtable_slot,
                args,
                destination,
                target,
                arg_modes: _,
                param_types: _,
            } => {
                let result = self.virtual_call(body, frame, (*vtable_slot, args), at)?;
                self.hand_over(body, frame, destination, result, at)?;
                target
                    .map(|block| Next::Block(block.0))
                    .ok_or_else(|| at.fault("a call that does not return returned"))
            }
            TerminatorKind::GpuLaunch { .. } => Err(at.unsupported("a GPU launch")),
        }
    }
}

impl Machine<'_> {
    /// What the call of `func` with `args` hands back, each `out` argument
    /// written back to the place the caller lent.
    fn call(
        &mut self,
        body: &Body,
        frame: &mut Frame,
        (func, args, destination): (&Operand, &[Operand], &Place),
        at: &At,
    ) -> Result<Passed, Trap> {
        let Operand::Function(function) = func else {
            return self.call_through_value(body, frame, (func, args), at);
        };
        let callee = function.symbol.link_name();
        let Some(name) = function.symbol.runtime_name() else {
            return self.call_program_body(body, frame, &callee, args, at);
        };
        let effect = function.symbol.runtime_effect();
        if let Some(what) = effect.and_then(passed_across) {
            return Err(at.unsupported(&format!("{what} handed to or from `{name}`")));
        }
        let passed = self.arguments(body, frame, (None, 0), args, at)?;
        let words = (passed.into_iter())
            .map(|passed| match passed {
                Passed::Word(value) => Ok(value),
                Passed::Bytes(bytes) => Err(at.unsupported(&format!(
                    "a value held as its {} bytes handed to `{name}`",
                    bytes.len()
                ))),
            })
            .collect::<Result<Vec<_>, _>>()?;
        let call = RuntimeCall::typed(body, name, args, destination)?;
        Ok(Passed::Word(self.call_runtime(&call, effect, &words, at)?))
    }

    /// What the call through the closure `func` holds hands back, each `out`
    /// argument written back to the place the caller lent: the body the
    /// closure's function word names runs with the closure as its
    /// environment, each argument read at the parameter it meets.
    fn call_through_value(
        &mut self,
        body: &Body,
        frame: &mut Frame,
        (func, args): (&Operand, &[Operand]),
        at: &At,
    ) -> Result<Passed, Trap> {
        // A closure body calling itself calls through its own environment
        // pointer, which it holds as an untyped word.
        let closure = match self.operand(body, frame, func, at)? {
            Value::Addr(closure) => closure,
            Value::Int { bits, width } if width.bits == POINTER * 8 => bits as u64,
            other => return Err(at.fault(format!("a call through {func}, which holds {other:?}"))),
        };
        let (callee, callee_body) = self.closure_callee(closure, at)?;
        let passed = self.arguments(body, frame, (Some(callee_body), 1), args, at)?;
        let (result, handed_back) = self.call_closure(closure, &callee, passed)?;
        self.write_back(body, frame, args, handed_back, at)?;
        Ok(result)
    }

    /// What the body `callee` of the program hands back when called with
    /// `args`, each `out` argument written back to the place the caller lent.
    fn call_program_body(
        &mut self,
        body: &Body,
        frame: &mut Frame,
        callee: &str,
        args: &[Operand],
        at: &At,
    ) -> Result<Passed, Trap> {
        let callee_body = self.bodies.get(callee).copied();
        let passed = self.arguments(body, frame, (callee_body, 0), args, at)?;
        let (result, handed_back) = self.call_body(callee, passed)?;
        self.write_back(body, frame, args, handed_back, at)?;
        Ok(result)
    }

    /// What each of `args` hands over to `callee`, read at the parameter it
    /// meets when `callee` is a body of the program: the parameter past the
    /// first `skipped` ones, which the call fills itself (a closure's
    /// environment).
    fn arguments(
        &mut self,
        body: &Body,
        frame: &Frame,
        (callee, skipped): (Option<&Body>, usize),
        args: &[Operand],
        at: &At,
    ) -> Result<Vec<Passed>, Trap> {
        let parameter = |position: usize| {
            callee.and_then(|callee| callee.local_decls.get(position + 1 + skipped))
        };
        (args.iter().enumerate())
            .map(|(position, arg)| {
                let slot = parameter(position).map(|decl| &decl.ty.kind);
                self.argument(body, frame, (arg, slot), at)
            })
            .collect()
    }

    /// What the call through slot `slot` of its receiver's vtable hands back.
    ///
    /// The receiver, `args[0]`, points at the vtable of the class it was
    /// built as ([`VtableInstance::of`] of the type the interpreter remembers
    /// building its block as), and the body that vtable's slot is filled with
    /// ([`TypeFacts::vtable_fills`]) runs, as the compiled call loads it
    /// through the receiver's class word. A slot whose method is withheld at
    /// that instance reaches the runtime trap codegen fills it with.
    fn virtual_call(
        &mut self,
        body: &Body,
        frame: &mut Frame,
        (slot, args): (usize, &[Operand]),
        at: &At,
    ) -> Result<Passed, Trap> {
        match self.slot_target(body, frame, (slot, args), at)? {
            SlotTarget::Body(callee) => self.call_program_body(body, frame, &callee, args, at),
            SlotTarget::Withheld => self.method_not_checked(at),
        }
    }

    /// What slot `slot` of the vtable the receiver of `args` points at is
    /// filled with.
    fn slot_target(
        &self,
        body: &Body,
        frame: &Frame,
        (slot, args): (usize, &[Operand]),
        at: &At,
    ) -> Result<SlotTarget, Trap> {
        let facts = (self.dispatch)
            .ok_or_else(|| at.unsupported("a call through a trait, with no vtables to read"))?;
        let Some(Operand::Copy(receiver) | Operand::Move(receiver)) = args.first() else {
            return Err(at.fault("a call through a vtable whose receiver names no place"));
        };
        let vtable = self.vtable_of(body, frame, receiver, at)?.symbol();
        let filled = (facts.vtable_fills().slots(&vtable).iter())
            .find(|filled| filled.slot == slot)
            .ok_or_else(|| {
                at.fault(format!(
                    "a call through slot {slot} of `{vtable}`, which no body fills: the \
                     compiled call would jump through a null slot"
                ))
            })?;
        Ok(match facts.is_withheld(&filled.symbol) {
            true => SlotTarget::Withheld,
            false => SlotTarget::Body(filled.symbol.link_name()),
        })
    }

    /// Runs the runtime trap a slot withheld at its instance is filled with,
    /// which reports the method was not checked there and ends the run.
    pub(super) fn method_not_checked(&mut self, at: &At) -> Result<Passed, Trap> {
        let entry = crate::runtime_fns::rt::METHOD_NOT_CHECKED_PANIC;
        self.invoke_words(entry, &[], false, at)?;
        Err(at.fault(format!("`{entry}` returned")))
    }

    /// What a call argument hands over: a string literal placed as its
    /// object; another constant read at the type of the parameter it meets
    /// (`slot`, when the callee is a body of the program); the bytes of a
    /// value held as its bytes; any other operand's word.
    pub(super) fn argument(
        &mut self,
        body: &Body,
        frame: &Frame,
        (operand, slot): (&Operand, Option<&TypeKind>),
        at: &At,
    ) -> Result<Passed, Trap> {
        if let Operand::Constant(constant) = operand {
            if let Literal::String(text) = &constant.literal {
                return Ok(Passed::Word(Value::Addr(self.heap.string_literal(text))));
            }
            if let Some(slot) = slot {
                return Value::of_literal(&constant.literal, slot)
                    .map(Passed::Word)
                    .map_err(|fault| fault_trap(fault, at));
            }
        }
        if let Some(shape) = trampoline_shape(operand) {
            let address = self.closure_trampoline_address(shape, at)?;
            return Ok(Passed::Word(Value::pointer(address)));
        }
        if let Operand::Copy(place) | Operand::Move(place) = operand {
            let reader = slot.map(|kind| Type::new(kind.clone(), Span::default()));
            let ty = self.held_as(body, frame, place, reader.as_ref(), at)?.ty;
            if body.value_layout(&ty.kind).is_some() {
                return Ok(Passed::Bytes(self.place_bytes(body, frame, place, at)?));
            }
            return (self.read_place_as(body, frame, place, reader.as_ref(), at)).map(Passed::Word);
        }
        self.operand(body, frame, operand, at).map(Passed::Word)
    }

    /// Writes what each `out` parameter of a call holds when it returns
    /// back to the place the caller lent at that position.
    fn write_back(
        &self,
        body: &Body,
        frame: &mut Frame,
        args: &[Operand],
        handed_back: Vec<Option<Passed>>,
        at: &At,
    ) -> Result<(), Trap> {
        for (arg, passed) in args.iter().zip(handed_back) {
            let Some(passed) = passed else {
                continue;
            };
            let (Operand::Copy(place) | Operand::Move(place)) = arg else {
                return Err(at.fault(format!("an `out` argument {arg:?} names no place")));
            };
            self.hand_over(body, frame, place, passed, at)?;
        }
        Ok(())
    }

    /// The value `operand` reads as one word.
    pub(super) fn operand(
        &self,
        body: &Body,
        frame: &Frame,
        operand: &Operand,
        at: &At,
    ) -> Result<Value, Trap> {
        match operand {
            Operand::Copy(place) | Operand::Move(place) => self.read_place(body, frame, place, at),
            Operand::Constant(constant) => {
                if let Literal::String(text) = &constant.literal {
                    return (self.heap.literal(text))
                        .map(Value::Addr)
                        .ok_or_else(|| at.fault(format!("the literal {text:?} was never placed")));
                }
                let declared = &constant.ty.kind;
                Value::of_literal(&constant.literal, declared)
                    .map_err(|fault| fault_trap(fault, at))
            }
            Operand::Function(_) => Err(at.unsupported("a function named as a value")),
        }
    }

    /// The address `place` holds, for a retain or a release.
    fn read_address(
        &self,
        body: &Body,
        frame: &Frame,
        place: &Place,
        at: &At,
    ) -> Result<u64, Trap> {
        // A count change only reads the word; an enum's payload field, which
        // the variant types, is read as a counted word.
        let counted_word = Type::new(TypeKind::String, Span::default());
        match self.read_place_as(body, frame, place, Some(&counted_word), at)? {
            Value::Addr(address) => Ok(address),
            other => Err(at.fault(format!("a count change of {place}, which holds {other:?}"))),
        }
    }

    /// Whether the instances `left` and `right` hold point at one vtable:
    /// the one of the class each was built as, at its instantiation
    /// ([`VtableInstance::of`]), read from the type the interpreter remembers
    /// each block was built as, never from the block's class word, which it
    /// leaves null. An instance of a class carrying no class word is a fault:
    /// the backend would compare two null words.
    fn same_class(
        &self,
        body: &Body,
        frame: &Frame,
        (left, right): (&Place, &Place),
        at: &At,
    ) -> Result<Value, Trap> {
        let left = self.vtable_of(body, frame, left, at)?;
        Ok(Value::Bool(left == self.vtable_of(body, frame, right, at)?))
    }

    /// The vtable the instance `place` holds points at: the one of the class
    /// it was built as, at its instantiation, read from the type the
    /// interpreter remembers building its block as, never from the block's
    /// class word, which it leaves null.
    fn vtable_of(
        &self,
        body: &Body,
        frame: &Frame,
        place: &Place,
        at: &At,
    ) -> Result<VtableInstance, Trap> {
        let address = self.read_address(body, frame, place, at)?;
        let built = (self.built.get(&address))
            .ok_or_else(|| at.fault(format!("{place} holds no instance built here")))?;
        VtableInstance::of(built, body.rc_classifier.definitions()).ok_or_else(|| {
            at.fault(format!(
                "{place} holds a `{}`, which carries no class word",
                built.kind
            ))
        })
    }

    /// The type the block at `address`, which `place` held, is released as:
    /// the place's own, or, for an enum's payload field the variant types,
    /// the type the interpreter built the block as.
    fn released_as(
        &self,
        body: &Body,
        frame: &Frame,
        place: &Place,
        address: u64,
        at: &At,
    ) -> Result<TypeKind, Trap> {
        match self.held(body, frame, place, at) {
            Ok(held) => Ok(held.ty.kind),
            Err(trap) => (self.built.get(&address))
                .map(|ty| ty.kind.clone())
                .ok_or(trap),
        }
    }
}

/// What a vtable slot a call goes through is filled with.
enum SlotTarget {
    /// The body of this link name.
    Body(String),
    /// The runtime trap of a method withheld at the instance.
    Withheld,
}

/// Where control goes after a terminator.
enum Next {
    Block(usize),
    Return,
}

/// Whether `local` is one of `body`'s `out` parameters.
fn is_out_parameter(body: &Body, local: Local) -> bool {
    local.0 >= 1 && body.signature.out_params.get(local.0 - 1) == Some(&true)
}

/// The text of every string literal `body` names, as an operand anywhere in
/// its statements or terminators.
fn string_literals(body: &Body) -> Vec<String> {
    let mut found = Vec::new();
    let mut note = |operand: &Operand| {
        if let Operand::Constant(constant) = operand {
            if let Literal::String(text) = &constant.literal {
                found.push(text.to_string());
            }
        }
    };
    for block in &body.basic_blocks {
        for statement in &block.statements {
            if let StatementKind::Assign(_, rvalue) | StatementKind::Reassign(_, rvalue) =
                &statement.kind
            {
                rvalue_operands(rvalue).into_iter().for_each(&mut note);
            }
        }
        if let Some((args, _)) = (block.terminator.as_ref()).and_then(|t| t.passed_arguments()) {
            args.iter().for_each(&mut note);
        }
    }
    found
}

/// The operands `rvalue` reads.
fn rvalue_operands(rvalue: &Rvalue) -> Vec<&Operand> {
    match rvalue {
        Rvalue::Use(operand) => vec![operand],
        Rvalue::UnaryOp(_, operand) => vec![&**operand],
        Rvalue::Cast(operand, _) => vec![&**operand],
        Rvalue::BinaryOp(_, a, b) => vec![a, b],
        Rvalue::Aggregate(_, operands) | Rvalue::MathIntrinsic(_, operands) => {
            operands.iter().collect()
        }
        Rvalue::Ref(_)
        | Rvalue::Len(_)
        | Rvalue::SameClass(..)
        | Rvalue::GpuIntrinsic(_)
        | Rvalue::AtomicOp { .. }
        | Rvalue::ConstantTable(_) => Vec::new(),
    }
}

/// What an entry point's declared effect hands across that the interpreter
/// does not pass outside the element ABI: an element. A call handing an
/// element over runs by address (`collections::passes_by_address`) and never
/// reaches this check.
fn passed_across(effect: &crate::runtime_effects::RuntimeEffect) -> Option<&'static str> {
    let passes_element = !effect.element_positions().is_empty() || effect.returns_element_value();
    passes_element.then_some("a collection element")
}

/// The shape of the closure trampoline `operand` names, when it names one.
fn trampoline_shape(operand: &Operand) -> Option<&crate::mir::symbol::TrampolineShape> {
    match operand {
        Operand::Function(function) => function.symbol.trampoline_shape(),
        Operand::Copy(_) | Operand::Move(_) | Operand::Constant(_) => None,
    }
}

/// What an aggregate of `kind` builds, in words.
pub(super) fn aggregate_name(kind: &AggregateKind) -> &'static str {
    match kind {
        AggregateKind::Tuple(_) => "a tuple",
        AggregateKind::Array => "an array",
        AggregateKind::Struct(_) => "a struct",
        AggregateKind::Class(..) => "a class instance",
        AggregateKind::List => "a list",
        AggregateKind::FormattedString => "a formatted string",
        AggregateKind::Set => "a set",
        AggregateKind::Map => "a map",
        AggregateKind::Enum(..) => "an enum value",
        AggregateKind::Option(_) => "an optional",
        AggregateKind::Closure(..) => "a closure",
    }
}

/// The type `operand` of an operator is read at where the place it reads has
/// none of its own: the type of `other`, the operand beside it. `None` when
/// either is a constant, which is read at the type it was given.
fn type_beside(types: &PlaceTypes, operand: &Operand, other: &Operand) -> Option<Type> {
    let both_read = !is_constant(operand) && !is_constant(other);
    both_read.then(|| types.operand_type(other)).flatten()
}

/// Whether `operand` is a constant.
fn is_constant(operand: &Operand) -> bool {
    matches!(operand, Operand::Constant(_))
}

/// Whether `place` names an element of a list or an array, reached by an
/// index.
fn is_element_write(place: &Place) -> bool {
    matches!(
        place.projection.last(),
        Some(crate::mir::PlaceElem::Index(..))
    )
}

/// The local `place` names whole; `None` for a projection.
pub(super) fn whole_local(place: &Place) -> Option<Local> {
    place.projection.is_empty().then_some(place.local)
}

pub(super) fn heap_trap(fault: HeapFault, at: &At) -> Trap {
    match fault {
        HeapFault::UseAfterFree { allocation } => at.fault(format!(
            "a touch of allocation #{allocation}, freed earlier"
        )),
        HeapFault::CountUnderflow { allocation } => at.fault(format!(
            "a release of allocation #{allocation} past its last reference"
        )),
        HeapFault::Unknown { address } => at.fault(format!(
            "a block at {address:#x}, which the run never allocated: not a block"
        )),
        HeapFault::NotABlock { address, why } => at.fault(format!(
            "a block at {address:#x}, which {}: not a block",
            why.clause()
        )),
    }
}

fn fault_trap(fault: ScalarFault, at: &At) -> Trap {
    match fault {
        ScalarFault::Overflow => at.fault(GpuFault::IntegerOverflow.sentence()),
        ScalarFault::DivisionByZero => at.fault(GpuFault::DivisionByZero.sentence()),
        ScalarFault::RemainderByZero => at.fault(GpuFault::RemainderByZero.sentence()),
        ScalarFault::Mismatch(what) => at.fault(what),
    }
}

/// Faults when `body` returns a result held as its bytes that it never
/// wrote: the caller would be handed whatever bytes the result's slot holds.
fn check_result_written(body: &Body, frame: &Frame, at: &At) -> Result<(), Trap> {
    let result = body.local_decls.first().map(|result| &result.ty.kind);
    if result.is_some_and(|kind| body.value_layout(kind).is_some()) && !frame.is_written(Local(0)) {
        return Err(at.fault("a return from a body that never wrote its result"));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
