// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use super::utils::*;

/// The lists a queue keeps its elements in are its own: a program reaches
/// them only through the queue's methods.
#[test]
fn test_queue_storage_fields_are_private() {
    for field in ["front", "back"] {
        assert_compiler_error(
            &format!(
                r#"
use system.collections.queue

fn main()
    let q = Queue<int>()
    q.enqueue(5)
    let x = q.{field}
"#
            ),
            &format!("Field '{field}' of class 'Queue' is Private"),
        );
    }
}
