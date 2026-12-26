// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A queue enqueues and dequeues in amortized constant time, so filling one
//! with two million elements and draining it is a moment's work. A dequeue
//! that shifted every remaining element would make the same drain about
//! 2 * 10^12 element moves, minutes of work, which the budget below cannot
//! hold.

use std::io::Write;
use std::time::Duration;

/// How long compiling and running the drain may take. It is a guard against
/// a quadratic dequeue, minutes of work, not a measure of speed: a loaded
/// machine finishes the linear drain in a fraction of it.
const DRAIN_BUDGET: Duration = Duration::from_secs(60);

#[test]
fn test_queue_fills_and_drains_two_million_elements_within_budget() {
    let program = r#"
use system.collections.queue

fn main()
    let q = Queue<int>()
    let n = 2000000
    var i = 0
    while i < n
        q.enqueue(i)
        i += 1
    var sum = 0
    var in_order = true
    var expected = 0
    while q.length() > 0
        let x = q.dequeue() ?? -1
        if x != expected
            in_order = false
        expected += 1
        sum += x
    println(f"{sum} {in_order} {q.length()}")
"#;
    let mut file = tempfile::NamedTempFile::new().expect("a temp file for the program");
    write!(file, "{program}").expect("the program is written");
    let stdlib = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("src")
        .join("stdlib");
    let started = std::time::Instant::now();
    let output = crate::hook_check_pending::hook_checked_output(
        crate::utils::miri_cmd()
            .env("MIRI_STDLIB_PATH", stdlib)
            .arg("run")
            .arg(file.path())
            .timeout(DRAIN_BUDGET),
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.trim() == "1999999000000 true 0",
        "the drain finishes within {DRAIN_BUDGET:?} with every element in order; got {:?} after {:?}:\n{stdout}{}",
        output.status,
        started.elapsed(),
        String::from_utf8_lossy(&output.stderr)
    );
}
