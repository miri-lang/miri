// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use by_address::{
    miri_rt_map_contains_key, miri_rt_map_get, miri_rt_map_get_checked, miri_rt_map_key_at,
    miri_rt_map_key_in_slot, miri_rt_map_remove, miri_rt_map_set, miri_rt_map_slot_of,
    miri_rt_map_value_at, miri_rt_map_value_in_slot,
};
use miri_runtime_core::map::ffi::*;

/// The map entry points that take or hand back a key or a value, called the
/// way compiled code calls them: by the address of the bytes.
///
/// A test spells a key or a value as a value word, so each wrapper lends out
/// that word's address. The wrappers shadow the glob-imported entry points of
/// the same name, which `ffi_abi` exercises directly.
mod by_address {
    use miri_runtime_core::map::{ffi, MiriMap};

    /// # Safety
    /// `map` is a live map or null.
    pub unsafe fn miri_rt_map_set(map: *mut MiriMap, key: usize, value: usize) {
        ffi::miri_rt_map_set(
            map,
            &key as *const usize as *const u8,
            std::mem::size_of::<usize>(),
            &value as *const usize as *const u8,
            std::mem::size_of::<usize>(),
        )
    }

    /// # Safety
    /// `map` is a live map or null.
    pub unsafe fn miri_rt_map_get(map: *const MiriMap, key: usize) -> usize {
        let mut value = 0usize;
        ffi::miri_rt_map_get(
            map,
            &key as *const usize as *const u8,
            std::mem::size_of::<usize>(),
            &mut value as *mut usize as *mut u8,
            std::mem::size_of::<usize>(),
        );
        value
    }

    /// # Safety
    /// `map` is a live map or null, and holds `key`.
    pub unsafe fn miri_rt_map_get_checked(map: *const MiriMap, key: usize) -> usize {
        let mut value = 0usize;
        ffi::miri_rt_map_get_checked(
            map,
            &key as *const usize as *const u8,
            std::mem::size_of::<usize>(),
            &mut value as *mut usize as *mut u8,
            std::mem::size_of::<usize>(),
        );
        value
    }

    /// # Safety
    /// `map` is a live map or null.
    pub unsafe fn miri_rt_map_contains_key(map: *const MiriMap, key: usize) -> u8 {
        ffi::miri_rt_map_contains_key(
            map,
            &key as *const usize as *const u8,
            std::mem::size_of::<usize>(),
        )
    }

    /// # Safety
    /// `map` is a live map or null.
    pub unsafe fn miri_rt_map_slot_of(map: *const MiriMap, key: usize) -> i64 {
        ffi::miri_rt_map_slot_of(
            map,
            &key as *const usize as *const u8,
            std::mem::size_of::<usize>(),
        )
    }

    /// # Safety
    /// `map` is a live map or null.
    pub unsafe fn miri_rt_map_value_in_slot(map: *const MiriMap, slot: i64) -> usize {
        let mut value = 0usize;
        ffi::miri_rt_map_value_in_slot(
            map,
            slot,
            &mut value as *mut usize as *mut u8,
            std::mem::size_of::<usize>(),
        );
        value
    }

    /// # Safety
    /// `map` is a live map or null.
    pub unsafe fn miri_rt_map_remove(map: *mut MiriMap, key: usize) -> u8 {
        ffi::miri_rt_map_remove(
            map,
            &key as *const usize as *const u8,
            std::mem::size_of::<usize>(),
        )
    }

    /// # Safety
    /// `map` is a live map or null.
    pub unsafe fn miri_rt_map_key_at(map: *const MiriMap, nth: usize) -> usize {
        let mut key = 0usize;
        ffi::miri_rt_map_key_at(
            map,
            nth,
            &mut key as *mut usize as *mut u8,
            std::mem::size_of::<usize>(),
        );
        key
    }

    /// # Safety
    /// `map` is a live map or null.
    pub unsafe fn miri_rt_map_value_at(map: *const MiriMap, nth: usize) -> usize {
        let mut value = 0usize;
        ffi::miri_rt_map_value_at(
            map,
            nth,
            &mut value as *mut usize as *mut u8,
            std::mem::size_of::<usize>(),
        );
        value
    }

    /// # Safety
    /// `map` is a live map or null.
    pub unsafe fn miri_rt_map_key_in_slot(map: *const MiriMap, slot: i64) -> usize {
        let mut key = 0usize;
        ffi::miri_rt_map_key_in_slot(
            map,
            slot,
            &mut key as *mut usize as *mut u8,
            std::mem::size_of::<usize>(),
        );
        key
    }
}
use miri_runtime_core::map::MiriMap;
use miri_runtime_core::string::MiriString;

#[test]
fn test_map_new_empty() {
    unsafe {
        let map = miri_rt_map_new(8, 8, 0);
        assert!(!map.is_null());
        assert_eq!(miri_rt_map_len(map), 0);
        assert_eq!(miri_rt_map_is_empty(map), 1);
        miri_rt_map_free(map);
    }
}

/// Verifies that load factor calculations and map growth handling execute safely
/// without arithmetic overflow.
#[test]
fn test_map_load_factor_overflow_safety() {
    unsafe {
        let map = miri_rt_map_new(8, 8, 0);
        for i in 0..100usize {
            miri_rt_map_set(map, i, i * 10);
        }
        assert_eq!(miri_rt_map_len(map), 100);
        for i in 0..100usize {
            assert_eq!(miri_rt_map_get(map, i), i * 10);
        }
        miri_rt_map_free(map);
    }
}

#[test]
fn test_map_set_get_int_keys() {
    unsafe {
        let map = miri_rt_map_new(8, 8, 0);

        miri_rt_map_set(map, 1, 100);
        miri_rt_map_set(map, 2, 200);
        miri_rt_map_set(map, 3, 300);

        assert_eq!(miri_rt_map_len(map), 3);
        assert_eq!(miri_rt_map_get(map, 1), 100);
        assert_eq!(miri_rt_map_get(map, 2), 200);
        assert_eq!(miri_rt_map_get(map, 3), 300);
        assert_eq!(miri_rt_map_get(map, 4), 0); // not found

        miri_rt_map_free(map);
    }
}

#[test]
fn test_map_overwrite() {
    unsafe {
        let map = miri_rt_map_new(8, 8, 0);

        miri_rt_map_set(map, 1, 100);
        assert_eq!(miri_rt_map_get(map, 1), 100);

        miri_rt_map_set(map, 1, 999);
        assert_eq!(miri_rt_map_get(map, 1), 999);
        assert_eq!(miri_rt_map_len(map), 1); // length unchanged

        miri_rt_map_free(map);
    }
}

#[test]
fn test_map_contains_key() {
    unsafe {
        let map = miri_rt_map_new(8, 8, 0);

        miri_rt_map_set(map, 42, 1);
        assert_eq!(miri_rt_map_contains_key(map, 42), 1);
        assert_eq!(miri_rt_map_contains_key(map, 99), 0);

        miri_rt_map_free(map);
    }
}

#[test]
fn test_map_slot_of_finds_the_slot_its_value_is_read_from() {
    unsafe {
        let map = miri_rt_map_new(8, 8, 0);
        for key in 0..40 {
            miri_rt_map_set(map, key, key * 10);
        }

        for key in 0..40 {
            let slot = miri_rt_map_slot_of(map, key);
            assert!(slot >= 0, "key {key} has no slot");
            assert_eq!(miri_rt_map_value_in_slot(map, slot), key * 10);
        }
        assert_eq!(miri_rt_map_slot_of(map, 99), -1);

        miri_rt_map_free(map);
    }
}

#[test]
fn test_map_value_in_a_slot_with_no_entry_reads_zero() {
    unsafe {
        let map = miri_rt_map_new(8, 8, 0);
        miri_rt_map_set(map, 1, 7);
        let slot = miri_rt_map_slot_of(map, 1);
        miri_rt_map_remove(map, 1);

        assert_eq!(miri_rt_map_value_in_slot(map, slot), 0);
        assert_eq!(miri_rt_map_value_in_slot(map, -1), 0);
        assert_eq!(miri_rt_map_value_in_slot(map, i64::MAX), 0);
        assert_eq!(miri_rt_map_slot_of(std::ptr::null(), 1), -1);
        assert_eq!(miri_rt_map_value_in_slot(std::ptr::null(), 0), 0);

        miri_rt_map_free(map);
    }
}

#[test]
fn test_map_remove() {
    unsafe {
        let map = miri_rt_map_new(8, 8, 0);

        miri_rt_map_set(map, 1, 100);
        miri_rt_map_set(map, 2, 200);
        assert_eq!(miri_rt_map_len(map), 2);

        assert_eq!(miri_rt_map_remove(map, 1), 1);
        assert_eq!(miri_rt_map_len(map), 1);
        assert_eq!(miri_rt_map_get(map, 1), 0); // removed
        assert_eq!(miri_rt_map_get(map, 2), 200); // still there

        assert_eq!(miri_rt_map_remove(map, 99), 0); // not found

        miri_rt_map_free(map);
    }
}

#[test]
fn test_map_clear() {
    unsafe {
        let map = miri_rt_map_new(8, 8, 0);

        miri_rt_map_set(map, 1, 100);
        miri_rt_map_set(map, 2, 200);
        assert_eq!(miri_rt_map_len(map), 2);

        miri_rt_map_clear(map);
        assert_eq!(miri_rt_map_len(map), 0);
        assert_eq!(miri_rt_map_is_empty(map), 1);
        assert_eq!(miri_rt_map_get(map, 1), 0);

        miri_rt_map_free(map);
    }
}

#[test]
fn test_map_grow() {
    unsafe {
        let map = miri_rt_map_new(8, 8, 0);

        // Insert enough entries to trigger growth (initial capacity is 8, load factor 3/4)
        for i in 0..20 {
            miri_rt_map_set(map, i, i * 10);
        }
        assert_eq!(miri_rt_map_len(map), 20);

        // Verify all entries are still accessible
        for i in 0..20 {
            assert_eq!(miri_rt_map_get(map, i), i * 10);
        }

        miri_rt_map_free(map);
    }
}

#[test]
fn test_map_remove_then_reinsert() {
    unsafe {
        let map = miri_rt_map_new(8, 8, 0);

        miri_rt_map_set(map, 1, 100);
        miri_rt_map_remove(map, 1);
        assert_eq!(miri_rt_map_get(map, 1), 0);

        // Reinsert at same key
        miri_rt_map_set(map, 1, 200);
        assert_eq!(miri_rt_map_get(map, 1), 200);
        assert_eq!(miri_rt_map_len(map), 1);

        miri_rt_map_free(map);
    }
}

#[test]
fn test_map_key_at_value_at() {
    unsafe {
        let map = miri_rt_map_new(8, 8, 0);

        miri_rt_map_set(map, 10, 100);
        miri_rt_map_set(map, 20, 200);
        miri_rt_map_set(map, 30, 300);

        // Collect keys and values via key_at/value_at
        let mut keys = Vec::new();
        let mut values = Vec::new();
        for i in 0..3 {
            keys.push(miri_rt_map_key_at(map, i));
            values.push(miri_rt_map_value_at(map, i));
        }
        keys.sort();
        values.sort();

        assert_eq!(keys, vec![10, 20, 30]);
        assert_eq!(values, vec![100, 200, 300]);

        // Out of bounds returns 0
        assert_eq!(miri_rt_map_key_at(map, 3), 0);
        assert_eq!(miri_rt_map_value_at(map, 3), 0);

        miri_rt_map_free(map);
    }
}

#[test]
fn test_map_rc_header() {
    unsafe {
        let map = miri_rt_map_new(8, 8, 0);
        assert!(!map.is_null());

        let rc_ptr = (map as *mut u8).sub(miri_runtime_core::rc::RC_HEADER_SIZE) as *const usize;
        assert_eq!(*rc_ptr, 1, "RC should be 1 after creation");

        miri_rt_map_free(map);
    }
}

#[test]
fn test_map_null_safety() {
    unsafe {
        assert_eq!(miri_rt_map_len(std::ptr::null()), 0);
        assert_eq!(miri_rt_map_is_empty(std::ptr::null()), 1);
        miri_rt_map_set(std::ptr::null_mut(), 1, 2); // must not crash
        assert_eq!(miri_rt_map_get(std::ptr::null(), 1), 0);
        assert_eq!(miri_rt_map_contains_key(std::ptr::null(), 1), 0);
        assert_eq!(miri_rt_map_remove(std::ptr::null_mut(), 1), 0);
        miri_rt_map_clear(std::ptr::null_mut()); // must not crash
        assert_eq!(miri_rt_map_key_at(std::ptr::null(), 0), 0);
        assert_eq!(miri_rt_map_value_at(std::ptr::null(), 0), 0);
        miri_rt_map_free(std::ptr::null_mut()); // must not crash
    }
}

#[test]
fn test_map_empty_operations() {
    unsafe {
        let map = miri_rt_map_new(8, 8, 0);

        assert_eq!(miri_rt_map_is_empty(map), 1);
        assert_eq!(miri_rt_map_get(map, 42), 0);
        assert_eq!(miri_rt_map_contains_key(map, 42), 0);
        assert_eq!(miri_rt_map_remove(map, 42), 0);
        assert_eq!(miri_rt_map_key_at(map, 0), 0);
        assert_eq!(miri_rt_map_value_at(map, 0), 0);

        miri_rt_map_free(map);
    }
}

#[test]
fn test_map_heavy_remove_reinsert() {
    unsafe {
        let map = miri_rt_map_new(8, 8, 0);

        // Insert 50 entries
        for i in 0..50usize {
            miri_rt_map_set(map, i, i * 100);
        }
        assert_eq!(miri_rt_map_len(map), 50);

        // Remove even keys
        for i in (0..50usize).step_by(2) {
            assert_eq!(miri_rt_map_remove(map, i), 1);
        }
        assert_eq!(miri_rt_map_len(map), 25);

        // Verify odd keys still accessible with correct values
        for i in 0..50usize {
            if i % 2 == 0 {
                assert_eq!(miri_rt_map_get(map, i), 0);
                assert_eq!(miri_rt_map_contains_key(map, i), 0);
            } else {
                assert_eq!(miri_rt_map_get(map, i), i * 100);
                assert_eq!(miri_rt_map_contains_key(map, i), 1);
            }
        }

        // Re-insert even keys with new values
        for i in (0..50usize).step_by(2) {
            miri_rt_map_set(map, i, i * 200);
        }
        assert_eq!(miri_rt_map_len(map), 50);

        // Verify all entries
        for i in 0..50usize {
            if i % 2 == 0 {
                assert_eq!(miri_rt_map_get(map, i), i * 200);
            } else {
                assert_eq!(miri_rt_map_get(map, i), i * 100);
            }
        }

        miri_rt_map_free(map);
    }
}

#[test]
fn test_map_clear_then_reuse() {
    unsafe {
        let map = miri_rt_map_new(8, 8, 0);

        for i in 0..10usize {
            miri_rt_map_set(map, i, i);
        }
        miri_rt_map_clear(map);

        // Can insert again after clear
        for i in 100..110usize {
            miri_rt_map_set(map, i, i);
        }
        assert_eq!(miri_rt_map_len(map), 10);

        // Old keys gone, new keys present
        assert_eq!(miri_rt_map_contains_key(map, 0), 0);
        assert_eq!(miri_rt_map_contains_key(map, 100), 1);
        assert_eq!(miri_rt_map_get(map, 100), 100);

        miri_rt_map_free(map);
    }
}

#[test]
fn test_map_single_entry() {
    unsafe {
        let map = miri_rt_map_new(8, 8, 0);

        miri_rt_map_set(map, 42, 100);
        assert_eq!(miri_rt_map_len(map), 1);
        assert_eq!(miri_rt_map_is_empty(map), 0);
        assert_eq!(miri_rt_map_get(map, 42), 100);
        assert_eq!(miri_rt_map_contains_key(map, 42), 1);
        assert_eq!(miri_rt_map_key_at(map, 0), 42);
        assert_eq!(miri_rt_map_value_at(map, 0), 100);

        miri_rt_map_remove(map, 42);
        assert_eq!(miri_rt_map_len(map), 0);
        assert_eq!(miri_rt_map_is_empty(map), 1);

        miri_rt_map_free(map);
    }
}

#[test]
fn test_map_overwrite_multiple_times() {
    unsafe {
        let map = miri_rt_map_new(8, 8, 0);

        miri_rt_map_set(map, 1, 100);
        miri_rt_map_set(map, 1, 200);
        miri_rt_map_set(map, 1, 300);
        assert_eq!(miri_rt_map_len(map), 1);
        assert_eq!(miri_rt_map_get(map, 1), 300);

        miri_rt_map_free(map);
    }
}

#[test]
fn test_map_zero_value() {
    unsafe {
        let map = miri_rt_map_new(8, 8, 0);

        // Store zero as a value — should be distinguishable from "not found"
        // (both return 0 from miri_rt_map_get, but contains_key differentiates)
        miri_rt_map_set(map, 42, 0);
        assert_eq!(miri_rt_map_get(map, 42), 0);
        assert_eq!(miri_rt_map_contains_key(map, 42), 1);
        assert_eq!(miri_rt_map_contains_key(map, 99), 0);

        miri_rt_map_free(map);
    }
}

#[test]
fn test_map_iteration_after_removal() {
    unsafe {
        let map = miri_rt_map_new(8, 8, 0);

        miri_rt_map_set(map, 10, 100);
        miri_rt_map_set(map, 20, 200);
        miri_rt_map_set(map, 30, 300);

        miri_rt_map_remove(map, 20);

        // Iterate remaining entries
        let mut keys = Vec::new();
        let mut values = Vec::new();
        for i in 0..miri_rt_map_len(map) {
            keys.push(miri_rt_map_key_at(map, i));
            values.push(miri_rt_map_value_at(map, i));
        }
        keys.sort();
        values.sort();

        assert_eq!(keys, vec![10, 30]);
        assert_eq!(values, vec![100, 300]);

        miri_rt_map_free(map);
    }
}

#[test]
fn test_map_string_keys() {
    unsafe {
        let map = miri_rt_map_new(
            std::mem::size_of::<*const MiriString>(),
            std::mem::size_of::<usize>(),
            1, // string key kind
        );

        let key1 = Box::into_raw(Box::new(MiriString::from_str("hello")));
        let key2 = Box::into_raw(Box::new(MiriString::from_str("world")));
        let key1_dup = Box::into_raw(Box::new(MiriString::from_str("hello")));

        // Insert with string keys
        (*map).set(
            &key1 as *const *mut MiriString as *const u8,
            &100usize as *const usize as *const u8,
        );
        (*map).set(
            &key2 as *const *mut MiriString as *const u8,
            &200usize as *const usize as *const u8,
        );
        assert_eq!((*map).len, 2);

        // Look up with a duplicate key (same content, different pointer)
        let result = (*map).get(&key1_dup as *const *mut MiriString as *const u8);
        assert!(!result.is_null());
        assert_eq!(*(result as *const usize), 100);

        // Overwrite with duplicate key
        (*map).set(
            &key1_dup as *const *mut MiriString as *const u8,
            &999usize as *const usize as *const u8,
        );
        assert_eq!((*map).len, 2); // still 2 entries

        let result = (*map).get(&key1 as *const *mut MiriString as *const u8);
        assert_eq!(*(result as *const usize), 999);

        // Clean up
        let _ = Box::from_raw(key1);
        let _ = Box::from_raw(key2);
        let _ = Box::from_raw(key1_dup);
        miri_rt_map_free(map);
    }
}

#[test]
fn test_map_growth_stress() {
    unsafe {
        let map = miri_rt_map_new(8, 8, 0);

        for i in 0..200usize {
            miri_rt_map_set(map, i, i * 10);
        }
        assert_eq!(miri_rt_map_len(map), 200);

        for i in 0..200usize {
            assert_eq!(miri_rt_map_get(map, i), i * 10);
        }

        miri_rt_map_free(map);
    }
}

#[test]
fn test_map_val_drop_fn_called_on_decref_element() {
    // miri_rt_map_decref_element is the runtime callback used as elem_drop_fn
    // or val_drop_fn by outer collections.  When RC → 0 it must call val_drop_fn
    // on every occupied slot before freeing, mirroring what the RC insertion inline
    // codegen loop does during scope-exit drops.
    use std::sync::atomic::{AtomicUsize, Ordering};
    static DROP_CALLS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn counting_drop(_p: *mut u8) {
        DROP_CALLS.fetch_add(1, Ordering::SeqCst);
    }

    unsafe {
        DROP_CALLS.store(0, Ordering::SeqCst);

        let map = miri_rt_map_new(8, 8, 0);
        miri_rt_map_set_val_drop_fn(map, counting_drop as *const () as usize);

        miri_rt_map_set(map, 1, 0xAAAA_0000);
        miri_rt_map_set(map, 2, 0xBBBB_0000);

        // miri_rt_map_decref_element decrements RC (1 → 0) and must call
        // val_drop_fn once per occupied slot.
        miri_rt_map_decref_element(map as *mut u8);
        assert_eq!(DROP_CALLS.load(Ordering::SeqCst), 2);
    }
}

#[test]
fn test_map_val_drop_fn_called_on_clear() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static DROP_CALLS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn counting_drop(_p: *mut u8) {
        DROP_CALLS.fetch_add(1, Ordering::SeqCst);
    }

    unsafe {
        DROP_CALLS.store(0, Ordering::SeqCst);

        let map = miri_rt_map_new(8, 8, 0);
        miri_rt_map_set_val_drop_fn(map, counting_drop as *const () as usize);

        miri_rt_map_set(map, 1, 0xAAAA_0000);
        miri_rt_map_set(map, 2, 0xBBBB_0000);
        miri_rt_map_set(map, 3, 0xCCCC_0000);

        miri_rt_map_clear(map);
        assert_eq!(DROP_CALLS.load(Ordering::SeqCst), 3);
        assert_eq!(miri_rt_map_len(map), 0);

        // Free the now-empty map: no extra drops.
        miri_rt_map_free(map);
        assert_eq!(DROP_CALLS.load(Ordering::SeqCst), 3);
    }
}

#[test]
fn test_map_val_drop_fn_called_on_overwrite() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static DROP_CALLS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn counting_drop(_p: *mut u8) {
        DROP_CALLS.fetch_add(1, Ordering::SeqCst);
    }

    unsafe {
        DROP_CALLS.store(0, Ordering::SeqCst);

        let map = miri_rt_map_new(8, 8, 0);
        miri_rt_map_set_val_drop_fn(map, counting_drop as *const () as usize);

        // First insert: no old value → no drop.
        miri_rt_map_set(map, 1, 0xAAAA_0000);
        assert_eq!(DROP_CALLS.load(Ordering::SeqCst), 0);

        // Overwrite same key: old value must be dropped once.
        miri_rt_map_set(map, 1, 0xBBBB_0000);
        assert_eq!(DROP_CALLS.load(Ordering::SeqCst), 1);

        // miri_rt_map_free does NOT call val_drop_fn — the RC insertion inline
        // codegen loop handles values at scope exit.  Only the mutation
        // operations (set overwrite, remove, clear, decref_element) call it.
        miri_rt_map_free(map);
        assert_eq!(DROP_CALLS.load(Ordering::SeqCst), 1);
    }
}

#[test]
fn test_map_val_drop_fn_not_called_on_shared_decref() {
    // When RC > 1, miri_rt_map_decref_element should decrement RC but NOT
    // call val_drop_fn — the map is still alive.
    use std::sync::atomic::{AtomicUsize, Ordering};
    static DROP_CALLS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn counting_drop(_p: *mut u8) {
        DROP_CALLS.fetch_add(1, Ordering::SeqCst);
    }

    unsafe {
        DROP_CALLS.store(0, Ordering::SeqCst);

        let map = miri_rt_map_new(8, 8, 0);
        miri_rt_map_set_val_drop_fn(map, counting_drop as *const () as usize);

        miri_rt_map_set(map, 1, 0xAAAA_0000);
        miri_rt_map_set(map, 2, 0xBBBB_0000);

        // Bump RC to 2 manually.
        let rc_ptr = (map as *mut u8).sub(miri_runtime_core::rc::RC_HEADER_SIZE) as *mut usize;
        *rc_ptr = 2;

        // First decref: RC 2 → 1. Must NOT call val_drop_fn.
        miri_rt_map_decref_element(map as *mut u8);
        assert_eq!(DROP_CALLS.load(Ordering::SeqCst), 0);
        assert_eq!(*rc_ptr, 1);

        // Second decref: RC 1 → 0. Must call val_drop_fn for each occupied slot.
        miri_rt_map_decref_element(map as *mut u8);
        assert_eq!(DROP_CALLS.load(Ordering::SeqCst), 2);
    }
}

#[test]
fn test_map_val_drop_fn_not_called_without_setting() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static DROP_CALLS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn counting_drop(_p: *mut u8) {
        DROP_CALLS.fetch_add(1, Ordering::SeqCst);
    }

    unsafe {
        DROP_CALLS.store(0, Ordering::SeqCst);

        let map = miri_rt_map_new(8, 8, 0);
        // Intentionally do NOT set val_drop_fn.
        miri_rt_map_set(map, 1, 0xAAAA_0000);
        miri_rt_map_set(map, 2, 0xBBBB_0000);

        miri_rt_map_remove(map, 1);
        miri_rt_map_clear(map);
        // Re-populate and use decref_element path too.
        miri_rt_map_set(map, 3, 0xCCCC_0000);
        miri_rt_map_decref_element(map as *mut u8); // RC 1 → 0, frees map

        assert_eq!(DROP_CALLS.load(Ordering::SeqCst), 0);
        let _ = counting_drop as unsafe extern "C" fn(*mut u8);
    }
}

#[test]
fn test_map_key_drop_fn_called_on_remove() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static DROP_CALLS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn counting_drop(_p: *mut u8) {
        DROP_CALLS.fetch_add(1, Ordering::SeqCst);
    }

    unsafe {
        DROP_CALLS.store(0, Ordering::SeqCst);

        let map = miri_rt_map_new(8, 8, 0);
        miri_rt_map_set_key_drop_fn(map, counting_drop as *const () as usize);

        miri_rt_map_set(map, 0xAAAA_0000, 1);
        miri_rt_map_set(map, 0xBBBB_0000, 2);

        // Remove one key: drop fn fires once.
        assert_eq!(miri_rt_map_remove(map, 0xAAAA_0000), 1);
        assert_eq!(DROP_CALLS.load(Ordering::SeqCst), 1);

        // Remove non-existent key: no extra drop.
        assert_eq!(miri_rt_map_remove(map, 0xCCCC_0000), 0);
        assert_eq!(DROP_CALLS.load(Ordering::SeqCst), 1);

        // Free remaining map — one more drop for the remaining key.
        miri_rt_map_free(map);
        assert_eq!(DROP_CALLS.load(Ordering::SeqCst), 2);
    }
}

#[test]
fn test_map_key_drop_fn_called_on_clear() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static DROP_CALLS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn counting_drop(_p: *mut u8) {
        DROP_CALLS.fetch_add(1, Ordering::SeqCst);
    }

    unsafe {
        DROP_CALLS.store(0, Ordering::SeqCst);

        let map = miri_rt_map_new(8, 8, 0);
        miri_rt_map_set_key_drop_fn(map, counting_drop as *const () as usize);

        miri_rt_map_set(map, 0xAAAA_0000, 1);
        miri_rt_map_set(map, 0xBBBB_0000, 2);
        miri_rt_map_set(map, 0xCCCC_0000, 3);

        miri_rt_map_clear(map);
        assert_eq!(DROP_CALLS.load(Ordering::SeqCst), 3);
        assert_eq!(miri_rt_map_len(map), 0);

        // Free empty map: no extra drops.
        miri_rt_map_free(map);
        assert_eq!(DROP_CALLS.load(Ordering::SeqCst), 3);
    }
}

#[test]
fn test_map_key_drop_fn_called_on_free() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static DROP_CALLS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn counting_drop(_p: *mut u8) {
        DROP_CALLS.fetch_add(1, Ordering::SeqCst);
    }

    unsafe {
        DROP_CALLS.store(0, Ordering::SeqCst);

        let map = miri_rt_map_new(8, 8, 0);
        miri_rt_map_set_key_drop_fn(map, counting_drop as *const () as usize);

        miri_rt_map_set(map, 0xAAAA_0000, 1);
        miri_rt_map_set(map, 0xBBBB_0000, 2);

        miri_rt_map_free(map);
        assert_eq!(DROP_CALLS.load(Ordering::SeqCst), 2);
    }
}

#[test]
fn test_map_key_drop_fn_not_called_without_setting() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static DROP_CALLS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn counting_drop(_p: *mut u8) {
        DROP_CALLS.fetch_add(1, Ordering::SeqCst);
    }

    unsafe {
        DROP_CALLS.store(0, Ordering::SeqCst);

        let map = miri_rt_map_new(8, 8, 0);
        // Intentionally do NOT set key_drop_fn.
        miri_rt_map_set(map, 0xAAAA_0000, 1);
        miri_rt_map_set(map, 0xBBBB_0000, 2);

        miri_rt_map_remove(map, 0xAAAA_0000);
        miri_rt_map_clear(map);
        miri_rt_map_free(map);

        assert_eq!(DROP_CALLS.load(Ordering::SeqCst), 0);
        let _ = counting_drop as unsafe extern "C" fn(*mut u8);
    }
}

#[test]
fn test_map_key_drop_fn_called_on_overwrite() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static DROP_CALLS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn counting_drop(_p: *mut u8) {
        DROP_CALLS.fetch_add(1, Ordering::SeqCst);
    }

    unsafe {
        DROP_CALLS.store(0, Ordering::SeqCst);

        let map = miri_rt_map_new(8, 8, 0);
        miri_rt_map_set_key_drop_fn(map, counting_drop as *const () as usize);

        // First insert: no old key → no drop.
        miri_rt_map_set(map, 0xAAAA_0000, 1);
        assert_eq!(DROP_CALLS.load(Ordering::SeqCst), 0);

        // Overwrite same key: old key must be dropped once.
        miri_rt_map_set(map, 0xAAAA_0000, 2);
        assert_eq!(DROP_CALLS.load(Ordering::SeqCst), 1);

        // Free the map: one remaining key drop.
        miri_rt_map_free(map);
        assert_eq!(DROP_CALLS.load(Ordering::SeqCst), 2);
    }
}

#[test]
fn test_map_clear_calls_both_drop_fns() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static VAL_DROPS: AtomicUsize = AtomicUsize::new(0);
    static KEY_DROPS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn val_drop(_p: *mut u8) {
        VAL_DROPS.fetch_add(1, Ordering::SeqCst);
    }
    unsafe extern "C" fn key_drop(_p: *mut u8) {
        KEY_DROPS.fetch_add(1, Ordering::SeqCst);
    }

    unsafe {
        VAL_DROPS.store(0, Ordering::SeqCst);
        KEY_DROPS.store(0, Ordering::SeqCst);

        let map = miri_rt_map_new(8, 8, 0);
        miri_rt_map_set_val_drop_fn(map, val_drop as *const () as usize);
        miri_rt_map_set_key_drop_fn(map, key_drop as *const () as usize);

        miri_rt_map_set(map, 0xAAAA_0000, 0x1111_0000);
        miri_rt_map_set(map, 0xBBBB_0000, 0x2222_0000);
        miri_rt_map_set(map, 0xCCCC_0000, 0x3333_0000);

        miri_rt_map_clear(map);
        assert_eq!(
            VAL_DROPS.load(Ordering::SeqCst),
            3,
            "val_drop_fn must fire once per slot"
        );
        assert_eq!(
            KEY_DROPS.load(Ordering::SeqCst),
            3,
            "key_drop_fn must fire once per slot"
        );
        assert_eq!(miri_rt_map_len(map), 0);

        miri_rt_map_free(map);
        assert_eq!(VAL_DROPS.load(Ordering::SeqCst), 3);
        assert_eq!(KEY_DROPS.load(Ordering::SeqCst), 3);
    }
}

#[test]
fn test_map_cow_null_returns_null() {
    unsafe {
        let result = miri_rt_map_cow(std::ptr::null_mut());
        assert!(result.is_null());
    }
}

#[test]
fn test_map_cow_unique_returns_same_pointer() {
    unsafe {
        let map = miri_rt_map_new(8, 8, 0);
        miri_rt_map_set(map, 1, 100);
        let rc_ptr = (map as *mut u8).sub(miri_runtime_core::rc::RC_HEADER_SIZE) as *const usize;
        assert_eq!(*rc_ptr, 1);

        let cowed = miri_rt_map_cow(map);
        assert_eq!(cowed, map, "RC=1 → no copy");
        assert_eq!(*rc_ptr, 1);

        miri_rt_map_free(map);
    }
}

#[test]
fn test_map_cow_shared_copies_and_decrefs() {
    unsafe {
        let map = miri_rt_map_new(8, 8, 0);
        miri_rt_map_set(map, 1, 100);
        miri_rt_map_set(map, 2, 200);
        let rc_ptr = (map as *mut u8).sub(miri_runtime_core::rc::RC_HEADER_SIZE) as *mut usize;
        *rc_ptr = 2;

        let cowed = miri_rt_map_cow(map);
        assert_ne!(cowed, map, "RC>1 → fresh pointer");
        assert_eq!(*rc_ptr, 1, "old RC decremented");

        let new_rc_ptr =
            (cowed as *mut u8).sub(miri_runtime_core::rc::RC_HEADER_SIZE) as *const usize;
        assert_eq!(*new_rc_ptr, 1);
        assert_eq!(miri_rt_map_len(cowed), 2);
        assert_eq!(miri_rt_map_get(cowed, 1), 100);
        assert_eq!(miri_rt_map_get(cowed, 2), 200);

        miri_rt_map_free(map);
        miri_rt_map_free(cowed);
    }
}

/// An immortal map is never handed out for writing: a copy is, and the
/// original is left alone.
#[test]
fn test_map_cow_immortal_copies_and_leaves_the_original() {
    unsafe {
        let map = miri_rt_map_new(8, 8, 0);
        miri_rt_map_set(map, 1, 100);
        let rc_ptr = (map as *mut u8).sub(miri_runtime_core::rc::RC_HEADER_SIZE) as *mut usize;
        let immortal = (-1isize) as usize;
        *rc_ptr = immortal;

        let cowed = miri_rt_map_cow(map);
        assert_ne!(cowed, map, "immortal RC → fresh pointer");
        assert_eq!(*rc_ptr, immortal, "immortal RC unchanged");
        assert_eq!(miri_rt_map_len(cowed), 1);

        *rc_ptr = 1;
        miri_rt_map_free(map);
        miri_rt_map_free(cowed);
    }
}

/// A key equality that treats two boxed integers as equal when they hold the
/// same number, standing in for a compiled `equals` thunk.
unsafe extern "C" fn boxed_ints_equal(a: *const u8, b: *const u8) -> u8 {
    u8::from(*(a as *const i64) == *(b as *const i64))
}

#[test]
fn test_map_with_a_key_equals_callback_matches_keys_through_it() {
    unsafe {
        let map = miri_rt_map_new(8, 8, 0);
        miri_rt_map_set_key_equals_fn(map, boxed_ints_equal as usize);
        let keys: Vec<Box<i64>> = (0..40).map(|i| Box::new(i % 10)).collect();
        for (i, key) in keys.iter().enumerate() {
            miri_rt_map_set(map, &**key as *const i64 as usize, i);
        }
        assert_eq!(miri_rt_map_len(map), 10);

        let probe = Box::new(3i64);
        assert_eq!(miri_rt_map_get(map, &*probe as *const i64 as usize), 33);
        let copy = miri_rt_map_clone(map);
        assert_eq!(
            miri_rt_map_contains_key(copy, &*probe as *const i64 as usize),
            1
        );

        miri_rt_map_free(map);
        miri_rt_map_free(copy);
    }
}

/// The key entry points called with a sixteen-byte key: twice the width of a
/// value word, which is the width the by-address ABI exists for.
mod wide {
    use miri_runtime_core::map::{ffi, MiriMap};

    /// # Safety
    /// `map` is a live map whose key size is sixteen bytes.
    pub unsafe fn set(map: *mut MiriMap, key: i128, value: usize) {
        ffi::miri_rt_map_set(
            map,
            (&key as *const i128).cast(),
            16,
            (&value as *const usize).cast(),
            std::mem::size_of::<usize>(),
        )
    }

    /// # Safety
    /// `map` is a live map whose key size is sixteen bytes.
    pub unsafe fn get(map: *const MiriMap, key: i128) -> usize {
        let mut value = 0usize;
        ffi::miri_rt_map_get(
            map,
            (&key as *const i128).cast(),
            16,
            (&mut value as *mut usize).cast(),
            std::mem::size_of::<usize>(),
        );
        value
    }

    /// # Safety
    /// `map` is a live map whose key size is sixteen bytes.
    pub unsafe fn contains_key(map: *const MiriMap, key: i128) -> u8 {
        ffi::miri_rt_map_contains_key(map, (&key as *const i128).cast(), 16)
    }

    /// # Safety
    /// `map` is a live map whose key size is sixteen bytes.
    pub unsafe fn remove(map: *mut MiriMap, key: i128) -> u8 {
        ffi::miri_rt_map_remove(map, (&key as *const i128).cast(), 16)
    }
}

/// A sixteen-byte key reaches the map whole. `i128::MAX` and `-1` fill their low
/// eight bytes with the same ones and differ only above bit 63, so a map handed
/// a value word alone would fold them into one entry and answer a lookup for
/// either with the other's value.
#[test]
fn test_map_distinguishes_sixteen_byte_keys_sharing_a_low_word() {
    unsafe {
        let map = miri_rt_map_new(16, 8, 0);

        wide::set(map, i128::MAX, 7);
        wide::set(map, -1, 9);
        assert_eq!(miri_rt_map_len(map), 2);

        assert_eq!(wide::get(map, i128::MAX), 7);
        assert_eq!(wide::get(map, -1), 9);
        assert_eq!(wide::contains_key(map, i128::MIN), 0);

        wide::set(map, i128::MAX, 8);
        assert_eq!(miri_rt_map_len(map), 2, "an overwrite adds no entry");
        assert_eq!(wide::get(map, i128::MAX), 8);
        assert_eq!(wide::get(map, -1), 9);

        assert_eq!(wide::remove(map, i128::MAX), 1);
        assert_eq!(miri_rt_map_len(map), 1);
        assert_eq!(wide::contains_key(map, i128::MAX), 0);
        assert_eq!(
            wide::contains_key(map, -1),
            1,
            "removing one key must leave its low-word twin"
        );

        miri_rt_map_free(map);
    }
}

/// A null key or value address is refused rather than read: the entry points
/// take an address from compiled code, and reading one that is not there would
/// fault before anything could report it.
#[test]
fn test_map_entry_points_refuse_a_null_key_or_value_address() {
    unsafe {
        let map = miri_rt_map_new(8, 8, 0);
        miri_rt_map_set(map, 1, 100);
        let word = |v: &usize| v as *const usize as *const u8;

        miri_runtime_core::map::ffi::miri_rt_map_set(map, std::ptr::null(), 8, word(&5), 8);
        miri_runtime_core::map::ffi::miri_rt_map_set(map, word(&2), 8, std::ptr::null(), 8);
        assert_eq!(miri_rt_map_len(map), 1);

        let mut value = usize::MAX;
        miri_runtime_core::map::ffi::miri_rt_map_get(
            map,
            std::ptr::null(),
            8,
            (&mut value as *mut usize).cast(),
            8,
        );
        assert_eq!(value, 0);
        assert_eq!(
            miri_runtime_core::map::ffi::miri_rt_map_contains_key(map, std::ptr::null(), 8),
            0
        );
        assert_eq!(
            miri_runtime_core::map::ffi::miri_rt_map_remove(map, std::ptr::null(), 8),
            0
        );
        assert_eq!(miri_rt_map_len(map), 1);

        miri_rt_map_free(map);
    }
}

/// Every entry of `map` as a key-value pair, in slot order, walked with
/// `next_slot` and read with `key_in_slot` and `value_in_slot`.
unsafe fn walk_entries_by_slot(map: *const MiriMap) -> Vec<(usize, usize)> {
    let mut entries = Vec::new();
    let mut slot = miri_rt_map_next_slot(map, 0);
    while slot >= 0 {
        entries.push((
            miri_rt_map_key_in_slot(map, slot),
            miri_rt_map_value_in_slot(map, slot),
        ));
        slot = miri_rt_map_next_slot(map, slot + 1);
    }
    entries
}

#[test]
fn test_map_slot_walk_visits_every_entry_once() {
    unsafe {
        let map = miri_rt_map_new(8, 8, 0);
        for key in 0..40usize {
            miri_rt_map_set(map, key, key * 10);
        }
        miri_rt_map_remove(map, 7);

        let mut walked = walk_entries_by_slot(map);
        walked.sort_unstable();
        let expected: Vec<(usize, usize)> = (0..40)
            .filter(|&key| key != 7)
            .map(|key| (key, key * 10))
            .collect();
        assert_eq!(walked, expected);

        miri_rt_map_free(map);
    }
}

#[test]
fn test_map_next_slot_answers_minus_one_past_the_last_entry() {
    unsafe {
        let empty = miri_rt_map_new(8, 8, 0);
        assert_eq!(miri_rt_map_next_slot(empty, 0), -1, "an empty map");
        miri_rt_map_free(empty);

        let map = miri_rt_map_new(8, 8, 0);
        miri_rt_map_set(map, 5, 50);
        let slot = miri_rt_map_next_slot(map, 0);
        assert_eq!(slot, miri_rt_map_slot_of(map, 5));
        assert_eq!(
            miri_rt_map_next_slot(map, slot),
            slot,
            "`from` is inclusive"
        );
        assert_eq!(miri_rt_map_next_slot(map, slot + 1), -1);
        assert_eq!(miri_rt_map_next_slot(map, i64::MAX), -1, "past the table");
        assert_eq!(
            miri_rt_map_next_slot(map, -3),
            slot,
            "a negative `from` starts at the first slot"
        );
        assert_eq!(miri_rt_map_next_slot(std::ptr::null(), 0), -1);
        miri_rt_map_free(map);
    }
}

#[test]
fn test_map_key_in_a_slot_with_no_entry_reads_zero() {
    unsafe {
        let map = miri_rt_map_new(8, 8, 0);
        miri_rt_map_set(map, 9, 90);
        let slot = miri_rt_map_next_slot(map, 0);
        assert_eq!(miri_rt_map_key_in_slot(map, slot), 9);
        miri_rt_map_remove(map, 9);

        assert_eq!(miri_rt_map_key_in_slot(map, slot), 0, "a removed entry");
        assert_eq!(miri_rt_map_key_in_slot(map, -1), 0);
        assert_eq!(miri_rt_map_key_in_slot(map, i64::MAX), 0);
        assert_eq!(miri_rt_map_key_in_slot(std::ptr::null(), 0), 0);
        miri_rt_map_free(map);
    }
}

unsafe extern "C" fn keep_key(_key: *mut u8) {}

#[test]
fn test_map_key_in_slot_hands_a_managed_key_out_owned() {
    unsafe {
        let map = miri_rt_map_new(8, 8, 0);
        miri_rt_map_set_key_drop_fn(map, keep_key as usize);
        let text = "pear";
        let key = miri_runtime_core::miri_rt_string_from_raw(text.as_ptr(), text.len()) as usize;
        miri_rt_map_set(map, key, 1);
        let count = (key as *mut u8).sub(miri_runtime_core::rc::RC_HEADER_SIZE) as *mut usize;
        assert_eq!(*count, 1);

        let slot = miri_rt_map_next_slot(map, 0);
        assert_eq!(miri_rt_map_key_in_slot(map, slot), key);
        assert_eq!(*count, 2, "the caller owns the key it receives");

        *count = 1;
        miri_rt_map_free(map);
        miri_runtime_core::miri_rt_string_free(key as *mut MiriString);
    }
}

/// How many times [`counted_key_clone`] has run.
static KEY_CLONES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// A key clone that counts its calls and copies the key word as it is, so
/// the copy matches the original by bytes.
extern "C" fn counted_key_clone(key: *mut u8) -> *mut u8 {
    KEY_CLONES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    key
}

/// A key drop that releases nothing: the stand-in keys are plain words, and a
/// clone is registered only after a drop.
extern "C" fn ignored_key_drop(_key: *mut u8) {}

/// A copy of a map with a registered key clone clones each key exactly once,
/// whatever order the map holds its keys in.
#[test]
fn test_map_clone_clones_each_key_once() {
    unsafe {
        let map = miri_rt_map_new(8, 8, 0);
        miri_rt_map_set_key_drop_fn(map, ignored_key_drop as usize);
        miri_rt_map_set_key_clone_fn(map, counted_key_clone as usize);
        for key in [11usize, 22, 33] {
            miri_rt_map_set(map, key, key + 1);
        }
        let before = KEY_CLONES.load(std::sync::atomic::Ordering::SeqCst);
        let copy = miri_rt_map_clone(map);
        let cloned = KEY_CLONES.load(std::sync::atomic::Ordering::SeqCst) - before;
        assert_eq!(cloned, 3, "one clone per key");
        assert_eq!(miri_rt_map_len(copy), 3);
        assert_eq!(miri_rt_map_get(copy, 22), 23);
        miri_rt_map_free(map);
        miri_rt_map_free(copy);
    }
}

/// A key whose `equals` answers "the same key" the first time the map asks it
/// about another and "a different one" after, as program code may, and which
/// counts the references the map releases to it.
#[derive(Default)]
struct EqualOnce {
    asked: std::cell::Cell<u32>,
    released: std::cell::Cell<u32>,
}

/// An `equals` true the first time the stored key is asked, false after.
unsafe extern "C" fn equal_once(stored: *const u8, _other: *const u8) -> u8 {
    let stored = &*(stored as *const EqualOnce);
    stored.asked.set(stored.asked.get() + 1);
    u8::from(stored.asked.get() == 1)
}

unsafe extern "C" fn release_equal_once(key: *mut u8) {
    let key = &*(key as *const EqualOnce);
    key.released.set(key.released.get() + 1);
}

/// An insert acts on the one answer it reads about whether the key is held,
/// for growth and for placement alike, so an `equals` that answers "held"
/// and then "not held" neither overfills the table nor writes over a live
/// entry: every key is released once and the length counts the entries the
/// map holds. Every key hashes alike, so they share one probe chain.
#[test]
fn test_map_insert_acts_on_one_answer_from_a_lying_equals() {
    unsafe {
        let map = miri_rt_map_new(8, 8, 0);
        miri_rt_map_set_key_drop_fn(map, release_equal_once as *const () as usize);
        miri_rt_map_set_key_equals_fn(map, equal_once as *const () as usize);
        let keys: Vec<EqualOnce> = (0..40).map(|_| EqualOnce::default()).collect();
        for (i, key) in keys.iter().enumerate() {
            miri_rt_map_set(map, key as *const EqualOnce as usize, i);
        }
        assert_eq!(
            miri_rt_map_len(map),
            walk_entries_by_slot(map).len(),
            "the length counts the entries the map holds"
        );
        miri_rt_map_free(map);
        for (i, key) in keys.iter().enumerate() {
            assert_eq!(key.released.get(), 1, "key {i} released once");
        }
    }
}
