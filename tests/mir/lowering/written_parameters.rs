// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Tests for the copy a body binds on entry of a parameter it keeps and
//! writes.
//!
//! Each program is lowered through the whole pipeline, reference counting and
//! the choice of which parameters a function takes over included, so the
//! assertions read the MIR code generation is handed.

use miri::mir::facts::OwnershipFacts;
use miri::mir::{Body, Local, Operand, Place, Rvalue, StatementKind};
use miri::pipeline::Pipeline;

/// The body `source` lowers the function `name` to.
fn lowered(source: &str, name: &str) -> Body {
    lowered_with_ownership(source, name).0
}

/// [`lowered`], with the ownership the pipeline recorded about the body.
fn lowered_with_ownership(source: &str, name: &str) -> (Body, OwnershipFacts) {
    let (bodies, facts) = Pipeline::new()
        .get_mir_program_with_rc(source)
        .expect("pipeline should lower the program");
    (bodies.into_iter().zip(facts.iter()))
        .find(|((symbol, _), _)| symbol == &format!("miri.{name}"))
        .map(|((_, body), facts)| (body, facts.ownership().clone()))
        .unwrap_or_else(|| panic!("no body for `{name}`"))
}

/// The locals of `body` named `name`.
fn locals_named(body: &Body, name: &str) -> Vec<Local> {
    (0..body.local_decls.len())
        .map(Local)
        .filter(|local| body.local_decls[local.0].name.as_deref() == Some(name))
        .collect()
}

/// Whether `body` retains or releases the whole of `local` anywhere.
fn counts(body: &Body, local: Local) -> bool {
    body.basic_blocks
        .iter()
        .flat_map(|block| &block.statements)
        .any(|statement| {
            matches!(&statement.kind,
                StatementKind::IncRef(place) | StatementKind::DecRef(place)
                    if *place == Place::new(local))
        })
}

const WRITING: &str = r#"
use system.io
use system.collections.list

class Token
    public var id int
    fn drop()
        println(f"drop {self.id}")

fn f(xs [Token]) [Token]
    xs.push(Token(7))
    return xs

fn main()
    let a = f(List([Token(1)]))
    println(f"{a.length()}")
"#;

#[test]
fn test_a_written_parameter_is_moved_into_a_copy_on_entry() {
    let (body, ownership) = lowered_with_ownership(WRITING, "f");
    let copy = locals_named(&body, "xs")
        .into_iter()
        .find(|local| local.0 > body.arg_count)
        .expect("the body binds a copy of `xs`");
    let entry = &body.basic_blocks[0].statements;
    assert!(
        matches!(&entry[0].kind, StatementKind::StorageLive(place) if *place == Place::new(copy)),
        "{entry:?}"
    );
    assert!(
        matches!(&entry[1].kind,
            StatementKind::Assign(dest, Rvalue::Use(Operand::Move(source)))
                if *dest == Place::new(copy) && *source == Place::new(Local(1))),
        "{entry:?}"
    );
    assert_eq!(ownership.owned_params.first(), Some(&true));
}

#[test]
fn test_a_parameter_only_read_is_not_copied() {
    let source = r#"
use system.io
use system.collections.list

fn sum(xs [int]) int
    var total = 0
    for x in xs
        total += x
    total

fn main()
    let a = List([1, 2, 3])
    println(f"{sum(a)}")
"#;
    let body = lowered(source, "sum");
    assert_eq!(locals_named(&body, "xs"), vec![Local(1)]);
    assert!(!counts(&body, Local(1)));
}

#[test]
fn test_a_parameter_passed_on_to_a_writing_callee_is_not_copied() {
    let source = r#"
use system.io
use system.collections.list

fn inner(xs [int]) int
    var own = xs
    own.push(1)
    own.length()

fn outer(xs [int]) int
    inner(xs)

fn main()
    let a = List([1, 2, 3])
    println(f"{outer(a)}")
"#;
    let body = lowered(source, "outer");
    assert_eq!(locals_named(&body, "xs"), vec![Local(1)]);
}

#[test]
fn test_an_out_parameter_written_through_is_not_copied() {
    let source = r#"
use system.io
use system.collections.list

struct S
    items [int]

fn add(s out S)
    s.items.push(99)

fn main()
    var s = S(items: List([1, 2]))
    add(out s)
    println(f"{s.items.length()}")
"#;
    let body = lowered(source, "add");
    assert_eq!(locals_named(&body, "s"), vec![Local(1)]);
}

#[test]
fn test_a_parameter_handed_to_a_runtime_writer_is_copied_on_entry() {
    let source = r#"
use system.io
use system.collections.list

class Token
    public var id int
    fn drop()
        println(f"drop {self.id}")

@writes("l")
@removes("l")
runtime "core" fn miri_rt_list_clear(l [Token])

fn empty(xs [Token]) [Token]
    miri_rt_list_clear(xs)
    return xs

fn main()
    let a = empty(List([Token(1)]))
    println(f"{a.length()}")
"#;
    let body = lowered(source, "empty");
    assert!(
        locals_named(&body, "xs")
            .iter()
            .any(|local| local.0 > body.arg_count),
        "the body binds a copy of `xs`"
    );
}

#[test]
fn test_a_parameter_handed_only_to_a_runtime_reader_is_not_copied() {
    let source = r#"
use system.io
use system.collections.list

@reads("l")
runtime "core" fn miri_rt_list_len(l [int]) int

fn count(xs [int]) int
    miri_rt_list_len(xs)

fn main()
    let a = List([1, 2, 3])
    println(f"{count(a)}")
"#;
    let body = lowered(source, "count");
    assert_eq!(locals_named(&body, "xs"), vec![Local(1)]);
}
