// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! How the interpreter reaches the runtime library, and how the runtime
//! reaches back.
//!
//! The interpreter reads MIR and owns no backend, so it asks a
//! [`RuntimeCalls`] to run an entry point. The backend that knows how the
//! compiled program calls the runtime implements it, with the signature it
//! builds for that call from the types of its operands, so a call from the
//! interpreter is made exactly as a call from compiled code.
//!
//! The runtime calls back into compiled code: a collection's element
//! callbacks, a closure handed to an entry point. Where the compiled program
//! hands the runtime the address of such a function, the interpreter hands
//! the address of one the backend builds for it ([`RuntimeCalls::callback`]),
//! which hands the words it is called with to the interpreter's
//! [`CallbackEntry`]. So that a callback can reach the machine, a call is
//! prepared first ([`EntryPoint`]) and made with nothing borrowed. A walk
//! over an element's layout, which no body spells, is not a callback: the
//! backend compiles it from the layout the element plan names, as it does
//! for the compiled program ([`RuntimeCalls::layout_walk`]).

use crate::ast::types::Type;
use crate::mir::type_facts::{CallbackAnswer, CallbackRole, ValueLayout};

/// A compiled trampoline: `(target, args, result)`. It loads one argument
/// word per parameter of the shape it was compiled for out of `args`, calls
/// `target` and stores the word it returns in `result`.
pub type Trampoline = unsafe extern "C" fn(*const u8, *const u64, *mut u64);

/// The interpreter's way back in: handed what a callback is for (`tag`) and
/// the address of the words the runtime called it with, in order; it answers
/// the word the callback hands back.
pub type CallbackEntry = extern "C" fn(tag: u64, args: *const u64) -> u64;

/// A runtime entry point prepared for a call: making the call borrows
/// nothing, so the runtime may call back into the interpreter while it runs.
#[derive(Clone, Copy)]
pub struct EntryPoint {
    trampoline: Trampoline,
    target: *const u8,
    returns: bool,
}

impl EntryPoint {
    /// The entry point at `target`, called through `trampoline`, returning a
    /// word when `returns`.
    ///
    /// # Safety
    ///
    /// `trampoline` was compiled for the signature `target` is declared
    /// with, and that signature returns a word exactly when `returns`.
    pub unsafe fn new(trampoline: Trampoline, target: *const u8, returns: bool) -> Self {
        EntryPoint {
            trampoline,
            target,
            returns,
        }
    }

    /// Makes the call with `args`, handing back the word the entry point
    /// returns, if it returns one.
    ///
    /// # Safety
    ///
    /// `args` holds one word per parameter of the signature the entry point
    /// was prepared for, each the bits of a value of its parameter's type.
    pub unsafe fn call(&self, args: &[u64]) -> Option<u64> {
        let mut result = 0u64;
        // SAFETY: as the caller and `new` state.
        unsafe { (self.trampoline)(self.target, args.as_ptr(), &mut result) };
        self.returns.then_some(result)
    }
}

/// The shape of a function the runtime calls back: how many pointer-sized
/// words it is handed and what it answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CallbackShape {
    pub words: usize,
    pub answer: CallbackAnswer,
}

/// Runs runtime entry points by their C names.
///
/// An argument and the result travel as the bits of one machine word: an
/// integer as its two's-complement low bits, a float as its IEEE bits, an
/// address as itself. Each comes with the MIR type its operand or its
/// destination has, which is what the call's signature is built from, as
/// codegen builds it at the call site.
pub trait RuntimeCalls {
    /// Runs the entry point `name` with `args`, handing back a word of type
    /// `result`, or `None` when `result` is `void`; an error names why the
    /// call could not be made.
    fn call(
        &mut self,
        name: &str,
        args: &[(u64, &Type)],
        result: &Type,
    ) -> Result<Option<u64>, String>;

    /// Runs the entry point `name`, every parameter of which is one
    /// pointer-sized word, as the release of a value calls it; it hands back
    /// one such word when `returns`.
    fn call_words(
        &mut self,
        name: &str,
        args: &[u64],
        returns: bool,
    ) -> Result<Option<u64>, String>;

    /// The entry point `name`, prepared for arguments of the types `args`
    /// and a result of type `result`, as [`Self::call`] makes it; `None`
    /// from a runtime that makes a call only while it is borrowed, which
    /// then calls nothing back.
    fn entry_point(
        &mut self,
        _name: &str,
        _args: &[&Type],
        _result: &Type,
    ) -> Result<Option<EntryPoint>, String> {
        Ok(None)
    }

    /// The entry point `name` of `words` pointer-sized parameters, prepared
    /// as [`Self::call_words`] makes it; `None` as for
    /// [`Self::entry_point`].
    fn word_entry_point(
        &mut self,
        _name: &str,
        _words: usize,
        _returns: bool,
    ) -> Result<Option<EntryPoint>, String> {
        Ok(None)
    }

    /// The query the runtime's heap guard answers whether a word is the
    /// payload of a live block with, prepared for one pointer-sized word and
    /// answering a word that is zero for no; `None` from a runtime that
    /// keeps no guard, whose blocks are then trusted as they are now.
    ///
    /// The guard tracks every block the runtime allocates, the ones the
    /// interpreter first meets in memory the runtime wrote included, so a
    /// word it refutes is no block. With the guard off the query refutes
    /// nothing.
    fn live_block_query(&mut self) -> Result<Option<EntryPoint>, String> {
        Ok(None)
    }

    /// The address of a function of `shape` the runtime may call: it hands
    /// `tag` and the address of the words it is called with to `entry`, and
    /// answers what `entry` answers, narrowed to `shape`'s answer. A runtime
    /// that builds no such function says so.
    fn callback(
        &mut self,
        _entry: CallbackEntry,
        _tag: u64,
        shape: CallbackShape,
    ) -> Result<u64, String> {
        Err(format!(
            "no function the runtime calls back with {} words is built",
            shape.words
        ))
    }

    /// The address of the walk `role` over values laid out as `layout`,
    /// which the runtime calls with their addresses: the function the
    /// compiled program links for it, compiled by the same emitter from the
    /// same layout. A runtime that compiles no walk says so.
    fn layout_walk(&mut self, role: CallbackRole, _layout: &ValueLayout) -> Result<u64, String> {
        Err(format!("no {role:?} walk over a layout is compiled"))
    }
}
