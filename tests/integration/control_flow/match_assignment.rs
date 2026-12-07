// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use crate::integration::utils::*;

#[test]
fn test_match_with_assignment_arms_should_compile() {
    let code = "
fn main()
    var i = 0
    var c = true
    match c
        true: i = i + 1
        false: c = false
    println('done')
";
    assert_runs(code);
}

#[test]
fn test_match_with_compound_assignment_should_compile() {
    let code = "
fn main()
    var i = 0
    var c = true
    match c
        true: i += 1
        false: c = false
    println('done')
";
    assert_runs(code);
}

#[test]
fn test_match_with_assignment_arms_reversed_should_compile() {
    let code = "
fn main()
    var i = 0
    var c = true
    match c
        true: c = false
        false: i = i + 1
    println('done')
";
    assert_runs(code);
}

#[test]
fn test_match_assignment_arms_order_independent() {
    let code1 = "
fn main()
    var i = 0
    var c = true
    match c
        true: i = i + 1
        false: c = false
";
    let code2 = "
fn main()
    var i = 0
    var c = true
    match c
        true: c = false
        false: i = i + 1
";
    assert_type_checks(code1);
    assert_type_checks(code2);
}

#[test]
fn test_match_genuinely_mismatched_value_arms_should_fail() {
    let code = "
fn main()
    var c = true
    let v = match c
        true: 1
        false: 'string'
";
    assert_compiler_error(code, "Match branch types mismatch");
}

#[test]
fn test_conditional_with_assignment_arms_should_compile() {
    let code = "
fn main()
    var i = 0
    var c = true
    let x = if c: (i = i + 1) else: (c = false)
    println('done')
";
    assert_runs(code);
}

#[test]
fn test_conditional_with_compound_assignment_should_compile() {
    let code = "
fn main()
    var i = 0
    var c = true
    let x = if c: (i += 1) else: (c = false)
    println('done')
";
    assert_runs(code);
}

#[test]
fn test_conditional_with_assignment_arms_reversed_should_compile() {
    let code = "
fn main()
    var i = 0
    var c = true
    let x = if c: (c = false) else: (i = i + 1)
    println('done')
";
    assert_runs(code);
}

#[test]
fn test_conditional_genuinely_mismatched_value_arms_should_fail() {
    let code = "
fn main()
    let x = if true: 1 else: 'string'
";
    assert_compiler_error(code, "Conditional branches must have the same type");
}

// Regression tests: mixed assignment + value arms must error (width mismatch)
#[test]
fn test_match_assignment_int_plus_string_value_errors() {
    let code = "
fn main()
    var a = 0
    let v = match true
        true: a = 1
        false: 'string'
";
    assert_compiler_error(code, "Match branch types mismatch");
}

#[test]
fn test_match_assignment_int_plus_string_value_reversed_errors() {
    let code = "
fn main()
    var a = 0
    let v = match true
        true: 'string'
        false: a = 1
";
    assert_compiler_error(code, "Match branch types mismatch");
}

#[test]
fn test_match_assignment_string_plus_int_value_errors() {
    let code = "
fn main()
    var s = 'hello'
    let v = match true
        true: s = 'world'
        false: 42
";
    assert_compiler_error(code, "Match branch types mismatch");
}

#[test]
fn test_match_assignment_string_plus_int_value_reversed_errors() {
    let code = "
fn main()
    var s = 'hello'
    let v = match true
        true: 42
        false: s = 'world'
";
    assert_compiler_error(code, "Match branch types mismatch");
}

#[test]
fn test_match_assignment_int_plus_void_runs() {
    let code = "
fn main()
    var a = 0
    match true
        true: a = 1
        false: println('x')
";
    assert_runs(code);
}

#[test]
fn test_match_assignment_plus_assignment_runs() {
    let code = "
fn main()
    var a = 0
    var b = 0
    match true
        true: a = 1
        false: b = 2
    println('done')
";
    assert_runs(code);
}

#[test]
fn test_conditional_assignment_int_plus_string_value_errors() {
    let code = "
fn main()
    var a = 0
    let x = if true: (a = 1) else: 'string'
";
    assert_compiler_error(code, "Conditional branches must have the same type");
}

#[test]
fn test_conditional_assignment_int_plus_string_value_reversed_errors() {
    let code = "
fn main()
    var a = 0
    let x = if true: 'string' else: (a = 1)
";
    assert_compiler_error(code, "Conditional branches must have the same type");
}

#[test]
fn test_conditional_assignment_int_plus_void_runs() {
    let code = "
fn main()
    var a = 0
    if true: (a = 1) else: println('x')
    println('done')
";
    assert_runs(code);
}

#[test]
fn test_conditional_assignment_int_plus_void_read_as_value_errors() {
    let code = "
fn main()
    var a = 0
    let x = if true: (a = 1) else: println('x')
    println('done')
";
    assert_compiler_error(code, "produces no value");
}

// Managed-type crossing matrix: highest-value coverage gap
#[test]
fn test_match_assignment_scalar_lhs_plus_list_value_errors() {
    let code = "
use system.collections.list

fn main()
    var i = 0
    let v = match true
        true: i = 1
        false: List([1, 2, 3])
";
    assert_compiler_error(code, "Match branch types mismatch");
}

#[test]
fn test_match_assignment_scalar_lhs_plus_list_value_reversed_errors() {
    let code = "
use system.collections.list

fn main()
    var i = 0
    let v = match true
        true: List([1, 2, 3])
        false: i = 1
";
    assert_compiler_error(code, "Match branch types mismatch");
}

#[test]
fn test_match_assignment_scalar_lhs_plus_map_value_errors() {
    let code = "
use system.collections.map

fn main()
    var i = 0
    let v = match true
        true: i = 1
        false: Map({'a': 1})
";
    assert_compiler_error(code, "Match branch types mismatch");
}

#[test]
fn test_match_assignment_scalar_lhs_plus_map_value_reversed_errors() {
    let code = "
use system.collections.map

fn main()
    var i = 0
    let v = match true
        true: Map({'a': 1})
        false: i = 1
";
    assert_compiler_error(code, "Match branch types mismatch");
}

#[test]
fn test_match_assignment_scalar_lhs_plus_set_value_errors() {
    let code = "
use system.collections.set

fn main()
    var i = 0
    let v = match true
        true: i = 1
        false: Set({1, 2, 3})
";
    assert_compiler_error(code, "Match branch types mismatch");
}

#[test]
fn test_match_assignment_scalar_lhs_plus_set_value_reversed_errors() {
    let code = "
use system.collections.set

fn main()
    var i = 0
    let v = match true
        true: Set({1, 2, 3})
        false: i = 1
";
    assert_compiler_error(code, "Match branch types mismatch");
}

#[test]
fn test_match_assignment_string_lhs_plus_list_value_errors() {
    let code = "
use system.collections.list

fn main()
    var s = 'hello'
    let v = match true
        true: s = 'world'
        false: List([1, 2, 3])
";
    assert_compiler_error(code, "Match branch types mismatch");
}

#[test]
fn test_match_assignment_string_lhs_plus_list_value_reversed_errors() {
    let code = "
use system.collections.list

fn main()
    var s = 'hello'
    let v = match true
        true: List([1, 2, 3])
        false: s = 'world'
";
    assert_compiler_error(code, "Match branch types mismatch");
}

#[test]
fn test_conditional_assignment_scalar_lhs_plus_list_value_errors() {
    let code = "
use system.collections.list

fn main()
    var i = 0
    let x = if true: (i = 1) else: List([1, 2, 3])
";
    assert_compiler_error(code, "Conditional branches must have the same type");
}

#[test]
fn test_conditional_assignment_scalar_lhs_plus_list_value_reversed_errors() {
    let code = "
use system.collections.list

fn main()
    var i = 0
    let x = if true: List([1, 2, 3]) else: (i = 1)
";
    assert_compiler_error(code, "Conditional branches must have the same type");
}

#[test]
fn test_match_with_guard_and_value_arm_errors() {
    let code = "
fn main()
    var i = 0
    let v = match 1
        x if x > 0: i = 1
        _: 'string'
";
    assert_compiler_error(code, "Match branch types mismatch");
}

#[test]
fn test_match_with_multi_pattern_and_value_arm_errors() {
    let code = "
fn main()
    var i = 0
    let v = match 1
        1 | 2: i = 1
        _: 'string'
";
    assert_compiler_error(code, "Match branch types mismatch");
}

#[test]
fn test_match_assignment_mutation_proves_execution() {
    let code = "
fn main()
    var x = 0
    match true
        true: x = 42
        false: x = 99
    println(f'{x}')
";
    assert_runs_with_output(code, "42");
}

#[test]
fn test_match_assignment_mutation_proves_execution_reversed() {
    let code = "
fn main()
    var x = 0
    match false
        true: x = 42
        false: x = 99
    println(f'{x}')
";
    assert_runs_with_output(code, "99");
}

#[test]
fn test_conditional_assignment_mutation_proves_execution() {
    let code = "
fn main()
    var x = 0
    if true:
        x = 42
    else:
        x = 99
    println(f'{x}')
";
    assert_runs_with_output(code, "42");
}

#[test]
fn test_conditional_assignment_mutation_proves_execution_reversed() {
    let code = "
fn main()
    var x = 0
    if false:
        x = 42
    else:
        x = 99
    println(f'{x}')
";
    assert_runs_with_output(code, "99");
}

#[test]
fn test_match_with_nested_match_and_value_arm_errors() {
    let code = "
fn main()
    var i = 0
    let v = match 1
        1: match 2
            2: 0
            _: 1
        _: 'string'
";
    assert_compiler_error(code, "Match branch types mismatch");
}

/// A block arm ending in an assignment yields no value, as the same arm
/// written on one line does, so arms ending in assignments of different types
/// agree.
#[test]
fn test_match_block_arms_ending_in_assignments_of_different_types_compile() {
    let code = "
fn f(x int) int
    var a = 0
    var b = false
    match x
        1
            a = 1
            a += 5
        _
            b = true
    a

fn g(n int) int
    var pc = 0
    var running = true
    while running
        match pc
            3
                running = false
            _
                pc += 1
    pc + n

fn main()
    println(f'{f(3)} {f(1)} {g(0)}')
";
    assert_runs_with_output(code, "0 6 3");
}

/// A block arm that yields a value still has to agree with the others.
#[test]
fn test_match_block_arm_yielding_a_mismatched_value_fails() {
    let code = "
fn f(x int) int
    let v = match x
        1
            let y = x + 1
            y
        _
            let z = x > 0
            z
    v

fn main()
    println(f'{f(1)}')
";
    assert_compiler_error(code, "Match branch types mismatch");
}

/// A match on an optional inside a loop, its block arms ending in assignments
/// of different types, runs.
#[test]
fn test_match_on_an_optional_in_a_loop_with_assignment_block_arms_runs() {
    let code = "
fn main()
    var run = 0
    var searching = true
    while searching
        match 'ab'.code_at(run)
            Some(_)
                run = run + 1
            None
                searching = false
    println(f'{run}')
";
    assert_runs_with_output(code, "2");
}

#[test]
fn match_read_as_a_value_whose_arm_ends_on_an_if_of_assignments_is_refused() {
    let code = "
use system.collections.list

fn main()
    var a = 0
    let xs = List(['p', 'q'])
    let s = match a
        1: xs[0]
        _:
            if a > 1
                a = 1
            else
                a = 2
    println(s)
";
    let refusal = assert_refused_at(code, "MER_TYP_002", "a = 1");
    assert!(
        refusal.message.contains("produces no value"),
        "{refusal:#?}"
    );
    assert!(
        refusal
            .help
            .as_deref()
            .is_some_and(|help| help.contains("after the assignment")),
        "{refusal:#?}"
    );
}

#[test]
fn match_ending_a_function_whose_arm_ends_on_an_if_of_assignments_is_refused() {
    let code = "
use system.collections.list

fn pick(x int, xs List<String>) String
    var a = x
    match a
        1: xs[0]
        _:
            if a > 1
                a = 1
            else
                a = 2

fn main()
    println(pick(0, List(['p', 'q'])))
";
    let refusal = assert_refused_at(code, "MER_TYP_002", "a = 1");
    assert!(
        refusal.message.contains("produces no value"),
        "{refusal:#?}"
    );
}

#[test]
fn match_read_as_a_value_refuses_the_one_branch_of_an_if_that_assigns() {
    let code = "
use system.collections.list

fn main()
    var a = 0
    let xs = List(['p', 'q'])
    let s = match a
        1: xs[0]
        _:
            if a > 1
                xs[1]
            else
                a = 2
    println(s)
";
    assert_refused_at(code, "MER_TYP_002", "a = 2");
}

#[test]
fn match_read_as_a_value_whose_arm_ends_on_an_if_of_values_runs() {
    let code = "
use system.collections.list

fn main()
    var a = 0
    let xs = List(['p', 'q'])
    let s = match a
        1: xs[0]
        _:
            if a > 1
                xs[1]
            else
                a = 2
                'r'
    println(s)
";
    assert_runs_with_output(code, "r");
}
