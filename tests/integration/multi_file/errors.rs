// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use super::utils::*;

#[test]
fn test_local_module_not_found() {
    assert_project_compiler_error(
        &[("main.mi", "use local.missing.helper\nlet x = 1\n")],
        "Module 'local.missing.helper' not found",
    );
}

// ---------------------------------------------------------------------------
// Cross-module visibility enforcement
// ---------------------------------------------------------------------------

/// A private function in a module must not be callable from an importing module.
#[test]
fn test_private_function_inaccessible_from_importer() {
    assert_project_compiler_error(
        &[
            (
                "main.mi",
                concat!("use local.utils.math\n", "let result = secret()\n",),
            ),
            (
                "utils/math.mi",
                concat!(
                    "private fn secret() int:\n",
                    "    return 42\n",
                    "fn public_add(a int, b int) int:\n",
                    "    return a + b\n",
                ),
            ),
        ],
        "not visible",
    );
}

/// A public function in a module is callable from an importing module.
#[test]
fn test_public_function_accessible_from_importer() {
    assert_project_runs_with_output(
        &[
            (
                "main.mi",
                concat!(
                    "use system.io\n",
                    "use local.utils.math\n",
                    "let result = add(3, 4)\n",
                    "println(f'{result}')\n",
                ),
            ),
            (
                "utils/math.mi",
                concat!(
                    "public fn add(a int, b int) int:\n",
                    "    return a + b\n",
                    "private fn helper() int:\n",
                    "    return 0\n",
                ),
            ),
        ],
        "7",
    );
}

/// A private struct in a module must not be constructible from an importing module.
#[test]
fn test_private_struct_inaccessible_from_importer() {
    assert_project_compiler_error(
        &[
            (
                "main.mi",
                concat!("use local.models.internal\n", "let s = Secret(value: 1)\n",),
            ),
            (
                "models/internal.mi",
                concat!("private struct Secret\n", "    value int\n",),
            ),
        ],
        "not visible",
    );
}

/// A private constant in a module must not be readable from an importing module.
#[test]
fn test_private_constant_inaccessible_from_importer() {
    assert_project_compiler_error(
        &[
            (
                "main.mi",
                concat!(
                    "use system.io\n",
                    "use local.config.limits\n",
                    "println(f'{SECRET_KEY}')\n",
                ),
            ),
            (
                "config/limits.mi",
                concat!(
                    "private const SECRET_KEY int = 99\n",
                    "const PUBLIC_MAX int = 10\n",
                ),
            ),
        ],
        "not visible",
    );
}

/// A public constant in a module is readable from an importing module.
#[test]
fn test_public_constant_accessible_from_importer() {
    assert_project_runs_with_output(
        &[
            (
                "main.mi",
                concat!(
                    "use system.io\n",
                    "use local.config.limits\n",
                    "println(f'{PUBLIC_MAX}')\n",
                ),
            ),
            (
                "config/limits.mi",
                concat!(
                    "private const SECRET_KEY int = 99\n",
                    "const PUBLIC_MAX int = 10\n",
                ),
            ),
        ],
        "10",
    );
}

// ---------------------------------------------------------------------------
// Circular dependency detection
// ---------------------------------------------------------------------------

/// a.mi imports b.mi which imports a.mi — must be an error, not a hang/silent skip.
#[test]
fn test_circular_import_two_modules() {
    assert_project_compiler_error(
        &[
            ("main.mi", "use local.a\n"),
            ("a.mi", "use local.b\n"),
            ("b.mi", "use local.a\n"),
        ],
        "Circular import",
    );
}

/// Self-import: a module that directly imports itself.
#[test]
fn test_circular_import_self() {
    assert_project_compiler_error(
        &[
            ("main.mi", "use local.self_import\n"),
            ("self_import.mi", "use local.self_import\n"),
        ],
        "Circular import",
    );
}

/// Three-module chain: main → a → b → c → a.
#[test]
fn test_circular_import_three_module_chain() {
    assert_project_compiler_error(
        &[
            ("main.mi", "use local.chain_a\n"),
            ("chain_a.mi", "use local.chain_b\n"),
            ("chain_b.mi", "use local.chain_c\n"),
            ("chain_c.mi", "use local.chain_a\n"),
        ],
        "Circular import",
    );
}

/// A selective local import must not expose types that were not listed.
#[test]
fn test_local_selective_import_rejects_non_imported_type() {
    assert_project_compiler_error(
        &[
            (
                "main.mi",
                concat!("use local.models.user.{User}\n", "let x = Role.Admin\n",),
            ),
            (
                "models/user.mi",
                concat!(
                    "struct User\n",
                    "    name String\n",
                    "enum Role\n",
                    "    Admin\n",
                    "    Guest\n",
                ),
            ),
        ],
        "Undefined",
    );
}

/// A diagnostic raised while lowering an imported body points into the file
/// that declares it: its span indexes that file, not the program's.
#[test]
fn test_lowering_error_in_an_imported_body_names_the_module_file() {
    assert_project_compiler_error(
        &[
            (
                "main.mi",
                concat!(
                    "use system.io\n",
                    "use local.k.buf.{Buf}\n",
                    "\n",
                    "fn main()\n",
                    "    let b = Buf<String, 85070591730234615865843651857942052864>(\"a\" + \"b\")\n",
                    "    println(f\"{b.doubled()}\")\n",
                ),
            ),
            (
                "k/buf.mi",
                concat!(
                    "public class Buf<T, Size>\n",
                    "    v T\n",
                    "    fn init(v T)\n",
                    "        self.v = v\n",
                    "    public fn doubled() int\n",
                    "        let b = Buf<T, Size * 2>(self.v)\n",
                    "        return 1\n",
                ),
            ),
        ],
        "buf.mi:6:17",
    );
}

/// An assertion that fails in a function an imported module declares names
/// that module's file and the assertion's own line, not an offset into the
/// program's file.
#[test]
fn test_failed_assertion_in_an_imported_module_names_its_file_and_line() {
    let result = crate::utils::miri_run_project(&[
        (
            "main.mi",
            "use local.k.a as a\n\nfn main()\n    a.check()\n",
        ),
        (
            "k/a.mi",
            "use system.testing\n\npublic fn check()\n    let x = 1\n    assert_eq(x, 2)\n",
        ),
    ]);
    let output = result.output();
    assert!(
        !result.success,
        "the assertion should fail the run:\n{output}"
    );
    assert!(
        output.contains("a.mi:5:5"),
        "the failure should name k/a.mi line 5, column 5:\n{output}"
    );
    assert!(!output.contains("main.mi:0:0"), "{output}");
}

/// The report of a literal checked in an imported module, from a program that
/// imports it and uses only a function the module declares beside it.
fn literal_report_from_importer(module: &str) -> String {
    let result = crate::utils::miri_check_project(&[
        (
            "main.mi",
            concat!(
                "use local.helper\n",
                "\n",
                "fn main()\n",
                "    let first = answer()\n",
                "    let second = first + 1\n",
            ),
        ),
        ("helper.mi", module),
    ]);
    let output = result.output();
    assert!(!result.success, "the literal should be refused:\n{output}");
    output
}

/// An integer literal no type it is written into can hold is reported in the
/// imported module that writes it, at the literal, quoting that module's line:
/// the range check runs once every body is checked, after the importer's own
/// file is current again.
#[test]
fn test_integer_literal_out_of_range_in_an_imported_module_names_its_file() {
    let output = literal_report_from_importer(concat!(
        "const TOO_BIG = 9223372036854775808 as i128\n",
        "\n",
        "fn answer() int\n",
        "    42\n",
    ));
    assert!(output.contains("MER_TYP_068"), "{output}");
    assert!(output.contains("helper.mi:1:17"), "{output}");
    assert!(output.contains("const TOO_BIG"), "{output}");
    assert!(!output.contains("main.mi:1:17"), "{output}");
}

/// A kernel literal past its 32-bit lane, held like a host literal until its
/// type is final, is likewise reported in the imported module that writes it.
#[test]
fn test_kernel_literal_out_of_range_in_an_imported_module_names_its_file() {
    let output = literal_report_from_importer(concat!(
        "use system.gpu\n",
        "use system.collections.array\n",
        "\n",
        "fn answer() int\n",
        "    42\n",
        "\n",
        "fn fill()\n",
        "    gpu var dst = Array<u32, 2>()\n",
        "    gpu forall i in 0..2\n",
        "        let y u32 = 4294967296\n",
        "        dst[i] = y\n",
    ));
    assert!(
        output.contains("out of range for GPU 32-bit unsigned integer"),
        "{output}"
    );
    assert!(output.contains("helper.mi:10:21"), "{output}");
    assert!(output.contains("let y u32 = 4294967296"), "{output}");
    assert!(!output.contains("main.mi:10:21"), "{output}");
}

/// The same error at the same line and column in two imported modules is two
/// errors: each module's is reported, in its own file.
#[test]
fn test_one_error_at_one_position_in_two_modules_is_reported_in_each() {
    let module =
        |name: &str, value: &str| format!("fn {name}() int\n    let x u8 = 300\n    {value}\n");
    let first = module("one", "1");
    let second = module("two", "2");
    let result = crate::utils::miri_check_project(&[
        (
            "main.mi",
            "use local.m1\nuse local.m2\n\nfn main()\n    let s = one() + two()\n",
        ),
        ("m1.mi", first.as_str()),
        ("m2.mi", second.as_str()),
    ]);
    let output = result.output();
    assert!(
        !result.success,
        "both literals should be refused:\n{output}"
    );
    assert_eq!(output.matches("MER_TYP_068").count(), 2, "{output}");
    assert!(output.contains("m1.mi:2:16"), "{output}");
    assert!(output.contains("m2.mi:2:16"), "{output}");
}

/// A generic body in an imported module is checked at each instantiation, and
/// an error that does not depend on the type argument is still reported once.
#[test]
fn test_an_error_in_an_imported_generic_body_is_reported_once() {
    let result = crate::utils::miri_check_project(&[
        (
            "main.mi",
            "use local.gm\n\nfn main()\n    let a = pick(1)\n    let b = pick(\"s\")\n",
        ),
        (
            "gm.mi",
            "public fn pick<T>(v T) T\n    let y u8 = 300\n    v\n",
        ),
    ]);
    let output = result.output();
    assert!(!result.success, "the literal should be refused:\n{output}");
    assert_eq!(output.matches("MER_TYP_068").count(), 1, "{output}");
    assert!(output.contains("gm.mi:2:16"), "{output}");
}

/// A call lending the value that holds the receiver it writes is found once
/// every body is checked, and reported in the module whose body makes it.
#[test]
fn test_a_call_lending_what_its_receiver_lies_in_names_the_module_making_it() {
    let result = crate::utils::miri_check_project(&[
        ("main.mi", "use local.pairs\n\nfn main()\n    run()\n"),
        (
            "pairs.mi",
            concat!(
                "class Cell\n",
                "    var n int\n",
                "    fn add(pair Pair)\n",
                "        self.n = self.n + pair.extra\n",
                "\n",
                "class Pair\n",
                "    var cell Cell\n",
                "    var extra int\n",
                "\n",
                "public fn run()\n",
                "    var pair = Pair(cell: Cell(1), extra: 2)\n",
                "    pair.cell.add(pair)\n",
            ),
        ),
    ]);
    let output = result.output();
    assert!(!result.success, "the call should be refused:\n{output}");
    assert_eq!(output.matches("MER_TYP_066").count(), 1, "{output}");
    assert!(output.contains("pairs.mi:12:5"), "{output}");
}
