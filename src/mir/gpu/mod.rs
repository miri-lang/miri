// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The program-wide MIR passes GPU code needs once every body is lowered:
//! the GPU copies of the functions kernels call, the constant tables they
//! read checked against the device's lanes, and the workgroup size each
//! kernel runs with.

pub mod device_helpers;
pub mod table_lanes;
pub mod workgroups;

pub use device_helpers::clone_gpu_device_helpers;
pub use table_lanes::refuse_tables_outside_lanes;
pub use workgroups::{stamp_kernel_workgroups, WorkgroupError};
