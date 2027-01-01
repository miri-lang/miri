// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Tests for borrow inference over whole programs: a binding read out of a
//! value the body owns borrows from it while nothing changes that value, and
//! a call handed the value as its receiver changes it unless its callee only
//! reads its receiver.

use crate::mir::utils::find_local_idx;
use miri::mir::Local;
use miri::pipeline::Pipeline;

/// The names of the locals the binding `name` of the body `function` of
/// `source` borrows from, after every pass up to reference counting; with
/// the body, to show when a test fails.
fn owners_of(source: &str, function: &str, name: &str) -> (Vec<String>, String) {
    let (bodies, facts) = Pipeline::new()
        .get_mir_program_with_rc(source)
        .expect("the program compiles");
    let (body, facts) = bodies
        .iter()
        .zip(facts.iter())
        .find(|((symbol, _), _)| symbol == function || symbol.ends_with(&format!(".{function}")))
        .map(|((_, body), facts)| (body, facts))
        .unwrap_or_else(|| panic!("no body named {function}"));
    let local = find_local_idx(body, name).unwrap_or_else(|| panic!("no local {name}:\n{body}"));
    let owners = (facts.ownership().borrowed_locals.get(&Local(local)))
        .into_iter()
        .flatten()
        .filter_map(|owner| {
            body.local_decls[owner.0]
                .name
                .as_deref()
                .map(str::to_string)
        })
        .collect();
    (owners, body.to_string())
}

/// `Pack`, an enum with a drop hook whose `size` only reads its receiver and
/// whose `clear` replaces it. A match names a value of it rather than
/// copying it.
const PACK: &str = r#"
class Item
    public var n int

enum Pack
    Two(Item, Item)
    Empty

    fn drop(self)
        println("dropped")

    fn size(self) int
        match self
            Pack.Two(_, _): return 2
            Pack.Empty: return 0

    fn clear(self)
        self = Pack.Empty
"#;

/// `main`, matching `p` and running `call` in the arm before reading a
/// field of the payload binding `a`.
fn matching_pack(call: &str) -> String {
    format!(
        "{PACK}
fn main()
    var p = Pack.Two(Item(n: 1), Item(n: 2))
    match p
        Pack.Two(a, _)
            {call}
            let _k = a.n
        Pack.Empty: println(\"none\")
"
    )
}

/// A method that only reads its receiver leaves the payload a binding reads
/// out of it alive.
#[test]
fn a_payload_binding_borrows_across_a_method_reading_the_matched_value() {
    let (owners, body) = owners_of(&matching_pack("let _n = p.size()"), "main", "a");
    assert!(
        owners.iter().any(|owner| owner == "p"),
        "{owners:?}\n{body}"
    );
}

/// A method replacing its receiver releases the payload a binding reads out
/// of it, so the binding cannot borrow from the matched value.
#[test]
fn a_method_replacing_the_matched_value_ends_the_borrow() {
    let (owners, body) = owners_of(&matching_pack("p.clear()"), "main", "a");
    assert!(
        !owners.iter().any(|owner| owner == "p"),
        "{owners:?}\n{body}"
    );
}

/// A borrow's range runs to its last read: a binding read only before the
/// method replacing the matched value borrows from it.
#[test]
fn a_payload_binding_read_only_before_the_matched_value_is_replaced_borrows() {
    let source = format!(
        "{PACK}
fn main()
    var p = Pack.Two(Item(n: 1), Item(n: 2))
    match p
        Pack.Two(a, _)
            let _k = a.n
            p.clear()
        Pack.Empty: println(\"none\")
"
    );
    let (owners, body) = owners_of(&source, "main", "a");
    assert!(
        owners.iter().any(|owner| owner == "p"),
        "{owners:?}\n{body}"
    );
}

/// The payload binding of a matched optional borrows from it across
/// `is_some`, which only reads its receiver.
#[test]
fn a_payload_binding_borrows_across_a_method_reading_the_optional() {
    let source = r#"
class Token
    public var id int
    fn drop(self)
        println(f"released {self.id}")

fn main()
    let p Token? = Some(Token(id: 3))
    match p
        Some(r)
            println(f"has {p.is_some()}")
            println(f"{r.id}")
        None: println("none")
"#;
    let (owners, body) = owners_of(source, "main", "r");
    assert!(
        owners.iter().any(|owner| owner == "p"),
        "{owners:?}\n{body}"
    );
}

/// A function that only reads the matched value it is lent leaves the
/// payload a binding reads out of it alive.
#[test]
fn a_payload_binding_borrows_across_a_function_reading_the_matched_value() {
    let source = matching_pack("let _n = count(p)")
        + "
fn count(p Pack) int
    return p.size()
";
    let (owners, body) = owners_of(&source, "main", "a");
    assert!(
        owners.iter().any(|owner| owner == "p"),
        "{owners:?}\n{body}"
    );
}

/// A function replacing the matched value it is lent, through a method that
/// replaces its receiver, releases the payload a binding reads out of it, so
/// the binding cannot borrow from the matched value.
#[test]
fn a_function_replacing_the_matched_value_ends_the_borrow() {
    let source = matching_pack("wipe(out p)")
        + "
fn wipe(p out Pack)
    p.clear()
";
    let (owners, body) = owners_of(&source, "main", "a");
    assert!(
        !owners.iter().any(|owner| owner == "p"),
        "{owners:?}\n{body}"
    );
}

/// `main`, matching the `pack` field of a holder and running `store` in the
/// arm before reading a field of the payload binding `a`.
fn matching_held_pack(store: &str) -> String {
    format!(
        "{PACK}
class Holder
    public var pack Pack
    public var count int

fn main()
    var h = Holder(pack: Pack.Two(Item(n: 1), Item(n: 2)), count: 0)
    match h.pack
        Pack.Two(a, _)
            {store}
            let _k = a.n
        Pack.Empty: println(\"none\")
"
    )
}

/// A store to a field beside the matched one leaves the payload a binding
/// reads out of it where it was, so the binding borrows from the holder.
#[test]
fn a_payload_binding_borrows_across_a_store_beside_the_matched_field() {
    let (owners, body) = owners_of(&matching_held_pack("h.count = 1"), "main", "a");
    assert!(
        owners.iter().any(|owner| owner == "h"),
        "{owners:?}\n{body}"
    );
}

/// A store to the matched field itself releases the payload a binding reads
/// out of it, so the binding cannot borrow from the holder.
#[test]
fn a_store_to_the_matched_field_ends_the_borrow() {
    let (owners, body) = owners_of(&matching_held_pack("h.pack = Pack.Empty"), "main", "a");
    assert!(
        !owners.iter().any(|owner| owner == "h"),
        "{owners:?}\n{body}"
    );
}

/// Every borrow of the body `function` of `source`, as the borrowing local's
/// name (or `_N` for a temporary) with the names of its owners; with the
/// body, to show when a test fails.
fn borrows_of(source: &str, function: &str) -> (Vec<(String, Vec<String>)>, String) {
    let (bodies, facts) = Pipeline::new()
        .get_mir_program_with_rc(source)
        .expect("the program compiles");
    let (body, facts) = bodies
        .iter()
        .zip(facts.iter())
        .find(|((symbol, _), _)| symbol == function || symbol.ends_with(&format!(".{function}")))
        .map(|((_, body), facts)| (body, facts))
        .unwrap_or_else(|| panic!("no body named {function}"));
    let name = |local: &Local| {
        (body.local_decls[local.0].name.as_deref())
            .map_or_else(|| format!("_{}", local.0), str::to_string)
    };
    let borrows = (facts.ownership().borrowed_locals.iter())
        .map(|(local, owners)| (name(local), owners.iter().map(name).collect()))
        .collect();
    (borrows, body.to_string())
}

/// A store to the matched field of a holder, while a binding read out of the
/// payload is still read, leaves the match subject borrowing from the holder
/// to its own last read, so the enum keeps one holder and its hook runs at
/// the store; the binding takes a reference of its own to what it reads.
#[test]
fn a_payload_binding_read_past_a_store_to_the_matched_field_holds_its_own_reference() {
    let (borrows, body) = borrows_of(&matching_held_pack("h.pack = Pack.Empty"), "main");
    assert!(
        !borrows.iter().any(|(local, _)| local == "a"),
        "{borrows:?}\n{body}"
    );
    assert!(
        (borrows.iter()).any(
            |(local, owners)| local.starts_with('_') && owners.iter().any(|owner| owner == "h")
        ),
        "{borrows:?}\n{body}"
    );
}

/// A hook run by overwriting a field beside the matched one receives only
/// the overwritten value. The holder is a resource, which no other name
/// holds, so the hook cannot reach the payload and the binding borrows.
#[test]
fn a_payload_binding_borrows_across_overwriting_a_hooked_value_beside_the_matched_field() {
    let source = format!(
        "{PACK}
class Token
    public var id int
    fn drop(self)
        println(f\"released {{self.id}}\")

class Holder
    public var pack Pack
    public var other Token

fn main()
    var h = Holder(pack: Pack.Two(Item(n: 1), Item(n: 2)), other: Token(id: 9))
    match h.pack
        Pack.Two(a, _)
            h.other = Token(id: 3)
            let _k = a.n
        Pack.Empty: println(\"none\")
"
    );
    let (owners, body) = owners_of(&source, "main", "a");
    assert!(
        owners.iter().any(|owner| owner == "h"),
        "{owners:?}\n{body}"
    );
}

/// An instance that is no resource may be held by another name, here the
/// token a replaced closure captured, whose hook writes the read field
/// through it; so a read out of it cannot borrow across that release.
#[test]
fn a_read_out_of_a_shared_instance_takes_its_own_reference_across_a_release_beside_it() {
    let source = "
use system.collections.list

class Shelf
    public var items [int]
    public var cb fn() int

class Token
    public var id int
    public var shelf Shelf
    fn drop(self)
        self.shelf.items = List([7])

fn main()
    var h = Shelf(items: List([1, 2, 3]), cb: fn() int: 0)
    let t = Token(id: 1, shelf: h)
    h.cb = fn() int: t.id
    let x = h.items
    h.cb = fn() int: 5
    println(f\"{x[0]}\")
";
    let (owners, body) = owners_of(source, "main", "x");
    assert!(owners.is_empty(), "{owners:?}\n{body}");
}

/// `main`, matching the `pack` field of a holder whose `items` field beside
/// it is a list of hooked tokens, and running `store` in the arm before
/// reading a field of the payload binding `a`.
fn matching_pack_beside_tokens(store: &str) -> String {
    format!(
        "use system.collections.list
{PACK}
class Token
    public var id int
    fn drop(self)
        println(f\"released {{self.id}}\")

class Holder
    public var pack Pack
    public var items [Token]

fn main()
    var h = Holder(pack: Pack.Two(Item(n: 1), Item(n: 2)), items: List([Token(id: 9)]))
    match h.pack
        Pack.Two(a, _)
            {store}
            let _k = a.n
        Pack.Empty: println(\"none\")
"
    )
}

/// The copy-on-write check, the copy and the store of an element store into
/// the list beside the matched field reach only that list, and the hook of
/// the token it replaces receives only that token. The holder is a resource,
/// which no other name holds, so the binding borrows from the holder.
#[test]
fn a_payload_binding_borrows_across_an_element_store_beside_the_matched_field() {
    for store in ["h.items[0] = Token(id: 3)", "h.items.remove_at(0)"] {
        let (owners, body) = owners_of(&matching_pack_beside_tokens(store), "main", "a");
        assert!(
            owners.iter().any(|owner| owner == "h"),
            "{store}: {owners:?}\n{body}"
        );
    }
}

/// A call handed the matched field itself may replace the payload a binding
/// reads out of it, so the binding cannot borrow from the holder.
#[test]
fn a_call_handed_the_matched_field_ends_the_borrow() {
    let (owners, body) = owners_of(&matching_pack_beside_tokens("h.pack.clear()"), "main", "a");
    assert!(
        !owners.iter().any(|owner| owner == "h"),
        "{owners:?}\n{body}"
    );
}

/// A caller may lend a parameter from a place a drop hook can write, so a
/// read out of a parameter that is no resource cannot borrow across a
/// release that may run a hook, even of a value no owner holds.
#[test]
fn a_read_out_of_a_parameter_takes_its_own_reference_across_a_hooked_release() {
    let source = "
use system.collections.list

class Token
    public var id int
    fn drop(self)
        println(\"released\")

fn make() Token: Token(id: 5)

fn first(l [String]) int
    let s = l[0]
    make()
    return s.length()

fn main()
    let l = List([\"abc\"])
    println(f\"{first(l)}\")
";
    let (owners, body) = owners_of(source, "first", "s");
    assert!(owners.is_empty(), "{owners:?}\n{body}");
}

/// A program lending the resource `t` to a call through a conditional whose
/// other branch is `other`.
fn lending_token_beside(other: &str) -> String {
    format!(
        r#"
class Token
    var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println("dropped")

fn looked_at(t Token?) int
    match t
        Some(v): v.id
        None: 0

fn main()
    let t = Token(5)
    println(f"{{looked_at(t if t.id == 5 else {other})}}")
"#
    )
}

/// Whether a temporary of `main` borrows from the binding `t`.
fn a_temporary_borrows_t(source: &str) -> (bool, String) {
    let (borrows, body) = borrows_of(source, "main");
    let borrows_t = (borrows.iter())
        .any(|(local, owners)| local.starts_with('_') && owners.iter().any(|owner| owner == "t"));
    (borrows_t, body)
}

/// The absent value holds no reference, so the temporary holding the
/// conditional's value borrows `t` on the path that lends it, and the
/// resource keeps its one holder across the call.
#[test]
fn a_resource_lent_through_a_branch_beside_none_is_borrowed() {
    let (borrows_t, body) = a_temporary_borrows_t(&lending_token_beside("None"));
    assert!(borrows_t, "{body}");
}

/// A value built by the other branch lives in a slot beside the temporary,
/// which borrows it there and `t` on the path that lends it: the resource
/// keeps its one holder, and the slot releases the value built.
#[test]
fn a_resource_lent_through_a_branch_beside_a_fresh_value_is_borrowed() {
    let source = lending_token_beside("Some(Token(6))");
    let (borrows, body) = borrows_of(&source, "main");
    let borrows_t_and_a_slot = (borrows.iter()).any(|(local, owners)| {
        local.starts_with('_')
            && owners.iter().any(|owner| owner == "t")
            && owners.iter().any(|owner| owner.starts_with('_'))
    });
    assert!(borrows_t_and_a_slot, "{borrows:?}\n{body}");
}

/// Two branch values of one call reading the same binding each borrow it:
/// the second copy of the whole binding takes no reference, so it leaves
/// the binding as the first borrow found it.
#[test]
fn two_branch_values_of_one_call_reading_one_binding_both_borrow_it() {
    let source = r#"
class Token
    var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println("dropped")

fn both(a Token, b Token) int: a.id * 10 + b.id

fn main()
    let t = Token(1)
    let u = Token(2)
    for i in 0..3
        println(f"{both(t if i == 0 else u, t if i == 1 else u)}")
"#;
    let (borrows, body) = borrows_of(source, "main");
    let views_of_t = (borrows.iter())
        .filter(|(local, owners)| local.starts_with('_') && owners.iter().any(|owner| owner == "t"))
        .count();
    assert_eq!(views_of_t, 2, "{borrows:?}\n{body}");
}

/// `main`, binding `v` to an entry of the map `m` of handles and running
/// `middle` before `v` is read.
fn binding_a_map_entry(middle: &str) -> String {
    format!(
        "
class Handle
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(\"closed\")

fn main()
    var m = {{\"a\": Handle(1), \"b\": Handle(2)}}
    let other = Handle(3)
    let spare = Handle(4)
    let v = m[\"a\"]
    {middle}
    println(f\"{{v.id}} {{other.id}}\")
"
    )
}

/// A binding of a map's entry borrows it: the map keeps the one reference.
/// A hook run by a value beside the map, as its scope ends, cannot reach the
/// entry.
#[test]
fn a_binding_of_a_map_entry_borrows_from_the_map() {
    for middle in [
        "let _n = v.id",
        "if other.id > 0
        let gone = spare
        let _n = gone.id",
    ] {
        let (owners, body) = owners_of(&binding_a_map_entry(middle), "main", "v");
        assert!(
            owners.iter().any(|owner| owner == "m"),
            "across `{middle}`: {owners:?}\n{body}"
        );
    }
}

/// A write to the map, or binding it afresh, may release the entry, so a
/// binding read past it holds a reference of its own.
#[test]
fn a_binding_of_a_map_entry_read_past_a_write_to_the_map_holds_its_own_reference() {
    for middle in [
        "m[\"a\"] = Handle(5)",
        "m.remove(\"a\")",
        "m.clear()",
        "m = {\"a\": Handle(6)}",
    ] {
        let (owners, body) = owners_of(&binding_a_map_entry(middle), "main", "v");
        assert!(owners.is_empty(), "across `{middle}`: {owners:?}\n{body}");
    }
}

/// `main`, binding `name` to a string two class fields below `cellar`, whose
/// classes are resources, and running `middle` before `name` is read. `box` is
/// a second name for the crate holding the string.
fn reading_a_string_below_a_cellar(middle: &str) -> String {
    format!(
        "
use system.collections.list

class Crate
    public var mark String
    fn init(id int)
        self.mark = f\"crate {{id}}\"
    public fn refill(id int)
        self.mark = f\"crate {{id}}\"
    fn drop(self)
        println(\"closed\")

class Cellar
    public var box Crate
    public var count int
    fn init(id int)
        self.box = Crate(id)
        self.count = id

fn refilled(box out Crate) int
    box.refill(88)
    return 1

fn counted(count int, box out Crate) int
    box.refill(77)
    return count

fn crates(id int) [Crate]
    return List([Crate(id)])

fn main()
    var cellar = Cellar(1)
    var unrelated = Crate(2)
    var other = Crate(3)
    let spare = Crate(4)
    let box = cellar.box
    let name = cellar.box.mark
    {middle}
    println(f\"{{name}} {{box.mark}} {{other.mark}}\")
"
    )
}

/// Nothing these are handed leads to the cellar, so what they release is not
/// the string.
#[test]
fn a_string_below_a_resource_is_borrowed_past_what_cannot_reach_the_resource() {
    for middle in [
        "let _n = crates(5)",
        "let _n = refilled(out unrelated)",
        "unrelated.refill(6)",
        "other = spare",
    ] {
        let (owners, body) = owners_of(&reading_a_string_below_a_cellar(middle), "main", "name");
        assert!(
            owners.iter().any(|owner| owner == "cellar"),
            "across `{middle}`: {owners:?}\n{body}"
        );
    }
}

/// `box` and `cellar.box` lead to the crate holding the string, whether or
/// not another argument names the cellar.
#[test]
fn a_string_below_a_resource_holds_its_own_reference_past_a_call_given_a_second_name() {
    for middle in [
        "box.refill(6)",
        "let _n = counted(cellar.count, out cellar.box)",
        "let _n = refilled(out cellar.box)",
    ] {
        let (owners, body) = owners_of(&reading_a_string_below_a_cellar(middle), "main", "name");
        assert!(owners.is_empty(), "across `{middle}`: {owners:?}\n{body}");
    }
}

/// `Bin`, whose method `body` reads the first element of its receiver into
/// `e` and builds a fresh connection from it for its function parameter `f`,
/// which may reach the receiver another way. Building the connection calls
/// its constructor, which replaces the bin a field holds and so may release
/// the one `e` is read through.
fn building_from_the_receiver(body: &str) -> String {
    format!(
        "
use system.collections.list

class Conn
    public var id int
    var origin Bin?
    fn init(id int)
        self.id = id
        self.origin = None
    fn drop(self)
        println(f\"closed {{self.id}}\")

class Bin
    var items List<Conn>
    fn init()
        self.items = List<Conn>()
    fn built(f fn(Conn) bool) bool
{body}

fn main()
    let bin = Bin()
    println(f\"{{bin.built(fn(c Conn) bool: c.id > 0)}}\")
"
    )
}

/// The constructor is handed the fresh connection before anything ties it
/// to `f`: the call through `f` that does runs only once `e` is last read,
/// so `e` borrows from the receiver across the constructor.
#[test]
fn a_binding_borrows_across_a_call_handed_a_value_tied_to_its_owner_only_later() {
    let source =
        building_from_the_receiver("        let e = self.items[0]\n        return f(Conn(e.id))");
    let (owners, body) = owners_of(&source, "built", "e");
    assert!(
        owners.iter().any(|owner| owner == "self"),
        "{owners:?}\n{body}"
    );
}

/// Around a loop the call through `f` runs before the constructor's next
/// pass, so the connection it was handed is tied to the receiver there, and
/// `e` takes a reference of its own.
#[test]
fn a_binding_holds_its_own_reference_across_a_call_a_loop_ties_to_its_owner_first() {
    let source = building_from_the_receiver(
        "        var ok = false\n        for i in 0..2\n            let e = self.items[0]\n            ok = f(Conn(e.id))\n        return ok",
    );
    let (owners, body) = owners_of(&source, "built", "e");
    assert!(owners.is_empty(), "{owners:?}\n{body}");
}

/// `main` over a list of strings: `y` reads its first element, then `steps`
/// run.
fn rebinding_an_element(steps: &str) -> String {
    format!(
        "
use system.collections.list

fn main()
    var l = List<String>()
    l.push(\"a\")
    var y = l[0]
{steps}
"
    )
}

/// A read between the change and the redefinition reads the first value,
/// which the change released, so `y` takes a reference of its own.
#[test]
fn a_binding_read_after_a_change_and_before_its_redefinition_holds_its_own_reference() {
    let source =
        rebinding_an_element("    l[0] = \"b\"\n    println(y)\n    y = l[0]\n    println(y)");
    let (owners, body) = owners_of(&source, "main", "y");
    assert!(owners.is_empty(), "{owners:?}\n{body}");
}

/// `y = y + Num(n)` stores into the slot `y` keeps its own values in and
/// then names that value. Two such stores in one nested block write the
/// slot after the last read of what the first stored and before `y` names
/// the second, so `y` borrows from the slot and from the list.
#[test]
fn a_variable_stored_into_twice_in_a_nested_block_borrows_from_its_own_slot() {
    let source = "
use system.ops
use system.collections.list

class Num implements Addable
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f\"closed {self.id}\")
    public fn concat(other Num) Num
        return Num(self.id + other.id)

fn main()
    var l = List<Num>()
    l.push(Num(1))
    var y = l[0]
    if l.length() > 0
        y = y + Num(3)
        y = y + Num(4)
    println(f\"{y.id}\")
";
    let (owners, body) = owners_of(source, "main", "y");
    assert!(
        owners.iter().any(|owner| owner == "y$own") && owners.iter().any(|owner| owner == "l"),
        "{owners:?}\n{body}"
    );
}
