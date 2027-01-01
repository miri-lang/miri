// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

// Tests for per-residency device-handle Call-ABI.
// Functions containing `forall` bodies that index params can accept gpu-resident args
// if the buffer access only occurs inside the forall (device-side context).

use super::utils::*;
use miri::diagnostics::json::JsonDiagnostic;

#[test]
fn scale_gpu_param_via_forall() {
    // RED: This must FAIL today because scale is classified HostOnly.
    // GREEN: After Slice 2, this will compile because scale is GpuLaunchSafe.
    // The forall body indexes the param, but only in device context (inside forall).
    // The type checker must allow this and emit a device-handle ABI call.
    assert_type_checks(
        "
use system.gpu
use system.collections.array

fn scale(a out Array<int,8>)
    forall i in 0..a.length()
        a[i] = a[i] * 2

fn main()
    gpu var data = [1, 2, 3, 4, 5, 6, 7, 8]
    scale(out data)
",
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn scale_gpu_param_via_forall_readback() {
    // This tests the FULL behavior: pass gpu-resident buffer to a function
    // that launches a kernel on it, mutate in-place, verify by readback.
    assert_runs_with_output(
        "
use system.gpu
use system.collections.array

fn scale(a out Array<int,8>)
    forall i in 0..a.length()
        a[i] = a[i] * 2

fn main()
    gpu var data = [1, 2, 3, 4, 5, 6, 7, 8]
    scale(out data)
    let host = data
    println(f\"{host[0]} {host[1]} {host[2]} {host[3]} {host[4]} {host[5]} {host[6]} {host[7]}\")
",
        "2 4 6 8 10 12 14 16",
    );
}

#[test]
fn host_access_on_gpu_param_still_rejected() {
    // CRITICAL: Host-context buffer access on a gpu param must still be rejected.
    // This prevents per-element host readback of device buffers.
    // A function with `a[0]` at host scope is HostOnly and rejects gpu args.
    assert_compiler_error(
        "
use system.gpu
use system.collections.array

fn get_first(a Array<int,8>) int
    return a[0]

fn main()
    gpu var data = [1, 2, 3, 4, 5, 6, 7, 8]
    let x = get_first(data)
",
        "cannot pass gpu-resident",
    );
}

#[test]
fn mixed_host_and_forall_access_rejected() {
    // CRITICAL: If a function mixes host-context and forall-context access,
    // the host-context access wins and makes it HostOnly.
    assert_compiler_error(
        "
use system.gpu
use system.collections.array

fn mixed(a out Array<int,8>)
    let x = a[0]
    forall i in 0..a.length()
        a[i] = a[i] * 2

fn main()
    gpu var data = [1, 2, 3, 4, 5, 6, 7, 8]
    mixed(out data)
",
        "cannot pass gpu-resident",
    );
}

#[test]
fn forall_with_non_param_access() {
    // A forall that doesn't touch the param is still polymorphic-safe.
    // (Just calling the function with no param access in forall should work)
    assert_type_checks(
        "
use system.gpu
use system.collections.array

fn check_len(a Array<int,4>) int
    return a.length()

fn main()
    let h = [1, 2, 3, 4]
    gpu var g = [5, 6, 7, 8]
    let _ = check_len(h)
    let _ = check_len(g)
",
    );
}

#[test]
fn forall_with_host_intrinsic_still_rejected() {
    // If the forall body calls a host-forcing intrinsic (like println),
    // the function is HostOnly and rejects gpu args.
    assert_compiler_error(
        "
use system.gpu
use system.collections.array
use system.io

fn debug_in_forall(a out Array<int,4>)
    forall i in 0..a.length()
        println(f\"{a[i]}\")

fn main()
    gpu var g = [1, 2, 3, 4]
    debug_in_forall(out g)
",
        "host-only",
    );
}

/// A function handing its buffer whole to one whose `forall` touches it
/// runs that loop on the buffer its own caller passes.
const FORWARDING: &str = "
use system.gpu
use system.collections.array

fn scale(a out Array<int,4>)
    forall i in 0..a.length()
        a[i] = a[i] * 2

fn caller(a out Array<int,4>)
    scale(out a)

fn main()
    gpu var g = [1, 2, 3, 4]
    caller(out g)
    let h = g
    println(f\"{h[0]} {h[3]}\")
";

#[test]
fn forwarding_param_to_a_launch_safe_function_builds() {
    assert_builds(FORWARDING);
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn forwarding_param_to_a_launch_safe_function_runs_its_loop_on_the_device() {
    assert_runs_with_output(FORWARDING, "2 8");
}

#[test]
fn forwarding_a_lent_param_to_an_out_param_is_refused() {
    // The caller lends `a`; handing it on to `out` would write it.
    assert_compiler_error(
        "
use system.gpu
use system.collections.array

fn scale(a out Array<int,4>)
    forall i in 0..a.length()
        a[i] = a[i] * 2

fn caller(a Array<int,4>)
    scale(out a)

fn main()
    gpu var g = [1, 2, 3, 4]
    caller(out g)
",
        "'out' parameter 'a' is handed 'a', but 'a' is immutable",
    );
}

#[test]
fn returning_param_still_rejected() {
    // Returning a param is buffer-touching (aliasing).
    assert_compiler_error(
        "
use system.gpu
use system.collections.array

fn id(a Array<int,4>) Array<int,4>
    return a

fn main()
    gpu var g = [1, 2, 3, 4]
    let x = id(g)
",
        "buffer-touching",
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn two_gpu_params_one_written_one_read() {
    // Two gpu-resident buffers reach one callee: `a` is written in-place from
    // `b` (read-only). Exercises multi-handle residency mangling and stamping.
    assert_runs_with_output(
        "
use system.gpu
use system.collections.array

fn add_into(a out Array<int,4>, b Array<int,4>)
    forall i in 0..a.length()
        a[i] = a[i] + b[i]

fn main()
    gpu var x = [1, 2, 3, 4]
    gpu var y = [10, 20, 30, 40]
    add_into(out x, y)
    let hx = x
    let hy = y
    println(f\"{hx[0]} {hx[1]} {hx[2]} {hx[3]} {hy[0]} {hy[3]}\")
",
        "11 22 33 44 10 40",
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn same_gpu_fn_called_twice_reuses_buffer() {
    // The same GpuLaunchSafe fn called twice on the same gpu buffer: one
    // specialization (dedup), persistent buffer reused across launches.
    assert_runs_with_output(
        "
use system.gpu
use system.collections.array

fn scale(a out Array<int,4>)
    forall i in 0..a.length()
        a[i] = a[i] * 2

fn main()
    gpu var data = [1, 2, 3, 4]
    scale(out data)
    scale(out data)
    let host = data
    println(f\"{host[0]} {host[1]} {host[2]} {host[3]}\")
",
        "4 8 12 16",
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn polymorphic_fn_called_with_host_then_gpu() {
    // A PolymorphicSafe fn (only `.length()`, no buffer touch) called once with
    // a host array and once with a gpu-resident buffer in the same program.
    assert_runs_with_output(
        "
use system.gpu
use system.collections.array

fn check_len(a Array<int,4>) int
    return a.length()

fn main()
    let h = [1, 2, 3, 4]
    gpu var g = [5, 6, 7, 8]
    let lh = check_len(h)
    let lg = check_len(g)
    println(f\"{lh} {lg}\")
",
        "4 4",
    );
}

#[test]
fn a_gpu_param_function_whose_name_holds_a_double_underscore_builds() {
    // The specialization is lowered from the function the call names, not from
    // the text of the specialized symbol, so a name holding `__` still gets its
    // residency-specialized body.
    assert_builds(
        "
use system.gpu
use system.collections.array

fn scale__twice(a out Array<int,8>)
    forall i in 0..a.length()
        a[i] = a[i] * 2

fn main()
    gpu var data = [1, 2, 3, 4, 5, 6, 7, 8]
    scale__twice(out data)
",
    );
}

// A host value handed to a function specialized for its gpu-resident
// arguments reaches the kernel its `forall` launches as a copy uploaded for
// that launch, as a host value assigned to a gpu binding crosses by copy, so
// the program prints what the same call prints with every argument on the
// host.

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_host_array_read_by_a_specialized_forall_is_uploaded_for_the_launch() {
    assert_runs_with_output(
        "
use system.collections.array

fn f(a out Array<f32,4>, b Array<f32,4>)
    forall i in 0..4
        a[i] = b[i] * 10.0

fn main()
    gpu var g Array<f32,4> = [1.0, 2.0, 3.0, 4.0]
    let h = g
    f(out g, h)
    let r = g
    println(f\"{r[0]} {r[1]} {r[2]} {r[3]} {h[0]} {h[3]}\")
",
        "10.0 20.0 30.0 40.0 1.0 4.0",
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_tuple_holding_an_array_read_by_a_specialized_forall_is_uploaded_for_the_launch() {
    assert_runs_with_output(
        "
use system.collections.array

fn f(a out Array<f32,4>, b (Array<f32,4>, int))
    forall i in 0..4
        a[i] = b.0[i] * 10.0 + (b.1 as f32)

fn main()
    gpu var g Array<f32,4> = [1.0, 2.0, 3.0, 4.0]
    f(out g, (g, 1))
    let r = g
    println(f\"{r[0]} {r[1]} {r[2]} {r[3]}\")
",
        "11.0 21.0 31.0 41.0",
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_tuple_of_scalars_read_by_a_specialized_forall_is_passed_to_the_launch() {
    assert_runs_with_output(
        "
use system.collections.array

fn f(a out Array<int,4>, b (int, int))
    forall i in 0..4
        a[i] = a[i] + b.0 * b.1

fn main()
    gpu var g Array<int,4> = [1, 2, 3, 4]
    f(out g, (10, 20))
    let r = g
    println(f\"{r[0]} {r[1]} {r[2]} {r[3]}\")
",
        "201 202 203 204",
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_conditional_over_a_gpu_binding_read_by_a_specialized_forall_is_uploaded_for_the_launch() {
    assert_runs_with_output(
        "
use system.collections.array

fn f(a out Array<f32,4>, b Array<f32,4>)
    forall i in 0..4
        a[i] = b[i] * 10.0

fn main()
    gpu var g Array<f32,4> = [1.0, 2.0, 3.0, 4.0]
    let c = true
    f(out g, g if c else g)
    let r = g
    println(f\"{r[0]} {r[1]} {r[2]} {r[3]}\")
",
        "10.0 20.0 30.0 40.0",
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_slice_of_a_gpu_binding_read_by_a_specialized_forall_is_uploaded_for_the_launch() {
    assert_runs_with_output(
        "
use system.collections.array
use system.collections.list

fn f(a out Array<f32,4>, b List<f32>)
    forall i in 0..4
        a[i] = b[i] * 10.0

fn main()
    gpu var g Array<f32,4> = [1.0, 2.0, 3.0, 4.0]
    f(out g, g.slice(0..4))
    let r = g
    println(f\"{r[0]} {r[1]} {r[2]} {r[3]}\")
",
        "10.0 20.0 30.0 40.0",
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_constant_array_read_by_a_specialized_forall_is_uploaded_and_never_written_back() {
    // A constant's array may live in memory nothing writes, so the launch
    // reads its copy on the device and writes nothing back into it.
    assert_runs_with_output(
        "
use system.collections.array

const K Array<f32,4> = [1.0, 2.0, 3.0, 4.0]

fn f(a out Array<f32,4>, b Array<f32,4>)
    forall i in 0..4
        a[i] = b[i] * 10.0

fn main()
    gpu var g Array<f32,4> = [0.0, 0.0, 0.0, 0.0]
    f(out g, K)
    let r = g
    println(f\"{r[0]} {r[1]} {r[2]} {r[3]} {K[0]}\")
",
        "10.0 20.0 30.0 40.0 1.0",
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn host_values_read_by_a_specialized_forall_are_uploaded_afresh_for_every_call() {
    assert_runs_with_output(
        "
use system.collections.array

fn f(a out Array<f32,4>, b Array<f32,4>, t (int, Array<f32,4>))
    forall i in 0..4
        a[i] = a[i] + b[i] + t.1[i] + (t.0 as f32)

fn main()
    gpu var g Array<f32,4> = [0.0, 0.0, 0.0, 0.0]
    let h Array<f32,4> = [1.0, 2.0, 3.0, 4.0]
    for n in 0..3
        f(out g, h, (n, h))
    let r = g
    println(f\"{r[0]} {r[1]} {r[2]} {r[3]} {h[0]}\")
",
        "9.0 15.0 21.0 27.0 1.0",
    );
}

// A tuple a specialized `forall` reads whole is the tuple its elements make:
// a binding holding it reads the elements the launch passes, so the program
// prints what the same call prints with every argument on the host.

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_tuple_bound_whole_in_a_specialized_forall_reads_its_elements() {
    assert_runs_with_output(
        "
use system.collections.array

fn f(g out Array<f32,4>, b (Array<f32,4>, f32))
    forall i in 0..4
        let t = b
        g[i] = t.0[i] * t.1

fn main()
    gpu var g Array<f32,4> = [1.0, 2.0, 3.0, 4.0]
    let h Array<f32,4> = [1.0, 2.0, 3.0, 4.0]
    f(out g, (h, 10.0))
    let r = g
    println(f\"{r[0]} {r[1]} {r[2]} {r[3]}\")
",
        "10.0 20.0 30.0 40.0",
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_nested_tuple_and_its_inner_tuple_bound_whole_in_a_specialized_forall_read_their_elements() {
    assert_runs_with_output(
        "
use system.collections.array

fn f(g out Array<f32,4>, b (f32, (Array<f32,4>, f32)))
    forall i in 0..4
        let t = b
        let u = b.1
        g[i] = t.1.0[i] * t.1.1 + t.0 + u.0[i] * u.1

fn main()
    gpu var g Array<f32,4> = [1.0, 2.0, 3.0, 4.0]
    let h Array<f32,4> = [1.0, 2.0, 3.0, 4.0]
    f(out g, (100.0, (h, 10.0)))
    let r = g
    println(f\"{r[0]} {r[1]} {r[2]} {r[3]}\")
",
        "120.0 140.0 160.0 180.0",
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_tuple_copied_and_destructured_in_a_specialized_forall_reads_its_elements() {
    assert_runs_with_output(
        "
use system.collections.array

fn f(g out Array<f32,4>, b (Array<f32,4>, f32), c (f32, f32))
    forall i in 0..4
        let t = b
        let s = t
        let (x, y) = c
        g[i] = s.0[i] * t.1 + x * y

fn main()
    gpu var g Array<f32,4> = [1.0, 2.0, 3.0, 4.0]
    let h Array<f32,4> = [1.0, 2.0, 3.0, 4.0]
    f(out g, (h, 10.0), (3.0, 5.0))
    let r = g
    println(f\"{r[0]} {r[1]} {r[2]} {r[3]}\")
",
        "25.0 35.0 45.0 55.0",
    );
}

/// Asserts `source` is refused at the line holding `marker` because device
/// code would hold a tuple, the message naming it as `tuple` spells it, never
/// as a failure of the compiler's own, and answers the refusal.
fn assert_device_tuple_refused(source: &str, marker: &str, tuple: &str) -> JsonDiagnostic {
    let diagnostic = assert_refused_at(source, "MER_TAR_008", marker);
    assert!(diagnostic.message.contains(tuple), "{}", diagnostic.message);
    let output = crate::utils::miri_check(source).output();
    assert!(!output.contains("MER_CG_008"), "{output}");
    diagnostic
}

/// A tuple holding an array a specialized `forall` binds as a buffer is no
/// value the kernel holds: the buffer lives in device storage, so passing the
/// tuple whole is refused at the call, with the elements to read instead.
#[test]
fn a_tuple_a_specialized_forall_passes_whole_to_a_function_is_refused_with_a_repair() {
    let source = "
use system.collections.array

fn pick(t (Array<f32,4>, f32), i int) f32
    t.0[i] * t.1

fn f(g out Array<f32,4>, b (Array<f32,4>, f32))
    forall i in 0..4
        g[i] = pick(b, i)

fn main()
    gpu var g Array<f32,4> = [1.0, 2.0, 3.0, 4.0]
    let h Array<f32,4> = [1.0, 2.0, 3.0, 4.0]
    f(out g, (h, 10.0))
    let r = g
    println(f\"{r[0]} {r[1]} {r[2]} {r[3]}\")
";
    let diagnostic = assert_refused_at(source, "MER_TAR_006", "pick(b, i)");
    assert!(
        diagnostic.message.contains("cannot copy a buffer"),
        "{}",
        diagnostic.message
    );
    let help = diagnostic.help.unwrap_or_default();
    assert!(help.contains("t.0[i]"), "{help}");
    let output = crate::utils::miri_check(source).output();
    assert!(!output.contains("MER_CG_008"), "{output}");
}

#[test]
fn a_gpu_fn_taking_a_tuple_from_a_specialized_forall_is_refused_at_its_signature() {
    assert_device_tuple_refused(
        "
use system.collections.array

gpu fn pick(t (f32, f32), x f32)
    let _ = x * t.0 + t.1

fn f(g out Array<f32,4>, b (f32, f32))
    forall i in 0..4
        pick(b, g[i])

fn main()
    gpu var g Array<f32,4> = [1.0, 2.0, 3.0, 4.0]
    f(out g, (10.0, 1.0))
    let r = g
    println(f\"{r[0]} {r[1]} {r[2]} {r[3]}\")
",
        "gpu fn pick",
        "'(f32, f32)'",
    );
}

// A buffer lives in device storage, and a kernel reads and writes it in place:
// a specialized `forall` that copies one whole is refused where it copies it,
// as the same copy in a loop checked as device code is, never handed to the
// device as a shader it rejects when the kernel launches.

/// Asserts `source` is refused at the line holding `marker` because its
/// kernel copies the buffer `buffer` whole into `into`, with the element read
/// as the repair.
fn assert_buffer_copy_refused(source: &str, marker: &str, buffer: &str, into: &str) {
    let repair = format!("let x = {buffer}[i]");
    assert_buffer_refusal(source, marker, (buffer, into), &repair);
}

/// Asserts `source` is refused at the line holding `marker` because its
/// kernel assigns the buffer `buffer` whole to `into`, with the element-wise
/// assignment as the repair.
fn assert_buffer_assignment_refused(source: &str, marker: &str, buffer: &str, into: &str) {
    let repair = format!("{into}[i] = {buffer}[i]");
    assert_buffer_refusal(source, marker, (buffer, into), &repair);
}

/// Asserts `source` is refused at the line holding `marker` because its
/// kernel copies the buffer `buffer` whole into `into`, with `repair` in the
/// help.
fn assert_buffer_refusal(source: &str, marker: &str, (buffer, into): (&str, &str), repair: &str) {
    let diagnostic = assert_refused_at(source, "MER_TAR_006", marker);
    assert!(
        diagnostic.message.contains(&format!(
            "a kernel cannot copy the buffer '{buffer}' into '{into}'"
        )),
        "{}",
        diagnostic.message
    );
    let help = diagnostic.help.unwrap_or_default();
    assert!(help.contains(repair), "{help}");
}

#[test]
fn a_host_array_a_specialized_forall_copies_whole_is_refused_with_a_repair() {
    assert_buffer_copy_refused(
        "
use system.collections.array

fn f(g out Array<f32,4>, b Array<f32,4>)
    forall i in 0..4
        let a = b
        g[i] = a[i] * 10.0

fn main()
    gpu var g Array<f32,4> = [1.0, 2.0, 3.0, 4.0]
    let h Array<f32,4> = [1.0, 2.0, 3.0, 4.0]
    f(out g, h)
    let r = g
    println(f\"{r[0]} {r[1]} {r[2]} {r[3]}\")
",
        "let a = b",
        "b",
        "a",
    );
}

#[test]
fn an_array_element_of_a_tuple_a_specialized_forall_copies_whole_is_refused_with_a_repair() {
    assert_buffer_copy_refused(
        "
use system.collections.array

fn f(g out Array<f32,4>, b (Array<f32,4>, f32))
    forall i in 0..4
        let x = b.0
        g[i] = x[i] * b.1

fn main()
    gpu var g Array<f32,4> = [1.0, 2.0, 3.0, 4.0]
    let h Array<f32,4> = [1.0, 2.0, 3.0, 4.0]
    f(out g, (h, 10.0))
    let r = g
    println(f\"{r[0]} {r[1]} {r[2]} {r[3]}\")
",
        "let x = b.0",
        "b.0",
        "x",
    );
}

#[test]
fn an_array_a_specialized_forall_destructures_out_of_a_tuple_is_refused_with_a_repair() {
    assert_buffer_copy_refused(
        "
use system.collections.array

fn f(g out Array<f32,4>, b (Array<f32,4>, f32))
    forall i in 0..4
        let (x, y) = b
        g[i] = x[i] * y

fn main()
    gpu var g Array<f32,4> = [1.0, 2.0, 3.0, 4.0]
    let h Array<f32,4> = [1.0, 2.0, 3.0, 4.0]
    f(out g, (h, 10.0))
    let r = g
    println(f\"{r[0]} {r[1]} {r[2]} {r[3]}\")
",
        "let (x, y) = b",
        "b.0",
        "x",
    );
}

#[test]
fn a_forall_copying_an_array_whole_runs_when_every_argument_is_on_the_host() {
    // With no gpu-resident argument the function is not specialized: its
    // `forall` runs on the host, where the copy is an ordinary value.
    assert_runs_with_output(
        "
use system.collections.array

fn f(g out Array<f32,4>, b Array<f32,4>)
    forall i in 0..4
        let a = b
        g[i] = a[i] * 10.0

fn main()
    var g Array<f32,4> = [1.0, 2.0, 3.0, 4.0]
    let h Array<f32,4> = [1.0, 2.0, 3.0, 4.0]
    f(out g, h)
    println(f\"{g[0]} {g[1]} {g[2]} {g[3]}\")
",
        "10.0 20.0 30.0 40.0",
    );
}

#[test]
fn a_specialized_forall_assigning_a_host_array_whole_to_a_buffer_is_refused_with_a_repair() {
    assert_buffer_assignment_refused(
        "
use system.collections.array

fn f(g out Array<f32,4>, b Array<f32,4>)
    forall i in 0..4
        g = b

fn main()
    gpu var g Array<f32,4> = [1.0, 2.0, 3.0, 4.0]
    let h Array<f32,4> = [5.0, 6.0, 7.0, 8.0]
    f(out g, h)
    let r = g
    println(f\"{r[0]} {r[1]} {r[2]} {r[3]}\")
",
        "g = b",
        "b",
        "g",
    );
}

#[test]
fn a_specialized_forall_assigning_an_array_element_of_a_tuple_whole_is_refused_with_a_repair() {
    assert_buffer_assignment_refused(
        "
use system.collections.array

fn f(g out Array<f32,4>, b (Array<f32,4>, f32))
    forall i in 0..4
        g = b.0

fn main()
    gpu var g Array<f32,4> = [1.0, 2.0, 3.0, 4.0]
    let h Array<f32,4> = [5.0, 6.0, 7.0, 8.0]
    f(out g, (h, 10.0))
    let r = g
    println(f\"{r[0]} {r[1]} {r[2]} {r[3]}\")
",
        "g = b.0",
        "b.0",
        "g",
    );
}

#[test]
fn a_forall_assigning_an_array_whole_runs_when_every_argument_is_on_the_host() {
    // With no gpu-resident argument the function is not specialized: its
    // `forall` runs on the host, where the assignment is an ordinary value.
    assert_runs_with_output(
        "
use system.collections.array

fn f(g out Array<f32,4>, b Array<f32,4>)
    forall i in 0..4
        g = b

fn main()
    var g Array<f32,4> = [1.0, 2.0, 3.0, 4.0]
    let h Array<f32,4> = [5.0, 6.0, 7.0, 8.0]
    f(out g, h)
    println(f\"{g[0]} {g[1]} {g[2]} {g[3]}\")
",
        "5.0 6.0 7.0 8.0",
    );
}

/// Asserts `source` is refused at the line holding `marker` because its
/// kernel assigns a whole array to the buffer `buffer`, with `repair`, a write
/// of one element, in the help.
fn assert_buffer_overwrite_refused(source: &str, marker: &str, buffer: &str, repair: &str) {
    let diagnostic = assert_refused_at(source, "MER_TAR_006", marker);
    assert!(
        diagnostic.message.contains(&format!(
            "a kernel cannot assign a whole array to the buffer '{buffer}'"
        )),
        "{}",
        diagnostic.message
    );
    let help = diagnostic.help.unwrap_or_default();
    assert!(help.contains(repair), "{help}");
}

#[test]
fn a_specialized_forall_assigning_an_array_literal_to_a_whole_buffer_is_refused_with_a_repair() {
    assert_buffer_overwrite_refused(
        "
use system.collections.array

fn f(g out Array<f32,4>)
    forall i in 0..4
        g = [5.0, 6.0, 7.0, 8.0]

fn main()
    gpu var g Array<f32,4> = [1.0, 2.0, 3.0, 4.0]
    f(out g)
    let r = g
    println(f\"{r[0]} {r[1]} {r[2]} {r[3]}\")
",
        "g = [5.0",
        "g",
        "g[i] = v[i]",
    );
}

#[test]
fn a_specialized_forall_assigning_a_local_array_to_a_whole_buffer_is_refused_with_a_repair() {
    assert_buffer_overwrite_refused(
        "
use system.collections.array

fn f(g out Array<f32,4>)
    forall i in 0..4
        var a Array<f32,4> = [5.0, 6.0, 7.0, 8.0]
        g = a

fn main()
    gpu var g Array<f32,4> = [1.0, 2.0, 3.0, 4.0]
    f(out g)
    let r = g
    println(f\"{r[0]} {r[1]} {r[2]} {r[3]}\")
",
        "g = a",
        "g",
        "g[i] = a[i]",
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_specialized_forall_writing_a_local_array_into_a_buffer_element_by_element_runs() {
    assert_runs_with_output(
        "
use system.collections.array

fn f(g out Array<f32,4>)
    forall i in 0..4
        let v Array<f32,4> = [5.0, 6.0, 7.0, 8.0]
        g[i] = v[i]

fn main()
    gpu var g Array<f32,4> = [1.0, 2.0, 3.0, 4.0]
    f(out g)
    let r = g
    println(f\"{r[0]} {r[1]} {r[2]} {r[3]}\")
",
        "5.0 6.0 7.0 8.0",
    );
}
