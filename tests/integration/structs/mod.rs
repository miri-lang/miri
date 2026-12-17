// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

pub use crate::integration::utils;

pub mod copy_drop;
pub mod definition;
pub mod edge_cases;
pub mod fields;
pub mod functions;
pub mod later_declared_struct;
pub mod managed_field_assignment;
pub mod mixed_widths;
pub mod repeated_fields;
pub mod value_identity;
pub mod value_semantics;
pub mod values;
pub mod vector_names;
