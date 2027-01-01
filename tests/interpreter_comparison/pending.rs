// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The programs the compiled and the interpreted run do not agree on yet, each
//! with what the comparison reports on it.
//!
//! An entry goes when its gap is closed: the comparison fails a listed
//! program that comes to agree, and one that differs in another way than its
//! reason shows. One is added only for a new program the interpreter stops in
//! at a gap a [`Reason`] here already names. Any other difference shows a
//! defect in one of the engines, to be fixed there and never listed.

/// Why a program is listed.
#[derive(Debug, PartialEq, Eq)]
pub struct Reason {
    /// What the comparison's report on the program holds while the reason
    /// stands, so an entry covers its own gap and no other.
    pub shows: &'static str,
    /// The gap behind it.
    pub why: &'static str,
}

/// The interpreted run takes many times [`super::SLOW_LIMIT`], so it is
/// stopped there and only the time it takes is checked.
pub const TOO_SLOW: &Reason = &Reason {
    shows: "the interpreted run did not end within",
    why: "it runs millions of steps, which takes the interpreter tens of seconds",
};

/// A kernel launch, and the device memory around it.
const GPU_RUNTIME: &Reason = &Reason {
    shows: "the runtime library exports no `miri_gpu_",
    why: "the interpreter loads the core runtime alone, not the GPU runtime",
};

const CONSTANT_TABLE: &Reason = &Reason {
    shows: "the interpreter does not run a constant table",
    why: "the interpreter places no constant table in memory",
};

const ATOMIC: &Reason = &Reason {
    shows: "the interpreter does not run an atomic operation",
    why: "the interpreter has no atomic operations",
};

const TUPLE_INDEX: &Reason = &Reason {
    shows: "the interpreter does not run an index into a `Tuple(",
    why: "the interpreter walks a tuple by field and not by a computed index",
};

const TUPLE_LENGTH: &Reason = &Reason {
    shows: "a length of a `Tuple(",
    why: "the interpreter reads a length from a collection's header alone",
};

const OPTIONAL_EQUALITY: &Reason = &Reason {
    shows: "an equality of optionals of values held as their bytes",
    why: "the interpreter compares no optionals whose payload is held as its bytes",
};

const OPTIONAL_CAST: &Reason = &Reason {
    shows: "?` cast into a `",
    why: "the interpreter converts no optional held as its bytes to another optional type",
};

/// The backend wraps the value where it stores it; the bodies spell no
/// conversion.
const OPTIONAL_LIFT: &Reason = &Reason {
    shows: "8 bytes written into",
    why: "the interpreter wraps no bare or absent value stored where an optional is held as \
          its bytes",
};

const ASSERT_PANICS: &Reason = &Reason {
    shows: "assert_panics runs its closure in a process of its own",
    why: "the interpreter's process runs more than one thread, and `assert_panics` forks only \
          a process of one",
};

/// The backend reads zero from a variable nothing was stored in, which is the
/// empty list; the bodies store nothing.
const UNSET_VARIABLE: &Reason = &Reason {
    shows: "which holds no value",
    why: "a list variable declared without a value is read with nothing stored in it",
};

const VOID_CAST: &Reason = &Reason {
    shows: "a cast to Void",
    why: "the interpreter casts nothing to `void`",
};

/// The backend widens the narrower operand; the bodies spell no conversion,
/// and the interpreter computes at the left operand's width.
const MIXED_FLOATS: &Reason = &Reason {
    shows: "standard output differs at byte 0",
    why: "the interpreter computes an `f32` and a `float` operand at the left one's width",
};

/// A runtime entry kept for these tests lowers a count behind the
/// interpreter's back.
const RELEASED_TWICE: &Reason = &Reason {
    shows: "MIRI_HEAP_GUARD: double-free detected",
    why: "the program breaks a count through a runtime test entry the interpreter does not track",
};

/// The interpreted run comes second and finds what the compiled one left.
const DISK: &Reason = &Reason {
    shows: "standard output differs",
    why: "the program changes the disk and prints what it found there",
};

/// How many entries [`PENDING`] holds, so that a change to the list shows as a
/// number in review.
pub const LISTED: usize = 321;

/// Each program, by the path of the test that runs it from the test binary's
/// root, or a conformance fixture, by its path from the repository root, with
/// what the comparison reports on it. An entry for a test covers every program
/// the test runs; one ending in `#n` covers the n-th alone.
pub const PENDING: &[(&str, &Reason)] = &[
    ("cli::fix::test_a_value_pinned_away_from_zero_is_written_into_a_kernel_launched_once", GPU_RUNTIME),
    ("cli::fix::test_an_idle_pass_is_narrowed_to_the_threads_that_work", GPU_RUNTIME),
    ("integration::arithmetic::bitwise_compound_assignment::bitwise_compound_assignment_in_a_kernel_computes_on_the_device", GPU_RUNTIME),
    ("integration::gpu::atomics::a_plain_read_of_a_shared_atomic_element_loads_it_atomically", GPU_RUNTIME),
    ("integration::gpu::atomics::every_thread_adding_to_one_shared_atomic_element_counts_them_all", GPU_RUNTIME),
    ("integration::gpu::atomics::the_exchanging_builtins_reach_a_shared_atomic_element", GPU_RUNTIME),
    ("integration::gpu::availability::availability_is_false_without_an_adapter", GPU_RUNTIME),
    ("integration::gpu::buffer_access::a_forall_reads_and_writes_buffers_of_structs", GPU_RUNTIME),
    ("integration::gpu::buffer_access::a_forall_runs_an_atomic_on_a_captured_buffer", GPU_RUNTIME),
    ("integration::gpu::buffer_access::a_gpu_fn_binds_read_atomic_and_out_buffers_together", GPU_RUNTIME),
    ("integration::gpu::buffer_access::a_gpu_fn_hands_a_buffer_it_reads_to_a_function", GPU_RUNTIME),
    ("integration::gpu::buffer_access::a_gpu_fn_runs_an_atomic_on_a_buffer_parameter", GPU_RUNTIME),
    ("integration::gpu::buffer_access::a_gpu_fn_runs_an_atomic_on_an_out_buffer", GPU_RUNTIME),
    ("integration::gpu::device_checks::int64_availability_implies_float_availability", GPU_RUNTIME),
    ("integration::gpu::device_values::a_function_only_the_host_calls_keeps_its_tuples", GPU_RUNTIME),
    ("integration::gpu::enum_positions::a_narrow_target_is_judged_by_the_last_position_in_a_kernel", GPU_RUNTIME),
    ("integration::gpu::enum_positions::an_enum_converts_to_its_declared_position_in_a_kernel", GPU_RUNTIME),
    ("integration::gpu::enum_positions::an_enum_position_indexes_a_constant_table_in_a_kernel", GPU_RUNTIME),
    ("integration::gpu::enum_positions::an_enum_position_indexes_an_atomic_counter_in_a_kernel", GPU_RUNTIME),
    ("integration::gpu::field_buffers::a_class_with_array_fields_groups_them_as_a_struct_does", GPU_RUNTIME),
    ("integration::gpu::field_buffers::a_field_handed_out_to_a_launching_function_is_written_in_place", GPU_RUNTIME),
    ("integration::gpu::field_buffers::a_field_passed_to_a_function_a_kernel_calls_is_its_buffer", GPU_RUNTIME),
    ("integration::gpu::field_buffers::a_function_handed_a_struct_writes_a_field_through_an_atomic", GPU_RUNTIME),
    ("integration::gpu::field_buffers::a_gpu_struct_assigned_in_a_loop_from_a_function_holds_the_last_value", GPU_RUNTIME),
    ("integration::gpu::field_buffers::a_kernel_combines_a_gpu_element_with_a_loose_gpu_number", GPU_RUNTIME),
    ("integration::gpu::field_buffers::a_number_field_binds_as_a_loose_gpu_number_does", GPU_RUNTIME),
    ("integration::gpu::field_buffers::a_struct_handed_on_through_two_functions_reads_its_own_fields", GPU_RUNTIME),
    ("integration::gpu::field_buffers::a_struct_handed_whole_to_a_function_a_kernel_calls_hands_its_fields", GPU_RUNTIME),
    ("integration::gpu::field_buffers::assigning_a_gpu_class_whole_stores_every_field", GPU_RUNTIME),
    ("integration::gpu::field_buffers::assigning_a_gpu_struct_whole_stores_every_field", GPU_RUNTIME),
    ("integration::gpu::field_buffers::two_instances_of_a_struct_hold_buffers_of_their_own", GPU_RUNTIME),
    ("integration::gpu::field_buffers::two_passes_over_the_fields_of_a_struct_compute_what_two_loose_buffers_do", GPU_RUNTIME),
    ("integration::gpu::field_placement::a_default_reading_a_gpu_struct_handed_as_its_fields_reads_the_field", GPU_RUNTIME),
    ("integration::gpu::field_placement::a_field_handed_to_a_launching_function_is_its_device_buffer", GPU_RUNTIME),
    ("integration::gpu::field_placement::a_gpu_struct_handed_by_name_is_stepped_on_the_device", GPU_RUNTIME),
    ("integration::gpu::field_placement::a_gpu_struct_handed_on_through_a_function_is_stepped_on_the_device", GPU_RUNTIME),
    ("integration::gpu::field_placement::a_gpu_struct_handed_out_to_a_launching_function_is_stepped_on_the_device", GPU_RUNTIME),
    ("integration::gpu::field_placement::a_gpu_struct_handed_to_a_generic_function_is_written_on_the_device", GPU_RUNTIME),
    ("integration::gpu::field_placement::a_gpu_struct_handed_to_a_launching_function_of_a_module_is_stepped_on_the_device", GPU_RUNTIME),
    ("integration::gpu::field_placement::a_gpu_struct_lent_beside_a_gpu_buffer_is_read_on_the_device", GPU_RUNTIME),
    ("integration::gpu::field_placement::a_loop_reading_a_lent_gpu_struct_into_a_host_buffer_runs_on_the_host", GPU_RUNTIME),
    ("integration::gpu::field_placement::a_loose_gpu_buffer_is_handed_as_its_device_buffer_however_the_call_is_written", GPU_RUNTIME),
    ("integration::gpu::field_placement::a_plain_forall_only_reading_a_field_runs_on_the_device", GPU_RUNTIME),
    ("integration::gpu::field_placement::a_plain_forall_only_writing_a_field_runs_on_the_device", GPU_RUNTIME),
    ("integration::gpu::field_placement::a_plain_forall_over_a_field_and_a_host_number_runs_on_the_device", GPU_RUNTIME),
    ("integration::gpu::field_placement::a_plain_forall_over_a_field_faults_as_a_kernel_does", GPU_RUNTIME),
    ("integration::gpu::field_placement::a_plain_forall_over_a_field_of_a_gpu_class_runs_on_the_device", GPU_RUNTIME),
    ("integration::gpu::field_placement::a_plain_forall_reading_and_writing_fields_runs_on_the_device", GPU_RUNTIME),
    ("integration::gpu::field_placement::a_plain_forall_running_an_atomic_on_a_field_runs_on_the_device", GPU_RUNTIME),
    ("integration::gpu::field_placement::a_reduction_over_a_field_reads_its_device_buffer", GPU_RUNTIME),
    ("integration::gpu::field_placement::a_slice_of_a_field_reads_its_device_buffer", GPU_RUNTIME),
    ("integration::gpu::field_placement::an_atomic_on_a_field_of_a_lent_gpu_struct_reaches_its_buffer", GPU_RUNTIME),
    ("integration::gpu::field_placement::plain_and_explicit_foralls_over_one_field_see_each_others_writes", GPU_RUNTIME),
    ("integration::gpu::field_placement::two_gpu_structs_handed_to_one_function_are_stepped_apart", GPU_RUNTIME),
    ("integration::gpu::forall_range_direction::gpu_forall_over_bounds_computed_downward_stops_before_the_launch", GPU_RUNTIME),
    ("integration::gpu::forall_range_direction::gpu_forall_over_runtime_bounds_runs_upward_and_an_equal_pair_launches_no_thread", GPU_RUNTIME),
    ("integration::gpu::forall_range_direction::gpu_forall_range_computed_with_a_negative_index_stops_before_the_launch", GPU_RUNTIME),
    ("integration::gpu::forall_range_direction::kernel_membership_holds_the_values_a_for_visits", GPU_RUNTIME),
    ("integration::gpu::gpu_frame_ranges::gpu_frame_pass_over_a_runtime_range_reads_its_frame_inputs", GPU_RUNTIME),
    ("integration::gpu::gpu_frame_ranges::gpu_frame_pass_over_runtime_ranges_writes_every_pixel", GPU_RUNTIME),
    ("integration::gpu::gpu_frame_ranges::gpu_frame_pass_over_three_ranges_writes_every_cell", GPU_RUNTIME),
    ("integration::gpu::gpu_frame_ranges::gpu_frame_pass_over_two_const_ranges_writes_every_pixel", GPU_RUNTIME),
    ("integration::gpu::gpu_frame_ranges::gpu_frame_pass_over_two_literal_ranges_writes_every_pixel", GPU_RUNTIME),
    ("integration::gpu::gpu_frame_ranges::gpu_frame_pass_with_runtime_start_writes_from_its_start", GPU_RUNTIME),
    ("integration::gpu::idle_threads::the_repair_of_a_kernel_pinned_away_from_zero_is_quiet_and_computes_the_same", GPU_RUNTIME),
    ("integration::gpu::kernel_callable_fns::kernel_beside_a_method_of_its_callees_name_runs_the_free_function", GPU_RUNTIME),
    ("integration::gpu::kernel_callable_fns::kernel_beside_a_nested_function_of_its_callees_name_runs_the_free_function", GPU_RUNTIME),
    ("integration::gpu::kernel_callable_fns::kernel_calls_a_generic_function", GPU_RUNTIME),
    ("integration::gpu::kernel_callable_fns::kernel_calls_a_nested_function_declaring_a_capturing_helper_it_never_calls", GPU_RUNTIME),
    ("integration::gpu::kernel_callable_fns::kernel_calls_methods_differing_only_in_underscore_placement", GPU_RUNTIME),
    ("integration::gpu::kernel_callable_fns::kernel_calls_static_method", GPU_RUNTIME),
    ("integration::gpu::kernel_callable_fns::kernel_runs_a_chain_of_three_nested_functions", GPU_RUNTIME),
    ("integration::gpu::kernel_callable_fns::kernel_runs_a_clean_nested_function_beside_a_printing_function_of_its_name", GPU_RUNTIME),
    ("integration::gpu::kernel_callable_fns::kernel_runs_a_helper_of_a_top_level_function_it_reaches_through_another", GPU_RUNTIME),
    ("integration::gpu::kernel_callable_fns::kernel_runs_a_later_top_level_function_calling_its_own_nested_helper", GPU_RUNTIME),
    ("integration::gpu::kernel_callable_fns::kernel_runs_a_nested_function_beside_a_top_level_function_of_its_name", GPU_RUNTIME),
    ("integration::gpu::kernel_callable_fns::kernel_runs_a_nested_function_calling_a_sibling_nested_function", GPU_RUNTIME),
    ("integration::gpu::kernel_callable_fns::kernel_runs_a_nested_function_calling_its_own_nested_helper", GPU_RUNTIME),
    ("integration::gpu::kernel_callable_fns::kernel_runs_a_nested_function_no_top_level_function_is_named_after", GPU_RUNTIME),
    ("integration::gpu::kernel_callable_fns::kernel_runs_a_nested_helper_beside_top_level_functions_of_their_names", GPU_RUNTIME),
    ("integration::gpu::kernel_callable_fns::kernel_runs_a_nested_helper_calling_a_sibling_of_its_parent", GPU_RUNTIME),
    ("integration::gpu::kernel_callable_fns::kernel_runs_a_nested_helper_declared_in_a_block", GPU_RUNTIME),
    ("integration::gpu::kernel_callable_fns::kernel_runs_a_nested_pair_beside_top_level_functions_of_their_names", GPU_RUNTIME),
    ("integration::gpu::kernel_callable_fns::kernel_runs_a_top_level_function_calling_its_own_nested_helper", GPU_RUNTIME),
    ("integration::gpu::kernel_callable_fns::kernel_runs_a_top_level_function_helper_beside_a_top_level_function_of_its_name", GPU_RUNTIME),
    ("integration::gpu::kernel_callable_fns::kernel_runs_a_top_level_function_helper_calling_its_sibling", GPU_RUNTIME),
    ("integration::gpu::kernel_callable_fns::kernel_runs_a_top_level_function_helper_declared_in_a_block", GPU_RUNTIME),
    ("integration::gpu::kernel_callable_fns::kernel_runs_three_depths_of_helpers_below_a_top_level_function", GPU_RUNTIME),
    ("integration::gpu::kernel_callable_fns::kernel_runs_three_depths_of_nested_helpers", GPU_RUNTIME),
    ("integration::gpu::kernel_callable_fns::kernels_call_a_nested_function_and_the_top_level_function_of_its_name", GPU_RUNTIME),
    ("integration::gpu::kernel_callable_fns::top_level_function_no_kernel_calls_keeps_its_capturing_helper", GPU_RUNTIME),
    ("integration::gpu::launch_failure::a_launch_without_an_adapter_reports_its_reason_and_code_on_one_line", GPU_RUNTIME),
    ("integration::gpu::launch_failure::an_upload_no_launch_has_backed_needs_no_device", GPU_RUNTIME),
    ("integration::gpu::lent_receiver_holders::a_kernel_call_lending_a_part_or_the_value_from_before_it_runs", GPU_RUNTIME),
    ("integration::gpu::lent_receiver_holders::a_kernel_call_of_a_method_that_only_reads_is_lent_the_struct", GPU_RUNTIME),
    ("integration::gpu::lent_receiver_holders::a_kernel_call_replacing_a_whole_binding_or_its_own_receiver_runs", GPU_RUNTIME),
    ("integration::gpu::residency_closure_symbols::a_forall_in_a_generic_function_types_its_locals_at_the_instantiation", GPU_RUNTIME),
    ("integration::gpu::residency_closure_symbols::a_generic_function_holding_a_forall_runs_a_kernel_per_instantiation", GPU_RUNTIME),
    ("integration::gpu::residency_closure_symbols::two_gpu_resident_buffers_through_one_function_emit_distinct_kernels", GPU_RUNTIME),
    ("integration::gpu::residency_polymorphic::compound_assignment_reading_only_the_length_stays_polymorphic", GPU_RUNTIME),
    ("integration::gpu::residency_polymorphic::polymorphic_length_both_residencies", GPU_RUNTIME),
    ("integration::gpu::residency_polymorphic::polymorphic_safe_called_in_loop", GPU_RUNTIME),
    ("integration::gpu::shared_array_races::a_halving_reduction_over_a_shared_array_runs", GPU_RUNTIME),
    ("integration::gpu::shared_array_races::a_shared_atomic_element_takes_the_writes_of_many_threads", GPU_RUNTIME),
    ("integration::gpu::shared_array_races::a_shared_write_a_guard_leaves_to_one_thread_runs", GPU_RUNTIME),
    ("integration::gpu::shared_array_races::a_shared_write_by_thread_index_over_many_workgroups_runs", GPU_RUNTIME),
    ("integration::gpu::shared_array_races::each_thread_writing_its_slot_then_reading_a_neighbour_runs", GPU_RUNTIME),
    ("integration::gpu::sized_constructor::test_gpu_sized_ctor_large_arithmetic_size", GPU_RUNTIME),
    ("integration::gpu::variable_bound_gpu_for::a_runtime_end_far_below_zero_stops_the_program_before_the_launch", GPU_RUNTIME),
    ("integration::gpu::vectors::vec2_i32_is_gpu_compatible", GPU_RUNTIME),
    ("integration::gpu::vectors::vec3_f32_is_gpu_compatible", GPU_RUNTIME),
    ("integration::gpu::vectors::vec4_u32_is_gpu_compatible", GPU_RUNTIME),
    ("integration::gpu::wide_matches::a_guarded_arm_holding_another_guarded_match_runs_as_on_the_host", GPU_RUNTIME),
    ("integration::gpu::wide_matches::a_match_of_1000_enum_arms_runs_in_a_kernel_as_on_the_host", GPU_RUNTIME),
    ("integration::gpu::wide_matches::a_match_of_1000_guarded_arms_runs_in_a_called_function_as_on_the_host", GPU_RUNTIME),
    ("integration::gpu::wide_matches::a_match_of_1000_literal_arms_runs_in_a_called_function_as_on_the_host", GPU_RUNTIME),
    ("integration::gpu::wide_matches::a_match_of_300_enum_arms_runs_in_a_kernel_as_on_the_host", GPU_RUNTIME),
    ("integration::gpu::wide_matches::a_match_of_300_guarded_arms_runs_in_a_called_function_as_on_the_host", GPU_RUNTIME),
    ("integration::gpu::wide_matches::a_wide_match_with_a_guard_and_a_loop_exit_runs_in_a_kernel_as_on_the_host", GPU_RUNTIME),
    ("integration::gpu::wide_matches::an_else_if_chain_as_long_as_the_parser_accepts_runs_as_on_the_host", GPU_RUNTIME),
    ("integration::gpu::wide_matches::an_else_if_chain_returning_from_a_kernel_stores_each_threads_value", GPU_RUNTIME),
    ("integration::gpu::wide_matches::guarded_arms_between_literal_arms_run_as_on_the_host", GPU_RUNTIME),
    ("integration::gpu::wide_matches::guarded_arms_leaving_a_loop_run_as_on_the_host", GPU_RUNTIME),
    ("integration::gpu::wide_matches::guards_calling_a_function_run_as_on_the_host", GPU_RUNTIME),
    ("integration::gpu::wide_matches::guards_of_two_conditions_run_as_on_the_host", GPU_RUNTIME),
    ("integration::memory::out_places_refused::an_element_in_device_code_stored_from_a_returned_value_is_written", GPU_RUNTIME),
    ("integration::memory::out_places_refused::an_element_of_a_host_copy_of_a_gpu_var_is_written_and_copied_back", GPU_RUNTIME),
    ("integration::multi_file::aliases::test_same_named_functions_keep_their_own_residency", GPU_RUNTIME),
    ("integration::pattern_matching::constant_arms::an_f32_constant_arm_in_a_kernel_compares_with_its_value", GPU_RUNTIME),
    ("integration::symbols::collisions::static_method_and_function_spelled_alike_in_gpu_code_run_apart", GPU_RUNTIME),
    ("integration::symbols::collisions::static_method_and_function_spelled_alike_run_apart_when_one_stays_on_the_host", GPU_RUNTIME),
    ("integration::symbols::collisions::static_methods_spelled_alike_in_gpu_code_run_apart", GPU_RUNTIME),
    ("stdlib::mi_suite::test_system_gpu", GPU_RUNTIME),
    ("conformance/agent/pass/MER_TYP_096.mi", CONSTANT_TABLE),
    ("integration::cast::enum_positions::test_an_enum_position_indexes_a_constant_table", CONSTANT_TABLE),
    ("integration::constant::aggregate::const_aggregate_is_read_across_modules", CONSTANT_TABLE),
    ("integration::constant::aggregate::const_aggregate_reads_other_constants", CONSTANT_TABLE),
    ("integration::constant::aggregate::const_aggregate_takes_its_declared_type", CONSTANT_TABLE),
    ("integration::constant::aggregate::const_array_copy_written_leaves_the_constant", CONSTANT_TABLE),
    ("integration::constant::aggregate::const_array_is_read_by_a_function", CONSTANT_TABLE),
    ("integration::constant::aggregate::const_array_of_strings_is_read_by_a_function", CONSTANT_TABLE),
    ("integration::constant::aggregate::const_array_of_tuples_is_iterated_by_a_function", CONSTANT_TABLE),
    ("integration::constant::folded::const_array_of_folded_floats_is_read_by_a_function", CONSTANT_TABLE),
    ("integration::constant::modules::a_constant_of_the_program_never_stands_in_for_a_module_constant", CONSTANT_TABLE),
    ("integration::constant::modules::a_function_reads_the_constants_of_its_own_module", CONSTANT_TABLE),
    ("integration::constant::tables::const_grid_read_by_row_in_a_loop_allocates_nothing_per_read", CONSTANT_TABLE),
    ("integration::constant::tables::const_table_copy_reversed_leaves_the_constant", CONSTANT_TABLE),
    ("integration::constant::tables::const_table_copy_sorted_leaves_the_constant", CONSTANT_TABLE),
    ("integration::constant::tables::const_table_copy_written_leaves_the_constant", CONSTANT_TABLE),
    ("integration::constant::tables::const_table_copy_written_past_its_end_stops_the_program", CONSTANT_TABLE),
    ("integration::constant::tables::const_table_is_iterated_measured_and_compared", CONSTANT_TABLE),
    ("integration::constant::tables::const_table_of_byte_held_tuples_read_in_a_loop_allocates_nothing_per_read", CONSTANT_TABLE),
    ("integration::constant::tables::const_table_of_inferred_tuples_read_in_a_loop_allocates_nothing_per_read", CONSTANT_TABLE),
    ("integration::constant::tables::const_table_of_strings_copy_sorts_by_content", CONSTANT_TABLE),
    ("integration::constant::tables::const_table_of_strings_copy_written_leaves_the_constant", CONSTANT_TABLE),
    ("integration::constant::tables::const_table_of_strings_read_in_a_loop_allocates_nothing_per_read", CONSTANT_TABLE),
    ("integration::constant::tables::const_table_of_tables_copy_written_leaves_the_constant", CONSTANT_TABLE),
    ("integration::constant::tables::const_table_of_tuples_reads_each_field", CONSTANT_TABLE),
    ("integration::constant::tables::const_table_passed_to_a_function_that_writes_its_copy_leaves_the_constant", CONSTANT_TABLE),
    ("integration::constant::tables::const_table_read_by_a_function_called_many_times_allocates_nothing_per_call", CONSTANT_TABLE),
    ("integration::constant::tables::const_table_read_by_a_loop_running_past_its_end_stops_the_program", CONSTANT_TABLE),
    ("integration::constant::tables::const_table_read_in_a_loop_allocates_nothing_per_read", CONSTANT_TABLE),
    ("integration::constant::tables::const_table_read_past_its_end_stops_the_program", CONSTANT_TABLE),
    ("integration::constant::tables::const_tables_of_bools_bytes_and_floats_read_in_a_loop_allocate_nothing_per_read", CONSTANT_TABLE),
    ("integration::constant::tables::const_tables_of_narrow_numbers_and_booleans_read_each_element", CONSTANT_TABLE),
    ("integration::constant::tables::const_tables_of_unsigned_and_float_numbers_sort_by_value", CONSTANT_TABLE),
    ("integration::constant::writes::a_copy_of_a_constant_bound_by_let_or_cloned_may_be_written", CONSTANT_TABLE),
    ("integration::constant::writes::reading_methods_on_a_constant_are_accepted", CONSTANT_TABLE),
    ("integration::constant::writes::the_repair_for_a_written_constant_compiles_and_leaves_the_constant_as_declared", CONSTANT_TABLE),
    ("integration::gpu::const_tables::a_host_function_reads_a_table_element_past_the_device_lane", CONSTANT_TABLE),
    ("integration::memory::loop_binding_places::a_loop_that_only_reads_a_constant_is_accepted", CONSTANT_TABLE),
    ("integration::pattern_matching::constant_arms::a_constant_array_arm_in_a_generic_function_compares", CONSTANT_TABLE),
    ("integration::pattern_matching::constant_arms::a_constant_array_arm_keeps_its_guard", CONSTANT_TABLE),
    ("integration::pattern_matching::constant_arms::a_constant_array_compares_element_by_element", CONSTANT_TABLE),
    ("integration::pattern_matching::constant_arms::a_constant_array_in_a_payload_compares_with_the_payload", CONSTANT_TABLE),
    ("integration::pattern_matching::constant_arms::a_constant_array_in_a_tuple_compares_with_its_element", CONSTANT_TABLE),
    ("integration::pattern_matching::constant_arms::a_constant_array_of_strings_compares", CONSTANT_TABLE),
    ("integration::pattern_matching::constant_arms::alternatives_comparing_arrays_at_different_places_compare_each_alone", CONSTANT_TABLE),
    ("integration::pattern_matching::constant_arms::alternatives_naming_constant_arrays_compare_with_each", CONSTANT_TABLE),
    ("integration::pattern_matching::constant_arms::alternatives_of_different_variants_compare_their_own_payloads", CONSTANT_TABLE),
    ("integration::pattern_matching::constant_arms::arms_comparing_arrays_run_in_order", CONSTANT_TABLE),
    ("integration::pattern_matching::constant_array_alternatives::a_literal_pattern_beside_an_array_constant_binds", CONSTANT_TABLE),
    ("integration::pattern_matching::constant_array_alternatives::a_tuple_element_binds_beside_an_array_constant", CONSTANT_TABLE),
    ("integration::pattern_matching::constant_array_alternatives::an_arm_guard_is_tested_on_the_name_the_matching_pattern_bound", CONSTANT_TABLE),
    ("integration::pattern_matching::constant_array_alternatives::patterns_comparing_arrays_leave_the_next_arm_reachable", CONSTANT_TABLE),
    ("integration::pattern_matching::constant_array_alternatives::patterns_comparing_string_arrays_bind_and_release", CONSTANT_TABLE),
    ("integration::pattern_matching::constant_array_alternatives::patterns_over_an_optional_bind_from_the_one_that_compared_equal", CONSTANT_TABLE),
    ("integration::pattern_matching::constant_array_alternatives::three_patterns_bind_from_the_one_that_compared_equal", CONSTANT_TABLE),
    ("integration::pattern_matching::constant_array_alternatives::two_patterns_bind_from_the_one_that_compared_equal", CONSTANT_TABLE),
    ("integration::pattern_matching::optional_literal_arms::a_constant_array_arm_matches_the_optional_holding_an_equal_array", CONSTANT_TABLE),
    ("integration::pattern_matching::repeated_arms::a_guarded_array_constant_arm_repeats_nothing", CONSTANT_TABLE),
    ("integration::pattern_matching::repeated_arms::array_constants_holding_different_values_are_not_repeats", CONSTANT_TABLE),
    ("integration::gpu::atomics::atomic_add_in_host_fn_runs_on_the_host_buffer", ATOMIC),
    ("integration::gpu::callee_atomics::a_function_handing_a_host_buffer_of_its_own_to_an_atomic_runs_it", ATOMIC),
    ("integration::gpu::callee_atomics::a_host_call_of_a_chain_of_functions_handing_its_buffer_on_runs_the_atomic", ATOMIC),
    ("integration::gpu::callee_atomics::a_host_call_of_a_function_handing_its_buffer_on_to_an_atomic_runs_on_the_host_buffer", ATOMIC),
    ("integration::gpu::callee_atomics::a_host_call_of_a_function_running_an_atomic_on_its_buffer_runs_on_the_host_buffer", ATOMIC),
    ("integration::gpu::forall_param_atomics::a_function_running_atomics_on_its_own_host_buffer_runs_them", ATOMIC),
    ("integration::gpu::forall_param_atomics::a_function_running_atomics_on_its_parameter_is_a_host_value", ATOMIC),
    ("integration::gpu::forall_param_atomics::a_host_buffer_passed_to_a_forall_handing_it_to_an_atomic_runs_on_the_host", ATOMIC),
    ("integration::gpu::forall_param_atomics::a_host_buffer_passed_to_a_function_handing_it_on_to_an_atomic_forall_runs_on_the_host", ATOMIC),
    ("integration::gpu::forall_param_atomics::a_host_buffer_passed_to_a_function_running_atomics_on_it_runs_the_loop_on_the_host", ATOMIC),
    ("integration::gpu::forall_param_atomics::an_atomic_forall_over_a_host_buffer_in_main_runs_on_the_host", ATOMIC),
    ("integration::gpu::host_atomics::a_buffer_handed_to_two_atomic_parameters_takes_both_writes", ATOMIC),
    ("integration::gpu::host_atomics::a_call_running_an_atomic_on_a_shared_buffer_leaves_the_other_name_unchanged", ATOMIC),
    ("integration::gpu::host_atomics::a_chain_handing_a_host_buffer_on_to_an_atomic_runs_each_link", ATOMIC),
    ("integration::gpu::host_atomics::a_chain_running_an_atomic_on_a_shared_buffer_leaves_the_other_name_unchanged", ATOMIC),
    ("integration::gpu::host_atomics::a_function_running_an_atomic_on_its_parameter_is_a_host_value", ATOMIC),
    ("integration::gpu::host_atomics::a_function_running_an_atomic_on_its_parameter_runs_on_a_host_buffer", ATOMIC),
    ("integration::gpu::host_atomics::a_host_atomic_past_the_buffer_end_stops_the_program", ATOMIC),
    ("integration::gpu::host_atomics::a_host_forall_handing_its_buffer_to_a_function_running_an_atomic_counts_every_call", ATOMIC),
    ("integration::gpu::host_atomics::a_host_forall_running_an_atomic_counts_every_iteration", ATOMIC),
    ("integration::gpu::host_atomics::an_atomic_on_a_buffer_no_other_name_holds_makes_no_copy", ATOMIC),
    ("integration::gpu::host_atomics::an_atomic_on_a_shared_buffer_field_leaves_the_other_name_unchanged", ATOMIC),
    ("integration::gpu::host_atomics::an_atomic_runs_on_a_buffer_field_of_a_host_struct", ATOMIC),
    ("integration::gpu::host_atomics::an_atomic_through_one_name_leaves_a_second_name_unchanged", ATOMIC),
    ("integration::gpu::host_atomics::atomics_in_a_host_loop_count_into_the_elements_they_pick", ATOMIC),
    ("integration::gpu::host_atomics::every_atomic_builtin_runs_on_a_host_i32_element", ATOMIC),
    ("integration::gpu::host_atomics::every_atomic_builtin_runs_on_a_host_u32_element", ATOMIC),
    ("stdlib::mi_suite::test_system_gpu_atomic", ATOMIC),
    ("integration::implicit_imports::test_tuple_literal_methods_without_use", TUPLE_INDEX),
    ("integration::implicit_imports::test_tuple_literal_without_use_keeps_access_iteration_and_equality", TUPLE_INDEX),
    ("integration::memory::value_arguments::a_tuple_member_picked_by_a_runtime_index_is_still_copied", TUPLE_INDEX),
    ("integration::tuple::edge_cases::test_tuple_contains_duplicates", TUPLE_INDEX),
    ("integration::tuple::edge_cases::test_tuple_large", TUPLE_INDEX),
    ("integration::tuple::functions::test_tuple_passed_to_function_with_methods", TUPLE_INDEX),
    ("integration::tuple::functions::test_tuple_returned_from_function_with_methods", TUPLE_INDEX),
    ("integration::tuple::indexed_elements::test_a_class_instance_picked_by_a_value_is_released_once", TUPLE_INDEX),
    ("integration::tuple::indexed_elements::test_a_string_picked_by_a_value_is_retained", TUPLE_INDEX),
    ("integration::tuple::indexed_elements::test_a_string_read_through_element_at_is_retained", TUPLE_INDEX),
    ("integration::tuple::indexed_elements::test_contains_on_a_tuple_of_strings_releases_nothing_twice", TUPLE_INDEX),
    ("integration::tuple::iteration::test_tuple_for_loop", TUPLE_INDEX),
    ("integration::tuple::iteration::test_tuple_for_loop_sum", TUPLE_INDEX),
    ("integration::tuple::methods::test_every_tuple_method_on_a_string_tuple_releases_what_it_reads", TUPLE_INDEX),
    ("integration::tuple::methods::test_tuple_contains", TUPLE_INDEX),
    ("integration::tuple::methods::test_tuple_element_at", TUPLE_INDEX),
    ("integration::tuple::methods::test_tuple_first", TUPLE_INDEX),
    ("integration::tuple::methods::test_tuple_first_single", TUPLE_INDEX),
    ("integration::tuple::methods::test_tuple_index_of", TUPLE_INDEX),
    ("integration::tuple::methods::test_tuple_index_of_first_element", TUPLE_INDEX),
    ("integration::tuple::methods::test_tuple_index_of_last_element", TUPLE_INDEX),
    ("integration::tuple::methods::test_tuple_last", TUPLE_INDEX),
    ("integration::tuple::methods::test_tuple_methods_on_a_tuple_of_tuples", TUPLE_INDEX),
    ("integration::tuple::methods::test_tuple_methods_read_elements_of_every_width", TUPLE_INDEX),
    ("integration::tuple::methods::test_tuple_of_128_bit_integers_contains_its_elements", TUPLE_INDEX),
    ("integration::tuple::methods::test_tuple_string_queryable_methods", TUPLE_INDEX),
    ("integration::tuple::methods::test_tuples_of_one_element_type_and_two_lengths_answer_for_their_own", TUPLE_INDEX),
    ("integration::tuple::optional_results::test_first_and_last_hand_back_class_elements", TUPLE_INDEX),
    ("integration::tuple::optional_results::test_first_and_last_hand_back_string_elements", TUPLE_INDEX),
    ("integration::tuple::rc::test_a_for_loop_over_a_held_tuple_allocates_nothing", TUPLE_INDEX),
    ("integration::tuple::rc::test_a_tuple_method_on_a_class_field_allocates_nothing_per_call", TUPLE_INDEX),
    ("integration::tuple::rc::test_a_tuple_method_on_a_parameter_allocates_nothing", TUPLE_INDEX),
    ("integration::tuple::rc::test_tuple_methods_on_a_held_tuple_allocate_nothing#2", TUPLE_INDEX),
    ("integration::tuple::rc::test_tuple_methods_on_a_held_tuple_allocate_nothing#3", TUPLE_INDEX),
    ("integration::tuple::rc::test_tuple_methods_on_a_held_tuple_allocate_nothing#4", TUPLE_INDEX),
    ("integration::tuple::rc::test_tuple_methods_on_a_held_tuple_allocate_nothing#5", TUPLE_INDEX),
    ("integration::tuple::rc::test_tuple_methods_on_a_held_tuple_allocate_nothing#7", TUPLE_INDEX),
    ("stdlib::mi_suite::test_system_collections_tuple", TUPLE_INDEX),
    ("conformance/agent/pass/MER_TYP_083.mi", TUPLE_INDEX),
    ("integration::tuple::indexed_elements::test_a_for_loop_over_a_tuple_of_strings_retains_each", TUPLE_LENGTH),
    ("integration::cast::enum_positions::test_every_variant_survives_the_round_trip_through_its_position", OPTIONAL_EQUALITY),
    ("integration::comparisons::structural_equality::test_option_nested_equality", OPTIONAL_EQUALITY),
    ("integration::enums::held_values::test_an_optional_held_enum_is_present_absent_and_compared", OPTIONAL_EQUALITY),
    ("integration::structs::value_identity::test_a_copied_padded_struct_compares_and_hashes_as_its_source", OPTIONAL_EQUALITY),
    ("integration::testing::assert_eq_composites::test_assert_eq_equal_tuples_pass", OPTIONAL_EQUALITY),
    ("integration::testing::assert_eq_composites::test_assert_eq_optional_struct_failure_shows_fields", OPTIONAL_EQUALITY),
    ("integration::testing::assert_eq_composites::test_assert_eq_optional_tuple_failure_shows_payload", OPTIONAL_EQUALITY),
    ("integration::type_checking::declared_type_positions::every_position_builds_each_form_at_the_type_it_declares#4", OPTIONAL_EQUALITY),
    ("integration::option::declared_branch_values::a_narrower_branch_joining_a_wider_one_keeps_its_value", OPTIONAL_CAST),
    ("integration::option::edge_cases::test_nested_options", OPTIONAL_CAST),
    ("integration::option::inline_seams::test_a_coalescing_default_is_wrapped_into_the_optional_it_stands_for", OPTIONAL_CAST),
    ("integration::option::inline_values::test_a_nested_absent_value_meets_every_slot_under_the_heap_guard", OPTIONAL_CAST),
    ("integration::option::optional_methods::test_is_some_reads_an_optional_of_an_optional_held_as_bytes", OPTIONAL_CAST),
    ("integration::option::widened_payloads::a_narrower_float_optional_beside_a_bare_number_keeps_its_value", OPTIONAL_CAST),
    ("integration::option::widened_payloads::a_narrower_optional_beside_a_bare_number_in_a_declared_array_keeps_its_value", OPTIONAL_CAST),
    ("integration::option::widened_payloads::a_narrower_optional_beside_a_bare_number_in_a_list_keeps_its_value", OPTIONAL_CAST),
    ("integration::option::widened_payloads::a_narrower_optional_passed_where_a_wider_optional_is_declared_keeps_its_value", OPTIONAL_CAST),
    ("integration::option::widened_payloads::a_narrower_optional_returned_as_a_wider_optional_keeps_its_value", OPTIONAL_CAST),
    ("integration::option::widened_payloads::a_narrower_optional_stored_into_a_wider_optional_keeps_its_value", OPTIONAL_CAST),
    ("integration::option::widened_payloads::a_narrower_optional_tuple_position_keeps_its_value", OPTIONAL_CAST),
    ("integration::option::widened_payloads::an_absent_narrower_optional_beside_a_bare_number_stays_absent", OPTIONAL_CAST),
    ("integration::type_checking::declared_type_positions::a_narrower_optional_read_through_a_field_is_converted_as_an_element", OPTIONAL_CAST),
    ("integration::type_checking::declared_type_positions::every_element_is_built_at_the_declared_element_type", OPTIONAL_CAST),
    ("integration::type_checking::declared_type_positions::every_position_builds_each_form_at_the_type_it_declares#2", OPTIONAL_CAST),
    ("integration::type_checking::declared_type_positions::every_position_builds_each_form_at_the_type_it_declares#3", OPTIONAL_CAST),
    ("integration::type_checking::declared_type_positions::every_tuple_position_is_built_at_its_declared_type", OPTIONAL_CAST),
    ("stdlib::mi_suite::test_system_option", OPTIONAL_CAST),
    ("integration::option::inline_seams::test_an_optional_compares_with_absent_and_bare_values", OPTIONAL_LIFT),
    ("integration::testing::assert_panics::test_assert_panics_catches_a_refused_parameter_guard", ASSERT_PANICS),
    ("integration::testing::assert_panics::test_assert_panics_inside_user_function", ASSERT_PANICS),
    ("integration::testing::assert_panics::test_assert_panics_keeps_the_closures_output_in_order", ASSERT_PANICS),
    ("integration::testing::assert_panics::test_assert_panics_nested_in_the_closure_of_another", ASSERT_PANICS),
    ("integration::testing::assert_panics::test_assert_panics_releases_a_concatenated_message", ASSERT_PANICS),
    ("integration::testing::assert_panics::test_assert_panics_releases_a_formatted_message", ASSERT_PANICS),
    ("integration::testing::assert_panics::test_assert_panics_releases_a_message_passed_as_a_parameter", ASSERT_PANICS),
    ("integration::testing::assert_panics::test_assert_panics_releases_what_the_panicking_frames_held", ASSERT_PANICS),
    ("integration::testing::assert_panics::test_assert_panics_takes_a_closure_ending_on_a_call_that_returns_a_value", ASSERT_PANICS),
    ("integration::testing::assert_panics::test_assert_panics_when_closure_panics", ASSERT_PANICS),
    ("integration::testing::assert_panics::test_assert_panics_with_capturing_closure", ASSERT_PANICS),
    ("integration::testing::assert_panics::test_assert_panics_with_expected_substring_pass", ASSERT_PANICS),
    ("stdlib::mi_suite::test_system_testing", ASSERT_PANICS),
    ("integration::list::loop_header_reads::test_a_loop_over_an_empty_and_a_never_allocated_list_reads_no_element", UNSET_VARIABLE),
    ("integration::variable::assignment_has_no_value::branches_nobody_reads_may_mix_an_assignment_and_a_value", VOID_CAST),
    ("integration::memory::heap_guard::test_heap_guard_traps_class_element_released_twice_by_drop_callback", RELEASED_TWICE),
    ("integration::memory::heap_guard::test_heap_guard_traps_closure_released_twice", RELEASED_TWICE),
    ("integration::memory::deep_release::test_a_chain_of_two_classes_holding_each_other_releases_cleanly", TOO_SLOW),
    ("integration::memory::deep_release::test_a_chain_through_a_base_class_field_releases_cleanly", TOO_SLOW),
    ("integration::memory::deep_release::test_a_chain_through_a_generic_box_releases_cleanly", TOO_SLOW),
    ("integration::memory::deep_release::test_a_chain_through_a_trait_member_releases_cleanly", TOO_SLOW),
    ("integration::memory::deep_release::test_a_chain_through_an_enum_payload_releases_cleanly", TOO_SLOW),
    ("integration::memory::deep_release::test_a_chain_through_list_fields_releases_cleanly", TOO_SLOW),
    ("integration::memory::deep_release::test_a_chain_through_map_values_releases_cleanly", TOO_SLOW),
    ("integration::memory::deep_release::test_a_flat_class_holding_a_long_chain_releases_cleanly", TOO_SLOW),
    ("integration::memory::deep_release::test_a_two_million_node_list_releases_cleanly", TOO_SLOW),
    ("integration::memory::deep_release::test_drop_hooks_run_in_chain_order_on_a_long_chain", TOO_SLOW),
    ("integration::memory::payload_places::a_million_inserts_allocate_one_node_each_and_copy_nothing", TOO_SLOW),
    ("integration::queue::large_queues::test_queue_fills_and_drains_two_million_elements_within_budget", TOO_SLOW),
    ("integration::fs::basic::test_create_dir", DISK),
    ("integration::fs::basic::test_delete_file", DISK),
    ("integration::fs::errors::test_create_dir_idempotent#1", DISK),
    ("integration::type_checking::written_binding_widths::an_untyped_binding_past_f32_beside_an_f32_operand_computes_at_float", MIXED_FLOATS),
];
