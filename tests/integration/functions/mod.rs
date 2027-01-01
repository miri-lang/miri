// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

pub use crate::integration::utils;

pub mod advanced;
pub mod arg_count;
pub mod basic;
pub mod default_arguments;
pub mod evaluation_order;
pub mod held_results;
pub mod large_frames;
pub mod main_return;
pub mod named_arguments;
pub mod nested;
pub mod out_function_types;
pub mod out_function_values;
pub mod parameter_guards;
pub mod recursive;
pub mod stack_overflow;
pub mod written_path_order;
