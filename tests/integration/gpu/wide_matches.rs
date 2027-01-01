// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A `match` of hundreds of arms in a kernel runs on the device as on the
//! host. A device compiler bounds how deep blocks may nest (Metal refuses a
//! shader nested past 256 levels when the pipeline is created, naga a module
//! nested past 127), so the arms may not nest one level per arm: the depth
//! the kernel's blocks reach stays near the logarithm of the arm count. Nor
//! may a run of tests each reached when the one before it fails, as guarded
//! arms and an `else if` chain are, nest one level per test.

use super::device::assert_gpu_runs_with_output;
use super::headless_runner::{build_bundle, manifest_path};
use super::helpers::{assert_gpu_wgsl_valid, compile_to_wgsl};
use crate::integration::utils::assert_compiler_error;

/// The threads a program runs, one array element each.
const THREADS: usize = 4;

/// The deepest any kernel here may nest its blocks: far below the 256 a
/// device compiler accepts, and far below the arm counts, so a chain that
/// nests once per arm fails it.
const DEPTH_BOUND: usize = 32;

/// The variant thread `i` takes in a `Tile` of `count` variants: the first,
/// the second, the middle and the last.
fn variant_of(i: usize, count: usize) -> usize {
    [0, 1, count / 2, count - 1][i]
}

/// The value the arm of variant `k` stores.
fn value_of(k: usize) -> usize {
    k * 3 + 1
}

/// `Tile`, an enum of `count` payload-free variants, and `tile_of`, which
/// gives thread `i` the variant [`variant_of`] names.
fn tile_declarations(count: usize) -> String {
    let variants: String = (0..count).map(|k| format!("    V{k}\n")).collect();
    let [a, b, c] = [1, 2, 3].map(|i| variant_of(i, count));
    format!(
        "enum Tile
{variants}
fn tile_of(i int) Tile
    Tile.V{a} if i == 1 else (Tile.V{b} if i == 2 else (Tile.V{c} if i == 3 else Tile.V0))
"
    )
}

/// The `match` on `t` with one arm per variant of a `Tile` of `count`
/// variants, each storing its value into `{array}[i]`, indented `indent`.
fn tile_arms(count: usize, array: &str, indent: &str) -> String {
    let arms: String = (0..count)
        .map(|k| format!("{indent}    Tile.V{k}: {array}[i] = {}\n", value_of(k)))
        .collect();
    format!("{indent}match t\n{arms}")
}

/// The four stored elements of `array`, as an f-string prints them.
fn printed(array: &str) -> String {
    (0..THREADS)
        .map(|k| format!("{{{array}[{k}]}}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// A program that matches each thread's `Tile` against `count` arms, once
/// in a host loop and once in a kernel, and prints both arrays.
fn wide_enum_match(count: usize) -> String {
    format!(
        "
use system.collections.array

{tiles}
fn main()
    var cpu = Array<int, {THREADS}>()
    for i in 0..{THREADS}
        let t = tile_of(i)
{host_arms}    println(f\"{cpu}\")
    gpu var out = Array<int, {THREADS}>()
    gpu forall i in 0..{THREADS}
        let t = tile_of(i)
{kernel_arms}    let host = out
    println(f\"{host}\")
",
        tiles = tile_declarations(count),
        host_arms = tile_arms(count, "cpu", "        "),
        kernel_arms = tile_arms(count, "out", "        "),
        cpu = printed("cpu"),
        host = printed("host"),
    )
}

/// The line each array prints for `count` enum arms: the values of the
/// four variants, from the host, then from the kernel.
fn expected_output(count: usize) -> String {
    let values = (0..THREADS).map(|i| value_of(variant_of(i, count)) as i64);
    twice(values)
}

/// `values` on one line, printed by the host and then by the kernel.
fn twice(values: impl Iterator<Item = i64>) -> String {
    let line = values.map(|v| v.to_string()).collect::<Vec<_>>().join(" ");
    format!("{line}\n{line}")
}

/// A program printing `score(n)` for each of `numbers`, on the host and
/// in a kernel; `score` is the function `helper` declares.
fn scored_on_both(helper: &str, numbers: [i64; THREADS]) -> String {
    let [a, b, c, d] = numbers;
    format!(
        "
use system.collections.array

{helper}

fn number_of(i int) int
    {b} if i == 1 else ({c} if i == 2 else ({d} if i == 3 else {a}))

fn main()
    var cpu = Array<int, {THREADS}>()
    for i in 0..{THREADS}
        cpu[i] = score(number_of(i))
    println(f\"{cpu}\")
    gpu var out = Array<int, {THREADS}>()
    gpu forall i in 0..{THREADS}
        out[i] = score(number_of(i))
    let host = out
    println(f\"{host}\")
",
        cpu = printed("cpu"),
        host = printed("host"),
    )
}

/// The numbers the literal matches score: one below every arm, the second
/// arm, the middle one, and one past every arm.
fn literal_numbers(count: usize) -> [i64; THREADS] {
    [-1, 1, (count / 2) as i64, count as i64 + 5]
}

/// `score`, matching `n` against `count` literal arms in expression
/// position, the numbers no arm names taking the `_` arm's 0.
fn literal_score(count: usize) -> String {
    let arms: String = (0..count)
        .map(|k| format!("        {k}: {}\n", value_of(k)))
        .collect();
    format!("fn score(n int) int\n    match n\n{arms}        _: 0")
}

/// What [`literal_score`] gives `n`.
fn literal_value(n: i64, count: usize) -> i64 {
    if (0..count as i64).contains(&n) {
        n * 3 + 1
    } else {
        0
    }
}

/// What the arm [`looping_score`]'s two ends share adds.
const SHARED_ENDS: i64 = 1000;
/// The number of [`looping_score`]'s guarded arm.
const GUARDED: i64 = 7;
/// The number of the [`looping_score`] arm that leaves the loop.
const LEAVING: i64 = 150;

/// `score`, adding up a 300-arm match over `n + j` for three passes of a
/// loop: `0 | 299` is one arm, `7` is taken only for `n` past 100 (else the
/// `_` arm adds 1), and `150` leaves the loop.
fn looping_score() -> String {
    let arms: String = (1..299)
        .filter(|&k| k != GUARDED && k != LEAVING)
        .map(|k| format!("            {k}: total = total + {k}\n"))
        .collect();
    format!(
        "fn score(n int) int
    var total = 0
    for j in 0..3
        match n + j
            0 | 299: total = total + {SHARED_ENDS}
            {GUARDED} if n > 100: total = total + 7000
            {LEAVING}: break
{arms}            _: total = total + 1
    total"
    )
}

/// What [`looping_score`] gives `n`.
fn looping_value(n: i64) -> i64 {
    let mut total = 0;
    for m in n..n + 3 {
        total += match m {
            0 | 299 => SHARED_ENDS,
            GUARDED if n > 100 => 7000,
            LEAVING => break,
            1..=298 if m != GUARDED => m,
            _ => 1,
        };
    }
    total
}

/// The numbers [`looping_score`] scores: the shared low end, the guarded
/// arm failing its guard, a loop left on its third pass, the shared high
/// end.
const LOOPING_NUMBERS: [i64; THREADS] = [0, 5, 148, 297];

/// `score`, matching `n` against `count` arms that each bind it as `m` and
/// take it where `guard` of the arm's number holds, the numbers no guard
/// holds for taking the `_` arm's 0. The functions `helpers` declares
/// precede it.
fn guarded_score(count: usize, guard: impl Fn(usize) -> String, helpers: &str) -> String {
    let arms: String = (0..count)
        .map(|k| format!("        m if {}: {}\n", guard(k), value_of(k)))
        .collect();
    format!("{helpers}fn score(n int) int\n    match n\n{arms}        _: 0")
}

/// The guard taking only the number `k`, by equality.
fn equal_to(k: usize) -> String {
    format!("m == {k}")
}

/// `same`, the function [`calling_guard`] calls.
const SAME: &str = "fn same(a int, b int) bool\n    a == b\n\n";

/// The guard taking only the number `k`, by calling [`SAME`].
fn calling_guard(k: usize) -> String {
    format!("same(m, {k})")
}

/// The guard taking only the number `k`, by two conditions joined by `and`.
fn two_condition_guard(k: usize) -> String {
    format!("m >= {k} and m <= {k}")
}

/// `score` as [`literal_score`] gives it, but each arm whose number is a
/// multiple of three is a binding guarded by [`equal_to`], between runs of
/// two literal arms.
fn mixed_score(count: usize) -> String {
    let arms: String = (0..count)
        .map(|k| {
            let pattern = if k % 3 == 0 {
                format!("m if {}", equal_to(k))
            } else {
                k.to_string()
            };
            format!("        {pattern}: {}\n", value_of(k))
        })
        .collect();
    format!("fn score(n int) int\n    match n\n{arms}        _: 0")
}

/// The number of the [`guarded_looping_score`] arm that goes on to the next
/// pass.
const SKIPPED: i64 = 7;

/// `score`, adding up a match of `count` guarded arms over `n + j` for three
/// passes of a loop, each pass adding [`SHARED_ENDS`] after the match: the
/// arm of [`SKIPPED`] goes on to the next pass, the arm of [`LEAVING`]
/// leaves the loop, and a number no guard holds for adds 1.
fn guarded_looping_score(count: usize) -> String {
    let arms: String = (0..count as i64)
        .filter(|&k| k != SKIPPED && k != LEAVING)
        .map(|k| format!("            m if m == {k}: total = total + {k}\n"))
        .collect();
    format!(
        "fn score(n int) int
    var total = 0
    for j in 0..3
        match n + j
            m if m == {SKIPPED}: continue
            m if m == {LEAVING}: break
{arms}            _: total = total + 1
        total = total + {SHARED_ENDS}
    total"
    )
}

/// What [`guarded_looping_score`] of `count` arms gives `n`.
fn guarded_looping_value(n: i64, count: usize) -> i64 {
    let mut total = 0;
    for m in n..n + 3 {
        if m == SKIPPED {
            continue;
        }
        if m == LEAVING {
            break;
        }
        total += if (0..count as i64).contains(&m) { m } else { 1 };
        total += SHARED_ENDS;
    }
    total
}

/// The numbers [`guarded_looping_score`] scores: three arms, a pass going
/// on to the next, a loop left on its third pass, and the `_` arm on the
/// last pass.
const GUARDED_LOOPING_NUMBERS: [i64; THREADS] = [0, 5, 148, 298];

/// The length of an `else if` chain the parser accepts in a function, near
/// the deepest it accepts.
const ACCEPTED_CHAIN: usize = 240;

/// The length of an `else if` chain past the parser's recursion limit.
const REFUSED_CHAIN: usize = 300;

/// `score`, testing `n` against `count` numbers in one `if` / `else if`
/// chain written in source, each branch setting its value, or returning it
/// when `returns` is set; a number no test holds for scores 0.
fn else_if_score(count: usize, returns: bool) -> String {
    let tests: String = (0..count)
        .map(|k| {
            let keyword = if k == 0 { "if" } else { "else if" };
            let value = value_of(k);
            let action = if returns {
                format!("return {value}")
            } else {
                format!("s = {value}")
            };
            format!("    {keyword} n == {k}\n        {action}\n")
        })
        .collect();
    if returns {
        format!("fn score(n int) int\n{tests}    0")
    } else {
        format!("fn score(n int) int\n    var s = 0\n{tests}    s")
    }
}

/// What the arm of [`nested_guarded_score`] whose inner match takes no arm
/// adds.
const INNER_DEFAULT: i64 = 500;

/// What [`nested_guarded_score`] gives a number no outer arm takes.
const OUTER_DEFAULT: i64 = 7;

/// `score`, matching `n` against `count` guarded arms, each matching
/// `n + 1` against `count` guarded arms of its own (adding the number, or
/// [`INNER_DEFAULT`] when none takes it) and then adding [`SHARED_ENDS`];
/// a number no outer arm takes scores [`OUTER_DEFAULT`].
fn nested_guarded_score(count: usize) -> String {
    let inner: String = (0..count)
        .map(|k| format!("                m if m == {k}: s = s + {k}\n"))
        .collect();
    let outer: String = (0..count)
        .map(|k| {
            format!(
                "        m if m == {k}
            match n + 1
{inner}                _: s = s + {INNER_DEFAULT}
            s = s + {SHARED_ENDS}
"
            )
        })
        .collect();
    format!("fn score(n int) int\n    var s = 0\n    match n\n{outer}        _: s = {OUTER_DEFAULT}\n    s")
}

/// What [`nested_guarded_score`] of `count` arms gives `n`.
fn nested_guarded_value(n: i64, count: usize) -> i64 {
    let arms = 0..count as i64;
    if !arms.contains(&n) {
        return OUTER_DEFAULT;
    }
    let inner = if arms.contains(&(n + 1)) {
        n + 1
    } else {
        INNER_DEFAULT
    };
    inner + SHARED_ENDS
}

/// What a thread of [`returning_kernel`] stores when no test of its chain
/// holds.
const PAST_THE_CHAIN: i64 = 99;

/// A `gpu fn` run by [`THREADS`] threads, each testing six times its index
/// against `count` numbers in an `else if` chain written in the kernel and
/// storing the value of the first that holds before returning at once, or
/// [`PAST_THE_CHAIN`] after the chain; the program prints what they store.
fn returning_kernel(count: usize) -> String {
    let tests: String = (0..count)
        .map(|k| {
            let keyword = if k == 0 { "if" } else { "else if" };
            format!(
                "    {keyword} i * 6 == {k}\n        dst[i] = {}\n        return\n",
                value_of(k)
            )
        })
        .collect();
    format!(
        "
use system.collections.array

gpu fn fill(dst out Array<int, {THREADS}>)
    let i = kernel.global_idx.x
{tests}    dst[i] = {PAST_THE_CHAIN}

fn main()
    gpu var out = Array<int, {THREADS}>()
    fill(out out).launch(Dim3(1, 1, 1), Dim3({THREADS}, 1, 1))
    let host = out
    println(f\"{host}\")
",
        host = printed("host"),
    )
}

/// What [`returning_kernel`] of `count` tests prints.
fn returning_kernel_output(count: usize) -> String {
    (0..THREADS)
        .map(|i| {
            let number = i * 6;
            if number < count {
                value_of(number) as i64
            } else {
                PAST_THE_CHAIN
            }
            .to_string()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// How deep the blocks of `block` nest, counting `block` itself.
fn block_depth(block: &naga::Block) -> usize {
    1 + block.iter().map(statement_depth).max().unwrap_or(0)
}

/// How deep the blocks a statement holds nest: an `if`, a `switch` or a
/// loop opens a block per branch, case or body, and an `else if` is an `if`
/// inside the `else` block, one level deeper, as a device compiler reads it.
fn statement_depth(statement: &naga::Statement) -> usize {
    match statement {
        naga::Statement::Block(block) => block_depth(block),
        naga::Statement::If { accept, reject, .. } => block_depth(accept).max(block_depth(reject)),
        naga::Statement::Switch { cases, .. } => {
            1 + cases
                .iter()
                .map(|case| block_depth(&case.body))
                .max()
                .unwrap_or(0)
        }
        naga::Statement::Loop {
            body, continuing, ..
        } => block_depth(body).max(block_depth(continuing)),
        _ => 0,
    }
}

/// The deepest any function or entry point of the WGSL module `wgsl`
/// nests its blocks.
fn nesting_depth(wgsl: &str) -> usize {
    let module = naga::front::wgsl::parse_str(wgsl)
        .unwrap_or_else(|err| panic!("naga parse failed: {}", err.emit_to_string(wgsl)));
    let functions = module.functions.iter().map(|(_, function)| &function.body);
    let entries = module.entry_points.iter().map(|entry| &entry.function.body);
    functions.chain(entries).map(block_depth).max().unwrap_or(0)
}

/// The kernel of `source` is valid WGSL whose blocks nest no deeper than
/// [`DEPTH_BOUND`].
fn assert_kernel_nests_shallowly(source: &str) {
    assert_gpu_wgsl_valid(source);
    let wgsl = compile_to_wgsl(source);
    let depth = nesting_depth(&wgsl);
    assert!(
        depth <= DEPTH_BOUND,
        "the kernel nests {depth} levels deep, past {DEPTH_BOUND}"
    );
}

/// Every WGSL module in the manifest `value` (or anything it holds) carries.
fn manifest_modules(value: &serde_json::Value) -> Vec<&str> {
    match value {
        serde_json::Value::Object(fields) => fields
            .iter()
            .flat_map(|(key, field)| match (key.as_str(), field.as_str()) {
                ("wgsl", Some(module)) => vec![module],
                _ => manifest_modules(field),
            })
            .collect(),
        serde_json::Value::Array(items) => items.iter().flat_map(manifest_modules).collect(),
        _ => Vec::new(),
    }
}

/// The web bundle of `source` embeds kernels whose blocks nest no deeper
/// than [`DEPTH_BOUND`].
fn assert_bundle_nests_shallowly(source: &str) {
    let bundle = build_bundle(source);
    let text = std::fs::read_to_string(manifest_path(&bundle)).expect("the bundle's manifest");
    let manifest: serde_json::Value = serde_json::from_str(&text).expect("a JSON manifest");
    let modules = manifest_modules(&manifest);
    assert!(
        !modules.is_empty(),
        "the manifest carries no kernel: {text}"
    );
    for module in modules {
        let depth = nesting_depth(module);
        assert!(
            depth <= DEPTH_BOUND,
            "the web kernel nests {depth} levels deep, past {DEPTH_BOUND}"
        );
    }
}

/// The web target embeds the same kernel in its bundle, nested as
/// shallowly.
#[test]
fn a_match_of_1000_enum_arms_nests_shallowly_in_a_web_bundle() {
    assert_bundle_nests_shallowly(&wide_enum_match(1000));
}

#[test]
fn a_match_of_300_enum_arms_nests_shallowly_in_a_kernel() {
    assert_kernel_nests_shallowly(&wide_enum_match(300));
}

#[test]
fn a_match_of_1000_enum_arms_nests_shallowly_in_a_kernel() {
    assert_kernel_nests_shallowly(&wide_enum_match(1000));
}

#[test]
fn a_match_of_1000_literal_arms_nests_shallowly_in_a_called_function() {
    assert_kernel_nests_shallowly(&scored_on_both(&literal_score(1000), literal_numbers(1000)));
}

#[test]
fn a_wide_match_with_a_guard_and_a_loop_exit_nests_shallowly() {
    assert_kernel_nests_shallowly(&scored_on_both(&looping_score(), LOOPING_NUMBERS));
}

#[test]
fn a_match_of_300_enum_arms_runs_in_a_kernel_as_on_the_host() {
    assert_gpu_runs_with_output(&wide_enum_match(300), &expected_output(300));
}

#[test]
fn a_match_of_1000_enum_arms_runs_in_a_kernel_as_on_the_host() {
    assert_gpu_runs_with_output(&wide_enum_match(1000), &expected_output(1000));
}

/// A number below every arm and one past every arm both take the `_` arm.
#[test]
fn a_match_of_1000_literal_arms_runs_in_a_called_function_as_on_the_host() {
    let numbers = literal_numbers(1000);
    assert_gpu_runs_with_output(
        &scored_on_both(&literal_score(1000), numbers),
        &twice(numbers.into_iter().map(|n| literal_value(n, 1000))),
    );
}

#[test]
fn a_wide_match_with_a_guard_and_a_loop_exit_runs_in_a_kernel_as_on_the_host() {
    assert_gpu_runs_with_output(
        &scored_on_both(&looping_score(), LOOPING_NUMBERS),
        &twice(LOOPING_NUMBERS.into_iter().map(looping_value)),
    );
}

/// A match of guarded arms tests each arm only when the one before fails,
/// so each test sits in the `else` of the last unless the tests follow one
/// another.
#[test]
fn a_match_of_300_guarded_arms_nests_shallowly_in_a_called_function() {
    let score = guarded_score(300, equal_to, "");
    assert_kernel_nests_shallowly(&scored_on_both(&score, literal_numbers(300)));
}

#[test]
fn a_match_of_1000_guarded_arms_nests_shallowly_in_a_called_function() {
    let score = guarded_score(1000, equal_to, "");
    assert_kernel_nests_shallowly(&scored_on_both(&score, literal_numbers(1000)));
}

#[test]
fn a_match_of_1000_guarded_arms_nests_shallowly_in_a_web_bundle() {
    let score = guarded_score(1000, equal_to, "");
    assert_bundle_nests_shallowly(&scored_on_both(&score, literal_numbers(1000)));
}

#[test]
fn guarded_arms_between_literal_arms_nest_shallowly() {
    assert_kernel_nests_shallowly(&scored_on_both(&mixed_score(300), literal_numbers(300)));
}

#[test]
fn guarded_arms_leaving_a_loop_nest_shallowly() {
    assert_kernel_nests_shallowly(&scored_on_both(
        &guarded_looping_score(300),
        GUARDED_LOOPING_NUMBERS,
    ));
}

#[test]
fn guards_calling_a_function_nest_shallowly() {
    let score = guarded_score(300, calling_guard, SAME);
    assert_kernel_nests_shallowly(&scored_on_both(&score, literal_numbers(300)));
}

#[test]
fn guards_of_two_conditions_nest_shallowly() {
    let score = guarded_score(300, two_condition_guard, "");
    assert_kernel_nests_shallowly(&scored_on_both(&score, literal_numbers(300)));
}

#[test]
fn an_else_if_chain_as_long_as_the_parser_accepts_nests_shallowly() {
    for returns in [false, true] {
        let score = else_if_score(ACCEPTED_CHAIN, returns);
        assert_kernel_nests_shallowly(&scored_on_both(&score, literal_numbers(ACCEPTED_CHAIN)));
    }
}

/// The parser refuses a chain nested past its recursion limit in a program
/// that runs it in a kernel, as in one that runs it on the host only.
#[test]
fn an_else_if_chain_past_the_parser_limit_is_refused() {
    let score = else_if_score(REFUSED_CHAIN, false);
    assert_compiler_error(
        &scored_on_both(&score, literal_numbers(REFUSED_CHAIN)),
        "Recursion Limit Exceeded",
    );
}

/// A number below every arm and one past every arm both take the `_` arm.
#[test]
fn a_match_of_300_guarded_arms_runs_in_a_called_function_as_on_the_host() {
    let numbers = literal_numbers(300);
    assert_gpu_runs_with_output(
        &scored_on_both(&guarded_score(300, equal_to, ""), numbers),
        &twice(numbers.into_iter().map(|n| literal_value(n, 300))),
    );
}

#[test]
fn a_match_of_1000_guarded_arms_runs_in_a_called_function_as_on_the_host() {
    let numbers = literal_numbers(1000);
    assert_gpu_runs_with_output(
        &scored_on_both(&guarded_score(1000, equal_to, ""), numbers),
        &twice(numbers.into_iter().map(|n| literal_value(n, 1000))),
    );
}

#[test]
fn guarded_arms_between_literal_arms_run_as_on_the_host() {
    let numbers = literal_numbers(300);
    assert_gpu_runs_with_output(
        &scored_on_both(&mixed_score(300), numbers),
        &twice(numbers.into_iter().map(|n| literal_value(n, 300))),
    );
}

#[test]
fn guarded_arms_leaving_a_loop_run_as_on_the_host() {
    assert_gpu_runs_with_output(
        &scored_on_both(&guarded_looping_score(300), GUARDED_LOOPING_NUMBERS),
        &twice(
            GUARDED_LOOPING_NUMBERS
                .into_iter()
                .map(|n| guarded_looping_value(n, 300)),
        ),
    );
}

#[test]
fn guards_calling_a_function_run_as_on_the_host() {
    let numbers = literal_numbers(300);
    assert_gpu_runs_with_output(
        &scored_on_both(&guarded_score(300, calling_guard, SAME), numbers),
        &twice(numbers.into_iter().map(|n| literal_value(n, 300))),
    );
}

#[test]
fn guards_of_two_conditions_run_as_on_the_host() {
    let numbers = literal_numbers(300);
    assert_gpu_runs_with_output(
        &scored_on_both(&guarded_score(300, two_condition_guard, ""), numbers),
        &twice(numbers.into_iter().map(|n| literal_value(n, 300))),
    );
}

#[test]
fn an_else_if_chain_as_long_as_the_parser_accepts_runs_as_on_the_host() {
    let numbers = literal_numbers(ACCEPTED_CHAIN);
    for returns in [false, true] {
        assert_gpu_runs_with_output(
            &scored_on_both(&else_if_score(ACCEPTED_CHAIN, returns), numbers),
            &twice(
                numbers
                    .into_iter()
                    .map(|n| literal_value(n, ACCEPTED_CHAIN)),
            ),
        );
    }
}

/// Each arm of a flattened chain holds a chain of its own, flattened with
/// its own flag.
#[test]
fn a_guarded_arm_holding_another_guarded_match_nests_shallowly() {
    let numbers = [0, 5, 19, 40];
    assert_kernel_nests_shallowly(&scored_on_both(&nested_guarded_score(20), numbers));
}

#[test]
fn a_guarded_arm_holding_another_guarded_match_runs_as_on_the_host() {
    let numbers = [0, 5, 19, 40];
    assert_gpu_runs_with_output(
        &scored_on_both(&nested_guarded_score(20), numbers),
        &twice(numbers.into_iter().map(|n| nested_guarded_value(n, 20))),
    );
}

/// A thread whose test holds returns from the kernel, and one past the
/// chain goes on to the store after it.
#[test]
fn an_else_if_chain_returning_from_a_kernel_nests_shallowly() {
    assert_kernel_nests_shallowly(&returning_kernel(ACCEPTED_CHAIN));
}

#[test]
fn an_else_if_chain_returning_from_a_kernel_stores_each_threads_value() {
    assert_gpu_runs_with_output(
        &returning_kernel(ACCEPTED_CHAIN),
        &returning_kernel_output(ACCEPTED_CHAIN),
    );
}
