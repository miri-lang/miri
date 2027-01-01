// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Which methods write their receiver, read off small classes.

use super::*;
use crate::ast::types::TypeKind;
use crate::lexer::Lexer;
use crate::parser::Parser;
use crate::type_checker::context::{trait_lineage, TypeDefinition};

fn parse(source: &str) -> crate::ast::Program {
    let mut lexer = Lexer::new(source);
    let mut parser = Parser::new(&mut lexer, source);
    match parser.parse() {
        Ok(program) => program,
        Err(error) => panic!("the fixture should parse: {error:?}"),
    }
}

/// The name a class or trait is written with.
fn written_name(expression: &Expression) -> Option<String> {
    if let ExpressionKind::GenericType(inner, _, _) = &expression.node {
        return written_name(inner);
    }
    if let ExpressionKind::Type(ty, _) = &expression.node {
        let TypeKind::Custom(name, _) = &ty.kind else {
            return None;
        };
        return Some(name.clone());
    }
    let ExpressionKind::Identifier(name, _) = &expression.node else {
        return None;
    };
    Some(name.clone())
}

/// What the list runtime entry points the fixtures declare do, as their
/// stdlib declarations state it.
/// What a parsed program's calls are known to do without a type checker:
/// its runtime records, and no argument known to bind an `out` parameter.
fn runtime_only(runtime: &RuntimeEffects) -> Callees<'_> {
    Callees {
        runtime,
        binds_out: &binds_no_out_parameter,
    }
}

fn binds_no_out_parameter(_: &Expression, _: &[Expression], _: usize) -> bool {
    false
}

fn list_runtime() -> RuntimeEffects {
    use crate::runtime_effects::{ElementRole, ParamUse};
    let stated = [
        ("miri_rt_list_len", vec![ParamUse::Reads]),
        (
            "miri_rt_list_push",
            vec![ParamUse::Writes, ParamUse::Stores(ElementRole::Element)],
        ),
        (
            "miri_rt_list_reserve",
            vec![ParamUse::Writes, ParamUse::Scalar],
        ),
    ];
    (stated.into_iter())
        .map(|(name, params)| {
            (
                name.to_string(),
                std::rc::Rc::new(RuntimeEffect::new(params)),
            )
        })
        .collect()
}

/// What every `runtime` declaration of the standard library's collection
/// and string modules states.
fn stdlib_runtime() -> RuntimeEffects {
    let source = "
use system.string
use system.collections.list
use system.collections.set
use system.collections.map
use system.collections.array

fn main()
    return
";
    match crate::pipeline::Pipeline::new().frontend(source) {
        Ok(result) => result.type_checker.runtime_effects,
        Err(error) => panic!("the standard library should type-check: {error:?}"),
    }
}

/// The receiver writers `source` declares, as `Class.method`, sorted.
fn writers(source: &str) -> Vec<String> {
    let program = parse(source);
    let writes = ReceiverWrites::of(
        program.body.iter(),
        written_name,
        &runtime_only(&list_runtime()),
    );
    let mut names: Vec<String> = (writes.writers.iter())
        .map(|(class, method)| format!("{class}.{method}"))
        .collect();
    names.sort();
    names
}

/// A class over two runtime entry points of the list runtime: one that only
/// reads its argument and one that writes it.
const BAG: &str = r#"
class Bag
    runtime "core" fn miri_rt_list_len(l Self) int
    runtime "core" fn miri_rt_list_push(l Self, item int)

    fn size() int: miri_rt_list_len(self)

    fn add(item int)
        miri_rt_list_push(self, item)

    fn add_twice(item int)
        self.add(item)
        self.add(item)

    fn add_through_twice(item int)
        self.add_twice(item)

    fn is_small() bool: self.size() < 3
"#;

#[test]
fn a_runtime_call_writes_the_receiver_only_where_the_runtime_does_not_only_read() {
    let found = writers(BAG);
    assert!(found.contains(&"Bag.add".to_string()), "{found:?}");
    assert!(!found.contains(&"Bag.size".to_string()), "{found:?}");
}

#[test]
fn a_call_on_self_of_a_writer_writes_through_every_level() {
    let found = writers(BAG);
    for method in ["Bag.add_twice", "Bag.add_through_twice"] {
        assert!(found.contains(&method.to_string()), "{found:?}");
    }
    assert!(!found.contains(&"Bag.is_small".to_string()), "{found:?}");
}

#[test]
fn an_assignment_into_the_receiver_writes_it() {
    let found = writers(
        r#"
class Grid
    fn clear_first()
        self[0] = 0

    fn first() int: self[0]
"#,
    );
    assert_eq!(found, vec!["Grid.clear_first".to_string()]);
}

#[test]
fn a_call_on_self_of_a_method_with_no_body_anywhere_is_taken_to_write() {
    let found = writers(
        r#"
class Cell
    fn touch()
        self.missing()
"#,
    );
    assert_eq!(found, vec!["Cell.touch".to_string()]);
}

#[test]
fn a_trait_default_runs_as_the_implementing_class_method() {
    let found = writers(
        r#"
trait Filling
    fn fill(item int)
        self.add(item)

    fn peek() int: self.size()

class Bag implements Filling
    runtime "core" fn miri_rt_list_len(l Self) int
    runtime "core" fn miri_rt_list_push(l Self, item int)

    fn size() int: miri_rt_list_len(self)

    fn add(item int)
        miri_rt_list_push(self, item)
"#,
    );
    assert_eq!(found, vec!["Bag.add".to_string(), "Bag.fill".to_string()]);
}

/// A class whose methods hand `self` on in every way but the ones that
/// only read it.
const ALIASES: &str = r#"
fn consume(b out Bag)
    b.add(1)

class Bag
    runtime "core" fn miri_rt_list_len(l Self) int
    runtime "core" fn miri_rt_list_push(l Self, item int)
    runtime "core" fn miri_rt_list_reserve(l Self, capacity int)

    fn add(item int)
        miri_rt_list_push(self, item)

    fn reserve_through_a_binding(capacity int)
        var me = self
        miri_rt_list_reserve(me, capacity)

    fn reserve_through_a_cast(capacity int)
        miri_rt_list_reserve(self as Bag, capacity)

    fn hand_over()
        consume(out self)

    fn capture() int
        let f = fn() int: miri_rt_list_len(self)
        f()

    fn size() int: miri_rt_list_len(self as Bag)

    fn same(other Bag) bool: self == other

    fn first() int: self[0]

    fn described() String: f"{self}"

    fn itself() Bag: self
"#;

#[test]
fn a_use_of_the_receiver_that_does_not_only_read_it_writes_it() {
    let found = writers(ALIASES);
    for method in [
        "Bag.add",
        "Bag.reserve_through_a_binding",
        "Bag.reserve_through_a_cast",
        "Bag.hand_over",
        "Bag.capture",
    ] {
        assert!(found.contains(&method.to_string()), "{method} in {found:?}");
    }
}

#[test]
fn reading_the_receiver_writes_nothing_of_it() {
    let found = writers(ALIASES);
    for method in [
        "Bag.size",
        "Bag.same",
        "Bag.first",
        "Bag.described",
        "Bag.itself",
    ] {
        assert!(
            !found.contains(&method.to_string()),
            "{method} in {found:?}"
        );
    }
}

/// `sum += self` hands the receiver to the operator `sum + self` runs, as
/// `sum = sum + self` does: both only read it.
#[test]
fn adding_the_receiver_with_a_compound_assignment_writes_nothing_of_it() {
    let found = writers(
        r#"
class Bag
    fn added(total Bag) Bag
        var sum = total
        sum += self
        return sum

    fn added_plainly(total Bag) Bag
        var sum = total
        sum = sum + self
        return sum
"#,
    );
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn a_method_never_analysed_is_taken_to_write() {
    let writes = ReceiverWrites::default();
    assert!(writes.writes_receiver("List", "pop"));
    assert!(writes.writes_receiver("List", "length"));
    let analysed = ReceiverWrites::of(
        parse(BAG).body.iter(),
        written_name,
        &runtime_only(&list_runtime()),
    );
    assert!(!analysed.writes_receiver("Bag", "size"));
    assert!(analysed.writes_receiver("Bag", "no_such_method"));
    assert!(analysed.writes_receiver("Unseen", "size"));
}

#[test]
fn a_call_on_super_runs_the_parent_body_not_the_override() {
    let found = writers(
        r#"
class Base
    runtime "core" fn miri_rt_list_push(l Self, item int)

    fn add(item int)
        miri_rt_list_push(self, item)

    fn grow()
        self.add(1)

class Child extends Base
    fn grow()
        super.grow()
"#,
    );
    assert!(found.contains(&"Child.grow".to_string()), "{found:?}");
}

/// Every module of the standard library, parsed.
fn standard_library() -> Vec<crate::ast::Program> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/stdlib");
    let mut pending = vec![root];
    let mut programs = Vec::new();
    while let Some(directory) = pending.pop() {
        let entries = std::fs::read_dir(&directory)
            .unwrap_or_else(|e| panic!("the stdlib directory {directory:?} reads: {e}"));
        let mut paths: Vec<std::path::PathBuf> = entries
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .collect();
        paths.sort();
        for path in paths {
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|extension| extension == "mi") {
                let source = std::fs::read_to_string(&path)
                    .unwrap_or_else(|e| panic!("{path:?} reads: {e}"));
                programs.push(parse(&source));
            }
        }
    }
    programs
}

/// The methods of `class` the standard library's bodies make writers, and
/// those they make readers, each sorted.
fn split_of(writes: &ReceiverWrites, class: &str) -> (Vec<String>, Vec<String>) {
    let mut writers = Vec::new();
    let mut readers = Vec::new();
    for (owner, method) in writes.analysed.iter() {
        if owner != class {
            continue;
        }
        if writes.writers.contains(owner, method) {
            writers.push(method.to_string());
        } else {
            readers.push(method.to_string());
        }
    }
    writers.sort();
    readers.sort();
    (writers, readers)
}

/// `iterator` is listed among the writers because its body hands `self` to
/// the iterator's constructor, and handing the receiver to any function is
/// taken to write it.
///
/// TODO: a hand-off to a Miri function writes the receiver only through an
/// `out` parameter (a function that writes its parameter copies it on
/// entry), the rule `parameters::writes_argument` already applies to
/// parameters. Reading the callee's signature here would make `iterator` a
/// reader, and an explicit `.iterator()` on a shared collection would stop
/// copying the collection first; a `for` loop already calls it without the
/// copy.
#[test]
fn the_standard_library_collections_write_only_through_their_writers() {
    let programs = standard_library();
    let statements = programs.iter().flat_map(|program| program.body.iter());
    let writes = ReceiverWrites::of(statements, written_name, &runtime_only(&stdlib_runtime()));
    for (class, expected) in [
        (
            "List",
            vec![
                "clear",
                "insert",
                "iterator",
                "pop",
                "push",
                "push_copy",
                "remove",
                "remove_at",
                "reserve",
                "resize",
                "reverse",
                "set",
                "sort",
            ],
        ),
        (
            "Map",
            vec!["clear", "iterator", "remove", "set", "set_copy"],
        ),
        (
            "Set",
            vec!["add", "add_copy", "clear", "iterator", "remove"],
        ),
        ("Array", vec!["iterator", "reverse", "set", "sort"]),
    ] {
        let (writers, readers) = split_of(&writes, class);
        assert_eq!(
            writers, expected,
            "{class} writers; its readers are {readers:?}"
        );
        for reader in ["length", "clone"] {
            assert!(
                readers.contains(&reader.to_string()),
                "{class}.{reader} in {readers:?}"
            );
        }
    }
    for (class, reader) in [
        ("List", "element_at"),
        ("Array", "element_at"),
        ("Map", "nth_key"),
        ("Map", "nth_value"),
        ("Set", "nth_element"),
    ] {
        let (_, readers) = split_of(&writes, class);
        assert!(
            readers.contains(&reader.to_string()),
            "{class}.{reader} in {readers:?}"
        );
    }
    let (_, list_readers) = split_of(&writes, "List");
    for reader in [
        "get", "contains", "index_of", "first", "last", "is_empty", "equals", "hash",
    ] {
        assert!(
            list_readers.contains(&reader.to_string()),
            "List.{reader} in {list_readers:?}"
        );
    }
}

/// The `use` line of every module of the standard library but the preludes,
/// which every program has.
fn use_every_library_module() -> String {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/stdlib");
    let mut pending = vec![root.clone()];
    let mut modules = Vec::new();
    while let Some(directory) = pending.pop() {
        let entries = std::fs::read_dir(&directory)
            .unwrap_or_else(|e| panic!("the stdlib directory {directory:?} reads: {e}"));
        for path in entries.filter_map(|entry| entry.ok().map(|entry| entry.path())) {
            if path.is_dir() {
                pending.push(path);
                continue;
            }
            let is_source = path.extension().is_some_and(|extension| extension == "mi");
            let Some(module) = path.strip_prefix(&root).ok().filter(|_| is_source) else {
                continue;
            };
            let module = module
                .with_extension("")
                .to_string_lossy()
                .replace('/', ".");
            if !module.contains("prelude") {
                modules.push(format!("use {module}\n"));
            }
        }
    }
    modules.sort();
    modules.concat()
}

/// A call through a trait writes its receiver when the body of any type
/// implementing the trait does, and a program may call only these on a value
/// it was lent. A method that answers a question about its receiver is not
/// among them: a library type that caches in one (`length` counting on the
/// first call) makes every program lending the trait unable to ask. Keep
/// what it remembers out of the value instead, as `StringPieces` does.
#[test]
fn a_library_trait_is_written_only_by_the_methods_whose_job_is_to_write() {
    let source = format!("{}\nfn main()\n    return\n", use_every_library_module());
    let checker = match crate::pipeline::Pipeline::new().frontend(&source) {
        Ok(result) => result.type_checker,
        Err(error) => panic!("the standard library should type-check: {error:?}"),
    };
    let definitions = &checker.type_table.global_type_definitions;
    let mut asked = 0;
    let mut writers = Vec::new();
    for (name, definition) in definitions {
        let TypeDefinition::Trait(definition) = definition else {
            continue;
        };
        if !definition.module.starts_with("system") {
            continue;
        }
        let receiver = CalledReceiver::Owned {
            owner: name.clone(),
            is_collection: false,
        };
        for (_, declaring) in trait_lineage(definitions, name) {
            for method in declaring.methods.keys() {
                asked += 1;
                if (checker.receiver_writes.stated_fields(&receiver, method)).is_some() {
                    writers.push(format!("{}.{method}", definition.name));
                }
            }
        }
    }
    writers.sort();
    writers.dedup();
    assert_eq!(writers, ["Iterator.next"]);
    assert!(
        asked > 40,
        "only {asked} methods of library traits were asked"
    );
}

/// The methods MIR lowering intercepts by name and lowers to a write of the
/// receiver it routes through `method_dispatch::with_mutated_receiver`, as
/// `dispatch::try_lower_collection_intrinsic` spells them. Dispatch keeps no
/// table of them, so they are listed here: lowering finds the parameters a
/// body writes through `ReceiverWrites`, and an intercepted writer it does
/// not report would reach a parameter with no copy taken on entry.
const INTERCEPTED_WRITERS: [(&str, &str); 6] = [
    ("List", "push"),
    ("List", "insert"),
    ("List", "set"),
    ("Array", "set"),
    ("Map", "set"),
    ("Set", "add"),
];

#[test]
fn every_writer_lowering_intercepts_by_name_writes_its_receiver() {
    let programs = standard_library();
    let statements = programs.iter().flat_map(|program| program.body.iter());
    let writes = ReceiverWrites::of(statements, written_name, &runtime_only(&stdlib_runtime()));
    for (class, method) in INTERCEPTED_WRITERS {
        assert!(
            writes.analysed.contains(class, method),
            "{class}.{method} analysed"
        );
        assert!(
            writes.writers.contains(class, method),
            "{class}.{method} writes"
        );
    }
}

/// The methods `source` declares that replace their receiver whole, as
/// `Type.method`, sorted.
fn replacers(source: &str) -> Vec<String> {
    let program = parse(source);
    let writes = ReceiverWrites::of(
        program.body.iter(),
        written_name,
        &runtime_only(&list_runtime()),
    );
    let mut names: Vec<String> = (writes.replacers.iter())
        .map(|(owner, method)| format!("{owner}.{method}"))
        .collect();
    names.sort();
    names
}

#[test]
fn assigning_the_whole_receiver_replaces_it_through_every_call_on_self() {
    let found = replacers(
        r#"
enum Slot
    Full(int)
    Empty

    fn clear()
        self = Slot.Empty

    fn reset()
        self.clear()

    fn show() int
        return 0

class Cell
    var n int

    fn init(n int)
        self = Cell(n: n)

    fn set_n(n int)
        self.n = n
"#,
    );
    assert_eq!(found, vec!["Slot.clear", "Slot.reset"]);
}

/// The enum methods `source` declares that replace their receiver where no
/// call can restore it, as `Type.method`, sorted.
fn refused_replacers(source: &str) -> Vec<String> {
    let program = parse(source);
    let writes = ReceiverWrites::of(
        program.body.iter(),
        written_name,
        &runtime_only(&list_runtime()),
    );
    let mut names: Vec<String> = (writes.refused.iter())
        .map(|refused| format!("{}.{}", refused.owner, refused.method))
        .collect();
    names.sort();
    names
}

const BUILT_AND_LENT_SLOT: &str = r#"
enum Slot
    Full(int)
    Empty

    fn init()
        self = Slot.Empty

    fn drop(self)
        self.clear()

    fn equals(other Slot) bool
        self = Slot.Empty
        return true

    fn hash() int
        self.clear()
        return 0

    fn clear()
        self = Slot.Empty
"#;

#[test]
fn the_methods_building_releasing_or_lent_to_a_container_never_restore_a_receiver() {
    assert_eq!(replacers(BUILT_AND_LENT_SLOT), vec!["Slot.clear"]);
}

#[test]
fn a_method_building_releasing_or_lent_to_a_container_that_replaces_is_refused() {
    let found = refused_replacers(BUILT_AND_LENT_SLOT);
    assert_eq!(
        found,
        vec!["Slot.drop", "Slot.equals", "Slot.hash", "Slot.init"]
    );
}

/// What a parsed program's calls are known to do when the first argument of
/// every call to `take` binds an `out` parameter.
fn binding_take_out(runtime: &RuntimeEffects) -> Callees<'_> {
    Callees {
        runtime,
        binds_out: &binds_take_out,
    }
}

fn binds_take_out(callee: &Expression, _: &[Expression], index: usize) -> bool {
    matches!(&callee.node, ExpressionKind::Identifier(name, _) if name == "take") && index == 0
}

/// A class handing a field and an element of `self` to `take`, and a field
/// of `self` to `look`.
const HOLDER: &str = r#"
fn take(place int?, new int?) int?
    return new

fn look(place int?) int?
    return place

class Holder
    var slot int?
    var cells [int?]

    fn take_slot() int?
        return take(self.slot, None)

    fn take_cell(i int) int?
        return take(self.cells[i], None)

    fn peek_slot() int?
        return look(self.slot)
"#;

/// The receiver writers of `source` when `callees` says what its calls bind,
/// as `Class.method`, sorted.
fn writers_binding(source: &str, callees: &Callees) -> Vec<String> {
    let program = parse(source);
    let writes = ReceiverWrites::of(program.body.iter(), written_name, callees);
    let mut names: Vec<String> = (writes.writers.iter())
        .map(|(class, method)| format!("{class}.{method}"))
        .collect();
    names.sort();
    names
}

#[test]
fn a_field_or_element_of_self_handed_to_an_out_parameter_writes_the_receiver() {
    let runtime = list_runtime();
    let found = writers_binding(HOLDER, &binding_take_out(&runtime));
    assert_eq!(found, vec!["Holder.take_cell", "Holder.take_slot"]);
}

#[test]
fn a_field_or_element_of_self_handed_to_a_parameter_not_out_only_reads_the_receiver() {
    let runtime = list_runtime();
    let found = writers_binding(HOLDER, &runtime_only(&runtime));
    assert!(found.is_empty(), "{found:?}");
}
