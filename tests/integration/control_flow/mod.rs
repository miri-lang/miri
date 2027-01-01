// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

pub use crate::integration::utils;

pub mod block_valued_if;
pub mod bracket_line_after_block;
pub mod dead_code;
pub mod diverging_branches;
pub mod do_while_until;
pub mod edge_cases;
pub mod endless_loops;
pub mod for_iterables;
pub mod forall_cpu;
pub mod forall_jumps;
pub mod forever;
pub mod if_else;
pub mod iteration_protocol;
pub mod iteration_protocol_edges;
pub mod jump;
pub mod loop_variables;
pub mod match_assignment;
pub mod match_discarded_value;
pub mod operator_line_after_block;
pub mod range_direction;
pub mod range_struct;
pub mod range_values;
pub mod stepped_ranges;
pub mod tuple_loop_variables;
pub mod unless;
pub mod until;
pub mod while_for;
