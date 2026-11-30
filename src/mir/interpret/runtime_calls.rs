// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! How the interpreter reaches the runtime library.
//!
//! The interpreter reads MIR and owns no backend, so it asks a
//! [`RuntimeCalls`] to run an entry point. The backend that knows how the
//! compiled program calls the runtime implements it, with the signature it
//! builds for that call from the types of its operands, so a call from the
//! interpreter is made exactly as a call from compiled code.

use crate::ast::types::Type;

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
}
