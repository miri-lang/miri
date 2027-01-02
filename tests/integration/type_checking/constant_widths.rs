// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A `const` declared without a type takes the width of each place it is used
//! only when its initializer is a number written in the source. One that
//! names a constant with a declared type, or computes with it, has that type,
//! so a place too narrow for the type refuses it as it refuses the declared
//! constant itself.

use super::super::utils::*;
use crate::integration::gpu::helpers::{assert_gpu_wgsl_valid, compile_to_wgsl};

/// A declared `f64` no `f32` holds exactly, and an untyped constant naming it.
const ALIAS: &str = "
const D f64 = 16777217.0
const C = D
";

/// Asserts that `{declarations}` followed by `{program}` is refused once, at
/// the line holding `marker`, for the type mismatch `message`.
fn assert_mismatch(declarations: &str, program: &str, marker: &str, message: &str) {
    assert_only_refusal(
        "MER_TYP_002",
        &format!("{declarations}{program}"),
        marker,
        message,
    );
}

const STORE_AS_F32: &str = "
fn main()
    let g f32 = C
    println(f\"{g}\")
";

#[test]
fn a_const_folded_from_a_declared_f64_is_refused_as_an_f32_store() {
    for initializer in [
        "D",
        "D * 2.0",
        "2.0 * D",
        "-D",
        "D if true else 1.0",
        "1.0 if false else D",
    ] {
        assert_mismatch(
            &format!("const D f64 = 16777217.0\nconst C = {initializer}\n"),
            STORE_AS_F32,
            "let g f32",
            "Type mismatch for variable 'g': expected f32, got f64",
        );
    }
}

/// The repair is the one a store of the declared constant itself is given.
#[test]
fn a_const_naming_a_declared_f64_is_refused_with_the_repair_of_the_declared_one() {
    let store = |name: &str| {
        let source = format!(
            "{ALIAS}{}",
            STORE_AS_F32.replace("= C", &format!("= {name}"))
        );
        assert_refused_at(&source, "MER_TYP_002", "let g f32")
    };
    let (alias, declared) = (store("C"), store("D"));
    assert_eq!(alias.message, declared.message);
    assert_eq!(alias.help, declared.help);
}

#[test]
fn a_chain_of_consts_from_a_declared_f64_is_refused_as_an_f32_store() {
    assert_mismatch(
        &format!("{ALIAS}const E = C\nconst F = E * 1.0\n"),
        &STORE_AS_F32.replace("= C", "= F"),
        "let g f32",
        "Type mismatch for variable 'g': expected f32, got f64",
    );
}

/// A `let` naming such a constant, and a constant declared in a body, follow
/// the same rule.
#[test]
fn a_binding_in_a_body_naming_a_declared_f64_const_is_refused_as_an_f32_store() {
    assert_mismatch(
        ALIAS,
        "
fn main()
    let c = C
    let g f32 = c
    println(f\"{g}\")
",
        "let g f32",
        "Type mismatch for variable 'g': expected f32, got f64",
    );
    assert_mismatch(
        "",
        "
fn main()
    const D f64 = 16777217.0
    const C = D
    let g f32 = C
    println(f\"{g}\")
",
        "let g f32",
        "Type mismatch for variable 'g': expected f32, got f64",
    );
}

/// An integer constant is judged by its type too, whether or not its value
/// would fit the narrower one.
#[test]
fn a_const_folded_from_a_declared_i64_is_refused_as_an_i32_store() {
    for (value, initializer) in [
        ("5000000000", "D"),
        ("5", "D"),
        ("5", "D + 1"),
        ("5", "D | 1"),
        ("5", "~D"),
    ] {
        assert_mismatch(
            &format!("const D i64 = {value}\nconst C = {initializer}\n"),
            "
fn main()
    let x i32 = C
    println(f\"{x}\")
",
            "let x i32",
            "Type mismatch for variable 'x': expected i32, got i64",
        );
    }
}

/// The same constant is refused in every place that declares an `f32`, with
/// the message each gives a declared `f64`.
#[test]
fn a_const_naming_a_declared_f64_is_refused_in_every_f32_place() {
    for (program, marker, message) in [
        (
            "
fn take(x f32) f32
    return x

fn main()
    println(f\"{take(C)}\")
",
            "take(C)",
            "Type mismatch for argument 'x': expected f32, got f64",
        ),
        (
            "
struct S
    x f32

fn main()
    let s = S(x: C)
    println(f\"{s.x}\")
",
            "S(x: C)",
            "Type mismatch for field 'x': expected f32, got f64",
        ),
        (
            "
class S
    public var x f32 = C

fn main()
    let s = S()
    println(f\"{s.x}\")
",
            "var x f32",
            "Type mismatch for variable 'x': expected f32, got f64",
        ),
        (
            "
fn give() f32
    return C

fn main()
    println(f\"{give()}\")
",
            "return C",
            "Invalid return type: expected f32, got f64",
        ),
        (
            "
fn main()
    let xs [f32; 1] = [C]
    println(f\"{xs[0]}\")
",
            "let xs",
            "Type mismatch for variable 'xs': expected [f32; 1], got [f64; 1]",
        ),
        (
            "
fn main()
    let x f32? = Some(C)
    println(f\"{x}\")
",
            "let x",
            "Type mismatch for variable 'x': expected f32?, got f64?",
        ),
        (
            "
const F f32 = C

fn main()
    println(f\"{F}\")
",
            "const F",
            "Type mismatch for variable 'F': expected f32, got f64",
        ),
    ] {
        assert_mismatch(ALIAS, program, marker, message);
    }
}

/// Beside a narrower operand the constant has the type it names, so the two
/// compute and compare at the wider type and nothing is rounded or wrapped.
#[test]
fn a_const_naming_a_declared_width_computes_at_it_beside_a_narrower_operand() {
    assert_runs_with_output(
        &format!(
            "{ALIAS}
const WIDE i64 = 5000000000
const BIG = WIDE

fn none_yet() f32
    return 0.0

fn no_count() i32
    return 0

fn main()
    let near f32 = 16777216.0
    println(f\"{{none_yet() + C}} {{near == C}} {{no_count() + BIG}}\")
"
        ),
        "16777217.0 false 5000000000",
    );
}

/// Every form of number written in the source still takes the width of its
/// place when a constant names it.
#[test]
fn a_const_folded_from_written_numbers_takes_the_width_of_its_place() {
    assert_runs_with_output(
        r#"
const K = 0.3 * 3.0
const NEXT = K
const PICKED = NEXT if true else 2.0
const FIVE = 5
const ODD = FIVE * 2 | 1

fn take(x f32) f32
    return x

fn main()
    let a f32 = K
    let b f32 = NEXT
    let c f32 = take(PICKED)
    let d i32 = ODD
    let e u8 = ~FIVE
    let f [f32; 2] = [K, -NEXT]
    println(f"{a == b} {b == c} {f[0] == a} {f[1] == -a} {a < 0.91 and a > 0.89} {d} {e}")
"#,
        "true true true true true 11 250",
    );
}

const LIMITS: (&str, &str) = (
    "limits.mi",
    "public const WIDE f64 = 16777217.0
public const ALIAS = WIDE
public const FREE = 0.5
",
);

/// An imported constant is judged as the module declaring it wrote it.
#[test]
fn an_imported_const_keeps_the_width_it_was_declared_with() {
    for name in ["ALIAS", "HERE"] {
        let main = format!(
            "use local.limits.{{WIDE, ALIAS}}

const HERE = WIDE

fn main()
    let g f32 = {name}
    println(f\"{{g}} {{HERE}} {{ALIAS}}\")
"
        );
        assert_project_compiler_error(
            &[("main.mi", &main), LIMITS],
            "Type mismatch for variable 'g': expected f32, got f64",
        );
    }
    assert_project_runs_with_output(
        &[
            (
                "main.mi",
                "use local.limits.{FREE}

const HERE = FREE * 3.0

fn main()
    let g f32 = HERE
    let h f32 = FREE
    println(f\"{g} {h}\")
",
            ),
            LIMITS,
        ],
        "1.5 0.5",
    );
}

/// The rule is the same where the constant reaches the device: as an element
/// a buffer is uploaded with, and read in a kernel or a function it calls.
#[test]
fn a_const_naming_a_declared_float_is_refused_as_an_f32_on_the_device() {
    for (program, marker, message) in [
        (
            "
fn main()
    gpu var ys [f32; 2] = [C, 1.0]
    let host = ys
    println(f\"{host[0]}\")
",
            "gpu var ys",
            "Type mismatch for variable 'ys': expected [f32; 2], got [float; 2]",
        ),
        (
            "
fn main()
    gpu var ys = Array<f32, 3>()
    forall i in 0..3
        ys[i] = C
    let host = ys
    println(f\"{host[1]}\")
",
            "ys[i] = C",
            "Type mismatch in assignment: cannot assign float to f32",
        ),
        (
            "
fn pick() f32
    return C

fn main()
    gpu var ys = Array<f32, 3>()
    forall i in 0..3
        ys[i] = pick()
    let host = ys
    println(f\"{host[1]}\")
",
            "return C",
            "Invalid return type: expected f32, got float",
        ),
    ] {
        assert_mismatch(
            "use system.collections.array

const D float = 16777217.0
const C = D
",
            program,
            marker,
            message,
        );
    }
}

/// A constant folded from numbers written in the source is an `f32` and an
/// `i32` in a kernel, as the numbers would be there.
#[test]
fn a_const_folded_from_written_numbers_takes_the_width_of_a_buffer_element() {
    let source = "
use system.collections.array

const HALF = 1.0 / 2.0
const SCALE = HALF
const STEP = 2 + 1

fn main()
    gpu var ys = Array<f32, 3>()
    gpu var ns = Array<i32, 3>()
    forall i in 0..3
        ys[i] = ys[i] * SCALE
        ns[i] = ns[i] + STEP
";
    let wgsl = compile_to_wgsl(source);
    assert!(wgsl.contains("* 0.5"), "{wgsl}");
    assert_gpu_wgsl_valid(source);
}

/// A field of a struct, and an element of a tuple, holding a string beside it
/// is written at the width the constant has.
#[test]
fn a_constant_beside_a_string_in_a_struct_or_tuple_keeps_its_value() {
    assert_runs_with_output(
        r#"
use system.io
use system.collections.list

const WIDE i64 = 5000000000
const ALIAS = WIDE
const SMALL = 7
const TAG = "tag"
const HALF = 0.5

struct Row
    tag String
    total i64
    small i32
    share f32
    more [i32]

fn main()
    var rows = List<Row>()
    for i in 0..2
        rows.push(Row(tag: TAG + f"{i}", total: ALIAS, small: SMALL, share: HALF, more: List([SMALL, 1])))
    let t = (TAG + "x", ALIAS, SMALL)
    println(f"{rows[1].tag} {rows[1].total} {rows[1].small} {rows[1].share} {rows[1].more[0]} {t.0} {t.1} {t.2}")
"#,
        "tag1 5000000000 7 0.5 7 tagx 5000000000 7",
    );
}
