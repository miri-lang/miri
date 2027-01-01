// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A collection's header is written by the runtime: its data pointer, its
//! length, a map's states and values. The interpreter reaches an element's
//! slot by arithmetic on those words, so the arithmetic is checked and the
//! slot it reaches must lie where memory can: a header whose data pointer
//! sits at the top of the address space is a fault naming the address, never
//! an overflow or a read through it.
//!
//! The runtime here is a stand-in that hands out blocks whose header a test
//! writes.

use std::cell::{Cell, RefCell};

use miri::abi::layout as abi;
use miri::ast::types::Type;
use miri::mir::interpret::{CallbackEntry, CallbackShape, Machine, RuntimeCalls, Trap, Value};
use miri::mir::rc::RcClassifier;
use miri::mir::text::{parse_program, ProgramTables};
use miri::mir::type_facts::TypeFacts;
use miri::type_checker::value_class::CountedAggregates;

/// A data pointer at the top of the address space, on a word boundary.
const TOP: u64 = u64::MAX - 7;

/// How many words the header of every block the stand-in hands out holds.
const HEADER_WORDS: usize = 16;

thread_local! {
    /// The header every block the stand-in hands out starts with.
    static HEADER: Cell<[u64; HEADER_WORDS]> = const { Cell::new([0; HEADER_WORDS]) };
}

/// A runtime handing out blocks whose header a test wrote, the count first.
#[derive(Default)]
struct StandIn {
    blocks: RefCell<Vec<Box<[u64]>>>,
}

impl StandIn {
    /// A block holding one reference, its payload starting with [`HEADER`].
    fn allocate(&self) -> u64 {
        let mut block = vec![1u64; abi::COUNT_WORDS + HEADER_WORDS].into_boxed_slice();
        block[abi::COUNT_WORDS..].copy_from_slice(&HEADER.get());
        let payload = block.as_ptr() as u64 + (abi::COUNT_WORDS * 8) as u64;
        self.blocks.borrow_mut().push(block);
        payload
    }
}

impl RuntimeCalls for StandIn {
    fn call(&mut self, name: &str, _: &[(u64, &Type)], _: &Type) -> Result<Option<u64>, String> {
        match name {
            "miri_rt_list_new" => Ok(Some(self.allocate())),
            other => Err(format!("the stand-in runs no `{other}`")),
        }
    }

    fn call_words(&mut self, name: &str, _: &[u64], _: bool) -> Result<Option<u64>, String> {
        match name {
            "miri_rt_array_new" | "miri_rt_map_new" => Ok(Some(self.allocate())),
            "miri_rt_list_free" | "miri_rt_array_free" | "miri_rt_map_free" => Ok(None),
            setter if setter.contains("_set_") => Ok(None),
            other => Err(format!("the stand-in runs no `{other}`")),
        }
    }

    fn callback(&mut self, _: CallbackEntry, _: u64, _: CallbackShape) -> Result<u64, String> {
        Ok(never_called as *const () as usize as u64)
    }
}

/// The element callback the stand-in hands out, which none of its entry
/// points calls.
extern "C" fn never_called(_: u64) {}

/// Runs the body `main` of `text` on the stand-in, every block it hands out
/// starting with the header words `header` sets.
fn run(text: &str, header: &[(usize, u64)]) -> Result<Value, Trap> {
    let mut words = [0; HEADER_WORDS];
    for (index, word) in header {
        words[*index] = *word;
    }
    HEADER.set(words);
    let tables = ProgramTables {
        rc_classifier: RcClassifier::new(Default::default(), CountedAggregates::SHIPPED),
        resource_types: Default::default(),
    };
    let bodies = parse_program(text, &crate::mir::text::runtime, &tables).expect("the body reads");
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

/// Element 1 of a list of two integers, read through its header.
const INDEXED: &str = r#"
body "main" cpu args 0 {
  let _0: int
  let _1: [int]
  let _2: int
  bb0: {
    call _1 = func (runtime "miri_rt_list_new"): identifier(const i64 8: int) -> bb1
  }
  bb1: {
    _2 = use const i64 1: int;
    _0 = use copy _1[_2];
    return
  }
}
"#;

/// A list header of two slots of eight bytes, its data at `data`.
fn list_of_two(data: u64) -> [(usize, u64); 4] {
    [
        (abi::LIST_DATA, data),
        (abi::LIST_LEN, 2),
        (abi::LIST_CAPACITY, 2),
        (abi::LIST_SLOT_SIZE, 8),
    ]
}

#[test]
fn an_index_reads_the_slot_its_header_s_data_pointer_reaches() {
    let elements = [3i64, 11];
    let outcome = run(INDEXED, &list_of_two(elements.as_ptr() as u64));
    let Ok(Value::Int { bits, .. }) = outcome else {
        panic!("the index reads an integer: {outcome:?}");
    };
    assert_eq!(bits as i64, 11);
}

#[test]
fn an_index_through_a_data_pointer_at_the_top_of_memory_faults_naming_it() {
    let reason = fault_of(run(INDEXED, &list_of_two(TOP)));
    assert!(reason.contains("0xfffffffffffffff8"), "{reason}");
    assert!(reason.contains("upper half"), "{reason}");
}

#[test]
fn an_index_through_a_data_pointer_in_the_first_page_faults_naming_it() {
    let reason = fault_of(run(INDEXED, &list_of_two(0x10)));
    assert!(reason.contains("0x18"), "{reason}");
    assert!(reason.contains("first page"), "{reason}");
}

#[test]
fn an_array_literal_stored_through_a_data_pointer_at_the_top_of_memory_faults_naming_it() {
    let text = r#"
body "main" cpu args 0 {
  let _0: int
  let _1: Array<int, #2>
  bb0: {
    _1 = aggregate array(const i64 1: int, const i64 2: int);
    _0 = use const i64 0: int;
    return
  }
}
"#;
    let header = [
        (abi::ARRAY_DATA, TOP),
        (abi::ARRAY_LEN, 2),
        (abi::ARRAY_SLOT_SIZE, 8),
    ];
    let reason = fault_of(run(text, &header));
    assert!(reason.contains("0xfffffffffffffff8"), "{reason}");
    assert!(reason.contains("upper half"), "{reason}");
}

#[test]
fn a_list_of_strings_released_through_a_data_pointer_at_the_top_of_memory_faults_naming_it() {
    let text = r#"
body "main" cpu args 0 {
  let _0: int
  let _1: [string]
  bb0: {
    call _1 = func (runtime "miri_rt_list_new"): identifier(const i64 8: int) -> bb1
  }
  bb1: {
    decref _1;
    _0 = use const i64 0: int;
    return
  }
}
"#;
    let reason = fault_of(run(text, &list_of_two(TOP)));
    assert!(reason.contains("0xfffffffffffffff8"), "{reason}");
    assert!(reason.contains("upper half"), "{reason}");
}

#[test]
fn a_map_of_strings_released_through_states_at_the_top_of_memory_faults_naming_them() {
    let text = r#"
body "main" cpu args 0 {
  let _0: int
  let _1: {int: string}
  bb0: {
    _1 = aggregate map();
    decref _1;
    _0 = use const i64 0: int;
    return
  }
}
"#;
    let header = [
        (abi::MAP_STATES, TOP),
        (abi::MAP_VALUES, TOP),
        (abi::MAP_CAPACITY, 2),
    ];
    let reason = fault_of(run(text, &header));
    assert!(reason.contains("0xfffffffffffffff8"), "{reason}");
    assert!(reason.contains("upper half"), "{reason}");
}
