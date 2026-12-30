// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The one way a Miri program dies of a runtime fault.
//!
//! A trap has two audiences. A person reads the sentence on stderr, with the
//! diagnostic code after it; a tool reads the code out of the envelope
//! `miri run` prints, and decides from it whether the program ran. Both are
//! produced here, by the single function that ends the process, so a trap
//! cannot report one and forget the other — which is exactly what an
//! out-of-bounds index and an explicit `panic` used to do, dying with a
//! sentence and no code, and leaving a tool reading a crash as a successful
//! run.

use crate::abi_gpu_fault::{recorded_faults, write_summary};
use std::borrow::Cow;

/// The codes this runtime can raise.
///
/// The runtime is its own crate and cannot reach the compiler's registry, so
/// the codes travel as text. A test on the compiler side reads these back and
/// fails if one of them is not a registered runtime code.
pub(crate) mod code {
    /// An integer division whose divisor was zero.
    pub(crate) const DIVISION_BY_ZERO: &str = "MER_RT_001";
    /// An integer remainder whose divisor was zero.
    pub(crate) const REMAINDER_BY_ZERO: &str = "MER_RT_002";
    /// An integer `+`, `-`, `*` or negation whose result does not fit its type.
    pub(crate) const INTEGER_OVERFLOW: &str = "MER_RT_003";
    /// An argument that does not satisfy its parameter's guard.
    pub(crate) const INVALID_OPERAND: &str = "MER_RT_004";
    /// An assertion that did not hold.
    pub(crate) const ASSERTION_FAILED: &str = "MER_RT_005";
    /// An index outside the collection it was applied to.
    pub(crate) const INDEX_OUT_OF_BOUNDS: &str = "MER_RT_011";
    /// A `panic` the program asked for.
    pub(crate) const EXPLICIT_PANIC: &str = "MER_RT_012";
    /// A GPU kernel launch the runtime or the device refused.
    pub(crate) const GPU_LAUNCH_FAILED: &str = "MER_RT_013";
    /// A method reached at an instance of its class the compiler withheld it
    /// at, because its obligations were not checked there.
    pub(crate) const METHOD_NOT_CHECKED: &str = "MER_RT_014";
    /// A heap block released twice, written after its release, or released
    /// at a size larger than it was allocated at.
    pub(crate) const HEAP_CORRUPTED: &str = "MER_RT_015";
    /// A list changed by the code the runtime was sorting it with: a closure,
    /// or an element's own `compare`.
    pub(crate) const LIST_CHANGED_WHILE_SORTED: &str = "MER_RT_016";
    /// A writing method handed a receiver something else still holds.
    pub(crate) const RECEIVER_SHARED: &str = "MER_RT_017";
    /// A heap block handed to the runtime after it was released, caught by
    /// the heap guard.
    pub(crate) const USE_AFTER_FREE: &str = "MER_RT_018";
    /// A value a range was asked to step from that has no next value: a
    /// bound whose `steppable()` is false, or a string that is not exactly
    /// one character, or is the last code point, asked for its successor.
    pub(crate) const NOT_STEPPABLE: &str = "MER_RT_019";
    /// A program's calls nested deeper than its stack.
    pub(crate) const STACK_OVERFLOW: &str = "MER_RT_020";
    /// A block whose release runs a drop hook given a second holder, caught
    /// by a checked build's increment check.
    pub(crate) const HOOKED_BLOCK_SHARED: &str = "MER_RT_021";
    /// A `forall` range, computed while the program ran, that runs downward
    /// or holds a negative index.
    pub(crate) const FORALL_RANGE_INVALID: &str = "MER_RT_023";
}

/// The sentences a trap reports for the faults the host and a GPU kernel
/// both stop the program for, read from the GPU fault table so the two say
/// the same thing.
pub(crate) mod message {
    use crate::abi_gpu_fault::GpuFault;

    /// An integer division whose divisor was zero.
    pub(crate) const DIVISION_BY_ZERO: &str = GpuFault::DivisionByZero.sentence();
    /// An integer remainder whose divisor was zero.
    pub(crate) const REMAINDER_BY_ZERO: &str = GpuFault::RemainderByZero.sentence();
    /// An integer result that does not fit its type.
    pub(crate) const INTEGER_OVERFLOW: &str = GpuFault::IntegerOverflow.sentence();
    /// A GPU kernel launch whose reason the GPU runtime did not give.
    pub(crate) const GPU_LAUNCH_FAILED: &str = "the GPU kernel could not be launched";
}

/// The report of every kind of fault the GPU fault word `word` records, each
/// with its code, and the code the trap leaves for a tool: that of the lowest
/// kind recorded. `None` when `word` records no kind this runtime knows.
fn gpu_fault_summary(word: u32) -> Option<(&'static str, String)> {
    let first = recorded_faults(word).next()?;
    let mut summary = String::new();
    write_summary(word, &mut summary).ok()?;
    Some((first.code(), summary))
}

/// The status a trap ends the process with.
pub(crate) const TRAP_STATUS: i32 = 1;

/// The code that reports the GPU fault word `word`, and the sentence, which
/// names the code of every kind it lists itself.
fn gpu_fault_report(word: u32) -> (&'static str, String) {
    gpu_fault_summary(word).unwrap_or_else(|| {
        let code = code::GPU_LAUNCH_FAILED;
        (
            code,
            format!("a GPU kernel recorded a fault this runtime does not know: {word:#x} ({code})"),
        )
    })
}

/// Reports every kind of fault the GPU fault word `word` records, in one
/// error, and ends the process.
pub(crate) fn trap_gpu_faults(word: u32) -> ! {
    let (first_code, summary) = gpu_fault_report(word);
    report_coded(first_code, &summary);
    leave(first_code)
}

/// Reports every kind of fault the GPU fault word `word` records, in one
/// error, as [`trap_gpu_faults`] does, and returns: the shutdown routine
/// reports a fault found at the end of the program, then runs its later
/// steps before it ends the process.
pub(crate) fn report_gpu_faults(word: u32) {
    let (first_code, summary) = gpu_fault_report(word);
    report_coded(first_code, &summary);
}

/// The sentence a refused GPU kernel launch is reported with: the reason the
/// GPU runtime gives, or, when it gives none, the one that says only that the
/// launch failed.
fn gpu_launch_failure_sentence(reason: &[u8]) -> Cow<'_, str> {
    if reason.is_empty() {
        Cow::Borrowed(message::GPU_LAUNCH_FAILED)
    } else {
        String::from_utf8_lossy(reason)
    }
}

/// Reports a GPU kernel launch the runtime or the device refused, for the
/// reason `reason` the GPU runtime gives, and ends the process.
pub(crate) fn trap_gpu_launch_failure(reason: &[u8]) -> ! {
    trap(
        code::GPU_LAUNCH_FAILED,
        &gpu_launch_failure_sentence(reason),
    )
}

/// Write the sentence of a runtime fault reported under `code` to stderr,
/// followed by the code in the shape a GPU fault's report gives each kind it
/// lists, `sentence (code)`, and the code where the compiler that spawned
/// this program reads it.
fn report(code: &str, message: &str) {
    eprintln!("Runtime error: {message} ({code})");
    write_trap_report(code);
}

/// [`report`], for a sentence that already names the code of every fault it
/// reports.
fn report_coded(code: &str, sentence: &str) {
    eprintln!("Runtime error: {sentence}");
    write_trap_report(code);
}

/// Report a runtime fault under `code` and end the process.
pub(crate) fn trap(code: &str, message: &str) -> ! {
    report(code, message);
    leave(code)
}

/// End the process after a fault reported under `code`.
///
/// `_exit` rather than `abort`: SIGABRT brings up `ReportCrash` on macOS and
/// serializes a parallel test run behind the crash daemon, and skipping the
/// shutdown routine keeps the leak reports from counting an allocation the
/// trap simply never got to free.
fn leave(code: &str) -> ! {
    use std::io::Write;

    // A profiled run keeps the samples it took up to the trap. Writing them
    // allocates, which a heap just found corrupted or touched after release
    // cannot be trusted with, so those traps leave no record.
    if code != code::HEAP_CORRUPTED && code != code::USE_AFTER_FREE {
        crate::profile::finish();
    }
    let _ = std::io::stderr().flush();
    unsafe { libc::_exit(TRAP_STATUS) }
}

/// Report the stack running out and end the process.
///
/// A signal handler on the alternate stack runs this, where the interrupted
/// frame may hold the allocator's lock: it only writes to file descriptors and
/// allocates nothing, unlike [`trap`], so it leaves no profile record either.
pub(crate) fn trap_stack_overflow() -> ! {
    write_raw(
        2,
        b"Runtime error: stack overflow: the program's calls are nested deeper than its stack (",
    );
    write_raw(2, code::STACK_OVERFLOW.as_bytes());
    write_raw(2, b")\n");
    write_trap_report_raw(code::STACK_OVERFLOW);
    unsafe { libc::_exit(TRAP_STATUS) }
}

/// Writes `bytes` to the descriptor `fd`, ignoring a failure: there is nothing
/// a dying program can do about one.
fn write_raw(fd: libc::c_int, bytes: &[u8]) {
    // SAFETY: the buffer is valid for its length for the whole call.
    let _ = unsafe { libc::write(fd, bytes.as_ptr().cast(), bytes.len()) };
}

/// [`write_trap_report`], without allocating.
fn write_trap_report_raw(code: &str) {
    // SAFETY: the name is a valid C string; the value is a live C string or null.
    let path = unsafe { libc::getenv(c"MIRI_TRAP_REPORT_PATH".as_ptr()) };
    if path.is_null() {
        return;
    }
    let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC;
    // SAFETY: `path` is the C string just checked, and the mode is the file's.
    let fd = unsafe { libc::open(path, flags, 0o600 as libc::c_uint) };
    if fd >= 0 {
        write_raw(fd, code.as_bytes());
        // SAFETY: `fd` was just opened and belongs to this call.
        unsafe { libc::close(fd) };
    }
}

/// Record the code of a trap where the compiler that spawned this program can
/// read it.
///
/// The path arrives in the environment as `MIRI_TRAP_REPORT_PATH`, and the
/// report is best-effort: nothing about the trap depends on the write landing,
/// and a run started without the variable simply leaves no report.
fn write_trap_report(code: &str) {
    if let Ok(path) = std::env::var("MIRI_TRAP_REPORT_PATH") {
        let _ = std::fs::write(&path, code);
    }
}

#[cfg(test)]
mod tests {
    use super::{code, gpu_fault_report, gpu_fault_summary, gpu_launch_failure_sentence, message};
    use crate::abi_gpu_fault::GpuFault;

    #[test]
    fn a_refused_launch_is_reported_with_the_reason_the_gpu_runtime_gives() {
        let reason = "GPU launch failed: no compatible GPU adapter found";
        assert_eq!(gpu_launch_failure_sentence(reason.as_bytes()), reason);
    }

    #[test]
    fn a_refused_launch_without_a_reason_says_the_launch_failed() {
        assert_eq!(gpu_launch_failure_sentence(&[]), message::GPU_LAUNCH_FAILED);
    }

    #[test]
    fn a_reason_that_is_not_utf8_is_reported_rather_than_dropped() {
        let sentence = gpu_launch_failure_sentence(b"kernel '\xff' not found");
        assert_eq!(sentence, "kernel '\u{fffd}' not found");
    }

    #[test]
    fn a_gpu_fault_word_reports_every_kind_it_records_under_the_lowest_code() {
        let word = GpuFault::DivisionByZero.bit() | GpuFault::IndexOutOfBounds.bit();
        assert_eq!(
            gpu_fault_summary(word),
            Some((
                "MER_RT_001",
                "a GPU kernel faulted: division by zero (MER_RT_001); \
                 index out of bounds (MER_RT_011)"
                    .to_string()
            ))
        );
    }

    #[test]
    fn a_gpu_overflow_reports_the_hosts_overflow_sentence() {
        let summary = gpu_fault_summary(GpuFault::IntegerOverflow.bit());
        assert!(
            summary
                .as_ref()
                .is_some_and(|(code, sentence)| *code == "MER_RT_003"
                    && sentence.contains("integer overflow: the result does not fit its type")),
            "{summary:?}"
        );
    }

    /// The GPU fault table names each kind's code itself, so a kind the host
    /// also stops for is held to the code the host's own trap raises. A warp
    /// shuffle runs only in a kernel, so its kind has no host trap to match.
    #[test]
    fn every_gpu_fault_carries_the_code_of_the_hosts_trap() {
        for fault in GpuFault::ALL {
            let host = match fault {
                GpuFault::IntegerOverflow => Some(code::INTEGER_OVERFLOW),
                GpuFault::DivisionByZero => Some(code::DIVISION_BY_ZERO),
                GpuFault::RemainderByZero => Some(code::REMAINDER_BY_ZERO),
                GpuFault::IndexOutOfBounds => Some(code::INDEX_OUT_OF_BOUNDS),
                GpuFault::ShufflePastSubgroup => None,
            };
            if let Some(host) = host {
                assert_eq!(fault.code(), host, "{fault:?}");
            }
        }
    }

    #[test]
    fn a_gpu_fault_word_with_no_known_kind_is_reported_under_the_launch_failure_code() {
        let (code, sentence) = gpu_fault_report(1 << 31);
        assert_eq!(code, code::GPU_LAUNCH_FAILED);
        assert!(sentence.ends_with(" (MER_RT_013)"), "{sentence}");
    }

    #[test]
    fn a_gpu_fault_word_with_no_known_kind_has_no_summary() {
        assert_eq!(gpu_fault_summary(0), None);
        assert_eq!(gpu_fault_summary(1 << 31), None);
    }
}
