// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

pub use crate::integration::utils;

pub mod arm_order;
pub mod arm_values;
pub mod booleans;
pub mod constant_arms;
pub mod constant_array_alternatives;
pub mod default_arms;
pub mod exhaustiveness;
pub mod float_literals;
pub mod inline_if_arms;
pub mod integration;
pub mod jump_arms;
pub mod literals;
pub mod missing_arm_help;
pub mod narrow_integer_literals;
pub mod nested_payloads;
pub mod nested_tuples;
pub mod optional_literal_arms;
pub mod or_patterns;
pub mod predicate_arms;
pub mod repeated_arms;
pub mod variables_guards;
pub mod wide_literals;
pub mod written_number_arms;
