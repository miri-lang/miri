// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! I/O primitives for the Miri runtime.
//!
//! Provides standard output and error stream operations callable from
//! compiled Miri code via FFI.

use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};

/// Tracks whether stdout output needs a trailing newline at program exit.
///
/// Set to `true` by `miri_rt_print` (no newline) and `false` by `miri_rt_println`.
/// Read by the shutdown routine to emit a final newline, preventing the shell
/// (e.g. zsh) from appending a `%` marker to incomplete output lines.
pub(super) static STDOUT_NEEDS_NEWLINE: AtomicBool = AtomicBool::new(false);

/// End the line the program's output left open, if it did. The shutdown
/// routine calls this first.
pub(crate) fn end_open_line() {
    if STDOUT_NEEDS_NEWLINE.swap(false, Ordering::Relaxed) {
        let _ = io::stdout().write_all(b"\n");
        let _ = io::stdout().flush();
    }
}

/// Whether the last write to stdout left it without a final newline.
pub(crate) fn stdout_needs_newline() -> bool {
    STDOUT_NEEDS_NEWLINE.load(Ordering::Relaxed)
}

/// Record whether stdout was left without a final newline by output this
/// process did not write itself: that of a child an isolated closure ran in.
pub(crate) fn set_stdout_needs_newline(needs_newline: bool) {
    STDOUT_NEEDS_NEWLINE.store(needs_newline, Ordering::Relaxed);
}

// Re-export FFI functions at module level for backward-compatible access
// via `miri_runtime_core::io::miri_rt_print` etc.
pub use ffi::*;

/// What is wrong with the `forall` range `start..end` (`start..=end` when
/// `inclusive`): it runs downward, or else it holds the negative index
/// `start`.
fn invalid_forall_range_message(start: i64, end: i64, inclusive: bool) -> String {
    let dots = if inclusive { "..=" } else { ".." };
    let last = i128::from(end) - i128::from(!inclusive);
    if i128::from(start) > last + 1 {
        format!("forall range {start}{dots}{end} runs downward; a forall range runs upward")
    } else {
        format!("forall range {start}{dots}{end} holds a negative index {start}")
    }
}

/// Stable FFI interface for I/O operations.
pub mod ffi {
    use super::*;
    use crate::isolated_call::CallOutcome;
    use crate::string::MiriString;
    use crate::trap::{code, message, trap, trap_gpu_faults, trap_gpu_launch_failure};

    /// Prints a `MiriString` to stdout without a trailing newline.
    ///
    /// Flushes stdout immediately to ensure output appears before any subsequent
    /// operations. No-op if `s` is null.
    ///
    /// # Safety
    /// - `s` must be a valid pointer to a `MiriString` with valid UTF-8, or null.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_print(s: *const MiriString) {
        if s.is_null() {
            return;
        }
        let text = (*s).as_str();
        print!("{}", text);
        let _ = std::io::stdout().flush();
        STDOUT_NEEDS_NEWLINE.store(!text.ends_with('\n'), Ordering::Relaxed);
    }

    /// Prints a `MiriString` to stdout with a trailing newline.
    ///
    /// Prints just a newline if `s` is null.
    ///
    /// # Safety
    /// - `s` must be a valid pointer to a `MiriString` with valid UTF-8, or null.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_println(s: *const MiriString) {
        if s.is_null() {
            println!();
            return;
        }
        println!("{}", (*s).as_str());
        STDOUT_NEEDS_NEWLINE.store(false, Ordering::Relaxed);
    }

    /// Prints a `MiriString` to stderr without a trailing newline.
    ///
    /// Flushes stderr immediately. No-op if `s` is null.
    ///
    /// # Safety
    /// - `s` must be a valid pointer to a `MiriString` with valid UTF-8, or null.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_eprint(s: *const MiriString) {
        if s.is_null() {
            return;
        }
        eprint!("{}", (*s).as_str());
        let _ = std::io::stderr().flush();
    }

    /// Prints a `MiriString` to stderr with a trailing newline.
    ///
    /// Prints just a newline if `s` is null.
    ///
    /// # Safety
    /// - `s` must be a valid pointer to a `MiriString` with valid UTF-8, or null.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_eprintln(s: *const MiriString) {
        if s.is_null() {
            eprintln!();
            return;
        }
        eprintln!("{}", (*s).as_str());
    }

    /// Returns the platform-specific line ending as a new `MiriString`.
    ///
    /// - Windows: `"\r\n"`
    /// - Unix/macOS: `"\n"`
    #[no_mangle]
    pub extern "C" fn miri_rt_get_line_end() -> *mut MiriString {
        #[cfg(windows)]
        const LINE_END: &str = "\r\n";

        #[cfg(not(windows))]
        const LINE_END: &str = "\n";

        crate::string::new_string(LINE_END)
    }

    /// Reports an explicit `panic` as MER_RT_012 and ends the process.
    ///
    /// In the child an `assert_panics` closure runs in, reports the message
    /// to the process that asked and ends the child instead: a caught panic
    /// is a test observing the panic it asked for, so it reports no trap.
    ///
    /// # Safety
    /// - `s` must be a valid pointer to a `MiriString` with valid UTF-8, or null.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_panic(s: *const MiriString) {
        let msg: String = if s.is_null() {
            "explicit panic".to_string()
        } else {
            (*s).as_str().to_string()
        };
        crate::isolated_call::report_panic_if_isolated(&msg);
        trap(code::EXPLICIT_PANIC, &msg);
    }

    /// Reports an argument its parameter's guard refused as MER_RT_004 and
    /// ends the process. `s` is the sentence compiled code built for the
    /// guard, naming the function, the parameter and what it must be.
    ///
    /// A guard is a precondition the program states, so a test asserting the
    /// call panics catches it exactly as it catches an explicit `panic`.
    ///
    /// # Safety
    /// - `s` must be a valid pointer to a `MiriString` with valid UTF-8, or null.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_guard_failed(s: *const MiriString) {
        let msg: String = if s.is_null() {
            "an argument does not satisfy its parameter's guard".to_string()
        } else {
            (*s).as_str().to_string()
        };
        crate::isolated_call::report_panic_if_isolated(&msg);
        trap(code::INVALID_OPERAND, &msg);
    }

    /// Helper that formats prefix from separate location components.
    fn format_assert_prefix_structured(path: &str, line: i64, column: i64) -> String {
        if path.is_empty() {
            format!("assertion failed at line {}:{}", line, column)
        } else {
            format!("assertion failed at {}:{}:{}", path, line, column)
        }
    }

    /// The text of an optional string argument, empty when it is null.
    unsafe fn string_or_empty(text: *const MiriString) -> String {
        if text.is_null() {
            String::new()
        } else {
            (*text).as_str().to_string()
        }
    }

    /// Writes a structured assertion failure report to a sidecar file.
    ///
    /// Format: `<key>:<byte-len>:<raw bytes>\n` for each field.
    /// Keys: version, code, kind, path, line, column, expression, expected, actual,
    /// difference, message.
    /// A field with nothing to say is written with length 0, mapping to None in the reader.
    ///
    /// This is best-effort: failures are silent and do not affect the process exit.
    #[allow(clippy::too_many_arguments)]
    fn write_assert_report(
        code: &str,
        kind: &str,
        path: &str,
        line: i64,
        column: i64,
        expression: &str,
        (expected, actual, difference): (&str, &str, &str),
        message: &str,
    ) {
        use std::env;
        use std::fs::File;

        if let Ok(report_path) = env::var("MIRI_ASSERT_REPORT_PATH") {
            if let Ok(mut file) = File::create(&report_path) {
                let _ = write_report_field(&mut file, "version", "1");
                let _ = write_report_field(&mut file, "code", code);
                let _ = write_report_field(&mut file, "kind", kind);
                let _ = write_report_field(&mut file, "path", path);
                let _ = write_report_field(&mut file, "line", &line.to_string());
                let _ = write_report_field(&mut file, "column", &column.to_string());
                let _ = write_report_field(&mut file, "expression", expression);
                let _ = write_report_field(&mut file, "expected", expected);
                let _ = write_report_field(&mut file, "actual", actual);
                let _ = write_report_field(&mut file, "difference", difference);
                let _ = write_report_field(&mut file, "message", message);
            }
        }
    }

    /// Helper to write a single length-prefixed field to the report file.
    fn write_report_field(file: &mut std::fs::File, key: &str, value: &str) -> std::io::Result<()> {
        use std::io::Write as _;
        writeln!(file, "{}:{}:{}", key, value.len(), value)
    }

    /// Reports a failed `assert(cond)` as MER_RT_005 and ends the process.
    ///
    /// Writes the structured sidecar report first when `MIRI_ASSERT_REPORT_PATH`
    /// names a file, so the runner reading it has the expression and the
    /// location the sentence only summarises.
    ///
    /// # Safety
    /// - `expr_text`, `user_msg`, `path` must be valid pointers to `MiriString`s or null.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_assert_fail(
        expr_text: *const MiriString,
        user_msg: *const MiriString,
        path: *const MiriString,
        line: i64,
        column: i64,
    ) {
        let path_s = if path.is_null() {
            String::new()
        } else {
            (*path).as_str().to_string()
        };
        let expr_s = if expr_text.is_null() {
            String::new()
        } else {
            (*expr_text).as_str().to_string()
        };
        let msg_s = string_or_empty(user_msg);

        let prefix = format_assert_prefix_structured(&path_s, line, column);
        let suffix = if msg_s.is_empty() {
            String::new()
        } else {
            format!(": {}", msg_s)
        };
        let expr_suffix = if expr_s.is_empty() {
            String::new()
        } else {
            format!(": {}", expr_s)
        };

        write_assert_report(
            code::ASSERTION_FAILED,
            "assert",
            &path_s,
            line,
            column,
            &expr_s,
            ("", "", ""),
            &msg_s,
        );
        trap(
            code::ASSERTION_FAILED,
            &format!("{}{}{}", prefix, expr_suffix, suffix),
        );
    }

    /// Reports a failed `assert_eq(actual, expected)` as MER_RT_005 and ends
    /// the process.
    ///
    /// `difference` says where the two values first differ (for two lists,
    /// the first differing index) and is empty when the compiler has nothing
    /// to add; the sentence carries it after the two values.
    ///
    /// Writes the structured sidecar report first when `MIRI_ASSERT_REPORT_PATH`
    /// names a file, so the runner reading it has both values separately.
    ///
    /// # Safety
    /// - `expected_str`, `actual_str`, `difference`, `user_msg`, `path` must be
    ///   valid `MiriString` pointers or null.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_assert_eq_fail(
        expected_str: *const MiriString,
        actual_str: *const MiriString,
        difference: *const MiriString,
        user_msg: *const MiriString,
        path: *const MiriString,
        line: i64,
        column: i64,
    ) {
        let path_s = if path.is_null() {
            String::new()
        } else {
            (*path).as_str().to_string()
        };
        let expected_s = if expected_str.is_null() {
            String::new()
        } else {
            (*expected_str).as_str().to_string()
        };
        let actual_s = if actual_str.is_null() {
            String::new()
        } else {
            (*actual_str).as_str().to_string()
        };
        let difference_s = string_or_empty(difference);
        let msg_s = string_or_empty(user_msg);

        let prefix = format_assert_prefix_structured(&path_s, line, column);
        let difference_part = if difference_s.is_empty() {
            String::new()
        } else {
            format!("; {}", difference_s)
        };
        let suffix = if msg_s.is_empty() {
            String::new()
        } else {
            format!(": {}", msg_s)
        };

        write_assert_report(
            code::ASSERTION_FAILED,
            "assert_eq",
            &path_s,
            line,
            column,
            "",
            (&expected_s, &actual_s, &difference_s),
            &msg_s,
        );
        trap(
            code::ASSERTION_FAILED,
            &format!(
                "{}: expected {}, got {}{}{}",
                prefix, expected_s, actual_s, difference_part, suffix
            ),
        );
    }

    /// Reports a failed `assert_ne(a, b)` as MER_RT_005 and ends the process.
    ///
    /// Writes the structured sidecar report first when `MIRI_ASSERT_REPORT_PATH`
    /// names a file, so the runner reading it has the value both sides held.
    ///
    /// # Safety
    /// - `value_str`, `user_msg`, `path` must be valid `MiriString`
    ///   pointers or null.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_assert_ne_fail(
        value_str: *const MiriString,
        user_msg: *const MiriString,
        path: *const MiriString,
        line: i64,
        column: i64,
    ) {
        let path_s = if path.is_null() {
            String::new()
        } else {
            (*path).as_str().to_string()
        };
        let val_s = if value_str.is_null() {
            String::new()
        } else {
            (*value_str).as_str().to_string()
        };
        let msg_s = string_or_empty(user_msg);

        let prefix = format_assert_prefix_structured(&path_s, line, column);
        let suffix = if msg_s.is_empty() {
            String::new()
        } else {
            format!(": {}", msg_s)
        };

        write_assert_report(
            code::ASSERTION_FAILED,
            "assert_ne",
            &path_s,
            line,
            column,
            "",
            ("", &val_s, ""),
            &msg_s,
        );
        trap(
            code::ASSERTION_FAILED,
            &format!(
                "{}: values must differ, both were {}{}",
                prefix, val_s, suffix
            ),
        );
    }

    /// Reports an integer divide-by-zero as MER_RT_001 and ends the process.
    ///
    /// Called from compiled Miri code in place of a Cranelift `trapz`
    /// hardware-trap instruction so the process terminates cleanly without
    /// raising SIGTRAP/SIGILL. Keeps macOS `ReportCrash` out of the picture.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_div_by_zero_panic() {
        trap(code::DIVISION_BY_ZERO, message::DIVISION_BY_ZERO);
    }

    /// Reports an integer `+`, `-`, `*` or negation whose result does not fit
    /// its type as MER_RT_003 and ends the process.
    ///
    /// Called from compiled Miri code when the overflow check after the
    /// operation fails, the same way the division checks call their panics.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_integer_overflow_panic() {
        trap(code::INTEGER_OVERFLOW, message::INTEGER_OVERFLOW);
    }

    /// Reports, as MER_RT_019, a bound of a range a `for` loop steps through
    /// whose `steppable()` answered `false`, and ends the process.
    ///
    /// Called from compiled Miri code before the loop's first pass, once both
    /// bounds are evaluated, so the body never runs from a bound it cannot
    /// step from.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_range_bound_not_steppable_panic() {
        trap(
            code::NOT_STEPPABLE,
            "a range bound cannot be stepped: its steppable() is false",
        );
    }

    /// Reports, as MER_RT_023, a `forall` range computed at run time that no
    /// `forall` can cover, and ends the process: one that runs downward, its
    /// start past its end, or one that holds a negative index. `inclusive` is
    /// 1 for `start..=end` and 0 for `start..end`.
    ///
    /// Called from compiled Miri code once the range's bounds are evaluated,
    /// before its first pass or its launch.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_forall_range_invalid_panic(
        start: i64,
        end: i64,
        inclusive: i64,
    ) {
        trap(
            code::FORALL_RANGE_INVALID,
            &invalid_forall_range_message(start, end, inclusive != 0),
        );
    }

    /// Reports an integer remainder-by-zero as MER_RT_002 and ends the process.
    ///
    /// Called from compiled Miri code in place of a Cranelift `trapz`
    /// hardware-trap instruction so the process terminates cleanly without
    /// raising SIGTRAP/SIGILL. Keeps macOS `ReportCrash` out of the picture.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_rem_by_zero_panic() {
        trap(code::REMAINDER_BY_ZERO, message::REMAINDER_BY_ZERO);
    }

    /// Reports every kind of fault the GPU fault word `word` records, each
    /// under the code the host's own trap for that kind reports, in one
    /// error, and ends the process.
    ///
    /// Called by the GPU runtime when a look at the fault word finds it
    /// non-zero, so a kernel's fault leaves through the same door as the
    /// host's.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_gpu_fault_panic(word: u32) {
        trap_gpu_faults(word);
    }

    /// Reports a refused GPU kernel launch as MER_RT_013 and ends the process.
    ///
    /// The compiled caller's exit when the GPU runtime's launch entry returns
    /// failure without having ended the program itself, so the program leaves
    /// through the one door that reports a code instead of aborting on a
    /// signal.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_gpu_launch_failed_panic() {
        trap(code::GPU_LAUNCH_FAILED, message::GPU_LAUNCH_FAILED);
    }

    /// Reports a refused GPU kernel launch as MER_RT_013, giving the
    /// `reason_len` bytes of UTF-8 at `reason` as its sentence, and ends the
    /// process.
    ///
    /// Called by the GPU runtime when it refuses a launch, so the reason it
    /// knows and the code arrive on one line, through the same door as every
    /// other trap.
    ///
    /// # Safety
    /// `reason` must be null, or point to `reason_len` readable bytes.
    #[no_mangle]
    pub unsafe extern "C" fn miri_rt_gpu_launch_failed_reason_panic(
        reason: *const u8,
        reason_len: usize,
    ) {
        let reason = if reason.is_null() {
            &[][..]
        } else {
            // SAFETY: the caller hands `reason_len` readable bytes at `reason`.
            unsafe { std::slice::from_raw_parts(reason, reason_len) }
        };
        trap_gpu_launch_failure(reason);
    }

    /// Reports MER_RT_014 and ends the process: a method was reached at an
    /// instance of its class the compiler withheld it at.
    ///
    /// The compiler compiles a generic class's method only at the instances
    /// its obligations were checked at, and fills a vtable slot or a container
    /// comparison it withheld with this function instead, so a call the
    /// checker should have refused stops with a code rather than jumping
    /// through a null slot or comparing bytes. It takes no arguments and is
    /// called with whatever the slot's signature passes, which it ignores.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_method_not_checked_panic() {
        trap(
            code::METHOD_NOT_CHECKED,
            "a method was called at an instance of its class it was not checked at",
        );
    }

    /// Invokes the zero-argument closure `closure_ptr` and verifies it panics.
    ///
    /// The closure layout is the `ClosureHeader` of `abi_layout`, then the
    /// captures; `closure_ptr` points to the start of the closure payload,
    /// which is also the environment pointer passed to the closure as its
    /// implicit first argument.
    ///
    /// The closure runs in a forked child (see `isolated_call`), because a
    /// panic ends the process it happens in and nothing releases what the
    /// frames it ends held. This process holds exactly what it held before.
    ///
    /// Writes the structured sidecar report when `MIRI_ASSERT_REPORT_PATH`
    /// names a file.
    ///
    /// Behavior:
    /// - If the closure returns normally → reports MER_RT_005 at `location`
    ///   and ends the process.
    /// - If the closure panics → if `expected` is non-null and non-empty,
    ///   checks that the panic's message contains `expected` as a substring,
    ///   and reports MER_RT_005 and ends the process if it doesn't.
    ///   Otherwise returns normally.
    /// - If the closure ends any other way (another trap, `exit`) → this
    ///   process ends the same way.
    ///
    /// # Safety
    /// - `closure_ptr` must point to a valid Miri closure payload whose
    ///   function word holds a function of signature `extern "C" fn(*mut u8)`.
    /// - `expected` and `path` must be valid pointers to `MiriString`s or null.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_assert_panics(
        closure_ptr: *mut u8,
        expected: *const MiriString,
        path: *const MiriString,
        line: i64,
        column: i64,
    ) {
        if closure_ptr.is_null() {
            trap(code::ASSERTION_FAILED, "assert_panics: null closure");
        }
        let path_s = if path.is_null() {
            String::new()
        } else {
            (*path).as_str().to_string()
        };
        let location = AssertLocation {
            path: &path_s,
            line,
            column,
        };
        match crate::isolated_call::run_isolated(closure_ptr) {
            Ok(CallOutcome::Panicked(message)) => {
                let expected = if expected.is_null() {
                    ""
                } else {
                    (*expected).as_str()
                };
                check_panic_message(&location, expected, &message);
            }
            Ok(CallOutcome::Returned) => report_no_panic(&location),
            Err(refusal) => trap(code::ASSERTION_FAILED, &refusal.sentence()),
        }
    }

    /// Where an `assert_panics` call is written.
    struct AssertLocation<'a> {
        path: &'a str,
        line: i64,
        column: i64,
    }

    /// Report an `assert_panics` whose closure returned, and end the process.
    fn report_no_panic(location: &AssertLocation) -> ! {
        write_assert_report(
            code::ASSERTION_FAILED,
            "assert_panics",
            location.path,
            location.line,
            location.column,
            "",
            ("", "", ""),
            "closure did not panic",
        );
        let prefix = format_assert_prefix_structured(location.path, location.line, location.column);
        trap(
            code::ASSERTION_FAILED,
            &format!(
                "{}: assertion failed: assert_panics: closure did not panic",
                prefix
            ),
        );
    }

    /// End the process with a report unless the panic's `message` contains
    /// `expected`; an empty `expected` accepts every message.
    fn check_panic_message(location: &AssertLocation, expected: &str, message: &str) {
        if expected.is_empty() || message.contains(expected) {
            return;
        }
        write_assert_report(
            code::ASSERTION_FAILED,
            "assert_panics",
            location.path,
            location.line,
            location.column,
            "",
            (expected, message, ""),
            "",
        );
        let prefix = format_assert_prefix_structured(location.path, location.line, location.column);
        trap(
            code::ASSERTION_FAILED,
            &format!(
                "{}: assertion failed: assert_panics: expected panic containing \"{}\", got \"{}\"",
                prefix, expected, message
            ),
        );
    }
}
