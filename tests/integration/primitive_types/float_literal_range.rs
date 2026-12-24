// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A float literal must fit the float width it is written into.
//!
//! A finite number past the largest `f32` would round to infinity when it is
//! stored as one. That is never what a number written in the source asks for,
//! so it is refused, as an integer literal past its type is. Infinity written
//! on purpose is accepted: `INF`, or an explicit narrowing (`1.0e300 as f32`),
//! which gives the infinity the host's conversion gives.

use super::utils::*;

const F32_CODE: &str = "MER_TYP_105";

/// Asserts `source` is refused at the line holding `marker` for a literal that
/// `f32` cannot hold, naming the literal and offering the two repairs.
fn assert_past_f32(source: &str, marker: &str, written: &str) {
    let diagnostic = assert_refused_at(source, F32_CODE, marker);
    for part in [written, "f32", "3.4028235e38"] {
        assert!(
            diagnostic.message.contains(part),
            "missing {part}: {}",
            diagnostic.message
        );
    }
    let help = diagnostic.help.unwrap_or_default();
    assert!(
        help.contains("float") && help.contains("INF"),
        "the help offers `float` and `INF`: {help}"
    );
}

#[test]
fn a_literal_past_f32_in_a_declared_f32_binding_is_refused() {
    assert_past_f32(
        "
use system.io

fn main()
    let b f32 = 1.0e300
    println(f\"{b}\")
",
        "let b f32",
        "1e300",
    );
}

#[test]
fn a_negated_literal_past_f32_is_refused() {
    assert_past_f32(
        "
use system.io

fn main()
    let b f32 = -1.0e300
    println(f\"{b}\")
",
        "let b f32",
        "1e300",
    );
}

#[test]
fn a_literal_past_f32_in_a_const_an_argument_and_a_return_is_refused() {
    for (source, marker) in [
        (
            "
use system.io

const C f32 = 1.0e300

fn main()
    println(f\"{C}\")
",
            "const C f32",
        ),
        (
            "
use system.io

fn same(x f32) f32
    x

fn main()
    println(f\"{same(1.0e300)}\")
",
            "same(1.0e300)",
        ),
        (
            "
use system.io

fn big() f32
    1.0e300

fn main()
    println(f\"{big()}\")
",
            "    1.0e300",
        ),
    ] {
        assert_past_f32(source, marker, "1e300");
    }
}

#[test]
fn a_literal_past_f32_as_an_element_of_an_f32_list_is_refused() {
    assert_past_f32(
        "
use system.io

fn main()
    let xs List<f32> = List([1.0, 1.0e300])
    println(f\"{xs[1]}\")
",
        "let xs",
        "1e300",
    );
}

/// The largest `f32` fits, and so does a literal that rounds to it; one past
/// the midpoint to the next power of two rounds to infinity and does not.
#[test]
fn the_largest_f32_fits_and_one_rounding_past_it_is_refused() {
    assert_runs_with_output(
        "
use system.io

fn main()
    let b f32 = 3.4028235e38
    println(f\"{b == 3.4028235e38 as f32}\")
",
        "true",
    );
    assert_past_f32(
        "
use system.io

fn main()
    let b f32 = 3.4028236e38
    println(f\"{b}\")
",
        "let b f32",
        "3.4028236e38",
    );
}

/// An untyped `const` past `f32` does not take the width, as an untyped
/// integer `const` past `u8` does not, so storing it into an `f32` is a
/// mismatch with the `as` repair.
#[test]
fn an_untyped_const_past_f32_does_not_take_the_f32_width() {
    let diagnostic = assert_refused_at(
        "
use system.io

const BIG = 1.0e300

fn main()
    let b f32 = BIG
    println(f\"{b}\")
",
        "MER_TYP_002",
        "let b f32",
    );
    assert!(diagnostic.message.contains("f32"), "{}", diagnostic.message);
}

#[test]
fn an_explicit_narrowing_past_f32_gives_infinity_as_the_host_converts() {
    assert_runs_with_output(
        "
use system.io

fn main()
    let b = 1.0e300 as f32
    let c = -1.0e300 as f32
    println(f\"{b} {c}\")
",
        "inf -inf",
    );
}

#[test]
fn infinity_written_as_inf_is_held_by_an_f32() {
    assert_runs_with_output(
        "
use system.io
use system.math

fn main()
    let b f32 = INF
    let c f32 = -INF
    println(f\"{b} {c} {b > 3.4028235e38 as f32}\")
",
        "inf -inf true",
    );
}

/// A `float` holds the number exactly as written.
#[test]
fn a_float_binding_holds_a_literal_past_f32() {
    assert_runs_with_output(
        "
use system.io
use system.math

fn main()
    let b = 1.0e300
    let c float = -1.0e300
    println(f\"{b == 1.0e300} {c == -1.0e300} {b < INF}\")
",
        "true true true",
    );
}
