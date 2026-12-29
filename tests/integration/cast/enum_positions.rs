// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! An enum without payloads converts to its position with `as`, and back.
//!
//! The position is the order the variants are declared in, from `0`, so
//! `Kind` below puts `Scout` at 0, `Brute` at 1 and `Darter` at 2, an order
//! that sorting the names would not give. Any integer type is a target. The
//! way back is the cast with an optional target: `n as Kind?` is the variant
//! at position `n`, or `None` when no variant is there, so it never traps. A
//! plain `n as Kind` is refused, since not every number is a `Kind`, and an
//! enum whose variants carry payloads has no position to convert.

use super::super::utils::*;

const KIND: &str = "
enum Kind
    Scout
    Brute
    Darter
";

/// `KIND` followed by `body`.
fn with_kind(body: &str) -> String {
    format!("{KIND}\n{body}")
}

#[test]
fn test_an_enum_variant_converts_to_its_declared_position() {
    assert_runs_with_output(
        &with_kind(
            "
fn position(k Kind) int
    k as int

fn main()
    let darter = Kind.Darter
    println(f'{Kind.Scout as int} {Kind.Brute as int} {darter as int}')
    println(f'{position(Kind.Scout)} {position(Kind.Brute)} {position(darter)}')
",
        ),
        "0 1 2\n0 1 2",
    );
}

/// An enum declared with its names in sorted order: each variant's position
/// is the same number, read straight from the value.
#[test]
fn test_an_enum_declared_in_sorted_order_converts_to_its_position() {
    assert_runs_with_output(
        "
enum Grade
    Alpha
    Beta
    Gamma

fn position(g Grade) u8
    g as u8

fn main()
    println(f'{position(Grade.Alpha)} {position(Grade.Beta)} {position(Grade.Gamma)}')
    match 2 as Grade?
        Some(Grade.Gamma): println('gamma')
        _: println('other')
",
        "0 1 2\ngamma",
    );
}

#[test]
fn test_an_enum_converts_to_every_integer_width() {
    assert_runs_with_output(
        &with_kind(
            "
fn main()
    let k = Kind.Darter
    let a = k as i8
    let b = k as i16
    let c = k as i32
    let d = k as i64
    let e = k as i128
    let f = k as u8
    let g = k as u16
    let h = k as u32
    let m = k as u64
    let n = k as u128
    let o = k as int
    println(f'{a} {b} {c} {d} {e} {f} {g} {h} {m} {n} {o}')
",
        ),
        "2 2 2 2 2 2 2 2 2 2 2",
    );
}

/// The cast's value has the target's type, so it is stored at a narrow width
/// with no further conversion and computes there.
#[test]
fn test_an_enum_position_is_a_value_of_the_narrow_target() {
    assert_runs_with_output(
        &with_kind(
            "
fn main()
    let small u8 = Kind.Darter as u8
    let signed i8 = Kind.Brute as i8 - 3
    let sum = small + (Kind.Brute as u8)
    println(f'{small} {signed} {sum}')
",
        ),
        "2 -2 3",
    );
}

#[test]
fn test_an_enum_position_indexes_a_constant_table() {
    assert_runs_with_output(
        &with_kind(
            "
const SIZE = [10, 20, 30]

fn size_of(k Kind) int
    SIZE[k as int]

fn main()
    println(f'{size_of(Kind.Scout)} {size_of(Kind.Brute)} {size_of(Kind.Darter)}')
",
        ),
        "10 20 30",
    );
}

/// `name(n)` reads the variant at position `n` back with `n as Kind?`.
const NAME: &str = "
fn name(n int) String
    match n as Kind?
        Some(Kind.Scout): 'scout'
        Some(Kind.Brute): 'brute'
        Some(Kind.Darter): 'darter'
        None: 'none'
";

#[test]
fn test_a_position_in_range_reads_back_its_variant() {
    assert_runs_with_output(
        &with_kind(&format!(
            "{NAME}
fn main()
    println(f'{{name(0)}} {{name(1)}} {{name(2)}}')
"
        )),
        "scout brute darter",
    );
}

#[test]
fn test_a_position_past_the_last_variant_reads_back_none() {
    assert_runs_with_output(
        &with_kind(&format!(
            "{NAME}
fn main()
    println(f'{{name(3)}} {{name(1000000)}}')
"
        )),
        "none none",
    );
}

#[test]
fn test_a_negative_position_reads_back_none() {
    assert_runs_with_output(
        &with_kind(&format!(
            "{NAME}
fn main()
    println(f'{{name(-1)}} {{name(-3)}}')
"
        )),
        "none none",
    );
}

/// A position held at any width reads back the same variant, and a value
/// past the enum at that width, the most negative `i8` or a `u64` past
/// every `int`, reads back `None`.
#[test]
fn test_a_position_at_any_width_reads_back_its_variant() {
    assert_runs_with_output(
        &with_kind(
            "
fn shown(k Kind?) String
    match k
        Some(Kind.Scout): 'scout'
        Some(Kind.Brute): 'brute'
        Some(Kind.Darter): 'darter'
        None: 'none'

fn main()
    let a u8 = 2
    let b i8 = -128
    let c u64 = 18446744073709551615
    let d i128 = 1
    let e u32 = 0
    let f i16 = 3
    println(f'{shown(a as Kind?)} {shown(b as Kind?)} {shown(c as Kind?)}')
    println(f'{shown(d as Kind?)} {shown(e as Kind?)} {shown(f as Kind?)}')
",
        ),
        "darter none none\nbrute scout none",
    );
}

#[test]
fn test_every_variant_survives_the_round_trip_through_its_position() {
    assert_runs_with_output(
        &with_kind(
            "
fn main()
    var back = 0
    for k in [Kind.Scout, Kind.Brute, Kind.Darter]
        if (k as int) as Kind? == Some(k)
            back += 1
    println(f'{back}')
",
        ),
        "3",
    );
}

#[test]
fn test_a_plain_cast_of_a_number_to_an_enum_is_refused_with_the_optional_repair() {
    let source = with_kind(
        "
fn main()
    let n = 1
    let k = n as Kind
",
    );
    let diagnostic = assert_refused_at(&source, "MER_TYP_063", "let k = n as Kind");
    assert!(
        diagnostic.message.contains("not every `int` is a `Kind`"),
        "{}",
        diagnostic.message
    );
    let help = diagnostic.help.unwrap_or_default();
    assert!(
        help.contains("`n as Kind?`") && help.contains("None"),
        "{help}"
    );
}

/// `SHAPE` has a variant with a payload, so its values are more than a
/// position, in either direction.
const SHAPE: &str = "
enum Shape
    Dot
    Circle(float)
";

#[test]
fn test_an_enum_with_payloads_is_refused_as_a_cast_source() {
    let source = format!("{SHAPE}\nfn main()\n    let n = Shape.Dot as int\n");
    let diagnostic = assert_refused_at(&source, "MER_TYP_063", "let n = Shape.Dot");
    assert!(
        diagnostic.message.contains("carry payloads"),
        "{}",
        diagnostic.message
    );
}

#[test]
fn test_an_enum_with_payloads_is_refused_as_a_cast_target() {
    let source = format!("{SHAPE}\nfn main()\n    let s = 0 as Shape?\n");
    let diagnostic = assert_refused_at(&source, "MER_TYP_063", "let s = 0 as Shape?");
    assert!(
        diagnostic.message.contains("carry payloads"),
        "{}",
        diagnostic.message
    );
}

/// A position is an integer: a float target, and a float or `bool` read
/// back, are refused.
#[test]
fn test_an_enum_position_converts_to_integers_only() {
    for (body, marker) in [
        ("    let f = Kind.Brute as float\n", "let f"),
        ("    let k = 1.0 as Kind?\n", "let k"),
        ("    let k = true as Kind?\n", "let k"),
    ] {
        let source = with_kind(&format!("fn main()\n{body}"));
        assert_refused_at(&source, "MER_TYP_063", marker);
    }
}

/// `enum Tile` with `count` variants, `V0` to the last.
fn tile_of(count: usize) -> String {
    let variants: String = (0..count).map(|at| format!("    V{at}\n")).collect();
    format!("enum Tile\n{variants}")
}

/// A target holding the last position takes every variant: 128 variants
/// end at 127, an `i8`, and 256 at 255, a `u8`.
#[test]
fn test_a_narrow_target_holding_the_last_position_is_accepted() {
    for (count, target, last) in [(128, "i8", 127), (256, "u8", 255)] {
        let source = format!(
            "{}\nfn main()\n    let first = Tile.V0 as {target}\n    let last = Tile.V{last} as {target}\n    println(f'{{first}} {{last}}')\n",
            tile_of(count)
        );
        assert_runs_with_output(&source, &format!("0 {last}"));
    }
}

/// A target that cannot hold the last position would wrap the positions
/// past it, so it is refused, naming the narrowest type that holds it.
#[test]
fn test_a_narrow_target_missing_the_last_position_is_refused() {
    for (count, target, wider) in [(129, "i8", "i16"), (257, "u8", "u16")] {
        let source = format!(
            "{}\nfn main()\n    let p = Tile.V0 as {target}\n",
            tile_of(count)
        );
        let diagnostic = assert_refused_at(&source, "MER_TYP_063", "let p");
        let last = count - 1;
        assert_eq!(
            diagnostic.message,
            format!("`Tile` has {count} variants; position {last} does not fit in `{target}`")
        );
        let help = diagnostic.help.unwrap_or_default();
        assert_eq!(
            help,
            format!("cast to a wider integer such as `{wider}` or `int`")
        );
    }
}

/// An enum of one variant has only position `0`, which every integer holds.
#[test]
fn test_an_enum_of_one_variant_fits_every_target() {
    assert_runs_with_output(
        &format!(
            "{}\nfn main()\n    let p = Tile.V0 as i8\n    let q = Tile.V0 as u8\n    println(f'{{p}} {{q}}')\n",
            tile_of(1)
        ),
        "0 0",
    );
}
