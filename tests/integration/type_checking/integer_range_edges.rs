// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A whole number written in the source is a value of an integer type when
//! that type's range holds it, `int` holding the host's 64 bits. Each edge is
//! read in every position a number takes the width of the place it is used:
//! a store, an argument, an operand beside a binding of that width, a
//! compound assignment, the default of `??`, an index, a branch and a match
//! arm. One step past an edge is refused once, where it is written, and
//! nowhere it is read.

use super::super::utils::*;

const PAST_INT: &str =
    "Integer literal '9223372036854775808' is out of range for the default int type (i64, max 9223372036854775807)";

const BELOW_INT: &str =
    "Integer literal '-9223372036854775809' is out of range for the default int type (i64, max 9223372036854775807)";

#[test]
fn the_edges_of_int_are_accepted_in_every_position() {
    assert_runs_with_output(
        r#"
fn take(v int) int: v

fn main()
    var a = 0
    a += 9223372036854775807
    let o int? = None
    let b = o ?? 9223372036854775807
    let c = take(9223372036854775807)
    let d = -9223372036854775808
    let e = o ?? -9223372036854775808
    let f = take(-9223372036854775808)
    var g = 0
    g += -9223372036854775808
    let h = g + 9223372036854775807
    println(f"{a} {b} {c} {d} {e} {f} {g} {h}")
"#,
        "9223372036854775807 9223372036854775807 9223372036854775807 -9223372036854775808 -9223372036854775808 -9223372036854775808 -9223372036854775808 -1",
    );
}

/// Each program writes `literal` once, on the line holding `marker`, in a
/// position where it takes the width `int`.
fn int_positions(literal: &str) -> Vec<(String, &'static str)> {
    vec![
        (format!("fn main()\n    let x = {literal}\n    println(f\"{{x}}\")\n"), "let x"),
        (
            format!("fn main()\n    var a = 1\n    a = a + 1\n    let b = a + {literal}\n    println(f\"{{b}}\")\n"),
            "let b",
        ),
        (
            format!("fn main()\n    var a = 1\n    a += {literal}\n    println(f\"{{a}}\")\n"),
            "a +=",
        ),
        (
            format!("fn main()\n    let o int? = None\n    let v = o ?? {literal}\n    println(f\"{{v}}\")\n"),
            "let v",
        ),
        (
            format!("fn take(v int) int: v\n\nfn main()\n    println(f\"{{take({literal})}}\")\n"),
            "println",
        ),
        (
            format!("use system.collections.list\n\nfn main()\n    let l = List([1, 2])\n    println(f\"{{l[{literal}]}}\")\n"),
            "println",
        ),
        (
            format!("fn main()\n    let m = {{1: 2}}\n    println(f\"{{m[{literal}]}}\")\n"),
            "println",
        ),
        (
            format!("fn main()\n    let c = true\n    let v = 1 if c else {literal}\n    println(f\"{{v}}\")\n"),
            "let v",
        ),
        (
            format!("fn main()\n    let c = 3\n    let v = match c\n        1: 5\n        _: {literal}\n    println(f\"{{v}}\")\n"),
            "_:",
        ),
    ]
}

#[test]
fn one_past_the_top_of_int_is_refused_once_in_every_position() {
    for (code, marker) in int_positions("9223372036854775808") {
        assert_only_refusal("MER_TYP_068", &code, marker, PAST_INT);
    }
}

#[test]
fn one_below_the_bottom_of_int_is_refused_once_in_every_position() {
    for (code, marker) in int_positions("-9223372036854775809") {
        assert_only_refusal("MER_TYP_068", &code, marker, BELOW_INT);
    }
}

#[test]
fn the_edges_of_i128_and_u128_written_at_int_are_refused_for_int() {
    for literal in [
        "170141183460469231731687303715884105727",
        "-170141183460469231731687303715884105728",
        "340282366920938463463374607431768211455",
    ] {
        let message = format!(
            "Integer literal '{literal}' is out of range for the default int type (i64, max 9223372036854775807)"
        );
        for (code, marker) in int_positions(literal) {
            assert_only_refusal("MER_TYP_068", &code, marker, &message);
        }
    }
}

/// A `const` and a `let` declared without a type, bound to one past the top
/// of `int`, each read in a position where it takes the width `int`.
fn binding_past_int_programs() -> Vec<(String, &'static str)> {
    let reads = [
        "    let a int = BIG\n    println(f\"{a}\")\n",
        "    var a = 1\n    a = a + 1\n    let b = a + BIG\n    println(f\"{b}\")\n",
        "    var a = 1\n    a += BIG\n    println(f\"{a}\")\n",
        "    let o int? = None\n    let v = o ?? BIG\n    println(f\"{v}\")\n",
        "    println(f\"{take(BIG)}\")\n",
        "    let v int? = Some(BIG)\n    println(f\"{v}\")\n",
        "    let v [int?; 2] = [BIG, None]\n    println(f\"{v[0]}\")\n",
        "    let v i128 = BIG\n    println(f\"{v}\")\n",
    ];
    let mut programs = Vec::new();
    for read in reads {
        programs.push((
            format!(
                "const BIG = 9223372036854775808\n\nfn take(v int) int: v\n\nfn main()\n{read}"
            ),
            "const BIG",
        ));
        programs.push((
            format!(
                "fn take(v int) int: v\n\nfn main()\n    let BIG = 9223372036854775808\n{read}"
            )
            .replace("BIG", "big"),
            "let big",
        ));
    }
    programs
}

#[test]
fn an_untyped_binding_one_past_the_top_of_int_is_refused_once_at_its_declaration() {
    for (code, marker) in binding_past_int_programs() {
        assert_only_refusal("MER_TYP_068", &code, marker, PAST_INT);
    }
}

#[test]
fn the_edges_of_u64_i128_and_u128_are_accepted_in_every_position() {
    assert_runs_with_output(
        r#"
fn take_u64(v u64) u64: v

fn take_i128(v i128) i128: v

fn take_u128(v u128) u128: v

fn main()
    let u u64 = 1
    let ou u64? = None
    var w u64 = 0
    w += 18446744073709551615
    println(f"{u < 18446744073709551615} {take_u64(18446744073709551615)} {ou ?? 18446744073709551615} {w}")
    let big i128 = 1
    let top u128 = 1
    println(f"{big < 170141183460469231731687303715884105727} {big > -170141183460469231731687303715884105728} {take_i128(-170141183460469231731687303715884105728)}")
    println(f"{top < 340282366920938463463374607431768211455} {take_u128(340282366920938463463374607431768211455)}")
"#,
        "true 18446744073709551615 18446744073709551615 18446744073709551615\ntrue true -170141183460469231731687303715884105728\ntrue 340282366920938463463374607431768211455",
    );
}

#[test]
fn one_past_an_edge_of_u64_i64_or_i128_is_refused_naming_the_type() {
    for (code, marker, message) in [
        (
            "fn take(v u64) u64: v\n\nfn main()\n    println(f\"{take(18446744073709551616)}\")\n",
            "println",
            "Integer literal '18446744073709551616' is out of range for u64 (max 18446744073709551615)",
        ),
        (
            "fn main()\n    let u u64 = 1\n    println(f\"{u < 18446744073709551616}\")\n",
            "println",
            "Integer literal '18446744073709551616' is out of range for u64 (max 18446744073709551615)",
        ),
        (
            "fn main()\n    let u i64 = 1\n    println(f\"{u < 9223372036854775808}\")\n",
            "println",
            "Integer literal '9223372036854775808' is out of range for i64 (max 9223372036854775807)",
        ),
        (
            "fn main()\n    let a i64 = 5\n    println(f\"{a > -9223372036854775809}\")\n",
            "println",
            "Integer literal '-9223372036854775809' is out of range for i64 (max 9223372036854775807)",
        ),
        (
            "fn take(v i128) i128: v\n\nfn main()\n    println(f\"{take(170141183460469231731687303715884105728)}\")\n",
            "println",
            "Integer literal '170141183460469231731687303715884105728' is out of range for i128 (max 170141183460469231731687303715884105727)",
        ),
        (
            "fn take(v i128) i128: v\n\nfn main()\n    println(f\"{take(-170141183460469231731687303715884105729)}\")\n",
            "println",
            "Integer literal '-170141183460469231731687303715884105729' is out of range for i128 (max 170141183460469231731687303715884105727)",
        ),
        (
            "fn main()\n    let big i128 = 1\n    println(f\"{big == 170141183460469231731687303715884105728}\")\n",
            "println",
            "Integer literal '170141183460469231731687303715884105728' is out of range for i128 (max 170141183460469231731687303715884105727)",
        ),
    ] {
        assert_only_refusal("MER_TYP_068", code, marker, message);
    }
}

#[test]
fn a_negative_literal_is_refused_for_an_unsigned_store_or_argument() {
    for (code, marker, message) in [
        (
            "fn main()\n    let a u128 = -1\n    println(f\"{a}\")\n",
            "let a",
            "Integer literal '-1' is out of range for u128 (max 340282366920938463463374607431768211455)",
        ),
        (
            "fn take(v u128) u128: v\n\nfn main()\n    println(f\"{take(-1)}\")\n",
            "println",
            "Integer literal '-1' is out of range for u128 (max 340282366920938463463374607431768211455)",
        ),
        (
            "fn take(v u8) u8: v\n\nfn main()\n    println(f\"{take(-1)}\")\n",
            "println",
            "Integer literal '-1' is out of range for u8 (max 255)",
        ),
    ] {
        assert_only_refusal("MER_TYP_068", code, marker, message);
    }
}

const NEGATIVE_AT_U64: &str =
    "Integer literal '-1' is out of range for u64 (max 18446744073709551615)";

/// Each program writes `-1` once, on the line holding `marker`, where it is
/// stored at an unsigned width: the default of `??`, the operand of a
/// compound assignment, a map key, a branch, a match arm, an element and a
/// field.
fn negative_at_unsigned_positions() -> Vec<(&'static str, &'static str, &'static str)> {
    vec![
        (
            "fn main()\n    let o u64? = None\n    let v = o ?? -1\n    println(f\"{v}\")\n",
            "let v",
            NEGATIVE_AT_U64,
        ),
        (
            "fn main()\n    let o u8? = None\n    let v = o ?? -1\n    println(f\"{v}\")\n",
            "let v",
            "Integer literal '-1' is out of range for u8 (max 255)",
        ),
        (
            "fn main()\n    let o u32? = None\n    let v = o ?? -1\n    println(f\"{v}\")\n",
            "let v",
            "Integer literal '-1' is out of range for u32 (max 4294967295)",
        ),
        (
            "fn main()\n    var u u64 = 5\n    u += -1\n    println(f\"{u}\")\n",
            "u +=",
            NEGATIVE_AT_U64,
        ),
        (
            "fn main()\n    var u u64 = 5\n    u -= -1\n    println(f\"{u}\")\n",
            "u -=",
            NEGATIVE_AT_U64,
        ),
        (
            "fn main()\n    var u u64 = 5\n    u *= -1\n    println(f\"{u}\")\n",
            "u *=",
            NEGATIVE_AT_U64,
        ),
        (
            "fn main()\n    var u u64 = 5\n    u /= -1\n    println(f\"{u}\")\n",
            "u /=",
            NEGATIVE_AT_U64,
        ),
        (
            "fn main()\n    var u u64 = 5\n    u %= -1\n    println(f\"{u}\")\n",
            "u %=",
            NEGATIVE_AT_U64,
        ),
        (
            "fn main()\n    var u u8 = 5\n    u += -1\n    println(f\"{u}\")\n",
            "u +=",
            "Integer literal '-1' is out of range for u8 (max 255)",
        ),
        (
            "fn main()\n    var u u32 = 5\n    u -= -1\n    println(f\"{u}\")\n",
            "u -=",
            "Integer literal '-1' is out of range for u32 (max 4294967295)",
        ),
        (
            "fn main()\n    let m Map<u64, int> = {1: 2}\n    println(f\"{m[-1]}\")\n",
            "println",
            NEGATIVE_AT_U64,
        ),
        (
            "fn main()\n    var m Map<u64, int> = {1: 2}\n    m[-1] = 3\n    println(f\"{m[1]}\")\n",
            "m[-1]",
            NEGATIVE_AT_U64,
        ),
        (
            "fn main()\n    let c = true\n    let x u64 = 1 if c else -1\n    println(f\"{x}\")\n",
            "let x",
            NEGATIVE_AT_U64,
        ),
        (
            "fn main()\n    let c = 3\n    let x u64 = match c\n        1: 5\n        _: -1\n    println(f\"{x}\")\n",
            "_:",
            NEGATIVE_AT_U64,
        ),
        (
            "use system.collections.list\n\nfn main()\n    let xs [u64] = List([1, -1])\n    println(f\"{xs.length()}\")\n",
            "let xs",
            NEGATIVE_AT_U64,
        ),
        (
            "fn main()\n    let xs [u64; 2] = [1, -1]\n    println(f\"{xs[0]}\")\n",
            "let xs",
            NEGATIVE_AT_U64,
        ),
        (
            "struct P\n    a u64\n\nfn main()\n    let p = P(a: -1)\n    println(f\"{p.a}\")\n",
            "let p",
            NEGATIVE_AT_U64,
        ),
    ]
}

#[test]
fn a_negative_literal_is_refused_naming_the_unsigned_type_wherever_it_is_stored() {
    for (code, marker, message) in negative_at_unsigned_positions() {
        assert_only_refusal("MER_TYP_068", code, marker, message);
    }
}

#[test]
fn a_literal_past_a_narrow_unsigned_type_is_refused_naming_it_as_a_default_or_compound_operand() {
    for (code, marker) in [
        (
            "fn main()\n    let o u8? = None\n    let v = o ?? 256\n    println(f\"{v}\")\n",
            "let v",
        ),
        (
            "fn main()\n    var u u8 = 5\n    u += 256\n    println(f\"{u}\")\n",
            "u +=",
        ),
    ] {
        assert_only_refusal(
            "MER_TYP_068",
            code,
            marker,
            "Integer literal '256' is out of range for u8 (max 255)",
        );
    }
}

#[test]
fn a_non_negative_literal_is_accepted_wherever_a_negative_one_is_refused_at_an_unsigned_type() {
    assert_runs_with_output(
        r#"
use system.collections.list

struct P
    a u64

fn main()
    let o u64? = None
    let small u8? = None
    let mid u32? = None
    println(f"{o ?? 1} {small ?? 255} {mid ?? 4294967295}")
    var u u64 = 5
    u += 1
    u -= 2
    u *= 3
    u /= 2
    u %= 4
    var a u8 = 5
    a += 250
    var b u32 = 5
    b -= 5
    println(f"{u} {a} {b}")
    var m Map<u64, int> = {1: 2}
    m[3] = 4
    println(f"{m[1]} {m[3]}")
    let c = true
    let x u64 = 2 if c else 1
    let k = 3
    let y u64 = match k
        1: 5
        _: 0
    let xs [u64] = List([1, 0])
    let ys [u64; 2] = [1, 0]
    let p = P(a: 0)
    println(f"{x} {y} {xs[1]} {ys[1]} {p.a}")
"#,
        "1 255 4294967295
2 255 0
2 4
2 0 0 0 0",
    );
}

#[test]
fn a_const_fold_reaching_an_edge_of_int_folds() {
    assert_runs_with_output(
        "const A = 9223372036854775806 + 1\nconst B = -9223372036854775807 - 1\nconst C i128 = 9223372036854775807 + 1\n\nfn main()\n    println(f\"{A} {B} {C}\")\n",
        "9223372036854775807 -9223372036854775808 9223372036854775808",
    );
}

#[test]
fn a_const_fold_reaching_past_int_is_refused_at_the_operation() {
    for (code, marker, message) in [
        (
            "const A = 9223372036854775807 + 1\n\nfn main()\n    println(f\"{A}\")\n",
            "const A",
            "integer overflow: 9223372036854775807 + 1 is 9223372036854775808, outside int (-9223372036854775808 to 9223372036854775807)",
        ),
        (
            "const A = 4611686018427387904 * 2\n\nfn main()\n    println(f\"{A}\")\n",
            "const A",
            "integer overflow: 4611686018427387904 * 2 is 9223372036854775808, outside int (-9223372036854775808 to 9223372036854775807)",
        ),
        (
            "const A = -9223372036854775807 - 2\n\nfn main()\n    println(f\"{A}\")\n",
            "const A",
            "integer overflow: -9223372036854775807 - 2 is -9223372036854775809, outside int (-9223372036854775808 to 9223372036854775807)",
        ),
        (
            "const A = 9223372036854775807\nconst B = A + 1\n\nfn main()\n    println(f\"{B}\")\n",
            "const B",
            "integer overflow: 9223372036854775807 + 1 is 9223372036854775808, outside int (-9223372036854775808 to 9223372036854775807)",
        ),
        (
            "const A = -9223372036854775807 - 1\nconst B = A - 1\n\nfn main()\n    println(f\"{B}\")\n",
            "const B",
            "integer overflow: -9223372036854775808 - 1 is -9223372036854775809, outside int (-9223372036854775808 to 9223372036854775807)",
        ),
    ] {
        assert_only_refusal("MER_TYP_065", code, marker, message);
    }
}
