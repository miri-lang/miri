// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A value device code cannot hold, in a function a kernel calls.
//!
//! Device code holds numbers, bools, vectors and fixed-size arrays of those,
//! and the structs, tuples and payload-free enums made of such values. A
//! function is known to run there only through the kernels calling it, so a
//! string, or a tuple holding one, in one is refused once that is known, and
//! the same function called by the host alone keeps it.

use super::device::assert_gpu_runs_with_output;
use super::helpers::assert_gpu_wgsl_valid;
use crate::integration::utils::{assert_refused_at, assert_runs_with_output, check_project_report};
use miri::diagnostics::json::JsonDiagnostic;

/// A kernel storing `stored`, with `declarations` at the top of the file.
fn kernel_storing(declarations: &str, stored: &str) -> String {
    format!(
        "
use system.collections.array
use system.collections.list

{declarations}

fn main()
    gpu var ys = Array<int, 2>()
    forall i in 0..2
        ys[i] = {stored}
"
    )
}

/// Asserts `source` is refused at the line holding `marker` for a value of
/// type `held`, with the repair of computing it on the host, and answers the
/// refusal.
fn assert_value_refused(source: &str, marker: &str, held: &str) -> JsonDiagnostic {
    let diagnostic = assert_device_refusal(source, marker, held);
    let help = diagnostic.help.clone().unwrap_or_default();
    assert!(help.contains("on the host"), "{help}");
    diagnostic
}

/// Asserts `source` is refused at the line holding `marker` for what the
/// device does with a value of type `held`, and answers the refusal.
fn assert_device_refusal(source: &str, marker: &str, held: &str) -> JsonDiagnostic {
    let diagnostic = assert_refused_at(source, "MER_TAR_008", marker);
    for part in ["runs on the device", &format!("'{held}'")] {
        assert!(
            diagnostic.message.contains(part),
            "missing {part}: {}",
            diagnostic.message
        );
    }
    diagnostic
}

#[test]
fn a_tuple_bound_in_a_called_function_is_refused_where_it_is_bound() {
    let source = kernel_storing(
        "fn pick(i int) int
    let p = (1, \"a\")
    p.0 + i",
        "pick(i)",
    );
    let diagnostic = assert_value_refused(&source, "let p = (1, \"a\")", "(int, String)");
    assert!(
        diagnostic.message.contains("`pick`"),
        "{}",
        diagnostic.message
    );
    let help = diagnostic.help.unwrap_or_default();
    assert!(help.contains("a variable of its own"), "{help}");
}

/// A value no binding names is refused at the expression that builds it.
#[test]
fn an_unnamed_value_in_a_called_function_is_refused_where_it_is_built() {
    for (returned, held) in [
        ("(\"a\", i).1", "(String, int)"),
        ("1 if (\"a\", i) == (\"a\", 1) else 0", "(String, int)"),
        ("1 if \"a\" == \"b\" else i", "String"),
        ("[[1, 2], [3, 4]][i][0]", "[[int; 2]; 2]"),
    ] {
        let source = kernel_storing(&format!("fn pick(i int) int\n    {returned}"), "pick(i)");
        assert_value_refused(&source, returned, held);
    }
}

#[test]
fn every_type_device_code_cannot_hold_is_refused_in_a_called_function() {
    for (declarations, bound, held) in [
        ("", "\"abc\"", "String"),
        ("", "f\"{i}\"", "String"),
        ("", "List([1, 2])", "[int]"),
        ("", "{1, 2}", "{int}"),
        ("struct Point\n    x f64\n", "Point(x: 1.0)", "Point"),
        ("class Boxed\n    var n int\n", "Boxed(n: i)", "Boxed"),
        (
            "enum Color\n    Red(int)\n    Green\n",
            "Color.Red(i)",
            "Color",
        ),
    ] {
        let source = kernel_storing(
            &format!("{declarations}\nfn pick(i int) int\n    let held = {bound}\n    let _ = held\n    i"),
            "pick(i)",
        );
        assert_value_refused(&source, "let held", held);
    }
}

/// The device has no 128-bit integer, in a called function or in the kernel.
#[test]
fn a_128_bit_integer_in_device_code_is_refused() {
    let called = kernel_storing(
        "fn pick(i int) int
    let wide i128 = 5
    (wide as int) + i",
        "pick(i)",
    );
    assert_value_refused(&called, "let wide", "i128");

    let in_kernel = "
use system.collections.array

fn main()
    gpu var ys = Array<int, 2>()
    forall i in 0..2
        let wide i128 = 5
        ys[i] = (wide as int) + i
";
    assert_value_refused(in_kernel, "let wide", "i128");
}

/// Two classes of one hierarchy compared in device code, in a called
/// function and in a kernel's own body: the instances are refused before the
/// runtime class comparison `==` makes between them is ever emitted.
#[test]
fn a_class_comparison_across_a_hierarchy_is_refused_in_device_code() {
    let classes = "class B implements Equatable
    var n int
    fn init(n int)
        self.n = n

class D extends B
    fn init(n int)
        super.init(n)
";
    let compared = "1 if B(1) == D(1) else i";
    let called = kernel_storing(
        &format!("{classes}\nfn pick(i int) int\n    {compared}"),
        "pick(i)",
    );
    assert_value_refused(&called, compared, "B");
    let in_forall = kernel_storing(classes, compared);
    assert_value_refused(&in_forall, compared, "B");
    let in_gpu_fn = format!(
        "
use system.collections.array
use system.gpu

{classes}
gpu fn spread(ys out Array<int, 3>)
    let i = kernel.thread_idx.x
    ys[i] = {compared}

fn main()
    gpu var ys = Array<int, 3>()
    spread(out ys).launch(Dim3(1, 1, 1), Dim3(3, 1, 1))
"
    );
    assert_value_refused(&in_gpu_fn, compared, "B");
}

/// What the type checker lets into a kernel's own body is refused there too.
#[test]
fn a_value_a_kernel_itself_cannot_hold_is_refused_where_it_is_written() {
    for (stored, held) in [
        ("[[1, 2], [3, 4]][i][0]", "[[int; 2]; 2]"),
        ("1 if (\"a\", i) == (\"a\", 1) else 0", "(String, int)"),
        ("1 if \"a\" == \"b\" else i", "String"),
    ] {
        let diagnostic = assert_value_refused(&kernel_storing("", stored), stored, held);
        assert!(diagnostic.related.is_empty(), "{:?}", diagnostic.related);
    }
}

#[test]
fn a_const_device_code_cannot_hold_is_refused_where_a_called_function_reads_it() {
    for (constant, read, held) in [
        ("const HELD = (1, \"a\")", "HELD.0 + i", "(int, String)"),
        (
            "const HELD = [\"ab\", \"c\"]",
            "HELD[i].length()",
            "[String; 2]",
        ),
        (
            "const HELD = [(1, 2), (3, 4)]",
            "HELD[i].0",
            "[(int, int); 2]",
        ),
        (
            "const HELD = [[1, 2], [3, 4]]",
            "HELD[i][0]",
            "[[int; 2]; 2]",
        ),
        ("const HELD = \"ab\"", "HELD.length() + i", "String"),
    ] {
        let source = kernel_storing(
            &format!("{constant}\n\nfn pick(i int) int\n    {read}"),
            "pick(i)",
        );
        assert_value_refused(&source, read, held);
    }
}

/// A `const` of another module is refused where the program reads it, not at
/// the same position of the program's own file.
#[test]
fn an_imported_const_is_refused_where_it_is_read() {
    let main = "
use system.collections.array
use local.held.{HELD}

fn pick(i int) int
    i + HELD.0

fn main()
    gpu var ys = Array<int, 2>()
    forall i in 0..2
        ys[i] = pick(i)
";
    let held = "public const HELD = (1, \"a\")\n";
    let report = check_project_report(&[("main.mi", main), ("held.mi", held)]);
    assert!(
        report.contains("MER_TAR_008") && report.contains("main.mi:6:9"),
        "{report}"
    );
}

/// A device function takes and returns numbers, bools and vectors of a
/// device lane type; a vector of a component with no such lane is no value
/// device code holds, so the caller passing or receiving one is refused at
/// the call.
#[test]
fn a_laneless_vector_crossing_a_call_in_a_called_function_is_refused_at_the_call() {
    for (declared, call, held) in [
        (
            "fn inner(v Vec2<f64>) f64\n    v.x",
            "inner(Vec2<f64>(1.0, 2.0)) as int",
            "Vec2<f64>",
        ),
        (
            "fn inner(x i32) Vec2<i64>\n    Vec2<i64>(x as i64, 0)",
            "inner(1).x as int",
            "Vec2<i64>",
        ),
    ] {
        let source = kernel_storing(
            &format!("use system.gpu.vector\n\n{declared}\n\nfn pick(i int) int\n    let n = {call}\n    n + i"),
            "pick(i)",
        );
        let diagnostic = assert_device_refusal(&source, "let n", held);
        assert!(
            diagnostic.message.contains("`pick` runs on the device"),
            "{}",
            diagnostic.message
        );
        let help = diagnostic.help.unwrap_or_default();
        assert!(help.contains("Vec2<f32>"), "{help}");
    }
}

/// The launch context is read field by field: device code has no variable of
/// its type.
#[test]
fn the_launch_context_bound_whole_is_refused_with_the_field_to_read() {
    for bound in ["kernel", "kernel.thread_idx"] {
        let source = format!(
            "
use system.gpu

gpu fn spread()
    let held = {bound}
"
        );
        let diagnostic = assert_refused_at(&source, "MER_TAR_008", "let held");
        let help = diagnostic.help.unwrap_or_default();
        assert!(help.contains("'kernel.thread_idx.x'"), "{help}");
    }
}

/// The refusal says how the kernel reaches the function, whose own line shows
/// nothing of a kernel.
#[test]
fn the_refusal_names_every_call_between_the_kernel_and_the_value() {
    let source = kernel_storing(
        "fn inner(i int) int
    let p = (\"a\", i)
    p.1

fn outer(i int) int
    inner(i)",
        "outer(i)",
    );
    let diagnostic = assert_value_refused(&source, "let p = (\"a\", i)", "(String, int)");
    let [chain] = diagnostic.related.as_slice() else {
        panic!("one note naming the calls: {:?}", diagnostic.related);
    };
    assert!(
        chain.message.contains("`outer`, which calls `inner`"),
        "the calls in order: {}",
        chain.message
    );
}

#[test]
fn a_value_in_a_function_a_gpu_fn_calls_is_refused_naming_the_gpu_fn() {
    let source = "
use system.collections.array
use system.gpu

fn pick(i int) int
    let p = (\"a\", i)
    p.1

gpu fn spread(ys out Array<int, 3>)
    let i = kernel.thread_idx.x
    ys[i] = pick(i)

fn main()
    gpu var ys = Array<int, 3>()
    spread(out ys).launch(Dim3(1, 1, 1), Dim3(3, 1, 1))
";
    let diagnostic = assert_value_refused(source, "let p = (\"a\", i)", "(String, int)");
    let notes: Vec<&str> = (diagnostic.related.iter())
        .map(|note| note.message.as_str())
        .collect();
    assert_eq!(notes, ["`spread` calls `pick`"]);
}

#[test]
fn a_value_in_an_imported_function_is_refused_in_its_own_file() {
    let main = "
use system.collections.array
use local.helpers.{pick}

fn main()
    gpu var ys = Array<int, 2>()
    forall i in 0..2
        ys[i] = pick(i)
";
    let helpers = "
public fn pick(i int) int
    let p = (\"a\", i)
    p.1
";
    let report = check_project_report(&[("main.mi", main), ("helpers.mi", helpers)]);
    assert!(
        report.contains("MER_TAR_008")
            && report.contains("helpers.mi:3:")
            && report.contains("calls `local.helpers.pick`"),
        "{report}"
    );
}

/// The value is refused where the program writes it, before a library function
/// the program hands it to.
#[test]
fn a_value_handed_to_a_library_method_is_refused_in_the_program() {
    let source = kernel_storing(
        "fn pick(i int) int
    if \"ab\".contains(\"b\")
        return 1
    i",
        "pick(i)",
    );
    assert_value_refused(&source, "\"ab\".contains", "String");
}

/// A function called only by the host holds any value.
#[test]
fn a_function_only_the_host_calls_keeps_its_tuples() {
    assert_runs_with_output(
        "
use system.io
use system.collections.array

fn pick(i int) int
    let p = (1, 2)
    p.0 + i

fn doubled(i int) int
    i * 2

fn main()
    gpu var ys = Array<int, 2>()
    if pick(0) > 5
        forall i in 0..2
            ys[i] = doubled(i)
    println(f\"{pick(4)}\")
",
        "5",
    );
}

/// What device code holds in a called function: numbers, bools and fixed-size
/// arrays of either, a `const` one included.
#[test]
fn every_value_device_code_holds_is_accepted_in_a_called_function() {
    for (declarations, body) in [
        ("const HELD = [3, 4]", "HELD[i]"),
        ("const HELD = [true, false]", "1 if HELD[i] else 0"),
        ("", "let held = [1, 2]\n    held[i]"),
        ("", "let held = [1.5, 2.5]\n    held[i] as int"),
        (
            "",
            "var held = Array<int, 3>()\n    held[0] = i\n    held[0]",
        ),
        ("", "let held = i > 0\n    1 if held else 0"),
        ("", "let held u8 = 200\n    (held as int) + i"),
    ] {
        assert_gpu_wgsl_valid(&kernel_storing(
            &format!("{declarations}\n\nfn pick(i int) int\n    {body}"),
            "pick(i)",
        ));
    }
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_called_function_reads_a_const_array_of_numbers_on_the_device() {
    assert_gpu_runs_with_output(
        "
use system.io
use system.collections.array

const WEIGHTS = [3, 4]

fn pick(i int) int
    let held = [10, 20]
    WEIGHTS[i] + held[i]

gpu var ys = Array<int, 2>()

forall i in 0..2
    ys[i] = pick(i)

let host = ys
println(f\"{host[0]} {host[1]}\")
",
        "13 24",
    );
}
