// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Structures where one node is reached from many places, kept in an arena
//! and linked by handle: a doubly linked list, whose every node is reached
//! from both neighbours, and a graph whose edges lead back to where a walk
//! started. Neither builds a cycle of counted blocks, so both are released
//! completely, clean under the leak check and the heap guard.

use super::assert_prints_clean;

const CHAIN: &str = r#"
use system.collections.arena

struct Node
    value String
    prev Handle<Node>?
    next Handle<Node>?

fn with_next(node Node, next Handle<Node>?) Node
    Node(value: node.value, prev: node.prev, next: next)

fn with_prev(node Node, prev Handle<Node>?) Node
    Node(value: node.value, prev: prev, next: node.next)

class Chain
    var nodes Arena<Node>
    var head Handle<Node>?
    var tail Handle<Node>?

    fn init()
        self.nodes = Arena<Node>()
        self.head = None
        self.tail = None

    fn push_back(value String) Handle<Node>
        let added = self.nodes.insert(Node(value: value, prev: self.tail, next: None))
        match self.tail
            Some(last)
                if not self.nodes.update(last, fn(n Node) Node: with_next(n, Some(added)))
                    println("lost a link")
            None
                self.head = Some(added)
        self.tail = Some(added)
        return added

    fn unlink(gone Handle<Node>)
        match self.nodes.remove(gone)
            Some(node)
                match node.prev
                    Some(p)
                        if not self.nodes.update(p, fn(n Node) Node: with_next(n, node.next))
                            println("lost a link")
                    None
                        self.head = node.next
                match node.next
                    Some(n)
                        if not self.nodes.update(n, fn(m Node) Node: with_prev(m, node.prev))
                            println("lost a link")
                    None
                        self.tail = node.prev
            None
                println("already gone")

    fn forward() String
        var text = ""
        var cursor = self.head
        while cursor != None
            match cursor
                Some(at)
                    match self.nodes.get(at)
                        Some(node)
                            text = text + node.value
                            cursor = node.next
                        None
                            cursor = None
                None
                    cursor = None
        return text

    fn backward() String
        var text = ""
        var cursor = self.tail
        while cursor != None
            match cursor
                Some(at)
                    match self.nodes.get(at)
                        Some(node)
                            text = text + node.value
                            cursor = node.prev
                        None
                            cursor = None
                None
                    cursor = None
        return text
"#;

#[test]
fn test_a_doubly_linked_list_walks_both_ways_and_unlinks_by_handle() {
    assert_prints_clean(
        &format!(
            "{CHAIN}
fn main()
    var chain = Chain()
    let a = chain.push_back(\"a\" + \"1\")
    let b = chain.push_back(\"b\" + \"2\")
    let c = chain.push_back(\"c\" + \"3\")
    println(f\"{{chain.forward()}} {{chain.backward()}}\")
    chain.unlink(b)
    println(f\"{{chain.forward()}} {{chain.backward()}}\")
    chain.unlink(b)
    let d = chain.push_back(\"d\" + \"4\")
    chain.unlink(a)
    println(f\"{{chain.forward()}} {{chain.backward()}}\")
    chain.unlink(c)
    chain.unlink(d)
    println(f\"[{{chain.forward()}}] [{{chain.backward()}}]\")
"
        ),
        "a1b2c3 c3b2a1\na1c3 c3a1\nalready gone\nc3d4 d4c3\n[] []",
    );
}

const GRAPH: &str = r#"
use system.collections.arena
use system.collections.list
use system.collections.set

struct Vertex
    name String
    edges List<Handle<Vertex>>

fn vertex(name String) Vertex
    Vertex(name: name, edges: List<Handle<Vertex>>())

fn with_edge(v Vertex, to Handle<Vertex>) Vertex
    var edges = v.edges
    edges.push(to)
    return Vertex(name: v.name, edges: edges)

fn connect(graph out Arena<Vertex>, tail Handle<Vertex>, head Handle<Vertex>)
    if not graph.update(tail, fn(v Vertex) Vertex: with_edge(v, head))
        println("no such vertex")

fn walk(graph Arena<Vertex>, start Handle<Vertex>) String
    var order = ""
    var seen = Set<String>()
    var pending = List<Handle<Vertex>>()
    pending.push(start)
    while pending.length() > 0
        match pending.pop()
            Some(at)
                match graph.get(at)
                    Some(v)
                        if not seen.contains(v.name)
                            seen.add(v.name)
                            order = order + v.name
                            for to in v.edges
                                pending.push(to)
                    None
                        order = order + "."
            None
                order = order + "?"
    return order
"#;

#[test]
fn test_a_graph_with_back_edges_is_walked_and_a_removed_vertex_is_skipped() {
    assert_prints_clean(
        &format!(
            "{GRAPH}
fn main()
    var graph = Arena<Vertex>()
    let a = graph.insert(vertex(\"a\" + \"\"))
    let b = graph.insert(vertex(\"b\" + \"\"))
    let c = graph.insert(vertex(\"c\" + \"\"))
    connect(out graph, a, b)
    connect(out graph, b, c)
    connect(out graph, c, a)
    connect(out graph, b, a)
    connect(out graph, a, a)
    println(walk(graph, a))
    println(walk(graph, c))
    match graph.remove(b)
        Some(v): println(f\"removed {{v.name}} with {{v.edges.length()}} edges\")
        None: println(\"stale\")
    println(walk(graph, a))
    connect(out graph, b, c)
"
        ),
        "abc\ncab\nremoved b with 2 edges\na.\nno such vertex",
    );
}
