// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A closure handed to the runtime is called through its trampoline with the
//! address of each argument's bytes and the address its answer goes to. Those
//! addresses are the runtime's, so the interpreter reads and writes through
//! them only where memory can be: an address in the first page of memory, or
//! one whose bytes reach the upper half of the address space, is a fault
//! naming the address, never a read or a write through it.
//!
//! The runtime here is a stand-in whose sort calls the trampoline it is handed
//! once, with the argument and result addresses a test gives it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use miri::ast::types::Type;
use miri::mir::interpret::{CallbackEntry, CallbackShape, EntryPoint, Machine, RuntimeCalls, Trap};
use miri::mir::rc::RcClassifier;
use miri::mir::text::{parse_program, ProgramTables};
use miri::mir::type_facts::TypeFacts;
use miri::type_checker::value_class::CountedAggregates;

/// A sort handed a closure over two elements of `element`, read by the
/// trampoline as `argument`, which answers the first field or value of its
/// first element minus that of its second.
fn program(element: &str, argument: &str, read: &str) -> String {
    format!(
        r#"
body "miri.$lambda1" cpu args 3 {{
  captures {{
    closure (closure lambda 1 <>)
  }}
  let _0: int
  let _1: rawptr
  let _2: {element}
  let _3: {element}
  bb0: {{
    _0 = bin sub(copy _2{read}, copy _3{read});
    return
  }}
}}

body "main" cpu args 0 {{
  let _0: int
  let _1: [{element}]
  let _2: fn(a: {element}, b: {element}) -> int
  let _3: void
  bb0: {{
    call _1 = func (runtime "miri_rt_list_new"): identifier(const i64 16: int) -> bb1
  }}
  bb1: {{
    _2 = aggregate closure (closure lambda 1 <>): fn(a: {element}, b: {element}) -> int ();
    call _3 = func (runtime "miri_rt_list_sort_by"): identifier(copy _1, copy _2, func (trampoline ({argument}, {argument}) -> ptr): fn("": rawptr, "": rawptr, "": rawptr, "": rawptr)) modes [borrowed, borrowed, borrowed] -> bb2
  }}
  bb2: {{
    decref _2;
    _0 = use const i64 0: int;
    return
  }}
}}
"#
    )
}

thread_local! {
    /// The interpreter's entry and the tag of the trampoline it built.
    static CALLBACK: Cell<Option<(CallbackEntry, u64)>> = const { Cell::new(None) };
    /// The two argument addresses and the result address the sort hands the
    /// trampoline.
    static HANDED: Cell<[u64; 3]> = const { Cell::new([0; 3]) };
}

/// The function the stand-in hands out for a trampoline of two arguments: it
/// hands the closure, the argument addresses and the result address to the
/// interpreter's entry, as a built callback does.
extern "C" fn stand_in_trampoline(closure: u64, left: u64, right: u64, result: u64) {
    let (entry, tag) = CALLBACK.get().expect("a trampoline was built");
    let words = [closure, left, right, result];
    entry(tag, words.as_ptr());
}

/// The stand-in's `miri_rt_list_sort_by`: it calls the closure it is handed
/// once, through the trampoline it is handed, with the addresses a test gave.
unsafe extern "C" fn sort_by(_: *const u8, args: *const u64, _: *mut u64) {
    // SAFETY: the call hands the list, the closure and the trampoline.
    let args = unsafe { std::slice::from_raw_parts(args, 3) };
    // SAFETY: the trampoline is `stand_in_trampoline`, taking four words.
    let trampoline: extern "C" fn(u64, u64, u64, u64) =
        unsafe { std::mem::transmute(args[2] as usize) };
    let [left, right, result] = HANDED.get();
    trampoline(args[1], left, right, result);
}

/// A runtime holding the blocks it hands out as words.
#[derive(Default)]
struct StandIn {
    blocks: RefCell<Vec<Box<[u64]>>>,
}

impl StandIn {
    /// A block of `bytes` zeroed bytes, by the address of its first word.
    fn allocate(&self, bytes: u64) -> u64 {
        let words = bytes.div_ceil(8) as usize;
        let block = vec![0u64; words].into_boxed_slice();
        let address = block.as_ptr() as u64;
        self.blocks.borrow_mut().push(block);
        address
    }
}

impl RuntimeCalls for StandIn {
    fn call(&mut self, name: &str, _: &[(u64, &Type)], _: &Type) -> Result<Option<u64>, String> {
        match name {
            "miri_rt_list_new" => {
                let block = self.allocate(8 * 8);
                // SAFETY: the block just allocated holds eight words; the
                // first is its count, the payload starts past it.
                unsafe { *(block as *mut u64) = 1 };
                Ok(Some(block + 8))
            }
            other => Err(format!("the stand-in runs no `{other}`")),
        }
    }

    fn call_words(&mut self, name: &str, args: &[u64], _: bool) -> Result<Option<u64>, String> {
        match name {
            "miri_rt_block_alloc" => Ok(Some(self.allocate(args[0]))),
            "miri_rt_block_free" | "miri_rt_class_alloc_track" | "miri_rt_class_free_track" => {
                Ok(None)
            }
            other => Err(format!("the stand-in runs no `{other}`")),
        }
    }

    fn entry_point(
        &mut self,
        name: &str,
        _: &[&Type],
        _: &Type,
    ) -> Result<Option<EntryPoint>, String> {
        if name != "miri_rt_list_sort_by" {
            return Ok(None);
        }
        // SAFETY: `sort_by` reads three argument words and returns no word.
        Ok(Some(unsafe {
            EntryPoint::new(sort_by, std::ptr::null(), false)
        }))
    }

    fn callback(
        &mut self,
        entry: CallbackEntry,
        tag: u64,
        shape: CallbackShape,
    ) -> Result<u64, String> {
        assert_eq!(
            shape.words, 4,
            "a trampoline of two arguments is handed four words"
        );
        CALLBACK.set(Some((entry, tag)));
        Ok(stand_in_trampoline as *const () as usize as u64)
    }
}

/// Runs a sort of elements of `element`, read by the trampoline as
/// `argument`, whose trampoline the stand-in calls with `handed`.
fn run(element: &str, argument: &str, read: &str, handed: [u64; 3]) -> Result<(), Trap> {
    HANDED.set(handed);
    let tables = ProgramTables {
        rc_classifier: RcClassifier::new(Default::default(), CountedAggregates::SHIPPED),
        resource_types: Default::default(),
    };
    let text = program(element, argument, read);
    let bodies =
        parse_program(&text, &crate::mir::text::runtime, &tables).expect("the bodies read");
    let facts = TypeFacts::new(
        HashMap::new(),
        CountedAggregates::SHIPPED,
        HashMap::new(),
        Default::default(),
        bodies.iter().map(|(_, body)| body),
    )
    .and_then(|facts| facts.with_closure_envs(bodies.iter().map(|(_, body)| body)))
    .expect("the facts settle");
    let mut machine = Machine::new(&bodies, 1_000)
        .with_runtime(Box::new(StandIn::default()))
        .with_dispatch(&facts);
    machine.run("main", Vec::new()).map(|_| ())
}

/// Runs a sort of tuples, each handed to the closure as the address of its
/// bytes.
fn run_tuples(handed: [u64; 3]) -> Result<(), Trap> {
    run("(int, int)", "address", ".0", handed)
}

/// Runs a sort of integers, each loaded by the trampoline out of its slot.
fn run_integers(handed: [u64; 3]) -> Result<(), Trap> {
    run("int", "ptr", "", handed)
}

/// The address of `value`, as the runtime hands a slot's.
fn address_of<T>(value: &T) -> u64 {
    value as *const T as u64
}

/// The reason a run that stopped at a fault stopped with, inside the
/// trampoline.
fn trampoline_fault(outcome: Result<(), Trap>) -> String {
    let Err(Trap::Fault { body, reason, .. }) = outcome else {
        panic!("the trampoline faults: {outcome:?}");
    };
    assert_eq!(body, "a closure trampoline");
    reason
}

#[test]
fn a_trampoline_handed_the_addresses_of_two_tuples_stores_the_closure_s_answer() {
    let (left, right, result) = ([9i64, 0], [4i64, 0], Cell::new(0i64));
    let outcome = run_tuples([
        address_of(&left),
        address_of(&right),
        result.as_ptr() as u64,
    ]);
    assert_eq!(outcome, Ok(()));
    assert_eq!(result.get(), 5, "the closure's answer was stored");
}

#[test]
fn a_trampoline_handed_the_addresses_of_two_integers_stores_the_closure_s_answer() {
    let (left, right, result) = (9i64, 4i64, Cell::new(0i64));
    let outcome = run_integers([
        address_of(&left),
        address_of(&right),
        result.as_ptr() as u64,
    ]);
    assert_eq!(outcome, Ok(()));
    assert_eq!(result.get(), 5, "the closure's answer was stored");
}

#[test]
fn a_trampoline_handed_argument_address_zero_for_a_tuple_faults_naming_it() {
    let (right, result) = ([4i64, 0], Cell::new(0i64));
    let reason = trampoline_fault(run_tuples([0, address_of(&right), result.as_ptr() as u64]));
    assert!(reason.contains("0x0"), "{reason}");
    assert!(reason.contains("first page"), "{reason}");
    assert_eq!(result.get(), 0, "nothing was stored");
}

#[test]
fn a_trampoline_handed_argument_address_zero_for_an_integer_faults_naming_it() {
    let (left, result) = (9i64, Cell::new(0i64));
    let reason = trampoline_fault(run_integers([address_of(&left), 0, result.as_ptr() as u64]));
    assert!(reason.contains("0x0"), "{reason}");
    assert!(reason.contains("first page"), "{reason}");
}

#[test]
fn a_trampoline_handed_an_argument_whose_bytes_reach_the_upper_half_faults_naming_it() {
    let (right, result) = ([4i64, 0], Cell::new(0i64));
    let reason = trampoline_fault(run_tuples([
        0x7fff_ffff_ffff_fff8,
        address_of(&right),
        result.as_ptr() as u64,
    ]));
    assert!(reason.contains("0x7ffffffffffffff8"), "{reason}");
    assert!(reason.contains("upper half"), "{reason}");
}

#[test]
fn a_trampoline_handed_a_result_address_in_the_first_page_faults_naming_it() {
    let (left, right) = (9i64, 4i64);
    let reason = trampoline_fault(run_integers([address_of(&left), address_of(&right), 0x10]));
    assert!(reason.contains("0x10"), "{reason}");
    assert!(reason.contains("first page"), "{reason}");
}
