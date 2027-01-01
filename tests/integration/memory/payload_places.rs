// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The payload of a `match` on a writable place, bound `Some(var cur)`, is
//! itself a writable place: an assignment, a store and an `out` argument
//! through `cur` write the matched optional's payload, so a recursive
//! insert writes through optionals (`insert(out cur.left, v)`) and builds a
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
const CHANGED_WHILE_WRITTEN: &str = "MER_TYP_100";
const APPLY_AFTER: &str = "collect the changes in a list, then apply them after the loop";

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
                insert(out cur.left, v)
            else
                insert(out cur.right, v)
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
            if not ordered(x.left, out last)
                return false
            if x.value < last
                return false
            last = x.value
            return ordered(x.right, out last)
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
        insert(out root, v)
    var last = 0
    println(f"{count(root)} {total(root)} {ordered(root, out last)} {last}")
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
        insert(out root, seed)
        i += 1
    var last = 0
    let sorted = ordered(root, out last)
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
                insert(out cur.left, v)
            else
                insert(out cur.right, v)
        None
            root = Node(value: v, left: None, right: None)

fn walk(n Node?) String
    match n
        Some(x): return f"{walk(x.left)}{x.value} {walk(x.right)}"
        None: return ""

fn main()
    var root Node? = None
    for v in [5, 3, 8, 1, 4, 9]
        insert(out root, v)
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
            insert(out cur.right, 5)
        None
            println("absent")
    var forest = Forest(first: Node(value: 2, left: None, right: None))
    match forest.first
        Some(var cur)
            insert(out cur.left, 1)
        None
            println("absent")
    println(f"{count(trees[0])} {total(trees[0])} {count(forest.first)} {total(forest.first)}")
"#,
        ),
        "2 6 2 3",
    );
}

/// The payload of an optional held as its payload's own pointer is the
/// element itself, which an element store releases as it replaces it: a
/// payload replaced there, by an assignment or by an `out` argument, is
/// released once, wherever the collection is held.
#[test]
fn replacing_the_payload_of_an_optional_element_releases_it_once() {
    let source = r#"
use system.collections.list

fn shout(s out String)
    s = s + "!"

fn up(words out [String?])
    match words[0]
        Some(var word): word = word + "?"
        None: println("none")
    match words[0]
        Some(var word): shout(out word)
        None: println("none")

struct Kept
    words [String?]

class Holder
    var words [String?]
    var rows [[int]?]
    fn up(i int)
        match self.words[i]
            Some(var word): word = word + "+"
            None: println("none")
        match self.words[i]
            Some(var word): shout(out word)
            None: println("none")
        match self.rows[i]
            Some(var row): row = List([7, 8, 9])
            None: println("none")

fn main()
    var words = List<String?>()
    words.push(Some("a" + "b"))
    words.push(None)
    let before = words
    match words[0]
        Some(var word): word = word + "-"
        None: println("none")
    match words[0]
        Some(var word): shout(out word)
        None: println("none")
    up(out words)
    println(words[0] ?? "none")
    println(before[0] ?? "none")
    var kept = Kept(words: before)
    match kept.words[0]
        Some(var word): word = "c" + word
        None: println("none")
    println(kept.words[0] ?? "none")
    println(before[0] ?? "none")
    var rows = List<[int]?>()
    rows.push(Some(List([1])))
    var holder = Holder(words: before, rows: rows)
    holder.up(0)
    println(holder.words[0] ?? "none")
    println(before[0] ?? "none")
    for held in [holder.rows[0], rows[0]]
        match held
            Some(row): println(f"{row.length()}")
            None: println("none")
"#;
    let expected = "ab-!?!\nab\ncab\nab\nab+!\nab\n3\n1";
    assert_runs_with_output(source, expected);
    assert_heap_guard_output(source, expected);
}

#[test]
fn an_if_let_binds_the_payload_place_too() {
    assert_heap_guard_output(
        &with_tree(
            r#"
fn main()
    var root Node? = Node(value: 1, left: None, right: None)
    if let Some(var cur) = root
        insert(out cur.left, 0)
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
    bump(out root)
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
            insert(out cur.left, 3)
        None
            println("absent")
"#,
    );
    assert_refused_at(&program, ENDED_BY_WRITE, "insert(out cur.left, 3)");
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
        "\nfn main()\n    var root Node? = None\n    insert(out root, 1)\n    println(f\"{count(root)}\")\n",
    ));
    assert!(
        envelope.diagnostics.is_empty(),
        "{:#?}",
        envelope.diagnostics
    );
}

/// A class whose methods grow a tree of struct nodes held in a field of the
/// receiver, writing through the payload of `self.root`.
const RECEIVER_TREE: &str = r#"
use system.io

struct Node
    value int
    left Node?
    right Node?

class Tree
    var root Node?

    fn graft(v int)
        match self.root
            Some(var cur)
                cur.left = Node(value: v, left: None, right: None)
            None
                self.root = Node(value: v, left: None, right: None)

    fn graft_deep(v int)
        match self.root
            Some(var outer)
                match outer.right
                    Some(var cur)
                        cur.left = Node(value: v, left: None, right: None)
                    None
                        outer.right = Node(value: v, left: None, right: None)
            None
                self.root = Node(value: v, left: None, right: None)

fn show(n Node?) String
    match n
        Some(x): return f"({show(x.left)} {x.value} {show(x.right)})"
        None: return "."
"#;

#[test]
fn a_method_grows_a_tree_in_place_through_the_payload_of_its_receiver() {
    assert_heap_guard_output(
        &format!(
            "{RECEIVER_TREE}
fn main()
    var t = Tree(root: None)
    t.graft(5)
    t.graft(3)
    println(show(t.root))
"
        ),
        "((. 3 .) 5 .)",
    );
}

#[test]
fn a_payload_slot_inside_a_slot_of_the_receiver_writes_the_receiver() {
    assert_heap_guard_output(
        &format!(
            "{RECEIVER_TREE}
fn main()
    var t = Tree(root: None)
    t.graft_deep(1)
    t.graft_deep(2)
    t.graft_deep(3)
    println(show(t.root))
"
        ),
        "(. 1 ((. 3 .) 2 .))",
    );
}

#[test]
fn a_method_writing_only_through_its_receivers_payload_writes_its_receiver() {
    let program = r#"
use system.io
use system.collections.list

struct Node
    value int
    next Node?

class Chain
    var head Node?

    fn bump()
        match self.head
            Some(var cur)
                cur.value += 1
            None
                println("empty")

fn main()
    var chains = List<Chain>()
    chains.push(Chain(head: Node(value: 1, next: None)))
    for c in chains
        c.bump()
        chains.push(Chain(head: None))
"#;
    assert_refused_at(
        program,
        CHANGED_WHILE_WRITTEN,
        "chains.push(Chain(head: None))",
    );
}

/// Holders of an optional leaf, in a list a loop walks.
const HOLDERS: &str = r#"
use system.io
use system.collections.list

struct Leaf
    value int
    values List<int>

struct Holder
    child Leaf?

fn holders() List<Holder>
    var hs = List<Holder>()
    hs.push(Holder(child: Leaf(value: 1, values: List([1, 2]))))
    hs.push(Holder(child: None))
    hs.push(Holder(child: Leaf(value: 3, values: List([3]))))
    return hs

fn show(hs List<Holder>) String
    var out = ""
    for h in hs
        match h.child
            Some(x): out = out + f"{x.value}:{x.values.length()}:{x.values[0]} "
            None: out = out + "- "
    return out
"#;

#[test]
fn a_loop_binding_writes_the_payload_of_its_element_in_place_and_spares_a_sharer() {
    assert_heap_guard_output(
        &format!(
            "{HOLDERS}
fn main()
    var hs = holders()
    let kept = hs
    for h in hs
        match h.child
            Some(var x)
                x.value = x.value * 10
                x.values.push(7)
            None
                println(\"none\")
    println(show(hs))
    println(show(kept))
"
        ),
        "none\n10:3:1 - 30:2:3 \n1:2:1 - 3:1:3 ",
    );
}

#[test]
fn a_loop_binding_writes_each_element_of_a_tuple_its_elements_payload_holds() {
    assert_heap_guard_output(
        r#"
use system.io
use system.collections.list

struct Pair
    slot (int, String)?

fn main()
    var ps = List<Pair>()
    ps.push(Pair(slot: (1, "a")))
    ps.push(Pair(slot: None))
    ps.push(Pair(slot: (3, "c")))
    for p in ps
        match p.slot
            Some((var n, var s))
                n = n * 100
                s = s + "!"
            None
                println("none")
    for p in ps
        match p.slot
            Some((n, s)): println(f"{n} {s}")
            None: println("-")
"#,
        "none\n100 a!\n-\n300 c!",
    );
}

#[test]
fn a_payload_binding_over_a_loop_binding_of_a_let_is_refused() {
    let program = r#"
use system.io

struct Leaf
    value int

struct Holder
    child Leaf?

fn main()
    let hs = [Holder(child: Leaf(value: 1))]
    for h in hs
        match h.child
            Some(var x)
                x.value = 2
            None
                println("none")
"#;
    let diagnostic = assert_refused_at(program, IMMUTABILITY, "Some(var x)");
    assert_eq!(
        diagnostic.message,
        "'Some(var x)' names the payload of 'h.child' as a place, but 'h' is immutable: it is the binding of a 'for' loop over no writable place, and a write lands only in a place rooted at a 'var', an 'out' parameter or 'self'",
    );
}

#[test]
fn a_payload_binding_over_a_map_loops_value_binding_is_refused() {
    let program = r#"
use system.io
use system.collections.map

struct Leaf
    value int

struct Holder
    child Leaf?

fn main()
    var m = Map<String, Holder>()
    m["a"] = Holder(child: Leaf(value: 1))
    for k, h in m
        match h.child
            Some(var x)
                x.value = 2
            None
                println("none")
"#;
    let diagnostic = assert_refused_at(program, PATTERN, "Some(var x)");
    assert_eq!(
        diagnostic.message,
        "'Some(var x)' names the payload of 'h.child' as a place, but it lies in an entry of a map, which a map reaches only through its key, so no write lands in it in place",
    );
}

/// A tree whose optional root holds a list a loop walks through a payload
/// slot, and a leaf whose list a loop walks through a slot inside that slot.
const SLOT_TREE: &str = r#"
use system.io
use system.collections.list

struct Leaf
    kids [int]

struct Node
    kids [int]
    leaf Leaf?

struct Tree
    root Node?
    other int

fn tree() Tree
    return Tree(root: Node(kids: List([1, 2]), leaf: Leaf(kids: List([3]))), other: 0)
"#;

/// Asserts `program` is refused, and only refused, for replacing the place
/// the loop writing `k` walks, at `marker`, saying `message`.
fn assert_walked_place_replaced(program: &str, marker: &str, message: &str) {
    let diagnostic = assert_only_refusal(CHANGED_WHILE_WRITTEN, program, marker, message);
    assert_eq!(diagnostic.help.as_deref(), Some(APPLY_AFTER));
}

#[test]
fn replacing_the_matched_value_a_loop_through_its_payload_walks_is_refused() {
    let program = format!(
        "{SLOT_TREE}
fn main()
    var t = tree()
    match t.root
        Some(var cur)
            for k in cur.kids
                k += 1
                t.root = None
        None
            println(\"none\")
"
    );
    assert_walked_place_replaced(
        &program,
        "t.root = None",
        "Cannot change 't.root' while the loop over 'cur.kids' writes its elements through 'k'",
    );
}

#[test]
fn replacing_the_receivers_field_a_loop_through_its_payload_walks_is_refused() {
    let program = r#"
use system.io
use system.collections.list

struct Node
    kids [int]

class Tree
    var root Node?

    fn bump()
        match self.root
            Some(var cur)
                for k in cur.kids
                    k += 1
                    self.root = None
            None
                println("none")

fn main()
    var t = Tree(root: Node(kids: List([1, 2])))
    t.bump()
"#;
    assert_walked_place_replaced(
        program,
        "self.root = None",
        "Cannot change 'self.root' while the loop over 'cur.kids' writes its elements through 'k'",
    );
}

#[test]
fn replacing_the_value_a_loop_through_a_slot_inside_a_slot_walks_is_refused() {
    let program = format!(
        "{SLOT_TREE}
fn main()
    var t = tree()
    match t.root
        Some(var cur)
            match cur.leaf
                Some(var inner)
                    for k in inner.kids
                        k += 1
                        t.root = None
                None
                    println(\"none\")
        None
            println(\"none\")
"
    );
    assert_walked_place_replaced(
        &program,
        "t.root = None",
        "Cannot change 't.root' while the loop over 'inner.kids' writes its elements through 'k'",
    );
}

#[test]
fn replacing_the_out_parameter_a_loop_through_its_payload_walks_is_refused() {
    let program = format!(
        "{SLOT_TREE}
fn bump(t out Tree)
    match t.root
        Some(var cur)
            for k in cur.kids
                k += 1
                t = tree()
        None
            println(\"none\")

fn main()
    var t = tree()
    bump(out t)
"
    );
    assert_walked_place_replaced(
        &program,
        "t = tree()",
        "Cannot change 't' while the loop over 'cur.kids' writes its elements through 'k'",
    );
}

#[test]
fn writing_the_matched_optional_a_loop_through_its_payload_walks_is_refused() {
    let program = r#"
use system.io
use system.collections.list

struct Leaf
    values [int]

struct Holder
    child Leaf?

fn main()
    var h = Holder(child: Leaf(values: List([1, 2])))
    match h.child
        Some(var x)
            for v in x.values
                v = v * 10
                h.child = None
        None: println("none")
"#;
    assert_walked_place_replaced(
        program,
        "h.child = None",
        "Cannot change 'h.child' while the loop over 'x.values' writes its elements through 'v'",
    );
}

#[test]
fn writes_beside_the_place_a_loop_through_a_payload_walks_are_accepted() {
    let program = format!(
        "{SLOT_TREE}
fn main()
    var t = tree()
    match t.root
        Some(var cur)
            for k in cur.kids
                k += 10
                t.other += 1
                cur.kids[0] = 5
            match cur.leaf
                Some(var inner)
                    for k in inner.kids
                        k += 1
                        cur.kids[1] = 7
                None
                    println(\"none\")
        None
            println(\"none\")
    match t.root
        Some(n)
            match n.leaf
                Some(l): println(f\"{{n.kids[0]}} {{n.kids[1]}} {{l.kids[0]}} {{t.other}}\")
                None: println(\"no leaf\")
        None
            println(\"none\")
"
    );
    assert_heap_guard_output(&program, "5 7 4 2");
}

#[test]
fn a_loop_through_the_payload_of_a_loops_element_writes_it_in_place_and_spares_a_sharer() {
    assert_heap_guard_output(
        r#"
use system.io
use system.collections.list

struct Leaf
    values [int]

struct Holder
    child Leaf?

fn main()
    var hs = List<Holder>()
    hs.push(Holder(child: Leaf(values: List([1, 2]))))
    hs.push(Holder(child: None))
    hs.push(Holder(child: Leaf(values: List([3]))))
    let kept = hs
    for h in hs
        match h.child
            Some(var x)
                for v in x.values
                    v = v * 10
            None
                println("none")
    for h in hs
        match h.child
            Some(x): println(f"{x.values.length()} {x.values[0]}")
            None: println("-")
    match kept[0].child
        Some(x): println(f"kept {x.values[0]}")
        None: println("-")
"#,
        "none\n2 10\n-\n1 30\nkept 1",
    );
}
