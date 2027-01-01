// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A word the shadow heap does not know, on a word boundary and in the
//! middle of the address space, may be a block the runtime allocated unseen.
//! While the runtime's heap guard is on, the guard is asked, and a word it
//! holds no live block at is a fault naming the word before any count is
//! read through it. While it is off, such a word is trusted as before.
//!
//! A block the run freed is a fault to touch until the runtime hands back a
//! block of its own again: from then on it may have handed the freed
//! address out again, to a block the interpreter meets only in memory, so
//! the address is taken as a word the shadow does not know.
//!
//! The runtime here is a stand-in whose guard holds live exactly the words
//! a test names, or keeps no guard at all. The word handed in is always the
//! payload of a real block, so a check that wrongly lets it through reads a
//! count rather than stray memory.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

use miri::abi::layout::COUNT_WORDS;
use miri::ast::types::Type;
use miri::mir::interpret::{EntryPoint, Machine, RuntimeCalls, Trap, Value};
use miri::mir::rc::RcClassifier;
use miri::mir::text::{parse_program, ProgramTables};
use miri::type_checker::value_class::CountedAggregates;

/// A string the caller hands in, retained once.
const RETAINED: &str = r#"
body "main" cpu args 1 {
  let _0: int
  let _1: string
  bb0: {
    incref _1;
    _0 = use const i64 0: int;
    return
  }
}
"#;

/// A string the runtime hands back and the run frees, then a second string
/// the runtime hands back, then a retain of the word the caller hands in.
const FREED_THEN_HANDED_BACK: &str = r#"
body "main" cpu args 1 {
  let _0: int
  let _1: string
  let _2: string
  let _3: string
  bb0: {
    call _2 = func (runtime "miri_rt_int_to_string"): identifier(const i64 7: int) -> bb1
  }
  bb1: {
    decref _2;
    call _3 = func (runtime "miri_rt_int_to_string"): identifier(const i64 8: int) -> bb2
  }
  bb2: {
    incref _1;
    decref _3;
    _0 = use const i64 0: int;
    return
  }
}
"#;

/// A string the runtime hands back and the run frees, then a retain of the
/// word the caller hands in, with no runtime call between.
const FREED_THEN_RETAINED: &str = r#"
body "main" cpu args 1 {
  let _0: int
  let _1: string
  let _2: string
  bb0: {
    call _2 = func (runtime "miri_rt_int_to_string"): identifier(const i64 7: int) -> bb1
  }
  bb1: {
    decref _2;
    incref _1;
    _0 = use const i64 0: int;
    return
  }
}
"#;

thread_local! {
    /// What each call of the stand-in's `miri_rt_int_to_string` does, in
    /// order: the payload it hands back, and the payload of a block it
    /// allocates and keeps in its own memory, unseen, if any.
    static ALLOCATIONS: RefCell<VecDeque<(u64, Option<u64>)>> =
        const { RefCell::new(VecDeque::new()) };
    /// The payloads the stand-in's guard holds live.
    static LIVE: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
    /// How many times the stand-in's guard was asked.
    static ASKED: Cell<usize> = const { Cell::new(0) };
}

/// The stand-in guard's answer about the one word in `args`: one when it
/// holds a live block there, else zero.
unsafe extern "C" fn answer(_: *const u8, args: *const u64, result: *mut u64) {
    ASKED.set(ASKED.get() + 1);
    // SAFETY: the query is prepared for one word, and answers one.
    let word = unsafe { *args };
    let live = LIVE.with_borrow(|live| live.contains(&word));
    // SAFETY: as above.
    unsafe { *result = u64::from(live) };
}

/// A runtime that runs no entry point; its heap guard is on when `guarded`.
struct StandIn {
    guarded: bool,
}

/// Writes a count of one into the header of the block at `payload`, as the
/// runtime does to a block it allocates.
fn allocate(payload: u64) {
    let header = payload - (COUNT_WORDS * std::mem::size_of::<isize>()) as u64;
    // SAFETY: every payload a test hands the stand-in is a real block's,
    // its count word one word before it.
    unsafe { *(header as *mut isize) = 1 };
}

impl RuntimeCalls for StandIn {
    fn call(&mut self, name: &str, _: &[(u64, &Type)], _: &Type) -> Result<Option<u64>, String> {
        if name != "miri_rt_int_to_string" {
            return Err(format!("the stand-in runs no `{name}`"));
        }
        let (handed, unseen) = (ALLOCATIONS.with_borrow_mut(VecDeque::pop_front))
            .ok_or("the stand-in has no block left to hand back")?;
        allocate(handed);
        unseen.into_iter().for_each(allocate);
        Ok(Some(handed))
    }

    fn call_words(&mut self, name: &str, _: &[u64], _: bool) -> Result<Option<u64>, String> {
        match name {
            "miri_rt_string_free" => Ok(None),
            other => Err(format!("the stand-in runs no `{other}`")),
        }
    }

    fn live_block_query(&mut self) -> Result<Option<EntryPoint>, String> {
        // SAFETY: `answer` reads one word and writes one word.
        Ok(self
            .guarded
            .then(|| unsafe { EntryPoint::new(answer, std::ptr::null(), true) }))
    }
}

/// A real block holding one reference, which no runtime call handed the
/// interpreter: its count word and the payload's address.
fn unseen_block() -> (Box<[isize; 4]>, u64) {
    let mut block = Box::new([0isize; 4]);
    block[0] = 1;
    let payload = block.as_ptr() as u64 + (COUNT_WORDS * std::mem::size_of::<isize>()) as u64;
    (block, payload)
}

/// Retains the string at `payload` on the stand-in, its guard on when
/// `guarded` and holding live exactly `live`.
fn retain(payload: u64, guarded: bool, live: &[u64]) -> Result<Value, Trap> {
    run(RETAINED, payload, guarded, live)
}

/// Runs `program` handed the string at `payload` on the stand-in, its guard
/// on when `guarded` and holding live exactly `live`.
fn run(program: &str, payload: u64, guarded: bool, live: &[u64]) -> Result<Value, Trap> {
    LIVE.set(live.to_vec());
    ASKED.set(0);
    let tables = ProgramTables {
        rc_classifier: RcClassifier::new(Default::default(), CountedAggregates::SHIPPED),
        resource_types: Default::default(),
    };
    let bodies =
        parse_program(program, &crate::mir::text::runtime, &tables).expect("the body reads");
    let mut machine = Machine::new(&bodies, 1_000).with_runtime(Box::new(StandIn { guarded }));
    machine.run("main", vec![Value::Addr(payload)])
}

/// Runs [`FREED_THEN_HANDED_BACK`]: the runtime hands back the block at
/// `reused`, which the run frees, then hands back another block and, while
/// it makes it, allocates `reused` again unseen. The caller hands in the
/// word `reused`, as the run would read it out of the runtime's memory.
fn retain_reused(reused: u64, guarded: bool, live: &[u64]) -> Result<Value, Trap> {
    let (_other, handed) = unseen_block();
    ALLOCATIONS.set(VecDeque::from([(reused, None), (handed, Some(reused))]));
    run(FREED_THEN_HANDED_BACK, reused, guarded, live)
}

#[test]
fn a_freed_address_the_runtime_hands_out_again_unseen_is_a_new_block() {
    let (block, payload) = unseen_block();
    let outcome = retain_reused(payload, false, &[]);
    assert!(
        matches!(outcome, Ok(Value::Int { bits: 0, .. })),
        "{outcome:?}"
    );
    assert_eq!(block[0], 2, "the retain raised the new block's count");
}

#[test]
fn a_freed_address_the_heap_guard_holds_live_again_is_a_new_block() {
    let (block, payload) = unseen_block();
    let outcome = retain_reused(payload, true, &[payload]);
    assert!(
        matches!(outcome, Ok(Value::Int { bits: 0, .. })),
        "{outcome:?}"
    );
    assert_eq!(ASKED.get(), 1, "the guard was asked once");
    assert_eq!(block[0], 2, "the retain raised the new block's count");
}

#[test]
fn a_freed_address_the_heap_guard_holds_no_block_at_is_a_use_after_free() {
    let (block, payload) = unseen_block();
    let outcome = retain_reused(payload, true, &[]);
    let Err(Trap::Fault { reason, .. }) = outcome else {
        panic!("a retain of a block freed earlier ran: {outcome:?}");
    };
    assert!(reason.contains("allocation #0, freed earlier"), "{reason}");
    assert_eq!(block[0], 1, "no count was written through the word");
}

#[test]
fn a_freed_block_touched_before_the_runtime_hands_back_another_is_a_use_after_free() {
    let (block, payload) = unseen_block();
    ALLOCATIONS.set(VecDeque::from([(payload, None)]));
    let outcome = run(FREED_THEN_RETAINED, payload, false, &[]);
    let Err(Trap::Fault { reason, .. }) = outcome else {
        panic!("a retain of a block freed earlier ran: {outcome:?}");
    };
    assert!(reason.contains("allocation #0, freed earlier"), "{reason}");
    assert_eq!(ASKED.get(), 0, "no guard was asked");
    assert_eq!(block[0], 0, "no count was written through the word");
}

#[test]
fn a_retain_of_a_word_the_heap_guard_holds_no_block_at_faults_as_not_a_block() {
    let (block, payload) = unseen_block();
    let outcome = retain(payload, true, &[]);
    let Err(Trap::Fault { body, reason, .. }) = outcome else {
        panic!("a retain of a word no allocator handed out faults: {outcome:?}");
    };
    assert_eq!(body, "main");
    assert!(reason.contains(&format!("{payload:#x}")), "{reason}");
    assert!(reason.contains("heap guard"), "{reason}");
    assert!(reason.contains("not a block"), "{reason}");
    assert_eq!(block[0], 1, "no count was written through the word");
}

#[test]
fn a_retain_of_a_block_the_heap_guard_holds_live_raises_its_count() {
    let (block, payload) = unseen_block();
    let outcome = retain(payload, true, &[payload]);
    assert!(
        matches!(outcome, Ok(Value::Int { bits: 0, .. })),
        "{outcome:?}"
    );
    assert_eq!(ASKED.get(), 1, "the guard was asked once");
    assert_eq!(block[0], 2);
}

#[test]
fn a_retain_of_an_unseen_block_with_no_heap_guard_raises_its_count() {
    let (block, payload) = unseen_block();
    let outcome = retain(payload, false, &[]);
    assert!(
        matches!(outcome, Ok(Value::Int { bits: 0, .. })),
        "{outcome:?}"
    );
    assert_eq!(ASKED.get(), 0, "no guard was asked");
    assert_eq!(block[0], 2);
}
