// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

mod element_slot;

use element_slot::run_on_slot;
use miri_runtime_core::array::ffi::*;
use miri_runtime_core::array::MiriArray;

#[test]
fn test_array_new_zeroed() {
    unsafe {
        let arr = miri_rt_array_new(5, std::mem::size_of::<i32>());
        assert_eq!(miri_rt_array_len(arr), 5);

        // All elements should be zero
        for i in 0..5 {
            let p = miri_rt_array_get(arr, i);
            assert!(!p.is_null());
            assert_eq!(*(p as *const i32), 0);
        }

        miri_rt_array_free(arr);
    }
}

#[test]
fn test_array_get_set() {
    unsafe {
        let arr = miri_rt_array_new(3, std::mem::size_of::<i32>());

        let val = 42i32;
        assert_eq!(
            miri_rt_array_set(arr, 1, &val as *const i32 as *const u8),
            1
        );

        let p = miri_rt_array_get(arr, 1);
        assert_eq!(*(p as *const i32), 42);

        // Other elements still zero
        assert_eq!(*(miri_rt_array_get(arr, 0) as *const i32), 0);
        assert_eq!(*(miri_rt_array_get(arr, 2) as *const i32), 0);

        miri_rt_array_free(arr);
    }
}

#[test]
fn test_array_bounds_checking() {
    unsafe {
        let arr = miri_rt_array_new(3, std::mem::size_of::<i32>());

        // Out of bounds get returns null
        assert!(miri_rt_array_get(arr, 3).is_null());
        assert!(miri_rt_array_get(arr, 100).is_null());

        // Out of bounds set returns 0
        let val = 1i32;
        assert_eq!(
            miri_rt_array_set(arr, 3, &val as *const i32 as *const u8),
            0
        );

        miri_rt_array_free(arr);
    }
}

#[test]
fn test_array_fill() {
    unsafe {
        let arr = miri_rt_array_new(4, std::mem::size_of::<i32>());

        let val = 99i32;
        miri_rt_array_fill(arr, &val as *const i32 as *const u8);

        for i in 0..4 {
            let p = miri_rt_array_get(arr, i);
            assert_eq!(*(p as *const i32), 99);
        }

        miri_rt_array_free(arr);
    }
}

#[test]
fn test_array_clone() {
    unsafe {
        let arr = miri_rt_array_new(3, std::mem::size_of::<i32>());

        let values = [10i32, 20, 30];
        for (i, v) in values.iter().enumerate() {
            miri_rt_array_set(arr, i, v as *const i32 as *const u8);
        }

        let cloned = miri_rt_array_clone(arr);
        assert_eq!(miri_rt_array_len(cloned), 3);

        for (i, v) in values.iter().enumerate() {
            let p = miri_rt_array_get(cloned, i);
            assert_eq!(*(p as *const i32), *v);
        }

        // Modifying original doesn't affect clone
        let new_val = 999i32;
        miri_rt_array_set(arr, 0, &new_val as *const i32 as *const u8);
        assert_eq!(*(miri_rt_array_get(cloned, 0) as *const i32), 10);

        miri_rt_array_free(arr);
        miri_rt_array_free(cloned);
    }
}

#[test]
fn test_array_clone_managed_elements_increfs_rc() {
    // Verify that cloning an array whose elements are RC-managed pointers
    // IncRefs each element so the clone and the original both hold RC=1
    // references independently, preventing a double-free on destruction.
    unsafe {
        // Create two managed inner lists that will serve as elements.
        let elem0 = miri_runtime_core::miri_rt_list_new(std::mem::size_of::<i32>());
        let elem1 = miri_runtime_core::miri_rt_list_new(std::mem::size_of::<i32>());

        // Both elements start at RC=1.
        let rc_ptr0 = (elem0 as *mut u8).sub(miri_runtime_core::rc::RC_HEADER_SIZE) as *const usize;
        let rc_ptr1 = (elem1 as *mut u8).sub(miri_runtime_core::rc::RC_HEADER_SIZE) as *const usize;
        assert_eq!(*rc_ptr0, 1);
        assert_eq!(*rc_ptr1, 1);

        // Build an outer array of pointer-sized elements.
        let arr = miri_rt_array_new(2, std::mem::size_of::<usize>());
        miri_rt_array_set(arr, 0, &(elem0 as usize) as *const usize as *const u8);
        miri_rt_array_set(arr, 1, &(elem1 as usize) as *const usize as *const u8);
        miri_rt_array_set_elem_drop_fn(
            arr,
            miri_runtime_core::miri_rt_list_decref_element as *const () as usize,
        );

        // Clone the outer array.  Elements must be IncRef'd → RC=2.
        let cloned = miri_rt_array_clone(arr);
        assert_eq!(*rc_ptr0, 2, "elem0 RC should be 2 after clone");
        assert_eq!(*rc_ptr1, 2, "elem1 RC should be 2 after clone");

        // Freeing the clone decrements each element: RC=1.
        miri_rt_array_free(cloned);
        assert_eq!(*rc_ptr0, 1, "elem0 RC should be 1 after freeing clone");
        assert_eq!(*rc_ptr1, 1, "elem1 RC should be 1 after freeing clone");

        // Freeing the original decrements to 0 and the inner lists are freed.
        // (If this double-freed, the process would abort or corrupt memory.)
        miri_rt_array_free(arr);
    }
}

#[test]
fn test_array_to_list() {
    unsafe {
        let arr = miri_rt_array_new(3, std::mem::size_of::<i32>());

        let values = [5i32, 10, 15];
        for (i, v) in values.iter().enumerate() {
            miri_rt_array_set(arr, i, v as *const i32 as *const u8);
        }

        let list = miri_rt_array_to_list(arr);
        assert_eq!(miri_runtime_core::miri_rt_list_len(list), 3);

        for (i, v) in values.iter().enumerate() {
            let p = miri_runtime_core::miri_rt_list_get(list, i);
            assert_eq!(*(p as *const i32), *v);
        }

        miri_runtime_core::miri_rt_list_free(list);
        miri_rt_array_free(arr);
    }
}

#[test]
fn test_array_data_ptr() {
    unsafe {
        let arr = miri_rt_array_new(3, std::mem::size_of::<i32>());

        let val = 7i32;
        miri_rt_array_set(arr, 0, &val as *const i32 as *const u8);

        let data = miri_rt_array_data(arr);
        assert!(!data.is_null());
        assert_eq!(*(data as *const i32), 7);

        miri_rt_array_free(arr);
    }
}

#[test]
fn test_array_empty() {
    unsafe {
        let arr = miri_rt_array_new(0, std::mem::size_of::<i32>());
        assert_eq!(miri_rt_array_len(arr), 0);
        assert!(miri_rt_array_get(arr, 0).is_null());
        miri_rt_array_free(arr);
    }
}

#[test]
fn test_array_sort() {
    unsafe {
        let arr = miri_rt_array_new(4, std::mem::size_of::<i64>());

        let values = [30i64, 10, 20, 5];
        for (i, v) in values.iter().enumerate() {
            miri_rt_array_set(arr, i, v as *const i64 as *const u8);
        }

        miri_rt_array_sort(arr);

        assert_eq!(*(miri_rt_array_get(arr, 0) as *const i64), 5);
        assert_eq!(*(miri_rt_array_get(arr, 1) as *const i64), 10);
        assert_eq!(*(miri_rt_array_get(arr, 2) as *const i64), 20);
        assert_eq!(*(miri_rt_array_get(arr, 3) as *const i64), 30);

        miri_rt_array_free(arr);
    }
}

#[test]
fn test_rc_header_present() {
    unsafe {
        let arr = miri_rt_array_new(3, std::mem::size_of::<i32>());
        assert!(!arr.is_null());

        let rc_ptr = (arr as *mut u8).sub(miri_runtime_core::rc::RC_HEADER_SIZE) as *const usize;
        assert_eq!(*rc_ptr, 1, "RC should be 1 after creation");

        miri_rt_array_free(arr);
    }
}

#[test]
fn test_array_null_safety() {
    unsafe {
        assert_eq!(miri_rt_array_len(std::ptr::null()), 0);
        assert!(miri_rt_array_get(std::ptr::null(), 0).is_null());
        assert!(miri_rt_array_get_mut(std::ptr::null_mut(), 0).is_null());
        assert_eq!(
            miri_rt_array_set(std::ptr::null_mut(), 0, std::ptr::null()),
            0
        );
        miri_rt_array_fill(std::ptr::null_mut(), std::ptr::null()); // must not crash
        assert!(miri_rt_array_data(std::ptr::null()).is_null());
        miri_rt_array_sort(std::ptr::null_mut()); // must not crash
        miri_rt_array_free(std::ptr::null_mut()); // must not crash
    }
}

#[test]
fn test_array_set_null_elem() {
    unsafe {
        let arr = miri_rt_array_new(3, std::mem::size_of::<i32>());
        assert_eq!(miri_rt_array_set(arr, 0, std::ptr::null()), 0);
        miri_rt_array_free(arr);
    }
}

#[test]
fn test_array_sort_negative_values() {
    unsafe {
        let arr = miri_rt_array_new(5, std::mem::size_of::<i64>());
        let values = [-10i64, 5, -3, 0, 7];
        for (i, v) in values.iter().enumerate() {
            miri_rt_array_set(arr, i, v as *const i64 as *const u8);
        }

        miri_rt_array_sort(arr);

        assert_eq!(*(miri_rt_array_get(arr, 0) as *const i64), -10);
        assert_eq!(*(miri_rt_array_get(arr, 1) as *const i64), -3);
        assert_eq!(*(miri_rt_array_get(arr, 2) as *const i64), 0);
        assert_eq!(*(miri_rt_array_get(arr, 3) as *const i64), 5);
        assert_eq!(*(miri_rt_array_get(arr, 4) as *const i64), 7);

        miri_rt_array_free(arr);
    }
}

#[test]
fn test_array_sort_duplicates() {
    unsafe {
        let arr = miri_rt_array_new(5, std::mem::size_of::<i64>());
        let values = [3i64, 1, 3, 2, 1];
        for (i, v) in values.iter().enumerate() {
            miri_rt_array_set(arr, i, v as *const i64 as *const u8);
        }

        miri_rt_array_sort(arr);

        assert_eq!(*(miri_rt_array_get(arr, 0) as *const i64), 1);
        assert_eq!(*(miri_rt_array_get(arr, 1) as *const i64), 1);
        assert_eq!(*(miri_rt_array_get(arr, 2) as *const i64), 2);
        assert_eq!(*(miri_rt_array_get(arr, 3) as *const i64), 3);
        assert_eq!(*(miri_rt_array_get(arr, 4) as *const i64), 3);

        miri_rt_array_free(arr);
    }
}

#[test]
fn test_array_sort_reverse_sorted() {
    unsafe {
        let arr = miri_rt_array_new(4, std::mem::size_of::<i64>());
        let values = [4i64, 3, 2, 1];
        for (i, v) in values.iter().enumerate() {
            miri_rt_array_set(arr, i, v as *const i64 as *const u8);
        }

        miri_rt_array_sort(arr);

        for i in 0..4 {
            assert_eq!(*(miri_rt_array_get(arr, i) as *const i64), (i + 1) as i64);
        }

        miri_rt_array_free(arr);
    }
}

#[test]
fn test_array_sort_single_element() {
    unsafe {
        let arr = miri_rt_array_new(1, std::mem::size_of::<i64>());
        let val = 42i64;
        miri_rt_array_set(arr, 0, &val as *const i64 as *const u8);
        miri_rt_array_sort(arr); // must not crash
        assert_eq!(*(miri_rt_array_get(arr, 0) as *const i64), 42);
        miri_rt_array_free(arr);
    }
}

#[test]
fn test_array_sort_empty() {
    unsafe {
        let arr = miri_rt_array_new(0, std::mem::size_of::<i64>());
        miri_rt_array_sort(arr); // must not crash
        miri_rt_array_free(arr);
    }
}

#[test]
fn test_array_clone_empty() {
    unsafe {
        let arr = miri_rt_array_new(0, std::mem::size_of::<i32>());
        let cloned = miri_rt_array_clone(arr);
        assert_eq!(miri_rt_array_len(cloned), 0);
        miri_rt_array_free(arr);
        miri_rt_array_free(cloned);
    }
}

#[test]
fn test_array_clone_null() {
    unsafe {
        let cloned = miri_rt_array_clone(std::ptr::null());
        assert!(!cloned.is_null());
        assert_eq!(miri_rt_array_len(cloned), 0);
        miri_rt_array_free(cloned);
    }
}

#[test]
fn test_array_get_mut() {
    unsafe {
        let arr = miri_rt_array_new(3, std::mem::size_of::<i32>());
        let val = 77i32;
        miri_rt_array_set(arr, 1, &val as *const i32 as *const u8);

        let p = miri_rt_array_get_mut(arr, 1);
        assert!(!p.is_null());
        assert_eq!(*(p as *const i32), 77);

        // Write through mutable pointer
        *(p as *mut i32) = 88;
        assert_eq!(*(miri_rt_array_get(arr, 1) as *const i32), 88);

        // Out of bounds
        assert!(miri_rt_array_get_mut(arr, 3).is_null());

        miri_rt_array_free(arr);
    }
}

#[test]
fn test_array_fill_all_elements() {
    unsafe {
        let arr = miri_rt_array_new(100, std::mem::size_of::<i64>());
        let val = 42i64;
        miri_rt_array_fill(arr, &val as *const i64 as *const u8);

        for i in 0..100 {
            assert_eq!(*(miri_rt_array_get(arr, i) as *const i64), 42);
        }

        miri_rt_array_free(arr);
    }
}

#[test]
fn test_array_to_list_empty() {
    unsafe {
        let arr = miri_rt_array_new(0, std::mem::size_of::<i32>());
        let list = miri_rt_array_to_list(arr);
        assert_eq!(miri_runtime_core::miri_rt_list_len(list), 0);
        miri_runtime_core::miri_rt_list_free(list);
        miri_rt_array_free(arr);
    }
}

#[test]
fn test_array_elem_drop_fn_called_on_free() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static DROP_CALLS: AtomicUsize = AtomicUsize::new(0);
    static LAST_PTR: AtomicUsize = AtomicUsize::new(0);

    /// Counts the references it is handed; a null one is nothing to release.
    unsafe extern "C" fn counting_drop(slot: *mut u8) {
        let reference = *(slot as *const usize);
        if reference != 0 {
            DROP_CALLS.fetch_add(1, Ordering::SeqCst);
            LAST_PTR.store(reference, Ordering::SeqCst);
        }
    }

    unsafe {
        DROP_CALLS.store(0, Ordering::SeqCst);
        LAST_PTR.store(0, Ordering::SeqCst);

        let arr = miri_rt_array_new(3, std::mem::size_of::<usize>());

        // Fake element references; the callback is the one to skip the null.
        let e0: usize = 0xAAAA_0000;
        let e1: usize = 0;
        let e2: usize = 0xBBBB_0000;
        miri_rt_array_set(arr, 0, &e0 as *const usize as *const u8);
        miri_rt_array_set(arr, 1, &e1 as *const usize as *const u8);
        miri_rt_array_set(arr, 2, &e2 as *const usize as *const u8);

        miri_rt_array_set_elem_drop_fn(arr, counting_drop as *const () as usize);

        miri_rt_array_free(arr);

        assert_eq!(DROP_CALLS.load(Ordering::SeqCst), 2);
        assert_eq!(LAST_PTR.load(Ordering::SeqCst), 0xBBBB_0000);
    }
}

#[test]
fn test_array_free_without_drop_fn_is_noop_for_elements() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static DROP_CALLS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn counting_drop(_p: *mut u8) {
        DROP_CALLS.fetch_add(1, Ordering::SeqCst);
    }

    unsafe {
        DROP_CALLS.store(0, Ordering::SeqCst);

        let arr = miri_rt_array_new(2, std::mem::size_of::<usize>());
        let e0: usize = 0xCCCC_0000;
        let e1: usize = 0xDDDD_0000;
        miri_rt_array_set(arr, 0, &e0 as *const usize as *const u8);
        miri_rt_array_set(arr, 1, &e1 as *const usize as *const u8);

        // Never set elem_drop_fn; defaults to 0 → no element drops.
        miri_rt_array_free(arr);

        assert_eq!(DROP_CALLS.load(Ordering::SeqCst), 0);
        // Silence unused warning on counting_drop when drop_fn is 0.
        let _ = counting_drop as unsafe extern "C" fn(*mut u8);
    }
}

#[test]
fn test_array_fill_decrefs_old_elements() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static DROP_CALLS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn counting_drop(slot: *mut u8) {
        if *(slot as *const usize) != 0 {
            DROP_CALLS.fetch_add(1, Ordering::SeqCst);
        }
    }

    unsafe {
        DROP_CALLS.store(0, Ordering::SeqCst);

        let arr = miri_rt_array_new(3, std::mem::size_of::<usize>());

        // Populate with fake managed pointers (one null slot).
        let e0: usize = 0xAAAA_0000;
        let e1: usize = 0;
        let e2: usize = 0xBBBB_0000;
        miri_rt_array_set(arr, 0, &e0 as *const usize as *const u8);
        miri_rt_array_set(arr, 1, &e1 as *const usize as *const u8);
        miri_rt_array_set(arr, 2, &e2 as *const usize as *const u8);

        // Install drop_fn only after populating, so set() doesn't fire it on zeroed slots.
        miri_rt_array_set_elem_drop_fn(arr, counting_drop as *const () as usize);

        let new_val: usize = 0xCCCC_0000;
        miri_rt_array_fill(arr, &new_val as *const usize as *const u8);

        // Two old elements must have been dropped; the null slot holds none.
        assert_eq!(DROP_CALLS.load(Ordering::SeqCst), 2);

        // Clear drop_fn so free doesn't touch the fake new_val pointers.
        miri_rt_array_set_elem_drop_fn(arr, 0);
        miri_rt_array_free(arr);
    }
}

#[test]
fn test_array_fill_without_drop_fn_does_not_call_it() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static DROP_CALLS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn counting_drop(_p: *mut u8) {
        DROP_CALLS.fetch_add(1, Ordering::SeqCst);
    }

    unsafe {
        DROP_CALLS.store(0, Ordering::SeqCst);

        let arr = miri_rt_array_new(2, std::mem::size_of::<i32>());
        let old = 7i32;
        miri_rt_array_set(arr, 0, &old as *const i32 as *const u8);
        miri_rt_array_set(arr, 1, &old as *const i32 as *const u8);

        // No drop_fn installed — fill must not invoke anything.
        let new_val = 99i32;
        miri_rt_array_fill(arr, &new_val as *const i32 as *const u8);

        assert_eq!(DROP_CALLS.load(Ordering::SeqCst), 0);
        let _ = counting_drop as unsafe extern "C" fn(*mut u8);

        for i in 0..2 {
            assert_eq!(*(miri_rt_array_get(arr, i) as *const i32), 99);
        }

        miri_rt_array_free(arr);
    }
}

#[test]
fn test_array_to_list_null() {
    unsafe {
        let list = miri_rt_array_to_list(std::ptr::null());
        assert!(!list.is_null());
        assert_eq!(miri_runtime_core::miri_rt_list_len(list), 0);
        miri_runtime_core::miri_rt_list_free(list);
    }
}

#[test]
fn test_array_sort_reads_unsigned_elements_when_told_to() {
    unsafe {
        let arr = miri_rt_array_new(3, std::mem::size_of::<u64>());
        let values = [u64::MAX, 7, 1 << 63];
        for (i, v) in values.iter().enumerate() {
            miri_rt_array_set(arr, i, v as *const u64 as *const u8);
        }
        miri_rt_array_set_elem_order_kind(arr, miri_runtime_core::element_order::BY_UNSIGNED_VALUE);
        miri_rt_array_sort(arr);

        assert_eq!(*(miri_rt_array_get(arr, 0) as *const u64), 7);
        assert_eq!(*(miri_rt_array_get(arr, 1) as *const u64), 1 << 63);
        assert_eq!(*(miri_rt_array_get(arr, 2) as *const u64), u64::MAX);

        miri_rt_array_free(arr);
    }
}

#[test]
fn test_array_clone_and_list_copy_keep_the_element_order() {
    unsafe {
        let arr = miri_rt_array_new(2, std::mem::size_of::<f64>());
        let values = [-1.5f64, -2.5];
        for (i, v) in values.iter().enumerate() {
            miri_rt_array_set(arr, i, v as *const f64 as *const u8);
        }
        miri_rt_array_set_elem_order_kind(arr, miri_runtime_core::element_order::BY_FLOAT_VALUE);

        let copy = miri_rt_array_clone(arr);
        miri_rt_array_sort(copy);
        assert_eq!(*(miri_rt_array_get(copy, 0) as *const f64), -2.5);

        let list = miri_rt_array_to_list(arr);
        miri_runtime_core::miri_rt_list_sort(list);
        assert_eq!(
            *(miri_runtime_core::miri_rt_list_get(list, 0) as *const f64),
            -2.5
        );

        miri_runtime_core::miri_rt_list_free(list);
        miri_rt_array_free(copy);
        miri_rt_array_free(arr);
    }
}

fn rc_slot(arr: *mut MiriArray) -> *mut usize {
    unsafe { (arr as *mut u8).sub(miri_runtime_core::rc::RC_HEADER_SIZE) as *mut usize }
}

fn i32_array(values: &[i32]) -> *mut MiriArray {
    unsafe {
        let arr = miri_rt_array_new(values.len(), std::mem::size_of::<i32>());
        for (i, v) in values.iter().enumerate() {
            miri_rt_array_set(arr, i, v as *const i32 as *const u8);
        }
        arr
    }
}

#[test]
fn test_array_cow_null_returns_null() {
    unsafe {
        assert!(miri_rt_array_cow(std::ptr::null_mut()).is_null());
    }
}

#[test]
fn test_array_cow_unique_returns_same_pointer() {
    unsafe {
        let arr = i32_array(&[1, 2, 3]);
        let cowed = miri_rt_array_cow(arr);
        assert_eq!(cowed, arr, "RC=1 → no copy, same pointer");
        assert_eq!(*rc_slot(arr), 1, "RC unchanged");
        miri_rt_array_free(arr);
    }
}

#[test]
fn test_array_cow_shared_copies_and_decrefs() {
    unsafe {
        let arr = i32_array(&[10, 20, 30]);
        *rc_slot(arr) = 2;

        let cowed = miri_rt_array_cow(arr);
        assert_ne!(cowed, arr, "RC>1 → fresh pointer");
        assert_eq!(*rc_slot(arr), 1, "old RC decremented");
        assert_eq!(*rc_slot(cowed), 1);
        assert_eq!(miri_rt_array_len(cowed), 3);
        assert_eq!(*(miri_rt_array_get(cowed, 2) as *const i32), 30);

        miri_rt_array_free(arr);
        miri_rt_array_free(cowed);
    }
}

/// An immortal array is shared by every reader for the whole run, so it is
/// never handed out for writing: a copy is, and the original is left alone.
#[test]
fn test_array_cow_immortal_copies_and_leaves_the_original() {
    unsafe {
        let arr = i32_array(&[4, 5, 6]);
        let immortal = (-1isize) as usize;
        *rc_slot(arr) = immortal;

        let cowed = miri_rt_array_cow(arr);
        assert_ne!(cowed, arr, "immortal RC → fresh pointer");
        assert_eq!(*rc_slot(arr), immortal, "immortal RC unchanged");
        assert_eq!(*(miri_rt_array_get(cowed, 0) as *const i32), 4);

        *rc_slot(arr) = 1;
        miri_rt_array_free(arr);
        miri_rt_array_free(cowed);
    }
}

/// Pointer width of the host the runtime tests run on.
const HOST_WORD: u32 = std::mem::size_of::<usize>() as u32;

/// An array laid out the way compiled code places a constant table: the
/// object [`array_table_header`] builds, its data word pointing at `elements`
/// and each callback word holding the function given. Both blocks are leaked,
/// as static data lives for the whole run.
///
/// [`array_table_header`]: miri_runtime_core::abi_layout::array_table_header
fn constant_table(
    header: Vec<u8>,
    elements: Vec<u64>,
    callbacks: [(usize, usize); 3],
) -> *mut MiriArray {
    use miri_runtime_core::abi_layout::{object_word_offset, ARRAY_DATA};
    let words = header.len() / HOST_WORD as usize;
    let object: &mut [usize] = Box::leak(vec![0usize; words].into_boxed_slice());
    let data = Box::leak(elements.into_boxed_slice()).as_mut_ptr() as usize;
    unsafe {
        let base = object.as_mut_ptr() as *mut u8;
        std::ptr::copy_nonoverlapping(header.as_ptr(), base, header.len());
        let place = |word: usize, value: usize| {
            (base.add(object_word_offset(word, HOST_WORD)) as *mut usize).write(value)
        };
        place(ARRAY_DATA, data);
        callbacks
            .into_iter()
            .for_each(|(word, value)| place(word, value));
        base.add(object_word_offset(0, HOST_WORD)) as *mut MiriArray
    }
}

/// A constant table of numbers reads through the runtime like any array, is
/// never written: a write gets a copy, sorted by the order kind the table
/// carries, and every retain and release leaves the table's count alone.
#[test]
fn test_constant_table_reads_and_copies_without_touching_its_count() {
    use miri_runtime_core::abi_layout::{
        array_table_header, immortal_count, ARRAY_CLONE, ARRAY_DROP, ARRAY_ORDER_COMPARE,
        BY_UNSIGNED_VALUE,
    };
    let header = array_table_header(3, 8, BY_UNSIGNED_VALUE as u64, HOST_WORD);
    let table = constant_table(
        header,
        vec![u64::MAX, 7, 1 << 63],
        [(ARRAY_DROP, 0), (ARRAY_CLONE, 0), (ARRAY_ORDER_COMPARE, 0)],
    );
    let immortal = immortal_count(HOST_WORD * 8) as usize;
    unsafe {
        assert_eq!(*rc_slot(table), immortal);
        assert_eq!(miri_rt_array_len(table), 3);
        assert_eq!(*(miri_rt_array_get(table, 1) as *const u64), 7);

        miri_runtime_core::rc::incref(table as *mut u8);
        run_on_slot(miri_rt_array_decref_element, table);
        assert_eq!(*rc_slot(table), immortal, "retain and release skip it");

        let copy = miri_rt_array_cow(table);
        assert_ne!(copy, table, "a write gets a fresh array");
        assert_eq!(*rc_slot(table), immortal, "the table keeps its count");
        assert_eq!(*rc_slot(copy), 1);
        miri_rt_array_sort(copy);
        let sorted: Vec<u64> = (0..3)
            .map(|i| *(miri_rt_array_get(copy, i) as *const u64))
            .collect();
        assert_eq!(sorted, [7, 1 << 63, u64::MAX], "sorted as unsigned");
        assert_eq!(*(miri_rt_array_get(table, 0) as *const u64), u64::MAX);
        miri_rt_array_free(copy);
    }
}

static TABLE_CLONES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Retains the inner array the slot refers to for the copy that takes it,
/// counting the call.
unsafe extern "C" fn counting_array_clone(slot: *mut u8) {
    TABLE_CLONES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    miri_runtime_core::rc::incref(*(slot as *const *mut u8));
}

/// Orders two inner arrays by their length.
unsafe extern "C" fn compare_by_length(left: *const u8, right: *const u8) -> isize {
    miri_rt_array_len(left as *const MiriArray) as isize
        - miri_rt_array_len(right as *const MiriArray) as isize
}

/// A constant table of counted elements hands its drop, clone and compare
/// callbacks to the copy a write makes: the copy clones each element through
/// the table's clone, sorts through its compare and releases through its drop.
#[test]
fn test_constant_table_copy_carries_its_element_callbacks() {
    use miri_runtime_core::abi_layout::{
        array_table_header, immortal_count, ARRAY_CLONE, ARRAY_DROP, ARRAY_ORDER_COMPARE,
        BY_SIGNED_VALUE,
    };
    use std::sync::atomic::Ordering;
    unsafe {
        let long = miri_rt_array_new(2, 8);
        let short = miri_rt_array_new(1, 8);
        let header = array_table_header(2, HOST_WORD as u64, BY_SIGNED_VALUE as u64, HOST_WORD);
        let table = constant_table(
            header,
            vec![long as u64, short as u64],
            [
                (
                    ARRAY_DROP,
                    miri_rt_array_decref_element as *const () as usize,
                ),
                (ARRAY_CLONE, counting_array_clone as *const () as usize),
                (ARRAY_ORDER_COMPARE, compare_by_length as *const () as usize),
            ],
        );
        TABLE_CLONES.store(0, Ordering::SeqCst);

        let copy = miri_rt_array_cow(table);
        assert_eq!(
            TABLE_CLONES.load(Ordering::SeqCst),
            2,
            "cloned through the table's clone"
        );
        assert_eq!((*rc_slot(long), *rc_slot(short)), (2, 2));
        assert_eq!(*rc_slot(table), immortal_count(HOST_WORD * 8) as usize);

        miri_rt_array_sort(copy);
        assert_eq!(
            *(miri_rt_array_get(copy, 0) as *const *mut MiriArray),
            short
        );
        assert_eq!(
            *(miri_rt_array_get(table, 0) as *const *mut MiriArray),
            long
        );

        miri_rt_array_free(copy);
        assert_eq!(
            (*rc_slot(long), *rc_slot(short)),
            (1, 1),
            "released through its drop"
        );

        miri_rt_array_free(long);
        miri_rt_array_free(short);
    }
}
