// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! GPU integration tests.
//!
//! Test surfaces sharing this directory:
//!   * `device` — GPU availability detection via scalar-capability round-trip
//!     probes. Exposes `gpu_float_available()`, `gpu_int64_available()`, and
//!     `assert_gpu_runs_with_output()`.
//!   * `launch` — full Cranelift → `miri_gpu_launch_inline` → `wgpu` native
//!     dispatch path. Owns end-to-end value correctness for `forall`
//!     kernels now that the WGSL scalar mapping aligns host and device
//!     widths (`int` → `i64`).
//!   * `wgsl` — WGSL backend shader validity tests via naga validation only.
//!     Uses `assert_gpu_wgsl_valid` from `helpers` (no hardware required).

pub use crate::integration::utils;

pub mod accelerable;
pub mod access_races;
pub mod activation_handles;
pub mod atomic_plain_stores;
pub mod atomics;
pub mod availability;
pub mod box_blur;
pub mod browser_validation;
pub mod buffer_access;
pub mod buffer_exchanges;
pub mod buffer_parameters;
pub mod bundle_validation;
pub mod callee_atomics;
pub mod cast_indexes;
pub mod cast_saturation;
pub mod closure_captures;
pub mod concurrent_write;
pub mod const_sized_arrays;
pub mod const_tables;
pub mod constant_lanes;
pub mod cross_residency;
pub mod demos;
pub mod device;
pub mod device_checks;
pub mod device_integer_width;
pub mod device_values;
pub mod div_mod_range;
pub mod enum_positions;
pub mod error_paths;
pub mod evaluation_order;
pub mod field_buffers;
pub mod field_placement;
pub mod float_infinity;
pub mod forall_const_bounds;
pub mod forall_param_atomics;
pub mod forall_param_call;
pub mod forall_range_direction;
pub mod forall_routing;
pub mod frame_exchanges;
pub mod game_of_life;
pub mod generic_methods;
pub mod gpu_fn_launch;
pub mod gpu_for_capture_residency;
pub mod gpu_frame;
pub mod gpu_frame_ranges;
pub mod guard_shapes;
pub mod guarded_writes;
pub mod headless_runner;
pub mod helpers;
pub mod host_atomics;
pub mod host_rc_balance;
pub mod i32_range_validation;
pub mod idle_threads;
pub mod integer_overflow;
pub mod kernel_array_length;
pub mod kernel_callable_fns;
pub mod kernel_callable_methods;
pub mod kernel_cast_indexes;
pub mod kernel_faults;
pub mod kernel_launch_races;
pub mod kernel_loop_continue;
pub mod kernel_modules;
pub mod kernel_param_names;
pub mod large_forall;
pub mod launch;
pub mod launch_3d;
pub mod launch_aliasing;
pub mod launch_defaults;
pub mod launch_failure;
pub mod lent_receiver_holders;
pub mod loop_scoped_array_reinit;
pub mod loops_in_branches;
pub mod match_arm_order;
pub mod match_guards;
pub mod match_literals;
pub mod match_many_arms;
pub mod math_kernels;
pub mod named_launch_arguments;
pub mod persistent_buffer;
pub mod ping_pong;
pub mod program_end;
pub mod proven_checks;
pub mod read_only_capture;
pub mod reduce_gpu_residency;
pub mod refusal_codes;
pub mod reserved_names;
pub mod residency;
pub mod residency_closure_symbols;
pub mod residency_host_values;
pub mod residency_method_call_rejection;
pub mod residency_polymorphic;
pub mod run_telemetry_envelope;
pub mod runtime_start_gpu_for;
pub mod scalar_capture;
pub mod shared_array_races;
pub mod short_circuit_loops;
pub mod sized_constructor;
pub mod slice_readback;
pub mod smallest_i32_operands;
pub mod struct_buffer_flags;
pub mod struct_buffers;
pub mod struct_values;
pub mod uniform_index_writes;
pub mod uniform_portability;
pub mod unlaunched_kernel_calls;
pub mod variable_bound_gpu_for;
pub mod vector_arithmetic;
pub mod vector_builtins;
pub mod vector_calls;
pub mod vector_components;
pub mod vector_leading_reads;
pub mod vector_lists;
pub mod vector_math;
pub mod vector_remainder_negation;
pub mod vector_values;
pub mod vector_written_numbers;
pub mod vectors;
pub mod warp;
pub mod web_frame_submits;
pub mod web_page_hint;
pub mod web_program_end;
pub mod wgsl;
pub mod wgsl_identity;
pub mod wide_casts;
pub mod wide_matches;
pub mod wire_widths;
