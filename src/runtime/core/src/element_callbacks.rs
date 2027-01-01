// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! How a type-erased container releases and copies the elements in its slots.
//!
//! The runtime knows an element only as the bytes of a slot, so the compiler
//! registers what releasing and copying those bytes means, and every container
//! asks here. Both functions are handed the **address of the slot**, whatever
//! the slot holds: one word referring to a counted value, or the members of an
//! aggregate laid out in the slot itself, some of them counted. The container
//! never looks inside.
//!
//! - The **drop** function releases what the slot holds. It reads the slot and
//!   does not write it: the container forgets or overwrites the bytes after.
//! - The **clone** function copies in place. The slot holds the bits of the
//!   element copied when it is called and an element of the container's own
//!   when it returns.
//!
//! A slot may hold a null reference, such as an optional holding nothing or an
//! array slot no element was stored in yet. Only the registered function knows
//! where in the slot a reference sits, so it is the one that skips a null one.
//!
//! Two rules the compiler keeps, and a container that finds one broken reports
//! a compiler defect and ends the process:
//!
//! - a clone function comes only after a drop function, or the copies it makes
//!   would never be released;
//! - a counted element that is not one word wide comes with a clone function,
//!   because counting one reference again is all the runtime can do by itself.

use crate::element_bytes::with_scratch_slot;

/// Releases what the slot at its argument holds.
pub type ElementDropFn = unsafe extern "C" fn(*mut u8);

/// Turns the bits in the slot at its argument into a copy of the element they
/// were read from.
pub type ElementCloneFn = unsafe extern "C" fn(*mut u8);

/// The width of a slot holding one reference.
const REFERENCE: usize = std::mem::size_of::<usize>();

/// The functions a container releases and copies its elements through, two
/// words of its header. A plain element, whose bytes are the whole value, has
/// neither.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct ElementCallbacks {
    drop_fn: Option<ElementDropFn>,
    clone_fn: Option<ElementCloneFn>,
}

/// The byte offset of an [`ElementCallbacks`]'s drop word within it.
pub(crate) const DROP_FN_OFFSET: usize = std::mem::offset_of!(ElementCallbacks, drop_fn);
/// The byte offset of an [`ElementCallbacks`]'s clone word within it.
pub(crate) const CLONE_FN_OFFSET: usize = std::mem::offset_of!(ElementCallbacks, clone_fn);

impl ElementCallbacks {
    /// What every new container starts with: plain elements.
    pub(crate) const PLAIN: Self = Self {
        drop_fn: None,
        clone_fn: None,
    };

    /// Registers the drop function at address `drop_fn`, or none for zero.
    ///
    /// # Safety
    /// `drop_fn` is zero or the address of an [`ElementDropFn`] for the
    /// container's elements.
    pub(crate) unsafe fn set_drop_fn(&mut self, drop_fn: usize) {
        self.drop_fn = std::mem::transmute::<usize, Option<ElementDropFn>>(drop_fn);
    }

    /// Registers the clone function at address `clone_fn`, or none for zero,
    /// ending the process when no drop function was registered before it. The
    /// report names `what` the functions are for.
    ///
    /// # Safety
    /// `clone_fn` is zero or the address of an [`ElementCloneFn`] for the
    /// container's elements.
    pub(crate) unsafe fn set_clone_fn(&mut self, clone_fn: usize, what: &str) {
        let drop_fn = self.drop_fn.map_or(0, |drop_fn| drop_fn as usize);
        require_drop_before_clone(drop_fn, clone_fn, what);
        self.clone_fn = std::mem::transmute::<usize, Option<ElementCloneFn>>(clone_fn);
    }

    /// Whether releasing an element runs a function at all; a container of
    /// plain elements skips the walk over its slots.
    pub(crate) fn is_counted(&self) -> bool {
        self.drop_fn.is_some()
    }

    /// Releases what the slot at `slot` holds.
    ///
    /// # Safety
    /// `slot` holds an element of the container, released nowhere else.
    pub(crate) unsafe fn drop_slot(&self, slot: *const u8) {
        if let Some(drop_fn) = self.drop_fn {
            drop_fn(slot.cast_mut());
        }
    }

    /// Releases what each of the `len` slots of `width` bytes at `data` holds,
    /// first to last.
    ///
    /// # Safety
    /// `data` is null or points at `len` slots, each as
    /// [`ElementCallbacks::drop_slot`] takes it.
    pub(crate) unsafe fn drop_slots(&self, data: *const u8, len: usize, width: usize) {
        let Some(drop_fn) = self.drop_fn else {
            return;
        };
        if data.is_null() {
            return;
        }
        for index in 0..len {
            drop_fn(data.add(index * width).cast_mut());
        }
    }

    /// Turns the bits in the slot at `slot` into the container's own copy of
    /// the element they were read from: through the element's clone function
    /// when one is registered, by counting its reference again otherwise. A
    /// plain element is its own copy.
    ///
    /// `#[track_caller]` so the hooked-block check names the container that
    /// made the copy.
    ///
    /// # Safety
    /// `slot` is `width` writable bytes holding the bits of a live element.
    #[track_caller]
    pub(crate) unsafe fn copy_slot(&self, slot: *mut u8, width: usize) {
        match self.clone_fn {
            Some(clone_fn) => clone_fn(slot),
            None => self.share_slot(slot, width),
        }
    }

    /// [`ElementCallbacks::copy_slot`] over each of the `len` slots of `width`
    /// bytes at `data`, first to last.
    ///
    /// # Safety
    /// `data` is null or points at `len` slots, each as
    /// [`ElementCallbacks::copy_slot`] takes it.
    #[track_caller]
    pub(crate) unsafe fn copy_slots(&self, data: *mut u8, len: usize, width: usize) {
        if !self.is_counted() || data.is_null() {
            return;
        }
        for index in 0..len {
            self.copy_slot(data.add(index * width), width);
        }
    }

    /// Gives whoever owns the slot at `slot` a hold of its own on the element
    /// whose bits it holds, without copying the value a reference refers to:
    /// a container hands out the element it keeps, not a clone of it.
    ///
    /// The element laid out in a wider slot is the value itself, so its own
    /// copy is what its clone function makes.
    ///
    /// # Safety
    /// As [`ElementCallbacks::copy_slot`].
    #[track_caller]
    pub(crate) unsafe fn share_slot(&self, slot: *mut u8, width: usize) {
        if !self.is_counted() || slot.is_null() {
            return;
        }
        if width == REFERENCE {
            crate::rc::incref(reference_in_slot(slot));
            return;
        }
        // TODO: an aggregate laid out in its slot whose clone runs the
        // program's own `clone` would be cloned here, where a reference is
        // only counted again. No such element is registered today; the first
        // one needs a function that counts its members again, beside its clone.
        match self.clone_fn {
            Some(clone_fn) => clone_fn(slot),
            None => report_uncopyable_slot(width),
        }
    }

    /// Runs `f` over a copy of the element at `elem` made as
    /// [`ElementCallbacks::copy_slot`] makes it, leaving `elem` untouched. The
    /// copy is `f`'s to store or release; a plain element is handed through.
    ///
    /// # Safety
    /// `elem` is readable for `width` bytes holding a live element.
    pub(crate) unsafe fn with_copy<R>(
        &self,
        elem: *const u8,
        width: usize,
        f: impl FnOnce(*const u8) -> R,
    ) -> R {
        if !self.is_counted() {
            return f(elem);
        }
        with_scratch_slot(elem, width, width, |slot| {
            self.copy_slot(slot, width);
            f(slot)
        })
    }
}

/// The reference the slot at `slot` holds; null when there is no slot.
///
/// The word is read unaligned: a slot is the container's own storage or bytes
/// a caller lent, and neither promises a pointer's alignment.
///
/// # Safety
/// `slot` is null or readable for one word holding a reference or null.
pub(crate) unsafe fn reference_in_slot(slot: *const u8) -> *mut u8 {
    if slot.is_null() {
        return std::ptr::null_mut();
    }
    slot.cast::<*mut u8>().read_unaligned()
}

/// Replaces the reference the slot at `slot` holds by what `clone` makes of
/// it; a null one stays null. This is the clone function of an element that is
/// a reference to a collection.
///
/// # Safety
/// `slot` is null or a writable word holding a reference `clone` accepts.
pub(crate) unsafe fn clone_reference_in_slot(
    slot: *mut u8,
    clone: impl FnOnce(*mut u8) -> *mut u8,
) {
    let reference = reference_in_slot(slot);
    if !reference.is_null() {
        slot.cast::<*mut u8>().write_unaligned(clone(reference));
    }
}

/// Whether registering the clone function `clone_fn` while the drop function
/// is `drop_fn` breaks the rule: a clone with no drop before it.
pub fn clones_without_drop(drop_fn: usize, clone_fn: usize) -> bool {
    clone_fn != 0 && drop_fn == 0
}

/// Ends the process when a collection whose drop function is `drop_fn` is
/// handed the clone function `clone_fn` ([`clones_without_drop`]), naming
/// `what` the functions are for.
pub fn require_drop_before_clone(drop_fn: usize, clone_fn: usize, what: &str) {
    if clones_without_drop(drop_fn, clone_fn) {
        eprintln!(
            "Runtime error: a collection was handed a clone for its {what} before any drop, \
             so the copies it makes would never be released; this is a compiler defect"
        );
        std::process::abort();
    }
}

/// Ends the process over a counted element of `width` bytes with no clone
/// function: storing its bits a second time would leave two holders of one
/// count.
fn report_uncopyable_slot(width: usize) -> ! {
    eprintln!(
        "Runtime error: a collection copied a counted element of {width} bytes it was handed \
         no clone for, so one reference would be released twice; this is a compiler defect"
    );
    std::process::abort();
}
