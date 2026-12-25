// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A program type named like a library type parameter stays the program's
//! type inside the library's bodies, and the parameter stays what its
//! instance binds it to.
//!
//! `Pair<String, K>`, with `K` a program struct, binds the library's `K` to
//! `String` and its `V` to the program's `K`. A type the body reads, the
//! tuple, the array, the optional or the enum value it builds, the list it
//! writes, is read at the instance once, where it is read: reading it again
//! cannot tell the library's `K` from the program's, and reading it never
//! leaves the library's `K` naming the program's struct.

use super::utils::*;

const PAIRS: &str = r#"
use system.collections.list

public enum Slot<T>
    Full(T)
    Empty

public class Pair<K, V>
    public var key K
    public var value V
    fn init(key K, value V)
        self.key = key
        self.value = value

    public fn from_tuple() K
        let t = (self.key, self.key)
        return t.1

    public fn from_array() K
        let ks = [self.key, self.key]
        return ks[1]

    public fn from_optional() K
        return match Some(self.key)
            Some(k): k
            None: self.key

    public fn from_slot() K
        let s = Slot.Full(self.key)
        return match s
            Slot.Full(k): k
            Slot.Empty: self.key

    public fn from_list() K
        var ks = List<K>()
        ks.push(self.key)
        ks[0] = self.key + "!"
        return ks[0]
"#;

/// The entry file reading `read` off a `Pair<String, K>` whose `K` is the
/// program's own struct.
fn main_reading(read: &str) -> String {
    format!(
        "use local.pairs.{{Pair}}\n\
         \n\
         struct K\n    a int\n    b float\n\
         \n\
         fn main()\n    \
         let p = Pair<String, K>(\"k\" + \"1\", K(a: 1, b: 2.5))\n    \
         println(f\"{{p.{read}()}} {{p.value.b}}\")\n"
    )
}

fn assert_reads(read: &str, expected: &str) {
    let main = main_reading(read);
    assert_project_runs_with_output(&[("main.mi", &main), ("pairs.mi", PAIRS)], expected);
}

#[test]
fn a_tuple_of_the_key_parameter_holds_the_instance_key() {
    assert_reads("from_tuple", "k1 2.5");
}

#[test]
fn an_array_of_the_key_parameter_holds_the_instance_key() {
    assert_reads("from_array", "k1 2.5");
}

#[test]
fn an_optional_of_the_key_parameter_holds_the_instance_key() {
    assert_reads("from_optional", "k1 2.5");
}

#[test]
fn an_enum_value_over_the_key_parameter_holds_the_instance_key() {
    assert_reads("from_slot", "k1 2.5");
}

#[test]
fn a_list_of_the_key_parameter_written_by_index_holds_the_instance_key() {
    assert_reads("from_list", "k1! 2.5");
}

/// A module whose generic declarations spell their parameter `V`. The module
/// is checked on its own, where no type `V` exists, so the spelling is
/// accepted there even though the program importing it declares a `V` of
/// its own.
const BUILDERS: &str = r#"
use system.collections.list
use system.collections.map

public fn list_of<V>(a V, b V) [V]
    var xs = List<V>()
    xs.push(a)
    xs.push(b)
    return xs

public struct Cell<V>
    value V
    count int

public fn cell_of<V>(v V) Cell<V>
    return Cell(value: v, count: 2)

public fn map_of<V>(key String, v V) Map<String, V>
    var m = Map<String, V>()
    m[key] = v
    return m

public class Box<V>
    public var items [V]
    fn init(first V)
        self.items = List([first])

    public fn doubled() [V]
        var xs = List<V>()
        xs.push(self.items[0])
        xs.push(self.items[0])
        return xs

public class Keyed<V>
    public var entries Map<String, V>
    fn init(key String, value V)
        var entries = Map<String, V>()
        entries[key] = value
        self.entries = entries

public class Maybe<V>
    public var value V?
    fn init(value V)
        self.value = Some(value)
"#;

const CLASS_V: &str = r#"class V
    var name String
    fn init(name String)
        self.name = name

fn named(v V) String
    return v.name"#;

const STRUCT_V: &str = r#"struct V
    x int
    y int

fn named(v V) String
    return f"{v.x}/{v.y}""#;

const ENUM_V: &str = r#"enum V
    Low
    High

fn named(v V) String
    return match v
        V.High: "high"
        V.Low: "low""#;

/// Asserts that the program declaring `declaration`, its own type `V` with a
/// `named` function reading one, and running `body` in `main`, prints
/// `expected` with the heap guard and the leak check silent.
fn assert_program_with_own_v(declaration: &str, body: &str, expected: &str) {
    let main = format!("use local.builders\n\n{declaration}\n\nfn main()\n{body}");
    assert_project_heap_guard_output(&[("main.mi", &main), ("builders.mi", BUILDERS)], expected);
}

/// `main`'s body building a list of `first` and `second` with the module's
/// generic function, then reading both elements.
fn list_read(first: &str, second: &str) -> String {
    format!(
        "    let xs = list_of({first}, {second})\n    \
         println(f\"{{xs.length()}} {{named(xs[1])}} {{named(xs[0])}}\")\n"
    )
}

/// `main`'s body building a generic struct holding `cell` and a map holding
/// `entry` with the module's generic functions, then reading each back.
fn struct_and_map_read(cell: &str, entry: &str) -> String {
    format!(
        "    let c = cell_of({cell})\n    \
         println(f\"{{c.count}} {{named(c.value)}}\")\n    \
         let m = map_of(\"k\", {entry})\n    \
         let key = \"k\"\n    \
         println(f\"{{m.length()}} {{named(m[key])}}\")\n"
    )
}

/// `main`'s body building the module's generic class at `V` around `first`
/// and reading the list one of its methods builds.
fn method_read(first: &str) -> String {
    format!(
        "    let b = Box<V>({first})\n    \
         let xs = b.doubled()\n    \
         println(f\"{{xs.length()}} {{named(xs[1])}}\")\n"
    )
}

/// A module's generic function compiled at the program's class `V` holds
/// each element as a counted reference to that class: the parameter its
/// substitution bound is not laid out as one it leaves open.
#[test]
fn a_module_function_at_a_program_class_spelled_like_its_parameter_counts_its_elements() {
    let body = list_read("V(\"a\" + \"b\")", "V(\"c\" + \"d\")");
    assert_program_with_own_v(CLASS_V, &body, "2 cd ab");
}

/// The same function compiled at the program's bitwise struct `V` holds
/// each element as the struct's sixteen bytes.
#[test]
fn a_module_function_at_a_program_struct_spelled_like_its_parameter_holds_its_bytes() {
    let body = list_read("V(x: 1, y: 2)", "V(x: 3, y: 4)");
    assert_program_with_own_v(STRUCT_V, &body, "2 3/4 1/2");
}

/// The same function compiled at the program's enum `V` holds each element
/// as the enum's tag, which a match then reads.
#[test]
fn a_module_function_at_a_program_enum_spelled_like_its_parameter_holds_its_tag() {
    let body = list_read("V.Low", "V.High");
    assert_program_with_own_v(ENUM_V, &body, "2 high low");
}

/// A generic struct's field and a map's values, built by module functions
/// compiled at the program's class `V`, hold counted references to it.
#[test]
fn a_struct_and_a_map_built_at_a_program_class_spelled_like_the_parameter_hold_the_class() {
    let body = struct_and_map_read("V(\"c\" + \"d\")", "V(\"e\" + \"f\")");
    assert_program_with_own_v(CLASS_V, &body, "2 cd\n1 ef");
}

/// The same builders at the program's bitwise struct `V` hold its bytes.
#[test]
fn a_struct_and_a_map_built_at_a_program_struct_spelled_like_the_parameter_hold_its_bytes() {
    let body = struct_and_map_read("V(x: 3, y: 4)", "V(x: 5, y: 6)");
    assert_program_with_own_v(STRUCT_V, &body, "2 3/4\n1 5/6");
}

/// The same builders at the program's enum `V` hold its tag.
#[test]
fn a_struct_and_a_map_built_at_a_program_enum_spelled_like_the_parameter_hold_its_tag() {
    let body = struct_and_map_read("V.Low", "V.High");
    assert_program_with_own_v(ENUM_V, &body, "2 low\n1 high");
}

/// A generic class's method compiled at the program's class `V` builds a
/// list holding counted references to it, and the instance releases the
/// element its own `[V]` field holds.
#[test]
fn a_module_class_method_at_a_program_class_spelled_like_its_parameter_counts_its_elements() {
    assert_program_with_own_v(CLASS_V, &method_read("V(\"a\" + \"b\")"), "2 ab");
}

/// The same method compiled at the program's bitwise struct `V` builds a
/// list of its bytes.
#[test]
fn a_module_class_method_at_a_program_struct_spelled_like_its_parameter_holds_its_bytes() {
    assert_program_with_own_v(STRUCT_V, &method_read("V(x: 1, y: 2)"), "2 1/2");
}

/// The same method at the program's enum `V` builds a list of its tags.
#[test]
fn a_module_class_method_at_a_program_enum_spelled_like_its_parameter_holds_its_tag() {
    assert_program_with_own_v(ENUM_V, &method_read("V.High"), "2 high");
}

/// A module's generic class instantiated at the program's class `V` is
/// released at that class: the argument names the program's type, not the
/// class's own parameter left unbound, so each member written at the
/// parameter releases what it holds. `held` builds the instance and `read`
/// reads the string `main` prints out of it.
fn assert_class_holding_own_v(held: &str, read: &str, expected: &str) {
    let body = format!("    let h = {held}\n    let s = {read}\n    println(s)\n");
    assert_program_with_own_v(CLASS_V, &body, expected);
}

#[test]
fn a_module_class_at_a_program_class_spelled_like_its_parameter_releases_its_list_elements() {
    assert_class_holding_own_v(
        "Box<V>(V(\"a\" + \"b\"))",
        "f\"{h.items.length()} {named(h.items[0])}\"",
        "1 ab",
    );
}

#[test]
fn a_module_class_nested_at_a_program_class_spelled_like_its_parameter_releases_both_levels() {
    assert_class_holding_own_v(
        "Box<Box<V>>(Box<V>(V(\"a\" + \"b\")))",
        "named(h.items[0].items[0])",
        "ab",
    );
}

#[test]
fn a_module_class_at_a_program_class_spelled_like_its_parameter_releases_its_map_values() {
    assert_class_holding_own_v(
        "Keyed<V>(\"k\", V(\"a\" + \"b\"))",
        "f\"{h.entries.length()}\"",
        "1",
    );
}

#[test]
fn a_module_class_at_a_program_class_spelled_like_its_parameter_releases_its_optional() {
    assert_class_holding_own_v(
        "Maybe<V>(V(\"a\" + \"b\"))",
        "match h.value\n        Some(v): named(v)\n        None: \"none\"",
        "ab",
    );
}
