// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A kernel's call lends no value holding the receiver it writes.
//!
//! The one method that writes a value device code holds is an enum's that
//! replaces it, on a whole binding or on a struct's field. The rule of a call
//! on the host is the rule of a call in a kernel: lent the struct, the method
//! would read the field as it was before the call, so the call is refused;
//! lent a part of it, it runs and its write lands in the struct. A class
//! instance, whatever method is called on it, is refused in a kernel before
//! the rule is asked.

use super::device::assert_gpu_runs_with_output;
use super::utils::*;

/// A kernel calling `call` on `r`, a struct holding a `Gauge` and an int.
fn kernel(call: &str) -> String {
    format!(
        "
use system.io
use system.collections.array

enum Gauge
    On
    Off

    fn shut(extra int)
        if extra > 1
            self = Gauge.Off

    fn shut_twice(extra int)
        self.shut(extra)
        self.shut(extra)

    fn follow(row Row)
        if row.extra > 1
            self = Gauge.Off

    fn level(row Row) int
        return row.extra

struct Row
    gauge Gauge
    extra int

fn main()
    gpu var xs = Array<int, 4>()
    forall i in 0..xs.length()
        var r = Row(gauge: Gauge.On, extra: 2)
        {call}
        xs[i] = match r.gauge
            Gauge.On: 1
            Gauge.Off: 7
    let h = xs
    println(f\"{{h[0]}} {{h[3]}}\")
"
    )
}

#[test]
fn a_kernel_call_lending_the_struct_whose_field_it_writes_is_refused() {
    let refusal = assert_refused_at(
        &kernel("r.gauge.follow(r)"),
        "MER_TYP_066",
        "r.gauge.follow(r)",
    );
    assert!(
        refusal.message.starts_with(
            "'follow' writes 'r.gauge', and the call also lends 'r', a value holding that place"
        ),
        "{}",
        refusal.message
    );
}

#[test]
fn a_kernel_call_lending_a_part_or_the_value_from_before_it_runs() {
    assert_gpu_runs_with_output(&kernel("r.gauge.shut(r.extra)"), "7 7");
    let before = kernel("let before = r\n        r.gauge.follow(before)");
    assert_gpu_runs_with_output(&before, "7 7");
}

/// A binding held whole, and the receiver of the method making the call, are
/// taken and stored back as the field is.
#[test]
fn a_kernel_call_replacing_a_whole_binding_or_its_own_receiver_runs() {
    let whole = "var g = r.gauge\n        g.shut(r.extra)\n        r.gauge = g";
    assert_gpu_runs_with_output(&kernel(whole), "7 7");
    assert_gpu_runs_with_output(&kernel("r.gauge.shut_twice(r.extra)"), "7 7");
    assert_gpu_runs_with_output(&kernel("r.gauge.shut_twice(0)"), "1 1");
}

#[test]
fn a_kernel_call_of_a_method_that_only_reads_is_lent_the_struct() {
    assert_gpu_runs_with_output(&kernel("let level = r.gauge.level(r)"), "1 1");
}

#[test]
fn a_method_of_a_class_instance_is_refused_in_a_kernel() {
    let program = "
use system.collections.array

class Cell implements Accelerable
    heat int

    fn warm(row Row)
        self.heat = self.heat + row.ambient

class Row implements Accelerable
    cell Cell
    ambient int

fn main()
    gpu var xs = Array<int, 4>()
    gpu var rows = [Row(cell: Cell(heat: 1), ambient: 2)]
    forall i in 0..xs.length()
        rows[0].cell.warm(rows[0])
        xs[i] = 1
";
    assert_compiler_error(program, "MER_TAR_008");
}
