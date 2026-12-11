// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A collection whose elements are an enum that holds itself through a
//! variant payload is built, passed and read like a collection of any other
//! element. Its derived `hash` and `==` are not reached: a self-holding type
//! has no end to walk member by member, so the collection methods that would
//! walk one are withheld at that element rather than expanded without bound.

use super::utils::*;

const TREE: &str = r#"
use system.io
use system.collections.list
use system.collections.map

enum Tree
    Leaf
    Node(Tree, int, Tree)

fn size(tree Tree) int
    match tree
        Tree.Leaf: return 0
        Tree.Node(left, _, right): return size(left) + 1 + size(right)
"#;

fn with_tree(main: &str) -> String {
    format!("{TREE}\n{main}")
}

#[test]
fn an_array_literal_of_a_recursive_enum_holds_its_trees() {
    assert_runs_with_output(
        &with_tree(
            r#"
fn main()
    let trees = [Tree.Leaf, Tree.Node(Tree.Leaf, 1, Tree.Node(Tree.Leaf, 2, Tree.Leaf))]
    println(f"{size(trees[0])} {size(trees[1])}")
"#,
        ),
        "0 2",
    );
}

#[test]
fn a_list_of_a_recursive_enum_grows_and_shrinks_as_a_stack() {
    assert_runs_with_output(
        &with_tree(
            r#"
fn main()
    var pending = List<Tree>()
    pending.push(Tree.Node(Tree.Node(Tree.Leaf, 1, Tree.Leaf), 2, Tree.Leaf))
    var visited = 0
    while pending.length() > 0
        let tree = pending.pop() ?? Tree.Leaf
        match tree
            Tree.Leaf: visited = visited
            Tree.Node(left, _, right)
                visited = visited + 1
                pending.push(left)
                pending.push(right)
    println(f"{visited}")
"#,
        ),
        "2",
    );
}

#[test]
fn a_map_valued_by_a_recursive_enum_finds_its_trees() {
    assert_runs_with_output(
        &with_tree(
            r#"
fn main()
    let forest = {"small": Tree.Leaf, "big": Tree.Node(Tree.Leaf, 7, Tree.Leaf)}
    let big = forest["big"]
    println(f"{size(big)} {forest.length()}")
"#,
        ),
        "1 2",
    );
}

#[test]
fn a_recursive_enum_list_is_passed_as_a_parameter() {
    assert_runs_with_output(
        &with_tree(
            r#"
fn total(trees [Tree]) int
    var sum = 0
    for tree in trees
        sum = sum + size(tree)
    return sum

fn main()
    println(f"{total(List([Tree.Node(Tree.Leaf, 1, Tree.Leaf), Tree.Leaf, Tree.Node(Tree.Leaf, 2, Tree.Leaf)]))}")
"#,
        ),
        "2",
    );
}

#[test]
fn a_list_of_structs_holding_a_recursive_enum_reads_each_tree() {
    assert_runs_with_output(
        &with_tree(
            r#"
struct Named
    name String
    tree Tree

fn main()
    let named = [Named(name: "a", tree: Tree.Node(Tree.Leaf, 1, Tree.Leaf)), Named(name: "b", tree: Tree.Leaf)]
    for entry in named
        println(f"{entry.name}={size(entry.tree)}")
"#,
        ),
        "a=1\nb=0",
    );
}

#[test]
fn a_list_of_a_generic_recursive_enum_is_built_at_its_instantiation() {
    assert_runs_with_output(
        r#"
use system.io
use system.collections.list

enum Tree<T>
    Leaf
    Node(Tree<T>, T, Tree<T>)

fn sum_all(trees [Tree<int>]) int
    var sum = 0
    var pending = List<Tree<int>>()
    for tree in trees
        pending.push(tree)
    while pending.length() > 0
        match pending.pop() ?? Tree<int>.Leaf
            Tree.Leaf: sum = sum
            Tree.Node(left, value, right)
                sum = sum + value
                pending.push(left)
                pending.push(right)
    return sum

fn main()
    println(f"{sum_all(List([Tree.Node(Tree.Node(Tree.Leaf, 1, Tree.Leaf), 2, Tree.Leaf), Tree.Node(Tree.Leaf, 3, Tree.Leaf)]))}")
"#,
        "6",
    );
}

#[test]
fn a_list_of_mutually_recursive_enums_is_counted() {
    assert_runs_with_output(
        r#"
use system.io
use system.collections.list

enum Forest
    Empty
    Cons(Tree, Forest)

enum Tree
    Leaf
    Node(Forest)

fn forest_size(forest Forest) int
    match forest
        Forest.Empty: return 0
        Forest.Cons(tree, rest): return tree_size(tree) + forest_size(rest)

fn tree_size(tree Tree) int
    match tree
        Tree.Leaf: return 1
        Tree.Node(children): return 1 + forest_size(children)

fn count(trees [Tree]) int
    var sum = 0
    for tree in trees
        sum = sum + tree_size(tree)
    return sum

fn main()
    println(f"{count(List([Tree.Leaf, Tree.Node(Forest.Cons(Tree.Leaf, Forest.Cons(Tree.Leaf, Forest.Empty)))]))}")
"#,
        "4",
    );
}

#[test]
fn a_recursive_enum_with_its_own_equals_and_hash_is_hashed_in_a_list() {
    assert_runs_with_output(
        &format!(
            "{}\n{}",
            r#"
use system.io

enum Chain
    End
    Link(int, Chain)

    public fn equals(other Self) bool
        return self.depth() == other.depth()

    public fn hash() int
        return self.depth()

    fn depth() int
        match self
            Chain.End: return 0
            Chain.Link(_, rest): return 1 + rest.depth()
"#,
            r#"
fn main()
    let a = [Chain.Link(1, Chain.End), Chain.End]
    let b = [Chain.Link(9, Chain.End), Chain.End]
    println(f"{a.hash() == b.hash()} {a == b}")
"#
        ),
        "true true",
    );
}
