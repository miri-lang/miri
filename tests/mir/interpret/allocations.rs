// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A block a runtime call allocates is handed back as an address the
//! interpreter then records, writes a count into and offsets to reach a
//! header word or a capture's slot. That address is the runtime's, so it is
//! checked before anything is recorded, read or written through it: one in
//! the first page of memory, off a word boundary, or reaching the upper half
//! of the address space is a fault naming the address, never a read, a
//! write or an overflowing addition.
//!
//! The runtime here is a stand-in that hands out sound blocks unless a test
//! has it hand back an address of its choosing.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use miri::abi::layout as abi;
use miri::ast::types::Type;
use miri::mir::interpret::{CallbackEntry, CallbackShape, Machine, RuntimeCalls, Trap, Value};
use miri::mir::rc::RcClassifier;
use miri::mir::text::{parse_program, ProgramTables};
use miri::mir::type_facts::TypeFacts;
use miri::type_checker::value_class::CountedAggregates;

/// An address at the top of the address space, on a word boundary.
const TOP: u64 = u64::MAX - 7;

/// The last two words below the upper half of the address space: a block
/// header there has its payload in the upper half.
const BELOW_UPPER_HALF: u64 = (1 << 63) - 16;

/// Which runtime entry point hands back an address a test chose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lying {
    Nothing,
    ListNew(u64),
    ArrayNew(u64),
    BlockAlloc(u64),
}

thread_local! {
    /// The entry point the stand-in lies through, and the address it hands.
    static LYING: Cell<Lying> = const { Cell::new(Lying::Nothing) };
    /// What the interpreter told the stand-in of each block it laid out, and
    /// the block's address, in order.
    static REPORTED: RefCell<Vec<(&'static str, u64)>> = const { RefCell::new(Vec::new()) };
}

/// A runtime holding the blocks it hands out as words.
#[derive(Default)]
struct StandIn {
    blocks: RefCell<Vec<Box<[u64]>>>,
}

impl StandIn {
    /// `words` zeroed words, by the address of the first.
    fn words(&self, words: usize) -> u64 {
        let block = vec![0u64; words].into_boxed_slice();
        let address = block.as_ptr() as u64;
        self.blocks.borrow_mut().push(block);
        address
    }

    /// A collection block holding one reference, its header words set by
    /// `header`: its payload's address.
    fn collection(&self, header: &[(usize, u64)]) -> u64 {
        let block = self.words(abi::COUNT_WORDS + 16);
        let payload = block + (abi::COUNT_WORDS * 8) as u64;
        // SAFETY: the block just allocated holds its count word and sixteen
        // header words.
        unsafe {
            *(block as *mut u64) = 1;
            for (index, word) in header {
                *((payload + *index as u64 * 8) as *mut u64) = *word;
            }
        }
        payload
    }

    /// An array of `count` slots of `slot` bytes each.
    fn array(&self, count: u64, slot: u64) -> u64 {
        let data = self.words((count * slot).div_ceil(8) as usize);
        self.collection(&[
            (abi::ARRAY_DATA, data),
            (abi::ARRAY_LEN, count),
            (abi::ARRAY_SLOT_SIZE, slot),
        ])
    }
}

impl RuntimeCalls for StandIn {
    fn call(&mut self, name: &str, _: &[(u64, &Type)], _: &Type) -> Result<Option<u64>, String> {
        match (name, LYING.get()) {
            ("miri_rt_list_new", Lying::ListNew(address)) => Ok(Some(address)),
            ("miri_rt_list_new", _) => Ok(Some(self.collection(&[]))),
            (other, _) => Err(format!("the stand-in runs no `{other}`")),
        }
    }

    fn call_words(&mut self, name: &str, args: &[u64], _: bool) -> Result<Option<u64>, String> {
        match (name, LYING.get(), args) {
            ("miri_rt_array_new", Lying::ArrayNew(address), _) => Ok(Some(address)),
            ("miri_rt_array_new", _, [count, slot]) => Ok(Some(self.array(*count, *slot))),
            ("miri_rt_block_alloc", Lying::BlockAlloc(address), _) => Ok(Some(address)),
            ("miri_rt_block_alloc", _, [bytes]) => Ok(Some(self.words(bytes.div_ceil(8) as usize))),
            ("miri_rt_block_free", _, [block]) => {
                REPORTED.with_borrow_mut(|reported| reported.push(("freed", *block)));
                Ok(None)
            }
            ("miri_rt_class_alloc_track", _, [block]) => {
                REPORTED.with_borrow_mut(|reported| reported.push(("allocation reported", *block)));
                Ok(None)
            }
            ("miri_rt_class_free_track", _, [block]) => {
                REPORTED.with_borrow_mut(|reported| reported.push(("free reported", *block)));
                Ok(None)
            }
            (setter, _, _) if setter.contains("_set_") => Ok(None),
            (other, _, _) => Err(format!("the stand-in runs no `{other}`")),
        }
    }

    fn callback(&mut self, _: CallbackEntry, _: u64, _: CallbackShape) -> Result<u64, String> {
        Ok(never_called as *const () as usize as u64)
    }
}

/// The element callback the stand-in hands out, which none of its entry
/// points calls.
extern "C" fn never_called(_: u64) {}

/// Runs the body `main` of `text` on the stand-in, lying as `lying` says.
fn run(text: &str, lying: Lying) -> Result<Value, Trap> {
    LYING.set(lying);
    let tables = ProgramTables {
        rc_classifier: RcClassifier::new(Default::default(), CountedAggregates::SHIPPED),
        resource_types: Default::default(),
    };
    let bodies = parse_program(text, &crate::mir::text::runtime, &tables).expect("the bodies read");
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
    machine.run("main", Vec::new())
}

/// The reason a run that stopped at a fault in `main` stopped with.
fn fault_of(outcome: Result<Value, Trap>) -> String {
    let Err(Trap::Fault { body, reason, .. }) = outcome else {
        panic!("the run faults: {outcome:?}");
    };
    assert_eq!(body, "main");
    reason
}

/// The integer a run answered.
fn integer_of(outcome: Result<Value, Trap>) -> i64 {
    let Ok(Value::Int { bits, .. }) = outcome else {
        panic!("the run answers an integer: {outcome:?}");
    };
    bits as i64
}

/// Element 1 of the array literal `[3, 11]`.
const ARRAY_LITERAL: &str = r#"
body "main" cpu args 0 {
  let _0: int
  let _1: Array<int, #2>
  let _2: int
  bb0: {
    _1 = aggregate array(const i64 3: int, const i64 11: int);
    _2 = use const i64 1: int;
    _0 = use copy _1[_2];
    return
  }
}
"#;

/// Element 0 of a list the runtime allocated.
const LIST_INDEXED: &str = r#"
body "main" cpu args 0 {
  let _0: int
  let _1: [int]
  let _2: int
  bb0: {
    call _1 = func (runtime "miri_rt_list_new"): identifier(const i64 8: int) -> bb1
  }
  bb1: {
    _2 = use const i64 0: int;
    _0 = use copy _1[_2];
    return
  }
}
"#;

/// A closure capturing the integer 7, called for the capture it answers.
const CLOSURE_CALLED: &str = r#"
body "miri.$lambda1" cpu args 1 {
  captures {
    closure (closure lambda 1 <>)
    env [_2]
  }
  let _0: int
  let _1: rawptr
  let _2: int
  bb0: {
    _0 = use copy _2;
    return
  }
}

body "main" cpu args 0 {
  let _0: int
  let _1: fn() -> int
  bb0: {
    _1 = aggregate closure (closure lambda 1 <>): fn() -> int (const i64 7: int);
    call _0 = copy _1() -> bb1
  }
  bb1: {
    decref _1;
    return
  }
}
"#;

#[test]
fn an_array_literal_the_runtime_allocates_soundly_reads_back_its_elements() {
    assert_eq!(integer_of(run(ARRAY_LITERAL, Lying::Nothing)), 11);
}

#[test]
fn an_array_literal_handed_a_block_in_the_first_page_faults_naming_it() {
    let reason = fault_of(run(ARRAY_LITERAL, Lying::ArrayNew(0x10)));
    assert!(reason.contains("0x10"), "{reason}");
    assert!(reason.contains("first page"), "{reason}");
}

#[test]
fn an_array_literal_handed_a_block_at_the_top_of_memory_faults_naming_it() {
    let reason = fault_of(run(ARRAY_LITERAL, Lying::ArrayNew(TOP)));
    assert!(reason.contains("0xfffffffffffffff8"), "{reason}");
    assert!(reason.contains("upper half"), "{reason}");
}

#[test]
fn an_array_literal_handed_a_block_off_a_word_boundary_faults_naming_it() {
    let reason = fault_of(run(ARRAY_LITERAL, Lying::ArrayNew(0x10004)));
    assert!(reason.contains("0x10004"), "{reason}");
    assert!(reason.contains("word boundary"), "{reason}");
}

#[test]
fn a_list_a_runtime_call_hands_back_in_the_first_page_faults_naming_it() {
    let reason = fault_of(run(LIST_INDEXED, Lying::ListNew(0x10)));
    assert!(reason.contains("0x10"), "{reason}");
    assert!(reason.contains("first page"), "{reason}");
}

#[test]
fn a_closure_built_into_a_sound_block_answers_its_capture() {
    assert_eq!(integer_of(run(CLOSURE_CALLED, Lying::Nothing)), 7);
}

/// The runtime's heap guard keeps the record of a freed block by its address,
/// so a block placed there reads as the freed one until it is reported.
#[test]
fn a_block_the_interpreter_lays_out_is_reported_when_allocated_and_before_it_is_freed() {
    REPORTED.take();
    assert_eq!(integer_of(run(CLOSURE_CALLED, Lying::Nothing)), 7);
    let reported = REPORTED.take();
    let steps: Vec<&str> = reported.iter().map(|(step, _)| *step).collect();
    assert_eq!(steps, ["allocation reported", "free reported", "freed"]);
    assert!(
        reported.iter().all(|(_, block)| *block == reported[0].1),
        "one block: {reported:?}"
    );
}

#[test]
fn a_closure_built_into_a_block_at_the_top_of_memory_faults_naming_it() {
    let reason = fault_of(run(CLOSURE_CALLED, Lying::BlockAlloc(TOP)));
    assert!(reason.contains("0xfffffffffffffff8"), "{reason}");
    assert!(reason.contains("upper half"), "{reason}");
}

#[test]
fn a_closure_built_into_a_block_in_the_first_page_faults_naming_it() {
    let reason = fault_of(run(CLOSURE_CALLED, Lying::BlockAlloc(0x10)));
    assert!(reason.contains("0x10"), "{reason}");
    assert!(reason.contains("first page"), "{reason}");
}

#[test]
fn a_closure_built_into_a_block_whose_payload_reaches_the_upper_half_faults_naming_it() {
    let reason = fault_of(run(CLOSURE_CALLED, Lying::BlockAlloc(BELOW_UPPER_HALF)));
    assert!(reason.contains("0x7ffffffffffffff0"), "{reason}");
    assert!(reason.contains("upper half"), "{reason}");
}
