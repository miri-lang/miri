// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Runtime function name constants, and how a runtime call's arguments are
//! spelled for the runtime.
//!
//! Centralizes every `miri_rt_*` symbol name so that renaming a runtime
//! function requires changing exactly one place in the compiler rather than
//! hunting down scattered string literals.
//!
//! # Naming convention
//!
//! All runtime symbols follow the pattern `miri_rt_{type}_{operation}`,
//! all lowercase.  They are exported from the runtime static library as
//! `#[no_mangle] pub extern "C"` functions.
//!
//! Examples: `miri_rt_list_push`, `miri_rt_string_len`, `miri_rt_map_clear`.
//!
//! # Drift prevention
//!
//! Every symbol declared as `runtime "core" fn` in a stdlib `.mi` file must
//! have a matching constant in [`rt`].  The test in
//! `tests/stdlib/runtime_fns_sync.rs` enforces this automatically.
//!
//! # What an entry point does
//!
//! Nothing here says what an entry point does with its arguments: that is its
//! record, a [`RuntimeEffect`] its `runtime` declaration states or the
//! compiler's own table gives, carried on every call to it. Only how each
//! argument travels follows from the record here ([`param_abi`]).

/// The prefix of every symbol a Miri runtime library exports. The libraries
/// are linked statically into every program, so a call to such a symbol may be
/// a direct branch rather than a load of its address from the GOT.
pub const RUNTIME_SYMBOL_PREFIX: &str = "miri_rt_";

/// Constants for all `miri_rt_*` runtime symbols.
pub mod rt {
    // Test-only simulations
    /// Test-only: leaks one class block to verify the leak check's and the heap
    /// guard's leak reports. It now leaks a class block rather than unbalancing a closure counter;
    /// the name is kept because runtime function names are write-once.
    pub const CLOSURE_SIMULATE_LEAK: &str = "miri_rt_test_simulate_closure_leak";
    /// Test-only: frees one allocation twice to verify the heap guard's
    /// double-free trap.
    pub const SIMULATE_DOUBLE_FREE: &str = "miri_rt_test_simulate_double_free";
    /// Test-only: hands the receiver uniqueness check a block two references
    /// hold, to verify it stops the program.
    pub const SIMULATE_SHARED_RECEIVER: &str = "miri_rt_test_simulate_shared_receiver";
    /// Test-only: gives a block whose release runs a drop hook a second
    /// holder, to verify the increment check stops the program.
    pub const SIMULATE_SHARED_HOOKED_BLOCK: &str = "miri_rt_test_simulate_shared_hooked_block";
    /// Test-only: hands the heap guard's entry check a released block, to
    /// verify it reports a use after free.
    pub const SIMULATE_USE_AFTER_FREE: &str = "miri_rt_test_simulate_use_after_free";
    /// Test-only: frees a closure outright so the release compiled code makes
    /// afterwards is a double release the heap guard must report.
    pub const SIMULATE_CLOSURE_OVER_RELEASE: &str = "miri_rt_test_simulate_closure_over_release";
    /// Test-only: frees a block compiled code allocated inline — a class
    /// instance, a tuple, an option — outright, so the release compiled code
    /// makes afterwards is a double release the heap guard must report.
    pub const SIMULATE_INLINE_OVER_RELEASE: &str = "miri_rt_test_simulate_inline_over_release";
    /// Compiler-internal: allocates the block of a value compiled code lays
    /// out itself — a class instance, a tuple, an Option, an enum payload, a
    /// closure environment — not in stdlib. The block's first word holds its
    /// size; the rest is unspecified.
    pub const BLOCK_ALLOC: &str = "miri_rt_block_alloc";
    /// Compiler-internal: releases a block [`BLOCK_ALLOC`] returned, not in
    /// stdlib.
    pub const BLOCK_FREE: &str = "miri_rt_block_free";
    /// Compiler-internal: registers an inline allocation with the heap guard,
    /// not in stdlib. Covers class instances, tuples, Options, enum payloads
    /// and closure environments, which codegen lays out itself.
    pub const CLASS_ALLOC_TRACK: &str = "miri_rt_class_alloc_track";
    /// Compiler-internal: witnesses an inline release for the heap guard, not
    /// in stdlib. Paired with [`CLASS_ALLOC_TRACK`].
    pub const CLASS_FREE_TRACK: &str = "miri_rt_class_free_track";
    /// Compiler-internal: lets the heap guard see an inline release before it
    /// reads the released block, not in stdlib. Paired with [`CLASS_FREE_TRACK`].
    pub const RELEASE_CHECK: &str = "miri_rt_release_check";
    /// Compiler-internal: marks a block whose release runs a drop hook, so the
    /// increment check can see it gain a second holder, not in stdlib. Called
    /// only while the tracking state is on.
    pub const HOOKED_BLOCK_MARK: &str = "miri_rt_hooked_block_mark";
    /// Compiler-internal: stops the program when an increment compiled code
    /// made raised a marked block past one, not in stdlib. Called only while
    /// the tracking state is on. Paired with [`HOOKED_BLOCK_MARK`].
    pub const RETAIN_CHECK: &str = "miri_rt_retain_check";
    /// Compiler-internal: counts an increment compiled code made, for
    /// `MIRI_RC_STATS`, not in stdlib. Called only while the tracking state is on.
    pub const RC_STATS_DUP: &str = "miri_rt_rc_stats_dup";
    /// Compiler-internal: counts a decrement that reached zero, for
    /// `MIRI_RC_STATS`, not in stdlib. Called only while the tracking state is on.
    pub const RC_STATS_FREE: &str = "miri_rt_rc_stats_free";
    /// Compiler-internal: counts a copy a write through a path made of a value
    /// it found shared, for `MIRI_RC_STATS`, not in stdlib. Lowering calls it
    /// on the copy path; code generation emits it only while the tracking state
    /// is on, and not at all in a release build.
    pub const RC_STATS_COW_COPY: &str = "miri_rt_rc_stats_cow_copy";
    /// Compiler-internal: whether the heap guard can vouch that a word is the
    /// payload of a live block, not in stdlib. Asked only by the reference
    /// interpreter, about a word it first meets in memory the runtime wrote;
    /// with the guard off it answers yes for every word.
    pub const GUARD_IS_LIVE: &str = "miri_rt_guard_is_live";
    /// Compiler-internal: runtime byte telling compiled code whether either
    /// tracking hook above is worth calling. A data symbol, not a function —
    /// codegen loads it and branches, so an unobserved allocation pays a load
    /// rather than a call it cannot inline.
    pub const TRACKING_STATE: &str = "miri_rt_tracking_state";
    /// Compiler-internal: the nesting depth of the drop thunks now running.
    /// A data symbol compiled code loads and stores around a release.
    pub const RELEASE_DEPTH: &str = "miri_rt_release_depth";
    /// Compiler-internal: how many releases wait on the worklist. A data
    /// symbol compiled code reads before calling the drain.
    pub const RELEASE_PENDING: &str = "miri_rt_release_pending";
    /// Compiler-internal: queues an object to be dropped once the release in
    /// progress has unwound.
    pub const RELEASE_DEFER: &str = "miri_rt_release_defer";
    /// Compiler-internal: drops everything the worklist holds.
    pub const RELEASE_DRAIN: &str = "miri_rt_release_drain";
    /// Test-only: faults away from every stack.
    pub const SIMULATE_WILD_READ: &str = "miri_rt_test_simulate_wild_read";
    /// Compiler-internal: called once at the entry point of a release build,
    /// which carries none of the hooks above, not in stdlib. The runtime then
    /// keeps its own checks off to match and says so if one was asked for.
    pub const CHECKS_COMPILED_OUT: &str = "miri_rt_checks_compiled_out";
    /// Compiler-internal: called once at the entry point of a profile build,
    /// with the table of its compiled functions, not in stdlib. The runtime
    /// starts sampling when the environment asks for a profile.
    pub const PROFILE_INIT: &str = "miri_rt_profile_init";
    /// Compiler-internal: called where the program's entry point returns,
    /// with its status, not in stdlib. The runtime's shutdown routine
    /// flushes output, reports a pending device fault, writes the profile,
    /// runs the leak reports and ends the process.
    pub const SHUTDOWN: &str = "miri_rt_shutdown";
    /// Compiler-internal: answers whether a managed object has more than one
    /// reference, not in stdlib. Asked before a write into a struct, or into a
    /// collection reached through a field, so the write copies a shared value
    /// first instead of changing it under every other name that holds it.
    pub const RC_IS_SHARED: &str = "miri_rt_rc_is_shared";
    /// Puts a new value in the caller's place and writes the value the place
    /// held into the caller's storage, moving bytes only.
    pub const REPLACE: &str = "miri_rt_replace";
    /// Exchanges the values two of the caller's places hold, moving bytes only.
    pub const SWAP: &str = "miri_rt_swap";
    /// Compiler-internal: stops the program unless the collection receiver of
    /// a method that writes it is held by that call alone, not in stdlib.
    /// Asked where the method would otherwise copy its receiver on write: the
    /// caller made the receiver the method's own before calling it, so a
    /// copy would release a reference the method never held.
    pub const RECEIVER_UNIQUE: &str = "miri_rt_receiver_unique";

    // Array
    pub const ARRAY_NEW: &str = "miri_rt_array_new";
    pub const ARRAY_FREE: &str = "miri_rt_array_free";
    pub const ARRAY_LEN: &str = "miri_rt_array_len";
    pub const ARRAY_SET_VAL: &str = "miri_rt_array_set_val";
    pub const ARRAY_SORT: &str = "miri_rt_array_sort";
    pub const ARRAY_CLONE: &str = "miri_rt_array_clone";
    /// Compiler-internal: Copy-on-Write detach of a gpu binding's host array
    /// before a readback overwrites it, not in stdlib.
    pub const ARRAY_COW: &str = "miri_rt_array_cow";
    /// Compiler-internal: partial readback of `g.slice(range)`, not in stdlib.
    pub const ARRAY_SLICE: &str = "miri_rt_array_slice";
    /// Bounds-check panic helper the compiler calls for an index check; the
    /// stdlib declares it too, where a collection reports an index outside
    /// itself. Reports the bounds it was given as MER_RT_011 and ends the
    /// process.
    pub const ARRAY_PANIC_OOB: &str = "miri_rt_array_panic_oob";
    /// Compiler-internal: decrements the RC of an array element, not in stdlib.
    pub const ARRAY_DECREF_ELEMENT: &str = "miri_rt_array_decref_element";
    /// Compiler-internal: registers the element drop function on an array, not in stdlib.
    pub const ARRAY_SET_ELEM_DROP_FN: &str = "miri_rt_array_set_elem_drop_fn";
    /// Compiler-internal: registers the element clone function on an array, not in stdlib.
    pub const ARRAY_SET_ELEM_CLONE_FN: &str = "miri_rt_array_set_elem_clone_fn";
    /// Compiler-internal: registers the element comparator on an array, not in stdlib.
    pub const ARRAY_SET_ELEM_COMPARE_FN: &str = "miri_rt_array_set_elem_compare_fn";
    /// Compiler-internal: selects how an array reads its elements' bytes when
    /// sorting, not in stdlib.
    pub const ARRAY_SET_ELEM_ORDER_KIND: &str = "miri_rt_array_set_elem_order_kind";

    // List
    pub const LIST_NEW: &str = "miri_rt_list_new";
    pub const LIST_FREE: &str = "miri_rt_list_free";
    pub const LIST_LEN: &str = "miri_rt_list_len";
    pub const LIST_PUSH: &str = "miri_rt_list_push";
    pub const LIST_PUSH_COPY: &str = "miri_rt_list_push_copy";
    pub const LIST_POP: &str = "miri_rt_list_pop";
    pub const LIST_SET: &str = "miri_rt_list_set";
    pub const LIST_INSERT: &str = "miri_rt_list_insert";
    pub const LIST_REMOVE: &str = "miri_rt_list_remove";
    pub const LIST_TAKE_OUT: &str = "miri_rt_list_take_out";
    pub const LIST_CLEAR: &str = "miri_rt_list_clear";
    pub const LIST_RESERVE: &str = "miri_rt_list_reserve";
    pub const LIST_REVERSE: &str = "miri_rt_list_reverse";
    pub const LIST_SORT: &str = "miri_rt_list_sort";
    pub const LIST_SORT_BY: &str = "miri_rt_list_sort_by";
    pub const LIST_IS_EMPTY: &str = "miri_rt_list_is_empty";
    pub const LIST_CLONE: &str = "miri_rt_list_clone";
    /// Compiler-internal: Copy-on-Write check before mutation, not in stdlib.
    pub const LIST_COW: &str = "miri_rt_list_cow";
    /// Compiler-internal: constructs a list from a raw pointer, not in stdlib.
    pub const LIST_NEW_FROM_RAW: &str = "miri_rt_list_new_from_raw";
    /// Compiler-internal: constructs a list from a managed array, not in stdlib.
    pub const LIST_NEW_FROM_MANAGED_ARRAY: &str = "miri_rt_list_new_from_managed_array";
    /// Compiler-internal: releases the list an element slot refers to, not in
    /// stdlib.
    pub const LIST_DECREF_ELEMENT: &str = "miri_rt_list_decref_element";
    /// Compiler-internal: replaces the list an element slot refers to by a clone
    /// of it, not in stdlib.
    pub const LIST_CLONE_ELEMENT: &str = "miri_rt_list_clone_element";
    /// Compiler-internal: registers the element drop function, not in stdlib.
    pub const LIST_SET_ELEM_DROP_FN: &str = "miri_rt_list_set_elem_drop_fn";
    /// Compiler-internal: registers the element clone function, not in stdlib.
    pub const LIST_SET_ELEM_CLONE_FN: &str = "miri_rt_list_set_elem_clone_fn";
    /// Compiler-internal: registers the element comparator, not in stdlib.
    pub const LIST_SET_ELEM_COMPARE_FN: &str = "miri_rt_list_set_elem_compare_fn";
    /// Compiler-internal: selects how a list reads its elements' bytes when
    /// sorting, not in stdlib.
    pub const LIST_SET_ELEM_ORDER_KIND: &str = "miri_rt_list_set_elem_order_kind";

    // Map
    pub const MAP_NEW: &str = "miri_rt_map_new";
    pub const MAP_FREE: &str = "miri_rt_map_free";
    pub const MAP_LEN: &str = "miri_rt_map_len";
    pub const MAP_IS_EMPTY: &str = "miri_rt_map_is_empty";
    pub const MAP_SET: &str = "miri_rt_map_set";
    pub const MAP_SET_COPY: &str = "miri_rt_map_set_copy";
    pub const MAP_GET: &str = "miri_rt_map_get";
    pub const MAP_CONTAINS_KEY: &str = "miri_rt_map_contains_key";
    pub const MAP_SLOT_OF: &str = "miri_rt_map_slot_of";
    pub const MAP_VALUE_IN_SLOT: &str = "miri_rt_map_value_in_slot";
    pub const MAP_NEXT_SLOT: &str = "miri_rt_map_next_slot";
    pub const MAP_KEY_IN_SLOT: &str = "miri_rt_map_key_in_slot";
    pub const MAP_REMOVE: &str = "miri_rt_map_remove";
    pub const MAP_CLEAR: &str = "miri_rt_map_clear";
    pub const MAP_KEY_AT: &str = "miri_rt_map_key_at";
    pub const MAP_VALUE_AT: &str = "miri_rt_map_value_at";
    /// Compiler-internal: bounds-checked map lookup, not declared in stdlib.
    pub const MAP_GET_CHECKED: &str = "miri_rt_map_get_checked";
    /// Compiler-internal: writes an entry's own value back once it is changed,
    /// not declared in stdlib.
    pub const MAP_PUT_BACK: &str = "miri_rt_map_put_back";
    /// Compiler-internal: registers the value drop function, not in stdlib.
    pub const MAP_SET_VAL_DROP_FN: &str = "miri_rt_map_set_val_drop_fn";
    /// Compiler-internal: registers the key drop function, not in stdlib.
    pub const MAP_SET_KEY_DROP_FN: &str = "miri_rt_map_set_key_drop_fn";
    /// Compiler-internal: registers the value clone function, not in stdlib.
    pub const MAP_SET_VAL_CLONE_FN: &str = "miri_rt_map_set_val_clone_fn";
    /// Compiler-internal: registers how a copy of a map clones its keys.
    pub const MAP_SET_KEY_CLONE_FN: &str = "miri_rt_map_set_key_clone_fn";
    /// Compiler-internal: selects how keys are hashed and compared, not in stdlib.
    pub const MAP_SET_KEY_KIND: &str = "miri_rt_map_set_key_kind";
    /// Compiler-internal: matches keys through the key type's `equals`, not in stdlib.
    pub const MAP_SET_KEY_EQUALS_FN: &str = "miri_rt_map_set_key_equals_fn";
    /// Compiler-internal: hashes keys through the key type's `hash`, not in stdlib.
    pub const MAP_SET_KEY_HASH_FN: &str = "miri_rt_map_set_key_hash_fn";
    pub const MAP_CLONE: &str = "miri_rt_map_clone";
    /// Compiler-internal: Copy-on-Write check before mutation, not in stdlib.
    pub const MAP_COW: &str = "miri_rt_map_cow";
    /// Compiler-internal: releases the map an element slot refers to, not in
    /// stdlib.
    pub const MAP_DECREF_ELEMENT: &str = "miri_rt_map_decref_element";
    /// Compiler-internal: replaces the map an element slot refers to by a clone
    /// of it, not in stdlib.
    pub const MAP_CLONE_ELEMENT: &str = "miri_rt_map_clone_element";

    // Hash
    pub const HASH_COMBINE: &str = "miri_rt_hash_combine";
    /// Compiler-internal: the hash a derived `hash` takes of a float, not in stdlib.
    pub const FLOAT_HASH: &str = "miri_rt_float_hash";

    // Set
    pub const SET_NEW: &str = "miri_rt_set_new";
    pub const SET_FREE: &str = "miri_rt_set_free";
    pub const SET_LEN: &str = "miri_rt_set_len";
    pub const SET_ADD: &str = "miri_rt_set_add";
    pub const SET_ADD_COPY: &str = "miri_rt_set_add_copy";
    pub const SET_CONTAINS: &str = "miri_rt_set_contains";
    pub const SET_REMOVE: &str = "miri_rt_set_remove";
    pub const SET_CLEAR: &str = "miri_rt_set_clear";
    pub const SET_IS_EMPTY: &str = "miri_rt_set_is_empty";
    pub const SET_ELEMENT_AT: &str = "miri_rt_set_element_at";
    pub const SET_NEXT_SLOT: &str = "miri_rt_set_next_slot";
    pub const SET_ELEMENT_IN_SLOT: &str = "miri_rt_set_element_in_slot";
    pub const SET_CLONE: &str = "miri_rt_set_clone";
    /// Compiler-internal: Copy-on-Write check before mutation, not in stdlib.
    pub const SET_COW: &str = "miri_rt_set_cow";
    /// Compiler-internal: registers the element drop function, not in stdlib.
    pub const SET_SET_ELEM_DROP_FN: &str = "miri_rt_set_set_elem_drop_fn";
    /// Compiler-internal: registers the element clone function, not in stdlib.
    pub const SET_SET_ELEM_CLONE_FN: &str = "miri_rt_set_set_elem_clone_fn";
    /// Compiler-internal: selects how elements are hashed and compared, not in stdlib.
    pub const SET_SET_ELEM_KIND: &str = "miri_rt_set_set_elem_kind";
    /// Compiler-internal: matches elements through the element type's `equals`, not in stdlib.
    pub const SET_SET_ELEM_EQUALS_FN: &str = "miri_rt_set_set_elem_equals_fn";
    /// Compiler-internal: hashes elements through the element type's `hash`, not in stdlib.
    pub const SET_SET_ELEM_HASH_FN: &str = "miri_rt_set_set_elem_hash_fn";
    /// Compiler-internal: releases the set an element slot refers to, not in
    /// stdlib.
    pub const SET_DECREF_ELEMENT: &str = "miri_rt_set_decref_element";
    /// Compiler-internal: replaces the set an element slot refers to by a clone
    /// of it, not in stdlib.
    pub const SET_CLONE_ELEMENT: &str = "miri_rt_set_clone_element";

    // IO
    pub const PRINT: &str = "miri_rt_print";
    pub const PRINTLN: &str = "miri_rt_println";
    pub const EPRINT: &str = "miri_rt_eprint";
    pub const EPRINTLN: &str = "miri_rt_eprintln";
    pub const GET_LINE_END: &str = "miri_rt_get_line_end";
    pub const PANIC: &str = "miri_rt_panic";
    /// Compiler-internal: catch-and-validate a panic raised by a Miri closure.
    pub const ASSERT_PANICS: &str = "miri_rt_assert_panics";
    /// Compiler-internal: formats and aborts on a failed `assert(cond)`.
    pub const ASSERT_FAIL: &str = "miri_rt_assert_fail";
    /// Compiler-internal: formats and aborts on a failed `assert_eq(a, b)`.
    pub const ASSERT_EQ_FAIL: &str = "miri_rt_assert_eq_fail";
    /// Compiler-internal: formats and aborts on a failed `assert_ne(a, b)`.
    pub const ASSERT_NE_FAIL: &str = "miri_rt_assert_ne_fail";
    /// Compiler-internal: reports MER_RT_001 and ends the process.
    /// Replaces the Cranelift `trapz` instruction so the process terminates
    /// cleanly without raising SIGTRAP/SIGILL (which on macOS would spawn the
    /// `ReportCrash` daemon and serialize parallel test runs).
    pub const DIV_BY_ZERO_PANIC: &str = "miri_rt_div_by_zero_panic";
    /// Compiler-internal: reports MER_RT_002 and ends the process.
    /// Separate from division so the two are distinguishable in the envelope.
    pub const REM_BY_ZERO_PANIC: &str = "miri_rt_rem_by_zero_panic";
    /// Compiler-internal: reports MER_RT_003 and ends the process when an
    /// integer `+`, `-`, `*` or negation overflowed its type.
    pub const INTEGER_OVERFLOW_PANIC: &str = "miri_rt_integer_overflow_panic";
    /// Compiler-internal: reports MER_RT_013 and ends the process after the
    /// GPU runtime refused a kernel launch and printed why.
    pub const GPU_LAUNCH_FAILED_PANIC: &str = "miri_rt_gpu_launch_failed_panic";
    /// Compiler-internal: reports MER_RT_014 and ends the process. Fills a
    /// vtable slot, and backs a container's comparison thunk, for a method
    /// withheld at an instance its obligations were not checked at.
    pub const METHOD_NOT_CHECKED_PANIC: &str = "miri_rt_method_not_checked_panic";
    /// Compiler-internal: reports MER_RT_004 and ends the process when an
    /// argument does not satisfy its parameter's guard; takes the sentence
    /// naming the function, the parameter and the guard.
    pub const GUARD_FAILED_PANIC: &str = "miri_rt_guard_failed";
    /// Compiler-internal: reports MER_RT_019 and ends the process when a
    /// bound of a range a `for` loop steps through answers `steppable()` with
    /// `false`, before the loop's first pass.
    pub const RANGE_BOUND_NOT_STEPPABLE_PANIC: &str = "miri_rt_range_bound_not_steppable_panic";
    /// Compiler-internal: reports MER_RT_023 and ends the process when a
    /// `forall` range computed at run time runs downward or holds a negative
    /// index; takes the start, the end and whether the end is included.
    pub const FORALL_RANGE_INVALID_PANIC: &str = "miri_rt_forall_range_invalid_panic";

    // String
    pub const STRING_NEW: &str = "miri_rt_string_new";
    pub const STRING_FREE: &str = "miri_rt_string_free";
    /// Compiler-internal: RC-decrementing drop callback for string map keys.
    pub const STRING_DECREF_ELEMENT: &str = "miri_rt_string_decref_element";
    pub const STRING_LEN: &str = "miri_rt_string_len";
    pub const STRING_CHAR_COUNT: &str = "miri_rt_string_char_count";
    pub const STRING_IS_EMPTY: &str = "miri_rt_string_is_empty";
    pub const STRING_CONCAT: &str = "miri_rt_string_concat";
    /// Compiler-internal: `s = s + t` and `s += t` on a string a local holds,
    /// not in stdlib. Takes over the reference to `s` it is passed.
    pub const STRING_APPEND: &str = "miri_rt_string_append";
    /// Compiler-internal: a formatted string appending a signed integer's
    /// digits onto the text it holds, not in stdlib. Takes over that text.
    pub const STRING_APPEND_INT: &str = "miri_rt_string_append_int";
    /// Compiler-internal: the unsigned twin of [`STRING_APPEND_INT`].
    pub const STRING_APPEND_UINT: &str = "miri_rt_string_append_uint";
    /// Compiler-internal: the byte copy of an append compiled inline, not in
    /// stdlib.
    pub const STRING_COPY_BYTES: &str = "miri_rt_string_copy_bytes";
    pub const STRING_CLONE: &str = "miri_rt_string_clone";
    pub const STRING_EQUALS: &str = "miri_rt_string_equals";
    pub const STRING_HASH: &str = "miri_rt_string_hash";
    pub const STRING_COMPARE: &str = "miri_rt_string_compare";
    pub const STRING_CONTAINS: &str = "miri_rt_string_contains";
    pub const STRING_STARTS_WITH: &str = "miri_rt_string_starts_with";
    pub const STRING_ENDS_WITH: &str = "miri_rt_string_ends_with";
    pub const STRING_TO_LOWER: &str = "miri_rt_string_to_lower";
    pub const STRING_TO_UPPER: &str = "miri_rt_string_to_upper";
    pub const STRING_TRIM: &str = "miri_rt_string_trim";
    pub const STRING_TRIM_START: &str = "miri_rt_string_trim_start";
    pub const STRING_TRIM_END: &str = "miri_rt_string_trim_end";
    pub const STRING_REPLACE: &str = "miri_rt_string_replace";
    pub const STRING_SUBSTRING: &str = "miri_rt_string_substring";
    pub const STRING_REPEAT: &str = "miri_rt_string_repeat";
    pub const STRING_CHAR_AT: &str = "miri_rt_string_char_at";
    pub const STRING_SPLIT: &str = "miri_rt_string_split";
    pub const STRING_PIECE_COUNT: &str = "miri_rt_string_piece_count";
    pub const STRING_LINE_COUNT: &str = "miri_rt_string_line_count";
    pub const STRING_NEW_WALK: &str = "miri_rt_string_new_walk";
    pub const STRING_PIECE_AT: &str = "miri_rt_string_piece_at";
    pub const STRING_LINE_AT: &str = "miri_rt_string_line_at";
    pub const STRING_PIECE_INDEX: &str = "miri_rt_string_piece_index";
    pub const STRING_JOIN: &str = "miri_rt_string_join";
    pub const STRING_PARSE_INT: &str = "miri_rt_string_parse_int";
    pub const STRING_PARSE_INT_STATUS: &str = "miri_rt_string_parse_int_status";
    pub const STRING_PARSE_FLOAT: &str = "miri_rt_string_parse_float";
    pub const STRING_PARSE_FLOAT_STATUS: &str = "miri_rt_string_parse_float_status";
    pub const STRING_PARSE_STATUS: &str = "miri_rt_string_parse_status";
    pub const STRING_NEXT_CHAR_BOUNDARY: &str = "miri_rt_string_next_char_boundary";
    pub const STRING_CODE_AT: &str = "miri_rt_string_code_at";
    pub const STRING_INDEX_OF_ANY: &str = "miri_rt_string_index_of_any";
    pub const STRING_FROM_CODE_POINT: &str = "miri_rt_string_from_code_point";
    pub const STRING_NEXT_SCALAR: &str = "miri_rt_string_next_scalar";

    // String conversion
    /// Compiler-internal: used by the codegen for int → String coercions.
    pub const BOOL_TO_STRING: &str = "miri_rt_bool_to_string";
    /// Compiler-internal: used by the codegen for f64 → String coercions.
    pub const FLOAT_TO_STRING: &str = "miri_rt_float_to_string";
    /// Compiler-internal: used by the codegen for f32 → String coercions, so an
    /// f32 formats with its own shortest representation instead of the extra
    /// digits an f64 promotion would expose.
    pub const F32_TO_STRING: &str = "miri_rt_f32_to_string";
    /// Compiler-internal: used by the codegen for signed int → String coercions.
    pub const INT_TO_STRING: &str = "miri_rt_int_to_string";
    /// Compiler-internal: used by the codegen for unsigned int → String
    /// coercions, so a value >= 2^63 formats as its unsigned magnitude rather
    /// than a negative `i64`.
    pub const UINT_TO_STRING: &str = "miri_rt_uint_to_string";
    /// Compiler-internal: used by the codegen for signed 128-bit int → String
    /// coercions. Takes the value's address, because 128 bits do not fit the
    /// value word [`INT_TO_STRING`] is called with.
    pub const I128_TO_STRING: &str = "miri_rt_i128_to_string";
    /// Compiler-internal: used by the codegen for unsigned 128-bit int → String
    /// coercions, so a value >= 2^127 formats as its magnitude rather than a
    /// negative `i128`. Takes the value's address for the same reason as
    /// [`I128_TO_STRING`].
    pub const U128_TO_STRING: &str = "miri_rt_u128_to_string";
    /// Compiler-internal: a float written with a fixed count of decimals, for
    /// an f-string format spec such as `{x:.2f}`.
    pub const FORMAT_FIXED: &str = "miri_rt_format_fixed";
    /// Compiler-internal: an integer written in a radix, for an f-string
    /// format spec such as `{n:x}`.
    pub const FORMAT_RADIX: &str = "miri_rt_format_radix";
    /// Compiler-internal: interpolated text padded to a format spec's width.
    pub const FORMAT_PAD: &str = "miri_rt_format_pad";

    // 128-bit integer arithmetic
    /// Compiler-internal: 128-bit division and remainder, which the backend has
    /// no instruction for at that width. Operands travel as their two 64-bit
    /// halves and the result is written through a pointer, because a 128-bit
    /// value has no single register to arrive in.
    pub const I128_DIV: &str = "miri_rt_i128_div";
    pub const I128_REM: &str = "miri_rt_i128_rem";
    pub const U128_DIV: &str = "miri_rt_u128_div";
    pub const U128_REM: &str = "miri_rt_u128_rem";
    /// Compiler-internal: overflow-checked 128-bit multiplication, which the
    /// backend has no checked instruction for at that width.
    pub const I128_MUL: &str = "miri_rt_i128_mul";
    pub const U128_MUL: &str = "miri_rt_u128_mul";
    /// Compiler-internal: conversions between the 128-bit integers and the
    /// floats, which the backend has no instruction for at that width. A float
    /// converts by truncating and saturating, NaN to zero; the integer arrives
    /// as its two 64-bit halves and the float result is returned, while an
    /// integer result is written through a pointer.
    pub const F64_TO_I128: &str = "miri_rt_f64_to_i128";
    pub const F64_TO_U128: &str = "miri_rt_f64_to_u128";
    pub const I128_TO_F64: &str = "miri_rt_i128_to_f64";
    pub const U128_TO_F64: &str = "miri_rt_u128_to_f64";
    pub const I128_TO_F32: &str = "miri_rt_i128_to_f32";
    pub const U128_TO_F32: &str = "miri_rt_u128_to_f32";

    // Filesystem
    pub const FS_STATUS: &str = "miri_rt_fs_status";
    pub const FS_ERROR_MESSAGE: &str = "miri_rt_fs_error_message";
    pub const FS_EXISTS: &str = "miri_rt_fs_exists";
    pub const FS_READ_FILE: &str = "miri_rt_fs_read_file";
    pub const FS_WRITE_FILE: &str = "miri_rt_fs_write_file";
    pub const FS_APPEND_FILE: &str = "miri_rt_fs_append_file";
    pub const FS_LIST_DIR: &str = "miri_rt_fs_list_dir";
    pub const FS_CREATE_DIR: &str = "miri_rt_fs_create_dir";
    pub const FS_DELETE: &str = "miri_rt_fs_delete";
    pub const FS_CWD: &str = "miri_rt_fs_cwd";

    // OS / Environment
    pub const ENV_HAS: &str = "miri_rt_env_has";
    pub const ENV_GET: &str = "miri_rt_env_get";
    pub const ENV_SET: &str = "miri_rt_env_set";
    pub const ENV_STATUS: &str = "miri_rt_env_status";
    pub const ENV_ERROR_MESSAGE: &str = "miri_rt_env_error_message";
    pub const ARGS_COUNT: &str = "miri_rt_args_count";
    pub const ARGS_AT: &str = "miri_rt_args_at";
    /// Not in stdlib: the reference interpreter hands a program its own
    /// arguments, since it runs inside the compiler's process.
    pub const ARGS_SET: &str = "miri_rt_args_set";
    pub const PLATFORM: &str = "miri_rt_platform";

    // Process
    pub const EXIT: &str = "miri_rt_exit";

    // Time
    pub const NANOTIME: &str = "miri_rt_nanotime";
    pub const SLEEP_NANOS: &str = "miri_rt_sleep_nanos";

    // Regex
    pub const REGEX_COMPILE: &str = "miri_rt_regex_compile";
    pub const REGEX_COMPILE_STATUS: &str = "miri_rt_regex_compile_status";
    pub const REGEX_COMPILE_MESSAGE: &str = "miri_rt_regex_compile_message";
    pub const REGEX_FROM_VALIDATED_PATTERN: &str = "miri_rt_regex_from_validated_pattern";
    pub const REGEX_MATCHES: &str = "miri_rt_regex_matches";
    pub const REGEX_FIND: &str = "miri_rt_regex_find";
    pub const REGEX_FIND_FROM: &str = "miri_rt_regex_find_from";
    pub const REGEX_MATCH_START: &str = "miri_rt_regex_match_start";
    pub const REGEX_MATCH_END: &str = "miri_rt_regex_match_end";
    pub const REGEX_REPLACE: &str = "miri_rt_regex_replace";

    // Complete symbol table
    //
    // Every constant above must appear here.  The drift-check tests in
    // `tests/stdlib/runtime_fns_sync.rs` use this slice to verify:
    //   (a) every `runtime "core" fn` in a stdlib `.mi` file has an entry, and
    //   (b) every entry is exported from the compiled runtime library.
    pub const ALL: &[&str] = &[
        // Test-only simulations
        CLOSURE_SIMULATE_LEAK,
        SIMULATE_DOUBLE_FREE,
        SIMULATE_SHARED_RECEIVER,
        SIMULATE_SHARED_HOOKED_BLOCK,
        SIMULATE_USE_AFTER_FREE,
        SIMULATE_CLOSURE_OVER_RELEASE,
        SIMULATE_INLINE_OVER_RELEASE,
        BLOCK_ALLOC,
        BLOCK_FREE,
        CLASS_ALLOC_TRACK,
        CLASS_FREE_TRACK,
        RELEASE_CHECK,
        HOOKED_BLOCK_MARK,
        RETAIN_CHECK,
        RC_STATS_DUP,
        RC_STATS_FREE,
        RC_STATS_COW_COPY,
        GUARD_IS_LIVE,
        TRACKING_STATE,
        RELEASE_DEPTH,
        RELEASE_PENDING,
        RELEASE_DEFER,
        RELEASE_DRAIN,
        SIMULATE_WILD_READ,
        CHECKS_COMPILED_OUT,
        PROFILE_INIT,
        SHUTDOWN,
        RC_IS_SHARED,
        REPLACE,
        SWAP,
        RECEIVER_UNIQUE,
        // Array
        ARRAY_NEW,
        ARRAY_FREE,
        ARRAY_LEN,
        ARRAY_SET_VAL,
        ARRAY_SORT,
        ARRAY_CLONE,
        ARRAY_COW,
        ARRAY_SLICE,
        ARRAY_PANIC_OOB,
        ARRAY_DECREF_ELEMENT,
        ARRAY_SET_ELEM_DROP_FN,
        ARRAY_SET_ELEM_CLONE_FN,
        ARRAY_SET_ELEM_COMPARE_FN,
        ARRAY_SET_ELEM_ORDER_KIND,
        // List
        LIST_NEW,
        LIST_FREE,
        LIST_LEN,
        LIST_PUSH,
        LIST_PUSH_COPY,
        LIST_POP,
        LIST_SET,
        LIST_INSERT,
        LIST_REMOVE,
        LIST_TAKE_OUT,
        LIST_CLEAR,
        LIST_RESERVE,
        LIST_REVERSE,
        LIST_SORT,
        LIST_SORT_BY,
        LIST_IS_EMPTY,
        LIST_CLONE,
        LIST_COW,
        LIST_NEW_FROM_RAW,
        LIST_NEW_FROM_MANAGED_ARRAY,
        LIST_DECREF_ELEMENT,
        LIST_CLONE_ELEMENT,
        LIST_SET_ELEM_DROP_FN,
        LIST_SET_ELEM_CLONE_FN,
        LIST_SET_ELEM_COMPARE_FN,
        LIST_SET_ELEM_ORDER_KIND,
        // Map
        MAP_NEW,
        MAP_FREE,
        MAP_LEN,
        MAP_IS_EMPTY,
        MAP_SET,
        MAP_SET_COPY,
        MAP_GET,
        MAP_CONTAINS_KEY,
        MAP_SLOT_OF,
        MAP_VALUE_IN_SLOT,
        MAP_NEXT_SLOT,
        MAP_KEY_IN_SLOT,
        MAP_REMOVE,
        MAP_CLEAR,
        MAP_KEY_AT,
        MAP_VALUE_AT,
        MAP_CLONE,
        MAP_COW,
        MAP_GET_CHECKED,
        MAP_PUT_BACK,
        MAP_SET_VAL_DROP_FN,
        MAP_SET_KEY_DROP_FN,
        MAP_SET_VAL_CLONE_FN,
        MAP_SET_KEY_CLONE_FN,
        MAP_SET_KEY_KIND,
        MAP_SET_KEY_EQUALS_FN,
        MAP_SET_KEY_HASH_FN,
        MAP_DECREF_ELEMENT,
        MAP_CLONE_ELEMENT,
        // Set
        SET_NEW,
        SET_FREE,
        SET_LEN,
        SET_ADD,
        SET_ADD_COPY,
        SET_CONTAINS,
        SET_REMOVE,
        SET_CLEAR,
        SET_IS_EMPTY,
        SET_ELEMENT_AT,
        SET_NEXT_SLOT,
        SET_ELEMENT_IN_SLOT,
        SET_CLONE,
        SET_COW,
        SET_SET_ELEM_DROP_FN,
        SET_SET_ELEM_CLONE_FN,
        SET_SET_ELEM_KIND,
        SET_SET_ELEM_EQUALS_FN,
        SET_SET_ELEM_HASH_FN,
        // Hash
        HASH_COMBINE,
        FLOAT_HASH,
        SET_DECREF_ELEMENT,
        SET_CLONE_ELEMENT,
        // IO
        PRINT,
        PRINTLN,
        EPRINT,
        EPRINTLN,
        GET_LINE_END,
        PANIC,
        ASSERT_PANICS,
        ASSERT_FAIL,
        ASSERT_EQ_FAIL,
        ASSERT_NE_FAIL,
        DIV_BY_ZERO_PANIC,
        REM_BY_ZERO_PANIC,
        INTEGER_OVERFLOW_PANIC,
        GPU_LAUNCH_FAILED_PANIC,
        METHOD_NOT_CHECKED_PANIC,
        GUARD_FAILED_PANIC,
        RANGE_BOUND_NOT_STEPPABLE_PANIC,
        FORALL_RANGE_INVALID_PANIC,
        // Filesystem
        FS_STATUS,
        FS_ERROR_MESSAGE,
        FS_EXISTS,
        FS_READ_FILE,
        FS_WRITE_FILE,
        FS_APPEND_FILE,
        FS_LIST_DIR,
        FS_CREATE_DIR,
        FS_DELETE,
        FS_CWD,
        // OS / Environment
        ENV_HAS,
        ENV_GET,
        ENV_SET,
        ENV_STATUS,
        ENV_ERROR_MESSAGE,
        ARGS_COUNT,
        ARGS_AT,
        ARGS_SET,
        PLATFORM,
        // Process
        EXIT,
        // String
        STRING_NEW,
        STRING_FREE,
        STRING_DECREF_ELEMENT,
        STRING_LEN,
        STRING_CHAR_COUNT,
        STRING_IS_EMPTY,
        STRING_CONCAT,
        STRING_APPEND,
        STRING_APPEND_INT,
        STRING_APPEND_UINT,
        STRING_COPY_BYTES,
        STRING_CLONE,
        STRING_EQUALS,
        STRING_HASH,
        STRING_COMPARE,
        STRING_CONTAINS,
        STRING_STARTS_WITH,
        STRING_ENDS_WITH,
        STRING_TO_LOWER,
        STRING_TO_UPPER,
        STRING_TRIM,
        STRING_TRIM_START,
        STRING_TRIM_END,
        STRING_REPLACE,
        STRING_SUBSTRING,
        STRING_REPEAT,
        STRING_CHAR_AT,
        STRING_SPLIT,
        STRING_PIECE_COUNT,
        STRING_LINE_COUNT,
        STRING_NEW_WALK,
        STRING_PIECE_AT,
        STRING_LINE_AT,
        STRING_PIECE_INDEX,
        STRING_JOIN,
        STRING_PARSE_INT,
        STRING_PARSE_INT_STATUS,
        STRING_PARSE_FLOAT,
        STRING_PARSE_FLOAT_STATUS,
        STRING_PARSE_STATUS,
        STRING_NEXT_CHAR_BOUNDARY,
        STRING_CODE_AT,
        STRING_INDEX_OF_ANY,
        STRING_FROM_CODE_POINT,
        STRING_NEXT_SCALAR,
        // String conversion (compiler-internal)
        BOOL_TO_STRING,
        FLOAT_TO_STRING,
        F32_TO_STRING,
        INT_TO_STRING,
        UINT_TO_STRING,
        I128_TO_STRING,
        I128_DIV,
        I128_REM,
        U128_DIV,
        U128_REM,
        I128_MUL,
        U128_MUL,
        F64_TO_I128,
        F64_TO_U128,
        I128_TO_F64,
        U128_TO_F64,
        I128_TO_F32,
        U128_TO_F32,
        U128_TO_STRING,
        FORMAT_FIXED,
        FORMAT_RADIX,
        FORMAT_PAD,
        // Time
        NANOTIME,
        SLEEP_NANOS,
        // Regex
        REGEX_COMPILE,
        REGEX_COMPILE_STATUS,
        REGEX_COMPILE_MESSAGE,
        REGEX_FROM_VALIDATED_PATTERN,
        REGEX_MATCHES,
        REGEX_FIND,
        REGEX_FIND_FROM,
        REGEX_MATCH_START,
        REGEX_MATCH_END,
        REGEX_REPLACE,
    ];
}

use crate::runtime_effects::{ClosureContract, RuntimeEffect};

/// How one declared parameter of a runtime entry point crosses into the
/// runtime: the one place this is decided, which the runtime import, the
/// element ABI and the closure ABI all read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeParamAbi {
    /// One word, as the parameter is declared.
    Word,
    /// The address of an element's bytes and their count (see
    /// [`RuntimeEffect::element_positions`]).
    Element,
    /// The closure and the address of the trampoline the runtime calls it
    /// through (see [`RuntimeEffect::closure_contract`]).
    Closure(ClosureContract),
}

impl RuntimeParamAbi {
    /// How many arguments the parameter travels as.
    pub fn words(self) -> usize {
        match self {
            RuntimeParamAbi::Word => 1,
            RuntimeParamAbi::Element | RuntimeParamAbi::Closure(_) => 2,
        }
    }
}

/// How the declared parameter `position` of the entry point doing `effect`
/// crosses into the runtime.
pub fn param_abi(effect: &RuntimeEffect, position: usize) -> RuntimeParamAbi {
    if effect.element_positions().contains(&position) {
        return RuntimeParamAbi::Element;
    }
    match effect.closure_contract(position) {
        Some(contract) => RuntimeParamAbi::Closure(contract),
        None => RuntimeParamAbi::Word,
    }
}

/// Where the declared parameter `position` of the entry point doing `effect`
/// sits among the arguments the entry point is called with: after every word
/// each earlier parameter travels as.
pub fn argument_index(effect: &RuntimeEffect, position: usize) -> usize {
    (0..position)
        .map(|earlier| param_abi(effect, earlier).words())
        .sum()
}

/// The parameter list the runtime entry point doing `effect` really takes,
/// given the one its Miri declaration spells.
///
/// Each parameter travels as [`param_abi`] says: an element or a closure as two
/// pointer-sized words, any other as declared. An entry point that hands an
/// element back ([`RuntimeEffect::returns_element_value`]) takes an address
/// and a byte count for the storage it writes, after every other parameter.
pub fn abi_params<T: Clone>(effect: &RuntimeEffect, declared: &[T], pointer: T) -> Vec<T> {
    let mut params = Vec::with_capacity(declared.len() * 2 + 2);
    for (position, param) in declared.iter().enumerate() {
        match param_abi(effect, position) {
            RuntimeParamAbi::Word => params.push(param.clone()),
            RuntimeParamAbi::Element | RuntimeParamAbi::Closure(_) => {
                params.push(pointer.clone());
                params.push(pointer.clone());
            }
        }
    }
    if effect.returns_element_value() {
        params.push(pointer.clone());
        params.push(pointer);
    }
    params
}
