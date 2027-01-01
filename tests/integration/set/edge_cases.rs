// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use super::utils::*;

#[test]
fn test_set_clear_empty() {
    assert_runs_with_output(
        r#"
use system.collections.set
var s = {1}
s.clear()
// Second clear should be safe
s.clear()
println(f"{s.is_empty()}")
"#,
        "true",
    );
}

/// A set has no positions, so no index can name an element it does not
/// hold: the read is refused, whatever the index and the element type.
#[test]
fn a_set_element_read_by_position_is_refused() {
    let refused = assert_only_refusal(
        "MER_TYP_033",
        r#"
use system.collections.set

class Tag implements Equatable, Hashable
    var n int

fn main()
    var s = Set<Tag>()
    s.add(Tag(n: 1))
    println(f"{s.element_at(3).n}")
"#,
        "s.element_at(3)",
        "Type 'Set' has no field or method 'element_at'",
    );
    let help = refused.help.unwrap_or_default();
    assert!(help.contains("`for x in ...`"), "{help}");
}

#[test]
fn test_set_large_reallocation() {
    assert_runs_with_output(
        r#"
use system.collections.set

var s = {0}
var i = 1
while i < 100
    s.add(i)
    i = i + 1

println(f"{s.length()}")
println(f"{s.contains(50)}")
println(f"{s.contains(99)}")
"#,
        "100\ntrue\ntrue",
    );
}
