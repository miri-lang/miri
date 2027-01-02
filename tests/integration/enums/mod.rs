// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

pub use crate::integration::utils;

pub mod declared_tags;
pub mod definition;
pub mod dps;
pub mod float_payload;
pub mod functions;
pub mod generic_enum_leaks;
pub mod generic_own_type_signature;
pub mod held_match_places;
pub mod held_values;
pub mod int128_payload;
pub mod later_declared_enum;
pub mod managed;
pub mod matching;
pub mod methods;
pub mod payload_columns;
pub mod payload_less_generic_variant;
pub mod payload_substitution;
pub mod recursive_collections;
pub mod repeated_variants;
pub mod statics;
pub mod unbound_argument_bindings;
pub mod values_built_at_expected_type;
pub mod written_type_arguments;
