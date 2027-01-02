// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Structs, tuples and optionals with counted members held as their own
//! bytes: each program prints the same compiled and under `miri run --interp`,
//! passes every check of the verifier, keeps the heap guard quiet and ends
//! with every block released.

use crate::hook_check_pending::hook_checked_output;
use crate::utils::miri_cmd;
use std::io::Write;
use tempfile::NamedTempFile;

/// The stdout of `content` run with `flags`, checked to have ended cleanly
/// with the verifier, the heap guard and the leak check on.
#[track_caller]
fn run(content: &str, flags: &[&str]) -> String {
    let mut file = NamedTempFile::new().expect("a temporary file");
    write!(file, "{content}").expect("the source is written");
    let mut command = miri_cmd();
    command
        .env("MIRI_LEAK_CHECK", "1")
        .env("MIRI_HEAP_GUARD", "1")
        .env("MIRI_VERIFY_MIR", "1")
        .arg("run")
        .args(flags)
        .arg(file.path());
    let output = hook_checked_output(&mut command);
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    assert!(!stderr.contains("MIRI_LEAK_CHECK"), "{stderr}");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// Runs `content` compiled and interpreted: both print `expected`.
#[track_caller]
fn holds_as_bytes(content: &str, expected: &str) {
    assert_eq!(run(content, &[]), expected, "compiled");
    assert_eq!(run(content, &["--interp"]), expected, "interpreted");
}

/// A copy is a value of its own: a write to a field of one, counted or not,
/// leaves the other's as it was.
#[test]
fn a_copied_struct_keeps_its_fields_when_the_other_is_written() {
    holds_as_bytes(
        r#"use system.io

struct Record
    name String
    count int

fn main()
    var a = Record(name: f"x{1}", count: 1)
    let b = a
    a.count += 1
    a.name = f"y{2}"
    println(f"{a.name} {a.count} {b.name} {b.count}")
"#,
        "y2 2 x1 1\n",
    );
}

/// A list holds the structs' own bytes: pushed, read by index, written a
/// field at a time and whole, walked, copied and released.
#[test]
fn a_list_of_structs_reads_writes_and_releases_its_elements_in_place() {
    holds_as_bytes(
        r#"use system.io
use system.collections.list

struct Record
    name String
    count int

fn main()
    var rs = List<Record>()
    for i in 0..3
        rs.push(Record(name: f"n{i}", count: i))
    let before = rs
    rs[0].name = f"first{0}"
    rs[1].count = 10
    rs[2] = Record(name: f"last{2}", count: 20)
    for r in rs
        println(f"{r.name} {r.count}")
    for r in before
        println(f"{r.name} {r.count}")
"#,
        "first0 0\nn1 10\nlast2 20\nn0 0\nn1 1\nn2 2\n",
    );
}

/// A tuple with a string in it, returned from a function and taken apart.
#[test]
fn a_returned_tuple_hands_its_members_over() {
    holds_as_bytes(
        r#"use system.io

fn split(n int) (String, int)
    (f"n{n}", n + 1)

fn main()
    let pair = split(4)
    let (name, next) = split(5)
    println(f"{pair.0} {pair.1} {name} {next}")
"#,
        "n4 5 n5 6\n",
    );
}

/// An optional struct: absent, present, matched, replaced, and cleared.
#[test]
fn an_optional_struct_releases_what_it_held_when_it_is_replaced() {
    holds_as_bytes(
        r#"use system.io

struct Record
    name String
    count int

fn show(r Record?)
    if let Some(x) = r
        println(f"{x.name} {x.count}")
    else
        println("none")

fn main()
    var r Record? = None
    show(r)
    r = Some(Record(name: f"a{1}", count: 1))
    show(r)
    r = Some(Record(name: f"b{2}", count: 2))
    show(r)
    r = None
    show(r)
"#,
        "none\na1 1\nb2 2\nnone\n",
    );
}

/// An instance holds a struct's bytes in its own block, and a write to the
/// field releases the members it held.
#[test]
fn a_class_field_holds_the_structs_bytes() {
    holds_as_bytes(
        r#"use system.io

struct Record
    name String
    count int

class Holder
    public var record Record
    public var id int
    fn init(name String)
        self.record = Record(name: name, count: 1)
        self.id = 7

fn main()
    var h = Holder(f"a{1}")
    let taken = h.record
    h.record.name = f"b{2}"
    println(f"{h.record.name} {taken.name} {h.id}")
    h.record = Record(name: f"c{3}", count: 3)
    println(f"{h.record.name} {h.record.count}")
"#,
        "b2 a1 7\nc3 3\n",
    );
}

/// A closure's environment holds a captured struct's bytes and releases
/// them with the closure.
#[test]
fn a_closure_holds_a_captured_structs_bytes() {
    holds_as_bytes(
        r#"use system.io

struct Record
    name String
    count int

fn make(n int) fn() String
    let held = Record(name: f"name{n}", count: n)
    return fn() String: f"{held.name} {held.count}"

fn main()
    let f = make(3)
    println(f())
    println(f())
"#,
        "name3 3\nname3 3\n",
    );
}

/// A resource inside an optional struct closes once, when the last value
/// holding it ends: where the optional is replaced, or at the end of the
/// scope.
#[test]
fn a_resource_inside_an_optional_struct_closes_once() {
    holds_as_bytes(
        r#"use system.io

class Handle
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"closed {self.id}")

struct Owner
    handle Handle
    label String

fn main()
    var o Owner? = Some(Owner(handle: Handle(1), label: f"a{1}"))
    if let Some(x) = o
        println(f"{x.label} {x.handle.id}")
    println("replacing")
    o = Some(Owner(handle: Handle(2), label: f"b{2}"))
    println("ending")
"#,
        "a1 1\nreplacing\nclosed 1\nending\nclosed 2\n",
    );
}

/// A resource inside an optional struct that is moved to another binding
/// closes once: with the binding it moved to, and never where it left. What the
/// first binding is given next closes when that one is overwritten.
#[test]
fn a_resource_inside_a_moved_optional_struct_closes_once() {
    holds_as_bytes(
        r#"use system.io

class Handle
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"closed {self.id}")

struct Owner
    handle Handle
    label String

fn main()
    var a Owner? = Some(Owner(handle: Handle(1), label: f"a{1}"))
    let b = a
    println("moved")
    a = Some(Owner(handle: Handle(2), label: f"b{2}"))
    println("refilled")
    a = None
    println("cleared")
    if let Some(x) = b
        println(f"{x.label} {x.handle.id}")
    println("ending")
"#,
        "moved\nrefilled\nclosed 2\ncleared\na1 1\nending\nclosed 1\n",
    );
}

/// The payload of an optional struct, bound by a match and moved on, takes
/// the resource it holds with it: the resource closes once, where the last
/// binding ends.
#[test]
fn a_resource_in_a_payload_bound_out_of_an_optional_struct_closes_once() {
    holds_as_bytes(
        r#"use system.io

class Handle
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"closed {self.id}")

struct Owner
    handle Handle
    label String

fn open(id int) Owner?
    if id > 0: Some(Owner(handle: Handle(id), label: f"a{id}")) else: None

fn main()
    for id in 0..3
        match open(id)
            Some(owner)
                let kept = owner
                println(f"{kept.label} {kept.handle.id}")
            None: println("absent")
        println(f"after {id}")
"#,
        "absent\nafter 0\na1 1\nclosed 1\nafter 1\na2 2\nclosed 2\nafter 2\n",
    );
}

/// A struct holding an optional resource moves it with the struct, and an
/// overwrite of the optional closes the resource it held, once.
#[test]
fn an_optional_resource_inside_a_struct_closes_once_when_moved_or_overwritten() {
    holds_as_bytes(
        r#"use system.io

class Handle
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"closed {self.id}")

struct Slot
    handle Handle?
    label String

fn main()
    var s = Slot(handle: Some(Handle(1)), label: f"a{1}")
    let t = s
    println("moved")
    s = Slot(handle: None, label: f"b{2}")
    s.handle = Some(Handle(2))
    println("filled")
    s.handle = Some(Handle(3))
    println("overwritten")
    if let Some(h) = t.handle
        println(f"{t.label} {h.id}")
    println("ending")
"#,
        "moved\nfilled\nclosed 2\noverwritten\na1 1\nending\nclosed 1\nclosed 3\n",
    );
}

/// A payload matched out of an optional struct and stored takes over what
/// the optional held.
#[test]
fn a_payload_matched_out_of_an_optional_struct_is_stored_whole() {
    holds_as_bytes(
        r#"use system.io
use system.collections.list

struct Record
    name String
    count int

fn find(n int) Record?
    if n > 0: Some(Record(name: f"n{n}", count: n)) else: None

fn main()
    var kept = List<Record>()
    for i in 0..3
        match find(i)
            Some(r): kept.push(r)
            None: println("absent")
    for r in kept
        println(f"{r.name} {r.count}")
"#,
        "absent\nn1 1\nn2 2\n",
    );
}

/// A struct read out of an instance and handed to a call that replaces it
/// there: the callee keeps reading the value it was given, whose string the
/// instance let go of.
#[test]
fn an_argument_keeps_its_members_when_the_callee_writes_its_source() {
    holds_as_bytes(
        r#"use system.io

struct Record
    name String
    count int

class Holder
    public var record Record
    fn init(record Record)
        self.record = record
    fn replace(r Record) String
        self.record = Record(name: f"new{r.count}", count: 9)
        f"{r.name} {self.record.name}"

fn main()
    var h = Holder(Record(name: f"old{1}", count: 1))
    println(h.replace(h.record))
    println(h.record.name)
"#,
        "old1 new1\nnew1\n",
    );
}

/// Two structs compare by their members, and each prints them.
#[test]
fn structs_held_as_bytes_compare_and_print_by_their_members() {
    holds_as_bytes(
        r#"use system.io

struct Record
    name String
    count int

fn main()
    let a = Record(name: f"a{1}", count: 1)
    let b = Record(name: f"a{1}", count: 1)
    let c = Record(name: f"c{1}", count: 1)
    println(f"{a == b} {a == c}")
"#,
        "true false\n",
    );
}

/// A generic struct is held as its bytes at a counted argument, and nests.
#[test]
fn a_generic_struct_with_a_counted_argument_is_held_as_its_bytes() {
    holds_as_bytes(
        r#"use system.io
use system.collections.list

struct Pair<A, B>
    first A
    second B

fn main()
    var ps = List<Pair<Pair<String, int>, String?>>()
    ps.push(Pair(first: Pair(first: f"a{1}", second: 1), second: Some(f"b{1}")))
    ps.push(Pair(first: Pair(first: f"a{2}", second: 2), second: None))
    for p in ps
        println(f"{p.first.first} {p.first.second} {p.second ?? 'none'}")
"#,
        "a1 1 b1\na2 2 none\n",
    );
}

/// A tuple matched by what its elements hold has no switch value of its own:
/// each arm tests the elements it names.
#[test]
fn a_tuple_is_matched_by_its_elements() {
    holds_as_bytes(
        r#"use system.io

fn score(t (String, int)) int
    match t
        ("a", n) | ("b", n): n
        (_, n): 0 - n

fn main()
    for name in ["a", "b", "c"]
        let label = name + ""
        let scored = score((label, 7))
        println(f"{scored}")
"#,
        "7\n7\n-7\n",
    );
}

/// Two optional structs compare by presence, then by their members: the same
/// one, an equal one built apart, a different one, and an absent one.
#[test]
fn optional_structs_compare_by_presence_and_by_their_members() {
    holds_as_bytes(
        r#"use system.io

struct Record
    name String
    count int

fn main()
    let a = Some(Record(name: f"a{1}", count: 1))
    let same = a
    let equal = Some(Record(name: f"a{1}", count: 1))
    let other = Some(Record(name: f"b{1}", count: 1))
    let absent Record? = None
    println(f"{a == same} {a == equal} {a == other} {a == absent} {absent == absent}")
    println(f"{a != same} {a != equal} {a != other} {a != absent}")
"#,
        "true true false false true\nfalse false true true\n",
    );
}

/// Comparing two enum values reads each payload out of its enum, and the
/// copy read holds the payload's members for as long as it is compared.
#[test]
fn an_enum_compares_the_struct_it_carries() {
    holds_as_bytes(
        r#"use system.io

struct Record
    name String
    count int

enum Shape
    Dot(Record)
    Empty

fn main()
    let a = Shape.Dot(Record(name: f"a{1}", count: 1))
    let b = Shape.Dot(Record(name: f"a{1}", count: 1))
    let c = Shape.Dot(Record(name: f"c{1}", count: 1))
    var hits = 0
    for i in 0..3
        if a == b
            hits += 1
        if a != c
            hits += 10
        if a == Shape.Empty
            hits += 100
    println(f"{hits}")
    if let Shape.Dot(r) = a
        println(r.name)
"#,
        "33\na1\n",
    );
}

/// An absent optional struct is written out as its bytes wherever one is
/// handed over: a field's first value, an argument, and what `take` leaves
/// behind, which the instance then holds.
#[test]
fn an_absent_optional_struct_is_handed_over_and_left_behind() {
    holds_as_bytes(
        r#"use system.io

struct Record
    name String
    count int

class Holder
    public var record Record?
    fn init(record Record?)
        self.record = record

fn show(r Record?)
    match r
        Some(x): println(f"{x.name} {x.count}")
        None: println("none")

fn main()
    var h = Holder(Some(Record(name: f"a{1}", count: 1)))
    let taken = h.record.take()
    show(taken)
    show(h.record)
    show(None)
    let empty = Holder(None)
    show(empty.record)
"#,
        "a1 1\nnone\nnone\nnone\n",
    );
}

/// A write into a field of a map's entry goes through a copy of the entry
/// that owns what it holds, and every other holder of the map keeps its own.
#[test]
fn a_write_into_a_field_of_a_map_entry_reaches_the_map_alone() {
    holds_as_bytes(
        r#"use system.io

struct Record
    name String
    count int

fn main()
    var m = {"a": Record(name: f"x{1}", count: 1)}
    let before = m
    m["a"].name += "y"
    m["a"].name = m["a"].name + "z"
    m["a"].count += 4
    let key = "a"
    m[key].name += f"{9}"
    let now = m["a"]
    let was = before["a"]
    println(f"{now.name} {now.count} {was.name} {was.count}")
"#,
        "x1yz9 5 x1 1\n",
    );
}

/// Payloads of several types in one enum, each bound by its arm and kept past
/// it: a copy of a payload holds what the variant the value has carries, a
/// string or a struct with one in it.
#[test]
fn a_payload_kept_out_of_an_enum_of_several_payload_types_holds_its_own_members() {
    holds_as_bytes(
        r#"use system.io
use system.collections.list

struct Record
    count int
    name String

enum Item
    Nothing
    Whole(Record)
    Text(String)

fn main()
    var records = List<Record>()
    var texts = List<String>()
    for i in 0..3
        let item = if i == 0: Item.Nothing else if i == 1: Item.Whole(Record(count: i, name: f"n{i}")) else: Item.Text(f"t{i}")
        match item
            Item.Nothing: println("nothing")
            Item.Whole(r): records.push(r)
            Item.Text(t): texts.push(t)
    println(f"{records[0].count} {records[0].name} {texts[0]}")
"#,
        "nothing\n1 n1 t2\n",
    );
}

/// A write through a map's entry to a string, a list, a map or a tuple among
/// its bytes, one entry inside another included, lands in the entry, and
/// every other holder of what the entry held keeps its own.
#[test]
fn a_write_through_a_map_entry_changes_the_entry_and_nothing_else_that_holds_it() {
    holds_as_bytes(
        r#"use system.io
use system.collections.list
use system.collections.map

struct Stat
    name String
    hits [int]
    by {String: int}
    at (String, int)

struct Deep
    label String
    stats {int: Stat}

fn stat(n int) Stat
    Stat(name: f"s{n}", hits: List([n]), by: {f"k{n}": n}, at: (f"t{n}", n))

fn ints(xs [int]) String
    var out = ''
    for x in xs
        out += f"{x},"
    out

fn main()
    var m = {1: stat(1), 2: stat(2)}
    let old = m
    m[1].hits.push(7)
    m[1].hits[0] = 9
    m[1].name = f"new{1}"
    m[1].name += f"er{1}"
    m[1].by['x'] = 3
    m[1].at = (f"at{5}", 5)
    println(f"{m[1].name} {ints(m[1].hits)} {m[1].by.length()} {m[1].at.0} {m[1].at.1}")
    println(f"{old[1].name} {ints(old[1].hits)} {old[1].by.length()} {old[1].at.0} {old[1].at.1}")
    var d = {'p': Deep(label: f"d{1}", stats: {1: stat(1)}), 'q': Deep(label: f"d{2}", stats: {1: stat(4)})}
    let kept = d['p']
    d['p'].stats[1].hits.push(8)
    d['p'].stats[1].name = f"deep{1}"
    d['p'].label = f"l{1}"
    println(f"{d['p'].label} {d['p'].stats[1].name} {ints(d['p'].stats[1].hits)}")
    println(f"{kept.label} {kept.stats[1].name} {ints(kept.stats[1].hits)} {d['q'].stats[1].name}")
    for k, v in m
        v.name += f"-{k}"
        v.hits.push(k)
    println(f"{m[1].name} {m[2].name} {ints(m[2].hits)} {old[2].name}")
    var i = 0
    while i < 1000
        m[2].hits.push(i)
        i += 1
    println(f"{m[2].hits.length()}")
"#,
        "new1er1 9,7, 2 at5 5\ns1 1, 1 t1 1\nl1 deep1 1,8,\nd1 s1 1, s4\nnew1er1-1 s2-2 2,2, s2\n1002\n",
    );
}

/// A method assigning its own receiver, called on a map's entry or on a field
/// of one, leaves what it assigned in the entry: an enum held as its bytes
/// and one held as a block alike.
#[test]
fn a_method_replacing_its_receiver_in_a_map_entry_replaces_the_entry() {
    holds_as_bytes(
        r#"use system.io

enum Mode
    On
    Off
    Named(String)

    fn flip(self)
        self = Mode.Off

enum Flag
    Up
    Down

    fn flip(self)
        self = Flag.Down

struct Held
    name String
    flag Flag
    mode Mode

fn main()
    var m = {'a': Mode.Named(f"x{1}"), 'b': Mode.Named(f"y{2}")}
    let before = m['a']
    m['a'].flip()
    println(f"{m['a']} {m['b']} {before}")
    var n = {'a': Flag.Up, 'b': Flag.Up}
    n['a'].flip()
    println(f"{n['a']} {n['b']}")
    var h = {1: Held(name: f"h{1}", flag: Flag.Up, mode: Mode.Named(f"z{3}"))}
    h[1].flag.flip()
    h[1].mode.flip()
    println(f"{h[1].name} {h[1].flag} {h[1].mode}")
"#,
        "Off Named(y2) Named(x1)\nDown Up\nh1 Down Off\n",
    );
}

/// A set matches optional structs by their members, not by the addresses
/// among their bytes, and a struct reaching itself through a list is
/// released whole however deeply it nests.
#[test]
fn optional_structs_are_matched_by_their_members_and_a_deep_struct_is_released() {
    holds_as_bytes(
        r#"use system.io
use system.collections.list
use system.collections.set

struct Name
    first String
    n int

struct Tree
    name String
    kids [Tree]

fn grow(depth int) Tree
    if depth == 0
        return Tree(name: f"leaf{depth}", kids: List<Tree>())
    Tree(name: f"n{depth}", kids: List([grow(depth - 1)]))

fn named(n int) Name?
    Name(first: f"f{n}", n: n)

fn main()
    var s = Set<Name?>()
    s.add(named(1))
    s.add(named(2))
    println(f"{s.contains(named(1))} {s.contains(named(3))} {s.length()}")
    s.add(named(2))
    s.add(None)
    println(f"{s.length()} {s.contains(None)}")
    var m = {Name(first: f"a{1}", n: 1): f"v{1}"}
    m[Name(first: f"a{1}", n: 1)] = f"w{1}"
    println(f"{m.length()} {m.length()}")
    let t = grow(3000)
    println(f"{t.name} {t.kids.length()} {t.kids[0].name}")
    let u = t
    println(f"{u.kids[0].kids[0].name}")
"#,
        "true false 2\n3 true\n1 1\nn3000 1 n2999\nn2998\n",
    );
}

/// A struct carried by an enum, alone, beside a string, in a tuple, in an
/// optional or in a list, is read, copied out, compared and released by the
/// variant that holds it.
#[test]
fn an_enum_holds_the_bytes_of_the_structs_it_carries() {
    holds_as_bytes(
        r#"use system.io
use system.collections.list

struct Record
    name String
    count int

enum Item
    Empty
    One(Record)
    Two(String, Record)
    Num(int)
    Many([Record])
    Maybe(Record?)
    Pair((String, Record))

fn show(i Item) String
    match i
        Item.Empty: "empty"
        Item.One(r): f"one {r.name} {r.count}"
        Item.Two(s, r): f"two {s} {r.name} {r.count}"
        Item.Num(n): f"num {n}"
        Item.Many(rs): f"many {rs.length()} {rs[0].name}"
        Item.Maybe(r): match r
            Some(x): f"some {x.name}"
            None: "none"
        Item.Pair((s, r)): f"pair {s} {r.name}"

fn rec(n int) Record
    Record(name: f"rec{n}", count: n)

fn kept(i Item) Record
    match i
        Item.One(r): r
        Item.Two(s, r): r
        _: rec(0)

fn main()
    var xs = List<Item>()
    xs.push(Item.Empty)
    xs.push(Item.One(rec(1)))
    xs.push(Item.Two(f"s{1}", rec(2)))
    xs.push(Item.Num(4))
    xs.push(Item.Many(List([rec(3), rec(4)])))
    xs.push(Item.Maybe(rec(5)))
    xs.push(Item.Maybe(None))
    xs.push(Item.Pair((f"p{1}", rec(6))))
    for x in xs
        println(show(x))
    let k = kept(xs[2])
    let c = xs[1]
    xs[1] = Item.Num(1)
    xs[2] = xs[4]
    println(f"{k.name} {show(c)} {show(xs[2])} {c == xs[1]} {c == Item.One(rec(1))}")
    var boxed = {1: xs[5], 2: c}
    boxed[1] = c
    println(show(boxed[1]))
"#,
        "empty\none rec1 1\ntwo s1 rec2 2\nnum 4\nmany 2 rec3\nsome rec5\nnone\npair p1 rec6\nrec2 one rec1 1 many 2 rec3 false true\none rec1 1\n",
    );
}

/// A struct of several counted members kept out of an enum whose place is
/// written, or handed over whole, in the arm that matched it takes a reference
/// to every member, in a generic body as in any other.
#[test]
fn a_struct_kept_past_the_enum_that_carried_it_holds_every_member() {
    holds_as_bytes(
        r#"use system.io

struct Name
    first String
    last String

enum Slot
    Empty
    Full(Name)
    Num(int)
    Two(int, Name)

enum Cell<T>
    Blank
    Filled(T)

fn both(of Slot) String
    var s = of
    match s
        Slot.Full(h)
            s = Slot.Empty
            h.first + h.last
        Slot.Two(n, h)
            s = Slot.Num(n)
            h.last + h.first
        _: "x"

fn emptied<T>(of Cell<T>, other T) T
    var s = of
    match s
        Cell.Filled(h)
            s = Cell.Blank
            h
        _: other

fn opened(of Result<Name, String>) Name
    var s = of
    match s
        Result.Ok(h)
            s = Result.Err("gone")
            h
        Result.Err(e): Name(first: e, last: e)

fn named(n int) Name
    Name(first: f"a{n}", last: f"b{n}")

fn main()
    println(both(Slot.Full(named(1))))
    println(both(Slot.Two(2, named(2))))
    let kept = emptied(Cell.Filled(named(3)), named(4))
    println(kept.first + kept.last)
    let held = opened(Result.Ok(named(5)))
    println(held.first + held.last)
"#,
        "a1b1\nb2a2\na3b3\na5b5\n",
    );
}

/// A struct holding a resource is handed over whole: to a function keeping
/// it, to another binding, into a list and out of an enum, the resource closes
/// once, where its last holder ends.
#[test]
fn a_struct_holding_a_resource_is_handed_over_whole() {
    holds_as_bytes(
        r#"use system.io
use system.collections.list

class Token
    var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"closed {self.id}")

struct Held
    name String
    token Token

enum Slot
    Both(Held, int)
    Empty
    Full(Held)

fn keep(h Held) Held
    h

fn opened(of Slot) int
    match of
        Slot.Full(h)
            let k = keep(h)
            k.token.id
        Slot.Both(h, n)
            let k = keep(h)
            k.token.id + n
        Slot.Empty: 0

fn unwrapped(h Held?) int
    match h
        Some(x)
            let k = keep(x)
            k.token.id
        None: -1

fn main()
    let a = Held(name: f"n{1}", token: Token(1))
    if true
        let b = keep(a)
        println(b.name)
    let c = (Token(2), 3)
    let d = c
    println(f"{d.1}")
    var held = List([Held(name: "l", token: Token(4))])
    held.push(Held(name: "m", token: Token(5)))
    println(f"{unwrapped(Held(name: 'o', token: Token(6)))}")
    println(f"{opened(Slot.Full(Held(name: 'p', token: Token(7))))}")
    println(f"{opened(Slot.Both(Held(name: 'q', token: Token(8)), 1))}")
    println("end")
"#,
        "n1\nclosed 1\n3\nclosed 6\n6\nclosed 7\n7\nclosed 8\n9\nend\nclosed 4\nclosed 5\nclosed 2\n",
    );
}

/// A program declaring a resource, a struct holding one and a class keeping
/// three, `main` running `body` after them.
fn seats(body: &str) -> String {
    let body: String = (body.lines().filter(|line| !line.trim().is_empty()))
        .map(|line| format!("    {line}\n"))
        .collect();
    format!(
        r#"use system.io
use system.collections.list
use system.collections.map

class Conn
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"closed {{self.id}}")

struct Seat
    conn Conn
    row int

struct Wing
    seat Seat
    floor int

class Hall
    public var items List<Seat>
    public var front Seat
    fn init()
        self.items = List([Seat(Conn(1), 1), Seat(Conn(2), 2), Seat(Conn(3), 3)])
        self.front = Seat(Conn(4), 4)
    fn count(f fn(Seat) bool) int
        var n = 0
        for s in self.items
            if f(s): n += 1
        var held = Seat(Conn(5), 5)
        for s in self.items
            held = s
            if f(held): n += 10
        n

fn reads(s Seat) bool: s.conn.id > 1

fn made(id int) Seat
    let s = Seat(Conn(id), id)
    return s

fn back(s Seat) Seat: s

fn main()
{body}    println("end")
"#
    )
}

/// A struct holding a resource is read where it is, from a local, a field,
/// an element and a map's entry, by a function named at the call and by one
/// passed for a parameter: the resource keeps its one holder.
#[test]
fn a_struct_holding_a_resource_is_lent_from_any_place_with_one_holder() {
    holds_as_bytes(
        &seats(
            r#"
let hall = Hall()
let m = Map<int, Seat>()
m.set(1, Seat(Conn(6), 6))
let field = hall.front
var element = hall.items[0]
let entry = m[1]
println(f"{reads(field)} {reads(element)} {reads(entry)}")
println(f"{reads(hall.front)} {reads(hall.items[0])} {reads(m[1])}")
for i in 0..3
    element = hall.items[i]
    println(f"{element.conn.id} {element.row} {reads(element)}")
println(f"{hall.count(fn(s Seat) bool: s.conn.id > 2)}")
println(f"{hall.count(reads)}")
"#,
        ),
        "true false true\ntrue false true\n\
         1 1 false\n2 2 true\n3 3 true\nclosed 5\n11\nclosed 5\n22\nend\n\
         closed 6\nclosed 1\nclosed 2\nclosed 3\nclosed 4\n",
    );
}

/// The forms that take the value over move it: each value is closed once,
/// by the last binding, closure or aggregate that took it.
#[test]
fn a_struct_holding_a_resource_moves_where_it_is_kept() {
    holds_as_bytes(
        &seats(
            r#"
let first = made(1)
let second = back(first)
let wing = Wing(second, 2)
println(f"{wing.seat.conn.id} {reads(wing.seat)}")
let pair = (made(2), 7)
println(f"{pair.0.conn.id} {reads(pair.0)}")
let list = List([made(3)])
println(f"{list[0].conn.id} {reads(list[0])}")
let caught = made(4)
let id = fn() int: caught.conn.id
println(f"{id()} {id()}")
var rebound = made(5)
for i in 6..8
    rebound = made(i)
    println(f"{rebound.conn.id}")
"#,
        ),
        "1 false\n2 true\n3 true\n4 4\nclosed 5\n6\nclosed 6\n7\nend\n\
         closed 7\nclosed 4\nclosed 3\nclosed 2\nclosed 1\n",
    );
}
