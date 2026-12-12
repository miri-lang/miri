// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The program-wide MIR passes GPU code needs once every body is lowered:
//! the GPU copies of the functions kernels call, the values and the integer
//! constants device bodies hold checked against what the device can hold, and
//! the workgroup size each kernel runs with.

pub mod constant_lanes;
pub mod device_helpers;
pub mod device_values;
pub mod workgroups;

pub use constant_lanes::refuse_constants_outside_lanes;
pub use device_helpers::clone_gpu_device_helpers;
pub use device_values::refuse_values_outside_device;
pub use workgroups::{stamp_kernel_workgroups, WorkgroupError};
