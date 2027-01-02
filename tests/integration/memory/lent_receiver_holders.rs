// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A method that writes its receiver may not be lent, by the same call, a
//! value holding that receiver: the method would read the receiver through
//! the lent value as it was before the call. Each refused shape is pinned
//! with its repair, which runs; each near miss — a part of the value, a
//! sibling, an element that may be the same one, a value read before the
//! call, a method that only reads — is accepted and runs.

use super::super::utils::*;
use crate::utils::{miri_check, miri_check_json};

const CODE: &str = "MER_TYP_066";

/// Asserts `source` is refused for one call, whose diagnostic is exactly
/// `message` and `help`, and for nothing else.
fn assert_refused_exactly(source: &str, message: &str, help: &str) {
    let envelope = miri_check_json(source);
    let errors: Vec<_> = (envelope.diagnostics.iter())
        .filter(|d| d.severity == "error")
        .collect();
    let [diagnostic] = errors.as_slice() else {
        panic!("one refusal expected, got {errors:#?} for:\n{source}");
    };
    assert_eq!(diagnostic.code.as_deref(), Some(CODE), "{diagnostic:#?}");
    assert_eq!(diagnostic.message, message, "{diagnostic:#?}");
    assert_eq!(diagnostic.help.as_deref(), Some(help), "{diagnostic:#?}");
}

/// Asserts `source` is refused for a call of `method` that writes `receiver`
/// and lends `holder`, a value holding it.
fn assert_holder_refused(source: &str, (method, receiver, holder): (&str, &str, &str)) {
    assert_refused_exactly(
        source,
        &format!("'{method}' writes '{receiver}', and the call also lends '{holder}', a value holding that place: a call may not lend a value containing a place it writes, since '{method}' would read '{receiver}' through '{holder}' as it was before the call"),
        &format!("pass the part of '{holder}' that '{method}' reads, or read it before the call: 'let before = {holder}', then pass 'before'"),
    );
}

/// As [`assert_holder_refused`], for a call lending the receiver itself.
fn assert_same_place_refused(source: &str, (method, place): (&str, &str)) {
    assert_refused_exactly(
        source,
        &format!("'{method}' writes '{place}', and the call also lends '{place}', the same place: a call may not lend a value containing a place it writes, since '{method}' would read '{place}' through its argument as it was before the call"),
        &format!("read it before the call: 'let before = {place}', then pass 'before'"),
    );
}

const WORLD: &str = r#"
use system.io
use system.collections.list

trait Hittable
    fn hit(w World)

class Entity implements Hittable
    public var hp int

    public fn strike(w World)
        self.hp = self.hp - w.gravity

    public fn pull(gravity int)
        self.hp = self.hp - gravity

    public fn hit(w World)
        self.strike(w)

    public fn report(w World)
        println(f"{self.hp} under {w.gravity}")

    public fn logged(w World)
        show(self, w.gravity)

    public fn twin(w World) int
        let me = self
        return me.hp + w.gravity

class World
    public var gravity int
    public var entities List<Entity>
    public var boss Entity?
    public var spare (Entity, int)
    public var count int

    public fn admit(e Entity)
        self.count = self.count + e.hp

    public fn shake(gravity int)
        self.entities[0].pull(gravity)

    public fn round()
        self.entities[0].strike(self)

fn show(e Entity, gravity int)
    println(f"{e.hp} at {gravity}")

fn world() World
    return World(gravity: 3, entities: List([Entity(10), Entity(20)]), boss: Some(Entity(50)), spare: (Entity(5), 1), count: 0)
"#;

/// [`WORLD`] without the method that lends its own receiver, and `main`
/// running `body`.
fn in_world(body: &str) -> String {
    let declared = WORLD.replace(
        "\n    public fn round()\n        self.entities[0].strike(self)\n",
        "",
    );
    format!("{declared}\nfn main()\n    var w = world()\n{body}\n")
}

#[test]
fn an_element_lent_the_value_holding_its_list_is_refused() {
    assert_holder_refused(
        &in_world("    w.entities[0].strike(w)"),
        ("strike", "w.entities[0]", "w"),
    );
}

#[test]
fn the_part_the_method_reads_is_lent_instead() {
    assert_heap_guard_output(
        &in_world("    w.entities[0].pull(w.gravity)\n    println(f\"{w.entities[0].hp}\")"),
        "7",
    );
}

#[test]
fn the_holder_read_before_the_call_is_lent_instead() {
    assert_heap_guard_output(
        &in_world(
            "    let before = w\n    w.entities[0].strike(before)\n    println(f\"{w.entities[0].hp}\")",
        ),
        "7",
    );
}

#[test]
fn a_field_of_self_lent_self_is_refused() {
    let program = format!("{WORLD}\nfn main()\n    var w = world()\n    w.round()\n");
    assert_holder_refused(&program, ("strike", "self.entities[0]", "self"));
}

#[test]
fn self_read_before_the_call_is_lent_instead() {
    let repaired = WORLD.replace(
        "self.entities[0].strike(self)",
        "let before = self\n        self.entities[0].strike(before)",
    );
    assert_heap_guard_output(
        &format!("{repaired}\nfn main()\n    var w = world()\n    w.round()\n    println(f\"{{w.entities[0].hp}}\")\n"),
        "7",
    );
}

#[test]
fn a_named_argument_holding_the_receiver_is_refused() {
    assert_holder_refused(
        &in_world("    w.entities[0].strike(w: w)"),
        ("strike", "w.entities[0]", "w"),
    );
}

#[test]
fn a_holder_wrapped_in_some_is_refused() {
    let program = r#"
use system.io

class Part
    var n int
    fn add(source Whole?)
        if let Some(whole) = source
            self.n = self.n + whole.extra

class Whole
    var part Part
    var extra int

fn main()
    var whole = Whole(part: Part(1), extra: 2)
    whole.part.add(ARGUMENT)
    println(f"{whole.part.n}")
"#;
    for argument in ["whole", "Some(whole)"] {
        assert_holder_refused(
            &program.replace("ARGUMENT", argument),
            ("add", "whole.part", "whole"),
        );
    }
}

#[test]
fn a_method_writing_through_another_method_of_its_receiver_is_refused_a_holder() {
    assert_holder_refused(
        &in_world("    w.entities[0].hit(w)"),
        ("hit", "w.entities[0]", "w"),
    );
}

#[test]
fn a_loop_binding_lent_the_value_its_loop_walks_is_refused() {
    assert_holder_refused(
        &in_world("    for e in w.entities\n        e.strike(w)"),
        ("strike", "e", "w"),
    );
}

#[test]
fn a_loop_binding_is_lent_a_part_read_as_the_loop_goes() {
    assert_heap_guard_output(
        &in_world(
            "    for e in w.entities\n        e.pull(w.gravity)\n    println(f\"{w.entities[0].hp} {w.entities[1].hp}\")",
        ),
        "7 17",
    );
}

#[test]
fn a_payload_slot_lent_the_value_matched_out_of_is_refused() {
    assert_holder_refused(
        &in_world(
            "    match w.boss\n        Some(var b): b.strike(w)\n        None: println(\"none\")",
        ),
        ("strike", "b", "w"),
    );
}

#[test]
fn a_tuple_slot_lent_its_tuple_is_refused() {
    let program = r#"
use system.io

class Cell
    var n int
    fn take(all (Cell, int))
        self.n = all.1

fn main()
    var t = (Cell(1), 7)
    t.0.take(t)
"#;
    assert_refused_with_code(program, CODE);
    let accepted = program.replace("t.0.take(t)", "let before = t\n    t.0.take(before)");
    assert_heap_guard_output(&format!("{accepted}    println(f\"{{t.0.n}}\")\n"), "7");
}

/// Asserts `source` is refused under `code`, never as an internal error.
fn assert_refused_with_code(source: &str, code: &str) {
    let result = miri_check(source);
    let output = result.output();
    assert!(!result.success, "the program must be refused:\n{output}");
    assert!(output.contains(&format!("[{code}]")), "{output}");
}

#[test]
fn a_call_through_a_trait_any_implementor_writes_through_is_refused_a_holder() {
    let program = r#"
use system.collections.list

trait Agent
    fn step(w Arena)

class Walker implements Agent
    var at int
    fn step(w Arena)
        self.at = self.at + w.speed

class Rock implements Agent
    var at int
    fn step(w Arena)
        let speed = w.speed

class Arena
    var speed int
    var agents List<Agent>

fn main()
    var w = Arena(speed: 2, agents: List<Agent>())
    w.agents[0].step(w)
"#;
    assert_holder_refused(program, ("step", "w.agents[0]", "w"));
}

#[test]
fn an_inherited_method_and_super_are_refused_self() {
    let program = r#"
use system.io

class Base
    var n int
    fn absorb(other Base)
        self.n = self.n + other.n

class Child extends Base
    fn twice()
        super.absorb(self)

fn main()
    var c = Child(1)
    c.twice()
"#;
    assert_same_place_refused(program, ("absorb", "self"));
    let inherited = program.replace("super.absorb(self)", "self.absorb(self)");
    assert_same_place_refused(&inherited, ("absorb", "self"));
}

const COUNTER: &str = r#"
use system.io
use system.collections.list

class Counter
    var n int
    var steps List<int>

    fn absorb(other Counter)
        self.n = self.n + other.n

    fn note(n int)
        self.steps.push(n)

    fn sum(other Counter) int
        return self.n + other.n

class Pair
    var left Counter
    var right Counter

    fn log(n int)
        self.left.steps.push(self.left.n)
        self.left.steps.push(n)

enum Gauge
    At(int)

    fn reset(other Gauge)
        self = Gauge.At(100)
        match other
            Gauge.At(n): println(f"lent {n}")
"#;

fn with_counter(body: &str) -> String {
    format!("{COUNTER}\nfn main()\n{body}\n")
}

#[test]
fn a_receiver_lent_to_its_own_method_is_refused() {
    assert_same_place_refused(
        &with_counter("    var c = Counter(n: 1, steps: List<int>())\n    c.absorb(c)"),
        ("absorb", "c"),
    );
}

#[test]
fn a_field_lent_to_its_own_method_is_refused() {
    assert_same_place_refused(
        &with_counter(
            "    var p = Pair(left: Counter(1, List<int>()), right: Counter(2, List<int>()))\n    p.left.absorb(p.left)",
        ),
        ("absorb", "p.left"),
    );
}

#[test]
fn a_loop_binding_lent_to_its_own_method_is_refused() {
    assert_same_place_refused(
        &with_counter(
            "    var cs = List([Counter(1, List<int>())])\n    for c in cs\n        c.absorb(c)",
        ),
        ("absorb", "c"),
    );
}

#[test]
fn an_enum_value_lent_to_the_method_replacing_it_is_refused() {
    assert_same_place_refused(
        &with_counter("    var g = Gauge.At(1)\n    g.reset(g)"),
        ("reset", "g"),
    );
}

#[test]
fn a_receiver_read_before_the_call_is_lent_to_its_own_method() {
    assert_heap_guard_output(
        &with_counter(
            "    var g = Gauge.At(1)\n    let before = g\n    g.reset(before)\n    match g\n        Gauge.At(n): println(f\"now {n}\")",
        ),
        "lent 1\nnow 100",
    );
}

#[test]
fn a_field_of_an_element_lent_another_element_is_refused() {
    assert_holder_refused(
        r#"
use system.collections.list

class Cell
    var heat int
    fn warm(row Row)
        self.heat = self.heat + row.ambient

class Row
    var cell Cell
    var ambient int

fn main()
    var grid = List([Row(Cell(1), 2), Row(Cell(3), 4)])
    let i = 0
    let j = 1
    grid[i].cell.warm(grid[j])
"#,
        ("warm", "grid[i].cell", "grid[j]"),
    );
}

#[test]
fn a_sibling_field_is_lent_the_value_from_before_the_call() {
    assert_heap_guard_output(
        &with_counter(
            r#"    var p = Pair(left: Counter(1, List<int>()), right: Counter(2, List<int>()))
    p.left.absorb(p.right)
    p.left.note(p.left.n)
    p.log(p.right.n)
    println(f"{p.left.n} {p.left.steps[0]} {p.left.steps[1]} {p.left.steps[2]}")"#,
        ),
        "3 3 3 2",
    );
}

#[test]
fn a_part_of_the_receiver_is_lent_to_its_own_method() {
    assert_heap_guard_output(
        &in_world("    w.admit(w.entities[1])\n    w.shake(w.gravity)\n    println(f\"{w.count} {w.entities[0].hp}\")"),
        "20 7",
    );
}

/// Two elements of one collection are siblings: nothing proves them
/// different, and the lent one is read before the call, so a method
/// replacing the element it is called on still reads the old one when both
/// are the same.
#[test]
fn an_element_lent_to_a_method_on_what_may_be_the_same_element_is_read_before_the_call() {
    assert_heap_guard_output(
        &with_counter(
            r#"    var gs = List([Gauge.At(1), Gauge.At(2)])
    for i in 0..2
        for j in 0..2
            var fresh = List([Gauge.At(1), Gauge.At(2)])
            fresh[i].reset(fresh[j])
    gs[0].reset(gs[0])
    match gs[0]
        Gauge.At(n): println(f"now {n}")"#,
        ),
        "lent 1\nlent 2\nlent 1\nlent 2\nlent 1\nnow 100",
    );
}

#[test]
fn two_loop_bindings_over_one_list_are_siblings() {
    assert_heap_guard_output(
        &with_counter(
            r#"    var cs = List([Counter(1, List<int>()), Counter(2, List<int>())])
    for a in cs
        for b in cs
            if b.n > a.n
                a.absorb(b)
    println(f"{cs[0].n} {cs[1].n}")"#,
        ),
        "3 5",
    );
}

#[test]
fn a_method_that_only_reads_is_lent_the_value_holding_its_receiver() {
    assert_heap_guard_output(
        &in_world("    w.entities[0].report(w)\n    w.entities[0].logged(w)\n    println(f\"{w.entities[0].twin(w)}\")"),
        "10 under 3\n10 at 3\n13",
    );
}

#[test]
fn a_method_that_only_reads_is_lent_its_own_receiver() {
    assert_heap_guard_output(
        &with_counter("    let c = Counter(4, List<int>())\n    println(f\"{c.sum(c)}\")"),
        "8",
    );
}

#[test]
fn another_value_of_the_same_shape_is_lent() {
    assert_heap_guard_output(
        &in_world("    let other = world()\n    w.entities[0].strike(other)\n    println(f\"{w.entities[0].hp}\")"),
        "7",
    );
}

const NODE: &str = r#"
use system.io

class Node
    var val int
    fn drop()
        println(f"drop {self.val}")

class Probe
    var held Node
    var other Node
    var count int

    fn replaced(n Node?)
        if let Some(x) = n
            self.held = Node(x.val + 10)
            println(f"still {x.val}")

    fn counted(n Node)
        self.count = self.count + n.val

class Outer
    var probe Probe

    fn replaced_below(n Node?)
        self.probe.replaced(n)

fn probe() Probe
    return Probe(held: Node(5), other: Node(6), count: 0)
"#;

/// Asserts `source` is refused for a call of `method` that writes `written`,
/// whose write may release the resource `lent` the call also lends.
fn assert_resource_refused(source: &str, (method, written, lent): (&str, &str, &str)) {
    assert_refused_exactly(
        source,
        &format!("'{method}' writes '{written}', and the call also lends '{lent}', a resource that write may release: a call may not lend a resource its own write may release, since a resource has no value from before the call to read"),
        &format!("read what '{method}' needs from '{lent}' before the call and pass that"),
    );
}

#[test]
fn a_resource_the_method_overwrites_is_not_lent_to_it() {
    for argument in ["p.held", "Some(p.held)"] {
        assert_resource_refused(
            &format!("{NODE}\nfn main()\n    var p = probe()\n    p.replaced({argument})\n"),
            ("replaced", "p.held", "p.held"),
        );
    }
}

#[test]
fn a_resource_overwritten_through_a_field_of_a_field_is_not_lent() {
    let main =
        |call: &str| format!("{NODE}\nfn main()\n    var o = Outer(probe: probe())\n    {call}\n");
    assert_resource_refused(
        &main("o.probe.replaced(o.probe.held)"),
        ("replaced", "o.probe.held", "o.probe.held"),
    );
    assert_resource_refused(
        &main("o.replaced_below(o.probe.held)"),
        ("replaced_below", "o.probe", "o.probe.held"),
    );
}

/// A resource the method's write leaves standing is no holder of what it
/// writes, so it may be lent: one below a field the method never writes, and
/// one beside the receiver.
#[test]
fn a_resource_the_method_leaves_alone_is_lent_to_it() {
    for (call, expected) in [
        ("p.counted(p.held)", "5 0\ndrop 5\ndrop 6\ndrop 5\ndrop 6"),
        (
            "p.replaced(p.other)",
            "drop 5\nstill 6\n0 0\ndrop 5\ndrop 6\ndrop 16\ndrop 6",
        ),
        (
            "p.replaced(q.held)",
            "drop 5\nstill 5\n0 0\ndrop 5\ndrop 6\ndrop 15\ndrop 6",
        ),
    ] {
        assert_heap_guard_output(
            &format!(
                "{NODE}\nfn main()\n    var p = probe()\n    var q = probe()\n    {call}\n    println(f\"{{p.count}} {{q.count}}\")\n"
            ),
            expected,
        );
    }
}

#[test]
fn a_resource_lent_to_its_own_method_is_refused_without_offering_a_copy() {
    let program = r#"
use system.io

class Token
    var n int
    fn absorb(other Token)
        self.n = self.n + other.n
    fn drop()
        println("drop")

fn main()
    var t = Token(1)
    t.absorb(t)
"#;
    assert_refused_exactly(
        program,
        "'absorb' writes 't', and the call also lends 't', the same place: a call may not lend a value containing a place it writes, since 'absorb' would read 't' through its argument as it was before the call",
        "read what 'absorb' needs from 't' before the call and pass that; 't' is a resource, so no second name keeps its old value",
    );
}

#[test]
fn a_call_in_a_nested_function_is_refused_a_holder() {
    assert_holder_refused(
        &in_world("    fn inner(all World)\n        var mine = all\n        mine.entities[0].strike(mine)\n    inner(w)"),
        ("strike", "mine.entities[0]", "mine"),
    );
}

const DRAIN: &str = r#"
use system.io
use system.collections.list

class Entity
    var hp int

    fn absorb(w out World)
        self.hp = self.hp + w.gravity
        w.gravity = 0

    fn trade(other out Entity)
        self.hp = self.hp + 1
        other.hp = 0

    fn charge(w out World) int
        w.gravity = w.gravity + self.hp
        return self.hp

class World
    var gravity int
    var entities List<Entity>
    var boss Entity
    var spare Entity

fn main()
    var world = World(gravity: 3, entities: List([Entity(10), Entity(20)]), boss: Entity(5), spare: Entity(6))
"#;

/// An `out` argument holding the receiver is written by the call too. The
/// repair copies the receiver: a copy of the argument would be written in its
/// place, and the writes lost.
#[test]
fn an_out_argument_holding_the_receiver_is_refused() {
    for receiver in ["world.entities[0]", "world.boss"] {
        assert_refused_exactly(
            &format!("{DRAIN}    {receiver}.absorb(out world)\n"),
            &format!("'absorb' writes '{receiver}', and the call also lends 'world', a value holding that place: a call may not lend a value containing a place it writes, since 'absorb' would read '{receiver}' through 'world' as it was before the call"),
            &format!("call 'absorb' on a copy and store it back: 'var value = {receiver}', call 'absorb' on 'value', then '{receiver} = value'"),
        );
    }
}

#[test]
fn a_copy_of_the_receiver_stored_back_takes_the_value_holding_it() {
    assert_heap_guard_output(
        &format!("{DRAIN}    var value = world.entities[0]\n    value.absorb(out world)\n    world.entities[0] = value\n    println(f\"{{world.entities[0].hp}} {{world.gravity}}\")\n"),
        "13 0",
    );
}

#[test]
fn a_method_writing_its_receiver_takes_a_sibling_of_it() {
    assert_heap_guard_output(
        &format!("{DRAIN}    world.boss.trade(out world.spare)\n    world.entities[0].trade(out world.entities[1])\n    println(f\"{{world.boss.hp}} {{world.spare.hp}} {{world.entities[0].hp}} {{world.entities[1].hp}}\")\n"),
        "6 0 11 0",
    );
}

#[test]
fn a_method_that_only_reads_takes_the_value_holding_its_receiver() {
    assert_heap_guard_output(
        &format!(
            "{DRAIN}    println(f\"{{world.entities[0].charge(out world)}} {{world.gravity}}\")\n"
        ),
        "10 13",
    );
}

/// A resource has no copy to call the method on, so the repair is a smaller
/// place, which the call accepts.
#[test]
fn a_resource_held_by_the_out_argument_is_refused_without_offering_a_copy() {
    let program = r#"
use system.io

class Conn
    var id int

    fn take(w out Pool)
        self.id = self.id + w.extra
        w.extra = 0

    fn take_part(extra out int)
        self.id = self.id + extra
        extra = 0

    fn drop()
        println(f"drop {self.id}")

class Pool
    var conn Conn
    var extra int

fn main()
    var pool = Pool(conn: Conn(1), extra: 4)
"#;
    assert_refused_exactly(
        &format!("{program}    pool.conn.take(out pool)\n"),
        "'take' writes 'pool.conn', and the call also lends 'pool', a value holding that place: a call may not lend a value containing a place it writes, since 'take' would read 'pool.conn' through 'pool' as it was before the call",
        "declare the 'out' parameter of 'take' for the part of 'pool' it writes, and pass that part; 'pool.conn' is a resource, so it cannot be copied out of 'pool' for the call",
    );
    assert_heap_guard_output(
        &format!("{program}    pool.conn.take_part(out pool.extra)\n    println(f\"{{pool.conn.id}} {{pool.extra}}\")\n"),
        "5 0\ndrop 5",
    );
}
