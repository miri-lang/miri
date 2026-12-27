// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

pub use crate::integration::utils;

pub mod captured_parameters_across_exit;
pub mod captured_resources_across_exit;
pub mod computed_callees_across_exit;
pub mod exit;
pub mod loop_resources_across_exit;
pub mod named_callees_across_exit;
pub mod open_resources_across_exit;
pub mod resources_across_exit;
pub mod shutdown;
pub mod temporaries_across_exit;
pub mod trait_default_operators_across_exit;
