// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Tests for the rule that a resource a body owns is handed over by `move`,
//! never by a copy funded with a retain, and the shared fixture the verifier
//! mutation tests of a kept resource parameter start from: the bodies the
//! passes leave for a program whose `cond` owns the handle it keeps in one
//! arm.

use miri::mir::facts::{OwnershipFacts, ProgramFacts};
use miri::mir::type_facts::DropHookReach;
use miri::mir::verify::{verify_body, verify_resource_transfers};
use miri::mir::{
    AggregateKind, Body, Local, Operand, Place, Rvalue, Statement, StatementKind, TerminatorKind,
};
use miri::pipeline::{Pipeline, PipelineResult};
use miri::type_checker::utils::ResourceTypes;
use std::rc::Rc;

pub(super) const KEEPER: &str = r#"
class Handle
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"closed {self.id}")

fn close(h Handle) Handle
    return h

fn cond(h Handle, c bool) int
    if c
        let k = close(h)
        println("c")
    println("after")
    return 1

fn main()
    let h = Handle(1)
    let n = cond(h, true)
    println(f"{n}")
"#;

/// The bodies the MIR passes leave for [`KEEPER`], with their facts and the
/// checked program they were compiled from.
pub(super) struct Compiled {
    pub bodies: Vec<(String, Body)>,
    pub facts: ProgramFacts,
    pub checked: PipelineResult,
    /// Which types are resources, as the type checker decided them.
    pub resources: Rc<ResourceTypes>,
}

impl Compiled {
    pub(super) fn of(source: &str) -> Self {
        let pipeline = Pipeline::new();
        let (bodies, facts) = pipeline
            .get_mir_program_with_rc(source)
            .expect("the fixture compiles");
        let checked = pipeline
            .frontend_script(source)
            .expect("the fixture type checks");
        let resources = checked.type_checker.shared_resource_types();
        Compiled {
            bodies,
            facts,
            checked,
            resources,
        }
    }

    /// The body whose name ends in `.{name}`, or is `name`, with its
    /// ownership facts.
    pub(super) fn body(&self, name: &str) -> (Body, OwnershipFacts) {
        let suffix = format!(".{name}");
        let (index, (_, body)) = (self.bodies.iter().enumerate())
            .find(|(_, (found, _))| found.ends_with(&suffix) || found == name)
            .unwrap_or_else(|| panic!("no body `{name}`"));
        let facts = self.facts.iter().nth(index).expect("facts for the body");
        (body.clone(), facts.ownership().clone())
    }

    pub(super) fn hooks(&self) -> DropHookReach<'_> {
        DropHookReach::new(
            self.checked.type_checker.type_definitions(),
            &self.resources,
        )
    }
}

/// The local past the parameters of `body` bound to the name `name`.
pub(super) fn owned_local(body: &Body, name: &str) -> Local {
    let index = (body.local_decls.iter().enumerate())
        .position(|(index, decl)| index > body.arg_count && decl.name.as_deref() == Some(name))
        .unwrap_or_else(|| panic!("no local `{name}` past the parameters in\n{body}"));
    Local(index)
}

/// Rewrites the `move` of `local` a call in `body` hands over into a copy
/// with a retain before the call, the way a funded argument is spelled.
fn fund_instead_of_moving(body: &mut Body, local: Local) {
    for block in &mut body.basic_blocks {
        let Some(TerminatorKind::Call { args, .. }) = block
            .terminator
            .as_mut()
            .map(|terminator| &mut terminator.kind)
        else {
            continue;
        };
        let Some(arg) = (args.iter_mut()).find(|arg| **arg == Operand::Move(Place::new(local)))
        else {
            continue;
        };
        *arg = Operand::Copy(Place::new(local));
        block.statements.push(Statement {
            kind: StatementKind::IncRef(Place::new(local)),
            span: Default::default(),
        });
        return;
    }
    panic!("no call moves the local in\n{body}");
}

#[test]
fn a_resource_handed_over_by_move_is_accepted() {
    let compiled = Compiled::of(KEEPER);
    for name in ["cond", "main"] {
        let (body, ownership) = compiled.body(name);
        let found = verify_resource_transfers(&body, &ownership, &compiled.hooks());
        assert!(found.is_empty(), "{name}: {found:?}\n{body}");
    }
}

#[test]
fn a_resource_the_caller_hands_over_by_a_funded_copy_is_reported() {
    let compiled = Compiled::of(KEEPER);
    let (mut body, ownership) = compiled.body("main");
    let h = owned_local(&body, "h");
    fund_instead_of_moving(&mut body, h);
    let found = verify_resource_transfers(&body, &ownership, &compiled.hooks());
    assert_eq!(found.len(), 1, "{found:?}\n{body}");
    assert_eq!(found[0].local, h);
}

#[test]
fn a_kept_parameter_the_callee_hands_on_by_a_funded_copy_is_reported() {
    let compiled = Compiled::of(KEEPER);
    let (mut body, ownership) = compiled.body("cond");
    let h = owned_local(&body, "h");
    fund_instead_of_moving(&mut body, h);
    let found = verify_resource_transfers(&body, &ownership, &compiled.hooks());
    assert_eq!(found.len(), 1, "{found:?}\n{body}");
    assert_eq!(found[0].local, h);
}

/// A program whose `Keeper.put_on` keeps its receiver in one arm, and whose
/// `main` hands it the binding `k`.
pub(super) const RECEIVER_KEEPER: &str = r#"
struct KeeperShelf
    slot Keeper?

class Keeper
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"closed {self.id}")
    fn put_on(self, n int) int
        if n > 0
            let _shelf = KeeperShelf(slot: Some(self))
            println("kept")
        return n

fn main()
    let k = Keeper(1)
    let n = k.put_on(2)
    println(f"{n}")
"#;

#[test]
fn a_kept_receiver_handed_over_by_move_is_accepted() {
    let compiled = Compiled::of(RECEIVER_KEEPER);
    for name in ["put_on", "main"] {
        let (body, ownership) = compiled.body(name);
        let found = verify_resource_transfers(&body, &ownership, &compiled.hooks());
        assert!(found.is_empty(), "{name}: {found:?}\n{body}");
    }
}

#[test]
fn a_kept_receiver_the_caller_hands_over_by_a_funded_copy_is_reported() {
    let compiled = Compiled::of(RECEIVER_KEEPER);
    let (mut body, ownership) = compiled.body("main");
    let k = owned_local(&body, "k");
    fund_instead_of_moving(&mut body, k);
    let found = verify_resource_transfers(&body, &ownership, &compiled.hooks());
    assert_eq!(found.len(), 1, "{found:?}\n{body}");
    assert_eq!(found[0].local, k);
    assert!(
        found[0].message.contains("at argument 0"),
        "the finding names the receiver's position: {}",
        found[0].message
    );
}

/// A program whose `main` pushes the resource binding `t` onto a list of
/// optionals: the push wraps `t` in the `Some(..)` the list keeps.
const OPTIONAL_PUSH: &str = r#"
use system.collections.list

class Token
    public var id int
    fn drop(self)
        println(f"released {self.id}")

fn main()
    var l = List<Token?>()
    let t = Token(id: 14)
    l.push(t)
    println(f"n {l.length()}")
"#;

/// Rewrites the one `Some(..)` in `body` into a wrap of `local` by copy, with
/// a retain before it, the way a funded wrap is spelled.
fn fund_the_wrap(body: &mut Body, local: Local) {
    for block in &mut body.basic_blocks {
        let wrap = block.statements.iter().position(|statement| {
            matches!(
                &statement.kind,
                StatementKind::Assign(_, Rvalue::Aggregate(AggregateKind::Option(_), _))
            )
        });
        let Some(index) = wrap else {
            continue;
        };
        if let StatementKind::Assign(_, Rvalue::Aggregate(_, operands)) =
            &mut block.statements[index].kind
        {
            operands[0] = Operand::Copy(Place::new(local));
        }
        let retain = Statement {
            kind: StatementKind::IncRef(Place::new(local)),
            span: Default::default(),
        };
        block.statements.insert(index, retain);
        return;
    }
    panic!("no `Some(..)` in\n{body}");
}

#[test]
fn a_resource_wrapped_by_move_for_an_optional_slot_is_accepted() {
    let compiled = Compiled::of(OPTIONAL_PUSH);
    let (body, ownership) = compiled.body("main");
    let found = verify_resource_transfers(&body, &ownership, &compiled.hooks());
    assert!(found.is_empty(), "{found:?}\n{body}");
}

#[test]
fn a_resource_wrapped_by_a_funded_copy_is_reported() {
    let compiled = Compiled::of(OPTIONAL_PUSH);
    let (mut body, ownership) = compiled.body("main");
    let t = owned_local(&body, "t");
    fund_the_wrap(&mut body, t);
    let found = verify_resource_transfers(&body, &ownership, &compiled.hooks());
    assert_eq!(found.len(), 1, "{found:?}\n{body}");
    assert_eq!(found[0].local, t);
    assert!(
        found[0].message.contains("wrapped by copy"),
        "the finding names the wrap: {}",
        found[0].message
    );
}

/// A program whose `main` lends the resource binding `a` to an optional
/// parameter beside a scalar read of it: the call is handed a view of `a`,
/// `a as Node?`, and the word `a.val`.
const LENT_VIEW: &str = r#"
class Node
    var val int
    fn init(v int)
        self.val = v
    fn drop(self)
        println(f"drop {self.val}")

fn peek(n Node?, v int) int
    if let Some(x) = n
        return x.val + v
    return v

fn main()
    let a = Node(2)
    println(f"sum {peek(a, a.val)}")
"#;

/// The local `body` views `local` into, `local as T?`.
fn view_of(body: &Body, local: Local) -> Local {
    let viewed = Operand::Copy(Place::new(local));
    (body.basic_blocks.iter())
        .flat_map(|block| &block.statements)
        .find_map(|statement| match &statement.kind {
            StatementKind::Assign(dest, Rvalue::Cast(operand, _)) if **operand == viewed => {
                Some(dest.local)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("no view of the local in\n{body}"))
}

#[test]
fn a_resource_lent_as_an_optional_view_is_a_borrow_the_verifiers_accept() {
    let compiled = Compiled::of(LENT_VIEW);
    let (body, ownership) = compiled.body("main");
    let view = view_of(&body, owned_local(&body, "a"));
    assert!(
        ownership.is_borrowed(view),
        "the view is recorded as borrowing\n{body}"
    );
    let found = verify_body(&body, &ownership);
    assert!(found.is_empty(), "{found:?}\n{body}");
    let found = verify_resource_transfers(&body, &ownership, &compiled.hooks());
    assert!(found.is_empty(), "{found:?}\n{body}");
}

#[test]
fn a_resource_viewed_into_a_local_holding_its_own_reference_is_reported() {
    let compiled = Compiled::of(LENT_VIEW);
    let (body, mut ownership) = compiled.body("main");
    let a = owned_local(&body, "a");
    ownership.borrowed_locals.remove(&view_of(&body, a));
    let found = verify_resource_transfers(&body, &ownership, &compiled.hooks());
    assert_eq!(found.len(), 1, "{found:?}\n{body}");
    assert_eq!(found[0].local, a);
    assert!(
        found[0].message.contains("wrapped by copy"),
        "the finding names the wrap: {}",
        found[0].message
    );
}

/// A program whose `main` hands the resource binding `h` to a parameter of
/// the trait it implements that `shelve` keeps: the argument is `h` re-spelled
/// at the trait, `_t = move h as Tray`, handed over by `move _t`.
const UPCAST_KEEPER: &str = r#"
struct Shelf
    t Tray

trait Tray
    fn label() int

class Handle implements Tray
    public var id int
    fn init(id int)
        self.id = id
    fn label() int
        return self.id
    fn drop(self)
        println(f"closed {self.id}")

fn shelve(t Tray) int
    if true
        let _s = Shelf(t: t)
        println("shelved")
    println("leaving shelve")
    return 1

fn main()
    let h = Handle(9)
    let n = shelve(h)
    println(f"{n}")
"#;

/// Rewrites the cast in `body` that re-spells `local` by `move` into a cast
/// of a copy, with a retain before it, the way a funded upcast is spelled.
fn fund_the_cast(body: &mut Body, local: Local) {
    let moved = Operand::Move(Place::new(local));
    for block in &mut body.basic_blocks {
        let cast = block.statements.iter().position(|statement| {
            matches!(&statement.kind, StatementKind::Assign(_, Rvalue::Cast(operand, _)) if **operand == moved)
        });
        let Some(index) = cast else {
            continue;
        };
        if let StatementKind::Assign(_, Rvalue::Cast(operand, _)) =
            &mut block.statements[index].kind
        {
            **operand = Operand::Copy(Place::new(local));
        }
        let retain = Statement {
            kind: StatementKind::IncRef(Place::new(local)),
            span: Default::default(),
        };
        block.statements.insert(index, retain);
        return;
    }
    panic!("no cast moves the local in\n{body}");
}

#[test]
fn a_resource_handed_over_by_move_through_a_cast_is_accepted() {
    let compiled = Compiled::of(UPCAST_KEEPER);
    for name in ["shelve", "main"] {
        let (body, ownership) = compiled.body(name);
        let found = verify_resource_transfers(&body, &ownership, &compiled.hooks());
        assert!(found.is_empty(), "{name}: {found:?}\n{body}");
    }
}

#[test]
fn a_resource_cast_by_a_funded_copy_into_an_owned_argument_is_reported() {
    let compiled = Compiled::of(UPCAST_KEEPER);
    let (mut body, ownership) = compiled.body("main");
    let h = owned_local(&body, "h");
    fund_the_cast(&mut body, h);
    let found = verify_resource_transfers(&body, &ownership, &compiled.hooks());
    assert_eq!(found.len(), 1, "{found:?}\n{body}");
    assert_eq!(found[0].local, h);
    assert!(
        found[0].message.contains("through a cast at argument 0"),
        "the finding names the cast and the position: {}",
        found[0].message
    );
}

/// A program whose `main` lends the resource binding `a` to a parameter of
/// the trait it implements: the call is handed a view of `a`, `a as Shown`,
/// the very pointer `a` holds seen at the trait.
const LENT_TRAIT_VIEW: &str = r#"
trait Shown
    fn id() int

class Node implements Shown
    var val int
    fn init(v int)
        self.val = v
    public fn id() int
        return self.val
    fn drop(self)
        println(f"drop {self.val}")

fn show(x Shown) int
    return x.id()

fn main()
    let a = Node(2)
    println(f"{show(a)}")
"#;

#[test]
fn a_resource_lent_as_a_trait_view_is_a_borrow_the_verifiers_accept() {
    let compiled = Compiled::of(LENT_TRAIT_VIEW);
    let (body, ownership) = compiled.body("main");
    let a = owned_local(&body, "a");
    let view = view_of(&body, a);
    assert!(
        ownership.is_borrowed(view),
        "the view is recorded as borrowing\n{body}"
    );
    let retains_a = (body.basic_blocks.iter())
        .flat_map(|block| &block.statements)
        .any(|statement| statement.kind == StatementKind::IncRef(Place::new(a)));
    assert!(!retains_a, "the view takes no reference of its own\n{body}");
    let found = verify_body(&body, &ownership);
    assert!(found.is_empty(), "{found:?}\n{body}");
    let found = verify_resource_transfers(&body, &ownership, &compiled.hooks());
    assert!(found.is_empty(), "{found:?}\n{body}");
}

#[test]
fn a_borrowing_cast_that_sees_no_instance_at_a_class_or_trait_is_reported() {
    let compiled = Compiled::of(LENT_TRAIT_VIEW);
    let (mut body, ownership) = compiled.body("main");
    let view = view_of(&body, owned_local(&body, "a"));
    let cast = (body.basic_blocks.iter_mut())
        .flat_map(|block| &mut block.statements)
        .find_map(|statement| match &mut statement.kind {
            StatementKind::Assign(dest, Rvalue::Cast(_, ty)) if dest.local == view => Some(ty),
            _ => None,
        })
        .expect("the view is a cast");
    cast.kind = miri::ast::types::TypeKind::Int;
    let found = verify_body(&body, &ownership);
    assert!(
        found.iter().any(|violation| violation.local == view
            && violation
                .message
                .contains("is not a copy of a projected place")),
        "a cast to a word builds a value of its own, so it borrows nothing: {found:?}\n{body}"
    );
}
