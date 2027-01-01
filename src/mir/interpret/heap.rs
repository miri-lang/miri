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
//!
//! The shadow does not see every block: one the runtime allocates inside an
//! entry point (an element a split or a copy makes) first reaches it when
//! the program retains, releases or passes it, so an address the shadow
//! does not know is taken as such a block. What it decides from the word
//! alone is decided: a word in the first page of memory, off a word boundary
//! or in the upper half of the address space is no block's address, and is a
//! fault before any memory is read through it. Any other word only the
//! runtime can tell from a block: while its heap guard is on, the guard is
//! asked, and a word it holds no live block at is a fault too. While the
//! guard is off, such a word is trusted.
//!
//! A block the run freed keeps its entry, so a later touch of it is a use
//! after free. The runtime may hand a freed address out again, though, to a
//! block it allocates inside an entry point, which the shadow first meets in
//! memory. It can only have done so inside an entry point called after the
//! free, and one that hands back a block of its own is the sign the shadow
//! sees; until then a touch of the freed block is a use after free. From
//! then on the freed address is taken as a word the shadow does not know:
//! the heap guard, when it is on, is asked, and a word it holds no live
//! block at is still a use after free; any other is a new block.

use std::collections::HashMap;

use super::runtime_calls::EntryPoint;
use crate::abi::layout::{self as abi, COUNT_WORDS};

/// What the shadow knows of one block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Shadow {
    /// The order the block was first seen in, as a trap names it.
    allocation: u64,
    /// How many blocks entry points had handed back when the block was
    /// freed; `None` while it is live.
    freed: Option<u64>,
    immortal: bool,
    /// The payload's size, for a block the interpreter allocated itself.
    size: Option<u32>,
}

impl Shadow {
    fn is_live(&self) -> bool {
        self.freed.is_none()
    }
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
    /// A word the shadow does not know that no block's address can be.
    NotABlock { address: u64, why: Misplaced },
}

/// Why a word cannot be the address of a block's payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Misplaced {
    /// It lies in the first page of memory, which no host maps.
    FirstPage,
    /// It is off a word boundary, where every block's payload starts.
    OffWordBoundary,
    /// It lies in the upper half of the address space, which no host hands
    /// a program's allocations.
    UpperHalf,
    /// The runtime's heap guard, which tracks every block the runtime
    /// allocates, holds no live block at it.
    Unallocated,
}

impl Misplaced {
    /// The clause a trap names the cause with.
    pub fn clause(self) -> &'static str {
        match self {
            Misplaced::FirstPage => "lies in the first page of memory, where no block is",
            Misplaced::OffWordBoundary => "is off a word boundary, where no block starts",
            Misplaced::UpperHalf => {
                "lies in the upper half of the address space, where no block is"
            }
            Misplaced::Unallocated => "is no live block the heap guard tracks",
        }
    }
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
    /// How many blocks entry points the program called have handed back: a
    /// block freed before the latest of them may since have been handed out
    /// again.
    blocks_handed_back: u64,
    /// Each string literal's object, kept for the run, by its text.
    literals: HashMap<String, Literal>,
    /// The query the runtime's heap guard answers whether a word is a live
    /// block's payload with; `None` where the runtime keeps no guard.
    live_query: Option<EntryPoint>,
}

/// The size of a word on the host the interpreter runs on.
const WORD: usize = std::mem::size_of::<usize>();

/// The first address past the first page of memory, which no host the
/// interpreter runs on maps, so no allocation lies below it.
const FIRST_PAGE_END: u64 = 4096;

/// The first address no allocation lies at or past: the upper half of the
/// address space, the kernel's on every 64-bit host; on a 32-bit host, the
/// first word wider than a pointer.
const UPPER_HALF: u64 = if WORD == 8 { 1 << 63 } else { 1 << 32 };

/// Why `address`, a word the shadow does not know, cannot be a block's
/// payload; `None` when it may be one the runtime allocated unseen.
fn misplaced(address: u64) -> Option<Misplaced> {
    if address < FIRST_PAGE_END {
        Some(Misplaced::FirstPage)
    } else if address >= UPPER_HALF {
        Some(Misplaced::UpperHalf)
    } else if !address.is_multiple_of(WORD as u64) {
        Some(Misplaced::OffWordBoundary)
    } else {
        None
    }
}

/// Checks that the `size` bytes at `address`, which the runtime handed or
/// wrote into a header (an element's slot, a map's state byte), lie where
/// memory can: past the first page and wholly below the upper half. Such a
/// span may start off a word boundary, as a narrow element's slot does.
pub(super) fn check_span(address: u64, size: u64) -> Result<(), HeapFault> {
    let why = if address < FIRST_PAGE_END {
        Misplaced::FirstPage
    } else if address.checked_add(size).is_none_or(|end| end > UPPER_HALF) {
        Misplaced::UpperHalf
    } else {
        return Ok(());
    };
    Err(HeapFault::NotABlock { address, why })
}

/// The address `offset` bytes into the block at `block`; a fault when it
/// reaches past the address space, which only a block in its upper half can.
pub(super) fn offset_into(block: u64, offset: u64) -> Result<u64, HeapFault> {
    block.checked_add(offset).ok_or(HeapFault::NotABlock {
        address: block,
        why: Misplaced::UpperHalf,
    })
}

/// The address of the header `bytes` long that ends where the payload of the
/// block at `block` starts; a fault when it would start below address zero,
/// which only a block in the first page can.
pub(super) fn header_of(block: u64, bytes: u64) -> Result<u64, HeapFault> {
    block.checked_sub(bytes).ok_or(HeapFault::NotABlock {
        address: block,
        why: Misplaced::FirstPage,
    })
}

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
                freed: None,
                immortal,
                size: None,
            },
        );
    }

    /// Records `address` as a block a runtime call just allocated: live,
    /// with an allocation of its own even where a freed block had the same
    /// address, since the runtime may hand freed memory out again. A word
    /// no block's address can be is a fault and is not recorded, since a
    /// recorded block is later read without that check.
    pub fn allocated(&mut self, address: u64) -> Result<(), HeapFault> {
        if address == 0 {
            return Ok(());
        }
        if let Some(why) = misplaced(address) {
            return Err(HeapFault::NotABlock { address, why });
        }
        self.blocks.remove(&address);
        self.remember(address, false);
        Ok(())
    }

    /// Records `address` as a block an entry point the program called handed
    /// back, as [`Self::allocated`] does. The entry point may have allocated
    /// blocks it keeps in its own memory too, at the address of a block the
    /// run freed, so from here on such an address may be a new block.
    pub fn handed_back(&mut self, address: u64) -> Result<(), HeapFault> {
        self.blocks_handed_back += 1;
        self.allocated(address)
    }

    /// Records `address` as a block the interpreter allocated, its payload
    /// `size` bytes long, as [`Self::allocated`] does.
    pub fn allocated_sized(&mut self, address: u64, size: u32) -> Result<(), HeapFault> {
        self.allocated(address)?;
        if let Some(shadow) = self.blocks.get_mut(&address) {
            shadow.size = Some(size);
        }
        Ok(())
    }

    /// The payload size of the block at `address`, when the interpreter
    /// allocated it.
    pub fn size_of(&self, address: u64) -> Option<u32> {
        self.blocks.get(&address).and_then(|shadow| shadow.size)
    }

    /// Checks that `address` is live when the shadow knows it, and when it
    /// does not, that it can be a block the runtime allocated unseen. A
    /// freed block's address passes only where the runtime may have handed
    /// it out again. A null address names no block and passes.
    pub fn check_live(&self, address: u64) -> Result<(), HeapFault> {
        match self.blocks.get(&address) {
            Some(Shadow {
                allocation,
                freed: Some(handed_back),
                ..
            }) if !self.is_handed_out_again(address, *handed_back) => {
                Err(HeapFault::UseAfterFree {
                    allocation: *allocation,
                })
            }
            Some(_) => Ok(()),
            None if address == 0 => Ok(()),
            None => match misplaced(address) {
                Some(why) => Err(HeapFault::NotABlock { address, why }),
                None if self.is_refuted_by_guard(address) => Err(HeapFault::NotABlock {
                    address,
                    why: Misplaced::Unallocated,
                }),
                None => Ok(()),
            },
        }
    }

    /// Whether the address of the block at `address`, freed when entry
    /// points had handed back `handed_back` blocks, may since be a block the
    /// runtime allocated there unseen: an entry point has handed back a
    /// block since, and the heap guard, when asked, does not refute it.
    fn is_handed_out_again(&self, address: u64, handed_back: u64) -> bool {
        self.blocks_handed_back > handed_back && !self.is_refuted_by_guard(address)
    }

    /// Asks the runtime's heap guard about words the shadow does not know
    /// through `query`; `None` trusts them where a block can be.
    pub fn set_live_query(&mut self, query: Option<EntryPoint>) {
        self.live_query = query;
    }

    /// Whether the runtime's heap guard, asked about `address`, holds no
    /// live block there; `false` where no guard is asked.
    fn is_refuted_by_guard(&self, address: u64) -> bool {
        let Some(query) = self.live_query else {
            return false;
        };
        // SAFETY: the query was prepared for one pointer-sized word and
        // answers a word; it reads nothing behind the word it is handed.
        let answer = unsafe { query.call(&[address]) };
        answer == Some(0)
    }

    /// Checks `address` as [`Self::check_live`] does, then records it as a
    /// live block when the shadow has not seen it, or saw it freed: a freed
    /// block's address that passes is a new block the runtime handed it to.
    fn admit(&mut self, address: u64) -> Result<(), HeapFault> {
        self.check_live(address)?;
        if (self.blocks.get(&address)).is_some_and(|shadow| !shadow.is_live()) {
            self.blocks.remove(&address);
        }
        self.remember(address, false);
        Ok(())
    }

    /// Checks that `address` is a block the shadow knows, and live.
    pub fn check_known_live(&self, address: u64) -> Result<(), HeapFault> {
        if !self.blocks.contains_key(&address) {
            return Err(HeapFault::Unknown { address });
        }
        self.check_live(address)
    }

    /// The count word of the block at `address`, which [`Self::admit`]
    /// checked first.
    fn count(&self, address: u64) -> Result<isize, HeapFault> {
        let header = count_word(address)?;
        // SAFETY: a live block the runtime allocated, or a literal object
        // this heap holds, has its count word one word before its payload.
        // An address the shadow did not know was admitted only where a block
        // can be: past the first page, below the upper half, on a word
        // boundary, and live as far as the runtime's heap guard, when it is
        // on, can tell; that it is one is the runtime's to know (see the
        // module header).
        Ok(unsafe { std::ptr::read(header as *const isize) })
    }

    /// Writes `count` into the count word of the block at `address`, which
    /// [`Self::count`] read first.
    fn set_count(&self, address: u64, count: isize) -> Result<(), HeapFault> {
        let header = count_word(address)?;
        // SAFETY: as for `count`, which the callers checked first.
        unsafe { std::ptr::write(header as *mut isize, count) };
        Ok(())
    }

    /// The count of the block at `address` as its header holds it; `None`
    /// for a null address or an immortal block, which no count change
    /// touches.
    pub fn count_of(&mut self, address: u64) -> Result<Option<isize>, HeapFault> {
        if address == 0 {
            return Ok(None);
        }
        self.admit(address)?;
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
        self.admit(address)?;
        let count = self.count(address)?;
        if abi::is_immortal(count as usize) {
            return Ok(());
        }
        self.set_count(address, count + 1)
    }

    /// A release of the block at `address`; `true` when it held the last
    /// reference, so the block is to be freed by its release plan.
    pub fn release(&mut self, address: u64) -> Result<bool, HeapFault> {
        if address == 0 {
            return Ok(false);
        }
        self.admit(address)?;
        let count = self.count(address)?;
        if abi::is_immortal(count as usize) {
            return Ok(false);
        }
        let allocation = self.blocks[&address].allocation;
        if count < 1 {
            return Err(HeapFault::CountUnderflow { allocation });
        }
        self.set_count(address, count - 1)?;
        Ok(count == 1)
    }

    /// Marks the block at `address`, whose last reference went, immortal
    /// while its drop hook runs, as codegen does: the hook borrows `self`,
    /// and a retain and release of it inside the hook would otherwise
    /// release the instance again.
    pub fn hold_for_hook(&mut self, address: u64) -> Result<(), HeapFault> {
        self.admit(address)?;
        self.set_count(address, abi::immortal_count(usize::BITS) as isize)
    }

    /// How many blocks the run allocated and has not freed.
    pub fn live_allocations(&self) -> usize {
        (self.blocks.values())
            .filter(|shadow| shadow.is_live() && !shadow.immortal)
            .count()
    }

    /// Marks the block at `address` freed: a later touch traps until the
    /// runtime may have handed the address out again.
    pub fn freed(&mut self, address: u64) {
        if let Some(shadow) = self.blocks.get_mut(&address) {
            shadow.freed = Some(self.blocks_handed_back);
        }
    }
}

/// The address of the count word of the block whose payload is at
/// `address`: one word before it.
fn count_word(address: u64) -> Result<usize, HeapFault> {
    let header = header_of(address, (COUNT_WORDS * WORD) as u64)?;
    usize::try_from(header).map_err(|_| HeapFault::NotABlock {
        address,
        why: Misplaced::UpperHalf,
    })
}
