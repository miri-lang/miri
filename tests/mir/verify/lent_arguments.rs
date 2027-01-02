// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Tests for the rule that a call which may release what its caller lends it
//! is never lent a value held only through a class field.
//!
//! The caller passes `h.node` beside `h`. Lent unretained to a callee that
//! replaces the node, it is reported; lent to a callee that only reads, or
//! read first into a local holding a reference of its own, it is not.

use crate::mir::analysis::heap_effects::{
    bag, block, body_of, call_into, call_returning_to, copy, definitions, field,
    field_writing_method, function, holder, int_list, keyed, local, node, read_only_function,
    registry, returning, runtime_call, set_of, shelf, span, statement, store, tally,
};
use crate::mir::utils::runtime_callee;
use miri::ast::literal::{IntegerLiteral, Literal};
use miri::ast::types::TypeKind;
use miri::mir::symbol::Symbol;
use miri::mir::type_facts::DropHookReach;
use miri::mir::verify::{verify_lent_arguments, VerificationViolation};
use miri::mir::{
    BasicBlock, Body, CallFlags, FieldSet, Operand, PlaceElem, Statement, StatementKind,
    TerminatorKind,
};
use miri::mir::{Constant, Local};
use miri::runtime_fns::rt;
use miri::type_checker::utils::{Instantiations, ResourceTypes};

/// `main`, calling `callee(h, arg)` with `h` its local 1.
fn caller(callee: &str, arg: Operand, setup: Vec<Statement>) -> Body {
    body_of(
        &[TypeKind::Void, holder(), node()],
        0,
        vec![
            block(
                setup,
                TerminatorKind::Call {
                    func: Operand::function(function(callee), span()),
                    args: vec![copy(local(1)), arg],
                    arg_modes: Vec::new(),
                    arg_handles: Vec::new(),
                    flags: miri::mir::CallFlags::default(),
                    destination: local(0),
                    target: Some(BasicBlock(1)),
                },
            ),
            returning(Vec::new()),
        ],
    )
}

fn violations(callee: Body, main: Body) -> Vec<(Symbol, VerificationViolation)> {
    let program = vec![(function("callee"), callee), (function("main"), main)];
    let definitions = definitions();
    let resources = ResourceTypes::of(&definitions, &Instantiations::new());
    verify_lent_arguments(
        &program,
        Symbol::link_name,
        &DropHookReach::new(&definitions, &resources),
    )
}

#[test]
fn a_field_lent_unretained_to_a_callee_that_may_release_it_is_reported() {
    let found = violations(
        field_writing_method_taking_node(),
        caller("callee", copy(field(1, 0)), Vec::new()),
    );
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].0, function("main"));
    assert!(
        found[0].1.message.contains("`_1.0`"),
        "{}",
        found[0].1.message
    );
}

/// A call the pass stamped quiet (`Body::quiet_calls`) is no credit to the
/// check, which decides on its own which callees are harmless: a false stamp
/// — the defect it guards — is still reported.
#[test]
fn a_field_lent_to_a_call_the_pass_falsely_stamped_quiet_is_reported() {
    let mut main = caller("callee", copy(field(1, 0)), Vec::new());
    crate::mir::analysis::heap_effects::stamp_quiet(&mut main, 0);
    let found = violations(field_writing_method_taking_node(), main);
    assert_eq!(found.len(), 1, "{found:?}");
}

#[test]
fn a_field_lent_to_a_callee_that_only_reads_is_not_reported() {
    let found = violations(
        read_only_function(),
        caller("callee", copy(field(1, 0)), Vec::new()),
    );
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn a_field_read_into_a_retained_local_first_is_not_reported() {
    let setup = vec![
        statement(StatementKind::IncRef(field(1, 0))),
        store(local(2), field(1, 0)),
    ];
    let found = violations(
        field_writing_method_taking_node(),
        caller("callee", copy(local(2)), setup),
    );
    assert!(found.is_empty(), "{found:?}");
}

/// `fn callee(h Holder, r Resource)`: copies `r`, whose release may run a
/// hook, retains the copy and releases it; with `hands_on`, it also moves
/// `r` on, so the copy may hold the last reference.
fn releasing_a_copy_of_its_parameter(hands_on: bool) -> Body {
    let hooked = TypeKind::Custom("Resource".to_string(), None);
    let mut statements = vec![
        store(local(3), local(2)),
        statement(StatementKind::IncRef(local(3))),
        statement(StatementKind::DecRef(local(3))),
    ];
    if hands_on {
        statements.push(statement(StatementKind::Assign(
            local(4),
            miri::mir::Rvalue::Use(Operand::Move(local(2))),
        )));
    }
    body_of(
        &[
            TypeKind::Void,
            holder(),
            hooked.clone(),
            hooked.clone(),
            hooked,
        ],
        2,
        vec![returning(statements)],
    )
}

/// Releasing a copy of a lent parameter leaves the caller's reference, so it
/// is no harm: a field lent to such a callee needs no reference of its own.
#[test]
fn a_field_lent_to_a_callee_releasing_only_a_copy_of_what_it_is_lent_is_not_reported() {
    let found = violations(
        releasing_a_copy_of_its_parameter(false),
        caller("callee", copy(field(1, 0)), Vec::new()),
    );
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn a_field_lent_to_a_callee_whose_copy_may_hold_the_last_reference_is_reported() {
    let found = violations(
        releasing_a_copy_of_its_parameter(true),
        caller("callee", copy(field(1, 0)), Vec::new()),
    );
    assert_eq!(found.len(), 1, "{found:?}");
}

/// `fn callee(h Holder, n Node)`: replaces the node `h` holds.
fn field_writing_method_taking_node() -> Body {
    let mut body = field_writing_method();
    body.arg_count = 2;
    body
}

/// `fn callee(self [int], f fn())`: a method on a list that calls `f`, so it
/// may release anything. With `clears`, it first clears its receiver in
/// place, which its caller made unique for it.
fn closure_calling_list_method(clears: bool) -> Body {
    let kinds = [TypeKind::Void, int_list(), TypeKind::Identifier];
    let call_closure = |target| call_into(copy(local(2)), Vec::new(), local(0), target);
    let blocks = if clears {
        vec![
            block(
                Vec::new(),
                runtime_call(rt::LIST_CLEAR, vec![copy(local(1))]),
            ),
            block(Vec::new(), call_closure(2)),
            returning(Vec::new()),
        ]
    } else {
        vec![block(Vec::new(), call_closure(1)), returning(Vec::new())]
    };
    let mut body = body_of(&kinds, 2, blocks);
    body.signature.receiver = Some(Local(1));
    body
}

/// `main`, calling `callee(s.items, f)` with `s` a `Shelf`, its local 1.
fn shelf_caller() -> Body {
    body_of(
        &[TypeKind::Void, shelf(), TypeKind::Identifier],
        0,
        vec![
            block(
                Vec::new(),
                call_returning_to("callee", vec![copy(field(1, 0)), copy(local(2))], 1),
            ),
            returning(Vec::new()),
        ],
    )
}

#[test]
fn a_field_receiver_lent_unretained_to_a_method_that_only_reads_it_is_reported() {
    let found = violations(closure_calling_list_method(false), shelf_caller());
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].1.message.contains("`_1.0`"),
        "{}",
        found[0].1.message
    );
}

#[test]
fn a_field_receiver_lent_to_a_method_writing_it_in_place_is_not_reported() {
    let found = violations(closure_calling_list_method(true), shelf_caller());
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn a_map_entry_of_a_field_lent_unretained_to_a_loud_callee_is_reported() {
    let key = Operand::Constant(Box::new(Constant {
        span: span(),
        ty: miri::ast::types::Type::new(TypeKind::Int, span()),
        literal: Literal::Integer(IntegerLiteral::I64(1)),
    }));
    let get = call_into(
        Operand::function(Symbol::runtime(runtime_callee(rt::MAP_GET_CHECKED)), span()),
        vec![copy(field(1, 0)), key],
        local(2),
        1,
    );
    let main = body_of(
        &[TypeKind::Void, registry(), node()],
        0,
        vec![
            block(Vec::new(), get),
            block(
                Vec::new(),
                call_returning_to("callee", vec![copy(local(1)), copy(local(2))], 2),
            ),
            returning(Vec::new()),
        ],
    );
    let found = violations(field_writing_method_taking_node(), main);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].1.message.contains("`_2`"),
        "{}",
        found[0].1.message
    );
}

/// `fn contains(self Set<T>, x T)`, shared by every element type: the
/// runtime matches `x` against the elements through whatever rule the set's
/// element type registered.
fn shared_set_contains() -> Body {
    let element = TypeKind::Generic("T".to_string(), miri::ast::bounds::Bounds::none());
    let mut body = body_of(
        &[TypeKind::Boolean, set_of(element.clone()), element],
        2,
        vec![
            block(
                Vec::new(),
                runtime_call(rt::SET_CONTAINS, vec![copy(local(1)), copy(local(2))]),
            ),
            returning(Vec::new()),
        ],
    );
    body.signature.receiver = Some(Local(1));
    body.generics.type_params.insert("T".to_string());
    body
}

/// [`shared_set_contains`] with its receiver spelled as lowering spells it
/// in the generic body: the bare class, with no type arguments, whose
/// elements are the type the body leaves open.
fn shared_set_contains_spelled_bare() -> Body {
    let mut body = shared_set_contains();
    body.local_decls[1].ty =
        miri::ast::types::Type::new(TypeKind::Custom("Set".to_string(), None), span());
    body
}

/// `main`, calling `callee(c.s, x)` with `c` a `holder_kind`, its local 1,
/// and `x` an `element`.
fn set_searching_caller(holder_kind: TypeKind, element: TypeKind) -> Body {
    body_of(
        &[TypeKind::Boolean, holder_kind, element],
        0,
        vec![
            block(
                Vec::new(),
                call_returning_to("callee", vec![copy(field(1, 0)), copy(local(2))], 1),
            ),
            returning(Vec::new()),
        ],
    )
}

#[test]
fn a_field_set_lent_unretained_to_a_search_running_program_code_is_reported() {
    let found = violations(shared_set_contains(), set_searching_caller(bag(), keyed()));
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].1.message.contains("`_1.0`"),
        "{}",
        found[0].1.message
    );
}

/// `Map<int, Node>.get`'s search, its receiver spelled as the class a
/// monomorphized method names it by, so only the key type decides what the
/// search runs.
fn map_slot_of_spelled_as_its_class() -> Body {
    use miri::ast::types::Type;
    let argument = |kind| miri::ast::type_arguments::type_argument(Type::new(kind, span()));
    let map = TypeKind::Custom(
        "Map".to_string(),
        Some(vec![argument(TypeKind::Int), argument(node())]),
    );
    let mut body = body_of(
        &[TypeKind::Int, map, TypeKind::Int],
        2,
        vec![
            block(
                Vec::new(),
                runtime_call(rt::MAP_SLOT_OF, vec![copy(local(1)), copy(local(2))]),
            ),
            returning(Vec::new()),
        ],
    );
    body.signature.receiver = Some(Local(1));
    body
}

/// A map is searched by its keys: a field map from ints to class values,
/// lent to a search, runs no code that could release it.
#[test]
fn a_field_map_from_ints_lent_to_a_key_search_is_not_reported() {
    let found = violations(
        map_slot_of_spelled_as_its_class(),
        set_searching_caller(registry(), TypeKind::Int),
    );
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn a_field_set_of_ints_lent_to_a_search_is_not_reported() {
    let found = violations(
        shared_set_contains(),
        set_searching_caller(tally(), TypeKind::Int),
    );
    assert!(found.is_empty(), "{found:?}");
}

/// The receiver of the generic body is spelled as the bare class; the search
/// is still decided by what the caller hands it, a set of ints.
#[test]
fn a_field_set_of_ints_lent_to_a_search_whose_receiver_is_spelled_bare_is_not_reported() {
    let found = violations(
        shared_set_contains_spelled_bare(),
        set_searching_caller(tally(), TypeKind::Int),
    );
    assert!(found.is_empty(), "{found:?}");
}

/// The bare spelling hides nothing: a set of a class with its own `equals`
/// handed to the same search is still reported.
#[test]
fn a_field_set_lent_to_a_search_whose_receiver_is_spelled_bare_running_program_code_is_reported() {
    let found = violations(
        shared_set_contains_spelled_bare(),
        set_searching_caller(bag(), keyed()),
    );
    assert_eq!(found.len(), 1, "{found:?}");
}

/// A method replacing one resource field while it reads a resource it is
/// lent, called with the field beside it.
const SWAPPING: &str = r#"
class Node
    public var val int
    fn drop()
        println(f"drop {self.val}")

class Probe
    public var held Node
    public var other Node

    fn swapped(n Node)
        self.held = Node(n.val)
        println(f"{n.val}")

fn probe() Probe
    return Probe(held: Node(1), other: Node(2))

fn main()
"#;

/// A method lent the field beside the one it overwrites.
const LENDING_A_FIELD: &str = "    var p = probe()\n    p.swapped(p.other)\n";

/// What the check finds in [`SWAPPING`] with `main` after reference counting,
/// `amend` applied to the call of `swapped` first.
fn found_in_swapping(main: &str, amend: impl Fn(&mut Vec<Operand>, &mut CallFlags)) -> Vec<String> {
    found_in(&format!("{SWAPPING}{main}"), amend)
}

/// What the check finds in the program `source` after reference counting,
/// `amend` applied to the call of `swapped` its `main` makes first.
fn found_in(source: &str, amend: impl Fn(&mut Vec<Operand>, &mut CallFlags)) -> Vec<String> {
    let (mut bodies, _) = miri::pipeline::Pipeline::new()
        .get_mir_program_with_rc(source)
        .expect("the program compiles");
    let mut amended = 0;
    for (name, body) in &mut bodies {
        let calls = (body.basic_blocks.iter_mut()).filter_map(|data| data.terminator.as_mut());
        for terminator in calls.filter(|_| name == "main") {
            let TerminatorKind::Call {
                func, args, flags, ..
            } = &mut terminator.kind
            else {
                continue;
            };
            let calls_swapped = (func.called_symbol())
                .is_some_and(|symbol| symbol.to_string().ends_with("swapped"));
            if calls_swapped {
                amend(args, flags);
                amended += 1;
            }
        }
    }
    assert_eq!(amended, 1, "main calls swapped once");
    let (_, main) = (bodies.iter().find(|(name, _)| name == "main")).expect("main");
    let hooks = DropHookReach::new(main.rc_classifier.definitions(), &main.resource_types);
    verify_lent_arguments(&bodies, String::clone, &hooks)
        .into_iter()
        .map(|(name, violation)| format!("{name}: {}", violation.message))
        .collect()
}

/// The field the method leaves alone is lent with no reference of its own,
/// and the check works out from the method's body that it stands.
#[test]
fn a_field_beside_the_one_the_method_overwrites_is_not_reported() {
    let found = found_in_swapping(LENDING_A_FIELD, |args, _| {
        let lent = args[1].place().expect("a place");
        assert_eq!(lent.projection, [PlaceElem::Field(1)], "lent in place");
    });
    assert!(found.is_empty(), "{found:?}");
}

/// Two elements at two different constant indexes are two places, so the
/// field of one is lent in place while the method overwrites the other's; at
/// the receiver's own index it is reported.
#[test]
fn a_field_of_an_element_at_another_constant_index_is_not_reported() {
    let main = "    var ps = [probe(), probe()]\n    ps[1].swapped(ps[0].held)\n";
    let found = found_in_swapping(main, |args, _| {
        let lent = args[1].place().expect("a place");
        assert_eq!(lent.projection.len(), 2, "lent in place: {lent:?}");
    });
    assert!(found.is_empty(), "{found:?}");
    let found = found_in_swapping(main, |args, _| {
        let receiver = args[0].place().expect("a place").clone();
        args[1] = Operand::Copy(receiver.field(0));
    });
    assert_eq!(found.len(), 1, "{found:?}");
}

/// The same call lending the field the method overwrites is reported, and
/// stays reported when the pass's stamp claims the method overwrites nothing:
/// the check reads the bodies.
#[test]
fn a_field_the_method_overwrites_is_reported_whatever_the_stamp_says() {
    for stamp in [false, true] {
        let found = found_in_swapping(LENDING_A_FIELD, |args, flags| {
            let Operand::Copy(lent) = &mut args[1] else {
                panic!("lent by copy");
            };
            lent.projection = vec![PlaceElem::Field(0)];
            if stamp {
                flags.overwrites = Some(FieldSet::default());
            }
        });
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].contains("is lent through a class field"),
            "{found:?}"
        );
    }
}

/// A closure handed to the call writes what it captured while the call runs:
/// the field it leaves alone is lent in place, and the one it overwrites is
/// reported whatever the stamp says.
#[test]
fn a_field_a_closure_of_the_call_overwrites_is_reported() {
    let source = format!(
        "{}\nfn swapped(f fn(), n Node)\n    f()\n    println(f\"{{n.val}}\")\n\nfn main()\n",
        SWAPPING.trim_end().trim_end_matches("fn main()")
    );
    let main = "    var p = probe()\n    swapped(fn(): p.swapped(Node(3)), p.other)\n";
    for (field, stamp, expected) in [(1, false, 0), (0, false, 1), (0, true, 1)] {
        let found = found_in(&format!("{source}{main}"), |args, flags| {
            let Operand::Copy(lent) = &mut args[1] else {
                panic!("lent by copy");
            };
            assert_eq!(lent.projection, [PlaceElem::Field(1)], "lent in place");
            lent.projection = vec![PlaceElem::Field(field)];
            if stamp {
                flags.closures_overwrite = Some(FieldSet::default());
            }
        });
        assert_eq!(found.len(), expected, "field {field}: {found:?}");
    }
}
