// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! What every test handing an element callback a slot needs.

/// Calls `callback`, an element's drop or clone function, on a slot holding
/// the reference `payload`, the way a container calls it, and answers the
/// reference the slot holds after.
///
/// # Safety
/// `payload` is a reference `callback` accepts, or null.
pub unsafe fn run_on_slot<T>(callback: unsafe extern "C" fn(*mut u8), payload: *mut T) -> *mut T {
    let mut slot = payload;
    callback(&mut slot as *mut *mut T as *mut u8);
    slot
}
