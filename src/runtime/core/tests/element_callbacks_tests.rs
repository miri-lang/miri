// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The contract between a container and the functions its elements are
//! released and copied through: each is handed the address of a slot, whatever
//! the slot holds, and a clone works in place.
//!
//! Most tests here store an element three words wide, two of them counted
//! strings. Nothing but the registered functions knows where those two sit, so
//! a container that read a reference out of the slot itself would release or
//! count the wrong word, or only the first. Each test follows the strings'
//! counts through one operation: the test holds each string once, and every
//! other count belongs to a container or to an element handed out of one.

mod element_slot;

use element_slot::run_on_slot;
use miri_runtime_core::rc::{incref, RC_HEADER_SIZE};
use miri_runtime_core::*;
use std::mem::MaybeUninit;

const WORD: usize = std::mem::size_of::<usize>();

/// An element held by value in its slot, with a counted string on either side
/// of a plain number.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct Entry {
    name: *mut MiriString,
    weight: u64,
    note: *mut MiriString,
}

const WIDTH: usize = std::mem::size_of::<Entry>();

/// Releases the two strings of the entry in the slot, each as an element that
/// is a string is released: by the address it sits at.
unsafe extern "C" fn drop_entry(slot: *mut u8) {
    let entry = slot as *mut Entry;
    miri_rt_string_decref_element(&raw mut (*entry).name as *mut u8);
    miri_rt_string_decref_element(&raw mut (*entry).note as *mut u8);
}

/// Makes the bits in the slot an entry of its own by counting both its strings.
unsafe extern "C" fn clone_entry(slot: *mut u8) {
    let entry = slot as *mut Entry;
    incref((*entry).name as *mut u8);
    incref((*entry).note as *mut u8);
}

fn drop_fn() -> usize {
    drop_entry as *const () as usize
}

fn clone_fn() -> usize {
    clone_entry as *const () as usize
}

unsafe fn string(text: &str) -> *mut MiriString {
    miri_rt_string_from_raw(text.as_ptr(), text.len())
}

unsafe fn count(string: *mut MiriString) -> usize {
    *(string as *const u8).sub(RC_HEADER_SIZE).cast::<usize>()
}

/// The two strings of an entry, each held once by the test for as long as this
/// lives.
struct Strings {
    entry: Entry,
}

impl Strings {
    unsafe fn new(weight: u64) -> Self {
        let (name, note) = (string("a name"), string("a note"));
        Self {
            entry: Entry { name, weight, note },
        }
    }

    /// An entry to give away: its strings are counted once more.
    unsafe fn donated(&self) -> Entry {
        let mut entry = self.entry;
        clone_entry(&raw mut entry as *mut u8);
        entry
    }

    /// How many entries hold both strings, beside the test's own hold.
    #[track_caller]
    fn held(&self) -> usize {
        let (name, note) = unsafe { (count(self.entry.name), count(self.entry.note)) };
        assert_eq!(name, note, "both strings are counted alike");
        name - 1
    }
}

impl Drop for Strings {
    fn drop(&mut self) {
        // SAFETY: the test's own hold is the one left; `held` checks the rest.
        unsafe { drop_entry(&raw mut self.entry as *mut u8) }
    }
}

fn bytes<T>(value: &T) -> *const u8 {
    value as *const T as *const u8
}

/// The entry an entry point that hands one out writes.
unsafe fn handed_out(write: impl FnOnce(*mut u8)) -> Entry {
    let mut out = MaybeUninit::<Entry>::uninit();
    write(out.as_mut_ptr() as *mut u8);
    out.assume_init()
}

unsafe fn list_of(elements: &[&Strings]) -> *mut MiriList {
    let list = miri_rt_list_new(WIDTH);
    miri_rt_list_set_elem_drop_fn(list, drop_fn());
    miri_rt_list_set_elem_clone_fn(list, clone_fn());
    for strings in elements {
        miri_rt_list_push(list, bytes(&strings.donated()), WIDTH);
    }
    list
}

unsafe fn array_of(elements: &[&Strings]) -> *mut MiriArray {
    let array = miri_rt_array_new(elements.len(), WIDTH);
    miri_rt_array_set_elem_drop_fn(array, drop_fn());
    miri_rt_array_set_elem_clone_fn(array, clone_fn());
    for (index, strings) in elements.iter().enumerate() {
        miri_rt_array_set_val(array, index, bytes(&strings.donated()), WIDTH);
    }
    array
}

unsafe fn set_of(elements: &[&Strings]) -> *mut MiriSet {
    let set = miri_rt_set_new(WIDTH);
    miri_rt_set_set_elem_drop_fn(set, drop_fn());
    miri_rt_set_set_elem_clone_fn(set, clone_fn());
    for strings in elements {
        miri_rt_set_add(set, bytes(&strings.donated()), WIDTH);
    }
    set
}

/// A map from entries to entries.
unsafe fn map_of(entries: &[(&Strings, &Strings)]) -> *mut MiriMap {
    let map = miri_rt_map_new(WIDTH, WIDTH, 0);
    miri_rt_map_set_key_drop_fn(map, drop_fn());
    miri_rt_map_set_key_clone_fn(map, clone_fn());
    miri_rt_map_set_val_drop_fn(map, drop_fn());
    miri_rt_map_set_val_clone_fn(map, clone_fn());
    for (key, value) in entries {
        store(map, key, value);
    }
    map
}

unsafe fn store(map: *mut MiriMap, key: &Strings, value: &Strings) {
    let (key, value) = (key.donated(), value.donated());
    miri_rt_map_set(map, bytes(&key), WIDTH, bytes(&value), WIDTH);
}

#[test]
fn a_list_releases_each_element_it_lets_go_of() {
    unsafe {
        let (a, b, c) = (Strings::new(1), Strings::new(2), Strings::new(3));
        let list = list_of(&[&a, &b]);
        assert_eq!((a.held(), b.held()), (1, 1));

        miri_rt_list_set(list, 0, bytes(&c.donated()), WIDTH);
        assert_eq!((a.held(), b.held(), c.held()), (0, 1, 1), "overwritten");

        miri_rt_list_remove(list, 1);
        assert_eq!((b.held(), c.held()), (0, 1), "removed");

        miri_rt_list_clear(list);
        assert_eq!(c.held(), 0, "cleared");

        miri_rt_list_push(list, bytes(&a.donated()), WIDTH);
        run_on_slot(miri_rt_list_decref_element, list);
        assert_eq!(a.held(), 0, "released with the list");
    }
}

#[test]
fn a_list_moves_an_element_out_without_releasing_it() {
    unsafe {
        let a = Strings::new(1);
        let list = list_of(&[&a]);
        let mut out = handed_out(|out| miri_rt_list_take_out(list, 0, out, WIDTH));
        assert_eq!((out, a.held()), (a.entry, 1));
        drop_entry(&raw mut out as *mut u8);
        run_on_slot(miri_rt_list_decref_element, list);
        assert_eq!(a.held(), 0);
    }
}

#[test]
fn a_list_copies_every_member_of_an_element() {
    unsafe {
        let (a, b) = (Strings::new(1), Strings::new(2));
        let list = list_of(&[&a]);
        miri_rt_list_push_copy(list, bytes(&b.entry), WIDTH);
        assert_eq!((a.held(), b.held()), (1, 1), "a lent element is copied");

        let copy = miri_rt_list_clone(list);
        assert_eq!((a.held(), b.held()), (2, 2));
        assert_eq!(*(miri_rt_list_get(copy, 1) as *const Entry), b.entry);

        run_on_slot(miri_rt_list_decref_element, list);
        assert_eq!((a.held(), b.held()), (1, 1), "the copy owns its own");
        run_on_slot(miri_rt_list_decref_element, copy);
        assert_eq!((a.held(), b.held()), (0, 0));
    }
}

#[test]
fn a_list_built_from_an_array_shares_each_element() {
    unsafe {
        let (a, b) = (Strings::new(1), Strings::new(2));
        let array = array_of(&[&a, &b]);
        let list = miri_rt_list_new_from_managed_array(array, 2, WIDTH);
        assert_eq!((a.held(), b.held()), (2, 2));
        miri_rt_array_free(array);
        assert_eq!((a.held(), b.held()), (1, 1));
        run_on_slot(miri_rt_list_decref_element, list);
        assert_eq!((a.held(), b.held()), (0, 0));
    }
}

#[test]
fn an_array_releases_each_element_it_lets_go_of() {
    unsafe {
        let (a, b, c) = (Strings::new(1), Strings::new(2), Strings::new(3));
        let array = array_of(&[&a, &b]);
        assert_eq!((a.held(), b.held()), (1, 1));

        miri_rt_array_set_val(array, 0, bytes(&c.donated()), WIDTH);
        assert_eq!((a.held(), b.held(), c.held()), (0, 1, 1), "overwritten");

        // A fill stores the same bits in every slot: one hold for each.
        let filled = a.donated();
        a.donated();
        miri_rt_array_fill(array, bytes(&filled));
        assert_eq!((a.held(), b.held(), c.held()), (2, 0, 0), "filled over");

        miri_rt_array_free(array);
        assert_eq!(a.held(), 0, "released with the array");
    }
}

#[test]
fn an_array_copies_and_slices_every_member_of_an_element() {
    unsafe {
        let (a, b) = (Strings::new(1), Strings::new(2));
        let array = array_of(&[&a, &b]);

        let copy = miri_rt_array_clone(array);
        assert_eq!((a.held(), b.held()), (2, 2));
        run_on_slot(miri_rt_array_decref_element, copy);
        assert_eq!((a.held(), b.held()), (1, 1));

        let slice = miri_rt_array_slice(array, 1, 2);
        assert_eq!((a.held(), b.held()), (1, 2));
        miri_rt_array_free(array);
        assert_eq!((a.held(), b.held()), (0, 1), "the slice owns its own");
        run_on_slot(miri_rt_list_decref_element, slice);
        assert_eq!(b.held(), 0);
    }
}

#[test]
fn a_set_releases_each_element_it_lets_go_of() {
    unsafe {
        let (a, b) = (Strings::new(1), Strings::new(2));
        let set = set_of(&[&a, &b]);
        assert_eq!((a.held(), b.held()), (1, 1));

        assert_eq!(miri_rt_set_add(set, bytes(&a.donated()), WIDTH), 0);
        assert_eq!(a.held(), 1, "a duplicate is released, the stored one kept");

        assert_eq!(miri_rt_set_remove(set, bytes(&a.entry), WIDTH), 1);
        assert_eq!((a.held(), b.held()), (0, 1), "removed");

        miri_rt_set_clear(set);
        assert_eq!(b.held(), 0, "cleared");

        miri_rt_set_add(set, bytes(&a.donated()), WIDTH);
        run_on_slot(miri_rt_set_decref_element, set);
        assert_eq!(a.held(), 0, "released with the set");
    }
}

#[test]
fn a_set_copies_every_member_of_an_element() {
    unsafe {
        let a = Strings::new(1);
        let set = set_of(&[]);
        assert_eq!(miri_rt_set_add_copy(set, bytes(&a.entry), WIDTH), 1);
        assert_eq!(a.held(), 1, "a lent element is copied");
        assert_eq!(miri_rt_set_add_copy(set, bytes(&a.entry), WIDTH), 0);
        assert_eq!(a.held(), 1, "one the set holds is not");

        let copy = miri_rt_set_clone(set);
        assert_eq!(a.held(), 2);
        miri_rt_set_free(copy);

        let slot = miri_rt_set_next_slot(set, 0);
        let mut out = handed_out(|out| miri_rt_set_element_in_slot(set, slot, out, WIDTH));
        assert_eq!((out, a.held()), (a.entry, 2), "the caller owns what it got");
        miri_rt_set_free(set);
        assert_eq!(a.held(), 1);
        drop_entry(&raw mut out as *mut u8);
        assert_eq!(a.held(), 0);
    }
}

#[test]
fn a_map_releases_each_key_and_value_it_lets_go_of() {
    unsafe {
        let (k, l) = (Strings::new(1), Strings::new(2));
        let (v, w) = (Strings::new(3), Strings::new(4));
        let held = || (k.held(), l.held(), v.held(), w.held());
        let map = map_of(&[(&k, &v), (&l, &w)]);
        assert_eq!(held(), (1, 1, 1, 1));

        store(map, &k, &w);
        assert_eq!(held(), (1, 1, 0, 2), "the entry written over is released");

        assert_eq!(miri_rt_map_remove(map, bytes(&k.entry), WIDTH), 1);
        assert_eq!(held(), (0, 1, 0, 1), "removed");

        miri_rt_map_clear(map);
        assert_eq!(held(), (0, 0, 0, 0), "cleared");

        store(map, &k, &v);
        run_on_slot(miri_rt_map_decref_element, map);
        assert_eq!(held(), (0, 0, 0, 0), "released with the map");
    }
}

#[test]
fn a_map_copies_every_member_of_a_key_and_a_value() {
    unsafe {
        let (k, v) = (Strings::new(1), Strings::new(2));
        let map = map_of(&[]);
        miri_rt_map_set_copy(map, bytes(&k.entry), WIDTH, bytes(&v.entry), WIDTH);
        assert_eq!((k.held(), v.held()), (1, 1), "a lent entry is copied");
        miri_rt_map_set_copy(map, bytes(&k.entry), WIDTH, bytes(&v.entry), WIDTH);
        assert_eq!((k.held(), v.held()), (1, 1), "over the one it replaces");

        let copy = miri_rt_map_clone(map);
        assert_eq!((k.held(), v.held()), (2, 2));
        run_on_slot(miri_rt_map_decref_element, map);
        assert_eq!((k.held(), v.held()), (1, 1), "the copy owns its own");
        run_on_slot(miri_rt_map_decref_element, copy);
        assert_eq!((k.held(), v.held()), (0, 0));
    }
}

#[test]
fn a_map_hands_out_a_key_and_a_value_the_caller_owns() {
    unsafe {
        let (k, v) = (Strings::new(1), Strings::new(2));
        let map = map_of(&[(&k, &v)]);
        let slot = miri_rt_map_next_slot(map, 0);
        let mut owned = [
            handed_out(|out| miri_rt_map_get(map, bytes(&k.entry), WIDTH, out, WIDTH)),
            handed_out(|out| miri_rt_map_value_in_slot(map, slot, out, WIDTH)),
            handed_out(|out| miri_rt_map_key_in_slot(map, slot, out, WIDTH)),
        ];
        assert_eq!(owned, [v.entry, v.entry, k.entry]);
        assert_eq!((k.held(), v.held()), (2, 3));

        let lent = handed_out(|out| miri_rt_map_value_at(map, 0, out, WIDTH));
        assert_eq!(
            (lent, v.held()),
            (v.entry, 3),
            "a lent value is not counted"
        );

        for entry in &mut owned {
            drop_entry(entry as *mut Entry as *mut u8);
        }
        run_on_slot(miri_rt_map_decref_element, map);
        assert_eq!((k.held(), v.held()), (0, 0));
    }
}

/// A member may hold nothing: only the element's own functions know where it
/// sits, so they skip it, and the strings beside it are still followed.
#[test]
fn an_element_with_a_null_member_is_released_and_copied() {
    unsafe {
        let name = string("a name");
        let entry = Entry {
            name,
            weight: 7,
            note: std::ptr::null_mut(),
        };
        let list = list_of(&[]);
        miri_rt_list_push_copy(list, bytes(&entry), WIDTH);
        let copy = miri_rt_list_clone(list);
        assert_eq!(count(name), 3);
        run_on_slot(miri_rt_list_decref_element, list);
        run_on_slot(miri_rt_list_decref_element, copy);
        assert_eq!(count(name), 1);
        miri_rt_string_free(name);
    }
}

thread_local! {
    static HANDED: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
}

unsafe extern "C" fn record_slot(slot: *mut u8) {
    HANDED.with(|handed| handed.borrow_mut().push(slot as usize));
}

/// A container of one-word elements keeps the same contract: the callback gets
/// the address the element sits at, a null element's included.
#[test]
fn a_callback_is_handed_the_address_of_each_slot() {
    unsafe {
        let list = miri_rt_list_new(WORD);
        for word in [0xA000usize, 0, 0xB000] {
            miri_rt_list_push(list, bytes(&word), WORD);
        }
        miri_rt_list_set_elem_drop_fn(list, record_slot as *const () as usize);
        let slots: Vec<usize> = (0..3).map(|i| miri_rt_list_get(list, i) as usize).collect();
        miri_rt_list_clear(list);
        assert_eq!(HANDED.take(), slots);
        miri_rt_list_free(list);
    }
}

/// Replaces the string a slot refers to by a fresh one of the same text, as an
/// element type's own `clone` does.
unsafe extern "C" fn clone_string(slot: *mut u8) {
    let slot = slot as *mut *mut MiriString;
    *slot = miri_rt_string_clone(*slot);
}

/// A clone that makes a new value leaves it in the slot it was called on, and
/// the element it was made from stays as it was. A container handing out the
/// element it keeps counts it again rather than clone it.
#[test]
fn a_clone_replaces_the_reference_in_the_copy_alone() {
    unsafe {
        let text = string("kept");
        let map = miri_rt_map_new(WORD, WORD, 0);
        miri_rt_map_set_val_drop_fn(map, miri_rt_string_decref_element as *const () as usize);
        miri_rt_map_set_val_clone_fn(map, clone_string as *const () as usize);
        let key = 5usize;
        miri_rt_map_set_copy(map, bytes(&key), WORD, bytes(&text), WORD);

        let read = |map: *const MiriMap| {
            let mut out: *mut MiriString = std::ptr::null_mut();
            let slot = &raw mut out as *mut u8;
            miri_rt_map_get(map, bytes(&key), WORD, slot, WORD);
            out
        };
        let stored = read(map);
        assert_ne!(stored, text, "the map stores the clone");
        assert_eq!((count(text), count(stored)), (1, 2), "and hands out itself");

        let copy = miri_rt_map_clone(map);
        let copied = read(copy);
        assert_ne!(copied, stored, "a copy of the map clones again");
        assert_eq!((count(stored), count(copied)), (2, 2));

        for held in [text, stored, copied] {
            run_on_slot(miri_rt_string_decref_element, held);
        }
        run_on_slot(miri_rt_map_decref_element, map);
        run_on_slot(miri_rt_map_decref_element, copy);
    }
}

/// The clone function of an element that is a collection puts a clone of the
/// collection in the slot, and leaves a slot with no collection as it is.
#[test]
fn a_collection_element_is_cloned_in_its_slot() {
    unsafe {
        let (a, k) = (Strings::new(1), Strings::new(2));

        let list = list_of(&[&a]);
        let list_copy = run_on_slot(miri_rt_list_clone_element, list);
        assert_ne!(list_copy, list);
        assert_eq!((miri_rt_list_len(list_copy), a.held()), (1, 2));
        run_on_slot(miri_rt_list_decref_element, list);
        run_on_slot(miri_rt_list_decref_element, list_copy);

        let set = set_of(&[&a]);
        let set_copy = run_on_slot(miri_rt_set_clone_element, set);
        assert_ne!(set_copy, set);
        assert_eq!((miri_rt_set_len(set_copy), a.held()), (1, 2));
        run_on_slot(miri_rt_set_decref_element, set);
        run_on_slot(miri_rt_set_decref_element, set_copy);

        let map = map_of(&[(&k, &a)]);
        let map_copy = run_on_slot(miri_rt_map_clone_element, map);
        assert_ne!(map_copy, map);
        assert_eq!((miri_rt_map_len(map_copy), k.held(), a.held()), (1, 2, 2));
        run_on_slot(miri_rt_map_decref_element, map);
        run_on_slot(miri_rt_map_decref_element, map_copy);
        assert_eq!((k.held(), a.held()), (0, 0));

        let none = std::ptr::null_mut::<MiriList>();
        assert!(run_on_slot(miri_rt_list_clone_element, none).is_null());
        assert!(run_on_slot(miri_rt_list_decref_element, none).is_null());
    }
}

/// The environment variable that makes the next test the process that copies.
const COPIES_WITHOUT_CLONE: &str = "ELEMENT_CALLBACKS_COPIES_WITHOUT_CLONE";

/// A counted element wider than a word that no clone was registered for cannot
/// be copied: storing its bits twice would release its strings twice. The
/// container reports the compiler defect and stops instead.
#[test]
fn copying_a_wide_counted_element_with_no_clone_stops_the_process() {
    if std::env::var_os(COPIES_WITHOUT_CLONE).is_some() {
        unsafe {
            let a = Strings::new(1);
            let list = miri_rt_list_new(WIDTH);
            miri_rt_list_set_elem_drop_fn(list, drop_fn());
            miri_rt_list_push_copy(list, bytes(&a.entry), WIDTH);
        }
        return;
    }
    let this_test = "copying_a_wide_counted_element_with_no_clone_stops_the_process";
    let output = std::env::current_exe()
        .and_then(|test_binary| {
            std::process::Command::new(test_binary)
                .args(["--exact", this_test, "--nocapture"])
                .env(COPIES_WITHOUT_CLONE, "1")
                .output()
        })
        .expect("the test binary runs itself");
    let report = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "the copy went through");
    assert!(
        report.contains("copied a counted element of 24 bytes it was handed no clone for"),
        "{report}"
    );
}
