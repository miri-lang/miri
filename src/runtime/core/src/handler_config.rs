// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Enablement predicates for allocation counting and leak checking, and the
//! runtime's load-time initialization. The reports these predicates gate run
//! in the shutdown routine (`shutdown.rs`).

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

/// Every environment variable that asks the runtime to check or count what
/// compiled code does with the heap.
const CHECK_VARIABLES: [&str; 5] = [
    "MIRI_HEAP_GUARD",
    "MIRI_LEAK_CHECK",
    "MIRI_ALLOC_COUNT",
    "MIRI_RC_STATS",
    "MIRI_HOOK_CHECK",
];

/// Set when the program's entry point reported that it was compiled without
/// the hooks the checks rely on.
static CHECKS_COMPILED_OUT: AtomicBool = AtomicBool::new(false);

/// Whether the program was compiled without the checking hooks, so no check
/// or counter may run: one that saw the runtime's own allocations and none of
/// compiled code's would report on half a program.
pub fn checks_compiled_out() -> bool {
    CHECKS_COMPILED_OUT.load(Ordering::Relaxed)
}

/// Whether `name` is set to `1` in the environment.
fn is_requested(name: &str) -> bool {
    std::env::var(name).as_deref() == Ok("1")
}

/// Whether the allocation counter was requested via MIRI_ALLOC_COUNT=1.
pub fn is_alloc_count_enabled() -> bool {
    !checks_compiled_out() && is_requested("MIRI_ALLOC_COUNT")
}

/// Whether the allocation-balance check was asked for.
pub fn is_leak_check_enabled() -> bool {
    !checks_compiled_out() && is_requested("MIRI_LEAK_CHECK")
}

/// Whether the check that a block whose release runs a drop hook keeps one
/// holder was asked for via MIRI_HOOK_CHECK=1.
/// Read once: compiled code asks at every hooked block it builds.
pub fn is_hook_check_enabled() -> bool {
    static REQUESTED: OnceLock<bool> = OnceLock::new();
    !checks_compiled_out() && *REQUESTED.get_or_init(|| is_requested("MIRI_HOOK_CHECK"))
}

/// Called once, first thing, by the entry point of a release build, whose
/// compiled code carries none of the checking hooks. Settles the tracking
/// state to off, keeps every check and counter off from here on, and names on
/// stderr each one the environment asked for, so it is not ignored silently.
#[no_mangle]
pub extern "C" fn miri_rt_checks_compiled_out() {
    CHECKS_COMPILED_OUT.store(true, Ordering::Relaxed);
    crate::guard::miri_rt_tracking_state.store(crate::guard::TRACKING_OFF, Ordering::Relaxed);
    let asked: Vec<&str> = CHECK_VARIABLES
        .into_iter()
        .filter(|name| is_requested(name))
        .collect();
    if !asked.is_empty() {
        let _ = writeln!(
            std::io::stderr(),
            "miri: {} ignored: this program was built with --release, which leaves \
             the runtime checks out; build it without --release to use them",
            asked.join(", ")
        );
    }
}

/// Settles the runtime's start-up state at library load time, before
/// compiled code first runs: installs the stack-overflow handler and reads
/// whether a check asks to observe allocations. Called via platform-specific
/// linker sections (see `alloc_count`).
///
/// # Safety
/// Safe to call from any context; called only by the loader at library initialization.
pub unsafe extern "C" fn init_at_load_time() {
    #[cfg(unix)]
    crate::stack_overflow::install();
    crate::guard::resolve_tracking_state();
}
