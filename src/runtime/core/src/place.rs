// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Moving values between a caller's places: putting a new value in one and
//! handing back the one it held, and exchanging the values of two.
//!
//! Each place and value arrives as an element does: the address of the bytes
//! and how many bytes the value is. Only bytes move. In `miri_rt_replace` the
//! reference the place held leaves with the bytes written to the caller's
//! storage, and the one the new value carried stays with the bytes written
//! into the place, so no count changes: the compiler has already funded the
//! place's new reference and hands the old one to the caller. In
//! `miri_rt_swap` each reference moves to the other place with its bytes.

use std::ptr;

/// Write the `place_bytes` bytes at `place` into `old`, then the bytes at
/// `new` into `place`.
///
/// The three widths are one value's, so they agree; a call where they do not
/// is a compiler defect, and the process stops with a report rather than
/// write a part of a value or past one.
///
/// # Safety
/// - `place` must be readable and writable for `place_bytes` bytes.
/// - `new` must be readable for `new_bytes` bytes.
/// - `old` must be writable for `old_bytes` bytes.
#[no_mangle]
pub unsafe extern "C" fn miri_rt_replace(
    place: *mut u8,
    place_bytes: usize,
    new: *const u8,
    new_bytes: usize,
    old: *mut u8,
    old_bytes: usize,
) {
    if place_bytes != new_bytes || place_bytes != old_bytes {
        eprintln!(
            "Runtime error: a value of {place_bytes} bytes was replaced by one of {new_bytes} bytes into storage of {old_bytes} bytes"
        );
        std::process::abort();
    }
    ptr::copy(place, old, place_bytes);
    ptr::copy(new, place, place_bytes);
}

/// Exchange the `first_bytes` bytes at `first` with the `second_bytes` bytes
/// at `second`.
///
/// The two widths are one type's, so they agree; a call where they do not is a
/// compiler defect, and the process stops with a report rather than exchange a
/// part of a value.
///
/// # Safety
/// - `first` must be readable and writable for `first_bytes` bytes.
/// - `second` must be readable and writable for `second_bytes` bytes.
/// - The two ranges must not overlap.
#[no_mangle]
pub unsafe extern "C" fn miri_rt_swap(
    first: *mut u8,
    first_bytes: usize,
    second: *mut u8,
    second_bytes: usize,
) {
    if first_bytes != second_bytes {
        eprintln!(
            "Runtime error: a value of {first_bytes} bytes was exchanged with one of {second_bytes} bytes"
        );
        std::process::abort();
    }
    ptr::swap_nonoverlapping(first, second, first_bytes);
}

#[cfg(test)]
mod tests {
    use super::{miri_rt_replace, miri_rt_swap};

    #[test]
    fn a_swap_leaves_each_place_holding_what_the_other_held() {
        let mut first = [1u8, 2, 3, 4, 5];
        let mut second = [6u8, 7, 8, 9, 10];
        unsafe {
            miri_rt_swap(
                first.as_mut_ptr(),
                first.len(),
                second.as_mut_ptr(),
                second.len(),
            );
        }
        assert_eq!(first, [6, 7, 8, 9, 10]);
        assert_eq!(second, [1, 2, 3, 4, 5]);
    }

    #[test]
    fn the_old_bytes_reach_the_storage_and_the_new_ones_the_place() {
        let mut place = 7u64.to_ne_bytes();
        let new = 9u64.to_ne_bytes();
        let mut old = [0u8; 8];
        unsafe {
            miri_rt_replace(
                place.as_mut_ptr(),
                place.len(),
                new.as_ptr(),
                new.len(),
                old.as_mut_ptr(),
                old.len(),
            );
        }
        assert_eq!(u64::from_ne_bytes(old), 7);
        assert_eq!(u64::from_ne_bytes(place), 9);
    }
}
