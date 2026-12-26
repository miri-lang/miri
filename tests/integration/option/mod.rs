// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

pub use crate::integration::utils;

pub mod basic;
pub mod coalescing;
pub mod comparison_in_loops;
pub mod declared_branch_values;
pub mod declared_literal_sites;
pub mod declared_nested_optional_literals;
pub mod declared_optional_literals;
pub mod declared_tail_values;
pub mod declared_variant_payloads;
pub mod declared_written_numbers;
pub mod edge_cases;
pub mod held_bytes_round_trips;
pub mod inline_seams;
pub mod inline_values;
pub mod leading_none_branches;
pub mod matching;
pub mod nested;
pub mod nested_none_literals;
pub mod nullable_pointer;
pub mod nullable_pointer_aliases;
pub mod nullable_pointer_dispatch;
pub mod nullable_pointer_flows;
pub mod optional_arguments;
pub mod optional_declaration;
pub mod optional_elements;
pub mod optional_fields;
pub mod optional_methods;
pub mod optional_patterns;
pub mod parameter_named_types;
pub mod rc_managed;
pub mod undeclared_mixed_values;
pub mod widened_payloads;
pub mod written_in_full;
