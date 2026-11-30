// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The shadow of every counted block a run touches, and the string literals
//! the interpreter places for it.
//!
//! A block is the runtime's own memory, laid out by `crate::abi::layout`;
//! the shadow records, per block address, an allocation id, whether the
//! block is still live and whether it is immortal. The memory is read only
//! once the shadow says the block is live, so a freed block is a trap, never
//! a read of freed memory.

use std::collections::HashMap;

use crate::abi::layout::{self as abi, COUNT_WORDS};

/// What the shadow knows of one block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Shadow {
    /// The order the block was first seen in, as a trap names it.
    allocation: u64,
    live: bool,
    immortal: bool,
    /// The payload's size, for a block the interpreter allocated itself.
    size: Option<u32>,
}

/// Why a touch of a block is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeapFault {
    /// The block was freed earlier in the run.
    UseAfterFree { allocation: u64 },
    /// The block's count would go below zero.
    CountUnderflow { allocation: u64 },
    /// An address the run never allocated, received or placed: not a block.
    Unknown { address: u64 },
}

/// A string literal placed for a run: its object's bytes and the bytes of
/// its text, which the object's data word points at.
struct Literal {
    object: Box<[u8]>,
    _text: Box<[u8]>,
}

/// The run's shadow table and the literal objects it placed.
#[derive(Default)]
pub struct Heap {
    blocks: HashMap<u64, Shadow>,
    next_allocation: u64,
    /// Each string literal's object, kept for the run, by its text.
    literals: HashMap<String, Literal>,
}

/// The size of a word on the host the interpreter runs on.
const WORD: usize = std::mem::size_of::<usize>();

impl Heap {
    /// The payload address of the immortal object of the string literal
    /// `text`, placed on first use as codegen places one: the object's bytes
    /// from `abi::string_literal_object`, its data word pointing at the
    /// literal's bytes.
    pub fn string_literal(&mut self, text: &str) -> u64 {
        if !self.literals.contains_key(text) {
            let bytes: Box<[u8]> = text.as_bytes().into();
            let mut object: Box<[u8]> =
                abi::string_literal_object(text.len() as u64, text.is_ascii(), WORD as u32).into();
            let data_word = (COUNT_WORDS + abi::STRING_DATA) * WORD;
            let address = bytes.as_ptr() as usize;
            object[data_word..data_word + WORD].copy_from_slice(&address.to_ne_bytes());
            self.literals.insert(
                text.to_string(),
                Literal {
                    object,
                    _text: bytes,
                },
            );
        }
        let payload = self.literals[text].object.as_ptr() as u64 + (COUNT_WORDS * WORD) as u64;
        self.remember(payload, true);
        payload
    }

    /// The payload address of the string literal `text`, once placed.
    pub fn literal(&self, text: &str) -> Option<u64> {
        let object = &self.literals.get(text)?.object;
        Some(object.as_ptr() as u64 + (COUNT_WORDS * WORD) as u64)
    }

    /// Records `address` as a live block when the shadow has not seen it.
    pub fn remember(&mut self, address: u64, immortal: bool) {
        if address == 0 || self.blocks.contains_key(&address) {
            return;
        }
        // An immortal object (a literal) is no allocation of the run's and
        // takes no number: the run's first allocation is #0.
        let allocation = self.next_allocation;
        if !immortal {
            self.next_allocation += 1;
        }
        self.blocks.insert(
            address,
            Shadow {
                allocation,
                live: true,
                immortal,
                size: None,
            },
        );
    }

    /// Records `address` as a block a runtime call just allocated: live,
    /// with an allocation of its own even where a freed block had the same
    /// address, since the runtime may hand freed memory out again.
    pub fn allocated(&mut self, address: u64) {
        if address == 0 {
            return;
        }
        self.blocks.remove(&address);
        self.remember(address, false);
    }

    /// Records `address` as a block the interpreter allocated, its payload
    /// `size` bytes long.
    pub fn allocated_sized(&mut self, address: u64, size: u32) {
        self.allocated(address);
        if let Some(shadow) = self.blocks.get_mut(&address) {
            shadow.size = Some(size);
        }
    }

    /// The payload size of the block at `address`, when the interpreter
    /// allocated it.
    pub fn size_of(&self, address: u64) -> Option<u32> {
        self.blocks.get(&address).and_then(|shadow| shadow.size)
    }

    /// Checks that `address`, when the shadow knows it, is live.
    pub fn check_live(&self, address: u64) -> Result<(), HeapFault> {
        match self.blocks.get(&address) {
            Some(shadow) if !shadow.live => Err(HeapFault::UseAfterFree {
                allocation: shadow.allocation,
            }),
            Some(_) | None => Ok(()),
        }
    }

    /// Checks that `address` is a block the shadow knows, and live.
    pub fn check_known_live(&self, address: u64) -> Result<(), HeapFault> {
        if !self.blocks.contains_key(&address) {
            return Err(HeapFault::Unknown { address });
        }
        self.check_live(address)
    }

    /// The count word of the block at `address`, once it is known live.
    fn count(&self, address: u64) -> Result<isize, HeapFault> {
        self.check_live(address)?;
        let header = (address as usize) - COUNT_WORDS * WORD;
        // SAFETY: a live block the runtime allocated, or a literal object
        // this heap holds, has its count word one word before its payload.
        Ok(unsafe { std::ptr::read(header as *const isize) })
    }

    fn set_count(&self, address: u64, count: isize) {
        let header = (address as usize) - COUNT_WORDS * WORD;
        // SAFETY: as for `count`, which the callers checked first.
        unsafe { std::ptr::write(header as *mut isize, count) };
    }

    /// The count of the block at `address` as its header holds it; `None`
    /// for a null address or an immortal block, which no count change
    /// touches.
    pub fn count_of(&mut self, address: u64) -> Result<Option<isize>, HeapFault> {
        if address == 0 {
            return Ok(None);
        }
        self.remember(address, false);
        let count = self.count(address)?;
        Ok((!abi::is_immortal(count as usize)).then_some(count))
    }

    /// The allocation the block at `address` is, as a trap names it.
    pub fn allocation(&self, address: u64) -> Option<u64> {
        self.blocks.get(&address).map(|shadow| shadow.allocation)
    }

    /// A retain of the block at `address`: nothing for a null address or an
    /// immortal block, else the count raised by one.
    pub fn retain(&mut self, address: u64) -> Result<(), HeapFault> {
        if address == 0 {
            return Ok(());
        }
        self.remember(address, false);
        let count = self.count(address)?;
        if abi::is_immortal(count as usize) {
            return Ok(());
        }
        self.set_count(address, count + 1);
        Ok(())
    }

    /// A release of the block at `address`; `true` when it held the last
    /// reference, so the block is to be freed by its release plan.
    pub fn release(&mut self, address: u64) -> Result<bool, HeapFault> {
        if address == 0 {
            return Ok(false);
        }
        self.remember(address, false);
        let count = self.count(address)?;
        if abi::is_immortal(count as usize) {
            return Ok(false);
        }
        let allocation = self.blocks[&address].allocation;
        if count < 1 {
            return Err(HeapFault::CountUnderflow { allocation });
        }
        self.set_count(address, count - 1);
        Ok(count == 1)
    }

    /// How many blocks the interpreter allocated itself (aggregates in a
    /// block of their own) and has not freed.
    pub fn live_blocks_built(&self) -> usize {
        (self.blocks.values())
            .filter(|shadow| shadow.live && shadow.size.is_some())
            .count()
    }

    /// How many blocks the run allocated and has not freed.
    pub fn live_allocations(&self) -> usize {
        (self.blocks.values())
            .filter(|shadow| shadow.live && !shadow.immortal)
            .count()
    }

    /// Marks the block at `address` freed: any later touch traps.
    pub fn freed(&mut self, address: u64) {
        if let Some(shadow) = self.blocks.get_mut(&address) {
            shadow.live = false;
        }
    }
}
