// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A `for` loop's binding is the element it iterates: `for row in G` binds
//! `row` to the place `G[i]`, and loops nest their places, so in
//! `for plane in G: for row in plane` the inner binding is `G[i][j]`.
//!
//! A constant is built anew wherever it is read, so a method that writes its
//! receiver, called on a binding whose place lies in a constant, writes a
//! copy nobody reads. It is refused once, as the same call written on the
//! constant's own path is, with a repair that copies the constant into a
//! `var` and loops over that. A loop that only reads a constant is accepted.

use crate::integration::utils::{assert_only_refusal, assert_runs_with_output};

const IMMUTABILITY: &str = "MER_TYP_042";

#[test]
fn sorting_the_rows_of_a_constant_through_a_loop_binding_is_refused_once() {
    let diagnostic = assert_only_refusal(
        IMMUTABILITY,
        "const G = [[3, 1], [2, 0]]\nfn main()\n    for row in G\n        row.sort()\n    println(f\"{G[0][0]}\")\n",
        "row.sort()",
        "'row.sort()' writes the constant 'G', which is built anew wherever it is read, so the write would never be seen",
    );
    assert_eq!(
        diagnostic.help.as_deref(),
        Some("copy the constant into a 'var' and loop over that: 'var value = G', then 'for row in value'")
    );
}

#[test]
fn a_nested_loop_over_a_constant_is_refused_at_the_inner_write() {
    let diagnostic = assert_only_refusal(
        IMMUTABILITY,
        "const G = [[[3, 1]], [[2, 0]]]\nfn main()\n    for plane in G\n        for row in plane\n            row.reverse()\n    println(f\"{G[0][0][0]}\")\n",
        "row.reverse()",
        "'row.reverse()' writes the constant 'G', which is built anew wherever it is read, so the write would never be seen",
    );
    assert_eq!(
        diagnostic.help.as_deref(),
        Some("copy the constant into a 'var' and loop over that: 'var value = G', then 'for plane in value'")
    );
}

#[test]
fn a_loop_over_a_path_into_a_constant_repairs_with_the_same_path() {
    let diagnostic = assert_only_refusal(
        IMMUTABILITY,
        "const G = [[[3, 1]], [[2, 0]]]\nfn main()\n    for row, i in G[1]\n        row.sort()\n    println(f\"{G[0][0][0]}\")\n",
        "row.sort()",
        "'row.sort()' writes the constant 'G', which is built anew wherever it is read, so the write would never be seen",
    );
    assert_eq!(
        diagnostic.help.as_deref(),
        Some("copy the constant into a 'var' and loop over that: 'var value = G', then 'for row, i in value[1]'")
    );
}

#[test]
fn a_loop_that_only_reads_a_constant_is_accepted() {
    assert_runs_with_output(
        "const G = [[3, 1], [2, 0]]\nfn main()\n    var total = 0\n    for row in G\n        total += row.length() + row[0]\n    println(f\"{total} {G[0][0]}\")\n",
        "9 3",
    );
}
