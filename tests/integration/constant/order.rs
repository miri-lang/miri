// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A file's top-level constants mean the same whatever order they are written
//! in: one computed from a constant written below it has the type and value it
//! has written after it, for every reader above either. One computed from
//! itself has neither, and the cycle is refused once.

use super::super::utils::*;
use crate::integration::gpu::helpers::{assert_gpu_wgsl_valid, compile_to_wgsl};
use crate::utils::miri_check_json;

/// Every order of three things.
const ORDERS: [[usize; 3]; 6] = [
    [0, 1, 2],
    [0, 2, 1],
    [1, 0, 2],
    [1, 2, 0],
    [2, 0, 1],
    [2, 1, 0],
];

/// `reader` followed by `constants` in each order, one line per constant.
fn in_every_order(reader: &str, constants: [&str; 3]) -> Vec<String> {
    (ORDERS.iter())
        .map(|order| {
            let declared: Vec<&str> = order.iter().map(|at| constants[*at]).collect();
            format!("{reader}\n{}\n", declared.join("\n"))
        })
        .collect()
}

#[test]
fn a_constant_naming_a_later_declared_f64_is_refused_as_an_f32_store() {
    assert_only_refusal(
        "MER_TYP_002",
        "
fn main()
    let g f32 = C
    println(f\"{g}\")

const C = D
const D f64 = 16777217.0
",
        "let g f32",
        "Type mismatch for variable 'g': expected f32, got f64",
    );
}

#[test]
fn a_constant_naming_a_later_one_holds_its_value() {
    assert_heap_guard_output(
        "
fn main()
    println(f\"{C}\")

const C = D
const D = 1.5
",
        "1.5",
    );
}

#[test]
fn a_chain_of_three_constants_has_one_value_in_every_order() {
    let reader = "
fn main()
    println(f\"{E} {K + 1} {NAME}\")
";
    let first = "const E = C
const K = K1 * 2
const NAME = PREFIX + \"!\"";
    let second = "const C = D
const K1 = K2 + 1
const PREFIX = STEM + \"b\"";
    let third = "const D f64 = 1.5
const K2 = 2
const STEM = \"a\"";
    for program in in_every_order(reader, [first, second, third]) {
        assert_heap_guard_output(&program, "1.5 7 ab!");
    }
}

#[test]
fn a_chain_of_three_constants_has_one_type_in_every_order() {
    let reader = "
fn main()
    let g f32 = E
    println(f\"{g}\")
";
    for program in in_every_order(
        reader,
        ["const E = C", "const C = D", "const D f64 = 16777217.0"],
    ) {
        assert_only_refusal(
            "MER_TYP_002",
            &program,
            "let g f32",
            "Type mismatch for variable 'g': expected f32, got f64",
        );
    }
    // Numbers written in the source take the width of their place.
    for program in in_every_order(reader, ["const E = C", "const C = D", "const D = 0.1"]) {
        assert_heap_guard_output(&program, "0.1");
    }
}

/// The module's function and the program read the same chain.
#[test]
fn a_chain_of_three_constants_has_one_value_in_every_order_of_a_module() {
    let main = "
use local.sizes

fn main()
    println(f\"{E} {shown()} {HERE}\")

const HERE = THERE
const THERE = E
";
    let reader = "
public fn shown() String
    f\"{E} {C}\"
";
    for module in in_every_order(
        reader,
        ["const E = C", "const C = D * 2.0", "const D f64 = 1.5"],
    ) {
        assert_project_heap_guard_output(
            &[("main.mi", main), ("sizes.mi", &module)],
            "3.0 3.0 3.0 3.0",
        );
    }
    let narrowed = "
use local.sizes

fn main()
    let g f32 = E
    println(f\"{g}\")
";
    for module in in_every_order(
        reader,
        ["const E = C", "const C = D * 2.0", "const D f64 = 1.5"],
    ) {
        assert_project_compiler_error(
            &[("main.mi", narrowed), ("sizes.mi", &module)],
            "Type mismatch for variable 'g': expected f32, got f64",
        );
    }
}

/// A module's constant computed from one it imports is known to a function
/// written above it, as one computed from its own is.
#[test]
fn a_constant_computed_from_an_imported_one_is_known_above_its_declaration() {
    let main = "
use local.middle.{shown, WIDE}

fn main()
    println(f\"{WIDE} {shown()}\")
";
    let middle = "
use local.base.{BASE}

public fn shown() String
    f\"{WIDE} {HALF}\"

public const WIDE = HALF + BASE
const HALF = BASE / 2.0
";
    let base = "
public const BASE = ROOT
private const ROOT = 5.0
";
    assert_project_heap_guard_output(
        &[("main.mi", main), ("middle.mi", middle), ("base.mi", base)],
        "7.5 7.5 2.5",
    );
}

/// A constant may be computed from one brought in by a `use` below it.
#[test]
fn a_constant_written_above_the_import_it_reads_holds_its_value() {
    let main = "
const TWICE = BASE * 2

use local.base

fn main()
    println(f\"{TWICE}\")
";
    assert_project_heap_guard_output(&[("main.mi", main), ("base.mi", "const BASE = 21\n")], "42");
}

/// What a module keeps to itself says nothing about a constant of the same
/// name in the program.
#[test]
fn a_constant_named_like_a_private_one_of_a_module_is_known_above_its_declaration() {
    let main = "
use local.sizes.{shown}

fn main()
    println(f\"{LIMIT} {shown()}\")

const LIMIT = TOP
const TOP = 5
";
    let sizes = "
public fn shown() int
    LIMIT

private const LIMIT = TOP
private const TOP = 3
";
    assert_project_heap_guard_output(&[("main.mi", main), ("sizes.mi", sizes)], "5 3");
}

#[test]
fn a_constant_computed_by_an_operator_from_later_ones_holds_its_value() {
    assert_heap_guard_output(
        "
fn main()
    println(f\"{SUM} {NEG} {JOINED} {PICKED} {SAME} {MASK}\")
    println(f\"{PAIR.1} {WIDE} {LEFT}\")

const SUM = D + 1
const NEG = -F
const JOINED = \"a\" + T
const PICKED = D if SAME else 0
const SAME = D == 2
const MASK = ~D & LOW
const PAIR = (D, JOINED)
const WIDE float = HALF
const LEFT u8 = BITS | 1

const D = 2
const F = 2.5
const T = \"b\"
const LOW = 15
const HALF = QUARTER * 2.0
const QUARTER = 0.25
const BITS = 128
",
        "3 -2.5 ab 2 true 13\nab 0.5 129",
    );
}

/// A constant out of range of a place is refused there however far below it
/// its number is written.
#[test]
fn a_typed_constant_judges_a_later_untyped_one_by_its_value() {
    for program in [
        "const B u8 = C\nconst C = D\nconst D = 300\n",
        "const D = 300\nconst C = D\nconst B u8 = C\n",
    ] {
        assert_refused_at(program, "MER_TYP_002", "const B u8");
    }
}

#[test]
fn every_reader_above_a_chain_of_constants_reads_its_value() {
    assert_heap_guard_output(
        "
use system.collections.array

class Box
    var count int = K
    let twice = K * 2

    fn size() int
        K + 1

class Holder<T>
    var held T

    fn init(held T)
        self.held = held

    fn limit() int
        K

fn limit_of<T>(value T) int
    K

fn named(value int) String
    match value
        K: \"limit\"
        _: \"other\"

fn plus(value int = K) int
    value

fn main()
    let box = Box()
    println(f\"{box.count} {box.twice} {box.size()} {Holder<int>(1).limit()}\")
    println(f\"{limit_of(true)} {named(7)} {named(8)} {plus()}\")
    let sized = Array<int, K>()
    let written [int; J] = [1, 2, 3, 4, 5, 6, 7]
    println(f\"{sized.length()} {written[K - 1]}\")
    var squares = Array<int, K>()
    forall i in 0..K
        squares[i] = i * i
    println(f\"{squares[K - 1]}\")

const K = J
const J = I
const I = 7
",
        "7 14 8 7\n7 limit other 7\n7 7\n36",
    );
}

/// A declared type is sized by constants written below it: a struct's field,
/// a variant's payload, and an instance of a generic class.
#[test]
fn a_type_declared_above_the_constants_sizing_it_has_their_size() {
    assert_heap_guard_output(
        "
use system.collections.array

struct Grid
    cells [int; AREA]
    scale f32

enum Shape
    Box([int; SIDE])
    Dot

trait Sized
    fn size() int
        AREA

class Plain implements Sized
    var held int = 1

class Buffer<T, Size>
    var held int = 1

    fn size() int
        Size

fn last(grid Grid) int
    grid.cells[AREA - 1]

fn main()
    let grid = Grid(cells: [1, 2, 3, 9], scale: SCALE)
    let buffer Buffer<int, AREA> = Buffer<int, AREA>()
    println(f\"{last(grid)} {grid.scale} {buffer.size()} {Plain().size()}\")
    match Shape.Box([5, 6])
        Shape.Box(held): println(f\"{held[SIDE - 1]}\")
        Shape.Dot: println(\"dot\")
    let raised = fn(x int) int: x + AREA
    println(f\"{raised(1)}\")

const AREA = SIDE * SIDE
const SIDE = ROOT
const ROOT = 2
const SCALE = HALF * 2.0
const HALF = 0.25
",
        "9 0.5 4 4\n6\n5",
    );
}

#[test]
fn a_table_computed_from_later_constants_is_one_table_in_every_order() {
    let reader = "
fn main()
    println(f\"{TABLE[0]} {TABLE[1]} {TABLE[2]} {COPY[2]}\")
";
    for program in in_every_order(
        reader,
        [
            "const COPY = TABLE",
            "const TABLE [int; SIZE] = [BASE, BASE * 2, SIZE]",
            "const BASE = SIZE + 1\nconst SIZE = 3",
        ],
    ) {
        assert_heap_guard_output(&program, "4 8 3 3");
    }
}

#[test]
fn an_array_type_sized_by_a_chain_of_constants_has_one_length_in_every_order() {
    let reader = "
fn last(row [int; N]) int
    row[N - 1]

fn main()
    let row [int; N] = [1, 2, 3]
    println(f\"{last([4, 5, 6])} {row[2]}\")
";
    for program in in_every_order(reader, ["const N = M", "const M = L + 1", "const L = 2"]) {
        assert_heap_guard_output(&program, "6 3");
    }
}

/// An alias reads the constant that sizes it, and that constant may be
/// declared at another alias.
#[test]
fn an_alias_sized_by_a_constant_means_one_type_in_every_order() {
    let reader = "
fn last(row Row) int
    row[2]

fn main()
    let row Row = [1, 2, 3]
    println(f\"{last([4, 5, 6])} {row[0]}\")
";
    for program in in_every_order(
        reader,
        [
            "type Row is [int; N]",
            "const N Count = M\nconst M = 3",
            "type Count is int",
        ],
    ) {
        assert_heap_guard_output(&program, "6 1");
    }
}

#[test]
fn a_chain_of_aliases_means_one_type_in_every_order() {
    let reader = "
fn next(value Outer) int
    value + K

fn main()
    println(f\"{next(2)}\")

const K Outer = 3
";
    for program in in_every_order(
        reader,
        [
            "type Outer is Middle",
            "type Middle is Inner",
            "type Inner is int",
        ],
    ) {
        assert_heap_guard_output(&program, "5");
    }
}

/// A type and a constant may share a name, and the constant written at the
/// type does not read itself.
#[test]
fn a_constant_written_at_a_type_of_its_own_name_is_no_cycle() {
    assert_heap_guard_output(
        "
fn main()
    let row [N; N] = [1, 2, 3]
    println(f\"{N} {row[1]}\")

const N N = 3
type N is int
",
        "3 2",
    );
}

#[test]
fn a_kernel_reads_a_chain_of_constants_in_every_order() {
    let reader = "
fn main()
    gpu var data = [0, 0, 0, 0]
    gpu forall i in 0..COUNT
        data[i] = SEED + TABLE[1]
";
    for program in in_every_order(
        reader,
        [
            "const COUNT = SIDE * 2\nconst SEED = BASE",
            "const SIDE = HALF\nconst BASE = HALF + 7",
            "const HALF = 2\nconst TABLE = [HALF, BASE]",
        ],
    ) {
        let wgsl = compile_to_wgsl(&program);
        assert!(wgsl.contains('9'), "the kernel holds 2 + 7:\n{wgsl}");
        assert_gpu_wgsl_valid(&program);
    }
}

#[test]
fn a_gpu_function_reads_a_later_chain_of_constants() {
    assert_gpu_wgsl_valid(
        "
use system.gpu
use system.collections.array

gpu fn fill(dst out Array<int, COUNT>)
    dst[kernel.global_idx.x] = SEED

fn main()
    gpu var cells = Array<int, COUNT>()
    fill(out cells).launch(Dim3(COUNT, 1, 1), Dim3(1, 1, 1))

const COUNT = SIDE
const SIDE = 4
const SEED = BASE
const BASE = 9
",
    );
}

const CYCLE_HELP: &str =
    "give 'A' a value that does not read 'A', directly or through another constant";

#[test]
fn a_constant_computed_from_itself_is_refused_once() {
    for (declared, chain) in [
        ("const A = A", "A -> A"),
        ("const A = A + 1", "A -> A"),
        ("const A int = A", "A -> A"),
        ("const A [int; A] = [1]", "A -> A"),
        ("const A = B\nconst B = A", "A -> B -> A"),
        ("const A int = B + 1\nconst B int = A - 1", "A -> B -> A"),
        ("const A = B\nconst B = C\nconst C = A", "A -> B -> C -> A"),
        ("const A = C\nconst B = A\nconst C = B", "A -> C -> B -> A"),
        ("const A = [1, B]\nconst B = A", "A -> B -> A"),
        ("const A = B if true else 1\nconst B = A", "A -> B -> A"),
        ("const A Row = [1]\ntype Row is [int; A]", "A -> Row -> A"),
    ] {
        for program in [
            format!("fn main()\n    println(f\"{{A}}\")\n\n{declared}\n"),
            format!("{declared}\n\nfn main()\n    println(f\"{{A}}\")\n"),
        ] {
            let refusal = assert_only_refusal(
                "MER_TYP_096",
                &program,
                "const A",
                &format!("the value of 'A' is computed from itself, so it has none: {chain}"),
            );
            assert_eq!(refusal.help.as_deref(), Some(CYCLE_HELP));
        }
    }
}

/// What reads a constant on a cycle is refused by the cycle alone, whatever
/// it does with the constant.
#[test]
fn a_reader_of_a_constant_computed_from_itself_says_nothing_further() {
    assert_only_refusal(
        "MER_TYP_096",
        "
use system.collections.array

fn main()
    let typed int = AFTER
    let narrow f32 = BEFORE
    let row [int; A] = [1]
    let sized = Array<int, B>()
    var total = 0
    for i in 0..A
        total += i
    println(f\"{typed} {narrow} {row[0]} {sized.length()} {total} {PAIR.0}\")

const BEFORE = B
const A = B
const B = A
const AFTER int = A + 1
const PAIR = (B, 1)
",
        "const A",
        "the value of 'A' is computed from itself, so it has none: A -> B -> A",
    );
}

/// Two cycles through one constant are one mistake; two apart are two.
#[test]
fn a_constant_on_two_cycles_is_refused_once() {
    assert_only_refusal(
        "MER_TYP_096",
        "const A = B + C\nconst B = A\nconst C = A\n",
        "const A",
        "the value of 'A' is computed from itself, so it has none: A -> B -> A",
    );
    let apart = "const A = A\nconst B = B\n";
    let refused: Vec<String> = (miri_check_json(apart).diagnostics.into_iter())
        .map(|diagnostic| diagnostic.message)
        .collect();
    assert_eq!(
        refused,
        [
            "the value of 'A' is computed from itself, so it has none: A -> A",
            "the value of 'B' is computed from itself, so it has none: B -> B",
        ]
    );
}

#[test]
fn a_cycle_in_a_module_is_refused_once_in_the_module() {
    let main = "
use local.sizes

fn main()
    println(f\"{A} {shown()}\")
";
    let sizes = "
public fn shown() int
    B

const A = B
const B = A
";
    let report = check_project_report(&[("main.mi", main), ("sizes.mi", sizes)]);
    assert_eq!(report.matches("error[").count(), 1, "{report}");
    for said in [
        "error[MER_TYP_096]",
        "sizes.mi:5:1",
        "the value of 'A' is computed from itself, so it has none: A -> B -> A",
    ] {
        assert!(report.contains(said), "the report says {said:?}:\n{report}");
    }
}
