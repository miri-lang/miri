// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The runtime calling back into the interpreter.
//!
//! Compiled code hands the runtime the address of a function wherever the
//! runtime is to run program code: a collection's element callbacks (release,
//! copy, order, match, hash) and a closure handed to an entry point, through
//! the trampoline the closure ABI names. The interpreter hands it instead the
//! address of a callback the runtime library's backend builds
//! ([`RuntimeCalls::callback`]), one per callback and shape, whose tag names
//! an entry of the machine's callback table. Called, it hands the words it
//! was called with to [`answer_callback`], which finds the machine that made
//! the runtime call and does what the entry says:
//!
//! - **An element callback** does what the element plan
//!   (`mir::type_facts::element_registration`) says its body is: a release
//!   loads the element out of the slot it is handed the address of and runs
//!   the element type's release plan through the shadow, a copy replaces the
//!   element in its slot through the class's `clone` body or the runtime's copy
//!   of an inner collection, and a question runs the body that answers it. A
//!   walk over the element's layout, which no body spells, is no callback: the
//!   runtime is handed the walk the backend compiles from the layout the plan
//!   names, the function the compiled program links for it.
//! - **A closure trampoline** loads each argument out of the slot address the
//!   runtime hands it, as the trampoline's shape reads it, runs the closure's
//!   body and stores its answer through the result address.
//!
//! Every runtime call is prepared first and made with nothing borrowed
//! ([`Machine::invoke_typed`], [`Machine::invoke_words`]), so a callback may
//! run bodies and make runtime calls of its own. A fault inside a callback
//! cannot unwind through the runtime's frames: it is kept, every later
//! callback of that call answers zero without running, and the runtime call
//! that led to it stops the run with that fault once it returns.

use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::panic::AssertUnwindSafe;
use std::rc::Rc;

use super::frame::{self, POINTER};
use super::heap::check_span;
use super::machine::{heap_trap, At, Machine, Passed, Trap};
use super::runtime_calls::{CallbackShape, RuntimeCalls};
use super::scalar::Value;
use crate::ast::types::Type;
use crate::mir::symbol::{TrampolineArgument, TrampolineShape};
use crate::mir::type_facts::payload_layout::word_of;
use crate::mir::type_facts::{CallbackAnswer, CallbackBody, CallbackRole, ElementCallback};
use crate::mir::{Body, Local};

thread_local! {
    /// The machine whose runtime call is running on this thread, for a
    /// callback to reach; null while none is.
    static ACTIVE: Cell<*mut c_void> = const { Cell::new(std::ptr::null_mut()) };
}

/// One function the runtime may call back, by its tag. Each is shared, so a
/// call reads it without copying it out of the table.
pub(super) enum Callback<'p> {
    /// An element callback of a collection.
    Element(Rc<ElementEntry<'p>>),
    /// The trampoline a closure handed to the runtime is called through.
    Closure(Rc<TrampolineShape>),
}

/// An element callback of a collection of `element`s, registered by code in
/// `body`, whose open parameters its plans are read at.
pub(super) struct ElementEntry<'p> {
    callback: ElementCallback,
    element: Type,
    body: &'p Body,
}

/// The machine's callback table: every callback built so far, by tag, and
/// the tag of each by the name it is built for.
#[derive(Default)]
pub(super) struct Callbacks<'p> {
    entries: Vec<Callback<'p>>,
    tags: HashMap<String, u64>,
    /// The fault a callback of the running runtime call stopped at.
    pub(super) pending: Option<Trap>,
}

/// The interpreter's entry for every callback: the machine running a runtime
/// call on this thread does what the callback `tag` names with the words at
/// `args`, and the answer is the word the runtime reads back.
extern "C" fn answer_callback(tag: u64, args: *const u64) -> u64 {
    let active = ACTIVE.with(Cell::get);
    if active.is_null() {
        return 0;
    }
    // SAFETY: `active` was set by `Machine::with_active` from the machine
    // making the runtime call that led here, which touches nothing of itself
    // until that call returns; the reborrow ends before it does. The lifetime
    // the cast names is never relied on: nothing read through the reborrow
    // outlives this call.
    let machine = unsafe { &mut *active.cast::<Machine<'static>>() };
    let answered = std::panic::catch_unwind(AssertUnwindSafe(|| machine.answer(tag, args)));
    answered.unwrap_or_else(|_| {
        // A panic must not unwind into the runtime's frames; the run stops
        // once the runtime call returns, rather than going on with an answer
        // nobody computed.
        (machine.callbacks.pending).get_or_insert_with(|| {
            Trap::Unsupported("a callback the interpreter could not finish".to_string())
        });
        0
    })
}

impl<'p> Machine<'p> {
    /// Makes the call of the runtime entry point `name` with `args`, each
    /// typed as its operand is, into a result of type `result`, with nothing
    /// borrowed while it runs.
    pub(super) fn invoke_typed(
        &mut self,
        name: &str,
        args: &[(u64, &Type)],
        result: &Type,
        at: &At,
    ) -> Result<Option<u64>, Trap> {
        let runtime = self.reached_runtime(name)?;
        let types: Vec<&Type> = args.iter().map(|(_, ty)| *ty).collect();
        let prepared = runtime
            .entry_point(name, &types, result)
            .map_err(|why| at.unsupported(&why))?;
        let Some(entry) = prepared else {
            return (runtime.call(name, args, result)).map_err(|why| at.unsupported(&why));
        };
        let words: Vec<u64> = args.iter().map(|(word, _)| *word).collect();
        // SAFETY: the entry point was prepared for exactly these argument
        // types, one word each.
        self.with_active(|| unsafe { entry.call(&words) })
    }

    /// Makes the call of the runtime entry point `name`, every parameter of
    /// which is one pointer-sized word, with `args`, returning one such word
    /// when `returns`, with nothing borrowed while it runs.
    pub(super) fn invoke_words(
        &mut self,
        name: &str,
        args: &[u64],
        returns: bool,
        at: &At,
    ) -> Result<Option<u64>, Trap> {
        let runtime = self.reached_runtime(name)?;
        let prepared = runtime
            .word_entry_point(name, args.len(), returns)
            .map_err(|why| at.unsupported(&why))?;
        let Some(entry) = prepared else {
            return (runtime.call_words(name, args, returns)).map_err(|why| at.unsupported(&why));
        };
        // SAFETY: the entry point was prepared for one pointer-sized word per
        // argument.
        self.with_active(|| unsafe { entry.call(args) })
    }

    /// The runtime the machine reaches, for a call of `name`.
    fn reached_runtime(&mut self, name: &str) -> Result<&mut (dyn RuntimeCalls + 'p), Trap> {
        self.runtime.as_deref_mut().ok_or_else(|| {
            Trap::Unsupported(format!("`{name}`: the run reaches no runtime library"))
        })
    }

    /// Runs `call`, a call into the runtime, as the machine a callback it
    /// makes reaches, then stops at the fault a callback stopped at, if one
    /// did.
    fn with_active(&mut self, call: impl FnOnce() -> Option<u64>) -> Result<Option<u64>, Trap> {
        let this: *mut Machine<'p> = self;
        let previous = ACTIVE.with(|active| active.replace(this.cast()));
        let answer = call();
        ACTIVE.with(|active| active.set(previous));
        match self.callbacks.pending.take() {
            Some(trap) => Err(trap),
            None => Ok(answer),
        }
    }

    /// Does what the callback `tag` names with the words at `args`.
    fn answer(&mut self, tag: u64, args: *const u64) -> u64 {
        if self.callbacks.pending.is_some() {
            return 0;
        }
        match self.run_callback(tag, args) {
            Ok(word) => word,
            Err(trap) => {
                self.callbacks.pending = Some(trap);
                0
            }
        }
    }

    fn run_callback(&mut self, tag: u64, args: *const u64) -> Result<u64, Trap> {
        let entry = (self.callbacks.entries.get(tag as usize)).ok_or_else(|| {
            Trap::Unsupported(format!(
                "the runtime called back through tag {tag}, which names nothing"
            ))
        })?;
        match entry {
            Callback::Element(entry) => {
                let entry = Rc::clone(entry);
                // SAFETY: the runtime calls an element callback with as many
                // words as its role hands it.
                let words =
                    unsafe { std::slice::from_raw_parts(args, entry.callback.role.arity()) };
                self.run_element_callback(&entry.callback, (&entry.element, entry.body), words)
            }
            Callback::Closure(shape) => {
                let shape = Rc::clone(shape);
                // SAFETY: the runtime calls a closure trampoline with the
                // closure, one address per argument and the result's address.
                let words = unsafe { std::slice::from_raw_parts(args, shape.arguments.len() + 2) };
                self.run_closure_trampoline(&shape, words)
            }
        }
    }

    /// The address of the callback for `entry`, built on first use, which
    /// the runtime calls in `shape`, known by `name`.
    fn callback_address(
        &mut self,
        name: String,
        shape: CallbackShape,
        entry: impl FnOnce() -> Callback<'p>,
        at: &At,
    ) -> Result<u64, Trap> {
        let tag = match self.callbacks.tags.get(&name) {
            Some(tag) => *tag,
            None => {
                let tag = self.callbacks.entries.len() as u64;
                self.callbacks.entries.push(entry());
                self.callbacks.tags.insert(name, tag);
                tag
            }
        };
        let runtime = self.reached_runtime("a callback")?;
        (runtime.callback(answer_callback, tag, shape)).map_err(|why| at.unsupported(&why))
    }

    /// The address of the function the runtime calls `callback` of an
    /// element of `element` through, registered by code in `body`.
    pub(super) fn element_callback_address(
        &mut self,
        callback: &ElementCallback,
        element: &Type,
        body: &'p Body,
        at: &At,
    ) -> Result<u64, Trap> {
        if let CallbackBody::Structural(layout) = &callback.body {
            let runtime = self.reached_runtime(&callback.link_name)?;
            return (runtime.layout_walk(callback.role, layout))
                .map_err(|why| at.unsupported(&why));
        }
        let name = format!(
            "{}/{:?}/{}",
            callback.link_name, callback.role, element.kind
        );
        let shape = CallbackShape {
            words: callback.role.arity(),
            answer: callback.role.answer(),
        };
        let entry = || {
            Callback::Element(Rc::new(ElementEntry {
                callback: callback.clone(),
                element: element.clone(),
                body,
            }))
        };
        self.callback_address(name, shape, entry, at)
    }

    /// The address of the trampoline of `shape`, through which the runtime
    /// calls a closure it is handed.
    pub(super) fn closure_trampoline_address(
        &mut self,
        shape: &TrampolineShape,
        at: &At,
    ) -> Result<u64, Trap> {
        let name = crate::mir::symbol::Symbol::closure_trampoline(shape.clone()).link_name();
        let callback = CallbackShape {
            words: shape.arguments.len() + 2,
            answer: CallbackAnswer::Nothing,
        };
        self.callback_address(
            name,
            callback,
            || Callback::Closure(Rc::new(shape.clone())),
            at,
        )
    }
}

impl<'p> Machine<'p> {
    /// Does what `callback` of an element of `element` says with `words`,
    /// the words the runtime handed it, and answers the word it reads back: a
    /// release and a copy are handed the address of the element's slot, a
    /// question each element.
    fn run_element_callback(
        &mut self,
        callback: &ElementCallback,
        (element, body): (&Type, &'p Body),
        words: &[u64],
    ) -> Result<u64, Trap> {
        let name = callback.link_name.as_str();
        let at = At::entry(name);
        match &callback.body {
            CallbackBody::Release => {
                let slot = self.element_slot(body, element, words, &at)?;
                self.release_member(body, &element.kind, slot, &at)?;
                Ok(0)
            }
            CallbackBody::Retain => {
                let slot = self.element_slot(body, element, words, &at)?;
                self.retain_members(body, &element.kind, slot, &at)?;
                Ok(0)
            }
            CallbackBody::RuntimeCopy(entry) => {
                self.invoke_words(entry, words, false, &at)?;
                let copy = word_in_slot(slot_handed(words), &at)?;
                (self.heap.allocated(copy)).map_err(|fault| heap_trap(fault, &at))?;
                Ok(0)
            }
            CallbackBody::Clone(clone) => {
                let slot = slot_handed(words);
                let element = word_in_slot(slot, &at)?;
                if element == 0 {
                    return Ok(0);
                }
                let copy = self.run_answering_body(&clone.link_name(), &[element], &at)?;
                // SAFETY: `word_in_slot` checked the slot to lie where memory
                // can, and a container hands the slot of a copy to be written.
                unsafe { (slot as *mut u64).write_unaligned(copy) };
                Ok(0)
            }
            CallbackBody::Method { body, withheld } => {
                if let Some(answer) = null_answer(callback.role, words) {
                    return Ok(answer);
                }
                if *withheld {
                    self.method_not_checked(&at)?;
                    return Ok(0);
                }
                self.run_answering_body(&body.link_name(), words, &at)
            }
            CallbackBody::Lowered(lowered) => {
                self.run_answering_body(&lowered.link_name(), words, &at)
            }
            CallbackBody::Structural(_) => Err(at.fault(format!(
                "`{name}`, a walk over the layout of a `{}`, is handed to the runtime compiled \
                 and never calls back",
                element.kind
            ))),
        }
    }

    /// The address of the slot a release or a copy of an `element` is handed,
    /// checked to lie where memory can for as many bytes as the slot holds.
    fn element_slot(
        &self,
        body: &Body,
        element: &Type,
        words: &[u64],
        at: &At,
    ) -> Result<u64, Trap> {
        let slot = slot_handed(words);
        check_handed(slot, frame::size_of(body, &element.kind), at)?;
        Ok(slot)
    }

    /// Runs the body `name` with `words`, each read at the parameter it
    /// meets: a value held as its bytes is read out of the address the word
    /// is, any other value is the word itself. Answers the word the body
    /// returns.
    fn run_answering_body(&mut self, name: &str, words: &[u64], at: &At) -> Result<u64, Trap> {
        let callee = *(self.bodies.get(name)).ok_or_else(|| {
            at.unsupported(&format!(
                "a callback running `{name}`, which the program does not hold"
            ))
        })?;
        let mut args = (words.iter().enumerate())
            .map(|(position, word)| passed_word(callee, Local(position + 1), *word, at))
            .collect::<Result<Vec<_>, _>>()?;
        // A method takes the allocator after its declared parameters; a
        // callback hands it none, as compiled thunks do.
        let allocator = (callee.signature.allocator)
            .filter(|allocator| allocator.0 == args.len() + 1 && allocator.0 <= callee.arg_count);
        if let Some(allocator) = allocator {
            args.push(passed_word(callee, allocator, 0, at)?);
        }
        match self.call_passed(name, args)? {
            Passed::Word(value) => Ok(value.word()),
            Passed::Bytes(bytes) => Err(at.fault(format!(
                "a callback running `{name}` handed back a value held as its {} bytes",
                bytes.len()
            ))),
        }
    }
}

impl Machine<'_> {
    /// Runs the closure the trampoline of `shape` is called with, `words`
    /// being the closure, the address of each argument's bytes and the
    /// address its answer goes to: each argument read out of its address as
    /// the closure's parameter takes it, the answer stored as the closure's
    /// result type holds it.
    fn run_closure_trampoline(
        &mut self,
        shape: &TrampolineShape,
        words: &[u64],
    ) -> Result<u64, Trap> {
        let (&closure, rest) = words
            .split_first()
            .ok_or_else(|| Trap::Unsupported("a closure trampoline handed no closure".into()))?;
        let (&result, arguments) = rest
            .split_last()
            .ok_or_else(|| Trap::Unsupported("a closure trampoline handed no result".into()))?;
        let at = At::entry("a closure trampoline");
        let (callee, callee_body) = self.closure_callee(closure, &at)?;
        let args = (shape.arguments.iter().zip(arguments).enumerate())
            .map(|(position, (argument, address))| {
                // The closure's environment is its first parameter.
                let parameter = Local(position + 2);
                trampoline_argument(callee_body, parameter, (*argument, *address), &at)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let (answer, _) = self.call_closure(closure, &callee, args)?;
        if shape.result.is_none() || result == 0 {
            return Ok(0);
        }
        let kind = &callee_body.local_decls[0].ty.kind;
        match answer {
            Passed::Word(value) => {
                check_handed(result, word_of(kind).bytes(POINTER), &at)?;
                // SAFETY: the runtime hands the address of a slot as wide as
                // the closure's result word, checked to lie where memory can.
                unsafe { frame::store(result, kind, value) }
            }
            Passed::Bytes(bytes) => {
                return Err(at.fault(format!(
                    "a closure the runtime called answered a value held as its {} bytes",
                    bytes.len()
                )))
            }
        }
        Ok(0)
    }
}

/// What the word `word` hands over as the parameter `parameter` of `callee`:
/// the bytes at the address it is, for a value held as its bytes, else the
/// word itself at the parameter's type.
fn passed_word(callee: &Body, parameter: Local, word: u64, at: &At) -> Result<Passed, Trap> {
    let decl = (callee.local_decls.get(parameter.0)).ok_or_else(|| {
        Trap::Unsupported("a callback handing a body more words than it takes".to_string())
    })?;
    let kind = &decl.ty.kind;
    if let Some(layout) = callee.value_layout(kind) {
        check_handed(word, layout.size, at)?;
        // SAFETY: an element held as its bytes is handed as the address of
        // its slot, which spans its layout, checked to lie where memory can.
        return Ok(Passed::Bytes(unsafe { frame::bytes_at(word, layout.size) }));
    }
    Ok(Passed::Word(Value::of_word(
        word,
        kind,
        callee.is_block(kind),
    )))
}

/// What a closure trampoline hands over as the parameter `parameter` of
/// `callee` for `argument`, read out of the slot at `address`.
fn trampoline_argument(
    callee: &Body,
    parameter: Local,
    (argument, address): (TrampolineArgument, u64),
    at: &At,
) -> Result<Passed, Trap> {
    let decl = (callee.local_decls.get(parameter.0)).ok_or_else(|| {
        Trap::Unsupported("a closure trampoline handing more arguments than it takes".into())
    })?;
    let kind = &decl.ty.kind;
    match argument {
        TrampolineArgument::Address => passed_word(callee, parameter, address, at),
        TrampolineArgument::Word(_) => {
            check_handed(address, word_of(kind).bytes(POINTER), at)?;
            // SAFETY: the runtime hands the address of an element slot
            // holding a value of the closure's parameter type, checked to lie
            // where memory can.
            Ok(Passed::Word(unsafe {
                frame::load(address, kind, callee.is_block(kind))
            }))
        }
    }
}

/// Checks that the `size` bytes at `address`, which the runtime handed a
/// callback, lie where memory can, before anything reads or writes them.
fn check_handed(address: u64, size: u32, at: &At) -> Result<(), Trap> {
    check_span(address, u64::from(size)).map_err(|fault| heap_trap(fault, at))
}

/// The address of the slot a release or a copy is handed, its one word.
fn slot_handed(words: &[u64]) -> u64 {
    words.first().copied().unwrap_or_default()
}

/// The reference the element slot at `slot` holds, the slot checked to lie
/// where memory can before it is read.
fn word_in_slot(slot: u64, at: &At) -> Result<u64, Trap> {
    check_handed(slot, POINTER, at)?;
    // SAFETY: the runtime hands the address of a slot one word wide.
    Ok(unsafe { (slot as *const u64).read_unaligned() })
}

/// The answer a question of two elements has when either word is null,
/// asked without calling the method: a null orders first, and two nulls
/// alone match. `None` when neither is null.
fn null_answer(role: CallbackRole, words: &[u64]) -> Option<u64> {
    let left = words.first().is_some_and(|word| *word == 0);
    let right = words.get(1).is_some_and(|word| *word == 0);
    if !left && !right {
        return None;
    }
    match role {
        CallbackRole::Compare => Some((i64::from(right) - i64::from(left)) as u64),
        CallbackRole::Equals => Some(u64::from(left == right)),
        CallbackRole::Drop | CallbackRole::Clone | CallbackRole::Hash => Some(0),
    }
}
