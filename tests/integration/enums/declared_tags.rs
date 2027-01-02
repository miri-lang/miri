// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A value of an enum stores its variant's declared position, so the number
//! is the one a reader of the declaration counts.
//!
//! Every enum below is declared in an order sorting its names would not give,
//! and each program reads its values in every way a tag is read: matched with
//! the arms in several orders, compared, hashed, rendered, released and, for
//! an enum without payloads, converted to its position.

use super::utils::*;

/// Every order the three arms of a `match` can be written in picks the same
/// arm for each variant.
#[test]
fn a_match_takes_the_same_arm_in_every_order_of_its_arms() {
    let arms = [
        "        Kind.Scout: 'scout'",
        "        Kind.Brute: 'brute'",
        "        Kind.Darter: 'darter'",
    ];
    let orders = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];
    let mut source = String::from("enum Kind\n    Scout\n    Brute\n    Darter\n");
    for (number, order) in orders.iter().enumerate() {
        let written: Vec<&str> = order.iter().map(|&arm| arms[arm]).collect();
        source.push_str(&format!(
            "\nfn name{number}(k Kind) String\n    match k\n{}\n",
            written.join("\n")
        ));
    }
    source.push_str("\nfn main()\n    for k in [Kind.Scout, Kind.Brute, Kind.Darter]\n");
    let calls: Vec<String> = (0..orders.len())
        .map(|number| format!("{{name{number}(k)}}"))
        .collect();
    source.push_str(&format!(
        "        println(f'{{k as int}} {}')\n",
        calls.join(" ")
    ));
    let line = |position: usize, name: &str| format!("{position}{}", format!(" {name}").repeat(6));
    assert_runs_with_output(
        &source,
        &[line(0, "scout"), line(1, "brute"), line(2, "darter")].join("\n"),
    );
}

/// Payloads of several shapes: a value keeps its variant, its payload and its
/// equality, and its counted payload is released once.
#[test]
fn an_enum_with_payloads_is_built_matched_compared_and_rendered() {
    assert_heap_guard_output(
        "
enum Token
    Word(String)
    Number(int)
    End
    Both(String, int)

fn show(t Token) String
    match t
        Token.Both(s, n): f'both {s} {n}'
        Token.End: 'end'
        Token.Number(n): f'number {n}'
        Token.Word(s): f'word {s}'

fn main()
    let tokens = [Token.Word('a' + 'b'), Token.Number(7), Token.End, Token.Both('c' + 'd', 8)]
    for t in tokens
        println(f'{show(t)} {t}')
    let word = Token.Word('ab')
    let cd = Token.Word('cd')
    println(f'{tokens[0] == word} {tokens[1] == Token.Number(8)} {tokens[2] == Token.End} {tokens[3] == cd}')
",
        "word ab Word(ab)\nnumber 7 Number(7)\nend End\nboth cd 8 Both(cd, 8)\ntrue false true false",
    );
}

/// A generic enum held as its bytes at one instantiation and as a block at
/// another.
#[test]
fn a_generic_enum_keeps_its_variants_at_every_instantiation() {
    assert_heap_guard_output(
        "
enum Slot<T>
    Taken(T)
    Empty
    Kept(T, int)

fn show<T>(s Slot<T>) String
    match s
        Slot.Empty: 'empty'
        Slot.Kept(_, n): f'kept {n}'
        Slot.Taken(_): 'taken'

fn main()
    for s in [Slot<int>.Taken(4), Slot<int>.Empty, Slot<int>.Kept(5, 6)]
        println(f'{show(s)} {s}')
    for s in [Slot<String>.Taken('p' + 'q'), Slot<String>.Empty, Slot<String>.Kept('r' + 's', 1)]
        println(f'{show(s)} {s}')
",
        "taken Taken(4)\nempty Empty\nkept 6 Kept(5, 6)\n\
         taken Taken(pq)\nempty Empty\nkept 1 Kept(rs, 1)",
    );
}

/// The hook reads the variant it is run for, and the release after it frees
/// the payload of that variant.
#[test]
fn a_drop_hook_sees_the_variant_its_value_was_built_as() {
    assert_heap_guard_output(
        "
enum Lease
    Open(String)
    Idle
    Closed(int, String)

    fn drop(self)
        match self
            Lease.Closed(n, s): println(f'closed {n} {s}')
            Lease.Idle: println('idle')
            Lease.Open(s): println(f'open {s}')

fn lease(n int) Lease
    if n == 0
        return Lease.Open('a' + 'b')
    if n == 1
        return Lease.Idle
    Lease.Closed(n, 'c' + 'd')

fn main()
    for n in 0..3
        let held = lease(n)
        println(f'run {n}')
",
        "run 0\nopen ab\nrun 1\nidle\nrun 2\nclosed 2 cd",
    );
}

/// Nested in a struct, a tuple, an optional and another enum, each matched
/// through its holder.
#[test]
fn an_enum_keeps_its_variant_inside_every_kind_of_holder() {
    assert_heap_guard_output(
        "
enum Kind
    Scout
    Brute

enum Shape
    Text(String)
    Circle(int)
    Blank

enum Outer
    Wrap(Shape, Kind)
    Bare

struct Unit
    kind Kind
    shape Shape

fn main()
    let unit = Unit(kind: Kind.Brute, shape: Shape.Text('t' + 'u'))
    let pair = (Kind.Scout, Shape.Circle(3))
    let some Shape? = Some(Shape.Blank)
    let outer = Outer.Wrap(Shape.Circle(9), Kind.Brute)
    println(f'{unit.kind} {unit.shape} {pair.0} {pair.1} {some} {outer}')
    println(f'{unit.kind as int} {pair.0 as int}')
    match some
        Some(Shape.Text(_)): println('text')
        Some(Shape.Blank): println('blank')
        _: println('other')
    match outer
        Outer.Wrap(Shape.Blank, _): println('blank')
        Outer.Wrap(Shape.Circle(n), Kind.Brute): println(f'brute circle {n}')
        _: println('other')
    let same = Unit(kind: Kind.Brute, shape: Shape.Text('tu'))
    println(f'{unit == same} {pair == (Kind.Brute, Shape.Circle(3))}')
",
        "Brute Text(tu) Scout Circle(3) Some(Blank) Wrap(Circle(9), Brute)\n1 0\n\
         blank\nbrute circle 9\ntrue false",
    );
}

/// A struct and a tuple that hold a string are held in place; the enums beside
/// it, one held as its bytes and one whose payload is counted, keep their
/// variants when the holder is copied, written through, compared, hashed and
/// released.
#[test]
fn an_enum_beside_a_counted_member_keeps_its_variant_in_place() {
    assert_heap_guard_output(
        "
use system.collections.map

enum Shot
    Wide(int)
    Hit(int, int)
    Held

enum Note
    Written(String)
    Blank
    Coded(int)

struct Turn
    name String
    shot Shot
    note Note

fn main()
    let first = Turn(name: 'a' + 'b', shot: Shot.Hit(3, 4), note: Note.Written('c' + 'd'))
    var second = first
    second.shot = Shot.Wide(5)
    second.note = Note.Blank
    println(f'{first.shot} {first.note} {second.shot} {second.note} {first == second}')
    var turns = [first, second, Turn(name: 'e' + 'f', shot: Shot.Held, note: Note.Coded(6))]
    turns[1].note = Note.Written('g' + 'h')
    turns[0].shot = Shot.Held
    for turn in turns
        match turn.note
            Note.Blank: println(f'{turn.shot} blank')
            Note.Coded(n): println(f'{turn.shot} coded {n}')
            Note.Written(s): println(f'{turn.shot} written {s}')
    let pair = (Note.Coded(7), 'i' + 'j', Shot.Wide(8))
    let other = (Note.Written('k' + 'l'), pair.1, pair.2)
    println(f'{pair.0} {pair.2} {other.0} {other.2} {pair == other}')
    var seen = Map<Turn, int>()
    seen[first] = 1
    seen[second] = 2
    let same = Turn(name: 'ab', shot: Shot.Hit(3, 4), note: Note.Written('cd'))
    println(f'{seen.length()} {seen.get(same) ?? 0} {seen.get(turns[2]) ?? 0}')
    let some Turn? = Some(second)
    match some
        Some(turn): println(f'{turn.name} {turn.shot} {turn.note}')
        None: println('none')
",
        "Hit(3, 4) Written(cd) Wide(5) Blank false\n\
         Held written cd\nWide(5) written gh\nHeld coded 6\n\
         Coded(7) Wide(8) Written(kl) Wide(8) false\n\
         2 1 0\nab Wide(5) Blank",
    );
}

/// A key is found again by an equal value built elsewhere, and a set keeps
/// one of each, for an enum hashed by its bytes and one hashed through its
/// payload.
#[test]
fn an_enum_is_found_again_as_a_map_key_and_a_set_element() {
    assert_heap_guard_output(
        "
use system.collections.map
use system.collections.set

enum Kind
    Scout
    Brute
    Darter

enum Name
    Word(String)
    Id(int)
    Blank

fn main()
    var counts = Map<Kind, int>()
    for k in [Kind.Darter, Kind.Scout, Kind.Darter, Kind.Brute, Kind.Darter]
        counts[k] = (counts.get(k) ?? 0) + 1
    println(f'{counts.length()} {counts.get(Kind.Scout) ?? 0} {counts.get(Kind.Brute) ?? 0} {counts.get(Kind.Darter) ?? 0}')
    var names = Set<Name>()
    for n in [Name.Word('a' + 'b'), Name.Id(1), Name.Blank, Name.Word('ab'), Name.Id(2), Name.Blank]
        names.add(n)
    let word = Name.Word('a' + 'b')
    println(f'{names.length()} {names.contains(word)} {names.contains(Name.Id(3))} {names.contains(Name.Blank)}')
    println(f'{Kind.Brute.hash() == Kind.Brute.hash()} {Name.Id(4).hash() == Name.Id(4).hash()}')
",
        "3 1 1 3\n4 true false true\ntrue true",
    );
}

/// A field held beside the enum is not disturbed by assigning another
/// variant, and a payload written in place lands in its own variant.
#[test]
fn a_variant_written_in_place_keeps_its_number() {
    assert_heap_guard_output(
        "
enum Shape
    Text(String)
    Circle(int)

fn main()
    var shapes = [Shape.Text('a' + 'b'), Shape.Circle(1)]
    shapes[0] = Shape.Circle(2)
    shapes[1] = Shape.Text('c' + 'd')
    var one = shapes[0]
    match one
        Shape.Circle(var n): n += 10
        Shape.Text(_): println('text')
    println(f'{shapes[0]} {shapes[1]} {one}')
",
        "Circle(2) Text(cd) Circle(12)",
    );
}

/// Zeroed storage holds the variant declared first, in an element, in a
/// field of one and in a tuple.
#[test]
fn a_zeroed_enum_is_the_variant_declared_first() {
    assert_runs_with_output(
        "
use system.collections.array

enum Phase
    Waiting
    Flying
    Landed

struct Run
    clock f32
    phase Phase

fn main()
    let phases = Array<Phase, 3>()
    var runs = Array<Run, 4>()
    runs[1].phase = Phase.Landed
    let pairs = Array<(Phase, int), 2>()
    println(f'{phases[0]} {phases[2]} {runs[0].phase} {runs[1].phase} {runs[3].phase} {pairs[1].0}')
    println(f'{runs[2].phase == Phase.Waiting} {phases[1] as int}')
",
        "Waiting Waiting Waiting Landed Waiting Waiting\ntrue 0",
    );
}

/// An enum whose variants carry payloads, or that declares a `drop` hook, has
/// no zeroed value a program wrote.
#[test]
fn a_zeroed_enum_with_a_payload_or_a_hook_is_refused() {
    for declaration in [
        "enum Shape\n    Blank\n    Circle(int)\n",
        "enum Shape\n    Blank\n    Full\n\n    fn drop(self)\n        println('gone')\n",
    ] {
        for (element, holder) in [("Shape", ""), ("Held", "\nstruct Held\n    shape Shape\n")] {
            assert_compiler_error(
                &format!(
                    "use system.collections.array\n\n{declaration}{holder}\nfn main()\n    let a = Array<{element}, 4>()\n"
                ),
                "allocates its elements zeroed",
            );
        }
    }
}
