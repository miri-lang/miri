// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The program-wide MIR passes GPU code needs once every body is lowered:
//! the GPU copies of the functions kernels call and of those compiled for the
//! buffers a call passes them, the values and the integer
//! constants device bodies hold checked against what the device can hold, the
//! workgroup size each kernel runs with, and the warp lanes it reads checked
//! against that size.

pub mod buffer_copies;
pub mod constant_lanes;
pub mod device_helpers;
pub mod device_values;
pub mod group_arguments;
pub mod warp_lanes;
pub mod workgroups;

pub use constant_lanes::refuse_constants_outside_lanes;
pub use device_helpers::clone_gpu_device_helpers;
pub use device_values::refuse_values_outside_device;
pub use warp_lanes::refuse_lanes_outside_block;
pub use workgroups::{stamp_kernel_workgroups, WorkgroupError};
