// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The payload of a `match` on a writable place, bound `Some(var cur)`, is
//! itself a writable place: an assignment, a store and an `out` argument
//! through `cur` write the matched optional's payload, so a recursive
//! insert writes through optionals (`insert(cur.left, v)`) and builds a
//! tree with one allocation per node and no copy. A value another name
//! shares is copied before the write and that name keeps what it held.
//! Over a `let`, a lent parameter or a value that is no place there is no
//! place to write, so the pattern is refused with the repair; a use of the
//! binding after its arm replaces the matched value is refused, since the
//! write releases the payload the binding names.

use super::super::utils::*;
use crate::utils::{miri_check_json, miri_run_with_env_multiple};

const IMMUTABILITY: &str = "MER_TYP_042";
const PATTERN: &str = "MER_TYP_062";
const ENDED_BY_WRITE: &str = "MER_OWN_011";

/// A binary search tree of struct nodes, grown by a recursive insert that
/// writes through the optional child it descends into.
const TREE: &str = r#"
use system.io

struct Node
    value int
    left Node?
    right Node?

fn insert(root out Node?, v int)
    match root
        Some(var cur)
            if v < cur.value
                insert(cur.left, v)
            else
                insert(cur.right, v)
        None
            root = Node(value: v, left: None, right: None)

fn count(n Node?) int
    match n
        Some(x): return 1 + count(x.left) + count(x.right)
        None: return 0

fn total(n Node?) int
    match n
        Some(x): return x.value + total(x.left) + total(x.right)
        None: return 0

fn ordered(n Node?, last out int) bool
    match n
        Some(x)
            if not ordered(x.left, last)
                return false
            if x.value < last
                return false
            last = x.value
            return ordered(x.right, last)
        None: return true
"#;

fn with_tree(program: &str) -> String {
    format!("{TREE}{program}")
}

#[test]
fn a_recursive_insert_through_the_payload_builds_a_sorted_tree() {
    assert_heap_guard_output(
        &with_tree(
            r#"
fn main()
    var root Node? = None
    for v in [50, 30, 70, 20, 40, 60, 80, 35, 65]
        insert(root, v)
    var last = 0
    println(f"{count(root)} {total(root)} {ordered(root, last)} {last}")
"#,
        ),
        "9 450 true 80",
    );
}

/// The values of a million inserts, from a linear congruential generator, so
/// the tree stays shallow enough to recurse through.
const MILLION: &str = r#"
fn main()
    var root Node? = None
    var seed = 12345
    var i = 0
    while i < 1000000
        seed = (seed * 1103515245 + 12345) % 2147483648
        insert(root, seed)
        i += 1
    var last = 0
    let sorted = ordered(root, last)
    if count(root) == 1000000 and sorted
        println("ok")
"#;

/// The total `MIRI_ALLOC_COUNT` reports, and the `cow_copy` count
/// `MIRI_RC_STATS` reports, for a clean run of `code` printing `expected`.
fn allocations_and_copies(code: &str, expected: &str) -> (usize, usize) {
    let env = [("MIRI_ALLOC_COUNT", "1"), ("MIRI_RC_STATS", "1")];
    let result = miri_run_with_env_multiple(code, &env);
    assert!(result.success, "the program failed:\n{}", result.output());
    assert_eq!(result.stdout.trim_end(), expected, "{}", result.stderr);
    let line = |prefix: &str| {
        (result.stderr.lines())
            .find(|line| line.starts_with(prefix))
            .unwrap_or_else(|| panic!("no {prefix} line in:\n{}", result.stderr))
            .to_string()
    };
    let allocations = line("MIRI_ALLOC_COUNT:");
    let allocations = (allocations.split_whitespace().nth(1))
        .and_then(|count| count.parse().ok())
        .unwrap_or_else(|| panic!("an allocation count in '{allocations}'"));
    let stats = line("MIRI_RC_STATS:");
    let copies = (stats.split_whitespace())
        .find_map(|field| field.strip_prefix("cow_copy="))
        .and_then(|count| count.parse().ok())
        .unwrap_or_else(|| panic!("a cow_copy count in '{stats}'"));
    (allocations, copies)
}

#[test]
fn a_million_inserts_allocate_one_node_each_and_copy_nothing() {
    let (allocations, copies) = allocations_and_copies(&with_tree(MILLION), "ok");
    assert_eq!(allocations, 1_000_000, "one allocation per node");
    assert_eq!(copies, 0, "no node is copied on the way down");
}

#[test]
fn a_recursive_insert_into_class_nodes_builds_a_sorted_tree() {
    assert_heap_guard_output(
        r#"
use system.io

class Node
    var value int
    var left Node?
    var right Node?

fn insert(root out Node?, v int)
    match root
        Some(var cur)
            if v < cur.value
                insert(cur.left, v)
            else
                insert(cur.right, v)
        None
            root = Node(value: v, left: None, right: None)

fn walk(n Node?) String
    match n
        Some(x): return f"{walk(x.left)}{x.value} {walk(x.right)}"
        None: return ""

fn main()
    var root Node? = None
    for v in [5, 3, 8, 1, 4, 9]
        insert(root, v)
    println(walk(root))
"#,
        "1 3 4 5 8 9",
    );
}

#[test]
fn a_store_through_the_payload_lands_in_the_matched_place_and_spares_a_sharer() {
    assert_heap_guard_output(
        &with_tree(
            r#"
fn main()
    var root Node? = Node(value: 1, left: None, right: None)
    let kept = root
    match root
        Some(var cur)
            cur.value = 9
        None
            println("absent")
    println(f"{total(root)} {total(kept)}")
"#,
        ),
        "9 1",
    );
}

#[test]
fn assigning_the_payload_binding_replaces_the_payload() {
    assert_heap_guard_output(
        &with_tree(
            r#"
fn main()
    var root Node? = Node(value: 1, left: None, right: None)
    match root
        Some(var cur)
            cur = Node(value: 4, left: Node(value: 2, left: None, right: None), right: None)
        None
            println("absent")
    println(f"{count(root)} {total(root)}")
"#,
        ),
        "2 6",
    );
}

#[test]
fn a_payload_held_as_its_bytes_is_written_in_place() {
    assert_runs_with_output(
        r#"
use system.io

fn main()
    var n int? = 3
    match n
        Some(var x)
            x += 4
        None
            println("absent")
    println(f"{n ?? 0}")
"#,
        "7",
    );
}

#[test]
fn the_payload_of_an_element_and_of_a_field_is_written_in_place() {
    assert_heap_guard_output(
        &with_tree(
            r#"
use system.collections.list

struct Forest
    first Node?

fn main()
    var trees = List<Node?>()
    trees.push(Node(value: 1, left: None, right: None))
    match trees[0]
        Some(var cur)
            insert(cur.right, 5)
        None
            println("absent")
    var forest = Forest(first: Node(value: 2, left: None, right: None))
    match forest.first
        Some(var cur)
            insert(cur.left, 1)
        None
            println("absent")
    println(f"{count(trees[0])} {total(trees[0])} {count(forest.first)} {total(forest.first)}")
"#,
        ),
        "2 6 2 3",
    );
}

#[test]
fn an_if_let_binds_the_payload_place_too() {
    assert_heap_guard_output(
        &with_tree(
            r#"
fn main()
    var root Node? = Node(value: 1, left: None, right: None)
    if let Some(var cur) = root
        insert(cur.left, 0)
    println(f"{count(root)}")
"#,
        ),
        "2",
    );
}

#[test]
fn a_payload_binding_over_a_let_is_refused_with_the_var_repair() {
    let program = with_tree(
        r#"
fn main()
    let root Node? = Node(value: 1, left: None, right: None)
    match root
        Some(var top)
            top.value = 2
        None
            println("absent")
"#,
    );
    let diagnostic = assert_refused_at(&program, IMMUTABILITY, "Some(var top)");
    assert_eq!(
        diagnostic.message,
        "'Some(var top)' names the payload of 'root' as a place, but 'root' is immutable: it is declared with 'let', and a write lands only in a place rooted at a 'var', an 'out' parameter or 'self'",
    );
    let repair = diagnostic.repair.as_ref().map(|repair| repair.id.as_str());
    assert_eq!(repair, Some("let-to-var"), "{diagnostic:#?}");
}

#[test]
fn a_payload_binding_over_a_lent_parameter_is_refused_with_the_out_repair() {
    let program = with_tree(
        r#"
fn bump(root Node?)
    match root
        Some(var top)
            top.value = 2
        None
            println("absent")

fn main()
    var root Node? = None
    bump(root)
"#,
    );
    let diagnostic = assert_refused_at(&program, IMMUTABILITY, "Some(var top)");
    assert_eq!(
        diagnostic.help.as_deref(),
        Some("declare the parameter 'root' 'out' ('root out Node?') to write the caller's value"),
    );
}

#[test]
fn a_payload_binding_over_a_value_no_binding_holds_is_refused() {
    let program = with_tree(
        r#"
fn make() Node?
    return Node(value: 1, left: None, right: None)

fn main()
    match make()
        Some(var top)
            top.value = 2
        None
            println("absent")
"#,
    );
    let diagnostic = assert_refused_at(&program, PATTERN, "Some(var top)");
    assert_eq!(
        diagnostic.message,
        "'Some(var top)' names the payload of the value 'make()' as a place, but no binding holds that value, so a write through 'top' would be lost",
    );
}

#[test]
fn a_payload_binding_used_after_its_arm_replaces_the_matched_value_is_refused() {
    let program = with_tree(
        r#"
fn main()
    var root Node? = Node(value: 1, left: None, right: None)
    match root
        Some(var cur)
            root = None
            cur.value = 2
        None
            println("absent")
"#,
    );
    let diagnostic = assert_refused_at(&program, ENDED_BY_WRITE, "cur.value = 2");
    assert_eq!(
        diagnostic.help.as_deref(),
        Some("use `cur` before the assignment to `root`, or write `root` after the match"),
    );
}

#[test]
fn a_payload_binding_read_after_its_arm_replaces_the_matched_value_is_refused() {
    let program = with_tree(
        r#"
fn main()
    var root Node? = Node(value: 1, left: None, right: None)
    match root
        Some(var cur)
            root = None
            println(f"{cur.value}")
        None
            println("absent")
"#,
    );
    assert_refused_at(&program, ENDED_BY_WRITE, "println(f\"{cur.value}\")");
}

#[test]
fn a_payload_binding_handed_out_after_its_arm_replaces_the_matched_value_is_refused() {
    let program = with_tree(
        r#"
fn main()
    var root Node? = Node(value: 1, left: None, right: None)
    match root
        Some(var cur)
            root = None
            insert(cur.left, 3)
        None
            println("absent")
"#,
    );
    assert_refused_at(&program, ENDED_BY_WRITE, "insert(cur.left, 3)");
}

#[test]
fn assigning_a_payload_binding_after_its_arm_replaces_the_matched_value_is_refused() {
    let program = r#"
use system.io

fn main()
    var n int? = 3
    match n
        Some(var x)
            n = None
            x = 4
        None
            println("absent")
    println(f"{n ?? 0}")
"#;
    let diagnostic = assert_refused_at(program, ENDED_BY_WRITE, "x = 4");
    assert_eq!(
        diagnostic.help.as_deref(),
        Some("use `x` before the assignment to `n`, or write `n` after the match"),
    );
}

#[test]
fn replacing_the_matched_value_after_the_last_use_of_the_binding_is_accepted() {
    assert_heap_guard_output(
        &with_tree(
            r#"
fn main()
    var root Node? = Node(value: 1, left: None, right: None)
    match root
        Some(var cur)
            if cur.value == 1
                root = None
        None
            println("absent")
    println(f"{count(root)}")
"#,
        ),
        "0",
    );
}

#[test]
fn a_payload_binding_is_reported_nowhere_else() {
    let envelope = miri_check_json(&with_tree(
        "\nfn main()\n    var root Node? = None\n    insert(root, 1)\n    println(f\"{count(root)}\")\n",
    ));
    assert!(
        envelope.diagnostics.is_empty(),
        "{:#?}",
        envelope.diagnostics
    );
}
