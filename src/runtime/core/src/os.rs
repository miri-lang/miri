// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Environment and platform information for the Miri runtime.
//!
//! Provides environment variable access and program arguments.
//!
//! # The environment table
//!
//! When the library loads, the runtime copies the process environment into a
//! table it owns, and `miri_rt_env_has`, `miri_rt_env_get` and
//! `miri_rt_env_set` read and write that table under its lock. Nothing here
//! writes the process environment: writing it may move the C library's
//! environment block while another thread (a GPU driver thread, the profiler's
//! sampler) is inside `getenv`, which then reads freed memory. The cost is that
//! a C library running in the same process never sees a variable the program
//! sets.
//!
//! # Status Channel
//!
//! `miri_rt_env_set` uses a thread-local status code to report errors, similar
//! to the filesystem module. Status codes:
//! - 0 = success
//! - 1 = invalid variable name (empty, contains `=` or NUL)
//! - 2 = invalid variable value (contains NUL)
//! - 3 = any other failure (a null pointer was handed over)

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use crate::guard;
use crate::string::{new_string, MiriString};

/// The program's environment: the process environment as it was when the
/// library loaded, overlaid by every `miri_rt_env_set`.
///
/// A child-process API, once the standard library has one, hands this table to
/// the child explicitly, because the process environment does not carry what
/// the program set.
static ENV_TABLE: OnceLock<Mutex<BTreeMap<String, String>>> = OnceLock::new();

/// Copies the process environment.
///
/// The copy runs before `main`, so the table is an ordered map: a hash map
/// would seed its hasher from the operating system at that point.
///
/// An entry whose name or value is not UTF-8 is left out, because a Miri String
/// is UTF-8 and `Env.get` has always reported such a variable unset. Where a
/// name appears twice, the first entry wins, as it does for `getenv`.
fn process_environment() -> BTreeMap<String, String> {
    let mut table = BTreeMap::new();
    for (name, value) in std::env::vars_os() {
        if let (Ok(name), Ok(value)) = (name.into_string(), value.into_string()) {
            table.entry(name).or_insert(value);
        }
    }
    table
}

/// Locks the environment table. It is filled at load on the platforms with a
/// load-time hook below, and on first use everywhere else.
fn env_table() -> MutexGuard<'static, BTreeMap<String, String>> {
    ENV_TABLE
        .get_or_init(|| Mutex::new(process_environment()))
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// Fills the environment table before `main` runs, so that no environment
/// call the program makes reaches the C library.
extern "C" fn copy_environment_at_load() {
    drop(env_table());
}

#[cfg(target_os = "macos")]
#[link_section = "__DATA,__mod_init_func"]
#[used]
static COPY_ENVIRONMENT_AT_LOAD_MACOS: extern "C" fn() = copy_environment_at_load;

#[cfg(target_os = "linux")]
#[link_section = ".init_array"]
#[used]
static COPY_ENVIRONMENT_AT_LOAD_LINUX: extern "C" fn() = copy_environment_at_load;

thread_local! {
    /// Thread-local status code for the last environment operation.
    /// 0 = success, 1-3 = error codes (see module doc).
    static ENV_STATUS: RefCell<i64> = const { RefCell::new(0) };
    /// Holds the OS error message for the last failure (populated only when status == 3).
    static ENV_ERROR_MESSAGE: RefCell<String> = const { RefCell::new(String::new()) };
}

/// Sets the thread-local status code and clears the error message on success.
fn set_env_status(code: i64, msg: String) {
    ENV_STATUS.with(|s| {
        *s.borrow_mut() = code;
    });
    if code != 0 {
        ENV_ERROR_MESSAGE.with(|m| {
            *m.borrow_mut() = msg;
        });
    } else {
        ENV_ERROR_MESSAGE.with(|m| {
            m.borrow_mut().clear();
        });
    }
}

/// Snapshot of command-line arguments (excluding argv[0]).
/// Captured once and reused for consistent `length()` and `element_at()` calls.
static ARGS_SNAPSHOT: OnceLock<Vec<String>> = OnceLock::new();

/// The arguments the program was started with, excluding argv[0].
///
/// Captured on first use and reused afterwards, so `length()` and `element_at()`
/// cannot disagree part-way through a loop. An argument that is not valid UTF-8 is
/// converted lossily, because a Miri String is UTF-8.
fn args_snapshot() -> &'static Vec<String> {
    ARGS_SNAPSHOT.get_or_init(|| {
        std::env::args_os()
            .skip(1)
            .map(|arg| arg.to_string_lossy().to_string())
            .collect()
    })
}

pub mod ffi {
    use super::*;

    /// Checks whether a variable is set in the environment table.
    /// Returns 1 if set, 0 if not. Never fails (always status = 0).
    ///
    /// # Safety
    /// The caller must ensure that `name` is a valid pointer to a MiriString.
    #[no_mangle]
    pub unsafe extern "C" fn miri_rt_env_has(name: *const MiriString) -> i64 {
        if name.is_null() {
            set_env_status(0, String::new());
            return 0;
        }

        // Defense in depth: validate managed pointer on FFI entry under MIRI_HEAP_GUARD
        guard::guard_check(name as *mut u8);

        let name_str = (*name).as_str();
        set_env_status(0, String::new());
        i64::from(env_table().contains_key(name_str))
    }

    /// Retrieves the value of a variable from the environment table.
    /// Returns a newly allocated MiriString on success, empty string on failure.
    ///
    /// Status codes:
    /// - 0 = success (variable was set)
    /// - 0 = success but variable is unset (returns empty string and status 0)
    ///   Note: Use `miri_rt_env_has` to distinguish "unset" from "set to empty".
    ///
    /// # Safety
    /// The caller must ensure that `name` is a valid pointer to a MiriString.
    /// The returned pointer must be DecRef'd by the caller when no longer needed.
    #[no_mangle]
    pub unsafe extern "C" fn miri_rt_env_get(name: *const MiriString) -> *mut MiriString {
        if name.is_null() {
            set_env_status(0, String::new());
            return new_string("");
        }

        // Defense in depth: validate managed pointer on FFI entry under MIRI_HEAP_GUARD
        guard::guard_check(name as *mut u8);

        let name_str = (*name).as_str();
        set_env_status(0, String::new());
        let table = env_table();
        new_string(table.get(name_str).map_or("", String::as_str))
    }

    /// Sets a variable in the environment table and returns whether an existing
    /// value was replaced. The process environment is left as it was (see the
    /// module doc).
    ///
    /// Status codes:
    /// - 0 = success (return value indicates if replaced)
    /// - 1 = invalid name (empty, contains `=` or NUL)
    /// - 2 = invalid value (contains NUL)
    /// - 3 = a null pointer was handed over
    ///
    /// Returns i64: 1 if an existing value was replaced, 0 if newly created.
    ///
    /// # Safety
    /// The caller must ensure that both `name` and `value` are valid pointers to MiriStrings.
    #[no_mangle]
    pub unsafe extern "C" fn miri_rt_env_set(
        name: *const MiriString,
        value: *const MiriString,
    ) -> i64 {
        if name.is_null() || value.is_null() {
            set_env_status(3, "null pointer".to_string());
            return 0;
        }

        // Defense in depth: validate managed pointers on FFI entry under MIRI_HEAP_GUARD
        guard::guard_check(name as *mut u8);
        guard::guard_check(value as *mut u8);

        let name_str = (*name).as_str();
        let value_str = (*value).as_str();

        // Validate name
        if name_str.is_empty() {
            set_env_status(1, String::new());
            return 0;
        }
        if name_str.contains('=') || name_str.contains('\0') {
            set_env_status(1, String::new());
            return 0;
        }

        // Validate value
        if value_str.contains('\0') {
            set_env_status(2, String::new());
            return 0;
        }

        let replaced = env_table()
            .insert(name_str.to_owned(), value_str.to_owned())
            .is_some();
        set_env_status(0, String::new());
        i64::from(replaced)
    }

    /// Sets the program's arguments, as `miri_rt_args_count` and
    /// `miri_rt_args_at` read them, unless they have been read already.
    ///
    /// The reference interpreter runs a program inside the compiler's own
    /// process, whose command line is not the program's; it hands the
    /// program's arguments over here before the program starts. `joined`
    /// holds `len` bytes: each argument followed by a NUL byte. Returns 1
    /// when the arguments were set, 0 when they had been read already.
    ///
    /// # Safety
    /// `joined` must point to `len` readable bytes, or be null when `len` is 0.
    #[no_mangle]
    pub unsafe extern "C" fn miri_rt_args_set(joined: *const u8, len: i64) -> i64 {
        let bytes: &[u8] = if joined.is_null() || len <= 0 {
            &[]
        } else {
            // SAFETY: the caller hands `len` readable bytes at `joined`.
            unsafe { std::slice::from_raw_parts(joined, len as usize) }
        };
        let args: Vec<String> = bytes
            .split(|byte| *byte == 0)
            .take(bytes.iter().filter(|byte| **byte == 0).count())
            .map(|arg| String::from_utf8_lossy(arg).into_owned())
            .collect();
        i64::from(ARGS_SNAPSHOT.set(args).is_ok())
    }

    /// Returns the number of command-line arguments (excluding argv[0]).
    ///
    /// # Safety
    /// Always safe; no memory access beyond the OnceLock.
    #[no_mangle]
    pub extern "C" fn miri_rt_args_count() -> i64 {
        args_snapshot().len() as i64
    }

    /// Returns the argument at the given 0-based index, which does not include
    /// argv[0]. An out-of-range index reports the bounds and terminates the
    /// process, the way array indexing does.
    ///
    /// Allocates and returns a MiriString with RC=1. Caller must DecRef it.
    ///
    /// # Safety
    /// Always safe; an out-of-range index exits rather than reading out of bounds.
    #[no_mangle]
    pub extern "C" fn miri_rt_args_at(index: i64) -> *mut MiriString {
        let args = args_snapshot();

        if index < 0 || index as usize >= args.len() {
            crate::trap::trap(
                crate::trap::code::INDEX_OUT_OF_BOUNDS,
                &format!(
                    "args index out of bounds: index {} not in range [0, {})",
                    index,
                    args.len()
                ),
            );
        }

        new_string(&args[index as usize])
    }

    /// Returns the platform name (e.g. "macos", "linux", "windows").
    ///
    /// Allocates and returns a MiriString with RC=1. Caller must DecRef it.
    ///
    /// # Safety
    /// Always safe; returns a compile-time constant.
    #[no_mangle]
    pub extern "C" fn miri_rt_platform() -> *mut MiriString {
        let platform = std::env::consts::OS;
        new_string(platform)
    }

    /// Returns the status code of the last environment operation.
    /// 0 = success, 1-3 = error codes (see module doc).
    ///
    /// # Safety
    /// Always safe; no memory access.
    #[no_mangle]
    pub extern "C" fn miri_rt_env_status() -> i64 {
        ENV_STATUS.with(|s| *s.borrow())
    }

    /// Returns the OS error message of the last failure (status == 3).
    /// Empty string if the last operation succeeded or failed with a non-Other error.
    ///
    /// Allocates and returns a MiriString with RC=1. Caller must DecRef it.
    ///
    /// # Safety
    /// Always safe; thread-local storage access only.
    #[no_mangle]
    pub extern "C" fn miri_rt_env_error_message() -> *mut MiriString {
        ENV_ERROR_MESSAGE.with(|m| new_string(&m.borrow()))
    }
}

#[cfg(test)]
mod tests {
    /// No other unit test touches the environment table, so it is filled here
    /// only if the load-time copy ran before the test harness started.
    #[test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn the_environment_table_is_filled_before_main_runs() {
        assert!(super::ENV_TABLE.get().is_some());
    }
}
