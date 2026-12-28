// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A value is built at the type its position declares, by one rule wherever
//! that position is: a number written in the source takes the declared
//! width, a bare value or a `None` lifts to a declared optional, and a
//! present value of written numbers (`Some(10)`) is built at the declared
//! optional's payload. Each row below is a position, each column a form the
//! value is written in, and every cell runs the same rule.

use super::super::utils::*;

/// One form a value is written in: the type its position declares, the
/// value as written, and what reading it back prints.
struct Form {
    declared: &'static str,
    value: &'static str,
    printed: &'static str,
}

const FORMS: &[Form] = &[
    Form {
        declared: "i8",
        value: "10",
        printed: "10",
    },
    Form {
        declared: "i8?",
        value: "10",
        printed: "Some(10)",
    },
    Form {
        declared: "i8?",
        value: "Some(10)",
        printed: "Some(10)",
    },
    Form {
        declared: "i8?",
        value: "None",
        printed: "None",
    },
    Form {
        declared: "f32?",
        value: "Some(1.5)",
        printed: "Some(1.5)",
    },
    Form {
        declared: "Option<i8?>",
        value: "Some(10)",
        printed: "Some(Some(10))",
    },
    Form {
        declared: "i8?",
        value: "(Some(10) if ON else None)",
        printed: "Some(10)",
    },
];

/// A position a value is written at: the declarations it needs and the
/// statement printing the value, for the form numbered `k`.
type Position = fn(usize, &Form) -> (String, String);

fn declaration(k: usize, f: &Form) -> (String, String) {
    let body = format!(
        "    let v{k} {} = {}\n    println(f\"{{v{k}}}\")\n",
        f.declared, f.value
    );
    (String::new(), body)
}

fn branch(k: usize, f: &Form) -> (String, String) {
    let body = format!(
        "    let v{k} {} = {} if on else {}\n    println(f\"{{v{k}}}\")\n",
        f.declared, f.value, f.value
    );
    (String::new(), body)
}

fn match_arm(k: usize, f: &Form) -> (String, String) {
    let body = format!(
        "    let v{k} {} = match k\n        1: {}\n        _: {}\n    println(f\"{{v{k}}}\")\n",
        f.declared, f.value, f.value
    );
    (String::new(), body)
}

fn equality_operand(k: usize, f: &Form) -> (String, String) {
    let body = format!(
        "    let v{k} {} = {}\n    println(f\"{{v{k} == {}}}\")\n",
        f.declared, f.value, f.value
    );
    (String::new(), body)
}

fn constructor_argument(k: usize, f: &Form) -> (String, String) {
    let decls = format!("struct S{k}\n    f {}\n\n", f.declared);
    let body = format!(
        "    let s{k} = S{k}(f: {})\n    println(f\"{{s{k}.f}}\")\n",
        f.value
    );
    (decls, body)
}

fn call_argument(k: usize, f: &Form) -> (String, String) {
    let decls = format!("fn take{k}(o {0}) {0}: o\n\n", f.declared);
    let body = format!("    println(f\"{{take{k}({})}}\")\n", f.value);
    (decls, body)
}

fn default_value(k: usize, f: &Form) -> (String, String) {
    let decls = format!("fn take{k}(o {0} = {1}) {0}: o\n\n", f.declared, f.value);
    let body = format!("    println(f\"{{take{k}()}}\")\n");
    (decls, body)
}

fn variant_payload(k: usize, f: &Form) -> (String, String) {
    let decls = format!("enum E{k}\n    A({})\n\n", f.declared);
    let body = format!(
        "    let e{k} = E{k}.A({})\n    match e{k}\n        E{k}.A(p): println(f\"{{p}}\")\n",
        f.value
    );
    (decls, body)
}

fn collection_element(k: usize, f: &Form) -> (String, String) {
    let body = format!(
        "    let xs{k} [{}; 2] = [{}, {}]\n    println(f\"{{xs{k}[1]}}\")\n",
        f.declared, f.value, f.value
    );
    (String::new(), body)
}

fn collection_constructor_element(k: usize, f: &Form) -> (String, String) {
    let body = format!(
        "    let xs{k} = List<{}>([{}, {}])\n    println(f\"{{xs{k}[1]}}\")\n",
        f.declared, f.value, f.value
    );
    (String::new(), body)
}

fn map_value(k: usize, f: &Form) -> (String, String) {
    let body = format!(
        "    let m{k} {{String: {}}} = {{\"a\": {}}}\n    println(f\"{{m{k}['a']}}\")\n",
        f.declared, f.value
    );
    (String::new(), body)
}

fn returned_value(k: usize, f: &Form) -> (String, String) {
    let decls = format!("fn make{k}() {}\n    return {}\n\n", f.declared, f.value);
    let body = format!("    println(f\"{{make{k}()}}\")\n");
    (decls, body)
}

const POSITIONS: &[(&str, Position)] = &[
    ("declaration", declaration),
    ("branch", branch),
    ("match arm", match_arm),
    ("operand of ==", equality_operand),
    ("constructor argument", constructor_argument),
    ("call argument", call_argument),
    ("default parameter value", default_value),
    ("variant payload", variant_payload),
    ("collection element", collection_element),
    (
        "collection constructor element",
        collection_constructor_element,
    ),
    ("map value", map_value),
    ("returned value", returned_value),
];

/// The program writing every form at `position`, and what it prints.
fn row(position: Position, forms: &[Form], printed: impl Fn(&Form) -> String) -> (String, String) {
    let mut decls = String::from("use system.collections.list\n\nconst ON = true\n\n");
    let mut body = String::from("fn main()\n    let on = true\n    let k = 3\n");
    for (index, form) in forms.iter().enumerate() {
        let (d, b) = position(index, form);
        decls.push_str(&d);
        body.push_str(&b);
    }
    let expected = forms.iter().map(printed).collect::<Vec<_>>().join("\n");
    (decls + &body, expected)
}

#[test]
fn every_position_builds_each_form_at_the_type_it_declares() {
    let mut failed = Vec::new();
    for (name, position) in POSITIONS {
        let printed = |form: &Form| -> String {
            if *name == "operand of ==" {
                "true".to_string()
            } else {
                form.printed.to_string()
            }
        };
        let (program, expected) = row(*position, FORMS, printed);
        let result = std::panic::catch_unwind(|| assert_heap_guard_output(&program, &expected));
        if result.is_err() {
            failed.push(*name);
        }
    }
    assert!(failed.is_empty(), "positions refused: {failed:?}");
}

#[test]
fn a_literal_out_of_range_is_refused_naming_the_declared_width_at_every_position() {
    let out_of_range = [Form {
        declared: "i8",
        value: "300",
        printed: "",
    }];
    let mut failed = Vec::new();
    for (name, position) in POSITIONS {
        let (program, _) = row(*position, &out_of_range, |_| String::new());
        let result = std::panic::catch_unwind(|| {
            assert_compiler_error(&program, "Integer literal '300' is out of range for i8")
        });
        if result.is_err() {
            failed.push(*name);
        }
    }
    assert!(failed.is_empty(), "positions refused: {failed:?}");
}

#[test]
fn an_int_value_that_is_no_literal_stays_a_mismatch_at_every_position() {
    let value = [Form {
        declared: "i8",
        value: "n",
        printed: "",
    }];
    let mut failed = Vec::new();
    for (name, position) in POSITIONS {
        let (program, _) = row(*position, &value, |_| String::new());
        let program = program.replace(
            "    let on = true\n",
            "    let on = true\n    let n int = 5\n",
        );
        let result = std::panic::catch_unwind(|| assert_compiler_error(&program, "MER_TYP_0"));
        if result.is_err() {
            failed.push(*name);
        }
    }
    assert!(failed.is_empty(), "positions refused: {failed:?}");
}

#[test]
fn a_default_value_is_built_at_the_parameter_type() {
    assert_heap_guard_output(
        r#"
fn take(o i8? = 10)
    println(f"{o}")

fn t2(o i8 = 10)
    println(f"{o}")

fn half(x f32 = 1.5) f32
    return x

fn main()
    take()
    t2()
    println(f"{half()}")
"#,
        "Some(10)\n10\n1.5",
    );
}

#[test]
fn a_default_value_out_of_range_is_refused_naming_the_parameter_type() {
    assert_compiler_error(
        "fn f(o i8 = 300)\n    println(f\"{o}\")\n\nfn main()\n    f()\n",
        "Integer literal '300' is out of range for i8",
    );
    assert_compiler_error(
        "fn f(x f32 = 1.0e300)\n    println(f\"{x}\")\n\nfn main()\n    f()\n",
        "MER_TYP_105",
    );
}

#[test]
fn a_narrower_optional_compares_with_a_written_number_and_a_present_value() {
    assert_heap_guard_output(
        r#"
fn main()
    let x i8? = Some(5)
    println(f"{x == Some(5)} {x == 5} {x != 6} {Some(4) == x}")
"#,
        "true true true false",
    );
}

#[test]
fn a_bare_value_at_a_generic_optional_parameter_binds_it_and_is_passed_present() {
    assert_heap_guard_output(
        r#"
fn gen<T>(o T?) T?
    return o

fn main()
    let g = gen(10)
    let h int? = gen(7)
    println(f"{g} {h}")
"#,
        "Some(10) Some(7)",
    );
}

// TODO: the type checker records the map literal's value `k` at its own
// `i8?`, but storing a map entry converts only a bare number to its slot, so
// `miri_rt_map_set` is handed the two bytes of an `i8?` where the map's
// `int?` slot reads sixteen. `m.set("a", k)` stores the same bytes. Storing an
// entry has to convert a narrower optional as a call argument does.
#[test]
#[ignore = "a map entry store does not convert a narrower optional to its slot"]
fn a_narrower_optional_binding_is_converted_as_a_map_literal_value() {
    assert_heap_guard_output(
        r#"
fn main()
    let k i8? = Some(4)
    let x {String: int?} = {"a": k, "b": 1}
    println(f"{x['a']} {x['b']}")
"#,
        "Some(4) Some(1)",
    );
}

#[test]
fn a_narrower_optional_read_through_a_field_is_converted_as_an_element() {
    assert_heap_guard_output(
        r#"
struct S
    f i8?

fn main()
    let s = S(f: Some(4))
    let x [int?; 2] = [s.f, 1]
    println(f"{x[0]} {x[1]}")
"#,
        "Some(4) Some(1)",
    );
}

#[test]
fn every_element_is_built_at_the_declared_element_type() {
    assert_heap_guard_output(
        r#"
fn main()
    let k i8? = Some(4)
    let x [int?; 2] = [k, k]
    println(f"{x[0]} {x[1]}")
"#,
        "Some(4) Some(4)",
    );
}

#[test]
fn every_tuple_position_is_built_at_its_declared_type() {
    assert_heap_guard_output(
        r#"
fn main()
    let k i8? = Some(4)
    let t (int?, int?) = (k, k)
    println(f"{t.0} {t.1}")
"#,
        "Some(4) Some(4)",
    );
}

#[test]
fn an_optional_on_either_side_of_an_inequality_builds_the_other_operand() {
    assert_heap_guard_output(
        r#"
fn main()
    let x i8? = Some(5)
    println(f"{x != Some(5)} {Some(6) != x} {x != 6} {x != None}")
"#,
        "false true true true",
    );
}
