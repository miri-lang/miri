// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! FFI ABI test suite.
//!
//! Verifies that each `miri_rt_*` and `miri_alloc*` symbol is correctly exported
//! from the runtime library at the crate root, with the expected C ABI signature.
//! Functions are imported via their canonical crate-root paths to verify that the
//! `pub use {module}::ffi::*` re-exports in lib.rs are all wired correctly.
//!
//! The purpose is to confirm: (1) every symbol is accessible, (2) signatures
//! match what the compiler expects, and (3) basic runtime behaviour is correct.

// Alloc
use miri_runtime_core::{miri_alloc, miri_alloc_zeroed, miri_free, miri_realloc};

// Array
use miri_runtime_core::{
    miri_rt_array_clone, miri_rt_array_data, miri_rt_array_decref_element, miri_rt_array_fill,
    miri_rt_array_free, miri_rt_array_get, miri_rt_array_get_mut, miri_rt_array_len,
    miri_rt_array_new, miri_rt_array_set, miri_rt_array_set_elem_drop_fn, miri_rt_array_set_val,
    miri_rt_array_slice, miri_rt_array_sort, miri_rt_array_to_list,
};

// List
use miri_runtime_core::{
    miri_rt_list_capacity, miri_rt_list_clear, miri_rt_list_clone, miri_rt_list_clone_element,
    miri_rt_list_decref_element, miri_rt_list_first, miri_rt_list_free, miri_rt_list_get,
    miri_rt_list_get_mut, miri_rt_list_insert, miri_rt_list_is_empty, miri_rt_list_last,
    miri_rt_list_len, miri_rt_list_new, miri_rt_list_new_from_managed_array,
    miri_rt_list_new_from_raw, miri_rt_list_pop, miri_rt_list_push, miri_rt_list_remove,
    miri_rt_list_reverse, miri_rt_list_set, miri_rt_list_set_elem_drop_fn, miri_rt_list_sort,
    miri_rt_list_with_capacity,
};

// Set
use miri_runtime_core::{
    miri_rt_set_add, miri_rt_set_clear, miri_rt_set_clone_element, miri_rt_set_contains,
    miri_rt_set_decref_element, miri_rt_set_element_at, miri_rt_set_free, miri_rt_set_is_empty,
    miri_rt_set_len, miri_rt_set_new, miri_rt_set_remove, miri_rt_set_set_elem_drop_fn,
};

// Map
use miri_runtime_core::{
    miri_rt_map_clear, miri_rt_map_clone_element, miri_rt_map_contains_key,
    miri_rt_map_decref_element, miri_rt_map_free, miri_rt_map_get, miri_rt_map_get_checked,
    miri_rt_map_is_empty, miri_rt_map_key_at, miri_rt_map_len, miri_rt_map_new,
    miri_rt_map_put_back, miri_rt_map_remove, miri_rt_map_set, miri_rt_map_set_key_drop_fn,
    miri_rt_map_set_val_drop_fn, miri_rt_map_value_at,
};

// String
use miri_runtime_core::{
    miri_rt_bool_to_string, miri_rt_float_to_string, miri_rt_int_to_string, miri_rt_string_char_at,
    miri_rt_string_char_count, miri_rt_string_clone, miri_rt_string_concat,
    miri_rt_string_contains, miri_rt_string_data, miri_rt_string_decref_element,
    miri_rt_string_ends_with, miri_rt_string_equals, miri_rt_string_free, miri_rt_string_from_raw,
    miri_rt_string_is_empty, miri_rt_string_len, miri_rt_string_new, miri_rt_string_repeat,
    miri_rt_string_replace, miri_rt_string_starts_with, miri_rt_string_substring,
    miri_rt_string_to_lower, miri_rt_string_to_upper, miri_rt_string_trim, miri_rt_string_trim_end,
    miri_rt_string_trim_start,
};

// IO
use miri_runtime_core::{
    miri_rt_eprint, miri_rt_eprintln, miri_rt_get_line_end, miri_rt_print, miri_rt_println,
};

// Time
use miri_runtime_core::{miri_rt_nanotime, miri_rt_sleep_nanos};

// Tests

#[test]
fn test_alloc_ffi_abi() {
    unsafe {
        let ptr = miri_alloc(64, 8);
        assert!(!ptr.is_null());
        let ptr2 = miri_realloc(ptr, 64, 8, 128);
        assert!(!ptr2.is_null());
        miri_free(ptr2, 128, 8);

        let z = miri_alloc_zeroed(16, 8);
        assert!(!z.is_null());
        for i in 0..16 {
            assert_eq!(*z.add(i), 0);
        }
        miri_free(z, 16, 8);

        // Zero-size returns null
        assert!(miri_alloc(0, 8).is_null());
        // Null free is a no-op
        miri_free(std::ptr::null_mut(), 8, 8);
    }
}

#[test]
fn test_array_ffi_abi() {
    unsafe {
        let arr = miri_rt_array_new(4, 8);
        assert!(!arr.is_null());
        assert_eq!(miri_rt_array_len(arr), 4);

        let val: usize = 42;
        assert_eq!(
            miri_rt_array_set(arr, 0, &val as *const usize as *const u8),
            1
        );
        let p = miri_rt_array_get(arr, 0);
        assert!(!p.is_null());
        assert_eq!(*(p as *const usize), 42);

        let p_mut = miri_rt_array_get_mut(arr, 1);
        assert!(!p_mut.is_null());

        let value: usize = 99;
        let at = |v: &usize| v as *const usize as *const u8;
        assert_eq!(miri_rt_array_set_val(arr, 2, at(&value), 8), 1);

        let data = miri_rt_array_data(arr);
        assert!(!data.is_null());

        let cloned = miri_rt_array_clone(arr);
        assert!(!cloned.is_null());
        assert_eq!(miri_rt_array_len(cloned), 4);
        miri_rt_array_free(cloned);

        let list = miri_rt_array_to_list(arr);
        assert!(!list.is_null());
        assert_eq!(miri_rt_list_len(list), 4);
        miri_rt_list_free(list);

        let sliced_list = miri_rt_array_slice(arr, 0, 2);
        assert!(!sliced_list.is_null());
        assert_eq!(miri_rt_list_len(sliced_list), 2);
        miri_rt_list_free(sliced_list);

        let null_slice = miri_rt_array_slice(std::ptr::null(), 0, 2);
        assert!(!null_slice.is_null());
        assert_eq!(miri_rt_list_len(null_slice), 0);
        miri_rt_list_free(null_slice);

        miri_rt_array_sort(arr);
        miri_rt_array_fill(arr, &val as *const usize as *const u8);

        miri_rt_array_free(arr);

        // miri_rt_array_set_elem_drop_fn: null-safe and callable
        miri_rt_array_set_elem_drop_fn(std::ptr::null_mut(), 0);
        let arr2 = miri_rt_array_new(2, 8);
        miri_rt_array_set_elem_drop_fn(arr2, 0);
        miri_rt_array_free(arr2);

        // miri_rt_array_decref_element takes a slot's address: no slot, no-op
        miri_rt_array_decref_element(std::ptr::null_mut());

        // Null safety
        assert_eq!(miri_rt_array_len(std::ptr::null()), 0);
        miri_rt_array_free(std::ptr::null_mut());
    }
}

/// Compiled code checks an inline collection's slot size before indexing it,
/// reading the field straight out of the runtime header: the third word of a
/// `MiriArray` and the fourth of a `MiriList`.
#[test]
fn test_slot_size_sits_where_compiled_code_reads_it() {
    unsafe {
        let array = miri_rt_array_new(2, 16);
        assert_eq!(*(array as *const usize).add(2), 16);
        miri_rt_array_free(array);

        let list = miri_rt_list_new(16);
        assert_eq!(*(list as *const usize).add(3), 16);
        miri_rt_list_free(list);
    }
}

/// The width of a value word, the payload every word-sized test element has.
const W: usize = std::mem::size_of::<usize>();

/// Compiled code reads a list's data pointer, length and capacity straight
/// out of its header, at words 0, 1 and 2 (`HEADER_DATA`, `HEADER_LEN` and
/// `LIST_CAPACITY` in the Cranelift backend's collection header module).
#[test]
fn test_list_header_words_sit_where_compiled_code_reads_them() {
    let word = |v: &usize| v as *const usize as *const u8;
    unsafe {
        let list = miri_rt_list_new(W);
        for value in [10usize, 20, 30] {
            miri_rt_list_push(list, word(&value), W);
        }
        let header = list as *const usize;
        assert_eq!(*header as *const u8, miri_rt_list_get(list, 0));
        assert_eq!(*header.add(1), miri_rt_list_len(list));
        assert_eq!(*header.add(2), miri_rt_list_capacity(list));
        miri_rt_list_free(list);
    }
}

/// Compiled code reads an array's data pointer and length at words 0 and 1
/// (`HEADER_DATA` and `HEADER_LEN`), and the GPU launch hands the same two
/// words to the device.
#[test]
fn test_array_header_words_sit_where_compiled_code_reads_them() {
    unsafe {
        let array = miri_rt_array_new(3, W);
        let header = array as *const usize;
        assert_eq!(*header as *const u8, miri_rt_array_data(array));
        assert_eq!(*header.add(1), miri_rt_array_len(array));
        assert_eq!(*header.add(1), 3);
        miri_rt_array_free(array);
    }
}

/// Compiled code reads a map's length at word 3, after the state, key and
/// value pointers (`translate_len` in the Cranelift backend).
#[test]
fn test_map_length_sits_where_compiled_code_reads_it() {
    let word = |v: &usize| v as *const usize as *const u8;
    unsafe {
        let map = miri_rt_map_new(W, W, 0);
        miri_rt_map_set(map, word(&1), W, word(&100), W);
        miri_rt_map_set(map, word(&2), W, word(&200), W);
        assert_eq!(*(map as *const usize).add(3), miri_rt_map_len(map));
        assert_eq!(miri_rt_map_len(map), 2);
        miri_rt_map_free(map);
    }
}

/// Compiled code reads a set's length at word 1, after its data pointer
/// (`translate_len` in the Cranelift backend).
#[test]
fn test_set_length_sits_where_compiled_code_reads_it() {
    let word = |v: &usize| v as *const usize as *const u8;
    unsafe {
        let set = miri_rt_set_new(W);
        miri_rt_set_add(set, word(&10), W);
        miri_rt_set_add(set, word(&20), W);
        assert_eq!(*(set as *const usize).add(1), miri_rt_set_len(set));
        assert_eq!(miri_rt_set_len(set), 2);
        miri_rt_set_free(set);
    }
}

/// Compiled code finds a value's reference count one word before its payload,
/// and inlines the immortality test as "the count is negative".
#[test]
fn test_reference_count_sits_one_word_before_the_payload() {
    assert_eq!(miri_runtime_core::rc::RC_HEADER_SIZE, W);
    use miri_runtime_core::rc::{alloc_with_rc, free_with_rc, incref, miri_rt_rc_is_shared};
    unsafe {
        let payload = alloc_with_rc(W);
        assert_eq!(*(payload as *const isize).sub(1), 1);
        incref(payload);
        assert_eq!(*(payload as *const isize).sub(1), 2);
        assert!(miri_rt_rc_is_shared(payload));
        *(payload as *mut isize).sub(1) = 1;
        free_with_rc(payload, W);
    }
}

/// Compiled code skips the heap guard's report when the tracking state reads
/// 1 (`rt::TRACKING_STATE_OFF` in the compiler's runtime symbol table).
#[test]
fn test_tracking_states_are_the_values_compiled_code_compares() {
    use miri_runtime_core::guard::{TRACKING_OFF, TRACKING_ON, TRACKING_UNSET};
    assert_eq!(TRACKING_UNSET, 0);
    assert_eq!(TRACKING_OFF, 1);
    assert_eq!(TRACKING_ON, 2);
}

/// Compiled code states a set's or a map's element identity as a word whose
/// low eight bits name the rule (`predicates.rs` in the Cranelift backend);
/// the rule numbers and the optional depth it can state are pinned here.
#[test]
fn test_element_kinds_are_the_values_compiled_code_states() {
    use miri_runtime_core::element_identity::{
        BY_BYTES, BY_F16_VALUE, BY_F32_VALUE, BY_F64_VALUE, BY_STRING_CONTENT, MAX_OPTIONAL_DEPTH,
    };
    assert_eq!(BY_BYTES, 0);
    assert_eq!(BY_STRING_CONTENT, 1);
    assert_eq!(BY_F16_VALUE, 2);
    assert_eq!(BY_F32_VALUE, 3);
    assert_eq!(BY_F64_VALUE, 4);
    assert_eq!(MAX_OPTIONAL_DEPTH, 255);
}

/// Compiled code reads a string's length one word in, and writes each string
/// literal as `[RC][data][len][capacity][ascii]` with the rest of the ascii
/// word zeroed (`build_miri_string_struct_bytes` in the Cranelift backend,
/// whose test pins the same offsets). The storage kind and the block's inline
/// room sit in that zeroed rest, so a literal reads as unowned with no room.
#[test]
fn test_string_header_sits_where_compiled_code_reads_and_writes_it() {
    use miri_runtime_core::string::{MiriString, StringStorage};
    use std::mem::{offset_of, size_of};

    assert_eq!(offset_of!(MiriString, data), 0);
    assert_eq!(offset_of!(MiriString, len), W);
    assert_eq!(offset_of!(MiriString, capacity), 2 * W);
    assert_eq!(offset_of!(MiriString, ascii), 3 * W);
    assert_eq!(offset_of!(MiriString, storage), 3 * W + 1);
    assert_eq!(offset_of!(MiriString, block_room), 3 * W + 2);
    assert_eq!(size_of::<MiriString>(), 4 * W);
    assert_eq!(StringStorage::Unowned as u8, 0);
    assert_eq!(StringStorage::Heap as u8, 1);
    assert_eq!(StringStorage::Inline as u8, 2);
}

#[test]
fn test_list_element_ffi_abi() {
    unsafe {
        let list = miri_rt_list_new(8);
        let (first, second) = ([1.0f32, 2.0], [3.0f32, 4.0]);
        miri_rt_list_push(list, second.as_ptr() as *const u8, 8);
        assert_eq!(
            miri_rt_list_insert(list, 0, first.as_ptr() as *const u8, 8),
            1
        );
        assert_eq!(miri_rt_list_len(list), 2);
        assert_eq!(*(miri_rt_list_get(list, 0) as *const f32).add(1), 2.0);
        assert_eq!(*(miri_rt_list_get(list, 1) as *const f32), 3.0);

        miri_rt_list_push(std::ptr::null_mut(), first.as_ptr() as *const u8, 8);
        miri_rt_list_push(list, std::ptr::null(), 8);
        assert_eq!(miri_rt_list_len(list), 2);
        miri_rt_list_free(list);
    }
}

#[test]
fn test_list_ffi_abi() {
    unsafe {
        let list = miri_rt_list_new(8);
        assert!(!list.is_null());
        assert_eq!(miri_rt_list_len(list), 0);
        let word = |v: &usize| v as *const usize as *const u8;
        assert_eq!(miri_rt_list_is_empty(list), 1);

        miri_rt_list_push(list, word(&10), W);
        miri_rt_list_push(list, word(&20), W);
        miri_rt_list_push(list, word(&30), W);
        assert_eq!(miri_rt_list_len(list), 3);
        let cap = miri_rt_list_capacity(list);
        assert!(cap >= 3);

        let p = miri_rt_list_get(list, 0);
        assert!(!p.is_null());
        assert_eq!(*(p as *const usize), 10);

        let pm = miri_rt_list_get_mut(list, 1);
        assert!(!pm.is_null());

        assert_eq!(miri_rt_list_set(list, 1, word(&99), W), 1);
        assert_eq!(miri_rt_list_insert(list, 1, word(&55), W), 1);
        assert_eq!(miri_rt_list_len(list), 4);
        assert_eq!(miri_rt_list_remove(list, 1), 1);
        assert_eq!(miri_rt_list_len(list), 3);

        let first = miri_rt_list_first(list);
        assert!(!first.is_null());
        let last = miri_rt_list_last(list);
        assert!(!last.is_null());

        let cloned = miri_rt_list_clone(list);
        assert!(!cloned.is_null());
        assert_eq!(miri_rt_list_len(cloned), miri_rt_list_len(list));
        miri_rt_list_free(cloned);

        miri_rt_list_sort(list);
        miri_rt_list_reverse(list);

        miri_rt_list_set_elem_drop_fn(list, 0);

        // the element functions take a slot's address: no slot, no-op
        miri_rt_list_decref_element(std::ptr::null_mut());
        miri_rt_list_clone_element(std::ptr::null_mut());

        assert_eq!(miri_rt_list_pop(list), 1);
        miri_rt_list_clear(list);
        assert_eq!(miri_rt_list_len(list), 0);

        miri_rt_list_free(list);

        // with_capacity
        let list2 = miri_rt_list_with_capacity(8, 16);
        assert!(!list2.is_null());
        miri_rt_list_free(list2);

        // new_from_raw with null array
        let list3 = miri_rt_list_new_from_raw(std::ptr::null_mut(), 0, 8);
        assert!(!list3.is_null());
        miri_rt_list_free(list3);

        // new_from_managed_array with null array
        let list4 = miri_rt_list_new_from_managed_array(std::ptr::null_mut(), 0, 8);
        assert!(!list4.is_null());
        miri_rt_list_free(list4);

        // Null safety
        assert_eq!(miri_rt_list_len(std::ptr::null()), 0);
        miri_rt_list_free(std::ptr::null_mut());
    }
}

#[test]
fn test_set_ffi_abi() {
    unsafe {
        let set = miri_rt_set_new(8);
        assert!(!set.is_null());
        assert_eq!(miri_rt_set_len(set), 0);
        assert_eq!(miri_rt_set_is_empty(set), 1);

        // The element travels by the address of its bytes: the entry points copy
        // elem_size bytes from there, which is how an element wider than a value
        // word reaches the set whole.
        let word = |v: &usize| v as *const usize as *const u8;
        assert_eq!(miri_rt_set_add(set, word(&10), W), 1);
        assert_eq!(miri_rt_set_add(set, word(&20), W), 1);
        assert_eq!(miri_rt_set_add(set, word(&10), W), 0); // duplicate
        assert_eq!(miri_rt_set_len(set), 2);

        assert_eq!(miri_rt_set_contains(set, word(&10), W), 1);
        assert_eq!(miri_rt_set_contains(set, word(&99), W), 0);

        let mut elem = 0usize;
        miri_rt_set_element_at(set, 0, &mut elem as *mut usize as *mut u8, W);
        assert!(elem == 10 || elem == 20);

        assert_eq!(miri_rt_set_remove(set, word(&10), W), 1);
        assert_eq!(miri_rt_set_len(set), 1);

        miri_rt_set_clear(set);
        assert_eq!(miri_rt_set_len(set), 0);

        miri_rt_set_free(set);

        // Null safety
        assert_eq!(miri_rt_set_len(std::ptr::null()), 0);
        miri_rt_set_free(std::ptr::null_mut());

        // miri_rt_set_set_elem_drop_fn: null-safe and callable
        miri_rt_set_set_elem_drop_fn(std::ptr::null_mut(), 0); // must not crash
        let set2 = miri_rt_set_new(8);
        miri_rt_set_set_elem_drop_fn(set2, 0);
        miri_rt_set_free(set2);

        // the element functions take a slot's address: no slot, no-op
        miri_rt_set_decref_element(std::ptr::null_mut());
        miri_rt_set_clone_element(std::ptr::null_mut());
    }
}

#[test]
fn test_map_ffi_abi() {
    unsafe {
        let map = miri_rt_map_new(8, 8, 0);
        assert!(!map.is_null());
        assert_eq!(miri_rt_map_len(map), 0);
        assert_eq!(miri_rt_map_is_empty(map), 1);

        // Key and value each travel by the address of their bytes, for the
        // reason the set test gives.
        let word = |v: &usize| v as *const usize as *const u8;
        miri_rt_map_set(map, word(&1), W, word(&100), W);
        miri_rt_map_set(map, word(&2), W, word(&200), W);
        assert_eq!(miri_rt_map_len(map), 2);

        // Every lookup hands its result to storage the caller names.
        let read = |f: &dyn Fn(*mut u8)| {
            let mut out = usize::MAX;
            f(&mut out as *mut usize as *mut u8);
            out
        };
        assert_eq!(read(&|out| miri_rt_map_get(map, word(&1), W, out, W)), 100);
        assert_eq!(read(&|out| miri_rt_map_get(map, word(&99), W, out, W)), 0); // not found

        assert_eq!(
            read(&|out| miri_rt_map_get_checked(map, word(&2), W, out, W)),
            200
        );
        miri_rt_map_put_back(map, word(&2), W, word(&201), W);
        assert_eq!(read(&|out| miri_rt_map_get(map, word(&2), W, out, W)), 201);
        miri_rt_map_put_back(map, word(&2), W, word(&200), W);

        assert_eq!(miri_rt_map_contains_key(map, word(&1), W), 1);
        assert_eq!(miri_rt_map_contains_key(map, word(&99), W), 0);

        let k = read(&|out| miri_rt_map_key_at(map, 0, out, W));
        assert!(k == 1 || k == 2);
        let v = read(&|out| miri_rt_map_value_at(map, 0, out, W));
        assert!(v == 100 || v == 200);

        miri_rt_map_set_val_drop_fn(map, 0);
        miri_rt_map_set_key_drop_fn(map, 0);

        assert_eq!(miri_rt_map_remove(map, word(&1), W), 1);
        assert_eq!(miri_rt_map_len(map), 1);

        miri_rt_map_clear(map);
        assert_eq!(miri_rt_map_len(map), 0);

        miri_rt_map_free(map);

        // Null safety
        assert_eq!(miri_rt_map_len(std::ptr::null()), 0);
        miri_rt_map_free(std::ptr::null_mut());

        // the element functions take a slot's address: no slot, no-op
        miri_rt_map_decref_element(std::ptr::null_mut());
        miri_rt_map_clone_element(std::ptr::null_mut());
    }
}

#[test]
fn test_string_ffi_abi() {
    unsafe {
        let s = miri_rt_string_new();
        assert!(!s.is_null());
        assert_eq!(miri_rt_string_len(s), 0);
        assert_eq!(miri_rt_string_char_count(s), 0);
        assert_eq!(miri_rt_string_is_empty(s), 1);
        miri_rt_string_free(s);

        let hello = b"hello";
        let s2 = miri_rt_string_from_raw(hello.as_ptr(), hello.len());
        assert!(!s2.is_null());
        assert_eq!(miri_rt_string_len(s2), 5);
        assert_eq!(miri_rt_string_is_empty(s2), 0);
        assert_eq!(miri_rt_string_char_count(s2), 5);

        let data_ptr = miri_rt_string_data(s2);
        assert!(!data_ptr.is_null());

        let world = b"world";
        let s3 = miri_rt_string_from_raw(world.as_ptr(), world.len());

        let cat = miri_rt_string_concat(s2, s3);
        assert!(!cat.is_null());
        assert_eq!(miri_rt_string_len(cat), 10);
        miri_rt_string_free(cat);

        let cloned = miri_rt_string_clone(s2);
        assert!(!cloned.is_null());
        assert_eq!(miri_rt_string_equals(s2, cloned), 1);
        miri_rt_string_free(cloned);

        assert_eq!(miri_rt_string_equals(s2, s3), 0);
        assert_eq!(miri_rt_string_contains(s2, s2), 1);
        assert_eq!(miri_rt_string_starts_with(s2, s2), 1);
        assert_eq!(miri_rt_string_ends_with(s2, s2), 1);

        let upper = miri_rt_string_to_upper(s2);
        assert!(!upper.is_null());
        miri_rt_string_free(upper);

        let lower = miri_rt_string_to_lower(s2);
        assert!(!lower.is_null());
        miri_rt_string_free(lower);

        let trimmed = miri_rt_string_trim(s2);
        assert!(!trimmed.is_null());
        miri_rt_string_free(trimmed);

        let ts = miri_rt_string_trim_start(s2);
        assert!(!ts.is_null());
        miri_rt_string_free(ts);

        let te = miri_rt_string_trim_end(s2);
        assert!(!te.is_null());
        miri_rt_string_free(te);

        let replaced = miri_rt_string_replace(s2, s2, s3);
        assert!(!replaced.is_null());
        miri_rt_string_free(replaced);

        let sub = miri_rt_string_substring(s2, 0, 3);
        assert!(!sub.is_null());
        miri_rt_string_free(sub);

        let ch = miri_rt_string_char_at(s2, 0);
        assert!(!ch.is_null());
        miri_rt_string_free(ch);

        let rep = miri_rt_string_repeat(s2, 2);
        assert!(!rep.is_null());
        assert_eq!(miri_rt_string_len(rep), 10);
        miri_rt_string_free(rep);

        miri_rt_string_free(s2);
        miri_rt_string_free(s3);

        let int_s = miri_rt_int_to_string(42);
        assert!(!int_s.is_null());
        miri_rt_string_free(int_s);

        let float_s = miri_rt_float_to_string(3.25);
        assert!(!float_s.is_null());
        miri_rt_string_free(float_s);

        let bool_s = miri_rt_bool_to_string(1);
        assert!(!bool_s.is_null());
        miri_rt_string_free(bool_s);

        // miri_rt_string_decref_element takes a slot's address: no slot, no-op
        miri_rt_string_decref_element(std::ptr::null_mut());

        // Null safety
        assert_eq!(miri_rt_string_len(std::ptr::null()), 0);
        miri_rt_string_free(std::ptr::null_mut());
    }
}

#[test]
fn test_io_ffi_abi() {
    unsafe {
        // get_line_end links and returns a non-null string
        let le = miri_rt_get_line_end();
        assert!(!le.is_null());
        miri_rt_string_free(le);

        // print/println/eprint/eprintln: just verify they link and don't crash on null.
        miri_rt_print(std::ptr::null());
        miri_rt_println(std::ptr::null());
        miri_rt_eprint(std::ptr::null());
        miri_rt_eprintln(std::ptr::null());
    }
}

#[test]
fn test_time_ffi_abi() {
    // Call twice to verify the value is monotonically non-decreasing.
    let t1 = miri_rt_nanotime();
    let t2 = miri_rt_nanotime();
    assert!(t2 >= t1, "nanotime must be non-decreasing");

    // Verify sleep with zero returns promptly without panicking.
    miri_rt_sleep_nanos(0);

    // Verify sleep with negative value returns promptly without panicking.
    miri_rt_sleep_nanos(-1000);

    // Verify sleep with positive value can be called and returns.
    let before = miri_rt_nanotime();
    miri_rt_sleep_nanos(10_000_000); // 10 milliseconds
    let after = miri_rt_nanotime();

    // Verify that time advanced after sleep (allowing for timer granularity).
    assert!(after >= before, "time should advance after sleep");
}
