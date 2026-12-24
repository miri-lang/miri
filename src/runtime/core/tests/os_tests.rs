// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Unit tests for OS environment operations and thread safety.

use miri_runtime_core::{
    miri_rt_env_get, miri_rt_env_has, miri_rt_env_set, miri_rt_string_free,
    miri_rt_string_from_raw, MiriString,
};
use std::ffi::{CStr, CString};
use std::thread;

/// A runtime string holding `text`, which the caller frees.
fn runtime_string(text: &str) -> *mut MiriString {
    unsafe { miri_rt_string_from_raw(text.as_ptr(), text.len()) }
}

/// The value the C library's `getenv` reports for `name`, which is what an
/// in-process C library would read.
fn c_level_value(name: &str) -> Option<String> {
    let name = CString::new(name).ok()?;
    // SAFETY: `name` is NUL-terminated; the returned pointer is copied out at once.
    let value = unsafe { libc::getenv(name.as_ptr()) };
    if value.is_null() {
        return None;
    }
    // SAFETY: a non-null `getenv` result is a NUL-terminated string.
    Some(
        unsafe { CStr::from_ptr(value) }
            .to_string_lossy()
            .into_owned(),
    )
}

/// What `miri_rt_env_get` reports for `name`.
fn table_value(name: *const MiriString) -> String {
    unsafe {
        let read = miri_rt_env_get(name);
        let value = (*read).as_str().to_owned();
        miri_rt_string_free(read);
        value
    }
}

#[test]
fn env_set_replaces_a_started_with_variable_without_touching_the_process_environment() {
    let Some(before) = c_level_value("PATH") else {
        panic!("the test runner starts the tests with PATH set");
    };
    let name = runtime_string("PATH");
    let value = runtime_string("/written/to/the/runtime/table");

    let replaced = unsafe { miri_rt_env_set(name, value) };

    assert_eq!(
        replaced, 1,
        "PATH was copied in at load, so the set replaces it"
    );
    assert_eq!(table_value(name), "/written/to/the/runtime/table");
    assert_eq!(c_level_value("PATH"), Some(before));
    unsafe {
        miri_rt_string_free(name);
        miri_rt_string_free(value);
    }
}

#[test]
fn env_set_of_a_new_variable_is_seen_by_env_has_but_not_by_getenv() {
    let variable = "MIRI_ENV_TABLE_ONLY_VARIABLE";
    assert_eq!(c_level_value(variable), None);
    let name = runtime_string(variable);
    let value = runtime_string("table only");

    let replaced = unsafe { miri_rt_env_set(name, value) };

    assert_eq!(replaced, 0);
    assert_eq!(unsafe { miri_rt_env_has(name) }, 1);
    assert_eq!(table_value(name), "table only");
    assert_eq!(c_level_value(variable), None);
    unsafe {
        miri_rt_string_free(name);
        miri_rt_string_free(value);
    }
}

#[test]
fn test_concurrent_env_operations() {
    let num_threads = 10;
    let iterations = 100;

    let handles: Vec<_> = (0..num_threads)
        .map(|t| {
            thread::spawn(move || {
                let var_name = format!("MIRI_CONCURRENT_TEST_VAR_{}", t % 3);
                let name_ptr =
                    unsafe { miri_rt_string_from_raw(var_name.as_ptr(), var_name.len()) };

                for i in 0..iterations {
                    let val_str = format!("val_{}_{}", t, i);
                    let val_ptr =
                        unsafe { miri_rt_string_from_raw(val_str.as_ptr(), val_str.len()) };

                    unsafe {
                        let _ = miri_rt_env_set(name_ptr, val_ptr);
                        let _ = miri_rt_env_has(name_ptr);
                        let res_ptr = miri_rt_env_get(name_ptr);
                        miri_rt_string_free(res_ptr);
                        miri_rt_string_free(val_ptr);
                    }
                }

                unsafe {
                    miri_rt_string_free(name_ptr);
                }
            })
        })
        .collect();

    for handle in handles {
        handle
            .join()
            .expect("Thread panicked during concurrent env test");
    }
}
