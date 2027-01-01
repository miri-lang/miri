// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Fixed-size array implementation for Miri runtime.
//!
//! Unlike `MiriList`, a `MiriArray` has a fixed element count determined at
//! creation time. The backing buffer is allocated once and never grows.
//! All elements are zeroed at creation.
//!
//! Memory layout (allocated by FFI functions):
//! `[RC][data|elem_count|elem_size]` — the pointer returned to the compiler
//! points past the RC header, so field offsets are unchanged.

use std::alloc::{alloc_zeroed, dealloc, Layout};

use crate::element_callbacks::ElementCallbacks;
use crate::element_order::ElementOrder;
use crate::rc::{alloc_with_rc, free_with_rc};

/// A type-erased fixed-size array.
///
/// Stores elements as contiguous bytes. The element count is fixed at
/// creation and never changes.
///
/// Memory layout matches what Miri expects:
/// - `data`: Pointer to element storage
/// - `elem_count`: Number of elements (fixed at creation)
/// - `elem_size`: Size of each element in bytes
/// - `elem_callbacks`: The functions an element is released and copied through,
///   each handed the address of a slot; none for plain elements. See
///   [`crate::element_callbacks`].
/// - `elem_order`: How `miri_rt_array_sort` orders two elements: by reading their
///   bytes as a signed, unsigned or float value, or through a comparator
///   registered for element types whose bytes are a reference rather than a
///   value, which have no order of their own to read.
#[repr(C)]
pub struct MiriArray {
    data: *mut u8,
    elem_count: usize,
    elem_size: usize,
    elem_callbacks: ElementCallbacks,
    elem_order: ElementOrder,
}

// Compiled code reads an array's header, and lays out a constant one, at the
// words `abi_layout` names; the header is exactly those words.
const _: () = {
    use crate::abi_layout::{
        ARRAY_CLONE, ARRAY_DATA, ARRAY_DROP, ARRAY_HEADER_WORDS, ARRAY_LEN, ARRAY_ORDER_COMPARE,
        ARRAY_ORDER_KIND, ARRAY_SLOT_SIZE,
    };
    use crate::element_callbacks::{CLONE_FN_OFFSET, DROP_FN_OFFSET};
    use crate::element_order::{COMPARE_FN_OFFSET, KIND_OFFSET};
    use std::mem::offset_of;
    const WORD: usize = std::mem::size_of::<usize>();
    const CALLBACKS: usize = offset_of!(MiriArray, elem_callbacks);
    const ORDER: usize = offset_of!(MiriArray, elem_order);
    assert!(offset_of!(MiriArray, data) == ARRAY_DATA * WORD);
    assert!(offset_of!(MiriArray, elem_count) == ARRAY_LEN * WORD);
    assert!(offset_of!(MiriArray, elem_size) == ARRAY_SLOT_SIZE * WORD);
    assert!(CALLBACKS + DROP_FN_OFFSET == ARRAY_DROP * WORD);
    assert!(CALLBACKS + CLONE_FN_OFFSET == ARRAY_CLONE * WORD);
    assert!(ORDER + KIND_OFFSET == ARRAY_ORDER_KIND * WORD);
    assert!(ORDER + COMPARE_FN_OFFSET == ARRAY_ORDER_COMPARE * WORD);
    assert!(std::mem::size_of::<MiriArray>() == ARRAY_HEADER_WORDS * WORD);
};

const STRUCT_SIZE: usize = std::mem::size_of::<MiriArray>();

impl MiriArray {
    fn byte_len(&self) -> usize {
        self.elem_count
            .checked_mul(self.elem_size)
            .unwrap_or_else(|| std::process::abort())
    }

    /// Returns the raw data pointer.
    pub fn data_ptr(&self) -> *const u8 {
        self.data
    }

    /// Returns the number of elements.
    pub fn len(&self) -> usize {
        self.elem_count
    }

    /// Returns `true` if the array contains no elements.
    pub fn is_empty(&self) -> bool {
        self.elem_count == 0
    }

    /// Returns the size of each element in bytes.
    pub fn elem_size(&self) -> usize {
        self.elem_size
    }

    /// How this array orders its elements, for a copy that must sort alike.
    pub(crate) fn element_order(&self) -> ElementOrder {
        self.elem_order
    }

    /// How this array releases and copies its elements, for a container handed
    /// the same elements.
    pub(crate) fn element_callbacks(&self) -> ElementCallbacks {
        self.elem_callbacks
    }

    /// The address of the slot at `index`.
    ///
    /// # Safety
    /// `index` is less than `elem_count`.
    unsafe fn slot(&self, index: usize) -> *mut u8 {
        self.data.add(index * self.elem_size)
    }
}

// Drop impl is only used by Rust-side unit tests (which create MiriArray
// via Box::new). FFI allocations use alloc_with_rc and are freed manually.
impl Drop for MiriArray {
    fn drop(&mut self) {
        if !self.data.is_null() && self.elem_count > 0 && self.elem_size > 0 {
            if let Ok(layout) = Layout::from_size_align(self.byte_len(), 8) {
                unsafe {
                    crate::guard::guard_free_raw(self.data);
                    dealloc(self.data, layout);
                }
            }
        }
    }
}

/// Stable FFI interface for array operations.
pub mod ffi {
    use super::*;
    use crate::element_bytes::{require_fits_slot, with_slot_bytes};
    use crate::guard;
    use crate::list::MiriList;
    use std::ptr;

    /// The buffer of `elem_count` elements of `elem_size` bytes, zeroed, or null
    /// when either is zero, the size overflows or the system has no memory.
    ///
    /// It stays zeroed: an array exists at its full length from the start, so
    /// its drop, its comparison and its reads can see an element before
    /// compiled code stores one there.
    unsafe fn zeroed_element_buffer(elem_count: usize, elem_size: usize) -> *mut u8 {
        if elem_count == 0 || elem_size == 0 {
            return ptr::null_mut();
        }
        let Some(total) = elem_count.checked_mul(elem_size) else {
            return ptr::null_mut();
        };
        let Ok(layout) = Layout::from_size_align(total, 8) else {
            return ptr::null_mut();
        };
        let data = alloc_zeroed(layout);
        crate::guard::guard_alloc_raw(data, crate::guard::AllocKind::Buffer);
        crate::alloc_count::increment_buffer_count();
        data
    }

    /// Creates a new fixed-size array with the given element count and size.
    ///
    /// Allocates `[RC=1][MiriArray fields]`. All data elements are zeroed.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_array_new(
        elem_count: usize,
        elem_size: usize,
    ) -> *mut MiriArray {
        let payload = alloc_with_rc(STRUCT_SIZE);
        if payload.is_null() {
            return ptr::null_mut();
        }

        let arr = payload as *mut MiriArray;
        let data = zeroed_element_buffer(elem_count, elem_size);
        // The block may be one a released value left behind: every field is
        // written, never left to the allocator.
        arr.write(MiriArray {
            data,
            elem_count: if data.is_null() { 0 } else { elem_count },
            elem_size,
            elem_callbacks: ElementCallbacks::PLAIN,
            elem_order: ElementOrder::SIGNED,
        });
        arr
    }

    /// Frees the array and its backing storage.
    ///
    /// The pointer must have been returned by `miri_rt_array_new` (i.e., it
    /// points past the RC header).
    ///
    /// Every counted element is released before the buffer is freed.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_array_free(ptr: *mut MiriArray) {
        if ptr.is_null() {
            return;
        }
        // Free internal data buffer
        let arr = &*ptr;
        if !arr.data.is_null() && arr.elem_count > 0 && arr.elem_size > 0 {
            arr.elem_callbacks
                .drop_slots(arr.data, arr.elem_count, arr.elem_size);
            let layout = Layout::from_size_align(arr.byte_len(), 8)
                .unwrap_or_else(|_| std::process::abort());
            crate::guard::guard_free_raw(arr.data);
            dealloc(arr.data, layout);
        }
        // Free the [RC][struct] block
        free_with_rc(ptr as *mut u8, STRUCT_SIZE);
    }

    /// The drop function of an element that is an array: gives up the reference
    /// the slot at `slot` holds, and frees the array with its elements when it
    /// was the last. A null slot or reference releases nothing.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_array_decref_element(slot: *mut u8) {
        let array = crate::element_callbacks::reference_in_slot(slot);
        if crate::rc::decref(array) {
            miri_rt_array_free(array as *mut MiriArray);
        }
    }

    /// Sets the element drop function for an array.
    ///
    /// `fn_ptr` is an [`crate::element_callbacks::ElementDropFn`]: the array
    /// calls it with the address of every slot whose element it lets go of, when
    /// it is overwritten or the array is freed.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_array_set_elem_drop_fn(ptr: *mut MiriArray, fn_ptr: usize) {
        guard::guard_check(ptr as *mut u8);
        if !ptr.is_null() {
            (*ptr).elem_callbacks.set_drop_fn(fn_ptr);
        }
    }

    /// Sets the `elem_clone_fn` callback for this array.
    ///
    /// `fn_ptr` is an [`crate::element_callbacks::ElementCloneFn`]:
    /// `miri_rt_array_clone` calls it with the address of the slot it copied an
    /// element's bits to, instead of counting the reference there again.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_array_set_elem_clone_fn(ptr: *mut MiriArray, fn_ptr: usize) {
        guard::guard_check(ptr as *mut u8);
        if !ptr.is_null() {
            (*ptr).elem_callbacks.set_clone_fn(fn_ptr, "elements");
        }
    }

    /// Registers the comparator `miri_rt_array_sort` orders elements through.
    ///
    /// When non-zero, `fn_ptr` is an
    /// [`crate::element_order::ElementCompareFn`] called with the values two
    /// slots hold, instead of reading those slots as numbers.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_array_set_elem_compare_fn(ptr: *mut MiriArray, fn_ptr: usize) {
        guard::guard_check(ptr as *mut u8);
        if !ptr.is_null() {
            (*ptr).elem_order.set_compare_fn(fn_ptr);
        }
    }

    /// Selects how `miri_rt_array_sort` reads an element's bytes as its value: one of
    /// the kinds in [`crate::element_order`]. Consulted only while no
    /// comparator is registered.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_array_set_elem_order_kind(ptr: *mut MiriArray, kind: usize) {
        guard::guard_check(ptr as *mut u8);
        if !ptr.is_null() {
            (*ptr).elem_order.set_kind(kind);
        }
    }

    /// Returns the number of elements in the array (fixed at creation).
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_array_len(ptr: *const MiriArray) -> usize {
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() {
            return 0;
        }
        (*ptr).elem_count
    }

    /// Gets a pointer to the element at the given index.
    ///
    /// Returns null if the index is out of bounds.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_array_get(ptr: *const MiriArray, index: usize) -> *const u8 {
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() {
            return ptr::null();
        }
        let arr = &*ptr;
        if index >= arr.elem_count || arr.data.is_null() {
            return ptr::null();
        }
        arr.data.add(index * arr.elem_size)
    }

    /// Gets a mutable pointer to the element at the given index.
    ///
    /// Returns null if the index is out of bounds.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_array_get_mut(ptr: *mut MiriArray, index: usize) -> *mut u8 {
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() {
            return ptr::null_mut();
        }
        let arr = &*ptr;
        if index >= arr.elem_count || arr.data.is_null() {
            return ptr::null_mut();
        }
        arr.data.add(index * arr.elem_size)
    }

    /// Sets the element at the given index.
    ///
    /// The element the slot held is released before the new one is written over
    /// it.
    ///
    /// Returns true (1) if successful, false (0) if the index is out of bounds.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_array_set(
        ptr: *mut MiriArray,
        index: usize,
        elem: *const u8,
    ) -> u8 {
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() || elem.is_null() {
            return 0;
        }
        let arr = &*ptr;
        if index >= arr.elem_count || arr.data.is_null() {
            return 0;
        }
        let dest = arr.slot(index);
        arr.elem_callbacks.drop_slot(dest);
        ptr::copy_nonoverlapping(elem, dest, arr.elem_size);
        1
    }

    /// Sets the element at the given index from the `payload` bytes at `elem`,
    /// the way every element store takes its element.
    ///
    /// The element is laid out at the array's full slot width (see
    /// `element_bytes::with_slot_bytes`), so an element of any width is stored
    /// whole. This is the entry point the stdlib `set` method calls.
    ///
    /// Returns true (1) if successful, false (0) if the index is out of bounds.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_array_set_val(
        ptr: *mut MiriArray,
        index: usize,
        elem: *const u8,
        payload: usize,
    ) -> u8 {
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() || elem.is_null() {
            return 0;
        }
        let slot = (*ptr).elem_size;
        require_fits_slot(payload, slot);
        with_slot_bytes(elem, payload, slot, |bytes| {
            miri_rt_array_set(ptr, index, bytes)
        })
    }

    /// Fills all elements with the given value.
    ///
    /// Every element the array held is released before any slot is overwritten.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_array_fill(ptr: *mut MiriArray, elem: *const u8) {
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() || elem.is_null() {
            return;
        }
        let arr = &*ptr;
        if arr.data.is_null() {
            return;
        }
        arr.elem_callbacks
            .drop_slots(arr.data, arr.elem_count, arr.elem_size);
        for i in 0..arr.elem_count {
            let dest = arr.data.add(i * arr.elem_size);
            ptr::copy_nonoverlapping(elem, dest, arr.elem_size);
        }
    }

    /// Returns a clone of the array.
    ///
    /// The clone owns its elements: each counted one is copied by its clone
    /// function when one is registered, and counted again otherwise.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_array_clone(ptr: *const MiriArray) -> *mut MiriArray {
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() {
            return miri_rt_array_new(0, 0);
        }
        let src = &*ptr;
        let new_arr = miri_rt_array_new(src.elem_count, src.elem_size);
        if new_arr.is_null() {
            return new_arr;
        }
        if !src.data.is_null() && !(*new_arr).data.is_null() {
            ptr::copy_nonoverlapping(src.data, (*new_arr).data, src.byte_len());
        }
        (*new_arr).elem_callbacks = src.elem_callbacks;
        (*new_arr).elem_order = src.elem_order;
        let copied = &*new_arr;
        copied
            .elem_callbacks
            .copy_slots(copied.data, copied.elem_count, copied.elem_size);
        new_arr
    }

    /// Copy-on-write: hands back an array the caller may write through.
    ///
    /// Takes over the caller's reference. An array only the caller holds is
    /// returned as it is. A shared one is cloned and the caller's reference to
    /// the original released, so exactly one reference goes in and one comes
    /// out. An immortal array is cloned too and left untouched: it is shared
    /// by every reader for the whole run, so nothing may write through it.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_array_cow(ptr: *mut MiriArray) -> *mut MiriArray {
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
        let copy = miri_rt_array_clone(ptr);
        if copy.is_null() {
            return ptr;
        }
        crate::rc_stats::count_cow_copy();
        if rc > 1 {
            *rc_ptr -= 1;
        }
        copy
    }

    /// Sorts the array in ascending order.
    ///
    /// Elements are ordered by the comparator registered for the element type,
    /// or, when none is, by their bytes read as the signed, unsigned or float
    /// value the registered order kind names.
    // TODO: unlike a list's sort, this runs an element's `compare` over the
    // array's live storage. A `compare` reaches the array only through an
    // element referring back to the array's owner, a reference cycle the type
    // checker refuses on every store into an array found so far; no program
    // reaching it has been found, so the array keeps no guard here yet.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_array_sort(ptr: *mut MiriArray) {
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() {
            return;
        }
        let arr = &*ptr;
        crate::element_order::sort_elements(
            arr.data,
            arr.elem_count,
            arr.elem_size,
            arr.elem_order,
        );
    }

    /// Returns a raw pointer to the underlying data buffer.
    ///
    /// The pointer is valid for `elem_count * elem_size` bytes.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_array_data(ptr: *const MiriArray) -> *const u8 {
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() {
            return ptr::null();
        }
        (*ptr).data
    }

    /// Converts the array to a MiriList containing all elements.
    ///
    /// The caller owns the returned list and must free it with `miri_rt_list_free`.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_array_to_list(ptr: *const MiriArray) -> *mut MiriList {
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() {
            return crate::miri_rt_list_new(0);
        }
        let arr = &*ptr;
        let list = crate::miri_rt_list_new(arr.elem_size);
        if list.is_null() {
            return list;
        }
        (*list).set_element_order(arr.elem_order);
        if arr.data.is_null() {
            return list;
        }
        for i in 0..arr.elem_count {
            let src = arr.data.add(i * arr.elem_size);
            (*list).push(src);
        }
        list
    }

    /// Copies the sub-range `[start, end)` of the array into a fresh `MiriList`.
    ///
    /// Backs `g.slice(range)` on a gpu-resident binding: a partial readback that
    /// yields an independent host list of the selected elements. `start` and
    /// `end` are clamped to the array length so an out-of-range runtime range is
    /// safe (the type checker already rejects out-of-range constant ranges).
    ///
    /// The list shares each counted element and takes over the array's element
    /// functions and order, so it owns its elements and sorts them as the array
    /// does. GPU storage buffers hold only scalars, so a gpu slice shares none.
    ///
    /// The caller owns the returned list and must free it with `miri_rt_list_free`.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_array_slice(
        ptr: *const MiriArray,
        start: usize,
        end: usize,
    ) -> *mut MiriList {
        // Defense in depth: validate managed pointer on FFI entry under MIRI_HEAP_GUARD
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() {
            return crate::miri_rt_list_new(0);
        }
        let arr = &*ptr;
        let list = crate::miri_rt_list_new(arr.elem_size);
        if list.is_null() {
            return list;
        }
        // The list holds the array's elements, so it releases, clones and
        // orders them as the array does, even when the range is empty and the
        // program fills the list itself.
        (*list).set_element_callbacks(arr.elem_callbacks);
        (*list).set_element_order(arr.elem_order);
        if arr.data.is_null() || arr.elem_size == 0 {
            return list;
        }
        let lo = start.min(arr.elem_count);
        let hi = end.min(arr.elem_count);
        if lo >= hi {
            return list;
        }
        for i in lo..hi {
            // Security invariant: use checked_mul to guard against integer wrapping on element byte offsets.
            let Some(offset) = i.checked_mul(arr.elem_size) else {
                break;
            };
            let src = arr.data.add(offset);
            (*list).push(src);
            (*list).share_last();
        }
        list
    }

    /// Reports an index outside the collection and ends the process.
    ///
    /// Reporting the bounds is a better debugging experience than the hardware
    /// trap the bounds check would otherwise fall into, and leaving through
    /// `crate::trap` is what gives the death a diagnostic code a tool can read
    /// rather than only a sentence on stderr.
    ///
    /// `index` is received as a signed `i64` — the width Miri indices are
    /// computed at — so a negative index prints as its actual value (e.g. `-1`)
    /// rather than the huge `usize` it becomes when reinterpreted as unsigned.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_array_panic_oob(index: i64, len: usize) -> ! {
        crate::trap::trap(
            crate::trap::code::INDEX_OUT_OF_BOUNDS,
            &format!(
                "Array index out of bounds: the len is {} but the index is {}",
                len, index
            ),
        )
    }
} // pub mod ffi
