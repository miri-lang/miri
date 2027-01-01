// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The runtime calling back into the interpreter: the release callback a
//! list is handed where it is built re-enters the machine that made the
//! runtime call, which releases the element by its type's plan, and a fault
//! inside the callback stops the run once the runtime call returns.
//!
//! The runtime here is a stand-in that keeps real block headers, records the
//! release callback a list is handed, and calls it on a slot holding the
//! element it made when the list is cleared, as the runtime calls it.
//!
//! A release callback handed a slot holding a word no block can be at (in the
//! first page of memory, off a word boundary, or past the memory a program is
//! handed) is a fault naming the word, never a read of the memory before it. So
//! is a word anywhere else that the runtime's heap guard, while it is on, holds
//! no live block at, and the address of a slot no memory can be at.

use std::cell::{Cell, RefCell};

use miri::abi::layout::COUNT_WORDS;
use miri::ast::types::Type;
use miri::mir::interpret::{CallbackEntry, CallbackShape, EntryPoint, Machine, RuntimeCalls, Trap};
use miri::mir::rc::RcClassifier;
use miri::mir::text::{parse_program, ProgramTables};
use miri::mir::type_facts::TypeFacts;
use miri::type_checker::value_class::CountedAggregates;

/// A string handed to a list, which is then cleared: the list's release
/// callback releases the string's one reference. With `clears` twice, the
/// second clear releases a string already freed.
fn program(clears: usize) -> String {
    let clear = |block: usize| {
        format!(
            "  bb{block}: {{\n    call _3 = func (runtime \"miri_rt_list_clear\"): identifier(copy _2) modes [borrowed] -> bb{}\n  }}\n",
            block + 1
        )
    };
    let clears: String = (0..clears).map(|n| clear(2 + n)).collect();
    let last = 2 + clears.matches("bb").count() / 2;
    format!(
        r#"
body "main" cpu args 0 {{
  let _0: int
  let _1: string
  let _2: [string]
  let _3: void
  bb0: {{
    call _1 = func (runtime "miri_rt_int_to_string"): identifier(const i64 7: int) -> bb1
  }}
  bb1: {{
    call _2 = func (runtime "miri_rt_list_new"): identifier(const i64 8: int) -> bb2
  }}
{clears}  bb{last}: {{
    decref _2;
    _0 = use const i64 0: int;
    return
  }}
}}
"#
    )
}

thread_local! {
    /// The interpreter's entry and the tag the stand-in's one callback hands it.
    static CALLBACK: Cell<Option<(CallbackEntry, u64)>> = const { Cell::new(None) };
    /// The release callback the list was handed.
    static DROP_FN: Cell<u64> = const { Cell::new(0) };
    /// The string the stand-in made, which the list holds.
    static ELEMENT: Cell<u64> = const { Cell::new(0) };
    /// The strings the stand-in was asked to free.
    static FREED: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
    /// The word the slot a clear hands over holds in place of the string.
    static HELD: Cell<Option<u64>> = const { Cell::new(None) };
    /// The address a clear hands over in place of the slot's.
    static SLOT: Cell<Option<u64>> = const { Cell::new(None) };
    /// Whether the stand-in keeps a heap guard, which holds no block live.
    static GUARDED: Cell<bool> = const { Cell::new(false) };
}

/// The stand-in guard's answer about any word: it holds no live block.
unsafe extern "C" fn refuse(_: *const u8, _: *const u64, result: *mut u64) {
    // SAFETY: the query is prepared to answer one word.
    unsafe { *result = 0 };
}

/// The function the stand-in hands out for a callback of one word: it hands
/// the word to the interpreter's entry, as a built callback does.
extern "C" fn stand_in_callback(word: u64) {
    let (entry, tag) = CALLBACK.get().expect("a callback was built");
    let words = [word];
    entry(tag, words.as_ptr());
}

/// The stand-in's `miri_rt_list_clear`: it hands the release callback it was
/// handed the address of the slot holding the list's one element.
unsafe extern "C" fn clear_list(_: *const u8, _: *const u64, _: *mut u64) {
    let drop = DROP_FN.get();
    assert_ne!(drop, 0, "the list was handed a release callback");
    // SAFETY: the release callback is `stand_in_callback`, taking one word.
    let drop: extern "C" fn(u64) = unsafe { std::mem::transmute(drop as usize) };
    let slot = HELD.get().unwrap_or(ELEMENT.get());
    drop(SLOT.get().unwrap_or(&slot as *const u64 as u64));
}

/// A runtime holding its blocks as words, the count first.
#[derive(Default)]
struct StandIn {
    blocks: Vec<Box<[isize; 8]>>,
}

impl StandIn {
    fn allocate(&mut self) -> u64 {
        let mut block = Box::new([0isize; 8]);
        block[0] = 1;
        let payload = block.as_ptr() as u64 + (COUNT_WORDS * std::mem::size_of::<isize>()) as u64;
        self.blocks.push(block);
        payload
    }
}

impl RuntimeCalls for StandIn {
    fn call(&mut self, name: &str, _: &[(u64, &Type)], _: &Type) -> Result<Option<u64>, String> {
        match name {
            "miri_rt_int_to_string" => {
                let string = self.allocate();
                ELEMENT.set(string);
                Ok(Some(string))
            }
            "miri_rt_list_new" => Ok(Some(self.allocate())),
            other => Err(format!("the stand-in runs no `{other}`")),
        }
    }

    fn call_words(&mut self, name: &str, args: &[u64], _: bool) -> Result<Option<u64>, String> {
        match name {
            "miri_rt_list_set_elem_drop_fn" => DROP_FN.set(args[1]),
            "miri_rt_string_free" => FREED.with_borrow_mut(|freed| freed.push(args[0])),
            "miri_rt_list_free" => {}
            other => return Err(format!("the stand-in runs no `{other}`")),
        }
        Ok(None)
    }

    fn entry_point(
        &mut self,
        name: &str,
        _: &[&Type],
        _: &Type,
    ) -> Result<Option<EntryPoint>, String> {
        if name != "miri_rt_list_clear" {
            return Ok(None);
        }
        // SAFETY: `clear_list` reads no argument and returns no word.
        Ok(Some(unsafe {
            EntryPoint::new(clear_list, std::ptr::null(), false)
        }))
    }

    fn live_block_query(&mut self) -> Result<Option<EntryPoint>, String> {
        // SAFETY: `refuse` reads no word and writes one.
        Ok(GUARDED
            .get()
            .then(|| unsafe { EntryPoint::new(refuse, std::ptr::null(), true) }))
    }

    fn callback(
        &mut self,
        entry: CallbackEntry,
        tag: u64,
        shape: CallbackShape,
    ) -> Result<u64, String> {
        assert_eq!(shape.words, 1, "a release callback is handed one word");
        CALLBACK.set(Some((entry, tag)));
        Ok(stand_in_callback as *const () as usize as u64)
    }
}

/// Runs `program` of `clears` clears on the stand-in, handing back how the
/// run ended, the strings freed and the blocks left live.
fn run(clears: usize) -> (Result<(), Trap>, Vec<u64>, usize) {
    GUARDED.set(false);
    run_handing(clears, None)
}

/// [`run`], each clear handing the release callback a slot that holds `held`
/// in place of the string when it is given.
fn run_handing(clears: usize, held: Option<u64>) -> (Result<(), Trap>, Vec<u64>, usize) {
    FREED.with_borrow_mut(Vec::clear);
    HELD.set(held);
    let tables = ProgramTables {
        rc_classifier: RcClassifier::new(Default::default(), CountedAggregates::SHIPPED),
        resource_types: Default::default(),
    };
    let bodies = parse_program(&program(clears), &crate::mir::text::runtime, &tables)
        .expect("the body reads");
    let facts = TypeFacts::new(
        Default::default(),
        CountedAggregates::SHIPPED,
        Default::default(),
        Default::default(),
        [],
    )
    .unwrap();
    let mut machine = Machine::new(&bodies, 1_000)
        .with_runtime(Box::new(StandIn::default()))
        .with_dispatch(&facts);
    let outcome = machine.run("main", Vec::new()).map(|_| ());
    let freed = FREED.with_borrow(Vec::clone);
    (outcome, freed, machine.live_allocations())
}

#[test]
fn a_release_callback_the_runtime_calls_re_enters_the_interpreter() {
    let (outcome, freed, live) = run(1);
    assert_eq!(outcome, Ok(()));
    assert_eq!(freed, vec![ELEMENT.get()], "the callback freed the string");
    assert_eq!(live, 0, "every block the run allocated was freed");
}

#[test]
fn a_fault_inside_a_callback_stops_the_run() {
    let (outcome, freed, _) = run(2);
    assert_eq!(freed.len(), 1, "the string was freed once");
    let Err(Trap::Fault { body, reason, .. }) = outcome else {
        panic!("the second release traps: {outcome:?}");
    };
    assert_eq!(body, "miri_rt_string_decref_element");
    assert!(reason.contains("freed earlier"), "{reason}");
}

/// The reason a release callback handed a slot holding `word` stops the run
/// with.
fn release_fault_of(word: u64) -> String {
    GUARDED.set(false);
    guarded_release_fault_of(word)
}

/// [`release_fault_of`], while the stand-in's heap guard is on when `GUARDED`
/// says so.
fn guarded_release_fault_of(word: u64) -> String {
    let (outcome, freed, _) = run_handing(1, Some(word));
    assert!(freed.is_empty(), "nothing was freed: {freed:?}");
    let Err(Trap::Fault { body, reason, .. }) = outcome else {
        panic!("a release of the word {word:#x} faults: {outcome:?}");
    };
    assert_eq!(body, "miri_rt_string_decref_element");
    reason
}

#[test]
fn a_release_callback_handed_a_slot_holding_a_word_in_the_first_page_faults_naming_it() {
    let reason = release_fault_of(0x7);
    assert!(reason.contains("0x7"), "{reason}");
    assert!(reason.contains("first page"), "{reason}");
}

#[test]
fn a_release_callback_handed_a_slot_holding_a_word_off_a_word_boundary_faults_naming_it() {
    let reason = release_fault_of(0x1_0000_0003);
    assert!(reason.contains("0x100000003"), "{reason}");
    assert!(reason.contains("word boundary"), "{reason}");
}

#[test]
fn a_release_callback_handed_a_slot_holding_a_word_past_user_memory_faults_naming_it() {
    let reason = release_fault_of(0xdead_beef_dead_bee8);
    assert!(reason.contains("0xdeadbeefdeadbee8"), "{reason}");
    assert!(reason.contains("upper half"), "{reason}");
}

#[test]
fn a_release_callback_handed_an_address_no_slot_can_be_at_faults_naming_it() {
    SLOT.set(Some(0x10));
    let reason = release_fault_of(0);
    SLOT.set(None);
    assert!(reason.contains("0x10"), "{reason}");
}

#[test]
fn a_release_callback_handed_a_slot_holding_null_releases_nothing() {
    GUARDED.set(false);
    let (outcome, freed, _) = run_handing(1, Some(0));
    assert_eq!(outcome, Ok(()));
    assert!(freed.is_empty(), "nothing was freed: {freed:?}");
}

#[test]
fn a_release_callback_handed_a_slot_holding_a_word_the_heap_guard_knows_no_block_at_faults() {
    // A real block holding one reference, which no runtime call handed the
    // interpreter, so a check that wrongly lets it through frees it rather
    // than reading stray memory.
    let block: &mut [isize; 8] = Box::leak(Box::new([1, 0, 0, 0, 0, 0, 0, 0]));
    let word = block.as_ptr() as u64 + (COUNT_WORDS * std::mem::size_of::<isize>()) as u64;
    GUARDED.set(true);
    let reason = guarded_release_fault_of(word);
    GUARDED.set(false);
    assert!(reason.contains(&format!("{word:#x}")), "{reason}");
    assert!(reason.contains("heap guard"), "{reason}");
    assert!(reason.contains("not a block"), "{reason}");
    assert_eq!(block[0], 1, "no count was written through the word");
}
