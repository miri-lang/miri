// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! An imported module resolves names through its own `use` lines, the
//! prelude, and nothing else.
//!
//! Whether a module compiles does not depend on who imports it: a name the
//! importer brings in, or declares, is out of the module's reach, so a
//! module that forgets an import is refused in its own file for every
//! caller alike.

use super::utils::*;

/// A module that builds a `List` without importing it.
const HELPER: &str = concat!("fn empty_numbers() [int]\n", "    List<int>()\n");

/// A program that imports `List` itself and calls the helper.
const MAIN_IMPORTING_LIST: &str = concat!(
    "use system.collections.list\n",
    "use local.helper\n",
    "\n",
    "fn main()\n",
    "    println(f\"{empty_numbers().length()}\")\n",
);

/// The type checker's report on `files`, which must refuse them.
fn refused(files: &[(&str, &str)]) -> String {
    let output = check_project_report(files);
    assert!(
        !output.contains("Check passed"),
        "the project must be refused:\n{output}"
    );
    output
}

/// A type the importer brings in is not in the imported module's reach.
#[test]
fn test_a_module_does_not_see_a_type_its_importer_imports() {
    let output = refused(&[("main.mi", MAIN_IMPORTING_LIST), ("helper.mi", HELPER)]);
    assert!(output.contains("MER_TYP_043"), "{output}");
    assert!(output.contains("helper.mi:2:5"), "{output}");
    assert!(
        output.contains("Consider importing 'system.collections.list'"),
        "{output}"
    );
}

/// The module is refused at the same place when the importer does not
/// import the type either.
#[test]
fn test_a_module_missing_an_import_is_refused_whatever_its_importer_imports() {
    let output = refused(&[
        (
            "main.mi",
            concat!(
                "use local.helper\n",
                "\n",
                "fn main()\n",
                "    println(f\"{empty_numbers().length()}\")\n",
            ),
        ),
        ("helper.mi", HELPER),
    ]);
    assert!(output.contains("MER_TYP_043"), "{output}");
    assert!(output.contains("helper.mi:2:5"), "{output}");
}

/// A library function the importer imports is not in the imported module's
/// reach.
#[test]
fn test_a_module_does_not_see_a_function_its_importer_imports() {
    let output = refused(&[
        (
            "main.mi",
            concat!(
                "use system.math\n",
                "use local.trig\n",
                "\n",
                "fn main()\n",
                "    println(f\"{wave(0.0)} {max(1, 2)}\")\n",
            ),
        ),
        (
            "trig.mi",
            concat!("public fn wave(x float) float\n", "    sin(x)\n"),
        ),
    ]);
    assert!(output.contains("MER_TYP_034"), "{output}");
    assert!(output.contains("trig.mi:2:5"), "{output}");
}

/// A class the importer imports from another module is not in the imported
/// module's reach.
#[test]
fn test_a_module_does_not_see_a_class_its_importer_imports() {
    let output = refused(&[
        (
            "main.mi",
            concat!(
                "use local.shapes\n",
                "use local.area\n",
                "\n",
                "fn main()\n",
                "    println(f\"{unit_area()}\")\n",
            ),
        ),
        (
            "shapes.mi",
            concat!("public class Square\n", "    public var side int\n",),
        ),
        (
            "area.mi",
            concat!(
                "public fn unit_area() int\n",
                "    let s = Square(side: 1)\n",
                "    s.side * s.side\n",
            ),
        ),
    ]);
    assert!(output.contains("area.mi:2:"), "{output}");
}

/// A type the importer declares itself is not in the imported module's
/// reach, though the importer's types are registered before its imports run.
#[test]
fn test_a_module_does_not_see_a_type_its_importer_declares() {
    let output = refused(&[
        (
            "main.mi",
            concat!(
                "use local.calls_back\n",
                "\n",
                "class Seven\n",
                "    var v int\n",
                "\n",
                "fn main()\n",
                "    println(f\"{doubled()}\")\n",
            ),
        ),
        (
            "calls_back.mi",
            concat!("public fn doubled() int\n", "    Seven(v: 7).v * 2\n"),
        ),
    ]);
    assert!(output.contains("calls_back.mi:2:5"), "{output}");
    assert!(!output.contains("Unknown argument"), "{output}");
}

/// A module two imports away does not see what the program imports either:
/// it is checked under its own `use` lines, not those of the chain that
/// reached it.
#[test]
fn test_a_module_two_imports_deep_does_not_see_the_program_imports() {
    let output = refused(&[
        (
            "main.mi",
            concat!(
                "use system.collections.list\n",
                "use local.a\n",
                "\n",
                "fn main()\n",
                "    println(f\"{count()}\")\n",
            ),
        ),
        (
            "a.mi",
            concat!(
                "use local.b\n",
                "\n",
                "public fn count() int\n",
                "    empty_numbers().length()\n",
            ),
        ),
        (
            "b.mi",
            concat!("public fn empty_numbers() [int]\n", "    List<int>()\n"),
        ),
    ]);
    assert!(output.contains("MER_TYP_043"), "{output}");
    assert!(output.contains("b.mi:2:5"), "{output}");
}

/// A module that imports what it uses compiles whatever its importer
/// imports, and the importer still sees its own imports afterwards.
#[test]
fn test_a_module_that_imports_what_it_uses_runs_beside_the_same_import() {
    assert_project_runs_with_output(
        &[
            (
                "main.mi",
                concat!(
                    "use system.collections.list\n",
                    "use local.b\n",
                    "\n",
                    "fn main()\n",
                    "    let xs = List<int>()\n",
                    "    println(f\"{empty_numbers().length() + xs.length()}\")\n",
                ),
            ),
            (
                "b.mi",
                concat!(
                    "use system.collections.list\n",
                    "\n",
                    "public fn empty_numbers() [int]\n",
                    "    List<int>()\n",
                ),
            ),
        ],
        "0",
    );
}

/// A module alias the importer writes is not in the imported module's
/// reach.
#[test]
fn test_a_module_does_not_see_a_module_alias_its_importer_writes() {
    let output = refused(&[
        (
            "main.mi",
            concat!(
                "use system.math as M\n",
                "use local.trig\n",
                "\n",
                "fn main()\n",
                "    println(f\"{wave(0.0)} {M.max(1, 2)}\")\n",
            ),
        ),
        (
            "trig.mi",
            concat!("public fn wave(x float) float\n", "    M.sin(x)\n"),
        ),
    ]);
    assert!(output.contains("MER_TYP_034"), "{output}");
    assert!(output.contains("trig.mi:2:5"), "{output}");
}
