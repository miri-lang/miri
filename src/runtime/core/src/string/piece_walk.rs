// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Where each walk over the pieces of a string has got to.
//!
//! Piece `i` of a text starts wherever piece `i - 1` ended, so a lookup by
//! position costs a scan from the start of the text. A loop asks for piece 0,
//! 1, 2, ..., and a scan per step makes the whole walk quadratic. Keeping the
//! position in the value being read would make reading it a write. This module
//! remembers, for the walks read most recently on this thread, the piece after
//! the last one found and the byte it starts at, and the next lookup at or past
//! that piece resumes there.
//!
//! A walk is a number handed out once per process ([`new_walk`]) to the value
//! that owns the text, whose text and separator never change, so a remembered
//! position is a fact about the walk for as long as the process runs: nothing
//! has to forget it when the value is released, and no later value can inherit
//! it. Losing one only costs the scan from the start.
//!
//! A full memory replaces the position that is cheapest to find again. A
//! position is worth the bytes before it, added to the worth of whatever was
//! last replaced. A walk is then pushed out only once the walks made since have
//! scanned as many bytes as finding its place again costs, so many short walks
//! made inside a long one leave the long one linear, and a long one abandoned
//! half way still ages out.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};

/// How many walks keep their position at once.
const PLACES: usize = 8;

/// The piece a walk reads next, and the byte it starts at.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Place {
    pub(super) index: usize,
    pub(super) byte: usize,
}

/// A remembered place. Walk 0 is never handed out and marks a free slot.
#[derive(Clone, Copy)]
struct Remembered {
    walk: u64,
    place: Place,
    worth: usize,
}

const FREE: Remembered = Remembered {
    walk: 0,
    place: Place { index: 0, byte: 0 },
    worth: 0,
};

struct Places {
    slots: [Remembered; PLACES],
    /// The worth of the position last replaced.
    floor: usize,
}

thread_local! {
    static PLACES_READ: RefCell<Places> = const {
        RefCell::new(Places { slots: [FREE; PLACES], floor: 0 })
    };
}

static NEXT_WALK: AtomicU64 = AtomicU64::new(1);

/// A number no other walk of this process has.
pub(super) fn new_walk() -> u64 {
    NEXT_WALK.fetch_add(1, Ordering::Relaxed)
}

/// Where a lookup of piece `index` in `walk` starts scanning: the place
/// remembered for it when that is at or before `index`, else the text's start.
pub(super) fn resume(walk: u64, index: usize) -> Place {
    let remembered = PLACES_READ.try_with(|places| {
        let places = places.try_borrow().ok()?;
        let slot = places.slots.iter().find(|slot| slot.walk == walk)?;
        (slot.place.index <= index).then_some(slot.place)
    });
    remembered.ok().flatten().unwrap_or_default()
}

/// Remembers that `walk` has got to `place`. While the thread is being torn
/// down there is no memory, and the next lookup scans from the start.
pub(super) fn remember(walk: u64, place: Place) {
    with_slot_of(walk, |slot, floor| {
        *slot = Remembered {
            walk,
            place,
            worth: floor.saturating_add(place.byte),
        };
    });
}

/// Frees the slot of `walk`, which has handed out its last piece.
pub(super) fn finish(walk: u64) {
    let _ = PLACES_READ.try_with(|places| {
        let Ok(mut places) = places.try_borrow_mut() else {
            return;
        };
        for slot in &mut places.slots {
            if slot.walk == walk {
                *slot = FREE;
            }
        }
    });
}

/// Runs `write` on the slot `walk` has, or on a free one, or else on the one
/// worth least, whose worth becomes the floor the next positions start from.
fn with_slot_of(walk: u64, write: impl FnOnce(&mut Remembered, usize)) {
    let _ = PLACES_READ.try_with(|places| {
        let Ok(mut places) = places.try_borrow_mut() else {
            return;
        };
        let places = &mut *places;
        if let Some(slot) = places.slots.iter_mut().find(|slot| slot.walk == walk) {
            write(slot, places.floor);
            return;
        }
        if let Some(slot) = places.slots.iter_mut().min_by_key(|slot| slot.worth) {
            places.floor = places.floor.max(slot.worth);
            write(slot, places.floor);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(index: usize, byte: usize) -> Place {
        Place { index, byte }
    }

    #[test]
    fn a_walk_resumes_at_or_past_its_place_and_starts_over_before_it() {
        let walk = new_walk();
        remember(walk, at(3, 40));
        assert_eq!(resume(walk, 3), at(3, 40));
        assert_eq!(resume(walk, 9), at(3, 40));
        assert_eq!(resume(walk, 2), at(0, 0));
    }

    #[test]
    fn a_walk_never_reads_the_place_of_another() {
        let (one, other) = (new_walk(), new_walk());
        remember(one, at(3, 40));
        assert_eq!(resume(other, 3), at(0, 0));
        finish(one);
        assert_eq!(resume(one, 3), at(0, 0));
    }

    /// Short walks abandoned inside a long one replace each other, however
    /// many there are, and the long one keeps its place.
    #[test]
    fn a_long_walk_outlives_many_short_ones_made_inside_it() {
        let long = new_walk();
        for step in 1..1_000 {
            remember(long, at(step, step * 100));
            for _ in 0..3 * PLACES {
                remember(new_walk(), at(1, 5));
            }
            assert_eq!(resume(long, step), at(step, step * 100), "step {step}");
        }
    }

    /// Long walks nothing reads any more do not hold every slot for good: a
    /// walk a fraction of their length keeps its place once they have aged.
    #[test]
    fn abandoned_long_walks_give_their_slots_up() {
        for _ in 0..PLACES {
            remember(new_walk(), at(9, 1_000));
        }
        let (left, right) = (new_walk(), new_walk());
        let mut kept = 0;
        for step in 1..200 {
            for walk in [left, right] {
                kept += usize::from(resume(walk, step).byte > 0);
                remember(walk, at(step, step * 20));
            }
        }
        assert!(kept > 300, "{kept} of 398 lookups resumed");
    }
}
