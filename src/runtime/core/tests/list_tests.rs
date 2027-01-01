// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

mod element_slot;

use by_address::{miri_rt_list_insert, miri_rt_list_push, miri_rt_list_set};
use element_slot::run_on_slot;
use miri_runtime_core::list::ffi::*;
use miri_runtime_core::list::*;

/// The three list entry points that take an element, called the way compiled
/// code calls them: by the address of the element's bytes and their count.
///
/// A test spells an element as a value word, so each wrapper lends out that
/// word's address. The wrappers shadow the glob-imported entry points of the
/// same name, which the element-width tests below call directly.
mod by_address {
    use miri_runtime_core::list::{ffi, MiriList};

    const WORD: usize = std::mem::size_of::<usize>();

    /// # Safety
    /// `list` is a live list or null.
    pub unsafe fn miri_rt_list_push(list: *mut MiriList, elem: usize) {
        ffi::miri_rt_list_push(list, &elem as *const usize as *const u8, WORD)
    }

    /// # Safety
    /// `list` is a live list or null.
    pub unsafe fn miri_rt_list_set(list: *mut MiriList, index: usize, elem: usize) -> u8 {
        ffi::miri_rt_list_set(list, index, &elem as *const usize as *const u8, WORD)
    }

    /// # Safety
    /// `list` is a live list or null.
    pub unsafe fn miri_rt_list_insert(list: *mut MiriList, index: usize, elem: usize) -> u8 {
        ffi::miri_rt_list_insert(list, index, &elem as *const usize as *const u8, WORD)
    }
}

/// Helper: create a list and push i32 values via the internal API.
unsafe fn make_i32_list(values: &[i32]) -> *mut MiriList {
    let list = miri_rt_list_new(std::mem::size_of::<i32>());
    for val in values {
        (*list).push(val as *const i32 as *const u8);
    }
    list
}

#[test]
fn test_list_push_pop() {
    unsafe {
        let list = make_i32_list(&[10, 20, 30]);
        assert_eq!(miri_rt_list_len(list), 3);

        let mut out: i32 = 0;
        assert!((*list).pop(&mut out as *mut i32 as *mut u8));
        assert_eq!(out, 30);
        assert_eq!(miri_rt_list_len(list), 2);

        miri_rt_list_free(list);
    }
}

#[test]
fn test_list_get_set() {
    unsafe {
        let list = make_i32_list(&[100, 200, 300]);

        let ptr = miri_rt_list_get(list, 1);
        assert!(!ptr.is_null());
        assert_eq!(*(ptr as *const i32), 200);

        let new_val = 999i32;
        assert!((*list).set(1, &new_val as *const i32 as *const u8));

        let ptr = miri_rt_list_get(list, 1);
        assert_eq!(*(ptr as *const i32), 999);

        miri_rt_list_free(list);
    }
}

#[test]
fn test_list_insert_remove() {
    unsafe {
        let list = make_i32_list(&[1, 2, 3]);

        let insert_val = 99i32;
        assert!((*list).insert(1, &insert_val as *const i32 as *const u8));
        assert_eq!(miri_rt_list_len(list), 4);

        // Verify order: [1, 99, 2, 3]
        assert_eq!(*(miri_rt_list_get(list, 0) as *const i32), 1);
        assert_eq!(*(miri_rt_list_get(list, 1) as *const i32), 99);
        assert_eq!(*(miri_rt_list_get(list, 2) as *const i32), 2);
        assert_eq!(*(miri_rt_list_get(list, 3) as *const i32), 3);

        // Remove at index 1
        let mut removed: i32 = 0;
        assert!((*list).remove(1, &mut removed as *mut i32 as *mut u8));
        assert_eq!(removed, 99);
        assert_eq!(miri_rt_list_len(list), 3);

        miri_rt_list_free(list);
    }
}

#[test]
fn test_list_clone() {
    unsafe {
        let list = make_i32_list(&[5, 10, 15]);
        let cloned = miri_rt_list_clone(list);

        assert_eq!(miri_rt_list_len(cloned), 3);
        assert_eq!(*(miri_rt_list_get(cloned, 0) as *const i32), 5);
        assert_eq!(*(miri_rt_list_get(cloned, 1) as *const i32), 10);
        assert_eq!(*(miri_rt_list_get(cloned, 2) as *const i32), 15);

        miri_rt_list_free(list);
        miri_rt_list_free(cloned);
    }
}

#[test]
fn test_list_reverse() {
    unsafe {
        let list = make_i32_list(&[1, 2, 3, 4, 5]);
        miri_rt_list_reverse(list);

        assert_eq!(*(miri_rt_list_get(list, 0) as *const i32), 5);
        assert_eq!(*(miri_rt_list_get(list, 1) as *const i32), 4);
        assert_eq!(*(miri_rt_list_get(list, 2) as *const i32), 3);
        assert_eq!(*(miri_rt_list_get(list, 3) as *const i32), 2);
        assert_eq!(*(miri_rt_list_get(list, 4) as *const i32), 1);

        miri_rt_list_free(list);
    }
}

#[test]
fn test_list_sort() {
    unsafe {
        let list = miri_rt_list_new(std::mem::size_of::<usize>());
        miri_rt_list_push(list, 30usize);
        miri_rt_list_push(list, 10usize);
        miri_rt_list_push(list, 20usize);
        miri_rt_list_push(list, 5usize);
        miri_rt_list_sort(list);

        assert_eq!(*(miri_rt_list_get(list, 0) as *const usize), 5);
        assert_eq!(*(miri_rt_list_get(list, 1) as *const usize), 10);
        assert_eq!(*(miri_rt_list_get(list, 2) as *const usize), 20);
        assert_eq!(*(miri_rt_list_get(list, 3) as *const usize), 30);

        miri_rt_list_free(list);
    }
}

#[test]
fn test_list_sort_already_sorted() {
    unsafe {
        let list = miri_rt_list_new(std::mem::size_of::<usize>());
        miri_rt_list_push(list, 1usize);
        miri_rt_list_push(list, 2usize);
        miri_rt_list_push(list, 3usize);
        miri_rt_list_sort(list);

        assert_eq!(*(miri_rt_list_get(list, 0) as *const usize), 1);
        assert_eq!(*(miri_rt_list_get(list, 1) as *const usize), 2);
        assert_eq!(*(miri_rt_list_get(list, 2) as *const usize), 3);

        miri_rt_list_free(list);
    }
}

/// A closure trampoline over `(key, id)` pairs: orders by key, and records in
/// the closure's word how many times it was called.
unsafe extern "C" fn by_key_counting(
    closure: *mut u8,
    left: *const u8,
    right: *const u8,
    result: *mut u8,
) {
    *(closure as *mut usize) += 1;
    let left = (left as *const (i64, i64)).read();
    let right = (right as *const (i64, i64)).read();
    assert_eq!(*(result as *const isize), 0, "the result slot is zeroed");
    *(result as *mut isize) = (left.0 - right.0) as isize;
}

#[test]
fn test_list_sort_by_orders_through_the_closure_and_keeps_ties_in_order() {
    unsafe {
        let pair = std::mem::size_of::<(i64, i64)>();
        let list = miri_rt_list_new(pair);
        // Past one insertion run, so the sort merges at least once.
        let n = 70usize;
        let elements: Vec<(i64, i64)> = (0..n as i64).map(|i| ((i * 7) % 5, i)).collect();
        for element in &elements {
            ffi::miri_rt_list_push(list, element as *const (i64, i64) as *const u8, pair);
        }
        let mut calls = 0usize;
        let closure = &mut calls as *mut usize as *mut u8;
        miri_rt_list_sort_by(list, closure, Some(by_key_counting));
        let sorted: Vec<(i64, i64)> = (0..n)
            .map(|i| (miri_rt_list_get(list, i) as *const (i64, i64)).read())
            .collect();
        let mut expected = elements.clone();
        expected.sort_by_key(|element| element.0);
        assert_eq!(sorted, expected, "ordered by key, ties in their order");
        assert_eq!(miri_rt_list_len(list), n, "the storage is given back");
        assert!(calls > 0);
        miri_rt_list_sort_by(std::ptr::null_mut(), closure, Some(by_key_counting));
        miri_rt_list_sort_by(list, closure, None);
        miri_rt_list_free(list);
    }
}

#[test]
fn test_list_sort_single_element() {
    unsafe {
        let list = miri_rt_list_new(std::mem::size_of::<usize>());
        miri_rt_list_push(list, 42usize);
        miri_rt_list_sort(list);

        assert_eq!(*(miri_rt_list_get(list, 0) as *const usize), 42);

        miri_rt_list_free(list);
    }
}

#[test]
fn test_ffi_list_push() {
    unsafe {
        let list = miri_rt_list_new(std::mem::size_of::<usize>());
        miri_rt_list_push(list, 42);
        miri_rt_list_push(list, 100);

        assert_eq!(miri_rt_list_len(list), 2);
        assert_eq!(*(miri_rt_list_get(list, 0) as *const usize), 42);
        assert_eq!(*(miri_rt_list_get(list, 1) as *const usize), 100);

        miri_rt_list_free(list);
    }
}

#[test]
fn test_list_null_safety() {
    unsafe {
        assert_eq!(miri_rt_list_len(std::ptr::null()), 0);
        assert_eq!(miri_rt_list_capacity(std::ptr::null()), 0);
        assert_eq!(miri_rt_list_is_empty(std::ptr::null()), 1);
        miri_rt_list_push(std::ptr::null_mut(), 42); // must not crash
        assert_eq!(miri_rt_list_pop(std::ptr::null_mut()), 0);
        assert!(miri_rt_list_get(std::ptr::null(), 0).is_null());
        assert!(miri_rt_list_get_mut(std::ptr::null_mut(), 0).is_null());
        assert_eq!(miri_rt_list_set(std::ptr::null_mut(), 0, 42), 0);
        assert_eq!(miri_rt_list_insert(std::ptr::null_mut(), 0, 42), 0);
        assert_eq!(miri_rt_list_remove(std::ptr::null_mut(), 0), 0);
        miri_rt_list_clear(std::ptr::null_mut()); // must not crash
        assert!(miri_rt_list_first(std::ptr::null()).is_null());
        assert!(miri_rt_list_last(std::ptr::null()).is_null());
        miri_rt_list_sort(std::ptr::null_mut()); // must not crash
        miri_rt_list_reverse(std::ptr::null_mut()); // must not crash
        miri_rt_list_free(std::ptr::null_mut()); // must not crash
    }
}

#[test]
fn test_list_empty_operations() {
    unsafe {
        let list = miri_rt_list_new(std::mem::size_of::<i32>());

        assert_eq!(miri_rt_list_is_empty(list), 1);
        assert_eq!(miri_rt_list_pop(list), 0);
        assert!(miri_rt_list_first(list).is_null());
        assert!(miri_rt_list_last(list).is_null());
        assert!(miri_rt_list_get(list, 0).is_null());
        assert_eq!(miri_rt_list_set(list, 0, 42), 0);
        assert_eq!(miri_rt_list_remove(list, 0), 0);

        miri_rt_list_free(list);
    }
}

#[test]
fn test_list_insert_at_beginning() {
    unsafe {
        let list = make_i32_list(&[2, 3, 4]);

        let val = 1i32;
        assert!((*list).insert(0, &val as *const i32 as *const u8));
        assert_eq!(miri_rt_list_len(list), 4);
        assert_eq!(*(miri_rt_list_get(list, 0) as *const i32), 1);
        assert_eq!(*(miri_rt_list_get(list, 1) as *const i32), 2);

        miri_rt_list_free(list);
    }
}

#[test]
fn test_list_insert_at_end() {
    unsafe {
        let list = make_i32_list(&[1, 2, 3]);

        let val = 4i32;
        assert!((*list).insert(3, &val as *const i32 as *const u8));
        assert_eq!(miri_rt_list_len(list), 4);
        assert_eq!(*(miri_rt_list_get(list, 3) as *const i32), 4);

        miri_rt_list_free(list);
    }
}

#[test]
fn test_list_insert_out_of_bounds() {
    unsafe {
        let list = make_i32_list(&[1, 2]);

        let val = 99i32;
        assert!(!(*list).insert(5, &val as *const i32 as *const u8));
        assert_eq!(miri_rt_list_len(list), 2); // unchanged

        miri_rt_list_free(list);
    }
}

#[test]
fn test_list_remove_first() {
    unsafe {
        let list = make_i32_list(&[10, 20, 30]);

        let mut removed: i32 = 0;
        assert!((*list).remove(0, &mut removed as *mut i32 as *mut u8));
        assert_eq!(removed, 10);
        assert_eq!(miri_rt_list_len(list), 2);
        assert_eq!(*(miri_rt_list_get(list, 0) as *const i32), 20);

        miri_rt_list_free(list);
    }
}

#[test]
fn test_list_remove_last() {
    unsafe {
        let list = make_i32_list(&[10, 20, 30]);

        let mut removed: i32 = 0;
        assert!((*list).remove(2, &mut removed as *mut i32 as *mut u8));
        assert_eq!(removed, 30);
        assert_eq!(miri_rt_list_len(list), 2);

        miri_rt_list_free(list);
    }
}

#[test]
fn test_list_remove_out_of_bounds() {
    unsafe {
        let list = make_i32_list(&[1, 2]);

        let mut removed: i32 = 0;
        assert!(!(*list).remove(5, &mut removed as *mut i32 as *mut u8));
        assert_eq!(miri_rt_list_len(list), 2); // unchanged

        miri_rt_list_free(list);
    }
}

#[test]
fn test_list_first_last() {
    unsafe {
        let list = make_i32_list(&[10, 20, 30]);

        assert_eq!(*(miri_rt_list_first(list) as *const i32), 10);
        assert_eq!(*(miri_rt_list_last(list) as *const i32), 30);

        miri_rt_list_free(list);
    }
}

#[test]
fn test_list_first_last_single() {
    unsafe {
        let list = make_i32_list(&[42]);

        assert_eq!(*(miri_rt_list_first(list) as *const i32), 42);
        assert_eq!(*(miri_rt_list_last(list) as *const i32), 42);

        miri_rt_list_free(list);
    }
}

#[test]
fn test_list_sort_negative_values() {
    unsafe {
        let list = miri_rt_list_new(std::mem::size_of::<usize>());
        // Use i64 values cast through usize FFI interface
        miri_rt_list_push(list, (-5i64) as usize);
        miri_rt_list_push(list, 3usize);
        miri_rt_list_push(list, (-1i64) as usize);
        miri_rt_list_push(list, 0usize);

        miri_rt_list_sort(list);

        assert_eq!(*(miri_rt_list_get(list, 0) as *const i64), -5);
        assert_eq!(*(miri_rt_list_get(list, 1) as *const i64), -1);
        assert_eq!(*(miri_rt_list_get(list, 2) as *const i64), 0);
        assert_eq!(*(miri_rt_list_get(list, 3) as *const i64), 3);

        miri_rt_list_free(list);
    }
}

#[test]
fn test_list_sort_duplicates() {
    unsafe {
        let list = miri_rt_list_new(std::mem::size_of::<usize>());
        miri_rt_list_push(list, 3usize);
        miri_rt_list_push(list, 1usize);
        miri_rt_list_push(list, 3usize);
        miri_rt_list_push(list, 2usize);
        miri_rt_list_push(list, 1usize);
        miri_rt_list_sort(list);

        assert_eq!(*(miri_rt_list_get(list, 0) as *const usize), 1);
        assert_eq!(*(miri_rt_list_get(list, 1) as *const usize), 1);
        assert_eq!(*(miri_rt_list_get(list, 2) as *const usize), 2);
        assert_eq!(*(miri_rt_list_get(list, 3) as *const usize), 3);
        assert_eq!(*(miri_rt_list_get(list, 4) as *const usize), 3);

        miri_rt_list_free(list);
    }
}

#[test]
fn test_list_sort_empty() {
    unsafe {
        let list = miri_rt_list_new(std::mem::size_of::<usize>());
        miri_rt_list_sort(list); // must not crash
        assert_eq!(miri_rt_list_len(list), 0);
        miri_rt_list_free(list);
    }
}

#[test]
fn test_list_reverse_even_count() {
    unsafe {
        let list = make_i32_list(&[1, 2, 3, 4]);
        miri_rt_list_reverse(list);

        assert_eq!(*(miri_rt_list_get(list, 0) as *const i32), 4);
        assert_eq!(*(miri_rt_list_get(list, 1) as *const i32), 3);
        assert_eq!(*(miri_rt_list_get(list, 2) as *const i32), 2);
        assert_eq!(*(miri_rt_list_get(list, 3) as *const i32), 1);

        miri_rt_list_free(list);
    }
}

#[test]
fn test_list_reverse_single() {
    unsafe {
        let list = make_i32_list(&[42]);
        miri_rt_list_reverse(list); // must not crash
        assert_eq!(*(miri_rt_list_get(list, 0) as *const i32), 42);
        miri_rt_list_free(list);
    }
}

#[test]
fn test_list_reverse_empty() {
    unsafe {
        let list = miri_rt_list_new(std::mem::size_of::<i32>());
        miri_rt_list_reverse(list); // must not crash
        assert_eq!(miri_rt_list_len(list), 0);
        miri_rt_list_free(list);
    }
}

#[test]
fn test_list_clone_empty() {
    unsafe {
        let list = miri_rt_list_new(std::mem::size_of::<i32>());
        let cloned = miri_rt_list_clone(list);
        assert_eq!(miri_rt_list_len(cloned), 0);
        miri_rt_list_free(list);
        miri_rt_list_free(cloned);
    }
}

#[test]
fn test_list_clone_null() {
    unsafe {
        let cloned = miri_rt_list_clone(std::ptr::null());
        assert!(!cloned.is_null());
        assert_eq!(miri_rt_list_len(cloned), 0);
        miri_rt_list_free(cloned);
    }
}

#[test]
fn test_list_clone_independence() {
    unsafe {
        let list = make_i32_list(&[1, 2, 3]);
        let cloned = miri_rt_list_clone(list);

        // Modify original
        let val = 99i32;
        (*list).set(0, &val as *const i32 as *const u8);

        // Clone unaffected
        assert_eq!(*(miri_rt_list_get(cloned, 0) as *const i32), 1);

        miri_rt_list_free(list);
        miri_rt_list_free(cloned);
    }
}

#[test]
fn test_list_clone_managed_elements_increfs_rc() {
    // Verify that cloning a list whose elements are RC-managed pointers
    // IncRefs each element so the clone and the original hold independent
    // RC=1 references — preventing a double-free on destruction.
    //
    // miri_rt_list_free is a raw dealloc that does NOT invoke elem_drop_fn
    // (that's RC insertion's job at scope exit, or miri_rt_list_decref_element
    // when the list is itself an element of another collection). So we use
    // miri_rt_list_decref_element here to simulate the real drop path.
    unsafe {
        // Create two managed inner lists (RC=1 each).
        let elem0 = miri_rt_list_new(std::mem::size_of::<i32>());
        let elem1 = miri_rt_list_new(std::mem::size_of::<i32>());

        let rc_ptr0 = (elem0 as *mut u8).sub(miri_runtime_core::rc::RC_HEADER_SIZE) as *mut usize;
        let rc_ptr1 = (elem1 as *mut u8).sub(miri_runtime_core::rc::RC_HEADER_SIZE) as *mut usize;
        assert_eq!(*rc_ptr0, 1);
        assert_eq!(*rc_ptr1, 1);

        // Build outer list of pointer-sized elements.
        let list = miri_rt_list_new(std::mem::size_of::<usize>());
        miri_rt_list_push(list, elem0 as usize);
        miri_rt_list_push(list, elem1 as usize);
        miri_rt_list_set_elem_drop_fn(list, miri_rt_list_decref_element as *const () as usize);

        // Clone: elements must be IncRef'd → RC=2.
        let cloned = miri_rt_list_clone(list);
        assert_eq!(*rc_ptr0, 2, "elem0 RC should be 2 after clone");
        assert_eq!(*rc_ptr1, 2, "elem1 RC should be 2 after clone");

        // Drop clone via decref_element (mirrors the RC insertion outer-collection path).
        // clone RC: 1→0 → calls elem_drop_fn on each element → elem0/1 RC: 2→1.
        run_on_slot(miri_rt_list_decref_element, cloned);
        assert_eq!(*rc_ptr0, 1, "elem0 RC should be 1 after dropping clone");
        assert_eq!(*rc_ptr1, 1, "elem1 RC should be 1 after dropping clone");

        // Drop original: list RC: 1→0 → elem0/1 RC: 1→0 → inner lists freed.
        run_on_slot(miri_rt_list_decref_element, list);
    }
}

#[test]
fn test_list_with_capacity() {
    unsafe {
        let list = miri_rt_list_with_capacity(std::mem::size_of::<usize>(), 10);
        assert!(!list.is_null());
        assert_eq!(miri_rt_list_len(list), 0);
        assert!(miri_rt_list_capacity(list) >= 10);

        // Push should work without reallocation
        for i in 0..10usize {
            miri_rt_list_push(list, i);
        }
        assert_eq!(miri_rt_list_len(list), 10);

        miri_rt_list_free(list);
    }
}

#[test]
fn test_list_clear() {
    unsafe {
        let list = make_i32_list(&[1, 2, 3]);
        miri_rt_list_clear(list);
        assert_eq!(miri_rt_list_len(list), 0);
        assert_eq!(miri_rt_list_is_empty(list), 1);

        // Can push again after clear
        let val = 99i32;
        (*list).push(&val as *const i32 as *const u8);
        assert_eq!(miri_rt_list_len(list), 1);
        assert_eq!(*(miri_rt_list_get(list, 0) as *const i32), 99);

        miri_rt_list_free(list);
    }
}

#[test]
fn test_list_growth_stress() {
    unsafe {
        let list = miri_rt_list_new(std::mem::size_of::<usize>());

        // Push many elements to trigger multiple reallocations
        for i in 0..1000usize {
            miri_rt_list_push(list, i);
        }
        assert_eq!(miri_rt_list_len(list), 1000);

        // Verify all values
        for i in 0..1000usize {
            assert_eq!(*(miri_rt_list_get(list, i) as *const usize), i);
        }

        miri_rt_list_free(list);
    }
}

#[test]
fn test_list_ffi_remove() {
    unsafe {
        let list = miri_rt_list_new(std::mem::size_of::<usize>());
        miri_rt_list_push(list, 10usize);
        miri_rt_list_push(list, 20usize);
        miri_rt_list_push(list, 30usize);

        assert_eq!(miri_rt_list_remove(list, 1), 1);
        assert_eq!(miri_rt_list_len(list), 2);
        assert_eq!(*(miri_rt_list_get(list, 0) as *const usize), 10);
        assert_eq!(*(miri_rt_list_get(list, 1) as *const usize), 30);

        // Out of bounds
        assert_eq!(miri_rt_list_remove(list, 5), 0);

        miri_rt_list_free(list);
    }
}

#[test]
fn test_list_ffi_insert() {
    unsafe {
        let list = miri_rt_list_new(std::mem::size_of::<usize>());
        miri_rt_list_push(list, 1usize);
        miri_rt_list_push(list, 3usize);

        assert_eq!(miri_rt_list_insert(list, 1, 2usize), 1);
        assert_eq!(miri_rt_list_len(list), 3);
        assert_eq!(*(miri_rt_list_get(list, 0) as *const usize), 1);
        assert_eq!(*(miri_rt_list_get(list, 1) as *const usize), 2);
        assert_eq!(*(miri_rt_list_get(list, 2) as *const usize), 3);

        // Out of bounds
        assert_eq!(miri_rt_list_insert(list, 10, 99usize), 0);

        miri_rt_list_free(list);
    }
}

#[test]
fn test_list_ffi_set() {
    unsafe {
        let list = miri_rt_list_new(std::mem::size_of::<usize>());
        miri_rt_list_push(list, 1usize);
        miri_rt_list_push(list, 2usize);

        assert_eq!(miri_rt_list_set(list, 0, 99usize), 1);
        assert_eq!(*(miri_rt_list_get(list, 0) as *const usize), 99);

        // Out of bounds
        assert_eq!(miri_rt_list_set(list, 5, 99usize), 0);

        miri_rt_list_free(list);
    }
}

#[test]
fn test_list_rc_header() {
    unsafe {
        let list = miri_rt_list_new(std::mem::size_of::<i32>());
        assert!(!list.is_null());

        let rc_ptr = (list as *mut u8).sub(miri_runtime_core::rc::RC_HEADER_SIZE) as *const usize;
        assert_eq!(*rc_ptr, 1, "RC should be 1 after creation");

        miri_rt_list_free(list);
    }
}

#[test]
fn test_list_elem_drop_fn_called_on_decref_element() {
    // miri_rt_list_decref_element is the runtime callback used as elem_drop_fn
    // by outer collections.  When RC -> 0 it must call elem_drop_fn on every
    // live element before freeing, mirroring what the RC insertion inline codegen
    // loop does during scope-exit drops.
    use std::sync::atomic::{AtomicUsize, Ordering};
    static DROP_CALLS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn counting_drop(_p: *mut u8) {
        DROP_CALLS.fetch_add(1, Ordering::SeqCst);
    }

    unsafe {
        DROP_CALLS.store(0, Ordering::SeqCst);

        let list = miri_rt_list_new(std::mem::size_of::<usize>());
        miri_rt_list_push(list, 0xAAAA_0000);
        miri_rt_list_push(list, 0xBBBB_0000);
        miri_rt_list_push(list, 0xCCCC_0000);

        // Install drop_fn only after populating, so mutation paths above
        // don't fire it on fresh slots.
        miri_rt_list_set_elem_drop_fn(list, counting_drop as *const () as usize);

        // miri_rt_list_decref_element decrements RC (1 -> 0) and must call
        // elem_drop_fn once per live element.
        run_on_slot(miri_rt_list_decref_element, list);
        assert_eq!(DROP_CALLS.load(Ordering::SeqCst), 3);
    }
}

#[test]
fn test_list_elem_drop_fn_not_called_on_shared_decref() {
    // When RC > 1, miri_rt_list_decref_element should decrement RC but NOT
    // call elem_drop_fn -- the list is still alive.
    use std::sync::atomic::{AtomicUsize, Ordering};
    static DROP_CALLS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn counting_drop(_p: *mut u8) {
        DROP_CALLS.fetch_add(1, Ordering::SeqCst);
    }

    unsafe {
        DROP_CALLS.store(0, Ordering::SeqCst);

        let list = miri_rt_list_new(std::mem::size_of::<usize>());
        miri_rt_list_push(list, 0xAAAA_0000);
        miri_rt_list_push(list, 0xBBBB_0000);
        miri_rt_list_set_elem_drop_fn(list, counting_drop as *const () as usize);

        // Bump RC to 2 manually.
        let rc_ptr = (list as *mut u8).sub(miri_runtime_core::rc::RC_HEADER_SIZE) as *mut usize;
        *rc_ptr = 2;

        // First decref: RC 2 -> 1.  Must NOT call elem_drop_fn.
        run_on_slot(miri_rt_list_decref_element, list);
        assert_eq!(DROP_CALLS.load(Ordering::SeqCst), 0);
        assert_eq!(*rc_ptr, 1);

        // Second decref: RC 1 -> 0.  Must call elem_drop_fn for each element.
        run_on_slot(miri_rt_list_decref_element, list);
        assert_eq!(DROP_CALLS.load(Ordering::SeqCst), 2);
    }
}

#[test]
fn test_list_elem_drop_fn_not_called_without_setting() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static DROP_CALLS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn counting_drop(_p: *mut u8) {
        DROP_CALLS.fetch_add(1, Ordering::SeqCst);
    }

    unsafe {
        DROP_CALLS.store(0, Ordering::SeqCst);

        let list = miri_rt_list_new(std::mem::size_of::<usize>());
        // Intentionally do NOT set elem_drop_fn.
        miri_rt_list_push(list, 0xAAAA_0000);
        miri_rt_list_push(list, 0xBBBB_0000);

        run_on_slot(miri_rt_list_decref_element, list); // RC 1 -> 0, frees list

        assert_eq!(DROP_CALLS.load(Ordering::SeqCst), 0);
        let _ = counting_drop as unsafe extern "C" fn(*mut u8);
    }
}

#[test]
fn test_list_cow_null_returns_null() {
    unsafe {
        let result = miri_rt_list_cow(std::ptr::null_mut());
        assert!(result.is_null());
    }
}

#[test]
fn test_list_cow_unique_returns_same_pointer() {
    unsafe {
        let list = make_i32_list(&[1, 2, 3]);
        let rc_ptr = (list as *mut u8).sub(miri_runtime_core::rc::RC_HEADER_SIZE) as *const usize;
        assert_eq!(*rc_ptr, 1);

        let cowed = miri_rt_list_cow(list);
        assert_eq!(cowed, list, "RC=1 → no copy, same pointer");
        assert_eq!(*rc_ptr, 1, "RC unchanged");

        miri_rt_list_free(list);
    }
}

#[test]
fn test_list_cow_shared_copies_and_decrefs() {
    unsafe {
        let list = make_i32_list(&[10, 20, 30]);
        let rc_ptr = (list as *mut u8).sub(miri_runtime_core::rc::RC_HEADER_SIZE) as *mut usize;
        // Simulate a second owner.
        *rc_ptr = 2;

        let cowed = miri_rt_list_cow(list);
        assert_ne!(cowed, list, "RC>1 → fresh pointer");
        assert_eq!(*rc_ptr, 1, "old RC decremented");

        // New pointer must own its data and have the same values.
        let new_rc_ptr =
            (cowed as *mut u8).sub(miri_runtime_core::rc::RC_HEADER_SIZE) as *const usize;
        assert_eq!(*new_rc_ptr, 1);
        assert_eq!(miri_rt_list_len(cowed), 3);
        assert_eq!(*(miri_rt_list_get(cowed, 0) as *const i32), 10);

        miri_rt_list_free(list);
        miri_rt_list_free(cowed);
    }
}

/// An immortal list is shared by every reader for the whole run, so it is
/// never handed out for writing: a copy is, and the original is left alone.
#[test]
fn test_list_cow_immortal_copies_and_leaves_the_original() {
    unsafe {
        let list = make_i32_list(&[1, 2, 3]);
        let rc_ptr = (list as *mut u8).sub(miri_runtime_core::rc::RC_HEADER_SIZE) as *mut usize;
        // Immortal sentinel: negative isize encoded as usize.
        let immortal = (-1isize) as usize;
        *rc_ptr = immortal;

        let cowed = miri_rt_list_cow(list);
        assert_ne!(cowed, list, "immortal RC → fresh pointer");
        assert_eq!(*rc_ptr, immortal, "immortal RC unchanged");
        assert_eq!(miri_rt_list_len(cowed), 3);

        // Restore RC=1 so test cleanup deallocs without leaving a dangling
        // "second owner" in the allocator balance.
        *rc_ptr = 1;
        miri_rt_list_free(list);
        miri_rt_list_free(cowed);
    }
}

#[test]
fn test_list_sort_reads_unsigned_elements_when_told_to() {
    unsafe {
        let list = miri_rt_list_new(std::mem::size_of::<u32>());
        for val in [u32::MAX, 3, 1 << 31] {
            (*list).push(&val as *const u32 as *const u8);
        }
        miri_rt_list_set_elem_order_kind(list, miri_runtime_core::element_order::BY_UNSIGNED_VALUE);
        miri_rt_list_sort(list);

        assert_eq!(*(miri_rt_list_get(list, 0) as *const u32), 3);
        assert_eq!(*(miri_rt_list_get(list, 1) as *const u32), 1 << 31);
        assert_eq!(*(miri_rt_list_get(list, 2) as *const u32), u32::MAX);

        miri_rt_list_free(list);
    }
}

/// Orders two inline `(i64, i64)` pairs, each handed over as its address:
/// the first words decide, the second break ties.
unsafe extern "C" fn compare_pairs(left: *const u8, right: *const u8) -> isize {
    let left = *(left as *const [i64; 2]);
    let right = *(right as *const [i64; 2]);
    match left.cmp(&right) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

#[test]
fn test_list_sort_hands_an_inline_element_comparator_its_slot_address() {
    unsafe {
        let list = miri_rt_list_new(std::mem::size_of::<[i64; 2]>());
        for pair in [[2_i64, 1], [1, 7], [2, 0], [1, 3]] {
            (*list).push(&pair as *const [i64; 2] as *const u8);
        }
        let by_address = miri_runtime_core::abi_layout::by_slot_address(
            miri_runtime_core::element_order::BY_SIGNED_VALUE,
        );
        miri_rt_list_set_elem_order_kind(list, by_address);
        miri_rt_list_set_elem_compare_fn(list, compare_pairs as *const () as usize);
        miri_rt_list_sort(list);

        let sorted: Vec<[i64; 2]> = (0..4)
            .map(|i| *(miri_rt_list_get(list, i) as *const [i64; 2]))
            .collect();
        assert_eq!(sorted, vec![[1, 3], [1, 7], [2, 0], [2, 1]]);

        miri_rt_list_free(list);
    }
}

#[test]
fn test_list_copied_from_an_array_keeps_its_element_order() {
    unsafe {
        use miri_runtime_core::array::ffi::{
            miri_rt_array_free, miri_rt_array_new, miri_rt_array_set,
            miri_rt_array_set_elem_order_kind,
        };
        let arr = miri_rt_array_new(2, std::mem::size_of::<u64>());
        let values = [u64::MAX, 5];
        for (i, v) in values.iter().enumerate() {
            miri_rt_array_set(arr, i, v as *const u64 as *const u8);
        }
        miri_rt_array_set_elem_order_kind(arr, miri_runtime_core::element_order::BY_UNSIGNED_VALUE);

        let list = miri_rt_list_new_from_raw(arr, 2, std::mem::size_of::<u64>());
        miri_rt_list_sort(list);
        assert_eq!(*(miri_rt_list_get(list, 0) as *const u64), 5);
        assert_eq!(*(miri_rt_list_get(list, 1) as *const u64), u64::MAX);

        let cloned = miri_rt_list_clone(list);
        miri_rt_list_set(cloned, 0, u64::MAX as usize);
        miri_rt_list_set(cloned, 1, 9);
        miri_rt_list_sort(cloned);
        assert_eq!(*(miri_rt_list_get(cloned, 0) as *const u64), 9);

        miri_rt_list_free(cloned);
        miri_rt_list_free(list);
        miri_rt_array_free(arr);
    }
}

/// Reads the three `f32` components of the vec3 stored inline at `index`.
unsafe fn vec3_at(list: *const MiriList, index: usize) -> [f32; 3] {
    let slot = miri_rt_list_get(list, index) as *const f32;
    [*slot, *slot.add(1), *slot.add(2)]
}

#[test]
fn test_list_push_copies_the_payload_and_zeroes_the_padding() {
    unsafe {
        let list = miri_rt_list_new(16);
        let first = [1.0f32, 2.0, 3.0];
        let second = [4.0f32, 5.0, 6.0];
        ffi::miri_rt_list_push(list, first.as_ptr() as *const u8, 12);
        ffi::miri_rt_list_push(list, second.as_ptr() as *const u8, 12);

        assert_eq!(miri_rt_list_len(list), 2);
        assert_eq!(vec3_at(list, 0), first);
        assert_eq!(vec3_at(list, 1), second);
        let padding = (miri_rt_list_get(list, 0) as *const u32).add(3);
        assert_eq!(*padding, 0);

        miri_rt_list_free(list);
    }
}

#[test]
fn test_list_insert_of_a_padded_element_shifts_later_elements() {
    unsafe {
        let list = miri_rt_list_new(16);
        let (a, b, c) = ([1.0f32, 1.5, 2.0], [3.0f32, 3.5, 4.0], [5.0f32, 5.5, 6.0]);
        ffi::miri_rt_list_push(list, a.as_ptr() as *const u8, 12);
        ffi::miri_rt_list_push(list, c.as_ptr() as *const u8, 12);

        assert_eq!(
            ffi::miri_rt_list_insert(list, 1, b.as_ptr() as *const u8, 12),
            1
        );
        assert_eq!(
            ffi::miri_rt_list_insert(list, 9, b.as_ptr() as *const u8, 12),
            0
        );

        assert_eq!(miri_rt_list_len(list), 3);
        assert_eq!(vec3_at(list, 0), a);
        assert_eq!(vec3_at(list, 1), b);
        assert_eq!(vec3_at(list, 2), c);

        miri_rt_list_free(list);
    }
}

#[test]
fn test_list_narrow_element_fills_only_its_own_bytes() {
    unsafe {
        let list = miri_rt_list_new(std::mem::size_of::<f32>());
        let value = 2.5f32;
        ffi::miri_rt_list_push(list, (&value as *const f32).cast(), 4);
        ffi::miri_rt_list_push(list, (&value as *const f32).cast(), 4);
        let replacement = 7.25f32;
        assert_eq!(
            ffi::miri_rt_list_set(list, 1, (&replacement as *const f32).cast(), 4),
            1
        );

        assert_eq!(*(miri_rt_list_get(list, 0) as *const f32), 2.5);
        assert_eq!(*(miri_rt_list_get(list, 1) as *const f32), 7.25);

        miri_rt_list_free(list);
    }
}

#[test]
fn test_list_element_must_fit_the_slot_size() {
    unsafe {
        let pointer_slots = miri_rt_list_new(std::mem::size_of::<usize>());
        assert!(!(*pointer_slots).fits_element(12));
        assert!((*pointer_slots).fits_element(std::mem::size_of::<usize>()));
        miri_rt_list_free(pointer_slots);

        let vec3_slots = miri_rt_list_new(16);
        assert!((*vec3_slots).fits_element(12));
        assert!(!(*vec3_slots).fits_element(24));
        assert!(
            !(*vec3_slots).fits_element(std::mem::size_of::<usize>()),
            "a value word never fills a slot wider than itself"
        );
        miri_rt_list_free(vec3_slots);

        let byte_slots = miri_rt_list_new(1);
        assert!(
            (*byte_slots).fits_element(std::mem::size_of::<usize>()),
            "a type-parameter element travels in a value word"
        );
        miri_rt_list_free(byte_slots);
    }
}

#[test]
fn test_list_new_from_raw_and_managed_array_null_and_bounds_safety() {
    unsafe {
        // Null array inputs should return a valid empty MiriList
        let raw_null = miri_rt_list_new_from_raw(std::ptr::null_mut(), 0, 8);
        assert!(!raw_null.is_null());
        assert_eq!(miri_rt_list_len(raw_null), 0);
        miri_rt_list_free(raw_null);

        let managed_null = miri_rt_list_new_from_managed_array(std::ptr::null_mut(), 0, 8);
        assert!(!managed_null.is_null());
        assert_eq!(miri_rt_list_len(managed_null), 0);
        miri_rt_list_free(managed_null);

        // Valid array input test
        use miri_runtime_core::array::ffi::{
            miri_rt_array_free, miri_rt_array_new, miri_rt_array_set,
        };
        let arr = miri_rt_array_new(3, std::mem::size_of::<usize>());
        let val1: usize = 10;
        let val2: usize = 20;
        let val3: usize = 30;
        miri_rt_array_set(arr, 0, &val1 as *const usize as *const u8);
        miri_rt_array_set(arr, 1, &val2 as *const usize as *const u8);
        miri_rt_array_set(arr, 2, &val3 as *const usize as *const u8);

        let list_raw = miri_rt_list_new_from_raw(arr, 3, std::mem::size_of::<usize>());
        assert_eq!(miri_rt_list_len(list_raw), 3);
        assert_eq!(*(miri_rt_list_get(list_raw, 0) as *const usize), 10);
        assert_eq!(*(miri_rt_list_get(list_raw, 1) as *const usize), 20);
        assert_eq!(*(miri_rt_list_get(list_raw, 2) as *const usize), 30);
        miri_rt_list_free(list_raw);

        miri_rt_array_free(arr);
    }
}

/// A clone thunk handed to a collection before any drop thunk breaks the
/// callbacks' one rule, and only that.
#[test]
fn test_a_clone_registered_before_a_drop_breaks_the_rule() {
    use miri_runtime_core::element_callbacks::clones_without_drop;
    assert!(clones_without_drop(0, 0x10));
    assert!(!clones_without_drop(0x20, 0x10));
    assert!(!clones_without_drop(0, 0));
    assert!(!clones_without_drop(0x20, 0));
}
