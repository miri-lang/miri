// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Miri Runtime Core
//!
//! Provides fundamental runtime services for compiled Miri programs:
//! - [`alloc`] — Memory allocation primitives wrapping the system allocator.
//! - [`array`] — Fixed-size array type ([`MiriArray`]) with FFI interface.
//! - [`element_bytes`] — How an element handed over by address fills a container slot.
//! - [`element_identity`] — Deciding whether two container elements are the same.
//! - [`element_order`] — Ordering the elements of a type-erased container.
//! - [`int128`] — Division, remainder and float conversion for the 128-bit integer widths.
//! - [`io`] — Standard I/O operations (print, println, eprint, eprintln).
//! - [`list`] — Dynamic list type ([`MiriList`]) with FFI interface.
//! - [`map`] — Hash map type ([`MiriMap`]) with FFI interface.
//! - [`set`] — Hash set type ([`MiriSet`]) with FFI interface.
//! - `slot_cursor` — Positional access into a hash table without a rescan per step.
//! - [`string`] — UTF-8 string type ([`MiriString`]) with full FFI interface.
//! - [`time`] — Time utilities.
//!
//! All public FFI functions use `#[no_mangle] extern "C"` for C-compatible FFI,
//! allowing compiled Miri code to call them via the linker.

/// The meaning of each bit of the GPU fault word, compiled into the compiler
/// too.
#[path = "../../../abi/gpu_fault.rs"]
pub mod abi_gpu_fault;
/// The layout facts compiled code relies on, compiled into the compiler too.
#[path = "../../../abi/layout.rs"]
pub mod abi_layout;
pub mod alloc;
pub mod alloc_count;
pub mod array;
pub mod block_cache;
pub mod element_bytes;
pub mod element_callbacks;
pub mod element_identity;
pub mod element_order;
pub mod fs;
pub mod guard;
pub mod handler_config;
pub mod hash;
pub mod hooked_blocks;
pub mod int128;
pub mod io;
pub(crate) mod isolated_call;
pub mod list;
pub mod map;
pub mod os;
pub mod place;
pub mod process;
pub mod profile;
pub mod rc;
pub mod rc_stats;
pub mod regex;
pub mod release;
pub mod set;
pub mod shutdown;
pub(crate) mod slot_cursor;
#[cfg(unix)]
mod stack_overflow;
pub mod string;
pub mod time;
pub(crate) mod trap;

// Internal RC helpers (used by other runtime modules)
pub use rc::*;

// Allocation count accessors (used by tests)
pub use alloc_count::{get_buffer_count, get_inline_count, get_raw_count, get_rc_count};

// Struct types accessible at crate root (needed by module-internal tests and cross-module code)
pub use array::MiriArray;
pub use list::MiriList;
pub use map::MiriMap;
pub use set::MiriSet;
pub use string::MiriString;

// Stable FFI interface — all miri_rt_* and miri_alloc* symbols at crate root.
// This preserves `crate::miri_rt_list_new()` style calls used in array.rs and tests.
pub use alloc::ffi::*;
pub use array::ffi::*;
pub use block_cache::ffi::*;
pub use fs::ffi::*;
pub use hash::ffi::*;
pub use int128::ffi::*;
pub use io::ffi::*;
pub use list::ffi::*;
pub use map::ffi::*;
pub use os::ffi::*;
pub use process::ffi::*;
pub use profile::ffi::*;
pub use regex::ffi::*;
pub use release::*;
pub use set::ffi::*;
pub use string::ffi::*;
pub use time::ffi::*;
