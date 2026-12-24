// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Process control for the Miri runtime.
//!
//! Provides `exit(code int)` to terminate the process with an exit code.

pub mod ffi {
    /// Terminates the process with the given exit code, through the
    /// runtime's shutdown routine: output is flushed, a pending device fault
    /// is reported, the profile is written and the statistics are printed.
    /// The leak reports do not run: the program's values are still held, not
    /// leaked.
    ///
    /// Only the low 8 bits of the exit code are visible to the OS.
    ///
    /// # Safety
    /// Always safe; does not return.
    #[no_mangle]
    pub extern "C" fn miri_rt_exit(code: i64) -> ! {
        crate::shutdown::shut_down(code, crate::shutdown::Ending::Exited)
    }
}
