// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A method a kernel calls is judged as device code, as a function is.
//!
//! A static method, or a method of a payload-free enum on a value the
//! kernel holds, runs on the device when a kernel calls it. Each check a
//! function a kernel calls is put through applies to it the same way, and
//! is reported at the kernel's call: recursion, direct or through any mix
//! of functions and methods, at any depth of calls; a call to a host-only
//! function in its body; a parameter or result device code cannot hold;
//! and a helper its body declares that reads a binding of that body.

use super::device::assert_gpu_runs_with_output;
use super::utils::*;

/// A refusal both forms of a program get: the code, where it points and
/// the start of its message.
struct Refusal {
    code: &'static str,
    marker: &'static str,
    message: &'static str,
}

/// Asserts each of `programs` is refused as `expected` says, at the call
/// the marker names, so a method callee gets the refusal a function
/// callee gets.
fn assert_each_refused(programs: &[&str], expected: &Refusal) {
    for program in programs {
        let refusal = assert_refused_at(program, expected.code, expected.marker);
        assert!(
            refusal.message.starts_with(expected.message),
            "the refusal of:\n{program}\nsays '{}', not '{}'",
            refusal.message,
            expected.message
        );
    }
}

const RECURSIVE_FUNCTION: &str = "
use system.collections.array

fn norm(x int) int
    if x <= 0
        return 0
    return norm(x - 1)

fn main()
    gpu var a = Array<int, 4>()
    forall i in 0..a.length()
        a[i] = norm(a[i])
";

const RECURSIVE_STATIC_METHOD: &str = "
use system.collections.array

class P
    static fn norm(x int) int
        if x <= 0
            return 0
        return P.norm(x - 1)

fn main()
    gpu var a = Array<int, 4>()
    forall i in 0..a.length()
        a[i] = P.norm(a[i])
";

const RECURSIVE_ENUM_METHOD: &str = "
use system.collections.array

enum Dir
    Up
    Down

    fn step(self, x int) int
        if x <= 0
            return 0
        return self.step(x - 1)

fn main()
    gpu var a = Array<int, 4>()
    forall i in 0..a.length()
        let d = Dir.Up
        a[i] = d.step(a[i])
";

/// The refusal of a call reaching recursion.
const RECURSION: Refusal = Refusal {
    code: "MER_TAR_002",
    marker: "a[i] = ",
    message: "recursion is not allowed in GPU code",
};

#[test]
fn a_kernel_calling_a_recursive_static_method_is_refused_at_the_call() {
    let refusal = assert_refused_at(RECURSIVE_STATIC_METHOD, "MER_TAR_002", "a[i] = P.norm");
    let free = assert_refused_at(RECURSIVE_FUNCTION, "MER_TAR_002", "a[i] = norm");
    assert_eq!(refusal.message, free.message);
    assert_eq!(refusal.help, free.help);
    assert_eq!(refusal.column, free.column);
}

#[test]
fn a_kernel_calling_a_recursive_enum_method_is_refused_at_the_call() {
    assert_each_refused(&[RECURSIVE_ENUM_METHOD], &RECURSION);
}

#[test]
fn recursion_through_a_function_and_a_method_is_refused_from_either() {
    let declarations = "
use system.collections.array

fn f(x int) int
    if x <= 0
        return 0
    return P.g(x - 1)

class P
    static fn g(x int) int
        return f(x)
";
    let from_function = format!(
        "{declarations}
fn main()
    gpu var a = Array<int, 4>()
    forall i in 0..a.length()
        a[i] = f(a[i])
"
    );
    let from_method = format!(
        "{declarations}
fn main()
    gpu var a = Array<int, 4>()
    forall i in 0..a.length()
        a[i] = P.g(a[i])
"
    );
    assert_each_refused(&[&from_function, &from_method], &RECURSION);
}

#[test]
fn recursion_several_calls_below_the_kernel_is_refused_at_its_call() {
    let program = "
use system.collections.array

class P
    static fn top(x int) int
        return P.middle(x)

    static fn middle(x int) int
        return down(x)

fn down(x int) int
    if x <= 0
        return 0
    return Q.back(x - 1)

class Q
    static fn back(x int) int
        return P.middle(x)

fn main()
    gpu var a = Array<int, 4>()
    forall i in 0..a.length()
        a[i] = P.top(a[i])
";
    assert_each_refused(&[program], &RECURSION);
}

const PRINTING_FUNCTION: &str = "
use system.collections.array

fn show(x int) int
    println(\"x\")
    return x

fn main()
    gpu var a = Array<int, 4>()
    forall i in 0..a.length()
        a[i] = show(a[i])
";

const PRINTING_STATIC_METHOD: &str = "
use system.collections.array

class P
    static fn show(x int) int
        println(\"x\")
        return x

fn main()
    gpu var a = Array<int, 4>()
    forall i in 0..a.length()
        a[i] = P.show(a[i])
";

#[test]
fn a_kernel_calling_a_printing_static_method_is_refused_at_the_call() {
    let expected = Refusal {
        code: "MER_TAR_008",
        marker: "a[i] = ",
        message: "Function calls host-only intrinsic which is not GPU-compatible",
    };
    assert_each_refused(&[PRINTING_FUNCTION, PRINTING_STATIC_METHOD], &expected);
}

#[test]
fn a_static_method_returning_a_string_is_refused_at_the_kernel_call() {
    let function = "
use system.collections.array

fn name(x int) String
    return \"x\"

fn main()
    gpu var a = Array<int, 4>()
    forall i in 0..a.length()
        let s = name(a[i])
        a[i] = 1
";
    let method = "
use system.collections.array

class P
    static fn name(x int) String
        return \"x\"

fn main()
    gpu var a = Array<int, 4>()
    forall i in 0..a.length()
        let s = P.name(a[i])
        a[i] = 1
";
    let free = assert_refused_at(function, "MER_TAR_008", "let s = name");
    assert_eq!(
        free.message,
        "Function 'name' returns 'String' which is not GPU-compatible"
    );
    let refusal = assert_refused_at(method, "MER_TAR_008", "let s = P.name");
    assert_eq!(
        refusal.message,
        "Function 'P.name' returns 'String' which is not GPU-compatible"
    );
}

#[test]
fn a_static_method_taking_an_array_is_refused_at_the_kernel_call() {
    let method = "
use system.collections.array

class H
    static fn sum(values [float; 3]) float
        return values[0]

fn main()
    gpu var dst = Array<float, 4>()
    forall i in 0..4
        dst[i] = H.sum([0.0, 0.0, 0.0])
";
    let refusal = assert_refused_at(method, "MER_TAR_008", "dst[i] = H.sum");
    assert_eq!(
        refusal.message,
        "Function 'H.sum' parameter 'values' has type '[float; 3]' which is not GPU-compatible"
    );
}

#[test]
fn a_static_method_is_judged_by_its_own_signature_not_a_function_of_its_name() {
    assert_type_checks(
        "
use system.collections.array

fn norm(x String) int
    return 0

class P
    static fn norm(x int) int
        return x * 2

fn main()
    gpu var a = Array<int, 4>()
    forall i in 0..a.length()
        a[i] = P.norm(a[i])
    let h = a
    println(f\"{h[1]} {norm('s')}\")
",
    );
}

#[test]
fn a_static_method_whose_helper_captures_a_binding_is_refused_at_the_kernel_call() {
    let method = "
use system.collections.array

class P
    static fn outer(x int) int
        let k = 3
        fn inner(y int) int
            return y + k
        return inner(x)

fn main()
    gpu var a = Array<int, 4>()
    forall i in 0..a.length()
        a[i] = P.outer(a[i])
";
    let refusal = assert_refused_at(method, "MER_TAR_002", "a[i] = P.outer");
    assert_eq!(
        refusal.message,
        "'P.outer' uses 'inner', which reads 'k' from the body declaring it, and device code \
         cannot call a function that captures a binding: the bindings of that body are not on \
         the device"
    );
    assert_eq!(
        refusal.help.as_deref(),
        Some("pass 'k' to 'inner' as a parameter, and hand it the value at the call")
    );
}

/// A static method declaring a helper that captures nothing, reached
/// through a function and another method.
const NESTED_HELPERS: &str = r#"
use system.collections.array

class P
    static fn outer(x int) int
        fn inner(y int) int
            return y + 1
        return inner(x) * 2

    static fn twice_outer(x int) int
        return P.outer(x) + add_one(x)

fn add_one(x int) int: x + 1

fn main()
    gpu var a = [1, 2, 3, 4]
    forall i in 0..a.length()
        a[i] = P.twice_outer(a[i])
    let h = a
    println(f"{h[0]} {h[3]}")
"#;

#[test]
fn a_static_method_declaring_a_helper_that_captures_nothing_builds() {
    assert_builds(NESTED_HELPERS);
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_static_method_declaring_a_helper_runs_on_the_device() {
    assert_gpu_runs_with_output(NESTED_HELPERS, "6 15");
}

/// A static method calling a function and an enum method, each giving
/// every element its own value.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_clean_static_method_runs_on_the_device() {
    assert_gpu_runs_with_output(
        r#"
use system.collections.array

enum Dir
    Up
    Down

    fn step(self, x int) int
        match self
            Dir.Up: return x + 1
            Dir.Down: return x - 1

fn scale(x int) int: x * 10

class P
    static fn norm(x int) int
        return scale(Dir.Up.step(x))

fn main()
    gpu var a = [1, 2, 3, 4]
    forall i in 0..a.length()
        a[i] = P.norm(a[i])
    let h = a
    println(f"{h[0]} {h[3]}")
"#,
        "20 50",
    );
}
