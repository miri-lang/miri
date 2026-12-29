// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! `&=`, `|=` and `^=` are the compound forms of `&`, `|` and `^`, as `+=`
//! is of `+`: `x op= y` stores `x op y` back into `x`. Each is accepted,
//! refused and lowered wherever the written operator and `+=` are.

use super::utils::*;
use crate::integration::gpu::device::assert_gpu_runs_with_output;
use crate::integration::gpu::helpers::assert_gpu_wgsl_valid;
use crate::utils::miri_check_json;
use miri::diagnostics::json::JsonDiagnostic;

/// Every integer width the bitwise operators take.
const INTEGER_WIDTHS: [&str; 11] = [
    "i8", "i16", "i32", "i64", "i128", "u8", "u16", "u32", "u64", "u128", "int",
];

/// A program that, for each width, starts a `var` at 12 and applies `^=`,
/// `|=` and `&=` to it in turn, printing the value after each.
fn every_width_program() -> String {
    let mut program = String::from("fn main()\n");
    for width in INTEGER_WIDTHS {
        program.push_str(&format!(
            "    var x_{width} {width} = 12
    let m_{width} {width} = 10
    x_{width} ^= m_{width}
    let a_{width} = x_{width}
    x_{width} |= 9
    let b_{width} = x_{width}
    x_{width} &= m_{width}
    println(f\"{{a_{width}}} {{b_{width}}} {{x_{width}}}\")
"
        ));
    }
    program
}

#[test]
fn each_bitwise_compound_assignment_computes_at_every_integer_width() {
    let expected = vec!["6 15 10"; INTEGER_WIDTHS.len()].join("\n");
    assert_runs_with_output(&every_width_program(), &expected);
}

#[test]
fn bitwise_compound_assignment_keeps_the_sign_and_the_high_bit() {
    assert_runs_with_output(
        r#"
fn main()
    var s i8 = -8
    s ^= 3
    var t i64 = -1
    t &= 255
    var h u8 = 200
    h ^= 255
    var w u128 = 170141183460469231731687303715884105728
    w |= 1
    println(f"{s} {t} {h} {w}")
"#,
        "-5 255 55 170141183460469231731687303715884105729",
    );
}

#[test]
fn a_number_written_in_the_source_takes_the_targets_width() {
    assert_runs_with_output(
        r#"
fn main()
    var b u8 = 0
    b |= 128
    b ^= 255
    b &= 0x7e
    println(f"{b}")
"#,
        "126",
    );
}

#[test]
fn the_xor_swap_exchanges_two_values() {
    assert_runs_with_output(
        r#"
fn main()
    var a = 6
    var b = 11
    a ^= b
    b ^= a
    a ^= b
    var c u16 = 40000
    var d u16 = 3
    c ^= d
    d ^= c
    c ^= d
    println(f"{a} {b} {c} {d}")
"#,
        "11 6 3 40000",
    );
}

#[test]
fn bitwise_compound_assignment_writes_fields_elements_and_payloads() {
    assert_heap_guard_output(
        r#"
use system.collections.list
use system.collections.map

struct Pixel
    bits u8
    alpha u8

class Flags
    v u32
    fn init()
        self.v = 1
    fn set(m u32) u32
        self.v |= m
        self.v ^= 2
        return self.v

fn main()
    var p = Pixel(bits: 12, alpha: 1)
    p.bits ^= 5
    p.alpha |= 6
    let f = Flags()
    let r = f.set(6)
    var xs = List<u16>([1, 2, 3])
    xs[1] ^= 7
    xs[2] &= 1
    var arr = [12, 5]
    arr[0] &= 10
    var m = Map<String, i64>()
    m.set("k", 8)
    m["k"] |= 3
    var o i32? = 9
    match o
        Some(var x)
            x ^= 1
        None
            println("absent")
    println(f"{p.bits} {p.alpha} {r} {xs[1]} {xs[2]} {arr[0]} {m['k']} {o ?? 0}")
"#,
        "9 7 5 5 1 8 11 8",
    );
}

/// The first diagnostic `miri check` reports for `program`.
fn first_diagnostic(program: &str) -> JsonDiagnostic {
    let envelope = miri_check_json(program);
    envelope
        .diagnostics
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("a refusal of:\n{program}"))
}

/// The code, message, help and repair of a diagnostic: what a refusal says,
/// apart from where it is written.
fn refusal_shape(
    diagnostic: &JsonDiagnostic,
) -> (Option<String>, String, Option<String>, Option<String>) {
    (
        diagnostic.code.clone(),
        diagnostic.message.clone(),
        diagnostic.help.clone(),
        diagnostic.repair.as_ref().map(|repair| repair.id.clone()),
    )
}

/// Asserts that `template`, with `OP` spelled as each bitwise compound
/// operator, is refused exactly as it is with `+=`.
fn assert_refused_like_add_assign(template: &str) {
    let added = first_diagnostic(&template.replace("OP", "+="));
    for op in ["&=", "|=", "^="] {
        let program = template.replace("OP", op);
        let refused = first_diagnostic(&program);
        assert_eq!(refusal_shape(&refused), refusal_shape(&added), "{program}");
        assert_eq!(refused.line, added.line, "{program}");
    }
}

#[test]
fn a_bitwise_compound_assignment_through_a_let_is_refused_like_add_assign() {
    let template = "fn main()\n    let x = 6\n    x OP 1\n    println(f\"{x}\")\n";
    assert_refused_like_add_assign(template);
    let refused = first_diagnostic(&template.replace("OP", "^="));
    assert_eq!(refused.code.as_deref(), Some("MER_TYP_042"), "{refused:#?}");
    let repair = refused.repair.as_ref().map(|repair| repair.id.as_str());
    assert_eq!(repair, Some("let-to-var"), "{refused:#?}");
}

#[test]
fn a_bitwise_compound_assignment_through_a_lent_parameter_is_refused_like_add_assign() {
    let template =
        "fn flip(n int) int\n    n OP 1\n    return n\n\nfn main()\n    println(f\"{flip(6)}\")\n";
    assert_refused_like_add_assign(template);
    let refused = first_diagnostic(&template.replace("OP", "|="));
    assert_eq!(refused.code.as_deref(), Some("MER_TYP_042"), "{refused:#?}");
}

#[test]
fn a_wider_operand_is_refused_like_add_assign() {
    assert_refused_like_add_assign(
        "fn main()\n    var x i8 = 6\n    let n int = 3\n    x OP n\n    println(f\"{x}\")\n",
    );
}

/// The bitwise operators take integers only, so their compound forms refuse
/// a `bool` or a float with the reason the written operator gives.
#[test]
fn bitwise_compound_assignment_on_a_bool_or_a_float_is_refused_as_the_operator_is() {
    for op in ["&=", "|=", "^="] {
        assert_compiler_error(
            &format!("fn main()\n    var b = true\n    b {op} false\n    println(f\"{{b}}\")\n"),
            "Invalid types for bitwise operation: bool and bool",
        );
        assert_compiler_error(
            &format!("fn main()\n    var f = 1.5\n    f {op} 2.0\n    println(f\"{{f}}\")\n"),
            "Invalid types for bitwise operation: float and float",
        );
    }
}

/// A kernel combining a local and a buffer element with each form.
const KERNEL_PROGRAM: &str = r#"
use system.collections.array

fn main()
    gpu var ys = Array<i32, 4>()
    gpu var us = Array<u32, 4>()
    forall i in 0..4
        var v i32 = i as i32
        v ^= 5
        v &= 6
        v |= 8
        ys[i] = v
        us[i] = i as u32
        us[i] ^= 12
        us[i] |= 1
        us[i] &= 7
    let h = ys
    let g = us
    println(f"{h[0]} {h[1]} {h[2]} {h[3]}")
    println(f"{g[0]} {g[1]} {g[2]} {g[3]}")
"#;

#[test]
fn bitwise_compound_assignment_in_a_kernel_emits_valid_wgsl() {
    assert_gpu_wgsl_valid(KERNEL_PROGRAM);
}

#[test]
fn bitwise_compound_assignment_in_a_kernel_computes_on_the_device() {
    assert_gpu_runs_with_output(KERNEL_PROGRAM, "12 12 14 14\n5 5 7 7");
}
