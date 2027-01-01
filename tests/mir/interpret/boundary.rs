// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The interpreter follows what a runtime entry point is declared to do to
//! a block it takes over, and traps when the runtime does otherwise.
//!
//! The runtime here is a stand-in that keeps real block headers, so the
//! interpreter reads counts exactly as it reads the real runtime's, and can
//! break the declared effect on purpose.
//!
//! A block is freed only while the shadow holds it live: a free of a block
//! the run freed already traps rather than handing the runtime its address.

use miri::abi::layout::COUNT_WORDS;
use miri::ast::types::Type;
use miri::mir::interpret::{Machine, RuntimeCalls, Trap};
use miri::mir::rc::RcClassifier;
use miri::mir::text::{parse_program, ProgramTables};
use miri::type_checker::value_class::CountedAggregates;

/// A string append that takes its left text over while another reference
/// to it is live: the runtime must hand back a copy and give up the
/// reference it took.
const APPEND_TO_SHARED: &str = r#"
body "main" cpu args 0 {
  let _0: int
  let _1: string
  let _2: string
  let _3: string
  bb0: {
    call _1 = func (runtime "miri_rt_int_to_string"): identifier(const i64 7: int) -> bb1
  }
  bb1: {
    incref _1;
    _2 = use copy _1;
    call _3 = func (runtime "miri_rt_string_append"): identifier(move _2, const str "!": string) modes [owned, borrowed] -> bb2
  }
  bb2: {
    _0 = use const i64 0: int;
    return
  }
}
"#;

/// A string append that takes over text nothing else holds, and hands back
/// another block: the text it took is gone, so a stale copy of its address
/// released afterwards touches a freed block.
const APPEND_TO_UNIQUE: &str = r#"
body "main" cpu args 0 {
  let _0: int
  let _1: string
  let _2: string
  let _3: string
  bb0: {
    call _1 = func (runtime "miri_rt_int_to_string"): identifier(const i64 7: int) -> bb1
  }
  bb1: {
    _2 = use copy _1;
    call _3 = func (runtime "miri_rt_string_append"): identifier(move _1, const str "!": string) modes [owned, borrowed] -> bb2
  }
  bb2: {
    decref _2;
    _0 = use const i64 0: int;
    return
  }
}
"#;

/// Text whose last reference goes, then freed a second time without a
/// release: the free touches a block already freed.
const FREE_OF_FREED: &str = r#"
body "main" cpu args 0 {
  let _0: int
  let _1: string
  bb0: {
    call _1 = func (runtime "miri_rt_int_to_string"): identifier(const i64 7: int) -> bb1
  }
  bb1: {
    decref _1;
    dealloc _1;
    _0 = use const i64 0: int;
    return
  }
}
"#;

/// A runtime holding its blocks as words, the count first.
struct StandIn {
    blocks: Vec<Box<[isize; 4]>>,
    /// Whether an append onto shared text gives up the reference it took.
    releases_shared_text: bool,
}

impl StandIn {
    fn allocate(&mut self) -> u64 {
        let mut block = Box::new([0isize; 4]);
        block[0] = 1;
        let payload = block.as_ptr() as u64 + (COUNT_WORDS * std::mem::size_of::<isize>()) as u64;
        self.blocks.push(block);
        payload
    }

    fn count(&mut self, payload: u64) -> &mut isize {
        let header = payload - (COUNT_WORDS * std::mem::size_of::<isize>()) as u64;
        (self.blocks.iter_mut())
            .find(|block| block.as_ptr() as u64 == header)
            .map(|block| &mut block[0])
            .expect("a block the stand-in allocated")
    }
}

impl RuntimeCalls for StandIn {
    fn call(&mut self, name: &str, args: &[(u64, &Type)], _: &Type) -> Result<Option<u64>, String> {
        match name {
            "miri_rt_int_to_string" => Ok(Some(self.allocate())),
            "miri_rt_string_append" => {
                let taken = args[0].0;
                if self.releases_shared_text {
                    *self.count(taken) -= 1;
                }
                Ok(Some(self.allocate()))
            }
            other => Err(format!("the stand-in runs no `{other}`")),
        }
    }

    fn call_words(&mut self, name: &str, _: &[u64], _: bool) -> Result<Option<u64>, String> {
        match name {
            "miri_rt_string_free" => Ok(None),
            other => Err(format!("the stand-in runs no `{other}`")),
        }
    }
}

fn run_append(releases_shared_text: bool) -> Result<(), Trap> {
    run(APPEND_TO_SHARED, releases_shared_text)
}

fn run(program: &str, releases_shared_text: bool) -> Result<(), Trap> {
    let tables = ProgramTables {
        rc_classifier: RcClassifier::new(Default::default(), CountedAggregates::SHIPPED),
        resource_types: Default::default(),
    };
    let bodies =
        parse_program(program, &crate::mir::text::runtime, &tables).expect("the body reads");
    let stand_in = StandIn {
        blocks: Vec::new(),
        releases_shared_text,
    };
    let mut machine = Machine::new(&bodies, 1_000).with_runtime(Box::new(stand_in));
    machine.run("main", Vec::new()).map(|_| ())
}

#[test]
fn an_append_onto_shared_text_that_gives_up_its_reference_runs() {
    assert_eq!(run_append(true), Ok(()));
}

#[test]
fn an_append_onto_shared_text_that_keeps_its_reference_traps() {
    let Err(Trap::Fault {
        block,
        statement,
        reason,
        ..
    }) = run_append(false)
    else {
        panic!("the runtime kept a reference its declaration gives up, unseen");
    };
    assert_eq!((block, statement), (1, 2), "{reason}");
    assert!(
        reason.contains("`miri_rt_string_append` left allocation #0 at count Some(2)"),
        "{reason}"
    );
}

#[test]
fn text_an_append_takes_over_and_moves_is_freed_for_every_stale_copy() {
    let Err(Trap::Fault {
        block,
        statement,
        reason,
        ..
    }) = run(APPEND_TO_UNIQUE, true)
    else {
        panic!("a release of text the append took over and moved ran");
    };
    assert_eq!((block, statement), (2, 0), "{reason}");
    assert!(reason.contains("allocation #0, freed earlier"), "{reason}");
}

#[test]
fn a_free_of_text_freed_earlier_traps() {
    let Err(Trap::Fault {
        block,
        statement,
        reason,
        ..
    }) = run(FREE_OF_FREED, true)
    else {
        panic!("a second free of freed text ran");
    };
    assert_eq!((block, statement), (1, 1), "{reason}");
    assert!(reason.contains("allocation #0, freed earlier"), "{reason}");
}
