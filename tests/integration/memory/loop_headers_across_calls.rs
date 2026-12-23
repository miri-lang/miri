// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A loop over a list may call functions of the program and still read the
//! list's header once, before the loop, when no call names the list or
//! anything that reaches it without a reference of its own. Each program in
//! `loop_header_programs` calls a function that writes a list the loop reads,
//! or a holder of it, and must print what it printed before that header was
//! read once: a write through a holder with a reference of its own copies the
//! list first, so the loop's list keeps its header.
//!
//! The last programs call no function of the program: they write a second
//! list inside the loop, which asks its copy-on-write entry point first, and
//! must print the same whether or not the list they read keeps its header.
//!
//! `tests/mir/optimization/stable_collections.rs` checks which of these loops
//! are recorded; every program also runs clean under the heap guard.

use super::super::utils::*;
use super::loop_header_programs::*;

#[test]
fn test_a_callee_reserving_into_the_loop_list_writes_its_own_copy() {
    assert_heap_guard_output(&callee_writing_its_parameter("reserve(100)"), "24 3");
}

#[test]
fn test_a_callee_resizing_the_loop_list_writes_its_own_copy() {
    assert_heap_guard_output(&callee_writing_its_parameter("resize(10, 0)"), "45 3");
}

#[test]
fn test_a_callee_popping_the_loop_list_writes_its_own_copy() {
    assert_heap_guard_output(&callee_writing_its_parameter("pop()"), "21 3");
}

#[test]
fn test_a_callee_pushing_onto_the_loop_list_writes_its_own_copy() {
    assert_heap_guard_output(&callee_writing_its_parameter("push(9)"), "27 3");
}

#[test]
fn test_a_callee_clearing_the_loop_list_writes_its_own_copy() {
    assert_heap_guard_output(&callee_writing_its_parameter("clear()"), "15 3");
}

#[test]
fn test_a_callee_writing_the_loop_list_through_a_class_field_copies_it() {
    assert_heap_guard_output(THROUGH_A_CLASS_FIELD, "21 3 6");
}

#[test]
fn test_a_closure_clearing_its_copy_of_the_loop_list_passed_to_a_callee() {
    assert_heap_guard_output(THROUGH_A_PASSED_CLOSURE, "9 3");
}

#[test]
fn test_a_callee_clearing_the_loop_list_through_an_element_copies_it() {
    assert_heap_guard_output(THROUGH_AN_ELEMENT_POINTING_BACK, "6 3 0");
}

#[test]
fn test_a_callee_pushing_through_another_binding_leaves_the_loop_list() {
    assert_heap_guard_output(THROUGH_ANOTHER_BINDING, "18 3 3");
}

#[test]
fn test_a_closure_pushing_onto_its_copy_of_the_loop_list_leaves_the_loop_list() {
    assert_heap_guard_output(CLOSURE_PUSHING_ITS_CAPTURE, "18 3");
}

#[test]
fn test_a_recursive_callee_handed_the_loop_list_leaves_it() {
    assert_heap_guard_output(RECURSIVE_CALLEE, "78 3");
}

#[test]
fn test_a_loop_over_a_field_whose_holder_a_callee_pushes_onto_keeps_its_length() {
    assert_heap_guard_output(LOOP_OVER_A_FIELD, "21 6");
}

#[test]
fn test_a_callee_taking_over_the_loop_list_writes_a_copy() {
    assert_heap_guard_output(OWNED_PARAMETER_TRANSFER, "18 3");
}

#[test]
fn test_an_out_argument_sharing_the_loop_list_replaces_only_its_binding() {
    assert_heap_guard_output(OUT_ARGUMENT_ALIAS, "6 3 2");
}

#[test]
fn test_a_virtual_call_in_the_loop_reads_the_list_unchanged() {
    assert_heap_guard_output(VIRTUAL_CALL, "12");
}

#[test]
fn test_an_index_a_callee_moves_past_the_end_still_traps() {
    assert_runtime_error(
        INDEX_WRITTEN_THROUGH_OUT,
        "Array index out of bounds: the len is 3 but the index is 3",
    );
}

#[test]
fn test_a_borrowed_parameter_a_callee_writes_in_a_loop_keeps_its_value() {
    assert_heap_guard_output(BORROWED_PARAMETER_COPIED_IN_THE_LOOP, "13 1");
}

#[test]
fn test_a_loop_over_spheres_calling_a_hit_test_sums_every_hit() {
    assert_heap_guard_output(SPHERES, "24.0");
}

#[test]
fn test_an_alias_bound_in_the_loop_and_cleared_by_a_callee_leaves_the_loop_list() {
    assert_heap_guard_output(ALIAS_BOUND_IN_THE_LOOP, "6 3");
}

#[test]
fn test_a_method_clearing_a_field_sharing_the_loop_list_copies_it() {
    assert_heap_guard_output(WRITER_THROUGH_A_COUNTED_FIELD, "6 3 0");
}

#[test]
fn test_a_closure_in_a_field_clearing_its_copy_leaves_the_loop_list() {
    assert_heap_guard_output(CLOSURE_IN_A_FIELD, "9 3");
}

#[test]
fn test_a_list_read_off_an_element_accessor_keeps_its_length_while_its_holder_grows() {
    assert_heap_guard_output(LIST_FROM_AN_ELEMENT_ACCESSOR, "21 3 6");
}

#[test]
fn test_a_list_read_off_a_map_value_accessor_keeps_its_length_while_its_holder_grows() {
    assert_heap_guard_output(LIST_FROM_A_MAP_VALUE_ACCESSOR, "21 3 6");
}

#[test]
fn test_a_list_a_method_returns_from_a_field_keeps_its_length_while_the_field_grows() {
    assert_heap_guard_output(LIST_FROM_A_METHOD_RETURNING_A_FIELD, "21 3 6");
}

#[test]
fn test_a_loop_reading_one_list_and_writing_another_prints_both_right() {
    assert_heap_guard_output(COPY_ON_WRITE_OF_ANOTHER_LIST, "9 0 12 10 18 12 3");
}

#[test]
fn test_a_loop_writing_an_alias_of_the_list_it_reads_leaves_the_list_unchanged() {
    assert_heap_guard_output(COPY_ON_WRITE_OF_AN_ALIAS, "3 4 9 12 16 27 1 8 8");
}

#[test]
fn test_a_register_machine_reading_its_program_while_writing_registers_runs_right() {
    assert_heap_guard_output(REGISTER_MACHINE, "45 46");
}
