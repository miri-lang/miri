// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Running a closure that is expected to panic, in a process of its own.
//!
//! A panic ends the process it happens in. Miri has no unwinder: nothing
//! releases what the frames between a panic and a catcher hold, so a panic
//! caught inside the process that raised it would leave every counted value
//! those frames held allocated, and a count added to an older block would
//! never be taken back. `assert_panics` therefore runs its closure in a
//! forked child. The child's panic ends the child; its heap goes with it, and
//! the process that asked holds exactly what it held before the call.
//!
//! The child cannot change anything the asking process reads afterwards: a
//! closure holds a copy of what it captures and may not write it, and the
//! closure `assert_panics` takes has no `out` parameter. What the child does
//! to the world outside the heap (its output, the files it writes) stays done.
//!
//! The child tells the asking process how it ended over a pipe: a tag byte
//! ([`PANICKED`] or [`RETURNED`]), whether stdout was left without a final
//! newline, then the panic's message. It exits with status 0 only after the
//! whole report is written; a child that ends any other way (another trap,
//! `exit`, a signal) wrote no report, and the asking process ends the way it
//! did.

use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};

/// The report tag of a child whose closure panicked.
const PANICKED: u8 = b'P';

/// The report tag of a child whose closure returned.
const RETURNED: u8 = b'R';

/// The write end of the pipe this process reports to, when it is a child
/// running an isolated closure; -1 otherwise. A process is single-threaded
/// while it runs one (see [`ensure_single_threaded`]), so one slot serves it.
static REPORT_FD: AtomicI32 = AtomicI32::new(-1);

/// How many threads this process runs to end itself with its parent: one in
/// a child on a target that needs a thread for it (see [`end_with_parent`]).
static WATCHDOG_THREADS: AtomicUsize = AtomicUsize::new(0);

/// How an isolated closure ended, as the asking process read it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CallOutcome {
    /// The closure panicked with this message.
    Panicked(String),
    /// The closure returned without panicking.
    Returned,
}

/// Why a closure could not be run in a process of its own.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum IsolationRefusal {
    /// Other threads were running; a forked child would hold only the
    /// calling one, and any lock another held would never be released.
    ThreadsRunning(usize),
    /// The number of running threads could not be read on this target.
    ThreadsUnknown,
    /// The operating system refused the pipe or the fork.
    SystemRefused(&'static str, i32),
}

impl IsolationRefusal {
    /// The sentence a trap reports for this refusal.
    pub(crate) fn sentence(&self) -> String {
        const WHY: &str = "assert_panics runs its closure in a process of its own";
        match self {
            IsolationRefusal::ThreadsRunning(count) => format!(
                "{WHY}, which needs the program to run one thread at the call; {count} threads are running"
            ),
            IsolationRefusal::ThreadsUnknown => format!(
                "{WHY}, which needs the program to run one thread at the call, and this target cannot count its threads"
            ),
            IsolationRefusal::SystemRefused(call, errno) => {
                format!("{WHY}, and the system refused `{call}` (errno {errno})")
            }
        }
    }
}

/// Run the closure at `closure_ptr` in a forked child and say how it ended.
///
/// A child that ended without a report (a trap other than a panic, an
/// `exit`, a signal) ends this process the same way, so this returns only
/// for a panic or a return.
///
/// # Safety
/// `closure_ptr` must point to a valid Miri closure payload whose function
/// word holds a function of signature `extern "C" fn(*mut u8)`.
pub(crate) unsafe fn run_isolated(closure_ptr: *mut u8) -> Result<CallOutcome, IsolationRefusal> {
    ensure_single_threaded()?;
    let (read_fd, write_fd) = open_pipe()?;
    flush_standard_streams();
    let parent = libc::getpid();
    let pid = libc::fork();
    if pid < 0 {
        let errno = last_errno();
        libc::close(read_fd);
        libc::close(write_fd);
        return Err(IsolationRefusal::SystemRefused("fork", errno));
    }
    if pid == 0 {
        libc::close(read_fd);
        run_as_child(closure_ptr, write_fd, parent);
    }
    libc::close(write_fd);
    let report = read_to_end(read_fd);
    libc::close(read_fd);
    let status = wait_for(pid)?;
    match parse_report(&report, status) {
        Some((outcome, needs_newline)) => {
            crate::io::set_stdout_needs_newline(needs_newline);
            Ok(outcome)
        }
        None => end_like_child(status),
    }
}

/// Whether this process is a child running an isolated closure.
pub(crate) fn runs_in_child() -> bool {
    REPORT_FD.load(Ordering::Acquire) >= 0
}

/// Report a panic to the asking process and end this child, when this
/// process is a child running an isolated closure. Returns otherwise, and
/// the caller traps as it would anywhere else.
pub(crate) fn report_panic_if_isolated(message: &str) {
    let fd = REPORT_FD.load(Ordering::Acquire);
    if fd >= 0 {
        finish_child(fd, PANICKED, message);
    }
}

/// The body of the forked child: run the closure, and report a return if it
/// gets that far. A panic reports from [`report_panic_if_isolated`].
unsafe fn run_as_child(closure_ptr: *mut u8, write_fd: i32, parent: libc::pid_t) -> ! {
    // A child of a child reports to its own parent only.
    let outer = REPORT_FD.swap(write_fd, Ordering::AcqRel);
    if outer >= 0 {
        libc::close(outer);
    }
    crate::profile::leave_record_to_parent();
    end_with_parent(parent);
    let fn_ptr_addr = *(closure_ptr as *const usize).add(crate::abi_layout::CLOSURE_FUNCTION);
    let f: extern "C" fn(*mut u8) = std::mem::transmute(fn_ptr_addr);
    f(closure_ptr);
    finish_child(write_fd, RETURNED, "")
}

/// Write the report `tag` with `message` to `fd` and end the child with
/// status 0, without the exit handlers: the leaks a panic leaves are the
/// child's, and go with it. A report that cannot be written is a trap, so
/// the child does not end saying nothing.
fn finish_child(fd: i32, tag: u8, message: &str) -> ! {
    flush_standard_streams();
    let mut report = Vec::with_capacity(message.len() + 2);
    report.push(tag);
    report.push(u8::from(crate::io::stdout_needs_newline()));
    report.extend_from_slice(message.as_bytes());
    if !write_all(fd, &report) {
        crate::trap::trap(
            crate::trap::code::ASSERTION_FAILED,
            "assert_panics: the process the closure ran in could not report how it ended",
        );
    }
    // SAFETY: `_exit` ends the process; nothing after it runs.
    unsafe { libc::_exit(0) }
}

/// The outcome and trailing-newline flag a child reported, if it ended with
/// status 0 after writing a whole report.
fn parse_report(report: &[u8], status: i32) -> Option<(CallOutcome, bool)> {
    if !libc::WIFEXITED(status) || libc::WEXITSTATUS(status) != 0 {
        return None;
    }
    let (&tag, rest) = report.split_first()?;
    let (&newline, message) = rest.split_first()?;
    let outcome = match tag {
        PANICKED => CallOutcome::Panicked(String::from_utf8_lossy(message).into_owned()),
        RETURNED if message.is_empty() => CallOutcome::Returned,
        _ => return None,
    };
    Some((outcome, newline != 0))
}

/// End this process the way the child that ran the closure ended: with its
/// exit status, or by its signal. The child already reported what it had to
/// on stderr; this process writes only its profile record, as a trap does.
fn end_like_child(status: i32) -> ! {
    flush_standard_streams();
    crate::profile::finish();
    if libc::WIFSIGNALED(status) {
        let signal = libc::WTERMSIG(status);
        // SAFETY: restoring the default action and raising the signal ends
        // the process as the child ended.
        unsafe {
            libc::signal(signal, libc::SIG_DFL);
            libc::raise(signal);
        }
        // SAFETY: `_exit` ends the process; nothing after it runs.
        unsafe { libc::_exit(128 + signal) }
    }
    let code = if libc::WIFEXITED(status) {
        libc::WEXITSTATUS(status)
    } else {
        1
    };
    // SAFETY: `_exit` ends the process; nothing after it runs.
    unsafe { libc::_exit(code) }
}

/// Arrange for this child to end when `parent`, the process that forked it,
/// does, so a test stopped at its time limit leaves no closure running.
/// Linux asks the kernel to send the signal.
#[cfg(target_os = "linux")]
fn end_with_parent(parent: libc::pid_t) {
    // SAFETY: `prctl` with `PR_SET_PDEATHSIG` only sets the calling process's
    // parent-death signal; `getppid` and `_exit` have no preconditions.
    unsafe {
        libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
        if libc::getppid() != parent {
            end_orphaned();
        }
    }
}

/// Arrange for this child to end when `parent`, the process that forked it,
/// does, so a test stopped at its time limit leaves no closure running.
/// macOS has no parent-death signal: a thread of the child's own waits on a
/// kqueue for the parent's exit. It holds no lock while it waits, so a child
/// forked from this child beside it inherits none.
#[cfg(target_os = "macos")]
fn end_with_parent(parent: libc::pid_t) {
    // The watchdog of the process this one was forked from is not running here.
    WATCHDOG_THREADS.store(0, Ordering::Release);
    // SAFETY: `kqueue` has no preconditions.
    let queue = unsafe { libc::kqueue() };
    if queue < 0 {
        return;
    }
    let change = libc::kevent {
        ident: parent as libc::uintptr_t,
        filter: libc::EVFILT_PROC,
        flags: libc::EV_ADD | libc::EV_ONESHOT,
        fflags: libc::NOTE_EXIT,
        data: 0,
        udata: std::ptr::null_mut(),
    };
    // SAFETY: one change is read from `change`; no event list is written.
    let registered =
        unsafe { libc::kevent(queue, &change, 1, std::ptr::null_mut(), 0, std::ptr::null()) };
    if registered < 0 {
        // The parent has already exited: there is no one to report to.
        end_orphaned();
    }
    let spawned = std::thread::Builder::new()
        .name("miri-isolated-watchdog".to_string())
        .stack_size(64 * 1024)
        .spawn(move || wait_for_parent_exit(queue));
    if spawned.is_ok() {
        WATCHDOG_THREADS.store(1, Ordering::Release);
    }
}

/// Block until the kqueue `queue` reports the parent's exit, then end the
/// child.
#[cfg(target_os = "macos")]
fn wait_for_parent_exit(queue: i32) {
    // SAFETY: an all-zero `kevent` is a valid value for the call to fill.
    let mut event: libc::kevent = unsafe { std::mem::zeroed() };
    loop {
        // SAFETY: no change is read; one event is written to `event`.
        let ready =
            unsafe { libc::kevent(queue, std::ptr::null(), 0, &mut event, 1, std::ptr::null()) };
        if ready > 0 {
            end_orphaned();
        }
        if ready < 0 && last_errno() != libc::EINTR {
            // The queue cannot be waited on: stop watching, and let the
            // child end when its closure does.
            return;
        }
    }
}

/// End a child whose parent has exited, as Linux's parent-death signal
/// does: by `SIGKILL`. Nobody is left to read how it ended, so it reports
/// nothing, and it takes no lock the closure's thread may hold.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn end_orphaned() -> ! {
    // SAFETY: `SIGKILL` cannot be caught, blocked or ignored, so sending it
    // to this process ends it; the wait only covers its delivery.
    unsafe {
        libc::kill(libc::getpid(), libc::SIGKILL);
        loop {
            libc::pause();
        }
    }
}

/// No way to follow the parent on a target this runtime does not know; the
/// child ends when its closure does.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn end_with_parent(_parent: libc::pid_t) {}

/// Refuse to fork unless the calling thread, the profiler's own sampler if
/// one runs, and this child's watchdog if it is one, are the only threads.
/// The sampler takes no lock and allocates nothing while it samples, and the
/// watchdog only waits on its kqueue, so a child forked beside them inherits
/// no held lock; the child never touches the profiler.
fn ensure_single_threaded() -> Result<(), IsolationRefusal> {
    let expected = 1 + crate::profile::helper_threads() + WATCHDOG_THREADS.load(Ordering::Acquire);
    match running_threads() {
        Some(count) if count <= expected => Ok(()),
        Some(count) => Err(IsolationRefusal::ThreadsRunning(count)),
        None => Err(IsolationRefusal::ThreadsUnknown),
    }
}

/// How many threads this process runs.
#[cfg(target_os = "macos")]
fn running_threads() -> Option<usize> {
    // SAFETY: an all-zero `proc_taskinfo` is a valid value for the call to
    // fill, and the size passed is its own.
    let mut info: libc::proc_taskinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_taskinfo>() as libc::c_int;
    let written = unsafe {
        libc::proc_pidinfo(
            libc::getpid(),
            libc::PROC_PIDTASKINFO,
            0,
            (&mut info as *mut libc::proc_taskinfo).cast(),
            size,
        )
    };
    if written != size {
        return None;
    }
    usize::try_from(info.pti_threadnum).ok()
}

/// How many threads this process runs.
#[cfg(target_os = "linux")]
fn running_threads() -> Option<usize> {
    std::fs::read_dir("/proc/self/task")
        .ok()
        .map(|entries| entries.count())
}

/// No way to count threads on a target this runtime does not know.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn running_threads() -> Option<usize> {
    None
}

/// A new pipe, as its read and write ends.
fn open_pipe() -> Result<(i32, i32), IsolationRefusal> {
    let mut fds = [0 as libc::c_int; 2];
    // SAFETY: `fds` has room for the two descriptors `pipe` writes.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(IsolationRefusal::SystemRefused("pipe", last_errno()));
    }
    Ok((fds[0], fds[1]))
}

/// Everything readable from `fd` until its write ends all close.
fn read_to_end(fd: i32) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        // SAFETY: `chunk` is valid for writes of its length.
        let read = unsafe { libc::read(fd, chunk.as_mut_ptr().cast(), chunk.len()) };
        match usize::try_from(read) {
            Ok(0) => return bytes,
            Ok(count) => bytes.extend_from_slice(&chunk[..count]),
            Err(_) if last_errno() == libc::EINTR => continue,
            Err(_) => return bytes,
        }
    }
}

/// Write all of `bytes` to `fd`; whether every byte was written.
fn write_all(fd: i32, mut bytes: &[u8]) -> bool {
    while !bytes.is_empty() {
        // SAFETY: `bytes` is valid for reads of its length.
        let written = unsafe { libc::write(fd, bytes.as_ptr().cast(), bytes.len()) };
        match usize::try_from(written) {
            Ok(0) => return false,
            Ok(count) => bytes = &bytes[count..],
            Err(_) if last_errno() == libc::EINTR => continue,
            Err(_) => return false,
        }
    }
    true
}

/// Wait for the child `pid` to end and return its status.
fn wait_for(pid: libc::pid_t) -> Result<i32, IsolationRefusal> {
    let mut status = 0;
    loop {
        // SAFETY: `status` is valid for the write `waitpid` makes.
        let waited = unsafe { libc::waitpid(pid, &mut status, 0) };
        if waited == pid {
            return Ok(status);
        }
        let errno = last_errno();
        if waited < 0 && errno != libc::EINTR {
            return Err(IsolationRefusal::SystemRefused("waitpid", errno));
        }
    }
}

/// Write out what stdout and stderr buffer, so a fork does not copy it into
/// the child to be written twice, and a child's output precedes what the
/// asking process writes next.
fn flush_standard_streams() {
    use std::io::Write;
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
}

/// The calling thread's last `errno`.
fn last_errno() -> i32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The status `waitpid` reports for a child that exited with `code`.
    fn exited(code: i32) -> i32 {
        code << 8
    }

    #[test]
    fn a_panic_report_carries_its_message_and_newline_flag() {
        let report = [b"P\x01".as_slice(), b"bad 1"].concat();
        assert_eq!(
            parse_report(&report, exited(0)),
            Some((CallOutcome::Panicked("bad 1".to_string()), true))
        );
    }

    #[test]
    fn a_return_report_carries_no_message() {
        assert_eq!(
            parse_report(b"R\x00", exited(0)),
            Some((CallOutcome::Returned, false))
        );
        assert_eq!(parse_report(b"R\x00extra", exited(0)), None);
    }

    #[test]
    fn a_report_from_a_child_that_did_not_exit_cleanly_is_not_trusted() {
        assert_eq!(parse_report(b"P\x00bad", exited(1)), None);
        assert_eq!(parse_report(b"", exited(0)), None);
        assert_eq!(parse_report(b"P", exited(0)), None);
        assert_eq!(parse_report(b"X\x00", exited(0)), None);
    }

    #[test]
    fn this_test_thread_counts_itself_among_the_running_threads() {
        if cfg!(any(target_os = "macos", target_os = "linux")) {
            assert!(running_threads().is_some_and(|count| count >= 1));
        }
    }
}
