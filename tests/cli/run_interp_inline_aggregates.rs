// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Structs, tuples and optionals with counted members held as their own
//! bytes, under `miri run --interp`: each program prints what it prints
//! compiled, where such a value is one counted block, passes every check of
//! the verifier and ends with every block released.

use crate::hook_check_pending::hook_checked_output;
use crate::utils::miri_cmd;
use std::io::Write;
use tempfile::NamedTempFile;

/// How a run holds an aggregate with a counted member.
#[derive(Clone, Copy, PartialEq)]
enum Held {
    AsBlocks,
    AsBytes,
}

/// The stdout of `content` run with `flags`, checked to have ended cleanly
/// with the verifier and the leak check on.
#[track_caller]
fn run(content: &str, flags: &[&str], held: Held) -> String {
    let mut file = NamedTempFile::new().expect("a temporary file");
    write!(file, "{content}").expect("the source is written");
    let mut command = miri_cmd();
    command
        .env("MIRI_LEAK_CHECK", "1")
        .env("MIRI_VERIFY_MIR", "1")
        .env_remove("MIRI_INLINE_AGGREGATES")
        .arg("run")
        .args(flags)
        .arg(file.path());
    if held == Held::AsBytes {
        command.env("MIRI_INLINE_AGGREGATES", "1");
    }
    let output = hook_checked_output(&mut command);
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    assert!(!stderr.contains("MIRI_LEAK_CHECK"), "{stderr}");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// Runs `content` compiled, interpreted, and interpreted with each counted
/// aggregate held as its bytes: every run prints `expected`.
#[track_caller]
fn holds_as_bytes(content: &str, expected: &str) {
    let compiled = run(content, &[], Held::AsBlocks);
    assert_eq!(compiled, expected, "compiled");
    let blocks = run(content, &["--interp"], Held::AsBlocks);
    assert_eq!(blocks, expected, "interpreted, held as blocks");
    let bytes = run(content, &["--interp"], Held::AsBytes);
    assert_eq!(bytes, expected, "interpreted, held as bytes");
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
