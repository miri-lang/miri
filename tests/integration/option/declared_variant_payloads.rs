// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A declared type reaches the payload of a variant constructor: each
//! argument is built at the type its payload position takes in the declared
//! value, read from the constructor's own declaration, so a literal written
//! there lifts its bare values and `None`s to an optional declared inside it,
//! and a number written there takes the declared width.

use super::utils::*;

#[test]
fn a_declared_optional_reaches_the_literal_its_present_variant_wraps() {
    assert_heap_guard_output(
        r#"
fn main()
    let x [String?; 1]? = Some([None])
    match x
        Some(v): println(f"{v[0]}")
        None: println("absent")
"#,
        "None",
    );
}

#[test]
fn a_declared_element_reaches_the_literal_an_element_variant_wraps() {
    assert_heap_guard_output(
        r#"
fn main()
    let y [[String?; 1]?; 2] = [Some(["w" + "x"]), None]
    match y[0]
        Some(v): println(f"{v[0]}")
        None: println("absent")
    match y[1]
        Some(v): println("present")
        None: println("None")
"#,
        "Some(wx)\nNone",
    );
}

#[test]
fn a_declared_enum_reaches_the_literal_a_user_variant_carries() {
    assert_heap_guard_output(
        r#"
enum E<A>
    V(A)
    W

fn main()
    let e E<[int?; 2]> = E.V([5, None])
    match e
        E.V(xs): println(f"{xs[0]} {xs[1]}")
        E.W: println("w")
"#,
        "Some(5) None",
    );
}

#[test]
fn a_declared_result_reaches_the_literal_its_ok_variant_carries() {
    assert_heap_guard_output(
        r#"
fn main()
    let r Result<[String?; 1], String> = Result.Ok([None])
    match r
        Result.Ok(v): println(f"{v[0]}")
        Result.Err(m): println(m)
"#,
        "None",
    );
}

#[test]
fn a_declared_optional_enum_reaches_the_literal_its_variant_carries() {
    assert_heap_guard_output(
        r#"
enum E<A>
    V(A)
    W

fn main()
    let es [E<[String?; 1]>?; 2] = [E.V(["a" + "b"]), None]
    match es[0]
        Some(E.V(xs)): println(f"{xs[0]}")
        _: println("other")
    match es[1]
        Some(_): println("present")
        None: println("None")
"#,
        "Some(ab)\nNone",
    );
}

#[test]
fn a_payload_that_is_not_the_declared_one_is_still_refused() {
    assert_compiler_error(
        r#"
enum E<A>
    V(A)
    W

fn main()
    let e E<[int?; 1]> = E.V(["a"])
"#,
        "expected E<Array<int?, 1>>, got E<Array<String, 1>>",
    );
}

#[test]
fn a_variant_of_another_enum_is_not_built_at_the_declared_one() {
    assert_compiler_error(
        r#"
enum E<A>
    V(A)
    W

enum F<A>
    V(A)
    W

fn main()
    let e F<[int?; 1]> = E.V([5])
"#,
        "expected F<Array<int?, 1>>, got E<Array<int, 1>>",
    );
}

const WIDE_PAYLOAD_ENUM: &str = r#"
enum E<A, B>
    L(A)
    R(B, A)
"#;

#[test]
fn a_number_in_a_declared_payload_is_written_at_the_payload_width() {
    let code = format!(
        "{WIDE_PAYLOAD_ENUM}{}",
        r#"
fn main()
    let s = "s" + "t"
    let y E<String, i128> = E.R(170141183460469231731687303715884105727, s)
    match y
        E.R(n, t): println(f"{n} {t}")
        E.L(t): println(t)
"#
    );
    assert_heap_guard_output(&code, "170141183460469231731687303715884105727 st");
}

#[test]
fn a_number_in_an_element_variant_payload_is_written_at_the_payload_width() {
    let code = format!(
        "{WIDE_PAYLOAD_ENUM}{}",
        r#"
fn main()
    let s = "s" + "t"
    let ys [E<String, i128>; 1] = [E.R(170141183460469231731687303715884105727, s)]
    match ys[0]
        E.R(n, t): println(f"{n} {t}")
        E.L(t): println(t)
"#
    );
    assert_heap_guard_output(&code, "170141183460469231731687303715884105727 st");
}

#[test]
fn a_number_in_a_lifted_variant_payload_is_written_at_the_payload_width() {
    let code = format!(
        "{WIDE_PAYLOAD_ENUM}{}",
        r#"
fn main()
    let s = "s" + "t"
    let ys [E<String, i128>?; 2] = [E.R(170141183460469231731687303715884105727, s), None]
    match ys[0]
        Some(E.R(n, t)): println(f"{n} {t}")
        _: println("other")
    match ys[1]
        Some(_): println("present")
        None: println("None")
"#
    );
    assert_heap_guard_output(&code, "170141183460469231731687303715884105727 st\nNone");
}

#[test]
fn a_number_in_a_declared_payload_is_judged_at_the_payload_width() {
    let code = format!(
        "{WIDE_PAYLOAD_ENUM}{}",
        r#"
fn main()
    let s = "s" + "t"
    let y E<String, i8> = E.R(300, s)
"#
    );
    assert_compiler_error(&code, "Integer literal '300' is out of range for i8");
}

#[test]
fn a_number_returned_in_an_optional_payload_takes_the_payload_width() {
    assert_heap_guard_output(
        r#"
fn d() Result<i8?, String>: Result.Ok(5)

fn main()
    match d()
        Result.Ok(v): println(f"{v}")
        Result.Err(e): println(e)
"#,
        "Some(5)",
    );
}

#[test]
fn a_number_bound_in_an_optional_payload_is_written_at_the_payload_width() {
    assert_heap_guard_output(
        r#"
fn main()
    let r Result<u64?, String> = Result.Ok(18446744073709551615)
    match r
        Result.Ok(Some(n)): println(f"{n}")
        _: println("other")
"#,
        "18446744073709551615",
    );
}

#[test]
fn a_number_passed_in_an_optional_payload_takes_the_parameter_payload_width() {
    assert_heap_guard_output(
        r#"
fn show(r Result<i8?, String>)
    match r
        Result.Ok(v): println(f"{v}")
        Result.Err(e): println(e)

fn main()
    show(Result.Ok(-5))
"#,
        "Some(-5)",
    );
}

#[test]
fn a_number_in_an_optional_payload_of_a_user_variant_takes_its_width() {
    let code = format!(
        "{WIDE_PAYLOAD_ENUM}{}",
        r#"
fn main()
    let s = "s" + "t"
    let y E<String, i8?> = E.R(5, s)
    match y
        E.R(n, t): println(f"{n} {t}")
        E.L(t): println(t)
"#
    );
    assert_heap_guard_output(&code, "Some(5) st");
}

#[test]
fn a_number_in_an_optional_payload_is_judged_at_the_payload_width() {
    for code in [
        "fn d() Result<i8?, String>: Result.Ok(300)\n\nfn main()\n    let r = d()\n",
        "fn main()\n    let r Result<i8?, String> = Result.Ok(300)\n",
        "fn show(r Result<i8?, String>)\n    let k = r\n\nfn main()\n    show(Result.Ok(300))\n",
    ] {
        assert_compiler_error(code, "Integer literal '300' is out of range for i8");
    }
}

#[test]
fn a_fraction_in_an_optional_payload_takes_the_payload_width() {
    assert_heap_guard_output(
        r#"
fn main()
    let r Result<f32?, String> = Result.Ok(1.5)
    match r
        Result.Ok(Some(x)): println(f"{x * 2.0}")
        _: println("other")
"#,
        "3.0",
    );
}

#[test]
fn a_number_in_a_present_value_at_an_optional_payload_takes_the_payload_width() {
    assert_heap_guard_output(
        r#"
fn main()
    let r Result<i8?, String> = Result.Ok(Some(5))
    println(f"{r}")
"#,
        "Ok(Some(5))",
    );
}

#[test]
fn a_number_in_a_present_value_at_an_optional_payload_is_written_at_the_payload_width() {
    assert_heap_guard_output(
        r#"
fn d() Result<u64?, String>: Result.Ok(Some(18446744073709551615))

fn show(r Result<u64?, String>)
    match r
        Result.Ok(Some(n)): println(f"{n}")
        _: println("other")

fn main()
    show(d())
    show(Result.Ok(Some(18446744073709551614)))
"#,
        "18446744073709551615\n18446744073709551614",
    );
}

/// Refused as `Some(300)` alone is where an `i8?` is declared: the number is
/// written at the payload's width, which does not hold it.
#[test]
fn a_number_in_a_present_value_beyond_the_payload_width_is_out_of_range() {
    for code in [
        "fn d() Result<i8?, String>: Result.Ok(Some(300))\n\nfn main()\n    let r = d()\n",
        "fn main()\n    let r Result<i8?, String> = Result.Ok(Some(300))\n",
        "fn show(r Result<i8?, String>)\n    let k = r\n\nfn main()\n    show(Result.Ok(Some(300)))\n",
    ] {
        let refusal = assert_refused_at(code, "MER_TYP_068", "Some(300)");
        assert!(
            refusal
                .message
                .contains("Integer literal '300' is out of range for i8"),
            "{refusal:#?}"
        );
        assert_no_diagnostic(code, "Type mismatch");
    }
}

#[test]
fn a_present_value_read_from_a_binding_keeps_its_own_width() {
    assert_compiler_error(
        r#"
fn main()
    let n int = 5
    let r Result<i8?, String> = Result.Ok(Some(n))
"#,
        "expected Result<i8?, String>, got Result<int?, E>",
    );
}

#[test]
fn an_optional_read_from_a_binding_beside_a_widened_number_keeps_its_type() {
    let code = format!(
        "{WIDE_PAYLOAD_ENUM}{}",
        r#"
fn main()
    let o int? = Some(3)
    let y E<int?, i128> = E.R(170141183460469231731687303715884105727, o)
    match y
        E.R(n, t): println(f"{n} {t}")
        E.L(t): println(f"{t}")
"#
    );
    assert_heap_guard_output(&code, "170141183460469231731687303715884105727 Some(3)");
}

#[test]
fn the_least_value_of_a_width_is_written_in_a_present_value_at_that_width() {
    assert_heap_guard_output(
        r#"
fn main()
    let a i8? = Some(-128)
    let b i16? = Some(-32768)
    let c i32? = Some(-2147483648)
    let d i8? = Some(-0)
    let e u8? = Some(-0)
    let f u8? = Some(255)
    println(f"{a} {b} {c} {d} {e} {f}")
"#,
        "Some(-128) Some(-32768) Some(-2147483648) Some(0) Some(0) Some(255)",
    );
}

#[test]
fn the_least_value_of_a_width_reaches_a_present_value_in_a_variant_payload() {
    let code = format!(
        "{WIDE_PAYLOAD_ENUM}{}",
        r#"
fn d() Result<i8?, String>: Result.Ok(Some(-128))

fn main()
    let e E<i8?, String> = E.L(Some(-128))
    match e
        E.L(t): println(f"{t}")
        E.R(_, t): println(f"{t}")
    println(f"{d()}")
"#
    );
    assert_heap_guard_output(&code, "Some(-128)\nOk(Some(-128))");
}

#[test]
fn a_negative_number_past_the_least_value_of_a_width_is_out_of_range_in_a_present_value() {
    for (code, message) in [
        (
            "fn main()\n    let a i8? = Some(-129)\n",
            "Integer literal '-129' is out of range for i8",
        ),
        (
            "fn main()\n    let a u8? = Some(-1)\n",
            "Integer literal '-1' is out of range for u8",
        ),
    ] {
        let refusal = assert_refused_at(code, "MER_TYP_068", "Some(");
        assert!(refusal.message.contains(message), "{refusal:#?}");
        assert_no_diagnostic(code, "Type mismatch");
    }
}

#[test]
fn a_number_past_the_declared_width_is_out_of_range_in_a_present_value() {
    for code in [
        "fn main()\n    let x i8? = Some(300)\n",
        "fn main()\n    let t (i8?, int) = (Some(300), 1)\n",
        "fn main()\n    let a [i8?; 2] = [Some(300), None]\n",
        "fn d() i8?: Some(300)\n\nfn main()\n    let r = d()\n",
    ] {
        let refusal = assert_refused_at(code, "MER_TYP_068", "Some(300)");
        assert!(
            refusal
                .message
                .contains("Integer literal '300' is out of range for i8"),
            "{refusal:#?}"
        );
        assert_no_diagnostic(code, "Type mismatch");
    }
}

#[test]
fn a_present_value_read_from_a_binding_past_the_declared_width_stays_a_type_mismatch() {
    assert_compiler_error(
        "fn main()\n    let n = 300\n    let x i8? = Some(n)\n",
        "Type mismatch for variable 'x'",
    );
}

const I128_MAX: &str = "170141183460469231731687303715884105727";
const I128_MIN: &str = "-170141183460469231731687303715884105728";

#[test]
fn a_number_beyond_int_reaches_a_wider_payload_whole() {
    let code = r#"
fn d() Result<i128, String>: Result.Ok(MAX)

fn show(r Result<i128, String>)
    match r
        Result.Ok(n): println(f"{n}")
        Result.Err(e): println(e)

fn main()
    let s Result<i128, String> = Result.Ok(MAX)
    show(s)
    show(d())
    show(Result.Ok(MIN))
"#
    .replace("MAX", I128_MAX)
    .replace("MIN", I128_MIN);
    assert_heap_guard_output(&code, &format!("{I128_MAX}\n{I128_MAX}\n{I128_MIN}"));
}

#[test]
fn a_number_beyond_int_reaches_a_wider_optional_payload_whole() {
    let code = r#"
fn main()
    let r Result<i128?, String> = Result.Ok(MAX)
    let c i128? = Some(MIN)
    println(f"{r} {c}")
"#
    .replace("MAX", I128_MAX)
    .replace("MIN", I128_MIN);
    assert_heap_guard_output(&code, &format!("Ok(Some({I128_MAX})) Some({I128_MIN})"));
}

#[test]
fn a_number_beyond_a_wider_payload_is_judged_at_that_payload() {
    assert_compiler_error(
        "fn main()\n    let r Result<i128, String> = Result.Ok(170141183460469231731687303715884105728)\n",
        "out of range for i128",
    );
}
