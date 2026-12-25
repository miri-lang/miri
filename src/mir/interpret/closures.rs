// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Closures: counted blocks built, called and released as codegen builds,
//! calls and releases them.
//!
//! - **Built from its environment.** A closure literal is a block of its own
//!   whose payload begins with the [`ClosureHeader`] (`abi::layout`), each
//!   capture stored past it in the slot the closure's [`ClosureEnv`] gives
//!   it, held as that slot holds it: a word or a scalar in place, a value
//!   held as its bytes copied in whole.
//! - **The header names its function and its plan.** The function word
//!   names the body a call enters: the address of that MIR body, the
//!   interpreter's stand-in for the code address compiled code stores, read
//!   back only here. The drop word is null when releasing the environment
//!   releases nothing, as codegen leaves it, and otherwise names the
//!   environment whose plan releases it.
//! - **Called through its header.** A call through a closure value reads the
//!   body the function word names and runs it with the closure as its first
//!   argument, which the body opens as its compiled entry does: each capture
//!   loaded out of its slot into the local the body holds it in.
//! - **Released by its plan.** A closure whose last reference goes releases
//!   the counted captures its environment's plan names, then frees the
//!   block; with a null drop word it is freed in place.
//!
//! [`ClosureHeader`]: crate::abi::layout::ClosureHeader

use std::rc::Rc;

use super::collections::header_word;
use super::frame::{self, Frame, POINTER};
use super::heap::offset_into;
use super::machine::{heap_trap, At, Machine, Passed, Trap};
use super::scalar::Value;
use crate::abi::layout as abi;
use crate::mir::symbol::Symbol;
use crate::mir::type_facts::payload_layout::{Member, Word};
use crate::mir::type_facts::{CaptureHeld, CaptureSlot, ClosureEnv, DroppedMembers};
use crate::mir::{Body, Local, Operand, Place};

impl<'p> Machine<'p> {
    /// Builds the closure `closure` from its `captures`, as codegen builds
    /// one: a block holding the header and every capture in its slot, and
    /// hands back the block's address.
    pub(super) fn build_closure(
        &mut self,
        body: &Body,
        frame: &Frame,
        (closure, captures): (&Symbol, &[Operand]),
        at: &At,
    ) -> Result<Value, Trap> {
        let env = self.closure_env(closure, at)?;
        if env.layout.slots.len() != captures.len() {
            return Err(at.fault(format!(
                "a value of {} is built from {} captures, but its environment holds {}",
                closure.written(),
                captures.len(),
                env.layout.slots.len()
            )));
        }
        let function = self.function_word(closure, at)?;
        let drop = match env.plan.releases_anything() {
            true => env as *const ClosureEnv as u64,
            false => 0,
        };
        let payload = self.allocate(capture_offset(env.layout.captures_bytes), at)?;
        // SAFETY: the block just allocated starts with the header's words.
        unsafe {
            store_word(payload, abi::CLOSURE_FUNCTION, function);
            store_word(payload, abi::CLOSURE_DROP, drop);
        }
        for (operand, slot) in captures.iter().zip(&env.layout.slots) {
            let member = capture_member(slot);
            let address = payload + u64::from(capture_offset(slot.offset));
            self.store_into(body, frame, (address, &member), operand, at)?;
        }
        Ok(Value::Addr(payload))
    }

    /// Loads each capture of the closure `body` is the body of, out of the
    /// environment its first parameter holds, into the local the body holds
    /// it in, as the slot the environment gives it holds it.
    pub(super) fn open_environment(
        &self,
        body: &Body,
        frame: &mut Frame,
        at: &At,
    ) -> Result<(), Trap> {
        let env =
            (self.dispatch.and_then(|facts| facts.closure_of_body(body))).ok_or_else(|| {
                at.fault("a body loads captures, but no environment is settled for it")
            })?;
        let locals = &body.captures.env_capture_locals;
        if env.layout.slots.len() != locals.len() {
            return Err(at.fault(format!(
                "a body loads {} captures, but its environment holds {}",
                locals.len(),
                env.layout.slots.len()
            )));
        }
        let closure = self
            .read_place(body, frame, &Place::new(Local(1)), at)?
            .word();
        (self.heap.check_known_live(closure)).map_err(|fault| heap_trap(fault, at))?;
        for (local, slot) in locals.iter().zip(&env.layout.slots) {
            let place = Place::new(*local);
            let address = capture_address(closure, slot, at)?;
            match capture_member(slot) {
                Member::Inline(layout) => {
                    // SAFETY: the slot spans the value's bytes in the live
                    // closure block.
                    let bytes = unsafe { frame::bytes_at(address, layout.size) };
                    self.write_bytes(body, frame, &place, &bytes, at)?;
                }
                Member::Word(_) => {
                    let kind = &body.local_decls[local.0].ty.kind;
                    // SAFETY: the slot holds a word of the capture's type in
                    // the live closure block.
                    let value = unsafe { frame::load(address, kind, body.is_counted(kind)) };
                    self.write_place(body, frame, &place, value, at)?;
                }
            }
        }
        Ok(())
    }

    /// The body the function word of the closure at `closure` names, by its
    /// name and as the program holds it.
    pub(super) fn closure_callee(
        &self,
        closure: u64,
        at: &At,
    ) -> Result<(Rc<str>, &'p Body), Trap> {
        (self.heap.check_known_live(closure)).map_err(|fault| heap_trap(fault, at))?;
        // SAFETY: a live closure block starts with its header.
        let word = unsafe { header_word(closure, abi::CLOSURE_FUNCTION) };
        let name = (self.closure_bodies.get(&word)).ok_or_else(|| {
            at.fault(format!(
                "a call through a closure whose function word {word:#x} names no body"
            ))
        })?;
        let body = (self.bodies.get(&**name).copied()).ok_or_else(|| {
            at.fault(format!("a closure names `{name}`, which the program lacks"))
        })?;
        Ok((Rc::clone(name), body))
    }

    /// Runs the closure at `closure`, whose body is `callee`, with `args`:
    /// the closure itself goes first, as the environment its body opens.
    /// Hands back the result and what each argument's `out` parameter holds
    /// when the body returns, by the position of the argument.
    pub(super) fn call_closure(
        &mut self,
        closure: u64,
        callee: &str,
        args: Vec<Passed>,
    ) -> Result<(Passed, Vec<Option<Passed>>), Trap> {
        let passed = std::iter::once(Passed::Word(Value::Addr(closure)))
            .chain(args)
            .collect();
        let (result, mut handed_back) = self.call_body(callee, passed)?;
        if !handed_back.is_empty() {
            handed_back.remove(0);
        }
        Ok((result, handed_back))
    }

    /// Releases the closure at `address`, whose last reference went: the
    /// counted captures its environment's plan names, when its drop word
    /// names that environment, then the block.
    pub(super) fn release_closure(&mut self, address: u64, at: &At) -> Result<(), Trap> {
        // SAFETY: a closure block whose count just went starts with its header.
        let drop = unsafe { header_word(address, abi::CLOSURE_DROP) };
        if drop != 0 {
            let (_, lambda) = self.closure_callee(address, at)?;
            let env = (self
                .dispatch
                .and_then(|facts| facts.closure_of_body(lambda)))
            .filter(|env| *env as *const ClosureEnv as u64 == drop)
            .ok_or_else(|| {
                at.fault(format!(
                    "a closure whose drop word {drop:#x} names no environment of its body"
                ))
            })?;
            self.release_captures(lambda, env, address, at)?;
        }
        self.free_block(address, at)
    }

    /// Releases each counted capture `env`'s plan names, out of the closure
    /// at `address` whose body is `lambda`.
    fn release_captures(
        &mut self,
        lambda: &Body,
        env: &ClosureEnv,
        address: u64,
        at: &At,
    ) -> Result<(), Trap> {
        let counted = match &env.plan.members {
            DroppedMembers::Fields(counted) => counted,
            DroppedMembers::Variants(_) => {
                return Err(at.fault("a closure environment planned as an enum's variants"))
            }
        };
        for capture in counted {
            let slot = (env.layout.slots.get(capture.index)).ok_or_else(|| {
                at.fault(format!(
                    "a closure releases capture {}, which it lacks",
                    capture.index
                ))
            })?;
            let held = capture_address(address, slot, at)?;
            self.release_member(lambda, &capture.ty.kind, held, at)?;
        }
        Ok(())
    }

    /// The environment the type facts settled for `closure`.
    fn closure_env(&self, closure: &Symbol, at: &At) -> Result<&'p ClosureEnv, Trap> {
        let facts = (self.dispatch).ok_or_else(|| {
            at.unsupported("a closure, with no type facts to lay its environment out by")
        })?;
        facts.closure_env(closure).ok_or_else(|| {
            at.fault(format!(
                "a value of {} is built, but the type facts hold no environment for it",
                closure.written()
            ))
        })
    }

    /// The function word of a closure whose body is `closure`'s: the address
    /// of that body, remembered so a call through the word finds it.
    fn function_word(&mut self, closure: &Symbol, at: &At) -> Result<u64, Trap> {
        let name = closure.link_name();
        let body = (self.bodies.get(&name).copied()).ok_or_else(|| {
            at.fault(format!(
                "a value of {} is built, but the program holds no body `{name}`",
                closure.written()
            ))
        })?;
        let word = body as *const Body as u64;
        self.closure_bodies
            .entry(word)
            .or_insert_with(|| name.into());
        Ok(word)
    }
}

/// The byte offset in a closure's payload of the byte `past_header` bytes
/// past its header, where a capture slot of its environment starts; for the
/// bytes the captures span, the payload's size.
fn capture_offset(past_header: u32) -> u32 {
    abi::CLOSURE_CAPTURES as u32 * POINTER + past_header
}

/// The address of the capture `slot` holds in the closure at `closure`.
fn capture_address(closure: u64, slot: &CaptureSlot, at: &At) -> Result<u64, Trap> {
    let offset = u64::from(capture_offset(slot.offset));
    offset_into(closure, offset).map_err(|fault| heap_trap(fault, at))
}

/// The member a capture held as `slot` holds it is stored and loaded as: a
/// scalar at its own width, a word at the pointer's, a value held as its
/// bytes inline.
fn capture_member(slot: &CaptureSlot) -> Member {
    match &slot.held {
        CaptureHeld::Scalar(scalar) => Member::Word(Word::of_scalar(*scalar)),
        CaptureHeld::Word => Member::Word(Word::Pointer),
        CaptureHeld::Bytes(layout) => Member::Inline(layout.clone()),
    }
}

/// Writes `word` into word `index` of the header at `block`.
///
/// # Safety
///
/// `block` is the payload of a live block whose header holds word `index`.
unsafe fn store_word(block: u64, index: usize, word: u64) {
    let address = block as usize + index * POINTER as usize;
    // SAFETY: as the caller states.
    unsafe { std::ptr::write(address as *mut u64, word) };
}
