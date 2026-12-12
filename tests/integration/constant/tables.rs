// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A `const` array too large to be held as its bytes is laid out once, as a
//! table the program never releases, and every read of it shares that table:
//! reading a lookup table allocates nothing. A write goes to a copy, which
//! takes the table's elements and the way they are released, copied and
//! ordered, so the constant reads as declared after every write.

use crate::integration::utils::{
    assert_allocation_count, assert_runs_with_output, assert_runtime_error,
    get_allocation_count_value,
};

/// The `index`-th value of the number tables these tests declare.
fn table_value(index: usize) -> usize {
    (index * 37 + 11) % 1000
}

/// `count` table values, written as the elements of an array literal.
fn table_literal(count: usize) -> String {
    (0..count)
        .map(|index| table_value(index).to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

/// A program summing a 256-entry table read `reads` times in a loop.
fn table_sum_program(reads: usize) -> String {
    format!(
        "use system.io\n\
         \n\
         const TABLE = [{}]\n\
         \n\
         fn main()\n\
         \x20   var total = 0\n\
         \x20   var i = 0\n\
         \x20   while i < {reads}\n\
         \x20       total += TABLE[i % 256]\n\
         \x20       i += 1\n\
         \x20   println(f\"{{total}}\")\n",
        table_literal(256)
    )
}

fn table_sum(reads: usize) -> usize {
    (0..reads).map(|read| table_value(read % 256)).sum()
}

#[test]
fn const_table_read_in_a_loop_allocates_nothing_per_read() {
    for reads in [10, 1_000_000] {
        let program = table_sum_program(reads);
        assert_runs_with_output(&program, &table_sum(reads).to_string());
        // The one allocation is the string the f-string prints.
        assert_allocation_count(&program, 1);
    }
}

/// A table read inside a function shares the one table on every call.
#[test]
fn const_table_read_by_a_function_called_many_times_allocates_nothing_per_call() {
    let program = format!(
        "use system.io\n\
         \n\
         const TABLE = [{}]\n\
         \n\
         fn at(i int) int\n\
         \x20   TABLE[i % 256]\n\
         \n\
         fn main()\n\
         \x20   var total = 0\n\
         \x20   for i in 0..1000\n\
         \x20       total += at(i)\n\
         \x20   println(f\"{{total}}\")\n",
        table_literal(256)
    );
    assert_runs_with_output(&program, &table_sum(1000).to_string());
    assert_allocation_count(&program, 1);
}

fn twenty_entry_program(body: &str) -> String {
    format!(
        "use system.io\n\
         \n\
         const TABLE = [{}]\n\
         \n\
         fn main()\n\
         {body}",
        table_literal(20)
    )
}

#[test]
fn const_table_copy_written_leaves_the_constant() {
    let program = twenty_entry_program(
        "    var m = TABLE\n\
         \x20   m[0] = 9\n\
         \x20   println(f\"{m[0]} {TABLE[0]} {m[1]}\")\n",
    );
    assert_runs_with_output(&program, "9 11 48");
}

#[test]
fn const_table_copy_sorted_leaves_the_constant() {
    let program = format!(
        "use system.io\n\
         \n\
         const TABLE = [{}]\n\
         \n\
         fn main()\n\
         \x20   var t = TABLE\n\
         \x20   t.sort()\n\
         \x20   println(f\"{{t[0]}} {{t[39]}} {{TABLE[0]}} {{TABLE[39]}}\")\n",
        table_literal(40)
    );
    assert_runs_with_output(&program, "10 973 11 454");
}

#[test]
fn const_table_copy_reversed_leaves_the_constant() {
    let program = twenty_entry_program(
        "    var r = TABLE\n\
         \x20   r.reverse()\n\
         \x20   println(f\"{r[0]} {TABLE[0]}\")\n",
    );
    assert_runs_with_output(&program, "714 11");
}

/// A function writing its own copy of a table it is handed leaves the
/// constant as declared.
#[test]
fn const_table_passed_to_a_function_that_writes_its_copy_leaves_the_constant() {
    let program = format!(
        "use system.io\n\
         \n\
         const TABLE = [{}]\n\
         \n\
         fn first_after_write(xs [int; 20]) int\n\
         \x20   var copy = xs\n\
         \x20   copy[0] = 5\n\
         \x20   copy[0]\n\
         \n\
         fn main()\n\
         \x20   println(f\"{{first_after_write(TABLE)}} {{TABLE[0]}}\")\n",
        table_literal(20)
    );
    assert_runs_with_output(&program, "5 11");
}

#[test]
fn const_table_is_iterated_measured_and_compared() {
    let literal = table_literal(20);
    let program = twenty_entry_program(&format!(
        "    var s = 0\n\
         \x20   for x in TABLE\n\
         \x20       s += x\n\
         \x20   println(f\"{{s}} {{TABLE.length()}} {{TABLE == [{literal}]}}\")\n",
    ));
    let sum: usize = (0..20).map(table_value).sum();
    assert_runs_with_output(&program, &format!("{sum} 20 true"));
}

/// A table of tables: each row is a table of its own, and writing a copy of
/// the outer one copies the row it writes.
#[test]
fn const_table_of_tables_copy_written_leaves_the_constant() {
    let row = table_literal(20);
    let program = format!(
        "use system.io\n\
         \n\
         const GRID = [[{row}], [{row}]]\n\
         \n\
         fn main()\n\
         \x20   var g = GRID\n\
         \x20   g[0][1] = 5\n\
         \x20   println(f\"{{g[0][1]}} {{GRID[0][1]}} {{g[1][1]}} {{GRID[1][19]}}\")\n",
    );
    assert_runs_with_output(&program, "5 48 48 714");
}

fn names_literal(count: usize) -> String {
    (0..count)
        .map(|index| format!("\"n{}\"", (index * 7) % count))
        .collect::<Vec<_>>()
        .join(", ")
}

/// A table of strings: a copy releases the strings it holds and the string
/// it is written, so the leak check finds nothing left.
#[test]
fn const_table_of_strings_copy_written_leaves_the_constant() {
    let program = format!(
        "use system.io\n\
         \n\
         const NAMES = [{}]\n\
         \n\
         fn main()\n\
         \x20   var n = NAMES\n\
         \x20   n[0] = \"x\" + n[1]\n\
         \x20   println(f\"{{n[0]}} {{NAMES[0]}} {{NAMES[1]}} {{NAMES.length()}}\")\n",
        names_literal(3)
    );
    assert_runs_with_output(&program, "xn1 n0 n1 3");
}

/// A copy of a table of strings sorts through the strings' own order.
#[test]
fn const_table_of_strings_copy_sorts_by_content() {
    let program = format!(
        "use system.io\n\
         \n\
         const NAMES = [{}]\n\
         \n\
         fn main()\n\
         \x20   var n = NAMES\n\
         \x20   n.sort()\n\
         \x20   println(f\"{{n[0]}} {{n[1]}} {{n[2]}} {{NAMES[0]}} {{NAMES[1]}}\")\n",
        "\"pear\", \"apple\", \"fig\""
    );
    assert_runs_with_output(&program, "apple fig pear pear apple");
}

/// The unsigned and float tables sort by the value their bytes hold, as an
/// array built where it is written does.
#[test]
fn const_tables_of_unsigned_and_float_numbers_sort_by_value() {
    let bytes = (0..40)
        .map(|index| ((index * 97 + 13) % 256).to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let floats = (0..20)
        .map(|index| format!("{}.5", (index as i64 * 13 % 17) - 8))
        .collect::<Vec<_>>()
        .join(", ");
    let program = format!(
        "use system.io\n\
         \n\
         const BYTES [u8; 40] = [{bytes}]\n\
         const FLOATS [f64; 20] = [{floats}]\n\
         \n\
         fn main()\n\
         \x20   var b = BYTES\n\
         \x20   b.sort()\n\
         \x20   var f = FLOATS\n\
         \x20   f.sort()\n\
         \x20   println(f\"{{b[0]}} {{b[39]}} {{BYTES[0]}} {{f[0]}} {{f[19]}} {{FLOATS[0]}}\")\n",
    );
    let mut sorted_bytes: Vec<usize> = (0..40).map(|index| (index * 97 + 13) % 256).collect();
    sorted_bytes.sort_unstable();
    assert_runs_with_output(
        &program,
        &format!("{} {} 13 -8.5 8.5 -8.5", sorted_bytes[0], sorted_bytes[39]),
    );
}

/// Narrow numbers and booleans are laid out at their own width.
#[test]
fn const_tables_of_narrow_numbers_and_booleans_read_each_element() {
    let small = (0..40)
        .map(|index| ((index as i64 * 29 % 200) - 100).to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let flags = (0..130)
        .map(|index| if index % 3 == 0 { "true" } else { "false" })
        .collect::<Vec<_>>()
        .join(", ");
    let program = format!(
        "use system.io\n\
         \n\
         const SMALL [i8; 40] = [{small}]\n\
         const HALF [f32; 40] = [{}]\n\
         const FLAGS = [{flags}]\n\
         \n\
         fn main()\n\
         \x20   var set = 0\n\
         \x20   for flag in FLAGS\n\
         \x20       if flag: set += 1\n\
         \x20   println(f\"{{SMALL[1]}} {{SMALL[39]}} {{HALF[3]}} {{set}} {{FLAGS[129]}}\")\n",
        (0..40)
            .map(|index| format!("{index}.25"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let small_at = |index: i64| index * 29 % 200 - 100;
    assert_runs_with_output(
        &program,
        &format!("{} {} 3.25 44 true", small_at(1), small_at(39)),
    );
}

/// A table of tuples held as their bytes: each tuple's fields sit where the
/// tuple lays them out.
#[test]
fn const_table_of_tuples_reads_each_field() {
    let steps = (0..20)
        .map(|index| format!("({}, {}.5)", index as i64 - 10, index))
        .collect::<Vec<_>>()
        .join(", ");
    let program = format!(
        "use system.io\n\
         \n\
         const STEPS [(i8, f32); 20] = [{steps}]\n\
         \n\
         fn main()\n\
         \x20   var total f32 = 0.0\n\
         \x20   for (dx, w) in STEPS\n\
         \x20       total += (dx as f32) * w\n\
         \x20   var copy = STEPS\n\
         \x20   copy[0] = (7, 0.25)\n\
         \x20   println(f\"{{STEPS[3].0}} {{STEPS[3].1}} {{total}} {{copy[0].0}} {{STEPS[0].0}}\")\n",
    );
    let total: f32 = (0..20)
        .map(|index| (index as f32 - 10.0) * (index as f32 + 0.5))
        .sum();
    assert_runs_with_output(&program, &format!("-7 3.5 {total:.1} 7 -10"));
}

/// A table of tuples that hold a string is built where it is read: the
/// tuple is a counted object of its own.
#[test]
fn const_table_of_tuples_holding_strings_reads_each_field() {
    let pairs = (0..20)
        .map(|index| format!("({index}, \"p{index}\")"))
        .collect::<Vec<_>>()
        .join(", ");
    let program = format!(
        "use system.io\n\
         \n\
         const PAIRS = [{pairs}]\n\
         \n\
         fn main()\n\
         \x20   var copy = PAIRS\n\
         \x20   copy[2] = (9, \"q\")\n\
         \x20   println(f\"{{PAIRS[2].0}} {{PAIRS[2].1}} {{copy[2].1}} {{PAIRS[19].1}}\")\n",
    );
    assert_runs_with_output(&program, "2 p2 q p19");
}

/// A program declaring `consts` that runs `step`, lines reading the loop
/// index `i` and adding to `total`, `reads` times, then prints `total`.
fn reads_program(consts: &str, step: &[&str], reads: usize) -> String {
    let step: String = (step.iter())
        .map(|line| format!("        {line}\n"))
        .collect();
    format!(
        "use system.io\n\
         \n\
         {consts}\n\
         \n\
         fn main()\n\
         \x20   var total = 0\n\
         \x20   for i in 0..{reads}\n\
         {step}\
         \x20   println(f\"{{total}}\")\n"
    )
}

/// The allocations a program running `step` 10 and 10 000 times makes.
fn allocations_by_reads(consts: &str, step: &[&str]) -> (usize, usize) {
    let few = get_allocation_count_value(&reads_program(consts, step, 10));
    let many = get_allocation_count_value(&reads_program(consts, step, 10_000));
    (few, many)
}

/// Asserts that reading a table 10 000 times allocates what reading it 10
/// times does: a read is the table's address, never a new array.
fn assert_reads_allocate_nothing(consts: &str, step: &[&str]) {
    let (few, many) = allocations_by_reads(consts, step);
    assert_eq!(few, many, "a read should allocate nothing:\n{consts}");
}

/// `count` entries, each written by `entry` from its index.
fn entries(count: usize, entry: impl Fn(usize) -> String) -> String {
    (0..count).map(entry).collect::<Vec<_>>().join(", ")
}

#[test]
fn const_table_of_strings_read_in_a_loop_allocates_nothing_per_read() {
    let names = entries(20, |index| format!("\"name{index}\""));
    assert_reads_allocate_nothing(
        &format!("const NAMES = [{names}]"),
        &["total += NAMES[i % 20].length()"],
    );
}

#[test]
fn const_grid_read_by_row_in_a_loop_allocates_nothing_per_read() {
    let row = table_literal(40);
    let rows = entries(5, |_| format!("[{row}]"));
    assert_reads_allocate_nothing(
        &format!("const GRID [[int; 40]; 5] = [{rows}]"),
        &[
            "let r = GRID[i % 5]",
            "total += r[i % 40] + GRID[(i + 1) % 5][i % 40]",
        ],
    );
}

#[test]
fn const_tables_of_bools_bytes_and_floats_read_in_a_loop_allocate_nothing_per_read() {
    let flags = entries(130, |index| (index % 3 == 0).to_string());
    let bytes = entries(40, |index| ((index * 97 + 13) % 256).to_string());
    let floats = entries(40, |index| format!("{index}.5"));
    assert_reads_allocate_nothing(
        &format!(
            "const FLAGS = [{flags}]\nconst BYTES [u8; 40] = [{bytes}]\n\
             const FLOATS [f64; 40] = [{floats}]"
        ),
        &[
            "if FLAGS[i % 130]: total += 1",
            "total += BYTES[i % 40] as int",
            "total += (FLOATS[i % 40] * 2.0) as int",
        ],
    );
}

#[test]
fn const_table_of_byte_held_tuples_read_in_a_loop_allocates_nothing_per_read() {
    let steps = entries(20, |index| format!("({}, {index}.5)", index as i64 - 10));
    assert_reads_allocate_nothing(
        &format!("const STEPS [(i8, f32); 20] = [{steps}]"),
        &["total += STEPS[i % 20].0 as int + (STEPS[i % 20].1 as int)"],
    );
}

#[test]
fn const_table_of_inferred_tuples_read_in_a_loop_allocates_nothing_per_read() {
    let rows = entries(40, |index| {
        format!("({index}, {index}.25, {})", index % 2 == 0)
    });
    assert_reads_allocate_nothing(
        &format!("const ROWS = [{rows}]"),
        &["if ROWS[i % 40].2: total += ROWS[i % 40].0"],
    );
}

/// A tuple holding a string is a counted object of its own, which no table
/// holds yet, so an array of them is built at every read: reading it more
/// often allocates more.
#[test]
fn const_array_of_tuples_holding_strings_is_built_at_every_read() {
    let pairs = entries(20, |index| format!("({index}, \"p{index}\")"));
    let (few, many) = allocations_by_reads(
        &format!("const PAIRS = [{pairs}]"),
        &["total += PAIRS[i % 20].0"],
    );
    assert!(
        many > few,
        "{few} allocations for 10 reads, {many} for 10 000"
    );
}

#[test]
fn const_table_read_past_its_end_stops_the_program() {
    let program = twenty_entry_program(
        "    var i = 19\n\
         \x20   i += 1\n\
         \x20   println(f\"{TABLE[i]}\")\n",
    );
    assert_runtime_error(&program, "index out of bounds");
}

#[test]
fn const_table_copy_written_past_its_end_stops_the_program() {
    let program = twenty_entry_program(
        "    var m = TABLE\n\
         \x20   var i = 19\n\
         \x20   i += 1\n\
         \x20   m[i] = 9\n\
         \x20   println(f\"{m[0]}\")\n",
    );
    assert_runtime_error(&program, "index out of bounds");
}

#[test]
fn const_table_read_by_a_loop_running_past_its_end_stops_the_program() {
    let program = twenty_entry_program(
        "    var total = 0\n\
         \x20   for i in 0..21\n\
         \x20       total += TABLE[i]\n\
         \x20   println(f\"{total}\")\n",
    );
    assert_runtime_error(&program, "index out of bounds");
}
