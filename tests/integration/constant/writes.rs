// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A constant is built anew wherever it is read, so a write to it would
//! land in a copy nobody reads. A method that writes its receiver, called on
//! a constant or on a path into one, and an assignment into one, are each
//! refused once, naming the constant, with a repair that copies it into a
//! `var` first. Methods that only read a constant are accepted.

use crate::integration::utils::{
    assert_only_refusal, assert_project_compiler_error, assert_runs_with_output,
};

const IMMUTABILITY: &str = "MER_TYP_042";

#[test]
fn sorting_a_constant_is_refused_with_a_copy_into_a_var() {
    let diagnostic = assert_only_refusal(
        IMMUTABILITY,
        "const T = [3, 1, 2]\nfn main()\n    T.sort()\n    println(f\"{T[0]}\")\n",
        "T.sort()",
        "'T.sort()' writes the constant 'T', which is built anew wherever it is read, so the write would never be seen",
    );
    assert_eq!(
        diagnostic.help.as_deref(),
        Some("copy the constant into a 'var' and write that: 'var value = T', then 'value.sort()'")
    );
}

#[test]
fn reversing_a_constant_is_refused() {
    assert_only_refusal(
        IMMUTABILITY,
        "const T = [3, 1, 2]\nfn main()\n    T.reverse()\n    println(f\"{T[0]}\")\n",
        "T.reverse()",
        "'T.reverse()' writes the constant 'T', which is built anew wherever it is read, so the write would never be seen",
    );
}

#[test]
fn a_writing_method_with_arguments_names_them_in_the_repair() {
    let diagnostic = assert_only_refusal(
        IMMUTABILITY,
        "const T = [3, 1, 2]\nfn main()\n    T.set(0, 9)\n    println(f\"{T[0]}\")\n",
        "T.set(0, 9)",
        "'T.set(0, 9)' writes the constant 'T', which is built anew wherever it is read, so the write would never be seen",
    );
    assert_eq!(
        diagnostic.help.as_deref(),
        Some("copy the constant into a 'var' and write that: 'var value = T', then 'value.set(0, 9)'")
    );
}

#[test]
fn sorting_a_row_of_a_constant_is_refused() {
    let diagnostic = assert_only_refusal(
        IMMUTABILITY,
        "const G = [[3, 1], [2, 0]]\nfn main()\n    G[0].sort()\n    println(f\"{G[0][0]}\")\n",
        "G[0].sort()",
        "'G[0].sort()' writes the constant 'G', which is built anew wherever it is read, so the write would never be seen",
    );
    assert_eq!(
        diagnostic.help.as_deref(),
        Some("copy the constant into a 'var' and write that: 'var value = G', then 'value[0].sort()'")
    );
}

#[test]
fn sorting_an_array_held_in_a_constant_tuple_is_refused() {
    assert_only_refusal(
        IMMUTABILITY,
        "const P = ([3, 1, 2], 1)\nfn main()\n    P.0.sort()\n    println(f\"{P.1}\")\n",
        "P.0.sort()",
        "'P.0.sort()' writes the constant 'P', which is built anew wherever it is read, so the write would never be seen",
    );
}

#[test]
fn sorting_a_constant_declared_in_the_function_is_refused() {
    assert_only_refusal(
        IMMUTABILITY,
        "fn main()\n    const L = [5, 4]\n    L.sort()\n    println(f\"{L[0]}\")\n",
        "L.sort()",
        "'L.sort()' writes the constant 'L', which is built anew wherever it is read, so the write would never be seen",
    );
}

#[test]
fn assigning_an_element_of_a_constant_is_refused_with_a_copy_into_a_var() {
    let diagnostic = assert_only_refusal(
        IMMUTABILITY,
        "const T = [3, 1, 2]\nfn main()\n    T[0] = 1\n    println(f\"{T[0]}\")\n",
        "T[0] = 1",
        "Cannot assign to 'T[0]': 'T' is a constant, built anew wherever it is read, so the write would never be seen",
    );
    assert_eq!(
        diagnostic.help.as_deref(),
        Some("copy the constant into a 'var' and write that: 'var value = T', then 'value[0] = …'")
    );
}

#[test]
fn a_compound_assignment_to_an_element_of_a_constant_is_refused() {
    assert_only_refusal(
        IMMUTABILITY,
        "const T = [3, 1, 2]\nfn main()\n    T[1] += 1\n    println(f\"{T[0]}\")\n",
        "T[1] += 1",
        "Cannot assign to 'T[1]': 'T' is a constant, built anew wherever it is read, so the write would never be seen",
    );
}

#[test]
fn assigning_a_slot_of_a_constant_tuple_is_refused_once() {
    assert_only_refusal(
        IMMUTABILITY,
        "const P = (3, 1)\nfn main()\n    P.0 = 4\n    println(f\"{P.0}\")\n",
        "P.0 = 4",
        "Cannot assign to 'P.0': 'P' is a constant, built anew wherever it is read, so the write would never be seen",
    );
}

#[test]
fn the_repair_for_a_written_constant_compiles_and_leaves_the_constant_as_declared() {
    assert_runs_with_output(
        "const T = [3, 1, 2]\nconst G = [[3, 1], [2, 0]]\nfn main()\n    var value = T\n    value.sort()\n    value[2] = 7\n    var rows = G\n    rows[0].sort()\n    println(f\"{value[0]} {value[2]} {T[0]} {rows[0][0]} {G[0][0]}\")\n",
        "1 7 3 1 3",
    );
}

#[test]
fn reading_methods_on_a_constant_are_accepted() {
    assert_runs_with_output(
        "const T = [3, 1, 2]\nfn main()\n    let first = T.element_at(0)\n    println(f\"{T.length()} {first} {T == [3, 1, 2]} {T.contains(1)} {T.sum()} {T.reversed()[0]} {T.map(fn(x int) int: x * 2)[0]} {T.clone()[0]}\")\n",
        "3 3 true true Some(6) 2 6 3",
    );
}

const SORTED_T: &str = "'T.sort()' writes the constant 'T', which is built anew wherever it is read, so the write would never be seen";

#[test]
fn sorting_an_imported_constant_is_refused_in_the_importing_file() {
    let files = [
        ("main.mi", "use local.table.{T}\nfn main()\n    T.sort()\n"),
        ("table.mi", "public const T = [3, 1, 2]\n"),
    ];
    assert_project_compiler_error(&files, SORTED_T);
    assert_project_compiler_error(&files, "main.mi:3:5");
}

#[test]
fn a_module_sorting_its_own_constant_is_refused_in_that_module() {
    let files = [
        ("main.mi", "use local.table.{bad}\nfn main()\n    bad()\n"),
        (
            "table.mi",
            "public const T = [3, 1, 2]\npublic fn bad()\n    T.sort()\n",
        ),
    ];
    assert_project_compiler_error(&files, SORTED_T);
    assert_project_compiler_error(&files, "table.mi:3:5");
}

#[test]
fn sorting_a_constant_inside_a_closure_is_refused_once_as_a_constant_write() {
    assert_only_refusal(
        IMMUTABILITY,
        "const T = [3, 1, 2]\nfn main()\n    let f = fn(): T.sort()\n    f()\n",
        "T.sort()",
        SORTED_T,
    );
}

#[test]
fn sorting_a_constant_in_a_method_and_a_generic_function_is_refused() {
    assert_only_refusal(
        IMMUTABILITY,
        "const T = [3, 1, 2]\nclass Box\n    var n int\n    fn touch()\n        T.sort()\nfn main()\n    Box(n: 1).touch()\n",
        "T.sort()",
        SORTED_T,
    );
    assert_only_refusal(
        IMMUTABILITY,
        "const T = [3, 1, 2]\nfn pass<U>(u U) U\n    T.sort()\n    return u\nfn main()\n    println(f\"{pass(1)} {pass(2.0)}\")\n",
        "T.sort()",
        SORTED_T,
    );
}

#[test]
fn a_copy_of_a_constant_bound_by_let_or_cloned_may_be_written() {
    assert_runs_with_output(
        "const T = [3, 1, 2]\nfn main()\n    let x = T\n    x.sort()\n    var y = T.clone()\n    y.reverse()\n    println(f\"{x[0]} {y[0]} {T[0]}\")\n",
        "1 2 3",
    );
}
