// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use by_address::{
    miri_rt_set_add, miri_rt_set_contains, miri_rt_set_element_at, miri_rt_set_element_in_slot,
    miri_rt_set_remove,
};
use miri_runtime_core::set::ffi::*;
use miri_runtime_core::set::MiriSet;

/// The set entry points that take or hand back an element, called the way
/// compiled code calls them: by the address of the element's bytes.
///
/// A test spells an element as a value word, so each wrapper lends out that
/// word's address, or reads the word back from the storage it lent. The wrappers shadow the glob-imported entry points of the
/// same name, which `ffi_abi` exercises directly.
mod by_address {
    use miri_runtime_core::set::{ffi, MiriSet};

    /// # Safety
    /// `set` is a live set or null.
    pub unsafe fn miri_rt_set_add(set: *mut MiriSet, elem: usize) -> u8 {
        ffi::miri_rt_set_add(
            set,
            &elem as *const usize as *const u8,
            std::mem::size_of::<usize>(),
        )
    }

    /// # Safety
    /// `set` is a live set or null.
    pub unsafe fn miri_rt_set_contains(set: *const MiriSet, elem: usize) -> u8 {
        ffi::miri_rt_set_contains(
            set,
            &elem as *const usize as *const u8,
            std::mem::size_of::<usize>(),
        )
    }

    /// # Safety
    /// `set` is a live set or null.
    pub unsafe fn miri_rt_set_remove(set: *mut MiriSet, elem: usize) -> u8 {
        ffi::miri_rt_set_remove(
            set,
            &elem as *const usize as *const u8,
            std::mem::size_of::<usize>(),
        )
    }

    /// # Safety
    /// `set` is a live set or null.
    pub unsafe fn miri_rt_set_element_at(set: *const MiriSet, index: usize) -> usize {
        let mut elem = 0usize;
        ffi::miri_rt_set_element_at(
            set,
            index,
            &mut elem as *mut usize as *mut u8,
            std::mem::size_of::<usize>(),
        );
        elem
    }

    /// # Safety
    /// `set` is a live set or null.
    pub unsafe fn miri_rt_set_element_in_slot(set: *const MiriSet, slot: i64) -> usize {
        let mut elem = 0usize;
        ffi::miri_rt_set_element_in_slot(
            set,
            slot,
            &mut elem as *mut usize as *mut u8,
            std::mem::size_of::<usize>(),
        );
        elem
    }
}

#[test]
fn test_set_new_empty() {
    unsafe {
        let set = miri_rt_set_new(8);
        assert!(!set.is_null());
        assert_eq!(miri_rt_set_len(set), 0);
        assert_eq!(miri_rt_set_is_empty(set), 1);
        miri_rt_set_free(set);
    }
}

/// Verifies that load factor calculations and set growth handling execute safely
/// without arithmetic overflow.
#[test]
fn test_set_load_factor_overflow_safety() {
    unsafe {
        let set = miri_rt_set_new(8);
        for i in 0..100usize {
            miri_rt_set_add(set, i);
        }
        assert_eq!(miri_rt_set_len(set), 100);
        miri_rt_set_free(set);
    }
}

#[test]
fn test_set_add_contains() {
    unsafe {
        let set = miri_rt_set_new(8);

        assert_eq!(miri_rt_set_add(set, 10), 1);
        assert_eq!(miri_rt_set_add(set, 20), 1);
        assert_eq!(miri_rt_set_add(set, 10), 0); // duplicate

        assert_eq!(miri_rt_set_len(set), 2);
        assert_eq!(miri_rt_set_contains(set, 10), 1);
        assert_eq!(miri_rt_set_contains(set, 20), 1);
        assert_eq!(miri_rt_set_contains(set, 30), 0);

        miri_rt_set_free(set);
    }
}

#[test]
fn test_set_remove() {
    unsafe {
        let set = miri_rt_set_new(8);

        miri_rt_set_add(set, 42);
        assert_eq!(miri_rt_set_len(set), 1);

        assert_eq!(miri_rt_set_remove(set, 42), 1);
        assert_eq!(miri_rt_set_len(set), 0);
        assert_eq!(miri_rt_set_remove(set, 42), 0); // not found

        miri_rt_set_free(set);
    }
}

#[test]
fn test_set_clear() {
    unsafe {
        let set = miri_rt_set_new(8);

        for i in 0..5usize {
            miri_rt_set_add(set, i);
        }
        assert_eq!(miri_rt_set_len(set), 5);

        miri_rt_set_clear(set);
        assert_eq!(miri_rt_set_len(set), 0);
        assert_eq!(miri_rt_set_is_empty(set), 1);

        miri_rt_set_free(set);
    }
}

#[test]
fn test_set_element_at() {
    unsafe {
        let set = miri_rt_set_new(8);

        miri_rt_set_add(set, 10);
        miri_rt_set_add(set, 20);
        miri_rt_set_add(set, 30);

        let mut elements = Vec::new();
        for i in 0..3 {
            elements.push(miri_rt_set_element_at(set, i));
        }
        elements.sort();
        assert_eq!(elements, vec![10, 20, 30]);

        miri_rt_set_free(set);
    }
}

#[test]
fn test_set_grow() {
    unsafe {
        let set = miri_rt_set_new(8);

        for i in 0..20usize {
            miri_rt_set_add(set, i);
        }
        assert_eq!(miri_rt_set_len(set), 20);

        for i in 0..20usize {
            assert_eq!(miri_rt_set_contains(set, i), 1);
        }

        miri_rt_set_free(set);
    }
}

#[test]
fn test_set_dedup_on_construction() {
    unsafe {
        let set = miri_rt_set_new(8);

        miri_rt_set_add(set, 1);
        miri_rt_set_add(set, 2);
        miri_rt_set_add(set, 2);
        miri_rt_set_add(set, 3);
        miri_rt_set_add(set, 3);
        miri_rt_set_add(set, 3);

        assert_eq!(miri_rt_set_len(set), 3);

        miri_rt_set_free(set);
    }
}

#[test]
fn test_set_rc_header() {
    unsafe {
        let set = miri_rt_set_new(8);
        assert!(!set.is_null());

        let rc_ptr = (set as *mut u8).sub(miri_runtime_core::rc::RC_HEADER_SIZE) as *const usize;
        assert_eq!(*rc_ptr, 1, "RC should be 1 after creation");

        miri_rt_set_free(set);
    }
}

/// Regression test for tombstone probe-chain bug:
/// After removing an element, re-adding a colliding element must not
/// create a duplicate.
#[test]
fn test_set_remove_then_readd_no_duplicate() {
    unsafe {
        let set = miri_rt_set_new(8);

        // Insert values that may collide in the hash table
        for i in 0..6usize {
            miri_rt_set_add(set, i);
        }
        assert_eq!(miri_rt_set_len(set), 6);

        // Remove some elements (creates tombstones)
        miri_rt_set_remove(set, 1);
        miri_rt_set_remove(set, 3);
        assert_eq!(miri_rt_set_len(set), 4);

        // Re-add a value that still exists — must be a no-op
        assert_eq!(miri_rt_set_add(set, 2), 0); // duplicate
        assert_eq!(miri_rt_set_len(set), 4);

        // Re-add removed values — should work
        assert_eq!(miri_rt_set_add(set, 1), 1);
        assert_eq!(miri_rt_set_add(set, 3), 1);
        assert_eq!(miri_rt_set_len(set), 6);

        // Adding them again must be a no-op
        assert_eq!(miri_rt_set_add(set, 1), 0);
        assert_eq!(miri_rt_set_add(set, 3), 0);
        assert_eq!(miri_rt_set_len(set), 6);

        // All values must be present
        for i in 0..6usize {
            assert_eq!(miri_rt_set_contains(set, i), 1, "missing element {i}");
        }

        miri_rt_set_free(set);
    }
}

#[test]
fn test_set_heavy_remove_readd_cycle() {
    unsafe {
        let set = miri_rt_set_new(8);

        // Insert 50 elements
        for i in 0..50usize {
            miri_rt_set_add(set, i);
        }
        assert_eq!(miri_rt_set_len(set), 50);

        // Remove even numbers
        for i in (0..50usize).step_by(2) {
            miri_rt_set_remove(set, i);
        }
        assert_eq!(miri_rt_set_len(set), 25);

        // Verify odd numbers still present, even numbers gone
        for i in 0..50usize {
            if i % 2 == 0 {
                assert_eq!(miri_rt_set_contains(set, i), 0);
            } else {
                assert_eq!(miri_rt_set_contains(set, i), 1);
            }
        }

        // Re-add even numbers
        for i in (0..50usize).step_by(2) {
            assert_eq!(miri_rt_set_add(set, i), 1);
        }
        assert_eq!(miri_rt_set_len(set), 50);

        // All should be present
        for i in 0..50usize {
            assert_eq!(miri_rt_set_contains(set, i), 1);
        }

        miri_rt_set_free(set);
    }
}

#[test]
fn test_set_null_safety() {
    unsafe {
        assert_eq!(miri_rt_set_len(std::ptr::null()), 0);
        assert_eq!(miri_rt_set_is_empty(std::ptr::null()), 1);
        assert_eq!(miri_rt_set_add(std::ptr::null_mut(), 42), 0);
        assert_eq!(miri_rt_set_contains(std::ptr::null(), 42), 0);
        assert_eq!(miri_rt_set_remove(std::ptr::null_mut(), 42), 0);
        assert_eq!(miri_rt_set_element_at(std::ptr::null(), 0), 0);
        miri_rt_set_clear(std::ptr::null_mut()); // must not crash
        miri_rt_set_free(std::ptr::null_mut()); // must not crash
    }
}

#[test]
fn test_set_elem_drop_fn_called_on_free() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static DROP_CALLS_FREE: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn counting_drop_free(_p: *mut u8) {
        DROP_CALLS_FREE.fetch_add(1, Ordering::SeqCst);
    }

    unsafe {
        DROP_CALLS_FREE.store(0, Ordering::SeqCst);

        let set = miri_rt_set_new(8);
        miri_rt_set_set_elem_drop_fn(set, counting_drop_free as *const () as usize);

        miri_rt_set_add(set, 0xAAAA_0000);
        miri_rt_set_add(set, 0xBBBB_0000);

        miri_rt_set_free(set);

        assert_eq!(DROP_CALLS_FREE.load(Ordering::SeqCst), 2);
    }
}

#[test]
fn test_set_elem_drop_fn_called_on_remove() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static DROP_CALLS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn counting_drop(_p: *mut u8) {
        DROP_CALLS.fetch_add(1, Ordering::SeqCst);
    }

    unsafe {
        DROP_CALLS.store(0, Ordering::SeqCst);

        let set = miri_rt_set_new(8);
        miri_rt_set_set_elem_drop_fn(set, counting_drop as *const () as usize);

        miri_rt_set_add(set, 0xAAAA_0000);
        miri_rt_set_add(set, 0xBBBB_0000);

        // Remove one element: drop fn should fire once.
        assert_eq!(miri_rt_set_remove(set, 0xAAAA_0000), 1);
        assert_eq!(DROP_CALLS.load(Ordering::SeqCst), 1);

        // Remove non-existent: no extra drop.
        assert_eq!(miri_rt_set_remove(set, 0xCCCC_0000), 0);
        assert_eq!(DROP_CALLS.load(Ordering::SeqCst), 1);

        // Free remaining — one more drop.
        miri_rt_set_free(set);
        assert_eq!(DROP_CALLS.load(Ordering::SeqCst), 2);
    }
}

#[test]
fn test_set_elem_drop_fn_called_on_clear() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static DROP_CALLS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn counting_drop(_p: *mut u8) {
        DROP_CALLS.fetch_add(1, Ordering::SeqCst);
    }

    unsafe {
        DROP_CALLS.store(0, Ordering::SeqCst);

        let set = miri_rt_set_new(8);
        miri_rt_set_set_elem_drop_fn(set, counting_drop as *const () as usize);

        miri_rt_set_add(set, 0xAAAA_0000);
        miri_rt_set_add(set, 0xBBBB_0000);
        miri_rt_set_add(set, 0xCCCC_0000);

        miri_rt_set_clear(set);
        assert_eq!(DROP_CALLS.load(Ordering::SeqCst), 3);
        assert_eq!(miri_rt_set_len(set), 0);

        // Free empty set: no extra drops.
        miri_rt_set_free(set);
        assert_eq!(DROP_CALLS.load(Ordering::SeqCst), 3);
    }
}

#[test]
fn test_set_free_without_drop_fn_is_noop_for_elements() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static DROP_CALLS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn counting_drop(_p: *mut u8) {
        DROP_CALLS.fetch_add(1, Ordering::SeqCst);
    }

    unsafe {
        DROP_CALLS.store(0, Ordering::SeqCst);

        let set = miri_rt_set_new(8);
        miri_rt_set_add(set, 0xAAAA_0000);
        miri_rt_set_add(set, 0xBBBB_0000);

        // Never set elem_drop_fn — no element drops on free.
        miri_rt_set_free(set);

        assert_eq!(DROP_CALLS.load(Ordering::SeqCst), 0);
        let _ = counting_drop as unsafe extern "C" fn(*mut u8);
    }
}

#[test]
fn test_set_element_at_out_of_bounds() {
    unsafe {
        let set = miri_rt_set_new(8);
        miri_rt_set_add(set, 42);

        assert_eq!(miri_rt_set_element_at(set, 0), 42);
        assert_eq!(miri_rt_set_element_at(set, 1), 0); // out of bounds
        assert_eq!(miri_rt_set_element_at(set, 100), 0);

        miri_rt_set_free(set);
    }
}

#[test]
fn test_set_clear_then_reuse() {
    unsafe {
        let set = miri_rt_set_new(8);

        for i in 0..10usize {
            miri_rt_set_add(set, i);
        }
        miri_rt_set_clear(set);

        // Should be able to add elements again
        for i in 100..110usize {
            miri_rt_set_add(set, i);
        }
        assert_eq!(miri_rt_set_len(set), 10);

        // Old elements gone, new ones present
        assert_eq!(miri_rt_set_contains(set, 0), 0);
        assert_eq!(miri_rt_set_contains(set, 100), 1);

        miri_rt_set_free(set);
    }
}

#[test]
fn test_set_single_element() {
    unsafe {
        let set = miri_rt_set_new(8);

        miri_rt_set_add(set, 99);
        assert_eq!(miri_rt_set_len(set), 1);
        assert_eq!(miri_rt_set_is_empty(set), 0);
        assert_eq!(miri_rt_set_contains(set, 99), 1);
        assert_eq!(miri_rt_set_element_at(set, 0), 99);

        miri_rt_set_remove(set, 99);
        assert_eq!(miri_rt_set_len(set), 0);
        assert_eq!(miri_rt_set_is_empty(set), 1);

        miri_rt_set_free(set);
    }
}

#[test]
fn test_set_cow_null_returns_null() {
    unsafe {
        let result = miri_rt_set_cow(std::ptr::null_mut());
        assert!(result.is_null());
    }
}

#[test]
fn test_set_cow_unique_returns_same_pointer() {
    unsafe {
        let set = miri_rt_set_new(8);
        miri_rt_set_add(set, 1);
        let rc_ptr = (set as *mut u8).sub(miri_runtime_core::rc::RC_HEADER_SIZE) as *const usize;
        assert_eq!(*rc_ptr, 1);

        let cowed = miri_rt_set_cow(set);
        assert_eq!(cowed, set, "RC=1 → no copy");
        assert_eq!(*rc_ptr, 1);

        miri_rt_set_free(set);
    }
}

#[test]
fn test_set_cow_shared_copies_and_decrefs() {
    unsafe {
        let set = miri_rt_set_new(8);
        miri_rt_set_add(set, 10);
        miri_rt_set_add(set, 20);
        miri_rt_set_add(set, 30);
        let rc_ptr = (set as *mut u8).sub(miri_runtime_core::rc::RC_HEADER_SIZE) as *mut usize;
        *rc_ptr = 2;

        let cowed = miri_rt_set_cow(set);
        assert_ne!(cowed, set, "RC>1 → fresh pointer");
        assert_eq!(*rc_ptr, 1, "old RC decremented");

        let new_rc_ptr =
            (cowed as *mut u8).sub(miri_runtime_core::rc::RC_HEADER_SIZE) as *const usize;
        assert_eq!(*new_rc_ptr, 1);
        assert_eq!(miri_rt_set_len(cowed), 3);
        assert_eq!(miri_rt_set_contains(cowed, 10), 1);
        assert_eq!(miri_rt_set_contains(cowed, 20), 1);
        assert_eq!(miri_rt_set_contains(cowed, 30), 1);

        miri_rt_set_free(set);
        miri_rt_set_free(cowed);
    }
}

/// An immortal set is never handed out for writing: a copy is, and the
/// original is left alone.
#[test]
fn test_set_cow_immortal_copies_and_leaves_the_original() {
    unsafe {
        let set = miri_rt_set_new(8);
        miri_rt_set_add(set, 1);
        let rc_ptr = (set as *mut u8).sub(miri_runtime_core::rc::RC_HEADER_SIZE) as *mut usize;
        let immortal = (-1isize) as usize;
        *rc_ptr = immortal;

        let cowed = miri_rt_set_cow(set);
        assert_ne!(cowed, set, "immortal RC → fresh pointer");
        assert_eq!(*rc_ptr, immortal, "immortal RC unchanged");
        assert_eq!(miri_rt_set_len(cowed), 1);

        *rc_ptr = 1;
        miri_rt_set_free(set);
        miri_rt_set_free(cowed);
    }
}

/// Builds a runtime string holding `text` in an allocation of its own.
unsafe fn owned_string(text: &str) -> usize {
    miri_runtime_core::miri_rt_string_from_raw(text.as_ptr(), text.len()) as usize
}

unsafe fn release_string(ptr: usize) {
    miri_runtime_core::miri_rt_string_free(ptr as *mut miri_runtime_core::MiriString);
}

#[test]
fn test_set_of_strings_matches_equal_content_in_separate_allocations() {
    unsafe {
        let set = miri_rt_set_new(8);
        miri_rt_set_set_elem_kind(set, miri_runtime_core::element_identity::BY_STRING_CONTENT);
        let stored = owned_string("pear");
        let probe = owned_string("pear");
        let other = owned_string("fig");
        assert_ne!(stored, probe, "the probe must be a separate allocation");

        assert_eq!(miri_rt_set_add(set, stored), 1);
        assert_eq!(
            miri_rt_set_add(set, probe),
            0,
            "equal content is a duplicate"
        );
        assert_eq!(miri_rt_set_len(set), 1);
        assert_eq!(miri_rt_set_contains(set, probe), 1);
        assert_eq!(miri_rt_set_contains(set, other), 0);
        assert_eq!(miri_rt_set_remove(set, probe), 1);
        assert_eq!(miri_rt_set_len(set), 0);

        miri_rt_set_free(set);
        release_string(stored);
        release_string(probe);
        release_string(other);
    }
}

#[test]
fn test_set_clone_keeps_matching_strings_by_content() {
    unsafe {
        let set = miri_rt_set_new(8);
        miri_rt_set_set_elem_kind(set, miri_runtime_core::element_identity::BY_STRING_CONTENT);
        let stored = owned_string("pear");
        let probe = owned_string("pear");
        miri_rt_set_add(set, stored);

        let copy = miri_rt_set_clone(set);
        assert_eq!(miri_rt_set_contains(copy, probe), 1);
        assert_eq!(miri_rt_set_add(copy, probe), 0);

        miri_rt_set_free(set);
        miri_rt_set_free(copy);
        release_string(stored);
        release_string(probe);
    }
}

/// An element equality that treats two boxed integers as equal when they hold
/// the same number, standing in for a compiled `equals` thunk.
unsafe extern "C" fn boxed_ints_equal(a: *const u8, b: *const u8) -> u8 {
    u8::from(*(a as *const i64) == *(b as *const i64))
}

#[test]
fn test_set_with_an_equals_callback_matches_through_it() {
    unsafe {
        let set = miri_rt_set_new(8);
        miri_rt_set_set_elem_equals_fn(set, boxed_ints_equal as *const () as usize);
        let values: Vec<Box<i64>> = (0..40).map(|i| Box::new(i % 10)).collect();
        for value in &values {
            miri_rt_set_add(set, &**value as *const i64 as usize);
        }
        assert_eq!(
            miri_rt_set_len(set),
            10,
            "equal values across growth stay one element"
        );

        let probe = Box::new(7i64);
        let missing = Box::new(70i64);
        assert_eq!(miri_rt_set_contains(set, &*probe as *const i64 as usize), 1);
        assert_eq!(
            miri_rt_set_contains(set, &*missing as *const i64 as usize),
            0
        );
        assert_eq!(miri_rt_set_remove(set, &*probe as *const i64 as usize), 1);
        assert_eq!(miri_rt_set_len(set), 9);

        miri_rt_set_free(set);
    }
}

static HASHED_ELEMENTS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// A hash consistent with [`boxed_ints_equal`], standing in for a compiled
/// `hash` thunk, that counts how often the set asks for one.
unsafe extern "C" fn boxed_int_hash(value: *const u8) -> i64 {
    HASHED_ELEMENTS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    *(value as *const i64)
}

#[test]
fn test_set_with_a_hash_callback_places_elements_through_it() {
    unsafe {
        let set = miri_rt_set_new(8);
        miri_rt_set_set_elem_equals_fn(set, boxed_ints_equal as *const () as usize);
        miri_rt_set_set_elem_hash_fn(set, boxed_int_hash as *const () as usize);
        let before = HASHED_ELEMENTS.load(std::sync::atomic::Ordering::SeqCst);
        let values: Vec<Box<i64>> = (0..40).map(|i| Box::new(i % 10)).collect();
        for value in &values {
            miri_rt_set_add(set, &**value as *const i64 as usize);
        }
        assert_eq!(miri_rt_set_len(set), 10);
        assert!(
            HASHED_ELEMENTS.load(std::sync::atomic::Ordering::SeqCst) >= before + 40,
            "every added element is hashed through the callback"
        );
        let probe = Box::new(7i64);
        let missing = Box::new(70i64);
        assert_eq!(miri_rt_set_contains(set, &*probe as *const i64 as usize), 1);
        assert_eq!(
            miri_rt_set_contains(set, &*missing as *const i64 as usize),
            0
        );
        miri_rt_set_free(set);
    }
}

static RELEASED_DUPLICATES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

unsafe extern "C" fn count_release(_elem: *mut u8) {
    RELEASED_DUPLICATES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
}

#[test]
fn test_set_add_releases_the_reference_a_rejected_duplicate_donated() {
    unsafe {
        let set = miri_rt_set_new(8);
        miri_rt_set_set_elem_drop_fn(set, count_release as *const () as usize);
        RELEASED_DUPLICATES.store(0, std::sync::atomic::Ordering::SeqCst);

        assert_eq!(miri_rt_set_add(set, 0x1000), 1);
        assert_eq!(
            RELEASED_DUPLICATES.load(std::sync::atomic::Ordering::SeqCst),
            0
        );
        assert_eq!(miri_rt_set_add(set, 0x1000), 0);
        assert_eq!(
            RELEASED_DUPLICATES.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "the duplicate's donated reference is released, the stored one kept"
        );
        miri_rt_set_clear(set);
        assert_eq!(
            RELEASED_DUPLICATES.load(std::sync::atomic::Ordering::SeqCst),
            2
        );
        miri_rt_set_free(set);
    }
}

/// A boxed value in an allocation of its own, holding `value` in its first
/// eight bytes — the shape codegen gives a `Some`.
unsafe fn owned_box(value: u64) -> usize {
    let boxed = Box::into_raw(Box::new(value));
    boxed as usize
}

unsafe fn release_box(ptr: usize) {
    drop(Box::from_raw(ptr as *mut u64));
}

#[test]
fn test_set_of_optionals_matches_equal_values_in_separate_boxes() {
    unsafe {
        let set = miri_rt_set_new(8);
        miri_rt_set_set_elem_kind(
            set,
            miri_runtime_core::element_identity::through_optionals(
                miri_runtime_core::element_identity::BY_BYTES,
                1,
                8,
                false,
            ),
        );
        let stored = owned_box(2);
        let probe = owned_box(2);
        let other = owned_box(3);
        assert_ne!(stored, probe, "the probe must be a separate box");

        assert_eq!(miri_rt_set_add(set, stored), 1);
        assert_eq!(
            miri_rt_set_add(set, probe),
            0,
            "an equal value in another box is a duplicate"
        );
        assert_eq!(miri_rt_set_len(set), 1);
        assert_eq!(miri_rt_set_contains(set, probe), 1);
        assert_eq!(miri_rt_set_contains(set, other), 0);

        miri_rt_set_free(set);
        release_box(stored);
        release_box(probe);
        release_box(other);
    }
}

#[test]
fn test_set_of_optionals_keeps_an_absent_value_apart_from_a_present_one() {
    unsafe {
        let set = miri_rt_set_new(8);
        miri_rt_set_set_elem_kind(
            set,
            miri_runtime_core::element_identity::through_optionals(
                miri_runtime_core::element_identity::BY_BYTES,
                1,
                8,
                false,
            ),
        );
        let zero = owned_box(0);

        assert_eq!(miri_rt_set_add(set, 0), 1, "an absent value is a value");
        assert_eq!(miri_rt_set_add(set, 0), 0, "and it is one value");
        assert_eq!(
            miri_rt_set_add(set, zero),
            1,
            "a box holding zero is not the absence of a box"
        );
        assert_eq!(miri_rt_set_len(set), 2);
        assert_eq!(miri_rt_set_contains(set, 0), 1);

        miri_rt_set_free(set);
        release_box(zero);
    }
}

/// The rule applied to the boxed value is the one the kind names, so a box
/// holding a string is matched by that string's content.
#[test]
fn test_set_of_optional_strings_matches_boxed_content() {
    unsafe {
        let set = miri_rt_set_new(8);
        miri_rt_set_set_elem_kind(
            set,
            miri_runtime_core::element_identity::through_optionals(
                miri_runtime_core::element_identity::BY_STRING_CONTENT,
                1,
                8,
                false,
            ),
        );
        let stored_text = owned_string("pear");
        let probe_text = owned_string("pear");
        let stored = owned_box(stored_text as u64);
        let probe = owned_box(probe_text as u64);

        assert_eq!(miri_rt_set_add(set, stored), 1);
        assert_eq!(miri_rt_set_add(set, probe), 0);
        assert_eq!(miri_rt_set_len(set), 1);
        assert_eq!(miri_rt_set_contains(set, probe), 1);

        miri_rt_set_free(set);
        release_box(stored);
        release_box(probe);
        release_string(stored_text);
        release_string(probe_text);
    }
}

/// A value narrower than its box is read at its own width: the bytes past it
/// are whatever the allocation held, and reading them would separate two equal
/// values.
#[test]
fn test_set_of_optionals_reads_a_narrow_value_at_its_own_width() {
    unsafe {
        let set = miri_rt_set_new(8);
        miri_rt_set_set_elem_kind(
            set,
            miri_runtime_core::element_identity::through_optionals(
                miri_runtime_core::element_identity::BY_BYTES,
                1,
                4,
                false,
            ),
        );
        let stored = owned_box(0x1111_1111_0000_0007);
        let probe = owned_box(0x2222_2222_0000_0007);

        assert_eq!(miri_rt_set_add(set, stored), 1);
        assert_eq!(
            miri_rt_set_add(set, probe),
            0,
            "the four bytes past the value must not be read"
        );
        assert_eq!(miri_rt_set_len(set), 1);

        miri_rt_set_free(set);
        release_box(stored);
        release_box(probe);
    }
}

/// An optional whose innermost payload is a managed pointer is that pointer,
/// with `None` a null word: there is no box to open, so the slot is read the
/// way a bare string element is, and only a null is the absence of a value.
#[test]
fn test_set_of_nullable_strings_matches_content_and_keeps_null_apart() {
    unsafe {
        let set = miri_rt_set_new(8);
        miri_rt_set_set_elem_kind(
            set,
            miri_runtime_core::element_identity::through_optionals(
                miri_runtime_core::element_identity::BY_STRING_CONTENT,
                0,
                8,
                true,
            ),
        );
        let stored = owned_string("pear");
        let probe = owned_string("pear");
        let empty = owned_string("");

        assert_eq!(miri_rt_set_add(set, 0), 1, "an absent string is a value");
        assert_eq!(miri_rt_set_add(set, 0), 0, "and it is one value");
        assert_eq!(miri_rt_set_add(set, stored), 1);
        assert_eq!(
            miri_rt_set_add(set, probe),
            0,
            "equal content in another allocation is a duplicate"
        );
        assert_eq!(
            miri_rt_set_add(set, empty),
            1,
            "an empty string is present, not absent"
        );
        assert_eq!(miri_rt_set_len(set), 3);
        assert_eq!(miri_rt_set_contains(set, probe), 1);
        assert_eq!(miri_rt_set_contains(set, 0), 1);

        miri_rt_set_free(set);
        release_string(stored);
        release_string(probe);
        release_string(empty);
    }
}

/// One boxed layer around a nullable string: `None` is a null slot, `Some(None)`
/// a box holding a null word, and `Some(Some(s))` a box holding the string's
/// pointer. The three are three different values, and a present empty string
/// is not an absent one.
#[test]
fn test_set_of_boxed_nullable_strings_keeps_each_layer_of_absence_apart() {
    unsafe {
        let set = miri_rt_set_new(8);
        miri_rt_set_set_elem_kind(
            set,
            miri_runtime_core::element_identity::through_optionals(
                miri_runtime_core::element_identity::BY_STRING_CONTENT,
                1,
                8,
                true,
            ),
        );
        let stored_text = owned_string("pear");
        let probe_text = owned_string("pear");
        let some_none = owned_box(0);
        let other_some_none = owned_box(0);
        let stored = owned_box(stored_text as u64);
        let probe = owned_box(probe_text as u64);
        let empty_text = owned_string("");
        let some_empty = owned_box(empty_text as u64);

        assert_eq!(miri_rt_set_add(set, 0), 1);
        assert_eq!(miri_rt_set_add(set, some_none), 1, "Some(None) is not None");
        assert_eq!(
            miri_rt_set_add(set, other_some_none),
            0,
            "two boxes holding None are one value"
        );
        assert_eq!(miri_rt_set_add(set, stored), 1);
        assert_eq!(miri_rt_set_add(set, probe), 0);
        assert_eq!(
            miri_rt_set_add(set, some_empty),
            1,
            "Some(Some(\"\")) is not Some(None)"
        );
        assert_eq!(miri_rt_set_len(set), 4);
        assert_eq!(miri_rt_set_contains(set, 0), 1);
        assert_eq!(miri_rt_set_contains(set, other_some_none), 1);
        assert_eq!(miri_rt_set_contains(set, probe), 1);

        assert_eq!(miri_rt_set_remove(set, other_some_none), 1);
        assert_eq!(miri_rt_set_contains(set, 0), 1, "None outlives Some(None)");
        assert_eq!(miri_rt_set_contains(set, some_none), 0);

        miri_rt_set_free(set);
        for boxed in [some_none, other_some_none, stored, probe, some_empty] {
            release_box(boxed);
        }
        for text in [stored_text, probe_text, empty_text] {
            release_string(text);
        }
    }
}

/// The three element entry points called with a sixteen-byte element: twice the
/// width of a value word, which is the width the by-address ABI exists for.
mod wide {
    use miri_runtime_core::set::{ffi, MiriSet};

    /// # Safety
    /// `set` is a live set whose element size is sixteen bytes.
    pub unsafe fn add(set: *mut MiriSet, elem: i128) -> u8 {
        ffi::miri_rt_set_add(set, (&elem as *const i128).cast(), 16)
    }

    /// # Safety
    /// `set` is a live set whose element size is sixteen bytes.
    pub unsafe fn contains(set: *const MiriSet, elem: i128) -> u8 {
        ffi::miri_rt_set_contains(set, (&elem as *const i128).cast(), 16)
    }

    /// # Safety
    /// `set` is a live set whose element size is sixteen bytes.
    pub unsafe fn remove(set: *mut MiriSet, elem: i128) -> u8 {
        ffi::miri_rt_set_remove(set, (&elem as *const i128).cast(), 16)
    }
}

/// A sixteen-byte element reaches the set whole. `i128::MAX` and `-1` fill their
/// low eight bytes with the same ones and differ only above bit 63, so a set
/// handed a value word alone would fold them into one element and answer every
/// lookup for either with the other.
#[test]
fn test_set_distinguishes_sixteen_byte_elements_sharing_a_low_word() {
    unsafe {
        let set = miri_rt_set_new(16);

        assert_eq!(wide::add(set, i128::MAX), 1);
        assert_eq!(wide::add(set, -1), 1);
        assert_eq!(wide::add(set, i128::MAX), 0, "the same element twice");
        assert_eq!(miri_rt_set_len(set), 2);

        assert_eq!(wide::contains(set, i128::MAX), 1);
        assert_eq!(wide::contains(set, -1), 1);
        assert_eq!(wide::contains(set, i128::MIN), 0);

        assert_eq!(wide::remove(set, i128::MAX), 1);
        assert_eq!(miri_rt_set_len(set), 1);
        assert_eq!(wide::contains(set, i128::MAX), 0);
        assert_eq!(
            wide::contains(set, -1),
            1,
            "removing one element must leave its low-word twin"
        );

        miri_rt_set_free(set);
    }
}

/// A null element address is refused rather than read: the entry points take an
/// address from compiled code, and reading one that is not there would fault
/// before anything could report it.
#[test]
fn test_set_element_entry_points_refuse_a_null_element_address() {
    unsafe {
        let set = miri_rt_set_new(8);
        assert_eq!(miri_rt_set_add(set, 10), 1);

        assert_eq!(
            miri_runtime_core::set::ffi::miri_rt_set_add(set, std::ptr::null(), 8),
            0
        );
        assert_eq!(
            miri_runtime_core::set::ffi::miri_rt_set_contains(set, std::ptr::null(), 8),
            0
        );
        assert_eq!(
            miri_runtime_core::set::ffi::miri_rt_set_remove(set, std::ptr::null(), 8),
            0
        );
        assert_eq!(miri_rt_set_len(set), 1);

        miri_rt_set_free(set);
    }
}

/// An element held inline as two floats, the way a two-float struct sits in a
/// set's slot.
#[repr(C)]
struct FloatPair {
    x: f64,
    y: f64,
}

/// An equality over two elements handed over by the address of their bytes,
/// comparing each field as a number, standing in for a compiled field-wise
/// `equals`.
unsafe extern "C" fn float_pairs_equal(a: *const u8, b: *const u8) -> u8 {
    let (a, b) = (&*(a as *const FloatPair), &*(b as *const FloatPair));
    u8::from(a.x == b.x && a.y == b.y)
}

/// A hash consistent with [`float_pairs_equal`]: both zeros hash alike.
unsafe extern "C" fn float_pair_hash(value: *const u8) -> i64 {
    let pair = &*(value as *const FloatPair);
    let x = if pair.x == 0.0 { 0.0 } else { pair.x };
    let y = if pair.y == 0.0 { 0.0 } else { pair.y };
    (x.to_bits() ^ y.to_bits().rotate_left(17)) as i64
}

#[test]
fn test_set_hands_an_element_held_inline_to_its_callbacks_by_address() {
    unsafe {
        let size = std::mem::size_of::<FloatPair>();
        let set = miri_rt_set_new(size);
        miri_rt_set_set_elem_kind(
            set,
            miri_runtime_core::element_identity::by_slot_address(
                miri_runtime_core::element_identity::BY_BYTES,
            ),
        );
        miri_rt_set_set_elem_equals_fn(set, float_pairs_equal as *const () as usize);
        miri_rt_set_set_elem_hash_fn(set, float_pair_hash as *const () as usize);
        let negative_zero = FloatPair { x: -0.0, y: 1.0 };
        let positive_zero = FloatPair { x: 0.0, y: 1.0 };
        let other = FloatPair { x: 2.0, y: 1.0 };
        let add = |pair: &FloatPair| {
            miri_runtime_core::set::ffi::miri_rt_set_add(
                set,
                pair as *const FloatPair as *const u8,
                size,
            )
        };
        assert_eq!(add(&negative_zero), 1);
        assert_eq!(add(&positive_zero), 0, "-0.0 and 0.0 are one element");
        assert_eq!(add(&other), 1);
        assert_eq!(miri_rt_set_len(set), 2);
        let found = miri_runtime_core::set::ffi::miri_rt_set_contains(
            set,
            &positive_zero as *const FloatPair as *const u8,
            size,
        );
        assert_eq!(found, 1);
        miri_rt_set_free(set);
    }
}

/// Every element of `set`, in slot order, walked with `next_slot` and read
/// with `element_in_slot`.
unsafe fn walk_by_slot(set: *const MiriSet) -> Vec<usize> {
    let mut elements = Vec::new();
    let mut slot = miri_rt_set_next_slot(set, 0);
    while slot >= 0 {
        elements.push(miri_rt_set_element_in_slot(set, slot));
        slot = miri_rt_set_next_slot(set, slot + 1);
    }
    elements
}

#[test]
fn test_set_slot_walk_visits_every_element_once() {
    unsafe {
        let set = miri_rt_set_new(8);
        for element in 0..40usize {
            miri_rt_set_add(set, element);
        }
        miri_rt_set_remove(set, 7);

        let mut walked = walk_by_slot(set);
        walked.sort_unstable();
        let expected: Vec<usize> = (0..40).filter(|&element| element != 7).collect();
        assert_eq!(walked, expected);

        miri_rt_set_free(set);
    }
}

#[test]
fn test_set_next_slot_answers_minus_one_past_the_last_element() {
    unsafe {
        let empty = miri_rt_set_new(8);
        assert_eq!(miri_rt_set_next_slot(empty, 0), -1, "an empty set");
        miri_rt_set_free(empty);

        let set = miri_rt_set_new(8);
        miri_rt_set_add(set, 5);
        let slot = miri_rt_set_next_slot(set, 0);
        assert!(slot >= 0);
        assert_eq!(
            miri_rt_set_next_slot(set, slot),
            slot,
            "`from` is inclusive"
        );
        assert_eq!(miri_rt_set_next_slot(set, slot + 1), -1);
        assert_eq!(miri_rt_set_next_slot(set, i64::MAX), -1, "past the table");
        assert_eq!(
            miri_rt_set_next_slot(set, -3),
            slot,
            "a negative `from` starts at the first slot"
        );
        assert_eq!(miri_rt_set_next_slot(std::ptr::null(), 0), -1);
        miri_rt_set_free(set);
    }
}

#[test]
fn test_set_element_in_a_slot_with_no_element_reads_zero() {
    unsafe {
        let set = miri_rt_set_new(8);
        miri_rt_set_add(set, 9);
        let slot = miri_rt_set_next_slot(set, 0);
        assert_eq!(miri_rt_set_element_in_slot(set, slot), 9);
        miri_rt_set_remove(set, 9);

        assert_eq!(
            miri_rt_set_element_in_slot(set, slot),
            0,
            "a removed element"
        );
        assert_eq!(miri_rt_set_element_in_slot(set, -1), 0);
        assert_eq!(miri_rt_set_element_in_slot(set, i64::MAX), 0);
        assert_eq!(miri_rt_set_element_in_slot(std::ptr::null(), 0), 0);
        miri_rt_set_free(set);
    }
}

unsafe extern "C" fn keep_element(_elem: *mut u8) {}

#[test]
fn test_set_element_in_slot_hands_a_managed_element_out_owned() {
    unsafe {
        let set = miri_rt_set_new(8);
        miri_rt_set_set_elem_drop_fn(set, keep_element as *const () as usize);
        let text = owned_string("pear");
        miri_rt_set_add(set, text);
        let count = (text as *mut u8).sub(miri_runtime_core::rc::RC_HEADER_SIZE) as *mut usize;
        assert_eq!(*count, 1);

        let slot = miri_rt_set_next_slot(set, 0);
        assert_eq!(miri_rt_set_element_in_slot(set, slot), text);
        assert_eq!(*count, 2, "the caller owns the element it receives");

        *count = 1;
        miri_rt_set_free(set);
        release_string(text);
    }
}

/// How many times [`counted_element_clone`] has run.
static ELEMENT_CLONES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// An element clone that counts its calls and copies the element word as it
/// is.
extern "C" fn counted_element_clone(element: *mut u8) -> *mut u8 {
    ELEMENT_CLONES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    element
}

/// An element drop that releases nothing: the stand-in elements are plain
/// words, and a clone is registered only after a drop.
extern "C" fn ignored_element_drop(_element: *mut u8) {}

/// Adding a copy of an element the set already holds copies nothing: no
/// clone runs, so no copy is made only to be released again.
#[test]
fn test_set_add_copy_of_a_held_element_clones_nothing() {
    unsafe {
        let set = miri_rt_set_new(8);
        miri_rt_set_set_elem_drop_fn(set, ignored_element_drop as *const () as usize);
        miri_rt_set_set_elem_clone_fn(set, counted_element_clone as *const () as usize);
        let element = 7usize;
        let lent = &element as *const usize as *const u8;
        assert_eq!(miri_rt_set_add_copy(set, lent, 8), 1);
        let before = ELEMENT_CLONES.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(miri_rt_set_add_copy(set, lent, 8), 0);
        let after = ELEMENT_CLONES.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(after, before, "a held element is not cloned again");
        assert_eq!(miri_rt_set_len(set), 1);
        miri_rt_set_free(set);
    }
}

/// An element whose `equals` and `hash` answer as program code may: `equals`
/// answers "the same element" the second time the set asks it about another
/// and "a different one" otherwise, and `hash` answers a new number each call.
/// It counts the references the set releases to it.
#[derive(Default)]
struct Liar {
    asked: std::cell::Cell<u32>,
    hashed: std::cell::Cell<i64>,
    released: std::cell::Cell<u32>,
    alike: std::cell::Cell<bool>,
    cloned: std::cell::Cell<u32>,
}

impl Liar {
    fn address(&self) -> usize {
        self as *const Liar as usize
    }
}

/// An `equals` true the second time the stored element is asked, false
/// otherwise: the elements stored last have not answered true yet when growth
/// moves them.
unsafe extern "C" fn equal_on_second_ask(stored: *const u8, _other: *const u8) -> u8 {
    let stored = &*(stored as *const Liar);
    stored.asked.set(stored.asked.get() + 1);
    u8::from(stored.asked.get() == 2)
}

/// An `equals` that holds for the same element only.
unsafe extern "C" fn equal_by_address(stored: *const u8, other: *const u8) -> u8 {
    u8::from(std::ptr::eq(stored, other))
}

/// A `hash` that answers one more each time it is asked.
unsafe extern "C" fn hash_once_more(elem: *const u8) -> i64 {
    let elem = &*(elem as *const Liar);
    elem.hashed.set(elem.hashed.get() + 1);
    elem.hashed.get()
}

unsafe extern "C" fn release_liar(elem: *mut u8) {
    let elem = &*(elem as *const Liar);
    elem.released.set(elem.released.get() + 1);
}

/// The slots of `set` that hold an element, in slot order, found without
/// handing any element out: a `Liar` is no counted allocation, so handing it
/// out would write a count into the word before it.
unsafe fn occupied_slots(set: *const MiriSet) -> Vec<i64> {
    let next_from = |from: i64| Some(miri_rt_set_next_slot(set, from)).filter(|&slot| slot >= 0);
    std::iter::successors(next_from(0), |&slot| next_from(slot + 1)).collect()
}

/// Asserts that `set` counts exactly the elements a walk finds, frees it,
/// and asserts every reference donated to it, `donated` per element of
/// `liars`, was released.
unsafe fn assert_set_releases_every_reference(set: *mut MiriSet, liars: &[Liar], donated: u32) {
    assert_eq!(
        miri_rt_set_len(set),
        occupied_slots(set).len(),
        "the length counts the elements the set holds"
    );
    miri_rt_set_free(set);
    for (i, liar) in liars.iter().enumerate() {
        assert_eq!(
            liar.released.get(),
            donated,
            "element {i} released once per reference"
        );
    }
}

/// Growth moves elements that were already distinct, so it places each in a
/// free slot of the new table whatever `equals` answers: none is written over
/// and lost, and the length stays the number held.
#[test]
fn test_set_growth_keeps_every_element_whatever_equals_answers() {
    unsafe {
        let set = miri_rt_set_new(8);
        miri_rt_set_set_elem_drop_fn(set, release_liar as *const () as usize);
        miri_rt_set_set_elem_equals_fn(set, equal_on_second_ask as *const () as usize);
        let liars: Vec<Liar> = (0..40).map(|_| Liar::default()).collect();
        for liar in &liars {
            miri_rt_set_add(set, liar.address());
        }
        assert_set_releases_every_reference(set, &liars, 1);
    }
}

/// One element added again and again under a `hash` that changes is stored
/// more than once; growth keeps every copy it holds a reference for.
#[test]
fn test_set_growth_keeps_every_copy_of_an_element_whose_hash_changes() {
    unsafe {
        let set = miri_rt_set_new(8);
        miri_rt_set_set_elem_drop_fn(set, release_liar as *const () as usize);
        miri_rt_set_set_elem_equals_fn(set, equal_by_address as *const () as usize);
        miri_rt_set_set_elem_hash_fn(set, hash_once_more as *const () as usize);
        let liars = [Liar::default()];
        for _ in 0..40 {
            miri_rt_set_add(set, liars[0].address());
        }
        assert_set_releases_every_reference(set, &liars, 40);
    }
}

/// An `equals` that answers what the stored element's `alike` says at the
/// time it is asked.
unsafe extern "C" fn equal_when_alike(stored: *const u8, _other: *const u8) -> u8 {
    u8::from((*(stored as *const Liar)).alike.get())
}

/// An element `clone` that counts its calls and hands back the same element.
unsafe extern "C" fn clone_liar(elem: *mut u8) -> *mut u8 {
    let liar = &*(elem as *const Liar);
    liar.cloned.set(liar.cloned.get() + 1);
    elem
}

/// A set's copy keeps every slot of the source and asks no element's
/// `equals`: one element held three times, as an `equals` that answered
/// "different" left it, is copied into the same three slots once `equals`
/// answers "the same", and the copy releases each reference it took.
#[test]
fn test_set_copy_keeps_every_slot_whatever_equals_answers_now() {
    unsafe {
        let set = miri_rt_set_new(8);
        miri_rt_set_set_elem_drop_fn(set, release_liar as *const () as usize);
        miri_rt_set_set_elem_clone_fn(set, clone_liar as *const () as usize);
        miri_rt_set_set_elem_equals_fn(set, equal_when_alike as *const () as usize);
        let liar = Liar::default();
        for _ in 0..3 {
            miri_rt_set_add(set, liar.address());
        }
        assert_eq!(miri_rt_set_len(set), 3);
        liar.alike.set(true);

        let copy = miri_rt_set_clone(set);
        assert_eq!(
            miri_rt_set_len(copy),
            3,
            "the copy holds what the source holds"
        );
        assert_eq!(
            occupied_slots(copy),
            occupied_slots(set),
            "in the same slots"
        );
        assert_eq!(liar.cloned.get(), 3, "each element is cloned once");

        miri_rt_set_free(copy);
        miri_rt_set_free(set);
        assert_eq!(liar.released.get(), 6, "every reference is released once");
    }
}

/// A copy keeps the source's removed slots as removed, so an element stored
/// past one is still found in the copy.
#[test]
fn test_set_copy_finds_elements_stored_past_a_removed_one() {
    unsafe {
        let set = miri_rt_set_new(8);
        for element in 0..40usize {
            miri_rt_set_add(set, element);
        }
        for element in (0..40usize).step_by(3) {
            miri_rt_set_remove(set, element);
        }

        let copy = miri_rt_set_clone(set);
        assert_eq!(miri_rt_set_len(copy), miri_rt_set_len(set));
        for element in 0..40usize {
            let held = u8::from(element % 3 != 0);
            assert_eq!(
                miri_rt_set_contains(copy, element),
                held,
                "element {element}"
            );
        }

        miri_rt_set_free(copy);
        miri_rt_set_free(set);
    }
}
