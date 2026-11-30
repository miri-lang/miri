// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Generic list (dynamic array) implementation for Miri runtime.
//!
//! Since Miri is a generic language but the runtime operates on raw bytes,
//! we implement a type-erased vector that stores elements as opaque byte arrays.
//! The Miri compiler provides element size information at each call site.

use std::alloc::{alloc, dealloc, realloc, Layout};
use std::ptr;

use crate::element_bytes::{fits_slot, read_slot, require_fits_slot, write_slot};
use crate::element_order::ElementOrder;
use crate::rc::{alloc_with_rc, free_with_rc};

/// The trampoline compiled code hands the runtime to call a two-parameter
/// Miri closure through: the closure, the address of each argument's bytes,
/// and the address the closure's result is stored at, at its own width.
pub type ClosureCall2 = unsafe extern "C" fn(*mut u8, *const u8, *const u8, *mut u8);

/// The storage of a list taken out of it while the runtime works on its
/// elements apart from the list.
struct DetachedStorage {
    data: *mut u8,
    len: usize,
    capacity: usize,
}

/// A type-erased dynamic array.
///
/// Stores elements as contiguous bytes. The element size is provided
/// by the caller for each operation.
///
/// Memory layout matches what Miri expects:
/// - `data`: Pointer to element storage
/// - `len`: Number of elements (not bytes)
/// - `capacity`: Allocated capacity in elements
/// - `elem_size`: Size of each element in bytes
/// - `elem_drop_fn`: If non-zero, called on each element pointer when that element is
///   removed by a mutation operation (`clear`, `remove_at`). Allows managed elements
///   (Lists, Maps, class instances) to have their RC decremented on removal.
///   Set by `miri_rt_list_new_from_managed_array` when elements are heap-allocated.
/// - `elem_clone_fn`: If non-zero, called on each element pointer during
///   `miri_rt_list_clone` to produce a deep copy instead of an IncRef.
///   Signature: `fn(*mut u8) -> *mut u8`. Must only be set for user-defined class
///   elements that implement `Cloneable`.
/// - `elem_order`: How `miri_rt_list_sort` orders two elements: by reading their
///   bytes as a signed, unsigned or float value, or through a comparator
///   registered for element types whose bytes are a reference rather than a
///   value, which have no order of their own to read.
#[repr(C)]
pub struct MiriList {
    data: *mut u8,
    len: usize,
    capacity: usize,
    elem_size: usize,
    /// Drop function for managed elements: `fn(elem_ptr: *mut u8)`.
    /// Zero means elements are plain values (no RC management on removal).
    elem_drop_fn: usize,
    /// Clone function for managed elements: `fn(*mut u8) -> *mut u8`.
    /// When non-zero, `miri_rt_list_clone` calls this instead of IncRef-ing.
    elem_clone_fn: usize,
    /// How `sort` orders two elements; see [`ElementOrder`].
    elem_order: ElementOrder,
}

// Compiled code reads a list's header at the words `abi_layout` names.
const _: () = {
    use crate::abi_layout::{LIST_CAPACITY, LIST_DATA, LIST_LEN, LIST_SLOT_SIZE};
    use std::mem::offset_of;
    const WORD: usize = std::mem::size_of::<usize>();
    assert!(offset_of!(MiriList, data) == LIST_DATA * WORD);
    assert!(offset_of!(MiriList, len) == LIST_LEN * WORD);
    assert!(offset_of!(MiriList, capacity) == LIST_CAPACITY * WORD);
    assert!(offset_of!(MiriList, elem_size) == LIST_SLOT_SIZE * WORD);
};

impl MiriList {
    /// Creates a new empty list with the given element size.
    pub fn new(elem_size: usize) -> Self {
        Self {
            data: ptr::null_mut(),
            len: 0,
            capacity: 0,
            elem_size,
            elem_drop_fn: 0,
            elem_clone_fn: 0,
            elem_order: ElementOrder::SIGNED,
        }
    }

    /// Creates a new list with pre-allocated capacity.
    pub fn with_capacity(elem_size: usize, capacity: usize) -> Self {
        if capacity == 0 || elem_size == 0 {
            return Self::new(elem_size);
        }

        let size = match capacity.checked_mul(elem_size) {
            Some(s) => s,
            None => return Self::new(elem_size),
        };
        let layout = match Layout::from_size_align(size, 8) {
            Ok(layout) => layout,
            Err(_) => return Self::new(elem_size),
        };

        let data = unsafe { alloc(layout) };
        if data.is_null() {
            return Self::new(elem_size);
        }

        Self {
            data,
            len: 0,
            capacity,
            elem_size,
            elem_drop_fn: 0,
            elem_clone_fn: 0,
            elem_order: ElementOrder::SIGNED,
        }
    }

    /// Orders this list's elements the way `order` does, for a list copied
    /// from a container whose elements must sort alike.
    pub(crate) fn set_element_order(&mut self, order: ElementOrder) {
        self.elem_order = order;
    }

    /// Take the list's storage out of it, leaving it empty and holding none.
    fn detach_storage(&mut self) -> DetachedStorage {
        let storage = DetachedStorage {
            data: self.data,
            len: self.len,
            capacity: self.capacity,
        };
        self.data = ptr::null_mut();
        self.len = 0;
        self.capacity = 0;
        storage
    }

    /// Give back the storage [`Self::detach_storage`] took. A list that holds
    /// storage or elements of its own again keeps them, and the answer is
    /// `false`: what it was given meanwhile cannot be merged with what it
    /// held.
    fn reattach_storage(&mut self, storage: DetachedStorage) -> bool {
        if !self.data.is_null() || self.len != 0 {
            return false;
        }
        self.data = storage.data;
        self.len = storage.len;
        self.capacity = storage.capacity;
        true
    }

    /// Returns the number of elements.
    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Returns true if the list is empty.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Returns the capacity in elements.
    #[inline]
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Ensures capacity for at least `additional` more elements.
    fn reserve(&mut self, additional: usize) {
        let required = self.len.saturating_add(additional);
        if required <= self.capacity {
            return;
        }

        // Growth strategy: double or use required, whichever is larger
        let new_capacity = std::cmp::max(self.capacity.saturating_mul(2), required);
        self.grow_to(std::cmp::max(new_capacity, 4)); // Minimum capacity
    }

    /// Ensures capacity for `capacity` elements in all, growing the buffer to
    /// exactly that many when it holds fewer: a list whose final size is known
    /// before it is filled then never grows and keeps no spare slots.
    fn reserve_total(&mut self, capacity: usize) {
        if capacity > self.capacity {
            self.grow_to(capacity);
        }
    }

    /// Moves the elements into a buffer of `new_capacity` slots, larger than
    /// the current one.
    fn grow_to(&mut self, new_capacity: usize) {
        let new_size = new_capacity
            .checked_mul(self.elem_size)
            .unwrap_or_else(|| std::process::abort());
        let layout = match Layout::from_size_align(new_size, 8) {
            Ok(layout) => layout,
            Err(_) => std::process::abort(),
        };

        let new_data = if self.data.is_null() {
            unsafe { alloc(layout) }
        } else {
            let old_size = self
                .capacity
                .checked_mul(self.elem_size)
                .unwrap_or_else(|| std::process::abort());
            match Layout::from_size_align(old_size, 8) {
                Ok(old_layout) => unsafe {
                    // `realloc` releases the old block when it moves, so the
                    // guard must witness that free here; growing a list is not a
                    // double free even though the same address may come back.
                    crate::guard::guard_free_raw(self.data);
                    crate::rc_stats::count_realloc();
                    realloc(self.data, old_layout, new_size)
                },
                Err(_) => std::process::abort(), // Abort safely rather than risking memory corruption
            }
        };

        if !new_data.is_null() {
            crate::guard::guard_alloc_raw(new_data, crate::guard::AllocKind::Buffer);
            crate::alloc_count::increment_buffer_count();
            self.data = new_data;
            self.capacity = new_capacity;
        } else {
            std::process::abort(); // OOM should also abort safely
        }
    }

    /// Pushes an element (as raw bytes) to the end of the list.
    ///
    /// # Safety
    /// - `elem` must point to valid memory of at least `elem_size` bytes.
    pub unsafe fn push(&mut self, elem: *const u8) {
        if let Some(dest) = self.open_slot(self.len) {
            ptr::copy_nonoverlapping(elem, dest, self.elem_size);
        }
    }

    /// Appends the element `payload` bytes wide at `src`, zeroing the rest of
    /// its slot; see [`crate::element_bytes`].
    ///
    /// # Safety
    /// - `src` must be readable for `payload.min(elem_size)` bytes.
    pub unsafe fn push_element(&mut self, src: *const u8, payload: usize) {
        if let Some(dest) = self.open_slot(self.len) {
            write_slot(dest, src, payload, self.elem_size);
        }
    }

    /// Makes the reference in the slot at `slot` this list's own copy of
    /// the element it refers to: the element's `clone` when one is
    /// registered, a reference of its own otherwise. A plain element, and
    /// any slot that is not one reference word wide, is left untouched.
    ///
    /// # Safety
    /// `slot` must point at a slot of this list holding an element whose
    /// reference, if any, is still the one it was read from.
    unsafe fn copy_referenced_element(&self, slot: *mut u8) {
        let is_counted = self.elem_clone_fn != 0 || self.elem_drop_fn != 0;
        if !is_counted || self.elem_size != std::mem::size_of::<usize>() {
            return;
        }
        let slot = slot.cast::<usize>();
        let copy = crate::rc::copy_reference(slot.read_unaligned(), self.elem_clone_fn);
        slot.write_unaligned(copy);
    }

    /// Inserts the element `payload` bytes wide at `src` at `index`, shifting
    /// later elements. Returns false when `index` is past the end.
    ///
    /// # Safety
    /// Same as [`Self::push_element`].
    pub unsafe fn insert_element(&mut self, index: usize, src: *const u8, payload: usize) -> bool {
        match self.open_slot(index) {
            Some(dest) => {
                write_slot(dest, src, payload, self.elem_size);
                true
            }
            None => false,
        }
    }

    /// Whether an element `payload` bytes wide fills this list's slots; see
    /// [`crate::element_bytes::fits_slot`].
    ///
    /// The compiler reads every element back at the width the list was
    /// allocated with, so a list handed an element of another width would
    /// store part of it or invent the rest. The caller aborts instead.
    pub fn fits_element(&self, payload: usize) -> bool {
        fits_slot(payload, self.elem_size)
    }

    /// Makes room for one element at `index`, shifting the elements from
    /// `index` on up by one, and returns the uninitialized slot. Returns `None`
    /// when `index` is past the end.
    unsafe fn open_slot(&mut self, index: usize) -> Option<*mut u8> {
        if index > self.len {
            return None;
        }

        self.reserve(1);

        if self.len >= self.capacity {
            return None;
        }

        if index < self.len {
            let src = self.data.add(index * self.elem_size);
            let dest = self.data.add((index + 1) * self.elem_size);
            let count = (self.len - index) * self.elem_size;
            ptr::copy(src, dest, count);
        }

        self.len += 1;
        Some(self.data.add(index * self.elem_size))
    }

    /// Pops the last element and copies it to `out`.
    ///
    /// Returns true if an element was popped, false if the list was empty.
    ///
    /// # Safety
    /// - `out` must point to valid memory of at least `elem_size` bytes.
    pub unsafe fn pop(&mut self, out: *mut u8) -> bool {
        if self.len == 0 {
            return false;
        }

        self.len -= 1;
        let src = self.data.add(self.len * self.elem_size);
        ptr::copy_nonoverlapping(src, out, self.elem_size);
        true
    }

    /// Gets a pointer to the element at the given index.
    ///
    /// Returns null if the index is out of bounds.
    pub fn get(&self, index: usize) -> *const u8 {
        if index >= self.len {
            return ptr::null();
        }
        unsafe { self.data.add(index * self.elem_size) }
    }

    /// Gets a mutable pointer to the element at the given index.
    ///
    /// Returns null if the index is out of bounds.
    pub fn get_mut(&mut self, index: usize) -> *mut u8 {
        if index >= self.len {
            return ptr::null_mut();
        }
        unsafe { self.data.add(index * self.elem_size) }
    }

    /// Sets the element at the given index.
    ///
    /// # Safety
    /// - `elem` must point to valid memory of at least `elem_size` bytes.
    /// - `index` must be less than `len`.
    pub unsafe fn set(&mut self, index: usize, elem: *const u8) -> bool {
        if index >= self.len {
            return false;
        }
        let dest = self.data.add(index * self.elem_size);
        ptr::copy_nonoverlapping(elem, dest, self.elem_size);
        true
    }

    /// Inserts an element at the given index, shifting subsequent elements.
    ///
    /// # Safety
    /// - `elem` must point to valid memory of at least `elem_size` bytes.
    pub unsafe fn insert(&mut self, index: usize, elem: *const u8) -> bool {
        match self.open_slot(index) {
            Some(dest) => {
                ptr::copy_nonoverlapping(elem, dest, self.elem_size);
                true
            }
            None => false,
        }
    }

    /// Removes the element at the given index, shifting subsequent elements.
    ///
    /// # Safety
    /// - `out` must point to valid memory of at least `elem_size` bytes.
    pub unsafe fn remove(&mut self, index: usize, out: *mut u8) -> bool {
        if index >= self.len {
            return false;
        }

        // Copy the element to output
        let src = self.data.add(index * self.elem_size);
        ptr::copy_nonoverlapping(src, out, self.elem_size);

        // Shift elements down
        if index < self.len - 1 {
            let dest = self.data.add(index * self.elem_size);
            let src = self.data.add((index + 1) * self.elem_size);
            let count = (self.len - index - 1) * self.elem_size;
            ptr::copy(src, dest, count);
        }

        self.len -= 1;
        true
    }

    /// Clears all elements from the list.
    ///
    /// If `elem_drop_fn` is set, calls it on each element pointer before clearing
    /// so that managed elements (Lists, Maps, etc.) have their RC decremented.
    pub fn clear(&mut self) {
        if self.elem_drop_fn != 0 && !self.data.is_null() && self.len > 0 {
            let drop_fn: unsafe extern "C" fn(*mut u8) =
                unsafe { std::mem::transmute(self.elem_drop_fn) };
            for i in 0..self.len {
                unsafe {
                    let slot = self.data.add(i * self.elem_size) as *const usize;
                    let elem_ptr = *slot;
                    if elem_ptr != 0 {
                        drop_fn(elem_ptr as *mut u8);
                    }
                }
            }
        }
        self.len = 0;
    }
}

impl Drop for MiriList {
    fn drop(&mut self) {
        if !self.data.is_null() && self.capacity > 0 && self.elem_size > 0 {
            let size = self
                .capacity
                .checked_mul(self.elem_size)
                .unwrap_or_else(|| std::process::abort());
            if let Ok(layout) = Layout::from_size_align(size, 8) {
                unsafe {
                    crate::guard::guard_free_raw(self.data);
                    dealloc(self.data, layout);
                }
            }
        }
    }
}

/// Appends a value word to `list`, the way the runtime's own code fills a list
/// whose elements are pointers it has just created.
///
/// # Safety
/// `list` must be null or a live list whose elements are one value word wide.
pub unsafe fn push_word(list: *mut MiriList, word: usize) {
    let bytes = word.to_ne_bytes();
    ffi::miri_rt_list_push(list, bytes.as_ptr(), bytes.len());
}

/// Stable FFI interface for list operations.
pub mod ffi {
    use super::*;
    use crate::guard;
    use std::alloc::{alloc, dealloc, Layout};
    use std::ptr;

    /// Creates a new list from a MiriArray.
    /// This is used by the compiler to lower `List([1, 2, 3])` constructor calls.
    /// The array's data and element order are copied into the new list; the
    /// array is NOT consumed.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_list_new_from_raw(
        array: *mut crate::array::MiriArray,
        _len: usize,
        elem_size: usize,
    ) -> *mut MiriList {
        // Defense in depth: validate managed pointer on FFI entry under MIRI_HEAP_GUARD
        guard::guard_check(array as *mut u8);
        let arr_elem_size = if !array.is_null() {
            (*array).elem_size()
        } else {
            8
        };
        let target_elem_size = if elem_size > 0 {
            elem_size
        } else {
            arr_elem_size
        };
        let list = miri_rt_list_new(target_elem_size);
        if array.is_null() || list.is_null() {
            return list;
        }
        let arr = &*array;
        (*list).set_element_order(arr.element_order());
        let data = arr.data_ptr();
        let len = arr.len();
        if data.is_null() {
            return list;
        }
        for i in 0..len {
            // Security invariant: use checked_mul to guard against integer wrapping on element byte offsets.
            let Some(offset) = i.checked_mul(arr_elem_size) else {
                break;
            };
            (*list).push(data.add(offset));
        }
        list
    }

    /// Creates a new list from a MiriArray whose elements are RC-managed pointers.
    ///
    /// Same as `miri_rt_list_new_from_raw` but IncRefs each non-null element pointer
    /// after copying. This is necessary when elements are reference-counted
    /// pointers (an optional — the address of its `Some` box, or a managed
    /// payload's own pointer — or a List, Array, Map, Set, Tuple or Custom
    /// value) because the caller's array will
    /// release its element references via the element-drop loop when freed. Without
    /// this IncRef the list would hold dangling pointers.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_list_new_from_managed_array(
        array: *mut crate::array::MiriArray,
        _len: usize,
        _elem_size: usize,
    ) -> *mut MiriList {
        // Defense in depth: validate managed pointer on FFI entry under MIRI_HEAP_GUARD
        guard::guard_check(array as *mut u8);
        let list = miri_rt_list_new_from_raw(array, _len, _elem_size);
        if list.is_null() || array.is_null() {
            return list;
        }
        // IncRef each element in the newly-created list so the list owns a
        // reference independent of the source array.
        let list_ref = &*list;
        let data = list_ref.data;
        let len = list_ref.len;
        let elem_size = list_ref.elem_size;
        if data.is_null() || len == 0 || elem_size == 0 {
            return list;
        }
        for i in 0..len {
            // Security invariant: use checked_mul to guard against integer wrapping on element byte offsets.
            let Some(offset) = i.checked_mul(elem_size) else {
                break;
            };
            let slot = data.add(offset) as *const usize;
            let ptr_val = *slot;
            if ptr_val != 0 {
                // RC is stored at ptr - RC_HEADER_SIZE (one word before the payload)
                let rc_ptr = (ptr_val as *mut u8).sub(crate::rc::RC_HEADER_SIZE) as *mut usize;
                let rc = *rc_ptr;
                // Skip immortal objects (RC high bit set — e.g. string literals)
                if !crate::abi_layout::is_immortal(rc) {
                    *rc_ptr = rc + 1;
                }
            }
        }
        // Mark this list as holding managed (heap-allocated) elements. When elements
        // are later removed by mutation operations (clear, remove_at), elem_drop_fn
        // is called so that each removed element's RC is decremented.
        //
        // NOTE: This sets a single drop function for all managed element types. For
        // List-of-List cases the function handles one level of recursion. Deeper
        // nesting (List<List<List<T>>>) is handled correctly for the normal drop path
        // (variables going out of scope) by the codegen's element-drop loops, but
        // mutation operations on lists holding non-List managed elements require
        // a different drop function to avoid incorrect cleanup.
        (*list).elem_drop_fn = miri_rt_list_decref_element as *const () as usize;
        list
    }

    /// Creates a new empty list with the given element size.
    ///
    /// Allocates `[RC=1][MiriList fields]`.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_list_new(elem_size: usize) -> *mut MiriList {
        let struct_size = std::mem::size_of::<MiriList>();
        let payload = alloc_with_rc(struct_size);
        if payload.is_null() {
            return ptr::null_mut();
        }
        let list = payload as *mut MiriList;
        // The block may be one a released value left behind: every field is
        // written, never left to the allocator.
        list.write(MiriList {
            data: ptr::null_mut(),
            len: 0,
            capacity: 0,
            elem_size,
            elem_drop_fn: 0,
            elem_clone_fn: 0,
            elem_order: ElementOrder::SIGNED,
        });
        list
    }

    /// Creates a new list with pre-allocated capacity.
    ///
    /// Allocates `[RC=1][MiriList fields]` with a pre-allocated data buffer.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_list_with_capacity(
        elem_size: usize,
        capacity: usize,
    ) -> *mut MiriList {
        let list = miri_rt_list_new(elem_size);
        if list.is_null() || capacity == 0 || elem_size == 0 {
            return list;
        }
        let size = match capacity.checked_mul(elem_size) {
            Some(s) => s,
            None => return list,
        };
        let layout = match Layout::from_size_align(size, 8) {
            Ok(l) => l,
            Err(_) => return list,
        };
        let data = alloc(layout);
        if !data.is_null() {
            guard::guard_alloc_raw(data, guard::AllocKind::Buffer);
            crate::alloc_count::increment_buffer_count();
            (*list).data = data;
            (*list).capacity = capacity;
        }
        list
    }

    /// Returns the number of elements in the list.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_list_len(ptr: *const MiriList) -> usize {
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() {
            return 0;
        }
        (*ptr).len()
    }

    /// Returns the capacity of the list.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_list_capacity(ptr: *const MiriList) -> usize {
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() {
            return 0;
        }
        (*ptr).capacity()
    }

    /// Returns true (1) if the list is empty, false (0) otherwise.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_list_is_empty(ptr: *const MiriList) -> u8 {
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() {
            return 1;
        }
        if (*ptr).is_empty() {
            1
        } else {
            0
        }
    }

    /// Appends an element to the end of the list.
    ///
    /// The element is handed over by address: `elem` points at its `payload`
    /// bytes, which fill one slot (see [`crate::element_bytes`]). A managed
    /// element is the reference written there, donated to the list. An element
    /// whose width does not fit the list's slots is a compiler defect that
    /// would store half a value, so the process is aborted instead.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_list_push(
        ptr: *mut MiriList,
        elem: *const u8,
        payload: usize,
    ) {
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() || elem.is_null() {
            return;
        }
        let list = &mut *ptr;
        require_fits_slot(payload, list.elem_size);
        list.push_element(elem, payload);
    }

    /// Appends a copy of an element the caller only lends.
    ///
    /// The element is handed over by address as `miri_rt_list_push` takes
    /// it, but the caller keeps its reference: the list stores the copy the
    /// element's own `clone` makes when one is registered, and a reference
    /// of its own to a shared element otherwise.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_list_push_copy(
        ptr: *mut MiriList,
        elem: *const u8,
        payload: usize,
    ) {
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() || elem.is_null() {
            return;
        }
        let list = &mut *ptr;
        require_fits_slot(payload, list.elem_size);
        list.push_element(elem, payload);
        if list.len > 0 && !list.data.is_null() {
            list.copy_referenced_element(list.data.add((list.len - 1) * list.elem_size));
        }
    }

    /// Pops the last element from the list.
    /// Returns true (1) if successful, false (0) if the list was empty.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_list_pop(ptr: *mut MiriList) -> u8 {
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() {
            return 0;
        }
        let list = &mut *ptr;
        if list.len == 0 {
            return 0;
        }
        list.len -= 1;
        1
    }

    /// Gets a pointer to the element at the given index.
    /// Returns null if the index is out of bounds.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_list_get(ptr: *const MiriList, index: usize) -> *const u8 {
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() {
            return ptr::null();
        }
        (*ptr).get(index)
    }

    /// Gets a mutable pointer to the element at the given index.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_list_get_mut(ptr: *mut MiriList, index: usize) -> *mut u8 {
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() {
            return ptr::null_mut();
        }
        (*ptr).get_mut(index)
    }

    /// Sets the element at the given index.
    /// Returns true (1) if successful, false (0) if the index was out of bounds.
    ///
    /// The element travels as it does for `miri_rt_list_push`. If
    /// `elem_drop_fn` is set, calls it on the old element pointer before
    /// overwriting so that managed elements have their RC decremented.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_list_set(
        ptr: *mut MiriList,
        index: usize,
        elem: *const u8,
        payload: usize,
    ) -> u8 {
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() || elem.is_null() {
            return 0;
        }
        let list = &mut *ptr;
        require_fits_slot(payload, list.elem_size);
        if index >= list.len {
            return 0;
        }
        let slot = list.data.add(index * list.elem_size);
        if list.elem_drop_fn != 0 {
            let drop_fn: unsafe extern "C" fn(*mut u8) = std::mem::transmute(list.elem_drop_fn);
            let old_ptr = *(slot as *const usize);
            if old_ptr != 0 {
                drop_fn(old_ptr as *mut u8);
            }
        }
        write_slot(slot, elem, payload, list.elem_size);
        1
    }

    /// Inserts an element at the given index, shifting later elements.
    /// Returns true (1) if successful, false (0) if the index was out of bounds.
    ///
    /// The element travels as it does for `miri_rt_list_push`.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_list_insert(
        ptr: *mut MiriList,
        index: usize,
        elem: *const u8,
        payload: usize,
    ) -> u8 {
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() || elem.is_null() {
            return 0;
        }
        let list = &mut *ptr;
        require_fits_slot(payload, list.elem_size);
        u8::from(list.insert_element(index, elem, payload))
    }

    /// Removes the element at the given index and releases it.
    /// Returns true (1) if successful, false (0) if the index was out of bounds.
    ///
    /// If `elem_drop_fn` is set, calls it on the removed element pointer so that
    /// managed elements have their RC decremented on removal. Use
    /// `miri_rt_list_take_out` where the element is handed to a caller instead.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_list_remove(ptr: *mut MiriList, index: usize) -> u8 {
        remove_at_index(ptr, index, true)
    }

    /// Moves the element at `index` out of the list into the caller's
    /// `payload`-byte storage at `out`, closing the gap behind it.
    ///
    /// The list's reference goes with the element, so the caller owns it and
    /// nothing is retained or released: a value whose release runs a drop
    /// hook keeps one holder throughout. An index past the end, which the
    /// standard library checks before calling, writes a zero element and
    /// leaves the list as it was.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_list_take_out(
        ptr: *mut MiriList,
        index: usize,
        out: *mut u8,
        payload: usize,
    ) {
        guard::guard_check(ptr as *mut u8);
        let Some(list) = ptr.as_ref() else {
            read_slot(out, ptr::null(), payload, 0);
            return;
        };
        if index >= list.len {
            read_slot(out, ptr::null(), payload, 0);
            return;
        }
        read_slot(
            out,
            list.data.add(index * list.elem_size),
            payload,
            list.elem_size,
        );
        remove_at_index(ptr, index, false);
    }

    /// Drop the element at `index` out of the list, releasing it only when the
    /// list still owns it after the removal.
    unsafe fn remove_at_index(ptr: *mut MiriList, index: usize, release_element: bool) -> u8 {
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() {
            return 0;
        }
        let list = &mut *ptr;
        if index >= list.len {
            return 0;
        }

        if release_element && list.elem_drop_fn != 0 {
            let drop_fn: unsafe extern "C" fn(*mut u8) = std::mem::transmute(list.elem_drop_fn);
            let slot = list.data.add(index * list.elem_size) as *const usize;
            let elem_ptr = *slot;
            if elem_ptr != 0 {
                drop_fn(elem_ptr as *mut u8);
            }
        }

        // Shift elements down
        if index < list.len - 1 {
            let dest = list.data.add(index * list.elem_size);
            let src = list.data.add((index + 1) * list.elem_size);
            let count = (list.len - index - 1) * list.elem_size;
            ptr::copy(src, dest, count);
        }

        list.len -= 1;
        1
    }

    /// Sets the element drop function for a list.
    ///
    /// When set, mutation operations (`clear`, `remove_at`, `remove`) call `fn_ptr`
    /// on each removed element pointer so that managed elements (Lists, Maps, class
    /// instances) have their RC decremented on removal.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_list_set_elem_drop_fn(ptr: *mut MiriList, fn_ptr: usize) {
        guard::guard_check(ptr as *mut u8);
        if !ptr.is_null() {
            (*ptr).elem_drop_fn = fn_ptr;
        }
    }

    /// Sets the `elem_clone_fn` callback for this list.
    ///
    /// When non-zero, `miri_rt_list_clone` calls this function on each element
    /// to obtain a deep copy instead of IncRef-ing the pointer.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_list_set_elem_clone_fn(ptr: *mut MiriList, fn_ptr: usize) {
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

    /// Registers the comparator `miri_rt_list_sort` orders elements through.
    ///
    /// When non-zero, `fn_ptr` is an
    /// [`crate::element_order::ElementCompareFn`] called with the values two
    /// slots hold, instead of reading those slots as numbers.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_list_set_elem_compare_fn(ptr: *mut MiriList, fn_ptr: usize) {
        guard::guard_check(ptr as *mut u8);
        if !ptr.is_null() {
            (*ptr).elem_order.set_compare_fn(fn_ptr);
        }
    }

    /// Selects how `miri_rt_list_sort` reads an element's bytes as its value: one of
    /// the kinds in [`crate::element_order`]. Consulted only while no
    /// comparator is registered.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_list_set_elem_order_kind(ptr: *mut MiriList, kind: usize) {
        guard::guard_check(ptr as *mut u8);
        if !ptr.is_null() {
            (*ptr).elem_order.set_kind(kind);
        }
    }

    /// Decrements the RC of a managed List element and frees it if RC reaches zero.
    ///
    /// Used as `elem_drop_fn` by outer collections (Array, List, Set, Map) when
    /// they remove or overwrite a List-typed element at runtime (e.g. clear,
    /// remove, or element overwrite).  Unlike the RC insertion scope-exit path — which
    /// emits an inline codegen loop to DecRef managed elements before calling
    /// `miri_rt_list_free` — this runtime callback has no such loop.  We therefore
    /// call `elem_drop_fn` on every live element here, before delegating to
    /// `miri_rt_list_free`, so that managed elements (e.g. List, Set, Map) nested
    /// inside the element list are correctly DecRef'd and never leaked.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_list_decref_element(ptr: *mut u8) {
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
            // DecRef managed elements before freeing.  The RC insertion inline codegen
            // loop handles this for scope-exit drops; here we must do it ourselves.
            let list = ptr as *mut MiriList;
            if (*list).elem_drop_fn != 0 && (*list).elem_size > 0 && !(*list).data.is_null() {
                let drop_fn: unsafe extern "C" fn(*mut u8) =
                    std::mem::transmute((*list).elem_drop_fn);
                for i in 0..(*list).len {
                    let slot = (*list).data.add(i * (*list).elem_size) as *const usize;
                    let elem_ptr = *slot;
                    if elem_ptr != 0 {
                        drop_fn(elem_ptr as *mut u8);
                    }
                }
            }
            miri_rt_list_free(ptr as *mut MiriList);
        }
    }

    /// Makes room for `capacity` elements in all without growing again; a
    /// negative or smaller capacity changes nothing.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_list_reserve(ptr: *mut MiriList, capacity: i64) {
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() {
            return;
        }
        if let Ok(capacity) = usize::try_from(capacity) {
            (*ptr).reserve_total(capacity);
        }
    }

    /// Clears all elements from the list.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_list_clear(ptr: *mut MiriList) {
        guard::guard_check(ptr as *mut u8);
        if !ptr.is_null() {
            (*ptr).clear();
        }
    }

    /// Clones a list.
    ///
    /// If `elem_clone_fn` is set, calls it on each non-null element pointer to
    /// produce an independent deep copy (the clone owns fresh allocations).
    /// Otherwise, if `elem_drop_fn` is set, IncRefs every non-null element so
    /// both collections hold valid RC references — the existing shallow-clone path.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_list_clone(ptr: *const MiriList) -> *mut MiriList {
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() {
            return miri_rt_list_new(0);
        }

        let src = &*ptr;
        let list = miri_rt_list_with_capacity(src.elem_size, src.len);
        if list.is_null() {
            return list;
        }

        if !src.data.is_null() && src.len > 0 && !(*list).data.is_null() {
            ptr::copy_nonoverlapping(src.data, (*list).data, src.len * src.elem_size);
            (*list).len = src.len;
        }

        (*list).elem_drop_fn = src.elem_drop_fn;
        (*list).elem_clone_fn = src.elem_clone_fn;
        (*list).elem_order = src.elem_order;

        let copied = &*list;
        if !copied.data.is_null() {
            for i in 0..copied.len {
                copied.copy_referenced_element(copied.data.add(i * copied.elem_size));
            }
        }

        list
    }

    /// Copy-on-Write check: if the list has more than one owner, produce an
    /// independent clone and decrement the old RC. Returns the (possibly new)
    /// pointer that the caller should now use.
    ///
    /// Invariant: the caller must treat the returned pointer as freshly owned
    /// (RC=1). The old pointer's RC is decremented inside this function and
    /// must not be used again by the caller.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_list_cow(ptr: *mut MiriList) -> *mut MiriList {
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
        let new_ptr = miri_rt_list_clone(ptr);
        crate::rc_stats::count_cow_copy();
        if new_ptr.is_null() {
            return ptr;
        }
        if rc > 1 {
            *rc_ptr -= 1;
        }
        new_ptr
    }

    /// Frees a list and its backing storage.
    ///
    /// The pointer must have been returned by `miri_rt_list_new` (i.e., it
    /// points past the RC header).
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_list_free(ptr: *mut MiriList) {
        if ptr.is_null() {
            return;
        }
        // Free internal data buffer
        let list = &*ptr;
        if !list.data.is_null() && list.capacity > 0 && list.elem_size > 0 {
            let size = list
                .capacity
                .checked_mul(list.elem_size)
                .unwrap_or_else(|| std::process::abort());
            let layout = Layout::from_size_align(size, 8).unwrap_or_else(|_| std::process::abort());
            guard::guard_free_raw(list.data);
            dealloc(list.data, layout);
        }
        // Free the [RC][struct] block
        let struct_size = std::mem::size_of::<MiriList>();
        free_with_rc(ptr as *mut u8, struct_size);
    }

    /// Returns the first element pointer, or null if empty.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_list_first(ptr: *const MiriList) -> *const u8 {
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() || (*ptr).is_empty() {
            return ptr::null();
        }
        (*ptr).get(0)
    }

    /// Returns the last element pointer, or null if empty.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_list_last(ptr: *const MiriList) -> *const u8 {
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() || (*ptr).is_empty() {
            return ptr::null();
        }
        (*ptr).get((*ptr).len() - 1)
    }

    /// Sorts the list in ascending order.
    ///
    /// Elements are ordered by the comparator registered for the element type,
    /// or, when none is, by their bytes read as the signed, unsigned or float
    /// value the registered order kind names.
    ///
    /// A registered comparator is the element type's own `compare`, which runs
    /// Miri code that may reach this list through the elements it is shown. So
    /// it sorts the way [`miri_rt_list_sort_by`] does, with the list's storage
    /// held apart from the list ([`sort_detached`]).
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_list_sort(ptr: *mut MiriList) {
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() {
            return;
        }
        let list = &mut *ptr;
        let order = list.elem_order;
        if !order.runs_miri_code() {
            crate::element_order::sort_elements(list.data, list.len, list.elem_size, order);
            return;
        }
        let elem_size = list.elem_size;
        sort_detached(
            ptr,
            |left, right| order.compare(left, right, elem_size),
            "the list was changed by the compare of an element it was being sorted by",
        );
    }

    /// Sorts the list in place by a Miri comparator closure: stable, and
    /// ordered by the sign of what the closure answers for two elements.
    ///
    /// `call` is the trampoline the compiler generates for the closure's
    /// parameter types: it is handed the closure, the address of each
    /// element's bytes and the address of a result slot, which is zeroed
    /// before every call and read back as an `isize`. Nothing is counted: the
    /// closure borrows the elements it is shown. The closure runs Miri code,
    /// so the sort holds the list's storage apart from it ([`sort_detached`]).
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_list_sort_by(
        ptr: *mut MiriList,
        closure: *mut u8,
        call: Option<ClosureCall2>,
    ) {
        guard::guard_check(ptr as *mut u8);
        let Some(call) = call else {
            return;
        };
        if ptr.is_null() {
            return;
        }
        sort_detached(
            ptr,
            |left, right| {
                let mut answer: isize = 0;
                call(closure, left, right, &mut answer as *mut isize as *mut u8);
                answer.cmp(&0)
            },
            "the list was changed by the closure it was being sorted with",
        );
    }

    /// Sorts the list at `ptr` in place by `cmp`, a comparator that runs Miri
    /// code: stable, and never reading outside the elements, whatever `cmp`
    /// answers.
    ///
    /// Miri code may reach this list. So the list's storage is taken out of it
    /// for the length of the sort, leaving it empty, and the sort holds a
    /// reference to it of its own: code that reads the list sees no elements,
    /// and none can free it or its elements under the sort. Code that writes
    /// the list finds it shared and writes a copy, which replaces it where the
    /// program holds it. When the sort ends with a list nothing but the sort
    /// holds any longer — the program changed or replaced it — or with one
    /// holding storage of its own again, the sorted elements could reach no
    /// one, and the program stops with `MER_RT_016` and `message` rather than
    /// drop them unseen.
    ///
    /// # Safety
    ///
    /// `ptr` must be a live list, and `cmp` must accept the elements it holds.
    unsafe fn sort_detached(
        ptr: *mut MiriList,
        cmp: impl FnMut(*const u8, *const u8) -> std::cmp::Ordering,
        message: &str,
    ) {
        crate::rc::incref(ptr as *mut u8);
        let elem_size = (*ptr).elem_size;
        let storage = (*ptr).detach_storage();
        crate::element_order::sort_elements_by(storage.data, storage.len, elem_size, cmp);
        let is_still_held = crate::rc::miri_rt_rc_is_shared(ptr as *const u8);
        if !(*ptr).reattach_storage(storage) || !is_still_held {
            crate::trap::trap(crate::trap::code::LIST_CHANGED_WHILE_SORTED, message);
        }
        miri_rt_list_decref_element(ptr as *mut u8);
    }

    /// Reverses the list in place.
    #[no_mangle]
    #[allow(clippy::missing_safety_doc)]
    pub unsafe extern "C" fn miri_rt_list_reverse(ptr: *mut MiriList) {
        guard::guard_check(ptr as *mut u8);
        if ptr.is_null() {
            return;
        }

        let list = &mut *ptr;
        if list.len < 2 {
            return;
        }

        let elem_size = list.elem_size;
        let mut temp = vec![0u8; elem_size];

        let mut i = 0;
        let mut j = list.len - 1;

        while i < j {
            let left = list.data.add(i * elem_size);
            let right = list.data.add(j * elem_size);

            // Swap using temp buffer
            ptr::copy_nonoverlapping(left, temp.as_mut_ptr(), elem_size);
            ptr::copy_nonoverlapping(right, left, elem_size);
            ptr::copy_nonoverlapping(temp.as_ptr(), right, elem_size);

            i += 1;
            j -= 1;
        }
    }
} // pub mod ffi
