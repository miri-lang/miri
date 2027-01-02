// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A call may not lend a resource a write of its own may release, whether the
//! write is the method's to its receiver, an `out` argument's, or one a
//! closure written as an argument makes. Each refused shape is pinned with its
//! repair, which runs; two places proven apart, by different fields or by
//! different constant indexes, are accepted and run with one holder for each
//! resource, and a value that is no resource is lent as it was before the
//! call.

use super::super::utils::*;
use crate::utils::{miri_check, miri_check_json};

/// `Node`, whose hook prints, and `Probe`, a resource holding nodes in fields
/// and in a list.
const PROBE: &str = r#"
use system.io
use system.collections.list

class Node
    public var val int
    fn drop()
        println(f"drop {self.val}")

trait Swaps
    fn swapped(n Node)

class Probe implements Swaps
    public var held Node
    public var other Node
    public var items [Node]
    public var count int

    fn reset(v int)
        self.held = Node(v)

    fn swapped(n Node)
        self.held = Node(n.val + 10)
        println(f"still {n.val}")

    fn element_replaced(n Node)
        self.items[0] = Node(n.val + 10)
        println(f"still {n.val}")

    fn absorb(o Probe)
        self.held = Node(o.held.val + 1)
        println(f"still {o.held.val}")

    fn into(n Node, dest out Node)
        self.held = Node(n.val + 30)
        dest = Node(n.val + 40)
        println(f"still {n.val}")

    fn lent_self()
        self.swapped(self.other)

    fn each(f fn(Node))
        for n in self.items
            f(n)

    fn update(f fn(int), v int)
        self.reset(v)
        f(v)

    fn change(f fn(d out Node), n Node)
        f(out self.held)
        println(f"still {n.val}")

    fn show()
        println(f"{self.held.val} {self.other.val} {self.count}")

class Child extends Probe
    public var extra int

class Box
    public var node Node?
    fn clear()
        self.node = None

fn probe(v int) Probe
    return Probe(held: Node(v), other: Node(v + 1), items: List([Node(v + 2), Node(v + 3)]), count: 0)

fn calls(f fn(), n Node)
    f()
    println(f"still {n.val}")

fn twice(p out Probe, n Node)
    p.reset(1)
    println(f"still {n.val}")

fn optional(p out Probe, n Node?)
    p.reset(1)
    if let Some(x) = n: println(f"still {x.val}")

fn fill(d out Node, n Node)
    d = Node(n.val + 1)
    println(f"still {n.val}")

fn filled(d out Node, v int)
    d = Node(v + 1)

fn blank(d out Node?, n Node)
    d = None
    println(f"still {n.val}")

fn val_of(n Node?) int
    match n
        Some(x): return x.val
        None: return 0

fn runs(f fn(), p out Probe)
    p = probe(70)
    f()

fn reads_then_fills(p Probe, d out Node)
    d = Node(p.other.val)
"#;

/// A program running `main`, a body over [`PROBE`].
fn in_main(main: &str) -> String {
    let body: String = main.lines().map(|line| format!("    {line}\n")).collect();
    format!("{PROBE}\nfn main()\n{body}")
}

/// Asserts `source` is refused once, as `MER_TYP_066`, and returns its message
/// and its help.
fn refusal(source: &str) -> (String, String) {
    let envelope = miri_check_json(source);
    let errors: Vec<_> = (envelope.diagnostics.iter())
        .filter(|diagnostic| diagnostic.severity == "error")
        .collect();
    let [diagnostic] = errors.as_slice() else {
        panic!("one refusal expected, got {errors:#?} for:\n{source}");
    };
    assert_eq!(
        diagnostic.code.as_deref(),
        Some("MER_TYP_066"),
        "{diagnostic:#?} for:\n{source}"
    );
    (
        diagnostic.message.clone(),
        diagnostic.help.clone().unwrap_or_default(),
    )
}

const PROBES: &str = "var p = probe(5)\nvar q = probe(50)\nvar ps = List([probe(100), probe(200)])\nlet i = 0\nlet j = 1\n";

/// Asserts the one-line call `call`, over [`PROBES`], is refused.
fn assert_call_refused(call: &str) {
    refusal(&in_main(&format!("{PROBES}{call}")));
}

/// Asserts `main` prints `expected`, with no resource gaining a second holder
/// and no freed block read.
fn assert_prints(main: &str, expected: &str) {
    assert_heap_guard_output(&in_main(main), expected);
}

const RULE: &str = "a call may not lend a resource its own write may release, since a resource has no value from before the call to read";

#[test]
fn a_resource_inside_an_out_place_is_refused() {
    let (message, help) = refusal(&in_main("var p = probe(5)\ntwice(out p, p.held)"));
    assert_eq!(
        message,
        format!("'twice' writes 'p' through an 'out' parameter, and the call also lends 'p.held', a resource that write may release: {RULE}")
    );
    assert_eq!(
        help,
        "read what 'twice' needs from 'p.held' before the call and pass that"
    );
}

/// A function value's type says which arguments the call writes, so a call
/// through one is refused like the call it stands for.
#[test]
fn a_call_through_a_function_value_is_refused_by_its_type() {
    let (message, help) = refusal(&in_main(
        "var p = probe(5)\nlet f = twice\nf(out p, p.held)",
    ));
    assert_eq!(
        message,
        format!("'f' writes 'p' through an 'out' parameter, and the call also lends 'p.held', a resource that write may release: {RULE}")
    );
    assert_eq!(
        help,
        "read what 'f' needs from 'p.held' before the call and pass that"
    );
    for call in [
        "let f = fill\nf(out ps[i].held, ps[j].held)",
        "let f = fn(d out Probe, n Node)\n    d.reset(1)\n    println(f\"still {n.val}\")\nf(out p, p.other)",
        "let k = Steps(twice)\nk.step(out p, p.held)",
        "p.change(fn(d out Node): d = Node(1), p.held)",
    ] {
        let source = in_main(&format!("{PROBES}{call}"));
        refusal(&format!(
            "{source}\nclass Steps\n    public var step fn(p out Probe, n Node)\n"
        ));
    }
    let (message, _) = refusal(&format!(
        "{}\nfn handed(f fn(out Probe, Node), p out Probe)\n    f(out p, p.held)\n",
        in_main("var p = probe(5)\nhanded(twice, out p)")
    ));
    assert!(
        message.starts_with("'f' writes 'p' through an 'out' parameter"),
        "{message}"
    );
    assert_runs_with_one_holder(
        "var p = probe(5)",
        (
            "p.change(fn(d out Node): d = Node(1), p.other)",
            "{p.held.val} {p.other.val}",
        ),
        "drop 5\nstill 6\n1 6",
    );
}

/// The receiver is lent like an argument: its drop hook would run while the
/// method still reads it.
#[test]
fn a_receiver_inside_an_out_place_is_refused() {
    let conn = r#"
use system.io

class Conn
    public var id int
    fn read(pool out Pool)
        pool.conn = Conn(self.id + 1)
        println(f"read {self.id}")
    fn drop()
        println(f"close {self.id}")

class Pool
    public var conn Conn
"#;
    let (message, help) = refusal(&format!(
        "{conn}\nfn main()\n    var pool = Pool(Conn(1))\n    pool.conn.read(out pool)\n"
    ));
    assert_eq!(
        message,
        format!("'read' writes 'pool' through an 'out' parameter, and the call is made on 'pool.conn', a resource that write may release: {RULE}")
    );
    assert_eq!(
        help,
        "read what 'read' needs from 'pool.conn' before the call, and pass that to a function that takes 'out pool' alone"
    );
    assert_heap_guard_output(
        &format!(
            "{conn}\nfn renewed(pool out Pool, id int)\n    pool.conn = Conn(id + 1)\n    println(f\"read {{id}}\")\n\nfn main()\n    var pool = Pool(Conn(1))\n    let id = pool.conn.id\n    renewed(out pool, id)\n    println(\"end\")\n"
        ),
        "close 1\nread 1\nend\nclose 2",
    );
}

#[test]
fn an_out_place_is_refused_every_resource_it_may_release() {
    for call in [
        "twice(out p, p.other)",
        "twice(out p, p.items[1])",
        "optional(out p, p.held)",
        "optional(out p, Some(p.held))",
        "twice(out ps[i], ps[j].held)",
        "twice(out ps[0], ps[i].held)",
        "fill(out p.items[i], p.items[j])",
        "fill(out p.items[0], p.items[i])",
        "fill(out p.items[i], p.items[i])",
        "p.into(p.other, out p.other)",
        "fill(out p.held, p.held)",
    ] {
        assert_call_refused(call);
    }
}

#[test]
fn a_resource_at_an_index_that_may_be_the_receivers_is_refused() {
    let (message, help) = refusal(&in_main(&format!("{PROBES}ps[i].swapped(ps[j].held)")));
    assert_eq!(
        message,
        format!("'swapped' writes 'ps[i].held', and the call also lends 'ps[j].held', a resource that write may release: {RULE}")
    );
    assert_eq!(
        help,
        "read what 'swapped' needs from 'ps[j].held' before the call and pass that"
    );
    let (message, _) = refusal(&in_main(&format!("{PROBES}ps[i].absorb(ps[j])")));
    assert_eq!(
        message,
        format!("'absorb' writes 'ps[i]', and the call also lends 'ps[j]', a resource that may be the same place: {RULE}")
    );
    for call in [
        "ps[0].swapped(ps[i].held)",
        "ps[i].swapped(ps[0].held)",
        "ps[0].swapped(ps[0].held)",
        "ps[0].absorb(ps[i])",
        "p.element_replaced(p.items[i])",
        "p.element_replaced(p.items[1])",
    ] {
        assert_call_refused(call);
    }
}

/// The repair of each indexed shape: what the call needs is a number read
/// before it.
#[test]
fn what_the_call_needs_read_before_it_is_lent_instead() {
    assert_prints(
        &format!("{PROBES}let v = ps[j].held.val\nps[i].reset(v + 10)\nfilled(out p.items[i], p.items[j].val)\nprintln(f\"{{ps[0].held.val}} {{p.items[0].val}}\")"),
        "drop 100\ndrop 7\n210 9\ndrop 210\ndrop 101\ndrop 102\ndrop 103\ndrop 200\ndrop 201\ndrop 202\ndrop 203\ndrop 50\ndrop 51\ndrop 52\ndrop 53\ndrop 5\ndrop 6\ndrop 9\ndrop 8",
    );
}

#[test]
fn a_resource_a_closure_of_the_call_releases_is_refused() {
    let (message, help) = refusal(&in_main(
        "var p = probe(5)\ncalls(fn(): p.reset(1), p.held)",
    ));
    assert_eq!(
        message,
        format!("a closure handed to 'calls' writes 'p.held', and the call also lends 'p.held', a resource that write may release: {RULE}")
    );
    assert_eq!(
        help,
        "read what 'calls' needs from 'p.held' before the call and pass that"
    );
    for call in [
        "calls(fn(): fill(out p.held, q.held), p.held)",
        "calls(fn(): fill(out p.items[i], q.held), p.items[j])",
        "calls(fn(): ps[i].reset(1), ps[j].held)",
        "calls(fn(): ps[0].reset(1), ps[i].held)",
    ] {
        assert_call_refused(call);
    }
}

/// A closure reads what it captures whenever the callee calls it, so a
/// resource it captures is lent for the whole call.
#[test]
fn a_resource_captured_beside_a_write_of_the_call_is_refused() {
    let (message, help) = refusal(&in_main("var p = probe(5)\nruns(fn(): p.show(), out p)"));
    assert_eq!(
        message,
        format!("'runs' writes 'p' through an 'out' parameter, and a closure the call is handed captures 'p', a resource, and the same place: {RULE}")
    );
    assert_eq!(
        help,
        "read what the closure needs from 'p' before the call, and capture that"
    );
    let (message, _) = refusal(&in_main(
        "var p = probe(5)\np.update(fn(v int): println(f\"{p.held.val} {v}\"), 3)",
    ));
    assert_eq!(
        message,
        format!("'update' writes 'p', and a closure the call is handed captures 'p', a resource, and the same place: {RULE}")
    );
    assert_prints(
        "var p = probe(5)\nlet before = p.held.val\np.update(fn(v int): println(f\"{before} {v}\"), 3)",
        "drop 5\n5 3\ndrop 3\ndrop 6\ndrop 7\ndrop 8",
    );
}

/// The receiver is lent to its own method for the whole call, so a closure
/// the method runs may not write it.
#[test]
fn a_closure_writing_the_receiver_it_is_handed_to_is_refused() {
    let (message, help) = refusal(&in_main(
        "var p = probe(5)\np.each(fn(n Node): p.reset(n.val))",
    ));
    assert_eq!(
        message,
        format!("a closure handed to 'each' writes 'p', and the call is made on 'p', a resource, and the same place: {RULE}")
    );
    assert_eq!(
        help,
        "write 'p' once 'each' has returned: have the closure answer what to change, or collect it in a value of its own"
    );
    assert_prints(
        "var p = probe(5)\nvar total = List([0])\nfor n in p.items\n    total[0] += n.val\np.reset(total[0])\nprintln(f\"{p.held.val}\")",
        "drop 5\n15\ndrop 15\ndrop 6\ndrop 7\ndrop 8",
    );
}

/// A loop binding is compared as the element it walks, and a payload slot as
/// the payload.
#[test]
fn a_binding_naming_a_place_is_compared_as_that_place() {
    for steps in [
        "for a in ps\n    a.swapped(a.held)",
        "for a in ps\n    ps[i].swapped(a.held)",
        "for a in ps\n    for b in ps\n        a.swapped(b.held)",
        "for a in ps\n    for b in ps\n        a.absorb(b)",
        "for a in ps\n    twice(out ps[i], a.held)",
        "for a in ps\n    calls(fn(): a.reset(1), a.held)",
        "for n in p.items\n    fill(out p.items[0], n)",
        "for n in p.items\n    p.element_replaced(n)",
    ] {
        assert_call_refused(steps);
    }
}

/// A closure written as an argument runs inside the call, so a write it makes
/// of the value a `match` reads ends the arm's bindings at the call, the one
/// the call itself is lent included.
#[test]
fn a_payload_slot_is_refused_beside_a_write_of_what_it_was_matched_out_of() {
    for (steps, code) in [
        (
            "match b.node\n    Some(x): blank(out b.node, x)\n    None: println(\"none\")",
            "MER_OWN_011",
        ),
        (
            "match b.node\n    Some(x): calls(fn(): b.clear(), x)\n    None: println(\"none\")",
            "MER_OWN_011",
        ),
        (
            "if let Some(x) = b.node: calls(fn(): b.clear(), x)",
            "MER_OWN_011",
        ),
        (
            "match bs[i].node\n    Some(x): calls(fn(): bs[j].clear(), x)\n    None: println(\"none\")",
            "MER_OWN_011",
        ),
    ] {
        let envelope = miri_check_json(&in_main(&format!("{BOXES}{steps}")));
        let codes: Vec<_> = (envelope.diagnostics.iter())
            .filter(|diagnostic| diagnostic.severity == "error")
            .map(|diagnostic| diagnostic.code.as_deref().unwrap_or_default())
            .collect();
        assert_eq!(codes, [code], "{steps}");
    }
}

const BOXES: &str =
    "var b = Box(Node(1))\nvar bs = List([Box(Node(10)), Box(Node(20))])\nlet i = 0\nlet j = 1\n";

/// A closure writing another box, or none, leaves the payload where it was,
/// and so does a write of an element at another constant index.
#[test]
fn a_payload_slot_beside_a_write_of_another_box_is_lent_with_one_holder() {
    for (steps, expected) in [
        (
            "match b.node\n    Some(x): calls(fn(): bs[0].clear(), x)\n    None: println(\"none\")",
            "drop 10\nstill 1\n20",
        ),
        (
            "match bs[1].node\n    Some(x): calls(fn(): println(f\"{val_of(bs[0].node)}\"), x)\n    None: println(\"none\")",
            "10\nstill 20\n20",
        ),
        (
            "match bs[1].node\n    Some(x)\n        bs[0].clear()\n        println(f\"still {x.val}\")\n    None: println(\"none\")",
            "drop 10\nstill 20\n20",
        ),
    ] {
        assert_runs_with_one_holder(
            BOXES.trim_end(),
            (steps, "{val_of(bs[1].node)}"),
            expected,
        );
    }
}

/// `self`, an inherited method and a method called through a trait bound all
/// write what their bodies state.
#[test]
fn every_way_to_reach_the_method_is_refused() {
    let declared = format!(
        "{PROBE}\nclass Holder\n    public var ps [Probe]\n    fn move_on(i int, j int)\n        self.ps[i].swapped(self.ps[j].held)\n\nfn main()\n    println(\"end\")\n"
    );
    refusal(&declared);
    let generic = format!(
        "{PROBE}\nfn exchange<T implements Swaps>(ts out [T], n Node)\n    ts[0].swapped(n)\n\nfn swaps_from<T implements Swaps>(t out T, n Node)\n    t.swapped(n)\n\nfn main()\n    var p = probe(5)\n    swaps_from(out p, p.held)\n"
    );
    refusal(&generic);
    let child = "var cs = List([Child(held: Node(1), other: Node(2), items: List([Node(3)]), count: 0, extra: 1)])\nlet i = 0\ncs[i].swapped(cs[0].held)";
    refusal(&in_main(child));
}

/// A body declaring type parameters is judged at each copy the program
/// reaches: refused at a resource, and accepted at any other type.
#[test]
fn a_value_of_a_type_parameter_is_refused_at_a_resource() {
    let program = |element: &str, made: &str| {
        format!(
            "{PROBE}\nfn put<T>(d out T, n T, v T)\n    d = v\n\nfn exchange<T>(xs out [T], v T, i int, j int)\n    put(out xs[i], xs[j], v)\n\nclass Row<T>\n    public var left T\n    public var right T\n    fn store(v T)\n        put(out self.left, self.right, v)\n\nfn main()\n    var xs = List<{element}>()\n    {made}\n"
        )
    };
    let (message, _) = refusal(&program("Node", "exchange(out xs, Node(3), 0, 1)"));
    assert_eq!(
        message,
        format!("'put' writes 'xs[i]' through an 'out' parameter, and the call also lends 'xs[j]', a resource that may be the same place: {RULE}\n  note: the body is compiled at `Node`, where the value is a resource")
    );
    for made in [
        "exchange(out xs, \"c\", 0, 1)",
        "var row = Row<String>(left: \"a\", right: \"b\")\n    row.store(\"c\")",
    ] {
        let checked = miri_check(&program("String", made));
        assert!(checked.success, "{made}: {}", checked.output());
    }
    let apart = program(
        "Node",
        "var row = Row<Node>(left: Node(1), right: Node(2))\n    row.store(Node(3))",
    );
    assert_heap_guard_output(&apart, "drop 1\ndrop 3\ndrop 2");
}

/// A named argument is lent like one written in order.
#[test]
fn a_named_argument_is_refused() {
    let call = "fn named(n Node, p out Probe)\n    p.reset(n.val)\n\nfn main()\n    var p = probe(5)\n    named(n: p.held, out p: p)\n";
    let checked = miri_check(&format!("{PROBE}\n{call}"));
    assert!(!checked.success, "{}", checked.output());
}

/// Different fields and different constant indexes are two places: the lent
/// resource has one holder throughout.
#[test]
fn a_resource_at_another_field_or_constant_index_is_lent_with_one_holder() {
    for (call, expected) in [
        ("ps[0].swapped(ps[1].held)", "drop 100\nstill 200\n210 200"),
        ("ps[0].absorb(ps[1])", "drop 100\nstill 200\n201 200"),
        ("ps[i].swapped(ps[j].other)", "drop 100\nstill 201\n211 200"),
        ("twice(out ps[0], ps[1].held)", "drop 100\nstill 200\n1 200"),
        (
            "fill(out ps[0].held, ps[1].held)",
            "drop 100\nstill 200\n201 200",
        ),
        (
            "ps[0].into(ps[1].held, out ps[1].other)",
            "drop 100\ndrop 201\nstill 200\n230 200",
        ),
        (
            "fill(out ps[i].held, ps[j].other)",
            "drop 100\nstill 201\n202 200",
        ),
        (
            "calls(fn(): ps[0].show(), ps[1].held)",
            "100 101 0\nstill 200\n100 200",
        ),
        // The write into `ps` has it made its own once, before the loop.
        (
            "for n in ps[1].items\n    ps[0].swapped(n)\n    ps[0].items[0] = Node(3)",
            "drop 100\nstill 202\ndrop 102\ndrop 212\nstill 203\ndrop 3\n213 200",
        ),
    ] {
        assert_runs_with_one_holder(
            "var ps = List([probe(100), probe(200)])\nlet i = 0\nlet j = 1",
            (call, "{ps[0].held.val} {ps[1].held.val}"),
            expected,
        );
    }
    for (call, expected) in [
        ("fill(out p.items[0], p.items[1])", "drop 7\nstill 8\n5 9 8"),
        ("fill(out p.held, p.items[i])", "drop 5\nstill 7\n8 7 8"),
        ("fill(out p.held, p.other)", "drop 5\nstill 6\n7 7 8"),
        ("p.lent_self()", "drop 5\nstill 6\n16 7 8"),
        ("calls(fn(): p.reset(1), p.other)", "drop 5\nstill 6\n1 7 8"),
        ("calls(fn(): p.show(), p.held)", "5 6 0\nstill 5\n5 7 8"),
        ("calls(fn(): p.other.val = 3, p.held)", "still 5\n5 7 8"),
    ] {
        assert_runs_with_one_holder(
            "var p = probe(5)\nlet i = 0",
            (call, "{p.held.val} {p.items[0].val} {p.items[1].val}"),
            expected,
        );
    }
}

/// A copy of such a list stores what each element's own `clone` makes, so the
/// list is not made its own before the loop, past the element the loop lends.
#[test]
fn a_resource_with_a_clone_of_its_own_is_lent_through_a_loop_with_one_holder() {
    let source = r#"
use system.io
use system.memory
use system.collections.list

class Node implements Cloneable
    public var val int
    fn clone() Node
        return Node(self.val + 1000)
    fn drop()
        println(f"drop {self.val}")

class Probe implements Cloneable
    public var held Node
    public var items [Node]
    fn clone() Probe
        return Probe(held: Node(self.held.val + 1000), items: List([Node(1), Node(2)]))
    fn swapped(n Node)
        self.held = Node(n.val + 10)
        println(f"still {n.val}")

fn main()
    var ps = List([
        Probe(held: Node(1), items: List([Node(2), Node(3)])),
        Probe(held: Node(4), items: List([Node(5), Node(6)])),
    ])
    for n in ps[1].items
        ps[0].swapped(n)
        ps[0].items[0] = Node(9)
    println("end")
"#;
    let run = crate::utils::miri_run(source);
    assert!(run.success, "{}", run.output());
    let printed = run.stdout.split("\nend").next().unwrap_or_default();
    assert_eq!(printed, "drop 1\nstill 5\ndrop 2\ndrop 15\nstill 6\ndrop 9");
    assert_heap_guard_ok(source);
}

/// Asserts `setup`, then `call`, then a line printing `after`, print
/// `expected` before the first release at the end of the body.
fn assert_runs_with_one_holder(setup: &str, (call, after): (&str, &str), expected: &str) {
    let source = in_main(&format!(
        "{setup}\n{call}\nprintln(f\"{after}\")\nprintln(\"end\")"
    ));
    let run = crate::utils::miri_run(&source);
    assert!(run.success, "{call}: {}", run.output());
    let printed = run.stdout.trim_end();
    let before_end = printed.split("\nend").next().unwrap_or_default();
    assert_eq!(before_end, expected, "{call}");
    assert_heap_guard_ok(&source);
}

/// Another resource, a closure that captures nothing of what the call writes,
/// and one that only reads beside another lent part are all accepted.
#[test]
fn a_closure_that_writes_nothing_lent_is_accepted() {
    for (call, expected) in [
        ("calls(fn(): println(\"x\"), p.held)", "x\nstill 5\n5 50"),
        ("calls(fn(): q.show(), p.held)", "50 51 0\nstill 5\n5 50"),
        ("calls(fn(): p.reset(1), q.held)", "drop 5\nstill 50\n1 50"),
        (
            "calls(fn(): p.reset(1), Node(3))",
            "drop 5\nstill 3\ndrop 3\n1 50",
        ),
        (
            "p.each(fn(n Node): println(f\"{n.val} {p.count}\"))",
            "7 0\n8 0\n5 50",
        ),
        ("p.each(fn(n Node): q.reset(n.val))", "drop 50\ndrop 7\n5 8"),
        (
            "let f = fn(): println(\"x\")\ncalls(f, p.held)",
            "x\nstill 5\n5 50",
        ),
    ] {
        assert_runs_with_one_holder(
            "var p = probe(5)\nvar q = probe(50)",
            (call, "{p.held.val} {q.held.val}"),
            expected,
        );
    }
}

/// What holds, hands on and hands out a function value, over [`PROBE`].
const HOLDERS: &str = r#"
class Keep
    public var f fn()

struct Kept
    f fn()

struct Pack
    held Node
    n int

fn through_class(k Keep, n Node)
    k.f()
    println(f"still {n.val}")

fn through_struct(k Kept, n Node)
    k.f()
    println(f"still {n.val}")

fn relay(f fn(), n Node)
    calls(f, n)

fn resets(p Probe) fn()
    return fn(): p.reset(1)
"#;

/// A program running `main` over [`PROBE`] and [`HOLDERS`].
fn with_holders(main: &str) -> String {
    format!("{}{HOLDERS}", in_main(main))
}

/// A closure that outlives the call building it takes over what it captures,
/// so a resource below that is no longer there to lend: bound, stored in a
/// field, returned or handed on, and whether it writes the capture or only
/// reads it.
#[test]
fn a_resource_below_what_a_kept_closure_took_over_is_refused() {
    for (setup, call) in [
        ("let f = fn(): p.reset(1)", "calls(f, p.held)"),
        ("let f = fn(): p.show()", "calls(f, p.held)"),
        ("let f = fn(): p.reset(1)", "relay(f, p.held)"),
        ("let f = fn(): p.reset(1)", "calls(fn(): f(), p.held)"),
        ("let k = Keep(fn(): p.reset(1))", "through_class(k, p.held)"),
        ("let k = Keep(fn(): p.reset(1))", "calls(k.f, p.held)"),
        (
            "let k = Kept(fn(): p.reset(1))",
            "through_struct(k, p.held)",
        ),
        ("let f = resets(p)", "calls(f, p.held)"),
        (
            "let f = fn(): println(f\"{pack.held.val}\")",
            "calls(f, pack.held)",
        ),
        ("let f = fn(): ps[0].reset(1)", "calls(f, ps[0].held)"),
    ] {
        let source = with_holders(&format!(
            "var p = probe(5)\nvar pack = Pack(Node(9), 0)\nvar ps = List([probe(100)])\n{setup}\n{call}"
        ));
        assert_compiler_error(&source, "MER_OWN_003");
    }
}

/// A closure that took over another resource cannot reach the one lent, by
/// whichever way it is held and handed on.
#[test]
fn a_kept_closure_over_another_resource_is_accepted() {
    for (setup, call, printed) in [
        (
            "let f = fn(): q.reset(1)",
            "calls(f, p.held)",
            "drop 50\nstill 5",
        ),
        (
            "let f = fn(): q.reset(1)",
            "relay(f, p.held)",
            "drop 50\nstill 5",
        ),
        (
            "let k = Keep(fn(): q.reset(1))",
            "through_class(k, p.held)",
            "drop 50\nstill 5",
        ),
        (
            "let k = Kept(fn(): q.reset(1))",
            "through_struct(k, p.held)",
            "drop 50\nstill 5",
        ),
        (
            "let f = fn(): println(f\"in {pack.held.val}\")",
            "calls(f, p.held)",
            "in 9\nstill 5",
        ),
    ] {
        let source = with_holders(&format!(
            "var p = probe(5)\nvar q = probe(50)\nvar pack = Pack(Node(9), 0)\n{setup}\n{call}\nprintln(\"end\")"
        ));
        let run = crate::utils::miri_run(&source);
        assert!(run.success, "{call}: {}", run.output());
        let (before_end, _) = run.stdout.split_once("\nend").unwrap_or_default();
        assert_eq!(before_end, printed, "{setup}: {call}");
        assert_heap_guard_ok(&source);
    }
}

/// What a struct holds beside the field a call writes: a resource in another
/// field is lent with one holder, and a string or a list as it was before the
/// call, in a variable or in a list element.
#[test]
fn a_member_of_a_struct_is_lent_beside_a_write_of_another() {
    let source = r#"
use system.io
use system.collections.list

class Node
    public var val int
    fn drop()
        println(f"drop {self.val}")

struct Pair
    left Node
    right Node
    name String
    items [String]

struct Plain
    name String
    items [String]

fn fill(d out Node, n Node)
    d = Node(n.val + 1)
    println(f"still {n.val}")

fn rename(p out Plain, n String, xs [String])
    p.name = n + "!"
    p.items.push("new" + n)
    p.items[0] = "gone" + n
    println(f"{n} {xs.length()} {xs[0]}")

fn renamed(p out Plain, before Plain)
    p.name = before.name + "?"
    p.items.push(before.name)
    println(f"{before.name} {before.items.length()}")

fn write(d out String, n String, p Plain)
    d = n + p.name
    println(f"{n} {p.name}")

fn resources()
    var p = Pair(left: Node(1), right: Node(5), name: f"p{1}", items: List([f"i{1}"]))
    fill(out p.left, p.right)
    println(f"{p.left.val} {p.right.val}")
    var ps = List<Pair>()
    ps.push(Pair(left: Node(10), right: Node(20), name: f"p{2}", items: List([f"i{2}"])))
    ps.push(Pair(left: Node(30), right: Node(40), name: f"p{3}", items: List([f"i{3}"])))
    fill(out ps[0].left, ps[1].right)
    fill(out ps[1].left, ps[1].right)
    println(f"{ps[0].left.val} {ps[1].left.val}")

fn main()
    resources()
    var a = Plain(name: f"a{1}", items: List([f"x{1}", f"y{1}"]))
    rename(out a, a.name, a.items)
    println(f"{a.name} {a.items.length()} {a.items[0]}")
    var xs = List([a, Plain(name: f"b{1}", items: List([f"z{1}"]))])
    let i = 1
    rename(out xs[i], xs[i].name, xs[1].items)
    renamed(out xs[0], xs[i])
    write(out xs[0].name, xs[0].name, a)
    println(f"{xs[0].name} {xs[0].items.length()} {xs[1].name} {xs[1].items[0]} {a.name}")
"#;
    let expected = "drop 1\nstill 5\n6 5\n\
                    drop 10\nstill 40\ndrop 30\nstill 40\n41 41\n\
                    drop 41\ndrop 20\ndrop 41\ndrop 40\ndrop 6\ndrop 5\n\
                    a1 2 x1\na1! 3 gonea1\nb1 1 z1\nb1! 2\nb1!? a1!\n\
                    b1!?a1! 4 b1! goneb1 a1!";
    assert_hook_check_output(source, expected);
    assert_heap_guard_output(source, expected);
}

/// The resource a struct holds is released by a write of its own field, and by
/// a write of the struct it is part of.
#[test]
fn a_resource_member_of_a_struct_is_refused_beside_a_write_that_reaches_it() {
    for call in [
        "fill(out s.left, s.left)",
        "remake(out s, s.left)",
        "remake(out ss[0], ss[0].left)",
        "fill(out ss[i].left, ss[j].left)",
    ] {
        let source = format!(
            "{PROBE}\nstruct Sides\n    left Node\n    label String\n\n\
             fn sides(v int) Sides\n    Sides(left: Node(v), label: f\"s{{v}}\")\n\n\
             fn remake(s out Sides, n Node)\n    s = sides(9)\n    println(f\"still {{n.val}}\")\n\n\
             fn main()\n    var s = sides(1)\n    var ss = List([sides(2), sides(3)])\n\
             \x20   let i = 0\n    let j = 1\n    {call}\n"
        );
        refusal(&source);
    }
}

/// A value with no drop hook has a value from before the call, and lends it
/// whatever the indexes.
#[test]
fn a_value_that_is_no_resource_is_lent_as_it_was_before_the_call() {
    let plain = r#"
use system.io
use system.collections.list

class Cell
    public var n int
    public var parts [int]
    fn absorb(o Cell)
        self.n = self.n + 10
        self.n = self.n + o.n
    fn take(ns [int])
        self.parts = List([ns[0] + 1])
        self.n = ns[0]

fn add(c out Cell, n [int])
    c.parts = List([9])
    c.n = n[0]

fn main()
    var v = List([Cell(1, List([3])), Cell(2, List([4]))])
    let i = 0
    v[i].absorb(v[i])
    v[i].take(v[i].parts)
    add(out v[i], v[i].parts)
    println(f"{v[0].n} {v[0].parts[0]}")
"#;
    assert_heap_guard_output(plain, "4 9");
}

/// An operator's method reads both operands as they were before it and is not
/// held to the rule.
#[test]
fn an_operator_is_not_held_to_the_rule() {
    assert_heap_guard_output(
        r#"
use system.io

class Meter
    public var n int
    fn equals(other Meter) bool
        self.n = self.n + 1
        return other.n == 1
    fn drop()
        println("drop")

fn main()
    var a = Meter(1)
    println(f"{a == a}")
"#,
        "false\ndrop",
    );
}
