// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko
//
// A `forall` or `gpu frame` body is one index's pass, not a loop, on every
// target: a `break` or `continue` directly in it is refused, and one inside a
// `for` or `while` nested in the body controls that loop.

use super::utils::*;
use crate::utils::miri_check_json;

const PASS_JUMP: &str = "MER_TAR_005";
const LOOP_CONTROL: &str = "MER_TYP_050";

/// Asserts `source` is refused at its first line holding `keyword`, with the
/// one refusal a jump directly in a `construct` body gets on every target.
fn assert_pass_refuses(source: &str, keyword: &str, construct: &str) {
    let message = format!(
        "'{keyword}' in a '{construct}' body has no loop to control: \
         a '{construct}' body is one index's pass, not a loop"
    );
    let refusal = assert_only_refusal(PASS_JUMP, source, keyword, &message);
    assert_eq!(
        refusal.help.as_deref(),
        Some("`return` ends this pass; to stop early, use `for`"),
        "{source}"
    );
}

/// `template` with its `JUMP` spelled as each loop jump in turn.
fn each_jump(template: &str) -> [(&'static str, String); 2] {
    ["break", "continue"].map(|keyword| (keyword, template.replace("JUMP", keyword)))
}

#[test]
fn a_jump_directly_in_a_host_forall_body_is_refused() {
    let one_axis = r#"
fn main()
    forall i in 0..5
        print(f"{i}")
        JUMP
"#;
    let two_axes = r#"
fn main()
    forall x, y in 0..2, 0..3
        print(f"{x}{y}")
        JUMP
"#;
    let three_axes = r#"
fn main()
    forall x, y, z in 0..2, 0..3, 0..2
        print(f"{x}{y}{z}")
        JUMP
"#;
    for template in [one_axis, two_axes, three_axes] {
        for (keyword, source) in each_jump(template) {
            assert_pass_refuses(&source, keyword, "forall");
        }
    }
}

/// An `if` and a `match` are no loops, so a jump in a branch or an arm is
/// still directly in the pass.
#[test]
fn a_jump_in_a_branch_of_a_host_forall_body_is_refused() {
    let in_if = r#"
fn main()
    forall i in 0..5
        if i == 3
            JUMP
        print(f"{i}")
"#;
    let postfix = r#"
fn main()
    forall i in 0..5
        JUMP if i == 3
        print(f"{i}")
"#;
    let in_match = r#"
fn main()
    forall i in 0..5
        match i
            3: JUMP
            _: print(f"{i}")
"#;
    for template in [in_if, postfix, in_match] {
        for (keyword, source) in each_jump(template) {
            assert_pass_refuses(&source, keyword, "forall");
        }
    }
}

#[test]
fn a_jump_directly_in_a_gpu_forall_body_is_refused() {
    let at_the_end = r#"
fn main()
    gpu var out = [0, 0, 0, 0]
    gpu forall i in 0..4
        out[i] = i
        JUMP
"#;
    let in_if = r#"
fn main()
    gpu var out = [0, 0, 0, 0]
    gpu forall i in 0..4
        if i == 2
            JUMP
        out[i] = i
"#;
    let in_match = r#"
fn main()
    gpu var out = [0, 0, 0, 0]
    gpu forall i in 0..4
        match i
            2: JUMP
            _: out[i] = i
"#;
    let two_axes = r#"
fn main()
    gpu var out = [0, 0, 0, 0]
    gpu forall x, y in 0..2, 0..2
        out[y * 2 + x] = x
        JUMP
"#;
    let three_axes = r#"
fn main()
    gpu var out = [0, 0, 0, 0, 0, 0, 0, 0]
    gpu forall x, y, z in 0..2, 0..2, 0..2
        out[(z * 2 + y) * 2 + x] = x
        JUMP
"#;
    let routed_by_its_buffer = r#"
fn main()
    gpu var out = [0, 0, 0, 0]
    forall i in 0..4
        out[i] = i
        JUMP
"#;
    for template in [
        at_the_end,
        in_if,
        in_match,
        two_axes,
        three_axes,
        routed_by_its_buffer,
    ] {
        for (keyword, source) in each_jump(template) {
            assert_pass_refuses(&source, keyword, "forall");
        }
    }
}

#[test]
fn a_jump_directly_in_a_gpu_frame_with_its_own_range_is_refused() {
    let at_the_end = r#"
fn main()
    gpu var out = [0, 0, 0, 0]
    gpu frame i in 0..4:
        out[i] = i
        JUMP
"#;
    let in_if = r#"
fn main()
    gpu var out = [0, 0, 0, 0]
    gpu frame i in 0..4:
        if i == 2
            JUMP
        out[i] = i
"#;
    for template in [at_the_end, in_if] {
        for (keyword, source) in each_jump(template) {
            assert_pass_refuses(&source, keyword, "gpu frame");
        }
    }
}

/// A pass of a `gpu frame` block is a `forall`, and the block's own repeat
/// around it is not in the pass's reach.
#[test]
fn a_jump_in_a_pass_of_a_gpu_frame_block_is_refused() {
    let pass = r#"
fn main()
    gpu var out = [0, 0, 0, 0]
    gpu frame
        gpu forall i in 0..4
            out[i] = i
            JUMP
"#;
    let repeated_pass = r#"
fn main()
    gpu var out = [0, 0, 0, 0]
    gpu frame
        for _ in 0..1
            gpu forall i in 0..4
                out[i] = i
                JUMP
"#;
    for template in [pass, repeated_pass] {
        for (keyword, source) in each_jump(template) {
            assert_pass_refuses(&source, keyword, "forall");
        }
    }
}

/// Beside the passes of a `gpu frame` block no index is being run, so a jump
/// there is refused as any statement that is not a pass is.
#[test]
fn a_jump_beside_the_passes_of_a_gpu_frame_block_is_no_pass() {
    let beside = r#"
fn main()
    gpu var out = [0, 0, 0, 0]
    gpu frame
        gpu forall i in 0..4
            out[i] = i
        JUMP
"#;
    for (keyword, source) in each_jump(beside) {
        assert_only_refusal(
            PASS_JUMP,
            &source,
            keyword,
            "'gpu frame' block may only contain 'gpu forall' passes, 'swap(out a, out b)' \
             of two gpu buffers, or a literal-count 'for _ in 0..k' repeat around them",
        );
    }
    let in_repeat = r#"
fn main()
    gpu var out = [0, 0, 0, 0]
    gpu frame
        for _ in 0..2
            gpu forall i in 0..4
                out[i] = i
            JUMP
"#;
    for (keyword, source) in each_jump(in_repeat) {
        assert_only_refusal(
            PASS_JUMP,
            &source,
            keyword,
            "'gpu frame' repeat body may only contain 'gpu forall' passes and \
             'swap(out a, out b)' of two gpu buffers",
        );
    }
}

/// A body written on the header's own line is the same body. A `gpu frame`
/// whose body is the jump alone also writes no buffer, which is refused
/// beside it.
#[test]
fn a_jump_in_a_body_on_the_headers_line_is_refused() {
    for (keyword, source) in each_jump("fn main()\n    forall i in 0..5: JUMP\n") {
        assert_pass_refuses(&source, keyword, "forall");
    }
    for (keyword, source) in each_jump("fn main()\n    forall i in 0..5: JUMP if i == 3\n") {
        assert_pass_refuses(&source, keyword, "forall");
    }
    let frame = "
fn main()
    gpu var out = [0, 0, 0, 0]
    gpu frame i in 0..4: JUMP
";
    for (keyword, source) in each_jump(frame) {
        let messages: Vec<String> = (miri_check_json(&source).diagnostics.into_iter())
            .map(|diagnostic| diagnostic.message)
            .collect();
        assert_eq!(
            messages,
            [
                format!(
                    "'{keyword}' in a 'gpu frame' body has no loop to control: \
                     a 'gpu frame' body is one index's pass, not a loop"
                ),
                "'gpu frame' pass must write at least one gpu buffer".to_string(),
            ]
        );
    }
}

/// The loop around a `forall` is not in reach of a pass: a jump meant for it
/// is directly in the pass's body.
#[test]
fn a_jump_meant_for_the_loop_around_a_forall_is_refused() {
    let host_for = r#"
fn main()
    for k in 0..3
        forall i in 0..4
            if i == k
                JUMP
            print(f"{i}")
"#;
    let host_while = r#"
fn main()
    var k = 0
    while k < 3
        k = k + 1
        forall i in 0..4
            if i == 2
                JUMP
            print(f"{i}")
"#;
    let device = r#"
fn main()
    gpu var out = [0, 0, 0, 0]
    for k in 0..3
        gpu forall i in 0..4
            out[i] = k
            JUMP
"#;
    for template in [host_for, host_while, device] {
        for (keyword, source) in each_jump(template) {
            assert_pass_refuses(&source, keyword, "forall");
        }
    }
}

/// A loop inside the body is controlled by the jumps in it, whichever of a
/// `for` and a `while` it is, and the pass goes on after it.
#[test]
fn a_jump_in_a_loop_inside_a_host_forall_body_controls_that_loop() {
    assert_runs_with_output(
        r#"
fn main()
    var out = [0, 0, 0, 0]
    forall i in 0..4
        var total = 0
        for k in 0..9
            if k == i
                continue
            if k > 3
                break
            total = total + k
        var n = 0
        while true
            n = n + 1
            if n == 2
                continue
            if n > 3
                break
            total = total + 10
        out[i] = total
    println(f"{out[0]} {out[1]} {out[2]} {out[3]}")
"#,
        "26 25 24 23",
    );
}

/// The same holds on two and three axes.
#[test]
fn a_jump_in_a_loop_inside_a_many_axis_forall_body_controls_that_loop() {
    assert_runs_with_output(
        r#"
fn main()
    var flat = [0, 0, 0, 0]
    forall x, y in 0..2, 0..2
        for k in 0..9
            if k == x + y
                break
            flat[x * 2 + y] = flat[x * 2 + y] + 1
    var deep = [0, 0, 0, 0, 0, 0, 0, 0]
    forall x, y, z in 0..2, 0..2, 0..2
        for k in 0..4
            if k == z
                continue
            deep[(x * 2 + y) * 2 + z] = deep[(x * 2 + y) * 2 + z] + k
    println(f"{flat[0]} {flat[1]} {flat[2]} {flat[3]}")
    println(f"{deep[0]} {deep[1]} {deep[6]} {deep[7]}")
"#,
        "0 1 1 2\n6 5 6 5",
    );
}

/// After a `forall`, the loop around it is in reach again.
#[test]
fn a_jump_beside_a_forall_controls_the_loop_around_both() {
    assert_runs_with_output(
        r#"
fn main()
    for k in 0..5
        if k == 1
            continue
        var out = [0, 0]
        forall i in 0..2
            out[i] = k + i
        print(f"{out[0]}{out[1]} ")
        if k == 3
            break
    println("end")
"#,
        "01 23 34 end",
    );
}

/// A lambda or function written in the body is no part of the pass: a jump
/// directly in it has no loop at all, and one in its own loop controls that.
#[test]
fn a_jump_in_a_function_inside_a_forall_body_follows_the_functions_rules() {
    let in_lambda = r#"
fn main()
    forall i in 0..3
        let same = fn(n int) int
            if n == 1
                JUMP
            return n
        print(f"{same(i)}")
"#;
    let in_function = r#"
fn main()
    forall i in 0..3
        fn same(n int) int
            if n == 1
                JUMP
            return n
        print(f"{same(i)}")
"#;
    for template in [in_lambda, in_function] {
        for (keyword, source) in each_jump(template) {
            let outside = match keyword {
                "break" => "Break statement outside of loop",
                _ => "Continue statement outside of loop",
            };
            assert_only_refusal(LOOP_CONTROL, &source, keyword, outside);
        }
    }
    assert_runs_with_output(
        r#"
fn main()
    var out = [0, 0, 0]
    forall i in 0..3
        let below = fn(n int) int
            var total = 0
            for k in 0..9
                if k == 1
                    continue
                if k > n
                    break
                total = total + k + 1
            return total
        out[i] = below(i)
    println(f"{out[0]} {out[1]} {out[2]}")
"#,
        "1 1 4",
    );
}

/// What a `continue` used to say is a `return`, and what a `break` did is a
/// `for`.
#[test]
fn the_help_of_the_refusal_names_the_forms_that_run() {
    assert_runs_with_output(
        r#"
fn main()
    var out = [0, 0, 0, 0]
    forall i in 0..4
        if i == 1
            return
        out[i] = i + 1
    println(f"{out[0]} {out[1]} {out[2]} {out[3]}")
    for i in 0..5
        if i == 3
            break
        print(f"{i}")
"#,
        "1 0 3 4\n012",
    );
}
