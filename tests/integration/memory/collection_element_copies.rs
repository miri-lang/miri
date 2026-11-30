// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A collection copies an element only through the element's own `clone`.
//!
//! `clone`, `filter`, `resize` and their kin copy each element they keep
//! with its `clone()` when its type implements `Cloneable`, so every copy is
//! its own value with its own hook: every clone and every drop runs, in the
//! order asserted, under the heap guard. At a resource with no `clone` the
//! collection can call the call is refused with MER_OWN_010 where the program
//! makes it, the note naming the library line making the copy, and the
//! repair that hands each element over runs. A plain value that does not
//! implement `Cloneable` is shared as before; a plain value that does is
//! cloned per copy. A collection of a resource that is never copied
//! compiles.

use super::super::utils::*;

const CODE: &str = "MER_OWN_010";

/// A resource that implements `Cloneable`, its clone numbered ten above.
const CLONEABLE: &str = r#"use system.collections.list
use system.collections.map
use system.collections.set
use system.memory

class Res implements Cloneable
    public var id int
    fn init(id int)
        self.id = id
    fn clone() Res
        println(f"clone {self.id}")
        return Res(self.id + 10)
    fn drop(self)
        println(f"drop {self.id}")
    public fn equals(other Res) bool
        return self.id == other.id
    public fn hash() int
        return self.id
"#;

/// A resource that does not implement `Cloneable`.
const PLAIN_RESOURCE: &str = r#"use system.collections.list
use system.collections.map
use system.collections.set

class Res
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"drop {self.id}")
    public fn equals(other Res) bool
        return self.id == other.id
    public fn hash() int
        return self.id
"#;

fn cloneable(main: &str) -> String {
    format!("{CLONEABLE}{main}")
}

fn plain_resource(main: &str) -> String {
    format!("{PLAIN_RESOURCE}{main}")
}

/// Asserts `source` is refused with MER_OWN_010 at the line containing
/// `call`, the note naming the library file `copier`.
fn assert_copy_refused(source: &str, call: &str, copier: &str) {
    let diagnostic = assert_refused_at(source, CODE, call);
    let names_the_copier = (diagnostic.related.iter())
        .any(|note| note.message.contains("the copy is made at") && note.message.contains(copier));
    assert!(
        diagnostic.message.contains("copies elements of `Res`") && names_the_copier,
        "the refusal names the element and the library line: {diagnostic:#?}"
    );
    let help = diagnostic.help.as_deref().unwrap_or_default();
    assert!(
        help.contains("implement `Cloneable` on `Res`"),
        "the refusal carries the repair: {diagnostic:#?}"
    );
}

#[test]
fn cloning_a_list_of_a_cloneable_resource_clones_each_element() {
    assert_heap_guard_output(
        &cloneable(
            r#"
fn main()
    let l = List([Res(1), Res(2)])
    let c = l.clone()
    println(f"{c[0].id} {c[1].id}")
"#,
        ),
        "clone 1\nclone 2\n11 12\ndrop 11\ndrop 12\ndrop 1\ndrop 2",
    );
}

#[test]
fn cloning_an_empty_list_of_a_cloneable_resource_runs_no_hook() {
    assert_heap_guard_output(
        &cloneable(
            r#"
fn main()
    let l = List<Res>()
    let c = l.clone()
    println(f"{c.length()}")
"#,
        ),
        "0",
    );
}

#[test]
fn filtering_a_list_of_a_cloneable_resource_clones_each_element_kept() {
    assert_heap_guard_output(
        &cloneable(
            r#"
fn main()
    let l = List([Res(1), Res(2), Res(3)])
    let f = l.filter(fn(r Res) bool: r.id > 1)
    println(f"{f.length()}")
"#,
        ),
        "clone 2\nclone 3\n2\ndrop 12\ndrop 13\ndrop 1\ndrop 2\ndrop 3",
    );
}

#[test]
fn mapping_a_list_of_a_cloneable_resource_copies_nothing() {
    assert_heap_guard_output(
        &cloneable(
            r#"
fn main()
    let l = List([Res(1), Res(2)])
    let m = l.map(fn(r Res) Res: Res(r.id + 100))
    println(f"{m[0].id} {m[1].id}")
"#,
        ),
        "101 102\ndrop 101\ndrop 102\ndrop 1\ndrop 2",
    );
}

#[test]
fn resizing_a_list_of_a_cloneable_resource_clones_the_value_per_element() {
    assert_heap_guard_output(
        &cloneable(
            r#"
fn main()
    var l = List<Res>()
    l.resize(2, Res(5))
    println(f"{l.length()}")
"#,
        ),
        "clone 5\nclone 5\ndrop 5\n2\ndrop 15\ndrop 15",
    );
}

#[test]
fn resizing_a_list_of_a_cloneable_resource_to_its_length_or_shorter_clones_nothing() {
    assert_heap_guard_output(
        &cloneable(
            r#"
fn main()
    var l = List([Res(1), Res(2), Res(3)])
    l.resize(3, Res(7))
    println(f"same {l.length()}")
    l.resize(1, Res(8))
    println(f"short {l.length()}")
"#,
        ),
        "drop 7\nsame 3\ndrop 3\ndrop 2\ndrop 8\nshort 1\ndrop 1",
    );
}

#[test]
fn filtering_a_map_of_a_cloneable_resource_clones_each_value_kept() {
    assert_heap_guard_output(
        &cloneable(
            r#"
fn main()
    var m = Map<int, Res>()
    m.set(1, Res(1))
    m.set(2, Res(2))
    let f = m.filter(fn(k int, v Res) bool: k == 2)
    println(f"{f.length()}")
"#,
        ),
        "clone 2\n1\ndrop 12\ndrop 2\ndrop 1",
    );
}

#[test]
fn a_map_filter_keeping_nothing_clones_nothing() {
    assert_heap_guard_output(
        &cloneable(
            r#"
fn main()
    var m = Map<int, Res>()
    m.set(1, Res(1))
    let f = m.filter(fn(k int, v Res) bool: false)
    println(f"{f.length()}")
"#,
        ),
        "0\ndrop 1",
    );
}

#[test]
fn filtering_a_set_of_a_cloneable_resource_clones_each_element_kept() {
    assert_heap_guard_output(
        &cloneable(
            r#"
fn main()
    var s = Set<Res>()
    s.add(Res(1))
    s.add(Res(2))
    let f = s.filter(fn(r Res) bool: r.id == 2)
    println(f"{f.length()}")
"#,
        ),
        "clone 2\n1\ndrop 12\ndrop 2\ndrop 1",
    );
}

#[test]
fn cloning_a_list_of_a_resource_that_is_not_cloneable_is_refused_at_the_call() {
    assert_copy_refused(
        &plain_resource(
            r#"
fn main()
    let l = List([Res(1), Res(2)])
    let c = l.clone()
    println(f"{c.length()}")
"#,
        ),
        "let c = l.clone()",
        "list.mi:",
    );
}

#[test]
fn cloning_an_empty_list_of_a_resource_that_is_not_cloneable_is_refused_still() {
    assert_copy_refused(
        &plain_resource(
            r#"
fn main()
    let l = List<Res>()
    let c = l.clone()
    println(f"{c.length()}")
"#,
        ),
        "let c = l.clone()",
        "list.mi:",
    );
}

#[test]
fn filtering_a_list_of_a_resource_that_is_not_cloneable_is_refused_at_the_call() {
    assert_copy_refused(
        &plain_resource(
            r#"
fn main()
    let l = List([Res(1), Res(2)])
    let f = l.filter(fn(r Res) bool: r.id > 1)
    println(f"{f.length()}")
"#,
        ),
        "let f = l.filter(",
        "list.mi:",
    );
}

#[test]
fn resizing_a_list_of_a_resource_that_is_not_cloneable_is_refused_at_the_call() {
    assert_copy_refused(
        &plain_resource(
            r#"
fn main()
    var l = List<Res>()
    l.resize(2, Res(5))
    println(f"{l.length()}")
"#,
        ),
        "l.resize(2, Res(5))",
        "list.mi:",
    );
}

#[test]
fn sorting_a_copy_of_a_list_of_a_resource_that_is_not_cloneable_is_refused_at_the_call() {
    assert_copy_refused(
        &plain_resource(
            r#"
fn main()
    let l = List([Res(2), Res(1)])
    let s = l.sorted_by(fn(a Res, b Res) int: a.id - b.id)
    println(f"{s.length()}")
"#,
        ),
        "let s = l.sorted_by(",
        "list.mi:",
    );
}

#[test]
fn filtering_a_map_of_a_resource_that_is_not_cloneable_is_refused_at_the_call() {
    assert_copy_refused(
        &plain_resource(
            r#"
fn main()
    var m = Map<int, Res>()
    m.set(1, Res(1))
    let f = m.filter(fn(k int, v Res) bool: true)
    println(f"{f.length()}")
"#,
        ),
        "let f = m.filter(",
        "map.mi:",
    );
}

#[test]
fn filtering_a_map_keyed_by_a_resource_is_refused_at_the_call() {
    assert_copy_refused(
        &plain_resource(
            r#"
fn main()
    var m = Map<Res, int>()
    m.set(Res(1), 1)
    let f = m.filter(fn(k Res, v int) bool: true)
    println(f"{f.length()}")
"#,
        ),
        "let f = m.filter(",
        "map.mi:",
    );
}

#[test]
fn filtering_a_set_of_a_resource_that_is_not_cloneable_is_refused_at_the_call() {
    assert_copy_refused(
        &plain_resource(
            r#"
fn main()
    var s = Set<Res>()
    s.add(Res(1))
    let f = s.filter(fn(r Res) bool: true)
    println(f"{f.length()}")
"#,
        ),
        "let f = s.filter(",
        "set.mi:",
    );
}

#[test]
fn moving_the_elements_out_repairs_a_refused_copy() {
    assert_heap_guard_output(
        &plain_resource(
            r#"
fn main()
    var l = List([Res(1), Res(2)])
    var kept = List<Res>()
    while l.length() > 0
        match l.remove_at(0)
            Some(r):
                if r.id > 1: kept.push(r)
            None: break
    var grown = List<Res>()
    for i in 0..2: grown.push(Res(5))
    println(f"{kept.length()} {grown.length()}")
"#,
        ),
        "drop 1\n1 2\ndrop 5\ndrop 5\ndrop 2",
    );
}

#[test]
fn a_matched_payload_added_to_a_set_or_as_a_map_key_is_moved_in() {
    assert_heap_guard_output(
        &plain_resource(
            r#"
fn main()
    var s = Set<Res>()
    var m = Map<Res, int>()
    let p Res? = Some(Res(1))
    match p
        Some(r): s.add(r)
        None: println("none")
    let q Res? = Some(Res(2))
    match q
        Some(r): m.set(r, 7)
        None: println("none")
    println(f"{s.length()} {m.length()}")
"#,
        ),
        "1 1\ndrop 2\ndrop 1",
    );
}

#[test]
fn mapping_a_list_of_a_resource_that_is_not_cloneable_copies_nothing() {
    assert_heap_guard_output(
        &plain_resource(
            r#"
fn main()
    let l = List([Res(1), Res(2)])
    let m = l.map(fn(r Res) Res: Res(r.id + 100))
    println(f"{m.length()}")
"#,
        ),
        "2\ndrop 101\ndrop 102\ndrop 1\ndrop 2",
    );
}

#[test]
fn a_list_of_a_resource_that_is_never_copied_compiles() {
    assert_heap_guard_output(
        &plain_resource(
            r#"
fn main()
    var l = List<Res>()
    l.push(Res(1))
    let any = l.any(fn(r Res) bool: r.id == 1)
    println(f"{l.length()} {any}")
"#,
        ),
        "1 true\ndrop 1",
    );
}

/// A collection of resources is itself a resource: a second binding takes
/// it, so no two bindings ever share it and a write to it copies nothing,
/// `Cloneable` or not.
#[test]
fn writing_a_list_of_a_resource_through_a_second_binding_copies_nothing() {
    assert_heap_guard_output(
        &plain_resource(
            r#"
fn main()
    var a = List([Res(1)])
    var b = a
    b.push(Res(2))
    println(f"{b.length()}")
"#,
        ),
        "2\ndrop 1\ndrop 2",
    );
}

/// A write through a path is lowered to copy each shared value on it before
/// the write, at run time and only when shared. A collection of resources is
/// never shared, so the copy lowered for it never runs and is not a copy of
/// a resource the compiler refuses, in a generic body reached at a resource
/// as anywhere else.
#[test]
fn writing_into_a_list_of_a_resource_held_in_a_list_compiles_and_copies_nothing() {
    assert_heap_guard_output(
        &plain_resource(
            r#"
fn nest<T>() int
    var c = List([List<T>()])
    c[0].reverse()
    return c[0].length()

fn main()
    var c = List([List([Res(1)])])
    c[0].push(Res(2))
    println(f"{c[0].length()} {nest<Res>()}")
"#,
        ),
        "2 0\ndrop 1\ndrop 2",
    );
}

#[test]
fn a_list_of_a_resource_is_not_read_after_a_second_binding_takes_it() {
    let source = plain_resource(
        r#"
fn main()
    var a = List([Res(1)])
    var b = a
    b.push(Res(2))
    println(f"{a.length()} {b.length()}")
"#,
    );
    assert_compiler_error(&source, "MER_OWN_003");
}

#[test]
fn copying_a_collection_of_plain_values_shares_them_as_before() {
    assert_heap_guard_output(
        r#"
use system.collections.list
use system.collections.set

fn main()
    let l = List(["a", "b"])
    let c = l.clone()
    let f = l.filter(fn(s String) bool: s == "b")
    var r = List<int>()
    r.resize(3, 7)
    var s = Set<String>()
    s.add("x")
    let t = s.filter(fn(e String) bool: true)
    println(f"{c[0]} {f[0]} {r[2]} {r.length()} {t.length()}")
"#,
        "a b 7 3 1",
    );
}

#[test]
fn copying_a_collection_of_a_plain_cloneable_value_clones_each_copy() {
    assert_heap_guard_output(
        r#"
use system.collections.list
use system.memory

class Pt implements Cloneable
    public var x int
    fn init(x int)
        self.x = x
    fn clone() Pt
        println(f"clone {self.x}")
        return Pt(self.x)

fn main()
    let l = List([Pt(1), Pt(2)])
    let c = l.clone()
    let f = l.filter(fn(p Pt) bool: p.x == 2)
    var r = List<Pt>()
    r.resize(2, Pt(7))
    println(f"{c.length()} {f.length()} {r.length()}")
"#,
        "clone 1\nclone 2\nclone 2\nclone 7\nclone 7\n2 1 2",
    );
}

/// An enum with a drop hook has no `clone` a collection can call, whether
/// or not it implements `Cloneable`: a copy of one is refused.
const HOOKED_ENUM: &str = r#"use system.collections.list
use system.memory

enum Res
    Tag(int)

    fn drop(self)
        match self
            Res.Tag(n): println(f"drop {n}")
"#;

#[test]
fn cloning_a_list_of_an_enum_with_a_hook_is_refused_at_the_call() {
    let source = format!(
        "{HOOKED_ENUM}\nfn main()\n    let l = List([Res.Tag(1)])\n    let c = l.clone()\n    println(f\"{{c.length()}}\")\n"
    );
    assert_refused_at(&source, CODE, "let c = l.clone()");
}

#[test]
fn filtering_a_list_of_an_enum_with_a_hook_is_refused_at_the_call() {
    let source = format!(
        "{HOOKED_ENUM}\nfn main()\n    let l = List([Res.Tag(1)])\n    let f = l.filter(fn(r Res) bool: true)\n    println(f\"{{f.length()}}\")\n"
    );
    assert_refused_at(&source, CODE, "let f = l.filter(");
}

/// The one repair for a copy of an element whose type cannot declare the
/// copy trait: an enum, or a struct holding a resource.
const HAND_OVER: &str = "hand each value over instead of copying it";

/// Asserts `source` is refused with MER_OWN_010 at the line containing
/// `call`, offering only the repair that hands each value over.
fn assert_refused_with_hand_over(
    source: &str,
    call: &str,
) -> miri::diagnostics::json::JsonDiagnostic {
    let diagnostic = assert_refused_at(source, CODE, call);
    assert_eq!(
        diagnostic.help.as_deref(),
        Some(HAND_OVER),
        "the refusal offers only the repair that compiles: {diagnostic:#?}"
    );
    diagnostic
}

#[test]
fn cloning_a_list_of_an_enum_with_a_hook_offers_only_handing_each_value_over() {
    let source = format!(
        "{HOOKED_ENUM}\nfn main()\n    let l = List([Res.Tag(1)])\n    let c = l.clone()\n    println(f\"{{c.length()}}\")\n"
    );
    assert_refused_with_hand_over(&source, "let c = l.clone()");
}

#[test]
fn building_a_list_from_a_list_of_an_enum_with_a_hook_offers_only_handing_each_value_over() {
    let source = format!(
        "{HOOKED_ENUM}\nfn main()\n    let l = List([Res.Tag(1)])\n    let c = List(l)\n    println(f\"{{c.length()}}\")\n"
    );
    assert_refused_with_hand_over(&source, "let c = List(l)");
}

#[test]
fn cloning_a_list_of_a_struct_holding_a_resource_offers_only_handing_each_value_over() {
    let source = cloneable(
        r#"
struct Holder
    r Res

fn main()
    let l = List([Holder(Res(1))])
    let c = l.clone()
    println(f"{c.length()}")
"#,
    );
    assert_refused_with_hand_over(&source, "let c = l.clone()");
}

/// A list of lists, built by handing each list over, then cloned: the copy
/// of the outer list copies each inner list, and the copy of each inner list
/// copies each of its elements through the element's `clone`, so the copy
/// holds values of its own all the way down.
const NESTED: &str = r#"
fn main()
    var inner = List<Res>()
    inner.push(Res(1))
    var l = List<List<Res>>()
    l.push(inner)
    let c = l.clone()
    println(f"{c.length()} {c[0][0].id}")
"#;

/// Building the outer list copies nothing, so it runs at a resource of any
/// kind; only the clone copies.
const NESTED_BUILT: &str = r#"
fn main()
    var inner = List<Res>()
    inner.push(Res(1))
    var l = List<List<Res>>()
    l.push(inner)
    println(f"{l.length()} {l[0][0].id}")
"#;

#[test]
fn cloning_a_list_of_lists_of_a_cloneable_resource_clones_each_inner_element() {
    assert_heap_guard_output(&cloneable(NESTED), "clone 1\n1 11\ndrop 11\ndrop 1");
}

#[test]
fn building_a_list_of_lists_of_a_resource_that_is_not_cloneable_runs() {
    assert_heap_guard_output(&plain_resource(NESTED_BUILT), "1 1\ndrop 1");
}

/// Cloning a list of lists of a resource with no `clone` is refused at the
/// clone: copying each inner list would copy the resource.
#[test]
fn cloning_a_list_of_lists_of_a_resource_that_is_not_cloneable_is_refused_at_the_clone() {
    assert_refused_at(&plain_resource(NESTED), CODE, "let c = l.clone()");
}

/// A list of sets, each set handed over, then copied by `copy`: the copy
/// of the outer list copies each inner set, and the copy of each inner set
/// copies each of its elements through the element's `clone`.
fn nested_sets(copy: &str) -> String {
    format!(
        r#"
fn main()
    var inner = Set<Res>()
    inner.add(Res(1))
    var l = List<Set<Res>>()
    l.push(inner)
    let c = {copy}
    println(f"{{c.length()}}")
"#
    )
}

#[test]
fn cloning_a_list_of_sets_of_a_cloneable_resource_clones_each_inner_element() {
    assert_heap_guard_output(
        &cloneable(&nested_sets("l.clone()")),
        "clone 1\n1\ndrop 11\ndrop 1",
    );
}

#[test]
fn building_a_list_from_a_list_of_sets_of_a_cloneable_resource_clones_each_inner_element() {
    assert_heap_guard_output(
        &cloneable(&nested_sets("List(l)")),
        "clone 1\n1\ndrop 11\ndrop 1",
    );
}

#[test]
fn filtering_a_list_of_sets_of_a_cloneable_resource_clones_each_inner_element_kept() {
    assert_heap_guard_output(
        &cloneable(&nested_sets("l.filter(fn(s Set<Res>) bool: true)")),
        "clone 1\n1\ndrop 11\ndrop 1",
    );
}

#[test]
fn cloning_a_list_of_sets_of_a_resource_that_is_not_cloneable_is_refused_at_the_clone() {
    assert_refused_at(
        &plain_resource(&nested_sets("l.clone()")),
        CODE,
        "let c = l.clone()",
    );
}

#[test]
fn cloning_a_list_of_maps_of_a_cloneable_resource_clones_each_inner_value() {
    assert_heap_guard_output(
        &cloneable(
            r#"
fn main()
    var inner = Map<int, Res>()
    inner.set(1, Res(1))
    var l = List<Map<int, Res>>()
    l.push(inner)
    let c = l.clone()
    println(f"{c.length()} {c[0][1].id}")
"#,
        ),
        "clone 1\n1 11\ndrop 11\ndrop 1",
    );
}

#[test]
fn filtering_a_map_of_sets_of_a_cloneable_resource_clones_each_inner_element() {
    assert_heap_guard_output(
        &cloneable(
            r#"
fn main()
    var inner = Set<Res>()
    inner.add(Res(1))
    var m = Map<int, Set<Res>>()
    m.set(1, inner)
    let f = m.filter(fn(k int, v Set<Res>) bool: true)
    println(f"{f.length()}")
"#,
        ),
        "clone 1\n1\ndrop 11\ndrop 1",
    );
}

#[test]
fn cloning_a_set_of_maps_of_a_cloneable_resource_clones_each_inner_value() {
    assert_heap_guard_output(
        &cloneable(
            r#"
fn main()
    var inner = Map<int, Res>()
    inner.set(1, Res(1))
    var s = Set<Map<int, Res>>()
    s.add(inner)
    let c = s.clone()
    println(f"{c.length()}")
"#,
        ),
        "clone 1\n1\ndrop 11\ndrop 1",
    );
}

#[test]
fn cloning_a_map_of_lists_of_a_cloneable_resource_clones_each_inner_element() {
    assert_heap_guard_output(
        &cloneable(
            r#"
fn main()
    var inner = List<Res>()
    inner.push(Res(1))
    var m = Map<int, List<Res>>()
    m.set(1, inner)
    let c = m.clone()
    println(f"{c.length()} {c[1][0].id}")
"#,
        ),
        "clone 1\n1 11\ndrop 11\ndrop 1",
    );
}

/// Lists built inside generic bodies, each compiled at the concrete type the
/// program reaches it at, register the element's `clone` like any other: a
/// copy of one clones each element, one level down too.
#[test]
fn copying_lists_built_in_generic_bodies_clones_each_element() {
    assert_heap_guard_output(
        &cloneable(
            r#"
fn make<T>(v T) List<T>
    var l = List<T>()
    l.push(v)
    return l

fn nest<T>(v T) List<Set<T>>
    var s = Set<T>()
    s.add(v)
    var l = List<Set<T>>()
    l.push(s)
    return l

class Holder<T>
    public var items List<T>
    fn init()
        self.items = List<T>()
    fn put(v T)
        self.items.push(v)

fn main()
    let l = make(Res(1))
    let c = l.clone()
    let n = nest(Res(2))
    let d = n.clone()
    var h = Holder<Res>()
    h.put(Res(3))
    let e = h.items.clone()
    println(f"{c.length()} {d.length()} {e.length()}")
"#,
        ),
        "clone 1\nclone 2\nclone 3\n1 1 1\ndrop 13\ndrop 3\ndrop 12\ndrop 2\ndrop 11\ndrop 1",
    );
}

/// An element class whose `clone` fails its obligations at the instance is
/// refused where the program builds the collection, so no copy can reach a
/// `clone` that was not compiled and share the element instead.
#[test]
fn an_element_whose_clone_fails_at_its_instance_is_refused_where_the_list_is_built() {
    let source = r#"use system.collections.list
use system.memory

class Res
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"drop {self.id}")

class Box<T> implements Cloneable
    public var v T
    fn init(v T)
        self.v = v
    fn clone() Box<T>
        if self.v < self.v
            println("less")
        return Box<T>(self.v)

fn main()
    let l = List([Box<Res>(Res(1))])
    let c = l.clone()
    println(f"{c.length()}")
"#;
    assert_refused_at(source, "MER_TYP_075", "let l = List([Box<Res>(Res(1))])");
}

#[test]
fn cloning_a_list_of_an_optional_resource_offers_only_handing_each_value_over() {
    let source = cloneable(
        r#"
fn main()
    var l = List<Res?>()
    l.push(Res(1))
    let c = l.clone()
    println(f"{c.length()}")
"#,
    );
    assert_refused_with_hand_over(&source, "let c = l.clone()");
}

#[test]
fn cloning_a_list_of_a_class_that_is_not_cloneable_names_the_copy_trait_in_its_help() {
    let source = plain_resource(
        "\nfn main()\n    let l = List([Res(1)])\n    let c = l.clone()\n    println(f\"{c.length()}\")\n",
    );
    let diagnostic = assert_refused_at(&source, CODE, "let c = l.clone()");
    assert_eq!(
        diagnostic.help.as_deref(),
        Some(
            "implement `Cloneable` on `Res` so each copy is its own value, or hand each value over instead of copying it"
        ),
        "{diagnostic:#?}"
    );
}

/// A key of a map is copied as a value is: a copy of a map keyed by a
/// `Cloneable` resource clones each key once, whether the map is copied
/// itself or as an element of a list, and each copy is dropped once.
#[test]
fn cloning_a_map_keyed_by_a_cloneable_resource_clones_each_key_once() {
    assert_heap_guard_output(
        &cloneable(
            r#"
fn main()
    var m = Map<Res, int>()
    m.set(Res(1), 1)
    let c = m.clone()
    println(f"{c.length()}")
"#,
        ),
        "clone 1\n1\ndrop 11\ndrop 1",
    );
}

#[test]
fn cloning_a_list_of_maps_keyed_by_a_cloneable_resource_clones_each_key_once() {
    assert_heap_guard_output(
        &cloneable(
            r#"
fn main()
    var inner = Map<Res, int>()
    inner.set(Res(1), 1)
    var l = List<Map<Res, int>>()
    l.push(inner)
    let c = l.clone()
    println(f"{c.length()}")
"#,
        ),
        "clone 1\n1\ndrop 11\ndrop 1",
    );
}

/// A key of a resource that does not implement `Cloneable` is still refused:
/// the map would share it.
#[test]
fn cloning_a_map_keyed_by_a_resource_that_is_not_cloneable_is_refused_at_the_clone() {
    let source = plain_resource(
        r#"
fn main()
    var m = Map<Res, int>()
    m.set(Res(1), 1)
    let c = m.clone()
    println(f"{c.length()}")
"#,
    );
    assert_refused_at(&source, CODE, "let c = m.clone()");
}

/// A generic function copying a list of its own type parameter.
const DUP: &str = "\nfn dup<T>(l List<T>) List<T>\n    return l.clone()\n";

#[test]
fn a_generic_function_copying_a_list_is_refused_where_it_is_reached_at_a_resource() {
    let source = plain_resource(&format!(
        "{DUP}\nfn main()\n    let d = dup(List([Res(1)]))\n    println(f\"{{d.length()}}\")\n"
    ));
    assert_refused_at(&source, CODE, "let d = dup(");
}

#[test]
fn a_generic_function_copying_a_list_runs_at_a_plain_value_and_at_a_cloneable_resource() {
    assert_heap_guard_output(
        &cloneable(&format!(
            "{DUP}\nfn main()\n    let n = dup(List([1, 2]))\n    let d = dup(List([Res(1)]))\n    println(f\"{{n.length()}} {{d[0].id}}\")\n"
        )),
        "clone 1\ndrop 1\n2 11\ndrop 11",
    );
}

#[test]
fn a_generic_copy_reached_only_at_a_plain_value_compiles_beside_a_resource() {
    assert_heap_guard_output(
        &plain_resource(&format!(
            "{DUP}\nfn main()\n    let r = Res(1)\n    let n = dup(List([1, 2]))\n    println(f\"{{n.length()}} {{r.id}}\")\n"
        )),
        "2 1\ndrop 1",
    );
}

/// A list built from another list: the constructor copies the list as its
/// `clone` does.
const FROM_LIST: &str = r#"
fn main()
    var l = List<Res>()
    l.push(Res(1))
    let d = List(l)
    println(f"{d.length()} {d[0].id}")
"#;

#[test]
fn building_a_list_from_a_list_of_a_resource_that_is_not_cloneable_is_refused_at_the_call() {
    let diagnostic = assert_refused_at(&plain_resource(FROM_LIST), CODE, "let d = List(l)");
    let help = diagnostic.help.unwrap_or_default();
    assert!(
        help.contains("implement `Cloneable` on `Res`"),
        "the repair is the clone's: {help}"
    );
}

#[test]
fn building_a_list_from_a_list_of_a_cloneable_resource_clones_each_element() {
    assert_heap_guard_output(&cloneable(FROM_LIST), "clone 1\n1 11\ndrop 11\ndrop 1");
}

#[test]
fn building_a_list_from_a_list_of_a_plain_value_copies_it() {
    assert_heap_guard_output(
        "use system.collections.list\n\nfn main()\n    var l = List([1, 2])\n    var d = List(l)\n    d.push(3)\n    println(f\"{l.length()} {d.length()}\")\n",
        "2 3",
    );
}

/// A generic function building a list from a list of its own parameter.
const DUP_BUILT: &str = "\nfn dup<T>(l List<T>) List<T>\n    return List(l)\n";

#[test]
fn a_generic_function_building_a_list_from_a_list_is_refused_where_it_is_reached_at_a_resource() {
    let source = plain_resource(&format!(
        "{DUP_BUILT}\nfn main()\n    var l = List<Res>()\n    l.push(Res(1))\n    let d = dup(l)\n    println(f\"{{d.length()}}\")\n"
    ));
    let diagnostic = assert_refused_at(&source, CODE, "let d = dup(l)");
    assert!(
        (diagnostic.related.iter()).any(|note| note.message.contains("list.mi")),
        "a note names the library line making the copy: {diagnostic:#?}"
    );
}

#[test]
fn a_generic_function_building_a_list_from_a_list_runs_at_a_cloneable_resource_and_at_a_plain_value(
) {
    assert_heap_guard_output(
        &cloneable(&format!(
            "{DUP_BUILT}\nfn main()\n    let n = dup(List([1, 2]))\n    var l = List<Res>()\n    l.push(Res(1))\n    let d = dup(l)\n    println(f\"{{n.length()}} {{d[0].id}}\")\n"
        )),
        "clone 1\n2 11\ndrop 11\ndrop 1",
    );
}

/// A generic class declaring its own `filter`, and one inheriting it.
const ZOO: &str = r#"
class Zoo<T> implements Sequenced<T>
    var items List<T>
    fn init()
        self.items = List<T>()
    fn add(item T)
        self.items.push(item)
    fn length() int
        return self.items.length()
    fn element_at(index int) T
        return self.items[index]
    fn iterator() Iterator<T>
        return self.items.iterator()
    public fn filter(f fn(T) bool) [T]
        var result = List<T>()
        for item in self.items
            if f(item): result.push_copy(item)
        return result

class Child<T> extends Zoo<T>
    fn init()
        super.init()
"#;

#[test]
fn a_copy_in_a_class_method_an_inheriting_class_runs_is_refused_at_a_resource() {
    let source = format!(
        "use system.collections.sequenced\nuse system.ops\n{}{ZOO}\nfn main()\n    let z = Child<Res>()\n    z.add(Res(1))\n    let f = z.filter(fn(r Res) bool: true)\n    println(f\"{{f.length()}}\")\n",
        PLAIN_RESOURCE
    );
    assert_refused_at(&source, CODE, "let f = z.filter(");
}

#[test]
fn a_list_of_strings_filtered_in_a_generic_function_outlives_its_source() {
    assert_heap_guard_output(
        r#"
use system.collections.list

fn keep<T>(l List<T>, f fn(T) bool) List<T>
    return l.filter(f)

fn build() List<String>
    let source = List(["a" + "1", "bb" + "2", "ccc" + "3"])
    let kept = keep(source, fn(s String) bool: s.length() > 2)
    return kept.take(1)

fn main()
    let first = build()
    println(first[0])
"#,
        "bb2",
    );
}

#[test]
fn a_list_of_strings_filtered_through_a_trait_default_outlives_its_source() {
    assert_heap_guard_output(
        r#"
use system.collections.list
use system.collections.sequenced
use system.ops

class Bag implements Sequenced<String>
    var items [String]
    fn init(items [String])
        self.items = items
    fn length() int
        return self.items.length()
    fn element_at(index int) String
        return self.items[index]
    fn iterator() Iterator<String>
        return self.items.iterator()

fn build() List<String>
    let bag = Bag(List(["a" + "1", "bb" + "2", "ccc" + "3"]))
    let kept = bag.filter(fn(s String) bool: s.length() > 2)
    return kept.take(1)

fn main()
    let first = build()
    println(first[0])
"#,
        "bb2",
    );
}

/// The resource declared in a module of its own.
const MODULE_RESOURCE: (&str, &str) = (
    "conn.mi",
    "public class Res\n    public var id int\n    fn init(id int)\n        self.id = id\n    fn drop(self)\n        println(f\"drop {self.id}\")\n",
);

#[test]
fn a_resource_declared_in_a_module_is_refused_the_same_copy() {
    assert_project_compiler_error(
        &[
            (
                "main.mi",
                concat!(
                    "use system.collections.list\n",
                    "use local.conn\n",
                    "\n",
                    "fn main()\n",
                    "    var l = List<Res>()\n",
                    "    l.resize(2, Res(5))\n",
                    "    println(f\"{l.length()}\")\n",
                ),
            ),
            MODULE_RESOURCE,
        ],
        "copies elements of `Res`, a resource with no `clone` to copy it with",
    );
}

#[test]
fn a_resource_declared_in_a_module_compiles_where_it_is_never_copied() {
    assert_project_heap_guard_output(
        &[
            (
                "main.mi",
                concat!(
                    "use system.collections.list\n",
                    "use local.conn\n",
                    "\n",
                    "fn main()\n",
                    "    var l = List<Res>()\n",
                    "    l.push(Res(1))\n",
                    "    println(f\"{l.length()}\")\n",
                ),
            ),
            MODULE_RESOURCE,
        ],
        "1\ndrop 1",
    );
}

/// Whether a nested list is refused and whether its copy clones each inner
/// element agree: exactly one holds, for a `Cloneable` resource, a plain
/// one, and an abstract `Cloneable` base, which has no `clone` of its own.
#[test]
fn a_nested_list_is_either_refused_or_cloned_all_the_way_down() {
    let abstract_base = r#"use system.collections.list
use system.memory

abstract class Res implements Cloneable
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"drop {self.id}")

class Leaf extends Res
    fn init(id int)
        super.init(id)
    fn clone() Leaf
        return Leaf(self.id + 10)

fn main()
    var inner = List<Res>()
    inner.push(Leaf(1))
    var l = List<List<Res>>()
    l.push(inner)
    let c = l.clone()
    println(f"{c.length()} {c[0][0].id}")
"#;
    assert_heap_guard_output(&cloneable(NESTED), "clone 1\n1 11\ndrop 11\ndrop 1");
    assert_refused_at(&plain_resource(NESTED), CODE, "let c = l.clone()");
    assert_refused_at(abstract_base, CODE, "let c = l.clone()");
}

/// A list of an inline struct holding a counted string: the copy of the
/// list retains each string it copies, so writing either list leaves the
/// other whole and every string is released once.
#[test]
fn cloning_a_list_of_a_struct_holding_a_string_shares_each_string_soundly() {
    assert_heap_guard_output(
        r#"use system.collections.list

struct Tag
    name String
    n int

fn main()
    var l = List<Tag>()
    l.push(Tag(name: "a" + "b", n: 1))
    l.push(Tag(name: "c" + "d", n: 2))
    var c = l.clone()
    c.push(Tag(name: "e" + "f", n: 3))
    l.clear()
    println(f"{l.length()} {c.length()} {c[0].name} {c[1].name} {c[2].n}")
"#,
        "0 3 ab cd 3",
    );
}

/// A list of tuples holding a cloneable resource, cloned: the copy would
/// share each tuple and so each resource, and a tuple cannot declare the
/// copy trait, so the clone is refused with handing each value over as the
/// one repair.
#[test]
fn cloning_a_list_of_tuples_of_a_resource_offers_only_handing_each_value_over() {
    let source = cloneable(
        r#"
fn main()
    var l = List<(Res, int)>()
    l.push((Res(1), 2))
    let c = l.clone()
    println(f"{c.length()}")
"#,
    );
    let diagnostic = assert_refused_with_hand_over(&source, "let c = l.clone()");
    assert_eq!(
        diagnostic.message,
        "`List.clone` copies elements of `Tuple(Res, int)`, a resource with no `clone` to copy it with"
    );
}

/// A list of arrays holding a cloneable resource, cloned: the copy would
/// share each array and so each resource, and an array cannot declare the
/// copy trait, so the clone is refused with handing each value over as the
/// one repair.
#[test]
fn cloning_a_list_of_arrays_of_a_resource_offers_only_handing_each_value_over() {
    let source = cloneable(
        r#"
fn main()
    var l = List<[Res; 1]>()
    l.push([Res(1)])
    let c = l.clone()
    println(f"{c.length()}")
"#,
    );
    let diagnostic = assert_refused_with_hand_over(&source, "let c = l.clone()");
    assert_eq!(
        diagnostic.message,
        "`List.clone` copies elements of `Array(Res, 1)`, a resource with no `clone` to copy it with"
    );
}

/// A list of tuples of plain values is copied as before.
#[test]
fn cloning_a_list_of_tuples_of_plain_values_shares_them_as_before() {
    assert_heap_guard_output(
        r#"use system.collections.list
use system.memory

fn main()
    var l = List<(int, String)>()
    l.push((1, "a" + "b"))
    let c = l.clone()
    println(f"{c.length()} {c[0].1}")
"#,
        "1 ab",
    );
}

/// Every way a program copies a set runs under the heap guard, the leak check
/// and a scribbling allocator, at both optimization levels, so a key released
/// once too often is a guard report or a crash rather than a quiet reuse.
fn assert_set_copies_print(code: &str, expected: &str) {
    for level in ["0", "3"] {
        super::lent_field_arguments::assert_output_at(code, level, expected);
    }
}

/// A set of counted strings copied by `clone`, by a write to a second
/// binding, by `filter`, by `map`, by a literal and by walking it: each copy
/// holds its own count on each key. The copies are released when the helper
/// making them returns, and the original's keys are read after that, so a key
/// a copy released once too often is a use after free the guard reports.
#[test]
fn copying_a_set_of_strings_releases_each_key_once() {
    assert_set_copies_print(
        r#"use system.collections.set

fn key(n int) String
    return f"key-{n}"

fn copies_of(s Set<String>) String
    let c = s.clone()
    var w = s
    w.add(key(3))
    w.add(key(1))
    let f = s.filter(fn(e String) bool: true)
    let m = s.map(fn(e String) String: e)
    let same = s.map(fn(e String) String: "same")
    var walked = 0
    var it = c.iterator()
    while true
        match it.next()
            Some(e): walked += e.length()
            None: break
    return f"{c.length()} {w.length()} {f.length()} {m.length()} {same.length()} {walked} {c == s}"

fn joined(s Set<String>) String
    var all = ""
    for e in s
        all = all + e
    return all

fn main()
    var s = Set<String>()
    s.add(key(1))
    s.add(key(2))
    s.add(key(1))
    var lit = {key(4), key(5), key(4)}
    println(copies_of(s))
    println(copies_of(lit))
    println(f"{joined(s).length()} {joined(lit).length()} {s.contains(key(3))}")
"#,
        "2 3 2 2 1 10 true\n2 4 2 2 1 10 true\n10 10 false",
    );
}

/// A set of a cloneable resource copied by `clone`, by a second binding
/// bound to a clone (a set of a resource moves on assignment), by `filter`
/// and by `map`: each copy is the element's own clone,
/// an element the set already holds is released on the add that finds it,
/// and every value's hook runs exactly once.
#[test]
fn copying_a_set_of_a_cloneable_resource_drops_each_value_once() {
    assert_set_copies_print(
        &cloneable(
            r#"
fn main()
    var s = Set<Res>()
    s.add(Res(1))
    s.add(Res(2))
    let c = s.clone()
    println(f"{c.length()}")
    var w = s.clone()
    w.add(Res(3))
    w.add(Res(3))
    let f = s.filter(fn(r Res) bool: r.id == 1)
    let m = s.map(fn(r Res) Res: Res(5))
    w.remove(Res(3))
    w.clear()
    println(f"{w.length()} {s.length()} {f.length()} {m.length()}")
"#,
        ),
        "clone 2\nclone 1\n2\nclone 2\nclone 1\ndrop 3\nclone 1\ndrop 5\ndrop 3\ndrop 3\n\
         drop 12\ndrop 11\n0 2 1 1\ndrop 5\ndrop 11\ndrop 12\ndrop 11\ndrop 2\ndrop 1",
    );
}

/// A set of a cloneable resource held in a list and in a set, the outer
/// collection cloned: each inner set is copied through its own clone, which
/// clones each resource once, and every value's hook runs exactly once.
#[test]
fn cloning_a_collection_of_sets_of_a_cloneable_resource_drops_each_value_once() {
    assert_set_copies_print(
        &cloneable(
            r#"
fn main()
    var a = Set<Res>()
    a.add(Res(1))
    var l = List<Set<Res>>()
    l.push(a)
    let lc = l.clone()
    var b = Set<Res>()
    b.add(Res(2))
    var ss = Set<Set<Res>>()
    ss.add(b)
    let sc = ss.clone()
    println(f"{lc.length()} {sc.length()}")
"#,
        ),
        "clone 1\nclone 2\n1 1\ndrop 12\ndrop 2\ndrop 11\ndrop 1",
    );
}
