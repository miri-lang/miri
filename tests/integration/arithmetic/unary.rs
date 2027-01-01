// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use super::utils::*;

#[test]
fn test_unary_operations_on_integers() {
    assert_operation_outputs(&[
        ("-123", "-123"),
        ("-(-123)", "123"),
        ("--10", "10"),
        ("+10", "10"),
        ("++10", "10"),
        ("+(-10)", "-10"),
        ("-(-10)", "10"),
        ("-(2 + 3)", "-5"),
        ("-2 * 3", "-6"),
        ("2 * -3", "-6"),
        ("5 - -3", "8"),
        ("-(-(-5))", "-5"),
        ("-(-(-(-5)))", "5"),
    ]);
}

#[test]
fn test_double_negation() {
    assert_compiler_warning("--5", "Decrement operator not supported");
}

/// The operators that answer their operand unchanged still have to write it
/// where the caller asked for it. Printing one reads the answer directly and so
/// says nothing about this; binding one to a name reads the place the operator
/// was told to fill, which is left holding its initial value when the operator
/// hands back the operand without writing it.
#[test]
fn test_unary_identity_operators_bound_to_a_name_carry_the_value() {
    assert_runs_with_output(
        r#"
        let a = 1.5
        let plus_float = +a
        println(f'{plus_float}')

        let c = 7
        let plus_int = +c
        println(f'{plus_int}')

        var e = 3
        let incremented = ++e
        println(f'{incremented}')

        let g = 10
        let doubly_negated = --g
        println(f'{doubly_negated}')
        "#,
        "1.5\n7\n3\n10",
    );
}

/// The same place, reached as a field rather than a local.
#[test]
fn test_unary_identity_into_a_field_carries_the_value() {
    assert_runs_with_output(
        r#"
class Holder
    v float
    fn init(v float)
        self.v = +v

fn main()
    let h = Holder(2.5)
    println(f'{h.v}')
"#,
        "2.5",
    );
}

/// What the help of an unsigned negation refused at `marker` says, the
/// refusal being the only diagnostic `code` gets.
fn unsigned_negation_help(code: &str, marker: &str, operand: &str, ty: &str) -> String {
    let message = format!(
        "Cannot negate an unsigned value: `{operand}` is `{ty}`, which holds no negative number"
    );
    let refusal = assert_only_refusal("MER_TYP_002", code, marker, &message);
    refusal.help.unwrap_or_default()
}

/// An unsigned type holds no negative number, so `-w` has a value only at
/// zero: it is refused at every unsigned width, naming the two forms that
/// mean something — the two's-complement negation and a negation at a signed
/// type wide enough to hold the value.
#[test]
fn negating_an_unsigned_value_is_refused_naming_the_repair() {
    for (ty, signed) in [
        ("u8", "i16"),
        ("u16", "i32"),
        ("u32", "i64"),
        ("u64", "i128"),
    ] {
        let code = format!(
            "fn neg(w {ty}) {ty}\n    return -w\n\nfn main()\n    println(f\"{{neg(5)}}\")\n"
        );
        let help = unsigned_negation_help(&code, "return -w", "w", ty);
        for repair in [
            "wrapping_sub(0, w)",
            "w & wrapping_sub(0, w)",
            &format!("-(w as {signed})"),
        ] {
            assert!(help.contains(repair), "{ty}: {help}");
        }
    }
}

/// The wrapping operations stop at 64 bits, so a `u128` is pointed at the
/// signed negation alone.
#[test]
fn negating_a_u128_value_is_refused_naming_the_signed_negation() {
    let code = "fn neg(w u128) u128\n    return -w\n\nfn main()\n    println(f\"{neg(5)}\")\n";
    let help = unsigned_negation_help(code, "return -w", "w", "u128");
    assert!(help.contains("-(w as i128)"), "{help}");
    assert!(!help.contains("wrapping_sub"), "{help}");
}

/// The help spells the operand as the program wrote it, in parentheses where
/// a cast would otherwise bind to part of it.
#[test]
fn the_unsigned_negation_help_spells_the_operand_as_written() {
    let code = "fn neg(a u32, b u32) u32\n    return -(a + b)\n\nfn main()\n    println(f\"{neg(5, 6)}\")\n";
    let help = unsigned_negation_help(code, "return -(a + b)", "a + b", "u32");
    assert!(help.contains("wrapping_sub(0, a + b)"), "{help}");
    assert!(help.contains("-((a + b) as i64)"), "{help}");
}

/// A binding whose value is known when the program is compiled is refused by
/// the same rule, once, rather than as an overflow of that one value; the zero
/// that would negate to itself included.
#[test]
fn negating_an_unsigned_binding_known_at_compile_time_is_refused_once() {
    for (code, marker, operand, ty) in [
        (
            "fn main()\n    let w u64 = 5\n    let m = -w\n    println(f\"{m}\")\n",
            "let m",
            "w",
            "u64",
        ),
        (
            "const ZERO u8 = 0\n\nfn main()\n    println(f\"{-ZERO}\")\n",
            "println",
            "ZERO",
            "u8",
        ),
        (
            "const A u16 = 5\nconst B = -A\n\nfn main()\n    println(f\"{B}\")\n",
            "const B",
            "A",
            "u16",
        ),
    ] {
        unsigned_negation_help(code, marker, operand, ty);
    }
}

/// A kernel computes unsigned integers too, and is refused the same way: in a
/// `forall` body, in a GPU function, and in a function a kernel calls. The
/// device's widest signed integer is 32 bits, which the help names there.
#[test]
fn negating_an_unsigned_value_in_kernel_code_is_refused() {
    let forall = "
use system.gpu
use system.collections.array

fn main()
    gpu var out = Array<u32, 2>()
    gpu forall i in 0..2
        let w = out[i]
        out[i] = -w
";
    let help = unsigned_negation_help(forall, "out[i] = -w", "w", "u32");
    assert!(
        help.contains("wrapping_sub(0, w)") && help.contains("-(w as i32)"),
        "{help}"
    );
    let gpu_fn = "
use system.gpu
use system.collections.array

gpu fn flip(dst out Array<u32, 4>)
    let k = kernel.thread_idx.x
    let w = dst[k]
    dst[k] = -w

fn main()
    gpu var dst = Array<u32, 4>()
    flip(out dst).launch(Dim3(1, 1, 1), Dim3(4, 1, 1))
";
    let help = unsigned_negation_help(gpu_fn, "dst[k] = -w", "w", "u32");
    assert!(help.contains("-(w as i32)"), "{help}");
    let called = "
use system.gpu
use system.collections.array

fn flipped(w u32) u32
    return -w

fn main()
    gpu var out = Array<u32, 2>()
    gpu forall i in 0..2
        out[i] = flipped(out[i])
";
    unsigned_negation_help(called, "return -w", "w", "u32");
}

/// A negated literal is a number written with its sign, so where an unsigned
/// type is expected its range refuses it, and nothing else does.
#[test]
fn a_negated_literal_where_an_unsigned_type_is_expected_keeps_its_range_refusal() {
    assert_only_refusal(
        "MER_TYP_068",
        "fn main()\n    let w u64 = -5\n    println(f\"{w}\")\n",
        "let w",
        "Integer literal '-5' is out of range for u64 (max 18446744073709551615)",
    );
}

/// Subtracting from zero is a subtraction, not a negation: it computes, and
/// stops the program where its result does not fit.
#[test]
fn subtracting_an_unsigned_value_from_zero_is_left_to_the_run() {
    let code = "fn neg(w u32) u32\n    return 0 - w\n\nfn main()\n    println(f\"{neg(0)}\")\n    println(f\"{neg(5)}\")\n";
    assert_runtime_error(code, "integer overflow");
}
