// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use super::utils::*;

#[test]
fn test_array_creation() {
    assert_runs_with_output(
        "use system.collections.array\nlet a = [1, 2, 3]\nprintln(f\"{a.length()}\")",
        "3",
    );
}

#[test]
fn test_array_single_element() {
    assert_runs_with_output(
        "use system.collections.array\nlet a = [42]\nprintln(f\"{a.length()}\")",
        "1",
    );
}

#[test]
fn test_array_strings() {
    assert_runs_with_output(
        "use system.collections.array\nlet a = [\"hello\", \"world\"]\nprintln(f\"{a.length()}\")",
        "2",
    );
}

#[test]
fn test_array_booleans() {
    assert_runs_with_output(
        "use system.collections.array\nlet a = [true, false, true]\nprintln(f\"{a.length()}\")",
        "3",
    );
}

#[test]
fn test_array_sized_int() {
    assert_runs_with_output(
        "
use system.collections.array

let a = Array<int, 8>()
println(f\"{a.length()}\")
",
        "8",
    );
}

#[test]
fn test_array_sized_u32() {
    assert_runs_with_output(
        "
use system.collections.array

let a = Array<u32, 5>()
println(f\"{a.length()}\")
",
        "5",
    );
}

#[test]
fn test_array_sized_f32() {
    assert_runs_with_output(
        "
use system.collections.array

let a = Array<f32, 4>()
println(f\"{a.length()}\")
",
        "4",
    );
}

#[test]
fn test_array_sized_arithmetic() {
    assert_runs_with_output(
        "
use system.collections.array

let a = Array<int, 4 * 4>()
println(f\"{a.length()}\")
",
        "16",
    );
}

#[test]
fn test_array_sized_zero_initialized() {
    assert_runs_with_output(
        "
use system.collections.array

let a = Array<int, 3>()
println(f\"{a[0]}\")
println(f\"{a[1]}\")
println(f\"{a[2]}\")
",
        "0\n0\n0",
    );
}

#[test]
fn test_array_sized_named_const() {
    assert_runs_with_output(
        "
use system.collections.array

const SIZE = 8
let a = Array<int, SIZE>()
println(f\"{a.length()}\")
",
        "8",
    );
}

#[test]
fn test_array_sized_named_const_arithmetic() {
    assert_runs_with_output(
        "
use system.collections.array

const SIZE = 4 * 4
let a = Array<int, SIZE>()
println(f\"{a.length()}\")
",
        "16",
    );
}

#[test]
fn test_array_sized_named_const_f32_buffer() {
    assert_runs_with_output(
        "
use system.collections.array

const SIZE = 64 * 64
let pixels = Array<f32, SIZE>()
println(f\"{pixels.length()}\")
",
        "4096",
    );
}

#[test]
fn test_array_sized_const_arithmetic_in_slot() {
    // Arithmetic over named `const`s directly in the value-generic slot of a
    // constructor call: the slot must accept a const-foldable expression, not
    // only a single literal or single named const.
    assert_runs_with_output(
        "
use system.collections.array

const W = 8
let a = Array<int, W * W>()
println(f\"{a.length()}\")
",
        "64",
    );
}

#[test]
fn test_array_sized_const_arithmetic_multi_factor_in_slot() {
    // A three-factor product (`W * H * 4`, an RGBA paint-buffer size) folds in
    // the constructor slot, exercising left-associative multiplicative chaining.
    assert_runs_with_output(
        "
use system.collections.array

const W = 4
const H = 3
let a = Array<f32, W * H * 4>()
println(f\"{a.length()}\")
",
        "48",
    );
}

#[test]
fn test_array_sized_const_arithmetic_mixed_precedence_in_slot() {
    // Additive and multiplicative mix in the slot: `W * W + 1` must respect
    // precedence (multiply binds tighter) → 8*8 + 1 = 65.
    assert_runs_with_output(
        "
use system.collections.array

const W = 8
let a = Array<int, W * W + 1>()
println(f\"{a.length()}\")
",
        "65",
    );
}

#[test]
fn test_array_sized_const_arithmetic_type_position() {
    // Type-position form of the same expression (`var a Array<..>`), pinned so
    // the constructor and type-position parses stay in lockstep.
    assert_runs_with_output(
        "
use system.collections.array

const W = 8
var a Array<int, W * W>
a = Array<int, W * W>()
println(f\"{a.length()}\")
",
        "64",
    );
}

#[test]
fn test_array_sized_named_const_struct_field_type() {
    // Type-position form: a named `const` in a struct-field `Array<T, N>`
    // must fold to the same literal the constructor form uses, so the
    // field type and the constructed value agree.
    assert_runs_with_output(
        "
use system.collections.array

const SIZE = 4

struct Buffer
    data Array<f32, SIZE>

let b = Buffer(data: Array<f32, SIZE>())
println(f\"{b.data.length()}\")
",
        "4",
    );
}

/// A value coerced into a differently-spelled type is released once, not twice.
///
/// The coercion re-spells the type in place, so the temp holds the same array the
/// variable does. Releasing both frees one allocation twice — silently for a single
/// run, and fatally once the freed block is handed out again.
#[test]
fn test_array_sized_const_coercion_releases_once() {
    assert_runs_with_output(
        "
use system.collections.array

const SIZE = 3

fn total(xs Array<int, SIZE>) int
    xs.length()

fn main()
    var i = 0
    var acc = 0
    while i < 300
        let a = Array<int, SIZE>()
        acc = acc + total(a)
        i = i + 1
    println(f\"{acc}\")
",
        "900",
    );
}

#[test]
fn test_array_sized_named_const_param_type() {
    // Type-position form in a function parameter type.
    assert_runs_with_output(
        "
use system.collections.array

const SIZE = 3

fn total(xs Array<int, SIZE>) int
    xs.length()

let a = Array<int, SIZE>()
println(f\"{total(a)}\")
",
        "3",
    );
}

#[test]
fn test_array_sized_named_const_param_and_return_type() {
    // Type-position form in both a parameter and a return type: a const-sized
    // array flows through a passthrough function unchanged.
    assert_runs_with_output(
        "
use system.collections.array

const SIZE = 5

fn passthrough(xs Array<int, SIZE>) Array<int, SIZE>
    xs

let a = Array<int, SIZE>()
let b = passthrough(a)
println(f\"{b.length()}\")
",
        "5",
    );
}

#[test]
fn test_array_sized_named_const_inside_function_body() {
    // `Array<T, SIZE>()` constructed inside a function body where the const is
    // declared later in source order. Top-level bindings are hoisted, so the
    // value-generic size folds even though the function is checked first.
    assert_runs_with_output(
        "
use system.collections.array

fn make() int
    let a = Array<int, SIZE>()
    a.length()

const SIZE = 4

println(f\"{make()}\")
",
        "4",
    );
}

#[test]
fn test_array_sized_named_const_mismatch_error() {
    // Folding the const in the size slot must not make every array compatible:
    // a field typed `Array<f32, A>` still rejects an `Array<f32, B>` value.
    assert_compiler_error(
        "
use system.collections.array

const A = 4
const B = 8

struct Buffer
    data Array<f32, A>

let b = Buffer(data: Array<f32, B>())
",
        "Type mismatch for field 'data'",
    );
}

#[test]
fn test_array_sized_non_const_error() {
    assert_compiler_error(
        "
use system.collections.array

var n = 5
let a = Array<int, n>()
",
        "compile-time constant",
    );
}

#[test]
fn test_array_sized_non_const_arithmetic_error() {
    // Arithmetic over a non-`const` binding is still not a compile-time
    // constant: the slot now parses `n * n` but the fold fails, so the size
    // check reports the constant-size diagnostic instead of crashing.
    assert_compiler_error(
        "
use system.collections.array

var n = 5
let a = Array<int, n * n>()
",
        "compile-time constant",
    );
}

#[test]
fn test_array_sized_managed_element_type_error() {
    assert_compiler_error(
        "
use system.collections.array

let a = Array<List<int>, 4>()
",
        "allocates its elements zeroed",
    );
}

/// A struct held as its bytes, every field valid at zero, is a valid element
/// of a zero-filled array: each element starts with every field at zero.
#[test]
fn test_array_sized_struct_element_starts_zeroed() {
    assert_runs_with_output(
        "
use system.collections.array

struct Point
    x int
    y int

let a = Array<Point, 4>()
println(f'{a[0].x} {a[3].y}')
",
        "0 0",
    );
}

/// A struct holding a string is reached through a reference at that field,
/// whose zero word is a null pointer, so the constructor is refused. The
/// refusal belongs to the type checker; reaching codegen is a compiler bug.
#[test]
fn test_array_sized_struct_element_with_a_string_type_error() {
    assert_compiler_error(
        "
use system.collections.array

struct Label
    x int
    name String

let a = Array<Label, 4>()
",
        "allocates its elements zeroed",
    );
}

/// A vector element with a component no collection can lay out inline is
/// refused by naming the component, which is what the reader has to change.
#[test]
fn test_array_sized_vector_element_unsupported_component_error() {
    assert_compiler_error(
        "
use system.gpu.vector
use system.collections.array

let a = Array<Vec3<bool>, 4>()
",
        "Vector component type 'bool' is not supported",
    );
}

/// An enum element is refused for the same reason as a struct one, and with the
/// same diagnostic rather than an internal codegen error.
#[test]
fn test_array_sized_enum_element_type_error() {
    assert_compiler_error(
        "
use system.collections.array

enum Color
    Red
    Green

let a = Array<Color, 4>()
",
        "allocates its elements zeroed",
    );
}

/// A size counts the elements each array holds, so a sized constructor at
/// zero is refused; the empty literal `[]` is the empty array.
#[test]
fn test_array_sized_zero_is_refused() {
    assert_compiler_error(
        "
use system.collections.array

let a = Array<int, 0>()
println(f\"{a.length()}\")
",
        "MER_TYP_077",
    );
}

#[test]
fn test_array_sized_negative_is_refused() {
    assert_compiler_error(
        "
use system.collections.array

let a = Array<f32, -2>()
println(f\"{a.length()}\")
",
        "MER_TYP_077",
    );
}

#[test]
fn test_array_constructor_with_every_element_builds_the_array() {
    assert_runs_with_output(
        "
use system.collections.array

fn main()
    let a = Array<int, 3>(1, 2, 3)
    let f = Array<f32, 2>(1.5, 2.25)
    let w = Array<i128, 2>(170141183460469231731687303715884105727, -1)
    let big i128 = 170141183460469231731687303715884105727
    println(f'{a[1]} {a.length()} {f[1]} {w[0] == big} {w[1] == -1}')
",
        "2 3 2.25 true true",
    );
}

/// Written elements need no zero fill, so an element type that has no valid
/// zero — a reference, a struct, an enum — is accepted when every element is
/// written, and each one is released with the array.
#[test]
fn test_array_constructor_with_every_element_takes_managed_elements() {
    assert_heap_guard_output(
        "
use system.collections.array

struct Point
    x int
    y int

enum Color
    Red
    Green

fn main()
    let s = Array<String, 2>(\"a\" + \"b\", \"c\")
    let p = Array<Point, 2>(Point(x: 1, y: 2), Point(x: 3, y: 4))
    let c = Array<Color, 2>(Color.Green, Color.Red)
    println(f'{s[0]} {s[1]} {p[1].x} {c.length()}')
",
        "ab c 3 2",
    );
}

#[test]
fn test_array_constructor_of_vectors_reads_every_component() {
    assert_heap_guard_output(
        "
use system.gpu.vector
use system.collections.array

fn main()
    let v = Array<Vec3<f32>, 2>(Vec3<f32>(1.0, 2.0, 3.0), Vec3<f32>(4.0, 5.0, 6.0))
    println(f'{v[1].x} {v[1].z} {v[0].y}')
",
        "4.0 6.0 2.0",
    );
}

#[test]
fn test_array_constructor_inside_a_generic_body() {
    assert_runs_with_output(
        "
use system.collections.array

fn pair<T>(a T, b T) Array<T, 2>
    return Array<T, 2>(a, b)

fn main()
    let ints = pair(3, 4)
    let words = pair(\"x\", \"y\")
    println(f'{ints[1]} {words[0]}')
",
        "4 x",
    );
}

#[test]
fn test_array_constructor_refuses_an_element_of_the_wrong_type() {
    assert_compiler_error(
        "
use system.collections.array

fn main()
    let a = Array<int, 2>(1, \"two\")
",
        "expected int, got String",
    );
}

/// A `u64` element written as a literal above `i64::MAX` is parsed at 128 bits
/// but stored at the element's 64-bit width: stored at its parsed width it ran
/// eight bytes past the array, and the next allocation crashed.
#[test]
fn test_array_of_u64_built_from_wide_literals_stays_inside_its_buffer() {
    assert_heap_guard_output(
        "
use system.collections.array

fn lits() u64
    var arr = Array<u64, 2>(5000000000000000000, 10000000000000000000)
    return arr[1]

fn wide() u128
    let a u128 = 18446744073709551616
    var arr = [a]
    return arr[0]

fn main()
    println(f\"{lits()}\")
    println(f\"{wide()}\")
",
        "10000000000000000000\n18446744073709551616",
    );
}
