// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The one way a Miri program ends when no trap stops it.
//!
//! A return from `main` and a call to `exit` both end here, and the steps run
//! in this order, each once:
//!
//! 1. flush output, ending a line the program left open;
//! 2. report a fault a device recorded that nothing has read yet;
//! 3. write the profile record;
//! 4. report the reference-count statistics and the allocation count, then
//!    the leak reports: the counters' balance and the heap guard's live
//!    blocks;
//! 5. end the process with `_exit` and the status the steps decided, or the
//!    program's own when none did.
//!
//! A step that reports a failure decides the status, and the first one that
//! does keeps it, so a device fault reported beside a leak ends the run as a
//! fault. No step ends the process itself, so none hides what a later one
//! reports. Ending with `_exit` means the C library runs neither its exit list
//! nor any thread-local destructor, so nothing runs after the reports.
//!
//! The leak reports run only when `main` returned: `exit` ends the program
//! while its values are still held, which is not a leak.
//!
//! The core runtime knows nothing of devices. The GPU runtime, when it
//! creates a context, registers its look at the device's fault word with
//! [`miri_rt_shutdown_register_device_look`].

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

/// The status a run ends with when a leak report found blocks left behind.
const LEAK_STATUS: i32 = 99;

/// How the program reached the shutdown routine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ending {
    /// `main` returned, having released everything it held.
    Returned,
    /// The program called `exit`, still holding its values.
    Exited,
}

/// The look a device runtime registered: returns the fault word nothing has
/// read yet, zero when no fault is recorded.
static DEVICE_LOOK: OnceLock<extern "C" fn() -> u32> = OnceLock::new();

/// Set by the first thread to start the shutdown.
static SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);

/// Registers the look at a device's fault word the shutdown routine makes
/// after flushing output. Called by the GPU runtime when it creates a
/// context; a second registration keeps the first.
#[no_mangle]
pub extern "C" fn miri_rt_shutdown_register_device_look(look: extern "C" fn() -> u32) {
    let _ = DEVICE_LOOK.set(look);
}

/// Ends the program after `main` returned `status`. Compiled code calls this
/// at the return of the program's entry point.
#[no_mangle]
pub extern "C" fn miri_rt_shutdown(status: i64) -> ! {
    shut_down(status, Ending::Returned)
}

/// Runs the shutdown steps in order and ends the process with the status
/// they decided, or with the low byte of `status` when none did.
pub(crate) fn shut_down(status: i64, ending: Ending) -> ! {
    wait_if_another_thread_shuts_down();
    flush_output();
    if crate::isolated_call::runs_in_child() {
        // The heap, the profile and the device belong to the process that
        // forked this one, which reports them when it ends.
        end_process((status & 0xFF) as i32);
    }
    let fault = report_device_fault();
    crate::profile::finish();
    let leak = report_heap(ending);
    end_process(fault.or(leak).unwrap_or((status & 0xFF) as i32))
}

/// Parks the calling thread for good when another thread already started
/// the shutdown, so the steps run once, on one thread.
fn wait_if_another_thread_shuts_down() {
    if SHUTTING_DOWN.swap(true, Ordering::AcqRel) {
        loop {
            std::thread::park();
        }
    }
}

/// Step 1: end a line the program left open and flush both streams.
fn flush_output() {
    crate::io::end_open_line();
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
}

/// Step 2: reports the faults a registered device look finds, and decides
/// the status a trap ends with.
fn report_device_fault() -> Option<i32> {
    let look = DEVICE_LOOK.get()?;
    let word = look();
    if word == 0 {
        return None;
    }
    crate::trap::report_gpu_faults(word);
    Some(crate::trap::TRAP_STATUS)
}

/// Step 4: the statistics and the allocation count, then, after a return
/// from `main`, the leak reports. Decides the leak status when either leak
/// report found blocks left behind.
fn report_heap(ending: Ending) -> Option<i32> {
    crate::rc_stats::report_at_exit();
    crate::alloc_count::report_at_exit();
    if ending == Ending::Exited {
        return None;
    }
    let counted = crate::rc::report_leaks();
    let guarded = crate::guard::report_leaks();
    (counted || guarded).then_some(LEAK_STATUS)
}

/// Step 5: ends the process with `status`, running no exit list and no
/// thread-local destructor.
fn end_process(status: i32) -> ! {
    let _ = std::io::stderr().flush();
    // SAFETY: `_exit` has no preconditions and does not return.
    unsafe { libc::_exit(status) }
}
