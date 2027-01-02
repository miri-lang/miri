// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Generic hash map implementation for Miri runtime.
//!
//! Implements a type-erased hash map using open addressing with linear probing.
//! Keys and values are stored as opaque byte arrays. The Miri compiler provides
//! key/value sizes and registers how keys are matched — by bytes, by string
//! content, or through the key type's `equals` — the same way a set matches
//! its elements (see [`crate::element_identity`]).

use std::alloc::{alloc_zeroed, dealloc, Layout};
use std::ptr;

use crate::element_callbacks::{clone_reference_in_slot, reference_in_slot, ElementCallbacks};
use crate::element_identity::ElementIdentity;
use crate::rc::{alloc_with_rc, free_with_rc};
use crate::slot_cursor::SlotCursor;
use std::cell::Cell;

/// State flags for hash table slots. An occupied slot's state has its high bit
/// set and carries seven bits of its key's hash below it ([`occupied_tag`]),
/// so a probe passes over a slot holding a different key without reading the
/// key in most cases.
const SLOT_EMPTY: u8 = 0;
const SLOT_TOMBSTONE: u8 = 2;
const SLOT_OCCUPIED_BIT: u8 = 0x80;

/// The state an occupied slot holding a key of hash `hash` carries.
fn occupied_tag(hash: u64) -> u8 {
    SLOT_OCCUPIED_BIT | (hash >> 57) as u8
}

/// Whether a slot in state `state` holds an entry.
fn is_occupied(state: u8) -> bool {
    state & SLOT_OCCUPIED_BIT != 0
}

/// What one probe for a key answers: the slot that holds it, or, for a key
/// the map does not hold, its hash and the free slot it would be placed in,
/// `None` when the table is full.
enum Probe {
    Found(usize),
    Absent { slot: Option<usize>, hash: u64 },
}

/// Initial capacity for new maps.
const INITIAL_CAPACITY: usize = 8;

/// Load factor threshold (numerator/denominator). Resize when len > capacity * 3/4.
const LOAD_FACTOR_NUM: usize = 3;
const LOAD_FACTOR_DEN: usize = 4;

/// A type-erased hash map using open addressing with linear probing.
///
/// Compiled code reads only `len`, where the assertion below puts it:
/// - `states`: pointer to slot state array (EMPTY/OCCUPIED/TOMBSTONE)
/// - `keys`: pointer to key storage (contiguous, key_size per slot)
/// - `values`: pointer to value storage (contiguous, value_size per slot)
/// - `len`: number of occupied entries
/// - `capacity`: total number of slots
/// - `key_size`: size of each key in bytes
/// - `value_size`: size of each value in bytes
/// - `key_identity`: how two keys are recognised as the same key — see
///   [`ElementIdentity`]
/// - `val_callbacks`, `key_callbacks`: the functions a value and a key are
///   released and copied through, each handed the address of a slot; none for
///   plain ones. See [`crate::element_callbacks`].
/// - `cursor`: where the last positional lookup landed, so iteration walks the
///   slots once in total — see [`SlotCursor`]. Zeroed bytes are an empty
///   cursor.
#[repr(C)]
pub struct MiriMap {
    states: *mut u8,
    keys: *mut u8,
    values: *mut u8,
    pub len: usize,
    capacity: usize,
    key_size: usize,
    value_size: usize,
    key_identity: ElementIdentity,
    val_callbacks: ElementCallbacks,
    key_callbacks: ElementCallbacks,
    cursor: SlotCursor,
    /// The slot of the key the last lookup found, while the table has not
    /// changed since: a `set` right after a `get` of the same key —
    /// `counts[k] = (counts.get(k) ?? 0) + 1` — finds it there with one
    /// comparison instead of hashing and probing again.
    last_found: Cell<Option<usize>>,
}

const _: () = assert!(
    std::mem::offset_of!(MiriMap, len) == crate::abi_layout::MAP_LEN * std::mem::size_of::<usize>()
);

const STRUCT_SIZE: usize = std::mem::size_of::<MiriMap>();

impl MiriMap {
    /// The address of the key in slot `idx`.
    unsafe fn key_slot(&self, idx: usize) -> *mut u8 {
        self.keys.add(idx * self.key_size)
    }

    /// The address of the value in slot `idx`.
    unsafe fn value_slot(&self, idx: usize) -> *mut u8 {
        self.values.add(idx * self.value_size)
    }

    /// Releases the value and then the key of the entry in slot `idx`, whose
    /// bytes the caller overwrites or marks as removed.
    unsafe fn release_entry(&self, idx: usize) {
        self.val_callbacks.drop_slot(self.value_slot(idx));
        self.key_callbacks.drop_slot(self.key_slot(idx));
    }

    /// Runs `visit` over each slot that holds an entry, first to last.
    unsafe fn for_each_entry(&self, visit: impl Fn(usize)) {
        if self.states.is_null() {
            return;
        }
        for idx in 0..self.capacity {
            if is_occupied(*self.states.add(idx)) {
                visit(idx);
            }
        }
    }

    /// The slot of the entry at sequential `nth`, counting occupied slots only,
    /// or `None` past the last entry.
    ///
    /// Asking for consecutive positions resumes from the previous answer, so a
    /// full walk inspects each slot once.
    unsafe fn nth_entry(&self, nth: usize) -> Option<usize> {
        let states = self.states;
        self.cursor
            .nth_occupied(self.capacity, nth, |slot| is_occupied(*states.add(slot)))
    }

    /// Forgets every position remembered over the table: the walk cursor and
    /// the last probe. Called whenever an entry is added, removed or moved.
    fn layout_changed(&self) {
        self.cursor.forget();
        self.last_found.set(None);
    }

    /// Finds the slot for a given key, for lookup or insertion.
    unsafe fn find_slot(&self, key: *const u8) -> Probe {
        // A key is in one slot at most, so the slot the last lookup found it
        // in answers for any key equal to the one stored there.
        if let Some(last) = self.last_found.get() {
            let stored = self.keys.add(last * self.key_size);
            if self.key_identity.same(stored, key, self.key_size) {
                return Probe::Found(last);
            }
        }
        let probe = self.probe(key);
        if let Probe::Found(slot) = probe {
            self.last_found.set(Some(slot));
        }
        probe
    }

    /// The slot `slot` wraps to. Capacities double from a power of two, so
    /// wrapping is a mask.
    fn wrap(&self, slot: usize) -> usize {
        if self.capacity.is_power_of_two() {
            slot & (self.capacity - 1)
        } else {
            slot % self.capacity
        }
    }

    unsafe fn probe(&self, key: *const u8) -> Probe {
        let hash = self.key_identity.hash(key, self.key_size);
        if self.capacity == 0 {
            return Probe::Absent { slot: None, hash };
        }
        let tag = occupied_tag(hash);
        let mut idx = self.wrap(hash as usize);
        let mut first_tombstone: Option<usize> = None;

        for _ in 0..self.capacity {
            let state = *self.states.add(idx);
            if state == SLOT_EMPTY {
                let slot = first_tombstone.unwrap_or(idx);
                return Probe::Absent {
                    slot: Some(slot),
                    hash,
                };
            }
            if state == tag {
                let existing_key = self.keys.add(idx * self.key_size);
                if self.key_identity.same(existing_key, key, self.key_size) {
                    return Probe::Found(idx);
                }
            } else if state == SLOT_TOMBSTONE && first_tombstone.is_none() {
                first_tombstone = Some(idx);
            }
            idx = self.wrap(idx + 1);
        }
        // No empty slot on the whole way round: a removed slot is the only
        // free one, and a full table has none.
        Probe::Absent {
            slot: first_tombstone,
            hash,
        }
    }

    /// The first slot from the home slot of `hash` on that holds no entry,
    /// asking no key's `equals`; `None` when the table is full.
    unsafe fn free_slot(&self, hash: u64) -> Option<usize> {
        if self.capacity == 0 {
            return None;
        }
        let home = self.wrap(hash as usize);
        (0..self.capacity)
            .map(|step| self.wrap(home + step))
            .find(|&slot| !is_occupied(*self.states.add(slot)))
    }

    /// Allocates the internal arrays for a given capacity.
    unsafe fn alloc_tables(
        capacity: usize,
        key_size: usize,
        value_size: usize,
    ) -> Option<(*mut u8, *mut u8, *mut u8)> {
        if capacity == 0 || key_size == 0 {
            return None;
        }
        let states_layout = Layout::from_size_align(capacity, 1).ok()?;
        let key_total = capacity.checked_mul(key_size)?;
        let keys_layout = Layout::from_size_align(key_total, 8).ok()?;
        // value_size can be 0 for value-less maps (unlikely but safe)
        let val_total = capacity.checked_mul(value_size.max(1))?;
        let values_layout = Layout::from_size_align(val_total, 8).ok()?;

        let states = alloc_zeroed(states_layout);
        if states.is_null() {
            return None;
        }
        crate::guard::guard_alloc_raw(states, crate::guard::AllocKind::Buffer);
        crate::alloc_count::increment_buffer_count();
        let keys = alloc_zeroed(keys_layout);
        if keys.is_null() {
            crate::guard::guard_free_raw(states);
            dealloc(states, states_layout);
            return None;
        }
        crate::guard::guard_alloc_raw(keys, crate::guard::AllocKind::Buffer);
        crate::alloc_count::increment_buffer_count();
        let values = alloc_zeroed(values_layout);
        if values.is_null() {
            crate::guard::guard_free_raw(states);
            dealloc(states, states_layout);
            crate::guard::guard_free_raw(keys);
            dealloc(keys, keys_layout);
            return None;
        }
        crate::guard::guard_alloc_raw(values, crate::guard::AllocKind::Buffer);
        crate::alloc_count::increment_buffer_count();

        Some((states, keys, values))
    }

    /// Frees the internal arrays.
    unsafe fn free_tables(
        states: *mut u8,
        keys: *mut u8,
        values: *mut u8,
        capacity: usize,
        key_size: usize,
        value_size: usize,
    ) {
        if capacity == 0 {
            return;
        }
        if !states.is_null() {
            if let Ok(layout) = Layout::from_size_align(capacity, 1) {
                crate::guard::guard_free_raw(states);
                dealloc(states, layout);
            }
        }
        if !keys.is_null() {
            if let Some(key_total) = capacity.checked_mul(key_size) {
                if let Ok(layout) = Layout::from_size_align(key_total, 8) {
                    crate::guard::guard_free_raw(keys);
                    dealloc(keys, layout);
                }
            }
        }
        if !values.is_null() {
            if let Some(val_total) = capacity.checked_mul(value_size.max(1)) {
                if let Ok(layout) = Layout::from_size_align(val_total, 8) {
                    crate::guard::guard_free_raw(values);
                    dealloc(values, layout);
                }
            }
        }
    }

    /// Grows the table and rehashes all entries.
    unsafe fn grow(&mut self) {
        crate::rc_stats::count_realloc();
        // Security Invariant: Guard against capacity multiplication overflow
        let new_capacity = if self.capacity == 0 {
            INITIAL_CAPACITY
        } else {
            self.capacity
                .checked_mul(2)
                .unwrap_or_else(|| std::process::abort())
        };

        let Some((new_states, new_keys, new_values)) =
            Self::alloc_tables(new_capacity, self.key_size, self.value_size)
        else {
            // OOM during resize — abort to prevent data corruption
            std::process::abort();
        };

        // Rehash existing entries
        let old_states = self.states;
        let old_keys = self.keys;
        let old_values = self.values;
        let old_capacity = self.capacity;

        self.states = new_states;
        self.keys = new_keys;
        self.values = new_values;
        self.capacity = new_capacity;
        self.len = 0;
        self.layout_changed();

        // The moved keys were distinct in the old table, so each is placed in
        // a free slot without asking its `equals`, whose answer could write
        // one entry over another.
        for i in 0..old_capacity {
            if is_occupied(*old_states.add(i)) {
                let key = old_keys.add(i * self.key_size);
                let value = old_values.add(i * self.value_size);
                let hash = self.key_identity.hash(key, self.key_size);
                self.occupy_free_slot(hash, key, value);
            }
        }

        Self::free_tables(
            old_states,
            old_keys,
            old_values,
            old_capacity,
            self.key_size,
            self.value_size,
        );
    }

    /// Writes `key` and `value` over the entry the map holds in `idx`, releasing
    /// that entry first.
    unsafe fn overwrite(&mut self, idx: usize, key: *const u8, value: *const u8) {
        self.release_entry(idx);
        self.write_entry(idx, key, value);
    }

    /// Copies `key` and `value` into slot `idx`.
    unsafe fn write_entry(&mut self, idx: usize, key: *const u8, value: *const u8) {
        ptr::copy_nonoverlapping(key, self.keys.add(idx * self.key_size), self.key_size);
        if self.value_size > 0 {
            let dest_value = self.values.add(idx * self.value_size);
            ptr::copy_nonoverlapping(value, dest_value, self.value_size);
        }
    }

    /// Adds the entry of a key of hash `hash`, which the map does not hold,
    /// in slot `idx`, which holds no entry.
    unsafe fn occupy(&mut self, idx: usize, hash: u64, key: *const u8, value: *const u8) {
        self.write_entry(idx, key, value);
        *self.states.add(idx) = occupied_tag(hash);
        self.len += 1;
        self.layout_changed();
    }

    /// Adds the entry of a key of hash `hash`, which the map does not hold,
    /// in the first free slot from its home slot on. A table with no free
    /// slot breaks the invariant that the length stays under the capacity,
    /// so the process is aborted rather than an entry written over.
    unsafe fn occupy_free_slot(&mut self, hash: u64, key: *const u8, value: *const u8) {
        let idx = self
            .free_slot(hash)
            .unwrap_or_else(|| std::process::abort());
        self.occupy(idx, hash, key, value);
    }

    /// Sets a key-value pair, growing the table if necessary.
    ///
    /// A key the map already holds is overwritten in its slot and never
    /// grows the table, so replacing a value moves no entry: a walk holding
    /// a slot stays on it.
    ///
    /// Whether the map holds the key is read once, and that one answer
    /// decides both whether the table grows and where the key goes.
    #[allow(clippy::missing_safety_doc)]
    pub unsafe fn set(&mut self, key: *const u8, value: *const u8) {
        match self.find_slot(key) {
            Probe::Found(idx) => self.overwrite(idx, key, value),
            Probe::Absent {
                slot: Some(idx),
                hash,
            } if !self.is_over_load_with_one_more() => self.occupy(idx, hash, key, value),
            Probe::Absent { hash, .. } => {
                self.grow();
                self.occupy_free_slot(hash, key, value);
            }
        }
    }

    /// Whether one more entry would take the table past its load factor.
    fn is_over_load_with_one_more(&self) -> bool {
        // Security Invariant: Use checked multiplication to prevent integer overflow during load factor checks
        self.capacity == 0
            || match (
                self.len.saturating_add(1).checked_mul(LOAD_FACTOR_DEN),
                self.capacity.checked_mul(LOAD_FACTOR_NUM),
            ) {
                (Some(l), Some(c)) => l > c,
                _ => true,
            }
    }

    /// Gets a pointer to the value for a key, or null if not found.
    #[allow(clippy::missing_safety_doc)]
    pub unsafe fn get(&self, key: *const u8) -> *const u8 {
        if self.capacity == 0 || self.len == 0 {
            return ptr::null();
        }
        match self.find_slot(key) {
            Probe::Found(idx) => self.values.add(idx * self.value_size),
            Probe::Absent { .. } => ptr::null(),
        }
    }

    /// The slot holding `key`, or `None` if the map does not hold it.
    #[allow(clippy::missing_safety_doc)]
    pub unsafe fn slot_of(&self, key: *const u8) -> Option<usize> {
        if self.capacity == 0 || self.len == 0 {
            return None;
        }
        match self.find_slot(key) {
            Probe::Found(idx) => Some(idx),
            Probe::Absent { .. } => None,
        }
    }

    /// The value in `slot`, or `None` unless the slot holds an entry.
    #[allow(clippy::missing_safety_doc)]
    pub unsafe fn value_in_slot(&self, slot: i64) -> Option<*const u8> {
        let slot = usize::try_from(slot)
            .ok()
            .filter(|&slot| slot < self.capacity)?;
        is_occupied(*self.states.add(slot))
            .then(|| self.values.add(slot * self.value_size).cast_const())
    }

    /// The first slot at or after `from` that holds an entry, or `None` when
    /// no slot from there on does. A negative `from` starts at the first slot.
    unsafe fn next_occupied_slot(&self, from: i64) -> Option<usize> {
        let start = usize::try_from(from.max(0)).ok()?;
        let states = self.states;
        (start..self.capacity).find(|&slot| is_occupied(*states.add(slot)))
    }

    /// The key in `slot`, or `None` unless the slot holds an entry.
    unsafe fn key_in_slot(&self, slot: i64) -> Option<*const u8> {
        let slot = usize::try_from(slot)
            .ok()
            .filter(|&slot| slot < self.capacity)?;
        is_occupied(*self.states.add(slot))
            .then(|| self.keys.add(slot * self.key_size).cast_const())
    }

    /// Removes a key-value pair. Returns true if the key was found and removed.
    #[allow(clippy::missing_safety_doc)]
    pub unsafe fn remove(&mut self, key: *const u8) -> bool {
        if self.capacity == 0 || self.len == 0 {
            return false;
        }
        if let Probe::Found(idx) = self.find_slot(key) {
            self.release_entry(idx);
            *self.states.add(idx) = SLOT_TOMBSTONE;
            self.len -= 1;
            self.layout_changed();
            true
        } else {
            false
        }
    }

    /// Returns true if the map contains the given key.
    #[allow(clippy::missing_safety_doc)]
    pub unsafe fn contains_key(&self, key: *const u8) -> bool {
        if self.capacity == 0 || self.len == 0 {
            return false;
        }
        matches!(self.find_slot(key), Probe::Found(_))
    }

    /// Clears all entries from the map.
    pub fn clear(&mut self) {
        if self.capacity > 0 && !self.states.is_null() {
            unsafe {
                if self.val_callbacks.is_counted() || self.key_callbacks.is_counted() {
                    self.for_each_entry(|idx| self.release_entry(idx));
                }
                ptr::write_bytes(self.states, 0, self.capacity);
            }
        }
        self.len = 0;
        self.layout_changed();
    }
}

impl Drop for MiriMap {
    fn drop(&mut self) {
        unsafe {
            Self::free_tables(
                self.states,
                self.keys,
                self.values,
                self.capacity,
                self.key_size,
                self.value_size,
            );
        }
    }
}

/// Stable FFI interface for map operations.
pub mod ffi {
    use super::*;
    use crate::element_bytes::{read_slot, require_fits_slot, with_slot_bytes, write_slot};
    use crate::guard;
    use std::ptr;

    /// Creates a new empty map with the given key/value sizes and key kind.
    ///
    /// `key_kind` is one of the kinds in [`crate::element_identity`].
    ///
    /// Allocates `[RC=1][MiriMap fields]`.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_map_new(
        key_size: usize,
        value_size: usize,
        key_kind: usize,
    ) -> *mut MiriMap {
        let payload = alloc_with_rc(STRUCT_SIZE);
        if payload.is_null() {
            return ptr::null_mut();
        }
        let map = payload as *mut MiriMap;
        let mut key_identity = ElementIdentity::BYTES;
        key_identity.set_kind(key_kind);
        // The block may be one a released value left behind: every field is
        // written, never left to the allocator.
        map.write(MiriMap {
            states: ptr::null_mut(),
            keys: ptr::null_mut(),
            values: ptr::null_mut(),
            len: 0,
            capacity: 0,
            key_size,
            value_size,
            key_identity,
            val_callbacks: ElementCallbacks::PLAIN,
            key_callbacks: ElementCallbacks::PLAIN,
            cursor: SlotCursor::default(),
            last_found: Cell::new(None),
        });
        map
    }

    /// Returns the number of entries in the map.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_map_len(ptr: *const MiriMap) -> usize {
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() {
            return 0;
        }
        (*ptr).len
    }

    /// Returns true (1) if the map is empty, false (0) otherwise.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_map_is_empty(ptr: *const MiriMap) -> u8 {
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

    /// Sets a key-value pair in the map.
    ///
    /// Key and value are each handed over by address: `key` points at its
    /// `key_payload` bytes and `value` at its `value_payload` bytes, each laid
    /// out at the full width of its slot (see [`crate::element_bytes`]), so an
    /// entry of any width arrives whole. A managed key or value is the
    /// reference written at that address, donated to the map.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_map_set(
        ptr: *mut MiriMap,
        key: *const u8,
        key_payload: usize,
        value: *const u8,
        value_payload: usize,
    ) {
        guard::guard_check(ptr as *mut u8);
        if value.is_null() {
            return;
        }
        let Some((map, _held)) = key_receiver(ptr, key, key_payload) else {
            return;
        };
        require_fits_slot(value_payload, map.value_size);
        let value_size = map.value_size;
        with_slot_bytes(key, key_payload, map.key_size, |key| {
            with_slot_bytes(value, value_payload, value_size, |value| {
                map.set(key, value)
            })
        });
    }

    /// Sets a copy of a key-value pair the caller only lends.
    ///
    /// Key and value are handed over by address as `miri_rt_map_set` takes
    /// them, but the caller keeps its references: the map stores the copy of
    /// the key and of the value their own `clone` makes when one is
    /// registered, and a reference of its own to a shared one otherwise.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_map_set_copy(
        ptr: *mut MiriMap,
        key: *const u8,
        key_payload: usize,
        value: *const u8,
        value_payload: usize,
    ) {
        guard::guard_check(ptr as *mut u8);
        if value.is_null() {
            return;
        }
        let Some((map, _held)) = key_receiver(ptr, key, key_payload) else {
            return;
        };
        require_fits_slot(value_payload, map.value_size);
        let value_size = map.value_size;
        let (key_callbacks, val_callbacks) = (map.key_callbacks, map.val_callbacks);
        let key_size = map.key_size;
        with_slot_bytes(key, key_payload, key_size, |key| {
            with_slot_bytes(value, value_payload, value_size, |value| {
                key_callbacks.with_copy(key, key_size, |key| {
                    val_callbacks.with_copy(value, value_size, |value| map.set(key, value))
                })
            })
        });
    }

    /// Hands the value for a key, handed over as `miri_rt_map_set` takes it,
    /// to the caller's `out_payload`-byte storage at `out`.
    ///
    /// A key the map does not hold writes a zero value.
    ///
    /// Everything a map hands out this way is owned by whoever receives it, as
    /// any value a function returns is: the caller's copy gets a hold of its
    /// own, or the release at the end of the caller's binding would free an
    /// entry the map still holds.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_map_get(
        ptr: *const MiriMap,
        key: *const u8,
        key_payload: usize,
        out: *mut u8,
        out_payload: usize,
    ) {
        guard::guard_check(ptr as *mut u8);
        let Some((map, _held)) = key_receiver(ptr as *mut MiriMap, key, key_payload) else {
            read_slot(out, ptr::null(), out_payload, 0);
            return;
        };
        let result = with_slot_bytes(key, key_payload, map.key_size, |key| map.get(key));
        read_slot(out, result, out_payload, map.value_size);
        if !result.is_null() {
            map.val_callbacks.share_slot(out, map.value_size);
        }
    }

    /// The slot holding a key, handed over as `miri_rt_map_set` takes it, or
    /// -1 if the map does not hold the key. With
    /// [`miri_rt_map_value_in_slot`] it answers a lookup with one probe where
    /// asking `contains_key` and then `get` makes two.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_map_slot_of(
        ptr: *const MiriMap,
        key: *const u8,
        key_payload: usize,
    ) -> i64 {
        guard::guard_check(ptr as *mut u8);
        let Some((map, _held)) = key_receiver(ptr as *mut MiriMap, key, key_payload) else {
            return -1;
        };
        with_slot_bytes(key, key_payload, map.key_size, |key| map.slot_of(key))
            .and_then(|slot| i64::try_from(slot).ok())
            .unwrap_or(-1)
    }

    /// Hands the value in `slot`, as [`miri_rt_map_slot_of`] found it, to the
    /// caller's `out_payload`-byte storage at `out`, owned as
    /// [`miri_rt_map_get`] hands it. A slot past the table, or one that holds
    /// no entry because the map changed since, writes a zero value.
    ///
    /// TODO: this and `miri_rt_map_key_in_slot` still hand out an owned copy,
    /// where `miri_rt_map_value_at` lends: `Map.get` and the map iterator
    /// store what they read in an optional, which a body shared across
    /// instantiations would build from a lent word without funding it. Until
    /// they lend, `Map.equals` and `get` give a resource entry a second holder.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_map_value_in_slot(
        ptr: *const MiriMap,
        slot: i64,
        out: *mut u8,
        out_payload: usize,
    ) {
        guard::guard_check(ptr as *mut u8);
        let Some(map) = ptr.as_ref() else {
            read_slot(out, ptr::null(), out_payload, 0);
            return;
        };
        let Some(value) = map.value_in_slot(slot) else {
            read_slot(out, ptr::null(), out_payload, 0);
            return;
        };
        read_slot(out, value, out_payload, map.value_size);
        map.val_callbacks.share_slot(out, map.value_size);
    }

    /// The first slot at or after `from` that holds an entry, or -1 when no
    /// slot from there on does — past the last entry, past the end of the
    /// table, or for a null map. A negative `from` starts at the first slot.
    ///
    /// With [`miri_rt_map_key_in_slot`] and [`miri_rt_map_value_in_slot`] it
    /// walks a map in one pass: start at 0 and ask again from one past each
    /// slot it answers.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_map_next_slot(ptr: *const MiriMap, from: i64) -> i64 {
        guard::guard_check(ptr as *mut u8);
        ptr.as_ref()
            .and_then(|map| map.next_occupied_slot(from))
            .and_then(|slot| i64::try_from(slot).ok())
            .unwrap_or(-1)
    }

    /// Hands the key in `slot`, as [`miri_rt_map_next_slot`] found it, to the
    /// caller's `payload`-byte storage at `out`, owned as
    /// [`miri_rt_map_key_at`] hands it. A slot outside the table, or one that
    /// holds no entry because the map changed since, writes a zero key.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_map_key_in_slot(
        ptr: *const MiriMap,
        slot: i64,
        out: *mut u8,
        payload: usize,
    ) {
        guard::guard_check(ptr as *mut u8);
        let Some(map) = ptr.as_ref() else {
            read_slot(out, ptr::null(), payload, 0);
            return;
        };
        let Some(key) = map.key_in_slot(slot) else {
            read_slot(out, ptr::null(), payload, 0);
            return;
        };
        read_slot(out, key, payload, map.key_size);
        map.key_callbacks.share_slot(out, map.key_size);
    }

    /// Hands the value for a key, handed over as `miri_rt_map_set` takes it,
    /// to the caller's `out_payload`-byte storage at `out`, aborting if the key
    /// is not found.
    ///
    /// Used for direct map indexing (`m[key]`). For safe access, use `m.get(key)`
    /// which returns an Option.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_map_get_checked(
        ptr: *const MiriMap,
        key: *const u8,
        key_payload: usize,
        out: *mut u8,
        out_payload: usize,
    ) {
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() {
            eprintln!("Runtime error: map index on null map");
            std::process::abort();
        }
        if key.is_null() {
            eprintln!("Runtime error: map index with no key");
            std::process::abort();
        }
        let Some((map, _held)) = key_receiver(ptr as *mut MiriMap, key, key_payload) else {
            std::process::abort();
        };
        let result = with_slot_bytes(key, key_payload, map.key_size, |key| map.get(key));
        if result.is_null() {
            eprintln!("Runtime error: map key not found");
            std::process::abort();
        }
        // Indexing reads through to the entry the map still owns: `m[k]` is
        // consumed in place by the expression around it, which never releases
        // what it read. Raising the count here would strand it instead.
        read_slot(out, result, out_payload, map.value_size);
    }

    /// Writes the `value_payload` bytes at `value` over the value of a key,
    /// handed over as `miri_rt_map_set` takes it, aborting if the key is not
    /// found.
    ///
    /// The bytes are the ones `miri_rt_map_get_checked` lent for that key,
    /// changed in the meantime: every reference among them is the entry's
    /// own, so none is taken and none is released.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_map_put_back(
        ptr: *mut MiriMap,
        key: *const u8,
        key_payload: usize,
        value: *const u8,
        value_payload: usize,
    ) {
        guard::guard_check(ptr as *mut u8);
        let Some((map, _held)) = key_receiver(ptr, key, key_payload) else {
            eprintln!("Runtime error: a map entry is put back with no map or no key");
            std::process::abort();
        };
        require_fits_slot(value_payload, map.value_size);
        let slot = with_slot_bytes(key, key_payload, map.key_size, |key| map.slot_of(key));
        let Some(slot) = slot else {
            eprintln!("Runtime error: map key not found");
            std::process::abort();
        };
        let dest = map.values.add(slot * map.value_size);
        write_slot(dest, value, value_payload, map.value_size);
    }

    /// Returns true (1) if the map contains the given key, handed over as
    /// `miri_rt_map_set` takes it.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_map_contains_key(
        ptr: *const MiriMap,
        key: *const u8,
        key_payload: usize,
    ) -> u8 {
        guard::guard_check(ptr as *mut u8);
        let Some((map, _held)) = key_receiver(ptr as *mut MiriMap, key, key_payload) else {
            return 0;
        };
        with_slot_bytes(key, key_payload, map.key_size, |key| {
            u8::from(map.contains_key(key))
        })
    }

    /// Removes the entry with the given key, handed over as `miri_rt_map_set`
    /// takes it.
    ///
    /// Returns true (1) if the key was found and removed, false (0) otherwise.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_map_remove(
        ptr: *mut MiriMap,
        key: *const u8,
        key_payload: usize,
    ) -> u8 {
        guard::guard_check(ptr as *mut u8);
        let Some((map, _held)) = key_receiver(ptr, key, key_payload) else {
            return 0;
        };
        let key_size = map.key_size;
        with_slot_bytes(key, key_payload, key_size, |key| u8::from(map.remove(key)))
    }

    /// Stores in slot `slot` of `copy`, a table as large as `src`'s, a copy
    /// of the entry `src` holds there: a counted key or value cloned by its
    /// registered `clone`, or counted again when it has none; any other one
    /// its bytes. The key is copied before the value.
    unsafe fn copy_entry(src: &MiriMap, copy: &mut MiriMap, slot: usize) {
        copy.write_entry(slot, src.key_slot(slot), src.value_slot(slot));
        copy.key_callbacks
            .copy_slot(copy.key_slot(slot), copy.key_size);
        copy.val_callbacks
            .copy_slot(copy.value_slot(slot), copy.value_size);
    }

    /// The map a key entry point works on, or `None` when there is no map or no
    /// key to work with.
    ///
    /// When matching keys runs their own `equals` or `hash`, the map is held
    /// for as long as the returned hold lives: that Miri code may drop the
    /// last other reference to the map while the entry point is still working
    /// on it.
    ///
    /// A key whose width does not fit the map's key slots is a compiler defect
    /// that would store or look up part of a key, so the process is aborted.
    unsafe fn key_receiver<'a>(
        ptr: *mut MiriMap,
        key: *const u8,
        key_payload: usize,
    ) -> Option<(&'a mut MiriMap, Option<crate::rc::Held>)> {
        if ptr.is_null() || key.is_null() {
            return None;
        }
        let map = &mut *ptr;
        require_fits_slot(key_payload, map.key_size);
        let held = map
            .key_identity
            .runs_miri_code()
            .then(|| crate::rc::Held::new(ptr as *mut u8, release_map));
        Some((map, held))
    }

    /// Clears all entries from the map.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_map_clear(ptr: *mut MiriMap) {
        guard::guard_check(ptr as *mut u8);
        if !ptr.is_null() {
            (*ptr).clear();
        }
    }

    /// Sets the drop function for managed values.
    ///
    /// `fn_ptr` is an [`crate::element_callbacks::ElementDropFn`]: the map calls
    /// it with the address of the value's slot whenever it lets go of an entry by
    /// `remove`, `clear`, or `set` overwriting an existing key.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_map_set_val_drop_fn(ptr: *mut MiriMap, fn_ptr: usize) {
        guard::guard_check(ptr as *mut u8);
        if !ptr.is_null() {
            (*ptr).val_callbacks.set_drop_fn(fn_ptr);
        }
    }

    /// Sets the drop function for managed keys.
    ///
    /// `fn_ptr` is an [`crate::element_callbacks::ElementDropFn`]: the map calls
    /// it with the address of the key's slot whenever it lets go of an entry by
    /// `remove`, `clear`, `free`, or `set` overwriting an existing key.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_map_set_key_drop_fn(ptr: *mut MiriMap, fn_ptr: usize) {
        guard::guard_check(ptr as *mut u8);
        if !ptr.is_null() {
            (*ptr).key_callbacks.set_drop_fn(fn_ptr);
        }
    }

    /// Sets the clone function for Cloneable values.
    ///
    /// `fn_ptr` is an [`crate::element_callbacks::ElementCloneFn`]:
    /// `miri_rt_map_clone` and `miri_rt_map_set_copy` call it with the address of
    /// the slot they copied a value's bits to, instead of counting the reference
    /// there again.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_map_set_val_clone_fn(ptr: *mut MiriMap, fn_ptr: usize) {
        guard::guard_check(ptr as *mut u8);
        if !ptr.is_null() {
            (*ptr).val_callbacks.set_clone_fn(fn_ptr, "values");
        }
    }

    /// Sets the `key_clone_fn` callback, as `miri_rt_map_set_val_clone_fn`
    /// does for values: a copy of the map clones each key with it.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_map_set_key_clone_fn(ptr: *mut MiriMap, fn_ptr: usize) {
        guard::guard_check(ptr as *mut u8);
        if !ptr.is_null() {
            (*ptr).key_callbacks.set_clone_fn(fn_ptr, "keys");
        }
    }

    /// Sets the key kind, selecting how keys are hashed and compared.
    ///
    /// A map literal passes its key kind to `miri_rt_map_new`, but a map built
    /// by an empty constructor has no key operands to derive it from, so codegen
    /// supplies it here from the declared key type.
    ///
    /// # Safety
    /// - `ptr` must be a valid pointer to a `MiriMap`, or null.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_map_set_key_kind(ptr: *mut MiriMap, key_kind: usize) {
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() {
            return;
        }
        (*ptr).key_identity.set_kind(key_kind);
    }

    /// Matches keys through `fn_ptr`, an
    /// [`crate::element_identity::ElementEqualsFn`] the compiler generates
    /// from the key type's own `equals`.
    ///
    /// Registered before the first entry is stored, since every stored key sits
    /// where the rule in force when it arrived hashed it.
    ///
    /// # Safety
    /// - `ptr` must be a valid pointer to a `MiriMap`, or null.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_map_set_key_equals_fn(ptr: *mut MiriMap, fn_ptr: usize) {
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() {
            return;
        }
        (*ptr).key_identity.set_equals_fn(fn_ptr);
    }

    /// Hashes keys through `fn_ptr`, an
    /// [`crate::element_identity::ElementHashFn`] the compiler generates from
    /// the key type's `hash`, consistent with the registered equality.
    ///
    /// Registered before the first entry is stored, on the same contract as
    /// [`miri_rt_map_set_key_equals_fn`].
    ///
    /// # Safety
    /// - `ptr` must be a valid pointer to a `MiriMap`, or null.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_map_set_key_hash_fn(ptr: *mut MiriMap, fn_ptr: usize) {
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() {
            return;
        }
        (*ptr).key_identity.set_hash_fn(fn_ptr);
    }

    /// Hands the key at the nth occupied slot (0-based sequential index) to
    /// the caller's `payload`-byte storage at `out`.
    ///
    /// The library's own walks over a map read through it, below the map's
    /// length. An index past the last entry writes a zero key.
    ///
    /// A managed key is lent, not handed over: the map keeps owning it, the
    /// caller borrows it until the map is next written and never releases it,
    /// as `m[k]` reads through to a value (`@lends_element`).
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_map_key_at(
        ptr: *const MiriMap,
        nth: usize,
        out: *mut u8,
        payload: usize,
    ) {
        guard::guard_check(ptr as *mut u8);
        let Some((map, slot)) = nth_slot(ptr, nth) else {
            read_slot(out, ptr::null(), payload, 0);
            return;
        };
        let key = map.keys.add(slot * map.key_size);
        read_slot(out, key, payload, map.key_size);
    }

    /// Hands the value at the nth occupied slot (0-based sequential index) to
    /// the caller's `payload`-byte storage at `out`.
    ///
    /// It is the value beside the key [`MiriMap::miri_rt_map_key_at`] hands at
    /// the same index, and a managed value is lent on the same contract. An
    /// index past the last entry writes a zero value.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_map_value_at(
        ptr: *const MiriMap,
        nth: usize,
        out: *mut u8,
        payload: usize,
    ) {
        guard::guard_check(ptr as *mut u8);
        let Some((map, slot)) = nth_slot(ptr, nth) else {
            read_slot(out, ptr::null(), payload, 0);
            return;
        };
        let value = map.values.add(slot * map.value_size);
        read_slot(out, value, payload, map.value_size);
    }

    /// The map behind `ptr` and the slot of its entry at sequential `nth`, or
    /// `None` for a null map or an index past the last entry.
    unsafe fn nth_slot<'a>(ptr: *const MiriMap, nth: usize) -> Option<(&'a MiriMap, usize)> {
        let map = ptr.as_ref()?;
        Some((map, map.nth_entry(nth)?))
    }

    /// Frees a map and all its backing storage.
    ///
    /// The pointer must have been returned by `miri_rt_map_new` (points past RC header).
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_map_free(ptr: *mut MiriMap) {
        if ptr.is_null() {
            return;
        }
        let map = &*ptr;
        // The values are released by whoever frees the map: compiled code with
        // a loop of its own, `release_map` before it calls here.
        if map.key_callbacks.is_counted() {
            map.for_each_entry(|idx| map.key_callbacks.drop_slot(map.key_slot(idx)));
        }
        // Free internal tables
        MiriMap::free_tables(
            map.states,
            map.keys,
            map.values,
            map.capacity,
            map.key_size,
            map.value_size,
        );
        // Free the [RC][struct] block
        free_with_rc(ptr as *mut u8, STRUCT_SIZE);
    }

    /// Returns a shallow clone of the map with independent RC ownership.
    ///
    /// The copy has the original's capacity and holds every entry in the
    /// slot the original holds it in, removed slots marked as removed, so a
    /// walk holding a slot of the original goes on over the copy where it
    /// was: a write to a shared map copies it under a loop walking it. A
    /// managed key or value is cloned by its registered `clone`, or counted
    /// again when it has none, so the original and the copy each hold their
    /// own reference: neither map's release frees what the other holds.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_map_clone(ptr: *const MiriMap) -> *mut MiriMap {
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() {
            return miri_rt_map_new(0, 0, 0);
        }
        let src = &*ptr;
        let new_map = miri_rt_map_new(src.key_size, src.value_size, 0);
        if new_map.is_null() {
            return new_map;
        }
        let copy = &mut *new_map;
        copy.key_identity = src.key_identity;
        copy.val_callbacks = src.val_callbacks;
        copy.key_callbacks = src.key_callbacks;
        if src.states.is_null() || src.capacity == 0 {
            return new_map;
        }
        let Some((states, keys, values)) =
            MiriMap::alloc_tables(src.capacity, src.key_size, src.value_size)
        else {
            // Out of memory while copying, as while growing: abort rather
            // than hand back a map missing entries.
            std::process::abort();
        };
        copy.states = states;
        copy.keys = keys;
        copy.values = values;
        copy.capacity = src.capacity;
        for slot in 0..src.capacity {
            let state = *src.states.add(slot);
            if is_occupied(state) {
                copy_entry(src, copy, slot);
            }
            *copy.states.add(slot) = state;
        }
        copy.len = src.len;
        new_map
    }

    /// Copy-on-Write check: if the map has more than one owner, produce an
    /// independent clone and decrement the old RC. Returns the (possibly new)
    /// pointer that the caller should now use.
    ///
    /// Invariant: the caller must treat the returned pointer as freshly owned
    /// (RC=1). The old pointer's RC is decremented inside this function and
    /// must not be used again by the caller.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_map_cow(ptr: *mut MiriMap) -> *mut MiriMap {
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
        let new_ptr = miri_rt_map_clone(ptr);
        crate::rc_stats::count_cow_copy();
        if new_ptr.is_null() {
            return ptr;
        }
        if rc > 1 {
            *rc_ptr -= 1;
        }
        new_ptr
    }

    /// The drop function of an element that is a map: gives up the reference the
    /// slot at `slot` holds. A null slot or reference releases nothing.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_map_decref_element(slot: *mut u8) {
        release_map(reference_in_slot(slot));
    }

    /// The clone function of an element that is a map: replaces the reference
    /// the slot at `slot` holds by one to a clone of the map.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_map_clone_element(slot: *mut u8) {
        clone_reference_in_slot(slot, |map| miri_rt_map_clone(map.cast()).cast());
    }

    /// Gives up one reference to the map at `map`, releasing its entries and
    /// freeing it when that was the last.
    ///
    /// Compiled code releases a map's values with a loop of its own before it
    /// calls `miri_rt_map_free`, which releases the keys alone; a map released
    /// from here has no such loop, so its values are released first.
    unsafe fn release_map(map: *mut u8) {
        if !crate::rc::decref(map) {
            return;
        }
        let map = map as *mut MiriMap;
        let values = (*map).val_callbacks;
        if values.is_counted() {
            (*map).for_each_entry(|idx| values.drop_slot((*map).value_slot(idx)));
        }
        miri_rt_map_free(map);
    }
} // pub mod ffi

#[cfg(test)]
mod walk_tests {
    use super::ffi::*;
    use super::MiriMap;
    use crate::slot_cursor::take_probes;

    const WORD: usize = std::mem::size_of::<usize>();

    /// A map of plain word keys `0..len`, each holding twice its key.
    unsafe fn map_of(len: usize) -> *mut MiriMap {
        let map = miri_rt_map_new(WORD, WORD, 0);
        for key in 0..len {
            set(map, key, key * 2);
        }
        map
    }

    unsafe fn set(map: *mut MiriMap, key: usize, value: usize) {
        miri_rt_map_set(map, word_addr(&key), WORD, word_addr(&value), WORD);
    }

    unsafe fn key_at(map: *const MiriMap, nth: usize) -> usize {
        let mut key = 0usize;
        miri_rt_map_key_at(map, nth, &mut key as *mut usize as *mut u8, WORD);
        key
    }

    unsafe fn value_at(map: *const MiriMap, nth: usize) -> usize {
        let mut value = 0usize;
        miri_rt_map_value_at(map, nth, &mut value as *mut usize as *mut u8, WORD);
        value
    }

    fn word_addr(word: &usize) -> *const u8 {
        word as *const usize as *const u8
    }

    #[test]
    fn full_walk_of_a_large_map_probes_linearly() {
        let _balance = crate::rc::balance_guard();
        unsafe {
            let len = 100_000;
            let map = map_of(len);
            let capacity = (*map).capacity;
            take_probes();
            let mut seen = vec![false; len];
            for nth in 0..len {
                let key = key_at(map, nth);
                assert_eq!(value_at(map, nth), key * 2);
                seen[key] = true;
            }
            let probes = take_probes();
            assert!(seen.iter().all(|&s| s), "every key is walked once");
            assert!(
                probes <= capacity + 2 * len,
                "a walk of {len} entries over {capacity} slots probed {probes} slots"
            );
            miri_rt_map_free(map);
        }
    }

    #[test]
    fn removal_mid_walk_counts_positions_in_the_changed_map() {
        let _balance = crate::rc::balance_guard();
        unsafe {
            let map = map_of(50);
            let fifth = key_at(map, 5);
            let sixth = key_at(map, 6);
            miri_rt_map_remove(map, word_addr(&fifth), WORD);
            assert_eq!(
                key_at(map, 5),
                sixth,
                "the entry after a removed one moves up"
            );
            miri_rt_map_free(map);
        }
    }

    /// Each slot holding an entry, first to last, with the key it holds.
    unsafe fn slots(map: *const MiriMap) -> Vec<(i64, usize)> {
        let mut found = Vec::new();
        let mut slot = miri_rt_map_next_slot(map, 0);
        while slot >= 0 {
            let mut key = 0usize;
            miri_rt_map_key_in_slot(map, slot, &mut key as *mut usize as *mut u8, WORD);
            found.push((slot, key));
            slot = miri_rt_map_next_slot(map, slot + 1);
        }
        found
    }

    #[test]
    fn a_copy_keeps_every_entry_in_its_slot() {
        let _balance = crate::rc::balance_guard();
        unsafe {
            let map = map_of(40);
            for key in (0..40).step_by(3) {
                miri_rt_map_remove(map, word_addr(&key), WORD);
            }
            let copy = miri_rt_map_clone(map);
            assert_eq!((*copy).capacity, (*map).capacity);
            assert_eq!((*copy).len, (*map).len);
            assert_eq!(slots(copy), slots(map), "every entry keeps its slot");
            for key in 0..40 {
                assert_eq!(
                    miri_rt_map_slot_of(copy, word_addr(&key), WORD),
                    miri_rt_map_slot_of(map, word_addr(&key), WORD),
                    "key {key} is found where the original holds it"
                );
            }
            miri_rt_map_free(copy);
            miri_rt_map_free(map);
        }
    }

    #[test]
    fn setting_a_present_key_at_the_load_limit_moves_no_entry() {
        let _balance = crate::rc::balance_guard();
        unsafe {
            // Six entries fill eight slots to the load limit, so one more
            // insertion would grow the table.
            let map = map_of(6);
            let capacity = (*map).capacity;
            let before = slots(map);
            set(map, 3, 99);
            assert_eq!((*map).capacity, capacity, "no table growth");
            assert_eq!(slots(map), before, "every entry keeps its slot");
            assert_eq!(
                value_at(map, before.iter().position(|&(_, k)| k == 3).unwrap_or(0)),
                99
            );
            miri_rt_map_free(map);
        }
    }

    #[test]
    fn insertion_mid_walk_counts_positions_in_the_changed_map() {
        let _balance = crate::rc::balance_guard();
        unsafe {
            let map = map_of(20);
            key_at(map, 10);
            for key in 1_000..1_100 {
                set(map, key, 0);
            }
            let walked: Vec<_> = (0..120).map(|nth| key_at(map, nth)).collect();
            let mut sorted = walked.clone();
            sorted.sort_unstable();
            sorted.dedup();
            assert_eq!(
                sorted.len(),
                120,
                "a walk after growth sees each entry once"
            );
            miri_rt_map_free(map);
        }
    }
}
