// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Generic hash set implementation for Miri runtime.
//!
//! Implements a type-erased hash set using open addressing with linear probing.
//! Elements are stored as opaque byte arrays. The Miri compiler provides
//! element size at each call site.

use std::alloc::{alloc_zeroed, dealloc, Layout};
use std::ptr;

use crate::element_identity::ElementIdentity;
use crate::rc::{alloc_with_rc, free_with_rc};
use crate::slot_cursor::SlotCursor;

/// State flags for hash table slots.
const SLOT_EMPTY: u8 = 0;
const SLOT_OCCUPIED: u8 = 1;
const SLOT_TOMBSTONE: u8 = 2;

/// Initial capacity for new sets.
const INITIAL_CAPACITY: usize = 8;

/// Load factor threshold. Resize when len > capacity * 3/4.
const LOAD_FACTOR_NUM: usize = 3;
const LOAD_FACTOR_DEN: usize = 4;

/// A type-erased hash set using open addressing with linear probing.
///
/// Memory layout matches what Miri codegen expects:
/// - `data`: pointer to element storage (contiguous, elem_size per slot)
/// - `len`: number of occupied entries
/// - `states`: pointer to slot state array (EMPTY/OCCUPIED/TOMBSTONE)
/// - `capacity`: total number of slots
/// - `elem_size`: size of each element in bytes
/// - `elem_drop_fn`: if non-zero, called on each element when removed/freed
/// - `elem_clone_fn`: if non-zero, called on each element during clone to
///   produce a deep copy. Signature: `fn(*mut u8) -> *mut u8`.
/// - `elem_identity`: how two elements are recognised as the same element —
///   see [`ElementIdentity`].
/// - `cursor`: where the last positional lookup landed, so iteration walks the
///   slots once in total — see [`SlotCursor`]. Zeroed bytes are an empty
///   cursor.
///
/// The first two fields (`data`, `len`) match MiriList/MiriArray layout so
/// that `Rvalue::Len` and `element_at` use the same offsets.
#[repr(C)]
pub struct MiriSet {
    data: *mut u8,
    len: usize,
    states: *mut u8,
    capacity: usize,
    elem_size: usize,
    elem_drop_fn: usize,
    elem_clone_fn: usize,
    elem_identity: ElementIdentity,
    cursor: SlotCursor,
}

// Compiled code reads a set's length at the word `abi_layout` names.
const _: () = assert!(
    std::mem::offset_of!(MiriSet, len) == crate::abi_layout::SET_LEN * std::mem::size_of::<usize>()
);

const STRUCT_SIZE: usize = std::mem::size_of::<MiriSet>();

impl MiriSet {
    /// Returns the slot index for a given element.
    // TODO: an element type's own `equals` and `hash` run Miri code while the
    // probe walks the table. Code that reaches this set through an element and
    // adds to it can grow the table under the walk, and the add then inserts an
    // element the set already holds. Whether that stops the program, as a
    // list's sort does, or restarts the lookup is undecided.
    unsafe fn find_slot(&self, elem: *const u8) -> Option<usize> {
        if self.capacity == 0 {
            return None;
        }
        let hash = self.elem_identity.hash(elem, self.elem_size);
        let mut idx = (hash as usize) % self.capacity;
        for _ in 0..self.capacity {
            let state = *self.states.add(idx);
            if state == SLOT_EMPTY {
                return None;
            }
            if state == SLOT_OCCUPIED {
                let slot_data = self.data.add(idx * self.elem_size);
                if self.elem_identity.same(slot_data, elem, self.elem_size) {
                    return Some(idx);
                }
            }
            idx = (idx + 1) % self.capacity;
        }
        None
    }

    /// Finds a slot for insertion.
    ///
    /// Continues probing past tombstones to check for existing duplicates
    /// further in the probe chain. Returns the first available slot
    /// (tombstone or empty) only after confirming no duplicate exists.
    unsafe fn find_insert_slot(&self, elem: *const u8) -> usize {
        let hash = self.elem_identity.hash(elem, self.elem_size);
        let mut idx = (hash as usize) % self.capacity;
        let mut first_tombstone: Option<usize> = None;
        for _ in 0..self.capacity {
            let state = *self.states.add(idx);
            match state {
                SLOT_EMPTY => {
                    return first_tombstone.unwrap_or(idx);
                }
                SLOT_OCCUPIED => {
                    let slot_data = self.data.add(idx * self.elem_size);
                    if self.elem_identity.same(slot_data, elem, self.elem_size) {
                        return idx; // duplicate found
                    }
                }
                SLOT_TOMBSTONE if first_tombstone.is_none() => {
                    first_tombstone = Some(idx);
                }
                _ => {}
            }
            idx = (idx + 1) % self.capacity;
        }
        // Table is full (shouldn't happen with proper load factor)
        first_tombstone.unwrap_or(0)
    }

    /// The first slot from the home slot of `elem` on that holds no element,
    /// asking no element's `equals`; `None` when the table is full.
    unsafe fn free_slot(&self, elem: *const u8) -> Option<usize> {
        if self.capacity == 0 {
            return None;
        }
        let home = (self.elem_identity.hash(elem, self.elem_size) as usize) % self.capacity;
        (0..self.capacity)
            .map(|step| (home + step) % self.capacity)
            .find(|&slot| *self.states.add(slot) != SLOT_OCCUPIED)
    }

    unsafe fn ensure_capacity(&mut self) {
        if self.capacity == 0 {
            self.alloc_tables(INITIAL_CAPACITY);
            return;
        }
        // Security Invariant: Use checked multiplication to prevent integer overflow during load factor checks
        let need_grow = match (
            self.len.checked_mul(LOAD_FACTOR_DEN),
            self.capacity.checked_mul(LOAD_FACTOR_NUM),
        ) {
            (Some(l), Some(c)) => l > c,
            _ => true,
        };
        if need_grow {
            self.grow();
        }
    }

    unsafe fn alloc_tables(&mut self, capacity: usize) {
        let states_layout =
            Layout::from_size_align(capacity, 1).unwrap_or_else(|_| std::process::abort());
        let data_size = capacity
            .checked_mul(self.elem_size)
            .unwrap_or_else(|| std::process::abort());
        let data_layout =
            Layout::from_size_align(data_size, 8).unwrap_or_else(|_| std::process::abort());
        self.states = alloc_zeroed(states_layout);
        crate::guard::guard_alloc_raw(self.states, crate::guard::AllocKind::Buffer);
        crate::alloc_count::increment_buffer_count();
        self.data = alloc_zeroed(data_layout);
        crate::guard::guard_alloc_raw(self.data, crate::guard::AllocKind::Buffer);
        crate::alloc_count::increment_buffer_count();
        self.capacity = capacity;
    }

    unsafe fn grow(&mut self) {
        crate::rc_stats::count_realloc();
        let old_states = self.states;
        let old_data = self.data;
        let old_capacity = self.capacity;

        // Security Invariant: Guard against capacity multiplication overflow
        let new_capacity = old_capacity
            .checked_mul(2)
            .unwrap_or_else(|| std::process::abort());
        self.alloc_tables(new_capacity);
        self.len = 0;
        self.cursor.forget();

        // The moved elements were distinct in the old table, so each is placed
        // in a free slot without asking its `equals`, whose answer could write
        // one element over another. The new table has twice the old one's
        // slots, so a free slot is always there.
        for i in 0..old_capacity {
            if *old_states.add(i) == SLOT_OCCUPIED {
                let elem = old_data.add(i * self.elem_size);
                let slot = self
                    .free_slot(elem)
                    .unwrap_or_else(|| std::process::abort());
                ptr::copy_nonoverlapping(
                    elem,
                    self.data.add(slot * self.elem_size),
                    self.elem_size,
                );
                *self.states.add(slot) = SLOT_OCCUPIED;
                self.len += 1;
            }
        }

        Self::free_tables(old_states, old_data, old_capacity, self.elem_size);
    }

    unsafe fn free_tables(states: *mut u8, data: *mut u8, capacity: usize, elem_size: usize) {
        if !states.is_null() && capacity > 0 {
            if let Ok(states_layout) = Layout::from_size_align(capacity, 1) {
                crate::guard::guard_free_raw(states);
                dealloc(states, states_layout);
            }
        }
        if !data.is_null() && capacity > 0 && elem_size > 0 {
            if let Some(data_size) = capacity.checked_mul(elem_size) {
                if let Ok(data_layout) = Layout::from_size_align(data_size, 8) {
                    crate::guard::guard_free_raw(data);
                    dealloc(data, data_layout);
                }
            }
        }
    }

    /// Raises the count of an element the set is about to hand to a caller.
    ///
    /// Everything a set returns is owned by whoever receives it: the caller
    /// releases it when its binding goes out of scope, the same as any other
    /// value a function returns. Handing out the set's own reference instead
    /// would let one pass of a loop free an element the set still holds.
    ///
    /// `elem_slot` is the slot holding the element; a managed element's slot
    /// holds its reference, read unaligned for the reason
    /// [`MiriSet::release_element`] gives.
    unsafe fn hand_out_element(&self, elem_slot: *const u8) {
        if self.elem_drop_fn == 0 {
            return;
        }
        let elem_ptr = elem_slot.cast::<usize>().read_unaligned();
        if elem_ptr != 0 {
            crate::rc::incref(elem_ptr as *mut u8);
        }
    }

    /// The slot of the element at sequential `index`, counting occupied slots
    /// only, or null past the last element.
    ///
    /// Asking for consecutive positions resumes from the previous answer, so a
    /// full walk inspects each slot once.
    unsafe fn nth_element(&self, index: usize) -> *const u8 {
        let states = self.states;
        match self.cursor.nth_occupied(self.capacity, index, |slot| {
            *states.add(slot) == SLOT_OCCUPIED
        }) {
            Some(slot) => self.data.add(slot * self.elem_size),
            None => std::ptr::null(),
        }
    }

    /// The first slot at or after `from` that holds an element, or `None` when
    /// no slot from there on does. A negative `from` starts at the first slot.
    unsafe fn next_occupied_slot(&self, from: i64) -> Option<usize> {
        let start = usize::try_from(from.max(0)).ok()?;
        let states = self.states;
        (start..self.capacity).find(|&slot| *states.add(slot) == SLOT_OCCUPIED)
    }

    /// The element in `slot`, or `None` unless the slot holds one.
    unsafe fn element_in_slot(&self, slot: i64) -> Option<*const u8> {
        let slot = usize::try_from(slot)
            .ok()
            .filter(|&slot| slot < self.capacity)?;
        (*self.states.add(slot) == SLOT_OCCUPIED)
            .then(|| self.data.add(slot * self.elem_size).cast_const())
    }

    /// Releases one reference to a managed element, whose reference is the word
    /// the element slot at `elem_slot` holds; does nothing for an element the
    /// set does not manage.
    ///
    /// The word is read only once the set is known to manage its elements, so
    /// an unmanaged element's bytes are never touched, and it is read unaligned:
    /// `elem_slot` is either a caller-supplied element buffer or a slot inside
    /// the set's own storage, and neither is promised a pointer's alignment.
    unsafe fn release_element(&self, elem_slot: *const u8) {
        if self.elem_drop_fn == 0 || elem_slot.is_null() {
            return;
        }
        let elem_ptr = elem_slot.cast::<usize>().read_unaligned();
        if elem_ptr == 0 {
            return;
        }
        let drop_fn: unsafe extern "C" fn(*mut u8) = std::mem::transmute(self.elem_drop_fn);
        drop_fn(elem_ptr as *mut u8);
    }

    fn contains_key(&self, elem: *const u8) -> bool {
        unsafe { self.find_slot(elem).is_some() }
    }

    /// The set's own reference to the element at `elem`, a reference word:
    /// the element's `clone` when one is registered, the same reference with
    /// a count of its own otherwise; `None` for a plain element, whose bytes
    /// are the copy, and for an element that is not one reference word wide.
    ///
    /// # Safety
    /// `elem` must point at one slot of this set's element width.
    unsafe fn copied_reference(&self, elem: *const u8) -> Option<usize> {
        let is_counted = self.elem_clone_fn != 0 || self.elem_drop_fn != 0;
        let is_word = self.elem_size == std::mem::size_of::<usize>();
        (is_counted && is_word).then(|| {
            let referenced = elem.cast::<usize>().read_unaligned();
            crate::rc::copy_reference(referenced, self.elem_clone_fn)
        })
    }

    unsafe fn insert(&mut self, elem: *const u8) -> bool {
        self.ensure_capacity();
        let slot = self.find_insert_slot(elem);
        if *self.states.add(slot) == SLOT_OCCUPIED {
            return false; // duplicate
        }
        ptr::copy_nonoverlapping(elem, self.data.add(slot * self.elem_size), self.elem_size);
        *self.states.add(slot) = SLOT_OCCUPIED;
        self.len += 1;
        self.cursor.forget();
        true
    }
}

/// Stable FFI interface for set operations.
pub mod ffi {
    use super::*;
    use crate::element_bytes::{read_slot, require_fits_slot, with_slot_bytes};
    use crate::guard;
    use std::ptr;

    /// Creates a new empty set with the given element size.
    ///
    /// Allocates `[RC=1][MiriSet fields]`.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_set_new(elem_size: usize) -> *mut MiriSet {
        let payload = alloc_with_rc(STRUCT_SIZE);
        if payload.is_null() {
            return ptr::null_mut();
        }
        let set = payload as *mut MiriSet;
        // The block may be one a released value left behind: every field is
        // written, never left to the allocator.
        set.write(MiriSet {
            data: ptr::null_mut(),
            len: 0,
            states: ptr::null_mut(),
            capacity: 0,
            elem_size,
            elem_drop_fn: 0,
            elem_clone_fn: 0,
            elem_identity: ElementIdentity::BYTES,
            cursor: SlotCursor::default(),
        });
        set
    }

    /// Sets the element drop function for a set.
    ///
    /// When set, `miri_rt_set_free`, `miri_rt_set_remove`, and `miri_rt_set_clear`
    /// call `fn_ptr` on each non-null element pointer so that managed elements
    /// have their RC decremented when removed or freed.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_set_set_elem_drop_fn(ptr: *mut MiriSet, fn_ptr: usize) {
        guard::guard_check(ptr as *mut u8);
        if !ptr.is_null() {
            (*ptr).elem_drop_fn = fn_ptr;
        }
    }

    /// Sets the `elem_clone_fn` callback for this set.
    ///
    /// When non-zero, `miri_rt_set_clone` calls this function on each element
    /// to obtain a deep copy instead of IncRef-ing the pointer.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_set_set_elem_clone_fn(ptr: *mut MiriSet, fn_ptr: usize) {
        guard::guard_check(ptr as *mut u8);
        if !ptr.is_null() {
            crate::element_callbacks::require_drop_before_clone(
                (*ptr).elem_drop_fn,
                fn_ptr,
                "elements",
            );
            (*ptr).elem_clone_fn = fn_ptr;
        }
    }

    /// Selects how elements are matched: by their bytes or, for a string
    /// element, by content. Takes one of the kinds in
    /// [`crate::element_identity`].
    ///
    /// A set literal and an empty constructor both register it from the
    /// element type before the first element is added; an element already
    /// stored sits where the previous rule's hash placed it.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_set_set_elem_kind(ptr: *mut MiriSet, kind: usize) {
        guard::guard_check(ptr as *mut u8);
        if !ptr.is_null() {
            (*ptr).elem_identity.set_kind(kind);
        }
    }

    /// Matches elements through `fn_ptr`, an
    /// [`crate::element_identity::ElementEqualsFn`] the compiler generates
    /// from the element type's own `equals`.
    ///
    /// Registered before the first element is added, on the same contract as
    /// [`miri_rt_set_set_elem_kind`].
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_set_set_elem_equals_fn(ptr: *mut MiriSet, fn_ptr: usize) {
        guard::guard_check(ptr as *mut u8);
        if !ptr.is_null() {
            (*ptr).elem_identity.set_equals_fn(fn_ptr);
        }
    }

    /// Hashes elements through `fn_ptr`, an
    /// [`crate::element_identity::ElementHashFn`] the compiler generates from
    /// the element type's `hash`, consistent with the registered equality.
    ///
    /// Registered before the first element is added, on the same contract as
    /// [`miri_rt_set_set_elem_kind`].
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_set_set_elem_hash_fn(ptr: *mut MiriSet, fn_ptr: usize) {
        guard::guard_check(ptr as *mut u8);
        if !ptr.is_null() {
            (*ptr).elem_identity.set_hash_fn(fn_ptr);
        }
    }

    /// Returns the number of elements in the set.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_set_len(ptr: *const MiriSet) -> usize {
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() {
            return 0;
        }
        (*ptr).len
    }

    /// Returns true (1) if the set is empty, false (0) otherwise.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_set_is_empty(ptr: *const MiriSet) -> u8 {
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() {
            return 1;
        }
        if (*ptr).len == 0 {
            1
        } else {
            0
        }
    }

    /// Adds an element to the set.
    ///
    /// The element is handed over by address: `elem` points at its `payload`
    /// bytes, which the set lays out at the full width of its slot (see
    /// [`crate::element_bytes`]), so an element of any width arrives whole.
    /// Returns true (1) if the element was newly inserted, false (0) if duplicate.
    ///
    /// A managed element arrives with a reference donated to the set, the
    /// reference itself being the value written at that address. When the set
    /// already holds the same element it keeps the one it has and releases the
    /// donated reference, so an add that changes nothing leaves no count raised.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_set_add(
        ptr: *mut MiriSet,
        elem: *const u8,
        payload: usize,
    ) -> u8 {
        guard::guard_check(ptr as *mut u8);
        let Some((set, _held)) = element_receiver(ptr, elem, payload) else {
            return 0;
        };
        with_slot_bytes(elem, payload, set.elem_size, |elem| {
            if set.insert(elem) {
                1
            } else {
                set.release_element(elem);
                0
            }
        })
    }

    /// Adds a copy of an element the caller only lends; returns true (1) if
    /// the copy was newly inserted, false (0) if the set holds the element.
    ///
    /// The element is handed over by address as `miri_rt_set_add` takes it,
    /// but the caller keeps its reference: the set stores the copy the
    /// element's own `clone` makes when one is registered, and a reference of
    /// its own to a shared element otherwise. An element the set already
    /// holds is not copied.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_set_add_copy(
        ptr: *mut MiriSet,
        elem: *const u8,
        payload: usize,
    ) -> u8 {
        guard::guard_check(ptr as *mut u8);
        let Some((set, _held)) = element_receiver(ptr, elem, payload) else {
            return 0;
        };
        with_slot_bytes(elem, payload, set.elem_size, |elem| {
            // An element the set holds already is neither copied nor added:
            // copying it first would run its `clone` and then release the
            // copy, a pair of hooks for nothing.
            if set.contains_key(elem) {
                return 0;
            }
            let copy = set.copied_reference(elem);
            let copied = copy
                .as_ref()
                .map_or(elem, |word| word as *const usize as *const u8);
            if set.insert(copied) {
                1
            } else {
                set.release_element(copied);
                0
            }
        })
    }

    /// Returns true (1) if the set contains the given element, handed over as
    /// `miri_rt_set_add` takes it.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_set_contains(
        ptr: *const MiriSet,
        elem: *const u8,
        payload: usize,
    ) -> u8 {
        guard::guard_check(ptr as *mut u8);
        let Some((set, _held)) = element_receiver(ptr as *mut MiriSet, elem, payload) else {
            return 0;
        };
        with_slot_bytes(elem, payload, set.elem_size, |elem| {
            u8::from(set.contains_key(elem))
        })
    }

    /// Removes an element, handed over as `miri_rt_set_add` takes it.
    /// Returns true (1) if removed, false (0) if not found.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_set_remove(
        ptr: *mut MiriSet,
        elem: *const u8,
        payload: usize,
    ) -> u8 {
        guard::guard_check(ptr as *mut u8);
        let Some((set, _held)) = element_receiver(ptr, elem, payload) else {
            return 0;
        };
        let Some(idx) = with_slot_bytes(elem, payload, set.elem_size, |elem| set.find_slot(elem))
        else {
            return 0;
        };
        set.release_element(set.data.add(idx * set.elem_size));
        *set.states.add(idx) = SLOT_TOMBSTONE;
        set.len -= 1;
        set.cursor.forget();
        1
    }

    /// The set an element entry point works on, or `None` when there is no set
    /// or no element to work with.
    ///
    /// When matching elements runs their own `equals` or `hash`, the set is
    /// held for as long as the returned hold lives: that Miri code may drop
    /// the last other reference to the set while the entry point is still
    /// working on it.
    ///
    /// An element whose width does not fit the set's slots is a compiler defect
    /// that would store or look up part of a value, so the process is aborted.
    unsafe fn element_receiver<'a>(
        ptr: *mut MiriSet,
        elem: *const u8,
        payload: usize,
    ) -> Option<(&'a mut MiriSet, Option<crate::rc::Held>)> {
        if ptr.is_null() || elem.is_null() {
            return None;
        }
        let set = &mut *ptr;
        require_fits_slot(payload, set.elem_size);
        let held = set
            .elem_identity
            .runs_miri_code()
            .then(|| crate::rc::Held::new(ptr as *mut u8, miri_rt_set_decref_element));
        Some((set, held))
    }

    /// Removes all elements from the set.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_set_clear(ptr: *mut MiriSet) {
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() {
            return;
        }
        let set = &mut *ptr;
        if !set.states.is_null() && set.capacity > 0 {
            if set.elem_drop_fn != 0 {
                let drop_fn: unsafe extern "C" fn(*mut u8) = std::mem::transmute(set.elem_drop_fn);
                for i in 0..set.capacity {
                    if *set.states.add(i) == SLOT_OCCUPIED {
                        let slot = set.data.add(i * set.elem_size) as *const usize;
                        let elem_ptr = *slot;
                        if elem_ptr != 0 {
                            drop_fn(elem_ptr as *mut u8);
                        }
                    }
                }
            }
            ptr::write_bytes(set.states, 0, set.capacity);
        }
        set.len = 0;
        set.cursor.forget();
    }

    /// Hands the element at the given sequential index (skipping empty and
    /// tombstone slots) to the caller's `payload`-byte storage at `out`.
    ///
    /// This enables iteration via `element_at` in for-loops. An index past the
    /// last element writes a zero element.
    ///
    /// A managed element is lent, not handed over: the set keeps owning it,
    /// the caller borrows it until the set is next written and never releases
    /// it (`@lends_element`).
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_set_element_at(
        ptr: *const MiriSet,
        index: usize,
        out: *mut u8,
        payload: usize,
    ) {
        guard::guard_check(ptr as *mut u8);
        let (slot, elem_size) = if ptr.is_null() {
            (ptr::null(), 0)
        } else {
            let set = &*ptr;
            (set.nth_element(index), set.elem_size)
        };
        read_slot(out, slot, payload, elem_size);
    }

    /// The first slot at or after `from` that holds an element, or -1 when no
    /// slot from there on does — past the last element, past the end of the
    /// table, or for a null set. A negative `from` starts at the first slot.
    ///
    /// With [`miri_rt_set_element_in_slot`] it walks a set in one pass:
    /// start at 0 and ask again from one past each slot it answers.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_set_next_slot(ptr: *const MiriSet, from: i64) -> i64 {
        guard::guard_check(ptr as *mut u8);
        ptr.as_ref()
            .and_then(|set| set.next_occupied_slot(from))
            .and_then(|slot| i64::try_from(slot).ok())
            .unwrap_or(-1)
    }

    /// Hands the element in `slot`, as [`miri_rt_set_next_slot`] found it, to
    /// the caller's `payload`-byte storage at `out`, owned as
    /// [`miri_rt_set_element_at`] hands it. A slot outside the table, or one
    /// that holds no element because the set changed since, writes a zero
    /// element.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_set_element_in_slot(
        ptr: *const MiriSet,
        slot: i64,
        out: *mut u8,
        payload: usize,
    ) {
        guard::guard_check(ptr as *mut u8);
        let Some(set) = ptr.as_ref() else {
            read_slot(out, ptr::null(), payload, 0);
            return;
        };
        let Some(element) = set.element_in_slot(slot) else {
            read_slot(out, ptr::null(), payload, 0);
            return;
        };
        set.hand_out_element(element);
        read_slot(out, element, payload, set.elem_size);
    }

    /// Frees a set and all its backing storage.
    ///
    /// The pointer must have been returned by `miri_rt_set_new` (points past RC header).
    /// If `elem_drop_fn` is set, calls it on each occupied element pointer before
    /// freeing the data buffer so that managed elements have their RC decremented.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_set_free(ptr: *mut MiriSet) {
        if ptr.is_null() {
            return;
        }
        let set = &*ptr;
        if set.elem_drop_fn != 0 && !set.states.is_null() && set.capacity > 0 {
            let drop_fn: unsafe extern "C" fn(*mut u8) = std::mem::transmute(set.elem_drop_fn);
            for i in 0..set.capacity {
                if *set.states.add(i) == SLOT_OCCUPIED {
                    let slot = set.data.add(i * set.elem_size) as *const usize;
                    let elem_ptr = *slot;
                    if elem_ptr != 0 {
                        drop_fn(elem_ptr as *mut u8);
                    }
                }
            }
        }
        MiriSet::free_tables(set.states, set.data, set.capacity, set.elem_size);
        free_with_rc(ptr as *mut u8, STRUCT_SIZE);
    }

    /// Returns a clone of the set with independent element ownership.
    ///
    /// All occupied elements are re-inserted into a fresh set.
    /// If `elem_clone_fn` is set, calls it on each element to obtain a deep copy.
    /// Otherwise, if `elem_drop_fn` is set, IncRefs each element pointer so both
    /// sets hold valid RC references — the existing shallow-clone path.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_set_clone(ptr: *const MiriSet) -> *mut MiriSet {
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() {
            return miri_rt_set_new(0);
        }
        let src = &*ptr;
        let new_set = miri_rt_set_new(src.elem_size);
        if new_set.is_null() {
            return new_set;
        }
        (*new_set).elem_drop_fn = src.elem_drop_fn;
        (*new_set).elem_clone_fn = src.elem_clone_fn;
        (*new_set).elem_identity = src.elem_identity;
        if !src.states.is_null() && src.capacity > 0 && src.elem_size > 0 {
            for i in 0..src.capacity {
                if *src.states.add(i) == SLOT_OCCUPIED {
                    let elem = src.data.add(i * src.elem_size);
                    if src.elem_clone_fn != 0 {
                        let ptr_val = *(elem as *const usize);
                        if ptr_val != 0 {
                            let clone_fn: unsafe extern "C" fn(*mut u8) -> *mut u8 =
                                std::mem::transmute(src.elem_clone_fn);
                            let new_ptr = clone_fn(ptr_val as *mut u8) as usize;
                            // elem_size is ptr-sized for class elements; insert the new pointer
                            let slot_ptr = &new_ptr as *const usize as *const u8;
                            (*new_set).insert(slot_ptr);
                        } else {
                            (*new_set).insert(elem);
                        }
                    } else {
                        (*new_set).insert(elem);
                        if src.elem_drop_fn != 0 {
                            let ptr_val = *(elem as *const usize);
                            if ptr_val != 0 {
                                crate::rc::incref(ptr_val as *mut u8);
                            }
                        }
                    }
                }
            }
        }
        new_set
    }

    /// Copy-on-Write check: if the set has more than one owner, produce an
    /// independent clone and decrement the old RC. Returns the (possibly new)
    /// pointer that the caller should now use.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_set_cow(ptr: *mut MiriSet) -> *mut MiriSet {
        crate::guard::resolve_tracking_state();
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() {
            return ptr;
        }
        let rc_ptr = (ptr as *mut u8).sub(crate::rc::RC_HEADER_SIZE) as *mut usize;
        let rc = *rc_ptr as isize;
        if rc == 1 {
            return ptr;
        }
        // Shared, or immortal — held by every reader for the whole run: the
        // write goes to a copy only the caller holds, and an immortal
        // original keeps its count.
        let new_ptr = miri_rt_set_clone(ptr);
        crate::rc_stats::count_cow_copy();
        if new_ptr.is_null() {
            return ptr;
        }
        if rc > 1 {
            *rc_ptr -= 1;
        }
        new_ptr
    }

    /// Decrements the RC of a managed Set element and frees it if RC reaches zero.
    ///
    /// Used as a direct decref callback when an Array slot is overwritten
    /// (e.g., `arr[i] = new_set` where the element type is a Set).
    ///
    /// LIMITATION: Calls `miri_rt_set_free` directly. If the Set itself has
    /// managed elements, those are handled via `elem_drop_fn` inside
    /// `miri_rt_set_free`. The normal drop path (scope exit) handles all
    /// nesting levels via inline codegen loops.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_set_decref_element(ptr: *mut u8) {
        if ptr.is_null() {
            return;
        }
        let rc_ptr = (ptr as usize - crate::rc::RC_HEADER_SIZE) as *mut usize;
        let rc = *rc_ptr;
        if crate::abi_layout::is_immortal(rc) {
            return;
        }
        *rc_ptr -= 1;
        if *rc_ptr == 0 {
            miri_rt_set_free(ptr as *mut MiriSet);
        }
    }
} // pub mod ffi

#[cfg(test)]
mod walk_tests {
    use super::ffi::*;
    use super::MiriSet;
    use crate::slot_cursor::take_probes;

    const WORD: usize = std::mem::size_of::<usize>();

    /// A set of the plain words `0..len`.
    unsafe fn set_of(len: usize) -> *mut MiriSet {
        let set = miri_rt_set_new(WORD);
        for elem in 0..len {
            miri_rt_set_add(set, word_addr(&elem), WORD);
        }
        set
    }

    unsafe fn element_at(set: *const MiriSet, index: usize) -> usize {
        let mut elem = 0usize;
        miri_rt_set_element_at(set, index, &mut elem as *mut usize as *mut u8, WORD);
        elem
    }

    fn word_addr(word: &usize) -> *const u8 {
        word as *const usize as *const u8
    }

    #[test]
    fn full_walk_of_a_large_set_probes_linearly() {
        let _balance = crate::rc::balance_guard();
        unsafe {
            let len = 100_000;
            let set = set_of(len);
            let capacity = (*set).capacity;
            take_probes();
            let mut seen = vec![false; len];
            for index in 0..len {
                seen[element_at(set, index)] = true;
            }
            let probes = take_probes();
            assert!(seen.iter().all(|&s| s), "every element is walked once");
            assert!(
                probes <= capacity + len,
                "a walk of {len} elements over {capacity} slots probed {probes} slots"
            );
            miri_rt_set_free(set);
        }
    }

    #[test]
    fn removal_mid_walk_counts_positions_in_the_changed_set() {
        let _balance = crate::rc::balance_guard();
        unsafe {
            let set = set_of(50);
            let fifth = element_at(set, 5);
            let sixth = element_at(set, 6);
            miri_rt_set_remove(set, word_addr(&fifth), WORD);
            assert_eq!(
                element_at(set, 5),
                sixth,
                "the element after a removed one moves up"
            );
            miri_rt_set_free(set);
        }
    }
}
